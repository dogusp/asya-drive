//! Linux: the user's Secret Service.

mod crypto;
mod error;
pub(crate) mod store;

#[cfg(test)]
pub(crate) use crypto::CryptoError;
pub use error::CryptoFailure;

/// What lies behind an error: D-Bus's own words.
pub type Cause = zbus::Error;
