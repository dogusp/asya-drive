//! What a problem report says of the computer (DESIGN §9.5): the distribution, the kernel, the desktop.
//!
//! Only what many computers have in common. The names of the computer and of its user, its ids and its
//! environment are never read here, and each value is taken only in the shape it is meant to have: these
//! are files and variables anybody can write into.

use std::path::Path;

use crate::Surroundings;

/// The longest name of a distribution, or version, taken.
const NAME_MAX: usize = 32;

/// Where the distribution describes itself (`os-release(5)`); in a Flatpak that is the runtime, and the
/// computer's own is under `/run/host`.
const OS_RELEASE: [&str; 2] = ["/etc/os-release", "/usr/lib/os-release"];
const HOST_OS_RELEASE: [&str; 1] = ["/run/host/os-release"];

/// The desktops of the desktop entry specification, and those that set a name of their own. A desktop that
/// is not here is reported as "another".
const DESKTOPS: &[&str] = &[
    "Budgie",
    "COSMIC",
    "Cinnamon",
    "DDE",
    "EDE",
    "Enlightenment",
    "GNOME",
    "GNOME-Classic",
    "GNOME-Flashback",
    "Hyprland",
    "KDE",
    "LXDE",
    "LXQt",
    "MATE",
    "Old",
    "Pantheon",
    "Razor",
    "ROX",
    "TDE",
    "UKUI",
    "Unity",
    "X-Cinnamon",
    "XFCE",
    "i3",
    "labwc",
    "niri",
    "river",
    "sway",
    "ubuntu",
    "wlroots",
];

/// The kinds of session logind knows.
const SESSIONS: &[&str] = &["wayland", "x11", "tty", "mir", "web", "unspecified"];

/// What stands for a name that is not one of the known ones.
const ANOTHER: &str = "another";

/// The computer, as far as a report names it. What could not be read is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct System {
    /// The distribution's id: `fedora`, `debian`.
    pub distribution: Option<String>,
    /// Its version: `45`, `13`.
    pub version: Option<String>,
    /// Which variant of it: `kde`, `silverblue`.
    pub variant: Option<String>,
    /// The kernel's version, its numbers alone.
    pub kernel: Option<String>,
    /// The desktops the session names, most specific first.
    pub desktop: Vec<&'static str>,
    /// The kind of session.
    pub session: Option<&'static str>,
}

impl System {
    /// The computer this runs on.
    #[must_use]
    pub fn detect(surroundings: Surroundings) -> Self {
        let places: &[&str] = match surroundings {
            Surroundings::Native => &OS_RELEASE,
            Surroundings::Flatpak => &HOST_OS_RELEASE,
        };
        let os_release = places
            .iter()
            .find_map(|place| std::fs::read_to_string(Path::new(place)).ok());
        let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease");
        let variable = |name| std::env::var(name).unwrap_or_default();
        Self::read(
            &os_release.unwrap_or_default(),
            &kernel.unwrap_or_default(),
            &variable("XDG_CURRENT_DESKTOP"),
            &variable("XDG_SESSION_TYPE"),
        )
    }

    /// From the content of `os-release`, the kernel's release, and the session's variables.
    fn read(os_release: &str, kernel: &str, desktop: &str, session: &str) -> Self {
        let field = |name: &str| {
            let value = os_release
                .lines()
                .find_map(|line| line.trim().strip_prefix(name)?.strip_prefix('='))?;
            let value = value.trim_matches(['"', '\'']);
            let fits = !value.is_empty()
                && value.len() <= NAME_MAX
                && value
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b));
            fits.then(|| value.to_owned())
        };
        Self {
            distribution: field("ID"),
            version: field("VERSION_ID"),
            variant: field("VARIANT_ID"),
            kernel: numbers(kernel),
            desktop: desktop
                .split(':')
                .filter(|name| !name.is_empty())
                .take(4)
                .map(|name| known(DESKTOPS, name))
                .collect(),
            session: (!session.is_empty()).then(|| known(SESSIONS, session)),
        }
    }
}

/// The one of `names` that `name` is.
fn known(names: &[&'static str], name: &str) -> &'static str {
    let found = names.iter().find(|known| known.eq_ignore_ascii_case(name));
    found.copied().unwrap_or(ANOTHER)
}

/// The numbers a kernel's release begins with. The rest may be anything whoever built it chose.
fn numbers(release: &str) -> Option<String> {
    let end = release
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(release.len());
    let numbers = release[..end].trim_end_matches('.');
    (!numbers.is_empty() && numbers.len() <= NAME_MAX).then(|| numbers.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_usual_computer_is_described() {
        let os_release = "NAME=\"Fedora Linux\"\nVERSION_ID=45\nID=fedora\nVARIANT_ID='kde'\n";
        let system = System::read(
            os_release,
            "7.3.11-300.fc45.x86_64\n",
            "ubuntu:GNOME",
            "wayland",
        );
        assert_eq!(system.distribution.as_deref(), Some("fedora"));
        assert_eq!(system.version.as_deref(), Some("45"));
        assert_eq!(system.variant.as_deref(), Some("kde"));
        assert_eq!(system.kernel.as_deref(), Some("7.3.11"));
        assert_eq!(system.desktop, ["ubuntu", "GNOME"]);
        assert_eq!(system.session, Some("wayland"));
    }

    #[test]
    fn what_somebody_wrote_there_is_left_out() {
        let system = System::read(
            "ID=\"Anna's Linux\"\nVERSION_ID=../anna\nVARIANT_ID=Anna",
            "6.1.0-annas-kernel",
            "KDE:AnnasDesktop",
            "anna",
        );
        assert_eq!(
            system,
            System {
                kernel: Some("6.1.0".to_owned()),
                desktop: vec!["KDE", ANOTHER],
                session: Some(ANOTHER),
                ..System::default()
            }
        );
        assert_eq!(System::read("", "", "", ""), System::default());
        assert_eq!(System::read("ID=", "anna", ":", ""), System::default());
    }
}
