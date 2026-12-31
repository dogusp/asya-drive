//! Opening the browser, only at addresses that were checked:
//!
//! - a sign-in's page once more, through `asya-drive-desktop`, whose [`SignInAddress`] admits
//!   Microsoft's and Google's sign-in pages and nothing else;
//! - a page of Google's ([`GoogleAddress`]): the daemon gives the address, and only one this program
//!   knows is taken. That is where the user makes a client, with the ID of a project or without, a
//!   file on Google Drive, and the trash there;
//! - the page of a `SharePoint` library ([`SiteAddress`]): Microsoft gave the address and the daemon checked it;
//!   it is taken only at an organisation's `SharePoint`;
//! - the pages of the project, whose addresses this program makes itself ([`ProjectPage`]).
//!
//! And showing a saved report in its folder, in the file manager.
//!
//! On Linux the pages go through the OpenURI portal and, where there is none, `xdg-open` (`portal`); on Windows and a
//! Mac through the system (`native`).

#[cfg(not(target_os = "linux"))]
mod native;
#[cfg(target_os = "linux")]
pub(super) mod portal;

use std::{fs::File, io};

use asya_drive_desktop::{NotOpened, NotShown, SignInAddress};
use asya_drive_ipc::types::{GooglePage, ShowResult};
use tracing::{info, warn};
use zbus::Connection;

use super::{
    machine::{ProjectPage, ReportFile},
    sealed::Sealed,
};
use asya_drive_log::chain;

#[cfg(not(target_os = "linux"))]
use native as sys;
#[cfg(target_os = "linux")]
use portal as sys;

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

/// The most bytes taken for the address of a library: far more than a browser shows.
const SITE_ADDRESS_MAX: usize = 8 * 1024;

/// The address of a page of an organisation's `SharePoint`, such as a library's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteAddress(String);

impl SiteAddress {
    /// `address`, when it is https at `{organisation}.sharepoint.com`, with nothing that could lead elsewhere: no
    /// user, no port, and only characters an address has.
    #[must_use]
    pub fn of(address: &str) -> Option<Self> {
        let rest = address.strip_prefix("https://")?;
        let host = rest
            .split(['/', '?', '#'])
            .next()
            .and_then(|host| host.strip_suffix(".sharepoint.com"))?;
        let is_label = (1..=63).contains(&host.len())
            && host
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-');
        let is_plain = address.len() <= SITE_ADDRESS_MAX
            && address
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'\\' | b'"' | b'<' | b'>'));
        (is_label && is_plain).then(|| Self(address.to_owned()))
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
    match sys::browser(connection).open(address).await {
        Ok(..) => Some(true),
        Err(NotOpened::Cancelled | NotOpened::TimedOut) => None,
        Err(error) => {
            info!(reason = %error, "the sign-in page was not opened again");
            Some(false)
        }
    }
}

/// Opens a page of the project; false when no browser could be opened.
pub(super) async fn project(connection: &Connection, page: &ProjectPage) -> bool {
    sys::page(connection, page.address()).await
}

/// Opens a page of Google's; false when no browser could be opened.
pub(super) async fn google(connection: &Connection, address: &GoogleAddress) -> bool {
    sys::page(connection, address.as_str()).await
}

/// Opens a page of an organisation's `SharePoint`; false when no browser could be opened.
pub(super) async fn site(connection: &Connection, address: &SiteAddress) -> bool {
    sys::page(connection, address.as_str()).await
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
    let files = sys::file_manager(connection);
    let shown = files.show_in_folder(item, folder, None).await;
    shown_as(shown.and(Ok(())))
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
    fn of_sharepoint_only_an_organisations_own_pages_are_opened() {
        for good in [
            "https://contoso.sharepoint.com/sites/marketing/Shared%20Documents",
            "https://con-toso.sharepoint.com",
            "https://contoso.sharepoint.com/sites/a?web=1#top",
        ] {
            assert_eq!(SiteAddress::of(good).unwrap().as_str(), good);
        }
        let long = format!("https://contoso.sharepoint.com/{}", "a".repeat(9000));
        for bad in [
            "http://contoso.sharepoint.com/sites/marketing",
            "https://sharepoint.com/sites/marketing",
            "https://.sharepoint.com/",
            "https://contoso.sharepoint.com.evil.example/",
            "https://evil.example/contoso.sharepoint.com",
            "https://user@contoso.sharepoint.com/",
            "https://a.b.sharepoint.com/",
            "https://contoso.sharepoint.com:8443/",
            "https://contoso.sharepoint.com\\@evil.example/",
            "https://contoso.sharepoint.com/sites/two words",
            "https://contoso.sharepoint.com/\n--flag",
            "file:///etc/passwd",
            "",
            &long,
        ] {
            assert_eq!(SiteAddress::of(bad), None, "{bad}");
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
