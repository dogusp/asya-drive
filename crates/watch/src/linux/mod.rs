//! Linux: inotify, one watch for each folder.

mod folders;
mod kernel;
mod mounts;
mod pending;
mod root;
mod worker;

use std::{
    fs::File,
    io,
    os::fd::{AsFd, OwnedFd},
    path::Path,
    sync::{Arc, Mutex, atomic::AtomicBool},
    time::{Duration, Instant},
};

use rustix::{
    event::{EventfdFlags, PollFd, PollFlags, Timespec},
    fs::Statx,
    io::Errno,
};
use tokio::sync::mpsc;

use self::kernel::{Inotify, Kernel, Opener, io_error};
pub(crate) use self::worker::Worker;
use crate::{
    error::{StartError, Stopped},
    options::Options,
    own::{Own, Stamp},
    report::Update,
};

/// After a few events, how long to let more gather: a file written without a pause would
/// otherwise wake the watcher for every write. Far too short for the kernel's queue to fill.
const GATHER: Duration = Duration::from_millis(20);
/// As many events as this at once are a burst: read on without a pause.
const BURST: usize = 500;

/// Wakes the watcher's thread.
#[derive(Debug)]
pub(crate) struct Wake(OwnedFd);

impl Wake {
    pub(crate) fn new() -> io::Result<Self> {
        rustix::event::eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
            .map(Self)
            .map_err(io_error)
    }

    pub(crate) fn ring(&self) {
        // It can fail only when it was rung 2⁶⁴ times and not heard: then it is ringing.
        let _ = rustix::io::write(&self.0, &1_u64.to_ne_bytes());
    }

    pub(crate) fn quiet(&self) {
        let _ = rustix::io::read(&self.0, &mut [0_u8; 8]);
    }

    /// Waits until it rings, which it goes on doing until it is silenced, or for so long. Whether
    /// it rings.
    pub(crate) fn wait(&self, timeout: Option<Duration>) -> bool {
        let mut polled = [PollFd::new(&self.0, PollFlags::IN)];
        wait(&mut polled, timeout).is_ok() && !polled[0].revents().is_empty()
    }
}

/// Makes ready to watch `folder`, which is at the path of the options.
pub(crate) fn worker(
    options: Options,
    folder: &File,
    _wake: &Arc<Wake>,
    own: Arc<Mutex<Own>>,
    stop: Arc<AtomicBool>,
) -> Result<Worker, StartError> {
    let opener: Opener = Box::new(|| Ok(Box::new(Inotify::open()?) as Box<dyn Kernel>));
    Worker::new(options, folder.as_fd(), opener, own, stop)
}

/// The stamp of an open file or folder.
pub(crate) fn stamp(file: &File) -> io::Result<Stamp> {
    Ok(stamp_of(&root::stat(file.as_fd())?))
}

fn stamp_of(stat: &Statx) -> Stamp {
    Stamp {
        file: u128::from(stat.stx_ino),
        born: root::born(stat),
        content: (!root::is_folder(stat)).then_some((
            stat.stx_size,
            stat.stx_mtime.tv_sec,
            stat.stx_mtime.tv_nsec,
        )),
    }
}

/// What is at `path` below the open folder `from`: `None` when nothing is.
pub(crate) fn look(from: impl AsFd, path: &Path) -> io::Result<Option<Stamp>> {
    match root::look(from.as_fd(), path) {
        Ok(stat) => Ok(Some(stamp_of(&stat))),
        Err(Errno::NOENT) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// One turn of the worker, then a wait for something to do.
pub(crate) fn step(
    worker: &mut Worker,
    sender: &mpsc::Sender<Update>,
    wake: &Wake,
) -> Result<(), Stopped> {
    let events = worker.turn(Instant::now())?;
    let room = sender.capacity() > 0;
    if room && let Some(update) = worker.update(Instant::now())? {
        // There is room, and nobody else sends; a receiver that is gone also rang.
        let _ = sender.try_send(update);
        return Ok(());
    }
    let mut timeout = worker
        .deadline(room)
        .map(|at| at.saturating_duration_since(Instant::now()));
    let gather = (1..BURST).contains(&events) && timeout != Some(Duration::ZERO);
    if gather {
        timeout = Some(timeout.map_or(GATHER, |timeout| timeout.min(GATHER)));
    }
    let mounts_changed = {
        let mut polled = vec![PollFd::new(&wake.0, PollFlags::IN)];
        // In every wait, also while events keep coming.
        let mounts = worker.mounts_fd().map(|fd| {
            // The table is always readable; only a change of it counts.
            polled.push(PollFd::from_borrowed_fd(fd, PollFlags::PRI));
            polled.len() - 1
        });
        if !gather && let Some(fd) = worker.events_fd() {
            polled.push(PollFd::from_borrowed_fd(fd, PollFlags::IN));
        }
        wait(&mut polled, timeout)?;
        mounts.is_some_and(|at| !polled[at].revents().is_empty())
    };
    if mounts_changed {
        worker.mounts_changed();
    }
    Ok(())
}

fn wait(polled: &mut [PollFd<'_>], timeout: Option<Duration>) -> io::Result<()> {
    // Rounded up, to never wake a little too early and turn in circles.
    let timeout = timeout.and_then(|timeout| {
        Timespec::try_from(timeout.saturating_add(Duration::from_micros(100))).ok()
    });
    match rustix::event::poll(polled, timeout.as_ref()) {
        Ok(_) | Err(Errno::INTR) => Ok(()),
        Err(error) => Err(io_error(error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_that_leads_nowhere_is_something_all_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let root = File::open(dir.path()).unwrap();
        assert_eq!(look(&root, Path::new("a")).unwrap(), None);
        std::os::unix::fs::symlink("nowhere", dir.path().join("a")).unwrap();
        assert!(look(&root, Path::new("a")).unwrap().is_some());
    }
}
