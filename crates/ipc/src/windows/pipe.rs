//! A named pipe as a socket for zbus, which has none of its own.
//!
//! Its two halves let go of the pipe together, as soon as either finds that the other end is gone: Windows keeps a
//! pipe for as long as anybody holds it, and as long as one is there no new daemon can have the name.

use std::{
    io,
    sync::{Arc, Mutex, PoisonError},
};

use tokio::{
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer},
    sync::Semaphore,
};
use zbus::{
    connection::socket::{ReadHalf, Socket, Split, WriteHalf},
    export::async_trait::async_trait,
};

/// Either end of a pipe.
#[derive(Debug)]
pub(crate) enum Stream {
    Server(NamedPipeServer),
    Client(NamedPipeClient),
}

impl Stream {
    async fn readable(&self) -> io::Result<()> {
        match self {
            Self::Server(pipe) => pipe.readable().await,
            Self::Client(pipe) => pipe.readable().await,
        }
    }

    fn try_read(&self, buffer: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Server(pipe) => pipe.try_read(buffer),
            Self::Client(pipe) => pipe.try_read(buffer),
        }
    }

    async fn writable(&self) -> io::Result<()> {
        match self {
            Self::Server(pipe) => pipe.writable().await,
            Self::Client(pipe) => pipe.writable().await,
        }
    }

    fn try_write(&self, buffer: &[u8]) -> io::Result<usize> {
        match self {
            Self::Server(pipe) => pipe.try_write(buffer),
            Self::Client(pipe) => pipe.try_write(buffer),
        }
    }
}

/// What both halves hold.
#[derive(Debug)]
struct Shared {
    pipe: Mutex<Option<Arc<Stream>>>,
    /// Closed when the pipe is let go of, which wakes a half that waits.
    open: Semaphore,
}

impl Shared {
    fn pipe(&self) -> io::Result<Arc<Stream>> {
        let pipe = self.pipe.lock().unwrap_or_else(PoisonError::into_inner);
        pipe.clone()
            .ok_or_else(|| io::ErrorKind::NotConnected.into())
    }

    fn let_go(&self) {
        let pipe = self
            .pipe
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        self.open.close();
        drop(pipe);
    }

    /// Waits until the pipe was let go of.
    async fn gone(&self) {
        // There are no permits: this ends only when it is closed.
        let _ = self.open.acquire().await;
    }
}

impl Socket for Stream {
    type ReadHalf = Half;
    type WriteHalf = Half;

    fn split(self) -> Split<Half, Half> {
        let shared = Arc::new(Shared {
            pipe: Mutex::new(Some(Arc::new(self))),
            open: Semaphore::new(0),
        });
        Split::new(Half(Arc::clone(&shared)), Half(shared))
    }
}

/// One half: the same for both ways.
#[derive(Debug)]
pub(crate) struct Half(Arc<Shared>);

#[async_trait]
impl ReadHalf for Half {
    async fn recvmsg(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let pipe = self.0.pipe()?;
        let read = loop {
            tokio::select! {
                ready = pipe.readable() => ready?,
                () = self.0.gone() => return Err(io::ErrorKind::NotConnected.into()),
            }
            match pipe.try_read(buffer) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                // How Windows says that the other end was closed.
                Err(error) if error.kind() == io::ErrorKind::BrokenPipe => break Ok(0),
                read => break read,
            }
        };
        if !matches!(read, Ok(1..)) {
            self.0.let_go();
        }
        read
    }
}

#[async_trait]
impl WriteHalf for Half {
    async fn sendmsg(
        &mut self,
        buffer: &[u8],
        // Not here, but `async_trait` counts its lifetime.
        #[cfg(unix)] _files: &[std::os::fd::BorrowedFd<'_>],
    ) -> io::Result<usize> {
        let pipe = self.0.pipe()?;
        loop {
            tokio::select! {
                ready = pipe.writable() => ready?,
                () = self.0.gone() => return Err(io::ErrorKind::NotConnected.into()),
            }
            match pipe.try_write(buffer) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                written => return written,
            }
        }
    }

    async fn close(&mut self) -> io::Result<()> {
        self.0.let_go();
        Ok(())
    }

    // `sendmsg` waits first and then writes at once or not at all, so one that is dropped wrote nothing.
    fn can_resume_writes(&self) -> bool {
        true
    }
}
