//! Who works with the files of a sync folder: one Asya Drive at a time, held by a lock beside the state databases.
//!
//! The lock of a database keeps a second Asya Drive of the same user, one in another session with a message bus of its own,
//! out of that account's database. A folder whose files download when they are opened is shown, and its files moved, also
//! without its database, and after its account is gone. So it has a lock of its own, by the marker of the folder.

use std::path::Path;

use crate::{
    error::Error,
    folder::{Folder, Lock},
};

/// This process alone works with the files of one sync folder, until this is dropped or the process ends.
#[derive(Debug)]
pub struct FolderLock {
    folder: Folder,
    name: String,
    _lock: Lock,
}

impl FolderLock {
    /// Takes the lock of the sync folder with the marker `marker`, in the state folder `folder`; `None` while another
    /// process has it, or this one already. Blocking, but it waits for nobody.
    ///
    /// # Errors
    ///
    /// [`Error::NotOurs`], [`Error::Io`]: nobody can tell whether another process has it.
    pub fn take(folder: &Path, marker: &str) -> Result<Option<Self>, Error> {
        let folder = Folder::open(folder)?;
        // It comes from the account file, which anybody can have edited: it is to stay a name.
        let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-';
        if marker.is_empty() || marker.len() > 100 || !marker.bytes().all(is_plain) {
            return Err(Error::NotOurs {
                path: folder.file("folder-"),
            });
        }
        let name = format!("folder-{marker}.lock");
        let lock = folder.lock(&name)?;
        Ok(lock.map(|lock| Self {
            folder,
            name,
            _lock: lock,
        }))
    }

    /// Ends it, and leaves no file behind: nothing has to be held for this folder any more. Blocking.
    ///
    /// # Errors
    ///
    /// [`Error::Io`]: the file stays, which harms nobody.
    pub fn remove(self) -> Result<(), Error> {
        // While it is held: who waits for this file finds that it is gone, and makes another.
        self.folder.remove_ours(&self.name)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    #[test]
    fn one_at_a_time_has_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("accounts");
        let take = |marker| FolderLock::take(&folder, marker).unwrap();
        let first = take("0a1b").unwrap();
        assert!(take("0a1b").is_none());
        // Another folder has nothing to do with it.
        assert!(take("ffff").is_some());
        drop(first);
        let second = take("0a1b").unwrap();
        second.remove().unwrap();
        let left: Vec<_> = std::fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(left, ["folder-ffff.lock"]);
        assert!(take("0a1b").is_some());
    }

    #[test]
    fn a_marker_never_leads_out_of_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("accounts");
        for marker in ["", "../x", "a/b", "a.b", "a\0b", &"a".repeat(101)] {
            let taken = FolderLock::take(&folder, marker);
            assert!(matches!(taken, Err(Error::NotOurs { .. })), "{marker:?}");
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
    }
}
