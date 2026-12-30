//! Windows: `ReadDirectoryChangesW` on the sync folder, with everything below it.
//!
//! The one handle that is held lets everybody do everything, renaming and deleting the folder included.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::OsString,
    fs::{File, Metadata, OpenOptions},
    io,
    os::windows::{
        ffi::OsStringExt as _,
        fs::{MetadataExt as _, OpenOptionsExt as _},
        io::{AsRawHandle as _, FromRawHandle as _, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
};

use asya_drive_portable::{join_below, windows::file_id};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_NOTIFY_ENUM_DIR, ERROR_OPERATION_ABORTED, HANDLE, NTSTATUS,
        STATUS_DELETE_PENDING, WAIT_FAILED, WAIT_OBJECT_0,
    },
    Storage::FileSystem::{
        FILE_ACTION_ADDED, FILE_ACTION_RENAMED_NEW_NAME, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_OVERLAPPED, FILE_LIST_DIRECTORY,
        FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_CREATION, FILE_NOTIFY_CHANGE_DIR_NAME,
        FILE_NOTIFY_CHANGE_FILE_NAME, FILE_NOTIFY_CHANGE_LAST_WRITE, FILE_NOTIFY_CHANGE_SECURITY,
        FILE_NOTIFY_CHANGE_SIZE, FILE_READ_ATTRIBUTES, ReadDirectoryChangesW,
    },
    System::{
        IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
        Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects},
    },
};

use super::{
    About, Heard, Inbox,
    records::{before_short_name, records},
};
use crate::own::Stamp;

/// The room for changes between two readings, in numbers of 32 bits, as Windows wants it to lie:
/// 64 KiB, about 1,000 of them.
const BUFFER: usize = 16 * 1024;

/// Everything that a scan could find different.
const WANTED: u32 = FILE_NOTIFY_CHANGE_FILE_NAME
    | FILE_NOTIFY_CHANGE_DIR_NAME
    | FILE_NOTIFY_CHANGE_ATTRIBUTES
    | FILE_NOTIFY_CHANGE_SIZE
    | FILE_NOTIFY_CHANGE_LAST_WRITE
    | FILE_NOTIFY_CHANGE_CREATION
    | FILE_NOTIFY_CHANGE_SECURITY;

#[link(name = "ntdll")]
unsafe extern "system" {
    /// What the last call of this thread was answered with, before it was made one of the fewer codes of Win32.
    safe fn RtlGetLastNtStatus() -> NTSTATUS;
}

/// What is at `path`, without following a link there. What is being deleted is not there any more, though a program still
/// has it open: Windows refuses it with the code it has for a missing permission.
pub(super) fn about(path: &Path) -> io::Result<About> {
    let file = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path);
    let file = file.map_err(|error| {
        let code = error
            .raw_os_error()
            .and_then(|code| u32::try_from(code).ok());
        if code == Some(ERROR_ACCESS_DENIED) && RtlGetLastNtStatus() == STATUS_DELETE_PENDING {
            io::ErrorKind::NotFound.into()
        } else {
            error
        }
    })?;
    about_file(&file)
}

pub(super) fn about_file(file: &File) -> io::Result<About> {
    let (which, about) = (file_id(file)?, file.metadata()?);
    // Of a link or a junction this is not said. A folder that a cloud's program keeps, as Asya Drive does with files on
    // demand, is an ordinary one, though it is a point of the same kind.
    let is_folder = about.is_dir();
    Ok(About {
        disk: which.volume,
        is_folder,
        stamp: stamp(u128::from_le_bytes(which.file), &about),
    })
}

fn stamp(file: u128, about: &Metadata) -> Stamp {
    let (second, rest) = time(about.last_write_time());
    Stamp {
        file,
        born: Some(time(about.creation_time())),
        content: (!about.is_dir()).then(|| (about.file_size(), second, rest)),
    }
}

/// Windows counts in steps of 100 nanoseconds.
fn time(steps: u64) -> (i64, u32) {
    const SECOND: u64 = 10_000_000;
    let seconds = i64::try_from(steps / SECOND).unwrap_or(i64::MAX);
    let rest = u32::try_from(steps % SECOND * 100).unwrap_or(0);
    (seconds, rest)
}

/// The changes of one folder, read on a thread of its own: Windows ends a reading when the thread that
/// began it does.
#[derive(Debug)]
pub(super) struct Stream {
    stop: Arc<Event>,
    thread: Option<JoinHandle<()>>,
}

impl Stream {
    /// When this returns, everything that changes from now on is heard.
    pub(super) fn open(path: &Path, inbox: &Arc<Inbox>) -> io::Result<Self> {
        let folder = OpenOptions::new()
            .access_mode(FILE_LIST_DIRECTORY)
            .custom_flags(
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OVERLAPPED,
            )
            .open(path)?;
        let stop = Arc::new(Event::new()?);
        let mut reading = Reading {
            folder,
            heard: Event::new()?,
            state: Box::default(),
            buffer: vec![0; BUFFER].into_boxed_slice(),
            is_under_way: false,
        };
        let (ready, is_ready) = mpsc::sync_channel(1);
        let thread = thread::Builder::new().name("watch-read".into()).spawn({
            let (stop, inbox) = (Arc::clone(&stop), Arc::clone(inbox));
            move || {
                let begun = reading.begin();
                let is_begun = begun.is_ok();
                // Whoever waits for it is there until it is said.
                let _ = ready.send(begun);
                if is_begun {
                    read(&mut reading, &stop, &inbox);
                }
            }
        })?;
        let stream = Self {
            stop,
            thread: Some(thread),
        };
        match is_ready.recv() {
            Ok(begun) => begun.map(|()| stream),
            Err(_) => Err(io::ErrorKind::Other.into()),
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop.set();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the thread that reads the changes had panicked");
        }
    }
}

/// Reads until it is told to stop or Windows says no more.
fn read(reading: &mut Reading, stop: &Event, inbox: &Inbox) {
    loop {
        let read = match reading.wait(stop) {
            Ok(None) => return,
            Ok(Some(bytes)) => Ok(bytes),
            Err(error) => Err(error),
        };
        // Copied, so that the next reading begins at once: until then Windows gathers what changes in a
        // buffer of its own, which was made with the first one.
        let heard = read.and_then(|bytes| reading.begin().map(|()| bytes));
        match heard {
            Ok(bytes) => inbox.put(meant(&bytes)),
            Err(error) => {
                inbox.put(vec![Heard::Ended(error)]);
                return;
            }
        }
    }
}

/// What the bytes of one reading say; none at all is Windows' word for "too much to tell".
fn meant(bytes: &[u8]) -> Vec<Heard> {
    let Some(records) = records(bytes) else {
        return vec![Heard::Lost];
    };
    records
        .into_iter()
        .map(|(action, letters)| {
            let path = path(&letters);
            match before_short_name(&path) {
                Some((folder, true)) => Heard::In(folder),
                Some((folder, false)) => Heard::Below(folder),
                None if matches!(action, FILE_ACTION_ADDED | FILE_ACTION_RENAMED_NEW_NAME) => {
                    Heard::Came(path)
                }
                None => Heard::Changed(path),
            }
        })
        .collect()
}

/// The path below the sync folder, in the form it has everywhere.
fn path(letters: &[u16]) -> PathBuf {
    letters
        .split(|letter| *letter == u16::from(b'\\'))
        .filter(|name| !name.is_empty())
        .fold(PathBuf::new(), |folder, name| {
            join_below(&folder, &OsString::from_wide(name))
        })
}

/// Something to wait for, which stays as it was set.
#[derive(Debug)]
struct Event(OwnedHandle);

impl Event {
    fn new() -> io::Result<Self> {
        // SAFETY: no name and no access list; it is set by hand, and not set at first.
        let handle = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the call gave this handle to us alone.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(handle) }))
    }

    fn set(&self) {
        // SAFETY: the handle is open as long as `self` is there.
        unsafe { SetEvent(self.handle()) };
    }

    fn handle(&self) -> HANDLE {
        self.0.as_raw_handle()
    }
}

/// A reading of changes. While one is under way `state` and `buffer` are Windows' to write to: they stay
/// where they are, nobody else touches them, and they are not freed before it is over.
struct Reading {
    folder: File,
    /// Set when a reading is over; beginning another one clears it.
    heard: Event,
    state: Box<OVERLAPPED>,
    buffer: Box<[u32]>,
    is_under_way: bool,
}

// SAFETY: the handles in it may be used from every thread, and `state` points at nothing but one of them.
unsafe impl Send for Reading {}

impl Reading {
    fn begin(&mut self) -> io::Result<()> {
        *self.state = OVERLAPPED {
            hEvent: self.heard.handle(),
            ..OVERLAPPED::default()
        };
        // SAFETY: no other reading is under way; the buffer lies as Windows wants it and has this size,
        // and it and the state stay until this reading is over (`wait`, `drop`).
        let begun = unsafe {
            ReadDirectoryChangesW(
                self.folder.as_raw_handle(),
                self.buffer.as_mut_ptr().cast(),
                u32::try_from(size_of_val(&*self.buffer)).unwrap_or(0),
                1,
                WANTED,
                ptr::null_mut(),
                &raw mut *self.state,
                None,
            )
        };
        if begun == 0 {
            return Err(io::Error::last_os_error());
        }
        self.is_under_way = true;
        Ok(())
    }

    /// Waits for the end of the reading: what was read, or `None` when it is to stop.
    fn wait(&mut self, stop: &Event) -> io::Result<Option<Vec<u8>>> {
        let both = [stop.handle(), self.heard.handle()];
        // SAFETY: both handles are open.
        let first = unsafe { WaitForMultipleObjects(2, both.as_ptr(), 0, INFINITE) };
        if first == WAIT_FAILED {
            return Err(io::Error::last_os_error());
        }
        if first == WAIT_OBJECT_0 {
            return Ok(None);
        }
        match self.end() {
            Ok(length) => Ok(Some(
                self.buffer
                    .iter()
                    .flat_map(|number| number.to_ne_bytes())
                    .take(length)
                    .collect(),
            )),
            // Another word for "too much to tell".
            Err(error) if is(&error, ERROR_NOTIFY_ENUM_DIR) => Ok(Some(Vec::new())),
            Err(error) => Err(error),
        }
    }

    /// Waits until Windows is done with the buffer, and gives how much is in it.
    fn end(&mut self) -> io::Result<usize> {
        let mut length = 0;
        // SAFETY: the state is that of the reading under way.
        let done = unsafe {
            GetOverlappedResult(
                self.folder.as_raw_handle(),
                &raw const *self.state,
                &raw mut length,
                1,
            )
        };
        self.is_under_way = false;
        if done == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(usize::try_from(length).unwrap_or(0))
    }
}

impl Drop for Reading {
    fn drop(&mut self) {
        if !self.is_under_way {
            return;
        }
        // SAFETY: the state is that of the reading under way. When it is over already there is nothing to
        // call off, and that is no harm.
        unsafe { CancelIoEx(self.folder.as_raw_handle(), &raw const *self.state) };
        if let Err(error) = self.end()
            && !is(&error, ERROR_OPERATION_ABORTED)
        {
            tracing::debug!(%error, "the last reading of changes failed");
        }
    }
}

fn is(error: &io::Error, code: u32) -> bool {
    error.raw_os_error() == i32::try_from(code).ok()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

    use std::mem::size_of;

    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
    };

    use super::*;

    #[test]
    fn what_is_being_deleted_is_not_there() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("goes");
        std::fs::create_dir(&path).unwrap();
        assert!(about(&path).is_ok());
        let open = OpenOptions::new()
            .access_mode(DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(&path)
            .unwrap();
        let goes = FILE_DISPOSITION_INFO { DeleteFile: true };
        let size = u32::try_from(size_of::<FILE_DISPOSITION_INFO>()).unwrap();
        // SAFETY: the handle is open, and the structure is as long as is said.
        let done = unsafe {
            SetFileInformationByHandle(
                open.as_raw_handle(),
                FileDispositionInfo,
                ptr::from_ref(&goes).cast(),
                size,
            )
        };
        assert_ne!(done, 0, "{}", io::Error::last_os_error());
        // It goes when the last handle is closed, and nobody can open it before.
        assert_eq!(about(&path).unwrap_err().kind(), io::ErrorKind::NotFound);
        drop(open);
        assert_eq!(about(&path).unwrap_err().kind(), io::ErrorKind::NotFound);
    }
}
