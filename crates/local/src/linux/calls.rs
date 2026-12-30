//! The calls on open files and folders, and on what is directly in one.

use std::{
    ffi::OsStr,
    fs::File,
    io,
    mem::MaybeUninit,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{ffi::OsStrExt as _, fs::FileExt as _},
    },
    path::Path,
};

use rustix::{
    fs::{
        Access, AtFlags, FileType, Mode, OFlags, RawDir, RawDirEntry, RenameFlags, Timespec,
        Timestamps,
    },
    io::Errno,
};

use super::{
    beneath::readable,
    people::Groups,
    stat::{Stat, proc_path},
};
use crate::{item::Timestamp, name::Name};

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

/// Opens a folder that must be there, following no link at its end.
pub(crate) fn open_folder(path: &Path) -> Result<OwnedFd, Errno> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::open(path, flags, Mode::empty())
}

/// Opens a folder, wherever a link leads.
pub(crate) fn open_through_links(path: &Path) -> Result<OwnedFd, Errno> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NONBLOCK;
    rustix::fs::open(path, flags, Mode::empty())
}

/// The folder `name` in `dir`, as a place to work from.
pub(crate) fn folder_at(dir: impl AsFd, name: &Name) -> Result<OwnedFd, Errno> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name.as_os_str(), flags, Mode::empty())
}

/// Opens what should be a regular file: never through a link, never waiting on a FIFO that took its
/// place.
pub(crate) fn open_regular(dir: impl AsFd, name: &OsStr) -> Result<OwnedFd, Errno> {
    let flags =
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name, flags, Mode::empty())
}

pub(crate) fn open_to_write(dir: impl AsFd, name: &Name) -> Result<File, Errno> {
    let flags = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name.as_os_str(), flags, Mode::empty()).map(File::from)
}

/// Creates the empty file `name`, which nothing has, for the user alone.
pub(crate) fn create_new(dir: impl AsFd, name: &Name) -> Result<File, Errno> {
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name.as_os_str(), flags, Mode::RUSR | Mode::WUSR).map(File::from)
}

/// The same file, open for reading only.
pub(crate) fn only_for_reading(file: &File) -> Result<File, Errno> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC;
    rustix::fs::open(proc_path(file), flags, Mode::empty()).map(File::from)
}

pub(crate) fn create_folder(dir: impl AsFd, name: &Name, whose: For) -> Result<(), Errno> {
    let mode = match whose {
        For::AsUsual => Mode::from_raw_mode(0o777),
        For::TheUserAlone => Mode::RWXU,
    };
    rustix::fs::mkdirat(dir, name.as_os_str(), mode)
}

/// Removes the file `name`.
pub(crate) fn remove(dir: impl AsFd, name: &Name) -> Result<(), Errno> {
    rustix::fs::unlinkat(dir, name.as_os_str(), AtFlags::empty())
}

/// Renames `old` in `from` to `new` in `to`, replacing nothing.
pub(crate) fn rename_new(
    from: impl AsFd,
    old: &Name,
    to: impl AsFd,
    new: &OsStr,
) -> Result<(), Errno> {
    rustix::fs::renameat_with(from, old.as_os_str(), to, new, RenameFlags::NOREPLACE)
}

/// Exchanges two names of one folder.
pub(crate) fn exchange(folder: impl AsFd, one: &Name, two: &Name) -> Result<(), Errno> {
    let folder = folder.as_fd();
    rustix::fs::renameat_with(
        folder,
        one.as_os_str(),
        folder,
        two.as_os_str(),
        RenameFlags::EXCHANGE,
    )
}

/// Writes a file to the disk.
pub(crate) fn sync_file(file: impl AsFd) -> Result<(), Errno> {
    rustix::fs::fsync(file)
}

/// Writes a file's content to the disk, and what is needed to read it.
pub(crate) fn sync_content(file: impl AsFd) -> Result<(), Errno> {
    rustix::fs::fdatasync(file)
}

/// Writes a folder's names to the disk. A folder that may be changed but not read cannot be opened
/// for that, so then the whole file system, that of `root`, is written.
pub(crate) fn sync_names(folder: impl AsFd, root: impl AsFd) -> Result<(), Errno> {
    match readable(folder) {
        Ok(folder) => rustix::fs::fsync(folder),
        Err(Errno::ACCESS) => rustix::fs::syncfs(root),
        Err(errno) => Err(errno),
    }
}

pub(crate) fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    file.read_at(buffer, offset)
}

pub(crate) fn write_all_at(file: &File, piece: &[u8], offset: u64) -> io::Result<()> {
    file.write_all_at(piece, offset)
}

/// Gives a file its modification time, and leaves the others.
pub(crate) fn set_modified(file: &File, modified: Timestamp) -> Result<(), Errno> {
    let times = Timestamps {
        last_access: Timespec {
            tv_sec: 0,
            tv_nsec: rustix::fs::UTIME_OMIT,
        },
        last_modification: Timespec {
            tv_sec: modified.sec(),
            tv_nsec: modified.nsec().into(),
        },
    };
    rustix::fs::futimens(file, &times)
}

pub(crate) fn room(at: impl AsFd) -> Result<Room, Errno> {
    let room = rustix::fs::fstatvfs(at)?;
    let bytes = |blocks: u64| blocks.saturating_mul(room.f_frsize);
    Ok(Room {
        all: bytes(room.f_blocks),
        free: bytes(room.f_bavail),
    })
}

/// The longest name the file system takes, in bytes.
pub(crate) fn name_max(folder: impl AsFd) -> Result<usize, Errno> {
    let most = rustix::fs::fstatvfs(folder)?.f_namemax;
    Ok(usize::try_from(most).unwrap_or(usize::MAX))
}

/// Whether the user may add, remove and rename what is in the open `folder`.
pub(crate) fn can_change(folder: impl AsFd) -> bool {
    let access = Access::WRITE_OK | Access::EXEC_OK;
    rustix::fs::accessat(folder, c".", access, AtFlags::EACCESS).is_ok()
}

/// Whether somebody other than the user and `root` can write to the open `item`.
pub(crate) fn others_can_write(item: impl AsFd, stat: &Stat) -> Result<bool, Errno> {
    Groups::read().others_can_write(stat, &proc_path(item))
}

/// Where the names are read into.
#[derive(Default)]
pub(crate) struct NamesBuffer(Vec<MaybeUninit<u8>>);

impl NamesBuffer {
    pub(crate) fn new() -> Self {
        Self(vec![MaybeUninit::uninit(); 64 * 1024])
    }
}

/// Reads the names in an open folder, one after the other; `.` and `..` are among them.
pub(crate) struct Names<'a>(RawDir<'a, &'a OwnedFd>);

impl<'a> Names<'a> {
    pub(crate) fn new(folder: &'a OwnedFd, buffer: &'a mut NamesBuffer) -> Self {
        Self(RawDir::new(folder, &mut buffer.0))
    }

    pub(crate) fn next(&mut self) -> Option<Result<Entry<'_>, Errno>> {
        self.0.next().map(|entry| entry.map(Entry))
    }
}

/// One name of a folder.
pub(crate) struct Entry<'a>(RawDirEntry<'a>);

impl Entry<'_> {
    pub(crate) fn name(&self) -> &OsStr {
        OsStr::from_bytes(self.0.file_name().to_bytes())
    }

    pub(crate) fn what(&self) -> What {
        match self.0.file_type() {
            FileType::Directory => What::Folder,
            FileType::Unknown => What::Unknown,
            _ => What::Other,
        }
    }
}
