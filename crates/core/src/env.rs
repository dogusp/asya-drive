//! What the core needs from outside, as traits so the tests can stand in for them: the browser
//! that opens a sign-in page, the file manager that shows the sync folder, and the Microsoft and Google
//! endpoints a client signs in at; and what this computer is to the user ([`Machine`]).

use std::{
    ffi::OsStr,
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use asya_drive_desktop::{
    ActivationToken, Browser, FileManager, NotOpened, NotShown, SignInAddress, system::System,
};
use asya_drive_gdrive::{self as gdrive, AccessTokens, ClientSecret, GoogleClient, GoogleDrive};
use asya_drive_ipc::{BoxFuture, types::ShowResult};
use asya_drive_local::{Disks, Places};
use asya_drive_onedrive::{ClientId, Error as ProviderError, OAuthClient};
use asya_drive_secrets::SecretStore;
use tracing::{debug, info};

use crate::{life::Desktop, on_demand::OnDemand};

/// Opens a sign-in address in the user's browser.
pub trait OpenBrowser: Send + Sync + 'static {
    /// Opens `address`; `true` when a browser was started (or the desktop took the request),
    /// `false` when none could be: the window then offers the address to copy.
    fn open<'a>(&'a self, address: &'a str) -> BoxFuture<'a, bool>;
}

/// The desktop's browser, through the OpenURI portal or `xdg-open` (`crates/desktop`). Only the
/// providers' authorize endpoints are ever opened ([`SignInAddress`]): any other address is refused and reported as
/// "couldn't open a browser".
#[derive(Debug)]
pub struct DesktopBrowser(Browser);

impl DesktopBrowser {
    /// The browser of `browser`'s session.
    #[must_use]
    pub fn new(browser: Browser) -> Self {
        Self(browser)
    }
}

impl OpenBrowser for DesktopBrowser {
    fn open<'a>(&'a self, address: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(async move {
            let address = match SignInAddress::new(address) {
                Ok(address) => address,
                Err(refused) => {
                    info!(reason = %refused, "a sign-in address was not opened");
                    return false;
                }
            };
            let Err(not_opened) = self.0.open(&address).await else {
                return true;
            };
            if matches!(not_opened, NotOpened::Cancelled) {
                debug!("the user closed the browser chooser");
            } else {
                info!(reason = %not_opened, "no browser could be opened for a sign-in");
            }
            false
        })
    }
}

/// Shows folders and files in the user's file manager. The core has opened both already, inside the
/// sync folder and without following a link.
pub trait ShowFiles: Send + Sync + 'static {
    /// Opens `folder`, with the token a window gave for it.
    fn open_folder(&self, folder: File, token: Option<String>) -> BoxFuture<'_, ShowResult>;

    /// Shows `item` in `folder`, the folder it is in.
    fn show_in_folder(
        &self,
        item: File,
        folder: File,
        token: Option<String>,
    ) -> BoxFuture<'_, ShowResult>;
}

/// The desktop's file manager, through the OpenURI portal or `org.freedesktop.FileManager1`
/// (`crates/desktop`).
#[derive(Debug)]
pub struct DesktopFiles(FileManager);

impl DesktopFiles {
    /// The file manager of `files`' session.
    #[must_use]
    pub fn new(files: FileManager) -> Self {
        Self(files)
    }
}

/// What the user is told of how showing something ended.
fn shown<T>(result: Result<T, NotShown>) -> ShowResult {
    let Err(error) = result else {
        return ShowResult::Shown;
    };
    debug!(error = %asya_drive_log::chain(&error), "a folder was not shown");
    match error {
        NotShown::NotAFolder => ShowResult::NotAFolder,
        NotShown::Gone(_) => ShowResult::Gone,
        NotShown::Unreadable(_) => ShowResult::Unreadable,
        NotShown::Cancelled => ShowResult::Cancelled,
        NotShown::TimedOut => ShowResult::TimedOut,
        _ => ShowResult::Failed,
    }
}

impl ShowFiles for DesktopFiles {
    fn open_folder(&self, folder: File, token: Option<String>) -> BoxFuture<'_, ShowResult> {
        Box::pin(async move {
            let token = token.as_deref().and_then(ActivationToken::new);
            shown(self.0.open_folder(folder, token.as_ref()).await)
        })
    }

    fn show_in_folder(
        &self,
        item: File,
        folder: File,
        token: Option<String>,
    ) -> BoxFuture<'_, ShowResult> {
        Box::pin(async move {
            let token = token.as_deref().and_then(ActivationToken::new);
            shown(self.0.show_in_folder(item, folder, token.as_ref()).await)
        })
    }
}

/// No file manager: for a machine without a desktop, and for tests.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoFiles;

impl ShowFiles for NoFiles {
    fn open_folder(&self, _: File, _: Option<String>) -> BoxFuture<'_, ShowResult> {
        Box::pin(std::future::ready(ShowResult::Failed))
    }

    fn show_in_folder(&self, _: File, _: File, _: Option<String>) -> BoxFuture<'_, ShowResult> {
        Box::pin(std::future::ready(ShowResult::Failed))
    }
}

/// What a computer without a name of its own is called.
const SYSTEM: &str = if cfg!(windows) {
    "Windows"
} else if cfg!(target_os = "macos") {
    "Mac"
} else {
    "Linux"
};

/// This computer, as far as the sync folders are concerned.
pub struct Machine {
    /// The folders that are never synced, and the home folder.
    pub places: Places,
    /// Where the user's trash is found: `$XDG_DATA_HOME` on Linux, the home folder on a Mac. Windows has the
    /// place itself.
    pub data_home: PathBuf,
    /// Whether the trash at the top of a disk is used where the home trash cannot take something. Only tests
    /// have it `false` ([`Trash::home_only`](asya_drive_local::Trash::home_only)).
    pub trash_at_top: bool,
    /// This computer's name, for the names of conflict copies.
    pub device: String,
    /// Its whole host name, which no problem report may hold.
    pub host: String,
    /// Shows folders and files.
    pub files: Arc<dyn ShowFiles>,
    /// Which disks are there.
    pub disks: Disks,
    /// The desktop, as far as there is one.
    pub desktop: Desktop,
    /// What a problem report says of it.
    pub system: System,
    /// Whether, and how, files are shown that are not downloaded.
    pub on_demand: OnDemand,
}

impl Machine {
    /// The computer of a user whose home folder is `home` and who changed none of the places
    /// programs use, without a file manager and without a desktop.
    #[must_use]
    pub fn new(home: &Path) -> Self {
        Self {
            places: Places::new(home, |_| None, OsStr::new("")),
            data_home: if cfg!(target_os = "linux") {
                home.join(".local/share")
            } else {
                home.to_owned()
            },
            trash_at_top: true,
            device: SYSTEM.to_owned(),
            host: SYSTEM.to_owned(),
            files: Arc::new(NoFiles),
            disks: Disks::default(),
            desktop: Desktop::default(),
            system: System::default(),
            on_demand: OnDemand::none(),
        }
    }
}

impl Machine {
    /// The user's trash.
    pub(crate) fn trash(&self) -> asya_drive_local::Trash {
        let trash = asya_drive_local::Trash::new(&self.data_home);
        if self.trash_at_top {
            trash
        } else {
            trash.home_only()
        }
    }
}

impl std::fmt::Debug for Machine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Machine")
            .field("places", &self.places)
            .field("data_home", &self.data_home)
            .field("trash_at_top", &self.trash_at_top)
            .field("device", &self.device)
            .field("disks", &self.disks)
            .finish_non_exhaustive()
    }
}

/// Makes the sign-in client of a client id.
pub trait Microsoft: Send + Sync + 'static {
    /// The client signing in with `client_id`.
    ///
    /// # Errors
    ///
    /// [`ProviderError::Local`] when the HTTP client cannot be set up.
    fn client(&self, client_id: ClientId) -> Result<OAuthClient, ProviderError>;
}

/// Microsoft's own endpoints.
#[derive(Debug, Clone, Copy, Default)]
pub struct MicrosoftOnline;

impl Microsoft for MicrosoftOnline {
    fn client(&self, client_id: ClientId) -> Result<OAuthClient, ProviderError> {
        OAuthClient::new(client_id)
    }
}

/// Makes the clients and drives of Google accounts. A core has one only when it offers Google Drive
/// ([`crate::Core::with_google`]).
pub trait Google: Send + Sync + 'static {
    /// The client signing in with `id` and `secret`, which the user made at Google.
    ///
    /// # Errors
    ///
    /// [`gdrive::Error::Local`] when the HTTP client cannot be set up.
    fn client(
        &self,
        id: gdrive::ClientId,
        secret: ClientSecret,
    ) -> Result<GoogleClient, gdrive::Error>;

    /// The Google Drive of the account `tokens` are for.
    ///
    /// # Errors
    ///
    /// [`gdrive::Error::Local`] when the HTTP client cannot be set up.
    fn drive(&self, tokens: Arc<dyn AccessTokens>) -> Result<GoogleDrive, gdrive::Error>;
}

/// Google's own endpoints.
#[derive(Debug, Clone, Copy, Default)]
pub struct GoogleOnline;

impl Google for GoogleOnline {
    fn client(
        &self,
        id: gdrive::ClientId,
        secret: ClientSecret,
    ) -> Result<GoogleClient, gdrive::Error> {
        GoogleClient::new(id, secret)
    }

    fn drive(&self, tokens: Arc<dyn AccessTokens>) -> Result<GoogleDrive, gdrive::Error> {
        GoogleDrive::new(tokens)
    }
}

/// How often the core does things by itself; [`Timing::default`] is the product's, tests make
/// them short.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    /// How often an account's storage is read again (DESIGN §5.5: 30 minutes).
    pub refresh: Duration,
    /// How old a figure may be when the window starts showing the account (5 minutes).
    pub stale: Duration,
    /// How soon after a check `CheckNow` is ignored (30 seconds).
    pub check_now_gap: Duration,
    /// The first wait after a check failed (offline, Microsoft's error, a password store that
    /// does not answer); it doubles up to [`Timing::retry_max`].
    pub retry_min: Duration,
    /// The longest wait after failures.
    pub retry_max: Duration,
    /// How often a Google account whose Google Drive API is off is looked at again while a window shows
    /// it (20 seconds, DESIGN §18.5); otherwise as after a failure.
    pub api_look: Duration,
    /// How long Microsoft's `Throttled` without a time is waited out.
    pub throttled: Duration,
    /// How often a drive's changes are read when nobody asks. Five minutes: a check without
    /// changes is one small request, well below what Microsoft throttles, and until local
    /// folders are synced nothing waits for it.
    pub changes: Duration,
    /// How long the change feed rests once a drive's changes could not be followed several times
    /// in a row, or keep asking for the whole drive again (6 hours): each try may list the whole
    /// drive.
    pub rest: Duration,
    /// How soon after the feed began to rest `CheckNow` may end the rest (5 minutes).
    pub rest_gap: Duration,
    /// The least time between two signals of a folder tree that only grew (1 second).
    pub tree_signal_gap: Duration,
    /// How long `ListRemoteFolders` waits for the sizes when they have to be worked out again (300
    /// milliseconds): later they are told by a signal.
    pub totals_wait: Duration,
    /// The least time between two signals of what syncs (half a second).
    pub sync_signal_gap: Duration,
    /// How long a sync folder has to be quiet before the engine looks at it
    /// (`asya_drive_engine::Settings::open_quiet`); `None`: the engine's own choice.
    pub sync_quiet: Option<Duration>,
    /// How long a step that changes a sync folder waits for the engine to end before it is `Busy` (10
    /// seconds): well below what a D-Bus call waits for its answer.
    pub engine_end: Duration,
    /// How long a change that the user can still take back is held at the most
    /// (`asya_drive_ipc::types::UNDO_HOLD_LIMIT`).
    pub undo_hold: Duration,
    /// How long something that needs the user stands before a notification says so (5 seconds): what
    /// passes by itself is none.
    pub notice_after: Duration,
    /// How long the files that do not sync stay the same before a notification counts them (1 minute).
    pub notice_files_after: Duration,
    /// How long Microsoft may ask to wait before the account says so (1 minute).
    pub throttled_shown: Duration,
    /// How long Microsoft's own failures last before the account says so (10 minutes).
    pub provider_shown: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            refresh: Duration::from_secs(30 * 60),
            stale: Duration::from_secs(5 * 60),
            check_now_gap: Duration::from_secs(30),
            retry_min: Duration::from_secs(60),
            retry_max: Duration::from_secs(30 * 60),
            api_look: Duration::from_secs(20),
            throttled: Duration::from_secs(5 * 60),
            changes: Duration::from_secs(5 * 60),
            rest: Duration::from_secs(6 * 60 * 60),
            rest_gap: Duration::from_secs(5 * 60),
            tree_signal_gap: Duration::from_secs(1),
            totals_wait: Duration::from_millis(300),
            sync_signal_gap: Duration::from_millis(500),
            sync_quiet: None,
            engine_end: Duration::from_secs(10),
            undo_hold: Duration::from_secs(asya_drive_ipc::types::UNDO_HOLD_LIMIT.into()),
            notice_after: Duration::from_secs(5),
            notice_files_after: Duration::from_secs(60),
            throttled_shown: Duration::from_secs(60),
            provider_shown: Duration::from_secs(10 * 60),
        }
    }
}

/// Everything [`crate::Core::start`] needs.
pub struct Environment {
    /// The user's Secret Service.
    pub store: SecretStore,
    /// The browser sign-ins open.
    pub browser: Arc<dyn OpenBrowser>,
    /// Microsoft's endpoints.
    pub microsoft: Arc<dyn Microsoft>,
    /// The state folder ([`state_folder`]).
    pub state_folder: PathBuf,
    /// This computer.
    pub machine: Machine,
    /// How often things happen.
    pub timing: Timing,
}

impl std::fmt::Debug for Environment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Environment")
            .field("state_folder", &self.state_folder)
            .field("machine", &self.machine)
            .field("timing", &self.timing)
            .finish_non_exhaustive()
    }
}

/// The folder of an environment variable; what is no whole path counts as none.
fn folder_of(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// The state folder from the environment: `$XDG_STATE_HOME/asya-drive` when `XDG_STATE_HOME` is
/// an absolute path, otherwise `$HOME/.local/state/asya-drive` (the XDG base directory rules: a
/// relative path is ignored). `None` without either.
#[cfg(target_os = "linux")]
#[must_use]
pub fn state_folder() -> Option<PathBuf> {
    folder_of("XDG_STATE_HOME")
        .or_else(|| folder_of("HOME").map(|home| home.join(".local/state")))
        .map(|base| base.join("asya-drive"))
}

/// The state folder: `~/Library/Application Support/Asya Drive`. `None` without a home folder.
#[cfg(target_os = "macos")]
#[must_use]
pub fn state_folder() -> Option<PathBuf> {
    folder_of("HOME").map(|home| home.join("Library/Application Support/Asya Drive"))
}

/// The state folder: `%LOCALAPPDATA%\Asya Drive`, which stays on this computer when the user's settings go to
/// others. `None` without a folder for them.
#[cfg(windows)]
#[must_use]
pub fn state_folder() -> Option<PathBuf> {
    folder_of("LOCALAPPDATA")
        .or_else(|| folder_of("USERPROFILE").map(|home| home.join(r"AppData\Local")))
        .map(|base| base.join("Asya Drive"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    /// No sync folder may ever hold the state folder, so the two have to be told the same way.
    #[test]
    fn no_sync_folder_can_be_where_the_state_is() {
        let home = std::env::home_dir().unwrap();
        let places = Places::new(&home, |name| std::env::var_os(name), OsStr::new(""));
        let state = state_folder().unwrap();
        assert!(state.is_absolute());
        assert!(
            places.own.iter().any(|own| state.starts_with(own)),
            "{state:?} {:?}",
            places.own
        );
    }
}
