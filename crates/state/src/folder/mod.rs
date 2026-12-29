//! The state folder and the files in it, handled through the folder's descriptor: nothing in
//! it is followed through a symbolic link, new files are 0600 and the folder 0700 whatever the
//! umask, and renames never replace a file, on file systems that cannot promise it themselves
//! too.
//!
//! The way to the folder may hold symbolic links (`~/.local/state` moved to another disk is
//! common): it is resolved once, when the folder is opened, and only the resolved path is used
//! after that. The folder itself and its files may not be links. SQLite opens files by path, so
//! [`Folder::holds`] checks that a path still leads to the file the descriptor shows.

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod volume;
#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod volume;

#[cfg(unix)]
#[path = "unix.rs"]
mod sys;
#[cfg(windows)]
#[path = "windows.rs"]
mod sys;

use crate::error::Error;

pub(crate) use sys::{Folder, Lock};

/// What a name in the folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    /// Nothing.
    Absent,
    /// A regular file of the user's own.
    File,
}

impl Folder {
    /// The first of `to`, `to-1`, `to-2`… (from number `first`) that nothing has, neither itself
    /// nor with one of `suffixes`.
    pub(crate) fn free_name(
        &self,
        to: &str,
        first: u32,
        suffixes: &[&str],
    ) -> Result<String, Error> {
        for number in (first..=u32::MAX).take(1000) {
            let name = if number == 0 {
                to.to_owned()
            } else {
                format!("{to}-{number}")
            };
            if !self.is_taken(&name, suffixes)? {
                return Ok(name);
            }
        }
        Err(Error::Io {
            what: "rename",
            path: self.file(to),
            source: std::io::ErrorKind::AlreadyExists.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps::{Renames, rename_as};

    #[test]
    fn a_lock_keeps_others_out_until_it_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(&dir.path().join("state")).unwrap();
        let lock = folder.lock("a.lock").unwrap().unwrap();
        assert!(folder.lock("a.lock").unwrap().is_none());
        assert!(folder.lock("b.lock").unwrap().is_some());
        // The file is removed while locked: whoever comes next locks a new file.
        folder.remove_ours("a.lock").unwrap();
        let next = folder.lock("a.lock").unwrap().unwrap();
        drop(lock);
        assert!(folder.lock("a.lock").unwrap().is_none());
        drop(next);
        assert!(folder.lock("a.lock").unwrap().is_some());
    }

    #[test]
    fn renames_never_replace() {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::open(&dir.path().join("state")).unwrap();
        folder.create_new("a").unwrap();
        folder.create_new("b").unwrap();
        assert!(!folder.rename_new("a", "b").unwrap());
        assert!(folder.create_new("a").is_err());
        for renames in [Renames::Checked, Renames::Linked, Renames::Looked] {
            rename_as(renames);
            std::fs::write(folder.file("a"), "a").unwrap();
            assert!(!folder.rename_new("a", "b").unwrap(), "{renames:?}");
            assert_eq!(std::fs::read(folder.file("b")).unwrap(), b"");
            assert!(folder.rename_new("a", "d").unwrap(), "{renames:?}");
            assert!(folder.rename_new("a", "e").is_err(), "{renames:?}");
            assert_eq!(std::fs::read(folder.file("d")).unwrap(), b"a");
            assert!(folder.rename_new("d", "a").unwrap(), "{renames:?}");
        }
        rename_as(Renames::Checked);
        assert_eq!(folder.free_name("c", 0, &["-wal"]).unwrap(), "c");
        assert_eq!(folder.free_name("b", 0, &["-wal"]).unwrap(), "b-1");
        // A name is taken as well when only a file beside it is there.
        folder.create_new("b-1-wal").unwrap();
        assert_eq!(folder.free_name("b", 0, &["-wal"]).unwrap(), "b-2");
        assert_eq!(folder.free_name("b", 0, &[]).unwrap(), "b-1");
        let mut names = folder.names("b").unwrap();
        names.sort();
        assert_eq!(names, ["b", "b-1-wal"]);
        folder.remove_ours("b-1-wal").unwrap();
        folder.remove_ours("b-1-wal").unwrap();
        folder.sync().unwrap();
    }
}
