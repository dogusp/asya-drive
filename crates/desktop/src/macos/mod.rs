//! macOS: `open`, which hands everything to the user's programs and to the Finder.

pub(crate) mod autostart;
pub(crate) mod browser;
pub(crate) mod files;
pub(crate) mod looks;
pub(crate) mod main_thread;
pub(crate) mod network;
pub(crate) mod notifications;
mod opener;
pub(crate) mod sleep;
pub(crate) mod system;
pub(crate) mod trash;
pub(crate) mod tray;
pub(crate) mod window;
