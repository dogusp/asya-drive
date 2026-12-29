//! The state folder on Linux and macOS: everything goes through its descriptor.

use std::{
    os::fd::OwnedFd,
    path::{Path, PathBuf},
};

use rustix::{
    fs::{AtFlags, FileType, FlockOperation, Mode, OFlags, RawMode, RenameFlags},
    io::Errno,
};

use super::{Entry, volume};
use crate::{
    error::Error,
    steps::{may_check, may_link, step},
};

/// The permissions of the state folder: the user's alone.
const FOLDER_MODE: RawMode = 0o700;
/// The same of the folders on the way to it that are made.
const PARENTS_MODE: u32 = 0o700;
/// The permissions of every file in it.
const FILE_MODE: RawMode = 0o600;

/// An open state folder.
#[derive(Debug)]
pub(crate) struct Folder {
    fd: OwnedFd,
    path: PathBuf,
}

/// An exclusive lock on a file of the folder, held until dropped (or until the process ends).
#[derive(Debug)]
pub(crate) struct Lock {
    file: OwnedFd,
}

/// Closing the file is not enough: a program that is being started has a copy of it until it runs, and the
/// lock would last as long as that.
impl Drop for Lock {
    fn drop(&mut self) {
        // Where this fails, closing the file is what is left to do.
        let _ = rustix::fs::flock(&self.file, FlockOperation::Unlock);
    }
}

/// Whether a folder with this owner and mode can hold the state folder of `user`. A sticky folder
/// lets nobody rename what is another's, so it is safe however open it is. One its group may write
/// to is not refused: with the common umask 002 every folder is, for the user's own group.
fn parent_is_safe(owner: u32, mode: RawMode, user: u32) -> bool {
    let anyone_may_write = mode & 0o002 != 0;
    let sticky = mode & 0o1000 != 0;
    (owner == user || owner == 0) && (!anyone_may_write || sticky)
}

impl Folder {
    /// Makes the folder if needed (0700, and its parents too, as the XDG base directory rules
    /// ask), resolves the way to it once, and opens it without following a symbolic link, after
    /// checking it is the user's own; makes it 0700 when it is not.
    ///
    /// The parent must belong to the user or to root, and not be one where anybody may rename
    /// what others put there; otherwise the folder could be swapped after it was checked.
    pub(crate) fn open(path: &Path) -> Result<Self, Error> {
        let io_error = |what, source| Error::Io {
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
        std::os::unix::fs::DirBuilderExt::mode(
            std::fs::DirBuilder::new().recursive(true),
            PARENTS_MODE,
        )
        .create(parent)
        .map_err(|error| io_error("create", error))?;
        let parent = parent
            .canonicalize()
            .map_err(|error| io_error("open", error))?;
        let user = rustix::process::geteuid().as_raw();
        let directory = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let parent_fd = rustix::fs::open(&parent, directory, Mode::empty())
            .map_err(|error| io_error("open", error.into()))?;
        let stat = rustix::fs::fstat(&parent_fd).map_err(|error| io_error("read", error.into()))?;
        if !parent_is_safe(stat.st_uid, stat.st_mode, user) {
            return Err(Error::NotOurs { path: parent });
        }
        match rustix::fs::mkdirat(&parent_fd, name, Mode::from_raw_mode(FOLDER_MODE)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(error) => return Err(io_error("create", error.into())),
        }
        let fd = match rustix::fs::openat(&parent_fd, name, directory, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(not_ours()),
            Err(error) => return Err(io_error("open", error.into())),
        };
        let stat = rustix::fs::fstat(&fd).map_err(|error| io_error("read", error.into()))?;
        if stat.st_uid != user {
            return Err(not_ours());
        }
        if stat.st_mode & 0o7777 != FOLDER_MODE {
            rustix::fs::fchmod(&fd, Mode::from_raw_mode(FOLDER_MODE))
                .map_err(|error| io_error("create", error.into()))?;
        }
        Ok(Self {
            fd,
            path: parent.join(name),
        })
    }

    /// Whether the folder is on a file system that other machines may write to, or that cannot
    /// be told from one.
    pub(crate) fn is_remote(&self) -> Result<bool, Error> {
        volume::is_remote(&self.fd).map_err(|error| Error::Io {
            what: "read",
            path: self.path.clone(),
            source: error.into(),
        })
    }

    /// Whether the path of `name` leads to the very file the folder's descriptor shows: the way
    /// to the folder was not changed since it was resolved.
    pub(crate) fn holds(&self, name: &str) -> Result<bool, Error> {
        let read = |stat: Result<rustix::fs::Stat, Errno>| {
            stat.map(|stat| (stat.st_dev, stat.st_ino))
                .map_err(|error| self.io_error("read", name, error))
        };
        let by_folder = read(rustix::fs::statat(
            &self.fd,
            name,
            AtFlags::SYMLINK_NOFOLLOW,
        ))?;
        let by_path = read(rustix::fs::lstat(self.file(name)))?;
        Ok(by_folder == by_path)
    }

    /// Takes the exclusive lock of `name`, creating the file when needed; `None` when another
    /// process, or another lock of this one, has it. (`flock`: it goes with the open file, so it
    /// ends with the process however that ends; NFS passes it on to the server.)
    pub(crate) fn lock(&self, name: &str) -> Result<Option<Lock>, Error> {
        loop {
            // Refuses a link, a special file or another user's file under the name.
            self.entry(name)?;
            let file = rustix::fs::openat(
                &self.fd,
                name,
                OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(FILE_MODE),
            )
            .map_err(|error| self.io_error("lock", name, error))?;
            match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {}
                Err(Errno::WOULDBLOCK) => return Ok(None),
                Err(Errno::INTR) => continue,
                Err(error) => return Err(self.io_error("lock", name, error)),
            }
            // An account's removal deletes the file while it holds the lock: a lock on a file
            // that is no longer there keeps nobody out.
            let locked =
                rustix::fs::fstat(&file).map_err(|error| self.io_error("lock", name, error))?;
            match rustix::fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(now) if (now.st_dev, now.st_ino) == (locked.st_dev, locked.st_ino) => {
                    return Ok(Some(Lock { file }));
                }
                Ok(_) | Err(Errno::NOENT) => {}
                Err(error) => return Err(self.io_error("lock", name, error)),
            }
        }
    }

    /// The names in the folder that begin with `prefix`.
    pub(crate) fn names(&self, prefix: &str) -> Result<Vec<String>, Error> {
        let fail = |error: Errno| Error::Io {
            what: "read",
            path: self.path.clone(),
            source: error.into(),
        };
        let mut names = Vec::new();
        for entry in rustix::fs::Dir::read_from(&self.fd).map_err(fail)? {
            let entry = entry.map_err(fail)?;
            // Ours are all ASCII.
            if let Ok(name) = entry.file_name().to_str()
                && name.starts_with(prefix)
            {
                names.push(name.to_owned());
            }
        }
        Ok(names)
    }

    /// The path of `name` in the folder.
    pub(crate) fn file(&self, name: &str) -> PathBuf {
        self.path.join(name)
    }

    fn io_error(&self, what: &'static str, name: &str, error: Errno) -> Error {
        Error::Io {
            what,
            path: self.file(name),
            source: error.into(),
        }
    }

    /// What `name` is. A link, a folder, a special file or another user's file is
    /// [`Error::NotOurs`]; a file of ours that others could read is made 0600.
    pub(crate) fn entry(&self, name: &str) -> Result<Entry, Error> {
        // Looked at without opening it: opening a special file can have effects of its own.
        let stat = match rustix::fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(Errno::NOENT) => return Ok(Entry::Absent),
            Err(error) => return Err(self.io_error("read", name, error)),
        };
        let ours = |stat: &rustix::fs::Stat| {
            FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                && stat.st_uid == rustix::process::geteuid().as_raw()
        };
        if !ours(&stat) {
            return Err(Error::NotOurs {
                path: self.file(name),
            });
        }
        if stat.st_mode & 0o7777 != FILE_MODE {
            let file = rustix::fs::openat(
                &self.fd,
                name,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|error| self.io_error("open", name, error))?;
            let opened =
                rustix::fs::fstat(&file).map_err(|error| self.io_error("read", name, error))?;
            // The same file as the one looked at, still a regular file of ours.
            if !ours(&opened) || (opened.st_dev, opened.st_ino) != (stat.st_dev, stat.st_ino) {
                return Err(Error::NotOurs {
                    path: self.file(name),
                });
            }
            rustix::fs::fchmod(&file, Mode::from_raw_mode(FILE_MODE))
                .map_err(|error| self.io_error("open", name, error))?;
        }
        Ok(Entry::File)
    }

    /// Creates `name`, which must not exist, as an empty file 0600.
    pub(crate) fn create_new(&self, name: &str) -> Result<(), Error> {
        let file = rustix::fs::openat(
            &self.fd,
            name,
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(FILE_MODE),
        )
        .map_err(|error| self.io_error("create", name, error))?;
        // The mode asked for is lowered by the umask; make sure it is exactly 0600.
        rustix::fs::fchmod(&file, Mode::from_raw_mode(FILE_MODE))
            .map_err(|error| self.io_error("create", name, error))
    }

    /// Flushes `name`'s content to the disk.
    pub(crate) fn sync_file(&self, name: &str) -> Result<(), Error> {
        let file = rustix::fs::openat(
            &self.fd,
            name,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|error| self.io_error("sync", name, error))?;
        volume::flush(&file).map_err(|error| self.io_error("sync", name, error))
    }

    /// Removes `name` if it is there. Only for names that are ours alone: a database still being
    /// created, the oldest copies set aside, a removed account's files.
    pub(crate) fn remove_ours(&self, name: &str) -> Result<(), Error> {
        match rustix::fs::unlinkat(&self.fd, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(error) => Err(self.io_error("remove", name, error)),
        }
    }

    /// Renames `from` to `to`, never replacing anything: `Ok(false)` when `to` exists as another
    /// file, and `Ok(true)` only when `from` was renamed.
    ///
    /// The kernel does this in one call (`RENAME_NOREPLACE`), but NFS, Ceph, 9p, eCryptfs and
    /// FUSE refuse the flag (`EINVAL`). There the file gets `to` as a second name by a hard link,
    /// which never replaces either, and then loses `from`. A crash between the two leaves both
    /// names on one file; renaming again finishes it. Without hard links it is looked whether
    /// `to` is free, and then renamed: nobody can take the name in between, since the folder is the
    /// user's alone and the account is locked.
    pub(crate) fn rename_new(&self, from: &str, to: &str) -> Result<bool, Error> {
        let fail = |error| self.io_error("rename", from, error);
        if may_check() {
            match rustix::fs::renameat_with(&self.fd, from, &self.fd, to, RenameFlags::NOREPLACE) {
                Ok(()) => return Ok(true),
                Err(Errno::EXIST) => return self.finish_rename(from, to),
                Err(error) if volume::has_no_flags(error) => {}
                Err(error) => return Err(fail(error)),
            }
        }
        if may_link() {
            match rustix::fs::linkat(&self.fd, from, &self.fd, to, AtFlags::empty()) {
                Ok(()) => {
                    step("remove the old name")?;
                    self.remove_ours(from)?;
                    return Ok(true);
                }
                Err(Errno::EXIST) => return self.finish_rename(from, to),
                // The ways a file system says that it has no hard links, or no more for this
                // file.
                Err(error)
                    if volume::has_no_flags(error)
                        || matches!(error, Errno::PERM | Errno::NOTTY | Errno::MLINK) => {}
                Err(error) => return Err(fail(error)),
            }
        }
        if self.is_taken(to, &[])? {
            return self.finish_rename(from, to);
        }
        rustix::fs::renameat(&self.fd, from, &self.fd, to).map_err(fail)?;
        Ok(true)
    }

    /// `to` exists: whether it is `from` itself, linked by a rename that was cut short, which is
    /// then finished.
    fn finish_rename(&self, from: &str, to: &str) -> Result<bool, Error> {
        if !self.is_one_file(from, to)? {
            return Ok(false);
        }
        self.remove_ours(from)?;
        Ok(true)
    }

    /// Whether `a` and `b` are two names of one file. A file system that numbers files by their
    /// path (some FUSE ones) hides it, and then the answer is no.
    pub(crate) fn is_one_file(&self, a: &str, b: &str) -> Result<bool, Error> {
        let mut files = [None, None];
        for (file, name) in files.iter_mut().zip([a, b]) {
            match rustix::fs::statat(&self.fd, name, AtFlags::SYMLINK_NOFOLLOW) {
                // Without a number, or with only one name, it cannot be shown.
                Ok(stat) if stat.st_ino != 0 && stat.st_nlink >= 2 => {
                    *file = Some((stat.st_dev, stat.st_ino));
                }
                Ok(_) | Err(Errno::NOENT) => return Ok(false),
                Err(error) => return Err(self.io_error("read", name, error)),
            }
        }
        Ok(files[0] == files[1])
    }

    /// Whether there is a `name`, or one with one of `suffixes` after it.
    pub(crate) fn is_taken(&self, name: &str, suffixes: &[&str]) -> Result<bool, Error> {
        for suffix in std::iter::once(&"").chain(suffixes) {
            let name = format!("{name}{suffix}");
            match rustix::fs::statat(&self.fd, &name, AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) => {}
                Ok(_) => return Ok(true),
                Err(error) => return Err(self.io_error("read", &name, error)),
            }
        }
        Ok(false)
    }

    /// Flushes the folder's entries (a rename) to the disk.
    pub(crate) fn sync(&self) -> Result<(), Error> {
        volume::flush(&self.fd).map_err(|error| Error::Io {
            what: "sync",
            path: self.path.clone(),
            source: error.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;
    use crate::steps::{Renames, rename_as};

    #[test]
    fn the_way_to_the_folder_may_be_a_link_but_not_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("other disk");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("local-state")).unwrap();
        let folder = Folder::open(&dir.path().join("local-state/asya-drive/state")).unwrap();
        // What is used afterwards has no link in it.
        let real = elsewhere.canonicalize().unwrap().join("asya-drive/state");
        assert_eq!(folder.file("x"), real.join("x"));
        folder.create_new("x").unwrap();
        assert!(folder.holds("x").unwrap());

        // The folder is swapped for another one after it was opened: the path no longer leads
        // to what the descriptor shows.
        std::fs::rename(&real, elsewhere.join("moved")).unwrap();
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("x"), "another").unwrap();
        assert!(!folder.holds("x").unwrap());

        // A folder where anybody may swap the state folder is refused, as is another user's.
        let open_to_all = dir.path().join("open");
        std::fs::create_dir(&open_to_all).unwrap();
        std::fs::set_permissions(&open_to_all, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(matches!(
            Folder::open(&open_to_all.join("state")),
            Err(Error::NotOurs { .. })
        ));
        for (owner, mode, safe) in [
            (1000, 0o700, true),
            (1000, 0o775, true),
            (0, 0o755, true),
            (0, 0o1777, true),
            (1000, 0o777, false),
            (1001, 0o755, false),
        ] {
            assert_eq!(parent_is_safe(owner, mode, 1000), safe, "{owner} {mode:o}");
        }
    }

    #[test]
    fn a_link_is_no_lock() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(&dir.path().join("state")).unwrap();
        std::os::unix::fs::symlink("/dev/null", dir.path().join("state/c.lock")).unwrap();
        assert!(matches!(folder.lock("c.lock"), Err(Error::NotOurs { .. })));
    }

    #[test]
    fn a_rename_that_was_cut_short_after_the_link_is_finished() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(&dir.path().join("state")).unwrap();
        for renames in [Renames::Checked, Renames::Linked, Renames::Looked] {
            rename_as(renames);
            std::fs::write(folder.file("d"), "a").unwrap();
            std::fs::hard_link(folder.file("d"), folder.file("a")).unwrap();
            assert!(folder.rename_new("d", "a").unwrap(), "{renames:?}");
            assert_eq!(folder.entry("d").unwrap(), Entry::Absent);
            assert_eq!(std::fs::read(folder.file("a")).unwrap(), b"a");
            folder.remove_ours("a").unwrap();
        }
        rename_as(Renames::Checked);
    }

    #[test]
    fn a_copy_of_the_lock_file_does_not_keep_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(&dir.path().join("state")).unwrap();
        let lock = folder.lock("a.lock").unwrap().unwrap();
        // As a program has it that is being started.
        let copy = lock.file.try_clone().unwrap();
        drop(lock);
        assert!(folder.lock("a.lock").unwrap().is_some());
        drop(copy);
    }

    fn mode(path: &Path) -> u32 {
        std::fs::symlink_metadata(path)
            .unwrap()
            .permissions()
            .mode()
            & 0o7777
    }

    #[test]
    fn the_folder_and_its_files_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/state");
        let folder = Folder::open(&path).unwrap();
        assert_eq!(mode(&path), 0o700);
        assert_eq!(mode(&dir.path().join("a")), 0o700);
        folder.create_new("x").unwrap();
        assert_eq!(mode(&path.join("x")), 0o600);
        // A folder or file others could read is closed again.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(path.join("x"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let folder = Folder::open(&path).unwrap();
        assert_eq!(mode(&path), 0o700);
        assert_eq!(folder.entry("x").unwrap(), Entry::File);
        assert_eq!(mode(&path.join("x")), 0o600);
        assert_eq!(folder.entry("y").unwrap(), Entry::Absent);
    }

    #[test]
    fn links_and_special_files_are_not_ours() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.path().join("state")).unwrap();
        assert!(matches!(
            Folder::open(&dir.path().join("state")),
            Err(Error::NotOurs { .. })
        ));
        let folder = Folder::open(&dir.path().join("real")).unwrap();
        std::fs::write(elsewhere.join("target"), "x").unwrap();
        std::os::unix::fs::symlink(elsewhere.join("target"), dir.path().join("real/link")).unwrap();
        assert!(matches!(folder.entry("link"), Err(Error::NotOurs { .. })));
        std::fs::create_dir(dir.path().join("real/folder")).unwrap();
        assert!(matches!(folder.entry("folder"), Err(Error::NotOurs { .. })));
        let _socket =
            std::os::unix::net::UnixListener::bind(dir.path().join("real/socket")).unwrap();
        assert!(matches!(folder.entry("socket"), Err(Error::NotOurs { .. })));
        // The link's target was not touched.
        assert_eq!(std::fs::read(elsewhere.join("target")).unwrap(), b"x");
    }
}
