//! Which disks there are, as Windows' own list of volumes tells it.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::OsStringExt as _,
    path::{Component, Path, Prefix},
};

use asya_drive_portable::windows::wide;
use windows_sys::Win32::{
    Foundation::{ERROR_NO_MORE_FILES, HANDLE, INVALID_HANDLE_VALUE},
    Storage::FileSystem::{
        FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, GetVolumeNameForVolumeMountPointW,
    },
};

use super::{Errno, disk::disk_uuid, open::open_through_links};
use crate::system::FileSystem;

/// Room for a volume's name: `\\?\Volume{…}\`, 49 letters and a zero.
const NAME: usize = 64;

/// Windows' own list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Disks;

impl Disks {
    /// Whether a disk with this number is there; `None` when Windows gives no list.
    #[allow(clippy::unused_self, reason = "Linux' has something to say")]
    pub(crate) fn is_mounted(&self, disk: [u8; 16]) -> Option<bool> {
        let volumes = volumes().ok()?;
        // One that cannot be opened is a drive with nothing in it, or a disk that is locked.
        let mut found = volumes.iter().filter_map(|name| {
            let top = open_through_links(Path::new(name)).ok()?;
            disk_uuid(&top, &FileSystem::of(&top).ok()?)
        });
        Some(found.any(|found| found == disk))
    }

    /// See [`crate::Disks::is_apart`]. Two folders are apart when their paths begin with the letters of two
    /// different disks: the path of a sync folder is kept as Windows itself writes it, with the letter of the
    /// disk it is on, and a letter that stands for a folder or for a server's disk names no volume.
    #[allow(clippy::unused_self, reason = "Linux' has something to say")]
    pub(crate) fn is_apart(&self, folder: &Path, silent: &Path) -> bool {
        let real = folder
            .ancestors()
            .find_map(|folder| std::fs::canonicalize(folder).ok());
        let Some((one, other)) = real.and_then(|real| letter(&real)).zip(letter(silent)) else {
            return false;
        };
        // Windows knows these from its own table: no disk is asked.
        one != other
            && matches!((volume(one), volume(other)), (Some(one), Some(other)) if one != other)
    }
}

/// The letter of the disk that `path` begins with.
fn letter(path: &Path) -> Option<u8> {
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => Some(letter.to_ascii_uppercase()),
        _ => None,
    }
}

/// The name of the volume with this letter.
fn volume(letter: u8) -> Option<OsString> {
    let top = wide(OsStr::new(&format!("{}:\\", char::from(letter)))).ok()?;
    let mut name = [0_u16; NAME];
    // SAFETY: `top` ends with a zero, and `name` has as much room as is said.
    let done = unsafe {
        GetVolumeNameForVolumeMountPointW(top.as_ptr(), name.as_mut_ptr(), length(&name))
    };
    (done != 0).then(|| text(&name))
}

/// The names of all volumes, also of those without a letter.
fn volumes() -> Result<Vec<OsString>, Errno> {
    struct Search(HANDLE);
    impl Drop for Search {
        fn drop(&mut self) {
            // SAFETY: `FindFirstVolumeW` opened it, and it is closed once.
            unsafe { FindVolumeClose(self.0) };
        }
    }

    let mut name = [0_u16; NAME];
    // SAFETY: `name` has as much room as is said.
    let search = unsafe { FindFirstVolumeW(name.as_mut_ptr(), length(&name)) };
    if search == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error().into());
    }
    let search = Search(search);
    let mut found = vec![text(&name)];
    loop {
        // SAFETY: the search is open, and `name` has as much room as is said.
        if unsafe { FindNextVolumeW(search.0, name.as_mut_ptr(), length(&name)) } != 0 {
            found.push(text(&name));
            continue;
        }
        let errno = Errno::from(std::io::Error::last_os_error());
        return if errno == Errno::of(ERROR_NO_MORE_FILES) {
            Ok(found)
        } else {
            Err(errno)
        };
    }
}

fn length(name: &[u16; NAME]) -> u32 {
    u32::try_from(name.len()).unwrap_or(0)
}

fn text(name: &[u16]) -> OsString {
    let end = name.iter().position(|unit| *unit == 0);
    OsString::from_wide(&name[..end.unwrap_or(name.len())])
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
    }

    #[test]
    fn folders_are_apart_only_on_two_disks() {
        let dir = tempfile::tempdir().unwrap();
        let here = letter(&dir.path().canonicalize().unwrap()).unwrap();
        assert!(volume(here).is_some());
        let new = dir.path().join("not/yet");
        assert!(!Disks.is_apart(&new, dir.path()));
        // A letter nothing has, and a server's folder: nobody knows where they lead.
        let free = (b'A'..=b'Z')
            .find(|letter| volume(*letter).is_none())
            .unwrap();
        let free = format!("{}:\\OneDrive", char::from(free));
        assert!(!Disks.is_apart(&new, Path::new(&free)));
        assert!(!Disks.is_apart(&new, Path::new(r"\\server\files\OneDrive")));
        let other = (b'A'..=b'Z').find(|letter| *letter != here && volume(*letter).is_some());
        if let Some(other) = other {
            let other = format!("{}:\\OneDrive", char::from(other));
            assert!(Disks.is_apart(&new, Path::new(&other)));
        }
    }
}
