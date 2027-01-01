//! A daemon with made-up accounts: the real D-Bus interface (`asya_drive_ipc`'s server) over a
//! backend that does what a line of text tells it, so every state the account screens can meet
//! can be put on screen. Nothing it answers is about a real account.
//!
//! Used by `tests/accounts.rs` on a private bus, and by the program `examples/fake_daemon.rs`
//! in the desktop tests' containers, where `drive.py` sends the lines ([`FakeAccounts::command`]).

use std::{
    collections::{BTreeSet, HashMap},
    fs::File,
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use asya_drive_ipc::{
    About, Backend, BoxFuture, CallerPolicy, DaemonError, DaemonInterface, Event, NamedFiles,
    OwnedFile, Registration,
    types::{
        AbsentFolder, Access, AccountDetails, AccountKind, AccountProblem, AccountState,
        AccountStatus, AccountStorage, AccountSummary, ActivityEntry, ActivityKind, ActivityPage,
        AdoptResult, AlwaysKeptPage, Appearance, ChangeFilesAnswer, ChangeOutcome, ChangeResult,
        ChangeStep, ClientCheck, ClientDraft, ClientFileProblem, ClientIdProblem,
        ClientSecretProblem, Conflict, ConflictAnswer, ConflictPage, ConflictResult,
        ConflictTrouble, ConflictVersion, DiagnosticsFile, DiagnosticsPreview, Direction,
        DriveAdoption, Expiry, FilesAnswer, FilesHere, FilesMode, FilesNotOpened, FilesResult,
        FilesUnavailable, FolderCheck, FolderCheckResult, FolderProblem, FolderRefusal,
        FolderTreeStatus, FolderTreeSummary, FoundLibrary, FoundSite, FreedUp, GooglePage,
        InstallKind, IssueCount, IssueGroup, IssueItem, IssuePage, IssueSection, KeptVersion,
        LeavingWait, LibraryDetails, LibraryHere, LibraryShortcuts, LibrarySummary, LinkAnswer,
        LoginAnswer, NewVersion, NewVersionResult, Page, PermissionAccess, Phase, RemoteFolderPage,
        RemoteOtherPage, RenameResult, RequestedPage, SafetyStop, SecretStoreAvailability,
        SecretStoreState, Selection, SelectionAnswer, SelectionPreview, SelectionResult, Settings,
        SetupAnswer, SetupResult, ShowResult, SignInError, SignInStep, SignOutResult, SignOutStep,
        SiteLibraryPage, SitePage, SitesAccessAnswer, Space, StartAtLogin, StatusReason,
        StopAnswer, StopChoice, StopFile, StopFilePage, StopReason, StopSide, StopSort,
        StorageError, StorageLevel, SyncIssues, SyncProgress, SyncRootStatus, TellBy, Transfer,
        TrashProblem, TreeNotice, TreeProblem, WhenStoreUnreachable, Writing,
    },
};
use fake_files::{Files, FilesWish, OnDemand};
use fake_tree::FakeTree;
use tokio::sync::mpsc;
#[cfg(target_os = "linux")]
use zbus::Connection;
use zbus::names::OwnedUniqueName;

#[path = "fake_files.rs"]
mod fake_files;
#[path = "fake_tree.rs"]
mod fake_tree;

/// The built-in client id the fake names; not the real one.
pub const BUILT_IN: &str = "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f";

/// The client a Google account signs in with; made up.
pub const GOOGLE_CLIENT: &str = "123456789012-madeup.apps.googleusercontent.com";

/// What every client ID of Google's ends with.
const GOOGLE_END: &str = ".apps.googleusercontent.com";

/// What the `state` in each sign-in address is: a test looks for it where it must not be.
pub const SECRET_STATE: &str = "fakestatesecret";

const GIB: u64 = 1 << 30;
const MIB: u64 = 1 << 20;

/// The token every check gives; no account takes another.
const CHECK_TOKEN: &str = "c4ec4ec4ec4ec4ec4ec4ec4ec4ec4ec4";

#[derive(Debug, Clone)]
struct Account {
    summary: AccountSummary,
    /// The status, but for what the summary says.
    status: AccountStatus,
    root: SyncRootStatus,
    progress: SyncProgress,
    activity: Vec<ActivityEntry>,
    issues: Vec<Issues>,
    /// Whether nothing has synced it since the daemon started.
    issues_unknown: bool,
    /// The files that changed in two places, the newest first.
    conflicts: Vec<Conflict>,
    /// How many more there are whose files are not found.
    not_found: u64,
    /// What keeps the choices about them from being done.
    conflicts_wait: Option<LeavingWait>,
    stops: Vec<SafetyStop>,
    storage: AccountStorage,
    details: AccountDetails,
    problem: AccountProblem,
    /// How its files are kept.
    files: Files,
    /// For a library: whose it is. It is listed with the libraries, and not with the accounts.
    library: Option<LibraryOf>,
}

/// What makes a row a `SharePoint` library of an account.
#[derive(Debug, Clone)]
struct LibraryOf {
    /// The account's id.
    account: String,
    site: String,
    library: String,
}

/// The sites an account follows: the name, the last part of the address and the libraries. All made up.
const SITES: [(&str, &str, &[&str]); 4] = [
    ("Design", "Design", &["Documents"]),
    ("Finance", "Finance", &["Documents", "Invoices", "Reports"]),
    ("Marketing", "Marketing", &["Documents"]),
    ("Product team", "ProductTeam", &["Documents"]),
];

/// The address of `site`, and of its library `library`.
fn site_address(site: &str, library: Option<&str>) -> String {
    let path = SITES
        .iter()
        .find(|known| known.0 == site)
        .map_or(site, |known| known.1);
    let site = format!("https://contoso.sharepoint.com/sites/{path}");
    match library {
        Some("Documents") => format!("{site}/Shared%20Documents"),
        Some(library) => format!("{site}/{library}"),
        None => site,
    }
}

/// The files of one group: numbers `from` to `to`, each in it since `since` and as many seconds.
#[derive(Debug, Clone)]
struct Issues {
    group: IssueGroup,
    section: IssueSection,
    from: u32,
    to: u32,
    /// Those of them that left it one by one.
    gone: BTreeSet<u32>,
    since: i64,
    /// The user has not said that these are read.
    news: bool,
}

impl Issues {
    fn count(&self) -> IssueCount {
        IssueCount {
            group: self.group,
            section: self.section,
            count: u64::try_from(self.numbers().count()).unwrap_or(u64::MAX),
            oldest_at: Some(self.since + i64::from(self.from)),
            newest_at: Some(self.since + i64::from(self.to) - 1),
            retry_at: (self.group == IssueGroup::TryLater).then(|| now() + 3600),
            news: self.news,
        }
    }

    /// They are only looked at: nothing of them is left to sync.
    fn is_review(&self) -> bool {
        matches!(
            self.group,
            IssueGroup::LinkDeleted
                | IssueGroup::LinkInTrash
                | IssueGroup::LeftDrive
                | IssueGroup::Overtaken
                | IssueGroup::TookAlong
                | IssueGroup::ChangedInTrash
        )
    }

    /// The files that are in it.
    fn numbers(&self) -> impl Iterator<Item = u32> + '_ {
        (self.from..self.to).filter(|number| !self.gone.contains(number))
    }

    /// What names file `number` on the drive.
    fn drive_id(number: u32) -> String {
        format!("made-up-{number:08}")
    }

    /// Takes the files with these ids on the drive out of it; how many of them were in it.
    fn take_out(&mut self, items: &[String]) -> u32 {
        let taken: Vec<u32> = items
            .iter()
            .filter_map(|item| item.strip_prefix("made-up-")?.parse().ok())
            .filter(|number| (self.from..self.to).contains(number))
            .collect();
        let taken = taken
            .into_iter()
            .filter(|number| self.gone.insert(*number))
            .count();
        u32::try_from(taken).unwrap_or(u32::MAX)
    }

    fn item(&self, number: u32) -> IssueItem {
        let trashed = self.group == IssueGroup::ChangedInTrash;
        IssueItem {
            id: format!("{number:08}"),
            // What never left this computer has none.
            item: (!matches!(
                self.group,
                IssueGroup::RenameHere
                    | IssueGroup::LikeUnsynced
                    | IssueGroup::OnlyHere
                    | IssueGroup::StaysHere
            ))
            .then(|| Self::drive_id(number)),
            name: format!("Letter {number}.txt"),
            folder: "Documents/Letters".to_owned(),
            reason: None,
            same_name: None,
            detail: match self.group {
                IssueGroup::Refused => Some(format!("HTTP status: 400\nmade up for file {number}")),
                IssueGroup::ChangedInTrash => Some(format!(
                    "changed as it was moved\nmade up for file {number}"
                )),
                _ => None,
            },
            trashed: trashed.then(|| format!("/srv/example/.Trash-1000/files/Letter {number}.txt")),
            local: !matches!(
                self.group,
                IssueGroup::RenameThere
                    | IssueGroup::NotSupported
                    | IssueGroup::NoPlace
                    | IssueGroup::LinkDeleted
                    | IssueGroup::NotOffered
                    | IssueGroup::HiddenContents
                    | IssueGroup::TookAlong
            ),
            since: self.since + i64::from(number),
            retry_at: None,
        }
    }
}

/// File `number` of a safety stop.
fn stop_file(number: u64) -> StopFile {
    StopFile {
        name: format!("Photo {number:05}.jpg"),
        folder: "Photos/Summer".to_owned(),
        size: Some(3 * MIB + number),
        online_only: Some(false),
    }
}

/// What a new sign-in does.
#[derive(Debug, Clone)]
enum SignInPlan {
    /// Sends these steps and stays there.
    Steps(Vec<SignInStep>),
    /// The call itself is refused.
    Refuse(DaemonError),
}

/// What a new sign-out does.
#[derive(Debug, Clone)]
enum SignOutPlan {
    Finish(SignOutResult, Option<StatusReason>, Option<String>),
    Keyring,
    Refuse(DaemonError),
}

#[derive(Debug)]
struct SignIn {
    id: String,
    to: OwnedUniqueName,
    /// The account signed in again; `None` for a new one.
    account: Option<String>,
    /// It is at Google.
    google: bool,
    /// The client the account has once this ends well.
    client: Option<String>,
    /// The draft it came from, which is gone once the client is the account's.
    draft: Option<String>,
}

/// What the user wants of conflicts.
#[derive(Debug, Clone)]
enum Decision {
    Keep(u64, KeptVersion),
    Both(Vec<u64>),
}

/// A choice about conflicts that waits.
#[derive(Debug)]
struct Deciding {
    to: OwnedUniqueName,
    id: String,
    account: String,
    decision: Decision,
}

#[derive(Debug)]
struct State {
    accounts: Vec<Account>,
    /// The choices about conflicts that wait, the oldest first.
    deciding: Vec<Deciding>,
    /// Why the next ones are not taken.
    not_decided: Option<ConflictResult>,
    /// An answer to a safety stop is carried out only when the test says so.
    answers_last: bool,
    /// `ListAccounts` fails with this.
    list_error: Option<String>,
    next_id: u32,
    /// What accounts can be added of.
    providers: Vec<(String, String)>,
    /// The clients kept for the window: a draft's id and its client ID.
    drafts: HashMap<String, String>,
    /// What came last through a descriptor, read whole.
    received: String,
    /// The reports that can be saved, by their ids; the last two, as the daemon keeps them.
    reports: Vec<String>,
    /// How many lines the log of a report has.
    log_lines: usize,
    sign_in_plan: SignInPlan,
    sign_out_plan: SignOutPlan,
    sign_ins: Vec<SignIn>,
    sign_outs: HashMap<String, (OwnedUniqueName, String)>,
    /// Every call, as "Member(arguments)".
    calls: Vec<String>,
    /// What a look at a folder finds, but for its path.
    check: FolderCheck,
    /// How finishing a setup and the ways out of a problem end.
    setup: SetupResult,
    /// How showing something in the file manager ends.
    shows: ShowResult,
    settings: Settings,
    /// What the next requests to start at login end with; `None` when each is done.
    login_answer: Option<LoginAnswer>,
    /// The page a notification asks for, until a window takes it.
    page: RequestedPage,
    /// OneDrive was listed whole: its size is known.
    listed: bool,
    /// Its folders.
    tree: FakeTree,
    /// Files on demand of all accounts.
    on_demand: OnDemand,
    /// The package it came in, and when it was released.
    build: (InstallKind, Option<i64>),
    /// What a check for a newer version finds.
    new_version: NewVersion,
    /// Members that never answer.
    hung: Vec<String>,
    /// Members that do what they are asked at once, but whose answers wait.
    delayed: Vec<String>,
    /// Members that answer with an error.
    failing: Vec<String>,
    /// Members that are at work and answer so.
    busy: Vec<String>,
}

/// The backend; see the module's documentation.
#[derive(Debug)]
pub struct FakeAccounts {
    state: Mutex<State>,
    events: mpsc::UnboundedSender<Event>,
}

/// The served fake. Dropping it closes its connection: the daemon is gone.
#[derive(Debug)]
pub struct Served {
    pub backend: Arc<FakeAccounts>,
    #[cfg(target_os = "linux")]
    connection: Connection,
    sender: tokio::task::JoinHandle<()>,
    #[cfg(target_os = "linux")]
    _registration: Registration,
}

impl Drop for Served {
    fn drop(&mut self) {
        self.sender.abort();
        // A call that still waits would keep the connection, and with it the daemon's name.
        let mut state = self.backend.state();
        state.hung.clear();
        state.delayed.clear();
    }
}

impl Served {
    /// The connection the fake is served on.
    #[cfg(target_os = "linux")]
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Ends the fake now, whatever calls still wait: the name is free for the next one as this returns.
    ///
    /// # Errors
    ///
    /// When the bus does not answer.
    #[cfg(target_os = "linux")]
    #[allow(
        dead_code,
        reason = "not every test program that includes this file ends it itself"
    )]
    pub async fn end(self) -> Result<(), zbus::Error> {
        let connection = self.connection.clone();
        connection.release_name(asya_drive_ipc::BUS_NAME).await?;
        drop(self);
        connection.close().await
    }
}

/// Serves a fake with no accounts on `connection`, for callers whose program is one of `own`.
///
/// # Errors
///
/// When the object cannot be served or the name is taken.
#[cfg(target_os = "linux")]
pub async fn serve(
    connection: Connection,
    version: &str,
    own: impl IntoIterator<Item = PathBuf>,
) -> Result<Served, asya_drive_ipc::Error> {
    let (backend, interface, mut sent) = made(version, own);
    let to = connection.clone();
    let sender = tokio::spawn(async move {
        while let Some(event) = sent.recv().await {
            // Fails when the connection closed, as the test ends.
            let _ = asya_drive_ipc::emit(&to, event).await;
        }
    });
    let registration = asya_drive_ipc::serve(&connection, interface).await?;
    Ok(Served {
        backend,
        connection,
        sender,
        _registration: registration,
    })
}

/// Serves a fake with no accounts at `place`, for callers whose program is one of `own`.
///
/// # Errors
///
/// When another has the place.
#[cfg(not(target_os = "linux"))]
pub async fn serve(
    place: &asya_drive_ipc::Place,
    version: &str,
    own: impl IntoIterator<Item = PathBuf>,
) -> Result<Served, asya_drive_ipc::Error> {
    let (backend, interface, mut sent) = made(version, own);
    let registration: Registration = asya_drive_ipc::serve(place, interface).await?;
    // It serves until it is dropped, with the fake.
    let sender = tokio::spawn(async move {
        while let Some(event) = sent.recv().await {
            registration.emit(&event);
        }
    });
    Ok(Served { backend, sender })
}

/// The fake, the interface over it, and what it tells.
fn made(
    version: &str,
    own: impl IntoIterator<Item = PathBuf>,
) -> (
    Arc<FakeAccounts>,
    DaemonInterface,
    mpsc::UnboundedReceiver<Event>,
) {
    let (events, sent) = mpsc::unbounded_channel();
    let backend = Arc::new(FakeAccounts {
        state: Mutex::new(State {
            accounts: Vec::new(),
            deciding: Vec::new(),
            not_decided: None,
            answers_last: false,
            list_error: None,
            next_id: 1,
            providers: providers("one").unwrap_or_default(),
            drafts: HashMap::new(),
            received: String::new(),
            reports: Vec::new(),
            log_lines: 3,
            sign_in_plan: SignInPlan::Steps(vec![SignInStep::CheckingStore, opened()]),
            sign_out_plan: SignOutPlan::Finish(SignOutResult::Ok, None, None),
            sign_ins: Vec::new(),
            sign_outs: HashMap::new(),
            calls: Vec::new(),
            check: check("new").unwrap_or_else(|_| FolderCheck::new(FolderCheckResult::New)),
            setup: SetupResult::Ok,
            shows: ShowResult::Shown,
            settings: Settings {
                start_at_login: StartAtLogin {
                    on: Some(false),
                    ..StartAtLogin::default()
                },
                show_tray: true,
                tray_available: Some(true),
                appearance: Appearance::System,
                pause_on_metered: true,
                metered: Some(false),
            },
            login_answer: None,
            page: RequestedPage::default(),
            listed: true,
            tree: FakeTree::new(),
            on_demand: OnDemand::new(),
            build: (InstallKind::Source, None),
            new_version: NewVersion::new(NewVersionResult::None),
            hung: Vec::new(),
            delayed: Vec::new(),
            failing: Vec::new(),
            busy: Vec::new(),
        }),
        events,
    });
    let interface = DaemonInterface::new(
        About {
            version: version.to_owned(),
            redirect_uri: "http://localhost".to_owned(),
        },
        Arc::clone(&backend) as Arc<dyn Backend>,
        CallerPolicy::trusting(own),
    );
    (backend, interface, sent)
}

fn opened() -> SignInStep {
    SignInStep::BrowserOpened {
        host: "login.microsoftonline.com".to_owned(),
    }
}

/// What accounts can be added of: `one`, `two`, or `three` with one that no window knows.
fn providers(how: &str) -> Result<Vec<(String, String)>, String> {
    let all = [
        ("onedrive", "OneDrive"),
        ("google", "Google Drive"),
        ("something_new", "Something new"),
    ];
    let count = match how {
        "one" => 1,
        "two" => 2,
        "three" => 3,
        _ => return Err(format!("no such providers: {how}")),
    };
    Ok(all
        .into_iter()
        .take(count)
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .collect())
}

/// Everything in `file`, from its start, as the daemon reads it.
fn read_whole(file: OwnedFile) -> String {
    let mut file = File::from(file);
    let mut text = String::new();
    // A pipe has none, and is read as it comes.
    let _ = file.seek(SeekFrom::Start(0));
    if file.read_to_string(&mut text).is_err() {
        text.clear();
    }
    text
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| i64::try_from(since.as_secs()).unwrap_or(0))
}

/// The value a serde name names, as on the bus.
fn named<T: wire_names::Named>(name: &str) -> Result<T, String> {
    T::from_name(name).ok_or_else(|| format!("no such value: {name}"))
}

/// The names of the interface's choices, as the bus writes them.
mod wire_names {
    use super::{
        AccountState, Appearance, ConflictResult, Expiry, FilesUnavailable, FolderProblem,
        FolderRefusal, IssueGroup, IssueSection, LoginAnswer, Page, Phase, SetupResult, ShowResult,
        SignOutResult, StatusReason, StopReason, StopSide, StorageLevel, TreeNotice, TreeProblem,
    };
    use asya_drive_ipc::types::{FilesWait, NotOpenedReason, PathRefusal, WhenOpenedResult};

    pub(super) trait Named: Sized {
        fn from_name(name: &str) -> Option<Self>;
    }

    macro_rules! named {
        ($type:ident { $($name:literal => $variant:ident),* $(,)? }) => {
            impl Named for $type {
                fn from_name(name: &str) -> Option<Self> {
                    match name { $($name => Some(Self::$variant),)* _ => None }
                }
            }
        };
    }

    named!(AccountState {
        "setup_not_finished" => SetupNotFinished,
        "signed_out" => SignedOut,
        "keyring_locked" => KeyringLocked,
        "secret_store_missing" => SecretStoreMissing,
        "no_default_keyring" => NoDefaultKeyring,
        "drive_replaced" => DriveReplaced,
        "safety_stop" => SafetyStop,
        "database_newer" => DatabaseNewer,
        "database" => Database,
        "setup_again" => SetupAgain,
        "folder_problem" => FolderProblem,
        "disk_full" => DiskFull,
        "waiting" => Waiting,
        "paused" => Paused,
        "metered" => Metered,
        "offline" => Offline,
        "getting_ready" => GettingReady,
        "syncing" => Syncing,
        "up_to_date" => UpToDate,
        "files_unavailable" => FilesUnavailable,
        "moving_files" => MovingFiles,
        "unknown" => Unknown,
    });
    named!(FilesUnavailable {
        "no_fuse" => NoFuse,
        "not_allowed" => NotAllowed,
        "place_taken" => PlaceTaken,
        "turned_off" => TurnedOff,
        "system" => System,
    });
    named!(WhenOpenedResult {
        "possible" => Possible,
        "flatpak" => Flatpak,
        "no_fuse" => NoFuse,
        "not_allowed" => NotAllowed,
        "file_system" => FileSystem,
        "not_ntfs" => NotNtfs,
        "windows_too_old" => WindowsTooOld,
        "mac_build" => MacBuild,
        "folder_in_use" => FolderInUse,
        "unknown" => Unknown,
    });
    named!(FilesWait {
        "offline" => Offline,
        "paused" => Paused,
        "signed_out" => SignedOut,
        "space" => Space,
    });
    named!(PathRefusal {
        "outside" => Outside,
        "not_synced" => NotSynced,
        "covered_by" => CoveredBy,
        "always_kept" => AlwaysKept,
        "not_found" => NotFound,
    });
    named!(NotOpenedReason {
        "offline" => Offline,
        "no_space" => NoSpace,
        "signed_out" => SignedOut,
        "password_store" => PasswordStore,
        "throttled" => Throttled,
        "gone" => Gone,
        "changed" => Changed,
        "no_permission" => NoPermission,
        "malware" => Malware,
        "incomplete" => Incomplete,
        "disk" => Disk,
        "failed" => Failed,
    });
    named!(Expiry {
        "time_limit" => TimeLimit,
        "testing_or_time_limit" => TestingOrTimeLimit,
        "testing_or_taken_back" => TestingOrTakenBack,
    });
    named!(IssueGroup {
        "online_unknown" => OnlineUnknown,
        "online_gone" => OnlineGone,
        "rename_here" => RenameHere,
        "rename_there" => RenameThere,
        "name_taken_here" => NameTakenHere,
        "like_unsynced" => LikeUnsynced,
        "only_here" => OnlyHere,
        "stays_here" => StaysHere,
        "not_compared" => NotCompared,
        "overtaken" => Overtaken,
        "maybe_overtaken" => MaybeOvertaken,
        "took_along" => TookAlong,
        "link_deleted" => LinkDeleted,
        "link_in_trash" => LinkInTrash,
        "left_drive" => LeftDrive,
        "not_offered" => NotOffered,
        "hidden_contents" => HiddenContents,
        "several_folders" => SeveralFolders,
        "link_copy" => LinkCopy,
        "documents" => Documents,
        "encrypted" => Encrypted,
        "unreadable" => Unreadable,
        "too_large" => TooLarge,
        "no_permission" => NoPermission,
        "upload_permission" => UploadPermission,
        "refused" => Refused,
        "not_as_listed" => NotAsListed,
        "still_here" => StillHere,
        "changed_in_trash" => ChangedInTrash,
        "in_use" => InUse,
        "locked" => Locked,
        "try_later" => TryLater,
        "quota" => Quota,
        "live_photo" => LivePhoto,
        "as_served" => AsServed,
        "not_supported" => NotSupported,
        "no_place" => NoPlace,
        "links" => Links,
        "special" => Special,
        "other_disk" => OtherDisk,
    });
    named!(IssueSection {
        "fix" => Fix,
        "waiting" => Waiting,
        "info" => Info,
    });
    named!(StopSide {
        "local" => Local,
        "remote" => Remote,
    });
    named!(StopReason {
        "limit" => Limit,
        "looks_empty" => LooksEmpty,
    });
    named!(Phase {
        "listing" => Listing,
        "scanning" => Scanning,
        "comparing" => Comparing,
    });
    named!(FolderProblem {
        "missing" => Missing,
        "disk_not_connected" => DiskNotConnected,
        "replaced" => Replaced,
        "other_time" => OtherTime,
        "emptied" => Emptied,
        "unmarked" => Unmarked,
        "others_can_write" => OthersCanWrite,
        "unreadable" => Unreadable,
        "read_only" => ReadOnly,
        "unknown" => Unknown,
    });
    named!(TreeProblem {
        "throttled" => Throttled,
        "provider" => Provider,
        "drive_not_found" => DriveNotFound,
        "api_not_enabled" => ApiNotEnabled,
        "provider_not_offered" => ProviderNotOffered,
        "changes_unreadable" => ChangesUnreadable,
        "listed_too_often" => ListedTooOften,
        "unknown" => Unknown,
    });
    named!(TreeNotice {
        "replaced" => Replaced,
        "lost" => Lost,
        "exchanged" => Exchanged,
    });
    named!(SetupResult {
        "ok" => Ok,
        "changed" => Changed,
        "not_offered" => NotOffered,
        "failed" => Failed,
        "unknown" => Unknown,
    });
    named!(ShowResult {
        "shown" => Shown,
        "gone" => Gone,
        "unreadable" => Unreadable,
        "cancelled" => Cancelled,
        "timed_out" => TimedOut,
        "failed" => Failed,
    });
    named!(FolderRefusal {
        "not_full_path" => NotFullPath,
        "unusable_path" => UnusablePath,
        "outside_sandbox" => OutsideSandbox,
        "home" => Home,
        "hidden" => Hidden,
        "already_synced" => AlreadySynced,
        "remote_file_system" => RemoteFileSystem,
        "no_trash" => NoTrash,
        "not_writable" => NotWritable,
    });
    named!(StatusReason {
        "ended" => Ended,
        "expired" => Expired,
        "account_mismatch" => AccountMismatch,
        "missing" => Missing,
        "admin_consent_required" => AdminConsentRequired,
        "blocked_by_policy" => BlockedByPolicy,
        "permissions_not_granted" => PermissionsNotGranted,
        "client_refused" => ClientRefused,
        "not_running" => NotRunning,
        "not_answering" => NotAnswering,
        "no_encryption" => NoEncryption,
        "unknown" => Unknown,
    });
    named!(Appearance {
        "system" => System,
        "light" => Light,
        "dark" => Dark,
        "unknown" => Unknown,
    });
    named!(LoginAnswer {
        "asking" => Asking,
        "denied" => Denied,
        "unanswered" => Unanswered,
        "not_turned_off" => NotTurnedOff,
        "on_for_everyone" => OnForEveryone,
        "masked" => Masked,
        "no_systemd" => NoSystemd,
        "not_installed" => NotInstalled,
        "no_effect" => NoEffect,
        "failed" => Failed,
        "unknown" => Unknown,
    });
    named!(Page {
        "welcome" => Welcome,
        "add_account" => AddAccount,
        "account" => Account,
        "settings" => Settings,
        "safety_stop" => SafetyStop,
        "files" => Files,
        "activity" => Activity,
        "conflicts" => Conflicts,
        "choose_folders" => ChooseFolders,
    });
    named!(ConflictResult {
        "changed" => Changed,
        "not_offered" => NotOffered,
        "under_way" => UnderWay,
        "folder_problem" => FolderProblem,
        "safety_stop" => SafetyStop,
        "setting_up" => SettingUp,
        "drive_replaced" => DriveReplaced,
        "unknown" => Unknown,
    });
    named!(StorageLevel {
        "normal" => Normal,
        "nearly_full" => NearlyFull,
        "full" => Full,
        "over" => Over,
        "no_limit" => NoLimit,
    });
    named!(SignOutResult {
        "ok" => Ok,
        "keyring_still_locked" => KeyringStillLocked,
        "no_secret_store" => NoSecretStore,
        "no_default_keyring" => NoDefaultKeyring,
        "cancelled" => Cancelled,
        "failed" => Failed,
        "unknown" => Unknown,
    });
}

fn storage(what: &str, before: &AccountStorage) -> Result<AccountStorage, String> {
    let checked = |used, total, level| AccountStorage {
        used: Some(used),
        total,
        level,
        updated_at: Some(now()),
        checking: false,
        last_error: None,
        used_in_drive: None,
        used_in_trash: None,
    };
    let failed = |error| AccountStorage {
        updated_at: before.updated_at.map(|_| now() - 7200),
        checking: false,
        last_error: Some(error),
        ..before.clone()
    };
    Ok(match what {
        "normal" => checked(312 * GIB, Some(1024 * GIB), StorageLevel::Normal),
        "nearly_full" => checked(48 * GIB / 10, Some(5 * GIB), StorageLevel::NearlyFull),
        "full" => checked(5 * GIB, Some(5 * GIB), StorageLevel::Full),
        "over" => checked(7 * GIB, Some(5 * GIB), StorageLevel::Over),
        "no_limit" => checked(9 * GIB, None, StorageLevel::NoLimit),
        "never" => AccountStorage {
            used: None,
            total: None,
            level: StorageLevel::Unknown,
            updated_at: None,
            checking: false,
            last_error: None,
            used_in_drive: None,
            used_in_trash: None,
        },
        "checking" => AccountStorage {
            checking: true,
            ..before.clone()
        },
        "offline" => failed(StorageError::Offline),
        "provider" => failed(StorageError::Provider),
        "throttled" => failed(StorageError::Throttled),
        "needs_sign_in" => failed(StorageError::NeedsSignIn),
        other => return Err(format!("no such storage: {other}")),
    })
}

/// What a look at a folder finds, by name; the path is the caller's.
fn check(what: &str) -> Result<FolderCheck, String> {
    let usable = |result| FolderCheck {
        free_bytes: Some(200 * GIB),
        disk_bytes: Some(500 * GIB),
        needed_bytes: Some(12 * GIB),
        space: Some(Space::Fits),
        check_token: Some(CHECK_TOKEN.to_owned()),
        ..FolderCheck::new(result)
    };
    let holds = |files| FolderCheck {
        files: Some(files),
        folders: Some(3),
        ..usable(FolderCheckResult::Holds)
    };
    Ok(match what {
        "new" => usable(FolderCheckResult::New),
        "empty" => usable(FolderCheckResult::Empty),
        "holds" => holds(1204),
        "holds_folders" => holds(0),
        "same" => usable(FolderCheckResult::Same),
        "link" => FolderCheck {
            link_to: Some("/mnt/disk/OneDrive".to_owned()),
            ..usable(FolderCheckResult::Empty)
        },
        "tight" => FolderCheck {
            needed_bytes: Some(190 * GIB),
            space: Some(Space::Tight),
            ..usable(FolderCheckResult::New)
        },
        "too_small" => FolderCheck {
            needed_bytes: Some(900 * GIB),
            space: Some(Space::TooSmall),
            ..usable(FolderCheckResult::New)
        },
        "failed" => FolderCheck {
            details: Some("Input/output error (os error 5)".to_owned()),
            ..FolderCheck::new(FolderCheckResult::Failed)
        },
        reason => FolderCheck {
            account_name: (reason == "already_synced").then(|| "Work".to_owned()),
            file_system: (reason == "remote_file_system").then(|| "nfs4".to_owned()),
            command: ["no_trash", "outside_sandbox"].contains(&reason).then(|| {
                "sudo install -d -m 700 -o 1000 -g 1000 '/mnt/disk/.Trash-1000'".to_owned()
            }),
            ..FolderCheck::refused(named(reason)?)
        },
    })
}

/// `count` files on their way with `left` MiB to go, as the real daemon lists them.
fn progress(count: u64, left: u64) -> SyncProgress {
    let listed = count.min(50);
    SyncProgress {
        downloading: count,
        bytes_left: left * MIB,
        synced_files: Some(1000),
        total_files: Some(1000 + count),
        transfers: (0..listed)
            .map(|n| Transfer {
                name: format!("Report {n}.pdf"),
                folder: "Documents".to_owned(),
                direction: Direction::Download,
                done: if n < 2 { 12 * MIB } else { 0 },
                size: Some(48 * MIB),
                queued: n >= 2,
                fetch: None,
                opened_by: None,
            })
            .collect(),
        more_transfers: count - listed,
        ..SyncProgress::default()
    }
}

/// `count` things done, the newest first, of every kind in turn.
fn activity(count: u64) -> Vec<ActivityEntry> {
    let kinds = [
        ActivityKind::Downloaded,
        ActivityKind::Updated,
        ActivityKind::Moved,
        ActivityKind::Trashed,
        ActivityKind::KeptBoth,
        ActivityKind::FolderAdded,
        ActivityKind::Uploaded,
        ActivityKind::UpdatedThere,
        ActivityKind::FolderAddedThere,
        ActivityKind::MovedThere,
        ActivityKind::Recycled,
    ];
    (1..=count)
        .rev()
        .zip(kinds.into_iter().cycle())
        .map(|(id, kind)| ActivityEntry {
            id,
            kind,
            name: Some(format!("Notes {id}.txt")),
            folder: "Documents/Projects".to_owned(),
            count: 1,
            at: now() - 60 * i64::try_from(count - id).unwrap_or(0),
            moved_from: matches!(kind, ActivityKind::Moved | ActivityKind::MovedThere)
                .then(|| "Inbox/Notes.txt".to_owned()),
            other_name: (kind == ActivityKind::KeptBoth).then(|| "Notes (kept).txt".to_owned()),
            opened_by: None,
        })
        .collect()
}

/// An ordinary morning, newest first.
fn example_activity() -> Vec<ActivityEntry> {
    entries(&[
        (ActivityKind::Downloaded, "Budget 2027.xlsx", "Documents", 1),
        (ActivityKind::Uploaded, "Boat trip.jpg", "Photos/Summer", 4),
        (
            ActivityKind::Updated,
            "Travel plan.docx",
            "Documents/Lisbon",
            12,
        ),
        (ActivityKind::FolderAddedThere, "Lisbon", "Documents", 38),
        (
            ActivityKind::Uploaded,
            "Invoice March.pdf",
            "Documents/Taxes",
            65,
        ),
        (
            ActivityKind::Trashed,
            "Old draft.odt",
            "Documents/Letters",
            130,
        ),
        (ActivityKind::Downloaded, "Recipe book.pdf", "Kitchen", 185),
    ])
}

/// The same for a library that a team shares.
fn team_activity() -> Vec<ActivityEntry> {
    use ActivityKind::{Downloaded, FolderAddedThere, Trashed, Updated, Uploaded};
    entries(&[
        (Downloaded, "Campaign plan.docx", "Spring campaign", 1),
        (Uploaded, "Poster draft.png", "Spring campaign/Posters", 4),
        (Updated, "Budget 2027.xlsx", "Planning", 12),
        (FolderAddedThere, "Posters", "Spring campaign", 38),
        (Uploaded, "Press list.xlsx", "Press", 65),
        (Trashed, "Old logo.svg", "Brand", 130),
        (Downloaded, "Brand guide.pdf", "Brand", 185),
    ])
}

/// What changed, the newest first: the kind, the name, the folder and how many minutes ago.
fn entries(what: &[(ActivityKind, &str, &str, i64)]) -> Vec<ActivityEntry> {
    what.iter()
        .zip((1..=7).rev())
        .map(|(&(kind, name, folder, minutes), id)| ActivityEntry {
            id,
            kind,
            name: Some(name.to_owned()),
            folder: folder.to_owned(),
            count: 1,
            at: now() - 60 * minutes,
            moved_from: None,
            other_name: None,
            opened_by: None,
        })
        .collect()
}

/// The error a code names, with every field the code carries.
fn sign_in_error(code: &str, reason: Option<&str>) -> Result<SignInError, String> {
    let mut error = SignInError {
        code: code.to_owned(),
        details: format!(
            "Asya Drive error: {code}\nHTTP status: 400\nThe service said: made up for a test"
        ),
        reason: reason.map(named).transpose()?,
        ..SignInError::default()
    };
    match code {
        "admin_consent_required" => {
            error.organisation = Some("Example University".to_owned());
            error.admin_consent_address = Some(format!(
                "https://login.microsoftonline.com/{BUILT_IN}/adminconsent?client_id={BUILT_IN}"
            ));
        }
        "throttled" => error.retry_at = Some(now() + 3600),
        "permissions_not_granted" => error.missing = Some(vec!["Files.ReadWrite.All".to_owned()]),
        "different_account" => error.other_email = Some("someone.else@example.com".to_owned()),
        "no_drive" => error.email = Some("sam@example.edu".to_owned()),
        _ => {}
    }
    Ok(error)
}

fn refusal(kind: &str) -> Option<DaemonError> {
    let message = "made up for a test".to_owned();
    Some(match kind {
        "busy" => DaemonError::Busy(message),
        "unknown_client" => DaemonError::UnknownClient(message),
        "too_many_accounts" => DaemonError::TooManyAccounts(message),
        "too_many_sign_ins" => DaemonError::TooManySignIns(message),
        "refused_failed" => DaemonError::Failed(message),
        "not_allowed" => DaemonError::NotAllowed(message),
        _ => return None,
    })
}

/// Conflict number `number`; every third is directly in the drive.
fn conflict(number: u64) -> Conflict {
    let version = |name: String, size| ConflictVersion {
        folder: if number.is_multiple_of(3) {
            String::new()
        } else {
            "Notes/Kitchen".to_owned()
        },
        name,
        size,
        modified_at: now() - 3600,
    };
    Conflict {
        id: number,
        generation: format!("g{number}"),
        remote: version(format!("Recipes {number}.md"), 12 << 10),
        local: version(
            format!("Recipes {number} (conflict, laptop, 2026-12-15).md"),
            14 << 10,
        ),
        uploaded: true,
        happened_at: now() - 600,
        offers: vec![KeptVersion::Remote, KeptVersion::Local],
        under_way: None,
        trouble: None,
    }
}

/// The moment so many days ago, for a command that may leave it out.
fn days_ago(days: &[&str]) -> Result<Option<i64>, String> {
    let days = days.first().map(|days| number(days)).transpose()?;
    Ok(days.map(|days| now().saturating_sub_unsigned(days.saturating_mul(86_400))))
}

/// What the command `new-version RESULT REST…` makes a check find.
fn new_version(result: &str, rest: &[&str]) -> Result<NewVersion, String> {
    let of = NewVersion::new;
    let version = rest.first().map(|version| (*version).to_owned());
    Ok(match result {
        "newer" => NewVersion {
            version,
            released_at: days_ago(rest.get(1..).unwrap_or_default())?,
            ..of(NewVersionResult::Newer)
        },
        "newest" => NewVersion {
            version,
            ..of(NewVersionResult::Newest)
        },
        "ahead" => NewVersion {
            version,
            ..of(NewVersionResult::Ahead)
        },
        "limited" => NewVersion {
            retry_at: rest
                .first()
                .map(|minutes| number(minutes))
                .transpose()?
                .map(|minutes| now().saturating_add_unsigned(minutes.saturating_mul(60))),
            ..of(NewVersionResult::Limited)
        },
        "failed" => NewVersion {
            details: (!rest.is_empty()).then(|| rest.join(" ")),
            ..of(NewVersionResult::Failed)
        },
        "none" => of(NewVersionResult::None),
        "offline" => of(NewVersionResult::Offline),
        "cancelled" => of(NewVersionResult::Cancelled),
        "unknown" => of(NewVersionResult::Unknown),
        _ => return Err(format!("no such result: {result}")),
    })
}

fn waiting_for(wait: &str) -> Result<LeavingWait, String> {
    Ok(match wait {
        "offline" => LeavingWait::Offline,
        "paused" => LeavingWait::Paused,
        "quota" => LeavingWait::Quota,
        "signed_out" => LeavingWait::SignedOut,
        "trash" => LeavingWait::Trash,
        "stop_answer" => LeavingWait::StopAnswer,
        _ => return Err(format!("no such wait: {wait}")),
    })
}

impl Decision {
    /// The conflicts it is about.
    fn ids(&self) -> Vec<u64> {
        match self {
            Self::Keep(id, _) => vec![*id],
            Self::Both(ids) => ids.clone(),
        }
    }
}

impl State {
    /// The ids of the accounts.
    fn ids(&self) -> Vec<String> {
        self.accounts
            .iter()
            .map(|account| account.summary.id.clone())
            .collect()
    }

    fn id(&mut self) -> String {
        let id = format!("{:032x}", self.next_id);
        self.next_id += 1;
        id
    }

    /// Whether the account `id` is one of Google's.
    fn is_google(&self, id: &str) -> bool {
        self.accounts
            .iter()
            .any(|known| known.summary.id == id && known.summary.provider == "google")
    }

    /// Keeps a client for the window; its draft's id.
    fn keep(&mut self, client_id: &str) -> String {
        let id = self.id();
        self.drafts.insert(id.clone(), client_id.to_owned());
        id
    }

    fn add(&mut self, name: &str) -> String {
        let id = self.id();
        let (provider, kind, email) = if name.starts_with("Google") {
            ("google", AccountKind::Unknown, "robin@example.net")
        } else if name.starts_with("Other") {
            ("something_new", AccountKind::Unknown, "kim@example.net")
        } else if name == "Personal" {
            ("onedrive", AccountKind::Personal, "alex@example.com")
        } else {
            ("onedrive", AccountKind::Work, "sam@example.edu")
        };
        self.accounts.push(Account {
            summary: AccountSummary {
                id: id.clone(),
                name: name.replace('_', " "),
                provider: provider.to_owned(),
                kind,
                email: email.to_owned(),
                state: AccountState::SetupNotFinished,
                setup_finished: false,
            },
            status: AccountStatus::new(AccountState::SetupNotFinished, email.to_owned()),
            root: SyncRootStatus::default(),
            progress: SyncProgress::default(),
            activity: Vec::new(),
            issues: Vec::new(),
            issues_unknown: false,
            conflicts: Vec::new(),
            not_found: 0,
            conflicts_wait: None,
            stops: Vec::new(),
            storage: AccountStorage {
                used: Some(312 * GIB),
                total: Some(1024 * GIB),
                level: StorageLevel::Normal,
                updated_at: Some(now()),
                checking: false,
                last_error: None,
                used_in_drive: None,
                used_in_trash: None,
            },
            details: AccountDetails {
                client_id: if provider == "google" {
                    GOOGLE_CLIENT.to_owned()
                } else {
                    BUILT_IN.to_owned()
                },
                builtin_client_id: provider == "onedrive",
                path: None,
            },
            problem: AccountProblem::default(),
            files: Files::default(),
            library: None,
        });
        id
    }

    /// Adds the library `library` of `site` below the account in `row`, in step with the folder `path`.
    fn add_library(
        &mut self,
        row: &str,
        site: &str,
        library: &str,
        path: &str,
    ) -> Result<(), String> {
        let owner = account_at(self, row)?;
        if owner.library.is_some() {
            return Err(format!("{row} is a library itself"));
        }
        let owner = owner.summary.id.clone();
        self.add("Library");
        let added = self.accounts.last_mut().ok_or("nothing was added")?;
        added.library = Some(LibraryOf {
            account: owner,
            site: site.to_owned(),
            library: library.to_owned(),
        });
        added.sync_with(path);
        Ok(())
    }
}

impl FakeAccounts {
    /// The members `fail` and `busy` know.
    pub const FAILS: &[&str] = &[
        "AccountStatus",
        "AccountStorage",
        "ChangeFiles",
        "DismissFilesNotOpened",
        "FilesHere",
        "FreeUpSpace",
        "FreedUp",
        "ListAlwaysKept",
        "SetAlwaysKept",
        "StopFetch",
        "ApplySelection",
        "CancelPendingChange",
        "FolderTreeStatus",
        "FolderTreeSummary",
        "ListRemoteFolders",
        "ListRemoteOthers",
        "PreviewSelection",
        "Selection",
        "AdoptDriveInFolder",
        "AdoptReplacedDrive",
        "DismissSyncIssues",
        "DismissNotices",
        "AnswerDeletedLinks",
        "RestoreDocuments",
        "WebPage",
        "Activity",
        "PrepareAdoptDrive",
        "PrepareDiagnostics",
        "Quit",
        "ResolveSafetyStop",
        "RetrySyncIssues",
        "Conflicts",
        "KeepConflictVersion",
        "ReviewConflict",
        "ReviewConflicts",
        "SafetyStopFiles",
        "SaveDiagnostics",
        "SafetyStops",
        "SetAppearance",
        "SetPauseOnMetered",
        "SetShowTray",
        "SetStartAtLogin",
        "Settings",
        "SyncAnyway",
        "SyncBothWays",
        "SyncIssueItems",
        "SyncIssues",
    ];

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, event: Event) {
        // The receiver ends with the fake.
        let _ = self.events.send(event);
    }

    /// The calls so far, without `ReportView`, oldest first.
    pub fn calls(&self) -> Vec<String> {
        self.state()
            .calls
            .iter()
            .filter(|call| !call.starts_with("ReportView("))
            .cloned()
            .collect()
    }

    /// What the window handed over last through a descriptor: a client's file or its secret. It is
    /// in no call that [`FakeAccounts::calls`] names.
    pub fn received(&self) -> String {
        self.state().received.clone()
    }

    /// How many clients are kept for the window.
    pub fn drafts(&self) -> usize {
        self.state().drafts.len()
    }

    /// The last view a window reported.
    pub fn view(&self) -> Option<String> {
        self.state()
            .calls
            .iter()
            .rfind(|call| call.starts_with("ReportView("))
            .cloned()
    }

    /// Does what `line` says, and tells the window as the daemon would:
    ///
    /// - `accounts [NAME…]`: these accounts and no other (`_` in a name is a space). One whose name
    ///   starts with `Google` is an account of Google Drive, one with `Other` of a service this
    ///   version does not know, and the rest are of `OneDrive`;
    /// - `library N SITE LIBRARY PATH`: account N has this library too, in step with this folder (`_` is a
    ///   space). It is the next number in the other lines, after all accounts and libraries before it;
    /// - `rename N NAME`: account N is called this now, as another program would have it (`_` is a
    ///   space);
    /// - `state N STATE [REASON]`: account N, from 1, takes the state.
    ///   The reason of a state about syncing is its phase, its problem or its notice;
    /// - `folder N PATH`: account N syncs with this folder, and is up to date;
    /// - `counts N FIX WAITING`: how many files of account N do not sync;
    /// - `issues N GROUP SECTION COUNT`: so many files of account N are in the group (none at 0), by
    ///   the names of DESIGN §10.6 and `fix`, `waiting` or `info`; the counts follow;
    /// - `conflicts N COUNT [LOST]`: so many files of account N changed in two places, with the ids COUNT to
    ///   1, and LOST more can't be listed; `conflicts-wait N offline|paused|quota|signed_out|trash|nothing`:
    ///   what keeps the choices from being done;
    /// - `conflict N ID WHAT`: it is another one now (`newer`), a version is being kept (`going`), that
    ///   failed (`changed`, `trash_refused`), or only the drive's version can be kept (`only-remote`);
    /// - `decides RESULT` / `decides well`: a choice about them is not taken, for this reason;
    /// - `stop N SIDE REASON COUNT`: account N stopped, for files that disappeared at `local` or
    ///   `remote`, for `limit` or `looks_empty`; what it asked before is asked no more. `stop N none`
    ///   ends it;
    /// - `stop-more N SIDE REASON COUNT`: it asks this as well;
    /// - `files WHAT [PROGRAM…]`: whether files can download when they are opened, by the names on the bus
    ///   (`folder_in_use` with the programs), `by_system` as on a Mac, or `unsupported` as a service of
    ///   before, which it is until one of these lines;
    /// - `files-of N opened|everything [HERE ONLINE COUNT FREEABLE FREE]`: how account N's files are kept, and
    ///   how much is here, online only (and how many files), can be freed and is free, in GiB (`-`: not known);
    /// - `files-going N everything|opened|nowhere [MIB [WAIT]]`: it changes to that, so much is left, and it
    ///   waits for `offline`, `paused`, `signed_out` or `space`; `files-still N COUNT`: so many did not come;
    /// - `kept N [PATH…]` / `kept-many N COUNT`: what is always kept (`_` is a space);
    /// - `not-opened N REASON COUNT [NAME]`: so many files could not be opened;
    /// - `fetch N NAME [PROGRAM]`: this one downloads, because this program opened it;
    /// - `changes-files well|in_use|not_possible|no_space|uploads_waiting|failed [PROGRAM…]`: what changing how
    ///   files are kept ends with; `takes-files well|no_space|everything_here|REASON`: the same for keeping
    ///   and freeing them;
    /// - `frees MIB STAYED [unreachable|failed]`: what freeing space does; `freeing goes-on|is-over`;
    /// - `both-ways N on|off`: whether account N syncs both ways or only downloads;
    /// - `trash N WAITING` / `trash N works`: whether its trash can be used, and what waits for it;
    /// - `space N low|enough`: whether little is left on its disk;
    /// - `progress N FILES MIB`: what account N downloads, and how much is left;
    /// - `uploads N FILES MIB`: the same for what it uploads;
    /// - `activity N COUNT`: what it did lately;
    /// - `trashed N MIB`: what of it is in the trash;
    /// - `check WHAT`: what every look at a folder finds from now on: `new`, `empty`, `holds`,
    ///   `holds_folders`, `link`, `same`, `tight`, `too_small`, `failed`, or a refusal;
    /// - `setup RESULT`: how finishing a setup and the ways out of a folder's problem end;
    /// - `shows RESULT`: how showing something in the file manager ends;
    /// - `log LINES`: how many lines the log has in the reports from now on;
    /// - `forget-reports`: none of those prepared can be saved any more;
    /// - `settings login on|off|unknown [ANSWER]`, `settings tray on|off`, `settings has-tray
    ///   yes|no|unknown`, `settings metered on|off`, `settings network metered|unmetered|unknown`,
    ///   `settings appearance system|light|dark|unknown`: what is set now, as another program would
    ///   have it; `settings read`: it says that they changed;
    /// - `login-answer ANSWER` / `login-answer done`: how requests to start at login end from now
    ///   on; `denied` and the others leave it as it was;
    /// - `page PAGE [N] [sign-in]`: a notification asks for this page, of account N;
    /// - `quitting`: it says that it quits;
    /// - `unlisted` / `listed`: whether the size of every drive is known;
    /// - `tree empty`, `tree folder PARENT ID NAME [MIB]` (`root` is the top level), `tree many PARENT
    ///   COUNT`, `tree deep ID LEVELS` (one in the other), `tree rename ID NAME`, `tree gone ID`, `tree
    ///   leaves ID` (it is still on this computer), `tree other PARENT ID KIND NAME [slash|long|other]`
    ///   (`shared`, `notebook`, `shortcut`, `name`, `same-name`, `hidden`, `deep` or `unknown`): the
    ///   folders; `_` is a space in a name;
    /// - `tree sizes known|unknown`, `tree reading`, `tree problem PROBLEM [SECONDS]`, `tree well`,
    ///   `tree same`: how far they can be trusted; `tree selected ID…`: another window leaves these out.
    ///   All of `tree` sends the signal;
    /// - `preview free GIB`, `preview unuploaded|local FOLDER COUNT … | unknown`, `preview two-way
    ///   yes|no`, `preview present COUNT`: what a choice would do;
    /// - `applies RESULT` / `applies well`: a choice is not taken, for this reason;
    /// - `change applied|cancelled|failed|unknown|changed|not_offered|under_way`: the choice that has waited longest ends so. Nothing
    ///   ends it by itself;
    /// - `leaving N COUNT [WHY]`: so many folders wait to be removed: `offline`, `paused`, `quota`,
    ///   `signed_out` or `trash`;
    /// - `storage N WHAT`: `normal`, `nearly_full`, `full`, `over`, `no_limit`, `never`,
    ///   `checking`, `offline`, `provider`, `throttled` or `needs_sign_in`;
    /// - `counted N DRIVE TRASH`: how many MiB of what account N uses are in its Drive and in the trash
    ///   there;
    /// - `package KIND [DAYS]`: the package it came in (`flatpak`, `rpm_dnf`…, as on the bus), released so many
    ///   days ago, for windows that open after this;
    /// - `new-version newer VERSION [DAYS]`, `new-version newest|ahead VERSION`, `new-version limited
    ///   [MINUTES]`, `new-version failed [WORDS…]`, `new-version none|offline|cancelled|unknown`: what a
    ///   check for a newer version finds from now on;
    /// - `providers one|two|three`: what accounts can be added of, for windows that open after this;
    /// - `ends N DAYS EXPIRY` / `ends N never`: when the sign-in of account N will end, and why;
    /// - `expired N EXPIRY`: it has ended, for this;
    /// - `client-refused N CODE`: Google refuses the client of account N;
    /// - `api-off N [PROJECT]`: the API is off in its project; `state N …` ends that;
    /// - `own-client N`: account N signs in with a client id of its own;
    /// - `list-fails` / `list-works`: whether `ListAccounts` answers;
    /// - `sign-in PLAN`: what the next sign-ins do, and the one under way does now: `waiting`,
    ///   `no_browser`, `keyring`, `creating`, `store` (it stays at checking), `ok`, `saved` (a new
    ///   secret, and nothing more to do), `goes_on` (saved, then the browser), a refusal
    ///   (`unknown_client`, `busy`, `too_many_accounts`, `too_many_sign_ins`, `refused_failed`, `not_allowed`), or
    ///   a code of DESIGN §7.3 with its reason;
    /// - `sign-out PLAN`: the same for sign-outs: `keyring`, `busy`, `not_allowed`, or a result
    ///   with its reason;
    /// - `hang MEMBER`: the member does not answer from now on;
    /// - `delay MEMBER`: the member does at once what it is asked, and tells the window of it as
    ///   ever, but its answers wait;
    /// - `answer MEMBER`: it answers again, first the calls that waited;
    /// - `fail MEMBER` / `busy MEMBER` / `mend MEMBER`: whether the member answers with an error, or
    ///   that it is at work; one of [`Self::FAILS`].
    ///
    /// # Errors
    ///
    /// What is wrong with the line.
    #[allow(clippy::too_many_lines, reason = "one arm for each command")]
    pub fn command(&self, line: &str) -> Result<(), String> {
        let words: Vec<&str> = line.split_whitespace().collect();
        let mut state = self.state();
        match words.as_slice() {
            ["accounts", names @ ..] => {
                state.accounts.clear();
                for name in names {
                    state.add(name);
                }
                drop(state);
                self.send(Event::AccountsChanged);
            }
            ["library", row, site, library, path] => {
                let [site, library, path] =
                    [site, library, path].map(|word| word.replace('_', " "));
                state.add_library(row, &site, &library, &path)?;
                drop(state);
                self.send(Event::AccountsChanged);
            }
            ["rename", row, name] => {
                account_at(&mut state, row)?.summary.name = name.replace('_', " ");
                drop(state);
                self.send(Event::AccountsChanged);
            }
            ["state", row, what, reason @ ..] => {
                let id = take_state(&mut state, row, what, reason.first().copied())?;
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["folder", row, path] => {
                let account = account_at(&mut state, row)?;
                account.sync_with(path);
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountsChanged);
                self.send(Event::AccountChanged(id));
            }
            ["counts", row, fix, waiting] => {
                let account = account_at(&mut state, row)?;
                account.status.files_to_fix = Some(number(fix)?);
                account.status.files_waiting = Some(number(waiting)?);
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::SyncIssuesChanged(id));
            }
            // Whether what does not sync is known; the numbers are absent while it isn't.
            ["issues-known", row, known] => {
                let account = account_at(&mut state, row)?;
                account.issues_unknown = *known == "no";
                account.count_issues();
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id.clone()));
                self.send(Event::SyncIssuesChanged(id));
            }
            ["issues", row, group, section, count] => {
                let account = account_at(&mut state, row)?;
                account.take_issues(named(group)?, named(section)?, number(count)?)?;
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::SyncIssuesChanged(id));
            }
            ["conflicts", row, count, lost @ ..] => {
                let account = account_at(&mut state, row)?;
                account.conflicts = (1..=number(count)?).rev().map(conflict).collect();
                account.not_found = lost.first().map_or(Ok(0), |lost| number(lost))?;
                let id = account.count_conflicts();
                drop(state);
                self.send(Event::ConflictsChanged(id));
            }
            ["conflicts-wait", row, wait] => {
                let account = account_at(&mut state, row)?;
                account.conflicts_wait = match *wait {
                    "nothing" => None,
                    wait => Some(waiting_for(wait)?),
                };
                let id = account.count_conflicts();
                drop(state);
                self.send(Event::ConflictsChanged(id));
            }
            ["conflict", row, conflict, what] => {
                let conflict = number(conflict)?;
                let account = account_at(&mut state, row)?;
                let known = account
                    .conflicts
                    .iter_mut()
                    .find(|known| known.id == conflict)
                    .ok_or_else(|| format!("no such conflict: {line}"))?;
                match *what {
                    "newer" => {
                        // Letters and digits, as the daemon takes no others.
                        known.generation.push('n');
                        known.remote.size += MIB;
                    }
                    "going" => known.under_way = Some(KeptVersion::Remote),
                    "changed" => known.trouble = Some(ConflictTrouble::Changed),
                    "trash_refused" => known.trouble = Some(ConflictTrouble::TrashRefused),
                    "only-remote" => known.offers = vec![KeptVersion::Remote],
                    _ => return Err(format!("no such change: {line}")),
                }
                let id = account.count_conflicts();
                drop(state);
                self.send(Event::ConflictsChanged(id));
            }
            ["decides", "well"] => state.not_decided = None,
            ["decides", result] => state.not_decided = Some(named(result)?),
            [what @ ("stop" | "stop-more"), row, asked @ ..] => {
                let stop = match asked {
                    ["none"] => None,
                    [side, reason, count] => Some((named(side)?, named(reason)?, number(count)?)),
                    _ => return Err(format!("no such stop: {line}")),
                };
                let name = state.id();
                let account = account_at(&mut state, row)?;
                if *what == "stop" {
                    account.stops.clear();
                }
                if let Some((side, reason, count)) = stop {
                    account.stop_for(name, side, reason, count);
                } else {
                    account.goes_well();
                }
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            // Answers to a safety stop take their time from now on, …
            ["stop-answers", how @ ("last" | "hold")] => state.answers_last = *how == "last",
            // … until they are carried out, or lost.
            ["stop-answered", row, how @ ("done" | "lost")] => {
                let account = account_at(&mut state, row)?;
                let id = account.summary.id.clone();
                if *how == "done" {
                    account.stops.retain(|stop| !stop.answered);
                    drop(state);
                    self.send(Event::SyncProgressChanged(id));
                } else {
                    account.loses_answers();
                    drop(state);
                    self.send(Event::AccountChanged(id));
                }
            }
            ["both-ways", row, how @ ("on" | "off")] => {
                let account = account_at(&mut state, row)?;
                account.root.two_way = *how == "on";
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["trash", row, how] => {
                let waiting = match *how {
                    "works" => None,
                    count => Some(number(count)?),
                };
                let account = account_at(&mut state, row)?;
                account.root.trash_problem = waiting.map(|_| TrashProblem::NoTrash);
                account.root.trash_waiting = waiting.unwrap_or(0);
                account.root.trash_command = waiting.map(|_| {
                    "sudo install -d -m 700 -o 1000 -g 1000 '/mnt/disk/.Trash-1000'".to_owned()
                });
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["space", row, how @ ("low" | "enough")] => {
                let low = *how == "low";
                let account = account_at(&mut state, row)?;
                account.root.low_space = low;
                account.root.free_bytes = Some(if low { GIB } else { 200 * GIB });
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            [what @ ("progress" | "uploads"), row, count, left] => {
                let account = account_at(&mut state, row)?;
                account.progress = progress(number(count)?, number(left)?);
                if *what == "uploads" {
                    account.progress.uploading = std::mem::take(&mut account.progress.downloading);
                    for transfer in &mut account.progress.transfers {
                        transfer.direction = Direction::Upload;
                    }
                }
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::SyncProgressChanged(id));
            }
            // `example` or `team` in place of a number: what the pictures of the documents show.
            ["activity", row, count] => {
                let account = account_at(&mut state, row)?;
                account.activity = match *count {
                    "example" => example_activity(),
                    "team" => team_activity(),
                    count => activity(number(count)?),
                };
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::ActivityChanged(id));
            }
            // The newest entry tells of a folder that was removed here but for so many files.
            ["stayed", row, count] => {
                let account = account_at(&mut state, row)?;
                let id = account
                    .activity
                    .iter()
                    .map(|entry| entry.id)
                    .max()
                    .unwrap_or(0)
                    + 1;
                account.activity.insert(
                    0,
                    ActivityEntry {
                        id,
                        kind: ActivityKind::RemovedHere,
                        name: Some("Old projects".to_owned()),
                        folder: "Documents".to_owned(),
                        count: number(count)?,
                        at: now(),
                        moved_from: None,
                        other_name: None,
                        opened_by: None,
                    },
                );
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::ActivityChanged(id));
            }
            ["trashed", row, size] => {
                let account = account_at(&mut state, row)?;
                account.root.trashed_bytes = Some(number(size)? * MIB);
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["check", what] => state.check = check(what)?,
            // An account set up again: these folders of the drive are not in the folder; with "more"
            // at the end there may be others.
            ["check", what, "without", folders @ ..] => {
                let more = folders.last() == Some(&"more");
                let folders = &folders[..folders.len() - usize::from(more)];
                state.check = FolderCheck {
                    absent_folders: Some(
                        folders
                            .iter()
                            .map(|id| AbsentFolder {
                                id: (*id).to_owned(),
                                above: state.tree.above(id),
                            })
                            .collect(),
                    ),
                    absent_more: Some(more),
                    ..check(what)?
                };
            }
            ["setup", result] => state.setup = named(result)?,
            ["package", kind, days @ ..] => {
                let known = InstallKind::from_name(kind);
                if known == InstallKind::Unknown && *kind != "unknown" {
                    return Err(format!("no such package: {kind}"));
                }
                state.build = (known, days_ago(days)?);
            }
            ["new-version", result, rest @ ..] => state.new_version = new_version(result, rest)?,
            ["shows", result] => state.shows = named(result)?,
            ["log", lines] => {
                state.log_lines = lines
                    .parse()
                    .map_err(|_| format!("no such number: {lines}"))?;
            }
            ["forget-reports"] => state.reports.clear(),
            ["settings", what @ ..] => {
                change_settings(&mut state.settings, what)?;
                drop(state);
                self.send(Event::SettingsChanged);
            }
            ["login-answer", "done"] => state.login_answer = None,
            ["login-answer", answer] => state.login_answer = Some(named(answer)?),
            ["page", page, rest @ ..] => {
                let (row, sign_in) = match rest {
                    [] => (None, false),
                    [row] => (Some(row), false),
                    [row, "sign-in"] => (Some(row), true),
                    _ => return Err(format!("no such page: {line}")),
                };
                let account = row
                    .map(|row| account_at(&mut state, row).map(|known| known.summary.id.clone()))
                    .transpose()?;
                state.page = RequestedPage {
                    page: Some(named(page)?),
                    account,
                    sign_in: sign_in.then_some(true),
                    files_here: None,
                };
                drop(state);
                self.send(Event::PageRequested);
            }
            ["quitting"] => {
                drop(state);
                self.send(Event::Quitting);
            }
            ["unlisted"] => state.listed = false,
            ["listed"] => {
                state.listed = true;
                drop(state);
                self.tree_changed();
            }
            ["tree", what @ ..] => {
                state.tree.command(what)?;
                drop(state);
                self.tree_changed();
            }
            ["preview", what @ ..] => state.tree.previews(what)?,
            ["applies", how] => {
                let refusal = match *how {
                    "well" => None,
                    "folder_problem" => Some(SelectionResult::FolderProblem),
                    "safety_stop" => Some(SelectionResult::SafetyStop),
                    "setting_up" => Some(SelectionResult::SettingUp),
                    "drive_replaced" => Some(SelectionResult::DriveReplaced),
                    "unknown" => Some(SelectionResult::Unknown),
                    _ => return Err(format!("no such end: {line}")),
                };
                state.tree.refuse(refusal);
            }
            ["change", how] => {
                let result = match *how {
                    "applied" => ChangeResult::Applied,
                    "cancelled" => ChangeResult::Cancelled,
                    "failed" => ChangeResult::Failed,
                    "unknown" => ChangeResult::Unknown,
                    "changed" => ChangeResult::Changed,
                    "not_offered" => ChangeResult::NotOffered,
                    "under_way" => ChangeResult::UnderWay,
                    _ => return Err(format!("no such end: {line}")),
                };
                drop(state);
                if !self.end_change(None, result) {
                    return Err("no change waits".to_owned());
                }
            }
            ["leaving", row, count, wait @ ..] => {
                let account = account_at(&mut state, row)?;
                account.status.folders_leaving = Some(number(count)?);
                account.status.leaving_waits_for = match wait {
                    [] => None,
                    [wait] => Some(waiting_for(wait)?),
                    _ => return Err(format!("no such wait: {line}")),
                };
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["storage", row, what] => {
                let account = account_at(&mut state, row)?;
                account.storage = storage(what, &account.storage)?;
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["counted", row, drive, trash] => {
                let account = account_at(&mut state, row)?;
                account.storage.used_in_drive = Some(number(drive)? * MIB);
                account.storage.used_in_trash = Some(number(trash)? * MIB);
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["providers", how] => state.providers = providers(how)?,
            ["ends", row, when @ ..] => {
                let account = account_at(&mut state, row)?;
                (account.status.sign_in_ends, account.status.expiry) = match when {
                    ["never"] => (None, None),
                    [days, expiry] => (
                        Some(now() + i64::try_from(number(days)?).unwrap_or(0) * 24 * 60 * 60),
                        Some(named(expiry)?),
                    ),
                    _ => return Err(format!("no such end: {line}")),
                };
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["expired", row, expiry] => {
                let expiry: Expiry = named(expiry)?;
                let id = take_state(&mut state, row, "signed_out", Some("expired"))?;
                account_at(&mut state, row)?.status.expiry = Some(expiry);
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["client-refused", row, code] => {
                let id = take_state(&mut state, row, "signed_out", Some("client_refused"))?;
                account_at(&mut state, row)?.status.client_problem = Some((*code).to_owned());
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["api-off", row, project @ ..] => {
                // Before there is a folder it is the setup that waits.
                let id = if account_at(&mut state, row)?.summary.setup_finished {
                    take_state(&mut state, row, "waiting", Some("api_not_enabled"))?
                } else {
                    take_state(&mut state, row, "setup_not_finished", None)?
                };
                let account = account_at(&mut state, row)?;
                account.status.problem = Some(TreeProblem::ApiNotEnabled);
                account.problem.project = project.first().map(|name| (*name).to_owned());
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["own-client", row] => {
                let account = account_at(&mut state, row)?;
                account.details = AccountDetails {
                    client_id: "9f8e7d6c-9f8e-9f8e-9f8e-9f8e7d6c5b4a".to_owned(),
                    builtin_client_id: false,
                    path: account.details.path.take(),
                };
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::AccountChanged(id));
            }
            ["list-fails"] => {
                state.list_error =
                    Some("the account list accounts.toml cannot be read: made up".to_owned());
                drop(state);
                self.send(Event::AccountsChanged);
            }
            ["list-works"] => state.list_error = None,
            ["sign-in", plan, reason @ ..] => {
                if let Some(refusal) = refusal(plan) {
                    state.sign_in_plan = SignInPlan::Refuse(refusal);
                    return Ok(());
                }
                let steps = sign_in_steps(plan, reason.first().copied())?;
                let running = state.sign_ins.last().map(|sign_in| sign_in.id.clone());
                state.sign_in_plan = SignInPlan::Steps(
                    std::iter::once(SignInStep::CheckingStore)
                        .chain(steps.clone())
                        .collect(),
                );
                drop(state);
                if let Some(id) = running {
                    self.advance(&id, steps);
                }
            }
            ["sign-out", plan, reason @ ..] => {
                state.sign_out_plan = if let Some(refusal) = refusal(plan) {
                    SignOutPlan::Refuse(refusal)
                } else if *plan == "keyring" {
                    SignOutPlan::Keyring
                } else {
                    let result: SignOutResult = named(plan)?;
                    SignOutPlan::Finish(
                        result,
                        reason.first().map(|reason| named(reason)).transpose()?,
                        (result == SignOutResult::Failed).then(|| {
                            "Asya Drive error: local_failure\nWhat failed: writing accounts.toml"
                                .to_owned()
                        }),
                    )
                };
                let running: Vec<String> = state.sign_outs.keys().cloned().collect();
                drop(state);
                for id in running {
                    self.sign_out_goes(&id);
                }
            }
            ["hang", member] => state.hung.push((*member).to_owned()),
            ["delay", member] => state.delayed.push((*member).to_owned()),
            ["answer", member] => {
                state.hung.retain(|hung| hung != member);
                state.delayed.retain(|delayed| delayed != member);
            }
            ["fail", member] if Self::FAILS.contains(member) => {
                state.failing.push((*member).to_owned());
            }
            ["busy", member] if Self::FAILS.contains(member) => {
                state.busy.push((*member).to_owned());
            }
            ["mend", member] => {
                state.failing.retain(|failing| failing != member);
                state.busy.retain(|busy| busy != member);
            }
            ["fetch", row, name, program @ ..] => {
                let account = account_at(&mut state, row)?;
                let fetch = u64::try_from(account.progress.transfers.len()).unwrap_or(0) + 1;
                account.progress.transfers.insert(
                    0,
                    Transfer {
                        name: name.replace('_', " "),
                        folder: "Documents".to_owned(),
                        direction: Direction::Download,
                        done: 12 * MIB,
                        size: Some(48 * MIB),
                        queued: false,
                        fetch: Some(fetch),
                        opened_by: program.first().map(|name| name.replace('_', " ")),
                    },
                );
                let id = account.summary.id.clone();
                drop(state);
                self.send(Event::SyncProgressChanged(id));
            }
            words => {
                if let Some(done) = state.on_demand.command(words) {
                    done?;
                    let ids: Vec<String> = state.ids();
                    drop(state);
                    for id in ids {
                        self.send(Event::FilesHereChanged(id));
                    }
                    return Ok(());
                }
                let [what, row, rest @ ..] = words else {
                    return Err(format!("no such command: {line}"));
                };
                let account = account_at(&mut state, row)?;
                account
                    .files
                    .command(what, rest)
                    .ok_or_else(|| format!("no such command: {line}"))??;
                let id = account.summary.id.clone();
                state.on_demand.offer();
                drop(state);
                self.send(Event::FilesHereChanged(id));
            }
        }
        Ok(())
    }

    /// The folders, or which of them sync, are others.
    fn tree_changed(&self) {
        let ids = self.state().ids();
        for id in ids {
            self.send(Event::FolderTreeChanged(id));
        }
    }

    /// Ends the choice that waits under `id`, or the oldest; false when there is none.
    fn end_change(&self, id: Option<&str>, result: ChangeResult) -> bool {
        if self.end_decision(id, result) || self.end_files(id, result) {
            return true;
        }
        let Some(waiting) = self.state().tree.end(id, result) else {
            return false;
        };
        self.send(Event::PendingChangeFinished {
            to: waiting.to,
            id: waiting.id,
            outcome: ChangeOutcome {
                result,
                details: (result == ChangeResult::Failed).then(|| "made up for a test".to_owned()),
            },
        });
        if result == ChangeResult::Applied {
            self.tree_changed();
            self.send(Event::AccountChanged(waiting.account));
        }
        true
    }

    /// Ends the choice about conflicts that waits under `id`, or the oldest; false when there is none.
    fn end_decision(&self, id: Option<&str>, result: ChangeResult) -> bool {
        let mut state = self.state();
        let place = state
            .deciding
            .iter()
            .position(|waiting| id.is_none_or(|id| waiting.id == id));
        let Some(waiting) = place.map(|place| state.deciding.remove(place)) else {
            return false;
        };
        drop(state);
        if result == ChangeResult::Applied {
            // One whose account has left meanwhile is nobody's.
            let _ = self.account(&waiting.account, |known| known.decided(&waiting.decision));
        }
        self.send(Event::PendingChangeFinished {
            to: waiting.to,
            id: waiting.id,
            outcome: ChangeOutcome {
                result,
                details: None,
            },
        });
        self.send(Event::ConflictsChanged(waiting.account));
        true
    }

    /// Ends the wish about files that waits under `id`, or the oldest; false when there is none.
    fn end_files(&self, id: Option<&str>, result: ChangeResult) -> bool {
        let Some((waiting, stopped)) = self.state().on_demand.end(id, result) else {
            return false;
        };
        // One whose account has left meanwhile is nobody's.
        let _ = self.account(&waiting.account, |known| {
            fake_files::stop_keeping(&mut known.files, &stopped);
        });
        self.send(Event::PendingChangeFinished {
            to: waiting.to,
            id: waiting.id,
            outcome: ChangeOutcome {
                result,
                details: None,
            },
        });
        self.send(Event::FilesHereChanged(waiting.account));
        true
    }

    /// The files of the account, for a member that needs them; the error of a service without files on demand.
    fn files<T>(
        &self,
        member: &str,
        id: &str,
        pick: impl FnOnce(&OnDemand, &mut Account) -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        self.works(member)?;
        let mut state = self.state();
        let State {
            accounts,
            on_demand,
            ..
        } = &mut *state;
        on_demand.offered()?;
        accounts
            .iter_mut()
            .find(|account| account.summary.id == id)
            .ok_or_else(|| DaemonError::UnknownAccount("no account has this id".to_owned()))
            .and_then(|account| pick(on_demand, account))
    }

    /// A wish about files is taken, waits, or is refused as the fake was told.
    fn takes_files(
        &self,
        member: &str,
        to: OwnedUniqueName,
        files: &NamedFiles,
        kept: Option<bool>,
        grace: u32,
    ) -> Result<FilesAnswer, DaemonError> {
        let id = files.account.clone().unwrap_or_default();
        let paths = self.files(member, &id, |_, known| {
            Ok(fake_files::on_drive(
                files.are,
                &files.paths,
                known.details.path.as_deref(),
            ))
        })?;
        if let Some(refusal) = self.state().on_demand.refusal(paths.len()) {
            return Ok(refusal);
        }
        let wish = match kept {
            Some(true) => {
                self.account(&id, |known| fake_files::keep(&mut known.files, paths))?;
                self.send(Event::FilesHereChanged(id));
                return Ok(FilesAnswer::new(FilesResult::Ok));
            }
            Some(false) => FilesWish::Stop(paths),
            None => FilesWish::Free,
        };
        let mut state = self.state();
        let change = state.id();
        let answer = state.on_demand.wait(to, change.clone(), id, wish);
        drop(state);
        if grace == 0 {
            self.end_files(Some(&change), ChangeResult::Applied);
            return Ok(FilesAnswer {
                result: FilesResult::Ok,
                ..answer
            });
        }
        Ok(answer)
    }

    /// Takes a choice about conflicts, which waits when it has a grace.
    fn decide(
        &self,
        to: OwnedUniqueName,
        account: String,
        decision: Decision,
        generation: Option<&str>,
        grace: u32,
    ) -> Result<ConflictAnswer, DaemonError> {
        let (known, waits_for) = self.account(&account, |known| {
            let ids = decision.ids();
            let here = known
                .conflicts
                .iter()
                .filter(|conflict| ids.contains(&conflict.id));
            let same = here.filter(|conflict| {
                generation.is_none_or(|generation| generation == conflict.generation)
            });
            (same.count(), known.conflicts_wait)
        })?;
        let mut answer = ConflictAnswer {
            result: ConflictResult::Applied,
            change: None,
            count: u64::try_from(known).unwrap_or(u64::MAX),
            waits_for: waits_for.filter(|_| matches!(decision, Decision::Keep(..))),
        };
        let refusal = self.state().not_decided;
        if let Some(refusal) = refusal.or((known == 0).then_some(ConflictResult::Changed)) {
            answer.result = refusal;
            answer.count = 0;
        } else if grace == 0 {
            self.account(&account, |known| known.decided(&decision))?;
            self.send(Event::ConflictsChanged(account));
        } else {
            let mut state = self.state();
            let id = state.id();
            answer.result = ConflictResult::Waiting;
            answer.change = Some(id.clone());
            state.deciding.push(Deciding {
                to,
                id,
                account,
                decision,
            });
        }
        Ok(answer)
    }

    /// Whether something syncs the account, as only that can take some wishes.
    fn syncs(&self, id: &str) -> Result<(), DaemonError> {
        let state = self.account(id, |known| known.summary.state)?;
        let rests = matches!(
            state,
            AccountState::Paused
                | AccountState::SignedOut
                | AccountState::SetupNotFinished
                | AccountState::SetupAgain
                | AccountState::FolderProblem
        );
        if rests {
            Err(DaemonError::NotSyncing("made up for a test".to_owned()))
        } else {
            Ok(())
        }
    }

    /// Sends `steps` for the sign-in `id` and does what the last one means.
    fn advance(&self, id: &str, steps: Vec<SignInStep>) {
        for step in steps {
            let mut state = self.state();
            let Some(place) = state.sign_ins.iter().position(|sign_in| sign_in.id == id) else {
                return;
            };
            let to = state.sign_ins[place].to.clone();
            let ends = matches!(
                step,
                SignInStep::Succeeded { .. }
                    | SignInStep::Failed(_)
                    | SignInStep::Saved { goes_on: false, .. }
            );
            let google = state.sign_ins[place].google;
            if matches!(
                step,
                SignInStep::Succeeded { .. } | SignInStep::Saved { .. }
            ) && let Some(draft) = state.sign_ins[place].draft.take()
            {
                state.drafts.remove(&draft);
            }
            let mut changed = None;
            let step = match step {
                SignInStep::BrowserOpened { .. } if google => SignInStep::BrowserOpened {
                    host: "accounts.google.com".to_owned(),
                },
                SignInStep::Saved { goes_on, .. } => {
                    let account = state.sign_ins[place].account.clone().unwrap_or_default();
                    changed = Some(Event::AccountChanged(account.clone()));
                    if !goes_on
                        && let Some(known) = state
                            .accounts
                            .iter_mut()
                            .find(|known| known.summary.id == account)
                    {
                        known.goes_well();
                        known.problem = AccountProblem::default();
                    }
                    SignInStep::Saved { account, goes_on }
                }
                SignInStep::Succeeded { .. } => {
                    let client = state.sign_ins[place].client.clone();
                    let account = if let Some(account) = state.sign_ins[place].account.clone() {
                        if let Some(known) = state
                            .accounts
                            .iter_mut()
                            .find(|known| known.summary.id == account)
                        {
                            known.goes_well();
                            known.problem = AccountProblem::default();
                            if let Some(client) = client {
                                known.details.client_id = client;
                            }
                        }
                        changed = Some(Event::AccountChanged(account.clone()));
                        account
                    } else {
                        let name = if google {
                            "Google_Drive"
                        } else {
                            ["Personal", "Example University"]
                                .get(state.accounts.len())
                                .copied()
                                .unwrap_or("Work")
                        };
                        changed = Some(Event::AccountsChanged);
                        state.add(name)
                    };
                    SignInStep::Succeeded { account }
                }
                SignInStep::Failed(mut error) if error.code == "already_added" => {
                    error.account_id = state
                        .accounts
                        .first()
                        .map(|account| account.summary.id.clone());
                    SignInStep::Failed(error)
                }
                step => step,
            };
            if ends {
                state.sign_ins.remove(place);
            }
            drop(state);
            if let Some(event) = changed {
                self.send(event);
            }
            self.send(Event::SignInProgress {
                to,
                id: id.to_owned(),
                step,
            });
        }
    }

    fn start_sign_in(
        &self,
        to: OwnedUniqueName,
        account: Option<String>,
        draft: Option<&str>,
    ) -> Result<String, DaemonError> {
        let mut state = self.state();
        let client = draft
            .map(|draft| {
                state.drafts.get(draft).cloned().ok_or_else(|| {
                    DaemonError::UnknownClient("no client is kept under this id".to_owned())
                })
            })
            .transpose()?;
        let google = client.is_some() || account.as_ref().is_some_and(|id| state.is_google(id));
        let steps = match state.sign_in_plan.clone() {
            SignInPlan::Steps(steps) => steps,
            SignInPlan::Refuse(error) => return Err(error),
        };
        let id = state.id();
        state.sign_ins.push(SignIn {
            id: id.clone(),
            to,
            account,
            google,
            client,
            draft: draft.map(ToOwned::to_owned),
        });
        drop(state);
        // Before the call has answered, as the real daemon may: the window must keep them.
        self.advance(&id, steps);
        Ok(id)
    }

    fn sign_out_goes(&self, id: &str) {
        let mut state = self.state();
        let Some((to, account)) = state.sign_outs.get(id).cloned() else {
            return;
        };
        let step = match state.sign_out_plan.clone() {
            SignOutPlan::Keyring | SignOutPlan::Refuse(_) => SignOutStep::WaitingForKeyring,
            SignOutPlan::Finish(result, reason, details) => {
                state.sign_outs.remove(id);
                SignOutStep::Finished {
                    result,
                    reason,
                    details,
                }
            }
        };
        let gone = matches!(
            step,
            SignOutStep::Finished {
                result: SignOutResult::Ok,
                ..
            }
        );
        if gone {
            state.accounts.retain(|known| known.summary.id != account);
        }
        drop(state);
        if gone {
            self.send(Event::AccountsChanged);
        }
        self.send(Event::SignOutProgress {
            to,
            id: id.to_owned(),
            step,
        });
    }

    fn hangs(&self, member: &str) -> bool {
        self.state().hung.iter().any(|hung| hung == member)
    }

    fn delays(&self, member: &str) -> bool {
        self.state().delayed.iter().any(|delayed| delayed == member)
    }

    /// Records the call; false when the member was told to hang.
    fn called(&self, member: &str, arguments: &str) -> bool {
        let mut state = self.state();
        state.calls.push(format!("{member}({arguments})"));
        !state.hung.iter().any(|hung| hung == member)
    }

    /// Answers `member` with what `answer` gives, unless it was told to hang; later, if it was
    /// told to delay.
    fn answered<'a, T: Send + 'a>(
        &'a self,
        member: &'static str,
        arguments: &str,
        answer: impl FnOnce(&Self) -> T + Send + 'a,
    ) -> BoxFuture<'a, T> {
        let answers = self.called(member, arguments);
        Box::pin(async move {
            if !answers {
                while self.hangs(member) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }
            let answer = answer(self);
            while self.delays(member) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            answer
        })
    }

    /// The error of a member that was told to fail, or to be at work.
    fn works(&self, member: &str) -> Result<(), DaemonError> {
        let state = self.state();
        if state.failing.iter().any(|failing| failing == member) {
            Err(DaemonError::Failed("made up for a test".to_owned()))
        } else if state.busy.iter().any(|busy| busy == member) {
            Err(DaemonError::Busy("made up for a test".to_owned()))
        } else {
            Ok(())
        }
    }

    /// What a look at the folder `path` finds.
    fn looks_at(&self, path: String) -> FolderCheck {
        let state = self.state();
        let mut check = state.check.clone();
        if !state.listed {
            check.needed_bytes = None;
            check.space = None;
            check.absent_folders = None;
            check.absent_more = None;
        }
        if check.reason != Some(FolderRefusal::NotFullPath) {
            check.path = Some(check.link_to.clone().unwrap_or(path));
        }
        check.when_opened = state.on_demand.when_opened();
        check
    }

    /// `account` takes the folder at `path`, or its example where none is said, or does not, as it
    /// was told.
    fn takes_folder(
        &self,
        account: &str,
        token: Option<&str>,
        path: Option<&str>,
    ) -> Result<SetupAnswer, DaemonError> {
        if token.is_some_and(|token| token != CHECK_TOKEN) {
            return Err(DaemonError::UnknownCheck(
                "no check has this token".to_owned(),
            ));
        }
        let result = self.state().setup;
        let path = match path {
            Some(path) => path,
            None => self.account(account, |known| known.example_folder())?,
        };
        if result == SetupResult::Ok {
            self.account(account, |known| known.sync_with(path))?;
            self.send(Event::AccountsChanged);
            self.send(Event::AccountChanged(account.to_owned()));
        }
        Ok(SetupAnswer {
            result,
            // Only `CheckSyncRoot` says which folders are not there.
            check: (result == SetupResult::Changed).then(|| FolderCheck {
                absent_folders: None,
                absent_more: None,
                ..self.looks_at(path.to_owned())
            }),
            details: (result == SetupResult::Failed).then(|| "made up for a test".to_owned()),
        })
    }

    fn account<T>(&self, id: &str, pick: impl FnOnce(&mut Account) -> T) -> Result<T, DaemonError> {
        self.state()
            .accounts
            .iter_mut()
            .find(|account| account.summary.id == id)
            .map(pick)
            .ok_or_else(|| DaemonError::UnknownAccount("no account has this id".to_owned()))
    }

    /// The wish for these documents of a group is taken: they leave it.
    fn take_documents(
        &self,
        account: String,
        group: IssueGroup,
        items: &[String],
    ) -> Result<u32, DaemonError> {
        let taken = self.account(&account, |known| {
            let taken = known
                .issues
                .iter_mut()
                .filter(|files| files.group == group)
                .map(|files| files.take_out(items))
                .sum::<u32>();
            known.drop_empty();
            taken
        })?;
        self.send(Event::SyncIssuesChanged(account));
        Ok(taken)
    }
}

impl Account {
    /// A group without files is none.
    fn drop_empty(&mut self) {
        self.issues.retain(|files| files.count().count > 0);
        self.count_issues();
    }

    /// Nothing is wrong with it: it syncs when it has a folder.
    fn goes_well(&mut self) {
        self.summary.state = if self.summary.setup_finished {
            AccountState::UpToDate
        } else {
            AccountState::SetupNotFinished
        };
        self.status = AccountStatus {
            last_sync: self.summary.setup_finished.then(now),
            files_to_fix: self.summary.setup_finished.then_some(0),
            ..AccountStatus::new(self.summary.state, self.summary.email.clone())
        };
    }

    /// The folder it proposes. Only a `OneDrive` account's says "OneDrive": the texts of the
    /// others are searched for it.
    fn example_folder(&self) -> &'static str {
        match self.summary.provider.as_str() {
            "onedrive" => "/srv/example/OneDrive",
            "google" => "/srv/example/Google Drive",
            _ => "/srv/example/Cloud",
        }
    }

    /// Its folder is at `path` from now on.
    fn sync_with(&mut self, path: &str) {
        self.summary.setup_finished = true;
        self.details.path = Some(path.to_owned());
        self.root = SyncRootStatus {
            free_bytes: Some(200 * GIB),
            disk_bytes: Some(500 * GIB),
            // Setting it up is agreeing to it.
            two_way: true,
            ..SyncRootStatus::default()
        };
        self.goes_well();
    }

    /// So many files are in `group`, and no others.
    fn take_issues(
        &mut self,
        group: IssueGroup,
        section: IssueSection,
        count: u64,
    ) -> Result<(), String> {
        let to = u32::try_from(count).map_err(|_| "too many files".to_owned())?;
        self.issues
            .retain(|known| (known.group, known.section) != (group, section));
        if to > 0 {
            self.issues.push(Issues {
                group,
                section,
                from: 0,
                to,
                gone: BTreeSet::new(),
                since: now() - 600,
                news: true,
            });
        }
        self.count_issues();
        Ok(())
    }

    fn count_issues(&mut self) {
        let count = |section, review| {
            self.issues
                .iter()
                .filter(|known| known.section == section && known.is_review() == review)
                .map(|known| known.count().count)
                .sum::<u64>()
        };
        let waiting = count(IssueSection::Waiting, false) + count(IssueSection::Waiting, true);
        let known = |count| (!self.issues_unknown).then_some(count);
        self.status.files_to_fix = known(count(IssueSection::Fix, false));
        self.status.files_to_review = known(count(IssueSection::Fix, true));
        self.status.files_waiting = known(waiting);
    }

    /// Counts its conflicts anew; gives its id.
    fn count_conflicts(&mut self) -> String {
        let listed = u64::try_from(self.conflicts.len()).unwrap_or(u64::MAX);
        self.status.conflicts = Some(listed + self.not_found);
        self.summary.id.clone()
    }

    /// Does what was decided: a version is on its way, or a conflict leaves the list.
    fn decided(&mut self, decision: &Decision) {
        match decision {
            Decision::Keep(id, keep) => {
                for conflict in self.conflicts.iter_mut().filter(|known| known.id == *id) {
                    conflict.under_way = Some(*keep);
                    conflict.trouble = None;
                }
            }
            Decision::Both(ids) => self.conflicts.retain(|known| !ids.contains(&known.id)),
        }
        self.count_conflicts();
    }

    /// It stopped and asks this, too, with the answers the real daemon offers.
    fn stop_for(&mut self, id: String, side: StopSide, reason: StopReason, count: u64) {
        let choices = self.stop_choices(reason);
        self.stops.push(SafetyStop {
            id,
            side,
            reason,
            count,
            percent: 40,
            main_folder: Some("Photos/Summer".to_owned()),
            limit_percent: 20,
            limit_files: 500,
            retention_days: (side == StopSide::Local && self.summary.kind == AccountKind::Personal)
                .then_some(30),
            choices,
            answered: false,
            online_only: Some(0),
        });
        self.asks_about_stops();
    }

    fn stop_choices(&self, reason: StopReason) -> Vec<StopChoice> {
        match (self.root.two_way, reason) {
            (true, StopReason::LooksEmpty) => vec![StopChoice::BringBack],
            (true, _) => vec![StopChoice::BringBack, StopChoice::ApplyDeletions],
            (false, StopReason::LooksEmpty) => Vec::new(),
            (false, _) => vec![StopChoice::KeepHere, StopChoice::ApplyDeletions],
        }
    }

    fn asks_about_stops(&mut self) {
        self.summary.state = AccountState::SafetyStop;
        self.status = AccountStatus::new(AccountState::SafetyStop, self.summary.email.clone());
    }

    /// The answers that were being carried out are lost, as in a restart: the user is asked again.
    fn loses_answers(&mut self) {
        let reasons: Vec<StopReason> = self.stops.iter().map(|stop| stop.reason).collect();
        let choices: Vec<_> = reasons
            .into_iter()
            .map(|reason| self.stop_choices(reason))
            .collect();
        for (stop, choices) in self.stops.iter_mut().zip(choices) {
            stop.answered = false;
            stop.choices = choices;
        }
        self.asks_about_stops();
    }
}

/// Sets what the words after `settings` say.
fn change_settings(settings: &mut Settings, what: &[&str]) -> Result<(), String> {
    let known = |word: &str, yes: &str, no: &str| match word {
        _ if word == yes => Ok(Some(true)),
        _ if word == no => Ok(Some(false)),
        "unknown" => Ok(None),
        _ => Err(format!("neither {yes}, {no} nor unknown: {word}")),
    };
    let set = |word: &str| known(word, "on", "off")?.ok_or_else(|| "on or off".to_owned());
    match what {
        ["read"] => {}
        ["login", on, answer @ ..] => {
            let answer: Option<LoginAnswer> =
                answer.first().map(|answer| named(answer)).transpose()?;
            settings.start_at_login = StartAtLogin {
                on: known(on, "on", "off")?,
                answer,
                details: answer.map(|_| "made up for a test".to_owned()),
            };
        }
        ["tray", on] => settings.show_tray = set(on)?,
        ["has-tray", has] => settings.tray_available = known(has, "yes", "no")?,
        ["metered", on] => settings.pause_on_metered = set(on)?,
        ["network", is] => settings.metered = known(is, "metered", "unmetered")?,
        ["appearance", appearance] => settings.appearance = named(appearance)?,
        _ => return Err(format!("no such setting: {}", what.join(" "))),
    }
    Ok(())
}

/// The arguments of a call for a page of a folder, as [`FakeAccounts::calls`] has them.
fn page_arguments(account: &str, folder: Option<&str>, after: Option<&(String, String)>) -> String {
    let folder = folder.unwrap_or("-");
    match after {
        Some((name, _)) => format!("{account}, {folder}, after {name}"),
        None => format!("{account}, {folder}"),
    }
}

fn number(text: &str) -> Result<u64, String> {
    text.parse().map_err(|_| format!("no such number: {text}"))
}

/// Gives the account at `row` a state, with the problem the daemon would tell of it; its id.
fn take_state(
    state: &mut State,
    row: &str,
    what: &str,
    reason: Option<&str>,
) -> Result<String, String> {
    let new: AccountState = named(what)?;
    let account = account_at(state, row)?;
    let mut status = AccountStatus::new(new, account.summary.email.clone());
    match new {
        AccountState::GettingReady => status.phase = reason.map(named).transpose()?,
        AccountState::FolderProblem => status.folder_problem = reason.map(named).transpose()?,
        AccountState::SetupAgain => status.notice = reason.map(named).transpose()?,
        AccountState::FilesUnavailable => {
            status.files_unavailable = reason.map(named).transpose()?;
            status.files_command = (status.files_unavailable == Some(FilesUnavailable::NoFuse))
                .then(|| "sudo dnf install fuse3".to_owned());
        }
        AccountState::Waiting => {
            status.problem = reason.map(named).transpose()?;
            status.retry_at = Some(now() + 3600);
        }
        AccountState::UpToDate => {
            status.last_sync = Some(now() - 120);
            status.files_to_fix = Some(0);
        }
        _ => status.reason = reason.map(named).transpose()?,
    }
    let why = status.reason;
    account.summary.state = new;
    account.status = status;
    let failed = matches!(
        new,
        AccountState::SignedOut
            | AccountState::SecretStoreMissing
            | AccountState::NoDefaultKeyring
            | AccountState::DriveReplaced
            | AccountState::Database
            | AccountState::FolderProblem
            | AccountState::FilesUnavailable
            | AccountState::Waiting
    );
    account.problem = AccountProblem {
        details: failed.then(|| {
            format!(
                "Asya Drive error: {}\nThe service said: made up for a test",
                reason.unwrap_or(what)
            )
        }),
        organisation: Some("Example University".to_owned()),
        admin_consent_address: (why == Some(StatusReason::AdminConsentRequired)).then(|| {
            format!(
                "https://login.microsoftonline.com/{BUILT_IN}/adminconsent?client_id={BUILT_IN}"
            )
        }),
        project: None,
        uploads: None,
    };
    Ok(account.summary.id.clone())
}

fn account_at<'a>(state: &'a mut State, row: &str) -> Result<&'a mut Account, String> {
    row.parse::<usize>()
        .ok()
        .and_then(|row| row.checked_sub(1))
        .and_then(|row| state.accounts.get_mut(row))
        .ok_or_else(|| format!("no such account: {row}"))
}

fn sign_in_steps(plan: &str, reason: Option<&str>) -> Result<Vec<SignInStep>, String> {
    Ok(match plan {
        "store" => Vec::new(),
        "waiting" => vec![opened()],
        "no_browser" => vec![SignInStep::BrowserFailed],
        "keyring" => vec![SignInStep::WaitingForKeyring],
        "creating" => vec![SignInStep::CreatingKeyring],
        "saved" => vec![SignInStep::Saved {
            account: String::new(),
            goes_on: false,
        }],
        "goes_on" => vec![
            SignInStep::Saved {
                account: String::new(),
                goes_on: true,
            },
            opened(),
        ],
        "ok" => vec![
            opened(),
            SignInStep::Succeeded {
                account: String::new(),
            },
        ],
        code => vec![SignInStep::Failed(sign_in_error(code, reason)?)],
    })
}

impl Backend for FakeAccounts {
    fn list_accounts(&self) -> BoxFuture<'_, Result<Vec<AccountSummary>, DaemonError>> {
        self.answered("ListAccounts", "", |fake| {
            let state = fake.state();
            if let Some(error) = &state.list_error {
                return Err(DaemonError::Failed(error.clone()));
            }
            Ok(state
                .accounts
                .iter()
                .filter(|account| account.library.is_none())
                .map(|account| account.summary.clone())
                .collect())
        })
    }

    fn list_libraries(&self) -> BoxFuture<'_, Result<Vec<LibrarySummary>, DaemonError>> {
        self.answered("ListLibraries", "", |fake| {
            let state = fake.state();
            let libraries = state.accounts.iter().filter_map(|row| {
                let own = row.library.as_ref()?;
                Some(LibrarySummary {
                    id: row.summary.id.clone(),
                    account: own.account.clone(),
                    site: Some(own.site.clone()),
                    library: own.library.clone(),
                    state: row.status.state,
                    setup_finished: row.summary.setup_finished,
                    read_only: false,
                })
            });
            Ok(libraries.collect())
        })
    }

    fn library_details(
        &self,
        library: String,
    ) -> BoxFuture<'_, Result<LibraryDetails, DaemonError>> {
        self.answered("LibraryDetails", &library.clone(), move |fake| {
            let own = fake.account(&library, |row| row.library.clone())?;
            let own = own.ok_or_else(|| {
                DaemonError::InvalidArgument("that is an account, not a library".to_owned())
            })?;
            Ok(LibraryDetails {
                address: Some(site_address(&own.site, Some(&own.library))),
                organisation: Some("Contoso".to_owned()),
                writing: Writing::Possible,
                read_only_news: None,
                starts_with: None,
            })
        })
    }

    fn sites_access(
        &self,
        account: String,
        again: bool,
    ) -> BoxFuture<'_, Result<SitesAccessAnswer, DaemonError>> {
        self.answered("SitesAccess", &format!("{account}, {again}"), |_| {
            Ok(SitesAccessAnswer {
                access: Some(PermissionAccess {
                    access: Access::Granted,
                    own_client: false,
                    consent_address: None,
                    details: None,
                }),
                trouble: None,
            })
        })
    }

    fn find_sites(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        words: String,
        _next: Option<String>,
    ) -> BoxFuture<'_, Result<SitePage, DaemonError>> {
        self.answered("FindSites", &format!("{account}, {words}"), move |_| {
            let words = words.to_lowercase();
            let found = SITES
                .iter()
                .filter(|site| site.0.to_lowercase().contains(&words));
            Ok(SitePage {
                sites: found
                    .map(|site| FoundSite {
                        // An id has no spaces.
                        id: site.1.to_owned(),
                        name: site.0.to_owned(),
                        address: Some(site_address(site.0, None)),
                    })
                    .collect(),
                ..SitePage::default()
            })
        })
    }

    fn site_libraries(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        site: String,
        _next: Option<String>,
    ) -> BoxFuture<'_, Result<SiteLibraryPage, DaemonError>> {
        self.answered(
            "SiteLibraries",
            &format!("{account}, {site}"),
            move |fake| {
                let state = fake.state();
                let has = SITES.iter().find(|known| known.1 == site);
                let name_of_site = has.map_or("", |known| known.0);
                let libraries = has.map_or(&[][..], |known| known.2).iter().map(|name| {
                    let here = state.accounts.iter().find(|row| {
                        row.library.as_ref().is_some_and(|own| {
                            own.account == account
                                && own.site == name_of_site
                                && own.library == *name
                        })
                    });
                    FoundLibrary {
                        drive: format!("{site}/{name}"),
                        name: (*name).to_owned(),
                        address: Some(site_address(name_of_site, Some(name))),
                        added: here.map(|row| LibraryHere {
                            library: row.summary.id.clone(),
                            path: row.details.path.clone(),
                        }),
                        also_with: None,
                    }
                });
                Ok(SiteLibraryPage {
                    libraries: libraries.collect(),
                    next: None,
                    trouble: None,
                })
            },
        )
    }

    fn library_shortcuts(
        &self,
        _caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<LibraryShortcuts, DaemonError>> {
        self.answered("LibraryShortcuts", &account, |_| {
            Ok(LibraryShortcuts::default())
        })
    }

    fn caller_left(&self, caller: &OwnedUniqueName) {
        self.state()
            .sign_ins
            .retain(|sign_in| sign_in.to != *caller);
    }

    fn account_status(&self, account: String) -> BoxFuture<'_, Result<AccountStatus, DaemonError>> {
        self.answered("AccountStatus", &account.clone(), move |fake| {
            fake.works("AccountStatus")?;
            fake.account(&account, |known| known.status.clone())
        })
    }

    fn account_storage(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountStorage, DaemonError>> {
        self.answered("AccountStorage", &account.clone(), move |fake| {
            fake.works("AccountStorage")?;
            fake.account(&account, |known| known.storage.clone())
        })
    }

    fn account_details(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountDetails, DaemonError>> {
        self.answered("AccountDetails", &account.clone(), move |fake| {
            fake.account(&account, |known| known.details.clone())
        })
    }

    fn account_problem(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountProblem, DaemonError>> {
        self.answered("AccountProblem", &account.clone(), move |fake| {
            fake.account(&account, |known| known.problem.clone())
        })
    }

    fn check_now(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("CheckNow", &account.clone(), move |fake| {
            fake.account(&account, |_| ())
        })
    }

    fn check_secret_store(&self) -> BoxFuture<'_, SecretStoreState> {
        self.answered("CheckSecretStore", "", |_| SecretStoreState {
            state: SecretStoreAvailability::Available,
            reason: None,
        })
    }

    fn unlock_keyring(&self) -> BoxFuture<'_, ()> {
        self.answered("UnlockKeyring", "", |_| ())
    }

    fn begin_sign_in(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let arguments = format!("{provider}, {}", client_id.unwrap_or_default());
        self.answered("BeginSignIn", &arguments, move |fake| {
            fake.start_sign_in(caller, None, None)
        })
    }

    fn cancel_sign_in(
        &self,
        _caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("CancelSignIn", &id.clone(), move |fake| {
            let steps = vec![SignInStep::Failed(SignInError {
                code: "aborted".to_owned(),
                details: "Asya Drive error: aborted".to_owned(),
                ..SignInError::default()
            })];
            fake.advance(&id, steps);
            Ok(())
        })
    }

    fn sign_in_address(
        &self,
        _caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.answered("SignInAddress", &id.clone(), move |fake| {
            let state = fake.state();
            if state
                .sign_ins
                .iter()
                .any(|sign_in| sign_in.id == id && sign_in.google)
            {
                return Ok(format!(
                    "https://accounts.google.com/o/oauth2/v2/auth?client_id={GOOGLE_CLIENT}&state={SECRET_STATE}"
                ));
            }
            Ok(format!(
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?client_id={BUILT_IN}&state={SECRET_STATE}"
            ))
        })
    }

    fn reauthenticate_account(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.answered("ReauthenticateAccount", &account.clone(), move |fake| {
            fake.start_sign_in(caller, Some(account), None)
        })
    }

    fn set_client_id(
        &self,
        caller: OwnedUniqueName,
        account: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let arguments = format!("{account}, {}", client_id.unwrap_or_default());
        self.answered("SetClientId", &arguments, move |fake| {
            fake.start_sign_in(caller, Some(account), None)
        })
    }

    fn install_kind(&self) -> InstallKind {
        self.state().build.0
    }

    fn released_at(&self) -> Option<i64> {
        self.state().build.1
    }

    fn check_new_version(&self) -> BoxFuture<'_, Result<NewVersion, DaemonError>> {
        self.answered("CheckNewVersion", "", |fake| {
            Ok(fake.state().new_version.clone())
        })
    }

    /// A check that hangs goes on, as one does that the cancel has overtaken.
    fn cancel_new_version(&self) {
        self.called("CancelNewVersion", "");
    }

    fn providers(&self) -> Vec<(String, String)> {
        self.state().providers.clone()
    }

    /// Any text with `"installed"` in it is a desktop client's file here, and one with `"web"` that
    /// of another type.
    fn read_client_file(
        &self,
        _caller: OwnedUniqueName,
        file: OwnedFile,
    ) -> BoxFuture<'_, Result<ClientDraft, DaemonError>> {
        let text = read_whole(file);
        self.answered("ReadClientFile", "", move |fake| {
            let mut state = fake.state();
            let problem = if text.contains("\"installed\"") {
                None
            } else if text.contains("\"web\"") {
                Some(ClientFileProblem::NotDesktop)
            } else {
                Some(ClientFileProblem::NotAClient)
            };
            state.received = text;
            Ok(if problem.is_some() {
                ClientDraft {
                    problem,
                    ..ClientDraft::default()
                }
            } else {
                ClientDraft {
                    draft: Some(state.keep(GOOGLE_CLIENT)),
                    client_id: Some(GOOGLE_CLIENT.to_owned()),
                    project: Some("asya-drive-made-up".to_owned()),
                    ..ClientDraft::default()
                }
            })
        })
    }

    fn check_client(
        &self,
        _caller: OwnedUniqueName,
        client_id: String,
        secret: OwnedFile,
    ) -> BoxFuture<'_, Result<ClientCheck, DaemonError>> {
        let secret = read_whole(secret);
        self.answered("CheckClient", &client_id.clone(), move |fake| {
            let mut state = fake.state();
            let id_problem = if client_id.is_empty() {
                Some(ClientIdProblem::Empty)
            } else if client_id.ends_with(GOOGLE_END) {
                None
            } else {
                Some(ClientIdProblem::Malformed)
            };
            let secret_problem = if secret.is_empty() {
                Some(ClientSecretProblem::Empty)
            } else if secret.contains('*') {
                Some(ClientSecretProblem::Hidden)
            } else if secret.ends_with(GOOGLE_END) {
                Some(ClientSecretProblem::IsTheId)
            } else {
                None
            };
            state.received = secret;
            let good = id_problem.is_none() && secret_problem.is_none();
            Ok(ClientCheck {
                draft: good.then(|| state.keep(&client_id)),
                id_problem,
                secret_problem,
            })
        })
    }

    fn use_client_of(
        &self,
        _caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<ClientDraft, DaemonError>> {
        self.answered("UseClientOf", &account.clone(), move |fake| {
            let client_id = fake.account(&account, |known| known.details.client_id.clone())?;
            Ok(ClientDraft {
                draft: Some(fake.state().keep(&client_id)),
                client_id: Some(client_id),
                ..ClientDraft::default()
            })
        })
    }

    fn drop_client(
        &self,
        _caller: OwnedUniqueName,
        draft: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("DropClient", &draft.clone(), move |fake| {
            fake.state().drafts.remove(&draft);
            Ok(())
        })
    }

    fn begin_sign_in_with_client(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        draft: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let arguments = format!("{provider}, {draft}");
        self.answered("BeginSignInWithClient", &arguments, move |fake| {
            fake.start_sign_in(caller, None, Some(&draft))
        })
    }

    fn set_client(
        &self,
        caller: OwnedUniqueName,
        account: String,
        draft: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let arguments = format!("{account}, {draft}");
        self.answered("SetClient", &arguments, move |fake| {
            fake.start_sign_in(caller, Some(account), Some(&draft))
        })
    }

    fn google_page(
        &self,
        _caller: OwnedUniqueName,
        account: Option<String>,
        draft: Option<String>,
        page: GooglePage,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let about = if draft.is_some() {
            "a draft"
        } else if account.is_some() {
            "an account"
        } else {
            "nothing"
        };
        self.answered("GooglePage", &format!("{page:?}, {about}"), move |_| {
            let project = if about == "nothing" {
                ""
            } else {
                "?project=asya-drive-made-up"
            };
            Ok(match page {
                GooglePage::NewClient => {
                    "https://console.cloud.google.com/auth/overview/personal".to_owned()
                }
                GooglePage::NewProject => {
                    "https://console.cloud.google.com/projectcreate".to_owned()
                }
                GooglePage::EnableApi => format!(
                    "https://console.cloud.google.com/apis/enableflow;apiid=drive.googleapis.com{project}"
                ),
                GooglePage::Clients => {
                    format!("https://console.developers.google.com/auth/clients{project}")
                }
                GooglePage::Audience => {
                    format!("https://console.developers.google.com/auth/audience{project}")
                }
                GooglePage::Branding => {
                    format!("https://console.developers.google.com/auth/branding{project}")
                }
                GooglePage::DataAccess => {
                    format!("https://console.developers.google.com/auth/scopes{project}")
                }
                GooglePage::Connections => "https://myaccount.google.com/connections".to_owned(),
            })
        })
    }

    fn rename_account(
        &self,
        account: String,
        name: String,
    ) -> BoxFuture<'_, Result<RenameResult, DaemonError>> {
        self.answered(
            "RenameAccount",
            &format!("{account}, {name}"),
            move |fake| {
                fake.account(&account, |known| known.summary.name = name)?;
                fake.send(Event::AccountsChanged);
                Ok(RenameResult::Ok)
            },
        )
    }

    fn sign_out(
        &self,
        caller: OwnedUniqueName,
        account: String,
        when_store_unreachable: WhenStoreUnreachable,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let defer = when_store_unreachable == WhenStoreUnreachable::Defer;
        let arguments = format!("{account}, {}", if defer { "defer" } else { "refuse" });
        self.answered("SignOut", &arguments, move |fake| {
            let mut state = fake.state();
            if let SignOutPlan::Refuse(error) = &state.sign_out_plan {
                return Err(error.clone());
            }
            if defer {
                state.sign_out_plan = SignOutPlan::Finish(SignOutResult::Ok, None, None);
            }
            let id = state.id();
            state.sign_outs.insert(id.clone(), (caller, account));
            drop(state);
            fake.sign_out_goes(&id);
            Ok(id)
        })
    }

    fn cancel_sign_out(
        &self,
        _caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("CancelSignOut", &id.clone(), move |fake| {
            let sign_out = fake.state().sign_outs.remove(&id);
            if let Some((to, _)) = sign_out {
                fake.send(Event::SignOutProgress {
                    to,
                    id,
                    step: SignOutStep::Finished {
                        result: SignOutResult::Cancelled,
                        reason: None,
                        details: None,
                    },
                });
            }
            Ok(())
        })
    }

    fn folder_tree_status(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FolderTreeStatus, DaemonError>> {
        self.answered("FolderTreeStatus", &account, |fake| {
            fake.works("FolderTreeStatus")?;
            let state = fake.state();
            Ok(state.tree.status(state.listed))
        })
    }

    fn folder_tree_summary(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FolderTreeSummary, DaemonError>> {
        self.answered("FolderTreeSummary", &account, |fake| {
            fake.works("FolderTreeSummary")?;
            let state = fake.state();
            Ok(state.tree.summary(state.listed))
        })
    }

    fn list_remote_folders(
        &self,
        account: String,
        folder: Option<String>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> BoxFuture<'_, Result<RemoteFolderPage, DaemonError>> {
        let arguments = page_arguments(&account, folder.as_deref(), after.as_ref());
        self.answered("ListRemoteFolders", &arguments, move |fake| {
            fake.works("ListRemoteFolders")?;
            let state = fake.state();
            state
                .tree
                .list(folder.as_deref(), after.as_ref(), limit, state.listed)
        })
    }

    fn list_remote_others(
        &self,
        account: String,
        folder: Option<String>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> BoxFuture<'_, Result<RemoteOtherPage, DaemonError>> {
        let arguments = page_arguments(&account, folder.as_deref(), after.as_ref());
        self.answered("ListRemoteOthers", &arguments, move |fake| {
            fake.works("ListRemoteOthers")?;
            Ok(fake
                .state()
                .tree
                .list_others(folder.as_deref(), after.as_ref(), limit))
        })
    }

    fn selection(&self, account: String) -> BoxFuture<'_, Result<Selection, DaemonError>> {
        self.answered("Selection", &account, |fake| {
            fake.works("Selection")?;
            Ok(Selection {
                excluded: fake.state().tree.selection(),
            })
        })
    }

    fn preview_selection(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        excluded: Vec<String>,
        include: Vec<String>,
        check: Option<String>,
    ) -> BoxFuture<'_, Result<SelectionPreview, DaemonError>> {
        let arguments = format!(
            "{account}, {}, {}, {}",
            excluded.join(" "),
            include.join(" "),
            check.as_deref().unwrap_or("-")
        );
        self.answered("PreviewSelection", &arguments, move |fake| {
            fake.works("PreviewSelection")?;
            if check.as_ref().is_some_and(|check| check != CHECK_TOKEN) {
                return Err(DaemonError::UnknownCheck(
                    "no check has this token".to_owned(),
                ));
            }
            let state = fake.state();
            state
                .tree
                .preview(&excluded, &include, check.is_some(), state.listed)
        })
    }

    fn apply_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
        excluded: Vec<String>,
        include: Vec<String>,
        grace: u32,
    ) -> BoxFuture<'_, Result<SelectionAnswer, DaemonError>> {
        let arguments = format!(
            "{account}, {}, {}, {grace}",
            excluded.join(" "),
            include.join(" ")
        );
        self.answered("ApplySelection", &arguments, move |fake| {
            fake.works("ApplySelection")?;
            let (result, change) = fake.state().tree.apply(
                caller,
                account.clone(),
                (excluded.as_slice(), include.as_slice()),
                grace,
            )?;
            if result == SelectionResult::Applied {
                fake.tree_changed();
                fake.send(Event::AccountChanged(account));
            }
            Ok(SelectionAnswer { result, change })
        })
    }

    fn pending_change(
        &self,
        _caller: OwnedUniqueName,
        id: String,
        step: ChangeStep,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let member = match step {
            ChangeStep::Hold => "HoldPendingChange",
            ChangeStep::Release => "ReleasePendingChange",
            ChangeStep::Commit => "CommitPendingChange",
            ChangeStep::Cancel => "CancelPendingChange",
        };
        self.answered(member, &id.clone(), move |fake| {
            fake.works(member)?;
            let ended = match step {
                ChangeStep::Hold | ChangeStep::Release => {
                    let state = fake.state();
                    state.deciding.iter().any(|waiting| waiting.id == id)
                        || state.on_demand.waits(&id)
                        || state.tree.waits(&id)
                }
                ChangeStep::Commit => fake.end_change(Some(&id), ChangeResult::Applied),
                ChangeStep::Cancel => fake.end_change(Some(&id), ChangeResult::Cancelled),
            };
            ended.then_some(()).ok_or_else(|| {
                DaemonError::UnknownChange("no change waits under this id".to_owned())
            })
        })
    }

    fn proposed_sync_root(&self, account: String) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.answered("ProposedSyncRoot", &account.clone(), move |fake| {
            fake.account(&account, |known| {
                known
                    .details
                    .path
                    .clone()
                    .unwrap_or_else(|| known.example_folder().to_owned())
            })
        })
    }

    fn check_sync_root(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        self.answered(
            "CheckSyncRoot",
            &format!("{account}, {path}"),
            move |fake| Ok(fake.looks_at(path)),
        )
    }

    fn finish_setup(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        check_token: String,
        excluded: Vec<String>,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let mut arguments = format!("{account}, {check_token}");
        if !excluded.is_empty() {
            arguments = format!("{arguments}, {}", excluded.join(" "));
        }
        self.answered("FinishSetup", &arguments, move |fake| {
            let answer = fake.takes_folder(&account, Some(&check_token), None)?;
            if answer.result == SetupResult::Ok {
                fake.state().tree.store(excluded);
            }
            Ok(answer)
        })
    }

    fn finish_setup_as(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        check_token: Option<String>,
        excluded: Vec<String>,
        files: FilesMode,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let arguments = format!(
            "{account}, {}, {}, {files:?}",
            check_token.as_deref().unwrap_or("-"),
            excluded.join(" ")
        );
        self.answered("FinishSetupAs", &arguments, move |fake| {
            fake.state().on_demand.offered()?;
            let answer = fake.takes_folder(&account, check_token.as_deref(), None)?;
            if answer.result == SetupResult::Ok {
                fake.account(&account, |known| known.files.become_kept(files))?;
                fake.state().tree.store(excluded);
                fake.send(Event::FilesHereChanged(account));
            }
            Ok(answer)
        })
    }

    fn files_here(&self, account: String) -> BoxFuture<'_, Result<FilesHere, DaemonError>> {
        self.answered("FilesHere", &account.clone(), move |fake| {
            fake.files("FilesHere", &account, |all, known| all.here(&known.files))
        })
    }

    fn place_for_files(
        &self,
        account: String,
        folder: Option<String>,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        let arguments = format!("{account}, {}", folder.as_deref().unwrap_or("-"));
        self.answered("PlaceForFiles", &arguments, move |_| {
            Ok(fake_files::place(folder.as_deref()))
        })
    }

    fn keep_everything_in(
        &self,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<ChangeFilesAnswer, DaemonError>> {
        let arguments = format!("{account}, {path}");
        self.answered("KeepEverythingIn", &arguments, move |fake| {
            let answer = fake.files("KeepEverythingIn", &account, |all, known| {
                all.change(&mut known.files, FilesMode::Everything)
            })?;
            fake.send(Event::FilesHereChanged(account));
            Ok(answer)
        })
    }

    fn change_files(
        &self,
        account: String,
        files: FilesMode,
        free_up: bool,
    ) -> BoxFuture<'_, Result<ChangeFilesAnswer, DaemonError>> {
        let arguments = format!("{account}, {files:?}, {free_up}");
        self.answered("ChangeFiles", &arguments, move |fake| {
            let answer = fake.files("ChangeFiles", &account, |all, known| {
                all.change(&mut known.files, files)
            })?;
            fake.send(Event::FilesHereChanged(account));
            Ok(answer)
        })
    }

    fn list_always_kept(
        &self,
        account: String,
        after: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<AlwaysKeptPage, DaemonError>> {
        let arguments = format!("{account}, {}, {limit}", after.as_deref().unwrap_or("-"));
        self.answered("ListAlwaysKept", &arguments, move |fake| {
            fake.files("ListAlwaysKept", &account, |_, known| {
                Ok(known.files.page(after.as_deref(), limit))
            })
        })
    }

    fn set_always_kept(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        kept: bool,
        grace: u32,
        _tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        let arguments = format!(
            "{}, {:?}, {}, {kept}, {grace}",
            files.account.as_deref().unwrap_or("-"),
            files.are,
            fake_files::shown(&files.paths)
        );
        self.answered("SetAlwaysKept", &arguments, move |fake| {
            fake.takes_files("SetAlwaysKept", caller, &files, Some(kept), grace)
        })
    }

    fn free_up_space(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        grace: u32,
        _tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        let arguments = format!(
            "{}, {:?}, {}, {grace}",
            files.account.as_deref().unwrap_or("-"),
            files.are,
            fake_files::shown(&files.paths)
        );
        self.answered("FreeUpSpace", &arguments, move |fake| {
            fake.takes_files("FreeUpSpace", caller, &files, None, grace)
        })
    }

    fn freed_up(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        change: String,
    ) -> BoxFuture<'_, Result<FreedUp, DaemonError>> {
        self.answered("FreedUp", &format!("{account}, {change}"), move |fake| {
            fake.files("FreedUp", &account, |all, _| all.freed(&change))
        })
    }

    fn stop_fetch(&self, account: String, fetch: u64) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("StopFetch", &format!("{account}, {fetch}"), move |fake| {
            fake.files("StopFetch", &account, |_, known| {
                known
                    .progress
                    .transfers
                    .retain(|transfer| transfer.fetch != Some(fetch));
                Ok(())
            })?;
            fake.send(Event::SyncProgressChanged(account));
            Ok(())
        })
    }

    fn files_not_opened(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FilesNotOpened, DaemonError>> {
        self.answered("FilesNotOpened", &account.clone(), move |fake| {
            fake.files("FilesNotOpened", &account, |_, known| {
                Ok(known.files.not_opened())
            })
        })
    }

    fn dismiss_files_not_opened(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("DismissFilesNotOpened", &account.clone(), move |fake| {
            fake.files("DismissFilesNotOpened", &account, |_, known| {
                known.files.dismiss();
                Ok(())
            })?;
            fake.send(Event::FilesHereChanged(account));
            Ok(())
        })
    }

    fn locate_sync_root(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        self.answered(
            "LocateSyncRoot",
            &format!("{account}, {path}"),
            move |fake| {
                let check = fake.looks_at(path);
                if check.result == FolderCheckResult::Same {
                    fake.account(&account, Account::goes_well)?;
                    fake.send(Event::AccountChanged(account));
                }
                Ok(check)
            },
        )
    }

    fn use_sync_root(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        check_token: String,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let arguments = format!("{account}, {check_token}");
        self.answered("UseSyncRoot", &arguments, move |fake| {
            fake.takes_folder(&account, Some(&check_token), Some("/srv/example/Other"))
        })
    }

    fn download_again(&self, account: String) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        self.answered("DownloadAgain", &account.clone(), move |fake| {
            fake.takes_folder(&account, None, None)
        })
    }

    fn continue_with_folder(
        &self,
        account: String,
        files: u64,
        more: bool,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let arguments = format!("{account}, {files}, {more}");
        self.answered("ContinueWithFolder", &arguments, move |fake| {
            fake.takes_folder(&account, None, None)
        })
    }

    fn prepare_adopt_drive(
        &self,
        _caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<DriveAdoption, DaemonError>> {
        self.answered("PrepareAdoptDrive", &account, |fake| {
            fake.works("PrepareAdoptDrive")?;
            Ok(DriveAdoption {
                files: 1204,
                excluded_folders: 0,
                drive_token: CHECK_TOKEN.to_owned(),
                drive: None,
            })
        })
    }

    fn adopt_replaced_drive(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        drive_token: String,
    ) -> BoxFuture<'_, Result<AdoptResult, DaemonError>> {
        let arguments = format!("{account}, {drive_token}");
        self.answered("AdoptReplacedDrive", &arguments, move |fake| {
            fake.works("AdoptReplacedDrive")?;
            fake.account(&account, Account::goes_well)?;
            fake.send(Event::AccountChanged(account));
            Ok(AdoptResult::Ok)
        })
    }

    fn adopt_drive_in_folder(
        &self,
        _caller: OwnedUniqueName,
        account: String,
        check_token: String,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let arguments = format!("{account}, {check_token}");
        self.answered("AdoptDriveInFolder", &arguments, move |fake| {
            fake.works("AdoptDriveInFolder")?;
            if fake.account(&account, |known| known.summary.state)? != AccountState::DriveReplaced {
                return Err(DaemonError::NotReplaced("it is the same drive".to_owned()));
            }
            fake.takes_folder(&account, Some(&check_token), Some("/srv/example/Other"))
        })
    }

    fn sync_both_ways(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("SyncBothWays", &account.clone(), move |fake| {
            fake.works("SyncBothWays")?;
            fake.account(&account, |known| known.root.two_way = true)?;
            fake.send(Event::AccountChanged(account));
            Ok(())
        })
    }

    fn sync_issues(&self, account: String) -> BoxFuture<'_, Result<SyncIssues, DaemonError>> {
        self.answered("SyncIssues", &account.clone(), move |fake| {
            fake.works("SyncIssues")?;
            fake.account(&account, |known| SyncIssues {
                known: !known.issues_unknown,
                groups: known.issues.iter().map(Issues::count).collect(),
            })
        })
    }

    fn sync_issue_items(
        &self,
        account: String,
        group: IssueGroup,
        section: IssueSection,
        after_id: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<IssuePage, DaemonError>> {
        let after = after_id.unwrap_or_default();
        let arguments = format!("{account}, {group:?}, {section:?}, {after}, {limit}");
        self.answered("SyncIssueItems", &arguments, move |fake| {
            fake.works("SyncIssueItems")?;
            fake.account(&account, |known| {
                let Some(files) = known
                    .issues
                    .iter()
                    .find(|known| (known.group, known.section) == (group, section))
                else {
                    return IssuePage::default();
                };
                let after = after.parse::<u32>().ok();
                let mut left = files
                    .numbers()
                    .filter(|number| after.is_none_or(|after| *number > after));
                let most = usize::try_from(limit).unwrap_or(usize::MAX);
                IssuePage {
                    items: left
                        .by_ref()
                        .take(most)
                        .map(|number| files.item(number))
                        .collect(),
                    more: left.next().is_some(),
                }
            })
        })
    }

    fn retry_sync_issues(
        &self,
        account: String,
        group: IssueGroup,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered(
            "RetrySyncIssues",
            &format!("{account}, {group:?}"),
            move |fake| {
                fake.works("RetrySyncIssues")?;
                fake.syncs(&account)
            },
        )
    }

    fn dismiss_sync_issues(
        &self,
        account: String,
        group: IssueGroup,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered(
            "DismissSyncIssues",
            &format!("{account}, {group:?}"),
            move |fake| {
                fake.works("DismissSyncIssues")?;
                fake.account(&account, |known| {
                    for files in &mut known.issues {
                        files.news &= files.group != group;
                    }
                })?;
                fake.send(Event::SyncIssuesChanged(account));
                Ok(())
            },
        )
    }

    fn dismiss_notices(
        &self,
        account: String,
        group: IssueGroup,
        until: i64,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let arguments = format!("{account}, {group:?}");
        self.answered("DismissNotices", &arguments, move |fake| {
            fake.works("DismissNotices")?;
            fake.account(&account, |known| {
                for files in &mut known.issues {
                    if files.group == group {
                        let read = u32::try_from(until + 1 - files.since).unwrap_or(0);
                        files.from = read.clamp(files.from, files.to);
                    }
                }
                known.drop_empty();
            })?;
            fake.send(Event::SyncIssuesChanged(account));
            Ok(())
        })
    }

    fn answer_deleted_links(
        &self,
        account: String,
        items: Vec<String>,
        answer: LinkAnswer,
    ) -> BoxFuture<'_, Result<u32, DaemonError>> {
        let arguments = format!("{account}, {answer:?}, {}", items.len());
        self.answered("AnswerDeletedLinks", &arguments, move |fake| {
            fake.works("AnswerDeletedLinks")?;
            fake.syncs(&account)?;
            fake.take_documents(account, IssueGroup::LinkDeleted, &items)
        })
    }

    fn restore_documents(
        &self,
        account: String,
        items: Vec<String>,
    ) -> BoxFuture<'_, Result<u32, DaemonError>> {
        let arguments = format!("{account}, {}", items.len());
        self.answered("RestoreDocuments", &arguments, move |fake| {
            fake.works("RestoreDocuments")?;
            if !fake.account(&account, |known| known.root.two_way)? {
                return Err(DaemonError::OnlyDownloads("made up for a test".to_owned()));
            }
            fake.syncs(&account)?;
            fake.take_documents(account, IssueGroup::LinkInTrash, &items)
        })
    }

    fn conflicts(
        &self,
        account: String,
        before: Option<u64>,
        limit: u32,
    ) -> BoxFuture<'_, Result<ConflictPage, DaemonError>> {
        self.answered("Conflicts", &account.clone(), move |fake| {
            fake.works("Conflicts")?;
            fake.account(&account, |known| {
                let mut older = known
                    .conflicts
                    .iter()
                    .filter(|conflict| before.is_none_or(|before| conflict.id < before));
                let limit = usize::try_from(limit).unwrap_or(usize::MAX);
                let conflicts: Vec<Conflict> = older.by_ref().take(limit).cloned().collect();
                let next = conflicts
                    .last()
                    .map(|last| last.id)
                    .filter(|_| older.next().is_some());
                ConflictPage {
                    next,
                    not_found: if next.is_none() { known.not_found } else { 0 },
                    waits_for: known.conflicts_wait,
                    conflicts,
                }
            })
        })
    }

    fn keep_conflict_version(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflict: u64,
        generation: String,
        keep: KeptVersion,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        let arguments = format!("{account}, {conflict}, {generation}, {keep:?}, {grace}");
        self.answered("KeepConflictVersion", &arguments, move |fake| {
            fake.works("KeepConflictVersion")?;
            let decision = Decision::Keep(conflict, keep);
            fake.decide(caller, account, decision, Some(&generation), grace)
        })
    }

    fn review_conflict(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflict: u64,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        let arguments = format!("{account}, {conflict}, {grace}");
        self.answered("ReviewConflict", &arguments, move |fake| {
            fake.works("ReviewConflict")?;
            fake.decide(caller, account, Decision::Both(vec![conflict]), None, grace)
        })
    }

    fn review_conflicts(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflicts: Vec<u64>,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        let arguments = format!("{account}, {}, {grace}", conflicts.len());
        self.answered("ReviewConflicts", &arguments, move |fake| {
            fake.works("ReviewConflicts")?;
            fake.decide(caller, account, Decision::Both(conflicts), None, grace)
        })
    }

    fn web_page(
        &self,
        account: String,
        item: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let arguments = format!("{account}, {}", item.as_deref().unwrap_or("the trash"));
        self.answered("WebPage", &arguments, move |fake| {
            fake.works("WebPage")?;
            Ok(item.map_or_else(
                || "https://drive.google.com/drive/trash".to_owned(),
                |item| format!("https://drive.google.com/open?id={item}"),
            ))
        })
    }

    fn safety_stops(&self, account: String) -> BoxFuture<'_, Result<Vec<SafetyStop>, DaemonError>> {
        self.answered("SafetyStops", &account.clone(), move |fake| {
            fake.works("SafetyStops")?;
            fake.account(&account, |known| known.stops.clone())
        })
    }

    fn safety_stop_files(
        &self,
        account: String,
        stop: String,
        offset: u32,
        limit: u32,
        sort: StopSort,
    ) -> BoxFuture<'_, Result<StopFilePage, DaemonError>> {
        let arguments = format!("{account}, {offset}, {limit}, {sort:?}");
        self.answered("SafetyStopFiles", &arguments, move |fake| {
            fake.works("SafetyStopFiles")?;
            let count = fake.account(&account, |known| {
                known
                    .stops
                    .iter()
                    .find(|known| known.id == stop)
                    .map(|known| known.count)
            })?;
            let count =
                count.ok_or_else(|| DaemonError::UnknownStop("no stop has this id".to_owned()))?;
            let from = u64::from(offset).min(count);
            let to = count.min(from + u64::from(limit));
            Ok(StopFilePage {
                files: (from..to)
                    .map(|place| {
                        // The later ones are larger, and all are in one folder.
                        stop_file(if sort == StopSort::Size {
                            count - 1 - place
                        } else {
                            place
                        })
                    })
                    .collect(),
                more: to < count,
            })
        })
    }

    fn resolve_safety_stop(
        &self,
        account: String,
        stop: String,
        choice: StopChoice,
    ) -> BoxFuture<'_, Result<StopAnswer, DaemonError>> {
        let arguments = format!("{account}, {stop}, {choice:?}");
        self.answered("ResolveSafetyStop", &arguments, move |fake| {
            fake.works("ResolveSafetyStop")?;
            let lasts = fake.state().answers_last;
            let answer = fake.account(&account, |known| {
                let asked = |known: &SafetyStop| known.id == stop && !known.answered;
                let Some(place) = known.stops.iter().position(asked) else {
                    return StopAnswer::Changed;
                };
                if !known.stops[place].choices.contains(&choice) {
                    return StopAnswer::NotOffered;
                }
                if lasts {
                    known.stops[place].answered = true;
                    known.stops[place].choices.clear();
                } else {
                    known.stops.remove(place);
                }
                if known.stops.iter().all(|stop| stop.answered) {
                    known.goes_well();
                }
                StopAnswer::Ok
            })?;
            if answer == StopAnswer::Ok {
                fake.send(Event::AccountChanged(account));
            }
            Ok(answer)
        })
    }

    fn sync_root_status(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<SyncRootStatus, DaemonError>> {
        self.answered("SyncRootStatus", &account.clone(), move |fake| {
            fake.account(&account, |known| known.root.clone())
        })
    }

    fn sync_progress(&self, account: String) -> BoxFuture<'_, Result<SyncProgress, DaemonError>> {
        self.answered("SyncProgress", &account.clone(), move |fake| {
            fake.account(&account, |known| known.progress.clone())
        })
    }

    fn activity(
        &self,
        account: String,
        before: Option<u64>,
        limit: u32,
    ) -> BoxFuture<'_, Result<ActivityPage, DaemonError>> {
        self.answered("Activity", &account.clone(), move |fake| {
            fake.works("Activity")?;
            fake.account(&account, |known| {
                let mut older = known
                    .activity
                    .iter()
                    .filter(|entry| before.is_none_or(|before| entry.id < before));
                let limit = usize::try_from(limit).unwrap_or(usize::MAX);
                ActivityPage {
                    entries: older.by_ref().take(limit).cloned().collect(),
                    more: older.next().is_some(),
                }
            })
        })
    }

    fn pause(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("Pause", &account.clone(), move |fake| {
            fake.account(&account, |known| {
                known.summary.state = AccountState::Paused;
                known.status =
                    AccountStatus::new(AccountState::Paused, known.summary.email.clone());
            })?;
            fake.send(Event::AccountChanged(account));
            Ok(())
        })
    }

    fn sync_anyway(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("SyncAnyway", &account.clone(), move |fake| {
            fake.works("SyncAnyway")?;
            fake.account(&account, |known| {
                known.summary.state = AccountState::Syncing;
                known.status =
                    AccountStatus::new(AccountState::Syncing, known.summary.email.clone());
            })?;
            fake.send(Event::AccountChanged(account));
            Ok(())
        })
    }

    fn settings(&self) -> BoxFuture<'_, Result<Settings, DaemonError>> {
        self.answered("Settings", "", |fake| {
            fake.works("Settings")?;
            Ok(fake.state().settings.clone())
        })
    }

    fn set_start_at_login(&self, on: bool) -> BoxFuture<'_, Result<StartAtLogin, DaemonError>> {
        self.answered("SetStartAtLogin", &on.to_string(), move |fake| {
            fake.works("SetStartAtLogin")?;
            let mut state = fake.state();
            let answer = state.login_answer;
            state.settings.start_at_login = StartAtLogin {
                on: if answer.is_some() {
                    state.settings.start_at_login.on
                } else {
                    Some(on)
                },
                answer,
                details: answer.map(|_| "made up for a test".to_owned()),
            };
            let login = state.settings.start_at_login.clone();
            drop(state);
            fake.send(Event::SettingsChanged);
            Ok(login)
        })
    }

    fn set_show_tray(&self, shown: bool) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("SetShowTray", &shown.to_string(), move |fake| {
            fake.works("SetShowTray")?;
            fake.state().settings.show_tray = shown;
            fake.send(Event::SettingsChanged);
            Ok(())
        })
    }

    fn set_appearance(&self, appearance: Appearance) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("SetAppearance", &format!("{appearance:?}"), move |fake| {
            fake.works("SetAppearance")?;
            fake.state().settings.appearance = appearance;
            fake.send(Event::SettingsChanged);
            Ok(())
        })
    }

    fn set_pause_on_metered(&self, on: bool) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("SetPauseOnMetered", &on.to_string(), move |fake| {
            fake.works("SetPauseOnMetered")?;
            fake.state().settings.pause_on_metered = on;
            fake.send(Event::SettingsChanged);
            Ok(())
        })
    }

    fn take_requested_page(&self) -> BoxFuture<'_, Result<RequestedPage, DaemonError>> {
        self.answered("TakeRequestedPage", "", |fake| {
            Ok(std::mem::take(&mut fake.state().page))
        })
    }

    /// The files of a made-up report. With the names, the accounts' are in it.
    fn prepare_diagnostics(
        &self,
        _caller: OwnedUniqueName,
        include_names: bool,
    ) -> BoxFuture<'_, Result<DiagnosticsPreview, DaemonError>> {
        self.answered(
            "PrepareDiagnostics",
            &include_names.to_string(),
            move |fake| {
                fake.works("PrepareDiagnostics")?;
                let mut state = fake.state();
                let accounts: Vec<String> = state
                    .accounts
                    .iter()
                    .enumerate()
                    .map(|(index, account)| {
                        let named = if include_names {
                            account.summary.name.as_str()
                        } else {
                            ""
                        };
                        format!("Account {}: {named}\n", index + 1)
                    })
                    .collect();
                let log: Vec<String> = (1..=state.log_lines)
                    .map(|line| format!("made-up line {line} of the log\n"))
                    .collect();
                let id = state.id();
                state.reports.push(id.clone());
                if state.reports.len() > 2 {
                    state.reports.remove(0);
                }
                Ok(DiagnosticsPreview {
                    id,
                    files: [
                        ("version.txt", "version 0.0.1\n".to_owned()),
                        ("accounts.txt", accounts.concat()),
                        ("log.txt", log.concat()),
                    ]
                    .map(|(name, text)| DiagnosticsFile {
                        name: name.to_owned(),
                        size: text.len() as u64,
                        text,
                    })
                    .into(),
                })
            },
        )
    }

    /// The archive is a line that names the report.
    fn save_diagnostics(
        &self,
        _caller: OwnedUniqueName,
        id: String,
        file: OwnedFile,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("SaveDiagnostics", &id.clone(), move |fake| {
            fake.works("SaveDiagnostics")?;
            if !fake.state().reports.contains(&id) {
                return Err(DaemonError::UnknownCheck("made up for a test".to_owned()));
            }
            let mut file = File::from(file);
            file.set_len(0)
                .and_then(|()| file.write_all(format!("report {id}\n").as_bytes()))
                .map_err(|error| DaemonError::Failed(error.to_string()))
        })
    }

    fn quit(&self) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("Quit", "", |fake| {
            fake.works("Quit")?;
            fake.send(Event::Quitting);
            Ok(())
        })
    }

    fn resume(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.answered("Resume", &account.clone(), move |fake| {
            fake.account(&account, Account::goes_well)?;
            fake.send(Event::AccountChanged(account));
            Ok(())
        })
    }

    fn open_sync_root(
        &self,
        account: String,
        _activation_token: Option<String>,
    ) -> BoxFuture<'_, Result<ShowResult, DaemonError>> {
        self.answered("OpenSyncRoot", &account, |fake| Ok(fake.state().shows))
    }

    fn show_in_folder(
        &self,
        account: String,
        path: String,
        _activation_token: Option<String>,
    ) -> BoxFuture<'_, Result<ShowResult, DaemonError>> {
        self.answered("ShowInFolder", &format!("{account}, {path}"), |fake| {
            Ok(fake.state().shows)
        })
    }

    fn report_view(
        &self,
        _caller: OwnedUniqueName,
        account: Option<String>,
        page: Page,
        focused: bool,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let arguments = format!("{}, {page:?}, {focused}", account.unwrap_or_default());
        self.answered("ReportView", &arguments, |_| Ok(()))
    }
}
