//! The folder is held open without letting others rename or remove it, so its path leads to it as long as this
//! lives, and paths below it are as good as a descriptor. Who may read a file in it is what the folder says.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write as _},
    os::windows::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    time::Duration,
};

use asya_drive_portable::windows::{leads_elsewhere, open_private_folder, rename_new};

use super::{NotOpened, failed, not_a_file, read_up_to};

/// `FILE_FLAG_OPEN_REPARSE_POINT` of `winbase.h`: a link is opened itself, not what it leads to.
const OPEN_LINK_ITSELF: u32 = 0x0020_0000;

/// How often a file is put into its place, and how long is waited in between: a virus scanner has a new file, or
/// the one that goes, for itself for a moment.
const TRIES: u32 = 10;
const BETWEEN: Duration = Duration::from_millis(30);

#[derive(Debug)]
pub(crate) struct OwnFolder {
    path: PathBuf,
    _held: File,
}

impl OwnFolder {
    /// Makes the folder if needed, and its parents too, and opens it without following a link, after checking
    /// it is the user's own; closes it to everybody else when it is not.
    pub(crate) fn open(path: &Path) -> Result<Self, NotOpened> {
        let name = path.file_name().ok_or(NotOpened::NotOurs)?;
        let parent = path.parent().ok_or(NotOpened::NotOurs)?;
        fs::create_dir_all(parent).map_err(failed("create"))?;
        // The long form, in which every letter counts.
        let path = parent.canonicalize().map_err(failed("read"))?.join(name);
        match fs::create_dir(&path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                return Err(failed("create")(error));
            }
            _ => {}
        }
        let held = open_private_folder(&path)
            .map_err(failed("read"))?
            .ok_or(NotOpened::NotOurs)?;
        Ok(Self { path, _held: held })
    }

    /// What the file `name` holds; `None` when there is none, and an error when it is no regular file or
    /// larger than `limit`.
    pub(crate) fn read(&self, name: &str, limit: u64) -> io::Result<Option<Vec<u8>>> {
        let path = self.path.join(name);
        // A folder does not open as a file: that would be told as a missing permission.
        match fs::symlink_metadata(&path) {
            Ok(about) if about.is_file() && !leads_elsewhere(&about) => {}
            Ok(_) => return Err(not_a_file()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(OPEN_LINK_ITSELF)
            .open(path)?;
        let about = file.metadata()?;
        if !about.is_file() || leads_elsewhere(&about) {
            return Err(not_a_file());
        }
        read_up_to(file, limit).map(Some)
    }

    /// The names in the folder that are text.
    pub(crate) fn names(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&self.path)? {
            names.extend(entry?.file_name().into_string().ok());
        }
        Ok(names)
    }

    pub(crate) fn remove(&self, name: &str) -> io::Result<()> {
        fs::remove_file(self.path.join(name))
    }

    /// Renames `from` to `to`; [`io::ErrorKind::AlreadyExists`] when something has that name.
    pub(crate) fn rename_new(&self, from: &str, to: &str) -> io::Result<()> {
        if rename_new(&self.path.join(from), &self.path.join(to))? {
            Ok(())
        } else {
            Err(io::ErrorKind::AlreadyExists.into())
        }
    }

    /// Gives the file `name` a second name; [`io::ErrorKind::AlreadyExists`] when something has it.
    pub(crate) fn link(&self, name: &str, second: &str) -> io::Result<()> {
        fs::hard_link(self.path.join(name), self.path.join(second))
    }

    /// Writes `bytes` to the new file `name`, onto the disk; leaves none behind when it fails, and touches none
    /// that is there.
    pub(crate) fn create(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let mut file = File::create_new(self.path.join(name))?;
        let written = file.write_all(bytes).and_then(|()| file.sync_all());
        drop(file);
        if written.is_err() {
            let _ = self.remove(name);
        }
        written
    }

    /// Puts a file with `bytes` in the place of `name`, in one step: `temporary` is its name until it is whole
    /// and on the disk.
    pub(crate) fn replace(&self, name: &str, temporary: &str, bytes: &[u8]) -> io::Result<()> {
        self.create(temporary, bytes)?;
        let (from, to) = (self.path.join(temporary), self.path.join(name));
        let mut tries = 1;
        let placed = loop {
            match fs::rename(&from, &to) {
                Err(error) if is_in_use(&error) && tries < TRIES && !to.is_dir() => {
                    tries += 1;
                    std::thread::sleep(BETWEEN);
                }
                placed => break placed,
            }
        };
        if placed.is_err() {
            let _ = self.remove(temporary);
        }
        placed
    }

    /// Has the disk keep the names as they are now. Windows has no such call for a folder: NTFS writes what is
    /// made, renamed and removed into its own log.
    #[allow(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "the same shape as on the other systems"
    )]
    pub(crate) fn sync(&self) -> io::Result<()> {
        Ok(())
    }
}

/// Whether another program may have the file for itself: Windows says `ERROR_SHARING_VIOLATION`, and
/// `ERROR_ACCESS_DENIED` for one that is about to go.
fn is_in_use(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    #[test]
    fn the_folder_stays_where_it_is_while_it_is_open() {
        let dir = tempfile::tempdir().unwrap();
        let folder = OwnFolder::open(&dir.path().join("a/state")).unwrap();
        assert!(fs::rename(dir.path().join("a/state"), dir.path().join("b")).is_err());
        drop(folder);
        fs::rename(dir.path().join("a/state"), dir.path().join("b")).unwrap();
    }

    /// Another program that reads the file, and lets nobody replace it, is waited for.
    #[test]
    fn a_file_that_is_being_read_is_replaced_a_moment_later() {
        let dir = tempfile::tempdir().unwrap();
        let folder = OwnFolder::open(&dir.path().join("state")).unwrap();
        folder.create("x", b"old").unwrap();
        // `FILE_SHARE_READ` alone.
        let reader = OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(dir.path().join("state/x"))
            .unwrap();
        let reading = std::thread::spawn(move || {
            std::thread::sleep(BETWEEN * 2);
            drop(reader);
        });
        folder.replace("x", ".x.tmp", b"new").unwrap();
        reading.join().unwrap();
        assert_eq!(fs::read(dir.path().join("state/x")).unwrap(), b"new");
    }
}
