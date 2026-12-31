//! What the interface carries about a newer version of Asya Drive, and how this one was installed (DESIGN §21).

use serde::{Deserialize, Serialize};
use zbus::{DeserializeDict, SerializeDict, Type};

/// The page of all releases, for a person to look at.
pub const RELEASES_PAGE: &str = "https://github.com/dogusp/asya-drive/releases";

/// The longest version there is, in bytes (DESIGN §4.5).
pub const VERSION_MAX: usize = 64;

/// The page of the release `version`, made of the project's own address. `None` for a text that has not the
/// shape of a version (DESIGN §4.5: letters, digits, `.`, `+` and `-`, at most [`VERSION_MAX`] of them).
#[must_use]
pub fn release_page(version: &str) -> Option<String> {
    let is_version = (1..=VERSION_MAX).contains(&version.len())
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'+' | b'-'));
    is_version.then(|| format!("{RELEASES_PAGE}/tag/v{version}"))
}

/// How asking for a newer version ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum NewVersionResult {
    /// This is the newest version.
    Newest,
    /// There is a newer one.
    Newer,
    /// This version is newer than the newest one that was released.
    Ahead,
    /// No version has been released yet.
    None,
    /// There is no network, or none that leads to GitHub.
    Offline,
    /// GitHub takes no more questions from this internet address for now.
    Limited,
    /// GitHub did not answer, or not in a way that can be understood.
    Failed,
    /// `CancelNewVersion` ended it.
    Cancelled,
    /// A value this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// What came of asking for a newer version: `CheckNewVersion`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct NewVersion {
    /// How it ended.
    pub result: NewVersionResult,
    /// The newest version that was released, such as `1.2.0`; with `newest`, `newer` and `ahead`.
    pub version: Option<String>,
    /// When that was, in seconds since 1970; absent where GitHub's answer has no usable date.
    pub released_at: Option<i64>,
    /// With `limited`: when to ask again, in seconds since 1970, where GitHub said it.
    pub retry_at: Option<i64>,
    /// With `failed`: plain text for whoever wants to know more. It is untrusted: nothing of GitHub's answer is
    /// in it, but an error of TLS can hold text from the other end, such as the names in a certificate. Show it
    /// as plain text, escaped.
    pub details: Option<String>,
}

impl NewVersion {
    /// One that ended with `result`, and nothing more to say.
    #[must_use]
    pub fn new(result: NewVersionResult) -> Self {
        Self {
            result,
            version: None,
            released_at: None,
            retry_at: None,
            details: None,
        }
    }
}

/// The package this Asya Drive came in, set when it was built: the `InstallKind` property.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum InstallKind {
    /// The Flatpak.
    Flatpak,
    /// An `.rpm` for Fedora.
    RpmDnf,
    /// An `.rpm` for openSUSE.
    RpmZypper,
    /// A `.deb`.
    Deb,
    /// The `AppImage`.
    #[serde(rename = "appimage")]
    AppImage,
    /// The installer for Windows.
    Windows,
    /// The `.dmg`.
    Macos,
    /// None: built from the source code.
    #[default]
    Source,
    /// A value this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

impl InstallKind {
    /// Its name on the interface.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Flatpak => "flatpak",
            Self::RpmDnf => "rpm_dnf",
            Self::RpmZypper => "rpm_zypper",
            Self::Deb => "deb",
            Self::AppImage => "appimage",
            Self::Windows => "windows",
            Self::Macos => "macos",
            Self::Source => "source",
            Self::Unknown => "unknown",
        }
    }

    /// The package with this name; `Unknown` for any other text.
    #[must_use]
    pub fn from_name(name: &str) -> Self {
        [
            Self::Flatpak,
            Self::RpmDnf,
            Self::RpmZypper,
            Self::Deb,
            Self::AppImage,
            Self::Windows,
            Self::Macos,
            Self::Source,
        ]
        .into_iter()
        .find(|kind| kind.name() == name)
        .unwrap_or(Self::Unknown)
    }

    /// The command that installs a newer version over this one (DESIGN §21.2), where there is one.
    #[must_use]
    pub fn update_command(self) -> Option<&'static str> {
        match self {
            Self::Flatpak => Some("flatpak install --user ./io.github.dogusp.AsyaDrive-*.flatpak"),
            Self::RpmDnf => Some("sudo dnf install ./asya-drive*.rpm"),
            Self::RpmZypper => Some("sudo zypper install ./asya-drive*.rpm"),
            Self::Deb => Some("sudo apt install ./asya-drive*.deb"),
            Self::AppImage | Self::Windows | Self::Macos | Self::Source | Self::Unknown => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use zbus::wire::{LE, serialized::Context, to_bytes};

    use super::*;

    fn over_the_bus<T, U>(value: &T) -> U
    where
        T: Serialize + Type,
        U: for<'de> Deserialize<'de> + Type,
    {
        let encoded = to_bytes(Context::new(LE, 0), value).unwrap();
        encoded.deserialize().unwrap().0
    }

    #[test]
    fn an_answer_survives_the_bus() {
        assert_eq!(*NewVersion::SIGNATURE, "a{sv}");
        let bare = NewVersion::new(NewVersionResult::Offline);
        assert_eq!(over_the_bus::<_, NewVersion>(&bare), bare);
        let full = NewVersion {
            result: NewVersionResult::Newer,
            version: Some("1.2.0".to_owned()),
            released_at: Some(1_802_600_000),
            retry_at: Some(1_802_600_060),
            details: Some("said".to_owned()),
        };
        assert_eq!(over_the_bus::<_, NewVersion>(&full), full);
    }

    #[test]
    fn results_have_the_names_of_the_design() {
        for (result, name) in [
            (NewVersionResult::Newest, "newest"),
            (NewVersionResult::Newer, "newer"),
            (NewVersionResult::Ahead, "ahead"),
            (NewVersionResult::None, "none"),
            (NewVersionResult::Offline, "offline"),
            (NewVersionResult::Limited, "limited"),
            (NewVersionResult::Failed, "failed"),
            (NewVersionResult::Cancelled, "cancelled"),
        ] {
            assert_eq!(over_the_bus::<_, String>(&result), name);
            assert_eq!(over_the_bus::<_, NewVersionResult>(&name), result);
        }
        let newer: NewVersionResult = over_the_bus(&"from_a_newer_daemon");
        assert_eq!(newer, NewVersionResult::Unknown);
    }

    #[test]
    fn packages_have_the_names_of_the_design() {
        for name in [
            "flatpak",
            "rpm_dnf",
            "rpm_zypper",
            "deb",
            "appimage",
            "windows",
            "macos",
            "source",
        ] {
            let kind = InstallKind::from_name(name);
            assert_ne!(kind, InstallKind::Unknown, "{name}");
            assert_eq!(kind.name(), name);
            assert_eq!(over_the_bus::<_, String>(&kind), name);
            assert_eq!(over_the_bus::<_, InstallKind>(&name), kind);
        }
        for name in ["", "rpm", "Flatpak", "AppImage", "app_image", "snap"] {
            assert_eq!(InstallKind::from_name(name), InstallKind::Unknown);
        }
        assert_eq!(InstallKind::default(), InstallKind::Source);
    }

    #[test]
    fn a_page_is_made_only_for_what_can_be_a_version() {
        assert_eq!(
            release_page("1.2.0-rc.1").as_deref(),
            Some("https://github.com/dogusp/asya-drive/releases/tag/v1.2.0-rc.1")
        );
        for text in ["", "1/../..", "1.2 ", "1?a", "1#a", "1%2f", "é", "1\n"] {
            assert_eq!(release_page(text), None, "{text:?}");
        }
        assert!(release_page(&"1".repeat(VERSION_MAX)).is_some());
        assert_eq!(release_page(&"1".repeat(VERSION_MAX + 1)), None);
    }

    proptest! {
        #[test]
        fn a_page_is_always_one_of_the_project(version in ".{0,70}") {
            if let Some(page) = release_page(&version) {
                let rest = page.strip_prefix("https://github.com/dogusp/asya-drive/releases/tag/v");
                prop_assert_eq!(rest, Some(version.as_str()));
                prop_assert!(!version.contains(['/', ':', '@', '?', '#', '%', '\\']));
            }
        }
    }
}
