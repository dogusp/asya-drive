//! The desktop of Windows and of a Mac, whose parts are asked without anything in between.

use std::path::PathBuf;

use asya_drive_desktop::{
    autostart::Autostart,
    network::NetworkMonitor,
    notifications::Notifications,
    sleep::SleepMonitor,
    tray::{Tray, TrayEvent, TrayState},
    window::Window,
};
use tokio::sync::mpsc;

use super::{Parts, SessionParts};

/// What the core may use of the desktop. Everything is absent by default.
#[derive(Debug, Clone, Default)]
pub struct Desktop {
    /// The user's session, with all that is in it.
    pub session: Option<Session>,
}

/// The user's session.
#[derive(Debug, Clone)]
pub struct Session {
    /// The window's program.
    pub window: PathBuf,
    /// The program that is started at login; `None` when this one is not installed.
    pub daemon: Option<PathBuf>,
    /// Where the user's own agents are, `~/Library/LaunchAgents`.
    #[cfg(target_os = "macos")]
    pub agents: PathBuf,
}

/// Where a tray icon is shown.
pub(in crate::life) struct TrayPlace;

impl TrayPlace {
    #[allow(clippy::unused_self, reason = "Linux has more than one place")]
    pub(in crate::life) fn show(&self, state: TrayState) -> (Tray, mpsc::Receiver<TrayEvent>) {
        Tray::start(state)
    }
}

impl Desktop {
    /// Starts what this desktop has.
    pub(in crate::life) fn parts(&self) -> Parts {
        let Some(session) = self.session.clone() else {
            return Parts::default();
        };
        #[cfg(windows)]
        let autostart = Autostart::new(session.daemon);
        #[cfg(target_os = "macos")]
        let autostart = Autostart::new(session.daemon, session.agents);
        Parts {
            network: Some(NetworkMonitor::start()),
            sleep: Some(SleepMonitor::start()),
            session: Some(SessionParts {
                window: Window::new(session.window),
                autostart,
                tray: TrayPlace,
                notifications: Notifications::start(),
            }),
        }
    }
}
