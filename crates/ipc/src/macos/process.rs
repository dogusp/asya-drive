//! The process at the other end of a socket.
//!
//! macOS names it by a token that no later process gets, unlike its number. Whether its program is signed by us is not
//! asked: without a paid certificate from Apple every program can carry a signature like ours.
#![allow(
    unsafe_code,
    reason = "the system's own calls; the standard library has none for these"
)]

use std::{
    ffi::{OsString, c_int, c_void},
    io,
    os::{
        fd::AsRawFd as _,
        unix::{ffi::OsStringExt as _, net::UnixStream},
    },
    path::{Path, PathBuf},
    process::Stdio,
};

use tokio::process::{Child, Command};

use crate::files::{OwnedFile, Sent};

/// `audit_token_t` of `<mach/message.h>`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Token([u32; 8]);

#[link(name = "bsm")]
unsafe extern "C" {
    /// `<bsm/libbsm.h>`
    fn audit_token_to_euid(token: Token) -> libc::uid_t;
}

unsafe extern "C" {
    /// `<libproc.h>`, from macOS 11 on.
    fn proc_pidpath_audittoken(token: *mut Token, buffer: *mut c_void, size: u32) -> c_int;
}

/// A process.
#[derive(Debug)]
pub(crate) struct Process {
    program: PathBuf,
    ours: bool,
}

impl Process {
    pub(crate) fn at_the_other_end(stream: &UnixStream) -> io::Result<Self> {
        let mut token = Token::default();
        let whole = libc::socklen_t::try_from(size_of::<Token>()).unwrap_or_default();
        let mut length = whole;
        // SAFETY: the socket is open, and `token` has room for `length` bytes.
        let answer = unsafe {
            libc::getsockopt(
                stream.as_raw_fd(),
                libc::SOL_LOCAL,
                libc::LOCAL_PEERTOKEN,
                (&raw mut token).cast(),
                &raw mut length,
            )
        };
        if answer != 0 {
            return Err(io::Error::last_os_error());
        }
        if length != whole {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // SAFETY: the token is one that the system gave.
        let user = unsafe { audit_token_to_euid(token) };
        let mut path = vec![0_u8; libc::PROC_PIDPATHINFO_MAXSIZE.unsigned_abs() as usize];
        let room = u32::try_from(path.len()).unwrap_or_default();
        // SAFETY: `path` has `room` bytes, and the token is only read.
        let written =
            unsafe { proc_pidpath_audittoken(&raw mut token, path.as_mut_ptr().cast(), room) };
        let written = usize::try_from(written).unwrap_or_default();
        if written == 0 {
            return Err(io::Error::last_os_error());
        }
        path.truncate(written);
        Ok(Self {
            program: OsString::from_vec(path).into(),
            ours: user == rustix::process::geteuid().as_raw(),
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

    /// The file it handed over: the socket brought it along.
    #[expect(
        clippy::unused_self,
        clippy::unnecessary_wraps,
        reason = "Windows asks the process for it"
    )]
    pub(crate) fn file(&self, file: Sent) -> io::Result<OwnedFile> {
        Ok(file.into())
    }
}

/// Lets `process` take the focus: macOS asks for nothing here.
pub(crate) fn let_come_forward(_: &Process) {}

/// This program's own file.
pub(crate) fn this_program() -> io::Result<PathBuf> {
    // The app's own folder, also when it was started through a link.
    std::env::current_exe()?.canonicalize()
}

/// Starts `program`, which goes on when this one ends: in a session of its own, so that neither Ctrl+C nor the end of
/// this one's terminal reaches it, in its own folder, and with nothing that is open here.
pub(crate) fn start_on_its_own(program: &Path) -> io::Result<Child> {
    keep_open_files_here();
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(folder) = program.parent() {
        // It must not keep the folder this program happens to be in.
        command.current_dir(folder);
    }
    // SAFETY: it runs in the new process before the program does, where it makes one call of the system, which is
    // allowed there, and takes no memory and no lock.
    unsafe {
        command.pre_exec(|| {
            rustix::process::setsid()?;
            Ok(())
        });
    }
    command.spawn()
}

/// Lets no program that is started from here have what is open here. What Rust opens is so already, but not what this
/// program got from its own caller beyond the three standard ones: a script that waits for the end of such a pipe would
/// wait for the end of the daemon.
fn keep_open_files_here() {
    let open = match std::fs::read_dir("/dev/fd") {
        Ok(open) => open,
        Err(error) => {
            tracing::debug!(%error, "cannot tell what is open; the daemon may get some of it");
            return;
        }
    };
    let numbers = open.filter_map(|entry| entry.ok()?.file_name().to_str()?.parse::<c_int>().ok());
    for number in numbers.filter(|number| *number > libc::STDERR_FILENO) {
        // SAFETY: both only read or set a mark of a number, whether anything is open under it or not. Setting it on
        // something that was opened in this moment does no harm: Rust opens everything with it.
        unsafe {
            let marks = libc::fcntl(number, libc::F_GETFD);
            if marks >= 0 && marks & libc::FD_CLOEXEC == 0 {
                libc::fcntl(number, libc::F_SETFD, marks | libc::FD_CLOEXEC);
            }
        }
    }
}
