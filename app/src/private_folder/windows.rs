//! The folder on Windows: kept open, so that neither it nor one above it can be renamed or removed meanwhile, and its
//! path goes on leading to it. Files in it inherit its access list, which lets in the user alone.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Write as _},
    os::windows::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
};

use asya_drive_portable::windows::{leads_elsewhere, open_private_folder};

use super::Error;

/// `winbase.h`, `FILE_FLAG_OPEN_REPARSE_POINT`: a link is opened itself, not what it leads to.
const NOT_THROUGH_A_LINK: u32 = 0x0020_0000;

/// The open folder.
#[derive(Debug)]
pub struct Folder {
    path: PathBuf,
    _open: File,
}

/// Makes `path` a folder that only the user can enter, and opens it: creates it, and those above it, if needed, and
/// writes its access list anew when it lets in anybody else.
///
/// # Errors
///
/// [`Error::NotOurs`] when a link, a file or another user's folder is in its place; [`Error::Io`] when it cannot be
/// made or changed.
pub fn make(path: &Path) -> Result<Folder, Error> {
    fs::create_dir_all(path).map_err(|source| Error::Io {
        path: path.to_owned(),
        source,
    })?;
    open_private(path)
}

/// Opens `path`, for reading what the folder holds. Should others be let in, they no longer are.
///
/// # Errors
///
/// As [`make`]; [`Error::Io`] with [`io::ErrorKind::NotFound`] when it does not exist.
pub fn open_private(path: &Path) -> Result<Folder, Error> {
    let path = path.to_owned();
    match open_private_folder(&path) {
        Ok(Some(open)) => Ok(Folder { path, _open: open }),
        Ok(None) => Err(Error::NotOurs { path }),
        Err(source) => Err(Error::Io { path, source }),
    }
}

impl Folder {
    /// The bytes of the file `name`, `None` when there is none, or why it is not read: it is no ordinary file, or
    /// larger than `limit`.
    pub(crate) fn read(&self, name: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(NOT_THROUGH_A_LINK)
            .open(self.path.join(name));
        let file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(format!("{name} cannot be opened: {error}")),
        };
        let about = file
            .metadata()
            .map_err(|error| format!("{name}: {error}"))?;
        if !about.is_file() || leads_elsewhere(&about) {
            return Err(format!("{name} is not a regular file"));
        }
        let mut bytes = Vec::new();
        file.take(limit + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{name} cannot be read: {error}"))?;
        if bytes.len() as u64 > limit {
            return Err(format!("{name} is larger than {limit} bytes"));
        }
        Ok(Some(bytes))
    }

    /// Puts `bytes` in the file `name`, whole or not at all: a new file is written beside it, flushed to the disk, and
    /// takes its place. When this fails the old one is as it was.
    pub(crate) fn replace(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let temporary = self
            .path
            .join(format!(".{name}.{}.tmp", std::process::id()));
        // One left by a crash of a process with the same id.
        match fs::remove_file(&temporary) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let written = File::create_new(&temporary).and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            // It replaces what is there, a link too, and does not write through it.
            fs::rename(&temporary, self.path.join(name))
        });
        if written.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        written
    }

    /// Windows has no way to flush a folder.
    #[expect(
        clippy::unnecessary_wraps,
        clippy::unused_self,
        reason = "other systems flush it, and can fail"
    )]
    pub(crate) fn flush(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_replaced_whole_and_only_ordinary_ones_are_read() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("missing").join("folder");
        let missing = open_private(&path);
        assert!(
            matches!(&missing, Err(Error::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound),
            "{missing:?}"
        );
        let folder = make(&path).unwrap();
        assert_eq!(folder.read("a", 4), Ok(None));
        folder.replace("a", b"one").unwrap();
        folder.replace("a", b"two").unwrap();
        assert_eq!(folder.read("a", 4), Ok(Some(b"two".to_vec())));
        assert!(folder.read("a", 2).is_err(), "too large");
        let names: Vec<_> = fs::read_dir(&path)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a"], "nothing is left beside it");

        fs::create_dir(path.join("b")).unwrap();
        assert!(folder.read("b", 4).is_err());
        assert!(folder.replace("b", b"one").is_err());
        assert!(path.join("b").is_dir());

        // A file is no folder.
        let file = path.join("a");
        assert!(matches!(open_private(&file), Err(Error::NotOurs { .. })));
    }
}
