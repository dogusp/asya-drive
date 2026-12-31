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
        AccountDetails, AccountProblem, AccountStatus, AccountStorage, AccountSummary, Page,
        TreeProblem,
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
    file::{
        self, AccountFile, FileError, LeavingFolder, LeftPrompts, LostFolder, LostKind, MAX_LOST,
        QueuedDeletion, Stored, TreeNoticeRecord,
    },
    life::Life,
    pending::Changes,
    provider::Service,
    sites::Questions,
    syncing::{
        reach::Looks, record::FolderRecord, selection::Previews, setup::Checks, shown::Wish,
    },
    waiting::{Before, UserActions, backoff},
};

pub(crate) use crate::live::{Account, Entry, Library, Live, Runtime};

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
    /// See [`LeavingFolder::gives_back`].
    pub(crate) gives_back: Option<String>,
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
            gives_back: None,
        });
        self.last_reservation
    }

    /// The same for the folder of a library that ends, whose files may have to be given their write permission: `drive` is its.
    pub(crate) fn reserve_of_library(
        &mut self,
        account: String,
        name: String,
        folder: FolderRecord,
        drive: &str,
    ) -> u64 {
        let number = self.reserve(account, name, folder);
        if let Some(left) = self.leaving.last_mut() {
            left.gives_back = LeavingFolder::drive_to_give_back(drive);
        }
        number
    }
}

/// Everything behind the lock.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) accounts: Vec<Account>,
    /// The `SharePoint` libraries below them, in the order they were added. The account of each is there: both go in one
    /// step ([`crate::signout`]).
    pub(crate) libraries: Vec<Library>,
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
    /// What the callers were shown while they looked for a `SharePoint` library.
    pub(crate) questions: Questions,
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

    pub(crate) fn account(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|live| live.record.id == id)
    }

    pub(crate) fn account_mut(&mut self, id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|live| live.record.id == id)
    }

    pub(crate) fn library(&self, id: &str) -> Option<&Library> {
        self.libraries
            .iter()
            .find(|library| library.live.record.id == id)
    }

    pub(crate) fn library_mut(&mut self, id: &str) -> Option<&mut Library> {
        self.libraries
            .iter_mut()
            .find(|library| library.live.record.id == id)
    }

    /// The libraries of account `id`.
    pub(crate) fn libraries_of(&self, id: &str) -> impl Iterator<Item = &Library> {
        self.libraries
            .iter()
            .filter(move |library| library.account == id)
    }

    fn entry_of<'a>(&'a self, library: &'a Library) -> Option<Entry<'a>> {
        Some(Entry {
            live: &library.live,
            account: self.account(&library.account)?,
            library: Some(library),
        })
    }

    /// The account or the library with this id. No two have the same.
    pub(crate) fn live(&self, id: &str) -> Option<Entry<'_>> {
        if let Some(account) = self.account(id) {
            return Some(account.entry());
        }
        self.entry_of(self.library(id)?)
    }

    /// What the account or the library with this id has in common with the other kind.
    pub(crate) fn live_mut(&mut self, id: &str) -> Option<&mut Live> {
        self.all_mut().find(|live| live.record.id == id)
    }

    /// The account or the library the window may see.
    pub(crate) fn visible(&self, id: &str) -> Option<Entry<'_>> {
        self.live(id).filter(Entry::visible)
    }

    /// All that can have a sync folder and an engine: the accounts, then the libraries.
    pub(crate) fn all(&self) -> impl Iterator<Item = Entry<'_>> {
        let accounts = self.accounts.iter().map(Account::entry);
        let libraries = self.libraries.iter();
        accounts.chain(libraries.filter_map(|library| self.entry_of(library)))
    }

    /// The same, to change what both kinds have.
    pub(crate) fn all_mut(&mut self) -> impl Iterator<Item = &mut Live> {
        let accounts = self.accounts.iter_mut().map(|account| &mut account.live);
        let libraries = self.libraries.iter_mut();
        accounts.chain(libraries.map(|library| &mut library.live))
    }

    /// Forgets the secret lock of account `id` when nothing needs it any more: the account is
    /// gone, its sign-in is not queued, and nobody holds or waits for the lock (whoever does
    /// holds a clone of it).
    pub(crate) fn release_secret_lock(&mut self, id: &str) {
        let needed = self.account(id).is_some()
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

/// What the window sees of one account or library, to tell which events a change needs.
#[derive(PartialEq)]
struct Seen {
    summary: AccountSummary,
    status: AccountStatus,
    /// Of an account: a library shows none.
    storage: Option<AccountStorage>,
    details: AccountDetails,
    problem: AccountProblem,
}

/// What the account itself says about its folder tree: why it cannot be read, and what happened
/// to its state database.
type SeenOfTree = (Option<TreeProblem>, Option<TreeNoticeRecord>);

impl Seen {
    fn of(live: &Entry<'_>) -> Option<Self> {
        live.visible().then(|| Self {
            summary: live.summary(),
            status: live.status(),
            storage: live.library.is_none().then(|| live.account.storage()),
            details: live.details(),
            problem: live.problem(),
        })
    }
}

/// An account or a library as it is before or after a change, for all that follows from one.
struct Look {
    id: String,
    seen: Option<Seen>,
    tree: Option<SeenOfTree>,
    /// What decides whether and how its engine runs.
    wish: Wish,
}

impl Look {
    fn of(live: &Entry<'_>) -> Self {
        Self {
            id: live.record.id.clone(),
            seen: Seen::of(live),
            tree: live
                .visible()
                .then(|| (live.tree_blocked(), live.record.tree_notice)),
            wish: live.wish(),
        }
    }

    /// Whatever a change of `id` can show in: that itself, and the libraries of an account, whose sign-in and pause
    /// are theirs too.
    fn at(state: &State, id: &str) -> Vec<Self> {
        let below = state.libraries_of(id);
        let below = below.filter_map(|library| state.entry_of(library));
        let all = state.live(id).into_iter().chain(below);
        all.map(|live| Self::of(&live)).collect()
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
                accounts: stored.accounts.into_iter().map(Account::new).collect(),
                libraries: stored.libraries.into_iter().map(Library::new).collect(),
                pending_deletions: stored.pending_key_deletions,
                // What still has to be looked up in one keeps it ([`crate::syncing::writing::go_on`]).
                deletable_databases: (stored.pending_database_deletions.iter())
                    .filter(|id| {
                        let mut left = stored.leaving_folders.iter();
                        !left.any(|left| left.gives_back.is_some() && left.account == **id)
                    })
                    .cloned()
                    .collect(),
                pending_databases: stored.pending_database_deletions,
                leaving: (stored.leaving_folders.into_iter())
                    .map(|left| Leaving {
                        reservation: 0,
                        account: left.account,
                        name: left.name,
                        folder: left.folder,
                        gives_back: left.gives_back,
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

    /// Changes the account or the library `id` with `f` and sends the events the change needs; `None` when there is
    /// none.
    pub(crate) fn update<T>(&self, id: &str, f: impl FnOnce(&mut Live) -> T) -> Option<T> {
        self.change(id, |state| state.live_mut(id).map(f))
    }

    /// The same for what only an account has. Its libraries follow it.
    pub(crate) fn update_account<T>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Account) -> T,
    ) -> Option<T> {
        self.change(id, |state| state.account_mut(id).map(f))
    }

    /// The same for what only a library has.
    pub(crate) fn update_library<T>(
        &self,
        id: &str,
        f: impl FnOnce(&mut Library) -> T,
    ) -> Option<T> {
        self.change(id, |state| state.library_mut(id).map(f))
    }

    /// The same for a change of more than one of these. `f` takes no account and no library out and puts none in.
    pub(crate) fn change<T>(&self, id: &str, f: impl FnOnce(&mut State) -> Option<T>) -> Option<T> {
        let (result, before, after) = {
            let mut state = self.lock();
            let before = Look::at(&state, id);
            let result = f(&mut state)?;
            let after = Look::at(&state, id);
            for (before, after) in before.iter().zip(&after) {
                if before.wish != after.wish
                    && let Some(live) = state.live(&after.id)
                {
                    live.sync.poke();
                }
            }
            (result, before, after)
        };
        for (before, after) in before.iter().zip(&after) {
            self.announce(&after.id, before.seen.as_ref(), after.seen.as_ref());
            if before.tree != after.tree {
                self.emit(Event::FolderTreeChanged(after.id.clone()));
            }
        }
        Some(result)
    }

    /// Runs `change`, which changes something the account's state is made of outside this lock (its
    /// folder tree), and sends the events that needs. Changes that come together may each send one.
    pub(crate) fn watching<T>(&self, id: &str, change: impl FnOnce() -> T) -> T {
        let seen = || self.with(|state| state.live(id).as_ref().and_then(Seen::of));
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
            let of_account = state.all().find_map(|live| {
                let own = live.folder()?;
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
            accounts: state.accounts.iter().map(Account::to_record).collect(),
            libraries: state.libraries.iter().map(Library::to_record).collect(),
            pending_key_deletions: state.pending_deletions.clone(),
            pending_database_deletions: state.pending_databases.clone(),
            lost_folders: state.lost.clone(),
            leaving_folders: (state.leaving.iter())
                .filter_map(|left| {
                    let gives_back = left.gives_back.as_deref();
                    LeavingFolder::of(&left.account, &left.name, &left.folder, gives_back)
                })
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

    /// Until this is dropped, every write of the account file waits.
    #[cfg(test)]
    pub(crate) async fn hold_writes(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.file_turn).lock_owned().await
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
    use crate::file::tests::record;

    #[test]
    fn a_secret_lock_is_forgotten_only_when_nothing_needs_it() {
        let mut state = State::default();
        let id = format!("{:032x}", 1);
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        state.secret_locks.insert(id.clone(), Arc::clone(&lock));
        state.accounts.push(Account::new(record(1)));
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
