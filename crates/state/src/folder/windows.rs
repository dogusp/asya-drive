//! The state folder on Windows. The folder is held open without letting others rename or remove it, so
//! its path leads to it as long as this lives, and paths below it are as good as a descriptor.

use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io,
    os::windows::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
};

use asya_drive_portable::windows::{
    file_id, is_remote, leads_elsewhere, open_private_folder, rename_new,
};

use super::Entry;
use crate::error::Error;

/// `FILE_FLAG_OPEN_REPARSE_POINT` of `winbase.h`: a link is opened itself, not what it leads to.
const OPEN_LINK_ITSELF: u32 = 0x0020_0000;
/// `FILE_FLAG_BACKUP_SEMANTICS`: folders can be opened too.
const OPEN_FOLDERS: u32 = 0x0200_0000;

/// An open state folder.
#[derive(Debug)]
pub(crate) struct Folder {
    folder: File,
    path: PathBuf,
}

/// An exclusive lock on a file of the folder, held until dropped (or until the process ends).
#[derive(Debug)]
pub(crate) struct Lock {
    file: File,
}

impl Drop for Lock {
    fn drop(&mut self) {
        // Windows lets go of it some time after the file is closed; this does it now. Where it fails,
        // closing the file is what is left to do.
        let _ = self.file.unlock();
    }
}

impl Folder {
    /// Makes the folder if needed, and its parents too, resolves the way to it once, and opens it
    /// without following a link, after checking it is the user's own; closes it to everybody else
    /// when it is not.
    pub(crate) fn open(path: &Path) -> Result<Self, Error> {
        let fail = |what, source| Error::Io {
            what,
            path: path.to_owned(),
            source,
        };
        let not_ours = || Error::NotOurs {
            path: path.to_owned(),
        };
        let name = path.file_name().ok_or_else(not_ours)?;
        let parent = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent,
            _ => Path::new("."),
        };
        fs::create_dir_all(parent).map_err(|error| fail("create", error))?;
        let path = parent
            .canonicalize()
            .map_err(|error| fail("open", error))?
            .join(name);
        match fs::create_dir(&path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                return Err(fail("create", error));
            }
            _ => {}
        }
        let folder = open_private_folder(&path)
            .map_err(|error| fail("open", error))?
            .ok_or_else(not_ours)?;
        Ok(Self { folder, path })
    }

    /// Whether the folder is on a file system that other machines may write to, or that cannot
    /// be told from one.
    #[allow(
        clippy::unnecessary_wraps,
        reason = "the same shape as on the other systems"
    )]
    pub(crate) fn is_remote(&self) -> Result<bool, Error> {
        Ok(is_remote(&self.folder))
    }

    /// Whether the path of `name` leads into the very folder that is held open.
    pub(crate) fn holds(&self, name: &str) -> Result<bool, Error> {
        let read = |error| self.io_error("read", name, error);
        fs::symlink_metadata(self.file(name)).map_err(read)?;
        let by_path = OpenOptions::new()
            .access_mode(0)
            .custom_flags(OPEN_FOLDERS | OPEN_LINK_ITSELF)
            .open(&self.path)
            .map_err(read)?;
        Ok(file_id(&by_path).map_err(read)? == file_id(&self.folder).map_err(read)?)
    }

    /// Takes the exclusive lock of `name`, creating the file when needed; `None` when another
    /// process, or another lock of this one, has it. It ends with the process however that ends.
    pub(crate) fn lock(&self, name: &str) -> Result<Option<Lock>, Error> {
        let fail = |error| self.io_error("lock", name, error);
        loop {
            // Refuses a link or a folder under the name.
            self.entry(name)?;
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .custom_flags(OPEN_LINK_ITSELF)
                .open(self.file(name))
                .map_err(fail)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(error)) => return Err(fail(error)),
            }
            let lock = Lock { file };
            // An account's removal deletes the file while it holds the lock: a lock on a file
            // that is no longer there keeps nobody out.
            let now = OpenOptions::new()
                .access_mode(0)
                .custom_flags(OPEN_LINK_ITSELF)
                .open(self.file(name));
            match now {
                Ok(now) if file_id(&now).map_err(fail)? == file_id(&lock.file).map_err(fail)? => {
                    return Ok(Some(lock));
                }
                Ok(_) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(fail(error)),
            }
        }
    }

    /// The names in the folder that begin with `prefix`.
    pub(crate) fn names(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let fail = |source| Error::Io {
            what: "read",
            path: self.path.clone(),
            source,
        };
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.path).map_err(fail)? {
            // Ours are all ASCII.
            if let Ok(name) = entry.map_err(fail)?.file_name().into_string()
                && name.starts_with(prefix)
            {
                names.push(name);
            }
        }
        Ok(names)
    }

    /// The path of `name` in the folder.
    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn io_error(&self, what: &'static str, name: &str, source: io::Error) -> Error {
        Error::Io {
            what,
            path: self.file(name),
            source,
        }
    }

    /// What `name` is. A link, a folder or a file that a cloud's program keeps away is
    /// [`Error::NotOurs`]. Who may read a file is what the folder says.
    pub(crate) fn entry(&self, name: &str) -> Result<Entry, Error> {
        match fs::symlink_metadata(self.file(name)) {
            Ok(about) if about.is_file() && !leads_elsewhere(&about) => Ok(Entry::File),
            Ok(_) => Err(Error::NotOurs {
                path: self.file(name),
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Entry::Absent),
            Err(error) => Err(self.io_error("read", name, error)),
        }
    }

    /// Creates `name`, which must not exist, as an empty file.
    pub(crate) fn create_new(&self, name: &str) -> Result<(), Error> {
        File::create_new(self.file(name))
            .map(drop)
            .map_err(|error| self.io_error("create", name, error))
    }

    /// Flushes `name`'s content to the disk.
    pub(crate) fn sync_file(&self, name: &str) -> Result<(), Error> {
        // Windows does this only for who may write.
        OpenOptions::new()
            .write(true)
            .custom_flags(OPEN_LINK_ITSELF)
            .open(self.file(name))
            .and_then(|file| file.sync_all())
            .map_err(|error| self.io_error("sync", name, error))
    }

    /// Removes `name` if it is there. Only for names that are ours alone: a database still being
    /// created, the oldest copies set aside, a removed account's files.
    pub(crate) fn remove_ours(&self, name: &str) -> Result<(), Error> {
        match fs::remove_file(self.file(name)) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                Err(self.io_error("remove", name, error))
            }
            _ => Ok(()),
        }
    }

    /// Renames `from` to `to`, never replacing anything: `Ok(false)` when `to` exists, and
    /// `Ok(true)` only when `from` was renamed. Windows does both in one step.
    pub(crate) fn rename_new(&self, from: &str, to: &str) -> Result<bool, Error> {
        rename_new(&self.file(from), &self.file(to))
            .map_err(|error| self.io_error("rename", from, error))
    }

    /// Whether `a` and `b` are two names of one file, as a rename that was cut short leaves them where
    /// it takes two steps. Here it takes one.
    #[allow(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "the same shape as on the other systems"
    )]
    pub(crate) fn is_one_file(&self, _a: &str, _b: &str) -> Result<bool, Error> {
        Ok(false)
    }

    /// Whether there is a `name`, or one with one of `suffixes` after it.
    pub(crate) fn is_taken(&self, name: &str, suffixes: &[&str]) -> Result<bool, Error> {
        for suffix in std::iter::once(&"").chain(suffixes) {
            let name = format!("{name}{suffix}");
            match fs::symlink_metadata(self.file(&name)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Ok(_) => return Ok(true),
                Err(error) => return Err(self.io_error("read", &name, error)),
            }
        }
        Ok(false)
    }

    /// Flushes the folder's entries (a rename) to the disk. Windows has no such call for a folder: a
    /// rename returns only when the disk has it, and NTFS writes what is made and removed into its own
    /// log.
    #[allow(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "the same shape as on the other systems"
    )]
    pub(crate) fn sync(&self) -> Result<(), Error> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_folder_stays_where_it_is_while_it_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(&dir.path().join("a/b/state")).unwrap();
        folder.create_new("x").unwrap();
        assert!(folder.holds("x").unwrap());
        assert!(folder.holds("y").is_err());
        // Neither it nor the one above it can be swapped for another.
        assert!(fs::rename(dir.path().join("a/b/state"), dir.path().join("state")).is_err());
        assert!(fs::rename(dir.path().join("a"), dir.path().join("c")).is_err());
        drop(folder);
        fs::rename(dir.path().join("a"), dir.path().join("c")).unwrap();
    }

    #[test]
    fn only_a_file_is_ours() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(&dir.path().join("state")).unwrap();
        fs::create_dir(folder.file("folder")).unwrap();
        assert!(matches!(folder.entry("folder"), Err(Error::NotOurs { .. })));
        folder.create_new("x").unwrap();
        assert_eq!(folder.entry("x").unwrap(), Entry::File);
        assert_eq!(folder.entry("y").unwrap(), Entry::Absent);
        folder.sync_file("x").unwrap();
        assert!(!folder.is_remote().unwrap());
    }
}
