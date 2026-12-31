//! The calls Linux and macOS have in common, on open files and folders and on what is directly in one.

use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::fs::FileExt as _,
    },
    path::{Path, PathBuf},
};

use rustix::{
    fs::{Access, AtFlags, Mode, OFlags, RenameFlags},
    io::Errno,
};

use crate::{
    name::Name,
    system::{For, Room},
};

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

pub(crate) fn create_folder(dir: impl AsFd, name: &Name, whose: For) -> Result<(), Errno> {
    let mode = match whose {
        For::AsUsual => Mode::from_raw_mode(0o777),
        For::TheUserAlone => Mode::RWXU,
    };
    rustix::fs::mkdirat(dir, name.as_os_str(), mode)
}

/// Takes the write permission of `file` away from everybody, or gives its owner theirs back; whether that changed anything.
pub(crate) fn let_write(file: impl AsFd, may_write: bool) -> Result<bool, Errno> {
    let mode = Mode::from_raw_mode(rustix::fs::fstat(&file)?.st_mode);
    let wanted = if may_write {
        mode | Mode::WUSR
    } else {
        mode - (Mode::WUSR | Mode::WGRP | Mode::WOTH)
    };
    if wanted == mode {
        return Ok(false);
    }
    rustix::fs::fchmod(file, wanted)?;
    Ok(true)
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

pub(crate) fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    file.read_at(buffer, offset)
}

pub(crate) fn write_all_at(file: &File, piece: &[u8], offset: u64) -> io::Result<()> {
    file.write_all_at(piece, offset)
}

fn room_of(disk: &rustix::fs::StatVfs) -> Room {
    let bytes = |blocks: u64| blocks.saturating_mul(disk.f_frsize);
    Room {
        all: bytes(disk.f_blocks),
        free: bytes(disk.f_bavail),
    }
}

pub(crate) fn room(at: impl AsFd) -> Result<Room, Errno> {
    rustix::fs::fstatvfs(at).map(|room| room_of(&room))
}

/// The room of the disk that `path` is on, whether the user may read there or not.
pub(crate) fn room_at(path: &Path) -> Result<Room, Errno> {
    rustix::fs::statvfs(path).map(|room| room_of(&room))
}

/// The number of the file system a folder is on; `None` for a link and for anything else.
pub(crate) fn device_at(path: &Path) -> Option<u64> {
    let found = path.symlink_metadata().ok()?;
    found
        .is_dir()
        .then(|| std::os::unix::fs::MetadataExt::dev(&found))
}

/// Whether nobody keeps the user from reading what is at `path`.
pub(crate) fn may_read(path: &Path) -> bool {
    rustix::fs::access(path, Access::READ_OK) != Err(Errno::ACCESS)
}

/// The path of what is there, free of links.
pub(crate) fn resolved(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}

/// Where the names of a file's two versions change places in more than one step, what the old one is called
/// between them. Here it is one step.
pub(crate) fn aside(_temp: &Name) -> Option<Name> {
    None
}

/// The temporary name that `name` was made from by [`aside`], or itself.
pub(crate) fn without_aside(name: &OsStr) -> &OsStr {
    name
}

/// Whether the user may add, remove and rename what is in the open `folder`.
pub(crate) fn can_change(folder: impl AsFd) -> bool {
    let access = Access::WRITE_OK | Access::EXEC_OK;
    rustix::fs::accessat(folder, c".", access, AtFlags::EACCESS).is_ok()
}
