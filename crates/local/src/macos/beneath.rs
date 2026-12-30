//! Opening what is below a folder without ever leaving it: the way is walked one name at a time, each
//! opened from the folder before it and never through a link, no `..` exists (paths are checked names),
//! and no other mounted file system is entered.

use std::{
    ffi::OsStr,
    os::fd::{AsFd, BorrowedFd, OwnedFd},
};

use rustix::{
    fs::{Mode, OFlags},
    io::Errno,
};

use super::stat::Volume;
use crate::{name::RelPath, stat::Stat};

/// A folder as a place to work from: it need not be readable for that.
pub(super) const FOLDER: OFlags = OFlags::from_bits_retain(libc::O_SEARCH.cast_unsigned())
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// A folder, and the way to what is below it.
#[derive(Debug)]
pub(crate) struct Beneath {
    fd: OwnedFd,
    volume: Volume,
}

impl Beneath {
    /// Below the folder `fd`, opened for reading.
    pub(crate) fn new(fd: OwnedFd) -> Result<Self, Errno> {
        let volume = Stat::of(&fd)?.volume;
        Ok(Self { fd, volume })
    }

    /// Linux' other way to do this; here there is only one.
    #[cfg(any(test, feature = "testing"))]
    #[allow(
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "Linux' own changes it"
    )]
    pub(crate) fn forbid_openat2(&mut self) {}

    pub(crate) fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    pub(crate) fn volume(&self) -> Volume {
        self.volume
    }

    /// The folder at `path`, as a place to work from.
    ///
    /// `NOTDIR` or `LOOP` when a part of the way is a link or no folder, `XDEV` when it is on
    /// another file system.
    pub(crate) fn folder(&self, path: &RelPath) -> Result<OwnedFd, Errno> {
        let mut folder = rustix::fs::openat(&self.fd, c".", FOLDER, Mode::empty())?;
        for name in path.parts() {
            folder = rustix::fs::openat(&folder, name, FOLDER, Mode::empty())?;
            // A disk mounted over one of the root's folders is not the root's.
            if Stat::of(&folder)?.volume != self.volume {
                return Err(Errno::XDEV);
            }
        }
        Ok(folder)
    }

    /// The item `name` in `folder`; `None` when it is on another file system.
    pub(crate) fn stat_at(&self, folder: impl AsFd, name: &OsStr) -> Result<Option<Stat>, Errno> {
        let stat = Stat::at(folder, name)?;
        Ok((stat.volume == self.volume).then_some(stat))
    }
}

/// `folder`, opened as a place to work from, opened for reading its names.
pub(crate) fn readable(folder: impl AsFd) -> Result<OwnedFd, Errno> {
    rustix::fs::openat(
        folder,
        c".",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}
