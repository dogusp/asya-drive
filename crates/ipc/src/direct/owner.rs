//! Whether what answers at the daemon's place is our daemon: the check every client makes before it says a word.
//!
//! The place is one that only the user can use ([`Place`](crate::Place)), and the system names the program at its
//! other end. It has to run as our user, and to be [`DAEMON_PROGRAM`] beside this program.

use std::{io, path::PathBuf, time::Duration};

use zbus::{
    Connection,
    names::{OwnedUniqueName, UniqueName},
};

use super::{DAEMON_PROGRAM, beside_this, bus::Route, is_same_place, sys::process::Process};

/// Set to `1` in the window's or the CLI's environment to accept a daemon without checking its program: one
/// started from another build tree. Only a debug build made with the `dev-unchecked-daemon` feature reads it;
/// every other build ignores it and says so in its log.
pub const DEVELOPMENT_VARIABLE: &str = "ASYA_DRIVE_DEV_UNCHECKED_DAEMON";

/// How long the check and the first words with the daemon may take: far beyond a healthy one.
const CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// How what answers at the daemon's place is checked.
#[derive(Debug, Clone)]
pub struct OwnerCheck {
    how: How,
    timeout: Duration,
}

#[derive(Debug, Clone)]
enum How {
    /// It is this program; `None`: this program does not know where it is itself.
    Program(Option<PathBuf>),
    /// Not at all: a developer's own daemon. Never in a release build.
    #[cfg(all(debug_assertions, feature = "dev-unchecked-daemon"))]
    Unchecked,
}

/// How a [`CheckedOwner`] was accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verification {
    /// It is the daemon's program beside this one, and runs as this user.
    Program,
    /// Not checked: a development build asked to accept any ([`DEVELOPMENT_VARIABLE`]).
    UncheckedForDevelopment,
}

/// A daemon that passed an [`OwnerCheck`], and the connection to it.
#[derive(Debug, Clone)]
pub struct CheckedOwner {
    pub(super) name: OwnedUniqueName,
    pub(super) verification: Verification,
    pub(super) connection: Connection,
}

impl PartialEq for CheckedOwner {
    fn eq(&self, other: &Self) -> bool {
        // No two daemons have the same name.
        self.name == other.name && self.verification == other.verification
    }
}

impl Eq for CheckedOwner {}

impl CheckedOwner {
    /// The daemon's name: a new one for every daemon that starts.
    #[must_use]
    pub fn unique_name(&self) -> &UniqueName<'static> {
        &self.name
    }

    /// How it was accepted.
    #[must_use]
    pub fn verification(&self) -> Verification {
        self.verification
    }

    /// Whether it is the one that `route` leads to, and still there.
    #[must_use]
    pub fn is_on(&self, route: &Route) -> bool {
        route.holds(self)
    }

    /// The connection it is called through.
    pub(crate) fn connection<'a>(&'a self, _: &'a Route) -> &'a Connection {
        &self.connection
    }
}

/// Why what answers is not taken for our daemon. Every variant means the same to the caller, "send it nothing";
/// they differ in what the user is told.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OwnerError {
    /// Nobody answers there.
    #[error("the Asya Drive daemon is not running")]
    NotRunning,
    /// What answers runs as another user.
    #[error("what answers in the daemon's place runs as another user")]
    OtherUser,
    /// What answers is another program.
    #[error("what answers in the daemon's place is another program")]
    OtherProgram {
        /// The program, as the system names it.
        program: PathBuf,
    },
    /// The system did not say what answers.
    #[error("the system does not say what answers in the daemon's place")]
    Unreadable(#[source] io::Error),
    /// The place could not be used.
    #[error("the daemon's place cannot be reached")]
    Unreachable(#[source] io::Error),
    /// It is our program, and the two did not come to an understanding.
    #[error("the daemon did not take the connection")]
    Connection(#[source] zbus::Error),
    /// It did not answer in time.
    #[error("the check of the daemon did not finish in time")]
    TimedOut,
    /// A [`CheckedOwner`] was used with another daemon than the one it is.
    #[error("another daemon runs than the one that was checked")]
    OtherBus,
}

impl OwnerCheck {
    /// The check of every installed program: the daemon is [`DAEMON_PROGRAM`] beside this program.
    #[must_use]
    pub fn installed() -> Self {
        let program = beside_this(DAEMON_PROGRAM).inspect_err(
            |error| tracing::warn!(%error, "this program cannot find out where it is itself"),
        );
        Self::from_program(program.ok())
    }

    fn from_program(program: Option<PathBuf>) -> Self {
        Self {
            how: How::Program(program),
            timeout: CHECK_TIMEOUT,
        }
    }

    /// The check with `program` as the daemon's. For tests.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn trusting(program: PathBuf) -> Self {
        Self::from_program(Some(program))
    }

    /// The same check with another bound on the whole of it. For tests.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// No check of the program at all, for a developer's own daemon; it still has to run as this user. Exists only
    /// in a debug build made with the `dev-unchecked-daemon` feature.
    #[cfg(all(debug_assertions, feature = "dev-unchecked-daemon"))]
    #[must_use]
    pub fn unchecked_for_development() -> Self {
        Self {
            how: How::Unchecked,
            timeout: CHECK_TIMEOUT,
        }
    }

    /// The check this program makes: [`OwnerCheck::installed`], unless this is a debug build made with the
    /// `dev-unchecked-daemon` feature and its environment has [`DEVELOPMENT_VARIABLE`] set to `1`. Read it once,
    /// when the program starts.
    #[must_use]
    pub fn for_this_program() -> Self {
        let asked = std::env::var_os(DEVELOPMENT_VARIABLE).is_some_and(|value| value == "1");
        #[cfg(all(debug_assertions, feature = "dev-unchecked-daemon"))]
        if asked {
            tracing::warn!(
                variable = DEVELOPMENT_VARIABLE,
                "development build: the daemon's program is not checked"
            );
            return Self::unchecked_for_development();
        }
        if asked {
            tracing::warn!(
                variable = DEVELOPMENT_VARIABLE,
                "ignored: only development builds can skip the check of the daemon"
            );
        }
        Self::installed()
    }

    /// Whether this check checks the program.
    #[must_use]
    pub fn is_checked(&self) -> bool {
        matches!(self.how, How::Program(_))
    }

    /// Checks what answers where `route` leads, connecting to it first if need be; bounded in time (five seconds).
    /// `known` is returned again while it is still there.
    ///
    /// # Errors
    ///
    /// An [`OwnerError`] when nobody answers or it is not taken for our daemon.
    pub async fn check(
        &self,
        route: &Route,
        known: Option<&CheckedOwner>,
    ) -> Result<CheckedOwner, OwnerError> {
        if let Some(known) = known.filter(|known| known.is_on(route)) {
            return Ok(known.clone());
        }
        tokio::time::timeout(self.timeout, route.reach(self))
            .await
            .unwrap_or(Err(OwnerError::TimedOut))
    }

    /// The verdict on the program at the other end.
    pub(super) fn judge(&self, process: &Process) -> Result<Verification, OwnerError> {
        if !process.is_ours() {
            return Err(OwnerError::OtherUser);
        }
        match &self.how {
            How::Program(Some(program)) if is_same_place(program, process.program()) => {
                Ok(Verification::Program)
            }
            How::Program(_) => Err(OwnerError::OtherProgram {
                program: process.program().to_owned(),
            }),
            #[cfg(all(debug_assertions, feature = "dev-unchecked-daemon"))]
            How::Unchecked => Ok(Verification::UncheckedForDevelopment),
        }
    }
}
