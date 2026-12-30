//! Opening the sign-in page on a Mac: `open` starts the user's browser.

use super::opener::{Opener, Unasked};
use crate::{NotOpened, PageAddress, SignInAddress};

/// Why no browser could be opened.
pub use super::opener::NotTaken as NoBrowser;

/// Opens sign-in addresses in the user's browser.
#[derive(Debug, Clone, Default)]
pub struct Browser(Opener);

impl Browser {
    /// The user's browser.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens `address` in the user's browser.
    ///
    /// # Errors
    ///
    /// [`NotOpened`] when no browser was opened, with the reason.
    pub async fn open(&self, address: &SignInAddress) -> Result<(), NotOpened> {
        self.address(address.as_str()).await
    }

    /// Opens another page in the user's browser.
    ///
    /// # Errors
    ///
    /// As [`Browser::open`].
    pub async fn open_page(&self, address: &PageAddress) -> Result<(), NotOpened> {
        self.address(address.as_str()).await
    }

    async fn address(&self, address: &str) -> Result<(), NotOpened> {
        let done = self.0.run(&[address]).await;
        done.map_err(|unasked| match unasked {
            Unasked::TimedOut => NotOpened::TimedOut,
            Unasked::Failed(reason) => NotOpened::Failed(reason),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{super::opener::tests, *};

    #[tokio::test]
    async fn the_address_is_all_that_is_given() {
        let dir = tempfile::tempdir().unwrap();
        let text = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?a=b&c=%20";
        let address = SignInAddress::new(text).unwrap();
        let browser = Browser(tests::fake(dir.path(), ""));
        browser.open(&address).await.unwrap();
        assert_eq!(tests::said(dir.path()), format!("{text}\n"));
        let failed = Browser(tests::fake(dir.path(), "exit 1"))
            .open(&address)
            .await;
        assert!(matches!(failed, Err(NotOpened::Failed(_))), "{failed:?}");
    }
}
