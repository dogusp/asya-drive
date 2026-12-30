//! Opening what is below a folder without ever leaving it: the way is walked one name at a time, each opened from
//! the folder before it. No link, junction or mount point is followed, and nothing else leads to another disk; a
//! name holds neither `\` nor `:`, and no `..` exists (paths are checked names).

use std::{
    ffi::OsStr,
    os::windows::io::{AsHandle, BorrowedHandle, OwnedHandle},
};

use super::{
    Errno,
    open::{self, ALL, FOLDER, How, NAMES},
    stat::{Volume, expect_folder},
};
use crate::{name::RelPath, stat::Stat};

/// A folder, and the way to what is below it.
#[derive(Debug)]
pub(crate) struct Beneath {
    folder: OwnedHandle,
    volume: Volume,
}

impl Beneath {
    /// Below `folder`, opened for reading.
    pub(crate) fn new(folder: OwnedHandle) -> Result<Self, Errno> {
        let volume = Stat::of(&folder)?.volume;
        Ok(Self { folder, volume })
    }

    /// Linux' other way to do this; here there is only one.
    #[cfg(any(test, feature = "testing"))]
    #[allow(
        clippy::unused_self,
        clippy::needless_pass_by_ref_mut,
        reason = "Linux' own changes it"
    )]
    pub(crate) fn forbid_openat2(&mut self) {}

    pub(crate) fn fd(&self) -> BorrowedHandle<'_> {
        self.folder.as_handle()
    }

    pub(crate) fn volume(&self) -> Volume {
        self.volume
    }

    /// The folder at `path`, as a place to work from.
    ///
    /// `NOTDIR` or `LOOP` when a part of the way is a link or no folder.
    pub(crate) fn folder(&self, path: &RelPath) -> Result<OwnedHandle, Errno> {
        let mut folder = open::again(&self.folder, &TO_WORK)?;
        for name in path.parts() {
            folder = folder_at(&folder, name)?;
        }
        Ok(folder)
    }

    /// The item `name` in `folder`; `None` when it is on another file system.
    pub(crate) fn stat_at(
        &self,
        folder: impl AsHandle,
        name: &OsStr,
    ) -> Result<Option<Stat>, Errno> {
        let stat = Stat::at(folder, name)?;
        Ok((stat.volume == self.volume).then_some(stat))
    }
}

const TO_WORK: How = How {
    access: FOLDER,
    share: ALL,
    options: 0,
};

/// The folder `name` in `dir`, as a place to work from.
pub(super) fn folder_at(dir: impl AsHandle, name: &OsStr) -> Result<OwnedHandle, Errno> {
    let folder = open::at(dir, name, &TO_WORK)?;
    expect_folder(&folder)?;
    Ok(folder)
}

/// `folder`, opened as a place to work from, opened for reading its names.
pub(crate) fn readable(folder: impl AsHandle) -> Result<OwnedHandle, Errno> {
    let how = How {
        access: NAMES,
        ..TO_WORK
    };
    open::again(folder, &how)
}
