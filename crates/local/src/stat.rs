//! What the system says of an item, before the file system's id is known.

use crate::{
    item::{FileState, FolderState, Identity, Item, Timestamp},
    sys::{Owner, Volume},
};

/// A folder, and when its names last changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Brief {
    volume: Volume,
    inode: u64,
    mtime: Timestamp,
    ctime: Timestamp,
}

/// What kind of thing an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    File,
    Folder,
    Link,
    /// A file whose content is not on this computer: opening it for reading would fetch it. It is
    /// something special, unless the sync root has such files itself
    /// ([`SyncRoot::with_online_only`](crate::SyncRoot::with_online_only)).
    #[cfg_attr(not(windows), allow(dead_code, reason = "only Windows says so"))]
    Elsewhere,
    /// Nothing that is ever opened.
    Special,
}

/// An item as it was at one moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stat {
    pub(crate) volume: Volume,
    pub(crate) shape: Shape,
    pub(crate) inode: u64,
    pub(crate) birth: Option<Timestamp>,
    pub(crate) size: u64,
    pub(crate) mtime: Timestamp,
    pub(crate) ctime: Timestamp,
    pub(crate) mode: u32,
    pub(crate) links: u32,
    /// Whose it is.
    #[cfg_attr(windows, allow(dead_code, reason = "Windows is asked when it matters"))]
    pub(crate) owner: Owner,
}

impl Stat {
    pub(crate) fn identity(&self, fs_id: u64) -> Identity {
        Identity {
            fs_id,
            inode: self.inode,
            birth: self.birth,
        }
    }

    pub(crate) fn file(&self, fs_id: u64) -> FileState {
        FileState {
            identity: self.identity(fs_id),
            size: self.size,
            mtime: self.mtime,
            ctime: self.ctime,
            mode: self.mode,
            links: self.links,
        }
    }

    pub(crate) fn folder(&self, fs_id: u64) -> FolderState {
        FolderState {
            identity: self.identity(fs_id),
            mtime: self.mtime,
            ctime: self.ctime,
            mode: self.mode,
        }
    }

    pub(crate) fn item(&self, fs_id: u64) -> Item {
        match self.shape {
            Shape::File => Item::File(self.file(fs_id)),
            Shape::Folder => Item::Folder(self.folder(fs_id)),
            Shape::Link => Item::Link(self.identity(fs_id)),
            Shape::Elsewhere | Shape::Special => Item::Special(self.identity(fs_id)),
        }
    }

    /// What tells whether a folder's names changed.
    pub(crate) fn brief(&self) -> Brief {
        Brief {
            volume: self.volume,
            inode: self.inode,
            mtime: self.mtime,
            ctime: self.ctime,
        }
    }

    pub(crate) fn is_dir(&self) -> bool {
        self.shape == Shape::Folder
    }

    pub(crate) fn is_file(&self) -> bool {
        self.shape == Shape::File
    }
}
