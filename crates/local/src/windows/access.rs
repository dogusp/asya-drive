//! Who may do what with a file, and what else is kept with it: the access list, attributes and named streams.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{Read as _, Write as _},
    os::windows::{
        ffi::OsStringExt as _,
        io::{AsHandle, AsRawHandle as _, OwnedHandle},
    },
};

use windows_sys::{
    Wdk::Storage::FileSystem::{
        FILE_BASIC_INFORMATION, FileBasicInformation, FileStreamInformation, NtQueryInformationFile,
    },
    Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, STATUS_BUFFER_OVERFLOW},
        Security::{
            DACL_SECURITY_INFORMATION, GetKernelObjectSecurity, GetSecurityDescriptorControl,
            SE_DACL_AUTO_INHERIT_REQ, SE_DACL_AUTO_INHERITED, SetKernelObjectSecurity,
            SetSecurityDescriptorControl,
        },
        Storage::FileSystem::{
            FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_ENCRYPTED, FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
            FILE_GENERIC_READ, FILE_GENERIC_WRITE, READ_CONTROL,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use super::{
    Errno, calls,
    open::{self, ALL, How, New, check},
    stat::to_windows,
};
use crate::{
    error::{During as _, Error, Unexpected},
    item::Timestamp,
    name::{Name, TempName},
    stat::Stat,
};

/// The longest stream that is copied. A mark or a tag has some hundred bytes; what is longer was put there by a
/// program that keeps a part of the content in it.
const STREAM_MAX: u64 = 16 * 1024 * 1024;
/// The stream that says where a file came from. The old version's says nothing of the new one.
const ZONE: &str = ":Zone.Identifier";
/// What browsers write into it: from the internet.
const FROM_THE_INTERNET: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";
/// Attributes that are the user's or a program's, and go from one version to the next.
const KEPT: u32 = FILE_ATTRIBUTE_READONLY
    | FILE_ATTRIBUTE_HIDDEN
    | FILE_ATTRIBUTE_SYSTEM
    | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED;

/// Who may do what with an item, as Windows keeps it.
struct List(Vec<u64>);

impl List {
    fn of(item: impl AsHandle) -> Result<Self, Errno> {
        let item = item.as_handle();
        let mut room = 1024;
        loop {
            // In numbers of 64 bits, so that what Windows writes lies as it has to.
            let mut list = vec![0_u64; usize::try_from(room).unwrap_or(0).div_ceil(8)];
            let mut needed = 0;
            // SAFETY: the item is open for as long as it is borrowed, and the call writes at most `room` bytes,
            // which the buffer has.
            let done = unsafe {
                GetKernelObjectSecurity(
                    item.as_raw_handle(),
                    DACL_SECURITY_INFORMATION,
                    list.as_mut_ptr().cast(),
                    room,
                    &raw mut needed,
                )
            };
            if done != 0 {
                return Ok(Self(list));
            }
            let errno = Errno::from(std::io::Error::last_os_error());
            if errno != Errno::of(ERROR_INSUFFICIENT_BUFFER) || needed <= room {
                return Err(errno);
            }
            room = needed;
        }
    }

    /// Gives `file` exactly this one, and what is known of where each entry came from.
    fn give(&mut self, file: &File) -> Result<(), Errno> {
        let list = self.0.as_mut_ptr().cast();
        let (mut control, mut revision) = (0, 0);
        // SAFETY: Windows wrote the list, which is alive; the two take what the call gives.
        let mut done =
            unsafe { GetSecurityDescriptorControl(list, &raw mut control, &raw mut revision) };
        if done != 0 && control & SE_DACL_AUTO_INHERITED != 0 {
            let marks = SE_DACL_AUTO_INHERIT_REQ | SE_DACL_AUTO_INHERITED;
            // SAFETY: as above. Without the first mark Windows forgets the second.
            done = unsafe { SetSecurityDescriptorControl(list, marks, marks) };
        }
        if done != 0 {
            // SAFETY: as above, and the file is open for as long as it is borrowed.
            done = unsafe {
                SetKernelObjectSecurity(file.as_raw_handle(), DACL_SECURITY_INFORMATION, list)
            };
        }
        if done == 0 {
            Err(std::io::Error::last_os_error().into())
        } else {
            Ok(())
        }
    }
}

/// Gives `file`, which will be called `name`, the permissions a file the user creates in `dir` gets.
pub(crate) fn access_of_a_new_file(
    dir: &OwnedHandle,
    name: &Name,
    file: &File,
) -> Result<(), Error> {
    let time = Stat::of(file).during("read a temporary file")?.mtime;
    // What exactly a new file gets there Windows says itself: with an empty one of ours, which is there for a
    // moment only.
    let sample_name = TempName::new()?;
    let how = How {
        access: READ_CONTROL,
        share: ALL,
        options: 0,
    };
    let new = New {
        is_hidden: true,
        ..New::default()
    };
    let sample =
        open::create(dir, sample_name.as_name().as_os_str(), &how, &new).during("create a file")?;
    let list = List::of(&sample);
    drop(sample);
    calls::remove(dir, sample_name.as_name()).during("remove a temporary file")?;
    list.and_then(|mut list| list.give(file))
        .during("set a file's permissions")?;
    mark(name, file).during("mark a downloaded file")?;
    finish(file, 0, time)
}

/// Gives `file` the access list, the attributes and the streams of the file `name` in `dir`; whether some of it
/// could not be copied.
pub(crate) fn access_of(dir: &OwnedHandle, name: &Name, file: &File) -> Result<bool, Error> {
    let time = Stat::of(file).during("read a temporary file")?.mtime;
    let old = match calls::open_regular(dir, name.as_os_str()) {
        Ok(old) => old,
        Err(Errno::NOENT) => return Err(Error::Changed(Unexpected::Gone)),
        // A link has the name now.
        Err(Errno::LOOP) => return Err(Error::Changed(Unexpected::Other)),
        // The user may not read it: then only they keep the new one.
        Err(Errno::ACCESS | Errno::PERM) => {
            mark(name, file).during("mark a downloaded file")?;
            finish(file, 0, time)?;
            return Ok(true);
        }
        Err(errno) => return Err(Error::os("open the file to replace", errno)),
    };
    let about: FILE_BASIC_INFORMATION =
        open::ask(&old, FileBasicInformation).during("read the file to replace")?;
    // A new file is encrypted when its folder says so. One that was encrypted by itself is not any more.
    let mine: FILE_BASIC_INFORMATION =
        open::ask(file, FileBasicInformation).during("read a temporary file")?;
    let is_as_secret =
        (about.FileAttributes & !mine.FileAttributes) & FILE_ATTRIBUTE_ENCRYPTED == 0;
    // When the list cannot be copied, only the user keeps permissions.
    let whole_access = List::of(&old).and_then(|mut list| list.give(file)).is_ok();
    let whole_streams = copy_streams(&old, file);
    mark(name, file).during("mark a downloaded file")?;
    finish(file, about.FileAttributes & KEPT, time)?;
    Ok(!(whole_access && whole_streams && is_as_secret))
}

/// Gives the file its attributes, and its time again, which writing a stream has moved.
fn finish(file: &File, attributes: u32, time: Timestamp) -> Result<(), Error> {
    let info = FILE_BASIC_INFORMATION {
        LastWriteTime: to_windows(time),
        // As every file has that was written to: programs that make backups look for it.
        FileAttributes: attributes | FILE_ATTRIBUTE_ARCHIVE,
        ..FILE_BASIC_INFORMATION::default()
    };
    open::tell(file, FileBasicInformation, &info).during("set a file's attributes")
}

/// Whether Windows, or a program that comes with it, does what a file of this name says when it is opened.
fn is_program(name: &Name) -> bool {
    const PROGRAMS: &[&str] = &[
        "appinstaller",
        "application",
        "appref-ms",
        "appx",
        "appxbundle",
        "bat",
        "chm",
        "cmd",
        "com",
        "cpl",
        "dll",
        "exe",
        "gadget",
        "hta",
        "img",
        "inf",
        "iso",
        "jar",
        "js",
        "jse",
        "library-ms",
        "lnk",
        "msc",
        "msi",
        "msix",
        "msixbundle",
        "msp",
        "mst",
        "ocx",
        "pif",
        "ps1",
        "ps1xml",
        "psc1",
        "psd1",
        "psm1",
        "rdp",
        "reg",
        "scf",
        "scr",
        "sct",
        "search-ms",
        "settingcontent-ms",
        "shb",
        "sys",
        "theme",
        "themepack",
        "url",
        "vb",
        "vbe",
        "vbs",
        "vhd",
        "vhdx",
        "ws",
        "wsc",
        "wsf",
        "wsh",
        "xbap",
        "xll",
    ];
    let name = name.as_text().unwrap_or_default();
    name.rsplit_once('.').is_some_and(|(_, kind)| {
        PROGRAMS
            .iter()
            .any(|program| kind.eq_ignore_ascii_case(program))
    })
}

/// Says that a program came from the internet, so that Windows looks closely at it before it is run the first
/// time. Documents get no such mark: each of the user's own would open locked against changes.
fn mark(name: &Name, file: &File) -> Result<(), Errno> {
    if is_program(name) {
        write_stream(file, OsStr::new(ZONE), FROM_THE_INTERNET)
    } else {
        Ok(())
    }
}

/// Copies the named streams; whether all of them.
fn copy_streams(old: &OwnedHandle, file: &File) -> bool {
    let Ok(streams) = streams(old) else {
        return false;
    };
    streams.iter().fold(true, |all, (name, size)| {
        let copied = *size <= STREAM_MAX
            && read_stream(old, name, *size)
                .and_then(|content| write_stream(file, name, &content))
                .is_ok();
        all & copied
    })
}

fn read_stream(file: impl AsHandle, name: &OsStr, size: u64) -> Result<Vec<u8>, Errno> {
    let how = How {
        access: FILE_GENERIC_READ,
        share: ALL,
        options: 0,
    };
    let mut content = Vec::new();
    File::from(open::at(file, name, &how)?)
        .take(size + 1)
        .read_to_end(&mut content)?;
    // One that has changed since is an error, and not half copied.
    if content.len() as u64 == size {
        Ok(content)
    } else {
        Err(Errno::AGAIN)
    }
}

fn write_stream(file: impl AsHandle, name: &OsStr, content: &[u8]) -> Result<(), Errno> {
    let how = How {
        access: FILE_GENERIC_WRITE,
        share: ALL,
        options: 0,
    };
    // One of an earlier attempt may be there.
    let stream = match open::create(&file, name, &how, &New::default()) {
        Err(Errno::EXIST) => open::at(&file, name, &how)?,
        stream => stream?,
    };
    let mut stream = File::from(stream);
    stream.set_len(0)?;
    Ok(stream.write_all(content)?)
}

/// The named streams of a file, each `:name`, and their sizes. Its content, and where it came from, are none.
fn streams(file: impl AsHandle) -> Result<Vec<(OsString, u64)>, Errno> {
    const MOST: usize = 1024 * 1024;
    let file = file.as_handle();
    let mut buffer = vec![0_u64; 512];
    loop {
        let room = u32::try_from(buffer.len() * 8).unwrap_or(0);
        let mut answer = IO_STATUS_BLOCK::default();
        // SAFETY: the file is open for as long as it is borrowed. The call writes at most as many bytes as the
        // buffer has.
        let status = unsafe {
            NtQueryInformationFile(
                file.as_raw_handle(),
                &raw mut answer,
                buffer.as_mut_ptr().cast(),
                room,
                FileStreamInformation,
            )
        };
        if status == STATUS_BUFFER_OVERFLOW && buffer.len() < MOST {
            buffer.resize(buffer.len() * 4, 0);
            continue;
        }
        check(status)?;
        let written = answer.Information.min(buffer.len() * 8);
        // SAFETY: the same memory as bytes, of which every one has a value.
        let bytes = unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast::<u8>(), written) };
        return read_streams(bytes).ok_or(Errno::IO);
    }
}

/// Reads a list of `FILE_STREAM_INFORMATION`.
fn read_streams(mut bytes: &[u8]) -> Option<Vec<(OsString, u64)>> {
    const NAME: usize = 24;
    let mut streams = Vec::new();
    while !bytes.is_empty() {
        let number = |at: usize| {
            let number = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
            usize::try_from(number).ok()
        };
        let (next, length) = (number(0)?, number(4)?);
        let size = u64::from_le_bytes(bytes.get(8..16)?.try_into().ok()?);
        let name: Vec<u16> = bytes
            .get(NAME..NAME.checked_add(length)?)?
            .as_chunks()
            .0
            .iter()
            .map(|unit| u16::from_le_bytes(*unit))
            .collect();
        let name = OsString::from_wide(&name);
        // `:name:$DATA`; without a name it is the content.
        let name = name.to_str()?.strip_suffix(":$DATA")?;
        if name != ":" && !name.eq_ignore_ascii_case(ZONE) {
            streams.push((name.into(), size));
        }
        bytes = match next {
            0 => &[],
            next => bytes.get(next..)?,
        };
    }
    Some(streams)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use asya_drive_portable::windows::access;
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;

    use super::*;

    fn name(name: &str) -> Name {
        Name::from_disk(name).unwrap()
    }

    fn icacls(path: &std::path::Path, change: &[&str]) {
        let done = Command::new("icacls")
            .arg(path)
            .args(change)
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }

    fn list(file: impl AsHandle) -> Option<Vec<asya_drive_portable::windows::Entry>> {
        let how = How {
            access: READ_CONTROL | FILE_READ_ATTRIBUTES,
            share: ALL,
            options: 0,
        };
        let file = open::again(file, &how).unwrap();
        access(file.as_handle()).unwrap().entries
    }

    fn attributes(file: &File) -> u32 {
        open::ask::<FILE_BASIC_INFORMATION>(file, FileBasicInformation)
            .unwrap()
            .FileAttributes
    }

    #[test]
    fn a_new_version_keeps_what_the_old_one_had() {
        let folder = tempfile::tempdir().unwrap();
        let dir = open::open_folder(folder.path()).unwrap();
        let path = folder.path().join("old");
        std::fs::write(&path, "old").unwrap();
        // "Guests may read" on the file alone.
        icacls(&path, &["/grant", "*S-1-5-32-546:(R)"]);
        let old = File::options().read(true).write(true).open(&path).unwrap();
        write_stream(&old, OsStr::new(":tag"), b"red").unwrap();
        write_stream(&old, OsStr::new(":empty"), b"").unwrap();
        write_stream(&old, OsStr::new(ZONE), b"old").unwrap();
        calls::set_attributes(&old, FILE_ATTRIBUTE_READONLY).unwrap();
        let new = calls::create_new(&dir, &name("new")).unwrap();
        assert_ne!(attributes(&new) & FILE_ATTRIBUTE_HIDDEN, 0);
        let before = Stat::of(&new).unwrap();
        assert!(!access_of(&dir, &name("old"), &new).unwrap());
        assert_eq!(list(&new), list(&old));
        assert_eq!(
            attributes(&new),
            FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_ARCHIVE
        );
        assert_eq!(Stat::of(&new).unwrap().mtime, before.mtime);
        assert_eq!(read_stream(&new, OsStr::new(":tag"), 3).unwrap(), b"red");
        assert_eq!(read_stream(&new, OsStr::new(":empty"), 0).unwrap(), b"");
        assert_eq!(streams(&new).unwrap().len(), 2);
        assert!(read_stream(&new, OsStr::new(ZONE), 3).is_err());
        // Else the folder cannot be removed.
        calls::set_attributes(&old, 0).unwrap();
        calls::set_attributes(&new, 0).unwrap();
    }

    #[test]
    fn a_new_file_gets_what_its_folder_hands_down() {
        let folder = tempfile::tempdir().unwrap();
        icacls(folder.path(), &["/grant", "*S-1-5-32-546:(OI)(CI)(R)"]);
        let dir = open::open_folder(folder.path()).unwrap();
        let new = calls::create_new(&dir, &name("new")).unwrap();
        let is_guests = |entry: &asya_drive_portable::windows::Entry| entry.who == "S-1-5-32-546";
        assert!(
            !list(&new).unwrap().iter().any(is_guests),
            "others could read it while it is written"
        );
        access_of_a_new_file(&dir, &name("a.txt"), &new).unwrap();
        let usual = File::create(folder.path().join("usual")).unwrap();
        assert_eq!(list(&new), list(&usual));
        assert!(list(&new).unwrap().iter().any(is_guests));
        assert_eq!(attributes(&new), attributes(&usual));
        assert_eq!(streams(&new).unwrap(), []);
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_program_is_marked_and_a_document_is_not() {
        let folder = tempfile::tempdir().unwrap();
        let dir = open::open_folder(folder.path()).unwrap();
        for (as_name, is_marked) in [("a.docx", false), ("exe", false), ("a.txt.EXE", true)] {
            let new = calls::create_new(&dir, &name("new")).unwrap();
            let before = Stat::of(&new).unwrap();
            access_of_a_new_file(&dir, &name(as_name), &new).unwrap();
            let size = FROM_THE_INTERNET.len() as u64;
            let mark = read_stream(&new, OsStr::new(ZONE), size);
            assert_eq!(mark.is_ok(), is_marked, "{as_name}");
            assert_eq!(Stat::of(&new).unwrap().mtime, before.mtime);
            calls::remove(&dir, &name("new")).unwrap();
        }
    }

    #[test]
    fn a_list_of_streams_is_read() {
        let mut bytes = Vec::new();
        let names = ["::$DATA", ":a:$DATA", ":zone.identifier:$DATA"];
        for (at, name) in names.iter().enumerate() {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let whole = (24 + name.len()).next_multiple_of(8);
            let next = if at + 1 == names.len() { 0 } else { whole };
            bytes.extend(u32::try_from(next).unwrap().to_le_bytes());
            bytes.extend(u32::try_from(name.len()).unwrap().to_le_bytes());
            bytes.extend(7_u64.to_le_bytes());
            bytes.extend(8_u64.to_le_bytes());
            bytes.extend(name);
            bytes.resize(bytes.len().next_multiple_of(8), 0);
        }
        assert_eq!(read_streams(&bytes), Some(vec![(":a".into(), 7)]));
        assert_eq!(read_streams(&bytes[..20]), None);
        assert_eq!(read_streams(&[]), Some(Vec::new()));
    }
}
