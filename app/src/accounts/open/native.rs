//! Opening pages and folders on Windows and a Mac: the system knows the user's programs for them.

use asya_drive_desktop::{Browser, FileManager, PageAddress};
use tracing::{info, warn};
use zbus::Connection;

use asya_drive_log::chain;

/// The user's browser.
pub(super) fn browser(_: Connection) -> Browser {
    Browser::new()
}

/// The user's file manager.
pub(super) fn file_manager(_: Connection) -> FileManager {
    FileManager::new()
}

/// Opens a page at an address that was checked; false when no browser could be opened.
pub(super) async fn page(_: &Connection, address: &str) -> bool {
    let Some(address) = PageAddress::new(address) else {
        warn!("a page's address is none");
        return false;
    };
    match Browser::new().open_page(&address).await {
        Ok(()) => true,
        Err(error) => {
            info!(reason = %chain(&error), "a page was not opened");
            false
        }
    }
}
