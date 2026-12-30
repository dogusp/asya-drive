//! Where the daemon answers: a named pipe that only the user can open.
//!
//! There is one for each user, not for each session: a user can be logged in twice, and what the daemon keeps is the
//! user's. The window has one for each session: one that opens in another session is not where the user is. Who makes
//! the first pipe of a name has it, until the last one is closed.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library and tokio have none for these"
)]

use std::{io, time::Duration};

use asya_drive_portable::windows::{OnlyTheUser, user, wide};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY, ERROR_SEM_TIMEOUT},
    System::{
        Pipes::WaitNamedPipeW, RemoteDesktop::ProcessIdToSessionId, Threading::GetCurrentProcessId,
    },
};
use zbus::connection::Builder;

pub(crate) use super::pipe::Stream;
use super::process::Process;
use crate::direct::For;

/// `winbase.h`, `NMPWAIT_NOWAIT`: do not wait.
const NOT_AT_ALL: u32 = 1;

/// How often a pipe is tried again that is busy.
const AGAIN_AFTER: Duration = Duration::from_millis(20);

/// How long the pipes of a daemon that has just ended may still be there.
const LEFTOVERS_TIMEOUT: Duration = Duration::from_secs(2);

/// Where a daemon or a window answers.
#[derive(Debug, Clone)]
pub struct Place {
    name: String,
}

impl Place {
    /// This user's daemon's.
    ///
    /// # Errors
    ///
    /// When Windows does not say who the user is.
    pub fn of_this_user() -> io::Result<Self> {
        Self::of(For::Daemon)
    }

    /// The one of this user's window in this session.
    ///
    /// # Errors
    ///
    /// When Windows does not say who the user is, or which session this is.
    pub fn of_this_users_window() -> io::Result<Self> {
        Self::of(For::Window)
    }

    fn of(whom: For) -> io::Result<Self> {
        let user = user()?;
        Ok(Self {
            name: match whom {
                For::Daemon => format!(r"\\.\pipe\io.github.dogusp.AsyaDrive.Daemon-{user}"),
                For::Window => {
                    let session = this_session()?;
                    format!(r"\\.\pipe\io.github.dogusp.AsyaDrive.Window-{session}-{user}")
                }
            },
        })
    }

    /// One of a test's own, as unique as the name of `folder`.
    #[cfg(any(
        feature = "test-support",
        all(debug_assertions, feature = "dev-unchecked-daemon")
    ))]
    #[must_use]
    pub fn for_tests(folder: &std::path::Path) -> Self {
        let name = folder.file_name().unwrap_or_default().to_string_lossy();
        Self {
            name: format!(r"\\.\pipe\io.github.dogusp.AsyaDrive.Test-{name}"),
        }
    }

    /// Whether a daemon has it. This does not connect.
    pub(crate) fn is_taken(&self) -> io::Result<bool> {
        let name = wide(self.name.as_ref())?;
        // SAFETY: the name ends with a zero.
        if unsafe { WaitNamedPipeW(name.as_ptr(), NOT_AT_ALL) } != 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        match code(&error) {
            Some(ERROR_FILE_NOT_FOUND) => Ok(false),
            // All of them are in use just now.
            Some(ERROR_SEM_TIMEOUT) => Ok(true),
            _ => Err(error),
        }
    }

    /// Connects to the daemon and asks who it is; `None` when there is none. While all pipes are in use it waits.
    pub(crate) async fn open(&self) -> io::Result<Option<(Stream, io::Result<Process>)>> {
        loop {
            match ClientOptions::new().open(&self.name) {
                Ok(pipe) => {
                    let process = Process::that_serves(&pipe);
                    return Ok(Some((Stream::Client(pipe), process)));
                }
                Err(error) => match code(&error) {
                    Some(ERROR_FILE_NOT_FOUND) => return Ok(None),
                    Some(ERROR_PIPE_BUSY) => tokio::time::sleep(AGAIN_AFTER).await,
                    _ => return Err(error),
                },
            }
        }
    }
}

/// The session this program runs in.
fn this_session() -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: it takes no pointer.
    let this = unsafe { GetCurrentProcessId() };
    // SAFETY: `session` takes the answer.
    if unsafe { ProcessIdToSessionId(this, &raw mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

/// A way for single letters.
pub(crate) trait Letters: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Letters for T {}

/// A pipe for single letters.
#[expect(clippy::unnecessary_wraps, reason = "a Mac's socket can refuse")]
pub(crate) fn letters(stream: Stream) -> io::Result<Box<dyn Letters>> {
    Ok(match stream {
        Stream::Client(pipe) => Box::new(pipe),
        Stream::Server(pipe) => Box::new(pipe),
    })
}

fn code(error: &io::Error) -> Option<u32> {
    error.raw_os_error().map(i32::cast_unsigned)
}

/// A connection over a pipe.
pub(crate) fn connection_over(stream: Stream) -> Builder<'static> {
    Builder::socket(stream)
}

/// The daemon's hold on its place.
#[derive(Debug)]
pub(crate) struct Listener {
    name: String,
    access: OnlyTheUser,
    /// The pipe the next client gets.
    next: Option<NamedPipeServer>,
}

impl Listener {
    /// Takes `place`; `None` when another daemon has it.
    pub(crate) async fn claim(place: &Place) -> io::Result<Option<Self>> {
        let mut listener = Self {
            name: place.name.clone(),
            access: OnlyTheUser::new()?,
            next: None,
        };
        let deadline = Instant::now() + LEFTOVERS_TIMEOUT;
        loop {
            match listener.pipe(true) {
                Ok(pipe) => {
                    listener.next = Some(pipe);
                    return Ok(Some(listener));
                }
                // How Windows says that it is not the first.
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {}
                Err(error) => return Err(error),
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            tokio::time::sleep(AGAIN_AFTER).await;
        }
    }

    fn pipe(&mut self, first: bool) -> io::Result<NamedPipeServer> {
        let mut options = ServerOptions::new();
        options
            .first_pipe_instance(first)
            .reject_remote_clients(true);
        // SAFETY: the pointer is to a `SECURITY_ATTRIBUTES` that is there for longer than the call.
        unsafe { options.create_with_security_attributes_raw(&self.name, self.access.attributes()) }
    }

    /// The next client, and who it is.
    pub(crate) async fn accept(&mut self) -> io::Result<(Stream, io::Result<Process>)> {
        let next = match self.next.take() {
            Some(next) => next,
            None => self.pipe(false)?,
        };
        // Kept here while it waits, or a call that is dropped would lose it.
        let next = self.next.insert(next);
        if let Err(error) = next.connect().await {
            // A client that came and went; the pipe is of no more use.
            self.next = None;
            return Err(error);
        }
        // The one for the client after this first, so that the name is never without a pipe.
        let after = self.pipe(false);
        let Some(pipe) = std::mem::replace(&mut self.next, after.ok()) else {
            return Err(io::ErrorKind::NotConnected.into());
        };
        let process = Process::that_calls(&pipe);
        Ok((Stream::Server(pipe), process))
    }
}
