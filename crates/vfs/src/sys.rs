//! What the system says of a file, and how an open file is reached again.

use std::{
    os::fd::{AsFd, AsRawFd as _},
    sync::{Mutex, MutexGuard, PoisonError},
};

use fuser::Errno;
use rustix::fs::{AtFlags, FileType, Mode, OFlags, StatxFlags, StatxTimestamp};

use crate::{FileId, Moment};

/// How a name in a folder is opened to know it: nothing is read, and a link is not followed.
pub(crate) const TO_KNOW: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// The way from an open file to itself, for calls that take no `O_PATH` descriptor. It names what is open, not a
/// path in the storage. A process that is not dumpable reaches its own.
pub(crate) fn itself(file: impl AsFd) -> String {
    format!("/proc/self/fd/{}", file.as_fd().as_raw_fd())
}

/// The kernel's error as FUSE sends it.
pub(crate) fn errno(problem: rustix::io::Errno) -> Errno {
    Errno::from_i32(problem.raw_os_error())
}

/// Locks, also after a panic elsewhere: what is behind our locks is changed in single steps.
pub(crate) fn held<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Seconds and nanoseconds since 1970.
pub(crate) type Time = (i64, u32);

/// A file as it was at one moment.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Stat {
    pub(crate) device: (u32, u32),
    /// The mount it is on; 0 where the kernel does not say.
    pub(crate) mount: u64,
    pub(crate) inode: u64,
    pub(crate) birth: Option<Time>,
    pub(crate) kind: FileType,
    /// The permission bits only.
    pub(crate) mode: u16,
    pub(crate) size: u64,
    pub(crate) blocks: u64,
    pub(crate) block_size: u32,
    pub(crate) links: u32,
    pub(crate) user: u32,
    pub(crate) group: u32,
    pub(crate) accessed: Time,
    pub(crate) modified: Time,
    pub(crate) changed: Time,
}

/// What tells a file from every other, also from a later one with the same inode number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity {
    device: (u32, u32),
    inode: u64,
    birth: Option<Time>,
}

impl Stat {
    /// Of what is open, also with `O_PATH`.
    pub(crate) fn of(file: impl AsFd) -> rustix::io::Result<Self> {
        Self::at(file, "")
    }

    /// Of `name` in the open folder; of what is open itself for an empty name.
    pub(crate) fn at(folder: impl AsFd, name: impl rustix::path::Arg) -> rustix::io::Result<Self> {
        let how = AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW;
        let what = StatxFlags::BASIC_STATS | StatxFlags::BTIME | StatxFlags::MNT_ID;
        let found = rustix::fs::statx(folder, name, how, what)?;
        let time = |at: StatxTimestamp| (at.tv_sec, at.tv_nsec);
        Ok(Self {
            device: (found.stx_dev_major, found.stx_dev_minor),
            mount: if found.stx_mask & StatxFlags::MNT_ID.bits() == 0 {
                0
            } else {
                found.stx_mnt_id
            },
            inode: found.stx_ino,
            birth: (found.stx_mask & StatxFlags::BTIME.bits() != 0).then(|| time(found.stx_btime)),
            kind: FileType::from_raw_mode(found.stx_mode.into()),
            mode: found.stx_mode & 0o7777,
            size: found.stx_size,
            blocks: found.stx_blocks,
            block_size: found.stx_blksize,
            links: found.stx_nlink,
            user: found.stx_uid,
            group: found.stx_gid,
            accessed: time(found.stx_atime),
            modified: time(found.stx_mtime),
            changed: time(found.stx_ctime),
        })
    }

    pub(crate) fn id(&self) -> FileId {
        FileId {
            inode: self.inode,
            born: self.birth.map(|(seconds, nanos)| Moment { seconds, nanos }),
        }
    }

    pub(crate) fn identity(&self) -> Identity {
        Identity {
            device: self.device,
            inode: self.inode,
            birth: self.birth,
        }
    }

    /// Whether it is on the same disk, and not on one that was mounted below.
    pub(crate) fn is_beside(&self, other: &Self) -> bool {
        self.device == other.device && self.mount == other.mount
    }

    pub(crate) fn is_file(&self) -> bool {
        self.kind == FileType::RegularFile
    }

    pub(crate) fn is_folder(&self) -> bool {
        self.kind == FileType::Directory
    }
}

impl Identity {
    /// Tells two files apart that had the same inode number one after the other. The kernel needs it to differ, not
    /// to grow.
    pub(crate) fn generation(&self) -> u64 {
        let (seconds, nanos) = self.birth.unwrap_or_default();
        seconds
            .cast_unsigned()
            .wrapping_mul(1_000_000_000)
            .wrapping_add(nanos.into())
    }
}

/// Does `change` to a file that is ours. Where the file's own permissions forbid it, they allow it for that moment:
/// a mark can be on a file the user made read-only. There is no other way without rights: the kernel asks for them for
/// every change of an attribute. A crash in this moment leaves the file writable for its owner.
pub(crate) fn although_read_only<T>(
    file: impl AsFd,
    mut change: impl FnMut() -> rustix::io::Result<T>,
) -> rustix::io::Result<T> {
    match change() {
        Err(rustix::io::Errno::ACCESS | rustix::io::Errno::PERM) => {}
        done => return done,
    }
    let way = itself(&file);
    let mode = Stat::of(&file)?.mode;
    let open = mode | 0o600;
    rustix::fs::chmod(way.as_str(), Mode::from_raw_mode(open.into()))?;
    let done = change();
    // Unless the user changed them in this moment.
    if Stat::of(&file)?.mode == open {
        rustix::fs::chmod(way.as_str(), Mode::from_raw_mode(mode.into()))?;
    }
    done
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn two_files_have_two_identities() {
        let folder = tempfile::tempdir().unwrap();
        let one = std::fs::File::create(folder.path().join("a")).unwrap();
        let two = std::fs::File::create(folder.path().join("b")).unwrap();
        let first = Stat::of(&one).unwrap();
        assert!(first.is_file() && !first.is_folder());
        assert_eq!(first.identity(), Stat::of(&one).unwrap().identity());
        assert_ne!(first.identity(), Stat::of(&two).unwrap().identity());
    }

    #[test]
    fn permissions_are_as_before_after_a_change_they_forbid() {
        if rustix::process::geteuid().is_root() {
            return; // Nothing is forbidden to root.
        }
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        std::fs::write(&path, "x").unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o444)).unwrap();
        let known = rustix::fs::open(&path, TO_KNOW, Mode::empty()).unwrap();
        let way = itself(&known);
        let how = OFlags::RDWR | OFlags::CLOEXEC;
        let opened = although_read_only(&known, || {
            rustix::fs::open(way.as_str(), how, Mode::empty())
        });
        assert!(opened.is_ok());
        assert_eq!(Stat::of(&known).unwrap().mode, 0o444);
    }
}
