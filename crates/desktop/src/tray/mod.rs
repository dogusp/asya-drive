//! The tray icon (`docs/DESIGN.md` §11.2) and its menu: what it shows and offers. The menu holds only what
//! loses nothing: open, pause, resume, quit.

pub(crate) mod icon;
pub(crate) mod menu;

use crate::{ActivationToken, Sentence};

pub use crate::sys::tray::*;

/// What the icon shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayIcon {
    /// A cloud.
    Idle,
    /// A cloud with an arrow up.
    Syncing,
    /// A cloud with a pause mark.
    Paused,
    /// A cloud with "!": an account needs the user.
    Attention,
}

impl TrayIcon {
    /// The icon's name in the icon theme; the files are in `crates/desktop/icons`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Idle => "io.github.dogusp.AsyaDrive-tray-idle-symbolic",
            Self::Syncing => "io.github.dogusp.AsyaDrive-tray-syncing-symbolic",
            Self::Paused => "io.github.dogusp.AsyaDrive-tray-paused-symbolic",
            Self::Attention => "io.github.dogusp.AsyaDrive-tray-attention-symbolic",
        }
    }
}

/// An account's folder in the menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayFolder {
    /// The account's key, given back in [`TrayCommand::OpenFolder`].
    pub account: String,
    /// The account's name.
    pub name: String,
}

/// What the tray shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayState {
    /// The icon.
    pub icon: TrayIcon,
    /// The state of all accounts in a few words: "Up to date", "Syncing · 3 files", "Paused",
    /// "Needs attention".
    pub summary: Sentence,
    /// Whether the menu offers to resume rather than to pause.
    pub paused: bool,
    /// The accounts that have a folder, in the sidebar's order. The menu shows the first 20.
    pub folders: Vec<TrayFolder>,
}

/// What the user chose in the tray.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayCommand {
    /// Open the window, or raise it.
    OpenWindow,
    /// Pause every account.
    Pause,
    /// Resume every account.
    Resume,
    /// Open the folder of the account with this key.
    OpenFolder(String),
    /// Quit Asya Drive.
    Quit,
}

/// A choice, with what lets a window take the focus when the desktop gave it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayEvent {
    /// The choice.
    pub command: TrayCommand,
    /// The activation token.
    pub token: Option<ActivationToken>,
}
