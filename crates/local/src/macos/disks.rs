//! Which disks there are, as the kernel's list of what is mounted tells it.

use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
};

use rustix::io::Errno;

use super::{
    calls::last_error,
    disk::{is_local, uuid},
    open_through_links,
};

/// The kernel's own list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Disks;

/// Something mounted.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Mounted {
    /// Where.
    at: PathBuf,
    /// Whether it is a disk of this Mac.
    is_local: bool,
}

impl Disks {
    /// Whether the disk with this UUID is mounted; `None` when the kernel does not say.
    #[allow(clippy::unused_self, reason = "Linux' has something to say")]
    pub(crate) fn is_mounted(&self, disk: [u8; 16]) -> Option<bool> {
        let mounted = mounted().ok()?;
        // A server's disk is not asked: it may not answer, and no sync folder is on one.
        let mut disks = mounted.iter().filter(|mounted| mounted.is_local);
        Some(disks.any(|mounted| {
            let found = open_through_links(&mounted.at).and_then(|top| uuid(&top));
            found.is_ok_and(|found| found == Some(disk))
        }))
    }

    /// See [`crate::Disks::is_apart`].
    #[allow(clippy::unused_self, reason = "Linux' has something to say")]
    pub(crate) fn is_apart(&self, folder: &Path, silent: &Path) -> bool {
        let real = folder
            .ancestors()
            .find_map(|folder| std::fs::canonicalize(folder).ok());
        real.zip(mounted().ok())
            .is_some_and(|(real, mounted)| are_apart(&mounted, &real, silent))
    }
}

/// Whether the two paths are on two disks of this Mac. A server's disk may be this Mac's own, or the same
/// folder mounted once more.
fn are_apart(mounted: &[Mounted], one: &Path, other: &Path) -> bool {
    let disk = |path: &Path| {
        let above = mounted
            .iter()
            .filter(|mounted| path.starts_with(&mounted.at));
        let disk = above.max_by_key(|mounted| mounted.at.components().count())?;
        disk.is_local.then(|| {
            // The system's disk is made of several, whose folders appear in one another.
            if disk.at.starts_with("/System/Volumes") {
                Path::new("/")
            } else {
                &disk.at
            }
        })
    };
    matches!((disk(one), disk(other)), (Some(one), Some(other)) if one != other)
}

/// What is mounted. The kernel tells what it knows, and asks no disk.
#[allow(
    unsafe_code,
    reason = "the call has no safe interface; the block says why it is sound"
)]
fn mounted() -> Result<Vec<Mounted>, Errno> {
    // More than are there, for one that comes meanwhile.
    let mut room = 32;
    loop {
        let mut list: Vec<libc::statfs> = Vec::with_capacity(room);
        let bytes = room * size_of::<libc::statfs>();
        // SAFETY: the list has room for so many bytes, and lives until the call is over.
        let count = unsafe {
            libc::getfsstat(
                list.as_mut_ptr(),
                libc::c_int::try_from(bytes).map_err(|_| Errno::OVERFLOW)?,
                libc::MNT_NOWAIT,
            )
        };
        let count = usize::try_from(count).map_err(|_| last_error())?;
        if count >= room {
            room *= 2;
            continue;
        }
        // SAFETY: the kernel filled so many of them, which are fewer than there is room for.
        unsafe { list.set_len(count) };
        return Ok(list.iter().map(Mounted::from).collect());
    }
}

impl From<&libc::statfs> for Mounted {
    fn from(disk: &libc::statfs) -> Self {
        let at = disk.f_mntonname.iter().map(|unit| unit.cast_unsigned());
        let at: Vec<u8> = at.take_while(|byte| *byte != 0).collect();
        Self {
            at: OsStr::from_bytes(&at).into(),
            is_local: is_local(disk.f_flags),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_of_a_folder_is_there_and_another_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let disk = crate::DiskId::at(dir.path()).unwrap().to_bytes();
        assert_eq!(Disks.is_mounted(disk), Some(true));
        assert_eq!(Disks.is_mounted([7; 16]), Some(false));
        let mounted = mounted().unwrap();
        assert!(mounted.iter().any(|mounted| mounted.at == Path::new("/")));
        assert!(!Disks.is_apart(&dir.path().join("not/yet"), dir.path()));
    }

    #[test]
    fn folders_are_apart_only_on_two_disks_of_this_mac() {
        let at = |at: &str, is_local| Mounted {
            at: at.into(),
            is_local,
        };
        let mounted = [
            at("/", true),
            at("/System/Volumes/Data", true),
            at("/Volumes/My disk", true),
            at("/Volumes/My disk/deep", true),
            at("/Volumes/files", false),
        ];
        let apart = |one: &str, other: &str| {
            let both = |one, other| are_apart(&mounted, Path::new(one), Path::new(other));
            assert_eq!(both(one, other), both(other, one));
            both(one, other)
        };
        assert!(apart("/Users/ada/OneDrive", "/Volumes/My disk/OneDrive"));
        assert!(apart("/Volumes/My disk/a", "/Volumes/My disk/deep/a"));
        assert!(!apart("/Volumes/My disk/a", "/Volumes/My disk/b"));
        // The name of one begins as the other's: it is on the system's disk.
        assert!(!apart("/Volumes/My disk 2/a", "/Users/ada"));
        // One folder, under two names.
        assert!(!apart("/Users/ada", "/System/Volumes/Data/Users/ada"));
        assert!(!apart("/Users/ada", "/Volumes/files/a"));
        assert!(!are_apart(&[], Path::new("/a"), Path::new("/b")));
    }
}
