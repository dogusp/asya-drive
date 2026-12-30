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
    /// Asya Drive is not installed: the daemon runs from a build folder, or on a Mac from the disk image it came in.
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

/// Whether the program at `program` (as the system calls it, without links) is on a Mac where it stays: not on a disk
/// that may be gone at the next login, as the disk image is that Asya Drive comes in, and not in the passing place from
/// which macOS runs an app that was opened where it was downloaded ("App Translocation").
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn stays_there(program: &std::path::Path) -> bool {
    use std::path::Component;

    let mut names = program
        .components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .peekable();
    // A Mac's names are the same in capitals.
    let is = |name: &std::ffi::OsStr, other: &str| name.eq_ignore_ascii_case(other);
    if names.peek().is_some_and(|name| is(name, "Volumes")) {
        return false;
    }
    !names.any(|name| is(name, "AppTranslocation"))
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

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::stays_there;

    #[test]
    fn a_disk_image_is_no_place_to_stay() {
        for passing in [
            "/Volumes/Asya Drive/Asya Drive.app/Contents/MacOS/asya-drived",
            "/Volumes/Asya Drive 1/Asya Drive.app/Contents/MacOS/asya-drived",
            "/volumes/Asya Drive/Asya Drive.app/Contents/MacOS/asya-drived",
            "/private/var/folders/x1/abc/T/AppTranslocation/0A1B-2C/d/Asya Drive.app/Contents/MacOS/asya-drived",
            "/var/folders/x1/abc/T/AppTranslocation/0A1B-2C/d/Asya Drive.app/Contents/MacOS/asya-drived",
        ] {
            assert!(!stays_there(Path::new(passing)), "{passing}");
        }
        for lasting in [
            "/Applications/Asya Drive.app/Contents/MacOS/asya-drived",
            "/Users/you/Applications/Asya Drive.app/Contents/MacOS/asya-drived",
            // Only the name at the top is that of the disks.
            "/Users/you/Volumes/Asya Drive.app/Contents/MacOS/asya-drived",
            "/VolumesOfMine/asya-drived",
            "/Users/you/AppTranslocation Tools/asya-drived",
        ] {
            assert!(stays_there(Path::new(lasting)), "{lasting}");
        }
    }
}
