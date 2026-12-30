//! Which file systems a sync root can be on.

use std::os::fd::{AsFd, AsRawFd as _};

use rustix::io::Errno;

use super::calls::last_error;
use crate::system::{FileSystem, Kind};

impl FileSystem {
    pub(crate) fn of(fd: impl AsFd) -> Result<Self, Errno> {
        let fd = fd.as_fd();
        let disk = rustix::fs::fstatfs(fd)?;
        let name: Vec<u8> = disk
            .f_fstypename
            .iter()
            .map(|unit| unit.cast_unsigned())
            .take_while(|byte| *byte != 0)
            .collect();
        let (kind, name) = classify(&name, is_local(disk.f_flags));
        // The number macOS gives a mounted disk is another after a restart; the disk's own stays.
        let (id, kind) = match (kind, uuid(fd)?) {
            (Kind::Good { .. }, Some(uuid)) => (short(uuid), kind),
            (Kind::Good { .. }, None) => (0, Kind::Unsuitable),
            (kind, _) => (0, kind),
        };
        Ok(Self { kind, name, id })
    }
}

/// Whether a disk with these flags is one of this Mac.
pub(super) fn is_local(flags: u32) -> bool {
    flags & libc::MNT_LOCAL.cast_unsigned() != 0
}

/// Eight bytes of a disk's UUID, all of which count.
fn short(uuid: [u8; 16]) -> u64 {
    let whole = u128::from_be_bytes(uuid);
    #[allow(
        clippy::cast_possible_truncation,
        reason = "both halves are in the result"
    )]
    {
        (whole >> 64) as u64 ^ whole as u64
    }
}

/// By the name macOS gives a kind of file system. What is not known to have all Asya Drive needs is
/// unsuitable.
fn classify(name: &[u8], local: bool) -> (Kind, &'static str) {
    match name {
        b"apfs" if local => (Kind::Good { stable_id: true }, "APFS"),
        b"tmpfs" => (Kind::Volatile, "tmpfs"),
        b"nfs" => (Kind::Remote, "NFS"),
        b"smbfs" => (Kind::Remote, "SMB"),
        b"afpfs" => (Kind::Remote, "AFP"),
        b"webdav" => (Kind::Remote, "WebDAV"),
        b"ftp" => (Kind::Remote, "FTP"),
        b"macfuse" | b"osxfuse" | b"fusefs" | b"lifs" => (Kind::Remote, "FUSE"),
        b"devfs" | b"autofs" => (Kind::Remote, "a system folder"),
        b"hfs" => (Kind::Unsuitable, "Mac OS Extended"),
        b"msdos" => (Kind::Unsuitable, "FAT"),
        b"exfat" => (Kind::Unsuitable, "exFAT"),
        b"ntfs" => (Kind::Unsuitable, "NTFS"),
        _ if !local => (Kind::Remote, "a network disk"),
        _ => (Kind::Unsuitable, "an unknown file system"),
    }
}

/// The UUID of the disk `folder` is on.
pub(crate) fn disk_uuid(folder: impl AsFd, _file_system: &FileSystem) -> Option<[u8; 16]> {
    uuid(folder).ok().flatten()
}

/// What `fgetattrlist` writes when a disk's UUID is asked: how long the answer is, and the UUID.
#[repr(C)]
#[derive(Default)]
struct Answer {
    length: u32,
    uuid: [u8; 16],
}

#[allow(
    unsafe_code,
    reason = "the call has no safe interface; the block says why it is sound"
)]
pub(super) fn uuid(folder: impl AsFd) -> Result<Option<[u8; 16]>, Errno> {
    let mut which = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: libc::ATTR_VOL_INFO | libc::ATTR_VOL_UUID,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut answer = Answer::default();
    // SAFETY: the folder is open for as long as it is borrowed. The call reads `which` and writes at most as
    // many bytes to `answer` as it is told it has; any bytes are valid there. Both live until it is over.
    let result = unsafe {
        libc::fgetattrlist(
            folder.as_fd().as_raw_fd(),
            (&raw mut which).cast(),
            (&raw mut answer).cast(),
            size_of::<Answer>(),
            0,
        )
    };
    if result != 0 {
        return match last_error() {
            // This kind of disk has none.
            Errno::INVAL | Errno::NOTSUP | Errno::OPNOTSUPP => Ok(None),
            errno => Err(errno),
        };
    }
    let whole = answer.length as usize == size_of::<Answer>() && answer.uuid != [0; 16];
    Ok(whole.then_some(answer.uuid))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_file_systems_known_to_be_good_are() {
        assert_eq!(classify(b"apfs", true).0, Kind::Good { stable_id: true });
        assert_eq!(classify(b"apfs", false).0, Kind::Remote);
        assert_eq!(classify(b"smbfs", false).0, Kind::Remote);
        assert_eq!(classify(b"hfs", true).0, Kind::Unsuitable);
        assert_eq!(classify(b"new", true).0, Kind::Unsuitable);
    }

    #[test]
    fn the_disk_says_which_one_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let folder = std::fs::File::open(folder.path()).unwrap();
        let disk = FileSystem::of(&folder).unwrap();
        assert_eq!(disk.kind, Kind::Good { stable_id: true });
        assert_ne!(disk.id, 0);
        assert_eq!(short(disk_uuid(&folder, &disk).unwrap()), disk.id);
    }
}
