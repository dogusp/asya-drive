//! The state every task of the core shares: the accounts as they live in this run, the
//! operations in progress, the account file and the events going out.
//!
//! The state sits behind one synchronous lock that is never held across an `await`; the account
//! file is written by one writer at a time, each write taking a snapshot after it got its turn,
//! so the last write always holds the newest state.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use asya_drive_ipc::{
    Event,
    types::{
        AccountDetails, AccountProblem, AccountState, AccountStatus, AccountStorage,
        AccountSummary, Page, StatusReason, StorageError, StorageLevel, TreeProblem,
    },
};
use asya_drive_log::chain;
use asya_drive_onedrive::{CancelHandle, PastedRedirect};
use asya_drive_secrets::StoreWatch;
use tokio::{
    sync::{Notify, mpsc, watch},
    task::JoinSet,
};
use tracing::warn;
use zbus::names::OwnedUniqueName;

use crate::{
    cancel::Cancel,
    clients::Drafts,
    env::{Environment, Google},
    errors,
    file::{
        self, AccountFile, AccountRecord, FileError, LeavingFolder, LeftPrompts, LostFolder,
        LostKind, MAX_LOST, Pending, QueuedDeletion, Stored, TreeNoticeRecord,
    },
    libraries::LibraryRecord,
    life::Life,
    pending::Changes,
    provider::{Identity, Service, Session},
    status::{self, Facts, StoreBlock},
    syncing::{
        AccountSync, Synced, reach::Looks, record::FolderRecord, selection::Previews, setup::Checks,
    },
    tree::AccountTree,
    waiting::{Before, UserActions, backoff},
};

/// One account in this run.
#[derive(Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about the account"
)]
pub(crate) struct Live {
    /// What is kept between runs.
    pub(crate) record: AccountRecord,
    /// Why the password store cannot give its sign-in, when it cannot.
    pub(crate) block: Option<StoreBlock>,
    /// The password store answered and holds no sign-in for it (in this run only: it may come
    /// back, with the keyring that holds it set as the default again).
    pub(crate) token_missing: bool,
    /// What the password store said, as the text behind **Show details**, while `block` or
    /// `token_missing` holds.
    pub(crate) store_details: Option<String>,
    /// A check runs now.
    pub(crate) checking: bool,
    /// When the last check ended.
    pub(crate) last_check: Option<Instant>,
    /// When `CheckNow` last woke the task: the 30-second gap counts from it as well.
    pub(crate) last_wake: Option<Instant>,
    /// When `RetrySyncIssues` last had the engine try again: the same gap counts from it.
    pub(crate) last_retry: Option<Instant>,
    /// The provider asked to wait until then (throttled): no check is made sooner, on request or
    /// not.
    pub(crate) retry_at: Option<Instant>,
    /// A rotated sign-in cannot be stored without a prompt of the password store, which
    /// background work never shows: it waits for the user to unlock (shown as a locked keyring).
    /// The writer (by its number) that waits; `None` when none does.
    pub(crate) writes_blocked: Option<u64>,
    /// Why the last check of the storage failed (offline, throttled, the provider's error).
    pub(crate) last_error: Option<StorageError>,
    /// The Google Drive API is off for the user's project, as the last check found: nothing of the
    /// drive can be read, though the sign-in is good.
    pub(crate) api_off: bool,
    /// It is being signed out.
    pub(crate) signing_out: bool,
    /// Its task, while it runs.
    pub(crate) runtime: Option<Runtime>,
    /// The session that knows its newest refresh token, which the password store may not have yet. The
    /// next one takes over from it, and only then is put here in its place; it outlives the task. `None`
    /// once the account is signed out, and before the first one was loaded.
    pub(crate) last_session: Option<Session>,
    /// Its folder tree. One for as long as the account exists: the state database can be open
    /// only once.
    pub(crate) tree: Arc<AccountTree>,
    /// The handles of its sync engine: one for as long as the account exists, as there is one engine
    /// at a time.
    pub(crate) sync: Arc<AccountSync>,
    /// What the engine last said.
    pub(crate) synced: Synced,
    /// The user lets large files go on a metered network, until they are done.
    pub(crate) anyway: bool,
}

/// The handles of an account's task.
#[derive(Debug, Clone)]
pub(crate) struct Runtime {
    /// Wakes the task for a check now.
    pub(crate) wake: Arc<Notify>,
    /// Wakes the change feed for a look now.
    pub(crate) feed_wake: Arc<Notify>,
    /// Ends the change feed's wait between two rounds; no rest, and no wait for Microsoft.
    pub(crate) feed_soon: Arc<Notify>,
    /// The session the change feed may use: there once its identity check passed, gone when the
    /// task gives it up.
    pub(crate) session: Arc<watch::Sender<Option<Session>>>,
    /// Stops the task, its writer of rotated sign-ins and the change feed.
    pub(crate) stop: Cancel,
}

impl Runtime {
    pub(crate) fn new() -> Self {
        Self {
            wake: Arc::default(),
            feed_wake: Arc::default(),
            feed_soon: Arc::default(),
            session: Arc::new(watch::Sender::new(None)),
            stop: Cancel::new(),
        }
    }
}

impl Live {
    pub(crate) fn new(record: AccountRecord) -> Self {
        Self {
            block: None,
            token_missing: false,
            store_details: None,
            checking: false,
            last_check: None,
            last_wake: None,
            last_retry: None,
            retry_at: None,
            writes_blocked: None,
            last_error: None,
            api_off: false,
            signing_out: false,
            runtime: None,
            last_session: None,
            tree: Arc::new(AccountTree::new(record.service().hash())),
            record,
            sync: Arc::default(),
            synced: Synced::default(),
            anyway: false,
        }
    }

    /// Whether the window may see it: not while it is being added.
    pub(crate) fn visible(&self) -> bool {
        self.record.pending != Some(Pending::Adding)
    }

    /// Whether its task may run: not while it is being added or signed out.
    pub(crate) fn startable(&self) -> bool {
        !self.signing_out && self.record.pending.is_none()
    }

    pub(crate) fn facts(&self) -> Facts {
        Facts {
            block: self
                .block
                .or(self.writes_blocked.map(|_| StoreBlock::Locked)),
            signed_out: self
                .record
                .signed_out
                .as_ref()
                .map(|signed_out| signed_out.reason.reason())
                .or(self.token_missing.then_some(StatusReason::Missing)),
        }
    }

    pub(crate) fn summary(&self) -> AccountSummary {
        let identity = &self.record.identity;
        AccountSummary {
            id: self.record.id.clone(),
            name: self.record.name.clone(),
            provider: identity.service().id().to_owned(),
            kind: identity.kind(),
            email: identity.email().to_owned(),
            state: self.status().state,
            setup_finished: self.record.folder.is_some(),
        }
    }

    pub(crate) fn storage(&self) -> AccountStorage {
        let stored = self.record.storage.as_ref();
        AccountStorage {
            used: stored.and_then(|storage| storage.used),
            total: stored.and_then(|storage| storage.total),
            used_in_drive: stored.and_then(|storage| storage.used_in_drive),
            used_in_trash: stored.and_then(|storage| storage.used_in_trash),
            level: stored.map_or(StorageLevel::Normal, status::level),
            updated_at: stored.map(|storage| storage.checked_at),
            checking: self.checking,
            last_error: status::storage_blocked(self.facts())
                .or(self
                    .record
                    .replaced_by
                    .is_some()
                    .then_some(StorageError::DriveReplaced))
                .or(self.last_error),
        }
    }

    /// Records what the password store said when the sign-in was needed: `block` (`None`: it
    /// holds no sign-in for the account), with the text behind **Show details**.
    pub(crate) fn store_refused(&mut self, block: Option<StoreBlock>, details: String) {
        self.token_missing = block.is_none();
        self.block = block;
        self.store_details = Some(details);
    }

    /// The password store gave the sign-in.
    pub(crate) fn store_answered(&mut self) {
        self.token_missing = false;
        self.block = None;
        self.store_details = None;
    }

    /// What stands behind the state shown (DESIGN §5.4).
    pub(crate) fn problem(&self) -> AccountProblem {
        let identity = &self.record.identity;
        let signed_out = self.record.signed_out.as_ref();
        let shown = self.status();
        let reason = shown.reason;
        let details = match shown.state {
            AccountState::SignedOut if reason != Some(StatusReason::Missing) => {
                signed_out.and_then(|signed_out| signed_out.details.clone())
            }
            AccountState::KeyringLocked if self.block.is_none() => {
                Some(errors::renewed_sign_in_waits())
            }
            AccountState::KeyringLocked
            | AccountState::SignedOut
            | AccountState::SecretStoreMissing
            | AccountState::NoDefaultKeyring => self.store_details.clone(),
            _ => self.sync_details(),
        };
        let needs_consent = reason == Some(StatusReason::AdminConsentRequired);
        AccountProblem {
            details,
            organisation: identity.organisation().map(str::to_owned),
            admin_consent_address: needs_consent
                .then(|| identity.admin_consent_address(&self.record.client_id))
                .flatten(),
            project: self.record.project.clone(),
        }
    }

    /// Whether the account's task may be woken for a check at `now`, for any caller's request:
    /// not while a check runs, nor when the last check or wake-up was less than `gap` ago, nor
    /// before the time the provider asked to wait for (throttled). However often it is asked, the
    /// task wakes at most once per gap.
    pub(crate) fn may_check(&self, now: Instant, gap: Duration) -> bool {
        let recent =
            |at: Option<Instant>| at.is_some_and(|at| now.saturating_duration_since(at) < gap);
        !self.checking
            && !recent(self.last_check)
            && !recent(self.last_wake)
            && self.retry_at.is_none_or(|at| now >= at)
    }

    /// Wakes the account's task for a check, when it has one; with `changes`, its change feed too,
    /// which ends a rest of the feed: only for what the user asked for.
    pub(crate) fn wake(&mut self, now: Instant, changes: bool) {
        if let Some(runtime) = &self.runtime {
            self.last_wake = Some(now);
            runtime.wake.notify_one();
            if changes {
                runtime.feed_wake.notify_one();
            }
        }
    }

    /// The network is there again, or the computer woke up: whatever waits for the drive asks it now,
    /// but never before the time the provider asked to wait for, and a rest of the feed goes on.
    pub(crate) fn go_on(&mut self, now: Instant) {
        if self.retry_at.is_none_or(|at| now >= at) {
            self.wake(now, false);
            if let Some(runtime) = &self.runtime {
                runtime.feed_soon.notify_one();
            }
        }
        self.sync.look();
    }

    /// Takes the account's identity as the provider gives it now; whether it has another drive. With a
    /// sync folder another drive is only noted: a folder is never compared with a drive it was not
    /// synced with before the user said so.
    ///
    /// A sign-in while the Google Drive API was off says nothing of the drive, which stays as it is
    /// known then.
    pub(crate) fn set_identity(&mut self, identity: Identity) -> bool {
        if identity.drive_id().is_none() {
            return false;
        }
        if self.record.folder.is_some() {
            if !self.record.identity.same_account(&identity) {
                self.record.replaced_by = Some(identity);
                return false;
            }
            self.record.replaced_by = None;
        }
        self.take_drive(identity)
    }

    /// Takes `identity`, whatever its drive; whether that is another one.
    pub(crate) fn take_drive(&mut self, identity: Identity) -> bool {
        let old = self.record.identity.drive_id().map(str::to_owned);
        let moved = identity.drive_id() != old.as_deref();
        self.record.identity = identity;
        if moved {
            let new = self.record.identity.drive_id();
            let replaced = &mut self.record.replaced_drives;
            replaced.retain(|drive| Some(drive.as_str()) != new && Some(drive) != old.as_ref());
            replaced.extend(old);
            self.tree.drive_changed();
        }
        moved
    }

    pub(crate) fn details(&self) -> AccountDetails {
        AccountDetails {
            client_id: self.record.client_id.to_string(),
            builtin_client_id: self.record.client_id.is_builtin(),
            path: self
                .record
                .folder
                .as_ref()
                .map(|folder| folder.path.clone()),
        }
    }
}

/// A sign-in in progress.
#[derive(Debug)]
pub(crate) struct SignInOp {
    /// The connection that started it: the only one that sees it.
    pub(crate) caller: OwnedUniqueName,
    /// The account it signs in again, `None` for a new one.
    pub(crate) account: Option<String>,
    /// Stops it.
    pub(crate) cancel: Cancel,
    /// Stops its browser sign-in, once it has one.
    pub(crate) provider_cancel: Option<CancelHandle>,
    /// The sign-in page's address, once it has one.
    pub(crate) address: Option<String>,
    /// Takes the address another device's browser ended at, once the page has one.
    pub(crate) pasted: Option<PastedRedirect>,
}

impl SignInOp {
    pub(crate) fn cancel(&self) {
        self.cancel.cancel();
        if let Some(handle) = &self.provider_cancel {
            handle.cancel();
        }
    }
}

/// A sign-out in progress.
#[derive(Debug)]
pub(crate) struct SignOutOp {
    pub(crate) caller: OwnedUniqueName,
    pub(crate) cancel: Cancel,
}

/// What a connection's window shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct View {
    pub(crate) account: Option<String>,
    pub(crate) page: Page,
    pub(crate) focused: bool,
}

/// The sync folder of a removed account whose engine may still be in it, or whose files are still to be moved
/// back out of their storage folder. The second is in the account file until it is done.
#[derive(Debug)]
pub(crate) struct Leaving {
    /// The number of whoever reserved it. A setup and a sign-out can do that for one folder at a time, and each may take
    /// back only its own.
    pub(crate) reservation: u64,
    /// The account's id.
    pub(crate) account: String,
    /// Its name.
    pub(crate) name: String,
    pub(crate) folder: FolderRecord,
}

impl State {
    /// Keeps `folder`, which `account` had, from everybody until its files are back at its own place; the number of the
    /// entry.
    pub(crate) fn reserve(&mut self, account: String, name: String, folder: FolderRecord) -> u64 {
        self.last_reservation += 1;
        self.leaving.push(Leaving {
            reservation: self.last_reservation,
            account,
            name,
            folder,
        });
        self.last_reservation
    }
}

/// Everything behind the lock.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) accounts: Vec<Live>,
    /// The `SharePoint` libraries below them. Nothing runs for them yet (`crate::libraries`).
    pub(crate) libraries: Vec<LibraryRecord>,
    /// The folders no account may take yet: a removed account's engine can be in the middle of a
    /// step in one, and nothing else keeps two engines out of one folder.
    pub(crate) leaving: Vec<Leaving>,
    /// The last [`Leaving::reservation`]; 0: of an entry that was there at the start.
    last_reservation: u64,
    /// What the user is still to be told of.
    pub(crate) lost: Vec<LostFolder>,
    pub(crate) pending_deletions: Vec<QueuedDeletion>,
    /// The removed accounts whose state databases are still to delete.
    pub(crate) pending_databases: Vec<String>,
    /// Those of them the worker may delete now: the removal is in the account file, so no failed
    /// write brings the account back, and the database is closed.
    pub(crate) deletable_databases: Vec<String>,
    pub(crate) sign_ins: HashMap<String, SignInOp>,
    pub(crate) sign_outs: HashMap<String, SignOutOp>,
    pub(crate) views: HashMap<OwnedUniqueName, View>,
    /// What the checks of folders and drives found, for the calls that act on it.
    pub(crate) checks: Checks,
    /// The clients of Google's the callers gave, until a sign-in with them succeeded.
    pub(crate) clients: Drafts,
    /// The changes the callers can still take back.
    pub(crate) changes: Changes,
    /// The previews of a choice of folders being worked out.
    pub(crate) previews: Previews,
    /// One lock per account for its sign-in in the password store: stores and deletions of one
    /// account never overlap (ARCHITECTURE §8).
    pub(crate) secret_locks: HashMap<String, Arc<tokio::sync::Mutex<()>>>,
}

impl State {
    /// Whether a window shows the page of account `id`.
    pub(crate) fn shows(&self, id: &str) -> bool {
        let mut views = self.views.values();
        views.any(|view| view.page == Page::Account && view.account.as_deref() == Some(id))
    }

    pub(crate) fn live(&self, id: &str) -> Option<&Live> {
        self.accounts.iter().find(|live| live.record.id == id)
    }

    pub(crate) fn live_mut(&mut self, id: &str) -> Option<&mut Live> {
        self.accounts.iter_mut().find(|live| live.record.id == id)
    }

    /// The account the window may see.
    pub(crate) fn visible(&self, id: &str) -> Option<&Live> {
        self.live(id).filter(|live| live.visible())
    }

    /// Forgets the secret lock of account `id` when nothing needs it any more: the account is
    /// gone, its sign-in is not queued, and nobody holds or waits for the lock (whoever does
    /// holds a clone of it).
    pub(crate) fn release_secret_lock(&mut self, id: &str) {
        let needed = self.live(id).is_some()
            || self
                .pending_deletions
                .iter()
                .any(|queued| queued.account == id)
            || self
                .secret_locks
                .get(id)
                .is_some_and(|lock| Arc::strong_count(lock) > 1);
        if !needed {
            self.secret_locks.remove(id);
        }
    }
}

/// The core's shared parts.
pub(crate) struct Shared {
    pub(crate) env: Environment,
    /// Makes the clients of Google accounts; `None`: this daemon has none
    /// ([`crate::Core::with_google`]).
    pub(crate) google: Option<Arc<dyn Google>>,
    file: AccountFile,
    state: Mutex<State>,
    /// Whose turn it is to write the account file; held until the write is done, also when the
    /// caller stopped waiting for it.
    file_turn: Arc<tokio::sync::Mutex<()>>,
    events: mpsc::UnboundedSender<Event>,
    /// Stops everything: the daemon is stopping.
    pub(crate) stop: Cancel,
    /// Wakes the worker that deletes queued sign-ins.
    pub(crate) deletions: Notify,
    /// Wakes the worker that deletes the state databases of removed accounts.
    pub(crate) databases: Notify,
    /// The changes of the password store; `None` when it cannot be watched.
    store_watch: Option<StoreWatch>,
    /// Whether an `UnlockKeyring` runs.
    pub(crate) unlocking: std::sync::atomic::AtomicBool,
    /// Renames run one at a time, so a failed write undoes only its own rename.
    pub(crate) renames: tokio::sync::Mutex<()>,
    /// The steps that change an account's sync folder run one at a time, for all accounts: each looks
    /// at the folders of the others.
    pub(crate) setups: tokio::sync::Mutex<()>,
    /// The looks at sync folders that have not ended.
    pub(crate) looks: Looks,
    /// The programs are about to be removed: no account's task starts anything any more.
    pub(crate) is_removed: std::sync::atomic::AtomicBool,
    /// The sync folders with files on demand that this daemon has for itself, by their markers. Only
    /// [`shelf`](crate::syncing::shelf) uses it, on threads that may wait.
    pub(crate) folders: Mutex<HashMap<String, asya_drive_state::FolderLock>>,
    /// The settings, and what is known of the desktop.
    pub(crate) life: Life,
    /// Counts the user's own dealings with the password store (an unlock they asked for, a
    /// sign-in or sign-out that reached the store): background work that needs a prompt waits
    /// for the next one and only then may show it.
    user_acted: watch::Sender<u64>,
    /// How much of the user's own work with the password store runs now ([`UserWork`]).
    user_works: watch::Sender<usize>,
    tasks: Mutex<JoinSet<()>>,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared")
            .field("env", &self.env)
            .finish_non_exhaustive()
    }
}

/// What the window sees of one account, to tell which events a change needs.
#[derive(PartialEq)]
struct Seen {
    summary: AccountSummary,
    status: AccountStatus,
    storage: AccountStorage,
    details: AccountDetails,
    problem: AccountProblem,
}

/// What the account itself says about its folder tree: why it cannot be read, and what happened
/// to its state database.
type SeenOfTree = (Option<TreeProblem>, Option<TreeNoticeRecord>);

impl Seen {
    fn of(live: &Live) -> Option<Self> {
        live.visible().then(|| Self {
            summary: live.summary(),
            status: live.status(),
            storage: live.storage(),
            details: live.details(),
            problem: live.problem(),
        })
    }
}

impl Shared {
    /// The account file, for what is kept beside it. The accounts themselves are written by
    /// [`save`](Self::save) alone.
    pub(crate) fn file(&self) -> AccountFile {
        self.file.clone()
    }

    pub(crate) fn new(
        env: Environment,
        file: AccountFile,
        stored: Stored,
        store_watch: Option<StoreWatch>,
        events: mpsc::UnboundedSender<Event>,
    ) -> Self {
        Self {
            env,
            google: None,
            life: Life::new(file.clone()),
            file,
            state: Mutex::new(State {
                accounts: stored.accounts.into_iter().map(Live::new).collect(),
                libraries: stored.libraries,
                pending_deletions: stored.pending_key_deletions,
                deletable_databases: stored.pending_database_deletions.clone(),
                pending_databases: stored.pending_database_deletions,
                leaving: (stored.leaving_folders.into_iter())
                    .map(|left| Leaving {
                        reservation: 0,
                        account: left.account,
                        name: left.name,
                        folder: left.folder,
                    })
                    .collect(),
                lost: stored.lost_folders,
                ..State::default()
            }),
            file_turn: Arc::default(),
            events,
            stop: Cancel::new(),
            deletions: Notify::new(),
            databases: Notify::new(),
            store_watch,
            unlocking: std::sync::atomic::AtomicBool::new(false),
            renames: tokio::sync::Mutex::new(()),
            setups: tokio::sync::Mutex::new(()),
            looks: Looks::default(),
            is_removed: std::sync::atomic::AtomicBool::new(false),
            folders: Mutex::default(),
            user_acted: watch::Sender::new(0),
            user_works: watch::Sender::new(0),
            tasks: Mutex::new(JoinSet::new()),
        }
    }

    /// The same with accounts of Google's.
    pub(crate) fn with_google(self, google: Option<Arc<dyn Google>>) -> Self {
        Self { google, ..self }
    }

    /// Whether this daemon works with accounts of `service`.
    pub(crate) fn offers(&self, service: Service) -> bool {
        match service {
            Service::OneDrive => true,
            Service::Google => self.google.is_some(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic while holding the lock leaves the state as it was at that point, which is
        // still a valid state: every change is made in one step under the lock.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `f` on the state.
    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.lock())
    }

    /// Changes account `id` with `f` and sends the events the change needs; `None` when the
    /// account does not exist.
    pub(crate) fn update<T>(&self, id: &str, f: impl FnOnce(&mut Live) -> T) -> Option<T> {
        let of_tree = |live: &Live| -> Option<SeenOfTree> {
            live.visible()
                .then(|| (live.tree_blocked(), live.record.tree_notice))
        };
        let (result, before, after, tree_changed) = {
            let mut state = self.lock();
            let live = state.live_mut(id)?;
            let (before, tree, wish) = (Seen::of(live), of_tree(live), live.wish());
            let result = f(live);
            if live.wish() != wish {
                live.sync.poke();
            }
            (result, before, Seen::of(live), of_tree(live) != tree)
        };
        self.announce(id, before.as_ref(), after.as_ref());
        if tree_changed {
            self.emit(Event::FolderTreeChanged(id.to_owned()));
        }
        Some(result)
    }

    /// Runs `change`, which changes something the account's state is made of outside this lock (its
    /// folder tree), and sends the events that needs. Changes that come together may each send one.
    pub(crate) fn watching<T>(&self, id: &str, change: impl FnOnce() -> T) -> T {
        let seen = || self.with(|state| state.live(id).and_then(Seen::of));
        let before = seen();
        let result = change();
        self.announce(id, before.as_ref(), seen().as_ref());
        result
    }

    /// Has the account's engine host look again at what it is to do.
    pub(crate) fn poke(&self, id: &str) {
        self.with(|state| {
            if let Some(live) = state.live(id) {
                live.sync.poke();
            }
        });
    }

    /// Sends the events for a change of account `id` from `before` to `after`.
    fn announce(&self, id: &str, before: Option<&Seen>, after: Option<&Seen>) {
        if before == after {
            return;
        }
        let summary = |seen: Option<&Seen>| seen.map(|seen| seen.summary.clone());
        if summary(before) != summary(after) {
            self.emit(Event::AccountsChanged);
        }
        if after.is_some() {
            self.emit(Event::AccountChanged(id.to_owned()));
        }
    }

    /// The files of `folder`, which was to be an ordinary one again, are not where they were kept: the user is told
    /// where that was. The caller writes the account file, which then says so too.
    pub(crate) fn files_are_lost(&self, folder: &FolderRecord) {
        if let Some(storage) = &folder.storage {
            self.tell_of_files(folder, &storage.path, |_| {});
        }
    }

    /// The system kept files of `folder` in `place` that were changed there and never came to us: they are the user's,
    /// and nobody else knows of them. The caller writes the account file.
    pub(crate) fn files_were_kept(&self, folder: &FolderRecord, kept: &crate::on_demand::Kept) {
        self.tell_of_files(folder, &kept.place.to_string_lossy(), |lost| {
            lost.kept = true;
            lost.unsure = !kept.is_certain;
        });
    }

    /// The files of `folder`, which no account has any more, cannot be moved back yet, for the reason `why`: nothing in
    /// the window would say so. The caller writes the account file.
    pub(crate) fn files_wait(&self, folder: &FolderRecord, why: String) {
        if let Some(storage) = &folder.storage {
            self.tell_of_files(folder, &storage.path, |lost| lost.waits = Some(why));
        }
    }

    /// Those of the folder with the marker `marker` were moved, so nothing waits. The caller writes the account file.
    pub(crate) fn files_wait_no_more(&self, marker: &str) {
        self.with(|state| {
            state
                .lost
                .retain(|lost| lost.marker != marker || lost.kind() != LostKind::Waits);
        });
        self.life.changed();
    }

    fn tell_of_files(
        &self,
        folder: &FolderRecord,
        place: &str,
        what: impl FnOnce(&mut LostFolder),
    ) {
        self.with(|state| {
            let marker = &folder.marker;
            let of_account = state.accounts.iter().find_map(|live| {
                let own = live.record.folder.as_ref()?;
                (own.marker == *marker).then(|| (live.record.id.clone(), live.record.name.clone()))
            });
            let of_left = || {
                let left = state
                    .leaving
                    .iter()
                    .find(|left| left.folder.marker == *marker)?;
                Some((left.account.clone(), left.name.clone()))
            };
            let Some((account, name)) = of_account.or_else(of_left) else {
                return;
            };
            let mut lost = LostFolder {
                account,
                name,
                marker: marker.clone(),
                storage: place.to_owned(),
                at: crate::unix_now(),
                kept: false,
                unsure: false,
                waits: None,
            };
            what(&mut lost);
            let is_it =
                |known: &LostFolder| known.marker == lost.marker && known.kind() == lost.kind();
            // What is certain is not made less so.
            if lost.unsure && state.lost.iter().any(|known| is_it(known) && !known.unsure) {
                return;
            }
            state.lost.retain(|known| !is_it(known));
            state.lost.push(lost);
            let too_many = state.lost.len().saturating_sub(MAX_LOST);
            state.lost.drain(..too_many);
        });
        self.life.changed();
    }

    /// Sends the events for an account that was added, shown or removed.
    pub(crate) fn accounts_changed(&self) {
        self.emit(Event::AccountsChanged);
    }

    pub(crate) fn emit(&self, event: Event) {
        // The receiver lives as long as the daemon serves; after it is gone nobody listens.
        let _ = self.events.send(event);
        // The tray, the notifications and the network's side of syncing follow what is told.
        self.life.changed();
    }

    /// Records that the user just dealt with the password store, waking the background work
    /// that waits for it.
    pub(crate) fn user_acted(&self) {
        self.user_acted
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    /// Marks work of the user's own with the password store (a sign-in or sign-out reaching it,
    /// an unlock) as running until the guard is dropped. Background work lets go of a prompt it
    /// has open and opens none meanwhile: the store shows one prompt at a time, and the user must
    /// never wait behind one they did not ask for and may have forgotten.
    pub(crate) fn user_work(&self) -> UserWork<'_> {
        self.user_works.send_modify(|count| *count += 1);
        UserWork(self)
    }

    /// Ends when work of the user's own runs; at once when some does.
    pub(crate) async fn user_work_begins(&self) {
        let mut works = self.user_works.subscribe();
        // The sender lives in `self`: there is no error.
        let _ = works.wait_for(|count| *count > 0).await;
    }

    /// Ends when no work of the user's own runs; at once when none does.
    pub(crate) async fn user_work_ends(&self) {
        let mut works = self.user_works.subscribe();
        let _ = works.wait_for(|count| *count == 0).await;
    }

    /// Whether work of the user's own runs now.
    pub(crate) fn user_works(&self) -> bool {
        *self.user_works.borrow() > 0
    }

    /// The user's dealings with the password store from now on.
    pub(crate) fn user_actions(&self) -> UserActions {
        UserActions(self.user_acted.subscribe())
    }

    /// Where the password store and the user stand now: taken before the store is asked, so
    /// nothing that changes meanwhile is missed ([`Before`]).
    pub(crate) fn before(&self) -> Before {
        Before {
            changes: self.store_watch.as_ref().map(StoreWatch::changes),
            user: self.user_actions(),
        }
    }

    /// [`State::release_secret_lock`].
    pub(crate) fn release_secret_lock(&self, id: &str) {
        self.with(|state| state.release_secret_lock(id));
    }

    /// The lock of account `id`'s sign-in in the password store.
    pub(crate) fn secret_lock(&self, id: &str) -> Arc<tokio::sync::Mutex<()>> {
        self.with(|state| {
            Arc::clone(
                state
                    .secret_locks
                    .entry(id.to_owned())
                    .or_insert_with(Default::default),
            )
        })
    }

    /// Writes the account file with the state as it is once this write gets its turn.
    pub(crate) async fn persist(&self) -> Result<(), FileError> {
        let turn = Arc::clone(&self.file_turn).lock_owned().await;
        let stored = self.with(|state| Stored {
            accounts: state
                .accounts
                .iter()
                .map(|live| live.record.clone())
                .collect(),
            libraries: state.libraries.clone(),
            pending_key_deletions: state.pending_deletions.clone(),
            pending_database_deletions: state.pending_databases.clone(),
            lost_folders: state.lost.clone(),
            leaving_folders: (state.leaving.iter())
                .filter_map(|left| LeavingFolder::of(&left.account, &left.name, &left.folder))
                .collect(),
        });
        let file = self.file.clone();
        // The turn goes with the write: should the caller be cancelled, a later write, which holds
        // newer state, still comes after this one.
        let write = move || {
            let _turn = turn;
            file.save(&stored)
        };
        tokio::task::spawn_blocking(write)
            .await
            .map_err(|error| FileError::Io {
                what: "write",
                path: self.file.path(),
                source: std::io::Error::other(error.to_string()),
            })?
    }

    /// [`Shared::persist`], for changes that are already true in memory and whose loss in a
    /// crash the file's own rules repair (a pending mark finishes the change at the next
    /// start): a failure is logged.
    pub(crate) async fn persist_or_log(&self) {
        if let Err(error) = self.persist().await {
            warn!(error = %chain(&error), "cannot write the account file");
        }
    }

    /// [`Shared::persist`], tried again until it succeeds: for a change without which the file's
    /// rules would do harm at the next start. One last time when the daemon stops.
    pub(crate) fn persist_until_written(self: &Arc<Self>) {
        let shared = Arc::clone(self);
        self.spawn(async move {
            let mut failures = 0_u32;
            while let Err(error) = shared.persist().await {
                warn!(error = %chain(&error), "cannot write the account file; trying again");
                if shared.stop.is_cancelled() {
                    return;
                }
                tokio::select! {
                    () = tokio::time::sleep(backoff(&shared, failures)) => {}
                    () = shared.stop.cancelled() => {}
                }
                failures = failures.saturating_add(1);
            }
        });
    }

    /// Removes the account files set aside too long ago.
    pub(crate) async fn remove_old_copies(&self) {
        let file = self.file.clone();
        if let Err(error) = tokio::task::spawn_blocking(move || file.remove_old_copies()).await {
            warn!(%error, "cannot remove old account files set aside");
        }
    }

    /// Queues the sign-in of account `id` for deletion (the caller writes the file and wakes the
    /// worker); the password store may still save it through `prompts`.
    pub(crate) fn queue_deletion(state: &mut State, id: &str, prompts: Vec<LeftPrompts>) {
        file::queue_deletion(&mut state.pending_deletions, id, prompts);
    }

    /// Runs `task` until the daemon stops; [`Shared::join`] waits for it.
    pub(crate) fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let mut tasks = self.tasks.lock().unwrap_or_else(PoisonError::into_inner);
        // Finished tasks are collected as new ones start, so the set does not grow.
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
    }

    /// Waits for the tasks to end, at most `limit`; aborts what is left.
    pub(crate) async fn join(&self, limit: Duration) {
        let mut tasks =
            std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        let all = async { while tasks.join_next().await.is_some() {} };
        if tokio::time::timeout(limit, all).await.is_err() {
            warn!("some of the daemon's work did not stop in time and was cut short");
        }
    }
}

/// Work of the user's own with the password store, running until this is dropped
/// ([`Shared::user_work`]).
#[must_use]
pub(crate) struct UserWork<'a>(&'a Shared);

impl Drop for UserWork<'_> {
    fn drop(&mut self) {
        self.0
            .user_works
            .send_modify(|count| *count = count.saturating_sub(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        file::{
            SignedOut, SignedOutRecord,
            tests::{google_record, record},
        },
        provider::google_identity,
    };

    #[test]
    fn a_problem_belongs_to_the_state_shown() {
        let mut live = Live::new(record(1));
        let organisation = Some("Example".to_owned());
        let nothing = AccountProblem {
            organisation: organisation.clone(),
            ..AccountProblem::default()
        };
        assert_eq!(live.problem(), nothing);

        live.record.signed_out = Some(SignedOutRecord::new(
            SignedOut::Ended,
            "Asya Drive error: sign_in_again\nCodes: AADSTS700082\n",
        ));
        let problem = live.problem();
        assert_eq!(
            problem.details.as_deref(),
            Some("Asya Drive error: sign_in_again\nCodes: AADSTS700082\n")
        );
        assert_eq!(problem.admin_consent_address, None);

        // Only for this reason, built from the account's tenant and its client id.
        live.record.signed_out = Some(SignedOutRecord::new(SignedOut::AdminConsentRequired, "x"));
        let problem = live.problem();
        assert_eq!(problem.organisation, organisation);
        let address = problem.admin_consent_address.unwrap();
        assert!(
            address.starts_with(
                "https://login.microsoftonline.com/11111111-2222-3333-4444-555555555555/"
            ) && address.contains(&live.record.client_id.to_string()),
            "{address}"
        );

        // The password store's state is shown first, and so are its details.
        live.store_refused(Some(StoreBlock::Locked), "the store's".to_owned());
        assert_eq!(live.problem().details.as_deref(), Some("the store's"));
        assert_eq!(live.problem().admin_consent_address, None);
        live.store_answered();
        live.record.signed_out = None;
        assert_eq!(live.problem(), nothing);
        live.store_refused(None, "none found".to_owned());
        assert_eq!(live.status().reason, Some(StatusReason::Missing));
        assert_eq!(live.problem().details.as_deref(), Some("none found"));
        live.store_answered();
        live.writes_blocked = Some(1);
        assert_eq!(live.status().state, AccountState::KeyringLocked);
        let waiting = live.problem().details.unwrap();
        assert!(
            waiting.starts_with("Asya Drive error: keyring_locked\n"),
            "{waiting}"
        );
    }

    #[test]
    fn a_google_drive_is_taken_once_it_is_known() {
        let mut live = Live::new(google_record(1, None));
        let drives = |live: &Live| live.record.replaced_drives.clone();
        assert_eq!(live.summary().provider, "google");
        // Signed in again while the API is still off: nothing new.
        assert!(!live.set_identity(google_identity(1, None)));
        assert!(live.set_identity(google_identity(1, Some("ROOT1"))));
        assert_eq!(live.record.identity.drive_id(), Some("ROOT1"));
        assert_eq!(drives(&live), Vec::<String>::new());
        assert!(!live.set_identity(google_identity(1, None)));
        assert_eq!(live.record.identity.drive_id(), Some("ROOT1"));
        assert!(live.set_identity(google_identity(1, Some("ROOT2"))));
        assert_eq!(drives(&live), ["ROOT1"]);

        // With a folder another drive is only noted, and one that is not known is none.
        live.record.folder = Some(crate::syncing::record::tests::folder(
            "/home/ada/Google Drive",
        ));
        assert!(!live.set_identity(google_identity(1, None)));
        assert_eq!(live.record.replaced_by, None);
        assert!(!live.set_identity(google_identity(1, Some("ROOT3"))));
        assert!(live.record.replaced_by.is_some());
        assert_eq!(live.record.identity.drive_id(), Some("ROOT2"));
    }

    /// The gate every request for a check goes through.
    #[test]
    fn a_check_is_due_once_per_gap_and_never_before_microsofts_time() {
        let gap = Duration::from_secs(30);
        let long_ago = Instant::now();
        let just_now = long_ago + Duration::from_secs(2);
        let now = long_ago + Duration::from_secs(31);
        let mut live = Live::new(record(1));
        assert!(live.may_check(now, gap));
        live.last_check = Some(long_ago);
        live.last_wake = Some(long_ago);
        assert!(live.may_check(now, gap));
        live.last_check = Some(just_now);
        assert!(!live.may_check(now, gap));
        live.last_check = Some(long_ago);
        live.last_wake = Some(just_now);
        assert!(!live.may_check(now, gap));
        live.last_wake = Some(long_ago);
        live.retry_at = Some(now + Duration::from_secs(1));
        assert!(!live.may_check(now, gap));
        live.retry_at = Some(now);
        assert!(live.may_check(now, gap));
        live.checking = true;
        assert!(!live.may_check(now, gap));
    }

    #[test]
    fn a_secret_lock_is_forgotten_only_when_nothing_needs_it() {
        let mut state = State::default();
        let id = format!("{:032x}", 1);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        state.secret_locks.insert(id.clone(), Arc::clone(&lock));
        state.accounts.push(Live::new(record(1)));
        // The account exists.
        state.release_secret_lock(&id);
        assert!(state.secret_locks.contains_key(&id));
        state.accounts.clear();
        // Someone holds or waits for it.
        state.release_secret_lock(&id);
        assert!(state.secret_locks.contains_key(&id));
        drop(lock);
        // Its sign-in waits to be deleted.
        file::queue_deletion(&mut state.pending_deletions, &id, Vec::new());
        state.release_secret_lock(&id);
        assert!(state.secret_locks.contains_key(&id));
        state.pending_deletions.clear();
        state.release_secret_lock(&id);
        assert!(state.secret_locks.is_empty());
    }
}
