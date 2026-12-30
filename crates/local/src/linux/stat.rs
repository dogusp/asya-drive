//! What `statx` says of an item.

use std::os::fd::{AsFd, AsRawFd as _};

use rustix::{
    fs::{AtFlags, FileType, StatxFlags},
    io::Errno,
    path::Arg,
};

use crate::item::{FileState, FolderState, Identity, Item, Timestamp};

/// Which mounted file system something is on, for as long as the system runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Volume {
    /// The device; each Btrfs subvolume has its own.
    pub(crate) device: (u32, u32),
    /// The mount, where the kernel says (5.8 and later): a bind mount of the same disk is another.
    pub(crate) mount: Option<u64>,
}

/// A folder, and when its names last changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Brief {
    volume: Volume,
    inode: u64,
    mtime: Timestamp,
    ctime: Timestamp,
}

/// `statx`'s answer, before the file system's id is known.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stat {
    pub(crate) volume: Volume,
    pub(crate) file_type: FileType,
    pub(crate) inode: u64,
    pub(crate) birth: Option<Timestamp>,
    pub(crate) size: u64,
    pub(crate) mtime: Timestamp,
    pub(crate) ctime: Timestamp,
    pub(crate) mode: u32,
    pub(crate) links: u32,
    pub(crate) uid: u32,
    pub(crate) gid: u32,
}

impl Stat {
    /// The item called `name` in `dir`; a link is not followed and nothing is mounted.
    pub(crate) fn at(dir: impl AsFd, name: impl Arg) -> Result<Self, Errno> {
        Self::ask(dir, name, AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT)
    }

    /// What is at `path`; a link at its end is not followed.
    pub(crate) fn at_path(path: &std::path::Path) -> Result<Self, Errno> {
        Self::at(rustix::fs::CWD, path)
    }

    /// What `fd` is open on.
    pub(crate) fn of(fd: impl AsFd) -> Result<Self, Errno> {
        Self::ask(fd, c"", AtFlags::EMPTY_PATH)
    }

    fn ask(dir: impl AsFd, name: impl Arg, flags: AtFlags) -> Result<Self, Errno> {
        // What is known without asking another machine: every file system a root can be on always
        // knows, and one mounted inside the root must not make us wait for its server.
        let stat = rustix::fs::statx(
            dir,
            name,
            flags | AtFlags::STATX_DONT_SYNC,
            StatxFlags::BASIC_STATS | StatxFlags::BTIME | StatxFlags::MNT_ID,
        )?;
        let time = |time: rustix::fs::StatxTimestamp| Timestamp {
            sec: time.tv_sec,
            nsec: time.tv_nsec,
        };
        let has = |flag: StatxFlags| stat.stx_mask & flag.bits() != 0;
        Ok(Self {
            volume: Volume {
                device: (stat.stx_dev_major, stat.stx_dev_minor),
                mount: has(StatxFlags::MNT_ID).then_some(stat.stx_mnt_id),
            },
            file_type: FileType::from_raw_mode(stat.stx_mode.into()),
            inode: stat.stx_ino,
            birth: has(StatxFlags::BTIME).then(|| time(stat.stx_btime)),
            size: stat.stx_size,
            mtime: time(stat.stx_mtime),
            ctime: time(stat.stx_ctime),
            mode: u32::from(stat.stx_mode) & 0o7777,
            links: stat.stx_nlink,
            uid: stat.stx_uid,
            gid: stat.stx_gid,
        })
    }

    /// Which mount `name` in `dir` is on, and nothing else: asked first about what may be the top
    /// of another file system, which then need not answer. `None` before Linux 5.8.
    pub(crate) fn mount_at(dir: impl AsFd, name: impl Arg) -> Result<Option<u64>, Errno> {
        Self::mount(dir, name, AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT)
    }

    /// Which mount `fd` is on.
    pub(crate) fn mount_of(fd: impl AsFd) -> Result<Option<u64>, Errno> {
        Self::mount(fd, c"", AtFlags::EMPTY_PATH)
    }

    fn mount(dir: impl AsFd, name: impl Arg, flags: AtFlags) -> Result<Option<u64>, Errno> {
        let flags = flags | AtFlags::STATX_DONT_SYNC;
        let stat = rustix::fs::statx(dir, name, flags, StatxFlags::MNT_ID)?;
        Ok((stat.stx_mask & StatxFlags::MNT_ID.bits() != 0).then_some(stat.stx_mnt_id))
    }

    pub(crate) fn identity(&self, fs_id: u64) -> Identity {
        Identity {
            fs_id,
            inode: self.inode,
            birth: self.birth,
        }
    }

    pub(crate) fn file(&self, fs_id: u64) -> FileState {
        FileState {
            identity: self.identity(fs_id),
            size: self.size,
            mtime: self.mtime,
            ctime: self.ctime,
            mode: self.mode,
            links: self.links,
        }
    }

    pub(crate) fn folder(&self, fs_id: u64) -> FolderState {
        FolderState {
            identity: self.identity(fs_id),
            mtime: self.mtime,
            ctime: self.ctime,
            mode: self.mode,
        }
    }

    pub(crate) fn item(&self, fs_id: u64) -> Item {
        match self.file_type {
            FileType::RegularFile => Item::File(self.file(fs_id)),
            FileType::Directory => Item::Folder(self.folder(fs_id)),
            FileType::Symlink => Item::Link(self.identity(fs_id)),
            _ => Item::Special(self.identity(fs_id)),
        }
    }

    /// What tells whether a folder's names changed.
    pub(crate) fn brief(&self) -> Brief {
        Brief {
            volume: self.volume,
            inode: self.inode,
            mtime: self.mtime,
            ctime: self.ctime,
        }
    }

    pub(crate) fn is_dir(&self) -> bool {
        self.file_type == FileType::Directory
    }

    pub(crate) fn is_file(&self) -> bool {
        self.file_type == FileType::RegularFile
    }
}

/// The path of an open descriptor, for the calls that take no descriptor opened with `O_PATH`.
pub(crate) fn proc_path(fd: impl AsFd) -> String {
    format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd())
}
