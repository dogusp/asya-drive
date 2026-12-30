//! The folder on Linux and a Mac: opened once, and everything in it by its name below the open folder.

use std::{
    fs::{DirBuilder, File},
    io::{self, Read as _, Write as _},
    os::unix::fs::DirBuilderExt as _,
    path::Path,
};

use rustix::{
    fd::OwnedFd,
    fs::{AtFlags, FileType, Mode, OFlags},
    process::getuid,
};

use super::Error;

/// The folder's permissions: the user's alone.
const PRIVATE: u32 = 0o700;

/// The open folder.
#[derive(Debug)]
pub struct Folder(OwnedFd);

/// Makes `path` a private folder (0700) and opens it: creates it so, or, when it
/// exists, changes its mode through a descriptor opened without following a symbolic link,
/// after checking it is the user's. Creates the folders above it if needed, private too, as the XDG
/// base directory rules ask, and leaves those that exist as they are.
///
/// # Errors
///
/// [`Error::NotOurs`] when a symbolic link, a file or another user's folder is in its place;
/// [`Error::Io`] when it cannot be made or changed.
pub fn make(path: &Path) -> Result<Folder, Error> {
    let io = |source| Error::Io {
        path: path.to_owned(),
        source,
    };
    if let Some(above) = path.parent() {
        DirBuilder::new()
            .recursive(true)
            .mode(PRIVATE)
            .create(above)
            .map_err(io)?;
    }
    match DirBuilder::new().mode(PRIVATE).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(io(error)),
    }
    let folder = open(path)?;
    let stat = rustix::fs::fstat(&folder.0).map_err(|error| io(error.into()))?;
    // `PRIVATE`; the number has another size on a Mac.
    if Mode::from_raw_mode(stat.st_mode & 0o7777) != Mode::RWXU {
        rustix::fs::fchmod(&folder.0, Mode::RWXU).map_err(|error| io(error.into()))?;
    }
    Ok(folder)
}

/// Opens `path` as it is, without making or changing anything: only a folder of the
/// user's own, never through a symbolic link.
///
/// # Errors
///
/// As [`make`]; [`Error::Io`] with [`io::ErrorKind::NotFound`] when it does not exist.
fn open(path: &Path) -> Result<Folder, Error> {
    let path = path.to_owned();
    let folder = match rustix::fs::open(
        &path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    ) {
        Ok(folder) => folder,
        // A symbolic link (ELOOP) or something that is not a folder (ENOTDIR).
        Err(rustix::io::Errno::LOOP | rustix::io::Errno::NOTDIR) => {
            return Err(Error::NotOurs { path });
        }
        Err(error) => {
            return Err(Error::Io {
                path,
                source: error.into(),
            });
        }
    };
    let stat = rustix::fs::fstat(&folder).map_err(|error| Error::Io {
        path: path.clone(),
        source: error.into(),
    })?;
    if stat.st_uid != getuid().as_raw() {
        return Err(Error::NotOurs { path });
    }
    Ok(Folder(folder))
}

/// Opens `path` as it is, without making or changing anything, for reading what the folder holds: only a folder of
/// the user's own, never through a symbolic link, and none its group or others may write in ([`Error::OthersMayWrite`]), since a file there may have been put there by someone
/// else. [`make`] makes such a folder private again before writing.
///
/// # Errors
///
/// As [`make`], [`Error::Io`] with [`io::ErrorKind::NotFound`] when it does not exist, and
/// [`Error::OthersMayWrite`].
pub fn open_private(path: &Path) -> Result<Folder, Error> {
    let folder = open(path)?;
    let stat = rustix::fs::fstat(&folder.0).map_err(|error| Error::Io {
        path: path.to_owned(),
        source: error.into(),
    })?;
    if stat.st_mode & 0o022 != 0 {
        return Err(Error::OthersMayWrite {
            path: path.to_owned(),
        });
    }
    Ok(folder)
}

impl Folder {
    /// The bytes of the file `name`, `None` when there is none, or why it is not read: it is not a regular file of the
    /// user's own, or larger than `limit`.
    pub(crate) fn read(&self, name: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
        let file = match rustix::fs::openat(
            &self.0,
            name,
            // NONBLOCK: a FIFO in its place must not hang the start.
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY,
            Mode::empty(),
        ) {
            Ok(file) => file,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(rustix::io::Errno::LOOP) => return Err(format!("{name} is a symbolic link")),
            Err(error) => return Err(format!("{name} cannot be opened: {error}")),
        };
        let stat = rustix::fs::fstat(&file).map_err(|error| format!("{name}: {error}"))?;
        if let Some(problem) = refusal(
            FileType::from_raw_mode(stat.st_mode),
            stat.st_uid,
            getuid().as_raw(),
        ) {
            return Err(format!("{name} {problem}"));
        }
        let mut bytes = Vec::new();
        std::fs::File::from(file)
            .take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{name} cannot be read: {error}"))?;
        if bytes.len() as u64 > limit {
            return Err(format!("{name} is larger than {limit} bytes"));
        }
        Ok(Some(bytes))
    }

    /// Puts `bytes` in the file `name`, whole or not at all: a new file that only the user can read is written beside
    /// it, flushed to the disk, and takes its place. When this fails the old one is as it was.
    pub(crate) fn replace(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let temporary = format!(".{name}.{}.tmp", std::process::id());
        // A temporary file left by a crash of a process with the same id.
        match rustix::fs::unlinkat(&self.0, temporary.as_str(), AtFlags::empty()) {
            Ok(()) | Err(rustix::io::Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
        }
        let file = rustix::fs::openat(
            &self.0,
            temporary.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o600),
        )?;
        let written = (|| {
            // The mode asked for is lowered by the umask; make sure it is exactly 0600.
            rustix::fs::fchmod(&file, Mode::from_raw_mode(0o600))?;
            let mut file = File::from(file);
            file.write_all(bytes)?;
            file.sync_all()?;
            rustix::fs::renameat(&self.0, temporary.as_str(), &self.0, name)?;
            Ok::<_, io::Error>(())
        })();
        if written.is_err() {
            let _ = rustix::fs::unlinkat(&self.0, temporary.as_str(), AtFlags::empty());
        }
        written
    }

    /// Flushes the folder itself, so that a file that was replaced stays so when the computer stops at once.
    pub(crate) fn flush(&self) -> io::Result<()> {
        rustix::fs::fsync(&self.0).map_err(Into::into)
    }
}

/// Why the opened file is not read: it is not a regular file, or it belongs to another user
/// than `uid` (a file another user could change, in a folder of ours they cannot write in, can
/// only be a hard link to their file).
fn refusal(file_type: FileType, owner: u32, uid: u32) -> Option<&'static str> {
    if file_type != FileType::RegularFile {
        return Some("is not a regular file");
    }
    if owner != uid {
        return Some("belongs to another user");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_regular_file_of_the_users_own_is_read() {
        assert_eq!(refusal(FileType::RegularFile, 1000, 1000), None);
        assert!(
            refusal(FileType::RegularFile, 0, 1000).is_some_and(|why| why.contains("another user"))
        );
        assert!(refusal(FileType::RegularFile, 1001, 1000).is_some());
        for other in [
            FileType::Fifo,
            FileType::Socket,
            FileType::CharacterDevice,
            FileType::Directory,
        ] {
            assert!(
                refusal(other, 1000, 1000).is_some_and(|why| why.contains("not a regular file"))
            );
        }
    }
}
