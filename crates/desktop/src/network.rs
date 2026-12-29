//! Whether there is a network, and whether it is metered (ARCHITECTURE §8).
//!
//! It is a hint, never a permission: where nobody can say, the state is [`NetworkState::Unavailable`], and Asya
//! Drive simply tries its transfers.

use crate::Unavailable;

pub use crate::sys::network::*;

/// How far the network reaches.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connectivity {
    /// The service does not know; try.
    Unknown,
    /// No network.
    None,
    /// A network without the internet, or with only a part of it.
    Limited,
    /// Behind a page that wants something first, as in hotels.
    CaptivePortal,
    /// The internet.
    Full,
}

/// Whether the user pays for the network by the amount, or has little of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metered {
    /// The service does not know; treated as [`Metered::No`] by the settings (DESIGN §9.3).
    Unknown,
    /// It is not, for all the service knows.
    No,
    /// It is, or the service guesses so (a phone's hotspot).
    Yes,
}

/// The network at one moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Network {
    /// How far it reaches.
    pub connectivity: Connectivity,
    /// Whether it is metered.
    pub metered: Metered,
}

/// What is known of the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkState {
    /// Not asked yet.
    Starting,
    /// What the service said last.
    Known(Network),
    /// Nobody can say, and why.
    Unavailable(Unavailable),
}
