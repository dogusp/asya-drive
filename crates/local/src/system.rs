//! The words in which each system's own part answers.

use crate::sys::Lease;

/// For whom a new folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum For {
    /// With the permissions any new folder of the user's gets there.
    AsUsual,
    TheUserAlone,
}

/// What a folder's list of names says of one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum What {
    #[cfg_attr(
        target_os = "macos",
        allow(dead_code, reason = "each is looked at there")
    )]
    Folder,
    Other,
    Unknown,
}

/// The room of a disk, in bytes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Room {
    pub(crate) all: u64,
    /// For this user.
    pub(crate) free: u64,
}

/// What a file system is to Asya Drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// It has inodes that stay, birth times, and renames that replace nothing. Whether its id
    /// (`f_fsid` on Linux) is made from something on the disk, or is the device number, which can be
    /// another after a restart.
    Good { stable_id: bool },
    /// In memory: gone after a restart.
    #[cfg_attr(windows, allow(dead_code, reason = "Windows has none of its own"))]
    Volatile,
    /// On another machine, or served by a program: changes made elsewhere are not seen.
    Remote,
    /// Its inodes or names are not what Asya Drive needs.
    Unsuitable,
}

/// A mounted file system.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FileSystem {
    pub(crate) kind: Kind,
    pub(crate) name: &'static str,
    pub(crate) id: u64,
}

/// What asking for a lease gave.
#[derive(Debug)]
#[cfg_attr(target_os = "macos", allow(dead_code, reason = "macOS gives none"))]
pub(crate) enum Asked {
    Held(Lease),
    /// A program has the file open for writing.
    InUse,
    /// The file system or the system gives no leases on it.
    Impossible,
}
