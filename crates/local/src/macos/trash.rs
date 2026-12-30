//! The Trash, by the call the Finder's own programs use (`trashItemAtURL`), so that "Put Back" knows where an item
//! was. It is closed to programs without the user's consent for the whole disk: what is in it is therefore asked
//! through what was opened before, where the way by its path is refused.

use std::{
    ffi::OsStr,
    io,
    os::{
        fd::{AsFd, OwnedFd},
        unix::{ffi::OsStrExt as _, fs::DirBuilderExt as _},
    },
    path::{Path, PathBuf},
};

use objc2::rc::autoreleasepool;
use objc2_foundation::{
    NSCocoaErrorDomain, NSError, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask,
    NSURL,
};
use rustix::{
    fs::{Mode, OFlags, RenameFlags},
    io::Errno,
};

use crate::{
    error::{During as _, Error, TrashProblem, Unexpected},
    name::Name,
    stat::Stat,
};

/// Moves what is at `path` into the Trash; where it is then.
pub(crate) fn take_to_the_trash(path: &Path, _held: Option<&OwnedFd>) -> Result<PathBuf, Error> {
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(path).ok_or(Error::Name)?;
        let mut now = None;
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, Some(&mut now))
            .map_err(|error| refusal(&error))?;
        // It went, and nobody says where: that is no "nothing was changed".
        now.and_then(|now| now.to_file_path())
            .ok_or_else(|| Error::Trash(TrashProblem::NoneHere).late())
    })
}

/// Whether the disk of the folder at `root` has a Trash.
pub(crate) fn trash_is_there(root: &Path) -> Result<(), Error> {
    autoreleasepool(|_| {
        let root = NSURL::from_directory_path(root).ok_or(Error::Name)?;
        NSFileManager::defaultManager()
            .URLForDirectory_inDomain_appropriateForURL_create_error(
                NSSearchPathDirectory::TrashDirectory,
                NSSearchPathDomainMask::UserDomainMask,
                Some(&root),
                false,
            )
            .map(drop)
            .map_err(|error| match refusal(&error) {
                // A disk without one: a server's, or one that cannot be written to.
                Error::Changed(_) | Error::Io { .. } => Error::Trash(TrashProblem::NoneHere),
                error => error,
            })
    })
}

/// Makes the folder a test uses as its trash.
pub(crate) fn make_trash_folder(path: &Path) -> io::Result<()> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
}

/// Renames by whole paths, replacing nothing.
pub(crate) fn rename_paths(from: &Path, to: &Path) -> Result<(), Errno> {
    let here = rustix::fs::CWD;
    rustix::fs::renameat_with(here, from, here, to, RenameFlags::NOREPLACE)
}

/// Renames the item at the path `from` to `new` in `to`, replacing nothing.
pub(crate) fn rename_from_path(from: &Path, to: impl AsFd, new: &OsStr) -> Result<(), Errno> {
    rustix::fs::renameat_with(rustix::fs::CWD, from, to, new, RenameFlags::NOREPLACE)
}

/// Why the system did not take an item. Its text may hold the item's name, so only the number is kept.
fn refusal(error: &NSError) -> Error {
    // `Foundation/FoundationErrors.h`.
    const NO_SUCH_FILE: isize = 4;
    const NO_SUCH_FILE_TO_READ: isize = 260;
    const NO_PERMISSION: isize = 513;
    const OUT_OF_SPACE: isize = 640;
    const READ_ONLY: isize = 642;
    const UNSUPPORTED: isize = 3328;
    let what = "move to the trash";
    // SAFETY: a constant of the framework's, there since before it can be asked for.
    #[allow(unsafe_code, reason = "a constant of the framework's")]
    let is_cocoas = &*error.domain() == unsafe { NSCocoaErrorDomain };
    match error.code() {
        NO_SUCH_FILE | NO_SUCH_FILE_TO_READ if is_cocoas => Error::Changed(Unexpected::Gone),
        NO_PERMISSION if is_cocoas => Error::Denied { what },
        OUT_OF_SPACE if is_cocoas => Error::NoSpace,
        READ_ONLY if is_cocoas => Error::ReadOnly,
        UNSUPPORTED if is_cocoas => Error::Trash(TrashProblem::NoneHere),
        code => Error::Io {
            what,
            source: io::Error::other(format!("macOS answered with error {code}")),
        },
    }
}

/// Opens the item only to follow it: that asks for no permission to read, fetches nothing, and does not keep a
/// disk from being ejected. `None` for what cannot be opened, such as a socket.
#[allow(clippy::unnecessary_wraps, reason = "on Windows it can be refused")]
pub(crate) fn hold(dir: &OwnedFd, name: &Name) -> Result<Option<OwnedFd>, Error> {
    let flags = OFlags::from_bits_retain((libc::O_EVTONLY | libc::O_SYMLINK).cast_unsigned())
        | OFlags::NONBLOCK
        | OFlags::CLOEXEC;
    Ok(rustix::fs::openat(dir, name.as_os_str(), flags, Mode::empty()).ok())
}

/// What is at `now` in the trash, and whether the trash can be read.
pub(crate) fn look_at_trashed(held: Option<&OwnedFd>, now: &Path) -> Result<(Stat, bool), Error> {
    match Stat::at_path(now) {
        Ok(stat) => {
            let is_open = !stat.is_dir() || crate::unix::open_through_links(now).is_ok();
            Ok((stat, is_open))
        }
        Err(errno @ (Errno::PERM | Errno::ACCESS)) => {
            let refused = || Error::os("look at a trashed item", errno);
            let held = held.ok_or_else(refused)?;
            let path = rustix::fs::getpath(held).during("look at a trashed item")?;
            // By the end of the path: the beginning can be written in two ways.
            let is_there =
                Path::new(OsStr::from_bytes(path.to_bytes())).file_name() == now.file_name();
            if is_there {
                let stat = Stat::of(held).during("look at a trashed item")?;
                Ok((stat, false))
            } else {
                Err(refused())
            }
        }
        Err(errno) => Err(Error::os("look at a trashed item", errno)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_systems_trash_takes_a_file_and_says_where_it_is() {
        // On the disk of the home folder, whose Trash is there.
        let home = std::env::var_os("HOME").unwrap();
        let folder = tempfile::tempdir_in(home).unwrap();
        let path = folder.path().join("asya drive test.txt");
        std::fs::write(&path, "x").unwrap();
        let before = Stat::at_path(&path).unwrap();
        let now = take_to_the_trash(&path, None).unwrap();
        assert!(!path.exists());
        let after = Stat::at_path(&now).unwrap();
        assert_eq!(after.identity(0), before.identity(0));
        std::fs::remove_file(now).unwrap();
        assert!(matches!(
            take_to_the_trash(&path, None),
            Err(Error::Changed(Unexpected::Gone))
        ));
    }
}
