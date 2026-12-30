//! Opening the sign-in page on Windows: the shell starts the user's program for `https`.

use std::{io, time::Duration};

use super::shell::{self, Unasked};
use crate::{NotOpened, PageAddress, SignInAddress};

/// How long the shell may take, by default: it starts the browser before it answers.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(20);

/// Why the shell could not open a browser.
#[derive(Debug, thiserror::Error)]
#[error("Windows did not open it")]
pub struct NoBrowser(#[source] pub io::Error);

/// Opens sign-in addresses in the user's browser.
#[derive(Debug, Clone, Copy, Default)]
pub struct Browser;

impl Browser {
    /// The user's browser.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Opens `address` in the user's browser.
    ///
    /// # Errors
    ///
    /// [`NotOpened`] when no browser was opened, with the reason.
    pub async fn open(&self, address: &SignInAddress) -> Result<(), NotOpened> {
        self.address(address.as_str().to_owned()).await
    }

    /// Opens another page in the user's browser.
    ///
    /// # Errors
    ///
    /// As [`Browser::open`].
    pub async fn open_page(&self, address: &PageAddress) -> Result<(), NotOpened> {
        self.address(address.as_str().to_owned()).await
    }

    async fn address(&self, address: String) -> Result<(), NotOpened> {
        shell::ask(CALL_TIMEOUT, move || shell::open_address(&address))
            .await
            .map_err(|unasked| match unasked {
                Unasked::TimedOut => NotOpened::TimedOut,
                Unasked::Failed(error) => NotOpened::Failed(NoBrowser(error)),
            })
    }
}
