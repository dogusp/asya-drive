//! Which file systems a sync root can be on.
#![allow(unsafe_code, reason = "marks for structures of Windows'")]

use std::{ffi::OsString, os::windows::ffi::OsStringExt as _, os::windows::io::AsHandle};

use windows_sys::{
    Wdk::{
        Storage::FileSystem::{
            FileFsAttributeInformation, FileFsDeviceInformation, FileFsFullSizeInformation,
        },
        System::SystemServices::{
            FILE_FS_DEVICE_INFORMATION, FILE_FS_FULL_SIZE_INFORMATION, FILE_REMOTE_DEVICE,
            FILE_REMOVABLE_MEDIA,
        },
    },
    Win32::Foundation::ERROR_MORE_DATA,
};

use super::{
    Errno,
    open::{Plain, ask_disk, open_through_links},
};
use crate::{
    stat::Stat,
    system::{FileSystem, Kind, Room},
};

/// `FILE_FS_ATTRIBUTE_INFORMATION` with room for the name.
#[repr(C)]
#[derive(Default)]
struct About {
    attributes: u32,
    longest_name: i32,
    /// Of the name, in bytes.
    length: u32,
    name: [u16; 32],
}

// SAFETY: numbers.
unsafe impl Plain for About {}
// SAFETY: numbers.
unsafe impl Plain for FILE_FS_FULL_SIZE_INFORMATION {}
// SAFETY: numbers.
unsafe impl Plain for FILE_FS_DEVICE_INFORMATION {}

impl FileSystem {
    pub(crate) fn of(item: impl AsHandle) -> Result<Self, Errno> {
        let item = item.as_handle();
        let device: FILE_FS_DEVICE_INFORMATION = ask_disk(item, FileFsDeviceInformation)?;
        let name = match ask_disk::<About>(item, FileFsAttributeInformation) {
            Ok(about) => {
                let length = usize::try_from(about.length / 2).unwrap_or(0);
                let name = about.name.get(..length).unwrap_or_default();
                OsString::from_wide(name)
            }
            // Longer than any that is known here.
            Err(errno) if errno == Errno::of(ERROR_MORE_DATA) => OsString::new(),
            Err(errno) => return Err(errno),
        };
        let (kind, name) = classify(&name.to_string_lossy(), device.Characteristics);
        Ok(Self {
            kind,
            name,
            id: Stat::of(item)?.volume.device,
        })
    }
}

/// By the name Windows gives a kind of file system. What is not known to have all Asya Drive needs is unsuitable;
/// so is a disk that can be taken out, which has no Recycle Bin. (An external hard disk is none in Windows' eyes.)
fn classify(name: &str, characteristics: u32) -> (Kind, &'static str) {
    if characteristics & FILE_REMOTE_DEVICE != 0 {
        return (Kind::Remote, "a network drive");
    }
    match name {
        "NTFS" if characteristics & FILE_REMOVABLE_MEDIA != 0 => {
            (Kind::Unsuitable, "a removable drive")
        }
        "NTFS" => (Kind::Good { stable_id: true }, "NTFS"),
        "ReFS" => (Kind::Unsuitable, "ReFS"),
        "FAT" | "FAT32" => (Kind::Unsuitable, "FAT"),
        "exFAT" => (Kind::Unsuitable, "exFAT"),
        "UDF" | "CDFS" => (Kind::Unsuitable, "a disc"),
        _ => (Kind::Unsuitable, "an unknown file system"),
    }
}

/// What tells the disk from others: the serial number NTFS gave it when it was formatted. A copy of the whole
/// disk has it too, and is told by the marker's round.
#[allow(
    clippy::unnecessary_wraps,
    reason = "not every system knows one for each disk"
)]
pub(crate) fn disk_uuid(_folder: impl AsHandle, file_system: &FileSystem) -> Option<[u8; 16]> {
    let mut id = *b"NTFS\0\0\0\0\0\0\0\0\0\0\0\0";
    id[8..].copy_from_slice(&file_system.id.to_be_bytes());
    Some(id)
}

pub(crate) fn room(at: impl AsHandle) -> Result<Room, Errno> {
    let room: FILE_FS_FULL_SIZE_INFORMATION = ask_disk(at, FileFsFullSizeInformation)?;
    let unit = u64::from(room.SectorsPerAllocationUnit) * u64::from(room.BytesPerSector);
    let bytes = |units: i64| u64::try_from(units).unwrap_or(0).saturating_mul(unit);
    Ok(Room {
        all: bytes(room.TotalAllocationUnits),
        free: bytes(room.CallerAvailableAllocationUnits),
    })
}

/// The room of the disk that the folder `path` is on.
pub(crate) fn room_at(path: &std::path::Path) -> Result<Room, Errno> {
    open_through_links(path).and_then(room)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_file_systems_known_to_be_good_are() {
        assert_eq!(classify("NTFS", 0).0, Kind::Good { stable_id: true });
        assert_eq!(classify("NTFS", FILE_REMOTE_DEVICE).0, Kind::Remote);
        assert_eq!(classify("NTFS", FILE_REMOVABLE_MEDIA).0, Kind::Unsuitable);
        for name in ["ReFS", "FAT32", "exFAT", "", "new"] {
            assert_eq!(classify(name, 0).0, Kind::Unsuitable, "{name}");
        }
    }

    #[test]
    fn the_disk_says_which_one_it_is() {
        let folder = tempfile::tempdir().unwrap();
        let folder = super::super::open_folder(folder.path()).unwrap();
        let disk = FileSystem::of(&folder).unwrap();
        assert_eq!(
            (disk.kind, disk.name),
            (Kind::Good { stable_id: true }, "NTFS")
        );
        assert_ne!(disk.id, 0);
        let room = room(&folder).unwrap();
        assert!(room.free > 0 && room.free <= room.all);
    }
}
