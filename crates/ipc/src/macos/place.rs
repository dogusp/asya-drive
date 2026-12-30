//! Where the daemon and the window answer: a socket in a folder that only the user can enter.
//!
//! The folder is in the one macOS keeps for each user (`DARWIN_USER_DIR`): it is on the computer's own disk, wherever
//! the home folder is, and its path is short enough for a socket. A lock on a file beside the socket says who has the
//! place; the system lets go of it when a daemon ends, however it ends.
#![allow(
    unsafe_code,
    reason = "the system's own call; the standard library has none for this"
)]

use std::{
    ffi::OsString,
    fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError},
    io,
    os::unix::{
        ffi::OsStringExt as _,
        fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _},
        net::UnixStream,
    },
    path::PathBuf,
    ptr,
};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::UnixListener,
};
use zbus::connection::Builder;

use super::process::Process;
use crate::direct::For;

/// The way between a client and the daemon.
pub(crate) type Stream = UnixStream;

/// Where a daemon or a window answers.
#[derive(Debug, Clone)]
pub struct Place {
    folder: PathBuf,
    whom: For,
}

impl Place {
    /// This user's daemon's.
    ///
    /// # Errors
    ///
    /// When macOS does not say where the user's folder is.
    pub fn of_this_user() -> io::Result<Self> {
        Self::of(For::Daemon)
    }

    /// The one of this user's window. A user has one session on a Mac.
    ///
    /// # Errors
    ///
    /// When macOS does not say where the user's folder is.
    pub fn of_this_users_window() -> io::Result<Self> {
        Self::of(For::Window)
    }

    fn of(whom: For) -> io::Result<Self> {
        Ok(Self {
            folder: users_folder()?.join("io.github.dogusp.AsyaDrive"),
            whom,
        })
    }

    /// One of a test's own, in `folder`.
    #[cfg(any(
        feature = "test-support",
        all(debug_assertions, feature = "dev-unchecked-daemon")
    ))]
    #[must_use]
    pub fn for_tests(folder: &std::path::Path) -> Self {
        Self {
            folder: folder.join("place"),
            whom: For::Daemon,
        }
    }

    fn socket(&self) -> PathBuf {
        self.folder.join(match self.whom {
            For::Daemon => "daemon.socket",
            For::Window => "window.socket",
        })
    }

    fn lock(&self) -> PathBuf {
        self.folder.join(match self.whom {
            For::Daemon => "daemon.lock",
            For::Window => "window.lock",
        })
    }

    fn connect(&self) -> io::Result<Option<UnixStream>> {
        match UnixStream::connect(self.socket()) {
            Ok(stream) => Ok(Some(stream)),
            // The second: a daemon that ended without taking its socket away.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                ) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// Whether a daemon has it.
    pub(crate) fn is_taken(&self) -> io::Result<bool> {
        Ok(self.connect()?.is_some())
    }

    /// Connects to the daemon and asks who it is; `None` when there is none.
    #[expect(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        reason = "Windows waits here"
    )]
    pub(crate) async fn open(&self) -> io::Result<Option<(Stream, io::Result<Process>)>> {
        Ok(self.connect()?.map(|stream| {
            let process = Process::at_the_other_end(&stream);
            (stream, process)
        }))
    }
}

/// `DARWIN_USER_DIR`.
fn users_folder() -> io::Result<PathBuf> {
    // SAFETY: without room it only says how much it needs.
    let length = unsafe { libc::confstr(libc::_CS_DARWIN_USER_DIR, ptr::null_mut(), 0) };
    let mut path = vec![0_u8; length];
    // SAFETY: `path` has room for `length` bytes.
    let written =
        unsafe { libc::confstr(libc::_CS_DARWIN_USER_DIR, path.as_mut_ptr().cast(), length) };
    if written == 0 || written > length {
        return Err(io::Error::last_os_error());
    }
    // Without the zero at its end.
    path.truncate(written - 1);
    Ok(OsString::from_vec(path).into())
}

/// A connection over a socket.
pub(crate) fn connection_over(stream: Stream) -> Builder<'static> {
    Builder::unix_stream(stream)
}

/// A way for single letters.
pub(crate) trait Letters: AsyncRead + AsyncWrite + Send + Unpin {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin> Letters for T {}

/// A socket for single letters.
pub(crate) fn letters(stream: Stream) -> io::Result<Box<dyn Letters>> {
    stream.set_nonblocking(true)?;
    Ok(Box::new(tokio::net::UnixStream::from_std(stream)?))
}

/// The hold of a daemon or a window on its place.
#[derive(Debug)]
pub(crate) struct Listener {
    clients: UnixListener,
    socket: PathBuf,
    /// Let go of last, after the socket was taken away.
    _lock: File,
}

impl Listener {
    /// Takes `place`; `None` when another daemon has it.
    #[expect(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        reason = "Windows waits here"
    )]
    pub(crate) async fn claim(place: &Place) -> io::Result<Option<Self>> {
        make_private(&place.folder)?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(place.lock())?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let socket = place.socket();
        // Whoever has the lock is the only one who makes it: this one is a daemon's that is gone.
        match fs::remove_file(&socket) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, Permissions::from_mode(0o600))?;
        Ok(Some(Self {
            clients: listener,
            socket,
            _lock: lock,
        }))
    }

    /// The next client, and who it is.
    pub(crate) async fn accept(&mut self) -> io::Result<(Stream, io::Result<Process>)> {
        let (stream, _) = self.clients.accept().await?;
        let stream = stream.into_std()?;
        let process = Process::at_the_other_end(&stream);
        Ok((stream, process))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.socket) {
            tracing::debug!(%error, "the socket could not be taken away");
        }
    }
}

/// Makes `folder` one that only the user can enter, or fails.
fn make_private(folder: &std::path::Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let about = fs::symlink_metadata(folder)?;
    if !about.is_dir() || about.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the folder for the sockets is not a folder of this user's",
        ));
    }
    if about.mode() & 0o077 != 0 {
        fs::set_permissions(folder, Permissions::from_mode(0o700))?;
    }
    Ok(())
}
