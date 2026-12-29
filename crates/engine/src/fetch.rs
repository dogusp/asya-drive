//! One download, on a thread of its own: from what is written already to a checked file, not yet
//! under its name.

use std::{
    io,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
};

use asya_drive_local::{ContentCheck, Error, LocalFile, ReadyFile, TempFile, Timestamp};
use tokio::{io::AsyncWrite, runtime::Handle, sync::watch};

use crate::{
    drive::{ContentHash, Drive, FetchError, Fetched, PartialDownload, Wanted},
    execute::Off,
};

/// How often one version of a file is started again from nothing before it is reported.
const MAX_RESTARTS: u32 = 3;
/// How much of a partial file is read at a time.
const CHUNK: usize = 128 * 1024;

/// A download to do.
#[derive(Debug)]
pub(crate) struct Fetch {
    pub(crate) temp: TempFile,
    /// The same file for reading, when it holds something already.
    pub(crate) written: Option<LocalFile>,
    pub(crate) wanted: Wanted,
    pub(crate) modified: Option<Timestamp>,
    pub(crate) progress: Arc<AtomicU64>,
    /// How often this version was started again from nothing already, also by earlier runs.
    pub(crate) restarts: u32,
}

/// Why there is no file.
#[derive(Debug)]
pub(crate) enum Trouble {
    Drive(FetchError),
    Disk(Error),
}

/// A download that ended badly.
#[derive(Debug)]
pub(crate) struct Failed {
    pub(crate) trouble: Trouble,
    /// What is written is worth going on with.
    pub(crate) keep: bool,
    /// How often this version was started again by now; `None` when nobody can tell.
    pub(crate) restarts: Option<u32>,
}

/// Compares what is on the disk with what was fetched, until it is called off.
struct SameHash<'a, H> {
    hasher: H,
    expected: String,
    off: &'a watch::Receiver<Off>,
}

impl<H: ContentHash> ContentCheck for SameHash<'_, H> {
    fn update(&mut self, piece: &[u8]) {
        self.hasher.update(piece);
    }

    fn matches(self) -> bool {
        self.hasher.finish() == self.expected
    }

    fn goes_on(&self) -> bool {
        // Nothing is fetched any more: a large file need not wait.
        !self.off.borrow().all
    }
}

/// The temporary file as the drive writes to it. The thread is the download's own, so writing may
/// block it.
struct Writer<'a> {
    temp: &'a TempFile,
    at: u64,
    error: Option<Error>,
}

impl AsyncWrite for Writer<'_> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
        piece: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.temp.write_at(piece, self.at) {
            Ok(()) => {
                self.at += piece.len() as u64;
                Poll::Ready(Ok(piece.len()))
            }
            Err(error) => {
                let told = io::Error::other(error.to_string());
                self.error = Some(error);
                Poll::Ready(Err(told))
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Fetches what is missing, reads the file back and seals it. **This blocks.** It ends soon after
/// `off` says so.
pub(crate) fn run<D: Drive>(
    drive: &D,
    runtime: &Handle,
    fetch: Fetch,
    mut off: watch::Receiver<Off>,
) -> Result<(ReadyFile, Fetched), Failed> {
    let Fetch {
        temp,
        written,
        wanted,
        modified,
        progress,
        mut restarts,
    } = fetch;
    let size = wanted.file.size.unwrap_or(0);
    let mut partial = match written {
        Some(file) => {
            let hasher = read_back(&file, &off, size).map_err(|error| match error {
                Error::Stopped => called_off(restarts),
                error => disk(error, true, restarts),
            })?;
            D::Partial::from_written(hasher)
        }
        None => D::Partial::default(),
    };
    loop {
        let mut writer = Writer {
            temp: &temp,
            at: partial.received(),
            error: None,
        };
        let done = runtime.block_on(drive.fetch(
            &wanted,
            &mut partial,
            &mut writer,
            |received| progress.store(received, Ordering::Relaxed),
            async {
                // An error means that nobody can call it off any more.
                if off.wait_for(|off| off.stops(size)).await.is_err() {
                    std::future::pending::<()>().await;
                }
            },
        ));
        if let Some(error) = writer.error.take() {
            return Err(disk(error, true, restarts));
        }
        let error = match done {
            Ok(done) => {
                let check = SameHash {
                    hasher: D::Hash::default(),
                    expected: done.hash.clone(),
                    off: &off,
                };
                return temp
                    .finish(done.size, check, modified)
                    .map(|ready| (ready, done))
                    .map_err(|error| {
                        // Called off in the middle, it says nothing about the file.
                        if matches!(error, Error::Stopped) {
                            return called_off(restarts);
                        }
                        // The disk does not hold what was written to it: not a file to go on with.
                        let keep = matches!(error, Error::NoSpace);
                        disk(error, keep, restarts)
                    });
            }
            Err(FetchError::StartAgain) if restarts < MAX_RESTARTS => {
                restarts += 1;
                temp.cut(0).map_err(|error| disk(error, false, restarts))?;
                progress.store(0, Ordering::Relaxed);
                partial = D::Partial::default();
                continue;
            }
            Err(error) => error,
        };
        let keep = partial.can_continue()
            && matches!(
                error,
                FetchError::Cancelled | FetchError::Interrupted | FetchError::Drive(_)
            );
        if keep && let Err(error) = temp.sync() {
            tracing::debug!(%error, "a partial download may not outlast a power cut");
        }
        return Err(Failed {
            trouble: Trouble::Drive(error),
            keep,
            restarts: Some(restarts),
        });
    }
}

/// Not [`Error::Stopped`], which would end the engine: a plan also calls its downloads off when, say,
/// the drive cannot be reached any more.
fn called_off(restarts: u32) -> Failed {
    Failed {
        trouble: Trouble::Drive(FetchError::Cancelled),
        keep: true,
        restarts: Some(restarts),
    }
}

fn disk(error: Error, keep: bool, restarts: u32) -> Failed {
    Failed {
        trouble: Trouble::Disk(error),
        keep,
        restarts: Some(restarts),
    }
}

fn read_back<H: ContentHash>(
    file: &LocalFile,
    off: &watch::Receiver<Off>,
    size: u64,
) -> Result<H, Error> {
    let mut hasher = H::default();
    let mut buffer = vec![0; CHUNK];
    let mut at = 0;
    loop {
        if off.borrow().stops(size) {
            return Err(Error::Stopped);
        }
        let read = file.read_at(&mut buffer, at)?;
        if read == 0 {
            return Ok(hasher);
        }
        hasher.update(&buffer[..read]);
        at += read as u64;
    }
}
