//! The account screens as a state machine: which page and dialog show, what they say, and what
//! the daemon is asked, for each thing that happens.
//!
//! It does no I/O: [`super::Link`] carries out the [`Effect`]s it returns and feeds back their
//! results as [`Input`]s. That keeps the rules of DESIGN §15 testable without a bus:
//!
//! - **Answers are matched to their questions.** Every call has a number; an answer whose number
//!   is not awaited (it came late, or from before the daemon changed) changes nothing. A sign-in
//!   or sign-out id that arrives after the user cancelled is cancelled at the daemon.
//! - **Progress in any order.** A step can arrive before the answer that names its sign-in: it
//!   waits for the id. Once a sign-in ended nothing after it counts.
//! - **No account is added in silence.** The daemon sends the steps of a sign-in only to the
//!   connection that started it, so every one is of this window. One the user gave up, or the
//!   window lost sight of, is cancelled at the daemon and followed to its end: if it succeeds all
//!   the same, its account is shown and named, once the list has it and a page can say it.
//! - **One read of a kind at a time.** While one is under way another is not sent; a change
//!   heard of meanwhile makes it run once more, so the last answer is never an old one.
//! - **What syncs is shown calmly.** A change between Syncing and Up to date, or
//!   between Syncing and waiting for an unmetered network, shows once it has lasted a second; the
//!   machine asks for the time with [`Effect::Wait`].
//! - **An empty list is never guessed.** The welcome page shows only when the daemon said there
//!   are no accounts; a list that could not be read has its own page.
//!
//! What only a Google account has is in `google`, the Folder step in `setup`, which folders sync in
//! `choosing`, an account that has a folder in `syncing`, the pages with a long list in `lists`,
//! what the user wants of files that changed in two places in `conflicts`, the safety page in
//! `stops`, and Asya Drive's settings and the page a notification asks for in `preferences`. "Save
//! diagnostics" is in `diagnostics`, and files that download when they are opened in `on_demand`.
//! `SharePoint` libraries, the dialogs about them and the permissions an account can be given besides are in
//! `libraries`, and the page that adds one in `finding`.
//!
//! Text from the daemon is made safe for display by [`super::words`] and `crate::text`; ids are
//! kept only when they have the shape of one.

mod choosing;
mod conflicts;
mod diagnostics;
mod documents;
mod finding;
mod google;
mod libraries;
mod lists;
mod on_demand;
mod preferences;
mod setup;
mod stops;
mod syncing;
mod version;

#[cfg(test)]
pub(super) use choosing::PATIENCE;

use std::{
    collections::{HashMap, VecDeque},
    mem,
    sync::Arc,
    time::Duration,
};

use asya_drive_desktop::SignInAddress;
use asya_drive_ipc::{
    DaemonError,
    types::{
        AccountDetails, AccountProblem, AccountState, AccountStatus, AccountStorage,
        AccountSummary, ActivityPage, AddLibraryAnswer, AddressAnswer, AdoptResult, AlwaysKeptPage,
        Appearance, ChangeFilesAnswer, ChangeOutcome, ChangeStep, ClientCheck, ClientDraft,
        ConflictAnswer, ConflictPage, DiagnosticsPreview, DriveAdoption, FilesAnswer, FilesHere,
        FilesMode, FilesNotOpened, FolderCheck, FolderTreeStatus, FolderTreeSummary, FreedUp,
        GooglePage, InstallKind, IssueGroup, IssuePage, IssueSection, LibraryDetails,
        LibraryShortcuts, LibrarySummary, LinkAnswer, NewVersion, Page as ReportedPage, Permission,
        PermissionAccess, RemoteFolderPage, RemoteOtherPage, RenameResult, RequestedPage,
        SafetyStop, SelectionAnswer, SelectionPreview, Settings, SetupAnswer, ShowResult,
        SignInError, SignInStep, SignOutResult, SignOutStep, SiteLibraryPage, SitePage,
        SitesAccessAnswer, SitesTrouble, StartAtLogin, StatusReason, StopAnswer, StopChoice,
        StopFilePage, StopSort, SyncIssues, SyncProgress, SyncRootStatus, TreeProblem,
        WhenStoreUnreachable, check_name, codes, is_id,
    },
};

use super::{
    files::Wish,
    format::{Clock, wait_end},
    new_version::ReleaseAddress,
    open::{GoogleAddress, SiteAddress},
    paged::Cursor,
    sealed::Sealed,
    service::Service,
    states::{self, Facts, tilde},
    system::HERE,
    tree::{Ask, Selected},
    view::{
        Action, Button, DialogKind, DialogView, Mark, Once, Row, Screen, SignInStage, SignInView,
        Switch, Toast, Tone, UnavailableView, View, tabs,
    },
    words::{
        self, Added, Purpose, Unread,
        google::{TypedId, answers},
    },
};
use crate::{
    appearance::Choice as ColourChoice,
    text::{details_from_outside, from_outside, is_valid_version, isolated},
};

pub use diagnostics::{Place, ReportFile};
pub use google::ClientFile;

pub use conflicts::{Decided, Decision};
pub use on_demand::{Chosen, Named};

use choosing::{Changes, Choosing, Goes};
use diagnostics::Report;
use documents::Work;
use finding::{Adding, Finding};
use google::ClientForm;
use libraries::{Library, StoppingLibrary};
use lists::Listing;
use on_demand::{Changing, FilesPage, Stayed};
use preferences::{Preferences, Requested};
use setup::{FolderStep, Leaves};
use stops::StopPage;
use syncing::{Repair, RepairStep, Syncing};
use version::Version;

/// The most steps kept for a sign-in or sign-out whose id has not arrived yet; a real one sends
/// a handful.
const EARLY_LIMIT: usize = 32;

/// How many ended sign-ins are remembered, so that nothing after an end counts.
const ENDED_LIMIT: usize = 32;

/// What is said of an answer that cannot be read.
const OTHER_VERSION: &str =
    "The background service is another version and answered something this window can't read.";

/// A call to the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Call {
    /// `ListAccounts`.
    Accounts,
    /// The `RedirectUri` property.
    RedirectUri,
    /// `AccountStatus`.
    Status(String),
    /// `AccountProblem`.
    Problem(String),
    /// `AccountStorage`.
    Storage(String),
    /// `AccountDetails`.
    Details(String),
    /// `CheckNow`.
    CheckNow(String),
    /// `UnlockKeyring`.
    Unlock,
    /// `BeginSignIn`, with the user's own client ID if any.
    BeginSignIn(Option<String>),
    /// `ReauthenticateAccount`.
    SignInAgain(String),
    /// `SetClientId`; `None` for the built-in one.
    SetClientId(String, Option<String>),
    /// `CancelSignIn`.
    CancelSignIn(String),
    /// `SignInAddress`, to copy it.
    CopyAddress(String),
    /// `SignInAddress`, to open it again.
    OpenAddress(String),
    /// `RenameAccount`.
    Rename(String, String),
    /// `SignOut`; `true` to remove the account even when the password store cannot be reached.
    SignOut(String, bool),
    /// `CancelSignOut`.
    CancelSignOut(String),
    /// `ReportView`.
    Report(Shown),
    /// `ProposedSyncRoot`.
    ProposedFolder(String),
    /// `CheckSyncRoot`, of the path the user gave.
    CheckFolder(String, String),
    /// `FinishSetup`, with the token of a check and the folders left out.
    FinishSetup(String, String, Vec<String>),
    /// `ListRemoteFolders` or `ListRemoteOthers`: a page of what is in a folder.
    Level(String, Ask),
    /// `Selection`.
    Selection(String),
    /// `FolderTreeSummary`.
    Summary(String),
    /// `PreviewSelection`, with the token of a check for an account without a folder.
    Weigh(String, Arc<Selected>, Option<String>),
    /// `ApplySelection`, and for how many seconds it can be taken back.
    Apply(String, Arc<Selected>, u32),
    /// `HoldPendingChange`, `ReleasePendingChange`, `CommitPendingChange` or `CancelPendingChange`.
    Change(String, ChangeStep),
    /// `FolderTreeStatus`.
    Tree(String),
    /// `LocateSyncRoot`, of a path.
    LocateFolder(String, String),
    /// `UseSyncRoot`, with the token of a check.
    UseFolder(String, String),
    /// `DownloadAgain`.
    DownloadAgain(String),
    /// `LocateSyncRoot` of the folder that lost its marker: how much is in it.
    CountFolder(String, String),
    /// `ContinueWithFolder`, with the number of files the user was told of, and whether they were told
    /// that there are more.
    GoOnWithFolder(String, u64, bool),
    /// `PrepareAdoptDrive`.
    PrepareAdopt(String),
    /// `AdoptReplacedDrive`, with the token that names the drive.
    AdoptDrive(String, String),
    /// `CheckSyncRoot`, of a path for the drive that replaced the account's.
    CheckForDrive(String, String),
    /// `AdoptDriveInFolder`, with the token of that check.
    AdoptIn(String, String),
    /// `SyncBothWays`.
    SyncBothWays(String),
    /// `SyncRootStatus`.
    Folder(String),
    /// `FinishSetupAs`: this account, with the folder of this check, without these folders, its files kept so.
    FinishSetupAs(String, Option<String>, Vec<String>, FilesMode),
    /// `FilesHere`.
    FilesHere(String),
    /// `ChangeFiles`; `true` to free space afterwards.
    ChangeFiles(String, FilesMode, bool),
    /// `PlaceForFiles`: where the files of this account would go, in this folder or by themselves.
    PlaceForFiles(String, Option<String>),
    /// `KeepEverythingIn`, this place.
    KeepEverythingIn(String, String),
    /// `ListAlwaysKept`: what comes after this path, at most so many.
    Kept(String, Option<String>, u32),
    /// `SetAlwaysKept`: these, or no longer.
    SetKept(String, Named, bool),
    /// `FreeUpSpace`; without a path of everything that isn't always kept.
    FreeUp(String, Named),
    /// `FreedUp`: how this change ended.
    FreedUp(String, String),
    /// `StopFetch`.
    StopFetch(String, u64),
    /// `FilesNotOpened`.
    NotOpened(String),
    /// `DismissFilesNotOpened`.
    DismissNotOpened(String),
    /// `SyncProgress`.
    Progress(String),
    /// `Activity`: the newest entries.
    Activity(String),
    /// `OpenSyncRoot`.
    OpenFolder(String),
    /// `ShowInFolder`, of a path inside the sync folder.
    ShowFile(String, String),
    /// `Pause`.
    Pause(String),
    /// `Resume`.
    Resume(String),
    /// `SyncIssues`.
    Issues(String),
    /// `SyncIssueItems`: a page of the files of a group in a section.
    IssueItems(String, IssueGroup, IssueSection, Cursor),
    /// `RetrySyncIssues`.
    RetryIssues(String, IssueGroup),
    /// `DismissSyncIssues`.
    DismissIssues(String, IssueGroup),
    /// `DismissNotices`, up to this time.
    DismissNotices(String, IssueGroup, i64),
    /// `SyncIssueItems`, as many as one call gives: the documents of a group in a section, after the one with
    /// this id.
    IssueIds(String, IssueGroup, IssueSection, Option<String>),
    /// `AnswerDeletedLinks`: what is wanted of these documents.
    AnswerLinks(String, LinkAnswer, Vec<String>),
    /// `RestoreDocuments`.
    RestoreDocuments(String, Vec<String>),
    /// `WebPage`, of this item, or of the drive's trash.
    WebPage(String, Option<String>),
    /// `Activity`: a page of all of it.
    Entries(String, Cursor),
    /// `Conflicts`: a page of the files that changed in two places.
    Conflicts(String, Cursor),
    /// `Conflicts`, as many as one call gives, before the one with this id: to know them all.
    ConflictIds(String, u64),
    /// `KeepConflictVersion`, `ReviewConflict` or `ReviewConflicts`.
    Decide(String, Decided),
    /// `SafetyStops`.
    Stops(String),
    /// `SafetyStopFiles`: the first files of the stop with this id.
    StopPreview(String, String),
    /// `SafetyStopFiles`: a page of all of them.
    StopFiles(String, String, StopSort, Cursor),
    /// `ResolveSafetyStop`.
    AnswerStop(String, String, StopChoice),
    /// `SyncAnyway`.
    SyncAnyway(String),
    /// `Settings`.
    Settings,
    /// `SetStartAtLogin`.
    SetLogin(bool),
    /// `SetShowTray`.
    SetTray(bool),
    /// `SetPauseOnMetered`.
    SetMetered(bool),
    /// `SetAppearance`.
    SetAppearance(Appearance),
    /// `TakeRequestedPage`.
    TakePage,
    /// The `Providers` property.
    Providers,
    /// The `InstallKind` and `ReleasedAt` properties.
    Installed,
    /// `CheckNewVersion`: only ever for the user who pressed the button.
    CheckNewVersion,
    /// `CancelNewVersion`.
    CancelNewVersion,
    /// `ReadClientFile`.
    ReadClientFile(Sealed),
    /// `CheckClient`: the ID, and the secret on its way.
    CheckClient(String, Sealed),
    /// `UseClientOf` this account.
    UseClientOf(String),
    /// `DropClient`, of this draft.
    DropClient(String),
    /// `BeginSignInWithClient`, for a Google account with this draft.
    BeginWithClient(String),
    /// `SetClient`: this account, with this draft.
    SetClient(String, String),
    /// `GooglePage`, about an account or a draft; `true` to copy the address, `false` to open it.
    GooglePage(Option<String>, Option<String>, GooglePage, bool),
    /// `PrepareDiagnostics`; `true` with the names of files, folders and accounts.
    PrepareDiagnostics(bool),
    /// `SaveDiagnostics`: the report with this id, into this file.
    SaveDiagnostics(String, ReportFile),
    /// `ListLibraries`.
    Libraries,
    /// `LibraryDetails`.
    LibraryDetails(String),
    /// `SitesAccess`; `true` to ask Microsoft also when it refused a moment ago.
    SitesAccess(String, bool),
    /// `BeginPermission`.
    BeginPermission(String, Permission),
    /// `FindSites`: these words, none for the followed ones, and from where on.
    FindSites(String, String, Option<String>),
    /// `SiteLibraries`: of this site, and from where on.
    SiteLibraries(String, String, Option<String>),
    /// `LookAtAddress`.
    LookAtAddress(String, String),
    /// `LibraryShortcuts`.
    Shortcuts(String),
    /// `AddLibrary`: with this drive, starting with the folder of this id and name.
    AddLibrary(String, String, Option<(String, Option<String>)>),
    /// `StopLibrary`.
    StopLibrary(String),
    /// `CancelLibrary`: only while its setup is not finished.
    CancelLibrary(String),
    /// `DismissReadOnly`.
    DismissReadOnly(String),
    /// `TryWritingAgain`.
    TryWriting(String),
    /// `ListRemoteFolders`, for where the folder with this id is.
    FindFolder(String, String),
    /// `Quit`.
    Quit,
}

impl Call {
    /// How many entries of the activity [`Call::Activity`] reads.
    pub const RECENT: u32 = syncing::RECENT;

    /// For how many seconds a choice about conflicts can be taken back.
    pub const GRACE: u32 = choosing::GRACE;

    /// How many files of a stop [`Call::StopPreview`] reads.
    pub const PREVIEW: u32 = stops::PREVIEW;

    /// It changes something, and nobody can tell what became of it when no answer comes: the user is told.
    const fn can_be_lost(&self) -> bool {
        matches!(
            self,
            Self::Apply(..)
                | Self::Decide(..)
                | Self::FreeUp(..)
                | Self::SetKept(..)
                | Self::ChangeFiles(..)
                | Self::KeepEverythingIn(..)
        )
    }

    /// `SignOut`'s choice when the password store cannot be reached.
    #[must_use]
    pub const fn when_unreachable(defer: bool) -> WhenStoreUnreachable {
        if defer {
            WhenStoreUnreachable::Defer
        } else {
            WhenStoreUnreachable::Refuse
        }
    }
}

/// What `ReportView` says the window shows.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Shown {
    /// The account on its page.
    pub account: Option<String>,
    /// The page.
    pub page: ReportedPage,
    /// The window is the active one.
    pub focused: bool,
}

/// What a call answered.
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    /// Nothing to say.
    Done,
    /// It answered a call about files, and this version cannot read what.
    Unreadable,
    /// The accounts.
    Accounts(Vec<AccountSummary>),
    /// The redirect address of a user's own client ID.
    RedirectUri(String),
    /// An account's status.
    Status(AccountStatus),
    /// What stands behind it.
    Problem(AccountProblem),
    /// An account's storage.
    Storage(AccountStorage),
    /// An account's details.
    Details(AccountDetails),
    /// The id of the sign-in or sign-out that started.
    Started(String),
    /// A sign-in's address, checked to be Microsoft's or Google's sign-in page. Its `Debug` does not
    /// show it.
    Address(SignInAddress),
    /// How a rename went.
    Renamed(RenameResult),
    /// The path proposed for a new sync folder.
    Path(String),
    /// What a check of a folder found.
    Check(Box<FolderCheck>),
    /// How a change of the sync folder went.
    Setup(Box<SetupAnswer>),
    /// The account's folder tree.
    Tree(FolderTreeStatus),
    /// A folder with some of its subfolders.
    Folders(Box<RemoteFolderPage>),
    /// Some of what cannot be chosen in a folder.
    Others(RemoteOtherPage),
    /// The folders left out.
    Selection(Vec<String>),
    /// The size of the drive, and what of it is kept.
    Summary(FolderTreeSummary),
    /// What a choice of folders would do.
    Preview(Box<SelectionPreview>),
    /// What became of one.
    Applied(SelectionAnswer),
    /// What merging with the new drive means.
    Adoption(DriveAdoption),
    /// How taking the new drive went.
    Adopted(AdoptResult),
    /// The disk and the trash of the sync folder.
    Folder(SyncRootStatus),
    /// What syncs.
    Progress(SyncProgress),
    /// What was done.
    Activity(ActivityPage),
    /// Whether the desktop showed something.
    Shown(ShowResult),
    /// How many files do not sync, and why.
    Issues(SyncIssues),
    /// Some of them.
    IssueItems(IssuePage),
    /// The safety stops, the one to answer first.
    Stops(Vec<SafetyStop>),
    /// Some of the files of one.
    StopFiles(StopFilePage),
    /// What became of an answer to one.
    StopAnswer(StopAnswer),
    /// What holds for the whole of Asya Drive.
    Settings(Settings),
    /// How starting at login stands.
    Login(StartAtLogin),
    /// The page a notification or the tray asked for.
    Page(RequestedPage),
    /// What accounts can be added of: each provider's name at the daemon, and what it is called.
    Providers(Vec<(String, String)>),
    /// The package this version came in, and when it was released, if it was.
    Installed(InstallKind, Option<i64>),
    /// What a check for a newer version found, and when it said so.
    NewVersion(Box<NewVersion>, i64),
    /// The client in a file, or of an account.
    Client(Box<ClientDraft>),
    /// What is wrong with a typed client, if anything.
    ClientChecked(ClientCheck),
    /// For how many documents a wish is taken.
    Taken(u32),
    /// Some of the files that changed in two places.
    Conflicts(ConflictPage),
    /// What became of a choice about them.
    Decided(ConflictAnswer),
    /// The address of a page of Google's, checked to be that page.
    GooglePage(GoogleAddress),
    /// A report for "Save diagnostics", to be read before it is saved.
    Diagnostics(Box<DiagnosticsPreview>),
    /// How an account's files are kept.
    FilesHere(Box<FilesHere>),
    /// What came of changing that.
    FilesChanged(Box<ChangeFilesAnswer>),
    /// Some of what is always kept.
    Kept(AlwaysKeptPage),
    /// What came of a wish about files.
    Files(Box<FilesAnswer>),
    /// How freeing space ended.
    Freed(Box<FreedUp>),
    /// The files that could not be opened.
    NotOpened(Box<FilesNotOpened>),
    /// The libraries of all accounts.
    Libraries(Vec<LibrarySummary>),
    /// What only a library has.
    LibraryDetails(Box<LibraryDetails>),
    /// Whether an account may look for sites.
    SitesAccess(Box<SitesAccessAnswer>),
    /// Some of the sites that were found.
    Sites(Box<SitePage>),
    /// Some of a site's libraries.
    SiteLibraries(Box<SiteLibraryPage>),
    /// Where an address leads.
    AddressAt(Box<AddressAnswer>),
    /// The shortcuts of the user's drive that lead to a library.
    Shortcuts(Box<LibraryShortcuts>),
    /// What came of adding a library.
    LibraryAdded(Box<AddLibraryAnswer>),
    /// Whether a library whose setup was cancelled ended.
    Cancelled(bool),
}

impl Reply {
    /// The same answer, which came at `now`: where the window says later how old it is.
    #[must_use]
    pub fn at(self, now: i64) -> Self {
        match self {
            Self::NewVersion(answer, _) => Self::NewVersion(answer, now),
            // The page counts down: the moment to ask again becomes the seconds until then.
            Self::Sites(mut page) => {
                wait_from(now, page.trouble.as_mut());
                Self::Sites(page)
            }
            Self::AddressAt(mut answer) => {
                wait_from(now, answer.trouble.as_mut());
                Self::AddressAt(answer)
            }
            other => other,
        }
    }
}

/// Makes the moment `trouble` ends the seconds until then.
fn wait_from(now: i64, trouble: Option<&mut SitesTrouble>) {
    if let Some(until) = trouble.and_then(|trouble| trouble.retry_at.as_mut()) {
        *until = until.saturating_sub(now).max(1);
    }
}

/// Why a call has no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallError {
    /// The daemon said no, and why.
    Refused(DaemonError),
    /// The daemon does not know the call, or answered something this version cannot read: it is
    /// of another version.
    Unsupported,
    /// No answer: the daemon or the bus is gone or silent. The connection pages say so
    /// ([`super::Link`] reports it); nothing here does.
    Lost,
}

/// A page of the project: its address is fixed in this program, or made by it of a version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectPage {
    /// The source code.
    Source,
    /// Where problems are reported.
    Issues,
    /// A version, or all of them.
    Release(ReleaseAddress),
}

impl ProjectPage {
    /// The address.
    #[must_use]
    pub fn address(&self) -> &str {
        match self {
            Self::Source => "https://github.com/dogusp/asya-drive",
            Self::Issues => "https://github.com/dogusp/asya-drive/issues",
            Self::Release(page) => page.as_str(),
        }
    }
}

/// What the user did in the desktop's folder chooser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Chose the folder with this path.
    Folder(String),
    /// Chose one whose path is not text.
    NotText,
    /// Closed it.
    Cancelled,
    /// Nothing: the desktop has none.
    Unavailable,
}

/// What a wait is for; [`Input::Elapsed`] gives it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Timer {
    /// Typing in the folder field stopped, if this was the last change.
    CheckFolder(u32),
    /// A change of this account's state has lasted long enough to show.
    Calm(String, u32),
    /// This account has synced long enough for the Transfers card.
    Transfers(String, u32),
    /// The button that opens this account's folder is free again.
    Opening(String, u32),
    /// **Check now** has changed nothing about this account's rest, which ends at that time.
    Rest(String, i64),
    /// The desktop has been asked about starting at login for a while, if this was the last time.
    Login(u32),
    /// This folder of the drive has been read for a moment.
    SlowFolder(String),
    /// The call with this number, about a folder of the drive, takes too long.
    LateFolder(u64),
    /// The daemon was busy: it can be asked for this folder again.
    AskFolder(String),
    /// The folder tree may be read again.
    TreeRest,
    /// A second went by, for a countdown.
    Second,
    /// The clicks on the folders rest, if this was the last one.
    Weigh(u32),
    /// The daemon should have said long ago what became of this change.
    Overdue(String),
    /// Whether the answer to the safety stop on the page is carried out can be asked again.
    StopRest,
    /// How freeing space of this account ends, with this change, can be asked again.
    Freeing(String, String),
    /// The page that finds sites can ask again what it could not be told, unless it asked since.
    FindAgain(u32),
    /// Where the folder is that a library's setup starts with can be asked again.
    FindStart,
}

/// Something that happened.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    /// The daemon answers, its owner checked, and its signals are being listened to. Carries its
    /// version.
    Connected(String),
    /// The daemon is gone, or changed: nothing asked of it before counts any more.
    Disconnected,
    /// The answer to the [`Effect::Call`] with the same number.
    Answered(u64, Result<Reply, CallError>),
    /// `AccountsChanged`.
    AccountsChanged,
    /// `AccountChanged`.
    AccountChanged(String),
    /// `SignInProgress`.
    SignIn(String, SignInStep),
    /// `SignOutProgress`.
    SignOut(String, SignOutStep),
    /// `FolderTreeChanged`.
    TreeChanged(String),
    /// `PendingChangeFinished`.
    ChangeFinished(String, ChangeOutcome),
    /// `SyncProgressChanged`.
    ProgressChanged(String),
    /// `ConflictsChanged`.
    ConflictsChanged(String),
    /// `ActivityChanged`.
    ActivityChanged(String),
    /// `SyncIssuesChanged`.
    IssuesChanged(String),
    /// `FilesHereChanged`.
    FilesHereChanged(String),
    /// The file chooser of [`Effect::ChooseFiles`] closed.
    FilesChosen(Chosen),
    /// A button of the account with this id, in Settings.
    ActOnAccount(String, Action),
    /// What has this path is no longer to be always kept.
    StopKeeping(String),
    /// The download with this number is to stop: it runs because its file was opened.
    StopFetch(String),
    /// **Free up {size} now** was ticked or cleared.
    FreeUpNow(bool),
    /// `SettingsChanged`.
    SettingsChanged,
    /// `PageRequested`: a notification or the tray asked for a page.
    PageRequested,
    /// `Quitting`: the daemon stops because the user said so, and the window goes with it.
    Quitting,
    /// The time of an [`Effect::Wait`] is over.
    Elapsed(Timer),
    /// The folder chooser of [`Effect::ChooseFolder`] closed.
    FolderChosen(Choice),
    /// Opening the page of the sign-in with this id again ended: a browser opened, or none did.
    AddressOpened(String, bool),
    /// Opening a page of the project failed.
    PageNotOpened(ProjectPage),
    /// Opening a page of Google's failed.
    GoogleNotOpened(GoogleAddress),
    /// Opening a page of `SharePoint` failed.
    SiteNotOpened(SiteAddress),
    /// **Add a library** to the account with this id.
    AddLibrary(String),
    /// The libraries of the account with this id are to be hidden in the sidebar, or shown again.
    FoldLibraries(String, bool),
    /// The text in the field that finds a site; `true` when it is to be searched for however short it is.
    TypeSite(String, bool),
    /// A row of the page that asks which service, by the provider's name.
    ChooseService(String),
    /// The two fields of a Google client: what the ID's is, and the secret, sealed.
    TypeClient(TypedId, Sealed),
    /// The file of a client: chosen, dropped, or its whole text pasted into a field.
    ClientFile(ClientFile),
    /// A file was dropped on the page: its address.
    DropFile(String),
    /// **Use the client of {account}**, by the account's id.
    UseClientOf(String),
    /// A row of **What does Google's page say?**, by Google's code.
    GoogleSays(String),
    /// **How to make one** in Settings, for the account with this id.
    ClientHelp(String),
    /// Where the report is to be saved, for the question with this number.
    ReportPlace(u32, Place),
    /// The file for the report, for the same question, or why it could not be opened.
    ReportFile(u32, Result<ReportFile, String>),
    /// What became of showing a saved report in its folder.
    ReportShown(ReportFile, ShowResult),
    /// **Include file, folder and account names** was ticked or cleared.
    IncludeNames(bool),
    /// A button or a key.
    Act(Action),
    /// The account with this id was chosen in the sidebar.
    Show(String),
    /// A tab of Settings.
    Tab(usize),
    /// The text in the Sign in page's client ID field.
    TypeClientId(String),
    /// **Save and sign in**, with the text in the field.
    SaveClientId(String),
    /// **Change…** in Settings, for the account with this id.
    ChangeClientId(String),
    /// **Sign out** in Settings, for the account with this id.
    AskSignOut(String),
    /// **Try again** in Settings' Storage row, for the account with this id.
    CheckAccount(String),
    /// The text in the Name field of the account with this id changed; it is saved with
    /// [`Input::Rename`], or when the field leaves the screen.
    TypeName(String, String),
    /// The name typed for the account with this id is to be saved.
    Rename(String, String),
    /// The text in the Folder step's field changed.
    TypeFolder(String),
    /// **Open** in Settings, for the folder of the account with this id.
    OpenFolder(String),
    /// Of the account with the first id, the entry of the recent activity with the second was
    /// chosen: its file is shown.
    ShowFile(String, String),
    /// The rows of the long list with these keys are the first and the last on screen.
    RowsSeen(String, String),
    /// The row with this key was chosen: it opens or closes.
    OpenRow(String),
    /// The button of the row with this key.
    PressRow(String),
    /// Another button of the row with this key.
    ActOnRow(String, Action),
    /// A button of the conflict with this key, whose versions were on screen as the text in the middle says
    /// ([`super::view::ConflictView::stamp`]).
    ActOnConflict(String, String, Action),
    /// The box of the row with this key.
    TurnRow(String),
    /// The rows beside the one with this key are to open, and it.
    OpenBeside(String),
    /// **Choose folders** in Settings, for the account with this id.
    ChooseFolders(String),
    /// **Show in folder** of the row with this key.
    ShowRow(String),
    /// **Copy the path** of the row with this key.
    CopyRow(String),
    /// **Copy details** of the row with this key.
    CopyRowDetails(String),
    /// An answer to the safety stop with this id, by the name QML knows it by.
    AnswerStop(String, String),
    /// The action of the dialog about a folder: yes to the question with this number.
    AnswerFolder(u32),
    /// A switch of Settings › General or Settings › Sync was turned on or off.
    Switch(Switch, bool),
    /// A row of the Appearance box in Settings was chosen.
    ChooseAppearance(ColourChoice),
    /// The window closes: what was typed is saved.
    Closing,
    /// The card of the account with this id came into view in Settings.
    CardShown(String),
    /// The window became the active one, or no longer is.
    Focused(bool),
    /// The toast with this number was on screen for its time.
    ToastShown(u32),
    /// The pointer or the keyboard focus came to the toast with this number, or left it.
    ToastHeld(u32, bool),
}

/// What the machine asks [`super::Link`] to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Call the daemon; answer with [`Input::Answered`] and the same number.
    Call(u64, Call),
    /// Put this text on the clipboard.
    Copy(String),
    /// Put the sign-in address on the clipboard, marked as a secret.
    CopyAddress(SignInAddress),
    /// Open the page of the sign-in with this id in the browser; answer with
    /// [`Input::AddressOpened`] and the same id.
    OpenAddress(String, SignInAddress),
    /// Open a page of the project; answer with [`Input::PageNotOpened`] when it fails.
    OpenPage(ProjectPage),
    /// Open a page of Google's; answer with [`Input::GoogleNotOpened`] when it fails.
    OpenGoogle(GoogleAddress),
    /// Open a page of `SharePoint`; answer with [`Input::SiteNotOpened`] when it fails.
    OpenSite(SiteAddress),
    /// Open the desktop's file chooser for a client's file; answer with [`Input::ClientFile`].
    ChooseClientFile,
    /// Open the file at this address, which was dropped; answer the same way.
    OpenDropped(String),
    /// Ask with the desktop's save dialog where the report goes; answer with [`Input::ReportPlace`] and
    /// the same number.
    ChooseReportPlace(u32),
    /// Close that dialog: nobody waits for its answer any more.
    CloseReportPlace,
    /// Open the file at this address for the report; answer with [`Input::ReportFile`] and the same
    /// number.
    OpenReportFile(u32, String),
    /// Show a saved report in its folder; answer with [`Input::ReportShown`].
    ShowReport(ReportFile),
    /// Ask for the desktop's attention.
    Alert,
    /// Remember the account shown last.
    Remember(Option<String>),
    /// Remember the accounts whose libraries are hidden in the sidebar.
    Fold(Vec<String>),
    /// Answer with [`Input::Elapsed`] after this time.
    Wait(Timer, Duration),
    /// Open the desktop's folder chooser, in this folder if one is given; answer with
    /// [`Input::FolderChosen`].
    ChooseFolder(Option<String>),
    /// Open it for several files, or folders, starting in this folder; answer with [`Input::FilesChosen`].
    ChooseFiles {
        /// Folders are chosen, not files.
        folders: bool,
        /// Where it starts.
        from: Option<String>,
    },
    /// Close the window.
    Quit,
}

/// What is known of an account.
#[derive(Debug, Clone)]
struct Account {
    summary: AccountSummary,
    status: Option<AccountStatus>,
    /// Why the last read of the status gave none; `problem` then holds what the daemon said.
    status_unread: Option<Unread>,
    /// A status that waits for its `AccountProblem`, so the header changes once.
    next_status: Option<AccountStatus>,
    problem: AccountProblem,
    details: Option<AccountDetails>,
    /// `AccountDetails` has answered, even if it could not say.
    details_read: bool,
    storage: Option<AccountStorage>,
    /// Why the last read of the storage gave none; `storage` is then what an earlier one gave.
    storage_unread: Option<Unread>,
    /// Its folder and its syncing.
    syncing: Syncing,
    /// It has been shown, so all of it is kept up to date.
    loaded: bool,
    name_error: &'static str,
    /// The text in its Name field, while it is not saved.
    typed_name: Option<String>,
    /// The name sent last, until a list read after it says what the name is.
    sent_name: Option<String>,
    /// The name to send after the one under way, or once the daemon answers again.
    next_name: Option<String>,
    /// A name the daemon was sent once without an answer. It gets it a second time, no more.
    tried_name: Option<String>,
    /// What Microsoft says of uploads over 250 MB, once there are such files.
    uploads: Option<PermissionAccess>,
    /// What only a `SharePoint` library has; absent for an account.
    library: Option<Box<Library>>,
}

impl Account {
    fn new(summary: AccountSummary) -> Self {
        Self {
            summary,
            status: None,
            status_unread: None,
            next_status: None,
            problem: AccountProblem::default(),
            details: None,
            details_read: false,
            storage: None,
            storage_unread: None,
            syncing: Syncing::default(),
            loaded: false,
            name_error: "",
            typed_name: None,
            sent_name: None,
            next_name: None,
            tried_name: None,
            uploads: None,
            library: None,
        }
    }

    /// `name` was sent and nobody answered: it waits to be sent again, unless a newer one does.
    /// Gives whether it is given up instead, as this was the second time.
    fn unanswered(&mut self, name: &str) -> bool {
        self.sent_name = None;
        if self.next_name.is_some() {
            return false;
        }
        if self.tried_name.take().as_deref() == Some(name) {
            return true;
        }
        self.tried_name = Some(name.to_owned());
        self.next_name = Some(name.to_owned());
        false
    }

    fn id(&self) -> &str {
        &self.summary.id
    }

    /// What it is called once everything sent and still to be sent is done.
    fn given_name(&self) -> &str {
        self.next_name
            .as_ref()
            .or(self.sent_name.as_ref())
            .unwrap_or(&self.summary.name)
    }
}

/// The list of accounts, as far as it is known.
#[derive(Debug, Clone, PartialEq, Eq)]
enum List {
    /// Not read since the daemon answered.
    Loading,
    /// It could not be read; the daemon's message, and whether **Try again** runs.
    Unavailable { message: String, retrying: bool },
    /// Read.
    Known,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    /// The selected account's page, or the welcome page without accounts.
    Account,
    /// The add-account flow; `from_settings` is where it goes back to. Without an attempt it asks which
    /// service.
    AddAccount {
        from_settings: bool,
    },
    /// The Folder step of the machine's `folder`; `from_settings` as above.
    Folder {
        from_settings: bool,
    },
    /// The files of the selected account that can't sync; the machine's `listing`.
    Files,
    /// Everything Asya Drive did in it; the machine's `listing`.
    Activity,
    /// Its files that changed in two places; the machine's `listing`.
    Conflicts,
    /// Its safety stop; the machine's `stop`.
    Stop,
    /// Which of the selected account's folders sync; the machine's `choice`.
    Choose,
    /// What of its files is on this computer; the machine's `files_page`.
    Here,
    /// All the files of the stop; the machine's `listing`, and `stop` behind it.
    StopFiles,
    /// Adding a library to an account; the machine's `finding`.
    AddLibrary,
    Settings,
}

/// What a sign-in is for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Purposes {
    /// Adding a OneDrive account, on the Sign in page.
    Add,
    /// Adding a Google account, with the client in the machine's `client`.
    AddGoogle,
    /// Signing in again, in the Sign in dialog; `built_in` also goes back to Asya Drive's own
    /// client ID.
    Again { account: String, built_in: bool },
    /// Signing in with another client ID, in the client ID dialog.
    Client {
        account: String,
        client_id: Option<String>,
    },
    /// Giving a Google account another client or secret, in its dialog.
    GoogleClient { account: String },
    /// Asking Microsoft for one permission more, in the dialog for that.
    Permission {
        account: String,
        permission: Permission,
    },
}

impl Purposes {
    /// It ends with a new account.
    const fn adds(&self) -> bool {
        matches!(self, Self::Add | Self::AddGoogle)
    }

    /// It starts with the client in the machine's `client`.
    const fn takes_a_client(&self) -> bool {
        matches!(self, Self::AddGoogle | Self::GoogleClient { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Stage {
    /// Nothing runs.
    Ready,
    /// The daemon was asked, or checks the password store. After an error, that error stays on
    /// screen meanwhile.
    Starting(Option<Box<SignInError>>),
    /// In the browser, on this host; or no browser could be opened.
    Waiting { host: String, no_browser: bool },
    /// The password store shows its own window: to unlock, or to create a keyring.
    Keyring { creating: bool },
    /// Signed in; the list that holds the new account is on its way.
    Finishing(String),
    /// It failed.
    Failed(Box<SignInError>),
}

/// The one sign-in the window can run at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Attempt {
    purpose: Purposes,
    stage: Stage,
    /// The call that starts it, until it answers.
    begin: Option<u64>,
    /// The daemon's id for it.
    id: Option<String>,
    /// Steps that came before the id.
    early: Vec<(String, SignInStep)>,
    /// The client ID it was started with, as far as the window knows it.
    client_id: Option<String>,
    /// While it waits in the browser: what the user says stands on Google's page, as a code of a failed
    /// sign-in.
    asked: Option<&'static str>,
}

impl Attempt {
    fn new(purpose: Purposes) -> Self {
        Self {
            purpose,
            stage: Stage::Ready,
            begin: None,
            id: None,
            early: Vec::new(),
            client_id: None,
            asked: None,
        }
    }

    /// Whether the daemon works on it.
    fn runs(&self) -> bool {
        matches!(
            self.stage,
            Stage::Starting(_) | Stage::Waiting { .. } | Stage::Keyring { .. }
        )
    }

    fn account(&self) -> Option<&str> {
        match &self.purpose {
            Purposes::Add | Purposes::AddGoogle => None,
            Purposes::Again { account, .. }
            | Purposes::Client { account, .. }
            | Purposes::GoogleClient { account }
            | Purposes::Permission { account, .. } => Some(account),
        }
    }

    /// Whose page opens in the browser.
    fn service(&self, machine: &Machine) -> Service {
        match &self.purpose {
            Purposes::Add => Service::ONEDRIVE,
            Purposes::AddGoogle => Service::GOOGLE_DRIVE,
            Purposes::Again { account, .. }
            | Purposes::Client { account, .. }
            | Purposes::GoogleClient { account }
            | Purposes::Permission { account, .. } => machine.service_of(account),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum OutStage {
    Confirm,
    /// The daemon was asked.
    Running,
    /// The password store shows its own window; `cancelling` once the user gave up waiting.
    Unlock {
        cancelling: bool,
    },
    /// The sign-in could not be deleted.
    Undeletable {
        result: SignOutResult,
        reason: Option<StatusReason>,
    },
    /// Something failed; `known` when the daemon said what.
    Failed {
        details: String,
        known: bool,
    },
    /// It ended in a way this version does not know: the list says whether the account is gone.
    Checking,
    /// It is being signed out elsewhere.
    Busy {
        details: String,
    },
}

/// What the folder chooser is open for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Chooses {
    /// The Folder step.
    Setup,
    /// **Locate folder…** of this account.
    Found(String),
    /// Where the files of this account go, in the dialog that changes how they are kept.
    Place(String),
    /// What is to be done with files of this account, on their page.
    Files {
        account: String,
        wish: Wish,
        folders: bool,
    },
}

/// What the button of a toast does.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Offer {
    /// **Copy path**, of this one.
    Copy(String),
    /// **Show in folder**, a report that was saved.
    Show(ReportFile),
    /// **Undo**, a change that waits.
    Undo,
    /// **Choose folders**, of this account.
    Choose(String),
    /// **Review**, the conflicts of this account.
    Conflicts(String),
    /// The page of the drive's trash, of this account.
    Trash(String),
    /// **Why?**, the files whose space was not freed.
    Stayed(Stayed),
}

/// Something to say in a toast.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Said {
    serial: u32,
    text: String,
    /// What its button does.
    offer: Option<Offer>,
    /// When Asya Drive checks again, which the toast says after its text.
    until: Option<i64>,
}

/// The sign-out dialog, or the removal of an account whose setup is given up: that one shows only
/// when it needs the user.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SigningOut {
    purpose: Leaves,
    account: String,
    /// Its name, still needed when the account has left the list.
    name: String,
    /// What its service is called, for the same reason.
    service: Service,
    /// The path of its sync folder in a sentence, when it has one.
    folder: Option<String>,
    /// What becomes of its files that are online only; empty for an account that has none.
    online: String,
    /// What becomes of its libraries; empty for an account without any.
    libraries: String,
    /// They can be downloaded before.
    first: bool,
    /// Its row, for the card that takes the focus afterwards.
    row: usize,
    /// **Remove anyway** was chosen.
    defer: bool,
    stage: OutStage,
    begin: Option<u64>,
    id: Option<String>,
    early: Vec<(String, SignOutStep)>,
}

impl SigningOut {
    fn new(account: String, name: String, row: usize, service: Service) -> Self {
        Self {
            purpose: Leaves::SignOut,
            account,
            name,
            service,
            folder: None,
            online: String::new(),
            libraries: String::new(),
            first: false,
            row,
            defer: false,
            stage: OutStage::Confirm,
            begin: None,
            id: None,
            early: Vec::new(),
        }
    }

    /// **Download everything first…** shows.
    fn can_download_first(&self) -> bool {
        self.first && self.stage == OutStage::Confirm
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Dialog {
    /// The attempt is the machine's `attempt`.
    SignIn {
        account: String,
    },
    /// The attempt is the machine's `attempt`.
    ClientId {
        account: String,
    },
    ClientIdHelp,
    /// The attempt is the machine's `attempt`, and the form its `client`.
    GoogleClient {
        account: String,
    },
    /// How to make a Google client, for this account.
    GoogleHelp {
        account: String,
    },
    LongerWay,
    SignOut(SigningOut),
    Shortcuts,
    Refused,
    Folder(Repair),
    Diagnostics(Report),
    /// All documents whose links were deleted here are to go to the drive's trash: these.
    Documents {
        account: String,
        items: Vec<String>,
        /// Its number: for a moment, no click meant for something else answers it.
        question: u32,
    },
    /// The page with the folder tree would lose what was chosen on it.
    Discard(Goes),
    /// How an account's files are kept is to be changed.
    ChangeFiles(Box<Changing>),
    /// The files that stayed when space was freed.
    Stayed(Stayed),
    /// The attempt is the machine's `attempt`.
    Permission {
        account: String,
        permission: Permission,
    },
    /// A library is to be stopped.
    StopLibrary(StoppingLibrary),
    /// The safety stop with this id, on its page, is to be answered with deleting for everyone.
    DeleteForEveryone {
        account: String,
        stop: String,
        question: u32,
    },
    /// Why the files of this library are only read here.
    WhyReadOnly {
        library: String,
    },
}

/// The state machine. Feed it every [`Input`], carry out the [`Effect`]s, draw its
/// [`Machine::view`].
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about the connection or the window, not a step of one state"
)]
pub struct Machine {
    online: bool,
    next_request: u64,
    /// The calls whose answers are awaited.
    calls: HashMap<u64, Call>,
    /// The reads under way, and whether to read once more after them.
    reads: HashMap<Call, bool>,
    list: List,
    accounts: Vec<Account>,
    /// The `SharePoint` libraries of all accounts, in the order they were added.
    libraries: Vec<Account>,
    /// The daemon said that it doesn't know libraries: nothing of them shows.
    no_libraries: bool,
    /// The accounts whose libraries are hidden in the sidebar.
    folded: Vec<String>,
    /// The page that adds a library, and while its setup goes on, the page to come back to.
    finding: Option<Finding>,
    /// A library that is being added.
    adding: Option<Adding>,
    /// The first page after connecting can be drawn whole.
    settled: bool,
    current: Option<String>,
    page: Page,
    tab: usize,
    /// The text in the Sign in page's client ID field.
    typed: String,
    /// What accounts can be added of, in the daemon's order. Empty for one that only has OneDrive.
    providers: Vec<(String, String)>,
    /// The service chosen last in the add-account flow.
    chosen: Option<String>,
    /// A Google client being given.
    client: Option<ClientForm>,
    attempt: Option<Attempt>,
    /// The sign-ins of this window that nothing on screen follows any more and that have not
    /// ended yet.
    abandoned: Vec<String>,
    /// The sign-ins that ended last.
    ended: VecDeque<String>,
    /// The accounts sign-ins of this window ended with, still to be shown and named.
    arrived: Vec<String>,
    dialog: Option<Dialog>,
    /// Counts the questions about folders and reports, so an answer says which one it is for.
    questions: u32,
    redirect_uri: String,
    /// The daemon's version when it is not the window's.
    service: Option<String>,
    focused: bool,
    reported: Option<Shown>,
    remembered: Option<String>,
    /// The Folder step, while its page shows.
    folder: Option<FolderStep>,
    /// The folder tree, while its page or, in the setup, the Folder step shows.
    choice: Option<Choosing>,
    /// The choices that were sent and can be taken back.
    changes: Changes,
    /// A second is being counted.
    ticks: bool,
    /// The desktop's folder chooser is open.
    choosing: Option<Chooses>,
    /// What is being done with all documents of a group.
    work: Option<Work>,
    /// The user's home folder, which paths are shown and typed from as `~`.
    home: Option<String>,
    /// What is still to be said, each with its number; the first one shows.
    toasts: VecDeque<Said>,
    /// The number given last.
    toast_serial: u32,
    /// A name went unanswered: the others wait until the connection has started again.
    silent: bool,
    focus_card: Once<usize>,
    /// The same, for the row "Files" of a card.
    focus_files: Once<usize>,
    /// The page "Files on this computer", while it shows.
    files_page: Option<FilesPage>,
    /// Calls that change something and got no answer: the connection is about to end.
    lost: Vec<Call>,
    /// Space that is being freed: of which account, and with which change.
    freeing: Vec<(String, String)>,
    /// Before the connection ended, an account's files downloaded when they were opened: its folder looks
    /// empty now.
    looks_empty: bool,
    /// The long list, while its page shows.
    listing: Option<Listing>,
    /// What is read out about it.
    list_news: Once<String>,
    /// The safety page, while it or the list of its files shows.
    stop: Option<StopPage>,
    /// What holds for the whole of Asya Drive.
    preferences: Preferences,
    /// Settings › About: a newer version.
    version: Version,
    /// The page a notification or the tray asked for, until it can open.
    requested: Option<Requested>,
    effects: Vec<Effect>,
}

impl Machine {
    /// A machine that knows nothing yet; `remembered` is the account shown last time.
    #[must_use]
    pub fn new(remembered: Option<String>) -> Self {
        Self {
            online: false,
            next_request: 0,
            calls: HashMap::new(),
            reads: HashMap::new(),
            list: List::Loading,
            accounts: Vec::new(),
            libraries: Vec::new(),
            no_libraries: false,
            folded: Vec::new(),
            finding: None,
            adding: None,
            settled: false,
            current: remembered.clone(),
            page: Page::Account,
            tab: 0,
            typed: String::new(),
            providers: Vec::new(),
            chosen: None,
            client: None,
            attempt: None,
            abandoned: Vec::new(),
            ended: VecDeque::new(),
            arrived: Vec::new(),
            dialog: None,
            questions: 0,
            redirect_uri: String::new(),
            service: None,
            focused: false,
            reported: None,
            remembered,
            folder: None,
            choice: None,
            changes: Changes::default(),
            ticks: false,
            choosing: None,
            work: None,
            home: None,
            toasts: VecDeque::new(),
            toast_serial: 0,
            silent: false,
            focus_card: Once::default(),
            focus_files: Once::default(),
            files_page: None,
            lost: Vec::new(),
            freeing: Vec::new(),
            looks_empty: false,
            listing: None,
            list_news: Once::default(),
            stop: None,
            preferences: Preferences::default(),
            version: Version::default(),
            requested: None,
            effects: Vec::new(),
        }
    }

    /// The same machine, for a user with this home folder.
    #[must_use]
    pub fn with_home(mut self, home: Option<String>) -> Self {
        self.home = home;
        self
    }

    /// The same machine, in the light or dark of last time until the daemon says which.
    #[must_use]
    pub fn with_look(mut self, look: ColourChoice) -> Self {
        self.preferences = Preferences::looking(look);
        self
    }

    /// The same machine, with the libraries of these accounts hidden in the sidebar.
    #[must_use]
    pub fn with_folded(mut self, folded: Vec<String>) -> Self {
        self.folded = folded;
        self
    }

    /// Takes in what happened and returns what to do next.
    pub fn handle(&mut self, input: Input) -> Vec<Effect> {
        match input {
            Input::Connected(version) => self.connected(version),
            Input::Disconnected => self.disconnected(),
            Input::Answered(request, result) => self.answered(request, result),
            Input::AccountsChanged => self.read_accounts(),
            Input::AccountChanged(id) => self.account_changed(&id),
            Input::SignIn(id, step) => self.sign_in_step(id, step),
            Input::SignOut(id, step) => self.sign_out_step(id, step),
            Input::TreeChanged(id) => {
                self.tree_changed(&id);
                self.choice_changed(&id);
            }
            Input::ChangeFinished(change, outcome) => self.change_finished(&change, outcome),
            Input::ProgressChanged(id) => {
                self.watch_answer(&id);
                self.news(id, Call::Progress);
            }
            Input::ActivityChanged(id) => self.activity_changed(id),
            Input::ConflictsChanged(id) => self.conflicts_changed(id),
            Input::IssuesChanged(id) => self.issues_changed(id),
            Input::FilesHereChanged(id) => self.files_changed(&id),
            Input::FilesChosen(chosen) => self.files_chosen(chosen),
            Input::ActOnAccount(id, action) => self.act_on_account(&id, action),
            Input::StopKeeping(path) => self.stop_keeping(&path),
            Input::StopFetch(fetch) => self.stop_fetch(&fetch),
            Input::FreeUpNow(on) => self.set_free_up(on),
            Input::SettingsChanged => self.read(Call::Settings),
            Input::PageRequested => self.read(Call::TakePage),
            Input::Quitting => self.effects.push(Effect::Quit),
            Input::Elapsed(timer) => self.elapsed(timer),
            Input::FolderChosen(choice) => self.folder_chosen(choice),
            Input::AddressOpened(id, opened) => self.address_opened(&id, opened),
            Input::PageNotOpened(page) => self.toast(format!(
                "Asya Drive couldn't open a browser. The address is {}",
                page.address()
            )),
            Input::GoogleNotOpened(address) => self.google_not_opened(&address),
            Input::SiteNotOpened(address) => self.toast(format!(
                "Asya Drive couldn't open a browser. The address is {}",
                isolated(address.as_str())
            )),
            Input::AddLibrary(id) => self.add_library(&id),
            Input::FoldLibraries(id, away) => self.fold_libraries(id, away),
            Input::TypeSite(text, sure) => self.type_site(text, sure),
            Input::ChooseService(provider) => self.choose_service(provider),
            Input::TypeClient(id, secret) => self.type_client(id, secret),
            Input::ClientFile(file) => self.client_file(file),
            Input::DropFile(address) => self.effects.push(Effect::OpenDropped(address)),
            Input::UseClientOf(id) => self.use_client_of(id),
            Input::GoogleSays(code) => self.google_says(&code),
            Input::ClientHelp(id) => self.client_help(id),
            Input::ReportPlace(question, place) => self.report_place(question, place),
            Input::ReportFile(question, opened) => self.report_file(question, opened),
            Input::ReportShown(file, result) => self.report_shown(&file, result),
            Input::IncludeNames(names) => self.include_names(names),
            Input::Act(action) => self.act(action),
            Input::Show(id) => self.show_account(&id),
            Input::Tab(tab) => self.tab = tab.min(tabs::ABOUT),
            Input::Switch(switch, on) => self.switch(switch, on),
            Input::ChooseAppearance(look) => self.choose_appearance(look),
            Input::TypeClientId(text) => self.typed = text,
            Input::SaveClientId(text) => self.save_client_id(&text),
            Input::ChangeClientId(id) => self.change_client_id(&id),
            Input::AskSignOut(id) => self.ask_sign_out(&id),
            Input::CheckAccount(id) => self.check(&id),
            Input::TypeName(id, text) => self.type_name(&id, text),
            Input::Rename(id, text) => self.rename(&id, &text),
            Input::TypeFolder(text) => self.type_folder(text),
            Input::OpenFolder(id) => self.open_folder(&id),
            Input::ShowFile(id, entry) => self.show_file(&id, &entry),
            Input::RowsSeen(first, last) => self.rows_seen(&first, &last),
            Input::OpenRow(key) => self.open_row(&key),
            Input::PressRow(key) => self.press_row(&key),
            Input::ActOnRow(key, action) => self.act_on_row(&key, action),
            Input::ActOnConflict(key, stamp, action) => {
                self.act_on_conflict(&key, &stamp, action);
            }
            Input::TurnRow(key) => self.turn_row(&key),
            Input::OpenBeside(key) => self.open_beside(&key),
            Input::ChooseFolders(id) => self.choose_folders_of(&id),
            Input::ShowRow(key) => self.show_row(&key),
            Input::CopyRow(key) => self.copy_row(&key),
            Input::CopyRowDetails(key) => self.copy_row_details(&key),
            Input::AnswerStop(stop, choice) => self.answer_stop(&stop, &choice),
            Input::AnswerFolder(question) => self.answer_folder(question),
            Input::Closing => {
                self.save_names();
                self.send_waiting_names();
                self.close_changes();
            }
            Input::CardShown(id) => self.load(&id),
            Input::Focused(focused) => self.focused = focused,
            Input::ToastHeld(serial, held) => self.toast_held(serial, held),
            Input::ToastShown(serial) => self.toast_shown(serial),
        }
        self.tidy_client();
        self.settle();
        self.settle_version();
        mem::take(&mut self.effects)
    }

    /// The toast with this number was up long enough.
    fn toast_shown(&mut self, serial: u32) {
        // One about a change that waits stays until that has ended.
        if self
            .toasts
            .front()
            .is_some_and(|said| said.serial == serial)
            && !self.is_waiting(serial)
        {
            self.toasts.pop_front();
        }
    }

    /// Whether the view changes as time passes ("Last updated 2 minutes ago").
    #[must_use]
    pub fn follows_time(&self) -> bool {
        self.list == List::Known
            && (self.list_tells_time()
                || self.choice_tells_time()
                || self.version_tells_time()
                || self.accounts.iter().chain(&self.libraries).any(|account| {
                    account.storage.as_ref().is_some_and(|storage| {
                        storage.last_error.is_some() || account.storage_unread.is_some()
                    }) || Self::tells_time(account)
                }))
    }

    // ---- Calls ----------------------------------------------------------------------------

    fn call(&mut self, call: Call) -> Option<u64> {
        if !self.online {
            return None;
        }
        let request = self.next_request;
        self.next_request = self.next_request.wrapping_add(1);
        self.calls.insert(request, call.clone());
        self.effects.push(Effect::Call(request, call));
        Some(request)
    }

    /// Reads something, or, while it is being read, once more afterwards.
    fn read(&mut self, call: Call) {
        if let Some(again) = self.reads.get_mut(&call) {
            *again = true;
        } else if self.call(call.clone()).is_some() {
            self.reads.insert(call, false);
        }
    }

    /// The number of the next question.
    fn next_question(&mut self) -> u32 {
        self.questions = self.questions.wrapping_add(1).max(1);
        self.questions
    }

    fn calling(&self, call: &Call) -> bool {
        self.calls.values().any(|running| running == call)
    }

    #[allow(
        clippy::too_many_lines,
        reason = "one table: which part of the window an answer is for"
    )]
    fn answered(&mut self, request: u64, result: Result<Reply, CallError>) {
        let Some(call) = self.calls.remove(&request) else {
            return;
        };
        if self.reads.remove(&call) == Some(true) && !matches!(result, Err(CallError::Unsupported))
        {
            // What it read may already be old; the answer after it counts as well. A daemon that does not know the
            // question will not know it the second time.
            self.read(call.clone());
        }
        // The connection ends, and then it is said that nobody can tell what became of it (`lose_changes`).
        if matches!(result, Err(CallError::Lost)) && call.can_be_lost() {
            self.lost.push(call.clone());
        }
        match (call, result) {
            (Call::Accounts, Ok(Reply::Accounts(accounts))) => self.accounts_read(accounts),
            (Call::Accounts, Err(error)) => self.accounts_failed(error),
            (Call::RedirectUri, Ok(Reply::RedirectUri(address))) => {
                self.redirect_uri = from_outside(&address);
            }
            (Call::Status(id), result) => self.status_read(&id, result),
            (Call::Problem(id), result) => {
                let problem = match result {
                    Ok(Reply::Problem(problem)) => problem,
                    // An older daemon without the call, or one that does not take us for its
                    // own: no Show details (DESIGN §5.2).
                    _ => AccountProblem::default(),
                };
                if let Some(account) = self.account_mut(&id) {
                    account.uploads.clone_from(&problem.uploads);
                    let next = account.next_status.take();
                    // Of a status before the one that could not be read: what the daemon said
                    // of that one stays.
                    if next.is_some() || account.status_unread.is_none() {
                        account.problem = problem;
                    }
                    if let Some(status) = next {
                        self.take_status(&id, status);
                    }
                }
            }
            (Call::Storage(id), result) => self.storage_read(&id, result),
            (Call::Details(id), result) => {
                if let Some(account) = self.account_mut(&id) {
                    account.details_read = true;
                    if let Ok(Reply::Details(details)) = result {
                        account.details = Some(details);
                    }
                }
            }
            (
                Call::BeginSignIn(_)
                | Call::BeginWithClient(_)
                | Call::SignInAgain(_)
                | Call::SetClientId(..)
                | Call::SetClient(..)
                | Call::BeginPermission(..),
                result,
            ) => self.sign_in_started(request, result),
            (Call::Providers, result) => self.providers_read(result),
            (Call::Installed, result) => self.build_read(&result),
            (Call::CheckNewVersion, result) => self.version_told(request, result),
            (Call::CancelNewVersion, result) => self.version_cancelled(&result),
            (Call::ReadClientFile(_) | Call::UseClientOf(_), result) => {
                self.client_read(request, result);
            }
            (Call::CheckClient(..), result) => self.client_checked(request, result),
            (Call::GooglePage(_, _, page, copy), result) => {
                self.google_page_given(page, copy, result);
            }
            (Call::CopyAddress(id), Ok(Reply::Address(address))) if self.waits_for(&id) => {
                self.effects.push(Effect::CopyAddress(address));
                self.toast("Address copied".to_owned());
            }
            (Call::OpenAddress(id), Ok(Reply::Address(address))) if self.waits_for(&id) => {
                self.effects.push(Effect::OpenAddress(id, address));
            }
            (Call::CopyAddress(id) | Call::OpenAddress(id), Err(_)) if self.waits_for(&id) => {
                self.toast("Asya Drive couldn't get the sign-in address".to_owned());
            }
            (Call::Rename(id, name), result) => self.renamed(&id, &name, &result),
            (Call::CancelSignIn(id), Err(CallError::Refused(DaemonError::UnknownSignIn(_)))) => {
                // It has ended, or was the sign-in of a daemon before this one. Its end, if it
                // is still on the way, counts.
                self.abandoned.retain(|abandoned| *abandoned != id);
            }
            (Call::SignOut(..), result) => self.sign_out_started(request, result),
            (Call::ProposedFolder(id), result) => self.folder_proposed(&id, result),
            (Call::CheckFolder(id, path), result) => self.folder_checked(&id, &path, result),
            (Call::FinishSetup(id, ..), result) => self.setup_finished(&id, None, result),
            (Call::FinishSetupAs(id, _, _, files), result) => {
                self.setup_finished(&id, Some(files), result);
            }
            (Call::FilesHere(id), result) => self.files_read(&id, result),
            (Call::ChangeFiles(id, to, _), result) => self.files_mode_answered(&id, to, result),
            (Call::KeepEverythingIn(id, _), result) => {
                self.files_mode_answered(&id, FilesMode::Everything, result);
            }
            (Call::PlaceForFiles(id, within), result) => {
                self.place_read(&id, within.as_deref(), result);
            }
            (Call::Kept(id, after, _), result) => {
                self.kept_read(&id, after.as_deref(), result);
            }
            (Call::SetKept(id, named, kept), result) => {
                self.kept_answered(&id, &named, kept, result);
            }
            (Call::FreeUp(id, named), result) => self.free_answered(&id, &named, result),
            (Call::FreedUp(id, change), result) => self.freed_read(&id, &change, result),
            (Call::StopFetch(id, _), result) => self.fetch_stopped(&id, &result),
            (Call::NotOpened(id), result) => self.not_opened_read(&id, result),
            (Call::DismissNotOpened(id), result) => self.not_opened_dismissed(&id, &result),
            (Call::Tree(id), Ok(Reply::Tree(tree))) => {
                self.tree_read(&id, &tree);
                self.tree_status(&id, Some(tree));
            }
            (Call::Tree(id), Err(CallError::Refused(_) | CallError::Unsupported)) => {
                self.tree_status(&id, None);
            }
            (Call::Level(id, _), result) => self.level_read(&id, request, result),
            (Call::Selection(id), result) => self.selection_read(&id, result),
            (Call::Summary(id), Ok(Reply::Summary(summary))) => {
                self.library_counted(&id, &summary);
                self.summary_read(&id, summary);
            }
            (Call::Libraries, result) => self.libraries_read(result),
            (Call::LibraryDetails(id), result) => self.library_details_read(&id, result),
            (Call::StopLibrary(id), result) => self.library_stopped(&id, &result),
            (Call::CancelLibrary(id), result) => self.library_cancelled(&id, &result),
            (Call::DismissReadOnly(id), result) => self.read_only_dismissed(&id, &result),
            (Call::TryWriting(id), result) => self.writing_tried(&id, &result),
            (Call::SitesAccess(id, _), result) => self.sites_access_read(&id, result),
            (Call::FindSites(..), result) => self.sites_found(request, result),
            (Call::SiteLibraries(_, site, _), result) => {
                self.site_libraries_read(request, &site, result);
            }
            (Call::LookAtAddress(..), result) => self.address_looked_at(request, result),
            (Call::Shortcuts(id), result) => self.shortcuts_read(&id, result),
            (Call::AddLibrary(id, drive, _), result) => self.library_added(&id, &drive, result),
            (Call::FindFolder(id, folder), result) => self.folder_found(&id, &folder, result),
            (Call::Weigh(id, ..), result) => self.weighed(&id, request, result),
            (Call::Apply(id, ..), result) => self.applied(&id, result),
            (Call::Change(change, step), result) => self.change_answered(&change, step, result),
            (Call::LocateFolder(id, _), result) => self.folder_located(&id, result),
            (
                call @ (Call::UseFolder(..)
                | Call::AdoptIn(..)
                | Call::DownloadAgain(_)
                | Call::GoOnWithFolder(..)),
                result,
            ) => self.folder_answered(&call, result),
            (Call::CountFolder(id, _), result) => self.folder_counted(&id, result),
            (Call::CheckForDrive(id, _), result) => self.checked_for_drive(&id, result),
            (Call::SyncBothWays(id), result) => self.both_ways_answered(&id, result),
            (Call::PrepareAdopt(id), result) => self.adoption_prepared(&id, result),
            (Call::AdoptDrive(id, _), result) => self.drive_adopted(&id, result),
            (Call::Folder(id) | Call::Progress(id) | Call::Activity(id), Ok(reply)) => {
                self.syncing_read(&id, reply);
            }
            (Call::OpenFolder(id), result) => self.folder_shown(&id, None, &result),
            (Call::ShowFile(id, file), result) => self.folder_shown(&id, Some(&file), &result),
            (Call::Pause(id) | Call::Resume(id) | Call::SyncAnyway(id), result) => {
                self.paused(&id, &result);
            }
            (Call::Settings, result) => self.settings_read(result),
            (Call::SetLogin(_), result) => self.login_answered(result),
            (call @ (Call::SetTray(_) | Call::SetMetered(_) | Call::SetAppearance(_)), result) => {
                self.setting_answered(&call, &result);
            }
            (Call::TakePage, result) => self.page_taken(result),
            (Call::PrepareDiagnostics(_), result) => self.report_prepared(request, result),
            (Call::SaveDiagnostics(_, file), result) => self.report_saved(request, file, result),
            (Call::Quit, result) => self.quit_answered(&result),
            (Call::Issues(id), result) => self.issues_read(&id, result),
            (
                call @ (Call::IssueItems(..)
                | Call::Entries(..)
                | Call::Conflicts(..)
                | Call::StopFiles(..)),
                result,
            ) => self.page_read(&call, result),
            (Call::ConflictIds(id, _), result) => self.conflicts_named(&id, request, result),
            (Call::Decide(id, decided), result) => self.decision_answered(&id, decided, result),
            (
                call @ (Call::RetryIssues(..) | Call::DismissIssues(..) | Call::DismissNotices(..)),
                result,
            ) => self.group_answered(&call, &result),
            (Call::IssueIds(..), result) => self.ids_read(request, result),
            (call @ (Call::AnswerLinks(..) | Call::RestoreDocuments(..)), result) => {
                self.documents_answered(request, &call, result);
            }
            (Call::WebPage(id, _), result) => self.web_page_given(&id, result),
            (Call::Stops(id), result) => self.stops_read(&id, result),
            (Call::StopPreview(_, stop), result) => self.preview_read(&stop, result),
            (Call::AnswerStop(id, stop, choice), result) => {
                self.stop_answered(&id, &stop, choice, &result);
            }
            // The daemon says how these went with its signals; a call that failed because the
            // sign-in or account ended meanwhile has nothing left to do.
            _ => {}
        }
    }

    // ---- The connection -------------------------------------------------------------------

    fn connected(&mut self, version: String) {
        self.disconnected();
        self.online = true;
        self.service = (version != crate::VERSION && is_valid_version(&version)).then_some(version);
        // It may know them now.
        self.no_libraries = false;
        self.read_accounts();
        self.read(Call::RedirectUri);
        self.read(Call::Settings);
        self.read(Call::TakePage);
        self.read(Call::Providers);
        self.read(Call::Installed);
        // Those the daemon still runs hold a place at it, and their pages are open.
        for id in self.abandoned.clone() {
            self.call(Call::CancelSignIn(id));
        }
    }

    /// The daemon is gone, or did not answer: nothing of its sign-ins and sign-outs stays on
    /// screen. The page and the account shown stay for when it answers again (DESIGN §15.2), as do
    /// what is still to be said and the names it did not take. A sign-in may still run there, if
    /// only one call was not answered: it is abandoned.
    fn disconnected(&mut self) {
        self.remember_files();
        self.online = false;
        // Its timers end with the connection.
        self.ticks = false;
        self.silent = false;
        self.stop_attempt();
        let calls = mem::take(&mut self.calls);
        self.reads.clear();
        self.list = List::Loading;
        self.settled = false;
        self.reported = None;
        self.choosing = None;
        self.lose_work();
        self.restart_list();
        self.lose_stop();
        self.forget_settings();
        self.version.disconnected();
        if let Some(step) = &mut self.folder {
            step.disconnected();
        }
        if let Some(form) = &mut self.client {
            form.disconnected();
        }
        let mut given_up = Vec::new();
        for account in self.accounts.iter_mut().chain(&mut self.libraries) {
            // Its field leaves the screen; the text in it was typed last.
            let typed = account
                .typed_name
                .take()
                .filter(|text| check_name(text).is_ok());
            if typed.is_some() {
                account.next_name = typed;
            }
            let sent = calls.values().find_map(|call| match call {
                Call::Rename(id, name) if id == account.id() => Some(name),
                _ => None,
            });
            if let Some(name) = sent
                && account.unanswered(name)
            {
                given_up.push(name.clone());
            }
            *account = Account {
                next_name: account.next_name.take(),
                tried_name: account.tried_name.take(),
                library: account
                    .library
                    .take()
                    .map(|library| Box::new(library.disconnected())),
                ..Account::new(account.summary.clone())
            };
        }
        if let Some(finding) = &mut self.finding {
            finding.disconnected();
        }
        self.adding = None;
        for name in given_up {
            self.name_not_saved(&name);
        }
        // The file was emptied before it is written, so it may hold all, a part or nothing.
        if calls
            .values()
            .any(|call| matches!(call, Call::SaveDiagnostics(..)))
        {
            self.toast(
                "Asya Drive can't tell whether the diagnostics were saved. Check the file, or save \
                 them again."
                    .to_owned(),
            );
        }
        self.lose_changes(&calls);
        // The flow stays where it was; an attempt of a dialog goes with it.
        self.attempt = self
            .attempt
            .take()
            .filter(|_| matches!(self.page, Page::AddAccount { .. }))
            .map(|attempt| Attempt::new(attempt.purpose));
        if !matches!(
            self.dialog,
            Some(Dialog::Shortcuts | Dialog::ClientIdHelp | Dialog::LongerWay)
        ) {
            self.dialog = None;
        }
    }

    // ---- The accounts ---------------------------------------------------------------------

    /// What the service of the account with this id is called.
    fn service_of(&self, id: &str) -> Service {
        self.account(id)
            .map_or(Service::UNKNOWN, |account| Service::of(&account.summary))
    }

    /// What its folder is called in a sentence, where the path isn't known.
    fn its_folder(&self, id: &str) -> String {
        let name = self
            .account(id)
            .map_or("", |account| account.summary.name.as_str());
        self.service_of(id).its_folder(name)
    }

    /// The account with this id, or the library: what has a folder and syncs.
    fn account(&self, id: &str) -> Option<&Account> {
        self.accounts
            .iter()
            .chain(&self.libraries)
            .find(|account| account.id() == id)
    }

    fn account_mut(&mut self, id: &str) -> Option<&mut Account> {
        self.accounts
            .iter_mut()
            .chain(&mut self.libraries)
            .find(|account| account.id() == id)
    }

    /// The place of an account in the list; none for a library.
    fn row(&self, id: &str) -> Option<usize> {
        self.accounts.iter().position(|account| account.id() == id)
    }

    /// The name inside a sentence.
    fn name(&self, id: &str) -> String {
        self.account(id)
            .map(|account| isolated(&account.summary.name))
            .unwrap_or_default()
    }

    fn accounts_read(&mut self, read: Vec<AccountSummary>) {
        // Another read follows when something happened since this one was asked for.
        let last = !self.reads.contains_key(&Call::Accounts);
        let mut old = mem::take(&mut self.accounts);
        let order: Vec<String> = old.iter().map(|account| account.id().to_owned()).collect();
        let mut changed = Vec::new();
        for summary in read {
            // An id is remembered in a file and sent back to the daemon: only the real shape.
            if !is_id(&summary.id) || self.row(&summary.id).is_some() {
                continue;
            }
            let account = match old.iter().position(|known| known.id() == summary.id) {
                Some(index) => {
                    let mut known = old.swap_remove(index);
                    if known.loaded && known.summary.setup_finished != summary.setup_finished {
                        changed.push(summary.id.clone());
                    } else if known.loaded && known.summary.state != summary.state {
                        self.read(Call::Status(summary.id.clone()));
                    }
                    let state = known.take_state(summary.state);
                    known.summary = AccountSummary { state, ..summary };
                    if last && !self.renaming(known.id()) {
                        known.sent_name = None;
                    }
                    known
                }
                None => Account::new(summary),
            };
            self.accounts.push(account);
        }
        for id in changed {
            self.read_all(&id);
        }
        // What the sidebar says of these is in their status.
        let unknown: Vec<String> = self
            .accounts
            .iter()
            .filter(|account| {
                let state = account.summary.state;
                states::sidebar_needs_status(state)
                    && !account.loaded
                    && account
                        .status
                        .as_ref()
                        .is_none_or(|status| status.state != state)
            })
            .map(|account| account.id().to_owned())
            .collect();
        for id in unknown {
            self.read(Call::Status(id));
        }
        self.list = List::Known;
        self.choose_current(&order);
        self.close_what_lost_its_account();
        if last {
            self.forget_missing_arrivals();
            self.send_waiting_names();
        }
        self.name_owners();
        self.finish_checking();
        if self.accounts.is_empty() && self.page == Page::Settings {
            self.page = Page::Account;
        }
    }

    /// Keeps the account shown; when it left, the next one in the old order, else the one
    /// before it (DESIGN §15.2); at the start, the remembered one or the first. A library stays with its
    /// account.
    fn choose_current(&mut self, order: &[String]) {
        if let Some(current) = &self.current {
            let owner = self.owner(current);
            if self.row(owner).is_some() {
                return;
            }
            // The one remembered may be a library, and those are still being read.
            if !self.settled && self.reads.contains_key(&Call::Libraries) {
                return;
            }
            let row = order.iter().position(|id| id == owner);
            let neighbour = row.and_then(|row| {
                let after = order[row + 1..].iter();
                let before = order[..row].iter().rev();
                after
                    .chain(before)
                    .find(|id| self.row(id).is_some())
                    .cloned()
            });
            if neighbour.is_some() {
                self.current = neighbour;
                return;
            }
        }
        self.current = self.accounts.first().map(|account| account.id().to_owned());
    }

    /// Dialogs about an account that left close with it (DESIGN §5.2, §15.2), except a sign-out
    /// that is under way: its end is still to come.
    fn close_what_lost_its_account(&mut self) {
        let gone = match &self.dialog {
            Some(
                Dialog::SignIn { account }
                | Dialog::ClientId { account }
                | Dialog::GoogleClient { account }
                | Dialog::GoogleHelp { account }
                | Dialog::Documents { account, .. }
                | Dialog::Permission { account, .. }
                | Dialog::DeleteForEveryone { account, .. },
            ) => self.account(account).is_none(),
            // The answer may come after the list without it, and says what became of it.
            Some(Dialog::StopLibrary(stopping)) => {
                !stopping.busy && self.account(&stopping.library).is_none()
            }
            Some(Dialog::WhyReadOnly { library }) => self.account(library).is_none(),
            Some(Dialog::Folder(repair)) => self.account(&repair.account).is_none(),
            Some(Dialog::ChangeFiles(changing)) => self.account(&changing.account).is_none(),
            Some(Dialog::Stayed(stayed)) => self.account(&stayed.account).is_none(),
            Some(Dialog::Discard(_)) => self.page != Page::Choose,
            Some(Dialog::SignOut(out)) => {
                self.account(&out.account).is_none()
                    && !matches!(
                        out.stage,
                        OutStage::Running | OutStage::Unlock { .. } | OutStage::Checking
                    )
            }
            _ => false,
        };
        if gone {
            self.stop_attempt();
            self.attempt = None;
            self.dialog = None;
        }
        let row = match &self.dialog {
            Some(Dialog::SignOut(out)) => self.row(&out.account),
            _ => None,
        };
        if let (Some(Dialog::SignOut(out)), Some(row)) = (&mut self.dialog, row) {
            out.row = row;
        }
    }

    fn accounts_failed(&mut self, error: CallError) {
        let message = match error {
            CallError::Refused(error) => message(error),
            CallError::Unsupported => OTHER_VERSION.to_owned(),
            CallError::Lost => return,
        };
        self.list = List::Unavailable {
            message,
            retrying: self.reads.contains_key(&Call::Accounts),
        };
    }

    fn account_changed(&mut self, id: &str) {
        match self.account(id) {
            // `AccountsChanged` may have been missed, or its list is still on the way.
            None => self.read_accounts(),
            Some(account) if account.loaded => self.read_all(id),
            Some(_) => self.read(Call::Status(id.to_owned())),
        }
    }

    /// Reads what the account's page and card show, once.
    fn load(&mut self, id: &str) {
        if self.online
            && let Some(account) = self.account_mut(id)
            && !account.loaded
        {
            account.loaded = true;
            // What an earlier read could not say is asked again now: the page waits for that
            // instead of opening with the old failure.
            account.status_unread = None;
            account.problem = AccountProblem::default();
            self.read_all(id);
        }
    }

    /// A library that waits for its account says what is wrong there, which has to be read.
    fn load_owner_in_the_way(&mut self, id: &str) {
        let owner = self
            .account(id)
            .filter(|library| {
                library
                    .status
                    .as_ref()
                    .is_some_and(|status| status.waits_for_account == Some(true))
            })
            .and_then(Account::owner)
            .map(ToOwned::to_owned);
        if let Some(owner) = owner {
            self.load(&owner);
        }
    }

    fn read_all(&mut self, id: &str) {
        self.read(Call::Status(id.to_owned()));
        self.read(Call::Details(id.to_owned()));
        if self.is_library(id) {
            // The storage is the site's, and nobody here can say how much of it is left.
            self.read(Call::LibraryDetails(id.to_owned()));
        } else {
            self.read(Call::Storage(id.to_owned()));
        }
        self.read_syncing(id);
    }

    fn status_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        let status = match result {
            Ok(Reply::Status(status)) => status,
            Err(CallError::Refused(DaemonError::UnknownAccount(_))) => {
                self.read_accounts();
                return;
            }
            Err(error) => {
                self.status_failed(id, error);
                return;
            }
            Ok(_) => return,
        };
        let Some(account) = self.account_mut(id) else {
            return;
        };
        account.summary.state = status.state;
        if words::has_a_problem(&status) && account.loaded {
            account.next_status = Some(status);
            self.read(Call::Problem(id.to_owned()));
        } else {
            account.next_status = None;
            account.problem = AccountProblem::default();
            self.take_status(id, status);
        }
    }

    /// The daemon answered, but not with a status: the header says so instead of keeping an old
    /// one or showing nothing.
    fn status_failed(&mut self, id: &str, error: CallError) {
        let (unread, details) = match error {
            CallError::Refused(error) => (
                Unread::Refused,
                format!("Asya Drive error: account_unavailable\n{}", message(error)),
            ),
            CallError::Unsupported => (
                Unread::OtherVersion,
                format!("Asya Drive error: unsupported\n{OTHER_VERSION}"),
            ),
            // The connection's own page says it.
            CallError::Lost => return,
        };
        if let Some(account) = self.account_mut(id) {
            account.status = None;
            account.syncing.forget_change();
            account.next_status = None;
            account.status_unread = Some(unread);
            account.problem = AccountProblem {
                details: Some(details),
                ..AccountProblem::default()
            };
        }
    }

    fn storage_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        let Some(account) = self.account_mut(id) else {
            return;
        };
        match result {
            Ok(Reply::Storage(storage)) => {
                account.storage = Some(storage);
                account.storage_unread = None;
            }
            Err(CallError::Unsupported) => account.storage_unread = Some(Unread::OtherVersion),
            // The list says that it is gone.
            Err(CallError::Refused(DaemonError::UnknownAccount(_))) => self.read_accounts(),
            // A daemon that does not answer has its own page.
            Err(CallError::Lost) | Ok(_) => {}
            Err(CallError::Refused(_)) => account.storage_unread = Some(Unread::Refused),
        }
    }

    /// **Try again** and F5: the daemon checks the account, and is asked again for what it could
    /// not say.
    fn check(&mut self, id: &str) {
        let call = Call::CheckNow(id.to_owned());
        let Some(account) = self.account(id) else {
            return;
        };
        let unread = [
            (account.status_unread, Call::Status(id.to_owned())),
            (account.storage_unread, Call::Storage(id.to_owned())),
        ];
        if !self.calling(&call) {
            self.call(call);
            self.follow_rest(id);
        }
        for (unread, call) in unread {
            if unread.is_some() && !self.reads.contains_key(&call) {
                self.read(call);
            }
        }
    }

    /// Whether what the daemon could not say is being asked for again.
    fn reading_again(&self, unread: Option<Unread>, call: &Call) -> bool {
        unread.is_some() && self.reads.contains_key(call)
    }

    // ---- What the user does ---------------------------------------------------------------

    #[allow(
        clippy::too_many_lines,
        reason = "one table: what every button and key does"
    )]
    fn act(&mut self, action: Action) {
        if self.list != List::Known {
            match action {
                Action::LoadAccounts => self.load_accounts(),
                Action::CopyDetails => self.copy_details(),
                Action::CopyPath => self.copy_path(),
                Action::ShowSaved => self.show_saved(),
                // Its dialog may be open already, and it is about no account.
                Action::PrepareReport => self.prepare_report(),
                Action::SaveReport => self.save_report(),
                Action::Shortcuts if self.dialog.is_none() => {
                    self.dialog = Some(Dialog::Shortcuts);
                }
                Action::CloseDialog | Action::Back => self.close_dialog(),
                _ => {}
            }
            return;
        }
        match action {
            Action::AddAccount => self.add_account(),
            Action::OpenSettings => self.open_settings(tabs::GENERAL),
            Action::OpenAbout => self.open_settings(tabs::ABOUT),
            Action::Back => self.back(),
            Action::AllowSites => self.ask_permission(Permission::Sites),
            Action::AllowUploads => self.ask_permission(Permission::Uploads),
            Action::CopySitesRequest => self.copy_permission_request(Permission::Sites),
            Action::CopyUploadsRequest => self.copy_permission_request(Permission::Uploads),
            Action::CopySitesDetails => self.copy_permission_details(Permission::Sites),
            Action::CopyUploadsDetails => self.copy_permission_details(Permission::Uploads),
            Action::CheckSitesAgain => self.check_sites_access(),
            Action::ReadSitesAgain => self.find_again(),
            Action::OpenSite => self.open_site(),
            Action::WhyReadOnly => self.ask_why_read_only(),
            Action::DismissReadOnly => self.dismiss_read_only(),
            Action::TryWriting => self.try_writing(),
            Action::ShowOwner => self.show_owner(),
            Action::ResumeOwner => self.resume_owner(),
            Action::StopLibrary => {
                if let Some(id) = self.current.clone().filter(|_| self.page == Page::Account) {
                    self.ask_stop_library(&id);
                }
            }
            Action::ConfirmStopLibrary => self.stop_library(),
            Action::ConfirmDeleteForEveryone => self.delete_for_everyone(),
            Action::CheckNow => self.check_current(),
            Action::Unlock => {
                if !self.calling(&Call::Unlock) {
                    self.call(Call::Unlock);
                }
            }
            Action::SignIn => self.sign_in_again(false),
            Action::SignInBuiltIn => self.sign_in_again(true),
            Action::ChangeClientId => {
                if let Some(id) = self.current.clone() {
                    self.change_client_id(&id);
                }
            }
            Action::StartSignIn => self.start_sign_in(),
            Action::CancelAttempt => self.cancel_attempt(),
            Action::CancelSetup => {
                if self.folder.is_some() {
                    self.give_up_setup(Leaves::Cancel);
                } else {
                    self.leave_flow();
                }
            }
            Action::CopySignInAddress => self.address(Call::CopyAddress),
            Action::OpenSignInAddress => self.address(Call::OpenAddress),
            Action::ShowAccount => self.show_added(),
            Action::CopyDetails => self.copy_details(),
            Action::CopyRequest => self.copy_request(),
            Action::ClientIdHelp => {
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::ClientIdHelp);
                }
            }
            Action::CopyRedirectUri => {
                if !self.redirect_uri.is_empty() {
                    self.effects.push(Effect::Copy(self.redirect_uri.clone()));
                    self.toast("Address copied".to_owned());
                }
            }
            Action::UseBuiltInId => self.set_client_id(None),
            Action::EditClientId => {
                if matches!(self.dialog, Some(Dialog::ClientId { .. })) {
                    self.stop_attempt();
                }
            }
            Action::SignOut => self.sign_out(false),
            Action::RemoveAnyway => self.sign_out(true),
            Action::CloseDialog => self.close_dialog(),
            Action::Shortcuts => {
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::Shortcuts);
                }
            }
            Action::OpenSource => self.effects.push(Effect::OpenPage(ProjectPage::Source)),
            Action::ReportProblem => self.effects.push(Effect::OpenPage(ProjectPage::Issues)),
            Action::ContinueSetup => self.continue_setup(),
            Action::ChooseFolder => self.choose_folder(),
            Action::CheckFolder => self.check_folder_again(),
            Action::StartSyncing => self.start_syncing(),
            Action::UseAnotherAccount => {
                let google = self
                    .folder
                    .as_ref()
                    .is_some_and(|step| self.service_of(&step.account).is_google);
                self.give_up_setup(Leaves::Another { google });
            }
            Action::CopyCommand => self.copy_command(),
            Action::OpenFolder => self.open_current_folder(),
            Action::Pause => self.pause(Call::Pause),
            Action::Resume => self.pause(Call::Resume),
            Action::LocateFolder => self.find_folder(),
            Action::UseFolder => self.use_folder_there(),
            Action::DownloadAgain => self.ask_download_again(),
            Action::GoOnWithFolder => self.go_on_with_folder(),
            Action::AdoptDrive => self.ask_adopt(),
            Action::CopyPath => self.copy_path(),
            Action::SyncBothWays => self.ask_both_ways(),
            Action::ReviewFiles => self.review_files(),
            Action::DismissPhotos => self.dismiss_news(IssueGroup::LivePhoto),
            Action::DismissDocuments => self.dismiss_news(IssueGroup::Documents),
            Action::ConfirmBin => self.confirm_bin(),
            Action::LoadAccounts
            // Which question it answers comes with it: `Input::AnswerFolder`.
            | Action::ConfirmFolder
            // Which row they are of comes with them: `Input::ActOnRow`.
            | Action::BringBackLink
            | Action::BinDocument
            | Action::RestoreDocument
            | Action::SeeOnWeb
            | Action::BinDocuments
            // And here the versions that were on screen as well: `Input::ActOnConflict`.
            | Action::KeepDriveVersion
            | Action::KeepHereVersion
            | Action::ShowDriveVersion
            | Action::ShowHereVersion
            | Action::KeepBoth
            | Action::KeepAllBoth
            // Which account they are of comes with them: `Input::ActOnAccount`.
            | Action::ChangeFiles
            | Action::StopEverything
            | Action::ShowStillOnline
            // The group it is of comes with it: `Input::PressRow`.
            | Action::RetryUploads => {}
            // The one of a toast: that of a row comes with its row.
            Action::SeeWebTrash => self.see_trash(),
            Action::ListMoved => self.toast(lists::MOVED.to_owned()),
            Action::CopyTrashCommand => self.copy_trash_command(),
            Action::ShowActivity => self.show_activity(),
            Action::ReviewConflicts => self.review_conflicts(),
            Action::SeeConflicts => self.see_conflicts(),
            Action::ReviewStop => self.review_stop(),
            Action::ReviewStopFiles => self.review_stop_files(),
            Action::ReadAgain => self.read_again(),
            Action::SortByName => self.sort(StopSort::Name),
            Action::SortByFolder => self.sort(StopSort::Folder),
            Action::SortBySize => self.sort(StopSort::Size),
            Action::SyncAnyway => self.sync_anyway(),
            Action::RetryLogin => self.retry_login(),
            Action::ReadSettings => self.read(Call::Settings),
            Action::SaveDiagnostics => self.open_diagnostics(),
            Action::CheckVersion => self.check_version(),
            Action::CancelVersion => {
                self.cancel_version();
            }
            Action::OpenVersion => self.open_version(),
            Action::CopyUpdateCommand => self.copy_update_command(),
            Action::PrepareReport => self.prepare_report(),
            Action::SaveReport => self.save_report(),
            Action::ShowSaved => self.show_saved(),
            Action::Quit => self.quit(),
            Action::BackToWaiting => {
                self.back_to_waiting();
            }
            Action::ChangeClient => self.change_client(),
            Action::ChooseClientFile => self.choose_client_file(),
            Action::EditClient => self.edit_client(),
            Action::SaveClient => {
                if matches!(self.dialog, Some(Dialog::GoogleClient { .. })) {
                    self.start_sign_in();
                }
            }
            Action::LongerWay => {
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::LongerWay);
                }
            }
            Action::CopyScope => {
                self.effects
                    .push(Effect::Copy(words::google::SCOPE.to_owned()));
                self.toast("Scope copied".to_owned());
            }
            Action::ToFolders => self.go_to_folders(),
            Action::ChooseFolders => self.choose_folders(),
            Action::ReviewChoice => self.review_choice(),
            Action::ApplyFolders => self.apply_folders(),
            Action::SelectAll => self.choose_all(true),
            Action::ClearAll => self.choose_all(false),
            Action::ShowStoredFolders => self.show_stored(),
            Action::DiscardChoice => self.discard_choice(),
            Action::Undo => self.undo(),
            Action::ManageFiles => self.manage_files(),
            Action::ChangeHow => self.change_how(),
            Action::ConfirmChangeFiles => self.confirm_change_files(),
            Action::ChooseInstead => self.choose_instead(),
            Action::ChoosePlace => self.choose_place(),
            Action::DownloadFirst => self.download_first(),
            Action::DownloadWhenOpened => self.keep_files_as(FilesMode::WhenOpened),
            Action::KeepEverything => self.keep_files_as(FilesMode::Everything),
            Action::ReadFiles => self.read_files_again(),
            Action::KeepFolder => self.choose_files(Wish::Keep, true),
            Action::KeepFiles => self.choose_files(Wish::Keep, false),
            Action::MoreKept => self.more_kept(),
            Action::FreeAll => self.free_all(),
            Action::FreeFolder => self.choose_files(Wish::Free, true),
            Action::FreeFiles => self.choose_files(Wish::Free, false),
            Action::WhyStayed => self.why_stayed(),
            Action::DismissNotOpened => self.dismiss_not_opened(),
            Action::CopyFilesCommand => self.copy_files_command(),
            Action::GooglePage(page) => self.google_page(page, false),
            Action::CopyGooglePage(page) => self.google_page(page, true),
        }
    }

    /// **Copy** beside the command that makes a trash, in a banner.
    fn copy_trash_command(&mut self) {
        let command = self
            .current
            .as_deref()
            .and_then(|id| self.account(id))
            .and_then(|account| account.syncing.root.as_ref()?.trash_command.clone());
        if let Some(command) = command {
            self.effects.push(Effect::Copy(command));
            self.toast("Command copied".to_owned());
        }
    }

    /// **Copy path** in the toast on screen.
    fn copy_path(&mut self) {
        let path = match self.toasts.front().and_then(|said| said.offer.as_ref()) {
            Some(Offer::Copy(path)) => path.clone(),
            _ => return,
        };
        // The toast has done its work.
        self.toasts.pop_front();
        self.effects.push(Effect::Copy(path));
        self.toast("Path copied".to_owned());
    }

    /// **Copy** beside a command that makes a folder usable.
    fn copy_command(&mut self) {
        let command = match &self.dialog {
            Some(Dialog::Folder(Repair {
                step: RepairStep::Refused(check),
                ..
            })) => check.command.as_deref(),
            None => self.folder.as_ref().and_then(FolderStep::command),
            Some(_) => None,
        };
        if let Some(command) = command.map(ToOwned::to_owned) {
            self.effects.push(Effect::Copy(command));
            self.toast("Command copied".to_owned());
        }
    }

    /// **Copy** beside the command that installs what files on demand need: on the Folder step, in the dialog
    /// that changes how files are kept, or on the account's page.
    fn copy_files_command(&mut self) {
        let command = match &self.dialog {
            Some(Dialog::ChangeFiles(changing)) => Some(self.change_view(changing).command),
            Some(_) => None,
            None => match &self.folder {
                Some(step) => step.files_command().map(from_outside),
                None => self
                    .current
                    .as_deref()
                    .and_then(|id| self.account(id))
                    .and_then(|account| account.status.as_ref()?.files_command.as_deref())
                    .map(from_outside),
            },
        };
        // As it is shown: what a person reads is what they paste.
        if let Some(command) = command.filter(|command| !command.is_empty()) {
            self.effects.push(Effect::Copy(command));
            self.toast("Command copied".to_owned());
        }
    }

    fn load_accounts(&mut self) {
        if let List::Unavailable { retrying, .. } = &mut self.list
            && !*retrying
        {
            *retrying = true;
            self.read_accounts();
        }
    }

    fn add_account(&mut self) {
        if self.dialog.is_some() || matches!(self.page, Page::AddAccount { .. }) {
            return;
        }
        if self.keeps(Goes::AddAccount) {
            return;
        }
        let from_settings = self.page == Page::Settings;
        // The account of the Folder step keeps its unfinished setup.
        self.leave_flow();
        self.page = Page::AddAccount { from_settings };
        self.typed.clear();
        self.chosen = None;
        self.attempt = self.first_attempt();
    }

    /// Settings, at its first tab or at About. Settings that is open stays at its tab, unless About is
    /// asked for.
    fn open_settings(&mut self, tab: usize) {
        // Not on the first run: there is nothing to set (DESIGN §15.6).
        if self.dialog.is_some() || self.accounts.is_empty() {
            return;
        }
        let about = tab == tabs::ABOUT;
        if self.page == Page::Settings {
            if about {
                self.tab = tab;
            }
            return;
        }
        if self.keeps(if about { Goes::About } else { Goes::Settings }) {
            return;
        }
        self.leave_flow();
        self.page = Page::Settings;
        self.tab = tab;
    }

    fn show_account(&mut self, id: &str) {
        if self.dialog.is_some() || self.list != List::Known || self.account(id).is_none() {
            return;
        }
        if self.keeps(Goes::Account(id.to_owned())) {
            return;
        }
        self.leave_flow();
        self.page = Page::Account;
        self.unfold_owner(id);
        self.current = Some(id.to_owned());
    }

    fn back(&mut self) {
        if self.dialog.is_some() {
            self.close_dialog();
            return;
        }
        // Esc ends a check for a newer version first.
        if self.cancel_version() {
            return;
        }
        match self.page {
            // Esc never throws away a sign-in that worked: it goes one step back at most.
            Page::Folder { .. } => {
                if let Some(step) = self.folder.as_mut().filter(|step| !step.is_starting()) {
                    step.choosing = false;
                }
            }
            Page::Account => {}
            Page::Choose => self.leave_choice(),
            Page::Settings
            | Page::AddLibrary
            | Page::Files
            | Page::Activity
            | Page::Conflicts
            | Page::Stop
            | Page::Here => {
                self.page = Page::Account;
            }
            Page::StopFiles => self.page = Page::Stop,
            Page::AddAccount { .. } => match self.attempt.as_ref().map(|attempt| &attempt.stage) {
                Some(Stage::Waiting { .. }) => {
                    if !self.back_to_waiting() {
                        self.cancel_attempt();
                    }
                }
                Some(Stage::Starting(_) | Stage::Keyring { .. }) => self.cancel_attempt(),
                // Signed in already: the account's page is about to show.
                Some(Stage::Finishing(_)) => {}
                // To the choice of the service, which knows what was chosen.
                Some(Stage::Ready) if self.has_several() => self.attempt = None,
                Some(Stage::Ready | Stage::Failed(_)) | None => self.leave_flow(),
            },
        }
    }

    fn check_current(&mut self) {
        if self.chooses() {
            self.check_choice();
            return;
        }
        if self.page == Page::AddLibrary {
            self.find_again();
            return;
        }
        if (self.on_account() || self.needs_switch())
            && let Some(id) = self.current.clone()
        {
            self.check(&id);
        }
    }

    /// Leaves the add-account flow, if it shows, for the page it was opened from. An account whose
    /// Folder step showed stays, with its setup to be finished.
    fn leave_flow(&mut self) {
        if let Page::AddAccount { from_settings } | Page::Folder { from_settings } = self.page {
            self.folder = None;
            self.stop_attempt();
            self.attempt = None;
            self.typed.clear();
            self.page = if from_settings && !self.accounts.is_empty() {
                Page::Settings
            } else {
                Page::Account
            };
        }
    }

    /// Says `text` once what was said before it has been shown.
    fn toast(&mut self, text: String) {
        self.say(text, None, None);
    }

    /// Says `text`, with a button or the time Asya Drive checks again. The sentence on screen said
    /// again starts afresh; one that waits already is not said twice, and its button does what was
    /// offered last.
    fn say(&mut self, text: String, offer: Option<Offer>, until: Option<i64>) {
        let place = self.toasts.iter().position(|said| said.text == text);
        if let Some(waiting) = place
            .filter(|place| *place > 0)
            .and_then(|place| self.toasts.get_mut(place))
        {
            waiting.offer = offer;
            return;
        }
        self.toast_serial = self.toast_serial.wrapping_add(1).max(1);
        let said = Said {
            serial: self.toast_serial,
            text,
            offer,
            until,
        };
        match self.toasts.front_mut() {
            Some(first) if place.is_some() => *first = said,
            _ => self.toasts.push_back(said),
        }
    }

    fn close_dialog(&mut self) {
        // From what stands on Google's page, back to the sign-in that goes on.
        let signs_in = matches!(
            self.dialog,
            Some(Dialog::SignIn { .. } | Dialog::ClientId { .. } | Dialog::GoogleClient { .. })
        );
        if signs_in && self.back_to_waiting() {
            return;
        }
        match &mut self.dialog {
            None => {}
            Some(
                Dialog::SignIn { .. }
                | Dialog::ClientId { .. }
                | Dialog::GoogleClient { .. }
                | Dialog::Permission { .. },
            ) => {
                self.stop_attempt();
                self.attempt = None;
                self.dialog = None;
            }
            Some(Dialog::SignOut(out)) => match &mut out.stage {
                // Asked already; its end decides.
                OutStage::Running | OutStage::Checking => {}
                OutStage::Unlock { cancelling } => {
                    if !*cancelling {
                        *cancelling = true;
                        if let Some(id) = out.id.clone() {
                            self.call(Call::CancelSignOut(id));
                        }
                    }
                }
                _ => self.dialog = None,
            },
            // Asked already; its answer decides.
            Some(Dialog::Folder(repair)) if repair.busy => {}
            Some(Dialog::StopLibrary(stopping)) if stopping.busy => {}
            Some(Dialog::Discard(goes)) => {
                // **Keep editing**: the page that was asked for is not wanted any more.
                if *goes == Goes::Requested {
                    self.requested = None;
                }
                self.dialog = None;
            }
            Some(
                Dialog::ClientIdHelp
                | Dialog::GoogleHelp { .. }
                | Dialog::LongerWay
                | Dialog::Shortcuts
                | Dialog::Refused
                | Dialog::Documents { .. }
                | Dialog::Folder(_)
                // Closing it doesn't stop a change that was asked for.
                | Dialog::ChangeFiles(_)
                | Dialog::Stayed(_)
                | Dialog::StopLibrary(_)
                | Dialog::DeleteForEveryone { .. }
                | Dialog::WhyReadOnly { .. },
            ) => {
                self.dialog = None;
            }
            Some(Dialog::Diagnostics(_)) => self.close_report(),
        }
    }

    /// The error on screen, of a sign-in.
    fn sign_in_error(&self) -> Option<&SignInError> {
        match &self.attempt.as_ref()?.stage {
            Stage::Failed(error) | Stage::Starting(Some(error)) => Some(error),
            _ => None,
        }
    }

    fn copy_details(&mut self) {
        let details = match &self.list {
            List::Unavailable { message, .. } => details_from_outside(&format!(
                "Asya Drive error: accounts_unavailable\n{message}"
            )),
            _ => match &self.dialog {
                Some(Dialog::SignOut(out)) => out_details(&out.stage),
                Some(Dialog::Folder(repair)) => self.repair_view(repair).details,
                Some(Dialog::Diagnostics(report)) => report.details(),
                Some(Dialog::ChangeFiles(changing)) => self.change_view(changing).details,
                Some(Dialog::StopLibrary(stopping)) => stopping.details(),
                None if self.finds() => self.find_view().shown_details().to_owned(),
                None if self.version_details().is_some() => {
                    self.version_details().unwrap_or_default().to_owned()
                }
                None if self.needs_switch() => self.switch_on_view().details,
                Some(Dialog::GoogleClient { .. }) | None
                    if !self.google_view().details.is_empty() =>
                {
                    self.google_view().details
                }
                None if self.chooses() => self.choose_view(&Midnight).details,
                None if self.folder.is_some() => self
                    .folder
                    .as_ref()
                    .map(FolderStep::details)
                    .unwrap_or_default(),
                None if self.page == Page::Settings => self.preferences.details(),
                _ => {
                    if self.sign_in_error().is_some() {
                        // The words of the view, whatever the clock says.
                        self.sign_in_view(&Midnight).details
                    } else {
                        self.current
                            .as_deref()
                            .and_then(|id| self.account(id))
                            .and_then(|account| account.problem.details.as_deref())
                            .map(details_from_outside)
                            .unwrap_or_default()
                    }
                }
            },
        };
        if !details.is_empty() {
            self.effects.push(Effect::Copy(details));
            self.toast("Details copied".to_owned());
        }
    }

    fn copy_request(&mut self) {
        let request = if let Some(error) = self.sign_in_error() {
            let own = self
                .attempt
                .as_ref()
                .and_then(|attempt| attempt.client_id.clone());
            words::administrator_request(own.as_deref(), error.admin_consent_address.as_deref())
        } else {
            let Some(account) = self.current.as_deref().and_then(|id| self.account(id)) else {
                return;
            };
            words::administrator_request(
                account
                    .details
                    .as_ref()
                    .map(|details| details.client_id.as_str()),
                account.problem.admin_consent_address.as_deref(),
            )
        };
        self.effects.push(Effect::Copy(request));
        self.toast("Request copied".to_owned());
    }

    // ---- Signing in -----------------------------------------------------------------------

    /// **Sign in** on the account page: the dialog starts at once (DESIGN §5.2).
    fn sign_in_again(&mut self, built_in: bool) {
        let Some(account) = self.current.clone() else {
            return;
        };
        // The daemon would refuse one of a service it does not work with.
        let offered = self
            .account(&account)
            .and_then(|account| account.status.as_ref())
            .is_none_or(|status| status.problem != Some(TreeProblem::ProviderNotOffered));
        if self.dialog.is_some() || self.page != Page::Account || !offered {
            return;
        }
        self.dialog = Some(Dialog::SignIn {
            account: account.clone(),
        });
        self.attempt = Some(Attempt::new(Purposes::Again { account, built_in }));
        self.start_sign_in();
    }

    fn change_client_id(&mut self, id: &str) {
        if self.service_of(id).is_google && self.page == Page::Settings {
            self.open_client_dialog(id);
            return;
        }
        if self.dialog.is_some()
            // The dialog is about an app at Microsoft (DESIGN §18.9).
            || !self.service_of(id).is_onedrive
            || matches!(self.page, Page::AddAccount { .. } | Page::Folder { .. })
        {
            return;
        }
        let account = id.to_owned();
        self.dialog = Some(Dialog::ClientId {
            account: account.clone(),
        });
        self.attempt = Some(Attempt::new(Purposes::Client {
            account,
            client_id: None,
        }));
    }

    fn save_client_id(&mut self, text: &str) {
        if let Some(id) = words::client_id(text) {
            self.set_client_id(Some(id));
        }
    }

    fn set_client_id(&mut self, id: Option<String>) {
        if let Some(Dialog::ClientId { .. }) = &self.dialog
            && let Some(Attempt {
                purpose: Purposes::Client { client_id, .. },
                stage: Stage::Ready,
                ..
            }) = &mut self.attempt
        {
            *client_id = id;
            self.start_sign_in();
        }
    }

    /// Starts the attempt, or starts it again after an error.
    fn start_sign_in(&mut self) {
        let Some(attempt) = &self.attempt else {
            return;
        };
        let before = match &attempt.stage {
            Stage::Ready => None,
            Stage::Failed(error) => Some(error.clone()),
            _ => return,
        };
        if attempt.purpose.takes_a_client() {
            if let Some(call) = self.start_with_client() {
                let client_id = self.given_client_id();
                self.begin(call, client_id, before);
            }
            return;
        }
        let call = match &attempt.purpose {
            Purposes::Add => match (self.typed.trim(), words::client_id(&self.typed)) {
                ("", _) => Call::BeginSignIn(None),
                (_, Some(id)) => Call::BeginSignIn(Some(id)),
                // The button is off and the field says why.
                (_, None) => return,
            },
            Purposes::Again {
                account,
                built_in: false,
            } => Call::SignInAgain(account.clone()),
            Purposes::Again {
                account,
                built_in: true,
            } => Call::SetClientId(account.clone(), None),
            Purposes::Client { account, client_id } => {
                Call::SetClientId(account.clone(), client_id.clone())
            }
            Purposes::Permission {
                account,
                permission,
            } => Call::BeginPermission(account.clone(), *permission),
            Purposes::AddGoogle | Purposes::GoogleClient { .. } => return,
        };
        let client_id = match &call {
            Call::BeginSignIn(id) | Call::SetClientId(_, id) => id.clone(),
            Call::SignInAgain(id) | Call::BeginPermission(id, _) => self
                .account(id)
                .and_then(|account| account.details.as_ref())
                .map(|details| details.client_id.clone()),
            _ => None,
        };
        self.begin(call, client_id, before);
    }

    /// Asks the daemon for a sign-in with `client_id`; `before` is the error on screen meanwhile.
    fn begin(&mut self, call: Call, client_id: Option<String>, before: Option<Box<SignInError>>) {
        let begin = self.call(call);
        if let Some(attempt) = &mut self.attempt {
            attempt.asked = None;
            attempt.client_id = client_id;
            attempt.stage = Stage::Starting(before);
            attempt.begin = begin;
            attempt.id = None;
            attempt.early.clear();
        }
    }

    fn sign_in_started(&mut self, request: u64, result: Result<Reply, CallError>) {
        let awaited = self
            .attempt
            .as_ref()
            .is_some_and(|attempt| attempt.begin == Some(request));
        if !awaited {
            // Cancelled before the daemon named it: it is stopped now.
            if let Ok(Reply::Started(id)) = result {
                self.abandon(id);
            }
            return;
        }
        let Some(attempt) = &mut self.attempt else {
            return;
        };
        attempt.begin = None;
        let early = mem::take(&mut attempt.early);
        let started = match result {
            Ok(Reply::Started(id)) if is_id(&id) => {
                attempt.id = Some(id);
                None
            }
            other => Some(other),
        };
        if let Some(failed) = started {
            self.sign_in_refused(failed);
        }
        for (id, step) in early {
            self.sign_in_step(id, step);
        }
    }

    /// The sign-in did not start.
    fn sign_in_refused(&mut self, result: Result<Reply, CallError>) {
        if result.as_ref().is_err_and(google::is_lost) {
            self.client_lost();
            return;
        }
        let failure = match result {
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                self.end_attempt();
                self.dialog = Some(Dialog::Refused);
                return;
            }
            Err(CallError::Refused(DaemonError::UnknownAccount(_))) => {
                self.end_attempt();
                self.read_accounts();
                return;
            }
            Err(CallError::Lost) => {
                self.end_attempt();
                return;
            }
            Err(CallError::Refused(error)) => refusal(error),
            Ok(_) | Err(CallError::Unsupported) => SignInError {
                code: "unsupported".to_owned(),
                details: "Asya Drive error: unsupported\nThe background service is another \
                          version and doesn't know this call."
                    .to_owned(),
                ..SignInError::default()
            },
        };
        if let Some(attempt) = &mut self.attempt {
            attempt.stage = Stage::Failed(Box::new(failure));
        }
    }

    fn sign_in_step(&mut self, id: String, step: SignInStep) {
        // Once it has ended nothing more counts.
        if self.ended.contains(&id) {
            return;
        }
        let attempt = match &mut self.attempt {
            Some(attempt) if attempt.id.as_ref() == Some(&id) => attempt,
            Some(attempt) if attempt.begin.is_some() && !self.abandoned.contains(&id) => {
                if attempt.early.len() < EARLY_LIMIT {
                    attempt.early.push((id, step));
                }
                return;
            }
            _ => {
                self.abandoned_step(id, step);
                return;
            }
        };
        if matches!(
            step,
            SignInStep::Succeeded { .. }
                | SignInStep::Saved { goes_on: false, .. }
                | SignInStep::Failed(_)
        ) {
            remember_end(&mut self.ended, id);
        }
        // What the browser answers wins over what the user looked up.
        if !matches!(step, SignInStep::Unknown(_) | SignInStep::DeviceCode { .. }) {
            attempt.asked = None;
        }
        match step {
            // The browser's step follows. A code for another device is only given to a program that asked
            // for one, and this window does not.
            SignInStep::CheckingStore | SignInStep::DeviceCode { .. } | SignInStep::Unknown(_) => {}
            // The new secret is the account's now. What is left is to sign in, and to do so again when
            // that fails: the draft has gone.
            SignInStep::Saved {
                goes_on: true,
                account,
            } => {
                attempt.purpose = Purposes::Again {
                    account: account.clone(),
                    built_in: false,
                };
                self.dialog = Some(Dialog::SignIn { account });
                self.toast("New secret saved".to_owned());
            }
            SignInStep::WaitingForKeyring => attempt.stage = Stage::Keyring { creating: false },
            SignInStep::CreatingKeyring => attempt.stage = Stage::Keyring { creating: true },
            SignInStep::BrowserOpened { host } => {
                attempt.stage = Stage::Waiting {
                    host,
                    no_browser: false,
                };
            }
            SignInStep::BrowserFailed => {
                attempt.stage = Stage::Waiting {
                    host: String::new(),
                    no_browser: true,
                };
            }
            SignInStep::Saved { account, .. }
                if matches!(attempt.purpose, Purposes::GoogleClient { .. }) =>
            {
                self.attempt = None;
                self.dialog = None;
                self.toast("New secret saved".to_owned());
                self.read_all(&account);
            }
            SignInStep::Succeeded { account } | SignInStep::Saved { account, .. } => {
                self.signed_in(account);
            }
            SignInStep::Failed(error) if error.code == codes::ABORTED => self.end_attempt(),
            // What the user or the organisation said is told where the permission was asked for.
            SignInStep::Failed(error)
                if libraries::is_answer(&error.code)
                    && matches!(attempt.purpose, Purposes::Permission { .. }) =>
            {
                self.permission_refused();
            }
            SignInStep::Failed(error) => attempt.stage = Stage::Failed(Box::new(error)),
        }
    }

    /// A step of a sign-in nothing on screen follows. The daemon sends steps only to who started
    /// the sign-in, so this window did, even when it never heard the id: the call that starts it
    /// went unanswered.
    fn abandoned_step(&mut self, id: String, step: SignInStep) {
        match step {
            SignInStep::Succeeded { account } => {
                self.abandoned.retain(|abandoned| *abandoned != id);
                remember_end(&mut self.ended, id);
                self.arrive(account);
            }
            // The account was there before: nothing arrives.
            SignInStep::Failed(_) | SignInStep::Saved { goes_on: false, .. } => {
                self.abandoned.retain(|abandoned| *abandoned != id);
                remember_end(&mut self.ended, id);
            }
            _ => self.abandon(id),
        }
    }

    /// Cancels a sign-in at the daemon, now or once it answers again, and keeps its id until it
    /// has ended: it can still succeed.
    fn abandon(&mut self, id: String) {
        if is_id(&id) && !self.ended.contains(&id) && !self.abandoned.contains(&id) {
            self.abandoned.push(id.clone());
            self.call(Call::CancelSignIn(id));
        }
    }

    fn signed_in(&mut self, account: String) {
        let Some(attempt) = &mut self.attempt else {
            return;
        };
        if let Purposes::Permission {
            account,
            permission,
        } = &attempt.purpose
        {
            let (account, permission) = (account.clone(), *permission);
            self.permission_given(&account, permission);
            return;
        }
        if let Some(again) = attempt.account().map(ToOwned::to_owned) {
            self.attempt = None;
            self.dialog = None;
            if self.list == List::Known {
                self.toast("Signed in".to_owned());
                self.alert();
                self.read_all(&again);
            } else {
                // No page can say it now.
                self.arrive(again);
            }
        } else {
            attempt.stage = Stage::Finishing(account.clone());
            self.arrive(account);
        }
    }

    /// A sign-in of this window ended with `account`: it is shown and named once a list read from
    /// now on has it.
    fn arrive(&mut self, account: String) {
        if !self.arrived.contains(&account) {
            self.arrived.push(account);
        }
        self.read_accounts();
    }

    /// The list is the last word: an account it does not have was removed again elsewhere before
    /// this window saw it.
    fn forget_missing_arrivals(&mut self) {
        let accounts = &self.accounts;
        self.arrived
            .retain(|id| accounts.iter().any(|account| account.id() == id));
        if let Some(Attempt {
            stage: Stage::Finishing(id),
            ..
        }) = &self.attempt
            && self.account(id).is_none()
        {
            self.leave_flow();
        }
    }

    /// Shows the accounts that sign-ins of this window ended with, and says as whom.
    fn show_arrivals(&mut self) {
        // Which page a Google account goes on to is in its status.
        let unknown: Vec<String> = self
            .arrived
            .iter()
            .filter(|id| self.may_need_switch(id))
            .cloned()
            .collect();
        for id in &unknown {
            let call = Call::Status(id.clone());
            if !self.reads.contains_key(&call) {
                self.read(call);
            }
        }
        let (here, missing): (Vec<String>, Vec<String>) = mem::take(&mut self.arrived)
            .into_iter()
            .partition(|id| self.account(id).is_some() && !unknown.contains(id));
        self.arrived = missing;
        let Some(last) = here.last().cloned() else {
            return;
        };
        let mut emails: Vec<String> = here
            .iter()
            .filter_map(|id| self.account(id))
            .map(|account| isolated(&account.summary.email))
            .collect();
        for id in &here {
            if self.account(id).is_some_and(|account| account.loaded) {
                self.read_all(id);
            }
        }
        // The account just added goes on to its folder, where the address is said (DESIGN §7.4).
        let next = match (&self.attempt, self.page) {
            (
                Some(Attempt {
                    stage: Stage::Finishing(id),
                    ..
                }),
                Page::AddAccount { from_settings },
            ) if *id == last
                && self
                    .account(id)
                    .is_some_and(|account| !account.summary.setup_finished) =>
            {
                Some(from_settings)
            }
            _ => None,
        };
        if let Some(from_settings) = next {
            self.open_folder_step(last.clone(), from_settings);
            self.alert();
            emails.pop();
            if !emails.is_empty() {
                self.toast(format!("Signed in as {}", emails.join(" and ")));
            }
            return;
        }
        // The Folder step of another account keeps its page, too.
        if self.folder.is_none() {
            self.current = Some(last);
        }
        // Another sign-in under way, or a question on screen, keeps its page.
        let kept = self.folder.is_some()
            || self.attempt.as_ref().is_some_and(Attempt::runs)
            || matches!(
                self.dialog,
                Some(
                    Dialog::SignIn { .. }
                        | Dialog::ClientId { .. }
                        | Dialog::GoogleClient { .. }
                        | Dialog::Permission { .. }
                        | Dialog::SignOut(_)
                )
            );
        if !kept {
            self.attempt = None;
            self.typed.clear();
            self.page = Page::Account;
        }
        self.toast(format!("Signed in as {}", emails.join(" and ")));
        self.alert();
    }

    fn alert(&mut self) {
        if !self.focused {
            self.effects.push(Effect::Alert);
        }
    }

    /// The attempt ended without a word to show: the page is ready again, a dialog closes.
    fn end_attempt(&mut self) {
        if matches!(self.page, Page::AddAccount { .. }) {
            self.attempt = self
                .attempt
                .take()
                .map(|attempt| Attempt::new(attempt.purpose));
        } else {
            self.attempt = None;
            self.dialog = None;
        }
    }

    /// Stops what runs, at the daemon too; the attempt is ready to start again.
    fn stop_attempt(&mut self) {
        let Some(attempt) = &mut self.attempt else {
            return;
        };
        let running = attempt.runs();
        // Without an id yet, `begin`'s answer finds nobody waiting and abandons it.
        let id = attempt.id.take();
        attempt.begin = None;
        let early = mem::take(&mut attempt.early);
        attempt.stage = Stage::Ready;
        attempt.asked = None;
        if let (true, Some(id)) = (running, id) {
            self.abandon(id);
        }
        // Whose steps they are is no longer waited for.
        for (id, step) in early {
            self.sign_in_step(id, step);
        }
    }

    /// **Cancel**: this attempt only. In a dialog, the dialog closes with it.
    fn cancel_attempt(&mut self) {
        if self.dialog.is_some() {
            self.close_dialog();
        } else if !matches!(
            self.attempt.as_ref().map(|attempt| &attempt.stage),
            Some(Stage::Finishing(_))
        ) {
            self.stop_attempt();
        }
    }

    /// Whether the sign-in `id` is waiting in the browser.
    fn waits_for(&self, id: &str) -> bool {
        self.attempt.as_ref().is_some_and(|attempt| {
            attempt.id.as_deref() == Some(id) && matches!(attempt.stage, Stage::Waiting { .. })
        })
    }

    fn address(&mut self, call: fn(String) -> Call) {
        let id = self.attempt.as_ref().and_then(|attempt| attempt.id.clone());
        if let Some(id) = id
            && self.waits_for(&id)
            && !self.calling(&call(id.clone()))
        {
            self.call(call(id));
        }
    }

    fn address_opened(&mut self, id: &str, opened: bool) {
        // Not the one that was opened: the user started another meanwhile.
        if !self.waits_for(id) {
            return;
        }
        if let Some(Attempt {
            stage: Stage::Waiting { no_browser, .. },
            ..
        }) = &mut self.attempt
        {
            *no_browser = !opened;
            if !opened {
                self.toast("Asya Drive couldn't open a browser".to_owned());
            }
        }
    }

    /// **Show account** on "already added".
    fn show_added(&mut self) {
        let id = self
            .sign_in_error()
            .and_then(|error| error.account_id.clone());
        let Some(id) = id else { return };
        let unfinished = self
            .account(&id)
            .is_some_and(|account| !account.summary.setup_finished);
        self.show_account(&id);
        if unfinished {
            self.continue_setup();
        }
    }

    // ---- Settings: names and signing out --------------------------------------------------

    fn type_name(&mut self, id: &str, text: String) {
        if let Some(account) = self.account_mut(id) {
            let shown = from_outside(account.given_name());
            account.typed_name = (text != shown).then_some(text);
        }
    }

    /// Saves the names typed into fields that leave the screen. One that cannot be a name is
    /// dropped: there is no field left to say so under.
    fn save_names(&mut self) {
        let typed: Vec<(String, String)> = self
            .accounts
            .iter_mut()
            .filter_map(|account| Some((account.summary.id.clone(), account.typed_name.take()?)))
            .collect();
        for (id, text) in typed {
            if check_name(&text).is_ok() {
                self.rename(&id, &text);
            }
        }
    }

    /// Sends the names that waited for the daemon.
    fn send_waiting_names(&mut self) {
        let waiting: Vec<(String, String)> = self
            .accounts
            .iter()
            .filter(|account| !self.renaming(account.id()))
            .filter_map(|account| Some((account.id().to_owned(), account.next_name.clone()?)))
            .collect();
        for (id, name) in waiting {
            self.rename(&id, &name);
        }
    }

    fn renaming(&self, id: &str) -> bool {
        self.calls
            .values()
            .any(|call| matches!(call, Call::Rename(account, _) if account == id))
    }

    /// Whether a name or a choice is on its way to the daemon: the window's end waits for
    /// it.
    #[must_use]
    pub fn saving(&self) -> bool {
        self.calls
            .values()
            .any(|call| matches!(call, Call::Rename(..)))
            || self.sends_a_choice()
    }

    fn rename(&mut self, id: &str, text: &str) {
        // Without the daemon it waits too.
        let waits = !self.online || self.silent || self.renaming(id);
        let Some(account) = self.account_mut(id) else {
            return;
        };
        account.typed_name = None;
        match check_name(text) {
            Ok(name) => {
                account.name_error = "";
                // What it is called once everything sent has been done.
                let last = account.sent_name.as_ref().unwrap_or(&account.summary.name);
                let differs = name != *last;
                account.next_name = (waits && differs).then(|| name.clone());
                if !differs || account.tried_name.as_ref() != Some(&name) {
                    account.tried_name = None;
                }
                if !waits && differs {
                    account.sent_name = Some(name.clone());
                    self.call(Call::Rename(id.to_owned(), name));
                }
            }
            Err(result) => account.name_error = words::rename(result),
        }
    }

    /// Says that a name the user entered is not the account's, when no field is left to say so
    /// under.
    fn name_not_saved(&mut self, name: &str) {
        self.toast(format!(
            "Asya Drive couldn't save the name {}. Try again in Settings.",
            isolated(name)
        ));
    }

    fn renamed(&mut self, id: &str, name: &str, result: &Result<Reply, CallError>) {
        if matches!(result, Err(CallError::Lost)) {
            // The connection's own page is about to say it; the name waits for the daemon.
            self.silent = true;
            if self
                .account_mut(id)
                .is_some_and(|account| account.unanswered(name))
            {
                self.name_not_saved(name);
            }
            return;
        }
        let error = match result {
            Ok(Reply::Renamed(result)) => words::rename(*result),
            Err(CallError::Refused(DaemonError::NotAllowed(_))) if self.dialog.is_none() => {
                self.dialog = Some(Dialog::Refused);
                ""
            }
            Err(CallError::Refused(DaemonError::UnknownAccount(_))) => "",
            Ok(_) | Err(_) => "Asya Drive couldn't save the name. Try again.",
        };
        let done = matches!(result, Ok(Reply::Renamed(RenameResult::Ok)));
        let mut next = None;
        if let Some(account) = self.account_mut(id) {
            account.name_error = error;
            account.tried_name = None;
            if done {
                name.clone_into(&mut account.summary.name);
            } else {
                account.sent_name = None;
            }
            next = account.next_name.take();
        }
        if let Some(next) = next {
            self.rename(id, &next);
        } else if !error.is_empty() && self.page != Page::Settings {
            self.name_not_saved(name);
        }
        self.read_accounts();
    }

    fn ask_sign_out(&mut self, id: &str) {
        let Some(row) = self.row(id) else { return };
        if self.dialog.is_some() || self.page != Page::Settings {
            return;
        }
        let (online, first) = self.leaves_with(id);
        self.dialog = Some(Dialog::SignOut(SigningOut {
            libraries: self.leaving_libraries(id),
            folder: self
                .account(id)
                .filter(|account| account.summary.setup_finished)
                .map(|account| account.place(self.home.as_deref())),
            online,
            first,
            ..SigningOut::new(id.to_owned(), self.name(id), row, self.service_of(id))
        }));
        // What is known may be old.
        self.read_files(id);
    }

    /// **Sign out**, **Try again** (with the choice made last) and **Remove anyway**.
    fn sign_out(&mut self, remove_anyway: bool) {
        let Some(Dialog::SignOut(out)) = &mut self.dialog else {
            return;
        };
        match out.stage {
            OutStage::Undeletable { .. } => out.defer |= remove_anyway,
            OutStage::Confirm | OutStage::Failed { .. } if !remove_anyway => {}
            _ => return,
        }
        let call = Call::SignOut(out.account.clone(), out.defer);
        let begin = self.call(call);
        if let Some(Dialog::SignOut(out)) = &mut self.dialog {
            out.stage = OutStage::Running;
            out.begin = begin;
            out.id = None;
            out.early.clear();
        }
    }

    fn sign_out_started(&mut self, request: u64, result: Result<Reply, CallError>) {
        // The dialog cannot be closed while it is asked; only a daemon that went away takes it
        // off the screen, and its answers are dropped before this.
        let Some(Dialog::SignOut(out)) = &mut self.dialog else {
            return;
        };
        if out.begin != Some(request) {
            return;
        }
        out.begin = None;
        out.stage = match result {
            Ok(Reply::Started(id)) if is_id(&id) => {
                out.id = Some(id);
                for (id, step) in mem::take(&mut out.early) {
                    self.sign_out_step(id, step);
                }
                return;
            }
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                self.dialog = Some(Dialog::Refused);
                return;
            }
            Err(CallError::Refused(DaemonError::UnknownAccount(_)) | CallError::Lost) => {
                self.dialog = None;
                self.read_accounts();
                return;
            }
            Err(CallError::Refused(DaemonError::Busy(message))) => OutStage::Busy {
                details: details_from_outside(&format!("Asya Drive error: busy\n{message}")),
            },
            Err(CallError::Refused(DaemonError::Failed(message))) => OutStage::Failed {
                details: details_from_outside(&format!(
                    "Asya Drive error: {}\n{message}",
                    codes::LOCAL_FAILURE
                )),
                known: true,
            },
            Err(CallError::Refused(error)) => OutStage::Failed {
                details: details_from_outside(&refusal(error).details),
                known: false,
            },
            Ok(_) | Err(CallError::Unsupported) => OutStage::Failed {
                details: "Asya Drive error: unsupported".to_owned(),
                known: false,
            },
        };
    }

    fn sign_out_step(&mut self, id: String, step: SignOutStep) {
        let Some(Dialog::SignOut(out)) = &mut self.dialog else {
            return;
        };
        if out.id.as_ref() != Some(&id) {
            if out.begin.is_some() && out.early.len() < EARLY_LIMIT {
                out.early.push((id, step));
            }
            return;
        }
        if !matches!(out.stage, OutStage::Running | OutStage::Unlock { .. }) {
            return;
        }
        let (result, reason, details) = match step {
            SignOutStep::Unknown(_) => return,
            SignOutStep::WaitingForKeyring => {
                if out.stage == OutStage::Running {
                    out.stage = OutStage::Unlock { cancelling: false };
                }
                return;
            }
            SignOutStep::Finished {
                result,
                reason,
                details,
            } => (result, reason, details),
        };
        match result {
            SignOutResult::Ok => self.signed_out(),
            SignOutResult::Cancelled => self.dialog = None,
            SignOutResult::KeyringStillLocked
            | SignOutResult::NoSecretStore
            | SignOutResult::NoDefaultKeyring => {
                out.stage = OutStage::Undeletable { result, reason };
            }
            SignOutResult::Failed => {
                let details = details
                    .filter(|details| !details.trim().is_empty())
                    .unwrap_or_else(|| words::sign_out_details(result, reason));
                out.stage = OutStage::Failed {
                    details: details_from_outside(&details),
                    known: true,
                };
            }
            SignOutResult::Unknown => {
                out.stage = OutStage::Checking;
                self.read_accounts();
            }
        }
    }

    /// The account of the dialog is gone: its card leaves and the next one's Name field takes
    /// the focus (DESIGN §9.4).
    fn signed_out(&mut self) {
        let Some(Dialog::SignOut(out)) = self.dialog.take() else {
            return;
        };
        let order: Vec<String> = self
            .accounts
            .iter()
            .map(|account| account.id().to_owned())
            .collect();
        self.accounts.retain(|account| account.id() != out.account);
        self.choose_current(&order);
        self.libraries
            .retain(|library| library.owner() != Some(out.account.as_str()));
        if out.purpose != Leaves::SignOut {
            self.setup_given_up(out.purpose);
            self.read_accounts();
            return;
        }
        if self.accounts.is_empty() {
            self.page = Page::Account;
        } else {
            self.focus_card
                .send(out.row.min(self.accounts.len().saturating_sub(1)));
        }
        self.toast(format!("Signed out of {}", out.name));
        self.read_accounts();
    }

    /// After a result this version does not know: the list says what happened.
    fn finish_checking(&mut self) {
        let Some(Dialog::SignOut(out)) = &self.dialog else {
            return;
        };
        if out.stage != OutStage::Checking || self.reads.contains_key(&Call::Accounts) {
            return;
        }
        if self.account(&out.account).is_none() {
            self.signed_out();
        } else if let Some(Dialog::SignOut(out)) = &mut self.dialog {
            out.stage = OutStage::Failed {
                details: words::sign_out_details(SignOutResult::Unknown, None),
                known: false,
            };
        }
    }

    // ---- After every input ----------------------------------------------------------------

    /// What follows from the state, whatever led to it: the shown account is read, the daemon
    /// told what the window shows, and the account remembered.
    fn settle(&mut self) {
        self.settle_changes();
        if !self.online || self.list != List::Known {
            return;
        }
        self.open_requested();
        if let Some(current) = self.current.clone() {
            self.load(&current);
            self.load_owner_in_the_way(&current);
        }
        // The first page is the one that was asked for, in the light or dark the user chose. One that
        // waits for the user's answer to a question holds up nothing: the question has to be seen.
        let told = [
            Call::TakePage,
            Call::Settings,
            Call::Providers,
            Call::Libraries,
        ]
        .iter()
        .all(|call| !self.reads.contains_key(call))
            && !self.opens_requested();
        self.settled = self.settled
            || told
                && self
                    .current
                    .as_deref()
                    .and_then(|id| self.account(id))
                    .is_none_or(|account| self.is_ready(account));
        if self.settled && !self.arrived.is_empty() {
            self.show_arrivals();
            if let Some(current) = self.current.clone() {
                self.load(&current);
            }
        }
        self.open_added();
        self.settle_folder_step();
        self.settle_finding();
        self.settle_choice();
        self.settle_files();
        self.settle_stop();
        self.settle_list();
        if self.page != Page::Settings || self.tab != tabs::ACCOUNTS {
            self.save_names();
        }
        if self.current != self.remembered {
            self.remembered.clone_from(&self.current);
            self.effects.push(Effect::Remember(self.current.clone()));
        }
        if !self.settled {
            return;
        }
        // The daemon asks Google again soon while a page about this account's project shows.
        let switching = self.needs_switch();
        let shown = Shown {
            account: ((self.on_account() || switching) && !self.accounts.is_empty())
                .then(|| self.current.clone())
                .flatten(),
            page: match self.page {
                Page::Folder { .. } if switching => ReportedPage::Account,
                Page::AddAccount { .. } | Page::Folder { .. } | Page::AddLibrary => {
                    ReportedPage::AddAccount
                }
                Page::Settings => ReportedPage::Settings,
                Page::Files => ReportedPage::Files,
                Page::Choose => ReportedPage::ChooseFolders,
                Page::Activity => ReportedPage::Activity,
                Page::Conflicts => ReportedPage::Conflicts,
                Page::Stop | Page::StopFiles => ReportedPage::SafetyStop,
                Page::Account if self.accounts.is_empty() => ReportedPage::Welcome,
                Page::Account => ReportedPage::Account,
                Page::Here => ReportedPage::FilesHere,
            },
            focused: self.focused,
        };
        // One at a time, so the daemon hears them in order; the answer comes back here.
        let reporting = self
            .calls
            .values()
            .any(|call| matches!(call, Call::Report(_)));
        if self.reported.as_ref() != Some(&shown) && !reporting {
            self.reported = Some(shown.clone());
            self.call(Call::Report(shown));
        }
    }

    /// Whether the account's header can be drawn whole. An account whose status could not be
    /// read at all counts too, so the page never waits for ever.
    fn is_ready(&self, account: &Account) -> bool {
        let reading =
            |call: fn(String) -> Call| self.reads.contains_key(&call(account.id().to_owned()));
        !(reading(Call::Status) || reading(Call::Problem) || !account.details_read)
    }

    // ---- What is drawn --------------------------------------------------------------------

    fn screen(&self) -> Screen {
        match (&self.list, self.page) {
            (List::Unavailable { .. }, _) => Screen::Unavailable,
            (List::Loading, _) => Screen::Loading,
            (List::Known, _) if !self.settled => Screen::Loading,
            (List::Known, Page::AddAccount { .. }) => match &self.attempt {
                None => Screen::Services,
                Some(Attempt {
                    purpose: Purposes::AddGoogle,
                    stage: Stage::Ready | Stage::Starting(None),
                    ..
                }) => Screen::GoogleClient,
                Some(_) => Screen::AddAccount,
            },
            (List::Known, Page::Folder { .. }) if self.needs_switch() => Screen::SwitchOn,
            (List::Known, Page::Folder { .. } | Page::Choose) if self.chooses() => Screen::Choose,
            (List::Known, Page::Folder { .. }) => Screen::Folder,
            (List::Known, Page::Settings) => Screen::Settings,
            (List::Known, Page::Files) => Screen::Files,
            (List::Known, Page::Activity) => Screen::Activity,
            (List::Known, Page::Conflicts) => Screen::Conflicts,
            (List::Known, Page::Stop) => Screen::Stop,
            (List::Known, Page::StopFiles) => Screen::StopFiles,
            (List::Known, Page::Here) => Screen::FilesHere,
            (List::Known, Page::AddLibrary) => Screen::AddLibrary,
            (List::Known, Page::Account) if self.accounts.is_empty() => Screen::Welcome,
            (List::Known, Page::Account | Page::Choose) => Screen::Account,
        }
    }

    /// What the window shows now.
    #[must_use]
    #[expect(clippy::too_many_lines, reason = "one field after another")]
    pub fn view(&self, clock: &dyn Clock) -> View {
        let screen = self.screen();
        let current = self.current.as_deref().and_then(|id| self.account(id));
        let (list, list_rows) = self.list_view(clock);
        View {
            screen,
            sidebar: !self.accounts.is_empty()
                && !matches!(
                    screen,
                    Screen::Loading | Screen::Unavailable | Screen::Welcome
                ),
            banners: current
                .map(|account| self.banners_view(account, clock))
                .unwrap_or_default(),
            list,
            list_rows: self
                .site_rows()
                .or_else(|| self.tree_rows(clock))
                .unwrap_or_else(|| Arc::new(list_rows)),
            stop: self.stop_view(),
            files: self.here_view(),
            stopped_note: self.stopped_note(),
            rows: self
                .accounts
                .iter()
                .map(|account| Row {
                    libraries: self
                        .libraries_of(account.id())
                        .map(|library| self.row_view(library, clock))
                        .collect(),
                    ..self.row_view(account, clock)
                })
                .collect(),
            current: self
                .current
                .as_deref()
                .and_then(|id| self.row(self.owner(id))),
            libraries: self.libraries_view(),
            sites: self.find_view(),
            shared: current.map(Self::shared_view).unwrap_or_default(),
            unavailable: match &self.list {
                List::Unavailable { message, retrying } => UnavailableView {
                    detail: format!("Details: {}", isolated(message)),
                    retrying: *retrying,
                },
                _ => UnavailableView::default(),
            },
            account: current
                .map(|account| self.account_view(account, clock))
                .unwrap_or_default(),
            storage: current
                .map(|account| self.storage_view(account, clock))
                .unwrap_or_default(),
            folder: current
                .map(|account| self.folder_card(account))
                .unwrap_or_default(),
            transfers: current.map(Self::transfers_view).unwrap_or_default(),
            activity: current
                .map(|account| Self::activity_view(account, clock))
                .unwrap_or_default(),
            services: self.services_view(),
            google: self.google_view(),
            switch_on: self.switch_on_view(),
            setup: self.folder_view(clock),
            choose: self.choose_view(clock),
            sign_in: self.sign_in_view(clock),
            dialog: self.dialog_view(clock),
            tab: self.tab,
            settings: self.settings_view(),
            installed: self.installed(),
            new_version: self.version_view(clock),
            appearance: self.preferences.look(),
            service: self.service.as_ref().map_or_else(String::new, |version| {
                format!(
                    "The background service is version {version}. It updates when you log out \
                     and back in."
                )
            }),
            toast: self
                .toasts
                .front()
                .map(|said| Toast {
                    serial: said.serial,
                    text: said.until.map_or_else(
                        || said.text.clone(),
                        |until| {
                            let time = wait_end(until, clock);
                            format!("{} It checks again at {time}.", said.text)
                        },
                    ),
                    waiting: self.toasts.len() > 1,
                    button: match &said.offer {
                        Some(Offer::Copy(_)) => Button::new("Copy path", Action::CopyPath),
                        Some(Offer::Show(_)) => Button::new("Show in folder", Action::ShowSaved),
                        Some(Offer::Undo) => {
                            Button::new("Undo", Action::Undo).busy(self.is_undoing(said.serial))
                        }
                        Some(Offer::Choose(_)) => {
                            Button::new("Choose folders", Action::ReviewChoice)
                        }
                        Some(Offer::Conflicts(_)) => Button::new("Review", Action::SeeConflicts),
                        Some(Offer::Trash(id)) => Button::new(
                            &format!("Open {}'s trash", self.service_of(id)),
                            Action::SeeWebTrash,
                        ),
                        Some(Offer::Stayed(_)) => Button::new("Why?", Action::WhyStayed),
                        None => Button::default(),
                    },
                    stays: self.is_waiting(said.serial),
                })
                .unwrap_or_default(),
            focus_card: self.focus_card.clone(),
            focus_files: self.focus_files.clone(),
        }
    }

    fn storage_view(&self, account: &Account, clock: &dyn Clock) -> super::view::StorageView {
        if account.library.is_some() {
            // It is the site's, and nobody here can say how much of it is left.
            return super::view::StorageView::default();
        }
        let checking = self.calling(&Call::CheckNow(account.id().to_owned()))
            || self.reading_again(
                account.storage_unread,
                &Call::Storage(account.id().to_owned()),
            );
        words::storage(
            account.storage.as_ref(),
            account.storage_unread,
            checking,
            Service::of(&account.summary),
            clock,
        )
    }

    fn row_view(&self, account: &Account, clock: &dyn Clock) -> Row {
        let name = from_outside(&account.summary.name);
        let service = Service::of(&account.summary);
        let (state, dot, mark) = self.sidebar_state(account);
        let row = Row {
            id: account.id().to_owned(),
            initial: words::initial(&name),
            accessible: words::accessible_row(&name, service, &state),
            state,
            dot,
            mark,
            identity: self.identity(&account.summary),
            storage: self.storage_view(account, clock),
            client_id: match &account.details {
                Some(details) if details.builtin_client_id => "Built-in".to_owned(),
                Some(details) => from_outside(&details.client_id),
                None => String::new(),
            },
            changes_client: service.is_onedrive || service.is_google,
            google_client: service.is_google,
            given_name: from_outside(account.given_name()),
            name_error: account.name_error,
            folder: account
                .folder_path()
                .filter(|_| account.summary.setup_finished)
                .map(|path| from_outside(&tilde(path, self.home.as_deref())))
                .unwrap_or_default(),
            trashed: states::trashed(account.syncing.root.as_ref()),
            trash: service.trash,
            name,
            ..Row::default()
        };
        self.with_files(account, row)
    }

    /// What the sidebar says of an account or a library, and how its mark is drawn.
    fn sidebar_state(&self, account: &Account) -> (String, Tone, Mark) {
        // A state the daemon can no longer say is not shown as if it held now.
        let state = if account.status_unread.is_some() {
            AccountState::Unknown
        } else {
            account.shown_state()
        };
        let status = account
            .shown_status()
            .filter(|status| status.state == state);
        if let Some(waits) = self.waits_for_owner(account, status) {
            return waits;
        }
        let (text, dot) = states::sidebar(
            state,
            status,
            account.syncing.progress.as_ref(),
            Service::of(&account.summary),
        );
        (text, dot, states::mark(state, dot))
    }

    fn account_view(&self, account: &Account, clock: &dyn Clock) -> super::view::AccountView {
        // The title of its account's page, when the library waits for that.
        let in_the_way = account
            .status
            .as_ref()
            .filter(|status| status.waits_for_account == Some(true))
            .and_then(|_| self.account(account.owner()?))
            .map(|owner| self.account_view(owner, clock).title)
            .unwrap_or_default();
        let of_library = account.library.as_deref().map(|library| states::OfLibrary {
            name: &account.summary.name,
            site: library.site.as_deref().unwrap_or(&library.library),
            account: self
                .account(&library.account)
                .map_or("", |owner| owner.summary.name.as_str()),
            in_the_way: &in_the_way,
            untried: library.is_untried(),
        });
        let path = account
            .folder_path()
            .map(|path| tilde(path, self.home.as_deref()));
        let mut view = match account.status_unread.filter(|_| account.details_read) {
            Some(unread) => words::unread_account(&account.summary, unread, &account.problem),
            None => words::account(
                &account.summary,
                account
                    .shown_status()
                    .filter(|_| account.details_read)
                    .map(|status| Facts {
                        library: of_library,
                        status,
                        service: Service::of(&account.summary),
                        kind: account.summary.kind,
                        path: path.as_deref(),
                        root: account.syncing.root.as_ref(),
                        progress: account.syncing.progress.as_ref(),
                        files: account.files(),
                        clock,
                    }),
                account.details.as_ref(),
                &account.problem,
            ),
        };
        view.identity = self.identity(&account.summary);
        Self::name_library(account, &mut view);
        let checking = self.calling(&Call::CheckNow(account.id().to_owned()))
            || self.reading_again(
                account.status_unread,
                &Call::Status(account.id().to_owned()),
            );
        let unlocking = self.calling(&Call::Unlock);
        for button in [&mut view.primary, &mut view.secondary, &mut view.extra] {
            button.busy = match button.action {
                Some(Action::CheckNow) => checking,
                Some(Action::Unlock) => unlocking,
                Some(Action::ResumeOwner) => account
                    .owner()
                    .is_some_and(|owner| self.calling(&Call::Resume(owner.to_owned()))),
                _ => self.folder_button_busy(account, button),
            };
            if button.busy {
                *button = states::checking(mem::take(button));
            }
        }
        view
    }

    /// The identity line; it names the service where there are several (DESIGN §18.8).
    fn identity(&self, summary: &AccountSummary) -> String {
        if let Some(library) = self
            .account(&summary.id)
            .and_then(|account| account.library.as_deref())
        {
            return self.library_identity(library, &summary.email);
        }
        if self.has_several() {
            words::identity_among(summary)
        } else {
            words::identity(summary)
        }
    }

    fn sign_in_view(&self, clock: &dyn Clock) -> SignInView {
        let Some(attempt) = &self.attempt else {
            return SignInView::default();
        };
        let adding = attempt.purpose.adds();
        let service = attempt.service(self);
        let mut view = match &attempt.stage {
            Stage::Ready => ready(adding, service),
            Stage::Starting(None) if adding => {
                let mut view = ready(true, service);
                view.stage = SignInStage::Starting;
                view.primary.busy = true;
                view
            }
            Stage::Starting(None) => SignInView {
                stage: SignInStage::Starting,
                title: "Getting ready to sign in".to_owned(),
                body: "Asya Drive checks your password store, then opens your browser.".to_owned(),
                spinner: "Waiting for sign-in",
                cancel: true,
                ..SignInView::default()
            },
            Stage::Starting(Some(error)) => {
                let mut view = self.failed_view(attempt, error, clock);
                view.primary.busy = true;
                view
            }
            Stage::Failed(error) => self.failed_view(attempt, error, clock),
            Stage::Waiting { .. } if attempt.asked.is_some() => self.asked_view(attempt, clock),
            Stage::Waiting { host, no_browser } => SignInView {
                answers: if service.is_google {
                    answers()
                } else {
                    Vec::new()
                },
                ..waiting(host, *no_browser, service, self.signs_in(attempt))
            },
            Stage::Finishing(_) => SignInView {
                address: false,
                cancel: false,
                ..waiting("", false, service, self.signs_in(attempt))
            },
            Stage::Keyring { creating } => keyring(*creating),
        };
        if adding {
            view.step = "Step 1 of 3";
            if self.has_several() && attempt.stage == Stage::Ready {
                view.back = Button::new("Back", Action::Back);
            }
        }
        if attempt.purpose == Purposes::Add {
            view.advanced_open |= !self.typed.trim().is_empty();
            view.client_id.clone_from(&self.typed);
        }
        view
    }

    /// The address of the account that signs in again.
    fn signs_in(&self, attempt: &Attempt) -> Option<&str> {
        let account = self.account(attempt.account()?)?;
        Some(&account.summary.email)
    }

    /// What stands on Google's page, while the sign-in goes on: the page of that error with the way back
    /// in place of **Try again** (DESIGN §18.4). It is the user's word, so it has no details.
    fn asked_view(&self, attempt: &Attempt, clock: &dyn Clock) -> SignInView {
        let error = SignInError {
            code: attempt.asked.unwrap_or_default().to_owned(),
            ..SignInError::default()
        };
        let mut view = self.failed_view(attempt, &error, clock);
        let back = || Button::new("Back to waiting", Action::BackToWaiting);
        view.details = String::new();
        view.report = false;
        if view.secondary.action == Some(Action::CopyDetails) {
            view.secondary = Button::default();
        }
        if view.primary.action == Some(Action::StartSignIn) {
            view.primary = back();
        } else if view.secondary.action == Some(Action::StartSignIn) {
            view.secondary = back();
        } else {
            view.waits = back();
        }
        view
    }

    fn failed_view(&self, attempt: &Attempt, error: &SignInError, clock: &dyn Clock) -> SignInView {
        let account = attempt.account().and_then(|id| self.account(id));
        let added = error.account_id.as_deref().and_then(|id| self.account(id));
        let path = added
            .and_then(Account::folder_path)
            .map(|path| tilde(path, self.home.as_deref()));
        let added = added.map(|account| Added {
            email: &account.summary.email,
            finished: account.summary.setup_finished,
            path: path.as_deref(),
        });
        let purpose = Purpose {
            service: attempt.service(self),
            again: account.map(|account| {
                (
                    account.summary.name.as_str(),
                    account.summary.email.as_str(),
                )
            }),
            added,
        };
        words::failed_sign_in(error, purpose, clock)
    }

    fn dialog_view(&self, clock: &dyn Clock) -> DialogView {
        let close = |text: &str| Button::new(text, Action::CloseDialog);
        match &self.dialog {
            None => DialogView::default(),
            Some(Dialog::SignIn { account }) => {
                let sign_in = self.sign_in_view(clock);
                DialogView {
                    kind: DialogKind::SignIn,
                    title: format!("Sign in to {}", self.name(account)),
                    cancel: if self.asks_google() {
                        Button::default()
                    } else {
                        close("Cancel")
                    },
                    primary: sign_in.primary,
                    details: sign_in.details,
                    report: sign_in.report,
                    ..DialogView::default()
                }
            }
            Some(Dialog::ClientId { account }) => self.client_id_view(account, clock),
            Some(Dialog::ClientIdHelp) => DialogView {
                kind: DialogKind::ClientIdHelp,
                title: "Use your own client ID".to_owned(),
                body: "Register an app in the Microsoft Entra admin center with these settings, \
                       then paste its Application (client) ID under Advanced. It applies to the \
                       account you add only."
                    .to_owned(),
                redirect_uri: self.redirect_uri.clone(),
                primary: close("Close"),
                ..DialogView::default()
            },
            Some(Dialog::GoogleClient { account }) => self.client_dialog_view(account, clock),
            Some(Dialog::GoogleHelp { account }) => self.google_help_view(Some(account)),
            Some(Dialog::LongerWay) => self.google_help_view(None),
            Some(Dialog::SignOut(out)) => sign_out_view(out),
            Some(Dialog::Folder(repair)) => self.repair_view(repair),
            Some(Dialog::ChangeFiles(changing)) => self.change_view(changing),
            Some(Dialog::Stayed(stayed)) => self.stayed_view(stayed),
            Some(Dialog::Permission { permission, .. }) => {
                let sign_in = self.sign_in_view(clock);
                DialogView {
                    kind: DialogKind::Permission,
                    title: libraries::permission_title(*permission).to_owned(),
                    cancel: close("Cancel"),
                    primary: sign_in.primary,
                    details: sign_in.details,
                    report: sign_in.report,
                    ..DialogView::default()
                }
            }
            Some(Dialog::StopLibrary(stopping)) => self.stop_library_view(stopping),
            Some(Dialog::DeleteForEveryone {
                account, question, ..
            }) => self.delete_for_everyone_view(account, *question),
            Some(Dialog::WhyReadOnly { library }) => self.why_read_only_view(library),
            Some(Dialog::Diagnostics(report)) => report.view(),
            Some(Dialog::Documents {
                account,
                items,
                question,
            }) => self.documents_view(account, items.len(), *question),
            Some(Dialog::Discard(_)) => DialogView {
                kind: DialogKind::Discard,
                title: "Discard your folder changes?".to_owned(),
                body: "The folders you checked or unchecked stay as they were.".to_owned(),
                cancel: close("Keep editing"),
                primary: Button::new("Discard", Action::DiscardChoice),
                danger: true,
                ..DialogView::default()
            },
            Some(Dialog::Shortcuts) => DialogView {
                kind: DialogKind::Shortcuts,
                title: "Keyboard shortcuts".to_owned(),
                primary: close("Close"),
                ..DialogView::default()
            },
            Some(Dialog::Refused) => DialogView {
                kind: DialogKind::Refused,
                title: "Asya Drive's background service refused this".to_owned(),
                body: "It accepts this only from the Asya Drive installed on this system. If you \
                       started this window another way, start Asya Drive from your applications \
                       menu instead."
                    .to_owned(),
                primary: close("Close"),
                ..DialogView::default()
            },
        }
    }

    fn client_id_view(&self, id: &str, clock: &dyn Clock) -> DialogView {
        let sign_in = self.sign_in_view(clock);
        let account = self.account(id);
        let email = account
            .map(|account| isolated(&account.summary.email))
            .unwrap_or_default();
        let form = !matches!(
            sign_in.stage,
            SignInStage::Error | SignInStage::Waiting | SignInStage::Keyring
        );
        let failed = sign_in.stage == SignInStage::Error;
        DialogView {
            kind: DialogKind::ClientId,
            title: "Use your own client ID".to_owned(),
            body: format!(
                "Register an app in the Microsoft Entra admin center with these settings, then \
                 paste its Application (client) ID below. It applies to {} only.",
                self.name(id)
            ),
            note: format!(
                "You'll sign in again with the new ID, as {email}. Until that works, Asya Drive \
                 keeps using the current sign-in."
            ),
            redirect_uri: self.redirect_uri.clone(),
            built_in: account
                .and_then(|account| account.details.as_ref())
                .is_some_and(|details| !details.builtin_client_id),
            back: if failed && !sign_in.primary.busy {
                Button::new("Back", Action::EditClientId)
            } else {
                Button::default()
            },
            cancel: Button::new("Cancel", Action::CloseDialog),
            primary: if form {
                Button::new("Save and sign in", Action::StartSignIn)
                    .busy(sign_in.stage == SignInStage::Starting)
            } else {
                sign_in.primary
            },
            details: sign_in.details,
            report: sign_in.report,
            ..DialogView::default()
        }
    }
}

/// What a daemon's refusal says, without its kind where it carries words of its own.
fn message(error: DaemonError) -> String {
    match error {
        DaemonError::Failed(message)
        | DaemonError::NotAllowed(message)
        | DaemonError::Busy(message)
        | DaemonError::InvalidArgument(message) => message,
        other => other.to_string(),
    }
}

/// A clock for the views only their texts are taken from.
#[derive(Debug)]
struct Midnight;

impl Clock for Midnight {
    fn now(&self) -> i64 {
        0
    }

    fn local(&self, _seconds: i64) -> super::format::LocalTime {
        super::format::LocalTime {
            year: 1970,
            month: 1,
            day: 1,
            ..super::format::LocalTime::default()
        }
    }

    fn twelve_hour(&self) -> bool {
        false
    }
}

/// Adds `id` to the sign-ins that have ended.
fn remember_end(ended: &mut VecDeque<String>, id: String) {
    if ended.len() == ENDED_LIMIT {
        ended.pop_front();
    }
    ended.push_back(id);
}

/// The error a D-Bus refusal of a sign-in shows as (DESIGN §7.3, "Which row shows"; §15.3 for
/// `Failed`): the window writes the details, since no sign-in exists to carry them.
fn refusal(error: DaemonError) -> SignInError {
    let (code, message) = match error {
        DaemonError::Busy(message) => (words::BUSY, message),
        DaemonError::TooManyAccounts(message) => (words::TOO_MANY_ACCOUNTS, message),
        DaemonError::TooManySignIns(message) => (words::TOO_MANY_SIGN_INS, message),
        DaemonError::Failed(message) => (codes::LOCAL_FAILURE, message),
        DaemonError::InvalidArgument(message) => ("invalid_argument", message),
        DaemonError::NotAllowed(message) => ("not_allowed", message),
        DaemonError::UnknownAccount(message) => ("unknown_account", message),
        DaemonError::UnknownSignIn(message) => ("unknown_sign_in", message),
        DaemonError::UnknownSignOut(message) => ("unknown_sign_out", message),
        other => ("refused", other.to_string()),
    };
    SignInError {
        code: code.to_owned(),
        details: format!("Asya Drive error: {code}\n{message}"),
        ..SignInError::default()
    }
}

/// The page before anything runs, or, in a dialog, nothing: the dialog has its own form.
fn ready(adding: bool, service: Service) -> SignInView {
    if !adding {
        return SignInView::default();
    }
    if service.is_google {
        return SignInView {
            title: format!("Sign in to {service}"),
            body: "Google reviews apps before it lets them reach a whole Drive, and it hasn't \
                   reviewed Asya Drive. Until it has, you make your own access on Google's website, \
                   once. Google calls it a client."
                .to_owned(),
            primary: Button::new("Sign in with browser", Action::StartSignIn),
            ..SignInView::default()
        };
    }
    SignInView {
        title: format!("Sign in to {service}"),
        body: format!(
            "Personal, work and school accounts all work. You sign in on {}'s own page in your \
             browser; Asya Drive never sees your password.",
            service.company
        ),
        primary: Button::new("Sign in with browser", Action::StartSignIn),
        advanced: true,
        ..SignInView::default()
    }
}

/// `again` is the address of an account that signs in once more.
fn waiting(host: &str, no_browser: bool, service: Service, again: Option<&str>) -> SignInView {
    // The host is the daemon's; anything but a plain host name is not shown.
    let plain = !host.is_empty()
        && host.len() <= 253
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
    let from = if plain {
        format!(" from {host}")
    } else if service.is_onedrive {
        format!(" from {}", asya_drive_desktop::SIGN_IN_HOST)
    } else if service.is_google {
        " from accounts.google.com".to_owned()
    } else {
        String::new()
    };
    let what_to_do = if service.is_google {
        format!(
            " Choose {}. If Google shows a box for Google Drive, tick it.",
            again.map_or_else(|| "the account whose Drive you want".to_owned(), isolated)
        )
    } else {
        String::new()
    };
    SignInView {
        stage: SignInStage::Waiting,
        title: "Continue in your browser".to_owned(),
        body: if no_browser {
            "Asya Drive couldn't open a browser. Copy the sign-in address and paste it into one."
                .to_owned()
        } else {
            format!(
                "A sign-in page{from} opened in your browser.{what_to_do} Come back here when \
                 you're done."
            )
        },
        spinner: "Waiting for sign-in",
        address: true,
        address_first: no_browser,
        cancel: true,
        ..SignInView::default()
    }
}

fn keyring(creating: bool) -> SignInView {
    let (title, body) = if creating {
        (
            "Set up your keyring".to_owned(),
            "Asya Drive keeps your sign-in in your system's password store, and it has no keyring \
             open yet. Create one, or unlock your existing one, in the window your desktop \
             opened."
                .to_owned(),
        )
    } else {
        (
            format!("Unlock your {}", HERE.keyring),
            format!(
                "Asya Drive keeps your sign-in in {}, and it is locked. Unlock it in the window {} opened.",
                HERE.store, HERE.asks
            ),
        )
    };
    SignInView {
        stage: SignInStage::Keyring,
        title,
        body,
        spinner: HERE.waiting_for_keyring,
        note: words::KEYRING_NOTE,
        cancel: true,
        ..SignInView::default()
    }
}

/// The details of a sign-out's state; empty where there are none.
fn out_details(stage: &OutStage) -> String {
    match stage {
        OutStage::Undeletable { result, reason } => words::sign_out_details(*result, *reason),
        OutStage::Failed { details, .. } | OutStage::Busy { details } => details.clone(),
        _ => String::new(),
    }
}

/// Every step and result of the sign-out dialog (DESIGN §9.4).
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept complete so it can be compared with DESIGN §9.4"
)]
fn sign_out_view(out: &SigningOut) -> DialogView {
    let name = &out.name;
    let cancel = Button::new("Cancel", Action::CloseDialog);
    let again = Button::new("Try again", Action::SignOut);
    let view = DialogView {
        kind: DialogKind::SignOut,
        details: out_details(&out.stage),
        ..DialogView::default()
    };
    match &out.stage {
        // Nothing to ask and nothing to say: the button pressed is busy meanwhile.
        OutStage::Confirm | OutStage::Running | OutStage::Checking
            if out.purpose != Leaves::SignOut =>
        {
            DialogView::default()
        }
        OutStage::Confirm | OutStage::Running | OutStage::Checking => {
            let running = out.stage != OutStage::Confirm;
            DialogView {
                title: format!("Sign out of {name}?"),
                body: out.folder.as_ref().map_or_else(
                    || {
                        format!(
                            "Asya Drive forgets this account and deletes its sign-in from your \
                             password store. Nothing on {} changes.",
                            out.service
                        )
                    },
                    |folder| {
                        if !out.online.is_empty() {
                            return format!("Asya Drive stops syncing {folder}. {}", out.online);
                        }
                        format!(
                            "Asya Drive stops syncing {folder}. The files stay on this computer and \
                             on {}; nothing is deleted.",
                            out.service
                        )
                    },
                ),
                // Another sentence of what is asked, under it.
                note: if !out.libraries.is_empty() {
                    out.libraries.clone()
                } else if out.service.is_google {
                    "Its client secret is deleted from this computer too. To add the account again \
                     you need the client's file or a new secret. Asya Drive stays on Google's page \
                     of connected apps until you remove it there; that also signs out your other \
                     computers that use this client."
                        .to_owned()
                } else {
                    String::new()
                },
                connections: out.service.is_google,
                other: if out.can_download_first() && !out.online.is_empty() {
                    Button::new("Download everything first…", Action::DownloadFirst)
                } else {
                    Button::default()
                },
                cancel: cancel.busy(running),
                primary: Button::new(
                    if running {
                        "Signing out…"
                    } else {
                        "Sign out"
                    },
                    Action::SignOut,
                )
                .busy(running),
                danger: true,
                ..view
            }
        }
        OutStage::Unlock { cancelling } => DialogView {
            title: format!("Unlock your {}", HERE.keyring),
            body: format!(
                "Asya Drive needs your {} unlocked to delete the sign-in. Unlock it in the window {} opened.",
                HERE.keyring, HERE.asks
            ),
            note: words::KEYRING_NOTE.to_owned(),
            spinner: HERE.waiting_for_keyring,
            cancel: cancel.busy(*cancelling),
            ..view
        },
        OutStage::Undeletable { result, reason } => DialogView {
            title: "The sign-in couldn't be deleted".to_owned(),
            body: format!(
                "{} Try again, or remove {name} now: Asya Drive deletes its sign-in from the \
                 password store the next time it can reach it.",
                words::undeletable(*result, *reason).unwrap_or_default()
            ),
            note: out.online.clone(),
            cancel,
            destructive: Button::new("Remove anyway", Action::RemoveAnyway),
            primary: again,
            ..view
        },
        OutStage::Failed { known, .. } => DialogView {
            title: if out.purpose == Leaves::SignOut {
                format!("Couldn't sign out of {name}")
            } else {
                format!("Couldn't remove {name}")
            },
            body: if *known {
                format!(
                    "Nothing was changed: Asya Drive couldn't save its list of accounts on this \
                     computer, so {name} stays as it was. Try again; if it happens again, copy \
                     the details and report the problem."
                )
            } else {
                "Asya Drive couldn't finish signing out. The details below say what it was."
                    .to_owned()
            },
            cancel,
            primary: again,
            report: *known,
            ..view
        },
        OutStage::Busy { .. } => DialogView {
            title: format!("{name} is busy"),
            body: "Another Asya Drive window or the command line is signing out of this account \
                   already. When it's done, the account leaves this list."
                .to_owned(),
            primary: Button::new("Close", Action::CloseDialog),
            ..view
        },
    }
}

#[cfg(test)]
#[path = "machine_tests.rs"]
mod tests;
