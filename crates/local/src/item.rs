//! What a local item is: its identity (ARCHITECTURE §6, "Identity") and what tells a change.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::error::{Error, Unexpected};

/// A point in time as the file system gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Timestamp {
    pub(crate) sec: i64,
    pub(crate) nsec: u32,
}

impl Timestamp {
    /// `sec` seconds since 1970 and `nsec` nanoseconds; `None` for 1,000,000,000 or more of those,
    /// among which are numbers the system takes for "now" and "leave it".
    #[must_use]
    pub const fn new(sec: i64, nsec: u32) -> Option<Self> {
        if nsec < 1_000_000_000 {
            Some(Self { sec, nsec })
        } else {
            None
        }
    }

    /// Seconds since 1970.
    #[must_use]
    pub const fn sec(self) -> i64 {
        self.sec
    }

    /// Nanoseconds, 0 to 999,999,999.
    #[must_use]
    pub const fn nsec(self) -> u32 {
        self.nsec
    }
}

/// Who a local file or folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Identity {
    /// The file system's id, as it was when the sync root was bound (see
    /// [`SyncRoot`](crate::SyncRoot): some file systems give another number after a restart).
    pub fs_id: u64,
    /// The inode number.
    pub inode: u64,
    /// When the inode was created, where the file system says: another birth time is another file
    /// that got a used inode number. On NTFS the number itself is never used again, and this is always the
    /// same.
    pub birth: Option<Timestamp>,
}

/// A regular file as it was at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileState {
    /// Who it is.
    pub identity: Identity,
    /// Its size in bytes.
    pub size: u64,
    /// When its content was last changed, as programs may set it.
    pub mtime: Timestamp,
    /// When anything about it last changed. No program can set it, so it tells an edit that put
    /// the old modification time back; a rename or a change of permissions moves it too.
    pub ctime: Timestamp,
    /// Its permission bits.
    pub mode: u32,
    /// How many names it has (hard links).
    pub links: u32,
}

impl FileState {
    /// Whether it is the same file, untouched since: everything but the permissions and the number
    /// of links is equal (a change of those moves `ctime`).
    ///
    /// Two changes within a hundredth of a second can have the same time (before Linux 6.13, and
    /// on some file systems since). What was read with [`SyncRoot::hash_file`] is safe from that:
    /// it waits first.
    ///
    /// [`SyncRoot::hash_file`]: crate::SyncRoot::hash_file
    #[must_use]
    pub fn is_untouched(&self, earlier: &Self) -> bool {
        self.same_content(earlier) && self.ctime == earlier.ctime
    }

    /// Whether it is the same file with the same size and modification time. What is left to
    /// compare once a rename of ours has moved `ctime`.
    #[must_use]
    pub fn same_content(&self, earlier: &Self) -> bool {
        self.identity == earlier.identity
            && self.size == earlier.size
            && self.mtime == earlier.mtime
    }
}

/// A file's state whose content Asya Drive knows: it was read (hashed, or sent) from beginning to end
/// while it stayed the same, or it is what Asya Drive downloaded, checked and wrote.
///
/// Only this crate makes one, and only such a state belongs in the base as a file's local side. A
/// state a scan or [`look`](crate::SyncRoot::look) gave may already hold an edit nobody has read:
/// stored as synced, that edit would never be uploaded.
///
/// It says what is here, not what the provider has. That of a downloaded file goes into the base
/// once it is placed; that of a file that was edited here only after the provider has confirmed the
/// upload of this very content. Stored before, a failed upload would look done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Synced(FileState);

impl Synced {
    pub(crate) fn new(state: FileState) -> Self {
        Self(state)
    }

    /// The state.
    #[must_use]
    pub fn state(&self) -> &FileState {
        &self.0
    }
}

/// A folder as it was at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FolderState {
    /// Who it is.
    pub identity: Identity,
    /// When a name was last added, removed or changed in it.
    pub mtime: Timestamp,
    /// When anything about it last changed.
    pub ctime: Timestamp,
    /// Its permission bits.
    pub mode: u32,
}

/// What a name on the disk is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Item {
    /// A regular file.
    File(FileState),
    /// A folder.
    Folder(FolderState),
    /// A symbolic link: never followed, never synced.
    Link(Identity),
    /// A socket, a FIFO or a device: never opened, never synced.
    Special(Identity),
}

impl Item {
    /// Who it is.
    #[must_use]
    pub fn identity(&self) -> Identity {
        match self {
            Self::File(state) => state.identity,
            Self::Folder(state) => state.identity,
            Self::Link(identity) | Self::Special(identity) => *identity,
        }
    }

    /// The file's state, when it is a regular file.
    #[must_use]
    pub fn as_file(&self) -> Option<&FileState> {
        match self {
            Self::File(state) => Some(state),
            _ => None,
        }
    }
}

/// What an item must be for an operation to touch it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Expected {
    /// This file, untouched since.
    File(FileState),
    /// This folder; what is in it may have changed.
    Folder(Identity),
}

impl Expected {
    /// Whether `item`, found under the name, is what is expected.
    pub(crate) fn before(&self, item: Option<Item>) -> Result<(), Error> {
        let item = item.ok_or(Error::Changed(Unexpected::Gone))?;
        let (identity, untouched) = match self {
            Self::File(expected) => (
                expected.identity,
                item.as_file()
                    .is_some_and(|state| state.is_untouched(expected)),
            ),
            Self::Folder(identity) => (*identity, matches!(item, Item::Folder(_))),
        };
        if item.identity() != identity {
            Err(Error::Changed(Unexpected::Other))
        } else if untouched {
            Ok(())
        } else {
            Err(Error::Changed(Unexpected::Edited))
        }
    }

    /// Whether `item` is still that, after a rename of ours has moved its `ctime`.
    pub(crate) fn after(&self, item: &Item) -> bool {
        match self {
            Self::File(expected) => item
                .as_file()
                .is_some_and(|state| state.same_content(expected)),
            Self::Folder(identity) => item.identity() == *identity,
        }
    }

    pub(crate) fn identity(&self) -> Identity {
        match self {
            Self::File(state) => state.identity,
            Self::Folder(identity) => *identity,
        }
    }
}

/// How far apart two changes must be for the kernel to give them different times: its clock for
/// this moves at least a hundred times a second; twice that to be sure.
const TICK: Duration = Duration::from_millis(20);

/// Waits until a change made from now on gets a later time than `ctime`. Without it a change right
/// after `ctime` could have the same time, and reading twice would not show it.
pub(crate) fn wait_past(ctime: Timestamp) {
    let Ok(sec) = u64::try_from(ctime.sec) else {
        return;
    };
    let Some(changed) = UNIX_EPOCH.checked_add(Duration::new(sec, ctime.nsec)) else {
        return;
    };
    if let Ok(age) = SystemTime::now().duration_since(changed)
        && let Some(rest) = TICK.checked_sub(age)
    {
        std::thread::sleep(rest);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_has_no_more_than_a_second_of_nanoseconds() {
        assert!(Timestamp::new(0, 999_999_999).is_some());
        assert!(Timestamp::new(i64::MIN, 0).is_some());
        // The last two are UTIME_NOW and UTIME_OMIT.
        for nsec in [1_000_000_000, u32::MAX, 0x3fff_ffff, 0x3fff_fffe] {
            assert_eq!(Timestamp::new(0, nsec), None);
        }
        // Times no clock gives do not stop the program.
        for sec in [i64::MIN, -1, i64::MAX] {
            wait_past(Timestamp::new(sec, 999_999_999).unwrap());
        }
    }
}
