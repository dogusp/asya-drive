//! The calls on open files and folders, and on what is directly in one.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none that work from an open folder"
)]

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io,
    os::windows::{
        ffi::{OsStrExt as _, OsStringExt as _},
        fs::FileExt as _,
        io::{AsHandle, AsRawHandle as _, OwnedHandle},
    },
    path::Path,
    ptr,
};

use asya_drive_portable::windows::OnlyTheUser;
use windows_sys::{
    Wdk::Storage::FileSystem::{
        FILE_BASIC_INFORMATION, FILE_DIRECTORY_FILE, FILE_DISPOSITION_DELETE,
        FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_INFORMATION_EX,
        FILE_DISPOSITION_POSIX_SEMANTICS, FILE_NON_DIRECTORY_FILE, FILE_RENAME_INFORMATION,
        FILE_RENAME_POSIX_SEMANTICS, FILE_RENAME_REPLACE_IF_EXISTS, FILE_WRITE_THROUGH,
        FileBasicInformation, FileFullDirectoryInformation, FileRenameInformation,
        NtFlushBuffersFile, NtQueryDirectoryFile, NtSetInformationFile,
    },
    Win32::{
        Foundation::{STATUS_NO_MORE_FILES, STATUS_NO_SUCH_FILE},
        Globalization::{CSTR_EQUAL, CompareStringOrdinal},
        Storage::FileSystem::{
            DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_APPEND_DATA,
            FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_READONLY,
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
            FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_WRITE_ATTRIBUTES, WRITE_DAC,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use super::{
    Errno, beneath,
    open::{self, ALL, How, NO_WRITERS, New, Plain, check},
    stat::{refuse_link, to_windows},
};
use crate::{
    item::Timestamp,
    name::{Name, SameNames},
    stat::Stat,
    steps::step,
    system::{Asked, For, What},
};

/// `FileDispositionInformationEx` and `FileRenameInformationEx` (Windows 10 version 1809).
const DISPOSITION_EX: i32 = 64;
const RENAME_EX: i32 = 65;

/// What the name of a file's old version ends with between the steps of [`exchange`], after the name of the
/// temporary file it changes places with.
const ASIDE: &str = ".old";

// SAFETY: numbers.
unsafe impl Plain for FILE_BASIC_INFORMATION {}
// SAFETY: a number.
unsafe impl Plain for FILE_DISPOSITION_INFORMATION_EX {}

/// A file held so that no program can write to it.
#[derive(Debug)]
pub(crate) struct Lease {
    _held: OwnedHandle,
}

impl Lease {
    /// Holds `file`, open for reading. A program that tries to write to it meanwhile is told that it is in use,
    /// so it is held for a moment only.
    #[allow(clippy::needless_pass_by_value, reason = "Linux keeps it")]
    pub(crate) fn ask(file: OwnedHandle) -> Asked {
        // What a program changed through a memory map that it has closed again shows in the file's times only
        // when Windows writes it to the disk, some seconds later.
        let how = How {
            access: FILE_APPEND_DATA,
            share: ALL,
            options: 0,
        };
        if let Ok(writer) = open::again(&file, &how) {
            // Only so that a change shows earlier.
            let _ = flush(&writer);
        }
        match without_writers(&file) {
            Ok(held) => Asked::Held(Self { _held: held }),
            Err(Errno::AGAIN) => Asked::InUse,
            Err(_) => Asked::Impossible,
        }
    }

    /// Whether nobody waits to write to it: here nobody can wait.
    #[allow(clippy::unused_self, reason = "Linux asks it")]
    pub(crate) fn is_whole(&self) -> bool {
        true
    }

    pub(crate) fn release(self) {
        drop(self);
    }
}

/// `file` once more, when no program has it open for writing or changes it through a memory map.
fn without_writers(file: impl AsHandle) -> Result<OwnedHandle, Errno> {
    let how = How {
        access: FILE_READ_DATA | FILE_READ_ATTRIBUTES,
        share: NO_WRITERS,
        options: 0,
    };
    open::again(file, &how)
}

/// The folder `name` in `dir`, as a place to work from.
pub(crate) fn folder_at(dir: impl AsHandle, name: &Name) -> Result<OwnedHandle, Errno> {
    beneath::folder_at(dir, name.as_os_str())
}

/// Opens what should be a regular file: never through a link.
pub(crate) fn open_regular(dir: impl AsHandle, name: &OsStr) -> Result<OwnedHandle, Errno> {
    let how = How {
        access: FILE_GENERIC_READ,
        share: ALL,
        options: 0,
    };
    open::at(dir, name, &how).and_then(refuse_link)
}

/// What one of our own files is opened with.
const OURS: How = How {
    access: FILE_GENERIC_READ | FILE_GENERIC_WRITE | WRITE_DAC,
    share: ALL,
    options: FILE_NON_DIRECTORY_FILE,
};

pub(crate) fn open_to_write(dir: impl AsHandle, name: &Name) -> Result<File, Errno> {
    open::at(dir, name.as_os_str(), &OURS)
        .and_then(refuse_link)
        .map(File::from)
}

/// Creates the empty file `name`, which nothing has, for the user alone, and hidden: a name that begins with a
/// dot does not hide it here.
pub(crate) fn create_new(dir: impl AsHandle, name: &Name) -> Result<File, Errno> {
    let new = New {
        private: Some(&OnlyTheUser::for_a_file()?),
        is_hidden: true,
    };
    open::create(dir, name.as_os_str(), &OURS, &new).map(File::from)
}

/// The same file once more, no longer open for writing: it must not count as being written to. Its permissions
/// and times can still be changed through it.
pub(crate) fn only_for_reading(file: &File) -> Result<File, Errno> {
    let how = How {
        access: FILE_GENERIC_READ | FILE_WRITE_ATTRIBUTES | WRITE_DAC,
        share: ALL,
        options: 0,
    };
    open::again(file, &how).map(File::from)
}

pub(crate) fn create_folder(dir: impl AsHandle, name: &Name, whose: For) -> Result<(), Errno> {
    let how = How {
        access: FILE_READ_ATTRIBUTES,
        share: ALL,
        options: FILE_DIRECTORY_FILE,
    };
    let private = match whose {
        For::AsUsual => None,
        For::TheUserAlone => Some(OnlyTheUser::for_a_folder()?),
    };
    let new = New {
        private: private.as_ref(),
        is_hidden: false,
    };
    open::create(dir, name.as_os_str(), &how, &new).map(drop)
}

/// Removes the file `name`, at once also when a program still has it open.
pub(crate) fn remove(dir: impl AsHandle, name: &Name) -> Result<(), Errno> {
    let how = How {
        access: DELETE,
        share: ALL,
        options: FILE_NON_DIRECTORY_FILE,
    };
    let file = open::at(dir, name.as_os_str(), &how)?;
    let info = FILE_DISPOSITION_INFORMATION_EX {
        Flags: FILE_DISPOSITION_DELETE
            | FILE_DISPOSITION_POSIX_SEMANTICS
            | FILE_DISPOSITION_IGNORE_READONLY_ATTRIBUTE,
    };
    open::tell(&file, DISPOSITION_EX, &info)
}

pub(crate) fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    file.seek_read(buffer, offset)
}

pub(crate) fn write_all_at(file: &File, mut piece: &[u8], mut offset: u64) -> io::Result<()> {
    while !piece.is_empty() {
        match file.seek_write(piece, offset) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(written) => {
                piece = &piece[written..];
                offset += written as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Whether the user may add, remove and rename what is in the open `folder`.
pub(crate) fn can_change(folder: impl AsHandle) -> bool {
    let how = How {
        access: open::FOLDER | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY,
        share: ALL,
        options: 0,
    };
    open::again(folder, &how).is_ok()
}

/// Makes certain that what is read of `file` is all there is: a program that has it open for writing (`AGAIN`)
/// may have changed it without any time having moved yet. What it changed through a memory map shows in the times
/// when Windows writes it to the disk, and the file is then looked at again.
pub(crate) fn write_back(file: impl AsHandle) -> Result<(), Errno> {
    without_writers(file).map(drop)
}

/// Whether no program is writing to `file`: while one is, the file's times need not tell it.
pub(crate) fn nobody_writes(file: &File) -> Result<bool, Errno> {
    match without_writers(file) {
        Ok(_) => Ok(true),
        Err(Errno::AGAIN) => Ok(false),
        Err(errno) => Err(errno),
    }
}

fn flush(item: impl AsHandle) -> Result<(), Errno> {
    let mut answer = IO_STATUS_BLOCK::default();
    // SAFETY: the handle is open for as long as it is borrowed, and `answer` takes what the call gives.
    check(unsafe { NtFlushBuffersFile(item.as_handle().as_raw_handle(), &raw mut answer) })
}

/// Writes a file of ours to the disk. Only who may write to it can do that, and nobody may write to one that is
/// marked read only: that mark is then taken away for the moment.
pub(crate) fn sync_file(file: impl AsHandle) -> Result<(), Errno> {
    let file = file.as_handle();
    let how = How {
        access: FILE_APPEND_DATA | FILE_WRITE_ATTRIBUTES,
        share: ALL,
        options: 0,
    };
    let errno = match open::again(file, &how) {
        Ok(writer) => return flush(writer),
        Err(errno) => errno,
    };
    let info: FILE_BASIC_INFORMATION = open::ask(file, FileBasicInformation)?;
    if errno != Errno::ACCESS || info.FileAttributes & FILE_ATTRIBUTE_READONLY == 0 {
        return Err(errno);
    }
    set_attributes(file, info.FileAttributes & !FILE_ATTRIBUTE_READONLY)?;
    let writer = open::again(file, &how);
    set_attributes(file, info.FileAttributes)?;
    flush(writer?)
}

/// Gives a file its attributes, and leaves its times.
pub(super) fn set_attributes(file: impl AsHandle, attributes: u32) -> Result<(), Errno> {
    let info = FILE_BASIC_INFORMATION {
        // None at all would mean "leave them".
        FileAttributes: match attributes {
            0 => FILE_ATTRIBUTE_NORMAL,
            attributes => attributes,
        },
        ..FILE_BASIC_INFORMATION::default()
    };
    open::tell(file, FileBasicInformation, &info)
}

/// Writes several files to the disk. There is no call for many at once here.
pub(crate) fn sync_files(files: &[&File]) -> Result<(), Errno> {
    files.iter().try_for_each(|file| sync_file(*file))
}

/// Writes a file's content to the disk, and what is needed to read it.
pub(crate) fn sync_content(file: impl AsHandle) -> Result<(), Errno> {
    sync_file(file)
}

/// Writes a folder's names to the disk. Our renames are written before they return
/// (`FILE_WRITE_THROUGH`), and for a folder's own names Windows promises nothing; NTFS then writes its journal,
/// which holds them. To do it for another folder, `root`, writes them too.
pub(crate) fn sync_names(folder: impl AsHandle, root: impl AsHandle) -> Result<(), Errno> {
    let how = How {
        access: FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY,
        share: ALL,
        options: 0,
    };
    match open::again(folder, &how) {
        Ok(folder) => flush(folder),
        Err(Errno::ACCESS) => flush(open::again(root, &how)?),
        Err(errno) => Err(errno),
    }
}

/// Tells the system that a file came from the internet. Here that is said when it gets its name, and only of
/// what Windows would run ([`super::access`]).
#[allow(clippy::unnecessary_wraps, reason = "macOS can fail")]
pub(crate) fn mark_as_downloaded(_file: &File) -> Result<(), Errno> {
    Ok(())
}

/// Gives a file its modification time, and leaves the others.
pub(crate) fn set_modified(file: &File, modified: Timestamp) -> Result<(), Errno> {
    let info = FILE_BASIC_INFORMATION {
        LastWriteTime: to_windows(modified),
        ..FILE_BASIC_INFORMATION::default()
    };
    open::tell(file, FileBasicInformation, &info)
}

/// Renames what is open to `new` in `to`.
fn rename(
    item: impl AsHandle,
    to: impl AsHandle,
    new: &OsStr,
    class: i32,
    flags: u32,
) -> Result<(), Errno> {
    let new: Vec<u16> = new.encode_wide().collect();
    let begin = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName);
    // Windows takes no less than the whole structure, which is longer than one with a name of one letter.
    let bytes = (begin + new.len() * 2).max(size_of::<FILE_RENAME_INFORMATION>());
    // In numbers of 64 bits, so that the structure lies as it has to.
    let mut buffer = vec![0_u64; bytes.div_ceil(8)];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    let length = u32::try_from(new.len() * 2).map_err(|_| Errno::NAMETOOLONG)?;
    let room = u32::try_from(bytes).map_err(|_| Errno::NAMETOOLONG)?;
    let mut answer = IO_STATUS_BLOCK::default();
    // SAFETY: the buffer is as large as the structure with the whole name after it, zeroed, and lies right; the
    // name is written within it. Both handles are open for as long as they are borrowed.
    let status = unsafe {
        (*info).Anonymous.Flags = flags;
        (*info).RootDirectory = to.as_handle().as_raw_handle();
        (*info).FileNameLength = length;
        ptr::copy_nonoverlapping(new.as_ptr(), info.byte_add(begin).cast::<u16>(), new.len());
        NtSetInformationFile(
            item.as_handle().as_raw_handle(),
            &raw mut answer,
            info.cast(),
            room,
            class,
        )
    };
    check(status)
}

/// What is to be renamed, and written to the disk with that.
const TO_RENAME: How = How {
    access: DELETE | FILE_READ_ATTRIBUTES,
    share: ALL,
    options: FILE_WRITE_THROUGH,
};

/// Renames `old` in `from` to `new` in `to`, replacing nothing. A name that differs from the old one only in case
/// is given to it.
pub(crate) fn rename_new(
    from: impl AsHandle,
    old: &Name,
    to: impl AsHandle,
    new: &OsStr,
) -> Result<(), Errno> {
    let item = open::at(&from, old.as_os_str(), &TO_RENAME)?;
    move_new(&item, from, old.as_os_str(), to, new)
}

/// Renames the item at the path `from` to `new` in `to`, replacing nothing.
pub(crate) fn rename_from_path(from: &Path, to: impl AsHandle, new: &OsStr) -> Result<(), Errno> {
    let folder = open_parent(from)?;
    let old = Name::from_disk(from.file_name().unwrap_or_default()).map_err(|_| Errno::ILSEQ)?;
    rename_new(folder, &old, to, new)
}

/// Renames by whole paths, replacing nothing.
pub(crate) fn rename_paths(from: &Path, to: &Path) -> Result<(), Errno> {
    let folder = open_parent(to)?;
    rename_from_path(from, folder, to.file_name().unwrap_or_default())
}

fn open_parent(path: &Path) -> Result<OwnedHandle, Errno> {
    open::open_folder(path.parent().ok_or(Errno::INVAL)?)
}

fn move_new(
    item: &OwnedHandle,
    from: impl AsHandle,
    old: &OsStr,
    to: impl AsHandle,
    new: &OsStr,
) -> Result<(), Errno> {
    // Nothing would happen, and Windows would call that done.
    if old == new && is_same_folder(&from, &to)? {
        return Err(Errno::EXIST);
    }
    if is_another_link(item, &from, old, &to, new)? {
        return Err(Errno::EXIST);
    }
    match rename(item, &to, new, FileRenameInformation, 0) {
        // It could be opened for this, and the folder takes new names: then a program has something open, in a
        // folder that is to be moved, or the item itself without letting others rename it.
        Err(Errno::ACCESS) if can_change(&to) && can_change(&from) => Err(Errno::AGAIN),
        result => result,
    }
}

/// Whether `new` in `to` is a second name of the open `item`, and not its name `old` in another case. Windows would
/// call a rename to it done, too.
fn is_another_link(
    item: &OwnedHandle,
    from: impl AsHandle,
    old: &OsStr,
    to: impl AsHandle,
    new: &OsStr,
) -> Result<bool, Errno> {
    let item = Stat::of(item)?;
    if item.links < 2 {
        return Ok(false);
    }
    match Stat::at(&to, new) {
        Ok(there) if (there.volume, there.inode) == (item.volume, item.inode) => {
            Ok(!(is_same_but_for_case(old, new) && is_same_folder(from, to)?))
        }
        _ => Ok(false),
    }
}

/// Whether Windows takes both for the same name.
fn is_same_but_for_case(one: &OsStr, two: &OsStr) -> bool {
    let (one, two): (Vec<u16>, Vec<u16>) =
        (one.encode_wide().collect(), two.encode_wide().collect());
    let (Ok(one_length), Ok(two_length)) = (i32::try_from(one.len()), i32::try_from(two.len()))
    else {
        return false;
    };
    // SAFETY: both are as long as is said, and only read.
    let order =
        unsafe { CompareStringOrdinal(one.as_ptr(), one_length, two.as_ptr(), two_length, 1) };
    order == CSTR_EQUAL
}

fn is_same_folder(one: impl AsHandle, two: impl AsHandle) -> Result<bool, Errno> {
    let (one, two) = (Stat::of(one)?, Stat::of(two)?);
    Ok((one.volume, one.inode) == (two.volume, two.inode))
}

/// Gives our own file `new` the name `old`, in the place of our own file that has it.
pub(crate) fn replace_ours(folder: impl AsHandle, new: &Name, old: &Name) -> Result<(), Errno> {
    let item = open::at(&folder, new.as_os_str(), &TO_RENAME)?;
    let flags = FILE_RENAME_REPLACE_IF_EXISTS | FILE_RENAME_POSIX_SEMANTICS;
    rename(&item, folder, old.as_os_str(), RENAME_EX, flags)
}

/// The name that the old version of a file has between the steps of [`exchange`], when the new one is `temp`.
pub(crate) fn aside(temp: &Name) -> Option<Name> {
    let mut name = temp.as_os_str().to_owned();
    name.push(ASIDE);
    Name::from_disk(name).ok()
}

/// The temporary name that `name` was made from by [`aside`], or itself.
pub(crate) fn without_aside(name: &OsStr) -> &OsStr {
    name.to_str()
        .and_then(|text| text.strip_suffix(ASIDE))
        .map_or(name, OsStr::new)
}

/// Exchanges two names of one folder: that of the temporary file `temp`, and `name`. Windows has no call for it,
/// so it takes three steps, none of which replaces anything: what has `name` steps aside, `temp` gets the name,
/// and what stepped aside becomes `temp`. **Between the first two nothing has the name.**
///
/// After `IO` it may have stopped anywhere; [`SyncRoot::recover`](crate::SyncRoot::recover) finishes it or takes
/// it back. After any other error nothing has changed.
pub(crate) fn exchange(folder: impl AsHandle, temp: &Name, name: &Name) -> Result<(), Errno> {
    let folder = folder.as_handle();
    let aside = aside(temp).ok_or(Errno::ILSEQ)?;
    rename_new(folder, name, folder, aside.as_os_str())?;
    // A test that stops here means a crash.
    step("give the new file its name").map_err(|_| Errno::IO)?;
    if let Err(errno) = rename_new(folder, temp, folder, name.as_os_str()) {
        return match rename_new(folder, &aside, folder, name.as_os_str()) {
            Ok(()) => Err(errno),
            Err(_) => Err(Errno::IO),
        };
    }
    step("give the old file the temporary name").map_err(|_| Errno::IO)?;
    rename_new(folder, &aside, folder, temp.as_os_str()).map_err(|_| Errno::IO)
}

/// The longest name the file system takes, in bytes. It counts letters, not bytes (see [`super::names`]).
#[allow(clippy::unnecessary_wraps, reason = "Linux asks the file system")]
pub(crate) fn name_max(_folder: impl AsHandle) -> Result<usize, Errno> {
    Ok(usize::MAX)
}

/// What the disk takes for one name.
#[allow(clippy::unnecessary_wraps, reason = "macOS asks the disk")]
pub(crate) fn same_names(_folder: impl AsHandle) -> Result<SameNames, Errno> {
    Ok(SameNames::Case)
}

/// Where the names are read into, in numbers of 64 bits, so that what Windows writes lies as it has to.
#[derive(Default)]
pub(crate) struct NamesBuffer(Vec<u64>);

impl NamesBuffer {
    pub(crate) fn new() -> Self {
        Self(vec![0; 8 * 1024])
    }
}

/// Reads the names in an open folder, one after the other; `.` and `..` are among them.
pub(crate) struct Names<'a> {
    folder: &'a OwnedHandle,
    buffer: &'a mut NamesBuffer,
    /// Where in the buffer the next one begins.
    next: Option<usize>,
    is_new: bool,
    is_over: bool,
}

impl<'a> Names<'a> {
    pub(crate) fn new(folder: &'a OwnedHandle, buffer: &'a mut NamesBuffer) -> Self {
        Self {
            folder,
            buffer,
            next: None,
            is_new: true,
            is_over: false,
        }
    }

    pub(crate) fn next(&mut self) -> Option<Result<Entry, Errno>> {
        if self.is_over {
            return None;
        }
        let at = match self.next.take() {
            Some(at) => at,
            None => match self.read() {
                Ok(true) => 0,
                Ok(false) => {
                    self.is_over = true;
                    return None;
                }
                Err(errno) => {
                    self.is_over = true;
                    return Some(Err(errno));
                }
            },
        };
        let entry = self.entry(at);
        if entry.is_none() {
            self.is_over = true;
        }
        Some(entry.ok_or(Errno::IO))
    }

    /// Fills the buffer; whether there was anything left.
    fn read(&mut self) -> Result<bool, Errno> {
        if self.buffer.0.is_empty() {
            *self.buffer = NamesBuffer::new();
        }
        let room = u32::try_from(self.buffer.0.len() * 8).unwrap_or(0);
        let mut answer = IO_STATUS_BLOCK::default();
        // SAFETY: the folder is open for as long as it is borrowed. The call writes at most as many bytes to the
        // buffer as it is told it has; the rest may be null.
        let status = unsafe {
            NtQueryDirectoryFile(
                self.folder.as_raw_handle(),
                ptr::null_mut(),
                None,
                ptr::null(),
                &raw mut answer,
                self.buffer.0.as_mut_ptr().cast(),
                room,
                FileFullDirectoryInformation,
                false,
                ptr::null(),
                self.is_new,
            )
        };
        self.is_new = false;
        match status {
            STATUS_NO_MORE_FILES | STATUS_NO_SUCH_FILE => Ok(false),
            status => check(status).map(|()| true),
        }
    }

    /// The entry at `at`, a `FILE_FULL_DIR_INFORMATION`, and where the one after it is. `None` when it is not as
    /// Windows writes it.
    fn entry(&mut self, at: usize) -> Option<Entry> {
        const ATTRIBUTES: usize = 56;
        const LENGTH: usize = 60;
        const NAME: usize = 68;
        let whole = &self.buffer.0;
        // SAFETY: the same memory as bytes, of which every one has a value.
        let bytes = unsafe {
            std::slice::from_raw_parts(whole.as_ptr().cast::<u8>(), size_of_val(&whole[..]))
        };
        let entry = bytes.get(at..)?;
        let number = |at: usize| {
            let bytes = entry.get(at..at + 4)?.try_into().ok()?;
            Some(u32::from_le_bytes(bytes))
        };
        let length = usize::try_from(number(LENGTH)?).ok()?;
        let name: Vec<u16> = entry
            .get(NAME..NAME.checked_add(length)?)?
            .as_chunks()
            .0
            .iter()
            .map(|unit| u16::from_le_bytes(*unit))
            .collect();
        let attributes = number(ATTRIBUTES)?;
        self.next = match usize::try_from(number(0)?).ok()? {
            0 => None,
            further => Some(at.checked_add(further)?),
        };
        Some(Entry {
            name: OsString::from_wide(&name),
            attributes,
        })
    }
}

/// One name of a folder.
pub(crate) struct Entry {
    name: OsString,
    attributes: u32,
}

impl Entry {
    pub(crate) fn name(&self) -> &OsStr {
        &self.name
    }

    pub(crate) fn what(&self) -> What {
        if self.attributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            What::Other
        } else if self.attributes & (FILE_ATTRIBUTE_REPARSE_POINT | super::stat::ELSEWHERE) == 0 {
            What::Folder
        } else {
            // A junction, or one whose content is elsewhere: that is looked at first.
            What::Unknown
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(name: &str) -> Name {
        Name::from_disk(name).unwrap()
    }

    fn names(folder: &Path) -> Vec<OsString> {
        let mut names: Vec<_> = std::fs::read_dir(folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_name_gets_another_case_and_nothing_else_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let at = open::open_folder(folder.path()).unwrap();
        std::fs::write(folder.path().join("report"), "one").unwrap();
        std::fs::write(folder.path().join("other"), "two").unwrap();
        rename_new(&at, &name("report"), &at, OsStr::new("Report")).unwrap();
        for taken in ["other", "OTHER", "Report"] {
            let result = rename_new(&at, &name("Report"), &at, OsStr::new(taken));
            assert_eq!(result, Err(Errno::EXIST), "{taken}");
        }
        std::fs::hard_link(folder.path().join("other"), folder.path().join("third")).unwrap();
        let result = rename_new(&at, &name("other"), &at, OsStr::new("third"));
        assert_eq!(result, Err(Errno::EXIST));
        assert_eq!(names(folder.path()), ["Report", "other", "third"]);
        rename_new(&at, &name("other"), &at, OsStr::new("Other")).unwrap();
        assert_eq!(names(folder.path()), ["Other", "Report", "third"]);
    }

    #[test]
    fn two_names_change_places_and_the_third_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        let at = open::open_folder(folder.path()).unwrap();
        std::fs::write(folder.path().join("temp"), "new").unwrap();
        assert_eq!(exchange(&at, &name("temp"), &name("a")), Err(Errno::NOENT));
        std::fs::write(folder.path().join("a"), "old").unwrap();
        exchange(&at, &name("temp"), &name("a")).unwrap();
        assert_eq!(std::fs::read(folder.path().join("a")).unwrap(), b"new");
        assert_eq!(std::fs::read(folder.path().join("temp")).unwrap(), b"old");
        // Without a new file the old one is where it was.
        remove(&at, &name("temp")).unwrap();
        assert_eq!(exchange(&at, &name("temp"), &name("a")), Err(Errno::NOENT));
        assert_eq!(names(folder.path()), ["a"]);
    }

    #[test]
    fn who_writes_is_noticed_and_who_wants_to_is_kept_out() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        let writer = File::create(&path).unwrap();
        let reader = || OwnedHandle::from(File::open(&path).unwrap());
        assert!(matches!(Lease::ask(reader()), Asked::InUse));
        assert!(!nobody_writes(&File::from(reader())).unwrap());
        assert_eq!(write_back(reader()), Err(Errno::AGAIN));
        drop(writer);
        write_back(reader()).unwrap();
        let Asked::Held(lease) = Lease::ask(reader()) else {
            panic!("nobody has it open");
        };
        let refused = File::options().write(true).open(&path).unwrap_err();
        assert_eq!(Errno::from(refused), Errno::AGAIN);
        // It can be read, renamed and removed meanwhile.
        assert!(File::open(&path).is_ok());
        std::fs::rename(&path, folder.path().join("b")).unwrap();
        lease.release();
        File::options()
            .write(true)
            .open(folder.path().join("b"))
            .unwrap();
    }

    #[test]
    fn a_file_that_is_read_only_is_written_to_the_disk_and_removed() {
        let folder = tempfile::tempdir().unwrap();
        let at = open::open_folder(folder.path()).unwrap();
        let file = create_new(&at, &name("ours")).unwrap();
        let file = only_for_reading(&file).unwrap();
        set_attributes(&file, FILE_ATTRIBUTE_READONLY).unwrap();
        sync_file(&file).unwrap();
        assert_eq!(Stat::of(&file).unwrap().mode, 0o444);
        sync_names(&at, &at).unwrap();
        remove(&at, &name("ours")).unwrap();
        assert_eq!(names(folder.path()), Vec::<OsString>::new());
    }

    #[test]
    fn a_long_list_of_names_is_read_to_its_end() {
        let folder = tempfile::tempdir().unwrap();
        let expected: Vec<OsString> = (0..700)
            .map(|number| format!("{number:04}{}", "é".repeat(100)).into())
            .collect();
        for name in &expected {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        std::fs::create_dir(folder.path().join("folder")).unwrap();
        let at = open::open_folder(folder.path()).unwrap();
        let mut buffer = NamesBuffer::new();
        // Twice: the second reading begins again.
        for _ in 0..2 {
            let mut entries = Names::new(&at, &mut buffer);
            let mut found = Vec::new();
            while let Some(entry) = entries.next() {
                let entry = entry.unwrap();
                match entry.what() {
                    What::Folder => assert!(
                        [".", "..", "folder"]
                            .iter()
                            .any(|name| entry.name() == *name)
                    ),
                    What::Other => found.push(entry.name().to_owned()),
                    What::Unknown => panic!("{:?}", entry.name()),
                }
            }
            found.sort();
            assert_eq!(found, expected);
        }
    }

    #[test]
    fn a_folder_in_which_a_program_has_something_open_is_in_use() {
        let folder = tempfile::tempdir().unwrap();
        let at = open::open_folder(folder.path()).unwrap();
        std::fs::create_dir(folder.path().join("a")).unwrap();
        let open = File::create(folder.path().join("a/b")).unwrap();
        let rename = || rename_new(&at, &name("a"), &at, OsStr::new("c"));
        assert_eq!(rename(), Err(Errno::AGAIN));
        drop(open);
        rename().unwrap();
    }
}
