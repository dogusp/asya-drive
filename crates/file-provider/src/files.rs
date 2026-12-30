//! The files of the storage folder, as the system says them. No link is followed.

use std::{
    ffi::OsStr,
    fs::{File, Metadata},
    io,
    os::{
        fd::OwnedFd,
        unix::fs::{MetadataExt as _, PermissionsExt as _},
    },
    path::Path,
    time::UNIX_EPOCH,
};

use asya_drive_engine::FileKey;
use asya_drive_local::{RelPath, Timestamp};
use rustix::{
    fs::{AtFlags, CWD, Mode, OFlags, RenameFlags},
    io::Errno,
};

/// What something is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    File,
    Folder,
    /// A link or a special file: never shown.
    Other,
}

/// An item as it was at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) kind: Kind,
    pub(crate) key: FileKey,
    pub(crate) size: u64,
    pub(crate) modified: Timestamp,
    pub(crate) changed: Timestamp,
    pub(crate) links: u64,
}

fn time(seconds: i64, nanos: i64) -> Timestamp {
    Timestamp::new(seconds, u32::try_from(nanos).unwrap_or(0)).unwrap_or_default()
}

fn born(of: &Metadata) -> Option<Timestamp> {
    match of.created().ok()?.duration_since(UNIX_EPOCH) {
        Ok(since) => Timestamp::new(i64::try_from(since.as_secs()).ok()?, since.subsec_nanos()),
        Err(before) => {
            let before = before.duration();
            let seconds = i64::try_from(before.as_secs()).ok()?;
            match before.subsec_nanos() {
                0 => Timestamp::new(-seconds, 0),
                nanos => Timestamp::new(-seconds - 1, 1_000_000_000 - nanos),
            }
        }
    }
}

impl Seen {
    pub(crate) fn of(what: &Metadata) -> Self {
        let kind = what.file_type();
        Self {
            kind: if kind.is_file() {
                Kind::File
            } else if kind.is_dir() {
                Kind::Folder
            } else {
                Kind::Other
            },
            key: FileKey {
                inode: what.ino(),
                born: born(what),
            },
            size: what.len(),
            modified: time(what.mtime(), what.mtime_nsec()),
            changed: time(what.ctime(), what.ctime_nsec()),
            links: what.nlink(),
        }
    }

    pub(crate) fn of_file(file: &File) -> io::Result<Self> {
        file.metadata().map(|what| Self::of(&what))
    }

    /// Whether it is the same file with the same content. A rename moves `changed`, so that is not compared.
    pub(crate) fn is_as(&self, earlier: &Self) -> bool {
        (self.key, self.size, self.modified) == (earlier.key, earlier.size, earlier.modified)
    }
}

/// The folder `path` below `root`.
pub(crate) fn folder(root: &Path, path: &RelPath) -> io::Result<OwnedFd> {
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut folder = rustix::fs::openat(CWD, root, how, Mode::empty())?;
    for name in path.names() {
        folder = rustix::fs::openat(&folder, name.as_os_str(), how, Mode::empty())?;
    }
    Ok(folder)
}

/// What is at `path`; `None` when nothing is.
pub(crate) fn look(root: &Path, path: &RelPath) -> io::Result<Option<Seen>> {
    let found = (|| {
        if let Some((above, _)) = path.split() {
            folder(root, &above)?;
        }
        std::fs::symlink_metadata(root.join(path.as_path()))
    })();
    match found {
        Ok(what) => Ok(Some(Seen::of(&what))),
        Err(error) if is_absent(&error) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Nothing is there, or what should be a folder on the way is none.
fn is_absent(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Does `change` to an open file, also when its user made it read-only: its permission is there again afterwards.
pub(crate) fn although_read_only<T>(
    file: &File,
    change: impl Fn() -> rustix::io::Result<T>,
) -> rustix::io::Result<T> {
    match change() {
        Err(Errno::ACCESS | Errno::PERM) => {
            let mode = Mode::from_raw_mode(rustix::fs::fstat(file)?.st_mode);
            if mode.contains(Mode::WUSR) {
                return Err(Errno::ACCESS);
            }
            rustix::fs::fchmod(file, mode | Mode::WUSR)?;
            let done = change();
            rustix::fs::fchmod(file, mode)?;
            done
        }
        done => done,
    }
}

/// Opens the file `path` for writing, also when its user made it read-only.
pub(crate) fn open_to_write(root: &Path, path: &RelPath) -> io::Result<File> {
    match open(root, path, true) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            let file = open(root, path, false)?;
            let again = || {
                open(root, path, true)
                    .map_err(|error| Errno::from_io_error(&error).unwrap_or(Errno::IO))
            };
            let writable = although_read_only(&file, again)?;
            // The way led to the same file twice.
            if Seen::of_file(&writable)?.key == Seen::of_file(&file)?.key {
                Ok(writable)
            } else {
                Err(io::ErrorKind::NotFound.into())
            }
        }
        opened => opened,
    }
}

/// Opens the file `path`, for writing too if `write`. It waits for nobody.
pub(crate) fn open(root: &Path, path: &RelPath, write: bool) -> io::Result<File> {
    let (above, name) = path.split().ok_or(io::ErrorKind::IsADirectory)?;
    let above = folder(root, &above)?;
    let access = if write { OFlags::RDWR } else { OFlags::RDONLY };
    let how = access | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = File::from(rustix::fs::openat(
        &above,
        name.as_os_str(),
        how,
        Mode::empty(),
    )?);
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    }
}

/// Deletes what is at `path` with all that is in it, also what was locked or made read-only.
pub(crate) fn delete(path: &Path) -> io::Result<()> {
    let remove = || {
        if std::fs::symlink_metadata(path)?.is_dir() {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        }
    };
    match remove() {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            unlock(path);
            remove()
        }
        done => done,
    }
}

/// Lets what is at `path` be changed, and all that is in it. What cannot be unlocked is met when it is deleted.
fn unlock(path: &Path) {
    let _ = clear_flags(path);
    let Ok(what) = std::fs::symlink_metadata(path) else {
        return;
    };
    if !what.is_dir() {
        return;
    }
    let mode = what.permissions().mode() | 0o700;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        unlock(&entry.path());
    }
}

/// Takes the flags from a file or folder: "Locked" in Finder is one, and nothing locked can be renamed or deleted.
#[cfg(target_os = "macos")]
pub(crate) fn clear_flags(path: &Path) -> io::Result<()> {
    crate::macos::times::clear_flags(path)
}

/// Other systems have none that a user sets.
#[cfg(not(target_os = "macos"))]
#[allow(clippy::unnecessary_wraps, reason = "macOS' can fail")]
fn clear_flags(_: &Path) -> io::Result<()> {
    Ok(())
}

/// One name in an open folder.
#[derive(Debug, Clone, Copy)]
pub(crate) struct At<'a>(pub(crate) &'a OwnedFd, pub(crate) &'a OsStr);

/// Gives `from` the name `to`, which nothing may have. Where the disk takes two spellings for one name, an item can be
/// given the other one.
pub(crate) fn rename_new(from: At<'_>, to: At<'_>) -> io::Result<()> {
    match rustix::fs::renameat_with(from.0, from.1, to.0, to.1, RenameFlags::NOREPLACE) {
        Err(Errno::EXIST) if is_one_entry(from, to)? => {
            rustix::fs::renameat(from.0, from.1, to.0, to.1).map_err(Into::into)
        }
        done => done.map_err(Into::into),
    }
}

/// Whether both are the only name of one file or folder, spelled in two ways.
fn is_one_entry(from: At<'_>, to: At<'_>) -> io::Result<bool> {
    let look = |at: At<'_>| rustix::fs::statat(at.0, at.1, AtFlags::SYMLINK_NOFOLLOW);
    let folder = |of: &OwnedFd| rustix::fs::fstat(of).map(|stat| (stat.st_dev, stat.st_ino));
    if from.1 == to.1 || folder(from.0)? != folder(to.0)? {
        return Ok(false);
    }
    let (old, new) = (look(from)?, look(to)?);
    let is_folder = rustix::fs::FileType::from_raw_mode(old.st_mode).is_dir();
    // A second name of the same file is another entry, and it would go.
    Ok((old.st_dev, old.st_ino) == (new.st_dev, new.st_ino) && (is_folder || old.st_nlink == 1))
}

/// Lets the two change places, in one step.
pub(crate) fn exchange(one: At<'_>, other: At<'_>) -> io::Result<()> {
    rustix::fs::renameat_with(one.0, one.1, other.0, other.1, RenameFlags::EXCHANGE)
        .map_err(Into::into)
}

/// Writes the names of a folder to the disk.
#[cfg(target_os = "macos")]
pub(crate) fn sync(folder: &OwnedFd) -> io::Result<()> {
    // `fsync` alone leaves them in the disk's own memory here. A disk that knows no more than that gets it.
    rustix::fs::fcntl_fullfsync(folder)
        .or_else(|_| rustix::fs::fsync(folder))
        .map_err(Into::into)
}

/// Writes the names of a folder to the disk.
#[cfg(not(target_os = "macos"))]
pub(crate) fn sync(folder: &OwnedFd) -> io::Result<()> {
    rustix::fs::fsync(folder).map_err(Into::into)
}

/// Gives an open file the time `modified`, and leaves the time it was made, by which a file is known.
#[cfg(target_os = "macos")]
pub(crate) fn date(file: &File, modified: Timestamp) -> io::Result<()> {
    crate::macos::times::set_modified(file, modified)
}

/// Gives an open file the time `modified`.
#[cfg(not(target_os = "macos"))]
pub(crate) fn date(file: &File, modified: Timestamp) -> io::Result<()> {
    use rustix::fs::{Timespec, Timestamps, UTIME_OMIT};

    let times = Timestamps {
        last_access: Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_OMIT,
        },
        last_modification: Timespec {
            tv_sec: modified.sec(),
            tv_nsec: modified.nsec().into(),
        },
    };
    rustix::fs::futimens(file, &times).map_err(Into::into)
}
