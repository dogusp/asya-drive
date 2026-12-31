//! Where the files of an account with files on demand are, and showing them (ARCHITECTURE §7): the part of the
//! account's host that carries out what its folder record says.
//!
//! A step is written into the account file before it begins, and the next one once it is done. So after a crash the
//! record says what may be half done, and doing it again finishes it ([`moves`]). While files are moved the account's
//! seat is taken: no engine runs, and no call changes the folder.
//!
//! The folder is shown for as long as Asya Drive runs, also while the account is paused, signed out or offline: what is
//! here can be used all the same. It is shown by the [`Shelf`], which belongs to the account and not to its host, as the
//! host is started anew at each sign-in.
//!
//! A user can have two daemons, in two sessions with a message bus each. They have the same accounts, so whoever shows a
//! folder or moves its files has its lock first ([`alone`]); the other one says so, and touches nothing.
//!
//! Nothing here waits for another account: each has a host, a mount and a record of its own.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use asya_drive_engine::{FilesOnDemand, NoRoom, NotOpened, Opened, StillKept, Supply};
use asya_drive_ipc::{
    Event,
    types::{FilesUnavailable, FolderProblem, WhenOpened, WhenOpenedResult},
};
use asya_drive_local::SyncRoot;
use asya_drive_log::chain;
use asya_drive_state::{DriveId, FolderLock};
use tokio::sync::OwnedMutexGuard;
use tracing::{debug, info, warn};

use super::{
    AccountSync,
    host::closer,
    record::{FolderRecord, FolderState, Step, Storage},
    setup::blocking,
    writing,
};
use crate::{
    file::FileError,
    on_demand::{
        Fetch, Going, NotShown, OnDemand, Show, Shown, Trouble,
        moves::{self, Known},
        note,
    },
    shared::{Live, Shared},
    tree::{self, AccountTree, TreeError},
    waiting::backoff,
};

/// How often it is looked at what is being downloaded for programs.
const LOOK: Duration = Duration::from_secs(1);

/// How long it is believed that files on demand are possible for a folder, or are not.
const POSSIBLE_FOR: Duration = Duration::from_secs(60);

/// Why the files of an account are not where its user looks for them. Nothing of them was deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Away {
    /// They cannot be shown.
    Unavailable(NotShown),
    /// The storage folder is not as it was.
    Folder(FolderProblem),
}

/// A folder that is shown.
#[derive(Clone)]
struct On {
    shown: Arc<dyn Shown>,
    /// Which one it is: an account can take another folder while the one before is still shown.
    marker: String,
    storage: PathBuf,
    /// Nobody took it away.
    lives: Arc<AtomicBool>,
}

impl On {
    fn is_of(&self, folder: &FolderRecord) -> bool {
        self.marker == folder.marker && self.storage == folder.files()
    }
}

/// Whether files on demand are possible for one folder, as it was found the last time.
struct Asked {
    folder: PathBuf,
    at: Instant,
    answer: WhenOpened,
}

/// What shows the folder of one account.
pub(crate) struct Shelf {
    /// What brings the contents: the same for every engine and every mount of the account.
    supply: Arc<Supply>,
    now: Arc<Mutex<Option<On>>>,
    /// Showing it and taking it away, one at a time. `true`: it is not shown again, as the account or the daemon ends.
    turn: Arc<tokio::sync::Mutex<bool>>,
    /// The number each download has outside, by its item and when it began.
    numbers: Mutex<Numbers>,
    told: Mutex<LastTold>,
    asked: Mutex<Option<Asked>>,
}

/// When it was last told that what of the files is here changed.
#[derive(Debug, Default)]
struct LastTold {
    last: Option<Instant>,
    /// It changed since, and a task tells it once it may.
    waits: bool,
}

#[derive(Default)]
struct Numbers {
    last: u64,
    of: HashMap<(String, Instant), u64>,
}

impl Default for Shelf {
    fn default() -> Self {
        Self {
            supply: Supply::new(),
            now: Arc::default(),
            turn: Arc::default(),
            numbers: Mutex::default(),
            told: Mutex::default(),
            asked: Mutex::default(),
        }
    }
}

impl std::fmt::Debug for Shelf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shelf")
            .field("shows", &self.shown().is_some())
            .finish_non_exhaustive()
    }
}

impl Shelf {
    fn now(&self) -> MutexGuard<'_, Option<On>> {
        self.now.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn on(&self) -> Option<On> {
        let now = self.now();
        now.clone().filter(|on| on.lives.load(Ordering::SeqCst))
    }

    /// What is shown, whichever folder that is.
    fn shown(&self) -> Option<Arc<dyn Shown>> {
        self.on().map(|on| on.shown)
    }

    fn shown_of(&self, folder: &FolderRecord) -> Option<Arc<dyn Shown>> {
        let on = self.on().filter(|on| on.is_of(folder));
        on.map(|on| on.shown)
    }

    /// Whether `folder` is shown.
    pub(crate) fn shows(&self, folder: &FolderRecord) -> bool {
        self.shown_of(folder).is_some()
    }

    /// What the engine gets of `folder`; `None` while that is not shown.
    pub(super) fn on_demand(&self, folder: &FolderRecord) -> Option<FilesOnDemand> {
        Some(FilesOnDemand {
            system: self.shown_of(folder)?.placeholders(),
            supply: Arc::clone(&self.supply),
        })
    }

    /// What brings the contents, while `folder` is shown.
    pub(crate) fn supply(&self, folder: &FolderRecord) -> Option<Arc<Supply>> {
        self.shows(folder).then(|| Arc::clone(&self.supply))
    }

    /// Has `tell` called for each online-only file a program waited for.
    pub(super) fn tell_opened(
        &self,
        tell: impl Fn(Opened, Result<(), NotOpened>) + Send + Sync + 'static,
    ) {
        self.supply.tell_opened(tell);
    }

    /// Has `tell` called when the disk has no room for what the user wants kept, as they said in the system's own file
    /// manager.
    pub(super) fn tell_no_room(&self, tell: impl Fn(NoRoom) + Send + Sync + 'static) {
        self.supply.tell_no_room(tell);
    }

    /// The same for what stays always kept against what the user said there.
    pub(super) fn tell_still_kept(&self, tell: impl Fn(StillKept) + Send + Sync + 'static) {
        self.supply.tell_still_kept(tell);
    }

    /// What is being downloaded in `folder` for programs and for "always keep", each with its number.
    pub(crate) fn fetches(&self, folder: &FolderRecord) -> Vec<(u64, Fetch)> {
        self.shown_of(folder)
            .map_or_else(Vec::new, |shown| self.numbered(shown.as_ref()))
    }

    /// Whether anything is being downloaded, whichever folder it is for.
    pub(crate) fn is_fetching(&self) -> bool {
        self.shown()
            .is_some_and(|shown| !shown.fetches().is_empty())
    }

    fn numbered(&self, shown: &dyn Shown) -> Vec<(u64, Fetch)> {
        let fetches = shown.fetches();
        let mut numbers = self.numbers.lock().unwrap_or_else(PoisonError::into_inner);
        let Numbers { last, of } = &mut *numbers;
        let key = |fetch: &Fetch| (fetch.item.clone(), fetch.since);
        of.retain(|(item, since), _| {
            fetches
                .iter()
                .any(|fetch| fetch.item == *item && fetch.since == *since)
        });
        let numbered = fetches.into_iter().map(|fetch| {
            let number = *of.entry(key(&fetch)).or_insert_with(|| {
                *last += 1;
                *last
            });
            (number, fetch)
        });
        numbered.collect()
    }

    /// Ends the download with this number. One that ended already is no error.
    pub(crate) fn stop_fetch(&self, number: u64) {
        let Some(shown) = self.shown() else {
            return;
        };
        let fetches = self.numbered(shown.as_ref());
        if let Some((_, fetch)) = fetches.iter().find(|(known, _)| *known == number) {
            shown.stop_item(&fetch.item);
        }
    }

    /// Whether files in `folder` can download when they are opened. Finding out writes a file for a moment, so the
    /// answer is kept for a while; one that the user can change in a moment, by installing something, is not.
    /// **This blocks.**
    pub(crate) fn possible(&self, folder: &Path, means: &OnDemand) -> WhenOpened {
        let asked = || self.asked.lock().unwrap_or_else(PoisonError::into_inner);
        let known = asked()
            .as_ref()
            .filter(|asked| asked.folder == folder && asked.at.elapsed() < POSSIBLE_FOR)
            .map(|asked| asked.answer.clone());
        if let Some(known) = known {
            return known;
        }
        let answer = means.possible(folder);
        let depends_on_the_folder = matches!(
            answer.result,
            WhenOpenedResult::Possible | WhenOpenedResult::FileSystem | WhenOpenedResult::Unknown
        );
        *asked() = depends_on_the_folder.then(|| Asked {
            folder: folder.to_owned(),
            at: Instant::now(),
            answer: answer.clone(),
        });
        answer
    }

    /// Ends all downloads that are under way, and with `refuse` lets none begin until this is called without: a program
    /// that waits for one cannot be frozen, which would keep the computer awake.
    pub(crate) fn refuse_fetches(&self, refuse: bool) {
        self.supply.refuse(refuse);
        if refuse && let Some(shown) = self.shown() {
            shown.stop_fetches();
        }
    }

    #[cfg(test)]
    pub(crate) fn refuses_fetches(&self) -> bool {
        self.supply.refuses()
    }

    /// Takes the folder away, and with `for_good` shows it never again. The engine has ended. An error when it is
    /// still there: it is shown on then. It is finished also when the caller no longer waits for it, so that nobody takes a
    /// folder for shown that is not.
    pub(crate) async fn put_away(&self, for_good: bool) -> Result<(), String> {
        self.put_away_if(for_good, |_| true).await
    }

    /// [`put_away`](Self::put_away) for the folder with this marker alone: another one stays in view.
    async fn put_away_only(&self, marker: &str, for_good: bool) -> Result<(), String> {
        let marker = marker.to_owned();
        self.put_away_if(for_good, move |on| on.marker == marker)
            .await
    }

    async fn put_away_if(
        &self,
        for_good: bool,
        is_meant: impl Fn(&On) -> bool + Send + 'static,
    ) -> Result<(), String> {
        let mut over = Arc::clone(&self.turn).lock_owned().await;
        *over |= for_good;
        let now = Arc::clone(&self.now);
        let ending = tokio::spawn(async move {
            // Until the result is written down.
            let _over = over;
            end_if(&now, is_meant).await
        });
        ending.await.unwrap_or_else(|error| Err(error.to_string()))
    }

    /// Has the turn, so that nothing is shown and nothing goes.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) async fn take_turn(&self) -> OwnedMutexGuard<bool> {
        Arc::clone(&self.turn).lock_owned().await
    }
}

/// Takes away what is shown if it is what `is_meant` says. The caller has the turn, and is not dropped before the end.
async fn end_if(now: &Mutex<Option<On>>, is_meant: impl Fn(&On) -> bool) -> Result<(), String> {
    let shown = || now.lock().unwrap_or_else(PoisonError::into_inner);
    let on = shown().clone().filter(is_meant);
    if let Some(on) = on {
        on.shown.end().await?;
        on.lives.store(false, Ordering::SeqCst);
        *shown() = None;
    }
    Ok(())
}

/// Whether a folder came into view.
enum Seen {
    Yes,
    /// The account or the daemon ends.
    Over,
    /// The account's folder is another one by now, or its files are somewhere else.
    Changed,
}

/// Shows the folder of account `id`, unless it is shown already.
async fn show(
    shared: &Arc<Shared>,
    id: &str,
    sync: &Arc<AccountSync>,
    folder: &FolderRecord,
) -> Result<Seen, Away> {
    let shelf = &sync.shelf;
    let over = shelf.turn.lock().await;
    // A step that was under way when the folders were to become ordinary ones would show this one again.
    if *over || shared.is_removed.load(Ordering::SeqCst) {
        return Ok(Seen::Over);
    }
    // While this waited for its turn a setup may have taken another folder, whose files this one's are not.
    let now = shared.with(|state| state.live(id)?.record.folder.clone());
    let Some(now) = now.filter(|now| is_as(now, folder) && now.is_stored()) else {
        return Ok(Seen::Changed);
    };
    let folder = &now;
    if shelf.shows(folder) {
        return Ok(Seen::Yes);
    }
    let still_there = end_if(&shelf.now, |on| !on.is_of(folder)).await;
    still_there.map_err(|details| {
        Away::Unavailable(NotShown {
            why: FilesUnavailable::System,
            details: format!("The folder this account had before is still shown: {details}"),
            command: None,
            place: None,
        })
    })?;
    let Some(means) = shared.env.machine.on_demand.means().cloned() else {
        let place = folder.folder().to_owned();
        let of = shared.env.machine.on_demand.clone();
        let why = blocking(move || of.possible(&place)).await;
        let details = why.ok().and_then(|why| why.details);
        return Err(Away::Unavailable(NotShown {
            why: FilesUnavailable::System,
            details: details.unwrap_or_else(|| {
                "This copy of Asya Drive can't show files that aren't downloaded.".to_owned()
            }),
            command: None,
            place: None,
        }));
    };
    look_at_storage(shared, folder).await?;
    let drive = shared.with(|state| Some(state.live(id)?.words().drive));
    let lives = Arc::new(AtomicBool::new(true));
    let (of_end, account) = (Arc::clone(&lives), Arc::downgrade(sync));
    let ended = Box::new(move || {
        of_end.store(false, Ordering::SeqCst);
        // Whoever took it away, the host shows it again if it is to be.
        if let Some(sync) = account.upgrade() {
            sync.poke();
        }
    });
    let shown = means
        .show(Show {
            place: folder.folder().to_owned(),
            storage: folder.files().to_owned(),
            note: note(folder.files(), drive.unwrap_or("your cloud drive")),
            supply: Arc::clone(&shelf.supply),
            ended,
            #[cfg(target_os = "macos")]
            freed: freed(shared, id),
        })
        .await;
    let shown = match shown {
        Ok(shown) => shown,
        Err(not) => {
            // The user turns it on there, so that is what has to open for them.
            if let Some(place) = not.place.as_deref().and_then(Path::to_str) {
                is_shown_at(shared, id, folder, place).await;
            }
            return Err(Away::Unavailable(not));
        }
    };
    let place = shown.place();
    *shelf.now() = Some(On {
        shown,
        marker: folder.marker.clone(),
        storage: folder.files().to_owned(),
        lives,
    });
    drop(over);
    if let Some(place) = place.as_deref().and_then(Path::to_str) {
        is_shown_at(shared, id, folder, place).await;
    }
    let of = (id.to_owned(), folder.clone());
    shared.spawn(follow(Arc::clone(shared), of, Arc::clone(sync)));
    Ok(Seen::Yes)
}

/// Writes down where the system shows `folder`, which is where the user finds it.
async fn is_shown_at(shared: &Shared, id: &str, folder: &FolderRecord, place: &str) {
    let is_news = shared.update(id, |live| {
        let now = live.record.folder.as_mut();
        let now = now.filter(|now| is_as(now, folder) && now.path != place)?;
        let before = std::mem::replace(&mut now.path, place.to_owned());
        if now.is_valid() {
            return Some(());
        }
        now.path = before;
        warn!("the system shows a folder at a place that cannot be written down");
        None
    });
    if is_news.flatten().is_some() {
        shared.persist_or_log().await;
    }
}

/// What the system tells of files whose space the user gave back in its own file manager.
#[cfg(target_os = "macos")]
fn freed(shared: &Arc<Shared>, id: &str) -> Box<dyn Fn(Vec<PathBuf>) + Send + Sync> {
    let (shared, id) = (Arc::downgrade(shared), id.to_owned());
    // It is told on a thread of the system's.
    let runtime = tokio::runtime::Handle::current();
    Box::new(move |paths| {
        if let Some(shared) = shared.upgrade() {
            let id = id.clone();
            runtime.spawn(async move {
                super::files::freed_by_the_system(&shared, &id, paths).await;
            });
        }
    })
}

/// Whether the storage folder is there; what is wrong with what is in it the engine finds out.
async fn look_at_storage(shared: &Arc<Shared>, folder: &FolderRecord) -> Result<(), Away> {
    let (path, looked_at, machine) = (
        folder.files().to_owned(),
        folder.clone(),
        Arc::clone(shared),
    );
    let look = move || {
        use asya_drive_local::RootProblem as Problem;

        let record = looked_at.root()?;
        let seen = match SyncRoot::open(looked_at.files(), record) {
            Err(Problem::Missing) => FolderProblem::Missing,
            Err(Problem::Replaced | Problem::NotAFolder) => FolderProblem::Replaced,
            _ => return None,
        };
        Some(closer(seen, &looked_at, &machine.env.machine))
    };
    let looked = shared.looks.run(path, look);
    let limit = shared.env.timing.engine_end;
    match tokio::time::timeout(limit, looked).await {
        Ok(Ok(None)) => Ok(()),
        Ok(Ok(Some(problem))) => Err(Away::Folder(problem)),
        // A disk that does not answer.
        Ok(Err(_)) | Err(_) => Err(Away::Folder(FolderProblem::Unreadable)),
    }
}

/// Tells of the downloads for programs for as long as the folder is shown: nothing else says when one begins or ends.
async fn follow(shared: Arc<Shared>, (id, folder): (String, FolderRecord), sync: Arc<AccountSync>) {
    let mut before = Vec::new();
    loop {
        tokio::select! {
            () = tokio::time::sleep(LOOK) => {}
            () = shared.stop.cancelled() => return,
        }
        if !sync.shelf.shows(&folder) {
            return;
        }
        let fetches = sync.shelf.fetches(&folder);
        let now: Vec<_> = (fetches.iter())
            .map(|(number, fetch)| (*number, fetch.written))
            .collect();
        if now != before {
            let has_ended = before
                .iter()
                .any(|(number, _)| now.iter().all(|(other, _)| other != number));
            before = now;
            shared.emit(Event::SyncProgressChanged(id.clone()));
            if has_ended {
                changed(&shared, &id, &sync);
            }
        }
    }
}

/// Tells that what of the files is here changed, at most once a second: what is told too soon is told when the second
/// is over.
pub(crate) fn changed(shared: &Arc<Shared>, id: &str, sync: &Arc<AccountSync>) {
    let wait = {
        let mut told = sync
            .shelf
            .told
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if told.waits {
            return;
        }
        let since = told.last.map(|last| last.elapsed());
        let wait = since.and_then(|since| LOOK.checked_sub(since));
        told.waits = wait.is_some();
        if wait.is_none() {
            told.last = Some(Instant::now());
        }
        wait
    };
    let Some(wait) = wait else {
        shared.emit(Event::FilesHereChanged(id.to_owned()));
        return;
    };
    let (of_task, sync, id) = (Arc::clone(shared), Arc::clone(sync), id.to_owned());
    shared.spawn(async move {
        tokio::select! {
            () = tokio::time::sleep(wait) => {}
            () = of_task.stop.cancelled() => return,
        }
        {
            let mut told = sync
                .shelf
                .told
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *told = LastTold {
                last: Some(Instant::now()),
                waits: false,
            };
        }
        of_task.emit(Event::FilesHereChanged(id));
    });
}

/// Whether the record is as far as it was: nobody but the host changes these two.
fn is_as(now: &FolderRecord, before: &FolderRecord) -> bool {
    let of = |folder: &FolderRecord| {
        let storage = folder.storage.as_ref();
        storage.map(|storage| (storage.path.clone(), storage.step))
    };
    now.marker == before.marker && of(now) == of(before)
}

/// Why a step was not finished.
#[derive(Debug, thiserror::Error)]
pub(super) enum NotMoved {
    #[error(transparent)]
    Files(#[from] Trouble),
    #[error("the folder is still shown: {0}")]
    Shown(String),
    #[error(
        "Asya Drive also runs in another session of yours, and has this folder there. End that one, and the folder \
         comes here"
    )]
    Elsewhere,
    #[error("it can't be told whether Asya Drive has this folder in another session too")]
    NotLocked(#[source] asya_drive_state::Error),
    #[error("the state database cannot be used")]
    Database(#[from] TreeError),
    #[error("the account file cannot be written")]
    NotWritten(#[from] FileError),
    #[error("the work was cut short: {0}")]
    CutShort(String),
}

/// One step of an account's folder. Whoever has it has the account's seat.
pub(super) struct Moving {
    pub(super) shared: Arc<Shared>,
    pub(super) id: String,
    pub(super) sync: Arc<AccountSync>,
    pub(super) folder: FolderRecord,
}

impl Moving {
    /// Changes the folder's record and writes it down. Without that it is as before.
    async fn write_down(&self, change: impl FnOnce(&mut FolderRecord)) -> Result<(), NotMoved> {
        let before = self.shared.update(&self.id, |live| {
            let now = live.record.folder.as_mut();
            let now = now.filter(|now| is_as(now, &self.folder))?;
            let before = now.clone();
            change(now);
            Some((before, now.clone()))
        });
        let Some((before, after)) = before.flatten() else {
            return Ok(());
        };
        if let Err(error) = self.shared.persist().await {
            self.shared.update(&self.id, |live| {
                if let Some(now) = live.record.folder.as_mut().filter(|now| is_as(now, &after)) {
                    now.storage.clone_from(&before.storage);
                    now.path.clone_from(&before.path);
                    now.state = before.state;
                    now.merge = before.merge;
                    now.round = before.round;
                    now.excluded.clone_from(&before.excluded);
                    now.foreign_marks = before.foreign_marks;
                    now.own_marks = before.own_marks;
                    now.goes_to.clone_from(&before.goes_to);
                }
            });
            return Err(error.into());
        }
        Ok(())
    }

    async fn step(&self, step: Step) -> Result<(), NotMoved> {
        self.write_down(|folder| {
            if let Some(storage) = &mut folder.storage {
                storage.step = step;
                // From here on that is so by itself.
                folder.own_marks &= step != Step::There;
            }
        })
        .await
    }

    /// Chooses where the files go, and writes that down. Nothing is moved.
    async fn begin(&self) -> Result<(), NotMoved> {
        let folder = self.folder.clone();
        let storage = files(move || moves::choose(&folder)).await?;
        self.write_down(|folder| folder.storage = Some(storage))
            .await
    }

    /// The online-only files of this very folder. An error when the state database does not know it: without that every
    /// mark would count as one from elsewhere.
    async fn online_files(&self, tree: &AccountTree, drive: &DriveId) -> Result<Known, NotMoved> {
        let known = tree.online_files_of(drive.clone(), self.folder.marker.clone());
        Ok(known.await?.ok_or(TreeError::NotReady)?)
    }

    /// Moves the files into the storage folder. Nothing is moved any more when the user does not want it by now, unless
    /// some of them may be online only: those download only from there.
    async fn move_into_storage(&self, tree: &AccountTree, drive: DriveId) -> Result<(), NotMoved> {
        let on_demand = &self.shared.env.machine.on_demand;
        if !self.folder.when_opened
            && !self.folder.own_marks
            && !on_demand.lies_in_storage(self.folder.folder())
        {
            let folder = self.folder.clone();
            if files(move || moves::is_in_place(&folder)).await? {
                return self.write_down(FolderRecord::stays).await;
            }
        }
        let mut known = self.online_files(tree, &drive).await?;
        if self.folder.own_marks {
            let more = unrecorded(tree, drive.clone(), &self.folder, &known).await?;
            known.extend(more);
        }
        let folder = self.folder.clone();
        let moved = files(move || moves::into_storage(&folder, &known)).await;
        if let Err(NotMoved::Files(Trouble::Taken(_))) = &moved {
            // Somebody took the name since it was chosen: another one is.
            if self.folder.own_marks {
                // At once, as it is no ordinary folder in between.
                let folder = self.folder.clone();
                let storage = files(move || moves::choose(&folder)).await?;
                return self
                    .write_down(|folder| folder.storage = Some(storage))
                    .await;
            }
            return self.write_down(FolderRecord::stays).await;
        }
        if let Err(NotMoved::Files(Trouble::NotMovable)) = &moved
            && !self.folder.own_marks
        {
            // The files are where they were, and can be used there.
            self.write_down(FolderRecord::stays).await?;
        }
        moved?;
        let storage = self.folder.storage.as_ref();
        let path = storage.map(|storage| storage.folder().to_owned());
        let path = path.ok_or(Trouble::Missing)?;
        let shows_only = self.folder.when_opened;
        tree.files_are_at(drive, path, self.folder.marker.clone(), shows_only)
            .await?;
        self.step(Step::There).await?;
        info!(account = %self.id, "files of an account download when they are opened from now on");
        Ok(())
    }

    /// Moves the files back, all of which are here. False when one is not: it is downloaded first.
    async fn back(&self, tree: &AccountTree, drive: DriveId) -> Result<bool, NotMoved> {
        self.put_away().await?;
        let known = self.online_files(tree, &drive).await?;
        // Nobody will fetch into them, and without their marks they would be empty files of the user's. The engine finds
        // them missing, not deleted: they are in no record.
        let more = unrecorded(tree, drive.clone(), &self.folder, &known).await?;
        take_out(&self.folder, more).await?;
        let folder = self.folder.clone();
        match files(move || moves::back(&folder, &known)).await {
            Err(NotMoved::Files(Trouble::StillOnline)) => {
                self.step(Step::There).await?;
                return Ok(false);
            }
            moved => {
                let place = moved?;
                let text = place.to_str().map(str::to_owned);
                tree.files_are_at(drive, place, self.folder.marker.clone(), false)
                    .await?;
                self.write_down(|folder| {
                    folder.storage = None;
                    folder.goes_to = None;
                    if let Some(place) = text {
                        folder.path = place;
                    }
                })
                .await?;
            }
        }
        let_go(&self.shared, &self.folder.marker).await;
        info!(account = %self.id, "every file of an account is kept on this computer from now on");
        Ok(true)
    }

    /// Moves the files back without those that are online only. The folder is merged with the drive afterwards, so
    /// nothing that is missing in it counts as deleted by the user.
    pub(super) async fn leave(&self) -> Result<(), NotMoved> {
        self.put_away().await?;
        // A folder that is to be confirmed again is one the state database lost: what it has now is of no use.
        let known = if self.folder.state == FolderState::Again {
            None
        } else {
            known_online(&self.shared, &self.id, &self.folder).await
        };
        let place = leave(&self.shared, &self.folder, known).await?;
        if let Some(place) = &place
            && self.folder.state != FolderState::Again
        {
            self.forget_synced(place.clone()).await;
        }
        let place = place.and_then(|place| place.to_str().map(str::to_owned));
        self.write_down(|folder| {
            folder.storage = None;
            folder.goes_to = None;
            folder.foreign_marks = false;
            folder.own_marks = false;
            if let Some(place) = place {
                folder.path = place;
            }
            if folder.state == FolderState::Bound {
                // Nobody said how it goes on: the user does.
                folder.state = FolderState::Again;
            }
        })
        .await?;
        let_go(&self.shared, &self.folder.marker).await;
        Ok(())
    }

    /// Tells the state database that the folder is an ordinary one at `place`, which is merged. Without that the folder is
    /// merged as well, by the account file, but the drive is listed anew and what is always kept is forgotten.
    async fn forget_synced(&self, place: PathBuf) {
        let of = self.shared.with(|state| {
            let live = state.live(&self.id)?;
            let drive = live.drive_id()?;
            Some((Arc::clone(&live.tree), DriveId::new(drive).ok()?))
        });
        let Some((tree, drive)) = of else { return };
        let told = tree.left_storage(drive, place, self.folder.marker.clone());
        let limit = self.shared.env.timing.engine_end;
        match tokio::time::timeout(limit, told).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                debug!(error = %chain(&error), "the state database does not know of a folder that it is an ordinary one");
            }
            Err(_) => debug!("the state database does not answer"),
        }
    }

    async fn put_away(&self) -> Result<(), NotMoved> {
        (self.sync.shelf.put_away(false).await).map_err(NotMoved::Shown)?;
        forget_mount(&self.shared, &self.folder, true).await
    }
}

/// Has the folder with the marker `marker` for this daemon alone, from now on. Before anything of it is shown or moved.
pub(super) async fn alone(shared: &Arc<Shared>, marker: &str) -> Result<(), NotMoved> {
    let (of_work, marker) = (Arc::clone(shared), marker.to_owned());
    let taken = tokio::task::spawn_blocking(move || {
        // Held over it: two tasks that ask at once are both of this daemon.
        let mut folders = held(&of_work);
        if folders.contains_key(&marker) {
            return Ok(());
        }
        let taken = FolderLock::take(&tree::folder(&of_work), &marker);
        let lock = taken.map_err(NotMoved::NotLocked)?;
        folders.insert(marker, lock.ok_or(NotMoved::Elsewhere)?);
        Ok(())
    });
    let cut_short = |error: tokio::task::JoinError| NotMoved::CutShort(error.to_string());
    taken.await.map_err(cut_short)?
}

/// The folder is an ordinary one, for which the account's state database is enough.
async fn let_go(shared: &Arc<Shared>, marker: &str) {
    let (of_work, marker) = (Arc::clone(shared), marker.to_owned());
    let removed = tokio::task::spawn_blocking(move || {
        let lock = held(&of_work).remove(&marker);
        lock.map_or(Ok(()), FolderLock::remove)
    });
    if let Ok(Err(error)) = removed.await {
        debug!(error = %chain(&error), "the file of a folder's lock stays");
    }
}

/// Every folder is out of view and the daemon ends: another one may have them.
pub(crate) fn let_all_go(shared: &Shared) {
    held(shared).clear();
}

fn held(shared: &Shared) -> MutexGuard<'_, HashMap<String, FolderLock>> {
    shared
        .folders
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

async fn files<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Trouble> + Send + 'static,
) -> Result<T, NotMoved> {
    match tokio::task::spawn_blocking(work).await {
        Ok(done) => Ok(done?),
        Err(error) => Err(NotMoved::CutShort(error.to_string())),
    }
}

/// The online-only files of `folder` that the engine made and had not written down when it was cut off: the drive has the
/// item of each, and nothing of them is here. While the account is paused no engine comes that would find them.
#[cfg(not(windows))]
async fn unrecorded(
    tree: &AccountTree,
    drive: DriveId,
    folder: &FolderRecord,
    known: &Known,
) -> Result<Known, NotMoved> {
    let (of, known) = (folder.clone(), known.clone());
    let found = files(move || moves::unrecorded(&of, &known)).await?;
    if found.is_empty() {
        return Ok(Known::new());
    }
    let ids = found.iter();
    let ids = ids.filter_map(|file| asya_drive_state::ItemId::new(&file.item).ok());
    let there = tree.files_of_the_drive(drive, ids.collect()).await?;
    let ours = found.into_iter().filter(|file| there.contains(&file.item));
    Ok(ours.map(|file| (file.inode, file.version)).collect())
}

/// Windows knows them itself.
#[cfg(windows)]
#[allow(clippy::unused_async, reason = "elsewhere it asks the disk")]
async fn unrecorded(
    _: &AccountTree,
    _: DriveId,
    _: &FolderRecord,
    _: &Known,
) -> Result<Known, NotMoved> {
    Ok(Known::new())
}

/// Takes the files `those` out of the folder, which is not shown.
#[cfg(not(windows))]
async fn take_out(folder: &FolderRecord, those: Known) -> Result<(), NotMoved> {
    if those.is_empty() {
        return Ok(());
    }
    let folder = folder.clone();
    files(move || moves::take_out(&folder, &those)).await
}

/// On Windows there are none: the folder itself has them, and Windows takes them back.
#[cfg(windows)]
fn take_out(_: &FolderRecord, _: Known) -> std::future::Ready<Result<(), NotMoved>> {
    std::future::ready(Ok(()))
}

/// The online-only files of `folder`, which account `id` has, as its state database has them; `None` when nobody can
/// tell, as that is gone, knows another folder or does not answer.
pub(super) async fn known_online(
    shared: &Shared,
    id: &str,
    folder: &FolderRecord,
) -> Option<Known> {
    let (tree, drive) = shared.with(|state| {
        let live = state.live(id)?;
        let drive = live.drive_id()?.to_owned();
        Some((Arc::clone(&live.tree), DriveId::new(&drive).ok()?))
    })?;
    known_in(shared, &tree, drive, folder).await
}

/// [`known_online`] for an account that is gone, of which `tree` and `drive` are left.
pub(crate) async fn known_in(
    shared: &Shared,
    tree: &AccountTree,
    drive: DriveId,
    folder: &FolderRecord,
) -> Option<Known> {
    let limit = shared.env.timing.engine_end;
    let known = tree.online_files_of(drive.clone(), folder.marker.clone());
    match tokio::time::timeout(limit, known).await {
        Ok(Ok(Some(mut known))) if !folder.has_no_marks() => {
            let more = unrecorded(tree, drive, folder, &known);
            // Without them it is not known what is online only, and one of them would stay as an empty file.
            match tokio::time::timeout(limit, more).await {
                Ok(Ok(more)) => {
                    known.extend(more);
                    Some(known)
                }
                Ok(Err(error)) => {
                    debug!(error = %chain(&error), "a folder cannot be looked through for files that were just made");
                    None
                }
                Err(_) => {
                    debug!("the disk of a folder does not answer");
                    None
                }
            }
        }
        Ok(Ok(known)) => known,
        Ok(Err(error)) => {
            debug!(error = %chain(&error), "nobody knows which files of a folder are online only");
            None
        }
        Err(_) => None,
    }
}

/// Moves the files of `folder` back for good; where they are then. `None` when they are certainly gone from where they
/// were: then there is nothing to move, and the user is told where they had been. As long as they may only be out of
/// reach (a disk that is not connected, a folder above that has another name) it is an error, and tried again.
async fn leave(
    shared: &Arc<Shared>,
    folder: &FolderRecord,
    known: Option<Known>,
) -> Result<Option<PathBuf>, NotMoved> {
    let (folder, shared) = (folder.clone(), Arc::clone(shared));
    let known = if folder.has_no_marks() {
        Some(Known::new())
    } else {
        known
    };
    let left = move || match moves::leave(&folder, known.as_ref(), &shared.env.machine.trash()) {
        Ok(place) => Ok(Some(place)),
        Err(Trouble::Missing) => {
            let is_gone = folder.root().is_some_and(|root| {
                root.is_gone_from(folder.files()) && root.is_gone_from(folder.folder())
            });
            if !is_gone {
                return Err(Trouble::Missing);
            }
            warn!("a storage folder is gone; there is nothing to move back");
            shared.files_are_lost(&folder);
            // Only our own empty place is taken away; anything else stays.
            if let Err(error) = moves::free(folder.folder()) {
                debug!(error = %chain(&error), "the place of a folder that is gone stays as it is");
            }
            Ok(None)
        }
        Err(trouble) => Err(trouble),
    };
    files(left).await
}

/// `folder` as it is left. One that was made among the storage folders, and with which nothing was begun yet, goes out of
/// them too: nobody finds it there. No file in it can be online only.
pub(crate) fn as_left(shared: &Shared, mut folder: FolderRecord) -> FolderRecord {
    if folder.storage.is_none()
        && shared
            .env
            .machine
            .on_demand
            .lies_in_storage(folder.folder())
    {
        folder.leaves_from_its_own_place();
    }
    folder
}

/// How often it is tried in silence to move the files of a folder back that no account has.
const TELL_AFTER: u32 = 2;

/// Moves the files of the folder with the marker `marker` back, which no account has any more: however often it has to
/// be tried. Then the folder is free. `sync` is what the account has or had that may show it, whose engine for this
/// folder has ended; with `true` it is to show nothing ever again. `known` are the files that are online only, when the
/// state database could still tell. False when Asya Drive ends before that is done: the next start goes on.
///
/// One task at a time does this for a folder: the one of whoever put it among those that are leaving.
pub(crate) async fn end_of_folder(
    shared: &Arc<Shared>,
    marker: &str,
    sync: Option<(&AccountSync, bool)>,
    known: Option<Known>,
) -> bool {
    let folder = || {
        shared.with(|state| {
            let mut leaving = state.leaving.iter();
            let left = leaving.find(|left| left.folder.marker == marker);
            left.map(|left| left.folder.clone())
        })
    };
    let mut failures = 0_u32;
    let mut is_told = false;
    while let Some(folder) = folder().filter(|folder| folder.storage.is_some()) {
        let mut left = alone(shared, marker).await;
        if left.is_ok()
            && let Some((sync, for_good)) = sync
        {
            // Of this folder alone: the account may show another one already.
            let away = sync.shelf.put_away_only(marker, for_good).await;
            left = away.map_err(NotMoved::Shown);
        }
        let left = match left {
            Ok(()) => leave_alone(shared, &folder, known.clone()).await,
            shown => shown,
        };
        match left {
            Ok(()) => break,
            Err(error) => {
                warn!(error = %chain(&error), "the files of a folder no account has any more cannot be moved back yet; trying again");
                // No window shows this folder any more. What passes in a moment is not worth a word.
                if failures >= TELL_AFTER && !is_told {
                    is_told = true;
                    shared.files_wait(&folder, chain(&error));
                    shared.persist_or_log().await;
                }
                tokio::select! {
                    () = tokio::time::sleep(backoff(shared, failures)) => {}
                    () = shared.stop.cancelled() => return false,
                }
                failures = failures.saturating_add(1);
            }
        }
    }
    let was_stored = folder().is_some_and(|folder| folder.storage.is_some());
    let gave_back = shared.with(|state| {
        let mut leaving = state.leaving.iter();
        let gave_back =
            leaving.any(|left| left.folder.marker == marker && left.gives_back.is_some());
        state.leaving.retain(|left| left.folder.marker != marker);
        gave_back
    });
    shared.files_wait_no_more(marker);
    if was_stored || gave_back {
        // Should it not be written, the next start finds the files moved, and does nothing.
        shared.persist_or_log().await;
    }
    if was_stored {
        shared.accounts_changed();
        let_go(shared, marker).await;
    }
    true
}

/// Has a task of its own move back the files of the folder `marker`, which its account just left for another one.
/// `sync` is the account's, which may still show it. For `known` see [`end_of_folder`].
pub(crate) fn leave_behind(
    shared: &Arc<Shared>,
    marker: String,
    sync: Option<Arc<AccountSync>>,
    known: Option<Known>,
) {
    let of_folder = Arc::clone(shared);
    shared.spawn(async move {
        let sync = sync.as_deref().map(|sync| (sync, false));
        end_of_folder(&of_folder, &marker, sync, known).await;
    });
}

/// Has the files of account `id` at the folder's own place again, as an ordinary folder that is merged with the drive,
/// before a setup looks at it. `known` has what only the state database knows of it, unless that is gone: the round of its
/// marker and the folders left out. Whoever calls this has the setups' turn and holds the engine. It goes on when the caller
/// is dropped, and when it fails the host tries again.
pub(super) async fn make_ordinary(
    shared: &Arc<Shared>,
    id: &str,
    sync: &Arc<AccountSync>,
    known: Option<(u64, Vec<String>)>,
) -> Result<(), NotMoved> {
    let seat = Arc::clone(&sync.seat).lock_owned().await;
    let folder = || shared.with(|state| state.live(id)?.record.folder.clone());
    let Some(before) = folder().filter(|folder| folder.storage.is_some()) else {
        return Ok(());
    };
    let work = |folder| Moving {
        shared: Arc::clone(shared),
        id: id.to_owned(),
        sync: Arc::clone(sync),
        folder,
    };
    alone(shared, &before.marker).await?;
    work(before)
        .write_down(|folder| {
            folder.leaves();
            // In the same write: whatever happens after it, the folder is bound anew with all that was said of it.
            if let Some((round, excluded)) = known {
                folder.round = round;
                folder.excluded = Some(excluded);
                folder.state = FolderState::Binding;
                folder.merge = true;
            }
        })
        .await?;
    let Some(leaving) = folder().filter(|folder| {
        let storage = folder.storage.as_ref();
        storage.is_some_and(|storage| storage.step == Step::Leave)
    }) else {
        return Ok(());
    };
    let work = work(leaving);
    let (tell, told) = tokio::sync::oneshot::channel();
    shared.spawn(async move {
        let _seat = seat;
        let _ = tell.send(work.leave().await);
    });
    let done = told.await;
    done.unwrap_or_else(|_| Err(NotMoved::CutShort("Asya Drive ends".to_owned())))
}

/// What a run that was ended by force left mounted is dead, and lies over the folder's place. Where the system has a copy
/// of its own, that ends too; of what it kept from it the user is told. `has_account` says whether an account has the
/// folder still.
async fn forget_mount(
    shared: &Arc<Shared>,
    folder: &FolderRecord,
    has_account: bool,
) -> Result<(), NotMoved> {
    let (Some(means), Some(storage)) = (
        shared.env.machine.on_demand.means(),
        folder.storage.as_ref(),
    ) else {
        return Ok(());
    };
    let forgotten = means.forget(Going {
        place: folder.folder().to_owned(),
        storage: storage.folder().to_owned(),
        has_account,
    });
    if let Some(kept) = forgotten.await.map_err(NotMoved::Shown)? {
        shared.files_were_kept(folder, &kept);
        match shared.persist().await {
            Ok(()) => means.forgotten(storage.folder().to_owned()).await,
            // Until that is written the next start says it again, less exactly.
            Err(error) => {
                warn!(error = %chain(&error), "cannot write down that the system kept files");
                shared.persist_until_written();
            }
        }
    }
    Ok(())
}

/// [`leave`] for a folder that no account has any more.
async fn leave_alone(
    shared: &Arc<Shared>,
    folder: &FolderRecord,
    known: Option<Known>,
) -> Result<(), NotMoved> {
    forget_mount(shared, folder, false).await?;
    leave(shared, folder, known).await.map(drop)
}

/// Goes on with the folders that no account had any more when the daemon started.
pub(crate) fn resume(shared: &Arc<Shared>) {
    let markers: Vec<(String, bool)> = shared.with(|state| {
        let leaving = state.leaving.iter();
        leaving
            .map(|left| (left.folder.marker.clone(), left.gives_back.is_some()))
            .collect()
    });
    for (marker, gives_back) in markers {
        if gives_back {
            shared.spawn(writing::go_on(Arc::clone(shared), marker));
        } else {
            leave_behind(shared, marker, None, None);
        }
    }
}

/// What the host does after a look at where the files are.
pub(super) enum Shelved {
    /// They are where they are to be, and shown if they have to be.
    Ready,
    /// A step was done: everything is looked at again.
    Again,
    /// Not everything is as it was thought: it is looked at again after a pause, and nothing is wrong meanwhile.
    Later,
    /// It cannot be done now, for this reason.
    Not(Away),
    /// The state database is needed first, or everything ends.
    Waits,
}

/// What is to be done for a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Todo {
    Nothing,
    Begin,
    Show,
    /// Everything is here and is to stay: it is an ordinary folder again.
    End,
    /// Nobody knows any more what stands for what: the database is gone.
    GiveUp,
    Do(Step),
}

/// `lies_in_storage`: the folder was made among the storage folders. It gets a `storage` also when every file is to be here,
/// as only from there it goes to a place where the user finds it.
fn todo(folder: &FolderRecord, lies_in_storage: bool) -> Todo {
    let is_bound = folder.state == FolderState::Bound;
    match &folder.storage {
        None if (folder.when_opened || lies_in_storage) && is_bound => Todo::Begin,
        None => Todo::Nothing,
        Some(Storage {
            step: Step::Leave, ..
        }) => Todo::Do(Step::Leave),
        Some(_) if !is_bound => Todo::GiveUp,
        Some(Storage {
            step: Step::There, ..
        }) => Todo::Show,
        Some(Storage { step, .. }) => Todo::Do(*step),
    }
}

/// Brings the files of account `id` to where they are to be, one step at a time, and into view. `seat` is asked for
/// only when something has to be moved. The work goes on when the caller is dropped.
pub(super) async fn shelve(
    shared: &Arc<Shared>,
    id: &str,
    (tree, sync): (&Arc<AccountTree>, &Arc<AccountSync>),
    folder: &FolderRecord,
) -> Shelved {
    let on_demand = &shared.env.machine.on_demand;
    let mut todo = todo(folder, on_demand.lies_in_storage(folder.folder()));
    let drive = shared.with(|state| {
        let drive = state.live(id)?.drive_id()?.to_owned();
        DriveId::new(&drive).ok()
    });
    let needs_database = matches!(todo, Todo::Begin | Todo::Do(Step::Into | Step::Back));
    if needs_database && (!tree.view().is_ready() || drive.is_none()) {
        return Shelved::Waits;
    }
    // Not only once it was shown: where that cannot be done any more, the files have to get out of there all the same.
    if todo == Todo::Show
        && !folder.when_opened
        && tree.view().is_ready()
        && let Some(drive) = &drive
        && matches!(tree.has_online(drive.clone()).await, Ok(false))
    {
        todo = Todo::End;
    }
    if todo == Todo::Nothing || (todo == Todo::Show && sync.shelf.shows(folder)) {
        settle(shared, id, None);
        return Shelved::Ready;
    }
    let seat = if todo == Todo::Show {
        None
    } else {
        match seat(sync, shared, id, folder).await {
            Some(seat) => Some(seat),
            None => return Shelved::Again,
        }
    };
    let (tell, told) = tokio::sync::oneshot::channel();
    let work = Moving {
        shared: Arc::clone(shared),
        id: id.to_owned(),
        sync: Arc::clone(sync),
        folder: folder.clone(),
    };
    let tree = Arc::clone(tree);
    // In a task of its own: the host can be stopped at any moment, and starts anew at once.
    shared.spawn(async move {
        let _seat = seat;
        let done = carry_out(&work, todo, &tree, drive).await;
        let _ = tell.send(done);
    });
    let done = told.await.unwrap_or(Ok(Shelved::Again));
    let away = match done {
        Ok(Shelved::Not(away)) => with_a_way_out(away, folder),
        Ok(done) => {
            settle(shared, id, None);
            return done;
        }
        Err(NotMoved::Files(Trouble::Missing)) => {
            let looked = look_at_storage(shared, folder).await;
            looked.err().unwrap_or(Away::Folder(FolderProblem::Missing))
        }
        Err(error) => {
            warn!(account = %id, error = %chain(&error), "the files of an account cannot be moved yet; trying again");
            let why = match &error {
                NotMoved::Files(Trouble::Taken(_)) => FilesUnavailable::PlaceTaken,
                _ => FilesUnavailable::System,
            };
            Away::Unavailable(NotShown {
                why,
                details: chain(&error),
                command: None,
                place: None,
            })
        }
    };
    settle(shared, id, Some(away.clone()));
    Shelved::Not(away)
}

/// `away`, with what the user can do when some files are only on the drive though all are to be here: they download
/// into the storage folder only while the folder is shown, as nothing else keeps a program from a file that is not whole
/// (ARCHITECTURE §7).
fn with_a_way_out(away: Away, folder: &FolderRecord) -> Away {
    match away {
        Away::Unavailable(not) if !folder.when_opened => Away::Unavailable(NotShown {
            details: format!(
                "Every file is to be on this computer, and some are still only on the drive. They download as soon as \
                 the folder can be shown again.\n\
                 If that can't be mended, choose another folder for this account: what is on this computer goes back \
                 to {}, and the rest is downloaded to the new folder.\n\n{}",
                folder.path, not.details
            ),
            ..not
        }),
        away => away,
    }
}

/// Shows why the files are away, or that they are not.
fn settle(shared: &Arc<Shared>, id: &str, away: Option<Away>) {
    let is_known = shared.with(|state| {
        let live = state.live(id);
        live.is_none_or(|live| live.synced.away == away)
    });
    if !is_known {
        let sync = shared.update(id, |live| {
            live.synced.away = away;
            Arc::clone(&live.sync)
        });
        if let Some(sync) = sync {
            changed(shared, id, &sync);
        }
    }
}

/// The account's seat, unless somebody keeps the engine from running or the folder changed meanwhile.
async fn seat(
    sync: &Arc<AccountSync>,
    shared: &Shared,
    id: &str,
    folder: &FolderRecord,
) -> Option<OwnedMutexGuard<()>> {
    let mut holds = sync.holds.subscribe();
    // The sender lives in `sync`: there is no error.
    let _ = holds.wait_for(|holds| *holds == 0).await;
    let seat = Arc::clone(&sync.seat).lock_owned().await;
    let is_same = shared.with(|state| {
        let now = state.live(id).and_then(|live| live.folder());
        now.is_some_and(|now| is_as(now, folder) && now.state == folder.state)
    });
    let is_removed = shared.is_removed.load(Ordering::SeqCst);
    (*sync.holds.borrow() == 0 && is_same && !is_removed).then_some(seat)
}

async fn carry_out(
    work: &Moving,
    todo: Todo,
    tree: &AccountTree,
    drive: Option<DriveId>,
) -> Result<Shelved, NotMoved> {
    debug!(account = %work.id, ?todo, "a step of an account's folder with files on demand");
    let drive = || drive.clone().ok_or(NotMoved::Database(TreeError::NotReady));
    if todo != Todo::Nothing {
        alone(&work.shared, &work.folder.marker).await?;
    }
    match todo {
        Todo::Nothing => return Ok(Shelved::Ready),
        Todo::Show => {
            return Ok(
                match show(&work.shared, &work.id, &work.sync, &work.folder).await {
                    Ok(Seen::Yes) => Shelved::Ready,
                    Ok(Seen::Changed) => Shelved::Again,
                    Ok(Seen::Over) => Shelved::Waits,
                    Err(away) => Shelved::Not(away),
                },
            );
        }
        Todo::Begin => {
            let has_means = work.shared.env.machine.on_demand.means().is_some();
            if work.folder.when_opened && !has_means {
                // Only an account file of another computer says so here: its files stay ordinary ones.
                return Ok(Shelved::Ready);
            }
            work.begin().await?;
        }
        Todo::GiveUp => {
            info!(account = %work.id, "the state database is gone, so the files that are online only are taken out of the folder");
            work.write_down(FolderRecord::leaves).await?;
        }
        Todo::End => work.step(Step::Back).await?,
        Todo::Do(Step::Into) => work.move_into_storage(tree, drive()?).await?,
        Todo::Do(Step::Back) => {
            if !work.back(tree, drive()?).await? {
                return Ok(Shelved::Later);
            }
        }
        Todo::Do(Step::Leave) => work.leave().await?,
        Todo::Do(Step::There) => {}
    }
    Ok(Shelved::Again)
}

impl Live {
    /// Whether what the engine needs of the folder is there: with files on demand it has to be shown.
    pub(super) fn is_shelved(&self) -> bool {
        let folder = self.record.folder.as_ref();
        folder.is_none_or(|folder| {
            folder.storage.is_none() || (folder.is_stored() && self.sync.shelf.shows(folder))
        })
    }
}
