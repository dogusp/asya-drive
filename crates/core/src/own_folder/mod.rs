//! Asya Drive's own state folder, held open: what is read, written and removed in it stays in the very folder
//! that was checked to be the user's own. Nothing in it is followed through a link, and nobody else can
//! read what is in it.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::io;

#[cfg(unix)]
pub(crate) use unix::OwnFolder;
#[cfg(windows)]
pub(crate) use windows::OwnFolder;

/// Why the folder was not opened.
#[derive(Debug)]
pub(crate) enum NotOpened {
    /// It is a link, a file, or another user's; it is left as it is.
    NotOurs,
    /// The system refused.
    Io {
        /// What failed: "read", "write", "create".
        what: &'static str,
        source: io::Error,
    },
}

fn failed(what: &'static str) -> impl FnOnce(io::Error) -> NotOpened {
    move |source| NotOpened::Io { what, source }
}

fn not_a_file() -> io::Error {
    io::Error::other("not a regular file")
}

/// All that `file` holds, up to `limit` bytes.
fn read_up_to(file: std::fs::File, limit: u64) -> io::Result<Vec<u8>> {
    use io::Read as _;

    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other(format!("larger than {limit} bytes")));
    }
    Ok(bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::fs;

    use super::*;
    use crate::testing::{assert_private, link};

    #[test]
    fn files_are_made_replaced_renamed_and_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/state");
        let folder = OwnFolder::open(&path).unwrap();
        assert_eq!(folder.read("x", 10).unwrap(), None);
        folder.replace("x", ".x.tmp", b"one").unwrap();
        folder.replace("x", ".x.tmp", b"two").unwrap();
        folder.sync().unwrap();
        assert_private(&path);
        assert_private(&path.join("x"));
        assert_eq!(folder.read("x", 3).unwrap().as_deref(), Some(&b"two"[..]));
        assert!(folder.read("x", 2).is_err());
        let exists = |done: io::Result<()>| {
            assert_eq!(done.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        };
        exists(folder.create("x", b"three"));
        folder.create("y", b"three").unwrap();
        exists(folder.rename_new("y", "x"));
        exists(folder.link("y", "x"));
        folder.link("y", "z").unwrap();
        folder.rename_new("y", "w").unwrap();
        folder.remove("x").unwrap();
        assert_eq!(
            folder.remove("x").unwrap_err().kind(),
            io::ErrorKind::NotFound
        );
        let mut names = folder.names().unwrap();
        names.sort();
        assert_eq!(names, ["w", "z"]);
        assert_eq!(fs::read(path.join("z")).unwrap(), b"three");
        // Twice, from its beginning.
        assert_eq!(folder.names().unwrap().len(), 2);
    }

    #[test]
    fn nothing_is_followed_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        link(&real, &dir.path().join("link"));
        fs::write(dir.path().join("file"), "x").unwrap();
        for name in ["link", "file"] {
            let refused = OwnFolder::open(&dir.path().join(name));
            assert!(matches!(refused, Err(NotOpened::NotOurs)), "{name}");
        }
        let folder = OwnFolder::open(&real).unwrap();
        fs::create_dir(real.join("folder")).unwrap();
        link(&dir.path().join("file"), &real.join("x"));
        for name in ["folder", "x"] {
            assert!(folder.read(name, 10).is_err(), "{name}");
        }
        // The link is replaced, not what it leads to.
        folder.replace("x", ".x.tmp", b"new").unwrap();
        assert_eq!(fs::read(dir.path().join("file")).unwrap(), b"x");
        assert_eq!(fs::read(real.join("x")).unwrap(), b"new");
    }

    /// Whoever writes in the way of a file loses nothing, and leaves no half of one.
    #[test]
    fn what_cannot_be_written_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let folder = OwnFolder::open(&dir.path().join("state")).unwrap();
        fs::create_dir(dir.path().join("state/x")).unwrap();
        fs::write(dir.path().join("state/x/inside"), "").unwrap();
        folder.replace("x", ".x.tmp", b"new").unwrap_err();
        assert_eq!(folder.names().unwrap(), ["x"]);
    }
}
