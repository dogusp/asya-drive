//! Asking what an item is.

use std::os::fd::AsFd;

use rustix::{
    fs::{AtFlags, FileType},
    io::Errno,
    path::Arg,
};

use crate::{
    item::Timestamp,
    stat::{Shape, Stat},
};

/// `sys/stat.h`: what is in it is somewhere else (iCloud, another cloud's program), and is fetched when
/// somebody reads it.
const SF_DATALESS: u32 = 0x4000_0000;

/// The number of a mounted file system.
pub(crate) type DeviceId = i32;

/// Which mounted file system something is on, for as long as it is mounted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Volume {
    pub(crate) device: DeviceId,
}

/// Whose an item is.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Owner {
    pub(crate) uid: u32,
    pub(crate) gid: u32,
}

impl Stat {
    /// The item called `name` in `dir`; a link is not followed.
    pub(crate) fn at(dir: impl AsFd, name: impl Arg) -> Result<Self, Errno> {
        rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map(|stat| Self::from(&stat))
    }

    /// What is at `path`; a link at its end is not followed.
    pub(crate) fn at_path(path: &std::path::Path) -> Result<Self, Errno> {
        Self::at(rustix::fs::CWD, path)
    }

    /// What `fd` is open on.
    pub(crate) fn of(fd: impl AsFd) -> Result<Self, Errno> {
        rustix::fs::fstat(fd).map(|stat| Self::from(&stat))
    }
}

impl From<&rustix::fs::Stat> for Stat {
    fn from(stat: &rustix::fs::Stat) -> Self {
        let time = |sec: i64, nsec: i64| Timestamp {
            sec,
            nsec: u32::try_from(nsec).unwrap_or(0),
        };
        Self {
            volume: Volume {
                device: stat.st_dev,
            },
            shape: match FileType::from_raw_mode(stat.st_mode) {
                // Reading it would fetch it, which the user did not ask for.
                _ if stat.st_flags & SF_DATALESS != 0 => Shape::Special,
                FileType::RegularFile => Shape::File,
                FileType::Directory => Shape::Folder,
                FileType::Symlink => Shape::Link,
                _ => Shape::Special,
            },
            inode: stat.st_ino,
            birth: Some(time(stat.st_birthtime, stat.st_birthtime_nsec)),
            size: u64::try_from(stat.st_size).unwrap_or(0),
            mtime: time(stat.st_mtime, stat.st_mtime_nsec),
            ctime: time(stat.st_ctime, stat.st_ctime_nsec),
            mode: u32::from(stat.st_mode) & 0o7777,
            links: stat.st_nlink.into(),
            owner: Owner {
                uid: stat.st_uid,
                gid: stat.st_gid,
            },
        }
    }
}
