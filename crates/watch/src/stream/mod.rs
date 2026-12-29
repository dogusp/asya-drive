//! Windows and macOS: one stream of changes for the whole tree, which the system keeps
//! (`ReadDirectoryChangesW`, `FSEvents`). It takes no walk over the folders and has no limit that a
//! large tree could reach; what it cannot keep it loses all at once, and says so.
//!
//! What each of the two says is read in a file of its own and comes here as [`Heard`]. The rules are
//! those of Linux: the disk is asked and not the event, whatever is not certain becomes a wider place
//! to look at, and nothing is ever concluded to be deleted.
//!
//! Neither system says when a file is closed. So no file is named as open; instead every report made
//! while something was changed lately says that there may be some ([`Report::more_open`]), and the
//! engine leaves alone what was changed within that time.

#[cfg(target_os = "macos")]
mod macos;
mod places;
#[cfg(any(windows, test))]
mod records;
#[cfg(windows)]
mod windows;

use std::{
    fs::File,
    io, mem,
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, atomic::AtomicBool},
    time::{Duration, Instant},
};

use tokio::sync::mpsc;

#[cfg(target_os = "macos")]
use self::macos::{Stream, about, about_file};
use self::places::{Places, after};
#[cfg(windows)]
use self::windows::{Stream, about, about_file};
use crate::{
    error::{RootLost, StartError, Stopped},
    options::{Kind, Options},
    own::{self, Own, Stamp},
    report::{Mode, Report, Scan, Update},
};

/// So many changes that nobody has looked at yet; more, and everything is looked at.
const MOST_HEARD: usize = 50_000;
/// Wakes the watcher's thread.
#[derive(Debug, Default)]
pub(crate) struct Wake {
    rings: Mutex<bool>,
    bell: Condvar,
}

impl Wake {
    #[expect(clippy::unnecessary_wraps, reason = "on Linux it can fail")]
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self::default())
    }

    fn rings(&self) -> MutexGuard<'_, bool> {
        self.rings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn ring(&self) {
        *self.rings() = true;
        self.bell.notify_all();
    }

    pub(crate) fn quiet(&self) {
        *self.rings() = false;
    }

    /// Waits until it rings, which it goes on doing until it is silenced, or for so long. Whether it
    /// rings.
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> bool {
        let rings = self.rings();
        let Some(timeout) = timeout else {
            let rings = self.bell.wait_while(rings, |rings| !*rings);
            return *rings.unwrap_or_else(PoisonError::into_inner);
        };
        let waited = self
            .bell
            .wait_timeout_while(rings, timeout, |rings| !*rings);
        *waited.unwrap_or_else(PoisonError::into_inner).0
    }
}

/// What the system said.
#[derive(Debug)]
enum Heard {
    /// Something about this name changed.
    Changed(PathBuf),
    /// It is new at this name: a folder with everything in it.
    Came(PathBuf),
    /// Names directly in this folder changed.
    #[cfg_attr(
        target_os = "macos",
        expect(dead_code, reason = "only Windows shortens names")
    )]
    In(PathBuf),
    /// Anything below here changed.
    Below(PathBuf),
    /// Some of it was lost.
    Lost,
    /// Something happened to the sync folder itself.
    #[cfg_attr(windows, expect(dead_code, reason = "Windows does not say it"))]
    Root,
    /// The stream is at its end.
    #[cfg_attr(target_os = "macos", expect(dead_code, reason = "FSEvents has no end"))]
    Ended(io::Error),
}

/// Where the system's side puts what it heard, never waiting for anybody.
#[derive(Debug)]
struct Inbox {
    heard: Mutex<Vec<Heard>>,
    wake: Arc<Wake>,
}

impl Inbox {
    fn put(&self, more: Vec<Heard>) {
        let mut heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        heard.extend(more);
        if heard.len() > MOST_HEARD {
            heard.retain(|one| matches!(one, Heard::Root | Heard::Ended(_)));
            heard.dedup_by(|one, before| matches!((one, before), (Heard::Root, Heard::Root)));
            // First, so that the end stays the last.
            heard.insert(0, Heard::Lost);
        }
        drop(heard);
        self.wake.ring();
    }

    fn take(&self) -> Vec<Heard> {
        mem::take(&mut *self.heard.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// What is at a path, or open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct About {
    disk: u64,
    is_folder: bool,
    stamp: Stamp,
}

impl About {
    /// Whether both are the same folder, whatever is in it. The number says it alone: NTFS counts in it how
    /// often it was given, and APFS gives none twice. When a folder was made can be set by any program.
    fn is_folder_of(&self, other: &Self) -> bool {
        let which = |about: &Self| (about.disk, about.stamp.file);
        self.is_folder && other.is_folder && which(self) == which(other)
    }
}

/// The stamp of an open file or folder.
pub(crate) fn stamp(file: &File) -> io::Result<Stamp> {
    about_file(file).map(|about| about.stamp)
}

fn is_nothing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// What is there now: `None` when nothing is.
fn look(path: &Path) -> io::Result<Option<Stamp>> {
    match about(path) {
        Ok(about) => Ok(Some(about.stamp)),
        Err(error) if is_nothing(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

#[derive(Debug)]
pub(crate) struct Worker {
    options: Options,
    /// Which folder must be at the path.
    folder: About,
    own: Arc<Mutex<Own>>,
    inbox: Arc<Inbox>,
    places: Places,
    look_at_root: Instant,
    /// The engine was told how the folder is watched.
    is_said: bool,
    /// The first report was made: everything.
    has_begun: bool,
    /// Ends when it is dropped.
    _stream: Stream,
}

/// Makes ready to watch `folder`, which is at the path of the options. From now on everything is
/// heard.
pub(crate) fn worker(
    options: Options,
    folder: &File,
    wake: &Arc<Wake>,
    own: Arc<Mutex<Own>>,
    _stop: Arc<AtomicBool>,
) -> Result<Worker, StartError> {
    let folder = about_file(folder)?;
    check_root(&options.path, &folder)?;
    let inbox = Arc::new(Inbox {
        heard: Mutex::default(),
        wake: Arc::clone(wake),
    });
    let stream = Stream::open(&options.path, &inbox)?;
    // The stream was opened by the path: was it this folder's all the time?
    check_root(&options.path, &folder)?;
    let now = Instant::now();
    let mut places = Places::default();
    places.everything(now);
    Ok(Worker {
        look_at_root: after(now, options.timing.look_at_root),
        options,
        folder,
        own,
        inbox,
        places,
        is_said: false,
        has_begun: false,
        _stream: stream,
    })
}

/// Whether the folder at `path` is the one it was.
fn check_root(path: &Path, folder: &About) -> Result<(), RootLost> {
    match about(path) {
        Ok(there) if there.is_folder_of(folder) => Ok(()),
        Ok(_) => Err(RootLost::Replaced),
        Err(error) if is_nothing(&error) => Err(RootLost::Missing),
        Err(error) => Err(RootLost::Unreachable(error.kind())),
    }
}

/// One turn of the worker, then a wait for something to do.
pub(crate) fn step(
    worker: &mut Worker,
    sender: &mpsc::Sender<Update>,
    wake: &Wake,
) -> Result<(), Stopped> {
    worker.hear(Instant::now())?;
    let has_room = sender.capacity() > 0;
    if has_room && let Some(update) = worker.update(Instant::now())? {
        // There is room, and nobody else sends; a receiver that is gone also rang.
        let _ = sender.try_send(update);
        return Ok(());
    }
    let due = worker.due().filter(|_| has_room);
    let until = due.map_or(worker.look_at_root, |due| due.min(worker.look_at_root));
    wake.wait(Some(until.saturating_duration_since(Instant::now())));
    Ok(())
}

impl Worker {
    fn check_root(&mut self, now: Instant) -> Result<(), RootLost> {
        self.look_at_root = after(now, self.options.timing.look_at_root);
        check_root(&self.options.path, &self.folder)
    }

    /// Takes in what was heard.
    fn hear(&mut self, now: Instant) -> Result<(), Stopped> {
        if self.look_at_root <= now {
            self.check_root(now)?;
        }
        for heard in self.inbox.take() {
            match heard {
                Heard::Changed(path) => {
                    if !self.is_skipped(&path) {
                        self.places.changed(path, now);
                    }
                }
                Heard::Came(path) => {
                    if !self.is_skipped(&path) {
                        self.places.came(path, now);
                    }
                }
                Heard::In(path) => self.places.inside(path, now),
                Heard::Below(path) => self.places.below(path, now),
                Heard::Lost => {
                    tracing::info!(
                        "the system lost some changes; looking at the whole sync folder"
                    );
                    self.places.everything(now);
                }
                Heard::Root => {
                    self.check_root(now)?;
                    self.places.everything(now);
                }
                Heard::Ended(error) => {
                    self.check_root(now)?;
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }

    /// Whether nothing is to be said about this path, for its own name or for that of a folder above
    /// it.
    fn is_skipped(&self, path: &Path) -> bool {
        let skip = &self.options.skip;
        let mut names = path.iter();
        let Some(name) = names.next_back() else {
            return false;
        };
        if names.any(|name| skip(name, Kind::Folder)) {
            return true;
        }
        match (skip(name, Kind::Folder), skip(name, Kind::Other)) {
            (false, false) => false,
            (true, true) => true,
            // Only the disk knows which of the two it is. What is gone was no folder, as far as anybody
            // can say: one that was is told all the same when that is not skipped.
            (folders, others) => match about(&self.options.path.join(path)) {
                Ok(there) if there.is_folder => folders,
                _ => others,
            },
        }
    }

    fn due(&self) -> Option<Instant> {
        self.places.due(&self.options.timing)
    }

    /// The next message, if one is due.
    fn update(&mut self, now: Instant) -> Result<Option<Update>, Stopped> {
        if !self.is_said {
            self.is_said = true;
            return Ok(Some(Update::Mode(Mode::Watching {
                folders: None,
                unreadable: Vec::new(),
            })));
        }
        // The first one does not wait: everything is heard already.
        if self.has_begun && self.due().is_none_or(|due| now < due) {
            return Ok(None);
        }
        // Before anything is said about its content.
        self.check_root(now)?;
        let more_open = self.places.more_open(&self.options.timing, now);
        let root = &self.options.path;
        let is_folder = |path: &Path| about(&root.join(path)).is_ok_and(|there| there.is_folder);
        let scan = match self.places.take(is_folder) {
            None => {
                self.has_begun = true;
                own::lock(&self.own).spend_all();
                Scan::Everything
            }
            Some(places) => Scan::Places(own::marked(
                &self.own,
                places,
                |path| look(&root.join(path)),
                now,
            )),
        };
        if matches!(&scan, Scan::Places(places) if places.is_empty()) {
            return Ok(None);
        }
        Ok(Some(Update::Look(Report {
            scan,
            open: Vec::new(),
            more_open,
        })))
    }
}
