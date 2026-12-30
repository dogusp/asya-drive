//! [`SecretStore`] on Windows and macOS: one call at a time, away from the runtime's own threads, and never waiting
//! longer than it says.

use std::{
    future::Future,
    pin::pin,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use secrecy::ExposeSecret as _;
use tokio::{sync::Mutex, time::timeout};

use super::{Ask, Vault};
use crate::{
    AccountKey, Availability, Error, ItemLabel, PromptOwner, SignInSecrets, UnknownItem, Unlocked,
};

/// How long one call may take that asks nobody; see [`Error::TimedOut`].
pub const CALL_TIMEOUT: Duration = Duration::from_secs(25);

/// How often it is looked whether the store has changed, by those who wait for that: the systems tell nobody.
const LOOK: Duration = Duration::from_secs(5);

/// The sign-ins of Asya Drive's accounts in the system's own store: Credential Manager on Windows, the login keychain
/// on a Mac. Each account has one, labelled for people.
///
/// Reading never asks the user anything. Unlocking does, and storing and deleting only where the system wants it; such
/// a call lasts until they have answered or `cancel` completes. The system's question then stays open, and what is
/// answered there still applies.
#[derive(Debug)]
pub struct SecretStore {
    vault: Arc<dyn Vault>,
    /// One call at a time; held until it has really ended, also when nobody waits for it any more.
    turn: Arc<Mutex<()>>,
    /// How many calls the user is being asked by.
    asking: Arc<AtomicUsize>,
    /// Names this run of the program, for [`PromptOwner`].
    run: Result<PromptOwner, Error>,
    call_timeout: Duration,
    look: Duration,
}

/// Counts a call that asks, for as long as it lasts.
struct Asking(Arc<AtomicUsize>);

impl Asking {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::AcqRel);
        Self(Arc::clone(count))
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl SecretStore {
    /// The user's own store. Makes no call yet.
    #[cfg(not(target_os = "linux"))]
    #[must_use]
    #[expect(
        clippy::new_without_default,
        reason = "it is this user's real store: nothing to come by unasked"
    )]
    pub fn new() -> Self {
        #[cfg(target_os = "macos")]
        let vault = super::macos::Keychain::of_this_user();
        #[cfg(windows)]
        let vault = super::windows::CredentialManager::new();
        Self::over(Arc::new(vault))
    }

    pub(super) fn over(vault: Arc<dyn Vault>) -> Self {
        Self {
            vault,
            turn: Arc::default(),
            asking: Arc::default(),
            run: this_run(),
            call_timeout: CALL_TIMEOUT,
            look: LOOK,
        }
    }

    /// Limits each call that asks nobody to `timeout` instead of [`CALL_TIMEOUT`].
    #[must_use]
    pub fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout;
        self
    }

    /// Lets those who wait for a change look every `interval` instead of every 5 seconds.
    #[must_use]
    pub fn with_recheck_interval(mut self, interval: Duration) -> Self {
        self.look = interval;
        self
    }

    /// A call that asks nobody. While the user is being asked by another one, the store counts as locked.
    async fn quietly<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn Vault) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        if self.asking.load(Ordering::Acquire) > 0 {
            return Err(Error::Locked);
        }
        let done = async {
            let turn = Arc::clone(&self.turn).lock_owned().await;
            let vault = Arc::clone(&self.vault);
            joined(
                tokio::task::spawn_blocking(move || {
                    let _turn = turn;
                    call(&*vault)
                })
                .await,
            )
        };
        timeout(self.call_timeout, done)
            .await
            .unwrap_or(Err(Error::TimedOut))
    }

    /// A call that may ask, for as long as the user takes.
    async fn asking<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn Vault) -> Result<T, Error> + Send + 'static,
    ) -> Result<T, Error> {
        let turn = Arc::clone(&self.turn).lock_owned().await;
        let asking = Asking::new(&self.asking);
        let vault = Arc::clone(&self.vault);
        joined(
            tokio::task::spawn_blocking(move || {
                let _held = (asking, turn);
                call(&*vault)
            })
            .await,
        )
    }

    /// Whether a token can be stored and read now, without asking the user.
    ///
    /// # Errors
    ///
    /// [`Error::NoService`], [`Error::TimedOut`] or [`Error::Refused`] when the system does not say.
    pub async fn availability(&self) -> Result<Availability, Error> {
        match self.quietly(|vault| vault.availability()).await {
            Err(Error::Locked) => Ok(Availability::Locked),
            other => other,
        }
    }

    /// Makes the store usable, asking the user where that is needed.
    ///
    /// # Errors
    ///
    /// [`Error::Dismissed`] when the user refused; [`Error::NoKeyring`] when there is no keychain;
    /// [`Error::Cancelled`] when `cancel` completed first; those of [`SecretStore::availability`].
    pub async fn unlock(&self, cancel: impl Future<Output = ()>) -> Result<Unlocked, Error> {
        cancellable(cancel, async {
            // Looked at quietly first, so that an open store is not called locked meanwhile.
            if self.availability().await? == Availability::Unlocked {
                return Ok(Unlocked::AlreadyUnlocked);
            }
            // One that is being asked already is waited for, and may have done it.
            self.asking(|vault: &dyn Vault| match vault.availability()? {
                Availability::Unlocked => Ok(Unlocked::AlreadyUnlocked),
                Availability::NoKeyring | Availability::NoDefaultKeyring => Err(Error::NoKeyring),
                Availability::Locked => {
                    vault.unlock()?;
                    match vault.availability()? {
                        Availability::Unlocked => Ok(Unlocked::Unlocked),
                        _ => Err(Error::Locked),
                    }
                }
            })
            .await
        })
        .await
    }

    /// Starts watching the store. Neither system tells of a change, so those who wait look.
    ///
    /// # Errors
    ///
    /// None here; on Linux the bus may fail.
    #[expect(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        reason = "Linux asks the bus here"
    )]
    pub async fn watch(&self) -> Result<StoreWatch, Error> {
        Ok(StoreWatch {
            store: Arc::new(Self {
                vault: Arc::clone(&self.vault),
                turn: Arc::clone(&self.turn),
                asking: Arc::clone(&self.asking),
                run: this_run(),
                call_timeout: self.call_timeout,
                look: self.look,
            }),
        })
    }

    /// Stores `secrets` as the sign-in of `account`, in the place of the one there, and reads it back.
    ///
    /// A refresh token alone never takes the place of a sign-in with a client secret, which nobody could bring
    /// back.
    ///
    /// # Errors
    ///
    /// [`Error::Locked`] when the store, or the item there, is; [`Error::NoKeyring`]; [`Error::Dismissed`] when the
    /// user refused; [`Error::Cancelled`] when `cancel` completed first (it may still be stored, also
    /// after the user is asked); [`Error::OtherClient`] and [`Error::UnknownForm`] when `secrets` are a token alone and the item there is
    /// another form; [`Error::Protocol`] when the item does not hold them afterwards; [`Error::NoService`],
    /// [`Error::TimedOut`] or [`Error::Refused`] when the system fails.
    pub async fn store(
        &self,
        account: &AccountKey,
        label: &ItemLabel,
        secrets: &SignInSecrets,
        cancel: impl Future<Output = ()>,
    ) -> Result<(), Error> {
        let before_prompt = |_| std::future::ready(());
        let secrets = (secrets, UnknownItem::Keep);
        self.store_telling(account, label, secrets, before_prompt, cancel)
            .await
    }

    /// [`SecretStore::store`], which runs `before_prompt` to its end before the user is asked. The question outlives
    /// this call when it is cancelled, and the sign-in is stored should the user allow it later, for as long as
    /// [`SecretStore::may_still_ask`] says so. With the secrets goes what becomes of an item of an unknown form.
    ///
    /// # Errors
    ///
    /// Those of [`SecretStore::store`]; never [`Error::UnknownForm`] with [`UnknownItem::Replace`].
    pub async fn store_telling<F, D>(
        &self,
        account: &AccountKey,
        label: &ItemLabel,
        secrets: (&SignInSecrets, UnknownItem),
        before_prompt: F,
        cancel: impl Future<Output = ()>,
    ) -> Result<(), Error>
    where
        F: FnOnce(PromptOwner) -> D,
        D: Future<Output = ()>,
    {
        self.store_with(Some(before_prompt), account, label, secrets, cancel)
            .await
    }

    /// [`SecretStore::store`] for work the user did not start: where the system wants to ask them, nothing is shown
    /// and the call fails with [`Error::PromptNeeded`].
    ///
    /// # Errors
    ///
    /// [`Error::PromptNeeded`] as above, and those of [`SecretStore::store`] but [`Error::Dismissed`].
    pub async fn store_without_prompt(
        &self,
        account: &AccountKey,
        label: &ItemLabel,
        secrets: &SignInSecrets,
        cancel: impl Future<Output = ()>,
    ) -> Result<(), Error> {
        let none = None::<fn(PromptOwner) -> std::future::Ready<()>>;
        let secrets = (secrets, UnknownItem::Keep);
        self.store_with(none, account, label, secrets, cancel).await
    }

    async fn store_with<F, D>(
        &self,
        before_prompt: Option<F>,
        account: &AccountKey,
        label: &ItemLabel,
        (secrets, unknown): (&SignInSecrets, UnknownItem),
        cancel: impl Future<Output = ()>,
    ) -> Result<(), Error>
    where
        F: FnOnce(PromptOwner) -> D,
        D: Future<Output = ()>,
    {
        let change = {
            let (account, label) = (account.clone(), label.clone());
            let (text, has_client) = (secrets.item().clone(), secrets.has_client());
            move |vault: &dyn Vault, ask| {
                if !has_client {
                    keeps_a_client(vault, &account, unknown)?;
                }
                vault.write(&account, &label, &text, ask)?;
                match vault.read(&account)? {
                    Some(there) if same(there.expose_secret(), text.expose_secret()) => Ok(()),
                    _ => Err(Error::Protocol("the stored item does not hold the sign-in")),
                }
            }
        };
        cancellable(cancel, async {
            let quiet = change.clone();
            match self.quietly(move |vault| quiet(vault, Ask::Never)).await {
                Err(Error::PromptNeeded) => {}
                done => return done,
            }
            let before_prompt = before_prompt.ok_or(Error::PromptNeeded)?;
            let owner = self.run.as_ref().map_err(|_| no_random())?;
            before_prompt(owner.clone()).await;
            self.asking(move |vault| change(vault, Ask::Allowed)).await
        })
        .await
    }

    /// Whether a question of `owner` may still be answered: this program still asks it. `false` is final, as the
    /// question of a program that has ended went with it.
    ///
    /// # Errors
    ///
    /// None here; on Linux the bus may fail.
    #[expect(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        reason = "Linux asks the bus here"
    )]
    pub async fn may_still_ask(&self, owner: &PromptOwner) -> Result<bool, Error> {
        let ours = self.run.as_ref().is_ok_and(|run| run == owner);
        Ok(ours && self.asking.load(Ordering::Acquire) > 0)
    }

    /// The stored sign-in of `account`, or `None` when there is none. Never asks the user.
    ///
    /// # Errors
    ///
    /// [`Error::Locked`] when the store is locked or the item cannot be read without asking;
    /// [`Error::UnknownForm`] when it is not in a form this version knows, or not whole; [`Error::NoKeyring`],
    /// [`Error::NoService`], [`Error::TimedOut`], [`Error::Protocol`] or [`Error::Refused`] when the system fails.
    pub async fn read(&self, account: &AccountKey) -> Result<Option<SignInSecrets>, Error> {
        let account = account.clone();
        let text = self.quietly(move |vault| vault.read(&account)).await?;
        text.map(SignInSecrets::parse).transpose()
    }

    /// Deletes the stored sign-in of `account` and returns how many items it found.
    ///
    /// # Errors
    ///
    /// [`Error::Locked`]; [`Error::NoKeyring`]; [`Error::Dismissed`]; [`Error::Cancelled`] when `cancel` completed
    /// first and it is still there; [`Error::NoService`], [`Error::TimedOut`] or [`Error::Refused`] when the system
    /// fails.
    pub async fn delete(
        &self,
        account: &AccountKey,
        cancel: impl Future<Output = ()>,
    ) -> Result<usize, Error> {
        self.delete_with(Ask::Allowed, account, cancel).await
    }

    /// [`SecretStore::delete`] for work the user did not start: where the system wants to ask them, nothing is shown
    /// and the call fails with [`Error::PromptNeeded`].
    ///
    /// # Errors
    ///
    /// [`Error::PromptNeeded`] as above, and those of [`SecretStore::delete`] but [`Error::Dismissed`].
    pub async fn delete_without_prompt(
        &self,
        account: &AccountKey,
        cancel: impl Future<Output = ()>,
    ) -> Result<usize, Error> {
        self.delete_with(Ask::Never, account, cancel).await
    }

    async fn delete_with(
        &self,
        ask: Ask,
        account: &AccountKey,
        cancel: impl Future<Output = ()>,
    ) -> Result<usize, Error> {
        let outcome = cancellable(cancel, async {
            let quiet = account.clone();
            let done = self
                .quietly(move |vault| vault.delete(&quiet, Ask::Never))
                .await;
            if ask == Ask::Never || !matches!(done, Err(Error::PromptNeeded)) {
                return done;
            }
            let account = account.clone();
            self.asking(move |vault| vault.delete(&account, Ask::Allowed))
                .await
        })
        .await;
        if matches!(outcome, Err(Error::Cancelled)) {
            // It may have been done after all.
            let account = account.clone();
            if let Ok(None) = self.quietly(move |vault| vault.read(&account)).await {
                return Ok(1);
            }
        }
        outcome
    }
}

/// Fails when the item there holds a client secret, or may, which a token alone must not replace.
fn keeps_a_client(
    vault: &dyn Vault,
    account: &AccountKey,
    unknown: UnknownItem,
) -> Result<(), Error> {
    let there = vault
        .read(account)
        .and_then(|text| text.map(SignInSecrets::parse).transpose());
    match there {
        Ok(Some(there)) if there.has_client() => Err(Error::OtherClient),
        // Text that nobody can read holds no secret that anybody knows of.
        Ok(_) | Err(Error::Protocol(_)) => Ok(()),
        Err(Error::UnknownForm) if unknown == UnknownItem::Replace => Ok(()),
        Err(error) => Err(error),
    }
}

/// Compares two secrets in a time that says nothing of where they differ.
fn same(one: &str, other: &str) -> bool {
    let differs = one
        .bytes()
        .zip(other.bytes())
        .fold(0, |all, (a, b)| all | (a ^ b));
    one.len() == other.len() && differs == 0
}

/// A name for this run of the program, in the form a bus has on Linux: 128 bits that no other run has.
fn this_run() -> Result<PromptOwner, Error> {
    static RUN: std::sync::OnceLock<Option<PromptOwner>> = std::sync::OnceLock::new();
    RUN.get_or_init(|| {
        let mut id = [0; 16];
        getrandom::fill(&mut id).ok()?;
        PromptOwner::new(&format!("{:032x}", u128::from_ne_bytes(id)), ":1.0")
    })
    .clone()
    .ok_or_else(no_random)
}

fn no_random() -> Error {
    Error::Protocol("the system gives no random numbers")
}

/// What a blocking call came to. One that panicked says so; nothing of ours does.
fn joined<T>(done: Result<Result<T, Error>, tokio::task::JoinError>) -> Result<T, Error> {
    done.unwrap_or(Err(Error::Protocol("a call to the store did not end")))
}

async fn cancellable<T>(
    cancel: impl Future<Output = ()>,
    body: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    let body = Box::pin(body);
    let cancel = pin!(cancel);
    tokio::select! {
        biased;
        result = body => result,
        () = cancel => Err(Error::Cancelled),
    }
}

/// A watch of the store ([`SecretStore::watch`]).
#[derive(Debug)]
pub struct StoreWatch {
    store: Arc<SecretStore>,
}

impl StoreWatch {
    /// The changes from now on.
    #[must_use]
    pub fn changes(&self) -> StoreChanges {
        StoreChanges {
            store: Arc::clone(&self.store),
            looked: false,
            last: None,
        }
    }
}

/// The changes of the store since [`StoreWatch::changes`] gave it out.
#[derive(Debug)]
pub struct StoreChanges {
    store: Arc<SecretStore>,
    looked: bool,
    /// How it was when it was last looked at; `None`: it did not say.
    last: Option<Availability>,
}

impl StoreChanges {
    /// Waits until the store may have changed. The first look counts as a change once some time has passed: how it was
    /// before nobody knows.
    ///
    /// # Errors
    ///
    /// None here; on Linux the bus may have gone.
    pub async fn next(&mut self) -> Result<(), Error> {
        loop {
            tokio::time::sleep(self.store.look).await;
            let now = self.store.availability().await.ok();
            let before = std::mem::replace(&mut self.last, now);
            if !std::mem::replace(&mut self.looked, true) || before != now {
                return Ok(());
            }
        }
    }
}
