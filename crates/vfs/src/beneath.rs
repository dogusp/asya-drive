//! Reaching a path of the engine in the storage, name by name.
//!
//! Not with `openat2`: systemd's `RestrictSUIDSGID=` forbids it to the daemon. Each name is opened in the folder before it
//! and none is a link, so nothing outside the storage is ever reached, whoever moves what meanwhile.

use std::{
    ffi::{OsStr, OsString},
    os::fd::{AsFd as _, OwnedFd},
    path::{Component, Path},
};

use rustix::{fs::Mode, io::Errno};

use crate::sys::{Stat, TO_KNOW};

/// What a path led to.
#[derive(Debug)]
pub(crate) struct Reached {
    /// The folder it is in.
    pub(crate) folder: OwnedFd,
    pub(crate) name: OsString,
    /// The file itself, opened with `O_PATH`.
    pub(crate) file: OwnedFd,
    pub(crate) stat: Stat,
}

/// Opens what is at `path` below `root`. It fails for the top folder itself, for anything but plain names, behind links,
/// and on another disk.
pub(crate) fn reach(root: &OwnedFd, path: &Path) -> rustix::io::Result<Reached> {
    let top = Stat::of(root)?;
    let mut names: Vec<&OsStr> = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => names.push(name),
            _ => return Err(Errno::INVAL),
        }
    }
    let name = names.pop().ok_or(Errno::INVAL)?;
    let open = |folder: std::os::fd::BorrowedFd<'_>, name: &OsStr| {
        let file = rustix::fs::openat(folder, name, TO_KNOW, Mode::empty())?;
        let stat = Stat::of(&file)?;
        if stat.is_beside(&top) {
            Ok((file, stat))
        } else {
            Err(Errno::XDEV)
        }
    };
    let mut folder = root.try_clone().map_err(|_| Errno::MFILE)?;
    for name in names {
        let (next, stat) = open(folder.as_fd(), name)?;
        if !stat.is_folder() {
            return Err(Errno::NOTDIR);
        }
        folder = next;
    }
    let (file, stat) = open(folder.as_fd(), name)?;
    Ok(Reached {
        folder,
        name: name.to_owned(),
        file,
        stat,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn only_what_is_really_inside_is_reached() {
        let outside = tempfile::tempdir().unwrap();
        let folder = outside.path().join("storage");
        std::fs::create_dir_all(folder.join("a/b")).unwrap();
        std::fs::write(outside.path().join("secret"), "").unwrap();
        std::fs::write(folder.join("a/b/file"), "").unwrap();
        symlink("a", folder.join("inside")).unwrap();
        symlink("..", folder.join("out")).unwrap();
        let root = rustix::fs::open(&folder, TO_KNOW, Mode::empty()).unwrap();

        let found = reach(&root, Path::new("a/b/file")).unwrap();
        assert!(found.stat.is_file());
        assert_eq!(found.name, "file");
        let parent = Stat::at(&root, "a/b").unwrap().identity();
        assert_eq!(Stat::of(&found.folder).unwrap().identity(), parent);
        assert!(reach(&root, Path::new("a/b")).unwrap().stat.is_folder());

        for (path, problem) in [
            ("", Errno::INVAL),
            ("..", Errno::INVAL),
            ("a/../../secret", Errno::INVAL),
            ("/etc/passwd", Errno::INVAL),
            ("inside/b/file", Errno::NOTDIR),
            ("out/secret", Errno::NOTDIR),
            ("a/b/file/x", Errno::NOTDIR),
            ("a/none", Errno::NOENT),
        ] {
            assert_eq!(
                reach(&root, Path::new(path)).unwrap_err(),
                problem,
                "{path}"
            );
        }
        // A link is found as itself.
        let link = reach(&root, Path::new("out")).unwrap();
        assert!(!link.stat.is_folder() && !link.stat.is_file());
        // `/proc` is a mount of its own.
        let system = rustix::fs::open("/", TO_KNOW, Mode::empty()).unwrap();
        assert_eq!(
            reach(&system, Path::new("proc/self")).unwrap_err(),
            Errno::XDEV
        );
    }
}
