//! What there is of the desktop, on each system.

use asya_drive_desktop::{
    autostart::Autostart,
    network::NetworkMonitor,
    notifications::{Activated, Notifications},
    sleep::{SleepEvent, SleepMonitor},
    window::Window,
};
use tokio::sync::mpsc;

#[cfg(not(target_os = "linux"))]
mod direct;
#[cfg(target_os = "linux")]
mod linux;

#[cfg(not(target_os = "linux"))]
pub use direct::{Desktop, Session};
#[cfg(target_os = "linux")]
pub use linux::{Desktop, SessionBus};

#[cfg(not(target_os = "linux"))]
pub(super) use direct::TrayPlace;
#[cfg(target_os = "linux")]
pub(super) use linux::TrayPlace;

/// The parts of a desktop that are there, started. What is absent is not used.
#[derive(Default)]
pub(super) struct Parts {
    pub(super) network: Option<NetworkMonitor>,
    pub(super) sleep: Option<(SleepMonitor, mpsc::Receiver<SleepEvent>)>,
    pub(super) session: Option<SessionParts>,
}

/// What a user who is logged in has.
pub(super) struct SessionParts {
    pub(super) window: Window,
    pub(super) autostart: Autostart,
    pub(super) tray: TrayPlace,
    pub(super) notifications: (Notifications, mpsc::Receiver<Activated>),
}
