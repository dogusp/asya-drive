//! Whether what is in a folder can be moved to the user's trash: asked before a folder becomes a sync
//! folder, so the user is told at once what is missing and how to make it. On Linux by the rules of the
//! freedesktop.org trash specification; on Windows it is the Recycle Bin, on a Mac the Trash.
//!
//! This only looks. It makes no trash and moves nothing: that is the sync engine's own work
//! (`crates/local`), which looks again each time and has the last word.

use std::{
    io,
    path::{Path, PathBuf},
};

pub use crate::sys::trash::trash_of;

/// Where the things of a folder go when they are moved to the trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashOf {
    /// The user's home trash.
    Home,
    /// A trash on the folder's own disk, whose top folder this is.
    Disk(PathBuf),
    /// Nowhere: the folder's disk, whose top folder this is, has no trash of the user's, and the
    /// user may not make one.
    Missing(PathBuf),
    /// Only on Linux. Nowhere: the folder is in a Btrfs subvolume that is not mounted by itself, out of which
    /// nothing can be moved by a rename.
    OutOfReach,
}

/// The nearest folder above `path`, or itself, that is there.
pub(crate) fn nearest(path: &Path) -> io::Result<PathBuf> {
    for folder in path.ancestors() {
        match std::fs::canonicalize(folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            found => return found,
        }
    }
    Err(io::ErrorKind::NotFound.into())
}
