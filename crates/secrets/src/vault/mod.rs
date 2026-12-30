//! Windows and macOS: the system's own store. What is to be done is in [`store`]; a [`Vault`] does it, one for each
//! system.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(test, feature = "testing"))]
pub(crate) mod memory;
#[cfg(any(test, windows))]
mod parts;
#[cfg_attr(
    target_os = "linux",
    allow(unreachable_pub, reason = "only its tests are built here")
)]
pub(crate) mod store;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;

use crate::{AccountKey, Availability, Error, ItemLabel, SecretString};

/// What lies behind an error: the system's own number for it.
#[cfg(not(target_os = "linux"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the system's error {0}")]
pub struct Cause(pub(crate) i32);

/// Whether the system may ask the user for the change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ask {
    /// It may, and the call lasts until they have answered.
    Allowed,
    /// It fails with [`Error::PromptNeeded`] instead.
    Never,
}

/// The system's store. Every call blocks, and one is made at a time.
trait Vault: std::fmt::Debug + Send + Sync {
    fn availability(&self) -> Result<Availability, Error>;

    /// Makes it usable, and asks the user where that is needed.
    fn unlock(&self) -> Result<(), Error>;

    /// The text of an account's item. It never asks: what would need that is [`Error::Locked`].
    fn read(&self, account: &AccountKey) -> Result<Option<SecretString>, Error>;

    /// Puts `text` in the place of what was there. When it fails, what was there is still there.
    fn write(
        &self,
        account: &AccountKey,
        label: &ItemLabel,
        text: &SecretString,
        ask: Ask,
    ) -> Result<(), Error>;

    /// Deletes an account's items, and says how many there were.
    fn delete(&self, account: &AccountKey, ask: Ask) -> Result<usize, Error>;
}
