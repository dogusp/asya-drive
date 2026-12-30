//! Asking what an item is.
#![allow(
    unsafe_code,
    reason = "marks for structures of Windows', and one call the standard library has none for"
)]

use std::{
    ffi::OsStr,
    os::windows::io::{AsHandle, AsRawHandle as _, OwnedHandle},
    ptr,
};

use windows_sys::{
    Wdk::{
        Storage::FileSystem::{
            FILE_ALL_INFORMATION, FileAllInformation, FileAttributeTagInformation,
            NtQueryInformationFile,
        },
        System::SystemServices::FILE_ATTRIBUTE_TAG_INFORMATION,
    },
    Win32::{
        Foundation::STATUS_BUFFER_OVERFLOW,
        Storage::FileSystem::{
            FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
            FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ID_INFO,
            FILE_READ_ATTRIBUTES, FileIdInfo, GetFileInformationByHandleEx,
        },
        System::{
            IO::IO_STATUS_BLOCK,
            SystemServices::{
                IO_REPARSE_TAG_CLOUD, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
            },
        },
    },
};

use super::{
    Errno,
    open::{self, ALL, How, Plain, check, size},
};
use crate::{
    item::Timestamp,
    stat::{Shape, Stat},
};

/// What is in it is somewhere else (`OneDrive`, another cloud's program), and is fetched when somebody reads it
/// or even opens it.
pub(super) const ELSEWHERE: u32 =
    FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

/// Between 1601, where Windows begins to count, and 1970.
const EPOCH: i64 = 11_644_473_600;
/// Windows' unit of time is a tenth of a microsecond.
const UNITS: i64 = 10_000_000;

/// The serial number of a disk's file system, which stays for as long as that does.
pub(crate) type DeviceId = u64;

/// Which file system something is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Volume {
    pub(crate) device: DeviceId,
}

/// Whose an item is; Windows is asked when it matters ([`super::people`]).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Owner;

/// A time as Windows has it.
pub(super) fn from_windows(time: i64) -> Timestamp {
    Timestamp {
        sec: time.div_euclid(UNITS) - EPOCH,
        nsec: u32::try_from(time.rem_euclid(UNITS) * 100).unwrap_or(0),
    }
}

/// A time as Windows takes it. It has none before 1601, and numbers below 1 mean something else to it.
pub(super) fn to_windows(time: Timestamp) -> i64 {
    time.sec()
        .saturating_add(EPOCH)
        .saturating_mul(UNITS)
        .saturating_add(i64::from(time.nsec() / 100))
        .max(1)
}

// SAFETY: numbers, and `bool`s in `FILE_STANDARD_INFORMATION`, which Windows writes as 0 or 1.
unsafe impl Plain for FILE_ALL_INFORMATION {}
// SAFETY: two numbers.
unsafe impl Plain for FILE_ATTRIBUTE_TAG_INFORMATION {}

/// All of it at one moment.
fn all(item: impl AsHandle) -> Result<FILE_ALL_INFORMATION, Errno> {
    let mut info = FILE_ALL_INFORMATION::default();
    let mut answer = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open for as long as it is borrowed. The call writes at most as many bytes as `info`
    // has, and any that it writes are a value of it.
    let status = unsafe {
        NtQueryInformationFile(
            item.as_handle().as_raw_handle(),
            &raw mut answer,
            (&raw mut info).cast(),
            size::<FILE_ALL_INFORMATION>(),
            FileAllInformation,
        )
    };
    // The name comes last and has no room here; everything before it is there.
    if status != STATUS_BUFFER_OVERFLOW {
        check(status)?;
    }
    Ok(info)
}

/// The number of the file system, and of the item on it.
fn number(item: impl AsHandle) -> Result<(u64, [u8; 16]), Errno> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: as above.
    let done = unsafe {
        GetFileInformationByHandleEx(
            item.as_handle().as_raw_handle(),
            FileIdInfo,
            ptr::from_mut(&mut info).cast(),
            size::<FILE_ID_INFO>(),
        )
    };
    if done == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

/// Whether the tag is one of the Cloud Files API's. They lead nowhere: Windows keeps in them what a program like
/// `OneDrive`, or Asya Drive, said of the item. (`IO_REPARSE_TAG_CLOUD` to `IO_REPARSE_TAG_CLOUD_F`)
fn is_of_a_cloud(tag: u32) -> bool {
    tag & !0xF000 == IO_REPARSE_TAG_CLOUD
}

fn shape(attributes: u32, tag: u32) -> Shape {
    if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && !is_of_a_cloud(tag) {
        return match tag {
            IO_REPARSE_TAG_SYMLINK | IO_REPARSE_TAG_MOUNT_POINT => Shape::Link,
            _ => Shape::Special,
        };
    }
    let is_elsewhere = attributes & ELSEWHERE != 0;
    if attributes & FILE_ATTRIBUTE_DEVICE != 0 {
        Shape::Special
    } else if attributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        // Of one that is elsewhere not even the names are all here.
        if is_elsewhere {
            Shape::Special
        } else {
            Shape::Folder
        }
    } else if is_elsewhere {
        Shape::Elsewhere
    } else {
        Shape::File
    }
}

fn shape_of(item: impl AsHandle) -> Result<Shape, Errno> {
    let info: FILE_ATTRIBUTE_TAG_INFORMATION = open::ask(item, FileAttributeTagInformation)?;
    Ok(shape(info.FileAttributes, info.ReparseTag))
}

/// `LOOP` when `item` is open on a link, `NOTDIR` when it is on no folder.
pub(super) fn expect_folder(item: impl AsHandle) -> Result<(), Errno> {
    match shape_of(item)? {
        Shape::Folder => Ok(()),
        Shape::Link => Err(Errno::LOOP),
        Shape::File | Shape::Elsewhere | Shape::Special => Err(Errno::NOTDIR),
    }
}

/// `LOOP` when `item` is open on a link.
pub(super) fn refuse_link(item: OwnedHandle) -> Result<OwnedHandle, Errno> {
    match shape_of(&item)? {
        Shape::Link => Err(Errno::LOOP),
        _ => Ok(item),
    }
}

/// In place of a birth time, which tells whether a number is used by another file now: NTFS counts in the
/// number itself how often its place was used, so another file never has it.
const NUMBER_IS_ENOUGH: Option<Timestamp> = Timestamp::new(0, 0);

impl Stat {
    /// The item called `name` in `dir`; a link is not followed, and nothing is fetched.
    pub(crate) fn at(dir: impl AsHandle, name: &OsStr) -> Result<Self, Errno> {
        let how = How {
            access: FILE_READ_ATTRIBUTES,
            share: ALL,
            options: 0,
        };
        open::at(dir, name, &how).and_then(Self::of)
    }

    /// What is at `path`; a link at its end is not followed.
    pub(crate) fn at_path(path: &std::path::Path) -> Result<Self, Errno> {
        open::item(path, FILE_READ_ATTRIBUTES).and_then(Self::of)
    }

    /// What `item` is open on.
    pub(crate) fn of(item: impl AsHandle) -> Result<Self, Errno> {
        let item = item.as_handle();
        let (volume, number) = number(item)?;
        let info = all(item)?;
        let (basic, standard) = (info.BasicInformation, info.StandardInformation);
        if standard.DeletePending {
            return Err(Errno::NOENT);
        }
        let shape = if basic.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
            shape(basic.FileAttributes, 0)
        } else {
            shape_of(item)?
        };
        // NTFS has numbers of 64 bits, of which 16 count how often the place was used: no two items have the
        // same one after the other. Another file system, which is refused, may need all the 128.
        let (low, high) = number.split_at(8);
        let half = |half: &[u8]| half.try_into().map_or(0, u64::from_le_bytes);
        Ok(Self {
            volume: Volume { device: volume },
            shape,
            inode: half(low) ^ half(high),
            // Windows gives a new file the time of one that had its name a moment ago, and a file that is
            // renamed too; and any program can set it. It says nothing of who the file is, and need not.
            birth: NUMBER_IS_ENOUGH,
            size: u64::try_from(standard.EndOfFile).unwrap_or(0),
            mtime: from_windows(basic.LastWriteTime),
            ctime: from_windows(basic.ChangeTime),
            mode: match shape {
                Shape::Folder => 0o777,
                _ if basic.FileAttributes & FILE_ATTRIBUTE_READONLY != 0 => 0o444,
                _ => 0o666,
            },
            links: standard.NumberOfLinks,
            owner: Owner,
        })
    }
}

/// The number of the disk a folder is on; `None` for a link and for anything else.
pub(crate) fn device_at(path: &std::path::Path) -> Option<u64> {
    let found = Stat::at_path(path).ok()?;
    found.is_dir().then_some(found.volume.device)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_comes_back_as_it_was() {
        let time = |sec, nsec| Timestamp::new(sec, nsec).unwrap();
        for (given, kept) in [
            (
                time(1_700_000_000, 123_456_789),
                time(1_700_000_000, 123_456_700),
            ),
            (time(0, 0), time(0, 0)),
            (time(-5, 100), time(-5, 100)),
            // Before Windows' first moment.
            (time(-62_135_596_800, 0), time(-EPOCH, 100)),
        ] {
            assert_eq!(from_windows(to_windows(given)), kept);
        }
    }

    #[test]
    fn what_is_kept_elsewhere_is_never_a_file() {
        assert_eq!(shape(0x20, 0), Shape::File);
        assert_eq!(shape(FILE_ATTRIBUTE_DIRECTORY, 0), Shape::Folder);
        for attribute in [0x1000, 0x4_0000, 0x40_0000] {
            assert_eq!(shape(attribute, 0), Shape::Elsewhere);
            assert_eq!(
                shape(attribute | FILE_ATTRIBUTE_DIRECTORY, 0),
                Shape::Special
            );
        }
        let point = FILE_ATTRIBUTE_REPARSE_POINT;
        assert_eq!(shape(point, IO_REPARSE_TAG_SYMLINK), Shape::Link);
        assert_eq!(shape(point | 0x10, IO_REPARSE_TAG_MOUNT_POINT), Shape::Link);
        // Some other program's.
        assert_eq!(shape(point, 0x8000_0013), Shape::Special);
    }

    #[test]
    fn a_clouds_mark_leads_nowhere() {
        let point = FILE_ATTRIBUTE_REPARSE_POINT;
        for tag in [0x9000_001A, 0x9000_601A, 0x9000_F01A] {
            assert_eq!(shape(point, tag), Shape::File);
            assert_eq!(shape(point | FILE_ATTRIBUTE_DIRECTORY, tag), Shape::Folder);
            assert_eq!(shape(point | 0x40_0000, tag), Shape::Elsewhere);
            let not_listed = point | FILE_ATTRIBUTE_DIRECTORY | 0x4_0000;
            assert_eq!(shape(not_listed, tag), Shape::Special);
        }
    }

    /// Windows sets this attribute for whoever asks, so it stands for a file without its content here.
    #[test]
    fn a_file_whose_content_is_elsewhere_is_one_only_for_who_has_such_files() {
        use crate::windows::{beneath::Beneath, open::open_folder};

        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("a"), "one").unwrap();
        let mut beneath = Beneath::new(open_folder(folder.path()).unwrap()).unwrap();
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(folder.path().join("a"))
            .unwrap();
        crate::windows::calls::set_attributes(&file, FILE_ATTRIBUTE_OFFLINE).unwrap();
        let look = |beneath: &Beneath| {
            let stat = beneath.stat_at(beneath.fd(), OsStr::new("a"));
            stat.unwrap().unwrap().shape
        };
        assert_eq!(look(&beneath), Shape::Elsewhere);
        beneath.take_elsewhere_for_files();
        assert_eq!(look(&beneath), Shape::File);
        // Who opened it is told the truth all the same, and reads nothing.
        assert!(!Stat::of(&file).unwrap().is_file());
    }

    /// The planner takes nothing for a move whose number may be another file's by now.
    #[test]
    fn a_number_is_known_never_to_be_used_again() {
        let folder = tempfile::tempdir().unwrap();
        assert!(Stat::at_path(folder.path()).unwrap().birth.is_some());
    }

    #[test]
    fn a_new_file_of_an_old_name_is_another() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        std::fs::write(&path, "one").unwrap();
        let one = Stat::at_path(&path).unwrap();
        assert_eq!((one.size, one.links, one.shape), (3, 1, Shape::File));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(Stat::at_path(&path).unwrap_err(), Errno::NOENT);
        std::fs::write(&path, "two").unwrap();
        let two = Stat::at_path(&path).unwrap();
        assert_ne!(one.identity(0), two.identity(0));
        std::fs::rename(&path, folder.path().join("b")).unwrap();
        let moved = Stat::at_path(&folder.path().join("b")).unwrap();
        assert_eq!(moved.identity(0), two.identity(0));
    }
}
