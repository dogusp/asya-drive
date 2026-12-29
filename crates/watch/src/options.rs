//! What to watch, and how long things may take.

use std::{ffi::OsStr, fmt, path::PathBuf, sync::Arc, time::Duration};

/// What a name to skip is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A folder: it is not watched, nor anything below it.
    Folder,
    /// Anything else.
    Other,
}

/// Decides by its name whether something is skipped.
pub type SkipName = Arc<dyn Fn(&OsStr, Kind) -> bool + Send + Sync>;

/// What to watch, and how.
#[derive(Clone)]
#[non_exhaustive]
pub struct Options {
    /// The sync folder's path.
    pub path: PathBuf,
    /// Names nothing is reported about. Only what the engine's scan skips too may be skipped
    /// here (our temporary files, the ignore list); after a change of the list, start a new
    /// watcher.
    pub skip: SkipName,
    /// How long things may take.
    pub timing: Timing,
}

impl Options {
    /// Watches everything below `path`, with the default times.
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            skip: Arc::new(|_, _| false),
            timing: Timing::default(),
        }
    }
}

impl fmt::Debug for Options {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Options")
            .field("path", &self.path)
            .field("timing", &self.timing)
            .finish_non_exhaustive()
    }
}

/// How long reports are put off.
#[derive(Clone, Copy, Debug)]
pub struct Timing {
    /// A change is reported once nothing changed for this long (1 s): an editor's save or a
    /// move then arrives as one.
    pub settle: Duration,
    /// Yet never later than this after the first change (10 s), however much goes on.
    pub longest: Duration,
    /// The same while new folders are still being added to the watch (60 s).
    pub walk_longest: Duration,
    /// A file never seen closed is reported when nobody wrote to it for this long (10 s), and
    /// from then on counts as [`crate::OpenFile::settled`].
    pub open_quiet: Duration,
    /// While it is written to it is reported this often (60 s).
    pub open_longest: Duration,
    /// Between two scans of everything while a limit keeps the folder from being watched
    /// (5 min), and between two tries to read what was refused before.
    pub timed_scan: Duration,
    /// How often watching is tried again then, though the limit was not raised (1 h): another
    /// program may have ended.
    pub retry: Duration,
    /// How often it is looked at whether the sync folder is still at its path while nothing is heard
    /// (60 s). Windows says nothing when it, or a folder above it, gets another name; Linux and macOS do.
    pub look_at_root: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            settle: Duration::from_secs(1),
            longest: Duration::from_secs(10),
            walk_longest: Duration::from_secs(60),
            open_quiet: Duration::from_secs(10),
            open_longest: Duration::from_secs(60),
            timed_scan: Duration::from_secs(5 * 60),
            retry: Duration::from_secs(60 * 60),
            look_at_root: Duration::from_secs(60),
        }
    }
}
