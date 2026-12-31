//! Which file systems a sync root can be on.

use std::os::fd::AsFd;

use rustix::io::Errno;

use super::calls::folds_names;
use crate::system::{FileSystem, Kind};

/// What `statfs` says the file system of `fd` is.
fn magic_of(fd: impl AsFd) -> Result<u32, Errno> {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "the magic numbers are 32 bits, sign-extended on some architectures"
    )]
    let magic = rustix::fs::fstatfs(fd)?.f_type as u32;
    Ok(magic)
}

/// Whether one `syncfs` puts all files of the file system of `fd` on its disk, with their attributes.
pub(super) fn is_written_whole(fd: impl AsFd) -> Result<bool, Errno> {
    magic_of(fd).map(writes_whole)
}

/// Those whose own `sync_fs` waits until their journal is on the disk, and those that have no disk. The kernel answers
/// `syncfs` with success also where a file system has none or does nothing in it: `fuse_sync_fs` asks only a server of
/// virtiofs, so on every other FUSE mount nothing is written (read in Linux 6.12: `fs/sync.c`, `fs/fuse/inode.c`, and the
/// `sync_fs` of each of these).
fn writes_whole(magic: u32) -> bool {
    matches!(
        magic,
        // ext4, Btrfs, bcachefs, XFS, F2FS, tmpfs, ramfs.
        0xef53 | 0x9123_683e | 0xca45_1a4e | 0x5846_5342 | 0xf2f5_2010 | 0x0102_1994 | 0x8584_58f6
    )
}

impl FileSystem {
    pub(crate) fn of(fd: impl AsFd) -> Result<Self, Errno> {
        let fd = fd.as_fd();
        let (mut kind, mut name) = classify(magic_of(fd)?);
        // Linux cannot change only the spelling of a name there, which the other side may ask for.
        if cfg!(not(any(test, feature = "testing"))) && folds_names(fd) {
            (kind, name) = (Kind::Unsuitable, "a folder that ignores capitals");
        }
        Ok(Self {
            kind,
            name,
            id: rustix::fs::fstatvfs(fd)?.f_fsid,
        })
    }
}

/// By `statfs`'s type (`linux/magic.h` and the file systems' own headers). What is not known to
/// have all Asya Drive needs is unsuitable.
///
/// XFS and F2FS fill `f_fsid` with the device number, the others here with (part of) the UUID on
/// the disk.
fn classify(magic: u32) -> (Kind, &'static str) {
    const STABLE: Kind = Kind::Good { stable_id: true };
    const BY_DEVICE: Kind = Kind::Good { stable_id: false };
    match magic {
        0xef53 => (STABLE, "ext4"),
        0x9123_683e => (STABLE, "Btrfs"),
        0xca45_1a4e => (STABLE, "bcachefs"),
        0x2fc1_2fc1 => (STABLE, "ZFS"),
        0x5846_5342 => (BY_DEVICE, "XFS"),
        0xf2f5_2010 => (BY_DEVICE, "F2FS"),
        0x0102_1994 => (Kind::Volatile, "tmpfs"),
        0x8584_58f6 => (Kind::Volatile, "ramfs"),
        0x6969 => (Kind::Remote, "NFS"),
        0x517b | 0xff53_4d42 | 0xfe53_4d42 => (Kind::Remote, "SMB"),
        0x6573_5546 => (Kind::Remote, "FUSE"),
        0x5346_414f | 0x6b41_4653 => (Kind::Remote, "AFS"),
        0x7375_7245 => (Kind::Remote, "Coda"),
        0x00c3_6400 => (Kind::Remote, "Ceph"),
        0x0102_1997 => (Kind::Remote, "9p"),
        0x7461_636f => (Kind::Remote, "OCFS2"),
        0x0116_1970 => (Kind::Remote, "GFS2"),
        0x786f_4256 => (Kind::Remote, "VirtualBox shared folder"),
        0x9fa0 | 0x6265_6572 | 0x6462_6720 | 0x6367_7270 | 0x0027_e0eb | 0x1cd1 => {
            (Kind::Remote, "a system folder")
        }
        0x4d44 => (Kind::Unsuitable, "FAT"),
        0x2011_bab0 => (Kind::Unsuitable, "exFAT"),
        0x5346_544e | 0x7366_746e => (Kind::Unsuitable, "NTFS"),
        0x794c_7630 => (Kind::Unsuitable, "OverlayFS"),
        0xf15f => (Kind::Unsuitable, "eCryptfs"),
        _ => (Kind::Unsuitable, "an unknown file system"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_file_systems_known_to_be_good_are() {
        assert_eq!(classify(0xef53).0, Kind::Good { stable_id: true });
        assert_eq!(classify(0x5846_5342).0, Kind::Good { stable_id: false });
        assert_eq!(classify(0x6573_5546).0, Kind::Remote);
        assert_eq!(classify(0x4d44).0, Kind::Unsuitable);
        assert_eq!(classify(0x1234_5678).0, Kind::Unsuitable);
    }

    /// The kernel says that all went well there and wrote nothing.
    #[test]
    fn no_file_system_that_may_do_nothing_is_written_as_a_whole() {
        for magic in [0xef53, 0x9123_683e, 0x5846_5342, 0xf2f5_2010, 0x0102_1994] {
            assert!(writes_whole(magic), "{magic:#x}");
        }
        // FUSE, NFS, SMB, 9p, OverlayFS, ZFS, one nobody knows.
        for magic in [
            0x6573_5546,
            0x6969,
            0xff53_4d42,
            0x0102_1997,
            0x794c_7630,
            0x2fc1_2fc1,
            0x1234_5678,
        ] {
            assert!(!writes_whole(magic), "{magic:#x}");
        }
    }
}
