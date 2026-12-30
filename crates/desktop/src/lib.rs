//! Asya Drive on the user's desktop (ARCHITECTURE §8). On Linux: freedesktop standards and portals only,
//! nothing tied to one desktop. The daemon wires these in; none of them decides what to sync.
//!
//! What a module says and the rules it keeps are the same on every system; how it is done is in `linux`,
//! `windows` and `macos`. The modules that are Linux' alone have no counterpart yet (ROADMAP W3).
//!
//! - [`browser`]: opening the sign-in page in the user's browser.
//! - [`notifications`]: telling the user what needs them, and what they answered.
//! - [`tray`]: the tray icon and its menu, where the desktop has a tray.
//! - [`network`]: whether there is a network, and whether it is metered.
//! - [`sleep`]: the computer going to sleep and waking up.
//! - [`autostart`]: starting the daemon when the user logs in.
//! - [`files`]: opening a folder in the file manager, or showing a file in it.
//! - [`window`]: bringing Asya Drive's own window to the front, or starting it.
//! - [`trash`]: whether what is in a folder can be moved to a trash.
//! - `looks`: contrast, motion and the size of texts as the user set them (not on Linux, where the window asks the
//!   portal).
//! - [`main_thread`]: the program's first thread, which a Mac keeps for what is drawn.
//! - [`system`]: what a problem report says of the computer.
//!
//! What a desktop lacks is a typed reason ([`Unavailable`]), never a failure of Asya Drive. The
//! services that run in the background need a Tokio runtime, never wait on the bus for longer than
//! their call timeout, and stop when their handle is dropped.

pub mod autostart;
mod availability;
#[cfg(any(test, not(target_os = "linux")))]
mod board;
pub mod browser;
#[cfg(target_os = "linux")]
mod bus;
#[cfg(not(target_os = "linux"))]
mod child;
pub mod files;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(not(target_os = "linux"))]
pub mod looks;
#[cfg(target_os = "macos")]
mod macos;
pub mod main_thread;
pub mod network;
pub mod notifications;
#[cfg(target_os = "linux")]
mod portal;
#[cfg(any(test, not(target_os = "linux")))]
mod relay;
pub mod sleep;
pub mod system;
mod task;
mod text;
mod token;
pub mod trash;
pub mod tray;
pub mod window;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as sys;
#[cfg(target_os = "macos")]
use macos as sys;
#[cfg(windows)]
use windows as sys;

use std::path::Path;

pub use availability::{Availability, Unavailable};
#[cfg(not(target_os = "linux"))]
pub use browser::PageAddress;
pub use browser::{
    AddressRefused, Browser, GOOGLE_SIGN_IN_HOST, NoBrowser, NotOpened, SIGN_IN_HOST, SignInAddress,
};
#[cfg(target_os = "linux")]
pub use browser::{FallbackFailure, Launcher, Opened};
#[cfg(target_os = "linux")]
pub use files::ShownBy;
pub use files::{FileManager, NoFileManager, NotShown};
#[cfg(target_os = "linux")]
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
