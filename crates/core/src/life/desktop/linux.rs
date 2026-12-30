//! The desktop over its two buses.

use std::path::PathBuf;

use asya_drive_desktop::{
    Surroundings,
    autostart::Autostart,
    network::NetworkMonitor,
    notifications::Notifications,
    sleep::SleepMonitor,
    tray::{Tray, TrayBus, TrayEvent, TrayState},
    window::Window,
};
use tokio::sync::mpsc;
use zbus::Connection;

use super::{Parts, SessionParts};

/// What the core may use of the desktop. Everything is absent by default.
#[derive(Debug, Clone, Default)]
pub struct Desktop {
    /// What is reached over the session bus: starting at login, the notifications, the tray and the
    /// window.
    pub session: Option<SessionBus>,
    /// The system bus, for the network and for sleep.
    pub system: Option<Connection>,
}

/// The user's session.
#[derive(Debug, Clone)]
pub struct SessionBus {
    /// Its bus.
    pub connection: Connection,
    /// Where the tray icon connects to, with a connection of its own.
    pub tray: TrayBus,
    /// Whether the daemon runs in the Flatpak.
    pub surroundings: Surroundings,
    /// The window's program.
    pub window: PathBuf,
}

/// Where a tray icon is shown.
pub(in crate::life) struct TrayPlace(TrayBus);

impl TrayPlace {
    pub(in crate::life) fn show(&self, state: TrayState) -> (Tray, mpsc::Receiver<TrayEvent>) {
        Tray::start(self.0.clone(), state)
    }
}

impl Desktop {
    /// Starts what this desktop has.
    pub(in crate::life) fn parts(&self) -> Parts {
        let surroundings = self
            .session
            .as_ref()
            .map_or(Surroundings::Native, |session| session.surroundings);
        let network = match (&self.session, surroundings) {
            (Some(session), Surroundings::Flatpak) => Some(session.connection.clone()),
            _ => self.system.clone(),
        };
        Parts {
            network: network.map(|bus| NetworkMonitor::start(bus, surroundings)),
            sleep: self.system.clone().map(SleepMonitor::start),
            session: self.session.clone().map(|session| {
                let bus = session.connection;
                SessionParts {
                    window: Window::new(bus.clone(), session.window, surroundings),
                    autostart: Autostart::new(bus.clone(), surroundings),
                    tray: TrayPlace(session.tray),
                    notifications: Notifications::start(bus, surroundings),
                }
            }),
        }
    }
}
