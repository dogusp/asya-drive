//! The watcher's thread and the two handles the engine holds.

use std::{
    fs::File,
    panic::{self, AssertUnwindSafe},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use tokio::sync::mpsc;

use crate::{
    error::{StartError, Stopped},
    options::Options,
    own::{Expected, Own},
    report::Update,
    sys::{self, Wake, Worker},
};

/// What the handles and the thread share.
#[derive(Debug)]
struct Shared {
    wake: Arc<Wake>,
    stop: Arc<AtomicBool>,
    own: Arc<Mutex<Own>>,
}

impl Shared {
    fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        self.wake.ring();
    }

    /// Whether to stop, looked at between two waits. The bell is silenced **before** looking:
    /// the other way round, a stop in between would be silenced unseen, and the thread would
    /// wait for ever. `between` is that moment, for the test.
    fn stopping(&self, between: impl FnOnce()) -> bool {
        self.wake.quiet();
        between();
        self.stop.load(Ordering::Acquire)
    }
}

/// A sync folder being watched, on a thread of its own. Dropping it ends the thread soon after;
/// [`Watcher::stop`] waits for that.
#[derive(Debug)]
pub struct Watcher {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

/// What the watcher says, in order. Dropping it ends the watcher.
#[derive(Debug)]
pub struct Updates {
    receiver: mpsc::Receiver<Update>,
    shared: Arc<Shared>,
}

impl Watcher {
    /// Starts watching. `folder` is the open sync folder, checked by the caller; the watcher
    /// keeps only its identity, and stops when another folder is at the path.
    ///
    /// A limit of the system is no error: the watcher starts and says [`crate::Mode::Timed`].
    ///
    /// # Errors
    ///
    /// When the path does not lead to `folder`, or the system refuses a descriptor or a thread.
    pub fn start(options: Options, folder: &File) -> Result<(Self, Updates), StartError> {
        let shared = Arc::new(Shared {
            wake: Arc::new(Wake::new()?),
            stop: Arc::default(),
            own: Arc::default(),
        });
        let worker = sys::worker(
            options,
            folder,
            &shared.wake,
            Arc::clone(&shared.own),
            Arc::clone(&shared.stop),
        )?;
        // One message: while the engine has not taken it, changes gather in the worker, bounded.
        let (sender, receiver) = mpsc::channel(1);
        let thread = thread::Builder::new().name("watch".into()).spawn({
            let shared = Arc::clone(&shared);
            move || run(worker, &sender, &shared)
        })?;
        Ok((
            Self {
                shared: Arc::clone(&shared),
                thread: Some(thread),
            },
            Updates { receiver, shared },
        ))
    }

    /// Announces what `path` (relative to the sync folder) will be once an operation of ours is
    /// done. Call it **before** the operation, and [`Watcher::withdraw`] when that fails.
    ///
    /// The next report that covers the path spends the announcement, whatever it finds; if the
    /// path is then exactly as announced, it is marked [`crate::Place::own`]. The mark says only
    /// that: not that nobody else touched the path meanwhile, nor that the engine's base is up to
    /// date. **The engine leaves a path alone only when the disk equals its base as it is now**;
    /// the mark is a reason to make that comparison cheaply, never to do without it.
    pub fn announce(&self, path: PathBuf, expected: Expected) {
        self.own().announce(path, expected, Instant::now());
    }

    /// Takes an announcement back: the operation failed or was not done.
    pub fn withdraw(&self, path: &Path) {
        self.own().withdraw(path);
    }

    fn own(&self) -> MutexGuard<'_, Own> {
        self.shared
            .own
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the watcher and waits until its thread is gone and every watch with it.
    ///
    /// **This blocks**: until the turn at hand is done, and until the system freed the watches,
    /// which took 0.7 s for 500,000 folders on Linux. From async code call it with `spawn_blocking`, or
    /// just drop the watcher.
    pub fn stop(mut self) {
        self.shared.stop();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the watcher's thread had panicked");
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

impl Updates {
    /// The next message; `None` once the watcher ended. Safe to cancel.
    pub async fn next(&mut self) -> Option<Update> {
        let update = self.receiver.recv().await;
        self.shared.wake.ring();
        update
    }

    /// The same for a plain thread.
    ///
    /// # Panics
    ///
    /// When called from async code.
    pub fn blocking_next(&mut self) -> Option<Update> {
        let update = self.receiver.blocking_recv();
        self.shared.wake.ring();
        update
    }
}

impl Drop for Updates {
    fn drop(&mut self) {
        self.shared.stop();
    }
}

fn run(worker: Worker, sender: &mpsc::Sender<Update>, shared: &Shared) {
    // The worker, and its watches, are gone when this returns, also after a panic.
    let stopped = match panic::catch_unwind(AssertUnwindSafe(|| work(worker, sender, shared))) {
        Ok(None) => return,
        Ok(Some(stopped)) => stopped,
        Err(_) => Stopped::Internal,
    };
    tracing::info!(reason = %stopped, "watching ended");
    // The last message may have to wait for the engine.
    let mut last = Update::Stopped(stopped);
    while let Err(mpsc::error::TrySendError::Full(back)) = sender.try_send(last) {
        last = back;
        shared.wake.wait(None);
        if shared.stopping(|| {}) {
            return;
        }
    }
}

/// Works until it is told to stop (`None`) or cannot go on.
fn work(mut worker: Worker, sender: &mpsc::Sender<Update>, shared: &Shared) -> Option<Stopped> {
    while !shared.stopping(|| {}) {
        if let Err(stopped) = sys::step(&mut worker, sender, &shared.wake) {
            return Some(stopped);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn shared() -> Shared {
        Shared {
            wake: Arc::new(Wake::new().unwrap()),
            stop: Arc::default(),
            own: Arc::default(),
        }
    }

    #[test]
    fn a_stop_is_heard_whenever_it_comes() {
        // While the thread makes up its mind.
        let during = shared();
        assert!(during.stopping(|| during.stop()));

        // Right after: then the wait that follows ends at once.
        let after = shared();
        assert!(!after.stopping(|| {}));
        after.stop();
        assert!(after.wake.wait(Some(Duration::ZERO)));
        assert!(after.stopping(|| {}));
    }
}
