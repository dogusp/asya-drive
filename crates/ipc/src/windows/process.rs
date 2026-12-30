//! The process at the other end of a pipe.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::OsString,
    io,
    os::windows::{
        ffi::OsStringExt as _,
        io::{AsHandle as _, AsRawHandle as _, FromRawHandle as _, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr,
};

use asya_drive_portable::windows::{owner_of, user, user_of};
use tokio::{
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer},
    process::{Child, Command},
};
use windows_sys::Win32::{
    Foundation::{DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE},
    Storage::FileSystem::{FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType},
    System::{
        Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
        Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_DUP_HANDLE, PROCESS_NAME_WIN32,
            PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
        },
    },
    UI::WindowsAndMessaging::AllowSetForegroundWindow,
};

use crate::files::{OwnedFile, Sent};

/// The longest path Windows has.
const PATH_MAX: usize = 32_768;

/// A process, held so that its number is given to no other.
#[derive(Debug)]
pub(crate) struct Process {
    handle: OwnedHandle,
    number: u32,
    program: PathBuf,
    ours: bool,
}

impl Process {
    /// The one that made the pipe. The pipe itself has to be the user's too.
    pub(crate) fn that_serves(pipe: &NamedPipeClient) -> io::Result<Self> {
        let mut number = 0;
        // SAFETY: the pipe is open, and `number` takes the answer.
        check(unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &raw mut number) })?;
        let mut process = Self::numbered(number)?;
        process.ours &= owner_of(pipe.as_handle())? == user()?;
        Ok(process)
    }

    /// The one that opened the pipe.
    pub(crate) fn that_calls(pipe: &NamedPipeServer) -> io::Result<Self> {
        let mut number = 0;
        // SAFETY: the pipe is open, and `number` takes the answer.
        check(unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &raw mut number) })?;
        Self::numbered(number)
    }

    fn numbered(number: u32) -> io::Result<Self> {
        let open = |access| {
            // SAFETY: no pointers; what comes back is checked and is then ours to close.
            let process = unsafe { OpenProcess(access, 0, number) };
            if process.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: the handle is open, and nobody else has it.
            Ok(unsafe { OwnedHandle::from_raw_handle(process) })
        };
        // A program that runs as administrator gives no files to one that does not; the rest still works.
        let process = open(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_DUP_HANDLE)
            .or_else(|_| open(PROCESS_QUERY_LIMITED_INFORMATION))?;
        let ours = user_of(process.as_handle())? == user()?;
        let mut path = vec![0; PATH_MAX];
        let mut length = u32::try_from(path.len()).unwrap_or(u32::MAX);
        // SAFETY: the handle is open, and `path` has room for `length` letters.
        check(unsafe {
            QueryFullProcessImageNameW(
                process.as_raw_handle(),
                PROCESS_NAME_WIN32,
                path.as_mut_ptr(),
                &raw mut length,
            )
        })?;
        let path = path.get(..length as usize).unwrap_or_default();
        Ok(Self {
            handle: process,
            number,
            program: OsString::from_wide(path).into(),
            ours,
        })
    }

    /// Whether it runs as our user.
    pub(crate) fn is_ours(&self) -> bool {
        self.ours
    }

    /// The program it runs.
    pub(crate) fn program(&self) -> &Path {
        &self.program
    }

    /// The file it has open under the number `file`.
    pub(crate) fn file(&self, file: Sent) -> io::Result<OwnedFile> {
        // The numbers below zero stand for the process itself and the like, not for anything open.
        let number = i32::try_from(file)
            .and_then(usize::try_from)
            .map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut taken: HANDLE = ptr::null_mut();
        // SAFETY: both processes are open. The number is only looked up in the other one, whatever it is, and
        // `taken` takes the copy.
        check(unsafe {
            DuplicateHandle(
                self.handle.as_raw_handle(),
                ptr::without_provenance_mut(number),
                GetCurrentProcess(),
                &raw mut taken,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            )
        })?;
        // SAFETY: the copy is open, and nobody else has it.
        let taken = unsafe { OwnedHandle::from_raw_handle(taken) };
        // SAFETY: it is open.
        match unsafe { GetFileType(taken.as_raw_handle()) } {
            FILE_TYPE_DISK | FILE_TYPE_PIPE => Ok(taken),
            _ => Err(io::ErrorKind::InvalidInput.into()),
        }
    }
}

/// This program's own file.
pub(crate) fn this_program() -> io::Result<PathBuf> {
    std::env::current_exe()
}

/// Starts a program that goes on when this one ends.
pub(crate) fn start_on_its_own(command: &mut Command) -> io::Result<Child> {
    asya_drive_portable::windows::start_on_its_own(|how| command.creation_flags(how).spawn())
}

/// Lets `process` take the focus, which this program has from the user: Windows lets nobody take it otherwise.
pub(crate) fn let_come_forward(process: &Process) {
    // SAFETY: it takes no pointer.
    if unsafe { AllowSetForegroundWindow(process.number) } == 0 {
        // Its button in the task bar is lit up then.
        tracing::debug!(error = %io::Error::last_os_error(), "the open window may not take the focus");
    }
}

fn check(answer: i32) -> io::Result<()> {
    if answer == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
