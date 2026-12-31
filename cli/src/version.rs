//! `asya-drive-cli new-version`: whether there is a newer version, in DESIGN §21's words. Nothing is downloaded;
//! the address of the page is made here, never taken from an answer.

use asya_drive_ipc::{
    DaemonClient, Error as IpcError,
    types::{InstallKind, NewVersion, NewVersionResult, RELEASES_PAGE, release_page},
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    run::{Failure, now, print},
    show::{self, wait},
};

/// Asks GitHub, through the service, and prints what came of it.
pub(crate) async fn new_version(daemon: &DaemonClient, as_json: bool) -> Result<(), Failure> {
    let (kind, answer) = match ask(daemon).await {
        Ok(answer) => answer,
        Err(error) => return Err(why(daemon, error).await),
    };
    let told = Told::of(&answer, kind, now());
    if as_json {
        print(&show::json(&as_value(&answer, kind, &told)))?;
    }
    match told.text {
        Ok(text) if !as_json => print(&text).map_err(Failure::from),
        Ok(_) => Ok(()),
        Err(problem) => Err(Failure::NotSetUp(problem)),
    }
}

async fn ask(daemon: &DaemonClient) -> Result<(InstallKind, NewVersion), IpcError> {
    let kind = daemon.install_kind().await?;
    Ok((kind, daemon.check_new_version().await?))
}

/// The failure that `error` is. A service of another version may not know the question.
async fn why(daemon: &DaemonClient, error: IpcError) -> Failure {
    let is_unknown = matches!(error, IpcError::Call(_)) && error.daemon_error().is_none();
    if is_unknown
        && let Ok(version) = daemon.version().await
        && version != env!("CARGO_PKG_VERSION")
    {
        return Failure::NotSetUp(
            "the background service can't check: it is another version than this program. Log out and \
             back in, then check again"
                .to_owned(),
        );
    }
    error.into()
}

/// What the user is told.
struct Told {
    /// The text when GitHub answered, and what is wrong when it did not.
    text: Result<String, String>,
    /// The page to look at.
    page: String,
    /// The command that installs the newer version.
    command: Option<&'static str>,
}

impl Told {
    fn of(answer: &NewVersion, kind: InstallKind, now: i64) -> Self {
        let released = answer.version.as_deref();
        let released = released.and_then(|version| Some((version, release_page(version)?)));
        let page = || RELEASES_PAGE.to_owned();
        let (text, page) = match (answer.result, released) {
            (NewVersionResult::Newer, Some((version, page))) => {
                let command = kind.update_command();
                return Self {
                    text: Ok(newer(version, answer.released_at, kind, &page)),
                    page,
                    command,
                };
            }
            (NewVersionResult::Newest, Some((version, page))) => (
                Ok(format!("{version} is the newest version.\n{page}\n")),
                page,
            ),
            (NewVersionResult::Ahead, Some((version, page))) => (
                Ok(format!(
                    "This version is newer than the newest one, {version}. It was built from the source \
                     code.\n{page}\n"
                )),
                page,
            ),
            (NewVersionResult::None, _) => (
                Ok(format!(
                    "No version has been released yet. This one was built from the source code.\n\
                     {RELEASES_PAGE}\n"
                )),
                page(),
            ),
            (NewVersionResult::Offline, _) => (
                Err("you're offline. Connect to the internet, then check again".to_owned()),
                page(),
            ),
            (NewVersionResult::Limited, _) => {
                let at = answer.retry_at;
                let when = at.map_or_else(|| "in an hour".to_owned(), |at| wait(at, now));
                (
                    Err(format!(
                        "GitHub asks you to wait. Too many questions came from your internet address. Try \
                         again {when}, or look at the page yourself: {RELEASES_PAGE}"
                    )),
                    page(),
                )
            }
            (NewVersionResult::Cancelled, _) => (Err("the check was cancelled".to_owned()), page()),
            // One with a version that is none is no answer either.
            (
                NewVersionResult::Failed
                | NewVersionResult::Unknown
                | NewVersionResult::Newer
                | NewVersionResult::Newest
                | NewVersionResult::Ahead,
                _,
            ) => {
                let details = answer.details.as_deref();
                let details =
                    details.map_or_else(String::new, |text| format!(" ({})", escape(text)));
                (
                    Err(format!(
                        "GitHub didn't answer. Try again in a moment, or look at the page yourself: \
                         {RELEASES_PAGE}{details}"
                    )),
                    page(),
                )
            }
        };
        Self {
            text,
            page,
            command: None,
        }
    }
}

fn as_value(answer: &NewVersion, kind: InstallKind, told: &Told) -> Value {
    json!({
        "result": answer.result,
        "version": answer.version,
        "released_at": answer.released_at,
        "retry_at": answer.retry_at,
        "details": answer.details,
        "installed_as": kind,
        "command": told.command,
        "page": told.page,
    })
}

/// There is a newer version: when it came, how this package is updated, and where its page is.
fn newer(version: &str, released_at: Option<i64>, kind: InstallKind, page: &str) -> String {
    let mut text = format!("Asya Drive {version} is out");
    if let Some(date) = released_at.and_then(date) {
        text.push_str(", released on ");
        text.push_str(&date);
    }
    text.push_str(".\n");
    text.push_str(how(kind));
    text.push('\n');
    if let Some(command) = kind.update_command() {
        text.push_str("\n  ");
        text.push_str(command);
        text.push_str("\n\n");
    }
    text.push_str(page);
    text.push('\n');
    text
}

/// How each package is updated, and what stays (DESIGN §21.2).
fn how(kind: InstallKind) -> &'static str {
    match kind {
        InstallKind::Flatpak => {
            "Download the .flatpak there into a folder of its own, and install it with this command in that \
             folder. Your accounts and files stay as they are."
        }
        InstallKind::RpmDnf | InstallKind::RpmZypper => {
            "Download the .rpm files for your system there into a folder of their own, and install them \
             together with this command in that folder. Your accounts and files stay as they are."
        }
        InstallKind::Deb => {
            "Download the .deb files for your system there into a folder of their own, and install them \
             together with this command in that folder. Your accounts and files stay as they are."
        }
        InstallKind::AppImage => {
            "Quit Asya Drive with `quit`, then put the new .AppImage in the place of the old one and open \
             it. Your accounts and files stay as they are."
        }
        InstallKind::Windows => {
            "Download the .exe there and open it. Your accounts and files stay as they are. Windows may warn \
             you first; the guide says why."
        }
        InstallKind::Macos => {
            "Download the .dmg there and drag Asya Drive to Applications. macOS may ask again whether you \
             trust it, and whether it may use your saved sign-in. Your accounts and files stay as they are."
        }
        InstallKind::Source | InstallKind::Unknown => {
            "Its page says what is new and how to install it."
        }
    }
}

/// The day of `at`, in seconds since 1970, in UTC: `14 February 2027`. `None` before 1970 and after 9999.
fn date(at: i64) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ];
    /// 1 January 10000.
    const END: i64 = 253_402_300_800;
    if !(0..END).contains(&at) {
        return None;
    }
    let is_leap = |year: i64| (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let mut day = at / 86_400;
    let mut year = 1970;
    loop {
        let days = if is_leap(year) { 366 } else { 365 };
        if day < days {
            break;
        }
        day -= days;
        year += 1;
    }
    let february = if is_leap(year) { 29 } else { 28 };
    let lengths = [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    for (name, days) in MONTHS.into_iter().zip(lengths) {
        if day < days {
            return Some(format!("{} {name} {year}", day + 1));
        }
        day -= days;
    }
    None
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    const NOW: i64 = 1_802_606_400;
    const PAGE: &str = "https://github.com/dogusp/asya-drive/releases/tag/v1.2.0";

    fn answer(result: NewVersionResult) -> NewVersion {
        NewVersion {
            version: Some("1.2.0".to_owned()),
            released_at: Some(NOW),
            ..NewVersion::new(result)
        }
    }

    fn text(answer: &NewVersion, kind: InstallKind) -> Result<String, String> {
        Told::of(answer, kind, NOW).text
    }

    #[test]
    fn a_newer_version_is_told_with_the_way_to_it() {
        let newer = answer(NewVersionResult::Newer);
        assert_eq!(
            text(&newer, InstallKind::Deb).unwrap(),
            format!(
                "Asya Drive 1.2.0 is out, released on 14 February 2027.\n\
                 Download the .deb files for your system there into a folder of their own, and install them \
                 together with this command in that folder. Your accounts and files stay as they are.\n\n  \
                 sudo apt install ./asya-drive*.deb\n\n{PAGE}\n"
            )
        );
        assert_eq!(
            text(&newer, InstallKind::Source).unwrap(),
            format!(
                "Asya Drive 1.2.0 is out, released on 14 February 2027.\n\
                 Its page says what is new and how to install it.\n{PAGE}\n"
            )
        );
        for kind in [
            InstallKind::Flatpak,
            InstallKind::RpmDnf,
            InstallKind::RpmZypper,
            InstallKind::Deb,
            InstallKind::AppImage,
            InstallKind::Windows,
            InstallKind::Macos,
        ] {
            let told = Told::of(&newer, kind, NOW);
            let text = told.text.unwrap();
            assert!(
                text.contains("accounts and files stay as they are"),
                "{text}"
            );
            assert_eq!(text.contains("this command"), told.command.is_some());
            assert!(told.command.is_none_or(|command| text.contains(command)));
            assert_eq!(told.page, PAGE);
        }
        let undated = NewVersion {
            released_at: None,
            ..newer
        };
        let text = text(&undated, InstallKind::Source).unwrap();
        assert!(text.starts_with("Asya Drive 1.2.0 is out.\n"), "{text}");
    }

    #[test]
    fn the_other_answers_are_told() {
        let source = InstallKind::Source;
        assert_eq!(
            text(&answer(NewVersionResult::Newest), source).unwrap(),
            format!("1.2.0 is the newest version.\n{PAGE}\n")
        );
        let ahead = text(&answer(NewVersionResult::Ahead), source).unwrap();
        assert!(ahead.starts_with("This version is newer than the newest one, 1.2.0."));
        let none = text(&NewVersion::new(NewVersionResult::None), source).unwrap();
        assert!(none.starts_with("No version has been released yet."));
        assert!(none.ends_with(&format!("{RELEASES_PAGE}\n")));
    }

    #[test]
    fn without_an_answer_it_is_said_what_to_do() {
        let problem = |answer: &NewVersion| text(answer, InstallKind::Source).unwrap_err();
        assert!(problem(&NewVersion::new(NewVersionResult::Offline)).starts_with("you're offline"));
        let limited = NewVersion::new(NewVersionResult::Limited);
        assert!(problem(&limited).contains("Try again in an hour, or"));
        let limited = NewVersion {
            retry_at: Some(NOW + 12 * 60),
            ..limited
        };
        assert!(problem(&limited).contains("Try again in 12 minutes, or"));
        let failed = NewVersion {
            details: Some("said\u{1b}[2J".to_owned()),
            ..NewVersion::new(NewVersionResult::Failed)
        };
        assert!(problem(&failed).ends_with(&format!("{RELEASES_PAGE} (said\\u{{1b}}[2J)")));
        for result in [NewVersionResult::Cancelled, NewVersionResult::Unknown] {
            assert_ne!(problem(&NewVersion::new(result)), "");
        }
    }

    #[test]
    fn a_version_that_is_none_is_never_shown() {
        for result in [
            NewVersionResult::Newer,
            NewVersionResult::Newest,
            NewVersionResult::Ahead,
        ] {
            for version in [
                None,
                Some("1.2\u{1b}[2J".to_owned()),
                Some("../x".to_owned()),
            ] {
                let answer = NewVersion {
                    version,
                    ..NewVersion::new(result)
                };
                let told = Told::of(&answer, InstallKind::Deb, NOW);
                assert!(told.text.unwrap_err().starts_with("GitHub didn't answer"));
                assert_eq!((told.page.as_str(), told.command), (RELEASES_PAGE, None));
            }
        }
    }

    #[test]
    fn days_are_those_of_the_calendar() {
        for (at, day) in [
            (0, "1 January 1970"),
            (86_399, "1 January 1970"),
            (951_782_400, "29 February 2000"),
            (951_868_800, "1 March 2000"),
            (NOW, "14 February 2027"),
            (1_830_211_200, "31 December 2027"),
            (4_107_542_400, "1 March 2100"),
            (253_402_300_799, "31 December 9999"),
        ] {
            assert_eq!(date(at).as_deref(), Some(day), "{at}");
        }
        for at in [-1, i64::MIN, 253_402_300_800, i64::MAX] {
            assert_eq!(date(at), None, "{at}");
        }
    }
}
