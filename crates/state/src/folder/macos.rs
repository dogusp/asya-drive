//! What only macOS says about a file system.

use std::os::fd::AsFd;

use rustix::io::Errno;

/// `MNT_LOCAL` of `sys/mount.h`: the file system is stored on this machine.
const STORED_HERE: u32 = 0x1000;

/// Whether the folder is on a file system that other machines may write to, or that cannot be told
/// from one: anything but Apple's own two on a disk of this machine.
pub(super) fn is_remote(folder: impl AsFd) -> Result<bool, Errno> {
    let stat = rustix::fs::fstatfs(folder)?;
    let kind = stat.f_fstypename.map(|letter| letter.to_ne_bytes()[0]);
    let kind = kind.split(|byte| *byte == 0).next().unwrap_or_default();
    Ok(stat.f_flags & STORED_HERE == 0 || !matches!(kind, b"apfs" | b"hfs"))
}

/// Has the disk write what it holds of this file or folder. `fsync` alone leaves it in the disk's own
/// memory here; a file system that knows no more than that gets that.
pub(super) fn flush(file: impl AsFd) -> Result<(), Errno> {
    match rustix::fs::fcntl_fullfsync(&file) {
        Err(error) if has_no_flags(error) || error == Errno::NOTTY => rustix::fs::fsync(file),
        done => done,
    }
}

/// Whether the error says that the file system does not know what it was asked for.
pub(super) fn has_no_flags(error: Errno) -> bool {
    matches!(
        error,
        Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP | Errno::NOTSUP
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_of_this_machine_is_not_remote() {
        let dir = tempfile::tempdir().unwrap();
        let folder = std::fs::File::open(dir.path()).unwrap();
        assert!(!is_remote(&folder).unwrap());
        flush(&folder).unwrap();
        // The devices' own file system is no disk.
        assert!(is_remote(std::fs::File::open("/dev").unwrap()).unwrap());
    }
}
