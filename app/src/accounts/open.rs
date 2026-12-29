//! Opening the browser, only at addresses that were checked:
//!
//! - a sign-in's page once more, through `asya-drive-desktop`, whose [`SignInAddress`] admits
//!   Microsoft's and Google's sign-in pages and nothing else;
//! - a page of Google's ([`GoogleAddress`]): the daemon gives the address, and only one this program
//!   knows is taken. That is where the user makes a client, with the ID of a project or without, a
//!   file on Google Drive, and the trash there;
//! - the pages whose addresses are constants of this program ([`ProjectPage`]).
//!
//! And showing a saved report in its folder, in the file manager.
//!
//! The pages go through the OpenURI portal and, where there is none, `xdg-open`.

use std::{collections::HashMap, fs::File, io, path::Path, process::Stdio, time::Duration};

use asya_drive_desktop::{Browser, FileManager, NotOpened, NotShown, SignInAddress, Surroundings};
use asya_drive_ipc::types::{GooglePage, ShowResult};
use futures_util::StreamExt as _;
use tracing::{info, warn};
use zbus::{
    Connection, MatchRule, Message, MessageStream, OwnedObjectPath, OwnedVariant, Variant,
    message::Type, names::BusName,
};

use super::{
    machine::{ProjectPage, ReportFile},
    sealed::Sealed,
};
use asya_drive_log::chain;

/// The desktop's portals.
pub(super) const PORTAL: &str = "org.freedesktop.portal.Desktop";
/// Their object.
pub(super) const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";

/// How long the portal may take to take the request.
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the user may take in the portal's chooser.
const CHOOSER_TIMEOUT: Duration = Duration::from_secs(120);
/// How long `xdg-open` is watched: one that fails does so at once.
const LAUNCH_GRACE: Duration = Duration::from_secs(5);

/// The most characters a Google project's ID has, and the fewest.
const PROJECT_ID: std::ops::RangeInclusive<usize> = 6..=30;

/// Where Google Drive shows the item whose id follows.
const DRIVE_ITEM: &str = "https://drive.google.com/open?id=";

/// The trash of Google Drive.
const DRIVE_TRASH: &str = "https://drive.google.com/drive/trash";

/// The most characters taken for the id of something on Google Drive; real ones have up to 44.
const DRIVE_ID_MAX: usize = 128;

/// The address of a page of Google's: where a client is made or looked after, a file on Google Drive,
/// or the trash there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleAddress(String);

impl GoogleAddress {
    /// `address`, when it is the one of `page` (ARCHITECTURE §5, "Google sign-in"), and where the page
    /// is about a project, that with or without the project's ID.
    #[must_use]
    pub fn of(page: GooglePage, address: &str) -> Option<Self> {
        let (wanted, takes_project) = match page {
            GooglePage::NewClient => (
                "https://console.cloud.google.com/auth/overview/personal",
                false,
            ),
            GooglePage::NewProject => ("https://console.cloud.google.com/projectcreate", false),
            GooglePage::EnableApi => (
                "https://console.cloud.google.com/apis/enableflow;apiid=drive.googleapis.com",
                true,
            ),
            GooglePage::Clients => ("https://console.developers.google.com/auth/clients", true),
            GooglePage::Audience => ("https://console.developers.google.com/auth/audience", true),
            GooglePage::Branding => ("https://console.developers.google.com/auth/branding", true),
            GooglePage::DataAccess => ("https://console.developers.google.com/auth/scopes", true),
            GooglePage::Connections => ("https://myaccount.google.com/connections", false),
        };
        let rest = address.strip_prefix(wanted)?;
        let project = rest.strip_prefix("?project=");
        (rest.is_empty() || (takes_project && project.is_some_and(is_project)))
            .then(|| Self(address.to_owned()))
    }

    /// `address`, when it is where Google Drive shows a file or folder.
    #[must_use]
    pub fn of_item(address: &str) -> Option<Self> {
        address
            .strip_prefix(DRIVE_ITEM)
            .is_some_and(is_drive_id)
            .then(|| Self(address.to_owned()))
    }

    /// `address`, when it is the one of Google Drive's trash.
    #[must_use]
    pub fn of_trash(address: &str) -> Option<Self> {
        (address == DRIVE_TRASH).then(|| Self(address.to_owned()))
    }

    /// The address as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Whether `text` has the form of a Google project's ID.
fn is_project(text: &str) -> bool {
    PROJECT_ID.contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Whether `text` has the form of an id on Google Drive.
fn is_drive_id(text: &str) -> bool {
    (1..=DRIVE_ID_MAX).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

/// Opens the sign-in page again: whether a browser opened, or `None` when nobody can say (the
/// user closed the desktop's chooser, or it is still open).
pub(super) async fn sign_in(connection: Connection, address: &SignInAddress) -> Option<bool> {
    match Browser::new(connection).open(address).await {
        Ok(_) => Some(true),
        Err(NotOpened::Cancelled | NotOpened::TimedOut) => None,
        Err(error) => {
            info!(reason = %error, "the sign-in page was not opened again");
            Some(false)
        }
    }
}

/// Opens a page of the project; false when no browser could be opened.
pub(super) async fn project(connection: &Connection, page: ProjectPage) -> bool {
    self::page(connection, page.address()).await
}

/// Opens a page of Google's; false when no browser could be opened.
pub(super) async fn google(connection: &Connection, address: &GoogleAddress) -> bool {
    page(connection, address.as_str()).await
}

/// Shows a saved report in its folder.
pub(super) async fn report(connection: Connection, file: &ReportFile) -> ShowResult {
    let own = |sealed: &Sealed| -> io::Result<File> {
        sealed.file().try_clone_to_owned().map(File::from)
    };
    let (item, folder) = match (own(&file.file), own(&file.folder)) {
        (Ok(item), Ok(folder)) => (item, folder),
        (Err(error), _) | (_, Err(error)) => {
            warn!(%error, "a saved report cannot be shown");
            return ShowResult::Failed;
        }
    };
    let files = FileManager::new(connection, Surroundings::detect());
    let shown = files.show_in_folder(item, folder, None).await;
    shown_as(shown.map(|_| ()))
}

fn shown_as(shown: Result<(), NotShown>) -> ShowResult {
    let Err(error) = shown else {
        return ShowResult::Shown;
    };
    info!(reason = %chain(&error), "a saved report was not shown");
    match error {
        NotShown::Cancelled => ShowResult::Cancelled,
        NotShown::TimedOut => ShowResult::TimedOut,
        NotShown::Gone(_) => ShowResult::Gone,
        NotShown::Unreadable(_) => ShowResult::Unreadable,
        _ => ShowResult::Failed,
    }
}

async fn page(connection: &Connection, address: &str) -> bool {
    match portal(connection, address).await {
        Ok(opened) => opened || fallback(address).await,
        Err(error) => {
            info!(reason = %chain(&error), "the OpenURI portal did not open a page");
            fallback(address).await
        }
    }
}

/// Asks the portal. True when it opened the address or the user closed its chooser (or left it
/// open), false when it could not.
async fn portal(connection: &Connection, address: &str) -> zbus::Result<bool> {
    let options: HashMap<&str, Variant<'_>> = HashMap::new();
    let arguments = ("", address, options);
    let call = connection.call_method(
        Some(PORTAL),
        PORTAL_PATH,
        Some("org.freedesktop.portal.OpenURI"),
        "OpenURI",
        &arguments,
    );
    let end = async {
        tokio::time::sleep(CHOOSER_TIMEOUT).await;
        Left::Open
    };
    // 0: opened; 1: the user closed the chooser.
    Ok(response(connection, call, end)
        .await?
        .is_none_or(|(code, _)| code <= 1))
}

/// What becomes of a portal's window that nobody waits for any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Left {
    /// The user may still use it.
    Open,
    /// It goes.
    Closed,
}

/// Makes `call`, a method of the desktop's portal that answers with a request, and waits for the
/// response of that request: its code and results, or `None` when none came before `end`, which says
/// what becomes of the request.
pub(super) async fn response(
    connection: &Connection,
    call: impl Future<Output = zbus::Result<Message>>,
    end: impl Future<Output = Left>,
) -> zbus::Result<Option<(u32, HashMap<String, OwnedVariant>)>> {
    let late = || zbus::Error::Failure("the portal did not answer in time".to_owned());
    // Listened to before asking, so the response cannot come first.
    let rule = MatchRule::builder()
        .msg_type(Type::Signal)
        .interface("org.freedesktop.portal.Request")
        .member("Response")
        .build()?;
    let mut responses = MessageStream::for_match_rule(rule, connection, None).await?;
    let reply = tokio::time::timeout(CALL_TIMEOUT, call)
        .await
        .map_err(|_| late())??;
    let portal = reply.header().sender().cloned().map(|name| name.to_owned());
    let request: OwnedObjectPath = reply.body().deserialize()?;
    let response = async {
        while let Some(message) = responses.next().await {
            let message = message?;
            let header = message.header();
            if header
                .path()
                .is_some_and(|path| path.as_str() == request.as_str())
                && header.sender().map(|name| BusName::from(name.clone()))
                    == portal.clone().map(BusName::from)
            {
                return message.body().deserialize();
            }
        }
        Err(zbus::Error::Failure("the bus closed".to_owned()))
    };
    let left = tokio::select! {
        biased;
        answered = response => return answered.map(Some),
        left = end => left,
    };
    if left == Left::Closed {
        let closed = connection.call_method(
            Some(PORTAL),
            request.as_str(),
            Some("org.freedesktop.portal.Request"),
            "Close",
            &(),
        );
        // Answered in this moment, it is gone already.
        match tokio::time::timeout(CALL_TIMEOUT, closed).await {
            Ok(Ok(_)) => {}
            Ok(Err(error)) => info!(reason = %chain(&error), "a portal's request was not closed"),
            Err(_) => info!("a portal's request was not closed in time"),
        }
    }
    Ok(None)
}

/// Hands the address to `xdg-open`; not in the Flatpak, where only the portal can open it.
async fn fallback(address: &str) -> bool {
    if Path::new("/.flatpak-info").exists() {
        return false;
    }
    let child = tokio::process::Command::new("xdg-open")
        .arg(address)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Its own process group: Ctrl+C in the window's terminal is not for the browser.
        .process_group(0)
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            warn!(%error, "xdg-open could not be started");
            return false;
        }
    };
    match tokio::time::timeout(LAUNCH_GRACE, child.wait()).await {
        Ok(Ok(status)) => status.success(),
        Ok(Err(_)) => false,
        // It runs the browser itself: opened, and the browser outlives this window.
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOGLES: &str = "https://accounts.google.com/o/oauth2/v2/auth?client_id=1-a.apps.googleusercontent.com&scope=https%3A%2F%2Fwww.googleapis.com%2Fauth%2Fdrive&state=secret";
    const MICROSOFTS: &str =
        "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?state=secret";

    /// The rules are `asya-drive-desktop`'s; here it is that both services pass them and nothing else.
    #[test]
    fn only_the_two_sign_in_pages_are_opened() {
        for good in [GOOGLES, MICROSOFTS] {
            let address = SignInAddress::new(good).unwrap();
            assert_eq!(address.as_str(), good);
            let shown = format!("{address:?}");
            assert!(!shown.contains("secret"), "a log would show {shown}");
        }
        for bad in [
            "https://accounts.google.com.evil.example/o/oauth2/v2/auth?state=1",
            "https://accounts.google.com/logout?continue=https://evil.example",
            "",
        ] {
            assert!(SignInAddress::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_report_that_is_not_shown_says_why() {
        let gone = || io::Error::from(io::ErrorKind::NotFound);
        for (shown, said) in [
            (Ok(()), ShowResult::Shown),
            (Err(NotShown::Cancelled), ShowResult::Cancelled),
            (Err(NotShown::TimedOut), ShowResult::TimedOut),
            (Err(NotShown::Gone(gone())), ShowResult::Gone),
            (Err(NotShown::Unreadable(gone())), ShowResult::Unreadable),
            (Err(NotShown::NotAFolder), ShowResult::Failed),
        ] {
            assert_eq!(shown_as(shown), said);
        }
    }

    #[test]
    fn of_google_drive_only_a_file_and_the_trash_are_opened() {
        let item = "https://drive.google.com/open?id=1AbC-_x";
        assert_eq!(GoogleAddress::of_item(item).unwrap().as_str(), item);
        assert_eq!(
            GoogleAddress::of_trash(DRIVE_TRASH).unwrap().as_str(),
            DRIVE_TRASH
        );
        assert_eq!(GoogleAddress::of_trash(item), None);
        for bad in [
            DRIVE_TRASH,
            DRIVE_ITEM,
            "https://drive.google.com/open?id=1&usp=x",
            "https://drive.google.com/open?id=../x",
            "https://drive.google.com.evil.example/open?id=1",
            "http://drive.google.com/open?id=1",
            &format!("{DRIVE_ITEM}{}", "a".repeat(DRIVE_ID_MAX + 1)),
        ] {
            assert_eq!(GoogleAddress::of_item(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_page_of_googles_is_taken_only_at_its_own_address() {
        let of = GoogleAddress::of;
        let clients = "https://console.developers.google.com/auth/clients";
        let with = format!("{clients}?project=asya-drive-1");
        for good in [clients, &with] {
            assert_eq!(of(GooglePage::Clients, good).unwrap().as_str(), good);
        }
        assert_eq!(of(GooglePage::Audience, clients), None);
        for bad in [
            "https://console.developers.google.com/auth/clients/",
            "https://console.developers.google.com/auth/clients?project=",
            "https://console.developers.google.com/auth/clients?project=a&x=y",
            "https://console.developers.google.com/auth/clients?project=Asya-Drive",
            "https://console.developers.google.com/auth/clients?project=0123456789012345678901234567890",
            "http://console.developers.google.com/auth/clients",
            "https://evil.example/auth/clients",
        ] {
            assert_eq!(of(GooglePage::Clients, bad), None, "{bad}");
        }
        // These are about no project.
        for (page, address) in [
            (
                GooglePage::NewClient,
                "https://console.cloud.google.com/auth/overview/personal",
            ),
            (
                GooglePage::NewProject,
                "https://console.cloud.google.com/projectcreate",
            ),
            (
                GooglePage::Connections,
                "https://myaccount.google.com/connections",
            ),
        ] {
            assert!(of(page, address).is_some());
            assert_eq!(of(page, &format!("{address}?project=asya-drive-1")), None);
        }
        for (page, address) in [
            (
                GooglePage::EnableApi,
                "https://console.cloud.google.com/apis/enableflow;apiid=drive.googleapis.com?project=asya-drive-1",
            ),
            (
                GooglePage::Audience,
                "https://console.developers.google.com/auth/audience",
            ),
            (
                GooglePage::Branding,
                "https://console.developers.google.com/auth/branding",
            ),
            (
                GooglePage::DataAccess,
                "https://console.developers.google.com/auth/scopes",
            ),
        ] {
            assert!(of(page, address).is_some(), "{address}");
        }
    }
}
