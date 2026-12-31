//! An account's own task: it loads the account's sign-in from the password store, checks the
//! account and reads its storage (DESIGN §5.5: at start, every 30 minutes, on request), and
//! stores the refresh tokens the provider rotates.
//!
//! # The identity comes first
//!
//! Every check renews the access token when it is due, then reads the account's identity from
//! the provider and compares it with the stored one before the token is used for anything
//! else (ARCHITECTURE §5, §8): another account's sign-in signs the account out
//! (`account_mismatch`, kept in the account file) and nothing of it is used; the same person
//! with another drive is taken without asking while the account has no folder, as there is nothing to
//! confuse then; with a folder the new drive is only noted, and neither read nor synced before the
//! user takes it (DESIGN §5.2). The session itself refuses a refresh whose ID token names another
//! account (`AccountMismatch`). A refresh token the provider rotates to is held in memory until the
//! session's identity check passed, and dropped when it does not: a personal account's ID token
//! cannot name the account, so before the check nothing proves the token is the account's.
//!
//! # Answers that stop the session
//!
//! An answer of the provider's that asking again cannot change signs the account out with its
//! reason, kept in the account file, and the session is dropped: the sign-in ended
//! (`sign_in_again`), another account, the organisation requires approval or a policy blocks
//! it, a permission is no longer granted, and any other refresh error Microsoft sends as a
//! client error (`invalid_client`, `unauthorized_client`). It is the session's own rule (see
//! `asya_drive_onedrive::Session`), applied here to what each stage returned. Offline, throttled
//! and server errors are waited out, doubling the wait each time.
//!
//! # The Google Drive API can be off
//!
//! A project whose Google Drive API is not on refuses every question about the drive, while the sign-in
//! is good. The account stays, says so, and is looked at again by itself: every 20 seconds while a window
//! shows it, as the user is likely switching the API on just then, else as seldom as after any failure.
//!
//! # Background work never prompts
//!
//! The task waits for a locked keyring instead of unlocking it, and the writer of rotated
//! sign-ins stores without a prompt: when the store asks to show one, the account reads as
//! "keyring locked" until the user deals with the store themselves (`crate::waiting`). A prompt
//! the writer then shows is let go of when the user starts something of their own with the store,
//! which would wait behind it, and shown again after it.
//!
//! # One session takes over from the other
//!
//! A refresh token may be good for one use only, and the newest one may be in memory alone: the store was
//! locked, or a request was under way when the task was stopped. So an account keeps its last session
//! ([`Account::last_session`]) also without a task, and a session loaded from the store takes over from it
//! before it asks for anything, and only then is the last one itself. A hand-over that is cut short leaves
//! the old one in its place, as does a store that does not answer. The session of a sign-in the user just
//! made has a token of its own and replaces it at once. When the account is signed out or removed it goes.
//!
//! # A stopped task writes nothing
//!
//! The task is stopped by whoever is about to change the account (a sign-in again, a sign-out),
//! under the state lock. Every change the task makes to the account goes through
//! [`Task::update`], which looks under the same lock whether it was stopped, so what an old
//! session found is never written over what stopped it.
//!
//! # A change of client id cut short
//!
//! A change of client id writes the new id, with the old one among `other_client_ids`, before
//! the new sign-in is stored, and removes the others after. If the daemon stopped in between,
//! or the store was cut short, the stored sign-in may be for either; when several changes were
//! cut short one after another, for any of them. The task tries the current id, and when
//! Microsoft's answer stops the session (but for another account's sign-in), each of the others,
//! and keeps the one that works. When none does, the account is signed out with the answer the
//! first one got, and keeps that one.
//!
//! The same can come from a prompt of the store's that a cancelled change left open: accepted late, it puts
//! that sign-in in the place of a newer one. It is one of the same person's, only of another client, so
//! the other ids are kept as long as such a prompt may be answered, and dropped after a check with a
//! sign-in that was read when none was left ([`crate::saving::none_left`]).
//!
//! At Google the stored sign-in names its client itself, as it holds the client's secret too: the other ids
//! only say which clients are the account's. Nothing is tried, and nothing is ever sent as another client than the one a token was given to.

use std::{
    fmt,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use asya_drive_gdrive::{ClientSecret, SignInTime};
use asya_drive_ipc::types::{PROVIDER_GOOGLE, StorageError};
use asya_drive_log::chain;
use asya_drive_onedrive::{self as onedrive, RefreshToken};
use asya_drive_secrets::{
    AccountKey, Availability, ClientSecrets, Error as StoreError, ExposeSecret as _, ItemLabel,
    OwnClient, SecretString, SignInSecrets, UnknownItem,
};
use tokio::sync::watch;
use tracing::{debug, info, warn};

use crate::{
    cancel::{Cancel, either},
    details::Known,
    errors::{self, missing_reason},
    feed,
    file::{AccountRecord, SignedInAt, SignedOut, SignedOutRecord, StoredStorage},
    provider::{ClientId, Error as ProviderError, Identity, Service, Session, Trouble},
    saving,
    shared::{Account, Live, Runtime, Shared},
    status::StoreBlock,
    syncing::{self, AccountSync},
    tree::AccountTree,
    waiting::{Before, StoreWait, after_error, backoff, is_final},
};

/// The newest refresh token the provider rotated to, waiting to be stored.
pub(crate) type Rotated = watch::Receiver<Option<Arc<SecretString>>>;

/// A session's rotation callback and the receiver of what it hands over.
pub(crate) fn rotation_channel() -> (impl Fn(&RefreshToken) + Send + Sync + 'static, Rotated) {
    let (sender, receiver) = watch::channel(None);
    let callback = move |token: &RefreshToken| {
        sender.send_replace(Some(Arc::new(SecretString::from(
            token.expose_secret().to_owned(),
        ))));
    };
    (callback, receiver)
}

/// A session that was just made, by a sign-in or from the stored one.
pub(crate) struct SignedIn {
    pub(crate) session: Session,
    /// The client its tokens are given to.
    pub(crate) client_id: ClientId,
    pub(crate) rotated: Rotated,
    /// The refresh token it was made with.
    pub(crate) refresh: SecretString,
}

/// The refresh token a session was made with, and the newest one it rotated to: what no error may show.
#[derive(Clone)]
pub(crate) struct Secrets {
    refresh: SecretString,
    rotated: Rotated,
}

impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Secrets").finish_non_exhaustive()
    }
}

impl Secrets {
    pub(crate) fn known(&self) -> Known {
        let mut known = Known::default();
        known.add(self.refresh.expose_secret());
        if let Some(newest) = self.rotated.borrow().as_ref() {
            known.add(newest.expose_secret());
        }
        known
    }
}

/// A session the task uses, with the writer storing what it rotates.
struct Held {
    session: Session,
    secrets: Secrets,
    /// Set once the session's identity check passed; the writer stores nothing before.
    verified: watch::Sender<bool>,
    /// Stops the writer; what it holds is dropped.
    writer: Cancel,
}

impl Held {
    /// The refresh tokens an error of this session might show.
    fn known(&self) -> Known {
        self.secrets.known()
    }
}

impl Drop for Held {
    /// A session given up takes its unstored rotations with it: they are either another
    /// account's, or of a session that is being replaced by one that stores its own.
    fn drop(&mut self) {
        self.writer.cancel();
    }
}

/// Starts the writer of the session's rotations; `verified` when its identity was checked
/// already (a sign-in that just compared it).
fn hold(
    shared: &Arc<Shared>,
    id: &str,
    signed_in: SignedIn,
    verified: bool,
    task: &Cancel,
) -> Held {
    let (sender, receiver) = watch::channel(verified);
    let writer = Cancel::new();
    shared.spawn(write_rotations(
        Arc::clone(shared),
        id.to_owned(),
        (signed_in.client_id, signed_in.rotated.clone()),
        receiver,
        [writer.clone(), task.clone()],
    ));
    let secrets = Secrets {
        refresh: signed_in.refresh,
        rotated: signed_in.rotated,
    };
    shared.with(|state| {
        if let Some(live) = state.account_mut(id) {
            live.secrets = Some(secrets.clone());
        }
    });
    Held {
        session: signed_in.session,
        secrets,
        verified: sender,
        writer,
    }
}

/// What the tasks of an account or a library are started with.
struct Tasks {
    id: String,
    runtime: Runtime,
    tree: Arc<AccountTree>,
    sync: Arc<AccountSync>,
}

impl Tasks {
    /// Ends those `live` has, and notes the new ones.
    fn of(live: &mut Live, runtime: Runtime) -> Self {
        end(live);
        live.runtime = Some(runtime.clone());
        Self {
            id: live.record.id.clone(),
            runtime,
            tree: Arc::clone(&live.tree),
            sync: Arc::clone(&live.sync),
        }
    }

    /// Runs the change feed and the host of the engine.
    fn spawn(self, shared: &Arc<Shared>) {
        let Self {
            id,
            runtime,
            tree,
            sync,
        } = self;
        shared.spawn(feed::run(
            Arc::clone(shared),
            id.clone(),
            runtime.clone(),
            Arc::clone(&tree),
        ));
        shared.spawn(syncing::host::run(
            Arc::clone(shared),
            id,
            runtime,
            tree,
            sync,
        ));
    }
}

/// Starts account `id`'s task, with a session when a sign-in just made one (its identity
/// checked), and the tasks of its libraries; stops those there were. Nothing starts for an account being added or
/// signed out: checked under the state lock, so a sign-out that begins at the same time either sees the new
/// task (and stops it) or prevents it.
pub(crate) fn start(shared: &Arc<Shared>, id: &str, signed_in: Option<SignedIn>) {
    let runtime = Runtime::new();
    let started = shared.change(id, |state| {
        let live = state.account_mut(id).filter(|live| live.startable())?;
        live.checking = false;
        if let Some(signed_in) = &signed_in {
            live.last_session = Some(signed_in.session.clone());
        }
        let mut all = vec![Tasks::of(&mut live.live, runtime.clone())];
        let below = state.libraries.iter_mut();
        let below = below.filter(|library| library.account == id && !library.live.signing_out);
        all.extend(below.map(|library| Tasks::of(&mut library.live, runtime.of_library())));
        Some(all)
    });
    let Some(started) = started else {
        debug!(account = %id, "an account's task is not started: it is being added, signed out or removed");
        return;
    };
    for tasks in started {
        tasks.spawn(shared);
    }
    let held = signed_in.map(|signed_in| hold(shared, id, signed_in, true, &runtime.stop));
    shared.spawn(run(Arc::clone(shared), id.to_owned(), runtime, held));
}

/// Starts the tasks of library `id`, which was just added or is still there after all. While those of its account do not
/// run nothing starts: they start it with them.
pub(crate) fn start_library(shared: &Arc<Shared>, id: &str) {
    let started = shared.change(id, |state| {
        let account = state.library(id)?.account.clone();
        let of_account = state.account(&account)?.runtime.as_ref()?.of_library();
        let library = state.library_mut(id);
        let library = library.filter(|library| !library.live.signing_out)?;
        Some(Tasks::of(&mut library.live, of_account))
    });
    if let Some(tasks) = started {
        tasks.spawn(shared);
    }
}

/// Stops account `id`'s task and its writer of rotated sign-ins, and the tasks of its libraries; a rotation not stored
/// yet is dropped (the account is being signed out, or signed in again).
///
/// With it stops a check it is in the middle of. Under the state lock, where the task marks a check as running only when
/// it was not stopped: no mark outlives it.
pub(crate) fn stop(shared: &Shared, id: &str) {
    shared.change(id, |state| {
        let live = state.account_mut(id)?;
        live.checking = false;
        end(&mut live.live);
        for library in &mut state.libraries {
            if library.account == id {
                end(&mut library.live);
            }
        }
        Some(())
    });
}

/// Stops the tasks `live` has.
pub(crate) fn end(live: &mut Live) {
    if let Some(runtime) = live.runtime.take() {
        runtime.stop.cancel();
    }
}

/// Waits for `delay` (forever with `None`), a wake-up or the stop; `false` when stopped.
async fn wait(runtime: &Runtime, shared: &Shared, delay: Option<Duration>) -> bool {
    let sleep = async {
        match delay {
            Some(delay) => tokio::time::sleep(delay).await,
            None => std::future::pending().await,
        }
    };
    tokio::select! {
        () = sleep => true,
        () = runtime.wake.notified() => true,
        () = either(&runtime.stop, &shared.stop) => false,
    }
}

/// How loading the sign-in went.
enum Loaded {
    /// The session, of the client in its `client_id`: at Google that may be another one than the
    /// account's, after a change of client that was cut short.
    Session(SignedIn),
    /// The password store did not give it: its state (`None`: it answered, and holds no sign-in
    /// for the account), and the text behind **Show details**.
    Refused(Option<StoreBlock>, String),
    /// The client could not be made (a failure on this computer).
    Failed(ProviderError),
}

/// What the task does next.
enum Next {
    /// Look again at once (a session was loaded, or the client id swapped).
    Again,
    /// Wait for this long, for a wake-up or the stop; `None`: no time limit.
    Wait(Option<Duration>),
    /// Wait until the password store may give the sign-in, at most this long; with where it
    /// stood before it was asked.
    WaitForStore(Before, StoreWait, Duration),
    /// Wait until the Google Drive API may be on, at most this long.
    WaitForApi(Duration),
    /// The task ends.
    Stop,
}

/// An account's task.
struct Task {
    shared: Arc<Shared>,
    id: String,
    runtime: Runtime,
    /// The account's session, once loaded.
    held: Option<Held>,
    /// Failures in a row, for the waits after them.
    failures: u32,
    /// How many of the other client ids were tried after the current one's sign-in was
    /// refused.
    tried_others: usize,
    /// The sign-in was read from the store when no prompt was left that could replace it there.
    settled: bool,
    /// The client id tried first, and why its sign-in was refused.
    first_refusal: Option<(ClientId, SignedOutRecord)>,
}

async fn run(shared: Arc<Shared>, id: String, runtime: Runtime, held: Option<Held>) {
    Task {
        shared,
        id,
        runtime,
        held,
        failures: 0,
        tried_others: 0,
        settled: false,
        first_refusal: None,
    }
    .run()
    .await;
}

impl Task {
    async fn run(mut self) {
        loop {
            if self.runtime.stop.is_cancelled() || self.shared.stop.is_cancelled() {
                return;
            }
            let Some(record) = self
                .shared
                .with(|state| state.account(&self.id).map(Account::to_record))
            else {
                return;
            };
            let next = if record.signed_out.is_some() {
                self.held = None;
                self.take_back();
                self.update(|live| {
                    live.last_session = None;
                    live.secrets = None;
                });
                if !self.shared.offers(record.service()) {
                    // Signing in again would not help, and the account says so.
                    self.update(|live| live.last_error = Some(StorageError::ProviderNotOffered));
                }
                Next::Wait(None)
            } else if self.held.is_some() {
                self.check(&record).await
            } else {
                self.load(&record).await
            };
            let go_on = match next {
                Next::Again => true,
                Next::Wait(delay) => wait(&self.runtime, &self.shared, delay).await,
                Next::WaitForStore(mut before, what, delay) => tokio::select! {
                    () = before.wait(&self.shared, what, delay, std::future::pending()) => true,
                    () = self.runtime.wake.notified() => true,
                    () = either(&self.runtime.stop, &self.shared.stop) => false,
                },
                Next::WaitForApi(limit) => self.wait_for_api(limit).await,
                Next::Stop => false,
            };
            if !go_on {
                return;
            }
        }
    }

    /// Waits until the Google Drive API may be on: until a wake-up, for `limit`, or for the time between
    /// two looks while a window shows the account. `false` when stopped.
    async fn wait_for_api(&self, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        let look = self.shared.env.timing.api_look;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            tokio::select! {
                () = tokio::time::sleep(look.min(left)) => {}
                () = self.runtime.wake.notified() => return true,
                () = either(&self.runtime.stop, &self.shared.stop) => return false,
            }
            if Instant::now() >= until || self.shared.with(|state| state.shows(&self.id)) {
                return true;
            }
        }
    }

    /// Changes the account with `f`, unless the task was stopped or the account is gone: `None`
    /// then, and nothing was changed.
    fn update<T>(&self, f: impl FnOnce(&mut Account) -> T) -> Option<T> {
        self.shared
            .update_account(&self.id, |live| {
                // Whoever stops the task does it under this lock: see `stop`.
                (!self.runtime.stop.is_cancelled()).then(|| f(live))
            })
            .flatten()
    }

    /// Lets the change feeds and the sync engines of the account and its libraries use the session, whose identity check
    /// passed; not the account's own while its drive is not the one its folder was synced with.
    fn hand_over(&self, session: &Session) {
        let (is_replaced, libraries) = self.shared.with(|state| {
            let own = state.account(&self.id);
            let below = state.libraries_of(&self.id);
            (
                own.is_none_or(|live| live.own.replaced_by.is_some()),
                below
                    .map(|library| library.live.record.id.clone())
                    .collect::<Vec<_>>(),
            )
        });
        let give = |to: &watch::Sender<Option<Session>>| {
            to.send_if_modified(|given| {
                let new = given.is_none();
                if new {
                    *given = Some(session.clone());
                }
                new
            })
        };
        let mut given = Vec::new();
        if is_replaced {
            self.take_back_own();
        } else if give(&self.runtime.session) {
            given.push(self.id.clone());
        }
        if give(&self.runtime.of_libraries) {
            given.extend(libraries);
        }
        for id in given {
            // Until now what was wrong with the check was what the tree showed.
            self.shared
                .emit(asya_drive_ipc::Event::FolderTreeChanged(id));
        }
    }

    /// Takes the session back from the change feeds: it is given up.
    fn take_back(&self) {
        self.take_back_own();
        self.runtime
            .of_libraries
            .send_if_modified(|given| given.take().is_some());
    }

    /// Takes it back from the account's own feed and engine alone.
    fn take_back_own(&self) {
        self.runtime
            .session
            .send_if_modified(|given| given.take().is_some());
    }

    /// The wait after one more failure.
    fn next_backoff(&mut self) -> Duration {
        let delay = backoff(&self.shared, self.failures);
        self.failures = self.failures.saturating_add(1);
        delay
    }

    /// Makes `session` the account's last one, after it has taken over from the one before; `false` when the
    /// task was stopped, and then that one still is.
    async fn succeed(&self, session: &Session) -> bool {
        let before = self
            .shared
            .with(|state| state.account(&self.id)?.last_session.clone());
        if let Some(before) = before {
            tokio::select! {
                () = session.take_over(&before) => {}
                () = either(&self.runtime.stop, &self.shared.stop) => return false,
            }
        }
        self.update(|live| live.last_session = Some(session.clone()))
            .is_some()
    }

    /// Loads the sign-in from the password store.
    async fn load(&mut self, record: &AccountRecord) -> Next {
        let before = self.shared.before();
        let read = async {
            // In this order: what is read after the last prompt is over stays.
            let settled = saving::none_left(&self.shared, &self.id).await;
            (settled, load(&self.shared, record).await)
        };
        let (settled, loaded) = tokio::select! {
            read = read => read,
            () = either(&self.runtime.stop, &self.shared.stop) => return Next::Stop,
        };
        self.settled = settled;
        match loaded {
            Loaded::Session(signed_in) => {
                if signed_in.client_id != record.client_id {
                    // The change to the account's client was cut short before its sign-in was stored.
                    let client_id = signed_in.client_id.clone();
                    let kept = self.update(|live| {
                        live.own.settle_client(client_id);
                        // It is of the client that was not kept.
                        live.own.project = None;
                    });
                    if kept.is_none() {
                        return Next::Stop;
                    }
                    self.shared.persist_or_log().await;
                }
                if !self.succeed(&signed_in.session).await {
                    return Next::Stop;
                }
                self.held = Some(hold(
                    &self.shared,
                    &self.id,
                    signed_in,
                    false,
                    &self.runtime.stop,
                ));
                Next::Again
            }
            Loaded::Refused(None, details) => {
                let known = self.update(|live| {
                    let known = live.token_missing;
                    live.store_refused(None, details);
                    known
                });
                let Some(known) = known else {
                    return Next::Stop;
                };
                if !known {
                    info!(account = %self.id, "the password store holds no sign-in an account can use; it shows as signed out");
                }
                // It may come back with its keyring (opened, or made the default again): any
                // change of the store looks again, as does Try again, and a look now and then
                // for a store that announces nothing.
                Next::WaitForStore(before, StoreWait::Change, self.shared.env.timing.retry_max)
            }
            Loaded::Refused(Some(block), details) => {
                if self
                    .update(|live| live.store_refused(Some(block), details))
                    .is_none()
                {
                    return Next::Stop;
                }
                let what = if block == StoreBlock::Locked {
                    StoreWait::Unlocked
                } else {
                    StoreWait::Change
                };
                Next::WaitForStore(before, what, self.next_backoff())
            }
            Loaded::Failed(ProviderError::NotOffered) => {
                info!(account = %self.id, "this daemon does not work with the account's provider; the account is left as it is");
                let shown =
                    self.update(|live| live.last_error = Some(StorageError::ProviderNotOffered));
                if shown.is_none() {
                    return Next::Stop;
                }
                // Only another daemon changes that.
                Next::Wait(None)
            }
            Loaded::Failed(error) => {
                warn!(account = %self.id, error = %chain(&error), "cannot set up the sign-in of an account");
                let shown = self.update(|live| live.last_error = Some(StorageError::Provider));
                if shown.is_none() {
                    return Next::Stop;
                }
                Next::Wait(Some(self.next_backoff()))
            }
        }
    }

    /// Renews the token when due, checks the account's identity, then reads its storage.
    async fn check(&mut self, record: &AccountRecord) -> Next {
        let Some(held) = &self.held else {
            return Next::Again;
        };
        let session = held.session.clone();
        let verified = held.verified.clone();
        let mut access = Known::default();
        let begun = self.update(|live| {
            live.store_answered();
            live.checking = true;
        });
        if begun.is_none() {
            return Next::Stop;
        }
        let outcome = tokio::select! {
            outcome = check(&session, &record.identity, &verified, &mut access) => outcome,
            () = either(&self.runtime.stop, &self.shared.stop) => return Next::Stop,
        };
        // The identity first, whatever became of the quota: the feed reads its drive.
        let storage = match outcome {
            Ok((None, storage)) => {
                // The drive of before is there again.
                let back = self.update(|live| live.own.replaced_by.take().is_some());
                match back {
                    None => return Next::Stop,
                    Some(true) => self.shared.persist_or_log().await,
                    Some(false) => {}
                }
                storage
            }
            Ok((Some(identity), storage)) => {
                if !self.take_identity(record, identity).await {
                    return Next::Stop;
                }
                storage
            }
            Err(error) => Err(error),
        };
        let error = match storage {
            Ok(storage) => {
                let settled = self.settled;
                let written = self.update(|live| {
                    // Of a drive the user did not take yet this is not the account's.
                    if live.own.replaced_by.is_none() {
                        live.own.storage = Some(storage);
                    }
                    if settled && live.own.prompts.is_empty() {
                        live.own.other_client_ids.clear();
                    }
                    let was_off = std::mem::take(&mut live.api_off);
                    let had_failed = live.last_error.take().is_some() || was_off;
                    live.retry_at = None;
                    ended(live);
                    had_failed
                });
                let Some(had_failed) = written else {
                    return Next::Stop;
                };
                self.hand_over(&session);
                if had_failed {
                    // Whatever the engine waited for is over too.
                    self.shared.with(|state| {
                        if let Some(live) = state.account(&self.id) {
                            live.sync.look();
                        }
                        for library in state.libraries_of(&self.id) {
                            library.live.sync.look();
                        }
                    });
                }
                self.shared.persist_or_log().await;
                self.failures = 0;
                self.tried_others = 0;
                self.first_refusal = None;
                return Next::Wait(Some(self.shared.env.timing.refresh));
            }
            Err(error) => error,
        };
        if error.is_api_off() {
            return self.api_is_off();
        }
        let error = error.with_known_account(&record.identity);
        let Some(reason) = error.signed_out(session.is_stopped().await) else {
            if *verified.borrow() {
                self.hand_over(&session);
            }
            return self.wait_out(&error, ended);
        };
        // Taken now, so it knows what the session rotated to in this check.
        let mut known = access;
        self.take_back();
        if let Some(held) = self.held.take() {
            known.extend(held.known());
        }
        let details = errors::signed_out(&error, &record.client_id, &known);
        let mut refusal = SignedOutRecord::new(reason, &details);
        refusal.expiry = error.expiry();
        refusal.client_problem = error.client_problem().map(str::to_owned);
        self.refused(record, &error, refusal).await
    }

    /// The Google Drive API is off: said, and looked at again by itself. Nothing reads the drive
    /// meanwhile.
    fn api_is_off(&mut self) -> Next {
        self.take_back();
        let is_new = self.update(|live| {
            live.last_error = None;
            live.retry_at = None;
            ended(live);
            !std::mem::replace(&mut live.api_off, true)
        });
        match is_new {
            None => return Next::Stop,
            Some(true) => {
                info!(account = %self.id, "the Google Drive API is off for the account's project; looking again by itself");
                self.shared
                    .emit(asya_drive_ipc::Event::FolderTreeChanged(self.id.clone()));
            }
            Some(false) => {}
        }
        Next::WaitForApi(self.next_backoff())
    }

    /// Stores the identity the provider gives the account now; `false` when the task was stopped.
    async fn take_identity(&self, record: &AccountRecord, identity: Identity) -> bool {
        if !identity.same_account(&record.identity) {
            info!(account = %self.id, "the account's drive was replaced; only an account without a folder takes the new one");
        }
        let Some(moved) = self.update(|live| live.set_identity(identity)) else {
            return false;
        };
        let is_replaced = self.shared.with(|state| {
            state
                .account(&self.id)
                .is_some_and(|live| live.own.replaced_by.is_some())
        });
        if is_replaced {
            // Nothing reads the new drive before the user takes it.
            self.take_back_own();
        }
        if moved {
            self.runtime.feed_wake.notify_one();
            self.shared
                .emit(asya_drive_ipc::Event::FolderTreeChanged(self.id.clone()));
        }
        self.shared.persist_or_log().await;
        true
    }

    /// The provider's answer `error` stopped the session, for the reason in `refusal`: another client
    /// id is tried when the sign-in may be for one, otherwise the account is signed out.
    async fn refused(
        &mut self,
        record: &AccountRecord,
        error: &ProviderError,
        refusal: SignedOutRecord,
    ) -> Next {
        let id = self.id.clone();
        let reason = refusal.reason;
        // A stored sign-in at Google names its client: there is no other to try.
        let may_be_anothers =
            record.service() == Service::OneDrive && reason != SignedOut::AccountMismatch;
        if may_be_anothers && self.tried_others < record.other_client_ids.len() {
            info!(account = %id, code = error.code(), "the sign-in did not work with this client id; trying another it may be for");
            self.tried_others += 1;
            self.first_refusal
                .get_or_insert((record.client_id.clone(), refusal));
            let swapped = self.update(|live| {
                let record = &mut live.own;
                if !record.other_client_ids.is_empty() {
                    let next = record.other_client_ids.remove(0);
                    let refused = std::mem::replace(&mut record.client_id, next);
                    record.other_client_ids.push(refused);
                }
                live.checking = false;
            });
            if swapped.is_none() {
                return Next::Stop;
            }
            self.shared.persist_or_log().await;
            return Next::Again;
        }
        let (client_id, refusal) = match self.first_refusal.take() {
            // None of the ids worked: the first one's answer is the account's.
            Some(first) if reason != SignedOut::AccountMismatch => first,
            _ => (record.client_id.clone(), refusal),
        };
        self.tried_others = 0;
        let written = self.update(|live| {
            let record = &mut live.own;
            let refused = std::mem::replace(&mut record.client_id, client_id);
            if record.prompts.is_empty() {
                record.other_client_ids.clear();
            } else if refused != record.client_id {
                // One of them may still be accepted, and is known by its id then.
                let kept = |id: &ClientId| *id != record.client_id;
                record.other_client_ids.retain(kept);
                record.other_client_ids.push(refused);
            }
            record.signed_out = Some(refusal);
            live.last_error = None;
            live.api_off = false;
            live.retry_at = None;
            ended(live);
        });
        if written.is_none() {
            return Next::Stop;
        }
        info!(account = %id, code = error.code(), ?reason, "the account is signed out; its sign-in is not used again");
        self.shared.persist_or_log().await;
        Next::Again
    }

    /// An error that asking again may change: shown, and waited out.
    fn wait_out(&mut self, error: &ProviderError, ended: impl FnOnce(&mut Account)) -> Next {
        let (last_error, delay, throttled) = match error.trouble() {
            Trouble::Offline => (StorageError::Offline, self.next_backoff(), false),
            // Never sooner than the doubling wait: the client already waited out the short
            // times the provider asked for, a few times, before it gave up.
            Trouble::Throttled(retry_after) => (
                StorageError::Throttled,
                retry_after
                    .unwrap_or(self.shared.env.timing.throttled)
                    .max(self.next_backoff()),
                true,
            ),
            _ => (StorageError::Provider, self.next_backoff(), false),
        };
        debug!(account = %self.id, error = %chain(error), "the account's check failed");
        let shown = self.update(|live| {
            live.last_error = Some(last_error);
            // Nothing asks the provider before the time it gave, `CheckNow` included.
            live.retry_at = throttled.then(|| Instant::now() + delay);
            ended(live);
        });
        if shown.is_none() {
            return Next::Stop;
        }
        Next::Wait(Some(delay))
    }
}

/// Records that a check ended now.
fn ended(live: &mut Account) {
    live.checking = false;
    live.last_check = Some(Instant::now());
}

/// Renews the access token when due, reads the identity, compares it, then reads the storage.
/// Adds the access token it uses to `known`, and marks the session `verified` once the identity
/// matched. Returns the storage, or why it could not be read, and the identity when the provider gives it
/// differently from the stored one (the same account with a changed e-mail address or name, or the same
/// person with a new drive).
async fn check(
    session: &Session,
    stored: &Identity,
    verified: &watch::Sender<bool>,
    known: &mut Known,
) -> Result<(Option<Identity>, Result<StoredStorage, ProviderError>), ProviderError> {
    known.add(session.access_token().await?.expose_secret());
    let identity = session.identity().await?;
    stored.ensure_same_user(&identity)?;
    verified.send_replace(true);
    let storage = session.storage(crate::unix_now()).await;
    let has_changed = identity != *stored;
    Ok((has_changed.then_some(identity), storage))
}

/// Loads the account's sign-in and builds its session.
async fn load(shared: &Arc<Shared>, record: &AccountRecord) -> Loaded {
    let refused = |block, error: Option<&StoreError>| {
        Loaded::Refused(block, errors::store_state(block, error))
    };
    let Ok(key) = AccountKey::new(record.id.as_str()) else {
        // An account id is always 32 hexadecimal digits, which is a valid key.
        return refused(None, None);
    };
    if !shared.offers(record.service()) {
        // Nothing would be done with the sign-in, so the password store is left alone.
        return Loaded::Failed(ProviderError::NotOffered);
    }
    let store = &shared.env.store;
    let mut found = store.read(&key).await;
    if matches!(found, Ok(None) | Err(StoreError::NoKeyring)) {
        // Nothing found: the store may only be showing no keyring, or not the default one.
        match store.availability().await {
            // It may have opened its keyring since the search: only a search made after it said
            // so proves that nothing is there.
            Ok(Availability::Unlocked) => found = store.read(&key).await,
            Ok(Availability::Locked | Availability::NoKeyring) => {
                return refused(Some(StoreBlock::Locked), None);
            }
            Ok(Availability::NoDefaultKeyring) => {
                return refused(Some(StoreBlock::NoDefaultKeyring), None);
            }
            Err(error) => {
                let block = StoreBlock::Missing(missing_reason(&error));
                return refused(Some(block), Some(&error));
            }
        }
    }
    let secrets = match found {
        Ok(Some(secrets)) => secrets,
        Ok(None) => return refused(None, None),
        // The store answered; what it holds cannot be used, and only signing in again helps.
        Err(error @ StoreError::UnknownForm) => return refused(None, Some(&error)),
        // Closed again already: as good as locked, and the next change looks again.
        Err(StoreError::Locked | StoreError::NoKeyring) => {
            return refused(Some(StoreBlock::Locked), None);
        }
        Err(error) => {
            debug!(account = %record.id, error = %chain(&error), "cannot read an account's sign-in");
            let block = StoreBlock::Missing(missing_reason(&error));
            return refused(Some(block), Some(&error));
        }
    };
    match &record.client_id {
        ClientId::Microsoft(client_id) => onedrive_session(shared, record, *client_id, &secrets),
        ClientId::Google(_) => google_session(shared, record, &secrets),
    }
}

/// The client of an account at Google, as the password store names it.
pub(crate) fn own_client(id: &asya_drive_gdrive::ClientId) -> OwnClient<'_> {
    OwnClient {
        provider: PROVIDER_GOOGLE,
        id: id.as_str(),
    }
}

/// The client of `ids` that `secrets` are of, and what they hold for it. A change of client that was cut
/// short leaves an account several, of which the password store has one.
pub(crate) fn client_in<'i, 's>(
    secrets: &'s SignInSecrets,
    mut ids: impl Iterator<Item = &'i asya_drive_gdrive::ClientId>,
) -> Option<(&'i asya_drive_gdrive::ClientId, ClientSecrets<'s>)> {
    ids.find_map(|id| Some((id, secrets.of_client(own_client(id)).ok()?)))
}

/// The session of the sign-in `secrets` of an account at Microsoft.
fn onedrive_session(
    shared: &Shared,
    record: &AccountRecord,
    client_id: onedrive::ClientId,
    secrets: &SignInSecrets,
) -> Loaded {
    // What was given to a client with a secret is never sent as this one's.
    let token = match secrets.refresh_token_alone() {
        Ok(token) => token.clone(),
        Err(error) => return Loaded::Refused(None, errors::store_state(None, Some(&error))),
    };
    let Identity::OneDrive(identity) = &record.identity else {
        // The account file is not read when the two are not of one provider.
        return Loaded::Failed(ProviderError::NotOffered);
    };
    let (callback, rotated) = rotation_channel();
    let refresh = RefreshToken::new(token.expose_secret().to_owned());
    let session = shared.env.microsoft.client(client_id).and_then(|oauth| {
        onedrive::Session::from_refresh_token(oauth, &client_id, refresh, identity, callback)
    });
    match session {
        Ok(session) => Loaded::Session(SignedIn {
            session: Session::OneDrive(session),
            client_id: record.client_id.clone(),
            rotated,
            refresh: token,
        }),
        Err(error) => Loaded::Failed(error.into()),
    }
}

/// The session of the sign-in `secrets` of an account at Google: with the client the item is of, which
/// is the account's or one it had before a change that was cut short. Nothing is sent.
fn google_session(shared: &Shared, record: &AccountRecord, secrets: &SignInSecrets) -> Loaded {
    let clients = std::iter::once(&record.client_id).chain(&record.other_client_ids);
    let Some((id, own)) = client_in(secrets, clients.filter_map(ClientId::google)) else {
        let error = StoreError::OtherClient;
        return Loaded::Refused(None, errors::store_state(None, Some(&error)));
    };
    let Some(google) = &shared.google else {
        return Loaded::Failed(ProviderError::NotOffered);
    };
    let secret = ClientSecret::new(own.client_secret.expose_secret().to_owned());
    let refresh = RefreshToken::new(own.refresh_token.expose_secret().to_owned());
    // Without the time only the reason of a sign-in that ended is less exact.
    let time = record.signed_in.map_or(
        SignInTime {
            at: std::time::UNIX_EPOCH,
            ends: None,
        },
        SignedInAt::time,
    );
    let (callback, rotated) = rotation_channel();
    let session = google
        .client(id.clone(), secret)
        .map_err(ProviderError::from)
        .and_then(|client| {
            let google = google.as_ref();
            Session::of_saved_google(google, client, refresh, &record.identity, time, callback)
        });
    match session {
        Ok(session) => Loaded::Session(SignedIn {
            session,
            client_id: ClientId::Google(id.clone()),
            rotated,
            refresh: own.refresh_token.clone(),
        }),
        Err(error) => Loaded::Failed(error),
    }
}

/// Numbers the writers, so one clears only the "keyring locked" it set.
static WRITERS: AtomicU64 = AtomicU64::new(1);

/// Stores each refresh token the provider rotates to, the newest first, once the session's
/// identity check passed (`verified`): one store at a time for the account, never with a prompt
/// (a store that wants one shows the account as "keyring locked" until the user deals with the
/// store), waiting for a locked keyring, and retrying failures. Ends when either of `stops` is
/// cancelled or the daemon stops; a token not stored by then is dropped (the account is signed
/// out, signed in again, or the session was given up). Nothing is stored for an account being
/// signed out: checked under the account's secret lock, which the sign-out holds while it
/// deletes and until the record is gone.
async fn write_rotations(
    shared: Arc<Shared>,
    id: String,
    (client_id, mut rotated): (ClientId, Rotated),
    mut verified: watch::Receiver<bool>,
    stops: [Cancel; 2],
) {
    let writer = WRITERS.fetch_add(1, Ordering::Relaxed);
    let of = (&client_id, &mut rotated);
    write(&shared, &id, of, &mut verified, &stops, writer).await;
    unblock(&shared, &id, writer);
}

/// The account `id` does not show as "keyring locked" for `writer` any more.
fn unblock(shared: &Shared, id: &str, writer: u64) {
    shared.update_account(id, |live| {
        if live.writes_blocked == Some(writer) {
            live.writes_blocked = None;
        }
    });
}

/// What the password store is to have once `client_id`'s sign-in renewed itself to `token`. At Google the
/// client's secret stays what the item under `key` has, which may be newer than the session's: `None`
/// when there is no item, [`StoreError::OtherClient`] when it is of another client.
async fn renewed(
    shared: &Shared,
    key: &AccountKey,
    client_id: &ClientId,
    token: &SecretString,
) -> Result<Option<SignInSecrets>, StoreError> {
    let ClientId::Google(id) = client_id else {
        return SignInSecrets::token_alone(token.clone()).map(Some);
    };
    let there = shared.env.store.read(key).await?;
    there
        .map(|there| there.with_refresh_token(own_client(id), token.clone()))
        .transpose()
}

/// Ends with the first of the two.
async fn either_ends(a: impl Future<Output = ()>, b: impl Future<Output = ()>) {
    tokio::select! {
        () = a => {}
        () = b => {}
    }
}

/// The address of an account whose task may run; `None` once it is gone or being signed out.
fn email_of(shared: &Shared, id: &str) -> Option<String> {
    shared.with(|state| {
        state
            .account(id)
            .filter(|live| live.startable())
            .map(|live| live.own.identity.email().to_owned())
    })
}

#[allow(
    clippy::too_many_lines,
    reason = "one write from its checks to its end"
)]
async fn write(
    shared: &Arc<Shared>,
    id: &str,
    (client_id, rotated): (&ClientId, &mut Rotated),
    verified: &mut watch::Receiver<bool>,
    stops: &[Cancel; 2],
    writer: u64,
) {
    let Ok(key) = AccountKey::new(id) else {
        return;
    };
    let store = &shared.env.store;
    let [one, two] = stops;
    let stopped = || async {
        tokio::select! {
            () = either(one, two) => {}
            () = shared.stop.cancelled() => {}
        }
    };
    let is_stopped = || one.is_cancelled() || two.is_cancelled() || shared.stop.is_cancelled();
    loop {
        tokio::select! {
            changed = rotated.changed() => if changed.is_err() { return },
            () = stopped() => return,
        }
        tokio::select! {
            checked = verified.wait_for(|verified| *verified) => if checked.is_err() { return },
            () = stopped() => return,
        }
        let mut failures = 0_u32;
        let mut may_prompt = false;
        loop {
            let Some(token) = rotated.borrow_and_update().clone() else {
                break;
            };
            let lock = shared.secret_lock(id);
            let guard = tokio::select! {
                guard = lock.lock_owned() => guard,
                () = stopped() => return,
            };
            if is_stopped() {
                return;
            }
            let Some(email) = email_of(shared, id) else {
                return;
            };
            let label = ItemLabel::sign_in(client_id.service().name(), &email);
            let mut before = shared.before();
            let result = match renewed(shared, &key, client_id, &token).await {
                Err(error) => Err(error),
                Ok(None) => {
                    debug!(account = %id, "a rotated sign-in is dropped: the password store has none to renew");
                    unblock(shared, id, writer);
                    break;
                }
                Ok(Some(secrets)) if may_prompt => {
                    let let_go = either_ends(stopped(), shared.user_work_begins());
                    let secrets = (&secrets, UnknownItem::Keep);
                    saving::store(shared, id, &key, &label, secrets, let_go).await
                }
                Ok(Some(secrets)) => {
                    store
                        .store_without_prompt(&key, &label, &secrets, stopped())
                        .await
                }
            };
            drop(guard);
            let error = match result {
                Ok(()) => {
                    debug!(account = %id, "stored a rotated sign-in");
                    unblock(shared, id, writer);
                    break;
                }
                Err(error) if is_final(&error) => {
                    warn!(account = %id, error = %chain(&error), "a rotated sign-in cannot be stored, and is given up");
                    // The account waits for nothing any more.
                    unblock(shared, id, writer);
                    break;
                }
                Err(StoreError::Cancelled) if is_stopped() => return,
                Err(error) => error,
            };
            let what = match &error {
                // Let go of for something the user started: asked for again after it.
                StoreError::Cancelled => StoreWait::UserAction,
                error => after_error(error),
            };
            match what {
                StoreWait::UserAction => {
                    info!(account = %id, "a rotated sign-in waits for the user to unlock the password store; nothing is shown without them");
                    shared.update_account(id, |live| live.writes_blocked = Some(writer));
                }
                StoreWait::Time => {
                    warn!(account = %id, error = %chain(&error), "cannot store a rotated sign-in; trying again");
                }
                _ => debug!(account = %id, ?what, "a rotated sign-in waits for the password store"),
            }
            let delay = backoff(shared, failures);
            failures = failures.saturating_add(1);
            before.wait(shared, what, delay, stopped()).await;
            if is_stopped() {
                return;
            }
            may_prompt = what == StoreWait::UserAction;
            if may_prompt {
                // What the user did may not be over: their own prompts come first.
                either_ends(shared.user_work_ends(), stopped()).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoBrowser;

    impl crate::OpenBrowser for NoBrowser {
        fn open<'a>(&'a self, _: &'a str) -> asya_drive_ipc::BoxFuture<'a, bool> {
            Box::pin(std::future::ready(false))
        }
    }

    /// What an old session found is never written over what stopped its task, wherever the task
    /// was: every change it makes looks for the stop under the lock it is made in.
    #[tokio::test]
    async fn a_stopped_task_changes_nothing() {
        let session = crate::testing::Session::start();
        let folder = tempfile::tempdir().unwrap();
        let env = crate::Environment {
            store: session.store().await,
            browser: Arc::new(NoBrowser),
            microsoft: Arc::new(crate::MicrosoftOnline),
            state_folder: folder.path().to_owned(),
            timing: crate::Timing {
                api_look: Duration::from_millis(5),
                ..crate::Timing::default()
            },
            machine: crate::Machine::new(folder.path()),
        };
        let record = crate::file::tests::record(1);
        let id = record.id.clone();
        let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let shared = Arc::new(Shared::new(
            env,
            crate::file::AccountFile::new(folder.path().to_owned()),
            crate::file::Stored {
                accounts: vec![record],
                libraries: Vec::new(),
                pending_key_deletions: Vec::new(),
                pending_database_deletions: Vec::new(),
                leaving_folders: Vec::new(),
                lost_folders: Vec::new(),
            },
            None,
            events,
        ));
        let runtime = Runtime::new();
        shared.update(&id, |live| live.runtime = Some(runtime.clone()));
        let mut task = Task {
            shared: Arc::clone(&shared),
            id: id.clone(),
            runtime,
            held: None,
            failures: 0,
            tried_others: 0,
            settled: false,
            first_refusal: None,
        };
        let last_error =
            || shared.with(|state| state.account(&id).and_then(|live| live.last_error));

        let error = onedrive::Error::Throttled { retry_after: None }.into();
        assert!(matches!(task.wait_out(&error, |_| ()), Next::Wait(Some(_))));
        assert_eq!(last_error(), Some(StorageError::Throttled));

        // While the Google Drive API is off it is looked at again soon only when somebody watches.
        assert!(matches!(task.api_is_off(), Next::WaitForApi(_)));
        assert_eq!(last_error(), None);
        assert!(shared.with(|state| state.account(&id).unwrap().api_off));
        let long = Duration::from_secs(3600);
        let soon = Duration::from_millis(100);
        let unseen = tokio::time::timeout(soon, task.wait_for_api(long)).await;
        assert!(unseen.is_err(), "nobody looks at the account");
        assert!(task.wait_for_api(soon).await);
        shared.with(|state| {
            let view = crate::shared::View {
                account: Some(id.clone()),
                page: asya_drive_ipc::types::Page::Account,
                focused: false,
            };
            let caller = zbus::names::OwnedUniqueName::try_from(":1.7").unwrap();
            state.views.insert(caller, view);
        });
        assert!(task.wait_for_api(long).await);

        // A sign-in again stops the task and starts afresh.
        stop(&shared, &id);
        shared.update_account(&id, |live| live.last_error = None);
        assert!(matches!(task.wait_out(&error, |_| ()), Next::Stop));
        assert!(matches!(task.api_is_off(), Next::Stop));
        assert!(!task.wait_for_api(long).await);
        assert_eq!(last_error(), None);
        assert_eq!(task.update(|live| live.token_missing = true), None);
        assert_eq!(
            shared.with(|state| state.account(&id).map(|live| live.token_missing)),
            Some(false)
        );
    }
}
