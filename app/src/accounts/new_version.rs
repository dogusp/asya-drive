//! The texts of the card about a newer version (DESIGN §21.2), what is read out of the background service's
//! answer, and the address of a version's page.
//!
//! What comes from GitHub is untrusted: a version is used only after it passed DESIGN §4.5's shape rule, the
//! page is always one of the project's own, and the details of a failure are cut and escaped.

use asya_drive_ipc::types::{
    InstallKind, NewVersion, NewVersionResult, RELEASES_PAGE, release_page,
};

use super::{
    format::{Clock, ago, full_date, months_since, when_wait_ends},
    view::{Action, Button, NewVersionView, Tone},
};
use crate::text::details_from_outside;

/// From this many months on the card says how old the version is.
const OLD: i64 = 3;

/// What stays true without a check.
const NEVER_BY_ITSELF: &str = "Asya Drive never looks for a newer version by itself.";

/// The page of a version, or of all of them: only addresses that `asya-drive-ipc` gives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAddress(String);

impl ReleaseAddress {
    /// The list of all versions.
    #[must_use]
    pub fn all() -> Self {
        Self(RELEASES_PAGE.to_owned())
    }

    /// The page of `version`; `None` when that has not the shape of one.
    #[must_use]
    pub fn of(version: &str) -> Option<Self> {
        release_page(version).map(Self)
    }

    /// The address as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    version: String,
    released_at: Option<i64>,
    /// Its page.
    pub page: ReleaseAddress,
}

/// How a check ended without a newer version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Told {
    /// This version, the newest one, as it was at this time.
    Newest(String, i64),
    /// This one is newer than that.
    Ahead(String),
    /// Nothing has been released.
    Nothing,
    /// There is no network.
    Offline,
    /// GitHub wants a pause, until this time where it said it.
    Limited(Option<i64>),
    /// It did not work; the details as they are shown, or nothing.
    Failed(String),
}

impl Told {
    /// It did not work, for what `details` says, a text from outside.
    #[must_use]
    pub fn failed(details: Option<&str>) -> Self {
        Self::Failed(details.map_or_else(String::new, |details| {
            details_from_outside(&format!("Asya Drive error: new_version\n{details}"))
        }))
    }

    /// Whether its words change as time passes.
    #[must_use]
    pub const fn tells_time(&self) -> bool {
        matches!(self, Self::Newest(..) | Self::Limited(Some(_)))
    }
}

/// What an answer of the background service says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// There is a newer version.
    Newer(Release),
    /// There is none, or nobody knows.
    Told(Told),
    /// Somebody ended the check.
    Cancelled,
}

impl Answer {
    /// Reads `answer`, which came at `now`. One that names a version that is none, or ended in a way this window doesn't know, is
    /// one that did not work.
    #[must_use]
    pub fn read(answer: NewVersion, now: i64) -> Self {
        let details = answer.details.as_deref();
        let version = answer
            .version
            .and_then(|version| Some((ReleaseAddress::of(&version)?, version)));
        match (answer.result, version) {
            (NewVersionResult::Newer, Some((page, version))) => Self::Newer(Release {
                version,
                released_at: answer.released_at,
                page,
            }),
            (NewVersionResult::Newest, Some((_, version))) => {
                Self::Told(Told::Newest(version, now))
            }
            (NewVersionResult::Ahead, Some((_, version))) => Self::Told(Told::Ahead(version)),
            (NewVersionResult::None, _) => Self::Told(Told::Nothing),
            (NewVersionResult::Offline, _) => Self::Told(Told::Offline),
            (NewVersionResult::Limited, _) => Self::Told(Told::Limited(answer.retry_at)),
            (NewVersionResult::Cancelled, _) => Self::Cancelled,
            (
                NewVersionResult::Newer
                | NewVersionResult::Newest
                | NewVersionResult::Ahead
                | NewVersionResult::Failed
                | NewVersionResult::Unknown,
                _,
            ) => Self::Told(Told::failed(details)),
        }
    }
}

/// What the card is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shown<'a> {
    /// The background service has not said yet what this version is.
    Unread,
    /// The background service is of another version, which can't check.
    Older,
    /// Nobody asked yet: this version, from this package, released then if it was.
    Resting(InstallKind, Option<i64>),
    /// GitHub is being asked.
    Asking,
    /// A check ended.
    Told(&'a Told),
    /// There is a newer version than this one, which came in this package.
    Newer(&'a Release, InstallKind),
}

/// The line under the version: how Asya Drive was installed. Empty for a package this window doesn't know.
#[must_use]
pub const fn installed(kind: InstallKind) -> &'static str {
    match kind {
        InstallKind::Flatpak => "Installed as a Flatpak",
        InstallKind::RpmDnf | InstallKind::RpmZypper => "Installed from an .rpm package",
        InstallKind::Deb => "Installed from a .deb package",
        InstallKind::AppImage => "Started from the .AppImage",
        InstallKind::Windows => "Installed with the Windows installer",
        InstallKind::Macos => "Installed from the .dmg",
        InstallKind::Source => "A development build",
        InstallKind::Unknown => "",
    }
}

/// How a newer version is put over the one from this package, and what stays.
const fn how_to_update(kind: InstallKind) -> &'static str {
    match kind {
        InstallKind::Flatpak => {
            "Download the .flatpak there into a folder of its own, and install it with this command in that \
             folder. Your accounts and files stay as they are."
        }
        InstallKind::RpmDnf | InstallKind::RpmZypper => {
            "Download the .rpm files for your system there into a folder of their own, and install \
             them together with this command in that folder. Your accounts and files stay as they \
             are."
        }
        InstallKind::Deb => {
            "Download the .deb files for your system there into a folder of their own, and install \
             them together with this command in that folder. Your accounts and files stay as they \
             are."
        }
        InstallKind::AppImage => {
            "Quit Asya Drive in Settings, General, then put the new .AppImage in the place of the old one and open \
             it. Your accounts and files stay as they are."
        }
        InstallKind::Windows => {
            "Download the .exe there and open it. Your accounts and files stay as they are. Windows \
             may warn you first; the guide says why."
        }
        InstallKind::Macos => {
            "Download the .dmg there and drag Asya Drive to Applications. macOS may ask again \
             whether you trust it, and whether it may use your saved sign-in. Your accounts and \
             files stay as they are."
        }
        InstallKind::Source | InstallKind::Unknown => {
            "Its page says what is new and how to install it."
        }
    }
}

/// The card, but for what is counted there.
#[must_use]
pub fn view(shown: Shown<'_>, clock: &dyn Clock) -> NewVersionView {
    let mut view = match shown {
        Shown::Unread => return NewVersionView::default(),
        Shown::Older => NewVersionView {
            title: "The background service can't check".to_owned(),
            line: "It is another version than this window. Log out and back in, then check again."
                .to_owned(),
            open: open_page(),
            ..NewVersionView::default()
        },
        Shown::Resting(kind, released_at) => resting(kind, released_at, clock),
        Shown::Asking => NewVersionView {
            title: "Asking GitHub…".to_owned(),
            line: "It learns your internet address, and nothing about you or your files."
                .to_owned(),
            check: Button::new("Cancel", Action::CancelVersion),
            ..NewVersionView::default()
        },
        Shown::Told(told) => ended(told, clock),
        Shown::Newer(release, kind) => {
            let version = &release.version;
            NewVersionView {
                newer: true,
                icon: "arrow-up",
                tone: Tone::Accent,
                title: release.released_at.map_or_else(
                    || format!("Asya Drive {version} is out"),
                    |at| {
                        let date = full_date(at, clock);
                        format!("Asya Drive {version} is out, released on {date}")
                    },
                ),
                line: how_to_update(kind).to_owned(),
                command: kind.update_command().unwrap_or_default(),
                open: Button::new("Open its page", Action::OpenVersion),
                check: again(),
                ..NewVersionView::default()
            }
        }
    };
    view.shown = true;
    // The first one ends with its own sign, "Asking GitHub…".
    let end = if view.title.ends_with('…') { "" } else { "." };
    view.spoken = format!("{}{end} {}", view.title, view.line);
    view
}

fn open_page() -> Button {
    Button::new("Open the page", Action::OpenVersion)
}

fn again() -> Button {
    Button::new("Check again", Action::CheckVersion)
}

/// Before a check.
fn resting(kind: InstallKind, released_at: Option<i64>, clock: &dyn Clock) -> NewVersionView {
    let view = NewVersionView {
        line: NEVER_BY_ITSELF.to_owned(),
        check: Button::new("Check for a new version", Action::CheckVersion),
        ..NewVersionView::default()
    };
    if kind == InstallKind::Source {
        return NewVersionView {
            title: "A development build".to_owned(),
            ..view
        };
    }
    // A package that somebody made without the day: no day is said, and no age.
    let Some(released_at) = released_at else {
        return NewVersionView {
            title: format!("Asya Drive {}", crate::VERSION),
            ..view
        };
    };
    let months = months_since(released_at, clock);
    if months < OLD {
        return NewVersionView {
            title: format!("Released on {}", full_date(released_at, clock)),
            ..view
        };
    }
    NewVersionView {
        icon: "triangle-exclamation-point",
        tone: Tone::Warning,
        title: format!("This version is {months} months old"),
        line: "A newer one may repair faults that matter for security.".to_owned(),
        urgent: true,
        ..view
    }
}

/// After one that found nothing newer.
fn ended(told: &Told, clock: &dyn Clock) -> NewVersionView {
    let view = NewVersionView {
        check: again(),
        ..NewVersionView::default()
    };
    match told {
        Told::Newest(version, checked_at) => NewVersionView {
            icon: "check",
            tone: Tone::Success,
            title: format!("{version} is the newest version"),
            line: format!("Checked {}.", ago(*checked_at, clock)),
            ..view
        },
        Told::Ahead(newest) => NewVersionView {
            title: format!("This version is newer than the newest one, {newest}"),
            line: "It was built from the source code.".to_owned(),
            ..view
        },
        Told::Nothing => NewVersionView {
            title: "No version has been released yet".to_owned(),
            line: "This one was built from the source code.".to_owned(),
            ..view
        },
        Told::Offline => NewVersionView {
            title: "You're offline".to_owned(),
            line: "Connect to the internet, then check again.".to_owned(),
            ..view
        },
        Told::Limited(retry_at) => {
            let when = retry_at.map_or_else(
                || "in an hour".to_owned(),
                |retry_at| when_wait_ends(retry_at, clock),
            );
            NewVersionView {
                title: "GitHub asks you to wait".to_owned(),
                line: format!(
                    "Too many questions came from your internet address. Try again {when}, or look \
                     at the page yourself."
                ),
                open: open_page(),
                ..view
            }
        }
        Told::Failed(details) => NewVersionView {
            title: "GitHub didn't answer".to_owned(),
            line: "Try again in a moment, or look at the page yourself.".to_owned(),
            open: open_page(),
            details: details.clone(),
            ..view
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accounts::format::tests::{NOW, clock};

    const DAY: i64 = 86_400;

    const KINDS: [InstallKind; 9] = [
        InstallKind::Flatpak,
        InstallKind::RpmDnf,
        InstallKind::RpmZypper,
        InstallKind::Deb,
        InstallKind::AppImage,
        InstallKind::Windows,
        InstallKind::Macos,
        InstallKind::Source,
        InstallKind::Unknown,
    ];

    fn answer(result: NewVersionResult, version: Option<&str>) -> NewVersion {
        NewVersion {
            version: version.map(ToOwned::to_owned),
            ..NewVersion::new(result)
        }
    }

    fn told(result: NewVersionResult, version: Option<&str>) -> NewVersionView {
        match Answer::read(answer(result, version), NOW) {
            Answer::Told(told) => view(Shown::Told(&told), &clock()),
            other => panic!("{result:?} is {other:?}"),
        }
    }

    fn release(released_at: Option<i64>) -> Release {
        let answer = NewVersion {
            released_at,
            ..answer(NewVersionResult::Newer, Some("1.2.0"))
        };
        match Answer::read(answer, NOW) {
            Answer::Newer(release) => release,
            other => panic!("{other:?}"),
        }
    }

    /// The title, the line, and the words on both buttons.
    fn texts(view: &NewVersionView) -> [&str; 4] {
        [&view.title, &view.line, &view.open.text, &view.check.text]
    }

    #[test]
    fn before_a_check_the_card_says_when_it_was_released() {
        let card = view(
            Shown::Resting(InstallKind::Flatpak, Some(NOW - 19 * DAY)),
            &clock(),
        );
        assert_eq!(
            texts(&card),
            [
                "Released on 3 December 2026",
                NEVER_BY_ITSELF,
                "",
                "Check for a new version"
            ]
        );
        assert!(card.shown && !card.urgent && !card.newer);
        assert_eq!(card.icon, "");
        assert_eq!(
            card.spoken,
            "Released on 3 December 2026. Asya Drive never looks for a newer version by itself."
        );
        assert_eq!(card.check.action, Some(Action::CheckVersion));
    }

    #[test]
    fn a_build_that_was_not_released_says_so() {
        for (kind, released_at) in [
            (InstallKind::Source, None),
            (InstallKind::Source, Some(NOW - 400 * DAY)),
        ] {
            let card = view(Shown::Resting(kind, released_at), &clock());
            assert_eq!(
                texts(&card),
                [
                    "A development build",
                    NEVER_BY_ITSELF,
                    "",
                    "Check for a new version"
                ]
            );
            assert!(!card.urgent);
        }
    }

    /// Its caption names the package, so it is no development build, whoever made it.
    #[test]
    fn a_package_without_a_date_says_only_its_version() {
        for kind in KINDS {
            if kind == InstallKind::Source {
                continue;
            }
            let card = view(Shown::Resting(kind, None), &clock());
            let title = format!("Asya Drive {}", crate::VERSION);
            assert_eq!(
                texts(&card),
                [
                    title.as_str(),
                    NEVER_BY_ITSELF,
                    "",
                    "Check for a new version"
                ],
                "{kind:?}"
            );
            assert!(!card.urgent);
        }
    }

    #[test]
    fn after_three_months_it_says_how_old_it_is() {
        // NOW is 22 December; 22 and 23 September lie on both sides.
        let of = |days| {
            view(
                Shown::Resting(InstallKind::RpmDnf, Some(NOW - days * DAY)),
                &clock(),
            )
        };
        assert_eq!(of(90).title, "Released on 23 September 2026");
        let card = of(91);
        assert_eq!(
            texts(&card),
            [
                "This version is 3 months old",
                "A newer one may repair faults that matter for security.",
                "",
                "Check for a new version"
            ]
        );
        assert!(card.urgent);
        assert_eq!(
            (card.icon, card.tone),
            ("triangle-exclamation-point", Tone::Warning)
        );
        assert_eq!(of(365).title, "This version is 12 months old");
        assert_eq!(
            of(-400).title,
            "Released on 26 January 2028",
            "the clock was set back"
        );
    }

    #[test]
    fn while_it_asks_it_says_what_github_learns() {
        let card = view(Shown::Asking, &clock());
        assert_eq!(
            texts(&card),
            [
                "Asking GitHub…",
                "It learns your internet address, and nothing about you or your files.",
                "",
                "Cancel"
            ]
        );
        assert_eq!(card.check.action, Some(Action::CancelVersion));
        assert!(!card.check.busy, "there is no spinner");
        assert!(card.spoken.starts_with("Asking GitHub… It learns"));
    }

    #[test]
    fn every_end_has_its_words() {
        let newest = told(NewVersionResult::Newest, Some("1.0.0"));
        assert_eq!(
            texts(&newest),
            [
                "1.0.0 is the newest version",
                "Checked just now.",
                "",
                "Check again"
            ]
        );
        assert_eq!((newest.icon, newest.tone), ("check", Tone::Success));
        assert_eq!(
            texts(&told(NewVersionResult::Ahead, Some("1.0.0"))),
            [
                "This version is newer than the newest one, 1.0.0",
                "It was built from the source code.",
                "",
                "Check again"
            ]
        );
        assert_eq!(
            texts(&told(NewVersionResult::None, None)),
            [
                "No version has been released yet",
                "This one was built from the source code.",
                "",
                "Check again"
            ]
        );
        assert_eq!(
            texts(&told(NewVersionResult::Offline, None)),
            [
                "You're offline",
                "Connect to the internet, then check again.",
                "",
                "Check again"
            ]
        );
        assert_eq!(
            Answer::read(answer(NewVersionResult::Cancelled, None), NOW),
            Answer::Cancelled
        );
    }

    /// The card can stay open for hours.
    #[test]
    fn what_was_checked_gets_older() {
        let line = |ago| {
            let told = Told::Newest("1.0.0".to_owned(), NOW - ago);
            view(Shown::Told(&told), &clock()).line
        };
        assert_eq!(line(0), "Checked just now.");
        assert_eq!(line(120), "Checked 2 minutes ago.");
        assert_eq!(line(DAY), "Checked yesterday at 10:24.");
        assert!(Told::Newest(String::new(), NOW).tells_time());
        assert!(Told::Limited(Some(NOW)).tells_time());
        for told in [Told::Limited(None), Told::Offline, Told::Nothing] {
            assert!(!told.tells_time(), "{told:?}");
        }
    }

    #[test]
    fn an_answer_nobody_understands_is_none() {
        let failed = [
            "GitHub didn't answer",
            "Try again in a moment, or look at the page yourself.",
            "Open the page",
            "Check again",
        ];
        for (result, version) in [
            (NewVersionResult::Failed, None),
            (NewVersionResult::Unknown, None),
            (NewVersionResult::Unknown, Some("1.2.0")),
            // No version where there has to be one.
            (NewVersionResult::Newer, None),
            (NewVersionResult::Newest, None),
            (NewVersionResult::Ahead, None),
            // What has not the shape of one.
            (NewVersionResult::Newer, Some("1/../../evil")),
            (NewVersionResult::Newest, Some("<b>1</b>")),
            (NewVersionResult::Ahead, Some("")),
        ] {
            assert_eq!(
                texts(&told(result, version)),
                failed,
                "{result:?} {version:?}"
            );
        }
    }

    /// A TLS error can carry the names in a certificate somebody else made.
    #[test]
    fn the_details_of_a_failure_are_escaped_and_cut() {
        let of = |details: &str| {
            let answer = NewVersion {
                details: Some(details.to_owned()),
                ..NewVersion::new(NewVersionResult::Failed)
            };
            match Answer::read(answer, NOW) {
                Answer::Told(told) => view(Shown::Told(&told), &clock()).details,
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(
            of("not valid for name \u{202E}<b>evil</b>\u{7}"),
            "Asya Drive error: new_version\nnot valid for name \\u{202E}<b>evil</b>\\u{0007}"
        );
        let long = of(&"x".repeat(1_000_000));
        assert!(
            long.ends_with('…') && long.len() < 100_000,
            "{}",
            long.len()
        );
        assert_eq!(told(NewVersionResult::Failed, None).details, "");
        assert_eq!(told(NewVersionResult::Offline, None).details, "");
    }

    #[test]
    fn github_says_when_to_ask_again() {
        let line = |retry_at| view(Shown::Told(&Told::Limited(retry_at)), &clock()).line;
        assert_eq!(
            line(Some(NOW + 3600)),
            "Too many questions came from your internet address. Try again at 11:25, or look at the \
             page yourself."
        );
        assert!(line(Some(NOW + 20 * 3600)).contains("Try again tomorrow at 06:25, or"));
        assert!(line(None).contains("Try again in an hour, or"));
        let card = view(Shown::Told(&Told::Limited(None)), &clock());
        assert_eq!(card.title, "GitHub asks you to wait");
        assert_eq!(
            [&card.open.text, &card.check.text],
            ["Open the page", "Check again"]
        );
    }

    #[test]
    fn a_service_of_another_version_only_leads_to_the_page() {
        let card = view(Shown::Older, &clock());
        assert_eq!(
            texts(&card),
            [
                "The background service can't check",
                "It is another version than this window. Log out and back in, then check again.",
                "Open the page",
                ""
            ]
        );
        assert_eq!(view(Shown::Unread, &clock()), NewVersionView::default());
    }

    #[test]
    fn a_newer_version_says_how_it_is_installed() {
        let release = release(Some(NOW));
        for kind in KINDS {
            let card = view(Shown::Newer(&release, kind), &clock());
            assert_eq!(
                card.title,
                "Asya Drive 1.2.0 is out, released on 22 December 2026"
            );
            assert!(card.newer && card.shown);
            assert_eq!((card.icon, card.tone), ("arrow-up", Tone::Accent));
            assert_eq!(
                [&card.open.text, &card.check.text],
                ["Open its page", "Check again"]
            );
            assert_eq!(card.command, kind.update_command().unwrap_or_default());
            // A sentence about a command has one, and no other does.
            assert_eq!(
                card.line.contains("this command"),
                !card.command.is_empty(),
                "{kind:?}"
            );
            let known = !matches!(kind, InstallKind::Source | InstallKind::Unknown);
            assert_eq!(
                card.line
                    .contains("Your accounts and files stay as they are."),
                known,
                "{kind:?}"
            );
            assert_eq!(card.spoken, format!("{}. {}", card.title, card.line));
        }
        let line = |kind| view(Shown::Newer(&release, kind), &clock()).line;
        assert!(line(InstallKind::RpmZypper).contains("the .rpm files"));
        assert!(line(InstallKind::Deb).contains("the .deb files"));
        assert!(line(InstallKind::Flatpak).contains("the .flatpak"));
        assert!(line(InstallKind::AppImage).contains("the new .AppImage"));
        assert!(line(InstallKind::Windows).contains("the .exe"));
        assert!(line(InstallKind::Macos).contains("the .dmg"));
    }

    #[test]
    fn a_newer_version_without_a_date_has_none() {
        let release = release(None);
        let card = view(Shown::Newer(&release, InstallKind::Flatpak), &clock());
        assert_eq!(card.title, "Asya Drive 1.2.0 is out");
        assert_eq!(
            release.page.as_str(),
            "https://github.com/dogusp/asya-drive/releases/tag/v1.2.0"
        );
    }

    #[test]
    fn every_package_has_its_name() {
        assert_eq!(
            KINDS.map(installed),
            [
                "Installed as a Flatpak",
                "Installed from an .rpm package",
                "Installed from an .rpm package",
                "Installed from a .deb package",
                "Started from the .AppImage",
                "Installed with the Windows installer",
                "Installed from the .dmg",
                "A development build",
                "",
            ]
        );
    }

    #[test]
    fn only_the_project_s_pages_have_an_address() {
        assert_eq!(ReleaseAddress::all().as_str(), RELEASES_PAGE);
        for version in ["", "1/..", "1?x", "https://evil.example"] {
            assert_eq!(ReleaseAddress::of(version), None, "{version:?}");
        }
    }
}
