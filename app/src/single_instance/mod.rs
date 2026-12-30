//! One window for each session of the user (DESIGN §4.1): a start that finds a window open asks it to show itself, and
//! exits.
//!
//! How a start finds the open one is the system's: on Linux the application's name on the session bus (`bus`), on
//! Windows and a Mac a place of the window's own (`direct`). Either way [`claim`] settles it within one deadline
//! ([`ANSWER_TIMEOUT`]), the start makes sure that what it asks is this very program, and it exits only once the open
//! window has taken the request to show itself. [`Deliveries`] is the open window's side of it, the same everywhere.

#[cfg(target_os = "linux")]
mod bus;
mod deliveries;
#[cfg(not(target_os = "linux"))]
mod direct;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use tokio::sync::oneshot;

use crate::launch::LaunchIds;

#[cfg(target_os = "linux")]
use bus as sys;
#[cfg(not(target_os = "linux"))]
use direct as sys;

#[cfg(target_os = "linux")]
pub use bus::{INTERFACE, NotOurWindow, OBJECT_PATH, SECOND_REQUEST, check_owner};
pub use deliveries::{Deliveries, Next, SHOW_BURST, SHOW_SPACING, TOKENLESS_SPACING, WindowSystem};
pub use sys::{Primary, claim};

/// How long the whole claim may take, from connecting to the running window's answer to
/// `Activate` (DESIGN §4.1).
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(5);

/// How long giving the name back may take when the window closes.
pub const RELEASE_TIMEOUT: Duration = Duration::from_secs(1);

/// The least time between two info lines about other starts; those in between are counted in
/// the next line (each is also logged at debug).
pub const LOG_SPACING: Duration = Duration::from_secs(10);

/// What a start does after [`claim`].
#[derive(Debug)]
pub enum Claim {
    /// This start owns the name: it opens the window. Keep the value as long as the window
    /// lives; [`Primary::release`] gives the name up when the window closes.
    Primary(Primary),
    /// The running window answered `Activate`: this start exits with status 0.
    HandedOver,
    /// This start opens its own window without the name, for the reason given (logged by
    /// [`claim`]).
    Alone(Alone),
}

/// Why a start opens its own window without the name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Alone {
    /// The session bus could not be reached, or did not answer in time.
    #[error("the session bus cannot be reached: {0}")]
    NoBus(String),
    /// The window's own place cannot be used (Windows and macOS, which have no bus).
    #[error("the window's place cannot be used: {0}")]
    Unusable(String),
    /// The bus failed the request for the name, or serving the object failed.
    #[error("the session bus refused the application id: {0}")]
    Refused(String),
    /// The name is held by a program that is not this window (see [`check_owner`]); nothing
    /// was sent to it.
    #[error("the application id is held by a program that is not Asya Drive's window: {0}")]
    NotOurs(String),
    /// The name is held by a program that did not answer `Activate` in time.
    #[error("the application id is held by a program that doesn't answer")]
    NoAnswer,
    /// The name is held by a program that answered `Activate` with an error (a window that is
    /// closing answers so).
    #[error("the application id is held by a program that answered with an error: {0}")]
    Failed(String),
}

/// The running window refuses requests: it is closing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the window is closing")]
pub struct Closing;

/// When another start's request is answered: at once, or once the window has taken it to show
/// itself ([`Deliveries::take`]); refused ([`Closing`]) when the window closes before.
#[derive(Debug)]
#[must_use = "the request is answered when the answer is awaited"]
pub struct Answer(Option<oneshot::Receiver<()>>);

impl Answer {
    /// Answered at once.
    pub const fn now() -> Self {
        Self(None)
    }

    /// Waits for the answer.
    ///
    /// # Errors
    ///
    /// [`Closing`] when the window closed before it took the request.
    pub async fn wait(self) -> Result<(), Closing> {
        match self.0 {
            None => Ok(()),
            Some(taken) => taken.await.map_err(|_| Closing),
        }
    }
}

/// The callback that hands another start's launch ids to the window.
type Activated = Arc<dyn Fn(LaunchIds) -> Result<Answer, Closing> + Send + Sync>;

/// Spaces out the info lines (and warnings) about other starts.
#[derive(Debug, Default)]
pub(crate) struct LogSpacing {
    last: Option<Instant>,
    skipped: u64,
}

impl LogSpacing {
    /// Nothing written yet.
    pub(crate) const fn new() -> Self {
        Self {
            last: None,
            skipped: 0,
        }
    }

    /// Whether a line may be written at `now`; `Some(count)` of the requests since the last one,
    /// `None` when this one is only counted.
    pub(crate) fn line(&mut self, now: Instant) -> Option<u64> {
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) < LOG_SPACING)
        {
            self.skipped += 1;
            return None;
        }
        self.last = Some(now);
        Some(std::mem::take(&mut self.skipped))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_says_the_first_request_then_counts() {
        let mut spacing = LogSpacing::new();
        let start = Instant::now();
        assert_eq!(spacing.line(start), Some(0));
        for second in 1..10 {
            assert_eq!(spacing.line(start + Duration::from_secs(second)), None);
        }
        assert_eq!(spacing.line(start + LOG_SPACING), Some(9));
        assert_eq!(spacing.line(start + LOG_SPACING * 2), Some(0));
    }
}
