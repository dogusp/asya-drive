//! What only Linux says about a file system.

use std::os::fd::AsFd;

use rustix::io::Errno;

/// `statfs`'s types of the file systems that live on another machine, or in another program that
/// may reach one (FUSE: sshfs, rclone): `linux/magic.h` and the file systems' own headers.
const REMOTE_FILE_SYSTEMS: [u32; 10] = [
    0x6969,      // NFS
    0x517b,      // SMB
    0xff53_4d42, // CIFS
    0xfe53_4d42, // SMB 2 and 3
    0x6573_5546, // FUSE
    0x5346_414f, // AFS
    0x7375_7245, // Coda
    0x00c3_6400, // Ceph
    0x0102_1997, // 9p
    0x7461_636f, // OCFS2
];

/// Whether the folder is on a file system that other machines may write to, or that cannot be told
/// from one.
pub(super) fn is_remote(folder: impl AsFd) -> Result<bool, Errno> {
    Ok(is_remote_type(rustix::fs::fstatfs(folder)?.f_type))
}

/// Has the disk write what it holds of this file or folder.
pub(super) fn flush(file: impl AsFd) -> Result<(), Errno> {
    rustix::fs::fsync(file)
}

/// Whether the error says that the file system does not know what it was asked for.
pub(super) fn has_no_flags(error: Errno) -> bool {
    matches!(error, Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP)
}

fn is_remote_type(kind: impl TryInto<i64>) -> bool {
    // The kernel's type is a signed or unsigned long, by architecture; the numbers are 32 bits.
    let Ok(kind) = kind.try_into() else {
        return true;
    };
    let low = u32::try_from(kind & 0xffff_ffff).unwrap_or(0);
    REMOTE_FILE_SYSTEMS.contains(&low)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_systems_of_other_machines_are_told_apart() {
        // ext4, Btrfs, XFS, tmpfs, overlayfs.
        for local in [
            0xef53_i64,
            0x9123_683e,
            0x5846_5342,
            0x0102_1994,
            0x794c_7630,
        ] {
            assert!(!is_remote_type(local), "{local:#x}");
        }
        // NFS, SMB 3 as an unsigned and as a sign-extended long, FUSE.
        for remote in [0x6969_i64, 0xfe53_4d42, -28_095_166, 0x6573_5546] {
            assert!(is_remote_type(remote), "{remote:#x}");
        }
    }
}
