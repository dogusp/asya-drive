//! Starting the daemon when the user logs in (ARCHITECTURE §8): on or off, and why it is not as asked.

#[cfg(target_os = "linux")]
use crate::PortalFailure;
use crate::Unavailable;

pub use crate::sys::autostart::*;

/// Whether the daemon starts at login.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartAtLogin {
    /// It does.
    On,
    /// It does not.
    Off,
    /// Only in the Flatpak. Nobody can say: the Background portal tells it only with its answer to a request, and there
    /// was none since the daemon started. What [`Autostart::granted`] told last, before that,
    /// holds.
    Untold,
}

/// Why starting at login could not be read or changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AutostartError {
    /// The user or the desktop refused, or switched it off in the system's own settings ("Your desktop didn't allow Asya Drive to start at login",
    /// DESIGN §9.2).
    #[error("the desktop does not allow starting at login")]
    Denied,
    /// The desktop refused to turn it off, so what was before stays: Asya Drive may not run in the
    /// background, and then the portal does not touch its entry.
    #[error("the desktop does not let Asya Drive change starting at login")]
    NotTurnedOff,
    /// The desktop took the request and did not answer in time. The user may still answer, which
    /// [`Autostart::granted`] tells.
    #[error("the desktop did not answer in time")]
    Unanswered,
    /// Asya Drive is not installed: the daemon runs from a build folder.
    #[error("the daemon is not installed")]
    NotInstalled,
    /// Only on Linux: the unit is masked, which only whoever masked it should undo.
    #[error("the daemon's unit is masked")]
    Masked,
    /// Only on Linux: it is turned on for every user of this computer, so it stays on for this one.
    #[error("the daemon's unit is enabled for all users of this computer")]
    OnForEveryone,
    /// The change was accepted and had no effect.
    #[error("the change had no effect")]
    NoEffect,
    /// Only on Linux: the user's systemd manager cannot be used; a system without systemd has none.
    #[error("the systemd user manager cannot be used")]
    Systemd(#[source] Unavailable),
    /// The Background portal cannot be used.
    #[cfg(target_os = "linux")]
    #[error("the Background portal cannot be used")]
    Portal(#[source] PortalFailure),
    /// The system's list of what starts at login cannot be read or changed.
    #[error("the list of what starts at login cannot be used")]
    System(#[source] std::io::Error),
}

/// Does `work` where waiting for the disk or the system stops nothing else.
#[cfg(not(target_os = "linux"))]
pub(crate) async fn elsewhere<T: Send + 'static>(
    autostart: &Autostart,
    work: impl FnOnce(&Autostart) -> Result<T, AutostartError> + Send + 'static,
) -> Result<T, AutostartError> {
    let autostart = autostart.clone();
    tokio::task::spawn_blocking(move || work(&autostart))
        .await
        .unwrap_or_else(|error| Err(AutostartError::System(std::io::Error::other(error))))
}
