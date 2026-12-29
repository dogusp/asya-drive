//! Asya Drive on the Linux desktop: freedesktop standards and portals only, nothing tied to one
//! desktop (ARCHITECTURE §8). The daemon wires these in; none of them decides what to sync.
//!
//! - [`browser`]: opening the sign-in page in the user's browser (the OpenURI portal, then
//!   `xdg-open` in a transient systemd user service).
//! - [`notifications`]: telling the user what needs them, and what they answered.
//! - [`tray`]: the tray icon and its menu, where the desktop has a tray.
//! - [`network`]: whether there is a network, and whether it is metered.
//! - [`sleep`]: the computer going to sleep and waking up.
//! - [`autostart`]: starting the daemon when the user logs in.
//! - [`files`]: opening a folder in the file manager, or showing a file in it.
//! - [`window`]: bringing Asya Drive's own window to the front, or starting it.
//! - [`trash`]: whether what is in a folder can be moved to a trash.
//! - [`system`]: what a problem report says of the computer.
//!
//! What a desktop lacks is a typed reason ([`Unavailable`]), never a failure of Asya Drive. The
//! services that run in the background need a Tokio runtime, never wait on the bus for longer than
//! their call timeout, and stop when their handle is dropped.

pub mod autostart;
pub mod browser;
mod bus;
pub mod files;
pub mod network;
pub mod notifications;
mod portal;
pub mod sleep;
pub mod system;
mod text;
mod token;
pub mod trash;
pub mod tray;
pub mod window;

use std::path::Path;

pub use browser::{
    AddressRefused, Browser, FallbackFailure, GOOGLE_SIGN_IN_HOST, Launcher, NotOpened, Opened,
    SIGN_IN_HOST, SignInAddress,
};
pub use bus::{Availability, Unavailable};
pub use files::{FileManager, NotShown, ShownBy};
pub use portal::PortalFailure;
pub use text::Sentence;
pub use token::ActivationToken;
pub use trash::{TrashOf, trash_of};

/// The application's id: its desktop file, its icons and its place in the desktop's settings.
pub const APPLICATION_ID: &str = "io.github.dogusp.AsyaDrive";

/// Where the program runs, which decides between the portals and the services behind them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Surroundings {
    /// Installed natively: the services of the specifications.
    Native,
    /// In the Flatpak's sandbox: the portals.
    Flatpak,
}

impl Surroundings {
    /// Looks for the file every Flatpak sandbox has.
    #[must_use]
    pub fn detect() -> Self {
        if Path::new("/.flatpak-info").exists() {
            Self::Flatpak
        } else {
            Self::Native
        }
    }
}
