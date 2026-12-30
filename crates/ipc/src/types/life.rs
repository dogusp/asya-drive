//! What the interface carries about the daemon's life on the desktop: its settings, starting at login,
//! and the page a notification asks the window for (DESIGN §9.7, §11).

use serde::{Deserialize, Serialize};
use zbus::{DeserializeDict, SerializeDict, Type};

use super::Page;

/// The settings that hold for the whole of Asya Drive: `Settings`' answer (DESIGN §9.2, §9.3).
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct Settings {
    /// Whether Asya Drive starts at login.
    pub start_at_login: StartAtLogin,
    /// The tray icon is wanted.
    pub show_tray: bool,
    /// The desktop has a tray that shows the icon now; absent while the icon is turned off, or while it
    /// is not known yet.
    pub tray_available: Option<bool>,
    /// Light or dark, for the window.
    pub appearance: Appearance,
    /// Large files wait while the network is metered.
    pub pause_on_metered: bool,
    /// The network is metered now; absent where nothing can tell, and it then counts as unmetered.
    pub metered: Option<bool>,
}

/// Starting at login: a part of [`Settings`], and `SetStartAtLogin`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct StartAtLogin {
    /// Whether it does. Absent when nobody can say: the desktop was asked, and what the user answered
    /// was never heard, or the settings that said it could not be read.
    pub on: Option<bool>,
    /// What stands in the way, or is still open; absent when it is as it was asked.
    pub answer: Option<LoginAnswer>,
    /// Plain text for **Show details**.
    pub details: Option<String>,
}

/// What the desktop said to starting at login; DESIGN §9.2 has the words of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum LoginAnswer {
    /// It was asked and may be asking the user. The answer comes as a change of `Settings`.
    Asking,
    /// It does not allow it.
    Denied,
    /// It did not answer in time. Should the user still answer, that comes as a change of `Settings`.
    Unanswered,
    /// It cannot be turned off: the desktop does not let Asya Drive run in the background.
    NotTurnedOff,
    /// It is on for every user of this computer.
    OnForEveryone,
    /// The service is masked.
    Masked,
    /// There is no systemd for this user.
    NoSystemd,
    /// The service is not installed: a development build.
    NotInstalled,
    /// The change was accepted and had no effect.
    NoEffect,
    /// Anything else that failed.
    Failed,
    /// An answer this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// Whether the window is light or dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    /// As the desktop is.
    #[default]
    System,
    /// Light.
    Light,
    /// Dark.
    Dark,
    /// A value this version does not know (sent by a newer daemon); refused as an argument.
    #[serde(other)]
    Unknown,
}

/// The page a notification or the tray asked for: `TakeRequestedPage`' answer. All absent when none
/// waits: the window then just comes to the front.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct RequestedPage {
    /// The page.
    pub page: Option<Page>,
    /// The account it is about.
    pub account: Option<String>,
    /// The user pressed **Sign in**: the account's page opens with its sign-in dialog.
    pub sign_in: Option<bool>,
    /// The page [`Page::FilesHere`] is meant. [`page`](Self::page) says [`Page::Account`] then, which is what a window opens
    /// that does not know this key.
    pub files_here: Option<bool>,
}

/// What "Save diagnostics" would save: `PrepareDiagnostics`' answer (DESIGN §9.5).
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct DiagnosticsPreview {
    /// Names it for `SaveDiagnostics`: 32 hexadecimal digits, valid for the connection that asked, until
    /// it leaves the bus or prepares others.
    pub id: String,
    /// The files, in the order they are shown.
    pub files: Vec<DiagnosticsFile>,
}

/// One file of a [`DiagnosticsPreview`].
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct DiagnosticsFile {
    /// Its name in the archive: `log.txt`.
    pub name: String,
    /// Its size in bytes.
    pub size: u64,
    /// All of it, as it is saved.
    pub text: String,
}

#[cfg(test)]
mod tests {
    use zbus::wire::{LE, serialized::Context, to_bytes};

    use super::*;

    fn round_trip<T>(value: &T) -> T
    where
        T: Serialize + for<'de> Deserialize<'de> + Type,
    {
        let encoded = to_bytes(Context::new(LE, 0), value).unwrap();
        encoded.deserialize().unwrap().0
    }

    #[test]
    fn records_survive_the_bus() {
        for signature in [
            Settings::SIGNATURE,
            StartAtLogin::SIGNATURE,
            RequestedPage::SIGNATURE,
            DiagnosticsPreview::SIGNATURE,
            DiagnosticsFile::SIGNATURE,
        ] {
            assert_eq!(*signature, "a{sv}");
        }
        let settings = Settings {
            start_at_login: StartAtLogin {
                on: None,
                answer: Some(LoginAnswer::Unanswered),
                details: Some("said".to_owned()),
            },
            show_tray: true,
            tray_available: Some(false),
            appearance: Appearance::Dark,
            pause_on_metered: false,
            metered: None,
        };
        assert_eq!(round_trip(&settings), settings);
        let page = RequestedPage {
            page: Some(Page::SafetyStop),
            account: Some("0123456789abcdef0123456789abcdef".to_owned()),
            sign_in: Some(true),
            files_here: Some(true),
        };
        assert_eq!(round_trip(&page), page);
        assert_eq!(
            round_trip(&RequestedPage::default()),
            RequestedPage::default()
        );
        let preview = DiagnosticsPreview {
            id: "0123456789abcdef0123456789abcdef".to_owned(),
            files: vec![DiagnosticsFile {
                name: "log.txt".to_owned(),
                size: 2,
                text: "a\n".to_owned(),
            }],
        };
        assert_eq!(round_trip(&preview), preview);
    }

    /// A window that was open over an update knows the page the account has had all along.
    #[test]
    fn an_older_window_reads_a_newer_page_as_the_accounts() {
        #[derive(DeserializeDict, Type)]
        #[zbus(signature = "a{sv}")]
        struct Older {
            page: Option<Page>,
            account: Option<String>,
        }
        let page = RequestedPage {
            page: Some(Page::Account),
            account: Some("0123456789abcdef0123456789abcdef".to_owned()),
            sign_in: None,
            files_here: Some(true),
        };
        let encoded = to_bytes(Context::new(LE, 0), &page).unwrap();
        let older: Older = encoded.deserialize().unwrap().0;
        assert_eq!((older.page, older.account), (page.page, page.account));
        let encoded = to_bytes(Context::new(LE, 0), &Page::FilesHere).unwrap();
        assert_eq!(encoded.deserialize::<&str>().unwrap().0, "files_here");
    }

    #[test]
    fn what_a_newer_daemon_says_reads_as_unknown() {
        let encoded = to_bytes(Context::new(LE, 0), &"from_a_newer_daemon").unwrap();
        let read: LoginAnswer = encoded.deserialize().unwrap().0;
        assert_eq!(read, LoginAnswer::Unknown);
        let read: Appearance = encoded.deserialize().unwrap().0;
        assert_eq!(read, Appearance::Unknown);
    }
}
