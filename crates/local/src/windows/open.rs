//! Opening things, and asking or telling Windows something about what is open: one call each.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none that work from an open folder"
)]

use std::{
    ffi::OsStr,
    fs::OpenOptions,
    os::windows::{
        ffi::OsStrExt as _,
        fs::OpenOptionsExt as _,
        io::{AsHandle, AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr,
};

use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_CREATE, FILE_INFORMATION_CLASS, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT, NtCreateFile, NtQueryInformationFile,
            NtQueryVolumeInformationFile, NtSetInformationFile,
        },
    },
    Win32::{
        Foundation::{
            HANDLE, NTSTATUS, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
        },
        Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_BACKUP_SEMANTICS,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES,
            FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
            READ_CONTROL, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use super::{Errno, stat::expect_folder};
use crate::name::Name;

/// What we open keeps nobody from anything.
pub(super) const ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// Nobody can begin to write; who writes already is a sharing violation.
pub(super) const NO_WRITERS: u32 = FILE_SHARE_READ | FILE_SHARE_DELETE;
/// A folder as a place to work from.
pub(super) const FOLDER: u32 = FILE_TRAVERSE | FILE_READ_ATTRIBUTES;
/// A folder whose names are read.
pub(super) const NAMES: u32 = FOLDER | FILE_LIST_DIRECTORY | READ_CONTROL;

/// What an open or a creation asks for besides the name.
pub(super) struct How {
    pub(super) access: u32,
    pub(super) share: u32,
    /// `FILE_WRITE_THROUGH`, `FILE_DIRECTORY_FILE` and the like.
    pub(super) options: u32,
}

/// Turns what `ntdll` answers into an error. What is below zero is a warning or an error, and none of the calls
/// here did all it was to do after a warning.
pub(super) fn check(status: NTSTATUS) -> Result<(), Errno> {
    if status >= 0 {
        return Ok(());
    }
    // SAFETY: it only looks the number up.
    Err(Errno::of(unsafe { RtlNtStatusToDosError(status) }))
}

/// Opens the item `name` in `dir`, or `dir` itself once more with an empty name. A link is opened itself and
/// never followed. `name` is one name, or a stream's (`:name`) when `dir` is a file.
pub(super) fn at(dir: impl AsHandle, name: &OsStr, how: &How) -> Result<OwnedHandle, Errno> {
    call(dir.as_handle(), name, how, None)
}

/// Creates the item `name` in `dir`, which nothing has. `private` says who may do what with it; else that comes
/// from the folder. Our own files are hidden until they get a name of the user's.
pub(super) fn create(
    dir: impl AsHandle,
    name: &OsStr,
    how: &How,
    new: &New<'_>,
) -> Result<OwnedHandle, Errno> {
    call(dir.as_handle(), name, how, Some(new))
}

/// What is said of a new item.
#[derive(Default)]
pub(super) struct New<'a> {
    pub(super) private: Option<&'a asya_drive_portable::windows::OnlyTheUser>,
    pub(super) is_hidden: bool,
}

/// Never with `FILE_OPEN_FOR_BACKUP_INTENT`: an administrator's program may have the right to make backups turned
/// on (Git's `bash` does, and what it starts inherits it), and would then get into what the user is kept out of.
fn call(
    dir: BorrowedHandle<'_>,
    name: &OsStr,
    how: &How,
    new: Option<&New<'_>>,
) -> Result<OwnedHandle, Errno> {
    let mut name: Vec<u16> = name.encode_wide().collect();
    if name.contains(&0) {
        return Err(Errno::ILSEQ);
    }
    // An empty name still wants an address.
    name.reserve(1);
    let length = u16::try_from(name.len() * 2).map_err(|_| Errno::NAMETOOLONG)?;
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: name.as_mut_ptr(),
    };
    let private = new.and_then(|new| new.private);
    let what = OBJECT_ATTRIBUTES {
        Length: size::<OBJECT_ATTRIBUTES>(),
        RootDirectory: dir.as_raw_handle(),
        ObjectName: &raw const name,
        Attributes: OBJ_CASE_INSENSITIVE,
        SecurityDescriptor: private.map_or(ptr::null(), |private| private.descriptor().cast()),
        SecurityQualityOfService: ptr::null(),
    };
    let mut opened: HANDLE = ptr::null_mut();
    let mut answer = IO_STATUS_BLOCK::default();
    let attributes = if new.is_some_and(|new| new.is_hidden) {
        FILE_ATTRIBUTE_HIDDEN
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    // SAFETY: `what` points to `name`, whose text, and the descriptor in `private`, live until the call is over,
    // as does the folder's handle. `opened` and `answer` take what it gives; the rest may be null.
    let status = unsafe {
        NtCreateFile(
            &raw mut opened,
            how.access | SYNCHRONIZE,
            &raw const what,
            &raw mut answer,
            ptr::null(),
            attributes,
            how.share,
            if new.is_some() {
                FILE_CREATE
            } else {
                FILE_OPEN
            },
            how.options | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT,
            ptr::null(),
            0,
        )
    };
    check(status)?;
    // SAFETY: the call succeeded, so this is a handle of ours that nobody else closes.
    Ok(unsafe { OwnedHandle::from_raw_handle(opened) })
}

/// What `file` is open on, once more, for other uses.
pub(super) fn again(file: impl AsHandle, how: &How) -> Result<OwnedHandle, Errno> {
    at(file, OsStr::new(""), how)
}

/// The path in its long form, in which every letter counts: without it Windows drops a dot or a space at the end
/// of a name, and takes `NUL` for a device in any folder.
pub(super) fn long(path: &Path) -> PathBuf {
    let mut parts = path.components();
    match parts.next() {
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)) => {
            // `..` means nothing in this form. Windows takes the name before it away, whatever that is.
            let mut names = Vec::new();
            for part in parts {
                match part {
                    Component::Normal(name) => names.push(name),
                    Component::ParentDir => drop(names.pop()),
                    _ => {}
                }
            }
            let mut long = std::ffi::OsString::from(r"\\?\");
            long.push(prefix.as_os_str());
            if names.is_empty() {
                long.push(r"\");
            }
            for name in names {
                long.push(r"\");
                long.push(name);
            }
            long.into()
        }
        _ => path.to_owned(),
    }
}

/// Opens what is at `path`. Folders open by their path only with the flag for backups; what that could let us do
/// against the permissions ([`call`]) is not asked for with it, but afterwards and without it.
fn by_path(path: &Path, access: u32, flags: u32) -> Result<OwnedHandle, Errno> {
    let item = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES | SYNCHRONIZE)
        .share_mode(ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | flags)
        .open(long(path))
        .map(OwnedHandle::from)
        .map_err(Errno::from)?;
    if access == FILE_READ_ATTRIBUTES {
        return Ok(item);
    }
    let how = How {
        access,
        share: ALL,
        options: 0,
    };
    again(item, &how)
}

/// Opens the item at `path`; a link at its end is opened itself.
pub(super) fn item(path: &Path, access: u32) -> Result<OwnedHandle, Errno> {
    by_path(path, access, FILE_FLAG_OPEN_REPARSE_POINT)
}

/// Opens a folder that must be there, following no link at its end.
pub(crate) fn open_folder(path: &Path) -> Result<OwnedHandle, Errno> {
    let folder = item(path, NAMES)?;
    expect_folder(&folder)?;
    Ok(folder)
}

/// Opens a folder, wherever a link leads.
pub(crate) fn open_through_links(path: &Path) -> Result<OwnedHandle, Errno> {
    let folder = by_path(path, NAMES, 0)?;
    expect_folder(&folder)?;
    Ok(folder)
}

/// The folder at `path`, only to say which one is meant.
pub(crate) fn folder_to_show(path: &Path) -> Result<OwnedHandle, Errno> {
    let folder = item(path, FOLDER)?;
    expect_folder(&folder)?;
    Ok(folder)
}

/// The item `name` in `dir`, a link itself, only to say which one is meant.
pub(crate) fn item_to_show(dir: impl AsHandle, name: &Name) -> Result<OwnedHandle, Errno> {
    let how = How {
        access: FILE_READ_ATTRIBUTES,
        share: ALL,
        options: 0,
    };
    at(dir, name.as_os_str(), &how)
}

/// Whether nobody keeps the user from reading what is at `path`. A program that has it for itself at the moment
/// does not count.
pub(crate) fn may_read(path: &Path) -> bool {
    item(path, FILE_READ_DATA).err() != Some(Errno::ACCESS)
}

/// What Windows can fill with bytes of its own: any bits are a value of it.
///
/// # Safety
///
/// Only for structures of numbers.
pub(super) unsafe trait Plain: Default {}

/// Asks about what is open.
pub(super) fn ask<T: Plain>(
    item: impl AsHandle,
    class: FILE_INFORMATION_CLASS,
) -> Result<T, Errno> {
    let mut info = T::default();
    let mut answer = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open for as long as it is borrowed. The call writes at most as many bytes as `info`
    // has, and any bytes are a value of it.
    let status = unsafe {
        NtQueryInformationFile(
            item.as_handle().as_raw_handle(),
            &raw mut answer,
            (&raw mut info).cast(),
            size::<T>(),
            class,
        )
    };
    check(status)?;
    Ok(info)
}

/// Asks about the disk of what is open.
pub(super) fn ask_disk<T: Plain>(item: impl AsHandle, class: i32) -> Result<T, Errno> {
    let mut info = T::default();
    let mut answer = IO_STATUS_BLOCK::default();
    // SAFETY: as in `ask`.
    let status = unsafe {
        NtQueryVolumeInformationFile(
            item.as_handle().as_raw_handle(),
            &raw mut answer,
            (&raw mut info).cast(),
            size::<T>(),
            class,
        )
    };
    check(status)?;
    Ok(info)
}

/// Tells Windows something of what is open.
pub(super) fn tell<T: Plain>(
    item: impl AsHandle,
    class: FILE_INFORMATION_CLASS,
    info: &T,
) -> Result<(), Errno> {
    let mut answer = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open for as long as it is borrowed, and the call only reads `info`, whose size is
    // given.
    check(unsafe {
        NtSetInformationFile(
            item.as_handle().as_raw_handle(),
            &raw mut answer,
            ptr::from_ref(info).cast(),
            size::<T>(),
            class,
        )
    })
}

/// The size of a structure of Windows'.
pub(super) fn size<T>() -> u32 {
    // They have a few hundred bytes at most.
    u32::try_from(size_of::<T>()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_in_its_long_form_is_the_same_path() {
        for (path, expected) in [
            (r"C:\a\b. ", r"\\?\C:\a\b. "),
            (r"C:/a/nul", r"\\?\C:\a\nul"),
            (r"C:\", r"\\?\C:\"),
            (r"C:\a\.\b\..\c", r"\\?\C:\a\c"),
            (r"C:\a\..\..", r"\\?\C:\"),
            (r"\\?\C:\a", r"\\?\C:\a"),
            (r"\\server\share\a", r"\\server\share\a"),
        ] {
            assert_eq!(long(Path::new(path)).as_os_str(), expected);
        }
    }
}
