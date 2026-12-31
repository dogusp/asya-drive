//! Files on demand on a plain folder: everything [`Placeholders`] asks for, with the marks in a table in place of
//! the system's, and what programs do with such files. An online-only file is an empty one here, and between any two
//! things that are done with it is a step at which a test can end the program.
//!
//! There are two kinds. The first is as on Linux. The second ([`Plain::like_explorer`]) is as on Windows, as far as its
//! documentation says: an online-only file shows the size of its content and holds nothing, it is made in one step,
//! its content is kept beside it until all of it is there, what is in it decides whether it is online only and not its
//! mark, and a file manager shows pins ([`Pin`]) on what it was told of, and lets the user set them.
//!
//! It also looks at what the engine does: a content that is taken off the disk has to be one the drive has, or had
//! ([`Plain::problem`]).

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread::{self, ThreadId},
    time::{Duration, SystemTime},
};

use asya_drive_local::{
    Error as DiskError, FileState, Identity, Item, Name, RelPath, SyncRoot, TempName, Timestamp,
};

use super::{Fake, below, number_of};
use crate::{
    FilesOnDemand, by_system,
    supply::{FileKey, Needed, Supply},
    system::{
        Extras, HeldFile, HeldFor, Marking, NewOnline, NoContent, NotDone, NotHeld, OnlineMark,
        Pin, Placeholders, RemoteId, Shows, Sink, Version, WhenFetched,
    },
};

/// What a file that has no mark so far has by now.
pub(super) type Later = Box<dyn Fn(Identity) -> Option<OnlineMark> + Send>;

/// How long a program of a test waits for a content.
const PATIENCE: Duration = Duration::from_secs(20);

/// A file with a mark.
#[derive(Debug, Clone)]
pub(super) struct Marked {
    pub(super) file: FileKey,
    pub(super) shows: Shows,
    /// The number of the content it stands for.
    pub(super) number: Option<usize>,
}

/// A fetch under way.
#[derive(Default)]
struct UnderWay {
    is_stopped: AtomicBool,
    calls: Mutex<Vec<Box<dyn FnOnce() + Send>>>,
    /// Told when it ends.
    waiting: Mutex<Vec<WhenFetched>>,
    item: String,
    /// The thread that is at a step of it. What a test does at that step it does there: a program of its own would wait, and
    /// here it would wait for itself.
    at_step: Mutex<Option<ThreadId>>,
}

impl UnderWay {
    fn stop(&self) {
        self.is_stopped.store(true, Ordering::SeqCst);
        for call in std::mem::take(&mut *lock(&self.calls)) {
            call();
        }
    }
}

#[derive(Default)]
struct Files {
    /// By the number of the file on its disk.
    marks: Mutex<HashMap<u64, Marked>>,
    /// Of files whose mark was lost, the content they stood for: until they are marked again or have one.
    bare: Mutex<HashMap<u64, usize>>,
    /// The contents that nothing here stands for any more, by the engine's doing: the drive has or had them.
    taken: Mutex<BTreeSet<usize>>,
    fetching: Mutex<HashMap<u64, Arc<UnderWay>>>,
    /// It is of the second kind.
    is_like_explorer: bool,
    /// Marked files that show a size and hold not one byte of it.
    hollow: Mutex<HashSet<u64>>,
    /// Marked files that were being made to stand for something when the program ended: no program can open one.
    unsettled: Mutex<HashSet<u64>>,
    /// The files and folders the file manager was told of, each with its time and size of then: a file that has others
    /// by now is not as on the drive any more.
    told: Mutex<HashMap<u64, Stamp>>,
    /// The pins that are none of [`Pin::None`].
    pins: Mutex<HashMap<u64, Pin>>,
}

/// A file as the file manager was told of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    /// When it was made: its number comes again once it is gone.
    born: SystemTime,
    modified: SystemTime,
    size: u64,
}

impl Stamp {
    fn of(about: &fs::Metadata) -> io::Result<Self> {
        Ok(Self {
            born: about.created().unwrap_or(SystemTime::UNIX_EPOCH),
            modified: about.modified()?,
            size: about.len(),
        })
    }
}

impl Files {
    /// The open file `inode` shows what `shows` says, and holds nothing.
    fn hollow_out(&self, file: &File, inode: u64, shows: &Shows) -> io::Result<()> {
        file.set_len(0)?;
        file.set_len(shows.size)?;
        set_modified(file, time_of(shows.modified))?;
        lock(&self.hollow).insert(inode);
        lock(&self.unsettled).remove(&inode);
        self.tell(file, inode)
    }

    /// The open file `inode` shows what `shows` says, and has zeros in it where it grew.
    fn grow(&self, file: &File, inode: u64, shows: &Shows) -> io::Result<()> {
        file.set_len(shows.size)?;
        set_modified(file, time_of(shows.modified))?;
        lock(&self.hollow).remove(&inode);
        lock(&self.unsettled).insert(inode);
        self.tell(file, inode)
    }

    /// Of the open file `inode`, which shows what `shows` says, the second half goes.
    fn drop_a_half(&self, file: &File, inode: u64, shows: &Shows) -> io::Result<()> {
        file.set_len(shows.size / 2)?;
        file.set_len(shows.size)?;
        set_modified(file, time_of(shows.modified))?;
        self.tell(file, inode)
    }

    /// The file manager takes the open file as it is now for as on the drive.
    fn tell(&self, file: &File, inode: u64) -> io::Result<()> {
        let stamp = Stamp::of(&file.metadata()?)?;
        lock(&self.told).insert(inode, stamp);
        Ok(())
    }

    /// What the file manager was told of the file or folder `inode`, which is as `about` says now. Of one that had the
    /// number before nothing stays.
    fn told_of(&self, inode: u64, about: &fs::Metadata) -> Option<Stamp> {
        let told = lock(&self.told).get(&inode).copied();
        let born = Stamp::of(about).ok()?.born;
        let told = told.filter(|told| told.born == born);
        if told.is_none() {
            self.forget(inode);
        }
        told
    }

    fn forget(&self, inode: u64) {
        lock(&self.told).remove(&inode);
        lock(&self.hollow).remove(&inode);
        lock(&self.unsettled).remove(&inode);
        lock(&self.pins).remove(&inode);
    }

    fn pin(&self, inode: u64) -> Pin {
        lock(&self.pins).get(&inode).copied().unwrap_or_default()
    }

    fn set_pin(&self, inode: u64, pin: Pin) {
        let mut pins = lock(&self.pins);
        if pin == Pin::None {
            pins.remove(&inode);
        } else {
            pins.insert(inode, pin);
        }
    }
}

pub(super) struct Plain {
    files: Arc<Files>,
    fake: Fake,
    /// Everything of this computer is in here.
    dir: PathBuf,
    supply: Mutex<Arc<Supply>>,
    problem: Mutex<Option<String>>,
    held: Mutex<HashSet<u64>>,
    /// The disk has no room for a content.
    pub(super) is_full: Arc<AtomicBool>,
    /// The mark of these is damaged.
    pub(super) damaged: Mutex<HashSet<u64>>,
    /// These are in use, so that nobody can look at their mark.
    pub(super) busy: Mutex<HashSet<u64>>,
    /// A program has these open.
    pub(super) open: Mutex<HashSet<u64>>,
    /// Says of a file from when on it has which mark, in the middle of a cycle.
    pub(super) later: Mutex<Option<Later>>,
    /// Looking at a mark ends with this.
    pub(super) fails: Mutex<Option<fn() -> DiskError>>,
    /// A program writes to these whenever somebody is about to look at their mark.
    pub(super) written: Mutex<HashSet<u64>>,
    /// How often somebody began to read a held file.
    pub(super) reads: AtomicUsize,
    /// Called once an online-only file was removed, of which the disk then says that it failed.
    pub(super) removed: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The file manager refuses to show pins.
    pub(super) shows_none: AtomicBool,
    /// How often the file manager was told to show one.
    pub(super) shown: AtomicUsize,
    /// Once it was said so many times that the folder is shown, another program has the system forget it, which takes the
    /// online-only files away.
    pub(super) lost_after: Mutex<Option<usize>>,
    is_lost: AtomicBool,
    /// How long nobody may have written to a file before it is freed.
    pub(super) quiet: Mutex<Duration>,
}

impl std::fmt::Debug for Plain {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plain")
            .field("marks", &lock(&self.files.marks))
            .finish_non_exhaustive()
    }
}

fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    // A test's crash is a panic, and nothing is locked over a step.
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A step of the system's own work.
fn at(what: &'static str) -> Result<(), DiskError> {
    crate::step(what).map_err(|error| failed(what, io::Error::other(error)))
}

fn failed(what: &'static str, source: io::Error) -> DiskError {
    DiskError::Io { what, source }
}

fn time_of(time: Timestamp) -> SystemTime {
    let seconds = u64::try_from(time.sec()).unwrap();
    SystemTime::UNIX_EPOCH + Duration::new(seconds, time.nsec())
}

/// Sets when the open `file` was changed, and nothing else: with an earlier time alone macOS moves the time it was made at
/// back with it, by which a file is known.
pub(super) fn set_modified(file: &File, modified: SystemTime) -> io::Result<()> {
    let times = fs::FileTimes::new().set_modified(modified);
    #[cfg(target_os = "macos")]
    let times = std::os::macos::fs::FileTimesExt::set_created(times, file.metadata()?.created()?);
    file.set_times(times)
}

fn supply_of_a_test() -> Arc<Supply> {
    let supply = Supply::new();
    supply.one_by_one.store(true, Ordering::Relaxed);
    supply
}

/// A program writes what is in the file `path` already, a moment later.
fn write_to(path: &Path) -> io::Result<()> {
    let file = OpenOptions::new().write(true).open(path)?;
    let then = file.metadata()?.modified()?;
    set_modified(&file, then + Duration::from_millis(10))
}

/// Moves the time of the file `path` that no program sets, as every change of its attributes does.
fn touch(path: &Path) {
    if path.symlink_metadata().is_ok_and(|about| about.is_file()) {
        let file = by_system::open_at_once(OpenOptions::new().write(true), path);
        let touched = file.and_then(|file| set_modified(&file, file.metadata()?.modified()?));
        touched.expect("a file of the test can be written to");
    }
}

/// What a file at `path` is known by; `None` when there is none.
fn number(path: &Path) -> Option<u64> {
    by_system::number(path).ok()
}

/// Whether what is at `path` is the very file `marked` was said of. A mark goes with its file, but Linux' disks give the
/// number of a deleted one to the next file or folder, whose birth is another. The other systems' disks do not, and a Mac
/// moves a file's birth when its time is set.
fn is_the_file(marked: &Marked, path: &Path) -> bool {
    let Ok(about) = path.symlink_metadata() else {
        return false;
    };
    about.is_file() && (!cfg!(target_os = "linux") || is_born(marked.file, about.created().ok()))
}

/// Whether `file` was made at `born`. On a disk that does not say, nobody can tell.
fn is_born(file: FileKey, born: Option<SystemTime>) -> bool {
    let (Some(then), Some(born)) = (file.born, born) else {
        return true;
    };
    let since = born
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    (i128::from(then.sec()), i128::from(then.nsec()))
        == (
            i128::from(since.as_secs()),
            i128::from(since.subsec_nanos()),
        )
}

impl Plain {
    pub(super) fn new(fake: Fake, dir: &Path) -> Self {
        Self {
            files: Arc::default(),
            fake,
            dir: dir.to_owned(),
            supply: Mutex::new(supply_of_a_test()),
            problem: Mutex::default(),
            held: Mutex::default(),
            is_full: Arc::default(),
            damaged: Mutex::default(),
            busy: Mutex::default(),
            open: Mutex::default(),
            later: Mutex::default(),
            fails: Mutex::default(),
            written: Mutex::default(),
            reads: AtomicUsize::default(),
            removed: Mutex::default(),
            shows_none: AtomicBool::default(),
            shown: AtomicUsize::default(),
            lost_after: Mutex::default(),
            is_lost: AtomicBool::default(),
            quiet: Mutex::default(),
        }
    }

    /// One of the second kind.
    pub(super) fn like_explorer(fake: Fake, dir: &Path) -> Self {
        Self {
            files: Arc::new(Files {
                is_like_explorer: true,
                ..Files::default()
            }),
            ..Self::new(fake, dir)
        }
    }

    pub(super) fn is_like_explorer(&self) -> bool {
        self.files.is_like_explorer
    }

    /// The folder was registered anew: the file manager knows nothing of what is in it.
    pub(super) fn is_registered_anew(&self) {
        lock(&self.files.told).clear();
        lock(&self.files.pins).clear();
    }

    /// Another program has the system forget the folder: every online-only file goes, and what the file manager knew.
    pub(super) fn is_taken_back(&self) {
        let mut paths = Vec::new();
        below(&self.dir, &mut paths);
        for path in paths {
            self.takes_with_it(&path);
        }
        self.forget_gone();
        self.is_registered_anew();
        self.is_lost.store(true, Ordering::SeqCst);
    }

    /// The system takes the file `path` away if it is online only, as it does with all of them while it forgets the folder:
    /// it may still say that it shows it.
    pub(super) fn takes_with_it(&self, path: &Path) {
        if let Some(marked) = self.at(path) {
            fs::remove_file(path).expect("a file of the test can be removed");
            lock(&self.files.taken).extend(marked.number);
            self.forget_gone();
        }
    }

    /// Whether that happened, and nobody has shown the folder again.
    pub(super) fn is_lost(&self) -> bool {
        self.is_lost.load(Ordering::SeqCst)
    }

    pub(super) fn is_shown_again(&self) {
        self.is_lost.store(false, Ordering::SeqCst);
    }

    /// The user says `pin` in the file manager of `path`, which writes it into everything in it too: what changed.
    pub(super) fn say(&self, path: &Path, pin: Pin) -> Vec<PathBuf> {
        let mut all = vec![path.to_owned()];
        below(path, &mut all);
        all.retain(|path| {
            let before = self.pin_at(path);
            let (Some(_), Some(inode)) = (before.filter(|before| *before != pin), number(path))
            else {
                return false;
            };
            self.files.set_pin(inode, pin);
            touch(path);
            true
        });
        all
    }

    /// What the file manager shows for `path`; `None` where it can show nothing.
    pub(super) fn pin_at(&self, path: &Path) -> Option<Pin> {
        let inode = number(path)?;
        let about = path.symlink_metadata().ok()?;
        self.files
            .told_of(inode, &about)
            .map(|_| self.files.pin(inode))
    }

    /// Whether the file manager takes the file `path` for as on the drive.
    pub(super) fn is_told(&self, path: &Path) -> bool {
        let Some(inode) = number(path) else {
            return false;
        };
        path.symlink_metadata().is_ok_and(|about| {
            let told = self.files.told_of(inode, &about);
            told.is_some() && Stamp::of(&about).ok() == told
        })
    }

    pub(super) fn supply(&self) -> Arc<Supply> {
        Arc::clone(&lock(&self.supply))
    }

    /// What an engine is given of it.
    pub(super) fn for_an_engine(self: &Arc<Self>) -> FilesOnDemand {
        FilesOnDemand {
            system: Arc::clone(self) as Arc<dyn Placeholders>,
            supply: self.supply(),
        }
    }

    /// The program ended: only the files and their marks are left.
    pub(super) fn begin_again(&self) {
        *lock(&self.supply) = supply_of_a_test();
        lock(&self.files.fetching).clear();
        lock(&self.held).clear();
    }

    /// What the engine did that it must never do.
    pub(super) fn problem(&self) -> Result<(), String> {
        lock(&self.problem).clone().map_or(Ok(()), Err)
    }

    /// Where the item is on the drive that the file `path` stands for.
    pub(super) fn place_there(&self, path: &Path) -> Option<PathBuf> {
        let marked = self.at(path)?;
        let id = marked.shows.mark.id.as_str();
        let cloud = self.fake.cloud();
        cloud.nodes.contains_key(id).then(|| cloud.path(id))
    }

    /// The contents that went from here, though the drive has them, or had.
    pub(super) fn taken(&self) -> BTreeSet<usize> {
        lock(&self.files.taken).clone()
    }

    /// From now on these may not go without the trash any more.
    pub(super) fn are_here_again(&self, here: &[usize]) {
        lock(&self.files.taken).retain(|number| !here.contains(number));
    }

    /// `file` has a mark from now on.
    pub(super) fn set(&self, file: Identity, shows: Shows) {
        let version = shows.mark.version.as_str();
        let cloud = self.fake.cloud();
        let number = cloud.number_of_version(shows.mark.id.as_str(), version);
        drop(cloud);
        self.stands_for(file, shows, number);
    }

    fn stands_for(&self, file: Identity, shows: Shows, number: Option<usize>) {
        let marked = Marked {
            file: file.into(),
            shows,
            number,
        };
        let before = lock(&self.files.marks).insert(file.inode, marked);
        lock(&self.files.bare).remove(&file.inode);
        let mut taken = lock(&self.files.taken);
        let before = before.and_then(|before| before.number);
        taken.extend(before.filter(|before| Some(*before) != number));
        if let Some(number) = number {
            taken.remove(&number);
        }
    }

    /// The mark of the file `path`, if it has one.
    pub(super) fn at(&self, path: &Path) -> Option<Marked> {
        let marks = lock(&self.files.marks);
        let marked = marks.get(&number(path)?)?;
        is_the_file(marked, path).then(|| marked.clone())
    }

    /// Whether the file with the inode `file` is marked as the item `id`. Once a file is deleted the disk gives its
    /// number to a new one, which is another item's.
    pub(super) fn is_marked_as(&self, file: u64, id: &str) -> bool {
        (lock(&self.files.marks).get(&file))
            .is_some_and(|marked| marked.shows.mark.id.as_str() == id)
    }

    /// The mark of the file `path` is lost, as when it was brought back by a program that knows nothing of marks.
    pub(super) fn lose(&self, path: &Path) {
        // On Windows it goes with what the file shows.
        let Some(file) = number(path).filter(|_| !self.is_like_explorer()) else {
            return;
        };
        let Some(lost) = self.at(path) else {
            return;
        };
        lock(&self.files.marks).remove(&file);
        if let Some(number) = lost.number {
            lock(&self.files.taken).insert(number);
            lock(&self.files.bare).insert(file, number);
        }
    }

    /// What the empty file `path` stood for before its mark was lost.
    pub(super) fn stood_for(&self, path: &Path) -> Option<usize> {
        let is_empty = path.symlink_metadata().is_ok_and(|about| about.len() == 0);
        let bare = lock(&self.files.bare);
        bare.get(&number(path)?).copied().filter(|_| is_empty)
    }

    /// The same of all files below `folder`.
    pub(super) fn bare_in(&self, folder: &Path) -> Vec<usize> {
        let mut paths = Vec::new();
        below(folder, &mut paths);
        paths
            .iter()
            .filter_map(|path| self.stood_for(path))
            .collect()
    }

    /// Whether the engine holds the file `path`: a program that opens it waits.
    pub(super) fn is_held(&self, path: &Path) -> bool {
        number(path).is_some_and(|file| lock(&self.held).contains(&file))
    }

    /// Marks go with their files: a number may come again.
    pub(super) fn forget_gone(&self) {
        let mut paths = Vec::new();
        below(&self.dir, &mut paths);
        let there: HashMap<u64, &PathBuf> = (paths.iter())
            .filter_map(|path| Some((number(path)?, path)))
            .collect();
        lock(&self.files.marks).retain(|file, marked| {
            there
                .get(file)
                .is_some_and(|path| is_the_file(marked, path))
        });
        lock(&self.files.bare).retain(|file, _| there.contains_key(file));
        lock(&self.files.hollow).retain(|file| there.contains_key(file));
        lock(&self.files.unsettled).retain(|file| there.contains_key(file));
        lock(&self.files.told).retain(|file, _| there.contains_key(file));
        lock(&self.files.pins).retain(|file, _| there.contains_key(file));
    }

    /// The contents that the online-only files below `folder` stand for.
    pub(super) fn online_in(&self, folder: &Path) -> Vec<usize> {
        let mut paths = Vec::new();
        below(folder, &mut paths);
        let marked = paths.iter().filter_map(|path| self.at(path));
        marked.filter_map(|marked| marked.number).collect()
    }

    /// A program opens the file `path` and reads it all.
    pub(super) fn read(&self, path: &Path) -> Result<Vec<u8>, NoContent> {
        let read = || fs::read(path).map_err(|_| NoContent::Disk);
        let Some(marked) = self.at(path) else {
            return read();
        };
        if self.is_held(path) {
            // It would wait for the engine.
            return Err(NoContent::Stopped);
        }
        let under_way = lock(&self.files.fetching).get(&marked.file.inode).cloned();
        if under_way.is_some_and(|one| *lock(&one.at_step) == Some(thread::current().id())) {
            return Err(NoContent::Stopped);
        }
        if self.is_unsettled(marked.file.inode) {
            return Err(NoContent::Failed);
        }
        if !self.supply().knows(marked.file, &marked.shows.mark) {
            // It may have come between the two looks.
            return if self.at(path).is_none() {
                read()
            } else {
                Err(NoContent::Failed)
            };
        }
        let (sender, receiver) = mpsc::channel();
        let then = Box::new(move |came| {
            let _ = sender.send(came);
        });
        self.bring(path, marked, then);
        receiver.recv_timeout(PATIENCE).expect("an answer")?;
        read()
    }

    /// A program cuts the file `path` to nothing.
    pub(super) fn cut(&self, path: &Path) -> Result<(), NoContent> {
        let empty = || {
            let mut options = OpenOptions::new();
            let options = options.write(true).truncate(true);
            by_system::open_at_once(options, path).map(drop)
        };
        let Some(marked) = self.at(path) else {
            return empty().map_err(|_| NoContent::Disk);
        };
        let (file, supply) = (marked.file, self.supply());
        if self.is_held(path) {
            return Err(NoContent::Stopped);
        }
        if !supply.knows(file, &marked.shows.mark) {
            return Err(NoContent::Failed);
        }
        let under_way = lock(&self.files.fetching).get(&file.inode).cloned();
        if let Some(under_way) = under_way {
            under_way.stop();
        }
        supply.cutting(file, &marked.shows.mark)?;
        let is_cut = at("cut an online-only file").is_ok() && empty().is_ok();
        if is_cut {
            lock(&self.files.marks).remove(&file.inode);
            lock(&self.files.hollow).remove(&file.inode);
        }
        supply.was_cut(file, is_cut);
        if is_cut { Ok(()) } else { Err(NoContent::Disk) }
    }

    fn is_unsettled(&self, inode: u64) -> bool {
        lock(&self.files.unsettled).contains(&inode)
    }

    fn marking(&self, file: Identity) -> Marking {
        if lock(&self.damaged).contains(&file.inode) {
            return Marking::Unknown;
        }
        let later = lock(&self.later);
        if let Some(mark) = later.as_ref().and_then(|later| later(file)) {
            return Marking::OnlineOnly(mark);
        }
        let is_unsettled = self.is_unsettled(file.inode);
        let marks = lock(&self.files.marks);
        let marked = marks
            .get(&file.inode)
            .filter(|marked| !cfg!(target_os = "linux") || marked.file.born == file.birth);
        marked.map_or(Marking::No, |marked| {
            let mut mark = marked.shows.mark.clone();
            if is_unsettled {
                // No drive gives such a version.
                mark.version = Version::new(&format!("unsettled:{}", mark.version.as_str()));
            }
            Marking::OnlineOnly(mark)
        })
    }

    /// Fetches the content of the marked file `path` into it.
    fn bring(&self, path: &Path, marked: Marked, then: WhenFetched) {
        let inode = marked.file.inode;
        let under_way = {
            let mut fetching = lock(&self.files.fetching);
            if let Some(under_way) = fetching.get(&inode) {
                return lock(&under_way.waiting).push(then);
            }
            let now = lock(&self.files.marks).get(&inode).cloned();
            if now.is_none_or(|now| now.shows != marked.shows) {
                drop(fetching);
                // It has come, was cut, or stands for something else since the caller looked.
                return then(if self.at(path).is_none() {
                    Ok(())
                } else {
                    Err(NoContent::Changed)
                });
            }
            let under_way = Arc::new(UnderWay {
                waiting: Mutex::new(vec![then]),
                item: marked.shows.mark.id.as_str().to_owned(),
                ..UnderWay::default()
            });
            fetching.insert(inode, Arc::clone(&under_way));
            under_way
        };
        // What an earlier fetch left is worth nothing. Of the second kind it stays until the whole of this one is here.
        let is_beside = self.is_like_explorer();
        let mut options = OpenOptions::new();
        let options = options.write(true).truncate(!is_beside);
        let file = by_system::open_at_once(options, path);
        let mut into = Into {
            files: Arc::clone(&self.files),
            is_full: Arc::clone(&self.is_full),
            file: None,
            beside: is_beside.then(Vec::new),
            marked: marked.clone(),
            under_way: Some(under_way),
        };
        match file {
            Ok(file) => into.file = Some(file),
            Err(_) => return into.end(Err(NoContent::Disk)),
        }
        let needed = Needed {
            file: marked.file,
            shows: marked.shows,
        };
        self.supply().fetch(needed, Box::new(into));
    }

    /// Makes the online-only file `path` in the second kind: it is there with its mark, or not at all. It has the pin of
    /// its folder.
    fn create_as_in_explorer(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        shows: &Shows,
    ) -> Result<(), DiskError> {
        let what = "make a placeholder";
        at(what)?;
        let disk = root.path().join(path.as_path());
        let made = OpenOptions::new().write(true).create_new(true).open(&disk);
        let file = made.map_err(|error| match error.kind() {
            io::ErrorKind::AlreadyExists => DiskError::Occupied,
            io::ErrorKind::NotFound => DiskError::NotFound,
            _ => failed(what, error),
        })?;
        let state = root.look(path)?.and_then(|item| item.as_file().copied());
        let who = state.ok_or(DiskError::NotFound)?.identity;
        self.set(who, shows.clone());
        let hollow = self.files.hollow_out(&file, who.inode, shows);
        hollow.map_err(|error| failed(what, error))?;
        let above = disk.parent().and_then(|folder| self.pin_at(folder));
        self.files.set_pin(who.inode, above.unwrap_or_default());
        Ok(())
    }

    /// The engine is about to take away what is in `file`: its number, if it is a whole content.
    fn takes_away(&self, file: &File) -> Option<usize> {
        let mut bytes = Vec::new();
        let mut file = file;
        let is_read = file.seek(SeekFrom::Start(0)).is_ok() && file.read_to_end(&mut bytes).is_ok();
        assert!(is_read, "a held file can be read");
        // A part of one says nothing, and the page of a document is made again.
        let number = number_of(&bytes).filter(|number| *number < 1 << 40)?;
        if !self.fake.cloud().ever.contains(&number) {
            let problem = format!("content {number} was given back, and the drive never had it");
            lock(&self.problem).get_or_insert(problem);
        }
        Some(number)
    }
}

/// Where a content goes.
struct Into {
    files: Arc<Files>,
    is_full: Arc<AtomicBool>,
    file: Option<File>,
    /// What came, where that is kept beside the file until all of it is here.
    beside: Option<Vec<u8>>,
    marked: Marked,
    /// Until it has ended.
    under_way: Option<Arc<UnderWay>>,
}

impl Into {
    fn is_wanted(&self) -> bool {
        let marks = lock(&self.files.marks);
        let now = marks.get(&self.marked.file.inode);
        now.is_some_and(|now| now.shows == self.marked.shows)
    }

    fn end(&mut self, came: Result<(), NoContent>) {
        let Some(under_way) = self.under_way.take() else {
            return;
        };
        let waiting = {
            let mut fetching = lock(&self.files.fetching);
            fetching.remove(&self.marked.file.inode);
            std::mem::take(&mut *lock(&under_way.waiting))
        };
        for then in waiting {
            then(came);
        }
    }

    /// Writes a part of what is beside the file into it. The time it shows stays.
    fn gives(&mut self, from: usize, to: usize) -> io::Result<()> {
        let (Some(file), Some(bytes)) = (&mut self.file, &self.beside) else {
            return Ok(());
        };
        lock(&self.files.hollow).remove(&self.marked.file.inode);
        file.seek(SeekFrom::Start(from as u64))?;
        file.write_all(&bytes[from..to])?;
        set_modified(file, time_of(self.marked.shows.modified))
    }

    /// A step of this fetch.
    fn step(&self, what: &'static str) -> Result<(), NoContent> {
        let set = |to| {
            if let Some(under_way) = &self.under_way {
                *lock(&under_way.at_step) = to;
            }
        };
        set(Some(thread::current().id()));
        let end = at(what);
        set(None);
        end.map_err(|_| NoContent::Disk)
    }

    fn arrives(&mut self) -> Result<(), NoContent> {
        let file = self.file.as_ref().ok_or(NoContent::Disk)?;
        let modified = time_of(self.marked.shows.modified);
        set_modified(file, modified).map_err(|_| NoContent::Disk)?;
        let whole = self.beside.as_ref().map_or(0, Vec::len);
        if whole > 0 && self.is_wanted() && !self.is_stopped() {
            // The program can end while it is given to the file.
            self.gives(0, whole / 2).map_err(|_| NoContent::Disk)?;
        }
        self.step("let a content be there")?;
        if self.is_stopped() {
            return Err(NoContent::Stopped);
        }
        if !self.is_wanted() {
            return Err(NoContent::Changed);
        }
        if self.beside.is_some() {
            // With its last byte it is a file like any other.
            self.gives(whole / 2, whole).map_err(|_| NoContent::Disk)?;
            let file = self.file.as_ref().ok_or(NoContent::Disk)?;
            let told = self.files.tell(file, self.marked.file.inode);
            told.map_err(|_| NoContent::Disk)?;
        }
        lock(&self.files.marks).remove(&self.marked.file.inode);
        if let Some(number) = self.marked.number {
            lock(&self.files.taken).remove(&number);
        }
        Ok(())
    }
}

impl Sink for Into {
    fn started(&self) {}

    fn write(&mut self, piece: &[u8]) -> Result<(), NoContent> {
        self.step("write a piece of a content")?;
        if self.is_full.load(Ordering::SeqCst) {
            return Err(NoContent::NoRoom);
        }
        if !self.is_wanted() {
            return Err(NoContent::Changed);
        }
        if let Some(beside) = &mut self.beside {
            beside.extend_from_slice(piece);
            return Ok(());
        }
        let file = self.file.as_mut().ok_or(NoContent::Disk)?;
        file.write_all(piece).map_err(|_| NoContent::Disk)
    }

    fn restart(&mut self) -> Result<(), NoContent> {
        if !self.is_wanted() {
            return Err(NoContent::Changed);
        }
        if let Some(beside) = &mut self.beside {
            beside.clear();
            return Ok(());
        }
        let file = self.file.as_mut().ok_or(NoContent::Disk)?;
        file.set_len(0).map_err(|_| NoContent::Disk)?;
        let begun = file.seek(SeekFrom::Start(0));
        begun.map(|_| ()).map_err(|_| NoContent::Disk)
    }

    fn is_stopped(&self) -> bool {
        let under_way = self.under_way.as_ref();
        under_way.is_none_or(|under_way| under_way.is_stopped.load(Ordering::SeqCst))
    }

    fn on_stop(&self, call: Box<dyn FnOnce() + Send>) {
        if let Some(under_way) = &self.under_way {
            lock(&under_way.calls).push(call);
        }
        if self.is_stopped()
            && let Some(under_way) = &self.under_way
        {
            under_way.stop();
        }
    }

    fn done(mut self: Box<Self>) -> Result<(), NoContent> {
        let came = self.arrives();
        self.end(came);
        came
    }

    fn fail(mut self: Box<Self>, why: NoContent) {
        self.end(Err(why));
    }
}

impl Drop for Into {
    fn drop(&mut self) {
        // After a crash nobody is left to be told.
        if !std::thread::panicking() {
            self.end(Err(NoContent::Stopped));
        }
    }
}

/// A file that no program of a test opens now.
struct Held<'a> {
    plain: &'a Plain,
    root: &'a SyncRoot,
    path: RelPath,
    identity: Identity,
    /// The file itself, wherever its name is by now.
    file: File,
}

impl Held<'_> {
    /// It as it is now; `None` when its name leads elsewhere.
    fn now(&self) -> Result<Option<FileState>, DiskError> {
        let there = match self.root.look(&self.path) {
            Err(DiskError::NotFound) => None,
            there => there?,
        };
        let there = there.and_then(|there| there.as_file().copied());
        Ok(there.filter(|there| there.identity == self.identity))
    }

    fn has_mark(&self, mark: Option<&OnlineMark>) -> bool {
        match self.plain.marking(self.identity) {
            Marking::No => mark.is_none(),
            Marking::OnlineOnly(now) => mark == Some(&now),
            Marking::Unknown => false,
        }
    }

    fn empty(&self) -> Result<(), DiskError> {
        self.plain.takes_away(&self.file);
        let what = "empty a file";
        self.file.set_len(0).map_err(|error| failed(what, error))
    }

    /// The same in the second kind, where it goes on showing what `shows` says.
    fn hollow_out(&self, shows: &Shows) -> Result<(), DiskError> {
        self.plain.takes_away(&self.file);
        let files = &self.plain.files;
        let done = files.hollow_out(&self.file, self.identity.inode, shows);
        done.map_err(|error| failed("empty a file", error))
    }

    /// [`HeldFile::stand_for`] in the second kind.
    fn stand_as_in_explorer(&self, old: Option<&OnlineMark>, shows: &Shows) -> Result<(), NotDone> {
        let (files, inode) = (&self.plain.files, self.identity.inode);
        let before = lock(&files.marks).get(&inode).cloned();
        if old.is_none() && !self.is_empty()? {
            return Err(NotDone::Changed);
        }
        let pin = files.pin(inode);
        if pin == Pin::Keep {
            // Nothing is taken out of a file that is kept, not even what is not in it.
            files.set_pin(inode, Pin::None);
        }
        if let Some(before) = before.filter(|_| !self.is_empty().unwrap_or(false)) {
            at("clear what is left in a marked file")?;
            self.hollow_out(&before.shows)?;
        }
        at("put another mark on a held file")?;
        self.plain.set(self.identity, shows.clone());
        if shows.size > 0 {
            // Where it grows it gets zeros. Until these are out of it its mark says so.
            let grown = files.grow(&self.file, inode, shows);
            grown.map_err(|error| failed("make a file longer", error))?;
            at("take out what a held file grew by")?;
        }
        self.hollow_out(shows)?;
        if pin == Pin::Keep {
            files.set_pin(inode, pin);
        }
        Ok(())
    }

    /// [`HeldFile::free`] in the second kind.
    fn free_as_in_explorer(&self, shows: &Shows, number: Option<usize>) -> Result<(), NotDone> {
        let (files, inode) = (&self.plain.files, self.identity.inode);
        if files.pin(inode) == Pin::Keep {
            return Err(NotDone::Changed);
        }
        // It has its mark, and is as before: its content is here.
        let marked = set_modified(&self.file, time_of(shows.modified));
        let marked = marked.and_then(|()| files.tell(&self.file, inode));
        marked.map_err(|error| failed("mark a file", error))?;
        at("empty a file that has its mark")?;
        self.plain.stands_for(self.identity, shows.clone(), number);
        let half = files.drop_a_half(&self.file, inode, shows);
        half.map_err(|error| failed("empty a file", error))?;
        at("drop the other half of a content")?;
        Ok(self.hollow_out(shows)?)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        lock(&self.plain.held).remove(&self.identity.inode);
    }
}

impl HeldFile for Held<'_> {
    fn is_as(&self, state: &FileState) -> Result<bool, DiskError> {
        Ok(self.now()?.is_some_and(|now| now.is_untouched(state)))
    }

    fn marking(&self) -> Result<Marking, DiskError> {
        Ok(self.plain.marking(self.identity))
    }

    fn is_empty(&self) -> Result<bool, DiskError> {
        let about = self.file.metadata();
        let about = about.map_err(|error| failed("look at a held file", error))?;
        let (files, inode) = (&self.plain.files, self.identity.inode);
        let is_hollow =
            files.told_of(inode, &about).is_some() && lock(&files.hollow).contains(&inode);
        Ok(about.len() == 0 || is_hollow)
    }

    fn is_nobodys(&self) -> Result<bool, DiskError> {
        let is_marked = self.plain.is_like_explorer()
            && matches!(self.plain.marking(self.identity), Marking::OnlineOnly(_));
        Ok(is_marked || self.is_empty()?)
    }

    fn read_at(&self, buffer: &mut [u8], at: u64) -> Result<usize, DiskError> {
        if at == 0 {
            self.plain.reads.fetch_add(1, Ordering::Relaxed);
        }
        let mut file = &self.file;
        let read = file.seek(SeekFrom::Start(at));
        let read = read.and_then(|_| file.read(buffer));
        read.map_err(|error| failed("read a held file", error))
    }

    fn stand_for(&self, old: Option<&OnlineMark>, shows: &Shows) -> Result<(), NotDone> {
        if self.now()?.is_none() || !self.has_mark(old) {
            return Err(NotDone::Changed);
        }
        if self.plain.is_like_explorer() {
            return self.stand_as_in_explorer(old, shows);
        }
        if !self.is_empty()? {
            if old.is_none() {
                // Without a mark it is a content of the user's.
                return Err(NotDone::Changed);
            }
            at("clear what is left in a marked file")?;
            self.empty()?;
        }
        at("put another mark on a held file")?;
        self.plain.set(self.identity, shows.clone());
        Ok(())
    }

    fn free(&self, state: &FileState, shows: &Shows) -> Result<(), NotDone> {
        at("mark a file that is to be emptied")?;
        let Some(now) = self.now()?.filter(|now| now.is_untouched(state)) else {
            return Err(NotDone::Changed);
        };
        if !self.has_mark(None) {
            return Err(NotDone::Changed);
        }
        if now.links > 1 {
            return Err(NotDone::SeveralNames);
        }
        // The content says itself which one it is, also when the drive has forgotten it by now.
        let number = self.plain.takes_away(&self.file);
        if self.plain.is_like_explorer() {
            return self.free_as_in_explorer(shows, number);
        }
        self.plain.stands_for(self.identity, shows.clone(), number);
        at("empty a file that has its mark")?;
        self.empty()?;
        Ok(())
    }

    fn remove(&self, old: &OnlineMark) -> Result<(), NotDone> {
        at("take the name of an online-only file away")?;
        if self.now()?.is_none() || !self.has_mark(Some(old)) {
            return Err(NotDone::Changed);
        }
        let left = self.plain.takes_away(&self.file);
        let what = "remove an online-only file";
        let path = self.root.path().join(self.path.as_path());
        fs::remove_file(path).map_err(|error| failed(what, error))?;
        let gone = lock(&self.plain.files.marks).remove(&self.identity.inode);
        self.plain.files.forget(self.identity.inode);
        let mut taken = lock(&self.plain.files.taken);
        taken.extend(gone.and_then(|gone| gone.number));
        taken.extend(left);
        drop(taken);
        let removed = lock(&self.plain.removed).take();
        match removed {
            None => Ok(()),
            Some(removed) => {
                removed();
                Err(failed(what, io::Error::other("nobody can tell")).into())
            }
        }
    }

    fn settle(&self, state: &FileState, shows: &Shows) -> Result<(), NotDone> {
        if !self.plain.is_like_explorer() {
            return Ok(());
        }
        at("tell the file manager of a file")?;
        if !self.is_as(state)? || !self.has_mark(None) || shows.size != state.size {
            return Err(NotDone::Changed);
        }
        let mut bytes = Vec::new();
        let mut file = &self.file;
        let read = file
            .seek(SeekFrom::Start(0))
            .and_then(|_| file.read_to_end(&mut bytes));
        read.map_err(|error| failed("read a held file", error))?;
        // The page of a document is made again, and has no number.
        let number = number_of(&bytes).filter(|number| *number < 1 << 40);
        if number.is_some_and(|number| !self.plain.fake.cloud().ever.contains(&number)) {
            let problem = format!("{number:?} was told as on the drive, which never had it");
            lock(&self.plain.problem).get_or_insert(problem);
        }
        // That moves the time no program sets.
        let told = set_modified(&self.file, time_of(state.mtime));
        let told = told.and_then(|()| self.plain.files.tell(&self.file, self.identity.inode));
        Ok(told.map_err(|error| failed("tell the file manager of a file", error))?)
    }
}

impl Placeholders for Plain {
    fn are_in_the_users_folder(&self) -> bool {
        self.is_like_explorer()
    }

    fn quiet_before_freeing(&self) -> Duration {
        *lock(&self.quiet)
    }

    fn is_up(&self, _: &SyncRoot) -> Result<bool, DiskError> {
        if self.is_lost() {
            return Ok(false);
        }
        let goes_now = {
            let mut left = lock(&self.lost_after);
            *left = left.map(|left| left - 1);
            left.take_if(|left| *left == 0).is_some()
        };
        if goes_now {
            // Right after the answer, which was true.
            self.is_taken_back();
        }
        Ok(true)
    }

    fn mark(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> Result<Marking, DiskError> {
        if let Some(error) = *lock(&self.fails) {
            return Err(error());
        }
        if lock(&self.written).contains(&state.identity.inode) {
            let disk = root.path().join(path.as_path());
            write_to(&disk).map_err(|error| failed("write to a file", error))?;
        }
        let now = root.look(path)?;
        let is_it = now.is_some_and(|now| now.as_file().is_some_and(|now| now.is_untouched(state)));
        if !is_it {
            return Err(DiskError::NotFound);
        }
        if lock(&self.busy).contains(&state.identity.inode) {
            return Err(DiskError::InUse);
        }
        Ok(self.marking(state.identity))
    }

    fn create(
        &self,
        root: &SyncRoot,
        (folder, name): (&RelPath, &Name),
        temp: TempName,
        shows: &Shows,
    ) -> Result<(), DiskError> {
        if self.is_like_explorer() {
            return self.create_as_in_explorer(root, &folder.join(name), shows);
        }
        let new = NewOnline {
            folder: folder.clone(),
            name: name.clone(),
            temp,
            shows: shows.clone(),
        };
        self.create_together(root, vec![new]).remove(0)
    }

    fn create_together(
        &self,
        root: &SyncRoot,
        files: Vec<NewOnline>,
    ) -> Vec<Result<(), DiskError>> {
        if self.is_like_explorer() {
            let make = |new: NewOnline| {
                self.create_as_in_explorer(root, &new.folder.join(&new.name), &new.shows)
            };
            return files.into_iter().map(make).collect();
        }
        let marked = |new: NewOnline| {
            let temp = root.create_temp(&new.folder, new.temp, None)?;
            at("mark a temporary file")?;
            self.set(temp.record().identity, new.shows.clone());
            Ok((temp, new.name, new.shows.modified))
        };
        root.place_together(files.into_iter().map(marked).collect())
    }

    fn hold<'a>(
        &'a self,
        root: &'a SyncRoot,
        path: &RelPath,
        purpose: HeldFor,
    ) -> Result<Box<dyn HeldFile + 'a>, NotHeld> {
        at("hold a file")?;
        let state = match root.look(path) {
            Ok(Some(Item::File(state))) => state,
            Ok(_) | Err(DiskError::NotFound) => return Err(NotHeld::NotThere),
            Err(error) => return Err(error.into()),
        };
        let inode = state.identity.inode;
        if lock(&self.busy).contains(&inode) || lock(&self.open).contains(&inode) {
            return Err(NotHeld::InUse);
        }
        let under_way = lock(&self.files.fetching).get(&inode).cloned();
        match under_way {
            Some(_) if purpose == HeldFor::Freeing => return Err(NotHeld::InUse),
            Some(under_way) => under_way.stop(),
            None => {}
        }
        let disk = root.path().join(path.as_path());
        let file = by_system::open_at_once(OpenOptions::new().read(true).write(true), &disk);
        let file = file.map_err(|error| failed("hold a file", error))?;
        lock(&self.held).insert(inode);
        Ok(Box::new(Held {
            plain: self,
            root,
            path: path.clone(),
            identity: state.identity,
            file,
        }))
    }

    fn fetch(&self, root: &SyncRoot, path: &RelPath, then: WhenFetched) {
        let state = root.look(path).ok().flatten();
        let Some(state) = state.and_then(|item| item.as_file().copied()) else {
            return then(Err(NoContent::Changed));
        };
        let disk = root.path().join(path.as_path());
        match self.at(&disk) {
            Some(_) if self.is_unsettled(state.identity.inode) => then(Err(NoContent::Failed)),
            Some(marked) if marked.file == state.identity.into() => self.bring(&disk, marked, then),
            Some(_) => then(Err(NoContent::Changed)),
            None => then(Ok(())),
        }
    }

    fn look(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> Result<(Marking, Extras), DiskError> {
        let marking = self.mark(root, path, state)?;
        let extras = if self.is_like_explorer() {
            let disk = root.path().join(path.as_path());
            Extras {
                pin: self.pin_at(&disk),
                is_settled: marking != Marking::No || state.size == 0 || self.is_told(&disk),
            }
        } else {
            Extras::NONE
        };
        Ok((marking, extras))
    }

    fn has_pins(&self) -> bool {
        self.is_like_explorer()
    }

    fn look_at_folder(&self, root: &SyncRoot, path: &RelPath) -> Result<Extras, DiskError> {
        if path.is_root() {
            return Ok(Extras::NONE);
        }
        let pin = self.pin_at(&root.path().join(path.as_path()));
        Ok(Extras {
            pin,
            is_settled: pin.is_some(),
        })
    }

    fn show_pin(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        before: Pin,
        pin: Pin,
    ) -> Result<bool, DiskError> {
        at("write a pin")?;
        self.shown.fetch_add(1, Ordering::Relaxed);
        if self.shows_none.load(Ordering::SeqCst) {
            return Err(DiskError::InUse);
        }
        let disk = root.path().join(path.as_path());
        let inode = number(&disk).ok_or(DiskError::NotFound)?;
        if self.pin_at(&disk) != Some(before) {
            return Ok(false);
        }
        self.files.set_pin(inode, pin);
        touch(&disk);
        Ok(true)
    }

    fn settle_folder(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        _: &RemoteId,
    ) -> Result<(), DiskError> {
        at("tell the file manager of a folder")?;
        let inode = number(&root.path().join(path.as_path())).ok_or(DiskError::NotFound)?;
        let about = fs::symlink_metadata(root.path().join(path.as_path()));
        let stamp = about.and_then(|about| Stamp::of(&about));
        let stamp = stamp.map_err(|error| failed("tell the file manager of a folder", error))?;
        lock(&self.files.told).insert(inode, stamp);
        Ok(())
    }

    fn stop_item(&self, id: &str) {
        let fetching = lock(&self.files.fetching);
        let under_way = fetching.values().filter(|under_way| under_way.item == id);
        let under_way: Vec<_> = under_way.cloned().collect();
        drop(fetching);
        for under_way in under_way {
            under_way.stop();
        }
    }
}
