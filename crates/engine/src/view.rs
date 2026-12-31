//! What the engine shows ([`View`]): plain values, sent whole each time something changed.

use std::{path::PathBuf, sync::Arc, time::Duration};

use asya_drive_local::RootProblem;
use asya_drive_state::{ItemId, Keep};

use crate::{issues::Issue, on_demand::OnDemandError, writes::Writes};

/// What the root is doing. Of several that are true, the first in the order of the user's need:
/// what stops everything, then what waits, then work.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum State {
    /// Nothing can be said yet.
    GettingReady(Phase),
    /// Files are being fetched, sent, moved or removed, or wait for that: for news of the drive, for a
    /// program that still writes to one, or because they are large ([`View::large_files`]).
    Syncing,
    /// Both sides are in step, but for [`View::issues`].
    UpToDate,
    /// The drive cannot be asked; the engine tries again by itself.
    Waiting {
        /// Why.
        reason: Waiting,
        /// How long from when this was shown.
        retry_in: Duration,
    },
    /// The account has to sign in again; then [`Engine::look`](crate::Engine::look).
    SignInAgain,
    /// The sync folder cannot be used. Nothing counts as deleted.
    Folder(FolderProblem),
    /// The disk is full, or nearly so. Looked at again by itself.
    DiskFull,
    /// Nothing is done before the user decides ([`View::stop`]); never for a stop that was
    /// [answered](Stop::answered).
    SafetyStop,
    /// The state database or the journal cannot be read or written, with what was said.
    Database(String),
    /// The engine has ended.
    Stopped,
}

/// What comes before the first steps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The drive's listing is not complete.
    Listing,
    /// The sync folder is read.
    Scanning,
    /// Files are read or asked for that only a closer look can tell apart.
    Comparing,
}

/// Why the drive cannot be asked.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Waiting {
    /// It cannot be reached.
    Offline,
    /// It asks to wait.
    Throttled,
    /// It fails, with what was said.
    Failed(String),
    /// The site no longer lets the account into the library. Nothing counts as deleted.
    NoAccess,
    /// The library is not there, or the site does not show it any more. Nothing counts as deleted.
    NotFound,
}

/// Why the sync folder cannot be used ([`RootProblem`], without what it carries).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FolderProblem {
    /// Nothing is there.
    Missing,
    /// Another folder is there.
    Replaced,
    /// What is there is no folder.
    NotAFolder,
    /// It has lost its marker.
    Unmarked,
    /// It has another root's marker.
    OtherMarker,
    /// It is an older copy.
    Older,
    /// It is newer than the database.
    Newer,
    /// Other users can write to it.
    OthersWrite,
    /// It is on a file system that cannot be used.
    FileSystem(&'static str),
    /// It can only be read.
    ReadOnly,
    /// It cannot be looked at, with what was said.
    Unreadable(String),
    /// Files in it are online only, or may be, and that cannot be done here.
    OnDemand(OnDemandError),
}

impl From<RootProblem> for FolderProblem {
    fn from(problem: RootProblem) -> Self {
        match problem {
            RootProblem::Missing => Self::Missing,
            RootProblem::Replaced => Self::Replaced,
            RootProblem::NotAFolder => Self::NotAFolder,
            RootProblem::Unmarked => Self::Unmarked,
            RootProblem::OtherMarker => Self::OtherMarker,
            RootProblem::Older => Self::Older,
            RootProblem::Newer => Self::Newer,
            RootProblem::OthersWrite => Self::OthersWrite,
            RootProblem::FileSystem(name) => Self::FileSystem(name),
            RootProblem::Unreadable(asya_drive_local::Error::ReadOnly) => Self::ReadOnly,
            other => Self::Unreadable(other.to_string()),
        }
    }
}

/// A file on its way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transfer {
    /// Where it is, or is to be, relative to the sync folder.
    pub path: PathBuf,
    /// Whether it goes to the drive.
    pub is_upload: bool,
    /// Bytes that arrived.
    pub received: u64,
    /// Bytes in all, when the drive says.
    pub total: Option<u64>,
}

/// Something the engine did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    /// What.
    pub what: Done,
    /// Where it is now, or was, relative to the sync folder.
    pub path: PathBuf,
    /// When, seconds since 1970.
    pub at: i64,
    /// Which cycle of this run: what is shown as one belongs to one.
    pub cycle: u64,
}

/// What was done.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Done {
    /// A new file came.
    Downloaded,
    /// A newer version came.
    Updated,
    /// Both versions were kept; the user's is now called this.
    KeptBoth(PathBuf),
    /// A folder was made.
    FolderMade,
    /// Moved or renamed, from here.
    Moved(PathBuf),
    /// Moved to the trash, because it was deleted on the drive.
    Trashed,
    /// An online-only file went, because it was deleted on the drive. Nothing of it was here, so nothing of it is in the
    /// trash.
    OnlineOnlyRemoved,
    /// The user said in the system's own file manager that it is always to be kept on this device.
    AlwaysKept,
    /// A new file was sent to the drive.
    Uploaded,
    /// A newer version was sent to the drive.
    UpdatedThere,
    /// A folder was made on the drive.
    FolderMadeThere,
    /// Moved or renamed on the drive, from here.
    MovedThere(PathBuf),
    /// Moved to the drive's recycle bin, because it was deleted here.
    Recycled,
    /// A folder the user chose not to sync, or that was moved into one on the drive, is no longer synced
    /// here: what the drive has of it went to the trash, and only that. It is told once, at the end, and
    /// no [`Trashed`](Self::Trashed) for each part.
    RemovedHere {
        /// How many files stayed in it, since the drive does not have them as they are here; links and
        /// what cannot be read count too. With none the folder itself is gone from here.
        stayed: usize,
    },
    /// Of a conflict only this version was kept, as the user wanted. The path is the file's.
    VersionKept(Keep),
    /// The folder it is in was deleted here, and was taken out of the drive's trash again: somebody had
    /// just put this into it.
    Kept,
}

/// What the user wants of documents whose page they deleted here
/// ([`Group::LinkDeleted`](crate::Group::LinkDeleted)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkAnswer {
    /// The page is made again.
    BringBack,
    /// The document goes to the drive's trash.
    Trash,
}

/// One of the two sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Whose {
    /// This computer.
    Here,
    /// The drive.
    There,
}

/// Why nothing is done until the user decides, or none of the files would be deleted any more. Time alone ends
/// neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Everything seems to be gone from the drive. Deleting is not offered: only looking again and,
    /// when changes go both ways, uploading everything again ([`Verdict::Restore`]).
    LooksEmpty,
    /// More files would be deleted than the limits allow, or some that the user was asked about already.
    TooMany,
}

/// A safety stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stop {
    /// Its number, which an answer names. It stays while every file of [`files`](Self::files) would
    /// still be deleted.
    pub id: u64,
    /// Where the files would be deleted: they disappeared on the other side. When both sides are
    /// stopped, the files that disappeared here come first.
    pub deletes: Whose,
    /// Why.
    pub reason: StopReason,
    /// The files that would be deleted: what an answer is for.
    pub files: Arc<Vec<StopFile>>,
    /// How many files are synced.
    pub synced: usize,
    /// The user answered, and that is not carried out yet, as while the drive cannot be reached: there is
    /// nothing to decide, and [`View::state`] says what the engine does. A view shown while the answer was
    /// being given may still say false. It is false again when the answer was lost with the end of the
    /// program, and in the next stop, which is about what is left or about other files.
    pub answered: bool,
    /// The files are missing in the library of a site ([`Drive::is_library`](crate::Drive::is_library)): they were
    /// deleted there, or this account may no longer see them, and nobody can tell which. Much fewer files stop here for
    /// that: more than twenty, or any in a synced folder that is missing with them.
    pub may_be_hidden: bool,
}

/// A file of a [`Stop`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopFile {
    /// Its id.
    pub id: ItemId,
    /// Where it was at the last sync, relative to the sync folder.
    pub path: PathBuf,
    /// Whether it is online only: this computer has nothing of it that could be brought back. `None` where that is
    /// not known.
    pub online: Option<bool>,
}

/// The answer to a [`Stop`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// Delete these files where they still are: to the trash here, or to the drive's recycle bin.
    Delete,
    /// Keep them where they still are and bring them back on the other side. While only downloading,
    /// files that were deleted on the drive stay here and are no longer synced.
    Restore,
}

/// What became of an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answered {
    /// It holds.
    Accepted,
    /// The stop is another one by now, gone, or was answered already, and the first answer holds: look at it
    /// again.
    Changed,
    /// This stop does not offer it.
    NotOffered,
}

/// The trash cannot take anything of this folder, so what needs it waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrashTrouble {
    /// What is wrong.
    pub reason: String,
    /// How many changes wait for it.
    pub waiting: usize,
}

/// Everything there is to show of a root.
///
/// The first view of an engine has what the program knew when it ended: [`issues`](Self::issues) and
/// [`stop`](Self::stop). Both may be out of date, as when a file was mended meanwhile, until the first cycle
/// that comes to its end, which can take minutes, or as long as the drive cannot be reached. What is on its
/// way or waits ([`queued`](Self::queued), [`changes`](Self::changes), [`large_files`](Self::large_files))
/// nobody knows before both sides were compared: until then it is zero, and the state is never
/// [`State::UpToDate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct View {
    /// What it is doing.
    pub state: State,
    /// The files on their way.
    pub transfers: Vec<Transfer>,
    /// How many more wait for their turn.
    pub queued: usize,
    /// How many bytes all of these have left; `None` when the size of one of them is not known.
    pub bytes_left: Option<u64>,
    /// How many of [`queued`](Self::queued) go to the drive.
    pub queued_up: usize,
    /// How many other changes are still to be made: folders, moves and removals on both sides.
    pub changes: usize,
    /// How many files wait because they are large
    /// ([`Settings::large_files_wait`](crate::Settings::large_files_wait)). They are no issues, and while
    /// there are any the state is not [`State::UpToDate`].
    pub large_files: usize,
    /// How many bytes these have together.
    pub large_bytes: u64,
    /// How many bytes of what is in the trash the engine put there, about.
    pub trashed_bytes: u64,
    /// What does not sync, and why, notices included. Empty says that there is nothing only when
    /// [`issues_known`](Self::issues_known).
    pub issues: Arc<Vec<Issue>>,
    /// Whether [`issues`](Self::issues) were read from the journal, which is so before the first view is
    /// shown. It stays false for as long as they cannot be read.
    pub issues_known: bool,
    /// What the user has to decide. It is there whatever [`state`](Self::state) says, as while the drive
    /// cannot be reached; one from before a restart keeps its number and can be answered at once. It stays
    /// until its answer was carried out ([`Stop::answered`]). While it waits for one, the issues of before
    /// stay in [`issues`](Self::issues): nobody can say whether they are over.
    pub stop: Option<Stop>,
    /// How many files' deletion is still being confirmed with the drive.
    pub confirming: usize,
    /// Set while the trash cannot be used.
    pub trash: Option<TrashTrouble>,
    /// When both sides were last found in step, seconds since 1970; `None` until this engine found them so.
    pub last_sync: Option<i64>,
    /// The revision of the drive's tree that [`last_sync`](Self::last_sync) belongs to
    /// ([`TreeStatus::revision`](asya_drive_state::TreeStatus::revision)), as the cycle found it when it
    /// began, and with the engine's own changes since. A choice of folders raises the revision, so one that a
    /// cycle did not see has a higher number than this.
    pub last_sync_revision: Option<u64>,
    /// The last things done, the newest last.
    pub activity: Arc<Vec<Activity>>,
    /// Goes up when the drive has changes the change feed has not brought: read it now.
    pub feed_wanted: u64,
    /// Whether the drive takes changes, as far as is known. It has to be kept, and given back as
    /// [`Settings::writes`](crate::Settings::writes) at the next start.
    pub writes: Writes,
}

impl View {
    /// No plan runs.
    pub(crate) fn nothing_on_its_way(&mut self) {
        self.transfers.clear();
        self.queued = 0;
        self.queued_up = 0;
        self.changes = 0;
        self.bytes_left = Some(0);
    }

    pub(crate) fn new() -> Self {
        Self {
            state: State::GettingReady(Phase::Listing),
            transfers: Vec::new(),
            queued: 0,
            bytes_left: Some(0),
            queued_up: 0,
            changes: 0,
            large_files: 0,
            large_bytes: 0,
            trashed_bytes: 0,
            issues: Arc::default(),
            issues_known: false,
            stop: None,
            confirming: 0,
            trash: None,
            last_sync: None,
            last_sync_revision: None,
            activity: Arc::default(),
            feed_wanted: 0,
            writes: Writes::default(),
        }
    }
}
