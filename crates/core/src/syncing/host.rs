//! The host of an account's sync engine: one task beside the account's own and its change feed,
//! started and stopped with them.
//!
//! It finishes what a setup began, writing the folder the user confirmed into the state database
//! ([`FolderState::Binding`]); starts the engine when nothing keeps it from running (see the parent
//! module), and stops it when something does, always waiting for its end off the runtime's threads;
//! and hands on what the engine shows, at most twice a second.
//!
//! While the user has the account paused and its files are downloaded when they are opened, it has a
//! [`Serving`] in the engine's place: programs get what they open, and nothing else moves (ARCHITECTURE
//! §7).
//!
//! The engine is started and stopped nowhere else. While it exists this task has the account's seat,
//! for which [`super::AccountSync::hold`] waits.

use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use asya_drive_engine::{
    Database, Engine, FolderProblem as Problem, GoogleDrive, Limits, OneDrive, Serving, Settings,
    State, Supply, View, Waiting, Writes,
};
use asya_drive_ipc::{
    Event,
    types::{AccountKind, FolderProblem, IssueGroup, IssueReason, TrashProblem, TreeProblem},
};
use asya_drive_local::{DiskId, Found};
use asya_drive_log::chain;
use asya_drive_state::{
    ConflictCount, DriveId, DriveKey, HeldReason, ItemId, RootKey, UnusableReason as Unusable,
    Wish::Free,
};
use tokio::sync::{OwnedMutexGuard, watch};
use tracing::{debug, info, warn};

use super::{
    AccountSync, conflicts, disk,
    issues::{self, Held},
    leaving, opening,
    record::{FolderRecord, FolderState, Step},
    shelf::{self, Shelved},
    shown::{LIMIT_FILES, LIMIT_PERCENT, Wish, waits_for},
    writing::{self, GivingBack, Question},
};
use crate::{
    Machine,
    cancel::either,
    file::{DatabaseEvent, TreeNoticeRecord},
    libraries::Writing,
    on_demand::moves,
    provider::Drive as ProviderDrive,
    shared::{Live, Runtime, Shared},
    tree::{AccountTree, Figures, Settled, TreeError, unix_at},
    waiting::backoff,
};

/// How many of the items the drive's tree holds back are listed among the files that do not sync.
const HELD_MAX: usize = 10_000;

/// How far the last sync moves on before it is written to the account file, in seconds.
const LAST_SYNC_STEP: i64 = 60;

/// How often what depends on the time is looked at again.
const TICK: Duration = Duration::from_secs(60);

struct Host {
    shared: Arc<Shared>,
    id: String,
    /// It hosts a library of a site. An id never becomes the other, so this is not looked up again: with the entry gone
    /// the answer would be "no", and the engine would treat the site as the user's own drive.
    is_library: bool,
    runtime: Runtime,
    tree: Arc<AccountTree>,
    sync: Arc<AccountSync>,
    /// Failures in a row.
    failures: u32,
    /// The journals of folders synced before were looked for since the program began.
    tidied: bool,
    /// Looks for the folders that are to leave that failed in a row.
    looks: u32,
    /// Steps with the files of a folder with files on demand that failed in a row.
    moves: u32,
    /// The files of a folder that is about to be forgotten get their write permission back, on a disk that is slow.
    giving_back: Option<GivingBack>,
}

/// What an engine is told of where it works, as the account file has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    /// The account's own drive.
    Own,
    /// A library: whether it takes changes, and whether the user wants that tried again.
    Library { writing: Writing, tries_again: bool },
}

/// What the host does next.
enum Next {
    Start(Box<Start>),
    /// Only bring what programs open.
    Serve(Box<Start>, Arc<Supply>),
    /// Look again at once.
    Again,
    /// Look again when something changed, or after this long.
    Wait(Option<Duration>),
}

/// Everything an engine needs, or what serves programs in its place.
struct Start {
    seat: OwnedMutexGuard<()>,
    drive: ProviderDrive,
    keys: (DriveKey, RootKey),
    wish: Wish,
    /// Read together with the wish.
    place: Place,
    /// What nobody could say yet of a library.
    question: Question,
}

/// A drive as the engine takes it.
enum EngineDrive {
    OneDrive(OneDrive),
    Google(GoogleDrive),
}

/// What was last shown, to see what is new.
#[derive(Default)]
struct Last {
    view: Option<Arc<View>>,
    /// The revision of the drive's tree the totals are of.
    revision: Option<u64>,
    folder: Option<FolderProblem>,
    trash: Option<(TrashProblem, Option<String>)>,
    /// Whether the drive takes changes, as the engine was told or said last.
    writes: Writes,
}

/// Runs account `id`'s host until `runtime` or the daemon is stopped; an engine it has ends first.
pub(crate) async fn run(
    shared: Arc<Shared>,
    id: String,
    runtime: Runtime,
    tree: Arc<AccountTree>,
    sync: Arc<AccountSync>,
) {
    let mut pokes = sync.pokes.subscribe();
    let mut session = runtime.session.subscribe();
    let Some(mut host) = Host::new(shared, id, runtime, tree, sync) else {
        // It was removed before its task came to run.
        return;
    };
    opening::listen(&host.shared, &host.id, &host.sync);
    let (stop, stop_all) = (host.runtime.stop.clone(), host.shared.stop.clone());
    loop {
        // Before anything is looked at, so nothing that changes meanwhile is missed.
        pokes.borrow_and_update();
        session.borrow_and_update();
        let next = tokio::select! {
            next = host.prepare() => next,
            () = either(&stop, &stop_all) => return,
        };
        let delay = match next {
            Next::Again => continue,
            Next::Start(start) => match host.sync(*start).await {
                Ok(()) => continue,
                Err(delay) => Some(delay),
            },
            Next::Serve(start, supply) => match host.serve(*start, supply).await {
                Ok(()) => continue,
                Err(delay) => Some(delay),
            },
            Next::Wait(delay) => delay,
        };
        let sleep = async {
            match delay {
                Some(delay) => tokio::time::sleep(delay).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = sleep => {}
            // Both senders live in what `host` holds: there is no error.
            _ = pokes.changed() => {}
            _ = session.changed() => {}
            () = either(&stop, &stop_all) => return,
        }
    }
}

impl Host {
    /// The host of `id`; `None` when there is no such account or library any more.
    fn new(
        shared: Arc<Shared>,
        id: String,
        runtime: Runtime,
        tree: Arc<AccountTree>,
        sync: Arc<AccountSync>,
    ) -> Option<Self> {
        let is_library = shared.with(|state| Some(state.live(&id)?.library.is_some()))?;
        Some(Self {
            shared,
            id,
            is_library,
            runtime,
            tree,
            sync,
            failures: 0,
            tidied: false,
            looks: 0,
            moves: 0,
            giving_back: None,
        })
    }

    /// Where an engine works that is started for `wish`; `None` when the account or library is gone, or wants something else
    /// by now. Both are read in one step.
    fn place(&self, wish: &Wish) -> Option<Place> {
        self.shared.with(|state| {
            let live = state.live(&self.id)?;
            let place = match live.library {
                Some(library) => Place::Library {
                    writing: library.writing,
                    tries_again: library.tries_again,
                },
                None => Place::Own,
            };
            let is_so = live.wish() == *wish && live.library.is_some() == self.is_library;
            is_so.then_some(place)
        })
    }

    /// The seat, once nobody holds the engine up; `None` when somebody does again, or `wish` is out of date by then.
    async fn seat_for(&self, wish: &Wish) -> Option<OwnedMutexGuard<()>> {
        let mut holds = self.sync.holds.subscribe();
        // The sender lives in `sync`: there is no error.
        let _ = holds.wait_for(|holds| *holds == 0).await;
        let seat = Arc::clone(&self.sync.seat).lock_owned().await;
        let is_free = *self.sync.holds.borrow() == 0;
        (is_free && self.place(wish).is_some()).then_some(seat)
    }

    /// The state database, for what starts for `wish` in `place`. Waiting for it can take long: `None` when that is not what
    /// the account file says any more, and nothing may start.
    async fn database_for(
        &self,
        wish: &Wish,
        place: Place,
    ) -> Result<Option<Arc<Database>>, TreeError> {
        let database = self.tree.database().await?;
        Ok((self.place(wish) == Some(place)).then_some(database))
    }

    /// Whether it is known which folders are still to leave and how many conflicts there are.
    fn knows_rest(&self) -> bool {
        self.shared.with(|state| {
            let live = state.live(&self.id);
            live.is_none_or(|live| live.synced.leaving_known && live.synced.conflicts_known)
        })
    }

    /// Finds out both. False when one of them cannot be told now.
    async fn look_at_rest(&self) -> bool {
        let leaving = leaving::look(&self.shared, &self.id).await;
        conflicts::look(&self.shared, &self.id).await && leaving
    }

    fn next_backoff(&mut self) -> Duration {
        let delay = backoff(&self.shared, self.failures);
        self.failures = self.failures.saturating_add(1);
        delay
    }

    fn database_trouble(&mut self, error: &TreeError) -> Next {
        warn!(account = %self.id, error = %chain(error), "cannot use an account's state database for its sync folder yet");
        // The feed opens it again, when it has to be.
        self.runtime.feed_soon.notify_one();
        Next::Wait(Some(self.next_backoff()))
    }

    /// Finishes a setup, or gets everything an engine needs.
    async fn prepare(&mut self) -> Next {
        if self.shared.is_removed.load(Ordering::SeqCst) {
            return Next::Wait(None);
        }
        let of_account = self.shared.with(|state| {
            let live = state.live(&self.id)?;
            Some((live.wish(), live.record.folder.clone()?))
        });
        let Some((wish, folder)) = of_account else {
            return Next::Wait(None);
        };
        // Where the files are comes first, also of an account that is paused, signed out or without its database:
        // what is here can be used all the same.
        let handles = (&self.tree, &self.sync);
        match shelf::shelve(&self.shared, &self.id, handles, &folder).await {
            Shelved::Ready => self.moves = 0,
            Shelved::Again => return Next::Again,
            Shelved::Waits => return Next::Wait(None),
            Shelved::Later | Shelved::Not(_) => {
                self.moves = self.moves.saturating_add(1);
                return Next::Wait(Some(backoff(&self.shared, self.moves - 1)));
            }
        }
        // The feed opens it, and says so.
        if folder.state == FolderState::Again || !self.tree.view().is_ready() {
            return Next::Wait(None);
        }
        let Ok(drive) = DriveId::new(&wish.drive) else {
            return Next::Wait(None);
        };
        // Also of an account that is paused or signed out, whose engine does not start.
        let rest = if folder.state == FolderState::Bound
            && !self.knows_rest()
            && !self.look_at_rest().await
        {
            self.looks = self.looks.saturating_add(1);
            Some(backoff(&self.shared, self.looks - 1))
        } else {
            self.looks = 0;
            None
        };
        let session = self.runtime.session.borrow().clone();
        let binding = folder.state == FolderState::Binding;
        let supply = (self.sync.shelf.supply(&folder)).filter(|_| wish.only_paused);
        if !binding && (!(wish.may_run || supply.is_some()) || session.is_none()) {
            return Next::Wait(rest);
        }
        let mut holds = self.sync.holds.subscribe();
        let Some(seat) = self.seat_for(&wish).await else {
            return Next::Again;
        };
        if binding {
            return self.bind(folder, drive, seat).await;
        }
        let root = match self.tree.sync_root(drive).await {
            Ok(root) => root,
            Err(error) => return self.database_trouble(&error),
        };
        let Some((drive_key, root)) = root.filter(|(_, root)| folder.is(root)) else {
            warn!(account = %self.id, "the state database does not know the account's sync folder; the setup has to be finished again");
            self.ask_again().await;
            return Next::Wait(None);
        };
        // What the user wanted freed waits for the engine that frees it, with what is opened until then.
        if supply.is_none()
            && let Err(error) = self.settle_on_demand(&folder, &wish, root.on_demand).await
        {
            return self.database_trouble(&error);
        }
        let drive = session.and_then(|session| {
            self.shared
                .with(|state| state.live(&self.id)?.reached(&session))
        });
        let Some(drive) = drive else {
            return Next::Wait(rest);
        };
        if !self.tidied {
            // What a crash right after a binding left, or a journal that could not be taken over then.
            self.tidied = true;
            let key = super::journal_key(&folder.marker, &wish.drive);
            self.forget_journals(key).await;
        }
        // Somebody who wants no engine now does not wait for the drive's answer.
        let question = tokio::select! {
            question = self.asks_of(&drive, &wish, supply.is_some()) => question,
            _ = holds.wait_for(|holds| *holds > 0) => return Next::Again,
        };
        // After the question, whose answer is written down.
        let Some(place) = self.place(&wish) else {
            return Next::Again;
        };
        let start = Box::new(Start {
            seat,
            drive,
            keys: (drive_key, root.key),
            wish,
            place,
            question,
        });
        match supply {
            Some(supply) => Next::Serve(start, supply),
            None => Next::Start(start),
        }
    }

    /// What a library that nobody has tried to write to wants filled in for every file, unless programs are only served.
    async fn asks_of(&self, drive: &ProviderDrive, wish: &Wish, only_serves: bool) -> Question {
        let is_open = wish.two_way && !only_serves && self.writing() == Some(Writing::NotKnown);
        let of = match drive {
            ProviderDrive::OneDrive { graph, id } => Some((graph.clone(), id.clone())),
            ProviderDrive::Google(_) => None,
        };
        Question::first(&self.shared, &self.id, of.filter(|_| is_open)).await
    }

    /// Whether the library takes changes; `None` for an account.
    fn writing(&self) -> Option<Writing> {
        self.shared
            .with(|state| Some(state.live(&self.id)?.library?.writing))
    }

    /// The drive as the engine works with it.
    fn for_engine(&self, drive: ProviderDrive) -> EngineDrive {
        match drive {
            ProviderDrive::OneDrive { graph, id } => {
                let drive = OneDrive::new(graph, id);
                EngineDrive::OneDrive(if self.is_library {
                    drive.of_a_site()
                } else {
                    drive.in_library(self.is_organisations())
                })
            }
            ProviderDrive::Google(drive) => EngineDrive::Google(GoogleDrive::new(drive)),
        }
    }

    /// Has the state database say how the files of `folder` are to be kept, before an engine reads it: whether new
    /// ones are only shown, and what the user wanted freed once the files were in the storage folder.
    async fn settle_on_demand(
        &self,
        folder: &FolderRecord,
        wish: &Wish,
        is_on: bool,
    ) -> Result<(), TreeError> {
        let shows_only = folder.is_stored() && folder.when_opened;
        let frees = shows_only && folder.free_up;
        if is_on == shows_only && !frees {
            return Ok(());
        }
        let Ok(drive) = DriveId::new(&wish.drive) else {
            return Ok(());
        };
        self.tree.show_only(drive.clone(), shows_only).await?;
        if frees {
            self.tree.wish(drive, Vec::new(), Free).await?;
            self.shared.update(&self.id, |live| {
                if let Some(folder) = &mut live.record.folder {
                    folder.free_up = false;
                }
            });
            // Should it not be written, the space of what was opened since is freed once more.
            self.shared.persist_or_log().await;
        }
        Ok(())
    }

    /// Every file is here that was to be: the folder can be an ordinary one again.
    async fn ends_on_demand(&self) {
        let Some(folder) = self.folder() else {
            return;
        };
        if !folder.is_stored() || folder.when_opened {
            return;
        }
        let drive = self.shared.with(|state| {
            let drive = state.live(&self.id)?.drive_id()?.to_owned();
            DriveId::new(&drive).ok()
        });
        let Some(drive) = drive else {
            return;
        };
        if !matches!(self.tree.has_online(drive).await, Ok(false)) {
            return;
        }
        let before = self.shared.update(&self.id, |live| {
            let folder = live.record.folder.as_mut()?;
            let is_so = folder.is_stored() && !folder.when_opened;
            let storage = folder.storage.as_mut().filter(|_| is_so)?;
            storage.step = Step::Back;
            Some(())
        });
        // Written before the first step is made, which it is not while the engine runs.
        if before.flatten().is_some()
            && let Err(error) = self.shared.persist().await
        {
            warn!(account = %self.id, error = %chain(&error), "cannot write the account file; the folder stays as it is for now");
            self.shared.update(&self.id, |live| {
                let folder = live.record.folder.as_mut();
                if let Some(storage) = folder.and_then(|folder| folder.storage.as_mut())
                    && storage.step == Step::Back
                {
                    storage.step = Step::There;
                }
            });
        }
    }

    /// Nothing syncs before the user confirmed the folder again.
    async fn ask_again(&self) {
        let at = crate::unix_now();
        self.shared.update(&self.id, |live| {
            if let Some(folder) = &mut live.record.folder {
                folder.state = FolderState::Again;
                live.record.tree_notice.get_or_insert(TreeNoticeRecord {
                    what: DatabaseEvent::Lost,
                    at,
                });
            }
        });
        // Should it not be written, the next start finds the same.
        self.shared.persist_or_log().await;
    }

    /// Writes the folder the user confirmed into the state database.
    async fn bind(
        &mut self,
        folder: FolderRecord,
        drive: DriveId,
        seat: OwnedMutexGuard<()>,
    ) -> Next {
        let Some(root) = folder.root() else {
            // A record that breaks the rules is never kept.
            return Next::Wait(None);
        };
        let key = super::journal_key(&folder.marker, drive.as_str());
        let excluded = folder.excluded.iter().flatten();
        let excluded: Vec<ItemId> = excluded.filter_map(|id| ItemId::new(id).ok()).collect();
        let path = folder.folder().to_owned();
        let mut has_all = true;
        if self.is_library {
            // The database forgets the folder there was before, and of this one what it knew of its files.
            let limit = self.shared.env.timing.engine_end;
            let (tree, under_way) = (&self.tree, &mut self.giving_back);
            let given =
                writing::give_back(tree, (&self.id, &drive), &folder, limit, under_way).await;
            let Some(given) = given else {
                // A disk that does not answer. The seat is free meanwhile.
                return Next::Wait(Some(self.next_backoff()));
            };
            has_all = given;
        }
        let settled = match self
            .tree
            .settle(drive.clone(), path, root, excluded, folder.merge)
            .await
        {
            Ok((settled, status)) => {
                self.tree
                    .set(&self.shared, &self.id, |view| view.status = Some(status));
                settled
            }
            Err(error) => return self.database_trouble(&error),
        };
        match settled {
            Settled::NotListed => Next::Wait(None),
            Settled::InTheWay => {
                // Making the database anew waits for the seat itself.
                drop(seat);
                if let Err(error) = self.tree.start_over(&self.shared, &self.id).await {
                    return self.database_trouble(&error);
                }
                self.runtime.feed_soon.notify_one();
                Next::Again
            }
            Settled::Bound => {
                // Before it is written down that the binding is over: until then it is done again.
                if let Err(error) = self.note_lost_writing(drive, has_all).await {
                    return self.database_trouble(&error);
                }
                self.shared.update(&self.id, |live| {
                    // Unless the user chose another meanwhile.
                    if let Some(now) = live.record.folder.as_mut().filter(|now| **now == folder) {
                        now.state = FolderState::Bound;
                        now.excluded = None;
                        now.merge = false;
                    }
                    begins_anew(live);
                });
                self.shared.emit(Event::SyncIssuesChanged(self.id.clone()));
                // The engine counts rounds in the marker and the database, which the account file does
                // not have: it must not run while the file would have the folder bound again as it
                // was, so without the file the binding is not over.
                if let Err(error) = self.shared.persist().await {
                    warn!(account = %self.id, error = %chain(&error), "cannot write the account file; an account's sync folder is set up once it can be");
                    self.shared.update(&self.id, |live| {
                        let now = live.record.folder.as_mut();
                        if let Some(now) = now.filter(|now| {
                            now.state == FolderState::Bound && now.marker == folder.marker
                        }) {
                            now.state = FolderState::Binding;
                            now.excluded.clone_from(&folder.excluded);
                            now.merge = folder.merge;
                        }
                    });
                    return Next::Wait(Some(self.next_backoff()));
                }
                info!(account = %self.id, "an account's sync folder is set up");
                self.forget_journals(key).await;
                self.failures = 0;
                Next::Again
            }
        }
    }

    /// Files in the folder just bound may have no write permission because the library takes no changes, or took none before,
    /// and the database, which is new or began anew, does not know it: then it is told, so that they are given it back.
    /// `has_all`: those that were known of have it again.
    async fn note_lost_writing(&self, drive: DriveId, has_all: bool) -> Result<(), TreeError> {
        let may_have_lost = self.shared.with(|state| {
            let library = state.live(&self.id)?.library?;
            Some(library.writing.is_read_only() || library.tries_again)
        });
        // Elsewhere no file loses it.
        if !cfg!(unix) || !self.is_library || (has_all && may_have_lost != Some(true)) {
            return Ok(());
        }
        writing::note_lost(&self.tree, drive).await
    }

    /// Deletes what the engine kept of folders and drives the account synced before those of the journal
    /// `key`, which takes over what the user has still to be told. The caller has the seat, so no engine
    /// has any of them open.
    async fn forget_journals(&self, key: String) {
        let (folder, id) = (crate::tree::folder(&self.shared), self.id.clone());
        let removed =
            tokio::task::spawn_blocking(move || super::remove_journals(&folder, &id, Some(&key)))
                .await;
        if let Err(error) = removed.unwrap_or_else(|error| Err(std::io::Error::other(error))) {
            warn!(account = %self.id, %error, "cannot remove the journal of a folder that is not synced any more; it is tried again after the next start");
        }
    }

    /// How the engine runs, with its journal `key`, and both ways only if `two_way`.
    fn settings(&self, key: &str, two_way: bool, place: Place) -> Settings {
        let machine = &self.shared.env.machine;
        let mut settings = Settings::new(
            super::journal(&self.shared, &self.id, key),
            machine.trash(),
            machine.device.clone(),
        );
        if let Some(limits) = Limits::new(LIMIT_PERCENT, LIMIT_FILES) {
            settings.limits = limits;
        }
        settings.two_way = two_way;
        if let Place::Library {
            writing,
            tries_again,
        } = place
        {
            settings.writes = writing::for_engine(writing);
            settings.tries_writing_again = tries_again;
        }
        settings.on_demand = (self.folder()).and_then(|folder| self.sync.shelf.on_demand(&folder));
        settings.large_files_wait = self.sync.large_wait();
        if let Some(quiet) = self.shared.env.timing.sync_quiet {
            settings.open_quiet = quiet;
        }
        settings
    }

    /// Whether the account's drive is one of an organisation, which has rules of its own.
    fn is_organisations(&self) -> bool {
        self.shared.with(|state| {
            state
                .live(&self.id)
                .is_some_and(|live| live.account.own.identity.kind() == AccountKind::Work)
        })
    }

    /// Runs an engine until something keeps it from going on; `Err` with a pause when it could not
    /// start, or ended by itself.
    async fn sync(&mut self, start: Start) -> Result<(), Duration> {
        let Start {
            seat,
            drive,
            keys,
            wish,
            place,
            question,
        } = start;
        self.sync.starts();
        crate::life::network::apply(&self.shared);
        let mut last = Last::default();
        let engine = match self.database_for(&wish, place).await {
            Err(error) => Err(chain(&error)),
            Ok(None) => return Ok(()),
            Ok(Some(database)) => {
                let marker = wish.folder.as_ref().map_or("", |folder| folder.1.as_str());
                let settings = self.settings(
                    &super::journal_key(marker, &wish.drive),
                    wish.two_way,
                    place,
                );
                last.writes = settings.writes;
                let runtime = tokio::runtime::Handle::current();
                let drive = self.for_engine(drive);
                tokio::task::spawn_blocking(move || match drive {
                    EngineDrive::OneDrive(drive) => {
                        Engine::start(database, drive, keys, settings, runtime)
                            .map_err(|error| chain(&error))
                    }
                    EngineDrive::Google(drive) => {
                        Engine::start(database, drive, keys, settings, runtime)
                            .map_err(|error| chain(&error))
                    }
                })
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
            }
        };
        let engine = match engine {
            Ok(engine) => engine,
            Err(said) => return Err(self.failed(said)),
        };
        let mut view = engine.view();
        let mut conflicts = engine.conflicts_changed();
        // What it did before that is not known.
        conflicts.mark_changed();
        self.tree.engine_runs(true);
        self.sync.place(engine);
        self.shared
            .update(&self.id, |live| begins(live, Arc::clone(&view.borrow())));
        debug!(account = %self.id, "an account's sync engine started");
        let ended = tokio::select! {
            () = self.has_to_end(&wish) => Ok(()),
            () = question.later(&self.shared, &self.id) => Ok(()),
            said = self.follow((&mut view, &mut conflicts), &mut last) => Err(said),
        };
        let engine = self.sync.engine().take();
        // From here on nobody can ask it anything, and what it last said is of before: an account that goes
        // on right after a pause is not up to date because the engine of before was.
        self.shared
            .update(&self.id, |live| live.synced.running = false);
        if let Some(engine) = engine
            && let Err(error) = tokio::task::spawn_blocking(move || engine.stop()).await
        {
            warn!(account = %self.id, %error, "an account's sync engine did not stop as it should");
        }
        self.tree.engine_runs(false);
        let now = view.borrow().clone();
        self.note_writes(&now, &mut last);
        self.shared.update(&self.id, |live| ends(live, &now));
        self.shared
            .emit(Event::SyncProgressChanged(self.id.clone()));
        let is_told =
            |last: &Arc<View>| last.issues == now.issues && last.issues_known == now.issues_known;
        if !last.view.as_ref().is_some_and(is_told) {
            self.shared.emit(Event::SyncIssuesChanged(self.id.clone()));
        }
        if conflicts.borrow_and_update().has_changed() {
            self.shared.emit(Event::ConflictsChanged(self.id.clone()));
        }
        self.shared.persist_or_log().await;
        debug!(account = %self.id, "an account's sync engine ended");
        drop(seat);
        match ended {
            Ok(()) => {
                self.failures = 0;
                Ok(())
            }
            Err(said) => Err(self.failed(said)),
        }
    }

    /// Brings what programs open in the folder of a paused account, until the account goes on or something
    /// else keeps it from that; `Err` with a pause when it could not begin. The account is shown as paused.
    async fn serve(&mut self, start: Start, supply: Arc<Supply>) -> Result<(), Duration> {
        let Start {
            seat,
            drive,
            keys,
            wish,
            place,
            ..
        } = start;
        let serving = match self.database_for(&wish, place).await {
            Err(error) => Err(chain(&error)),
            Ok(None) => return Ok(()),
            Ok(Some(database)) => {
                let runtime = tokio::runtime::Handle::current();
                let drive = self.for_engine(drive);
                tokio::task::spawn_blocking(move || {
                    let serving = match drive {
                        EngineDrive::OneDrive(drive) => {
                            Serving::start(&database, drive, keys, supply, &runtime)
                        }
                        EngineDrive::Google(drive) => {
                            Serving::start(&database, drive, keys, supply, &runtime)
                        }
                    };
                    serving.map_err(|error| chain(&error))
                })
                .await
                .unwrap_or_else(|error| Err(error.to_string()))
            }
        };
        let serving = match serving {
            Ok(serving) => serving,
            Err(said) => {
                warn!(account = %self.id, error = %said, "online-only files of a paused account cannot be opened; trying again");
                return Err(self.next_backoff());
            }
        };
        self.failures = 0;
        // It writes to the database too, though only what a program had fetched.
        self.tree.engine_runs(true);
        debug!(account = %self.id, "programs get what they open while an account is paused");
        tokio::select! {
            () = self.has_to_end(&wish) => {}
            () = self.keeps_rest_known() => {}
        }
        if let Err(error) = tokio::task::spawn_blocking(move || serving.stop()).await {
            warn!(account = %self.id, %error, "bringing files for programs did not stop as it should");
        }
        self.tree.engine_runs(false);
        drop(seat);
        Ok(())
    }

    /// Finds out what [`prepare`](Self::prepare) finds out of a paused account whenever it is not known. It
    /// never ends.
    async fn keeps_rest_known(&self) {
        let mut pokes = self.sync.pokes.subscribe();
        let mut looks = 0;
        loop {
            pokes.borrow_and_update();
            if self.knows_rest() || self.look_at_rest().await {
                looks = 0;
                // The sender lives in `sync`: there is no error.
                let _ = pokes.changed().await;
            } else {
                tokio::time::sleep(backoff(&self.shared, looks)).await;
                looks += 1;
            }
        }
    }

    /// The engine could not start, or ended by itself: shown, and tried again.
    fn failed(&mut self, said: String) -> Duration {
        warn!(account = %self.id, error = %said, "an account's sync engine does not run; trying again");
        self.shared
            .update(&self.id, |live| live.synced.failed = Some(said));
        self.next_backoff()
    }

    /// Ends when the engine must not go on for the account as `wish` had it.
    async fn has_to_end(&self, wish: &Wish) {
        let mut pokes = self.sync.pokes.subscribe();
        let mut holds = self.sync.holds.subscribe();
        let mut session = self.runtime.session.subscribe();
        loop {
            pokes.borrow_and_update();
            let goes_on = *holds.borrow_and_update() == 0
                && session.borrow_and_update().is_some()
                && self.tree.view().is_ready()
                && self
                    .shared
                    .with(|state| state.live(&self.id).is_some_and(|live| live.is_shelved()))
                && self
                    .shared
                    .with(|state| state.live(&self.id).map(|live| live.wish()))
                    .as_ref()
                    == Some(wish);
            if !goes_on {
                return;
            }
            // The senders live in what this host holds: there is no error.
            tokio::select! {
                _ = pokes.changed() => {}
                _ = holds.changed() => {}
                _ = session.changed() => {}
                () = either(&self.runtime.stop, &self.shared.stop) => return,
            }
        }
    }

    /// Hands on what the engine shows for as long as it runs; returns what was wrong when it ended by
    /// itself.
    async fn follow(
        &self,
        (view, conflicts): (&mut watch::Receiver<Arc<View>>, &mut watch::Receiver<u64>),
        last: &mut Last,
    ) -> String {
        let gap = self.shared.env.timing.sync_signal_gap;
        let mut feed_wanted = 0;
        let mut written = None;
        let mut was_in_step = false;
        loop {
            let now = view.borrow_and_update().clone();
            if now.state == State::Stopped {
                return "the sync engine ended".to_owned();
            }
            if now.feed_wanted > feed_wanted {
                feed_wanted = now.feed_wanted;
                self.runtime.feed_soon.notify_one();
            }
            if now.state == State::UpToDate {
                self.ends_on_demand().await;
            }
            let before = (last.view.clone(), last.revision);
            self.show(&now, last).await;
            let is_same = |view: Arc<View>| {
                view.state == now.state
                    && view.activity == now.activity
                    && view.issues == now.issues
                    && view.issues_known == now.issues_known
            };
            // Before they are counted, so that none is missed.
            let has_others = conflicts.borrow_and_update().has_changed();
            if has_others
                || !self.knows_rest()
                || before.1 != last.revision
                || !before.0.is_some_and(is_same)
            {
                self.look_at_rest().await;
            }
            if has_others {
                self.shared.emit(Event::ConflictsChanged(self.id.clone()));
            }
            let (last_sync, in_step) = self
                .shared
                .with(|state| {
                    let folder = state.live(&self.id)?.folder()?;
                    Some((folder.last_sync, folder.in_step.is_some()))
                })
                .unwrap_or_default();
            let is_first = in_step && !was_in_step;
            was_in_step = in_step;
            if let Some(at) = last_sync
                && (is_first || written.is_none_or(|written| at >= written + LAST_SYNC_STEP))
            {
                written = Some(at);
                self.shared.persist_or_log().await;
            }
            tokio::time::sleep(gap).await;
            tokio::select! {
                changed = view.changed() => {
                    if changed.is_err() {
                        return "the sync engine ended".to_owned();
                    }
                }
                // When the engine is gone the view says so.
                Ok(()) = conflicts.changed() => {}
                () = tokio::time::sleep(TICK.min(self.shared.env.timing.throttled_shown)) => {}
            }
        }
    }

    /// Has the account file keep what the engine found out of whether the library takes changes. Only what is new: what the
    /// user asked for meanwhile is not taken back.
    fn note_writes(&self, now: &View, last: &mut Last) {
        if std::mem::replace(&mut last.writes, now.writes) != now.writes && self.is_library {
            writing::note(&self.shared, &self.id, now.writes);
        }
    }

    /// Shows `now`.
    async fn show(&self, now: &Arc<View>, last: &mut Last) {
        self.note_writes(now, last);
        let before = last.view.replace(Arc::clone(now));
        let is_new = |same: fn(&View, &View) -> bool| {
            before.as_ref().is_none_or(|before| !same(before, now))
        };
        let is_other_state = is_new(|one, other| one.state == other.state);
        if is_other_state {
            self.enters(&now.state).await;
        }
        if now.stop.is_none() {
            self.sync.forget_stop();
        }
        // A disk can be connected again while the folder stays away.
        if is_other_state || matches!(now.state, State::Folder(_)) {
            last.folder = self.look_at_folder(&now.state).await;
        }
        if is_new(|one, other| one.trash == other.trash) {
            last.trash = match &now.trash {
                None => None,
                Some(_) => Some(self.look_at_trash().await),
            };
        }
        let of_tree = self.look_at_tree(last).await;
        let known_since = self.folder().and_then(|folder| folder.held_since);
        let held_since = match &of_tree {
            None => known_since,
            Some((held, _)) if held.is_empty() => None,
            Some(_) => known_since.or_else(|| Some(crate::unix_now())),
        };
        let new_tree = of_tree.is_some();
        let view_changed = is_new(|one, other| one == other);
        let new_in_trash = is_new(|one, other| one.trashed_bytes == other.trashed_bytes);
        let new_issues = new_tree
            || is_new(|one, other| {
                one.issues == other.issues && one.issues_known == other.issues_known
            });
        let filed = new_issues.then(|| {
            let known = || {
                self.shared
                    .with(|state| state.live(&self.id).map(|live| live.synced.held.clone()))
                    .unwrap_or_default()
            };
            let held = of_tree
                .as_ref()
                .map_or_else(known, |(held, _)| Arc::clone(held));
            let mut filed = issues::file(&now.issues, &held, held_since.unwrap_or_default());
            // The engine ends them in its next cycle.
            self.sync.drop_read(&mut filed);
            Arc::new(filed)
        });
        let timing = self.shared.env.timing;
        let changed = self.shared.update(&self.id, |live| {
            let synced = &mut live.synced;
            let known = synced.counts();
            synced.view = Some(Arc::clone(now));
            synced.folder = last.folder;
            synced.trash.clone_from(&last.trash);
            if let Some((held, files)) = of_tree {
                synced.held = held;
                synced.total_files = Some(files);
            }
            if let Some(filed) = filed {
                synced.filed = filed;
            }
            synced.issues_known = now.issues_known;
            live.count_issues();
            let synced = &mut live.synced;
            if view_changed && let State::Waiting { retry_in, .. } = &now.state {
                synced.retry_at = Some(unix_at(*retry_in));
            }
            note_wait(synced, &now.state, &timing);
            let done = synced.log.take(&now.activity);
            let progress = view_changed || known != synced.counts();
            note_last_sync(live, now);
            if let Some(folder) = &mut live.record.folder {
                folder.held_since = held_since;
            }
            (progress, done)
        });
        // Kept over restarts: what the user has seen of it is no news again.
        if held_since != known_since {
            self.shared.persist_or_log().await;
        }
        let Some((progress, done)) = changed else {
            return;
        };
        let is_shown = |folder: FolderRecord| self.sync.shelf.shows(&folder);
        if view_changed && self.folder().is_some_and(is_shown) {
            shelf::changed(&self.shared, &self.id, &self.sync);
        }
        for (event, is_due) in [
            (Event::SyncProgressChanged(self.id.clone()), progress),
            (Event::ActivityChanged(self.id.clone()), done),
            (Event::SyncIssuesChanged(self.id.clone()), new_issues),
            // For `SyncRootStatus`.
            (Event::AccountChanged(self.id.clone()), new_in_trash),
        ] {
            if is_due {
                self.shared.emit(event);
            }
        }
    }

    /// What a state asks of others when the engine enters it.
    async fn enters(&self, state: &State) {
        match state {
            // The account's own check finds out what is wrong, and tells the user.
            State::SignInAgain => self.runtime.wake.notify_one(),
            // The feed asks as well, says so for as long as it lasts, and goes on by itself after it.
            State::Waiting {
                reason: Waiting::NoAccess | Waiting::NotFound,
                ..
            } => self.runtime.feed_soon.notify_one(),
            State::Database(said) => {
                warn!(account = %self.id, error = %said, "an account's sync engine cannot use its database");
                let drive = self
                    .shared
                    .with(|state| Some(state.live(&self.id)?.drive_id()?.to_owned()))
                    .and_then(|drive| DriveId::new(&drive).ok());
                // A damaged one is noticed by using it: it is then closed, and the feed opens it again.
                if let Some(drive) = drive
                    && self.tree.sync_root(drive).await.is_err()
                    && !self.tree.view().is_ready()
                {
                    self.runtime.feed_soon.notify_one();
                    self.sync.poke();
                }
            }
            _ => {}
        }
    }

    /// The problem of the folder as the user can understand it.
    async fn look_at_folder(&self, state: &State) -> Option<FolderProblem> {
        let State::Folder(problem) = state else {
            return None;
        };
        let seen = match problem {
            Problem::Missing => FolderProblem::Missing,
            Problem::Replaced => FolderProblem::Replaced,
            Problem::Unmarked => FolderProblem::Unmarked,
            _ => return None,
        };
        let shared = Arc::clone(&self.shared);
        let folder = self.folder()?;
        let path = folder.files().to_owned();
        let look = move || closer(seen, &folder, &shared.env.machine);
        // A disk that does not answer tells no more than the engine did.
        Some(self.look_in(path, look).await.unwrap_or(seen))
    }

    fn folder(&self) -> Option<FolderRecord> {
        self.shared
            .with(|state| state.live(&self.id)?.record.folder.clone())
    }

    /// Why the trash takes nothing of the folder.
    async fn look_at_trash(&self) -> (TrashProblem, Option<String>) {
        let shared = Arc::clone(&self.shared);
        let Some(folder) = self.folder() else {
            return (TrashProblem::Failed, None);
        };
        let path = folder.files().to_owned();
        let look = move || disk::trash(folder.files(), &shared.env.machine.data_home);
        match self.look_in(path, look).await.flatten() {
            Some(disk::NoTrash::Missing(command)) => (TrashProblem::NoTrash, command),
            Some(disk::NoTrash::OutOfReach) => (TrashProblem::OutOfReach, None),
            // It is there, and does not work.
            None => (TrashProblem::Failed, None),
        }
    }

    /// What `look` finds in the folder `path`; `None` when its disk does not answer in time.
    async fn look_in<T: Send + 'static>(
        &self,
        path: PathBuf,
        look: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let limit = self.shared.env.timing.engine_end;
        let looked = self.shared.looks.run(path, look);
        tokio::time::timeout(limit, looked).await.ok()?.ok()
    }

    /// What the drive's tree holds back and how many files it has to sync, when it changed.
    async fn look_at_tree(&self, last: &mut Last) -> Option<(Arc<Vec<Held>>, u64)> {
        let status = self.tree.view().status?;
        if !status.settled() || last.revision == Some(status.revision) {
            return None;
        }
        let drive = self
            .shared
            .with(|state| Some(state.live(&self.id)?.drive_id()?.to_owned()))?;
        let drive = DriveId::new(&drive).ok()?;
        let Ok(Some(Figures { outline, .. })) = self.tree.outline(drive.clone()).await else {
            return None;
        };
        // What others share with the account is in none of its folders: there can be thousands, and
        // nobody missed them.
        let held_back = outline.held_back().iter();
        let entries: Vec<_> = held_back
            .filter_map(|entry| Some((entry.clone(), held_for(entry.reason)?)))
            .take(HELD_MAX)
            .collect();
        let held = self
            .tree
            .read(drive, move |tree| {
                let mut held = Vec::with_capacity(entries.len());
                for (entry, (group, reason)) in entries {
                    let described = tree.describe(&entry)?;
                    held.push(Held {
                        id: entry.id.as_str().to_owned(),
                        group,
                        reason,
                        folder: described.parent_path.unwrap_or_default().join("/"),
                        name: described
                            .item
                            .and_then(|item| item.name)
                            .unwrap_or_default(),
                    });
                }
                Ok(held)
            })
            .await
            .ok()?;
        last.revision = Some(status.revision);
        Some((Arc::new(held), outline.summary().kept_files))
    }
}

/// Which group something the tree holds back is in, and why where that has several reasons; `None` for
/// what is only outside the drive.
fn held_for(reason: HeldReason) -> Option<(IssueGroup, Option<IssueReason>)> {
    let no_place = |reason| (IssueGroup::NoPlace, Some(reason));
    Some(match reason {
        HeldReason::Unusable(Unusable::Outside) => return None,
        HeldReason::Unusable(Unusable::Name) => (IssueGroup::RenameThere, Some(IssueReason::Name)),
        HeldReason::Unusable(Unusable::Hidden) => (IssueGroup::HiddenContents, None),
        HeldReason::Unusable(Unusable::NotOffered) => (IssueGroup::NotOffered, None),
        HeldReason::Unusable(Unusable::OtherDrive) => no_place(IssueReason::OtherDrive),
        HeldReason::FolderGone | HeldReason::FolderUnknown => no_place(IssueReason::FolderMissing),
        HeldReason::Loop => no_place(IssueReason::Loop),
        HeldReason::TooDeep => no_place(IssueReason::TooDeep),
        HeldReason::Unusable(_) => no_place(IssueReason::Folder),
        _ => no_place(IssueReason::Unknown),
    })
}

/// What `seen` really is: a disk that is not connected looks like a folder that is gone or another
/// one, and a folder that lost its marker may have lost everything.
/// **This blocks.**
pub(super) fn closer(
    seen: FolderProblem,
    folder: &FolderRecord,
    machine: &Machine,
) -> FolderProblem {
    match seen {
        FolderProblem::Missing | FolderProblem::Replaced => {
            let disk = folder.root().and_then(|root| root.disk);
            // Not every file system with a UUID is one that udev lists: its place says it first.
            let is_away = disk.is_some_and(|disk| {
                DiskId::at(folder.files()) != Some(disk)
                    && machine.disks.is_connected(disk) == Some(false)
            });
            if is_away {
                FolderProblem::DiskNotConnected
            } else {
                seen
            }
        }
        FolderProblem::Unmarked if folder.storage.is_some() => match moves::count(folder) {
            Ok(0) => FolderProblem::Emptied,
            _ => seen,
        },
        FolderProblem::Unmarked => {
            let found = asya_drive_local::check(folder.files(), &machine.places, &[]);
            match found.map(|checked| checked.found) {
                Ok(Found::Empty) => FolderProblem::Emptied,
                Ok(Found::Holds(has)) if has.files == 0 && has.others == 0 && !has.more => {
                    FolderProblem::Emptied
                }
                _ => seen,
            }
        }
        seen => seen,
    }
}

/// An engine runs, and `first` is its first view.
fn begins(live: &mut Live, first: Arc<View>) {
    let synced = &mut live.synced;
    synced.running = true;
    synced.failed = None;
    // The one before took the answer with it. If its last view still had the stop, that was not carried out,
    // and the user is asked again: in `first`, or in a later view.
    let last = synced.view.as_ref().and_then(|view| view.stop.as_ref());
    let is_open = last.is_some_and(|stop| synced.answered == Some(stop.id));
    synced.answered = None;
    if is_open {
        synced.lost_answers = synced.lost_answers.saturating_add(1);
    }
    synced.working = None;
    synced.waiting = None;
    synced.waits_since = None;
    synced.view = Some(first);
    synced.log.begin();
}

/// Another folder is synced from now on: what is known is of the one before.
fn begins_anew(live: &mut Live) {
    let synced = &mut live.synced;
    synced.in_step_from = 0;
    synced.opening.clear();
    synced.leaving.clear();
    synced.leaving_known = false;
    synced.conflicts = ConflictCount::default();
    synced.conflicts_known = false;
    synced.filed = Arc::default();
    synced.held = Arc::default();
    synced.issues_known = false;
    live.count_issues();
}

/// The engine ended, and `now` is the last of it: also what it did and found at the very end is told, and which
/// folders are still to leave and how many conflicts there are is looked for once more.
fn ends(live: &mut Live, now: &View) {
    live.synced.running = false;
    live.synced.leaving_known = false;
    live.synced.conflicts_known = false;
    live.synced.log.take(&now.activity);
    // One that ended before anything of it was shown says less than what was known.
    if live.synced.issues_known && now.issues_known {
        let folder = live.record.folder.as_ref();
        let held_since = folder.and_then(|folder| folder.held_since);
        let held = &live.synced.held;
        let mut filed = issues::file(&now.issues, held, held_since.unwrap_or_default());
        live.sync.drop_read(&mut filed);
        live.synced.filed = Arc::new(filed);
        live.count_issues();
    }
    note_last_sync(live, now);
}

/// Notes when both sides were in step, which only goes on.
fn note_last_sync(live: &mut Live, now: &View) {
    if let Some(folder) = &mut live.record.folder {
        folder.last_sync = folder.last_sync.max(now.last_sync);
        let from = live.synced.in_step_from;
        // The last word of an engine can be of the folder before this one, which is not bound yet then.
        if folder.state == FolderState::Bound
            && now.last_sync.is_some()
            && now.last_sync_revision.is_some_and(|seen| seen >= from)
        {
            folder.in_step = now.last_sync;
        }
    }
}

/// Notes what the engine waits for, and whether it is long enough to say so.
fn note_wait(synced: &mut super::Synced, state: &State, timing: &crate::Timing) {
    let Some(problem) = waits_for(state) else {
        if *state != State::SignInAgain {
            synced.working = Some(state.clone());
        }
        if synced.waiting.take().is_some() {
            synced.opening.is_reached();
        }
        synced.waits_since = None;
        synced.retry_at = None;
        return;
    };
    let State::Waiting { retry_in, .. } = state else {
        return;
    };
    let waited = synced
        .waits_since
        .get_or_insert_with(Instant::now)
        .elapsed();
    let is_long = match problem {
        TreeProblem::Throttled => waited + *retry_in >= timing.throttled_shown,
        TreeProblem::Provider => waited + *retry_in >= timing.provider_shown,
        _ => true,
    };
    synced.waiting = is_long.then_some(problem);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;
    use asya_drive_state::Store;

    use crate::libraries::tests::library;
    use crate::shared::{Account, Library, State as All};
    use crate::syncing::{
        Synced,
        issues::tests::issue,
        leaving::tests::{Staged, page},
        shown::tests::{stop, view},
    };

    /// Runs the host of the account, which is paused.
    fn host_of(staged: &Staged) {
        staged.shared.spawn(run(
            Arc::clone(&staged.shared),
            staged.id.clone(),
            Runtime::new(),
            Arc::clone(&staged.tree),
            Arc::clone(&staged.sync),
        ));
    }

    /// Waits until the account's status tells of `count` folders that are to leave, and that is known.
    async fn until_leaving(staged: &Staged, count: Option<u64>) {
        let known = || {
            staged.shared.with(|state| {
                let live = state.live(&staged.id).unwrap();
                live.synced.leaving_known && live.status().folders_leaving == count
            })
        };
        let wait = async {
            while !known() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), wait)
            .await
            .unwrap();
    }

    /// What an engine says at its end can be of the folder before, and once folders come back what it said
    /// before says nothing of these.
    #[test]
    fn a_folder_is_in_step_only_by_its_own_engine() {
        let mut live = Account::new(crate::file::tests::record(1));
        let note = |live: &mut Live, last_sync, last_sync_revision| {
            let now = View {
                last_sync,
                last_sync_revision,
                ..view(State::UpToDate)
            };
            note_last_sync(live, &now);
            let folder = live.record.folder.as_ref();
            folder.map(|folder| (folder.last_sync, folder.in_step))
        };
        assert_eq!(note(&mut live, Some(5), Some(1)), None);
        let mut folder = crate::syncing::record::tests::folder("/home/ada/OneDrive");
        folder.state = FolderState::Binding;
        live.record.folder = Some(folder);
        assert_eq!(note(&mut live, Some(10), Some(1)), Some((Some(10), None)));
        live.record.folder.as_mut().unwrap().state = FolderState::Bound;
        assert_eq!(note(&mut live, None, None), Some((Some(10), None)));
        let in_step = Some((Some(20), Some(20)));
        assert_eq!(note(&mut live, Some(20), Some(1)), in_step);
        // An engine that has not been in step yet takes nothing back.
        assert_eq!(note(&mut live, None, None), in_step);

        // Folders come back while a round runs that has not seen it: its time is newer, its tree is not.
        live.synced.in_step_from = 8;
        live.record.folder.as_mut().unwrap().in_step = None;
        assert_eq!(note(&mut live, Some(21), Some(7)), Some((Some(21), None)));
        assert_eq!(
            note(&mut live, Some(22), Some(8)),
            Some((Some(22), Some(22)))
        );
    }

    /// The library [`library`] makes below the staged account, with its folder bound in a database of its own.
    struct StagedLibrary {
        id: String,
        drive: DriveId,
        tree: Arc<AccountTree>,
        sync: Arc<AccountSync>,
    }

    impl StagedLibrary {
        async fn new(staged: &Staged, writing: Writing) -> Self {
            let mut record = library(1, &crate::file::tests::record(1));
            let folder = crate::syncing::record::tests::folder("/home/ada/Plans");
            let (root, path) = (folder.root().unwrap(), folder.files().to_owned());
            record.folder = Some(folder);
            record.writing = writing;
            let drive = DriveId::new(&record.drive_id).unwrap();
            let live = Library::new(record);
            let new = Self {
                id: live.live.record.id.clone(),
                drive,
                tree: Arc::clone(&live.live.tree),
                sync: Arc::clone(&live.live.sync),
            };
            staged.shared.with(|state| state.libraries.push(live));
            new.tree.open(&staged.shared, &new.id).await.unwrap();
            let write = |store: &mut Store, key| {
                let cursor = store.cursor(key)?;
                store.apply_delta_page(key, &cursor, &page()).map(drop)
            };
            new.tree.stage(new.drive.clone(), write).await;
            let bound = new
                .tree
                .settle(new.drive.clone(), path, root, Vec::new(), true);
            assert_eq!(bound.await.unwrap().0, Settled::Bound);
            new
        }

        fn host(&self, staged: &Staged) -> Host {
            let (tree, sync) = (Arc::clone(&self.tree), Arc::clone(&self.sync));
            let shared = Arc::clone(&staged.shared);
            Host::new(shared, self.id.clone(), Runtime::new(), tree, sync).unwrap()
        }

        /// Whether the database knows of files that may have no write permission.
        async fn knows_of_lost_writing(&self) -> bool {
            let (_, root) = self
                .tree
                .sync_root(self.drive.clone())
                .await
                .unwrap()
                .unwrap();
            let database = self.tree.database().await.unwrap();
            let record = database.store().upload(root.key, "write-permission");
            record.unwrap().is_some()
        }

        /// Has the folder bound again, to be merged, and waits until it is.
        async fn is_bound_again(&self, staged: &Staged) {
            let is_bound = || {
                staged.shared.with(|all| {
                    let folder = all.live(&self.id).unwrap().live.record.folder.clone();
                    folder.unwrap().state == FolderState::Bound
                })
            };
            staged.shared.update(&self.id, |live| {
                let folder = live.record.folder.as_mut().unwrap();
                folder.state = FolderState::Binding;
                folder.merge = true;
            });
            let bound = async {
                while !is_bound() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            let limit = Duration::from_secs(60);
            tokio::time::timeout(limit, bound).await.unwrap();
        }
    }

    /// An engine for a library that is gone would treat the site as the user's own drive. Nothing starts once the account
    /// file says something else than when the start was decided, however long the database was waited for.
    #[tokio::test]
    async fn nothing_starts_for_what_changed_while_the_database_was_waited_for() {
        type Change = fn(&mut All);
        let changes: [Change; 4] = [
            |state| state.libraries.clear(),
            |state| state.libraries[0].live.record.paused = true,
            |state| state.libraries[0].writing = Writing::CheckOut,
            |state| state.libraries[0].tries_again = true,
        ];
        for change in changes {
            let staged = Staged::new(&[]).await;
            staged
                .shared
                .with(|state| state.accounts[0].live.record.paused = false);
            let plans = StagedLibrary::new(&staged, Writing::NotKnown).await;
            let host = plans.host(&staged);
            let wish = |state: &mut All| state.live(&plans.id).unwrap().wish();
            let wish = staged.shared.with(wish);
            let place = host.place(&wish).unwrap();
            let expected = Place::Library {
                writing: Writing::NotKnown,
                tries_again: false,
            };
            assert_eq!(place, expected);
            assert!(host.database_for(&wish, place).await.unwrap().is_some());

            let writer = plans.tree.take_writer().await;
            let mut waits = std::pin::pin!(host.database_for(&wish, place));
            let early = tokio::time::timeout(Duration::from_millis(20), waits.as_mut()).await;
            assert!(early.is_err(), "the database is somebody else's");
            staged.shared.with(change);
            drop(writer);
            assert!(waits.await.unwrap().is_none());
            // It is a library all the same.
            assert!(host.is_library);
            staged.end().await;
        }
    }

    /// Who is gone before its task runs has no host, and is not taken for an account.
    #[tokio::test]
    async fn what_is_gone_has_no_host() {
        let staged = Staged::new(&[]).await;
        let plans = StagedLibrary::new(&staged, Writing::NotKnown).await;
        staged.shared.with(|state| state.libraries.clear());
        let (tree, sync) = (Arc::clone(&plans.tree), Arc::clone(&plans.sync));
        let host = Host::new(
            Arc::clone(&staged.shared),
            plans.id.clone(),
            Runtime::new(),
            tree,
            sync,
        );
        assert!(host.is_none());
        staged.end().await;
    }

    /// Binding a folder anew forgets that its files have no write permission. It is known again after that when they may have
    /// none: of a library that takes no changes, and when they could not be given it back before.
    #[tokio::test]
    async fn that_files_may_have_no_write_permission_outlives_a_new_binding() {
        for (writing, was_known, expected) in [
            (Writing::CheckOut, false, true),
            (Writing::Possible, true, true),
            (Writing::Possible, false, false),
        ] {
            let staged = Staged::new(&[]).await;
            let plans = StagedLibrary::new(&staged, writing).await;
            if was_known {
                writing::note_lost(&plans.tree, plans.drive.clone())
                    .await
                    .unwrap();
            }
            assert_eq!(plans.knows_of_lost_writing().await, was_known);
            staged.shared.spawn(run(
                Arc::clone(&staged.shared),
                plans.id.clone(),
                Runtime::new(),
                Arc::clone(&plans.tree),
                Arc::clone(&plans.sync),
            ));
            plans.is_bound_again(&staged).await;
            let expected = expected && cfg!(unix);
            assert_eq!(plans.knows_of_lost_writing().await, expected, "{writing:?}");
            staged.end().await;
        }
    }

    /// A database that somebody still uses, on a disk that does not answer, can't be made anew, and nothing is lost by it.
    #[tokio::test]
    async fn a_database_in_use_is_made_anew_once_it_is_free() {
        let staged = Staged::new(&[]).await;
        let held = staged.tree.database().await.unwrap();
        let refused = staged.tree.start_over(&staged.shared, &staged.id).await;
        assert!(refused.is_err());
        drop(held);
        let made = staged.tree.start_over(&staged.shared, &staged.id).await;
        made.unwrap();
        assert!(staged.tree.view().is_ready());

        let held = staged.tree.database().await.unwrap();
        staged.tree.close(crate::tree::Closed::Removed).await;
        drop(held);
        staged.end().await;
    }

    /// A database that is made anew counts from the beginning.
    #[tokio::test]
    async fn after_a_new_binding_a_small_revision_counts_again() {
        let staged = Staged::new(&[]).await;
        let from = |from| {
            staged
                .shared
                .update(&staged.id, |live| live.synced.in_step_from = from)
                .unwrap();
        };
        let known = || {
            staged.shared.with(|state| {
                let live = state.live(&staged.id).unwrap();
                let state = live.record.folder.as_ref().unwrap().state;
                (live.synced.in_step_from, state)
            })
        };
        from(100);
        staged.shared.update(&staged.id, |live| {
            let folder = live.record.folder.as_mut().unwrap();
            folder.state = FolderState::Binding;
            folder.merge = true;
        });
        host_of(&staged);
        let bound = async {
            while known() != (0, FolderState::Bound) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let limit = Duration::from_secs(60);
        tokio::time::timeout(limit, bound).await.unwrap();

        from(100);
        let made = staged.tree.start_over(&staged.shared, &staged.id).await;
        made.unwrap();
        assert_eq!(known().0, 0);
        staged.end().await;
    }

    #[tokio::test]
    async fn a_paused_account_is_looked_at_again_when_the_first_look_failed() {
        let staged = Staged::new(&["DOC"]).await;
        staged.tree.fail_looks(3);
        host_of(&staged);
        until_leaving(&staged, Some(1)).await;
        staged.end().await;
    }

    #[tokio::test]
    async fn a_choice_made_while_paused_is_told_though_the_look_after_it_failed() {
        let staged = Staged::new(&[]).await;
        host_of(&staged);
        until_leaving(&staged, None).await;
        staged.tree.fail_looks(2);
        let running = crate::Running {
            shared: Arc::clone(&staged.shared),
        };
        let caller = zbus::names::OwnedUniqueName::try_from(":1.1").unwrap();
        let excluded = ["DOC".to_owned()];
        let chosen = running.apply_selection(&caller, &staged.id, &excluded, &[], 0);
        let result = chosen.await.unwrap().result;
        assert_eq!(result, asya_drive_ipc::types::SelectionResult::Applied);
        until_leaving(&staged, Some(1)).await;
        staged.end().await;
    }

    /// The account is paused in the moment in which the engine took its last step: it ends, and nobody looked
    /// after that.
    #[tokio::test]
    async fn a_folder_that_left_with_the_last_step_is_not_waited_for() {
        let staged = Staged::new(&["DOC"]).await;
        assert!(leaving::look(&staged.shared, &staged.id).await);
        let doc = ItemId::new("DOC").unwrap();
        let drive = staged.drive.clone();
        let forget = move |store: &mut asya_drive_state::Store, key| {
            let root = store.sync_roots(key)?.remove(0);
            store.forget_base(root.key, &doc).map(|_| ())
        };
        staged.tree.stage(drive, forget).await;
        let told = staged.shared.update_account(&staged.id, |live| {
            live.synced.running = true;
            let before = live.entry().status().folders_leaving;
            ends(live, &view(State::UpToDate));
            (before, live.synced.leaving_known)
        });
        assert_eq!(told, Some((Some(1), false)));
        host_of(&staged);
        until_leaving(&staged, None).await;
        staged.end().await;
    }

    /// A stop whose answer went with its engine is one the user has to hear of again; one that was carried out,
    /// or that nobody answered, is not.
    #[test]
    fn a_lost_answer_is_counted_once() {
        let mut live = Account::new(crate::file::tests::record(1));
        let first = |live: &mut Live, id| {
            let mut now = view(State::SafetyStop);
            now.stop = Some(asya_drive_engine::Stop {
                id,
                ..stop(&["a"], 1)
            });
            begins(live, Arc::new(now));
            live.synced.lost_answers
        };
        assert_eq!(first(&mut live, 7), 0);
        assert_eq!(first(&mut live, 7), 0, "nobody answered");
        live.synced.answered = Some(7);
        assert!(live.synced.stop().is_none());
        assert_eq!(first(&mut live, 7), 1);
        assert!(live.synced.stop().is_some());
        assert_eq!(first(&mut live, 7), 1);
        live.synced.answered = Some(7);
        assert_eq!(first(&mut live, 8), 2);
        // The answer was carried out, and the next stop is another one.
        live.synced.answered = Some(7);
        assert_eq!(first(&mut live, 8), 2);
        assert_eq!(live.synced.answered, None);
    }

    /// What came in the last moment before a pause is told while the account is paused.
    #[test]
    fn what_an_engine_found_at_its_end_is_told() {
        let mut live = Account::new(crate::file::tests::record(1));
        live.record.folder = Some(crate::syncing::record::tests::folder("/home/ada/OneDrive"));
        let mut now = view(State::Stopped);
        now.issues = Arc::new(vec![issue("link_deleted", "a.html", 1, None)]);
        // Nothing of it was shown, so what the tree holds back is not known either.
        live.synced.running = true;
        ends(&mut live, &now);
        assert_eq!(live.entry().status().files_to_review, None);
        live.synced.issues_known = true;
        ends(&mut live, &now);
        assert_eq!(live.entry().status().files_to_review, Some(1));
        // Its journal could not be read at the end: what was known stays.
        let mut unknown = view(State::Stopped);
        unknown.issues_known = false;
        ends(&mut live, &unknown);
        assert_eq!(live.entry().status().files_to_review, Some(1));
        // Another folder: nothing is known of it, and nothing of this one is told as its.
        begins_anew(&mut live);
        let status = live.entry().status();
        assert_eq!((status.files_to_fix, status.files_to_review), (None, None));
        assert!(live.synced.filed.is_empty());
        live.synced.issues_known = true;
        assert_eq!(live.entry().status().files_to_review, Some(0));
    }

    #[test]
    fn a_wait_is_told_once_it_is_long() {
        let timing = crate::Timing::default();
        let wait = |reason, seconds| State::Waiting {
            reason,
            retry_in: Duration::from_secs(seconds),
        };
        let mut synced = Synced::default();
        note_wait(&mut synced, &State::Syncing, &timing);
        note_wait(&mut synced, &wait(Waiting::Throttled, 5), &timing);
        assert_eq!(synced.waiting, None);
        assert_eq!(synced.working, Some(State::Syncing));
        note_wait(&mut synced, &wait(Waiting::Throttled, 60), &timing);
        assert_eq!(synced.waiting, Some(TreeProblem::Throttled));
        let failed = || Waiting::Failed("x".to_owned());
        note_wait(&mut synced, &wait(failed(), 300), &timing);
        assert_eq!(synced.waiting, None);
        note_wait(&mut synced, &wait(failed(), 600), &timing);
        assert_eq!(synced.waiting, Some(TreeProblem::Provider));
        note_wait(&mut synced, &wait(Waiting::Offline, 1), &timing);
        assert_eq!(synced.waiting, Some(TreeProblem::Offline));
        note_wait(&mut synced, &State::UpToDate, &timing);
        assert_eq!((synced.waiting, synced.waits_since), (None, None));
    }

    #[test]
    fn a_closer_look_tells_a_disk_that_is_away_and_a_folder_that_was_emptied() {
        let outer = tempfile::tempdir().unwrap();
        let home = outer.path().join("home");
        let path = home.join("OneDrive");
        crate::testing::private_folder(&path.join("Documents"));
        let mut machine = Machine::new(&home);
        machine.places.temporary = Vec::new();
        machine.places.refuse_memory = false;
        machine.disks = asya_drive_local::Disks::pretended(&Arc::default());
        // Its disk has a UUID that is nowhere.
        let folder = crate::syncing::record::tests::folder(path.to_str().unwrap());
        let look = |seen, machine: &Machine| closer(seen, &folder, machine);
        for seen in [FolderProblem::Missing, FolderProblem::Replaced] {
            // Where the system says nothing of its disks, nothing is made up.
            assert_eq!(look(seen, &machine), seen);
        }
        let connected = |disks| {
            machine.disks.pretend(|says| says.connected = Some(disks));
        };
        connected(Vec::new());
        for seen in [FolderProblem::Missing, FolderProblem::Replaced] {
            assert_eq!(look(seen, &machine), FolderProblem::DiskNotConnected);
        }
        // One that udev knows nothing of, as a tmpfs, is there when the folder's place is on it. (Kernels
        // before 6.9 do not say which it is.)
        if let Some(disk) = DiskId::at(&home) {
            let mut here = folder.clone();
            let hex = |byte: &u8| format!("{byte:02x}");
            here.disk = Some(disk.to_bytes().iter().map(hex).collect());
            here.path = home.join("gone/OneDrive").to_str().unwrap().to_owned();
            assert_eq!(
                closer(FolderProblem::Missing, &here, &machine),
                FolderProblem::Missing
            );
        }
        connected(
            folder
                .root()
                .and_then(|root| root.disk)
                .into_iter()
                .collect(),
        );
        assert_eq!(
            look(FolderProblem::Missing, &machine),
            FolderProblem::Missing
        );

        // Folders alone are nothing the user would miss.
        assert_eq!(
            look(FolderProblem::Unmarked, &machine),
            FolderProblem::Emptied
        );
        std::fs::write(path.join("Documents/a.txt"), "a").unwrap();
        assert_eq!(
            look(FolderProblem::Unmarked, &machine),
            FolderProblem::Unmarked
        );
    }

    #[test]
    fn what_the_tree_holds_back_has_a_group() {
        for (reason, wanted) in [
            (
                HeldReason::Unusable(Unusable::Name),
                Some((IssueGroup::RenameThere, Some(IssueReason::Name))),
            ),
            (
                HeldReason::FolderUnknown,
                Some((IssueGroup::NoPlace, Some(IssueReason::FolderMissing))),
            ),
            (
                HeldReason::Unusable(Unusable::Hidden),
                Some((IssueGroup::HiddenContents, None)),
            ),
            (
                HeldReason::Unusable(Unusable::NotOffered),
                Some((IssueGroup::NotOffered, None)),
            ),
            // What others share with the account.
            (HeldReason::Unusable(Unusable::Outside), None),
        ] {
            assert_eq!(held_for(reason), wanted);
        }
    }
}
