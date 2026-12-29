//! Whether a service of the desktop can be used, and why not.

/// Why a service of the desktop cannot be used. `service` is its name on the bus, or what
/// it is where there is no bus.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Unavailable {
    /// Nothing provides it, or what does lacks this part of it.
    #[error("nothing here provides {service}")]
    Missing {
        /// The service's bus name.
        service: &'static str,
    },
    /// It did not answer in time, or quit while it was asked.
    #[error("{service} did not answer")]
    NotAnswering {
        /// The service's bus name.
        service: &'static str,
    },
    /// It answered with an error.
    #[error("{service} refused the request ({error})")]
    Refused {
        /// The service's bus name.
        service: &'static str,
        /// The D-Bus name of the error, whose free text is left out, or the system's own error.
        error: String,
    },
    /// It answered with something the standard does not allow.
    #[error("{service} gave an answer that makes no sense")]
    BadAnswer {
        /// The service's bus name.
        service: &'static str,
    },
    /// Only on Linux: the connection to the bus is closed.
    #[error("the connection to the bus is closed")]
    BusClosed,
}

/// Whether a service that runs in the background here is of use at the moment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// Not known yet.
    Starting,
    /// It works.
    Available,
    /// It does not, and why. It is used as soon as it appears.
    Unavailable(Unavailable),
}
