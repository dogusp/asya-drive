//! What can go wrong in the part of a sign-in that every provider shares.

use std::io;
use std::time::Duration;

/// A failure that is not a provider's own refusal. A provider crate turns each into the variant of
/// its own error that means the same; what a provider answered in words is a
/// [`Refusal`](crate::Refusal) and never in here.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The caller cancelled this attempt ([`CancelHandle::cancel`](crate::CancelHandle::cancel)). From a
    /// [`Session`](crate::Session) it means that nothing was asked or the answer was not waited for: another
    /// session [took over](crate::Session::take_over), or the runtime ended. The sign-in is good then, and
    /// nobody has to be told.
    #[error("the sign-in attempt was cancelled")]
    Aborted,
    /// The sign-in page or device code waited 10 minutes (or the device code's own lifetime)
    /// without an answer.
    #[error("the sign-in took too long")]
    TimedOut,
    /// The provider could not be reached: no network, DNS, TLS or a connection that broke.
    #[error("the provider could not be reached")]
    Offline {
        /// The transport error, without any address.
        #[source]
        source: reqwest::Error,
    },
    /// The provider asked to wait longer than this crate waits by itself, or kept asking after
    /// several attempts.
    #[error("the provider asked to wait before trying again")]
    Throttled {
        /// How long it asked to wait, when it said.
        retry_after: Option<Duration>,
    },
    /// An answer whose status is an error and whose body does not say which.
    #[error("the provider answered with an error (HTTP status {status})")]
    Status {
        /// The HTTP status.
        status: u16,
    },
    /// An answer did not have the documented shape.
    #[error("the provider's answer could not be understood: {reason}")]
    InvalidResponse {
        /// What was wrong, a fixed sentence.
        reason: &'static str,
    },
    /// The sign-in succeeded without a permission Asya Drive needs.
    #[error("the sign-in did not grant every permission Asya Drive needs")]
    PermissionsNotGranted {
        /// The missing scopes.
        missing: Vec<&'static str>,
    },
    /// Something on this computer failed (the loopback listener, the random number generator,
    /// the TLS set-up).
    #[error("{context}")]
    Local {
        /// What failed, a fixed sentence.
        context: &'static str,
        /// The system's error.
        #[source]
        source: io::Error,
    },
}

impl Error {
    pub(crate) fn offline(source: reqwest::Error) -> Self {
        Self::Offline {
            source: source.without_url(),
        }
    }
}
