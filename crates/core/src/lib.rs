//! The Asya Drive daemon's core (ARCHITECTURE §3, "the engine host"): its accounts, signing in and
//! out, checking each account's sign-in and storage, and the queue of sign-ins to delete. It
//! takes commands through [`asya_drive_ipc::Backend`], which the daemon's D-Bus object calls after
//! checking the caller and the arguments, and sends [`asya_drive_ipc::Event`]s out for the daemon
//! to turn into signals. It holds no Qt and no bus object of its own.
//!
//! What it keeps between runs is the account file (`file`, `$XDG_STATE_HOME/asya-drive/accounts.json`):
//! never a token, which lives only in the Secret Service (ARCHITECTURE §8).
//!
//! # Tasks
//!
//! - One task per account (`account`): loads its sign-in, checks its identity before anything
//!   else, reads its storage at start, every 30 minutes and on request, and stores the refresh
//!   tokens the provider rotates, one store at a time per account.
//! - One task per sign-in (`signin`) and per sign-out (`signout`), bound to the bus connection
//!   that started it: only that connection sees its progress, may cancel it, or read its
//!   address; it is cancelled when that connection leaves the bus.
//! - One change feed per account (`feed`), beside its task: reads the drive's changes into the
//!   account's state database (`tree`), once the task's identity check passed.
//! - One host per account (`syncing::host`), beside the two: finishes setting up the account's sync
//!   folder and runs its sync engine, which has a thread of its own.
//! - One task for the question whether there is a newer version (`new_version`), only after a
//!   user asked. It goes on when the one who asked leaves, 15 seconds at the most, and ends with the core.
//! - One worker for the sign-ins to delete (`deletions`) and one for the state databases of
//!   removed accounts (`databases`).

mod account;
mod cancel;
mod clients;
mod databases;
mod deletions;
mod details;
mod diagnostics;
mod env;
mod errors;
mod feed;
mod file;
mod folders;
mod ids;
mod libraries;
mod life;
mod live;
#[cfg(target_os = "linux")]
mod mounted;
mod names;
mod new_version;
mod on_demand;
mod own_folder;
mod pending;
#[cfg(windows)]
mod placeholders;
#[cfg(target_os = "macos")]
mod provided;
mod provider;
mod remote;
mod saving;
mod shared;
mod signin;
mod signout;
pub mod sites;
mod status;
mod syncing;
#[cfg(test)]
mod testing;
mod tree;
mod waiting;

use std::{sync::Arc, time::Duration};

use asya_drive_ipc::{
    Backend, BoxFuture, DaemonError, Event, NamedFiles, OwnedFile,
    types::{
        AccountDetails, AccountProblem, AccountStatus, AccountStorage, AccountSummary,
        ActivityPage, AddLibraryAnswer, AddressAnswer, AdoptResult, AlwaysKeptPage, Appearance,
        ChangeFilesAnswer, ChangeStep, ClientCheck, ClientDraft, ConflictAnswer, ConflictPage,
        DiagnosticsPreview, DriveAdoption, FilesAnswer, FilesHere, FilesMode, FilesNotOpened,
        FolderCheck, FolderTreeStatus, FolderTreeSummary, FoundFolder, FreedUp, GooglePage,
        InstallKind, IssueGroup, IssuePage, IssueSection, KeptVersion, LibraryDetails,
        LibraryShortcuts, LibrarySummary, LinkAnswer, NewVersion, Page, PastedAddress,
        PendingSelection, Permission, RemoteFolderPage, RemoteOtherPage, Removal, RenameResult,
        RequestedPage, SafetyStop, SecretStoreAvailability, SecretStoreState, Selection,
        SelectionAnswer, SelectionPreview, Settings, SetupAnswer, ShowResult, SiteLibraryPage,
        SitePage, SitesAccessAnswer, StartAtLogin, StartFolder, StopAnswer, StopChoice,
        StopFilePage, StopSort, SyncIssues, SyncProgress, SyncRootStatus, TellBy, UnusableItemPage,
        WhenStoreUnreachable,
    },
};
use asya_drive_secrets::Availability;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};
use zbus::names::OwnedUniqueName;

/// The entry point of the fuzz target (`fuzz/`) and its property tests: the account file's
/// parser, which reads whatever is in the user's state folder at every start.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing {
    use crate::file::{Parsed, parse, render_for_fuzzing};

    /// Reads `body` as GitHub's answer about the newest release; whether it named a version. Never panics on
    /// any input, except to report a broken promise: only what has the shape of a version or a date gets
    /// through.
    ///
    /// # Panics
    ///
    /// When something else did: that is the bug the fuzzer looks for.
    #[must_use]
    pub fn newest_release(body: &[u8]) -> bool {
        crate::new_version::read_for_fuzzing(body)
    }

    /// Parses `bytes` as the account file and returns how many accounts it read. Never panics
    /// on any input, except to report a broken promise: what it reads, written again and read
    /// back, is the same and needs no cleaning.
    ///
    /// # Panics
    ///
    /// When a cleaned file does not read back as itself: that is the bug the fuzzer looks for.
    #[must_use]
    pub fn account_file(bytes: &[u8]) -> usize {
        let Parsed::Read(stored, _) = parse(bytes) else {
            return 0;
        };
        let Ok(text) = render_for_fuzzing(&stored) else {
            return 0;
        };
        match parse(text.as_bytes()) {
            Parsed::Read(again, changed) => {
                assert!(!changed.changed, "a cleaned file needed cleaning again");
                assert_eq!(again, stored, "a cleaned file did not read back as itself");
            }
            other => panic!("a cleaned file did not read back: {other:?}"),
        }
        stored.accounts.len()
    }
}

pub use env::{
    DesktopBrowser, DesktopFiles, Environment, Google, GoogleOnline, Machine, Microsoft,
    MicrosoftOnline, NoFiles, OpenBrowser, ShowFiles, Timing, state_folder,
};
pub use file::FileError;
pub use life::Desktop;
#[cfg(not(target_os = "linux"))]
pub use life::Session;
#[cfg(target_os = "linux")]
pub use life::SessionBus;
pub use on_demand::OnDemand;

use crate::{
    cancel::Cancel,
    clients::{GoogleKey, KeySecret},
    errors::missing_reason,
    file::AccountFile,
    new_version::NewVersions,
    provider::{ClientId, Service},
    shared::{Shared, SignInOp, SignOutOp, View},
    sites::wire,
};

/// The most sign-ins that may run at once, for all connections together.
pub const MAX_SIGN_INS: usize = 4;

/// How long [`Core::shutdown`] waits for the core's work to stop.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(5);

/// How long the folders with files on demand have to go out of view after that.
/// Mostly that is a moment; what programs changed in memory maps has ten seconds to reach the disk.
const PUT_AWAY: Duration = Duration::from_secs(15);

/// The seconds since 1970 now (0 before 1970, which no clock this runs on shows).
pub(crate) fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
        })
}

/// Why the core could not start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// The account file cannot be used.
    #[error(transparent)]
    File(#[from] FileError),
    /// [`Core::start`] was called twice.
    #[error("the core was started already")]
    Started,
}

/// Where the core is in its start.
#[derive(Debug, Clone)]
enum Phase {
    /// [`Core::new`] made it; [`Core::start`] has not finished.
    Waiting,
    /// Running.
    Running(Arc<Shared>),
    /// [`Core::start`] failed, or the core was shut down before it started.
    Failed,
}

/// What [`Core::start`] needs, kept from [`Core::new`] until then.
struct Pending {
    env: Environment,
    google: Option<Arc<dyn Google>>,
    events: mpsc::UnboundedSender<Event>,
}

impl std::fmt::Debug for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pending").finish_non_exhaustive()
    }
}

/// The daemon's core. Cloning shares it.
///
/// It is made in two steps so that nothing is read or written before the daemon owns its bus
/// name: [`Core::new`] touches nothing, and [`Core::start`] reads the account file and starts
/// the work. Calls that come in between wait for the start to end.
#[derive(Debug, Clone)]
pub struct Core {
    phase: Arc<watch::Sender<Phase>>,
    /// The providers accounts can be added for.
    services: &'static [Service],
    pending: Arc<std::sync::Mutex<Option<Pending>>>,
    /// Asked for by the user alone. It needs no account and no file, so it does not wait for the core's start.
    new_versions: NewVersions,
}

impl Core {
    /// A core that will run in `env`, and the receiver of its events. Nothing is read, written
    /// or started until [`Core::start`]. It has accounts at OneDrive alone.
    #[must_use]
    pub fn new(env: Environment) -> (Self, mpsc::UnboundedReceiver<Event>) {
        Self::with(env, None)
    }

    /// The same with accounts at Google Drive too, whose clients and drives `google` makes. This is what
    /// offers Google Drive: without it nothing of it can be reached from outside.
    #[must_use]
    pub fn with_google(
        env: Environment,
        google: Arc<dyn Google>,
    ) -> (Self, mpsc::UnboundedReceiver<Event>) {
        Self::with(env, Some(google))
    }

    fn with(
        env: Environment,
        google: Option<Arc<dyn Google>>,
    ) -> (Self, mpsc::UnboundedReceiver<Event>) {
        let (events, receiver) = mpsc::unbounded_channel();
        let core = Self {
            phase: Arc::new(watch::Sender::new(Phase::Waiting)),
            services: match google {
                None => &[Service::OneDrive],
                Some(_) => &[Service::OneDrive, Service::Google],
            },
            pending: Arc::new(std::sync::Mutex::new(Some(Pending {
                env,
                google,
                events,
            }))),
            new_versions: NewVersions::at_github(),
        };
        (core, receiver)
    }

    /// Loads the account file, finishes the changes a crash cut short, and starts each
    /// account's task and the deletion worker.
    ///
    /// # Errors
    ///
    /// [`StartError::File`] when the account file is of a newer format or the state folder
    /// cannot be used; [`StartError::Started`] when called before. Calls waiting for the start
    /// then fail with `Failed`.
    pub async fn start(&self) -> Result<(), StartError> {
        let result = self.load().await;
        match &result {
            Ok(shared) => {
                self.phase.send_replace(Phase::Running(Arc::clone(shared)));
            }
            Err(StartError::Started) => {}
            Err(_) => {
                self.phase.send_replace(Phase::Failed);
            }
        }
        result.map(drop)
    }

    async fn load(&self) -> Result<Arc<Shared>, StartError> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
            .ok_or(StartError::Started)?;
        let file = AccountFile::new(pending.env.state_folder.clone());
        let loading = file.clone();
        let (stored, cleaned) = tokio::task::spawn_blocking(move || loading.load())
            .await
            .map_err(|error| FileError::Io {
                what: "read",
                path: file.path(),
                source: std::io::Error::other(error.to_string()),
            })??;
        let ids: Vec<String> = stored.accounts.iter().map(|a| a.id.clone()).collect();
        info!(
            accounts = ids.len(),
            libraries = stored.libraries.len(),
            queued_deletions = stored.pending_key_deletions.len(),
            "the account file was read"
        );
        let watch = match pending.env.store.watch().await {
            Ok(watch) => Some(watch),
            Err(error) => {
                warn!(error = %asya_drive_log::chain(&error), "cannot watch the password store; only looking at it now and then");
                None
            }
        };
        let shared = Shared::new(pending.env, file, stored, watch, pending.events);
        let shared = Arc::new(shared.with_google(pending.google));
        shared.life.load().await;
        if cleaned.set_aside {
            // What could not be read is only in the copy now: start only with both written, or
            // the next start would meet it again.
            shared.persist().await?;
        } else if cleaned.changed {
            // A change cut short or an older format: the file is whole, and the next start does
            // the same with it should it not be written now (a full disk).
            shared.persist_or_log().await;
        }
        shared.spawn(remove_old_copies(Arc::clone(&shared)));
        shared.spawn(deletions::run(Arc::clone(&shared)));
        shared.spawn(databases::run(Arc::clone(&shared)));
        for id in &ids {
            account::start(&shared, id, None);
        }
        syncing::shelf::resume(&shared);
        life::start(&shared);
        Ok(shared)
    }

    /// The running core, `None` before the start or after a failed one.
    fn running(&self) -> Option<Running> {
        match &*self.phase.borrow() {
            Phase::Running(shared) => Some(Running {
                shared: Arc::clone(shared),
            }),
            Phase::Waiting | Phase::Failed => None,
        }
    }

    /// The running core, once the start ended.
    async fn ready(&self) -> Result<Running, DaemonError> {
        let mut phase = self.phase.subscribe();
        let phase = phase
            .wait_for(|phase| !matches!(phase, Phase::Waiting))
            .await
            .map(|phase| phase.clone());
        match phase {
            Ok(Phase::Running(shared)) => Ok(Running { shared }),
            _ => Err(DaemonError::Failed(
                "the daemon could not start; its log says why".to_owned(),
            )),
        }
    }

    /// Forgets what bus connection `name` started: its sign-ins are cancelled (their tokens
    /// dropped), and its view, its checks of folders, its clients of Google's and its
    /// problem reports forgotten. Its sign-outs go on, as the user asked for them.
    pub fn connection_closed(&self, name: &OwnedUniqueName) {
        if let Some(running) = self.running() {
            let had_a_window = running.shared.with(|state| {
                let view = state.views.remove(name);
                state.checks.forget(name);
                state.clients.forget(name);
                state.questions.forget(name);
                state.changes.forget(name);
                state.previews.forget(name);
                for op in state.sign_ins.values().filter(|op| op.caller == *name) {
                    op.cancel();
                }
                view.is_some()
            });
            running.shared.life.forget_previews(name);
            if had_a_window {
                running.shared.life.changed();
            }
        }
    }

    /// Returns once no window is there any more, at once when there is none. After [`Event::Quitting`] the
    /// window saves what was typed last as it closes: whoever stops the core then gives it the time.
    pub async fn windows_closed(&self) {
        if let Some(running) = self.running() {
            running.windows_closed().await;
        }
    }

    /// Stops everything: running sign-ins and sign-outs are cancelled, the accounts' tasks
    /// stop, and the call waits up to five seconds for all of it to end. Folders with files on
    /// demand go out of view after that, which can take longer when a disk is slow. A core that has
    /// not started will not. The process has to end after this.
    pub async fn shutdown(&self) {
        self.new_versions.stop();
        let Some(running) = self.running() else {
            self.pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            self.phase.send_replace(Phase::Failed);
            return;
        };
        let shared = running.shared;
        shared.stop.cancel();
        let accounts: Vec<_> = shared.with(|state| {
            for op in state.sign_ins.values() {
                op.cancel();
            }
            for op in state.sign_outs.values() {
                op.cancel.cancel();
            }
            state.all_mut().for_each(account::end);
            state
                .all()
                .map(|live| (Arc::clone(&live.tree), Arc::clone(&live.sync)))
                .collect()
        });
        let started = std::time::Instant::now();
        shared.join(SHUTDOWN_LIMIT).await;
        // The engines ended, so the folders with files on demand can go out of view. One that stays is taken away
        // at the next start.
        let put_away = futures_util::future::join_all(
            (accounts.iter()).map(|(_, sync)| sync.shelf.put_away(true)),
        );
        if let Ok(done) = tokio::time::timeout(PUT_AWAY, put_away).await {
            let failed: Vec<String> = done.into_iter().filter_map(Result::err).collect();
            if failed.is_empty() {
                syncing::shelf::let_all_go(&shared);
            }
            for error in failed {
                warn!(%error, "a folder with files on demand is still shown");
            }
        } else {
            warn!("not every folder with files on demand was put away in time");
        }
        // What is committed is safe without it: closing only tidies SQLite's log away.
        let close = async {
            for (tree, _) in accounts {
                tree.close(tree::Closed::Stopping).await;
            }
        };
        let left = (SHUTDOWN_LIMIT + PUT_AWAY).saturating_sub(started.elapsed());
        if tokio::time::timeout(left, close).await.is_err() {
            warn!("the state databases were not closed in time; nothing of them is lost");
        }
        // The process ends now, and with it what programs still have open of these folders.
        if let Some(means) = shared.env.machine.on_demand.means() {
            means.finish().await;
        }
    }
}

/// Removes the account files set aside too long ago, and then what is left of accounts nobody knows, once
/// a day: the daemon may run for months. The start did the first for today.
async fn remove_old_copies(shared: Arc<Shared>) {
    const DAY: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
    loop {
        databases::remove_unknown(&shared).await;
        tokio::select! {
            () = tokio::time::sleep(DAY) => {}
            () = shared.stop.cancelled() => return,
        }
        shared.remove_old_copies().await;
    }
}

/// The core once it runs: what the calls work on.
struct Running {
    shared: Arc<Shared>,
}

pub(crate) fn unknown_account() -> DaemonError {
    DaemonError::UnknownAccount("no account has this id".to_owned())
}

fn no_code_at_google() -> DaemonError {
    DaemonError::InvalidArgument(
        "Google has no device codes for access to a whole Drive; sign in through a browser"
            .to_owned(),
    )
}

fn unknown_sign_in() -> DaemonError {
    DaemonError::UnknownSignIn("no sign-in has this id".to_owned())
}

/// Parses a client id of Microsoft's from the interface: `None` is the built-in one.
fn parse_client_id(text: Option<&str>) -> Result<asya_drive_onedrive::ClientId, DaemonError> {
    use asya_drive_onedrive::ClientId;

    match text {
        None => Ok(ClientId::builtin()),
        Some(text) => ClientId::parse(text)
            .map_err(|_| DaemonError::InvalidArgument("that isn't a client id".to_owned())),
    }
}

fn unknown_client() -> DaemonError {
    DaemonError::UnknownClient("no client is kept under this id; give it again".to_owned())
}

fn new_operation_id() -> Result<String, DaemonError> {
    ids::new_id().map_err(|error| DaemonError::Failed(format!("cannot make an id: {error}")))
}

/// The account `id`, when the window may see it. That of a library is refused by what it is.
fn shown_account<'a>(
    state: &'a shared::State,
    id: &str,
) -> Result<&'a shared::Account, DaemonError> {
    if state.library(id).is_some() {
        return Err(DaemonError::InvalidArgument(
            "that is a SharePoint library; only its account has this".to_owned(),
        ));
    }
    let live = state.account(id).filter(|live| live.visible());
    live.ok_or_else(unknown_account)
}

/// Does `work`, which waits for a file or a pipe, on a thread of its own.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, DaemonError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| DaemonError::Failed(error.to_string()))
}

impl Running {
    fn visible<T>(
        &self,
        account: &str,
        pick: impl FnOnce(&shared::Entry<'_>) -> T,
    ) -> Result<T, DaemonError> {
        self.shared
            .with(|state| state.visible(account).as_ref().map(pick))
            .ok_or_else(unknown_account)
    }

    /// The same for what only an account has: its sign-in, its storage, its name. A library is refused.
    fn of_account<T>(
        &self,
        account: &str,
        pick: impl FnOnce(&shared::Account) -> T,
    ) -> Result<T, DaemonError> {
        self.shared.with(|state| {
            let live = shown_account(state, account)?;
            Ok(pick(live))
        })
    }

    fn accounts(&self) -> Vec<AccountSummary> {
        self.shared.with(|state| {
            state
                .accounts
                .iter()
                .filter(|live| live.visible())
                .map(|live| live.entry().summary())
                .collect()
        })
    }

    /// Wakes the account's task, unless [`shared::Account::may_check`] says it is too soon; of a library its change feed.
    fn check_now(&self, account: &str) -> Result<(), DaemonError> {
        let gap = self.shared.env.timing.check_now_gap;
        let now = std::time::Instant::now();
        self.shared.with(|state| {
            let is_visible = state.visible(account).is_some();
            let above = state.library(account).map(|library| library.account.clone());
            if let Some(above) = above.filter(|_| is_visible) {
                // What it waits for can be its account's: that is looked at with it. The two are one user of Microsoft's.
                let above = state.account_mut(&above).ok_or_else(unknown_account)?;
                if !above.may_ask(now) {
                    debug!(library = %account, "CheckNow ignored: the provider asked to wait");
                    return Ok(());
                }
                if above.may_check(now, gap) {
                    above.wake(now, false);
                }
                let library = state.library_mut(account);
                if let Some(library) = library.filter(|library| library.may_look(now, gap)) {
                    library.look(now);
                    library.live.sync.look();
                }
                return Ok(());
            }
            let live = state
                .account_mut(account)
                .filter(|live| live.visible())
                .ok_or_else(unknown_account)?;
            if live.may_check(now, gap) {
                live.wake(now, true);
                live.sync.look();
            } else {
                debug!(account = %account, "CheckNow ignored: a check runs or just ran, or the provider asked to wait");
            }
            Ok(())
        })
    }

    async fn check_secret_store(&self) -> SecretStoreState {
        let (state, reason) = match self.shared.env.store.availability().await {
            Ok(Availability::Unlocked) => (SecretStoreAvailability::Available, None),
            Ok(Availability::Locked) => (SecretStoreAvailability::Locked, None),
            Ok(Availability::NoKeyring) => (SecretStoreAvailability::NoKeyring, None),
            Ok(Availability::NoDefaultKeyring) => (SecretStoreAvailability::NoDefaultKeyring, None),
            Err(error) => (
                SecretStoreAvailability::Missing,
                Some(missing_reason(&error)),
            ),
        };
        SecretStoreState { state, reason }
    }

    fn unlock_keyring(&self) {
        use std::sync::atomic::Ordering;
        if self.shared.unlocking.swap(true, Ordering::SeqCst) {
            debug!("UnlockKeyring ignored: an unlock runs");
            return;
        }
        let shared = Arc::clone(&self.shared);
        self.shared.spawn(async move {
            // Background work lets go of a prompt it left open, which would hold this one up.
            let work = shared.user_work();
            match shared.env.store.unlock(shared.stop.cancelled()).await {
                Ok(how) => {
                    info!(?how, "the keyring was unlocked on request");
                    shared.user_acted();
                }
                Err(error) => {
                    info!(error = %asya_drive_log::chain(&error), "the keyring was not unlocked");
                }
            }
            drop(work);
            shared.unlocking.store(false, Ordering::SeqCst);
            // The accounts waiting for the keyring see the unlock themselves; one that was not
            // waiting (the store missing a moment ago) looks again now.
            shared.with(|state| {
                for live in &state.accounts {
                    if let (Some(runtime), Some(_)) = (&live.runtime, live.block) {
                        runtime.wake.notify_one();
                    }
                }
            });
        });
    }

    /// Starts a sign-in of `kind` with `client` for `caller`.
    fn begin(
        &self,
        caller: OwnedUniqueName,
        kind: signin::Kind,
        client: signin::Client,
    ) -> Result<String, DaemonError> {
        let account = match &kind {
            signin::Kind::New => None,
            signin::Kind::Again { account, .. } => Some(account.clone()),
        };
        let id = new_operation_id()?;
        let cancel = Cancel::new();
        self.shared.with(|state| {
            if state.sign_ins.len() >= MAX_SIGN_INS {
                return Err(DaemonError::TooManySignIns(format!(
                    "{MAX_SIGN_INS} sign-ins run already; finish or cancel one first"
                )));
            }
            let adding = state
                .sign_ins
                .values()
                .filter(|op| op.account.is_none())
                .count();
            if account.is_none() && state.accounts.len() + adding >= file::MAX_ACCOUNTS {
                return Err(DaemonError::TooManyAccounts(format!(
                    "Asya Drive keeps at most {} accounts; remove one first",
                    file::MAX_ACCOUNTS
                )));
            }
            // An addition cut short queues its sign-in for deletion, and there must be room.
            if account.is_none() && state.pending_deletions.len() >= file::MAX_QUEUED {
                return Err(DaemonError::Failed(
                    "the password store has not let Asya Drive delete thousands of sign-ins of \
                     removed accounts; no account can be added until it does"
                        .to_owned(),
                ));
            }
            if let Some(account) = &account {
                let live = shown_account(state, account)?;
                if live.signing_out {
                    return Err(DaemonError::Busy(
                        "the account is being signed out".to_owned(),
                    ));
                }
                if state
                    .sign_ins
                    .values()
                    .any(|op| op.account.as_deref() == Some(account.as_str()))
                {
                    return Err(DaemonError::Busy(
                        "the account is signing in already".to_owned(),
                    ));
                }
            }
            state.sign_ins.insert(
                id.clone(),
                SignInOp {
                    caller: caller.clone(),
                    account,
                    cancel: cancel.clone(),
                    provider_cancel: None,
                    address: None,
                    pasted: None,
                },
            );
            Ok(())
        })?;
        debug!(sign_in = %id, "a sign-in starts");
        self.shared.spawn(signin::run(
            Arc::clone(&self.shared),
            signin::Attempt {
                id: id.clone(),
                caller,
                cancel,
            },
            kind,
            client,
        ));
        Ok(id)
    }

    fn begin_sign_in(
        &self,
        caller: OwnedUniqueName,
        provider: &str,
        client_id: Option<&str>,
        way: signin::Way,
    ) -> Result<String, DaemonError> {
        match self.offered(provider)? {
            Service::OneDrive => {
                let client = signin::Client::Microsoft(parse_client_id(client_id)?, way);
                self.begin(caller, signin::Kind::New, client)
            }
            Service::Google if way == signin::Way::DeviceCode => Err(no_code_at_google()),
            // There is no built-in client at Google, and one of the user's own has a secret.
            Service::Google => Err(DaemonError::InvalidArgument(
                "Google Drive needs a client of the user's own (BeginSignInWithClient)".to_owned(),
            )),
        }
    }

    /// The provider `id`, when accounts can be added for it.
    fn offered(&self, id: &str) -> Result<Service, DaemonError> {
        Service::of(id)
            .filter(|service| self.shared.offers(*service))
            .ok_or_else(|| DaemonError::InvalidArgument("unknown provider".to_owned()))
    }

    /// Whether anything of Google's can be asked for.
    fn google(&self) -> Result<(), DaemonError> {
        self.offered(asya_drive_ipc::types::PROVIDER_GOOGLE)
            .map(drop)
    }

    /// Starts signing `account` in again with the client it has.
    fn begin_again(&self, caller: OwnedUniqueName, account: &str) -> Result<String, DaemonError> {
        let client = self.of_account(account, |live| match &live.own.client_id {
            ClientId::Microsoft(id) => signin::Client::Microsoft(*id, signin::Way::Browser),
            ClientId::Google(id) => signin::Client::Google {
                key: GoogleKey {
                    id: id.clone(),
                    secret: KeySecret::OfAccount(account.to_owned()),
                    project: live.own.project.clone(),
                },
                draft: None,
            },
        })?;
        self.begin_again_with(caller, account, client)
    }

    /// Starts signing `account` in again with a device code, and with `client_id` when there is one, else
    /// with the client it has.
    fn begin_again_with_code(
        &self,
        caller: OwnedUniqueName,
        account: &str,
        client_id: Option<&str>,
    ) -> Result<String, DaemonError> {
        let id = match (
            self.of_account(account, |live| live.own.client_id.microsoft())?,
            client_id,
        ) {
            (None, _) => return Err(no_code_at_google()),
            (Some(_), Some(other)) => parse_client_id(Some(other))?,
            (Some(own), None) => own,
        };
        let client = signin::Client::Microsoft(id, signin::Way::DeviceCode);
        self.begin_again_with(caller, account, client)
    }

    /// Starts signing `account` in again with `client`, which has to be one of its provider's.
    fn begin_again_with(
        &self,
        caller: OwnedUniqueName,
        account: &str,
        client: signin::Client,
    ) -> Result<String, DaemonError> {
        self.begin_again_for(caller, account, client, None)
    }

    /// The same, asking for one more `permission`.
    fn begin_again_for(
        &self,
        caller: OwnedUniqueName,
        account: &str,
        client: signin::Client,
        permission: Option<sites::Permission>,
    ) -> Result<String, DaemonError> {
        let identity = self.of_account(account, |live| live.own.identity.clone())?;
        if identity.service() != client.service() {
            return Err(DaemonError::InvalidArgument(
                "the client is of another provider than the account".to_owned(),
            ));
        }
        let kind = signin::Kind::Again {
            account: account.to_owned(),
            identity: Box::new(identity),
            permission,
        };
        self.begin(caller, kind, client)
    }

    /// Keeps `client` for `caller`: its draft's id.
    fn keep_client(
        &self,
        caller: &OwnedUniqueName,
        client: GoogleKey,
    ) -> Result<String, DaemonError> {
        self.shared
            .with(|state| state.clients.add(caller, client))
            .map_err(|error| DaemonError::Failed(format!("cannot make an id: {error}")))
    }

    fn draft(&self, caller: &OwnedUniqueName, id: &str) -> Result<GoogleKey, DaemonError> {
        self.google()?;
        self.shared
            .with(|state| state.clients.get(caller, id).cloned())
            .ok_or_else(unknown_client)
    }

    /// The caller's draft `id`, for a sign-in.
    fn client_to_use(
        &self,
        caller: &OwnedUniqueName,
        id: String,
    ) -> Result<signin::Client, DaemonError> {
        Ok(signin::Client::Google {
            key: self.draft(caller, &id)?,
            draft: Some(id),
        })
    }

    async fn read_client_file(
        &self,
        caller: &OwnedUniqueName,
        file: OwnedFile,
    ) -> Result<ClientDraft, DaemonError> {
        self.google()?;
        match blocking(move || clients::read_file(file)).await? {
            Ok(client) => self.drafted(caller, client),
            Err(problem) => Ok(*problem),
        }
    }

    /// Keeps `client` for `caller`, and says what it is.
    fn drafted(
        &self,
        caller: &OwnedUniqueName,
        client: GoogleKey,
    ) -> Result<ClientDraft, DaemonError> {
        Ok(ClientDraft {
            client_id: Some(client.id.as_str().to_owned()),
            project: client.project.clone(),
            draft: Some(self.keep_client(caller, client)?),
            ..ClientDraft::default()
        })
    }

    async fn check_client(
        &self,
        caller: &OwnedUniqueName,
        client_id: String,
        secret: OwnedFile,
    ) -> Result<ClientCheck, DaemonError> {
        self.google()?;
        let checked = blocking(move || clients::check_typed(&client_id, secret)).await?;
        let (client, mut check) = checked.map_err(|error| {
            DaemonError::Failed(format!("the client's secret could not be read: {error}"))
        })?;
        if let Some(client) = client {
            check.draft = Some(self.keep_client(caller, client)?);
        }
        Ok(check)
    }

    /// Keeps the client of `account` for another one. Its secret stays in the password store until then.
    fn use_client_of(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
    ) -> Result<ClientDraft, DaemonError> {
        self.google()?;
        let client = self.of_account(account, |live| {
            let id = live.own.client_id.google()?.clone();
            Some(GoogleKey {
                id,
                secret: KeySecret::OfAccount(account.to_owned()),
                project: live.own.project.clone(),
            })
        })?;
        let client = client.ok_or_else(|| {
            DaemonError::InvalidArgument("the account has no client of Google's".to_owned())
        })?;
        self.drafted(caller, client)
    }

    fn google_page(
        &self,
        caller: &OwnedUniqueName,
        account: Option<&str>,
        draft: Option<&str>,
        page: GooglePage,
    ) -> Result<String, DaemonError> {
        self.google()?;
        let project = match (account, draft) {
            (_, Some(draft)) => self.draft(caller, draft)?.project,
            (Some(account), None) => self.of_account(account, |live| live.own.project.clone())?,
            (None, None) => None,
        };
        Ok(clients::page_address(page, project.as_deref()))
    }

    fn submit_sign_in_address(
        &self,
        caller: &OwnedUniqueName,
        id: &str,
        address: &str,
    ) -> Result<PastedAddress, DaemonError> {
        use asya_drive_gdrive::NotTaken;
        let pasted = self.shared.with(|state| {
            let op = state.sign_ins.get(id);
            let op = op
                .filter(|op| op.caller == *caller)
                .ok_or_else(unknown_sign_in)?;
            op.pasted
                .clone()
                .ok_or_else(|| DaemonError::Busy("the sign-in page is not ready yet".to_owned()))
        })?;
        Ok(match pasted.submit(address) {
            Ok(()) => PastedAddress::Taken,
            Err(NotTaken::Over) => PastedAddress::Over,
            Err(NotTaken::NotTheRedirect { reason }) => {
                debug!(sign_in = %id, reason, "a pasted address is not the one the sign-in ends at");
                PastedAddress::NotTheAddress
            }
        })
    }

    fn cancel_sign_in(&self, caller: &OwnedUniqueName, id: &str) -> Result<(), DaemonError> {
        self.shared.with(|state| {
            let op = state
                .sign_ins
                .get(id)
                .filter(|op| op.caller == *caller)
                .ok_or_else(unknown_sign_in)?;
            op.cancel();
            Ok(())
        })
    }

    fn sign_in_address(&self, caller: &OwnedUniqueName, id: &str) -> Result<String, DaemonError> {
        self.shared.with(|state| {
            let op = state
                .sign_ins
                .get(id)
                .filter(|op| op.caller == *caller)
                .ok_or_else(unknown_sign_in)?;
            op.address
                .clone()
                .ok_or_else(|| DaemonError::Busy("the sign-in page is not ready yet".to_owned()))
        })
    }

    async fn rename_account(
        &self,
        account: &str,
        name: String,
    ) -> Result<RenameResult, DaemonError> {
        self.of_account(account, |_| ())?;
        let _turn = self.shared.renames.lock().await;
        let previous = self
            .shared
            .update_account(account, |live| {
                live.visible()
                    .then(|| std::mem::replace(&mut live.record.name, name.clone()))
            })
            .flatten()
            .ok_or_else(unknown_account)?;
        if previous == name {
            return Ok(RenameResult::Ok);
        }
        if let Err(error) = self.shared.persist().await {
            // Only this rename is undone: a later one that came in meanwhile stays.
            self.shared.update(account, |live| {
                if live.record.name == name {
                    live.record.name = previous;
                }
            });
            return Err(DaemonError::Failed(format!(
                "cannot write the account file: {}",
                asya_drive_log::chain(&error)
            )));
        }
        Ok(RenameResult::Ok)
    }

    fn sign_out(
        &self,
        caller: OwnedUniqueName,
        account: String,
        when_store_unreachable: WhenStoreUnreachable,
    ) -> Result<String, DaemonError> {
        let id = new_operation_id()?;
        let cancel = Cancel::new();
        let taken_back = self.shared.with(|state| {
            shown_account(state, &account)?;
            let live = state.account_mut(&account).ok_or_else(unknown_account)?;
            if live.signing_out {
                return Err(DaemonError::Busy(
                    "the account is being signed out already".to_owned(),
                ));
            }
            live.signing_out = true;
            // "Signing out ... stops any sign-in running for it" (DESIGN §9.4).
            for op in state
                .sign_ins
                .values()
                .filter(|op| op.account.as_deref() == Some(account.as_str()))
            {
                op.cancel();
            }
            state.sign_outs.insert(
                id.clone(),
                SignOutOp {
                    caller: caller.clone(),
                    cancel: cancel.clone(),
                },
            );
            // Nothing that waits is made any more, also when the sign-out fails, nor in its libraries.
            let below = state.libraries_of(&account);
            let mut ids: Vec<_> = below
                .map(|library| library.live.record.id.clone())
                .collect();
            ids.push(account.clone());
            Ok(ids
                .iter()
                .flat_map(|id| state.changes.of_account(id))
                .collect())
        })?;
        pending::cancelled(&self.shared, taken_back);
        debug!(sign_out = %id, account = %account, "a sign-out starts");
        self.shared.spawn(signout::run(
            Arc::clone(&self.shared),
            signout::Attempt {
                id: id.clone(),
                caller,
                cancel,
            },
            account,
            when_store_unreachable,
        ));
        Ok(id)
    }

    fn cancel_sign_out(&self, caller: &OwnedUniqueName, id: &str) -> Result<(), DaemonError> {
        self.shared.with(|state| {
            let op = state
                .sign_outs
                .get(id)
                .filter(|op| op.caller == *caller)
                .ok_or_else(|| DaemonError::UnknownSignOut("no sign-out has this id".to_owned()))?;
            op.cancel.cancel();
            Ok(())
        })
    }

    fn report_view(
        &self,
        caller: OwnedUniqueName,
        account: Option<String>,
        page: Page,
        focused: bool,
    ) -> Result<(), DaemonError> {
        let timing = self.shared.env.timing;
        self.shared.with(|state| {
            if let Some(account) = &account
                && state.visible(account).is_none()
            {
                return Err(unknown_account());
            }
            let shown = |view: Option<&View>| {
                view.filter(|view| view.page == Page::Account)
                    .and_then(|view| view.account.clone())
            };
            let view = View {
                account,
                page,
                focused,
            };
            let now_shown = shown(Some(&view));
            let previous = state.views.insert(caller, view);
            // The storage is refreshed when the window starts showing the account and its
            // figure is older than five minutes (DESIGN §5.5).
            if let Some(account) = now_shown
                && shown(previous.as_ref()).as_deref() != Some(account.as_str())
                && let Some(live) = state.account_mut(&account)
            {
                let stale_seconds = i64::try_from(timing.stale.as_secs()).unwrap_or(i64::MAX);
                let old = live.own.storage.as_ref().is_none_or(|storage| {
                    unix_now().saturating_sub(storage.checked_at) >= stale_seconds
                });
                let now = std::time::Instant::now();
                // The same gate as `CheckNow`: showing the account again and again, or a
                // figure that stays old because every check fails, asks no more often.
                if old && live.block.is_none() && live.may_check(now, timing.check_now_gap) {
                    live.wake(now, false);
                }
            }
            Ok(())
        })?;
        // What the user looks at needs no notification.
        self.shared.life.changed();
        Ok(())
    }
}

impl Backend for Core {
    fn list_accounts(&self) -> BoxFuture<'_, Result<Vec<AccountSummary>, DaemonError>> {
        Box::pin(async move { Ok(self.ready().await?.accounts()) })
    }

    fn caller_left(&self, caller: &OwnedUniqueName) {
        self.connection_closed(caller);
    }

    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the path to a method of an entry is not general enough over its lifetime"
    )]
    fn account_status(&self, account: String) -> BoxFuture<'_, Result<AccountStatus, DaemonError>> {
        Box::pin(async move { self.ready().await?.visible(&account, |live| live.status()) })
    }

    fn account_storage(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountStorage, DaemonError>> {
        Box::pin(async move {
            self.ready()
                .await?
                .of_account(&account, shared::Account::storage)
        })
    }

    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the path to a method of an entry is not general enough over its lifetime"
    )]
    fn account_details(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountDetails, DaemonError>> {
        Box::pin(async move { self.ready().await?.visible(&account, |live| live.details()) })
    }

    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the path to a method of an entry is not general enough over its lifetime"
    )]
    fn account_problem(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountProblem, DaemonError>> {
        Box::pin(async move { self.ready().await?.visible(&account, |live| live.problem()) })
    }

    fn check_now(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.check_now(&account) })
    }

    fn check_secret_store(&self) -> BoxFuture<'_, SecretStoreState> {
        Box::pin(async move {
            match self.ready().await {
                Ok(running) => running.check_secret_store().await,
                Err(_) => SecretStoreState {
                    state: SecretStoreAvailability::Missing,
                    reason: Some(asya_drive_ipc::types::StatusReason::NotAnswering),
                },
            }
        })
    }

    fn unlock_keyring(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if let Ok(running) = self.ready().await {
                running.unlock_keyring();
            }
        })
    }

    fn begin_sign_in(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            self.ready().await?.begin_sign_in(
                caller,
                &provider,
                client_id.as_deref(),
                signin::Way::Browser,
            )
        })
    }

    fn begin_device_sign_in(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let way = signin::Way::DeviceCode;
            let running = self.ready().await?;
            running.begin_sign_in(caller, &provider, client_id.as_deref(), way)
        })
    }

    fn reauthenticate_with_device_code(
        &self,
        caller: OwnedUniqueName,
        account: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.begin_again_with_code(caller, &account, client_id.as_deref())
        })
    }

    fn cancel_sign_in(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.cancel_sign_in(&caller, &id) })
    }

    fn sign_in_address(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move { self.ready().await?.sign_in_address(&caller, &id) })
    }

    fn submit_sign_in_address(
        &self,
        caller: OwnedUniqueName,
        id: String,
        address: String,
    ) -> BoxFuture<'_, Result<PastedAddress, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.submit_sign_in_address(&caller, &id, &address)
        })
    }

    fn providers(&self) -> Vec<(String, String)> {
        let named = |service: &Service| (service.id().to_owned(), service.name().to_owned());
        self.services.iter().map(named).collect()
    }

    fn read_client_file(
        &self,
        caller: OwnedUniqueName,
        file: OwnedFile,
    ) -> BoxFuture<'_, Result<ClientDraft, DaemonError>> {
        Box::pin(async move { self.ready().await?.read_client_file(&caller, file).await })
    }

    fn check_client(
        &self,
        caller: OwnedUniqueName,
        client_id: String,
        secret: OwnedFile,
    ) -> BoxFuture<'_, Result<ClientCheck, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.check_client(&caller, client_id, secret).await
        })
    }

    fn use_client_of(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<ClientDraft, DaemonError>> {
        Box::pin(async move { self.ready().await?.use_client_of(&caller, &account) })
    }

    fn drop_client(
        &self,
        caller: OwnedUniqueName,
        draft: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.google()?;
            running
                .shared
                .with(|state| state.clients.remove(&caller, &draft));
            Ok(())
        })
    }

    fn begin_sign_in_with_client(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        draft: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            if running.offered(&provider)? != Service::Google {
                return Err(DaemonError::InvalidArgument(
                    "OneDrive takes a client id alone (BeginSignIn)".to_owned(),
                ));
            }
            let client = running.client_to_use(&caller, draft)?;
            running.begin(caller, signin::Kind::New, client)
        })
    }

    fn set_client(
        &self,
        caller: OwnedUniqueName,
        account: String,
        draft: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            let client = running.client_to_use(&caller, draft)?;
            running.begin_again_with(caller, &account, client)
        })
    }

    fn google_page(
        &self,
        caller: OwnedUniqueName,
        account: Option<String>,
        draft: Option<String>,
        page: GooglePage,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.google_page(&caller, account.as_deref(), draft.as_deref(), page)
        })
    }

    fn reauthenticate_account(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move { self.ready().await?.begin_again(caller, &account) })
    }

    fn set_client_id(
        &self,
        caller: OwnedUniqueName,
        account: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            let client_id = parse_client_id(client_id.as_deref())?;
            let client = signin::Client::Microsoft(client_id, signin::Way::Browser);
            running.begin_again_with(caller, &account, client)
        })
    }

    fn rename_account(
        &self,
        account: String,
        name: String,
    ) -> BoxFuture<'_, Result<RenameResult, DaemonError>> {
        Box::pin(async move { self.ready().await?.rename_account(&account, name).await })
    }

    fn sign_out(
        &self,
        caller: OwnedUniqueName,
        account: String,
        when_store_unreachable: WhenStoreUnreachable,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            self.ready()
                .await?
                .sign_out(caller, account, when_store_unreachable)
        })
    }

    fn cancel_sign_out(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.cancel_sign_out(&caller, &id) })
    }

    fn report_view(
        &self,
        caller: OwnedUniqueName,
        account: Option<String>,
        page: Page,
        focused: bool,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            self.ready()
                .await?
                .report_view(caller, account, page, focused)
        })
    }

    fn folder_tree_status(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FolderTreeStatus, DaemonError>> {
        Box::pin(async move { self.ready().await?.folder_tree_status(&account) })
    }

    fn folder_tree_summary(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FolderTreeSummary, DaemonError>> {
        Box::pin(async move { self.ready().await?.folder_tree_summary(&account).await })
    }

    fn list_remote_folders(
        &self,
        account: String,
        folder: Option<String>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> BoxFuture<'_, Result<RemoteFolderPage, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .list_remote_folders(&account, folder.as_deref(), after, limit)
                .await
        })
    }

    fn find_remote_folder(
        &self,
        account: String,
        path: Vec<String>,
    ) -> BoxFuture<'_, Result<FoundFolder, DaemonError>> {
        Box::pin(async move { self.ready().await?.find_remote_folder(&account, path).await })
    }

    fn list_unusable_items(
        &self,
        account: String,
        after: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<UnusableItemPage, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .list_unusable_items(&account, after.as_deref(), limit)
                .await
        })
    }

    fn selection(&self, account: String) -> BoxFuture<'_, Result<Selection, DaemonError>> {
        Box::pin(async move { self.ready().await?.selection(&account).await })
    }

    fn set_selection(
        &self,
        account: String,
        excluded: Vec<String>,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.set_selection(&account, &excluded).await })
    }

    fn list_remote_others(
        &self,
        account: String,
        folder: Option<String>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> BoxFuture<'_, Result<RemoteOtherPage, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .list_remote_others(&account, folder.as_deref(), after, limit)
                .await
        })
    }

    fn preview_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
        excluded: Vec<String>,
        include: Vec<String>,
        check: Option<String>,
    ) -> BoxFuture<'_, Result<SelectionPreview, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .preview_selection(&caller, &account, &excluded, &include, check.as_deref())
                .await
        })
    }

    fn apply_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
        excluded: Vec<String>,
        include: Vec<String>,
        grace: u32,
    ) -> BoxFuture<'_, Result<SelectionAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .apply_selection(&caller, &account, &excluded, &include, grace)
                .await
        })
    }

    fn pending_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<PendingSelection, DaemonError>> {
        Box::pin(async move { self.ready().await?.pending_selection(&caller, &account) })
    }

    fn pending_change(
        &self,
        caller: OwnedUniqueName,
        id: String,
        step: ChangeStep,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.pending_change(&caller, &id, step).await })
    }

    fn dismiss_tree_notice(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.dismiss_tree_notice(&account).await })
    }

    fn proposed_sync_root(&self, account: String) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.proposed_sync_root(&account).await
        })
    }

    fn check_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.check_sync_root(&caller, &account, path).await
        })
    }

    fn finish_setup(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
        excluded: Vec<String>,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .finish_setup(&caller, &account, &check_token, excluded, None)
                .await
        })
    }

    fn finish_setup_as(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: Option<String>,
        excluded: Vec<String>,
        files: FilesMode,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            let when_opened = match files {
                FilesMode::WhenOpened => true,
                FilesMode::Everything => false,
                FilesMode::Unknown => {
                    return Err(DaemonError::InvalidArgument(
                        "not known how the files are to be kept".to_owned(),
                    ));
                }
            };
            // Only macOS chooses the folder, and only for files that download when they are opened: then there is none
            // to check.
            #[cfg(target_os = "macos")]
            if check_token.is_none() && when_opened {
                return running.finish_setup_by_system(&account, excluded).await;
            }
            let token = check_token.ok_or_else(|| {
                DaemonError::InvalidArgument(
                    "choose a folder and check it first: this system doesn't choose one".to_owned(),
                )
            })?;
            running
                .finish_setup(&caller, &account, &token, excluded, Some(when_opened))
                .await
        })
    }

    fn before_removal(&self) -> BoxFuture<'_, Result<Removal, DaemonError>> {
        Box::pin(async move { self.ready().await?.before_removal().await })
    }

    fn make_ready_for_removal(&self, told: u64) -> BoxFuture<'_, Result<Removal, DaemonError>> {
        Box::pin(async move { self.ready().await?.make_ready_for_removal(told).await })
    }

    fn files_not_opened(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FilesNotOpened, DaemonError>> {
        Box::pin(async move { self.ready().await?.files_not_opened(&account) })
    }

    fn dismiss_files_not_opened(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.dismiss_files_not_opened(&account) })
    }

    fn files_here(&self, account: String) -> BoxFuture<'_, Result<FilesHere, DaemonError>> {
        Box::pin(async move { self.ready().await?.files_here(&account).await })
    }

    fn change_files(
        &self,
        account: String,
        files: FilesMode,
        free_up: bool,
    ) -> BoxFuture<'_, Result<ChangeFilesAnswer, DaemonError>> {
        Box::pin(async move {
            self.ready()
                .await?
                .change_files(&account, files, free_up)
                .await
        })
    }

    fn place_for_files(
        &self,
        account: String,
        folder: Option<String>,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.place_for_files(&account, folder.as_deref()).await
        })
    }

    fn keep_everything_in(
        &self,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<ChangeFilesAnswer, DaemonError>> {
        Box::pin(async move { self.ready().await?.keep_everything_in(&account, path).await })
    }

    fn list_always_kept(
        &self,
        account: String,
        after: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<AlwaysKeptPage, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .list_always_kept(&account, after.as_deref(), limit)
                .await
        })
    }

    fn set_always_kept(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        kept: bool,
        grace: u32,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .set_always_kept(caller, files, kept, grace, tell)
                .await
        })
    }

    fn free_up_space(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        grace: u32,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.free_up_space(caller, files, grace, tell).await
        })
    }

    fn download_now(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        Box::pin(async move { self.ready().await?.download_now(caller, files, tell).await })
    }

    fn freed_up(
        &self,
        caller: OwnedUniqueName,
        account: String,
        change: String,
    ) -> BoxFuture<'_, Result<FreedUp, DaemonError>> {
        Box::pin(async move { self.ready().await?.freed_up(&caller, &account, &change) })
    }

    fn stop_fetch(&self, account: String, fetch: u64) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.stop_fetch(&account, fetch) })
    }

    fn locate_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.locate_sync_root(&caller, &account, path).await
        })
    }

    fn use_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.use_sync_root(&caller, &account, &check_token).await
        })
    }

    fn download_again(&self, account: String) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.download_again(&account).await
        })
    }

    fn continue_with_folder(
        &self,
        account: String,
        files: u64,
        more: bool,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.continue_with_folder(&account, files, more).await
        })
    }

    fn prepare_adopt_drive(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<DriveAdoption, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.prepare_adopt_drive(&caller, &account).await
        })
    }

    fn adopt_replaced_drive(
        &self,
        caller: OwnedUniqueName,
        account: String,
        drive_token: String,
    ) -> BoxFuture<'_, Result<AdoptResult, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .adopt_replaced_drive(&caller, &account, &drive_token)
                .await
        })
    }

    fn adopt_drive_in_folder(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .adopt_drive_in_folder(&caller, &account, &check_token)
                .await
        })
    }

    fn sync_both_ways(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.sync_both_ways(&account).await
        })
    }

    fn sync_root_status(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<SyncRootStatus, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.sync_root_status(&account).await
        })
    }

    fn sync_progress(&self, account: String) -> BoxFuture<'_, Result<SyncProgress, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.sync_progress(&account)
        })
    }

    fn activity(
        &self,
        account: String,
        before: Option<u64>,
        limit: u32,
    ) -> BoxFuture<'_, Result<ActivityPage, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.activity(&account, before, limit)
        })
    }

    fn sync_issues(&self, account: String) -> BoxFuture<'_, Result<SyncIssues, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.sync_issues(&account)
        })
    }

    fn sync_issue_items(
        &self,
        account: String,
        group: IssueGroup,
        section: IssueSection,
        after_id: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<IssuePage, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .sync_issue_items(&account, group, section, after_id, limit)
                .await
        })
    }

    fn conflicts(
        &self,
        account: String,
        before: Option<u64>,
        limit: u32,
    ) -> BoxFuture<'_, Result<ConflictPage, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.conflicts(&account, before, limit).await
        })
    }

    fn keep_conflict_version(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflict: u64,
        generation: String,
        keep: KeptVersion,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .keep_conflict_version(&caller, &account, (conflict, generation), keep, grace)
                .await
        })
    }

    fn review_conflict(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflict: u64,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .review_conflict(&caller, &account, conflict, grace)
                .await
        })
    }

    fn review_conflicts(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflicts: Vec<u64>,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .review_conflicts(&caller, &account, &conflicts, grace)
                .await
        })
    }

    fn retry_sync_issues(
        &self,
        account: String,
        _group: IssueGroup,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.retry_sync_issues(&account)
        })
    }

    fn dismiss_sync_issues(
        &self,
        account: String,
        group: IssueGroup,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.dismiss_sync_issues(&account, group).await
        })
    }

    fn dismiss_trash_notices(
        &self,
        account: String,
        until: i64,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.dismiss_notices(&account, IssueGroup::ChangedInTrash, until)
        })
    }

    fn dismiss_notices(
        &self,
        account: String,
        group: IssueGroup,
        until: i64,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.dismiss_notices(&account, group, until)
        })
    }

    fn answer_deleted_links(
        &self,
        account: String,
        items: Vec<String>,
        answer: LinkAnswer,
    ) -> BoxFuture<'_, Result<u32, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.answer_deleted_links(&account, &items, answer)
        })
    }

    fn restore_documents(
        &self,
        account: String,
        items: Vec<String>,
    ) -> BoxFuture<'_, Result<u32, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.restore_documents(&account, &items)
        })
    }

    fn web_page(
        &self,
        account: String,
        item: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.web_page(&account, item.as_deref()).await
        })
    }

    fn sync_anyway(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.sync_anyway(&account) })
    }

    fn settings(&self) -> BoxFuture<'_, Result<Settings, DaemonError>> {
        Box::pin(async move { Ok(self.ready().await?.settings().await) })
    }

    fn set_start_at_login(&self, on: bool) -> BoxFuture<'_, Result<StartAtLogin, DaemonError>> {
        Box::pin(async move { Ok(self.ready().await?.set_start_at_login(on).await) })
    }

    fn set_show_tray(&self, shown: bool) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.set_show_tray(shown).await })
    }

    fn set_appearance(&self, appearance: Appearance) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.set_appearance(appearance).await })
    }

    fn set_pause_on_metered(&self, on: bool) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { self.ready().await?.set_pause_on_metered(on).await })
    }

    fn take_requested_page(&self) -> BoxFuture<'_, Result<RequestedPage, DaemonError>> {
        Box::pin(async move { Ok(self.ready().await?.take_requested_page()) })
    }

    fn prepare_diagnostics(
        &self,
        caller: OwnedUniqueName,
        include_names: bool,
    ) -> BoxFuture<'_, Result<DiagnosticsPreview, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.prepare_diagnostics(caller, include_names).await
        })
    }

    fn save_diagnostics(
        &self,
        caller: OwnedUniqueName,
        id: String,
        file: OwnedFile,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.save_diagnostics(&caller, &id, file).await
        })
    }

    fn quit(&self) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            self.ready().await?.quit();
            Ok(())
        })
    }

    fn install_kind(&self) -> InstallKind {
        new_version::install_kind()
    }

    fn released_at(&self) -> Option<i64> {
        new_version::released_at()
    }

    fn check_new_version(&self) -> BoxFuture<'_, Result<NewVersion, DaemonError>> {
        Box::pin(async move {
            let online = self
                .running()
                .and_then(|running| running.shared.life.online());
            Ok(self.new_versions.check(online).await)
        })
    }

    fn cancel_new_version(&self) {
        self.new_versions.cancel();
    }

    fn safety_stops(&self, account: String) -> BoxFuture<'_, Result<Vec<SafetyStop>, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.safety_stops(&account).await
        })
    }

    fn safety_stop_files(
        &self,
        account: String,
        stop: String,
        offset: u32,
        limit: u32,
        sort: StopSort,
    ) -> BoxFuture<'_, Result<StopFilePage, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .safety_stop_files(&account, &stop, offset, limit, sort)
                .await
        })
    }

    fn resolve_safety_stop(
        &self,
        account: String,
        stop: String,
        choice: StopChoice,
    ) -> BoxFuture<'_, Result<StopAnswer, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.resolve_safety_stop(&account, &stop, choice).await
        })
    }

    fn pause(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.set_paused(&account, true).await
        })
    }

    fn resume(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.set_paused(&account, false).await
        })
    }

    fn open_sync_root(
        &self,
        account: String,
        activation_token: Option<String>,
    ) -> BoxFuture<'_, Result<ShowResult, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running.open_sync_root(&account, activation_token).await
        })
    }

    fn show_in_folder(
        &self,
        account: String,
        path: String,
        activation_token: Option<String>,
    ) -> BoxFuture<'_, Result<ShowResult, DaemonError>> {
        Box::pin(async move {
            let running = self.ready().await?;
            running
                .show_in_folder(&account, path, activation_token)
                .await
        })
    }

    // The answers come from `sites`, where each question has a function of the same name on `Core` itself.

    fn list_libraries(&self) -> BoxFuture<'_, Result<Vec<LibrarySummary>, DaemonError>> {
        Box::pin(async move {
            let libraries = Self::list_libraries(self).await?;
            Ok(libraries.into_iter().map(Into::into).collect())
        })
    }

    fn library_details(
        &self,
        library: String,
    ) -> BoxFuture<'_, Result<LibraryDetails, DaemonError>> {
        Box::pin(async move { Ok(Self::library_details(self, &library).await?.into()) })
    }

    fn sites_access(
        &self,
        account: String,
        again: bool,
    ) -> BoxFuture<'_, Result<SitesAccessAnswer, DaemonError>> {
        Box::pin(async move { wire::access(Self::sites_access(self, &account, again).await) })
    }

    fn begin_permission(
        &self,
        caller: OwnedUniqueName,
        account: String,
        permission: Permission,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        Box::pin(async move {
            let permission = wire::permission(permission).ok_or_else(|| {
                DaemonError::InvalidArgument("this permission isn't known".to_owned())
            })?;
            Self::begin_permission(self, caller, &account, permission).await
        })
    }

    fn find_sites(
        &self,
        caller: OwnedUniqueName,
        account: String,
        words: String,
        next: Option<String>,
    ) -> BoxFuture<'_, Result<SitePage, DaemonError>> {
        Box::pin(async move {
            let found = Self::find_sites(self, &caller, &account, &words, next.as_deref());
            wire::sites(found.await)
        })
    }

    fn site_libraries(
        &self,
        caller: OwnedUniqueName,
        account: String,
        site: String,
        next: Option<String>,
    ) -> BoxFuture<'_, Result<SiteLibraryPage, DaemonError>> {
        Box::pin(async move {
            let found = Self::site_libraries(self, &caller, &account, &site, next.as_deref());
            wire::libraries(found.await)
        })
    }

    fn look_at_address(
        &self,
        caller: OwnedUniqueName,
        account: String,
        address: String,
    ) -> BoxFuture<'_, Result<AddressAnswer, DaemonError>> {
        Box::pin(async move {
            wire::address(Self::look_at_address(self, &caller, &account, &address).await)
        })
    }

    fn library_shortcuts(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<LibraryShortcuts, DaemonError>> {
        Box::pin(
            async move { wire::shortcuts(Self::library_shortcuts(self, &caller, &account).await) },
        )
    }

    fn add_library(
        &self,
        caller: OwnedUniqueName,
        account: String,
        drive: String,
        starts_with: Option<StartFolder>,
    ) -> BoxFuture<'_, Result<AddLibraryAnswer, DaemonError>> {
        Box::pin(async move {
            let starts_with = starts_with.map(Into::into);
            wire::added(Self::add_library(self, &caller, &account, &drive, starts_with).await)
        })
    }

    fn stop_library(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { Self::stop_library(self, &library).await })
    }

    fn cancel_library(&self, library: String) -> BoxFuture<'_, Result<bool, DaemonError>> {
        Box::pin(async move { Self::cancel_library(self, &library).await })
    }

    fn try_writing_again(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { Self::try_writing_again(self, &library).await })
    }

    fn dismiss_read_only(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        Box::pin(async move { Self::dismiss_read_only(self, &library).await })
    }
}
