//! The computer going to sleep and waking up (ARCHITECTURE §8).
//!
//! While something is under way that should stop cleanly (a transfer), the daemon keeps a
//! [`SleepHold`]. Only then the sleep is delayed: when the computer goes to sleep, the daemon gets a moment to
//! pause its transfers, then lets go. It never keeps the computer awake.

use std::fmt;

use tokio::sync::watch;

use crate::Availability;
pub use crate::sys::sleep::*;

/// What the computer is doing.
#[derive(Debug)]
pub enum SleepEvent {
    /// It is about to sleep. Pause the transfers, then drop the [`Departure`].
    GoingToSleep(Departure),
    /// It woke up: ask for the changes and scan.
    Woke,
}

/// The moment before the sleep. Dropping it says that the daemon is ready.
#[derive(Debug)]
pub struct Departure {
    _ready: Box<dyn Ready>,
}

/// Whatever tells by being dropped.
trait Ready: fmt::Debug + Send + Sync {}
impl<T: fmt::Debug + Send + Sync> Ready for T {}

impl Departure {
    pub(crate) fn new(ready: impl fmt::Debug + Send + Sync + 'static) -> Self {
        Self {
            _ready: Box::new(ready),
        }
    }
}

/// Something that should stop cleanly before the computer sleeps, until it is dropped.
#[derive(Debug)]
pub struct SleepHold {
    holds: watch::Sender<usize>,
}

impl Drop for SleepHold {
    fn drop(&mut self) {
        self.holds
            .send_modify(|holds| *holds = holds.saturating_sub(1));
    }
}

/// Follows sleep and waking up until it is dropped.
#[derive(Debug)]
pub struct SleepMonitor {
    holds: watch::Sender<usize>,
    availability: watch::Receiver<Availability>,
    _following: Following,
}

impl SleepMonitor {
    pub(crate) fn new(
        holds: watch::Sender<usize>,
        availability: watch::Receiver<Availability>,
        following: Following,
    ) -> Self {
        Self {
            holds,
            availability,
            _following: following,
        }
    }

    /// Asks for a moment before the computer sleeps, for as long as the result lives. One for the
    /// whole of a sync run is enough; there may be several.
    #[must_use]
    pub fn hold(&self) -> SleepHold {
        self.holds.send_modify(|holds| *holds += 1);
        SleepHold {
            holds: self.holds.clone(),
        }
    }

    /// Whether the system tells us of sleep. Without it, changes made during a sleep are found by the
    /// next regular check.
    #[must_use]
    pub fn availability(&self) -> watch::Receiver<Availability> {
        self.availability.clone()
    }
}
