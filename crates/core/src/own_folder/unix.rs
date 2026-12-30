//! Through the folder's descriptor: files are 0600 and the folder 0700, whatever the umask.

use std::{
    fs::File,
    io::{self, Write as _},
    os::{fd::OwnedFd, unix::fs::DirBuilderExt as _},
    path::Path,
};

use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, RenameFlags},
    io::Errno,
};

use super::{NotOpened, failed, not_a_file, read_up_to};

const FOLDER_MODE: Mode = Mode::RWXU;
const FILE_MODE: Mode = Mode::RUSR.union(Mode::WUSR);

#[derive(Debug)]
pub(crate) struct OwnFolder(OwnedFd);

impl OwnFolder {
    /// Makes the folder if needed (its parents too, as the XDG base directory rules ask), and opens it
    /// without following a link, after checking it is the user's own; closes it to everybody else when it
    /// is not.
    pub(crate) fn open(path: &Path) -> Result<Self, NotOpened> {
        let mut new = std::fs::DirBuilder::new();
        new.mode(0o700);
        if let Some(parent) = path.parent() {
            let mut parents = std::fs::DirBuilder::new();
            parents
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(failed("create"))?;
        }
        match new.create(path) {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                return Err(failed("create")(error));
            }
            _ => {}
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let folder = match rustix::fs::open(path, flags, Mode::empty()) {
            Err(Errno::LOOP | Errno::NOTDIR) => return Err(NotOpened::NotOurs),
            opened => opened.map_err(|error| failed("read")(error.into()))?,
        };
        let stat = rustix::fs::fstat(&folder).map_err(|error| failed("read")(error.into()))?;
        if stat.st_uid != rustix::process::geteuid().as_raw() {
            return Err(NotOpened::NotOurs);
        }
        if Mode::from_raw_mode(stat.st_mode) != FOLDER_MODE {
            rustix::fs::fchmod(&folder, FOLDER_MODE)
                .map_err(|error| failed("write")(error.into()))?;
        }
        Ok(Self(folder))
    }

    /// What the file `name` holds; `None` when there is none, and an error when it is no regular file or
    /// larger than `limit`.
    pub(crate) fn read(&self, name: &str, limit: u64) -> io::Result<Option<Vec<u8>>> {
        // Non-blocking, so a FIFO put in its place cannot hang the start; it is refused below as not a
        // regular file.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let file = match rustix::fs::openat(&self.0, name, flags, Mode::empty()) {
            Err(Errno::NOENT) => return Ok(None),
            opened => opened?,
        };
        let stat = rustix::fs::fstat(&file)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
            return Err(not_a_file());
        }
        read_up_to(file.into(), limit).map(Some)
    }

    /// The names in the folder that are text.
    pub(crate) fn names(&self) -> io::Result<Vec<String>> {
        // A descriptor of its own, so each reading starts at the folder's beginning.
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
        let again = rustix::fs::openat(&self.0, ".", flags, Mode::empty())?;
        let mut names = Vec::new();
        for entry in rustix::fs::Dir::new(again)? {
            match entry?.file_name().to_str() {
                Ok("." | "..") | Err(_) => {}
                Ok(name) => names.push(name.to_owned()),
            }
        }
        Ok(names)
    }

    pub(crate) fn remove(&self, name: &str) -> io::Result<()> {
        Ok(rustix::fs::unlinkat(&self.0, name, AtFlags::empty())?)
    }

    /// Renames `from` to `to`; [`io::ErrorKind::AlreadyExists`] when something has that name.
    pub(crate) fn rename_new(&self, from: &str, to: &str) -> io::Result<()> {
        let flags = RenameFlags::NOREPLACE;
        Ok(rustix::fs::renameat_with(
            &self.0, from, &self.0, to, flags,
        )?)
    }

    /// Gives the file `name` a second name; [`io::ErrorKind::AlreadyExists`] when something has it.
    pub(crate) fn link(&self, name: &str, second: &str) -> io::Result<()> {
        Ok(rustix::fs::linkat(
            &self.0,
            name,
            &self.0,
            second,
            AtFlags::empty(),
        )?)
    }

    /// Writes `bytes` to the new file `name`, onto the disk; leaves none behind when it fails, and touches none
    /// that is there.
    pub(crate) fn create(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let file = self.new_file(name)?;
        let written = write(file, bytes);
        if written.is_err() {
            let _ = self.remove(name);
        }
        written
    }

    /// Puts a file with `bytes` in the place of `name`, in one step: `temporary` is its name until it is whole
    /// and on the disk.
    pub(crate) fn replace(&self, name: &str, temporary: &str, bytes: &[u8]) -> io::Result<()> {
        self.create(temporary, bytes)?;
        let placed = rustix::fs::renameat(&self.0, temporary, &self.0, name);
        if placed.is_err() {
            let _ = self.remove(temporary);
        }
        Ok(placed?)
    }

    /// Has the disk keep the names as they are now.
    pub(crate) fn sync(&self) -> io::Result<()> {
        Ok(rustix::fs::fsync(&self.0)?)
    }

    fn new_file(&self, name: &str) -> io::Result<File> {
        let flags =
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        Ok(rustix::fs::openat(&self.0, name, flags, FILE_MODE)?.into())
    }
}

fn write(mut file: File, bytes: &[u8]) -> io::Result<()> {
    // The mode asked for is lowered by the umask; make sure it is exactly 0600.
    rustix::fs::fchmod(&file, FILE_MODE)?;
    file.write_all(bytes)?;
    file.sync_all()
}
