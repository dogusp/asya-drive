//! The sync folder and the way to folders inside it: always through a descriptor, never through
//! a symbolic link or onto another mount.

use std::{
    ffi::OsStr,
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::ffi::OsStrExt,
    },
    path::{Path, PathBuf},
};

use rustix::{
    fs::{AtFlags, FileType, Mode, OFlags, ResolveFlags, Statx, StatxFlags},
    io::Errno,
};

use crate::error::RootLost;

/// The longest path given to the kernel at once; `PATH_MAX` is 4096 with its NUL.
const LONGEST: usize = 4000;

/// Which folder it is, for as long as it stays mounted (so the device number will do).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity {
    device: (u32, u32),
    inode: u64,
    born: Option<(i64, u32)>,
}

impl Identity {
    fn of(folder: BorrowedFd<'_>) -> Result<Self, Errno> {
        let stat = stat(folder)?;
        Ok(Self {
            device: (stat.stx_dev_major, stat.stx_dev_minor),
            inode: stat.stx_ino,
            born: born(&stat),
        })
    }
}

/// The sync folder: its path, and which folder must be there.
#[derive(Debug)]
pub(crate) struct Root {
    path: PathBuf,
    identity: Identity,
    /// What opening it gives, for tests.
    #[cfg(test)]
    pub(crate) shortage: Option<Errno>,
}

impl Root {
    pub(crate) fn new(path: PathBuf, folder: BorrowedFd<'_>) -> Result<Self, Errno> {
        Ok(Self {
            path,
            identity: Identity::of(folder)?,
            #[cfg(test)]
            shortage: None,
        })
    }

    /// Opens the sync folder, once it is certain that it is the same one.
    pub(crate) fn open(&self) -> Result<OwnedFd, NotOpened> {
        #[cfg(test)]
        if let Some(error) = self.shortage {
            return Err(error.into());
        }
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let folder = loop {
            match rustix::fs::open(&self.path, flags, Mode::empty()) {
                Ok(folder) => break folder,
                Err(Errno::INTR) => {}
                Err(Errno::NOENT) => return Err(RootLost::Missing.into()),
                Err(Errno::NOTDIR | Errno::LOOP) => return Err(RootLost::Replaced.into()),
                Err(error) => return Err(error.into()),
            }
        };
        if Identity::of(folder.as_fd())? == self.identity {
            Ok(folder)
        } else {
            Err(RootLost::Replaced.into())
        }
    }
}

/// Why the sync folder could not be opened.
#[derive(Debug)]
pub(crate) enum NotOpened {
    Lost(RootLost),
    /// Out of descriptors or memory: it says nothing about the folder.
    Busy(Errno),
}

impl From<RootLost> for NotOpened {
    fn from(lost: RootLost) -> Self {
        Self::Lost(lost)
    }
}

impl From<Errno> for NotOpened {
    fn from(error: Errno) -> Self {
        if is_shortage(error) {
            Self::Busy(error)
        } else {
            Self::Lost(unreachable(error))
        }
    }
}

/// The sync folder is there and cannot be used.
pub(crate) fn unreachable(error: Errno) -> RootLost {
    RootLost::Unreachable(std::io::Error::from(error).kind())
}

/// The system or this process ran out of something for now.
pub(crate) fn is_shortage(error: Errno) -> bool {
    matches!(
        error,
        Errno::MFILE | Errno::NFILE | Errno::NOMEM | Errno::AGAIN
    )
}

/// Everything `statx` says about an open file.
pub(crate) fn stat(file: BorrowedFd<'_>) -> Result<Statx, Errno> {
    rustix::fs::statx(
        file,
        c"",
        AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW,
        StatxFlags::BASIC_STATS | StatxFlags::BTIME,
    )
}

/// The birth time, where the file system has one.
pub(crate) fn born(stat: &Statx) -> Option<(i64, u32)> {
    (stat.stx_mask & StatxFlags::BTIME.bits() != 0)
        .then_some((stat.stx_btime.tv_sec, stat.stx_btime.tv_nsec))
}

pub(crate) fn is_folder(stat: &Statx) -> bool {
    FileType::from_raw_mode(stat.stx_mode.into()).is_dir()
}

/// Opens the folder `path` leads to below `from`; the empty path is `from` itself.
pub(crate) fn open_folder(from: BorrowedFd<'_>, path: &Path) -> Result<OwnedFd, Errno> {
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW;
    let mut rest = path.as_os_str().as_bytes();
    if rest.is_empty() {
        return open_below(from, OsStr::new("."), flags);
    }
    // A path may be longer than the kernel takes at once: then in steps, each from the last.
    let mut folder: Option<OwnedFd> = None;
    loop {
        let at = folder.as_ref().map_or(from, AsFd::as_fd);
        let step = if rest.len() <= LONGEST {
            rest.len()
        } else {
            // Names have at most 255 bytes, so there is always a separator.
            rest[..LONGEST]
                .iter()
                .rposition(|byte| *byte == b'/')
                .ok_or(Errno::NAMETOOLONG)?
        };
        let opened = open_below(at, OsStr::from_bytes(&rest[..step]), flags)?;
        if step == rest.len() {
            return Ok(opened);
        }
        rest = &rest[step + 1..];
        folder = Some(opened);
    }
}

/// Looks at what is at `path` below `from`, without following a link in its place.
pub(crate) fn look(from: BorrowedFd<'_>, path: &Path) -> Result<Statx, Errno> {
    let parent = open_folder(from, path.parent().unwrap_or(Path::new("")))?;
    let name = path.file_name().ok_or(Errno::INVAL)?;
    stat(open_below(parent.as_fd(), name, OFlags::PATH | OFlags::NOFOLLOW)?.as_fd())
}

/// Opens `path` below `from`, on its mount, following no symbolic link.
///
/// `openat2` does it in one call. Where it cannot be used (a system call filter: systemd's
/// `RestrictSUIDSGID=`, which our own unit sets, forbids it, since a filter cannot read its
/// arguments), the way is walked one name at a time, with the same answers.
pub(crate) fn open_below(
    from: BorrowedFd<'_>,
    path: &OsStr,
    flags: OFlags,
) -> Result<OwnedFd, Errno> {
    #[cfg(test)]
    if tests::FILTERED.load(std::sync::atomic::Ordering::Relaxed) {
        return walk(from, path, flags);
    }
    match at_once(from, path, flags) {
        // What a filter says. If it was the folder's own answer, the walk gets it too.
        Err(Errno::NOSYS | Errno::PERM) => walk(from, path, flags),
        other => other,
    }
}

fn at_once(from: BorrowedFd<'_>, path: &OsStr, flags: OFlags) -> Result<OwnedFd, Errno> {
    let resolve = ResolveFlags::BENEATH | ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV;
    loop {
        match rustix::fs::openat2(from, path, flags | OFlags::CLOEXEC, Mode::empty(), resolve) {
            Err(Errno::INTR) => {}
            other => return other,
        }
    }
}

/// Each name is opened from the folder before it, without following a link. It is only a place
/// (`O_PATH`) until it is known to be on the same mount: the server of another one may not answer.
fn walk(from: BorrowedFd<'_>, path: &OsStr, flags: OFlags) -> Result<OwnedFd, Errno> {
    let path = path.as_bytes();
    if path.first() == Some(&b'/') {
        return Err(Errno::XDEV);
    }
    let mount = mount_of(from)?;
    let place = OFlags::PATH | OFlags::NOFOLLOW;
    let mut names = path
        .split(|byte| *byte == b'/')
        .filter(|name| !name.is_empty())
        .peekable();
    let mut reached: Option<OwnedFd> = None;
    while let Some(name) = names.next() {
        if name == b".." {
            return Err(Errno::XDEV);
        }
        let at = reached.as_ref().map_or(from, AsFd::as_fd);
        let name = OsStr::from_bytes(name);
        let next = if names.peek().is_some() {
            match open_at(at, name, place | OFlags::DIRECTORY) {
                Err(Errno::NOTDIR) if is_link(at, name) => return Err(Errno::LOOP),
                other => other?,
            }
        } else {
            open_at(at, name, place | (flags & OFlags::DIRECTORY))?
        };
        if mount_of(next.as_fd())? != mount {
            return Err(Errno::XDEV);
        }
        reached = Some(next);
    }
    let reached = reached.ok_or(Errno::NOENT)?;
    if flags.contains(OFlags::PATH) {
        return Ok(reached);
    }
    // Only folders are opened for reading here, and `.` in one is that folder itself.
    open_at(reached.as_fd(), OsStr::new("."), flags | OFlags::DIRECTORY)
}

fn open_at(from: BorrowedFd<'_>, name: &OsStr, flags: OFlags) -> Result<OwnedFd, Errno> {
    loop {
        match rustix::fs::openat(from, name, flags | OFlags::CLOEXEC, Mode::empty()) {
            Err(Errno::INTR) => {}
            other => return other,
        }
    }
}

fn is_link(folder: BorrowedFd<'_>, name: &OsStr) -> bool {
    rustix::fs::readlinkat(folder, name, Vec::new()).is_ok()
}

/// Which mount an open file is on; before Linux 5.8, which file system.
fn mount_of(file: BorrowedFd<'_>) -> Result<(Option<u64>, u32, u32), Errno> {
    let stat = rustix::fs::statx(
        file,
        c"",
        AtFlags::EMPTY_PATH | AtFlags::STATX_DONT_SYNC,
        StatxFlags::MNT_ID,
    )?;
    Ok(if stat.stx_mask & StatxFlags::MNT_ID.bits() != 0 {
        (Some(stat.stx_mnt_id), 0, 0)
    } else {
        (None, stat.stx_dev_major, stat.stx_dev_minor)
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use std::{fs, os::unix::fs::symlink, sync::atomic::AtomicBool};

    use super::*;

    /// As if a filter forbade `openat2`. It stays set for the tests beside the one that sets it,
    /// which is no harm: the answers are the same.
    pub(crate) static FILTERED: AtomicBool = AtomicBool::new(false);

    /// Which file was opened, or why none was.
    fn answer(opened: Result<OwnedFd, Errno>) -> Result<(u64, bool), Errno> {
        let stat = stat(opened?.as_fd())?;
        Ok((stat.stx_ino, is_folder(&stat)))
    }

    #[test]
    fn the_walk_answers_as_openat2_does() {
        let place = tempfile::tempdir().unwrap();
        let root = place.path().join("root");
        fs::create_dir_all(root.join("a/b/c")).unwrap();
        fs::create_dir(place.path().join("outside")).unwrap();
        fs::write(root.join("a/file"), "text").unwrap();
        symlink("a", root.join("inside")).unwrap();
        symlink("../outside", root.join("outside")).unwrap();
        symlink("nowhere", root.join("a/broken")).unwrap();
        let from = fs::File::open(&root).unwrap();

        let folder = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW;
        let any = OFlags::PATH | OFlags::NOFOLLOW;
        for path in [
            ".",
            "a",
            "a/b",
            "a/b/c",
            "a//b",
            "a/./b",
            "a/file",
            "a/file/x",
            "a/none",
            "none/b",
            "inside",
            "inside/b",
            "outside",
            "a/broken",
            "../outside",
            "/",
            "",
        ] {
            for flags in [folder, any] {
                let path = OsStr::new(path);
                assert_eq!(
                    answer(walk(from.as_fd(), path, flags)),
                    answer(at_once(from.as_fd(), path, flags)),
                    "{path:?} with {flags:?}"
                );
            }
        }
    }

    #[test]
    fn the_walk_enters_no_other_mount() {
        let from = fs::File::open("/").unwrap();
        let folder = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW;
        for path in ["proc", "proc/self"] {
            let path = OsStr::new(path);
            assert_eq!(walk(from.as_fd(), path, folder).unwrap_err(), Errno::XDEV);
        }
    }
}
