//! The storage folder: where the files are that the engine syncs, behind what macOS shows.
//!
//! Nobody but the daemon gets at it: the engine, and [`View`](crate::View) for the system. The two meet at the gate,
//! which knows each file that is in use, by its number: read for the system, edited, filled by a fetch, or held by the
//! engine. Whoever holds the gate for one file waits for nothing that needs the gate for another.

use std::{
    collections::{HashMap, hash_map::RandomState},
    fs::{DirBuilder, File},
    hash::{BuildHasher as _, Hasher as _},
    io,
    os::{
        fd::OwnedFd,
        unix::fs::{DirBuilderExt as _, FileExt as _, MetadataExt as _},
    },
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use asya_drive_engine::{
    FileKey, HeldFile, HeldFor, IsWanted, Marking, Needed, NoContent, NotDone, NotHeld, OnlineMark,
    Placeholders, Shows, Sink, Standing, Supply, WhenFetched, WhenKnown,
};
use asya_drive_local::{
    Error as DiskError, FileState, Name, RelPath, SizeOnly, SyncRoot, TempName,
};
use rustix::fs::AtFlags;

use crate::{
    files::{self, Kind, Seen},
    mark::{self, Marked},
};

/// How long a request of the system waits for a file that the engine holds. It asks again after an error.
const PATIENCE: Duration = Duration::from_secs(10);

/// What a content that came from the system is called before it is a file's.
const CAME: &str = "came-";
/// What something is called that was taken out of the files.
const WENT: &str = "went-";

/// A name that no other one in this folder has, now or from an earlier run, whichever [`Storage`] of this process
/// asks: two can be there for the same files for a moment.
fn unique() -> String {
    static RUN: OnceLock<u64> = OnceLock::new();
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    // Its keys are random.
    let run = RUN.get_or_init(|| RandomState::new().build_hasher().finish());
    format!("{run:016x}-{}", NUMBER.fetch_add(1, Ordering::Relaxed))
}

/// Puts something into the user's trash.
pub type ToTrash<'a> = &'a dyn Fn(&Path) -> io::Result<()>;

/// What only the database and the drive know. [`Supply`] is it.
pub trait Contents: Send + Sync + 'static {
    /// Whether the database has this very file, with this very mark, as online only.
    fn knows(&self, file: FileKey, mark: &OnlineMark) -> bool;

    /// Calls `then` with what [`knows`](Self::knows) says, before a file is filled. It may do so later, from another thread,
    /// when the file is about to be known: its item is on its way out of the drive's trash. That has a limit, and ends when
    /// it is not `is_wanted` any more. It returns at once; a `then` that is dropped is a `false`.
    fn when_known(&self, file: FileKey, mark: &OnlineMark, is_wanted: IsWanted, then: WhenKnown) {
        let _ = is_wanted;
        then(self.knows(file, mark));
    }

    /// A content of the user's is about to take the place of this online-only file. **This blocks**, on the disk.
    ///
    /// # Errors
    ///
    /// [`NoContent`]: it must not happen now.
    fn cutting(&self, file: FileKey, mark: &OnlineMark) -> Result<(), NoContent>;

    /// What [`cutting`](Self::cutting) announced was done, or was not.
    fn was_cut(&self, file: FileKey, is_done: bool);

    /// Brings a content. It returns at once.
    fn fetch(&self, needed: Needed, sink: Box<dyn Sink>);

    /// What is known of a path, from memory.
    fn state(&self, path: &Path) -> Option<Standing>;
}

impl Contents for Arc<Supply> {
    fn knows(&self, file: FileKey, mark: &OnlineMark) -> bool {
        Supply::knows(self, file, mark)
    }

    fn when_known(&self, file: FileKey, mark: &OnlineMark, is_wanted: IsWanted, then: WhenKnown) {
        Supply::when_known(self, file, mark, is_wanted, then);
    }

    fn cutting(&self, file: FileKey, mark: &OnlineMark) -> Result<(), NoContent> {
        Supply::cutting(self, file, mark)
    }

    fn was_cut(&self, file: FileKey, is_done: bool) {
        Supply::was_cut(self, file, is_done);
    }

    fn fetch(&self, needed: Needed, sink: Box<dyn Sink>) {
        Supply::fetch(self, needed, sink);
    }

    fn state(&self, path: &Path) -> Option<Standing> {
        Supply::state(self, path)
    }
}

/// A download that is under way.
#[derive(Debug, Clone)]
pub struct Fetching {
    /// The item's id on the drive.
    pub item: String,
    /// Where it is in the folder.
    pub path: PathBuf,
    /// Its whole size.
    pub size: u64,
    /// How much of it is here.
    pub written: u64,
    /// Since when.
    pub since: Instant,
}

/// Told now and then how much of how much is here.
pub(crate) type Progress = Box<dyn Fn(u64, u64) + Send + Sync>;

struct Waiter {
    then: WhenFetched,
    progress: Option<Progress>,
}

/// Why a fetch was stopped, and what is called when it is.
#[derive(Default)]
struct Stop {
    why: Option<NoContent>,
    calls: Vec<Box<dyn FnOnce() + Send>>,
}

/// One fetch.
struct Fill {
    item: String,
    path: PathBuf,
    size: u64,
    written: AtomicU64,
    since: Instant,
    /// When the last piece came; `None` before its turn.
    heard: Mutex<Option<Instant>>,
    told: Mutex<Instant>,
    is_stopped: AtomicBool,
    stop: Mutex<Stop>,
    waiters: Mutex<HashMap<u64, Waiter>>,
}

impl Fill {
    fn stop(&self, why: NoContent) {
        let calls = {
            let mut stop = held(&self.stop);
            stop.why.get_or_insert(why);
            self.is_stopped.store(true, Ordering::SeqCst);
            std::mem::take(&mut stop.calls)
        };
        for call in calls {
            call();
        }
    }

    fn heard(&self) {
        *held(&self.heard) = Some(Instant::now());
    }
}

/// What a file is in use for.
enum Use {
    /// Its content is being copied for the system, this many times at once.
    Read(usize),
    /// A program's edit takes its place.
    Edited,
    /// The engine has it.
    Held,
    Filled(Arc<Fill>),
}

/// One who waits for a fetch, and can stop waiting.
#[derive(Clone)]
pub(crate) struct Waiting {
    fill: Arc<Fill>,
    number: u64,
}

impl Waiting {
    /// It is wanted no more. The last one ends the fetch.
    pub(crate) fn leave(&self) {
        let is_last = {
            let mut waiters = held(&self.fill.waiters);
            waiters.remove(&self.number).is_some() && waiters.is_empty()
        };
        if is_last {
            self.fill.stop(NoContent::Stopped);
        }
    }
}

type GiveUp = Box<dyn Fn(&Path) -> Result<(), NotDone> + Send + Sync>;

/// The files of one sync folder, and a folder beside it for what is not yet, or no more, one of them.
pub struct Storage {
    root: PathBuf,
    incoming: PathBuf,
    aside: OwnedFd,
    contents: Arc<dyn Contents>,
    gate: Mutex<HashMap<u64, Use>>,
    freed: Condvar,
    /// Those who wait for a fetch, each by its number.
    waiters: AtomicU64,
    /// No fetch begins any more.
    is_over: AtomicBool,
    /// Has the system give up its copy of a file.
    give_up: OnceLock<GiveUp>,
}

impl std::fmt::Debug for Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Storage").finish_non_exhaustive()
    }
}

pub(crate) fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing in here is left half changed by a panic.
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A file in use, until this is dropped.
pub(crate) struct InUse {
    storage: Arc<Storage>,
    inode: u64,
}

impl Drop for InUse {
    fn drop(&mut self) {
        self.storage.release(self.inode);
    }
}

impl Storage {
    /// The files in `root`. `incoming` is a folder of this alone on the same disk; it is made, and emptied. A content that
    /// came in an earlier run was never told to be done, and comes again: it is deleted. What was taken out of
    /// `root` goes to the trash by `to_trash`: only the end of the run knows whether it was looked at to the end.
    ///
    /// # Errors
    ///
    /// What the system says; `CrossesDevices` when the two are on different disks.
    pub fn open(
        root: &Path,
        incoming: &Path,
        contents: Arc<dyn Contents>,
        to_trash: ToTrash<'_>,
    ) -> io::Result<Arc<Self>> {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(incoming)?;
        let (there, here) = (
            std::fs::metadata(root)?,
            std::fs::symlink_metadata(incoming)?,
        );
        if !here.is_dir() || there.dev() != here.dev() {
            return Err(io::ErrorKind::CrossesDevices.into());
        }
        for entry in std::fs::read_dir(incoming)? {
            let entry = entry?;
            let name = entry.file_name();
            let is_known = name.to_string_lossy().starts_with(CAME);
            let cleared = if is_known {
                files::delete(&entry.path())
            } else {
                throw_away(&entry.path(), to_trash)
            };
            if let Err(error) = cleared {
                // Only its space is lost. It is tried again at the next start.
                tracing::warn!(%error, "something that lies beside the files stays there");
            }
        }
        Ok(Arc::new(Self {
            root: root.to_owned(),
            aside: files::folder(incoming, &RelPath::root())?,
            incoming: incoming.to_owned(),
            contents,
            gate: Mutex::default(),
            freed: Condvar::new(),
            waiters: AtomicU64::new(0),
            is_over: AtomicBool::new(false),
            give_up: OnceLock::new(),
        }))
    }

    pub(crate) fn before_freeing(&self, give_up: GiveUp) {
        // There is one view of each storage.
        let _ = self.give_up.set(give_up);
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn contents(&self) -> &dyn Contents {
        &*self.contents
    }

    /// The folder beside the files, open.
    pub(crate) fn aside(&self) -> &OwnedFd {
        &self.aside
    }

    /// The same by its path.
    pub(crate) fn aside_path(&self) -> &Path {
        &self.incoming
    }

    /// A name in that folder for a content that comes.
    pub(crate) fn name_for_new() -> String {
        format!("{CAME}{}", unique())
    }

    /// A name in that folder for something that is taken out of the files as `name`, by which its user knows it
    /// again should it end in the trash.
    pub(crate) fn name_for_old(name: &str) -> String {
        let before = format!("{WENT}{} ", unique());
        let room = 255 - before.len();
        let end = (0..=name.len().min(room))
            .rev()
            .find(|at| name.is_char_boundary(*at));
        format!("{before}{}", &name[..end.unwrap_or(0)])
    }

    /// Deletes what was moved there.
    pub(crate) fn forget(&self, name: &str) -> io::Result<()> {
        files::delete(&self.incoming.join(name))
    }

    /// Ends every fetch, lets none begin any more, and waits at most `limit` until nobody writes into a file here.
    /// `false` when somebody still does: until then nothing else may write into these files.
    pub fn end(&self, limit: Duration) -> bool {
        self.is_over.store(true, Ordering::SeqCst);
        let until = Instant::now() + limit;
        loop {
            self.stop_fetches();
            let gate = held(&self.gate);
            if !gate.values().any(|what| matches!(what, Use::Filled(_))) {
                return true;
            }
            // Woken by each that ends. One that began before the flag was seen is stopped in the next round.
            let round = (Instant::now() + Duration::from_millis(200)).min(until);
            if self.wait(gate, round).is_none() && Instant::now() >= until {
                return false;
            }
        }
    }

    fn release(&self, inode: u64) {
        let mut gate = held(&self.gate);
        match gate.get_mut(&inode) {
            Some(Use::Read(readers)) if *readers > 1 => *readers -= 1,
            _ => drop(gate.remove(&inode)),
        }
        drop(gate);
        self.freed.notify_all();
    }

    /// The file `inode`, to read what is in it now. The engine keeps away from its bytes until this is dropped.
    pub(crate) fn reading(self: &Arc<Self>, inode: u64) -> Option<InUse> {
        let until = Instant::now() + PATIENCE;
        let mut gate = held(&self.gate);
        loop {
            match gate.get_mut(&inode) {
                None => {
                    gate.insert(inode, Use::Read(1));
                    break;
                }
                Some(Use::Read(readers)) => {
                    *readers += 1;
                    break;
                }
                Some(_) => gate = self.wait(gate, until)?,
            }
        }
        Some(self.in_use(inode))
    }

    /// The file `inode`, to put something in its place or take it away. A fetch of it ends.
    pub(crate) fn editing(self: &Arc<Self>, inode: u64) -> Option<InUse> {
        let until = Instant::now() + PATIENCE;
        let mut gate = held(&self.gate);
        loop {
            match gate.get(&inode) {
                None => break,
                Some(Use::Filled(fill)) => {
                    let fill = Arc::clone(fill);
                    drop(gate);
                    fill.stop(NoContent::Changed);
                    gate = held(&self.gate);
                    if gate.contains_key(&inode) {
                        gate = self.wait(gate, until)?;
                    }
                }
                Some(_) => gate = self.wait(gate, until)?,
            }
        }
        gate.insert(inode, Use::Edited);
        Some(self.in_use(inode))
    }

    fn in_use(self: &Arc<Self>, inode: u64) -> InUse {
        InUse {
            storage: Arc::clone(self),
            inode,
        }
    }

    fn wait<'a>(
        &self,
        gate: MutexGuard<'a, HashMap<u64, Use>>,
        until: Instant,
    ) -> Option<MutexGuard<'a, HashMap<u64, Use>>> {
        let left = until.checked_duration_since(Instant::now())?;
        let waited = self.freed.wait_timeout(gate, left);
        Some(waited.unwrap_or_else(PoisonError::into_inner).0)
    }

    /// Fetches the content of the file `path`, unless it is here. `then` is called once, at the latest when the fetch
    /// is over. What is returned can stop waiting, if there is something to wait for.
    pub(crate) fn bring(
        self: &Arc<Self>,
        path: &RelPath,
        progress: Option<Progress>,
        then: WhenFetched,
    ) -> Option<Waiting> {
        let (target, shows, key) = match self.to_fill(path) {
            Ok(Some(needed)) => needed,
            Ok(None) => {
                then(Ok(()));
                return None;
            }
            Err(why) => {
                then(Err(why));
                return None;
            }
        };
        let number = self.waiters.fetch_add(1, Ordering::Relaxed);
        let waiter = Waiter { then, progress };
        let fill = {
            let mut gate = held(&self.gate);
            // Looked at with the gate held: `end` finds every fetch that got past this.
            if self.is_over.load(Ordering::SeqCst) {
                drop(gate);
                (waiter.then)(Err(NoContent::Stopped));
                return None;
            }
            match gate.get(&key.inode) {
                Some(Use::Filled(fill)) => {
                    let fill = Arc::clone(fill);
                    held(&fill.waiters).insert(number, waiter);
                    return Some(Waiting { fill, number });
                }
                Some(_) => {
                    // The engine or an edit is just at it: what it is after that is seen by who asks again.
                    drop(gate);
                    (waiter.then)(Err(NoContent::Changed));
                    return None;
                }
                None => {}
            }
            let fill = Arc::new(Fill {
                item: shows.mark.id.as_str().to_owned(),
                path: path.as_path().to_owned(),
                size: shows.size,
                written: AtomicU64::new(0),
                since: Instant::now(),
                heard: Mutex::default(),
                told: Mutex::new(Instant::now()),
                is_stopped: AtomicBool::new(false),
                stop: Mutex::default(),
                waiters: Mutex::new(HashMap::from([(number, waiter)])),
            });
            gate.insert(key.inode, Use::Filled(Arc::clone(&fill)));
            fill
        };
        let sink = Filling {
            storage: Arc::clone(self),
            fill: Arc::clone(&fill),
            file: target,
            inode: key.inode,
            shows: shows.clone(),
            at: 0,
            is_begun: false,
            is_over: false,
        };
        let is_wanted = {
            let fill = Arc::clone(&fill);
            Box::new(move || !fill.is_stopped.load(Ordering::SeqCst))
        };
        let mark = shows.mark.clone();
        // A mark from elsewhere means nothing (§7, rule 17), and the file's bytes stay.
        let then = Box::new(move |is_known| sink.begin(is_known, key));
        self.contents.when_known(key, &mark, is_wanted, then);
        Some(Waiting { fill, number })
    }

    /// What has to come for `path`; `None` when it is here.
    fn to_fill(&self, path: &RelPath) -> Result<Option<(File, Shows, FileKey)>, NoContent> {
        let failed = |error: io::Error| {
            tracing::warn!(%error, "a file whose content is wanted cannot be opened");
            no_content(&error)
        };
        let file = files::open(&self.root, path, false).map_err(failed)?;
        match mark::read(&file).map_err(failed)? {
            Marked::No => return Ok(None),
            Marked::Damaged => return Err(NoContent::Failed),
            Marked::OnlineOnly(_) => {}
        }
        let file = files::open_to_write(&self.root, path).map_err(failed)?;
        let key = Seen::of_file(&file).map_err(failed)?.key;
        match mark::read(&file).map_err(failed)? {
            Marked::No => Ok(None),
            Marked::Damaged => Err(NoContent::Failed),
            Marked::OnlineOnly(shows) => Ok(Some((file, shows, key))),
        }
    }

    /// Tells everybody who waits for a fetch that it is still under way. macOS and its extension take one that says
    /// nothing for lost, and a fetch can wait long for its turn.
    pub fn say_it_goes_on(&self) {
        for fill in self.fills() {
            let written = fill.written.load(Ordering::Relaxed);
            for waiter in held(&fill.waiters).values() {
                if let Some(progress) = &waiter.progress {
                    progress(written, fill.size);
                }
            }
        }
    }

    fn fills(&self) -> Vec<Arc<Fill>> {
        let gate = held(&self.gate);
        let fills = gate.values().filter_map(|what| match what {
            Use::Filled(fill) => Some(Arc::clone(fill)),
            _ => None,
        });
        fills.collect()
    }

    /// What is being downloaded.
    #[must_use]
    pub fn fetches(&self) -> Vec<Fetching> {
        let fetching = |fill: Arc<Fill>| Fetching {
            item: fill.item.clone(),
            path: fill.path.clone(),
            size: fill.size,
            written: fill.written.load(Ordering::Relaxed),
            since: fill.since,
        };
        self.fills().into_iter().map(fetching).collect()
    }

    /// Ends the downloads that are under way. New ones may begin.
    pub fn stop_fetches(&self) {
        for fill in self.fills() {
            fill.stop(NoContent::Stopped);
        }
    }

    /// Ends the downloads of which nothing came for `limit`. To be called every few seconds.
    pub fn stop_silent(&self, limit: Duration) {
        for fill in self.fills() {
            let is_silent = held(&fill.heard).is_some_and(|heard| heard.elapsed() >= limit);
            if is_silent {
                fill.stop(NoContent::Offline);
            }
        }
    }

    /// The file `path`, for the engine. It waits for nobody.
    pub(crate) fn hold_file(
        &self,
        path: &RelPath,
        purpose: HeldFor,
    ) -> Result<HeldHere<'_>, NotHeld> {
        let seen = files::look(&self.root, path).map_err(|error| on_disk("hold a file", error))?;
        let Some(seen) = seen.filter(|seen| seen.kind == Kind::File) else {
            return Err(NotHeld::NotThere);
        };
        let inode = seen.key.inode;
        {
            let mut gate = held(&self.gate);
            match gate.get(&inode) {
                None => drop(gate.insert(inode, Use::Held)),
                Some(Use::Filled(fill)) if purpose != HeldFor::Freeing => {
                    // It ends in a moment, and the engine comes again.
                    let fill = Arc::clone(fill);
                    drop(gate);
                    fill.stop(NoContent::Changed);
                    return Err(NotHeld::InUse);
                }
                Some(_) => return Err(NotHeld::InUse),
            }
        }
        self.held(path, inode)
    }

    fn held(&self, path: &RelPath, inode: u64) -> Result<HeldHere<'_>, NotHeld> {
        // From here on it is let go when this is dropped.
        let gate = Gate {
            storage: self,
            inode,
        };
        let what = "hold a file";
        let file = files::open_to_write(&self.root, path).map_err(|error| on_disk(what, error))?;
        let first = Seen::of_file(&file).map_err(|error| on_disk(what, error))?;
        if first.key.inode != inode {
            return Err(NotHeld::NotThere);
        }
        Ok(HeldHere {
            file,
            first,
            path: path.clone(),
            gate,
        })
    }
}

/// Has something that was taken out of the files, in the last moment of an earlier run, go to the trash under its own name.
fn throw_away(path: &Path, to_trash: ToTrash<'_>) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let own = name
        .strip_prefix(WENT)
        .and_then(|name| name.split_once(' '));
    let own = own.map(|(_, own)| own).filter(|own| !own.is_empty());
    if let Some(own) = own {
        let (above, new) = (path.parent(), path.with_file_name(own));
        if let Some(above) = above {
            let folder = files::folder(above, &RelPath::root())?;
            let old = path.file_name().unwrap_or_default();
            if files::rename_new(files::At(&folder, old), files::At(&folder, own.as_ref())).is_ok()
            {
                return to_trash(&new);
            }
        }
    }
    to_trash(path)
}

/// Where the content of one file goes: into the marked file itself, as on Linux. The mark is what commits it.
struct Filling {
    storage: Arc<Storage>,
    fill: Arc<Fill>,
    file: File,
    inode: u64,
    shows: Shows,
    at: u64,
    /// The file is known, and what is in it is this fetch's.
    is_begun: bool,
    is_over: bool,
}

impl Filling {
    /// Asks for the content, now that it was said whether the database knows the file.
    fn begin(mut self, is_known: bool, key: FileKey) {
        if let Err(why) = self.may_go_on() {
            return Box::new(self).fail(why);
        }
        // Nobody else is at it: is it still what was seen, and what does an earlier fetch leave in it?
        let is_same =
            matches!(mark::read(&self.file), Ok(Marked::OnlineOnly(now)) if now == self.shows);
        if !is_known || !is_same || self.file.set_len(0).is_err() {
            return Box::new(self).fail(NoContent::Changed);
        }
        self.is_begun = true;
        let shows = self.shows.clone();
        let contents = Arc::clone(&self.storage.contents);
        contents.fetch(Needed { file: key, shows }, Box::new(self));
    }

    fn may_go_on(&self) -> Result<(), NoContent> {
        if self.is_stopped() {
            Err(held(&self.fill.stop).why.unwrap_or(NoContent::Stopped))
        } else {
            Ok(())
        }
    }

    fn finish(&self) -> Result<(), NoContent> {
        self.may_go_on()?;
        if self.at != self.shows.size {
            return Err(NoContent::NotTheFile);
        }
        let done = files::date(&self.file, self.shows.modified)
            .and_then(|()| self.file.sync_all())
            .and_then(|()| mark::complete(&self.file, &self.shows));
        match done {
            Ok(true) => Ok(()),
            Ok(false) => Err(NoContent::Changed),
            Err(error) => {
                tracing::warn!(%error, "a file that was downloaded cannot be finished");
                Err(no_content(&error))
            }
        }
    }

    fn end(&mut self, came: Result<(), NoContent>) {
        if std::mem::replace(&mut self.is_over, true) {
            return;
        }
        if came.is_err() && self.is_begun {
            // Only from a file that is still marked: anything else is the user's.
            let is_marked = matches!(mark::read(&self.file), Ok(Marked::OnlineOnly(_)));
            if is_marked && let Err(error) = mark::clear(&self.file, &self.shows) {
                // Only space: a marked file has no content, and the next fetch begins with nothing.
                tracing::warn!(%error, "what came of a file cannot be taken away");
            }
        }
        self.storage.release(self.inode);
        // Whoever comes now finds no fetch, so nobody is added any more.
        for waiter in std::mem::take(&mut *held(&self.fill.waiters)).into_values() {
            (waiter.then)(came);
        }
    }
}

impl Sink for Filling {
    fn started(&self) {
        self.fill.heard();
    }

    fn write(&mut self, piece: &[u8]) -> Result<(), NoContent> {
        self.may_go_on()?;
        self.fill.heard();
        let end = self.at + piece.len() as u64;
        if end > self.shows.size {
            return Err(NoContent::NotTheFile);
        }
        if let Err(error) = self.file.write_all_at(piece, self.at) {
            tracing::warn!(%error, "a file cannot be written while it is downloaded");
            return Err(no_content(&error));
        }
        self.at = end;
        self.fill.written.store(end, Ordering::Relaxed);
        // The system ends what makes no progress; to tell it of every piece would be too much.
        let mut told = held(&self.fill.told);
        if told.elapsed() >= Duration::from_millis(500) {
            *told = Instant::now();
            for waiter in held(&self.fill.waiters).values() {
                if let Some(progress) = &waiter.progress {
                    progress(end, self.shows.size);
                }
            }
        }
        Ok(())
    }

    fn restart(&mut self) -> Result<(), NoContent> {
        self.may_go_on()?;
        self.file.set_len(0).map_err(|error| no_content(&error))?;
        self.at = 0;
        self.fill.written.store(0, Ordering::Relaxed);
        Ok(())
    }

    fn is_stopped(&self) -> bool {
        self.fill.is_stopped.load(Ordering::SeqCst)
    }

    fn on_stop(&self, call: Box<dyn FnOnce() + Send>) {
        let mut stop = held(&self.fill.stop);
        if stop.why.is_none() {
            stop.calls.push(call);
        } else {
            drop(stop);
            call();
        }
    }

    fn done(mut self: Box<Self>) -> Result<(), NoContent> {
        let done = self.finish();
        self.end(done);
        done
    }

    fn fail(mut self: Box<Self>, why: NoContent) {
        let why = held(&self.fill.stop).why.unwrap_or(why);
        self.end(Err(why));
    }
}

impl Drop for Filling {
    fn drop(&mut self) {
        self.end(Err(NoContent::Failed));
    }
}

/// [`Storage`] as the engine takes it.
#[derive(Debug, Clone)]
pub struct Held(pub Arc<Storage>);

impl Placeholders for Held {
    fn mark(&self, _: &SyncRoot, path: &RelPath, state: &FileState) -> Result<Marking, DiskError> {
        let what = "look at a file's mark";
        let file = match files::open(&self.0.root, path, false) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                return Ok(Marking::Unknown);
            }
            Err(error) => return Err(on_disk(what, error)),
        };
        let now = Seen::of_file(&file).map_err(|error| on_disk(what, error))?;
        let is_the_file = now.key == state.identity.into()
            && now.size == state.size
            && now.changed == state.ctime;
        if !is_the_file {
            return Err(DiskError::NotFound);
        }
        Ok(match mark::read(&file) {
            Ok(marked) => marking(marked),
            Err(error) => {
                tracing::warn!(%error, "whether a file is online only cannot be read");
                Marking::Unknown
            }
        })
    }

    fn create(
        &self,
        root: &SyncRoot,
        (folder, name): (&RelPath, &Name),
        temp: TempName,
        shows: &Shows,
    ) -> Result<(), DiskError> {
        let temp = root.create_temp(folder, temp, None)?;
        temp.mark(|file| mark::make(file, shows))?;
        let ready = temp.finish(0, SizeOnly, Some(shows.modified))?;
        root.place(&ready, name).map(drop)
    }

    fn hold<'a>(
        &'a self,
        _: &'a SyncRoot,
        path: &RelPath,
        purpose: HeldFor,
    ) -> Result<Box<dyn HeldFile + 'a>, NotHeld> {
        Ok(Box::new(self.0.hold_file(path, purpose)?))
    }

    fn fetch(&self, _: &SyncRoot, path: &RelPath, then: WhenFetched) {
        // The engine stops it by the item.
        let _ = self.0.bring(path, None, then);
    }

    fn stop_item(&self, id: &str) {
        for fill in self.0.fills() {
            if fill.item == id {
                fill.stop(NoContent::Stopped);
            }
        }
    }
}

struct Gate<'a> {
    storage: &'a Storage,
    inode: u64,
}

impl Drop for Gate<'_> {
    fn drop(&mut self) {
        self.storage.release(self.inode);
    }
}

/// A file only the engine is at.
pub(crate) struct HeldHere<'a> {
    file: File,
    /// What it was right after it was held.
    first: Seen,
    path: RelPath,
    gate: Gate<'a>,
}

impl HeldHere<'_> {
    fn seen(&self) -> Result<Seen, DiskError> {
        Seen::of_file(&self.file).map_err(|error| on_disk("look at a held file", error))
    }

    fn marked(&self) -> Result<Marked, DiskError> {
        mark::read(&self.file).map_err(|error| on_disk("read a held file's mark", error))
    }

    fn expect(&self, old: &OnlineMark) -> Result<(), NotDone> {
        match self.marked()? {
            Marked::OnlineOnly(now) if now.mark == *old => Ok(()),
            _ => Err(NotDone::Changed),
        }
    }
}

impl HeldFile for HeldHere<'_> {
    fn is_as(&self, state: &FileState) -> Result<bool, DiskError> {
        let now = self.seen()?;
        // To hold a file its user made read-only it is opened up for a moment, which moves this time.
        let is_read_only = state.mode & 0o600 != 0o600;
        let is_untouched = state.ctime == self.first.changed || is_read_only;
        Ok(is_same(&now, state) && now.changed == self.first.changed && is_untouched)
    }

    fn marking(&self) -> Result<Marking, DiskError> {
        self.marked().map(marking)
    }

    fn is_empty(&self) -> Result<bool, DiskError> {
        Ok(self.seen()?.size == 0)
    }

    fn read_at(&self, buffer: &mut [u8], at: u64) -> Result<usize, DiskError> {
        let read = self.file.read_at(buffer, at);
        read.map_err(|error| on_disk("read a held file", error))
    }

    fn stand_for(&self, old: Option<&OnlineMark>, shows: &Shows) -> Result<(), NotDone> {
        let marked = if let Some(old) = old {
            self.expect(old)?;
            self.file
                .set_len(0)
                .and_then(|()| mark::make(&self.file, shows))
        } else {
            if self.marked()? != Marked::No || self.seen()?.size != 0 {
                return Err(NotDone::Changed);
            }
            mark::make(&self.file, shows)
        };
        marked.map_err(|error| on_disk("mark a held file anew", error).into())
    }

    fn free(&self, state: &FileState, shows: &Shows) -> Result<(), NotDone> {
        if !is_same(&self.first, state) {
            return Err(NotDone::Changed);
        }
        if self.first.links > 1 {
            return Err(NotDone::SeveralNames);
        }
        // The system's copy goes first. It keeps one that has an edit we have not been told of, or that is open.
        if let Some(give_up) = self.gate.storage.give_up.get() {
            give_up(self.path.as_path())?;
        }
        if self.seen()? != self.first || self.marked()? != Marked::No {
            return Err(NotDone::Changed);
        }
        // The mark is on the disk before the bytes go: an empty file without one would be the user's.
        let freed = mark::write(&self.file, shows)
            .and_then(|()| self.file.sync_all())
            .and_then(|()| mark::clear(&self.file, shows))
            .and_then(|()| self.file.sync_all());
        freed.map_err(|error| on_disk("give the space of a file back", error).into())
    }

    fn remove(&self, old: &OnlineMark) -> Result<(), NotDone> {
        self.expect(old)?;
        let what = |error| on_disk("remove an online-only file", error);
        let root = &self.gate.storage.root;
        let is_there = files::look(root, &self.path).map_err(what)?;
        let Some((above, name)) = self.path.split() else {
            return Err(NotDone::Changed);
        };
        if is_there.is_none_or(|now| now.key != self.first.key) {
            return Err(NotDone::Changed);
        }
        let above = files::folder(root, &above).map_err(what)?;
        rustix::fs::unlinkat(&above, name.as_os_str(), AtFlags::empty())
            .map_err(|errno| what(errno.into()))?;
        files::sync(&above).map_err(|error| what(error).into())
    }
}

fn is_same(now: &Seen, state: &FileState) -> bool {
    now.key == state.identity.into() && now.size == state.size && now.modified == state.mtime
}

fn marking(marked: Marked) -> Marking {
    match marked {
        Marked::No => Marking::No,
        Marked::OnlineOnly(shows) => Marking::OnlineOnly(shows.mark),
        Marked::Damaged => Marking::Unknown,
    }
}

fn no_content(error: &io::Error) -> NoContent {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => NoContent::NoRoom,
        io::ErrorKind::NotFound => NoContent::Changed,
        _ => NoContent::Disk,
    }
}

/// What the system said while doing `what`, as the engine tells a full disk from a forbidden file.
fn on_disk(what: &'static str, source: io::Error) -> DiskError {
    match source.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => DiskError::NoSpace,
        io::ErrorKind::PermissionDenied => DiskError::Denied { what },
        io::ErrorKind::ReadOnlyFilesystem => DiskError::ReadOnly,
        io::ErrorKind::NotFound => DiskError::NotFound,
        _ => DiskError::Io { what, source },
    }
}
