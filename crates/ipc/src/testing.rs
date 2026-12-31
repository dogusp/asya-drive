//! A programmable stand-in for the daemon's core, for the tests of the interface and of its
//! clients (the window, the CLI). Only with the `test-support` feature, which only
//! dev-dependencies enable.

use std::{
    collections::HashMap,
    io::{Read as _, Write as _},
    sync::{Arc, Mutex, MutexGuard},
};

use zbus::names::OwnedUniqueName;

use crate::{
    About, Backend, BoxFuture, CallerPolicy, DaemonError, DaemonInterface, NamedFiles, OwnedFile,
    types::{
        AccountDetails, AccountKind, AccountProblem, AccountState, AccountStatus, AccountStorage,
        AccountSummary, ActivityEntry, ActivityPage, AddLibraryAnswer, AddResult, AddressAnswer,
        AddressLeadsTo, AdoptResult, AlwaysKept, AlwaysKeptPage, Appearance, ChangeFilesAnswer,
        ChangeFilesResult, ChangeStep, ClientCheck, ClientDraft, Conflict, ConflictAnswer,
        ConflictPage, ConflictResult, DiagnosticsPreview, DriveAdoption, FilesAnswer, FilesHere,
        FilesMode, FilesNotOpened, FilesResult, FindResult, FolderCheck, FolderCheckResult,
        FolderTreeStatus, FolderTreeSummary, FoundFolder, FreedUp, FreedUpResult, GooglePage,
        InstallKind, IssueGroup, IssueItem, IssuePage, IssueSection, KeptVersion, LeavingWait,
        LibraryDetails, LibraryShortcuts, LibrarySummary, LinkAnswer, NewVersion, NewVersionResult,
        PROVIDER_ONEDRIVE, PROVIDER_ONEDRIVE_NAME, Page, PastedAddress, PendingSelection,
        Permission, RemoteFolderPage, RemoteOther, RemoteOtherPage, Removal, RenameResult,
        RequestedPage, SafetyStop, SecretStoreAvailability, SecretStoreState, Selection,
        SelectionAnswer, SelectionPreview, SelectionResult, Settings, SetupAnswer, SetupResult,
        ShowResult, SiteLibraryPage, SitePage, SitesAccessAnswer, StartAtLogin, StartFolder,
        StopAnswer, StopChoice, StopFile, StopFilePage, StopSort, StorageLevel, SyncIssues,
        SyncProgress, SyncRootStatus, TellBy, UnusableItem, UnusableItemPage, WhenOpened,
        WhenOpenedResult, WhenStoreUnreachable, Writing,
    },
};

/// One account the fake knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeAccount {
    /// What `ListAccounts` says of it.
    pub summary: AccountSummary,
    /// What `AccountStatus` answers.
    pub status: AccountStatus,
    /// What `AccountStorage` answers.
    pub storage: AccountStorage,
    /// What `AccountDetails` answers.
    pub details: AccountDetails,
}

/// What the fake answers, and the calls it received.
#[derive(Debug, Clone)]
pub struct FakeState {
    /// What `BeforeRemoval` answers, and `MakeReadyForRemoval` once it was told of enough files.
    pub removal: Removal,
    /// The accounts, in order.
    pub accounts: Vec<FakeAccount>,
    /// What `CheckSecretStore` answers.
    pub store: SecretStoreState,
    /// The id `BeginSignIn`, `ReauthenticateAccount`, `SetClientId` and `SignOut` return.
    pub operation_id: String,
    /// The address `SignInAddress` returns.
    pub address: String,
    /// What `Providers` says.
    pub providers: Vec<(String, String)>,
    /// What `ReadClientFile` and `UseClientOf` answer.
    pub client: ClientDraft,
    /// What `CheckClient` answers.
    pub client_check: ClientCheck,
    /// What was read from the descriptors `ReadClientFile` and `CheckClient` got, in order.
    pub received: Vec<String>,
    /// What `GooglePage` answers.
    pub google_page: String,
    /// What `SubmitSignInAddress` answers.
    pub pasted: PastedAddress,
    /// Every call the core received, as `Member(arguments)`, the caller left out.
    pub calls: Vec<String>,
    /// The callers of the calls, in the same order.
    pub callers: Vec<Option<String>>,
    /// What `AccountProblem` answers, for every account.
    pub problem: AccountProblem,
    /// While set, the calls that start something for their caller (`BeginSignIn`,
    /// `ReauthenticateAccount`, `SetClientId`, `ReportView`) answer only once it is notified.
    pub hold: Option<Arc<tokio::sync::Notify>>,
    /// `ListAccounts` fails as a core that could not start does.
    pub not_started: bool,
    /// Every account's folder tree.
    pub tree: FakeTree,
    /// Every account's syncing.
    pub syncing: FakeSyncing,
    /// What `Settings` answers; the calls that set one change it.
    pub settings: Settings,
    /// What `SetStartAtLogin` answers in place of what was asked.
    pub login: Option<StartAtLogin>,
    /// What `TakeRequestedPage` gives, once.
    pub requested: RequestedPage,
    /// What `PrepareDiagnostics` answers; `SaveDiagnostics` writes the texts of its files, one after the
    /// other, and knows no other report.
    pub diagnostics: DiagnosticsPreview,
    /// What `InstallKind` says.
    pub install_kind: InstallKind,
    /// What `ReleasedAt` says; `None` is sent as 0.
    pub released_at: Option<i64>,
    /// What `CheckNewVersion` answers, once [`FakeState::hold`] is notified while that is set;
    /// `CancelNewVersion` then makes it `cancelled` and notifies it.
    pub new_version: NewVersion,
    /// Every account's files on demand.
    pub files: FakeFiles,
    /// The SharePoint libraries, and what is found of others.
    pub libraries: FakeLibraries,
}

/// What the fake answers about syncing.
#[derive(Debug, Clone)]
pub struct FakeSyncing {
    /// The path `ProposedSyncRoot` gives.
    pub proposed: String,
    /// What `CheckSyncRoot` and `LocateSyncRoot` answer, by path as given; for others a new folder
    /// that can be used, under [`FakeSyncing::TOKEN`].
    pub checks: HashMap<String, FolderCheck>,
    /// What `FinishSetup`, `UseSyncRoot`, `DownloadAgain` and `ContinueWithFolder` answer.
    pub setup: SetupAnswer,
    /// What `PrepareAdoptDrive` answers; absent: `NotReplaced`.
    pub adoption: Option<DriveAdoption>,
    /// What `SyncRootStatus` answers.
    pub root: SyncRootStatus,
    /// What `SyncProgress` answers.
    pub progress: SyncProgress,
    /// What was done, the newest first; `Activity` cuts the pages.
    pub activity: Vec<ActivityEntry>,
    /// What `SyncIssues` answers.
    pub issues: SyncIssues,
    /// The files of each group and section, by id; `SyncIssueItems` cuts the pages.
    pub issue_items: HashMap<(IssueGroup, IssueSection), Vec<IssueItem>>,
    /// The conflicts, the newest first; `Conflicts` cuts the pages.
    pub conflicts: Vec<Conflict>,
    /// What keeps the choices about them from being done.
    pub conflicts_wait_for: Option<LeavingWait>,
    /// How many more there are whose files are not found; the last page says so.
    pub conflicts_not_found: u64,
    /// What the calls that decide about conflicts answer instead of taking the choice.
    pub conflicts_not_now: Option<ConflictResult>,
    /// The choice about them that waits, under [`FakeSyncing::CHANGE`].
    pub conflict_waiting: Option<FakeDecision>,
    /// The safety stops with their files, in the order as sorted by every choice.
    pub stops: Vec<(SafetyStop, Vec<StopFile>)>,
    /// What `OpenSyncRoot` and `ShowInFolder` answer.
    pub shown: ShowResult,
}

/// A choice about conflicts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeDecision {
    /// Only this version of the conflict with this id is kept.
    Keep(u64, KeptVersion),
    /// Both versions of the conflict with this id are.
    Review(u64),
    /// Both versions of all of these are.
    ReviewAll(Vec<u64>),
}

impl FakeDecision {
    /// Whether it is about the conflict `id`.
    fn is_about(&self, id: u64) -> bool {
        match self {
            Self::Keep(of, _) | Self::Review(of) => id == *of,
            Self::ReviewAll(all) => all.contains(&id),
        }
    }
}

impl FakeSyncing {
    /// The token of every check that gives none of its own.
    pub const TOKEN: &'static str = "000000000000000000000000000000c1";

    /// The id of the choice about conflicts that waits.
    pub const CHANGE: &'static str = "000000000000000000000000000000e2";

    /// Takes a choice about conflicts, or has it wait.
    fn decide(&mut self, decision: FakeDecision, grace: u32) -> ConflictAnswer {
        let about = self
            .conflicts
            .iter()
            .filter(|conflict| decision.is_about(conflict.id));
        let count = u64::try_from(about.count()).unwrap_or(u64::MAX);
        let is_kept = matches!(decision, FakeDecision::Keep(..));
        let (result, change) = if let Some(refusal) = self.conflicts_not_now {
            (refusal, None)
        } else if count == 0 && !matches!(decision, FakeDecision::ReviewAll(_)) {
            (ConflictResult::Changed, None)
        } else if grace == 0 {
            self.decided(&decision);
            (ConflictResult::Applied, None)
        } else {
            self.conflict_waiting = Some(decision);
            (ConflictResult::Waiting, Some(Self::CHANGE.to_owned()))
        };
        ConflictAnswer {
            result,
            change,
            count,
            waits_for: self.conflicts_wait_for.filter(|_| is_kept),
        }
    }

    /// Does what was decided: a version is on its way, or a conflict leaves the list.
    fn decided(&mut self, decision: &FakeDecision) {
        match decision {
            FakeDecision::Keep(id, keep) => {
                let known = self.conflicts.iter_mut().filter(|known| known.id == *id);
                for conflict in known {
                    conflict.under_way = Some(*keep);
                    conflict.trouble = None;
                }
            }
            FakeDecision::Review(_) | FakeDecision::ReviewAll(_) => {
                self.conflicts.retain(|known| !decision.is_about(known.id));
            }
        }
    }

    /// What the maker of the choice that waits says of it.
    fn step(&mut self, step: ChangeStep) -> Result<(), DaemonError> {
        let Some(decision) = self.conflict_waiting.clone() else {
            let text = "no change waits under this id".to_owned();
            return Err(DaemonError::UnknownChange(text));
        };
        match step {
            ChangeStep::Hold | ChangeStep::Release => return Ok(()),
            ChangeStep::Commit => self.decided(&decision),
            ChangeStep::Cancel => {}
        }
        self.conflict_waiting = None;
        Ok(())
    }

    /// The user has read the notices of `group` up to `until`: they are over.
    fn read(&mut self, group: IssueGroup, until: i64) {
        self.keep(group, |item| item.since > until);
    }

    /// The user decided about `items` of `group`: they are over. How many there were.
    fn settle(&mut self, group: IssueGroup, items: &[String]) -> u32 {
        let is_named = |item: &IssueItem| item.item.as_ref().is_some_and(|id| items.contains(id));
        self.keep(group, |item| !is_named(item))
    }

    /// Keeps the files of `group` that `stays` accepts, in every section, and counts them anew. How many
    /// went.
    fn keep(&mut self, group: IssueGroup, stays: impl Fn(&IssueItem) -> bool) -> u32 {
        let mut gone = 0;
        self.issues.groups.retain_mut(|known| {
            if known.group != group {
                return true;
            }
            let items = self.issue_items.entry((group, known.section)).or_default();
            let before = items.len();
            items.retain(&stays);
            gone += before - items.len();
            known.count = u64::try_from(items.len()).unwrap_or(u64::MAX);
            known.count > 0
        });
        u32::try_from(gone).unwrap_or(u32::MAX)
    }
}

impl Default for FakeSyncing {
    fn default() -> Self {
        Self {
            proposed: "/home/ada/OneDrive".to_owned(),
            checks: HashMap::new(),
            setup: SetupAnswer {
                result: SetupResult::Ok,
                check: None,
                details: None,
            },
            adoption: None,
            root: SyncRootStatus {
                two_way: true,
                ..SyncRootStatus::default()
            },
            progress: SyncProgress::default(),
            activity: Vec::new(),
            issues: SyncIssues {
                known: true,
                groups: Vec::new(),
            },
            issue_items: HashMap::new(),
            conflicts: Vec::new(),
            conflicts_wait_for: None,
            conflicts_not_found: 0,
            conflicts_not_now: None,
            conflict_waiting: None,
            stops: Vec::new(),
            shown: ShowResult::Shown,
        }
    }
}

/// What the fake answers about files on demand.
#[derive(Debug, Clone)]
pub struct FakeFiles {
    /// All of its calls answer `NotSupported`.
    pub unsupported: bool,
    /// What `FilesHere` answers; `ChangeFiles` changes how the files are kept.
    pub here: FilesHere,
    /// What `ChangeFiles` and `KeepEverythingIn` answer instead of changing it.
    pub not_changed: Option<ChangeFilesAnswer>,
    /// What `PlaceForFiles` answers, by the folder it was asked for (empty: none). By itself the place is `Files` in
    /// that folder, or in the home folder.
    pub places: HashMap<String, FolderCheck>,
    /// What is always kept, by path; `ListAlwaysKept` cuts the pages.
    pub kept: Vec<AlwaysKept>,
    /// What `SetAlwaysKept`, `FreeUpSpace` and `DownloadNow` answer instead of taking the files.
    pub answer: Option<FilesAnswer>,
    /// The paths of the last of these calls, as they came.
    pub named: Vec<Vec<u8>>,
    /// The freeing under [`FakeFiles::CHANGE`] still waits.
    pub waiting: bool,
    /// How many of the next `FreedUp` say that it is under way.
    pub under_way: u32,
    /// What `FreedUp` says after that; absent: nothing was freed under that id.
    pub freed: Option<FreedUp>,
    /// What `FreeUpSpace` will have freed and what stays, once it is made.
    pub will_free: FreedUp,
    /// What takes the place of `will_free` after the next `FreeUpSpace`: files came or went meanwhile.
    pub then_free: Option<FreedUp>,
    /// What `FilesNotOpened` answers; `DismissFilesNotOpened` empties it.
    pub not_opened: FilesNotOpened,
}

impl FakeFiles {
    /// The id of a freeing.
    pub const CHANGE: &'static str = "000000000000000000000000000000e3";

    /// Takes the files of a call, or answers as it was told to.
    fn take(&mut self, paths: Vec<Vec<u8>>, tell: TellBy) -> FilesAnswer {
        self.named = paths;
        self.answer.clone().unwrap_or_else(|| {
            FilesAnswer::new(match tell {
                TellBy::Notification => FilesResult::Taken,
                _ => FilesResult::Ok,
            })
        })
    }

    /// Frees what was named, or has it wait.
    fn free(&mut self, paths: Vec<Vec<u8>>, grace: u32, tell: TellBy) -> FilesAnswer {
        let answer = self.take(paths, tell);
        if answer.result != FilesResult::Ok {
            return answer;
        }
        self.waiting = grace > 0;
        self.freed = (!self.waiting).then(|| self.will_free.clone());
        let bytes = self.will_free.freed_bytes;
        if let Some(next) = self.then_free.take() {
            self.will_free = next;
        }
        FilesAnswer {
            result: if self.waiting {
                FilesResult::Waiting
            } else {
                FilesResult::Ok
            },
            change: Some(Self::CHANGE.to_owned()),
            bytes: Some(bytes),
            ..answer
        }
    }

    /// What the maker of the freeing that waits says of it.
    fn step(&mut self, step: ChangeStep) -> Result<(), DaemonError> {
        if !self.waiting {
            return Err(no_change());
        }
        self.freed = match step {
            ChangeStep::Hold | ChangeStep::Release => return Ok(()),
            ChangeStep::Commit => Some(self.will_free.clone()),
            ChangeStep::Cancel => Some(FreedUp::new(FreedUpResult::Cancelled)),
        };
        self.waiting = false;
        Ok(())
    }

    /// How the freeing `change` ended.
    fn ended(&mut self, change: &str) -> Result<FreedUp, DaemonError> {
        if change != Self::CHANGE {
            return Err(no_change());
        }
        if self.waiting {
            return Ok(FreedUp::new(FreedUpResult::Waiting));
        }
        let freed = self.freed.clone().ok_or_else(no_change)?;
        if self.under_way > 0 {
            self.under_way -= 1;
            return Ok(FreedUp::new(FreedUpResult::UnderWay));
        }
        Ok(freed)
    }
}

impl Default for FakeFiles {
    fn default() -> Self {
        Self {
            unsupported: false,
            here: FilesHere::new(
                FilesMode::Everything,
                WhenOpened::new(WhenOpenedResult::Possible),
            ),
            not_changed: None,
            places: HashMap::new(),
            kept: Vec::new(),
            answer: None,
            named: Vec::new(),
            waiting: false,
            under_way: 0,
            freed: None,
            will_free: FreedUp::new(FreedUpResult::Done),
            then_free: None,
            not_opened: FilesNotOpened::default(),
        }
    }
}

/// One library the fake knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeLibrary {
    /// What `ListLibraries` says of it.
    pub summary: LibrarySummary,
    /// What `LibraryDetails` answers.
    pub details: LibraryDetails,
    /// What the calls answer that take an account's id or a library's: its status and its details. `ListAccounts`
    /// never has it.
    pub shown: FakeAccount,
}

impl FakeLibrary {
    /// The library "{site} - {library}" of `account`, not set up yet.
    #[must_use]
    pub fn new(id: &str, account: &FakeAccount, site: &str, library: &str) -> Self {
        let summary = LibrarySummary {
            id: id.to_owned(),
            account: account.summary.id.clone(),
            site: Some(site.to_owned()),
            library: library.to_owned(),
            state: AccountState::SetupNotFinished,
            setup_finished: false,
            read_only: false,
        };
        let email = account.summary.email.clone();
        Self {
            details: LibraryDetails {
                address: Some("https://example.sharepoint.com/sites/marketing".to_owned()),
                organisation: Some("Example".to_owned()),
                writing: Writing::NotKnown,
                read_only_news: None,
                starts_with: None,
            },
            shown: FakeAccount {
                summary: AccountSummary {
                    id: id.to_owned(),
                    name: summary.name(),
                    provider: account.summary.provider.clone(),
                    kind: AccountKind::Work,
                    email: email.clone(),
                    state: summary.state,
                    setup_finished: false,
                },
                status: AccountStatus::new(summary.state, email),
                storage: AccountStorage {
                    used: None,
                    total: None,
                    level: StorageLevel::NoLimit,
                    updated_at: None,
                    checking: false,
                    last_error: None,
                    used_in_drive: None,
                    used_in_trash: None,
                },
                details: AccountDetails {
                    path: None,
                    ..account.details.clone()
                },
            },
            summary,
        }
    }

    /// Set up in the folder `path`, and in `state`.
    #[must_use]
    pub fn in_folder(mut self, path: &str, state: AccountState) -> Self {
        self.summary.state = state;
        self.summary.setup_finished = true;
        self.shown.summary.state = state;
        self.shown.summary.setup_finished = true;
        self.shown.status.state = state;
        self.shown.details.path = Some(path.to_owned());
        self
    }
}

/// What the fake answers about libraries.
#[derive(Debug, Clone, Default)]
pub struct FakeLibraries {
    /// All of its calls answer `NotSupported`.
    pub unsupported: bool,
    /// The libraries, in order.
    pub list: Vec<FakeLibrary>,
    /// What `SitesAccess` answers.
    pub access: SitesAccessAnswer,
    /// What `FindSites` answers, by the words and by what goes on: `words`, or `words|next`. Nothing is found by
    /// itself.
    pub sites: HashMap<String, SitePage>,
    /// What `SiteLibraries` answers, by the site and what goes on in the same way.
    pub of_site: HashMap<String, SiteLibraryPage>,
    /// What `LookAtAddress` answers, by the address. By itself it leads to nothing.
    pub addresses: HashMap<String, AddressAnswer>,
    /// What `LibraryShortcuts` answers.
    pub shortcuts: LibraryShortcuts,
    /// What `AddLibrary` answers instead of adding "Marketing - Documents" as [`FakeLibraries::NEW`].
    pub not_added: Option<AddLibraryAnswer>,
}

impl FakeLibraries {
    /// The id of a library that was added.
    pub const NEW: &'static str = "000000000000000000000000000000f1";

    /// The key of [`FakeLibraries::sites`] and [`FakeLibraries::of_site`].
    fn key(what: &str, next: Option<&str>) -> String {
        next.map_or_else(|| what.to_owned(), |next| format!("{what}|{next}"))
    }
}

fn no_account() -> DaemonError {
    DaemonError::UnknownAccount("no account has this id".to_owned())
}

fn no_change() -> DaemonError {
    DaemonError::UnknownChange("no change waits under this id".to_owned())
}

/// Paths for the list of calls: one after the other, escaped.
fn shown(paths: &[Vec<u8>]) -> String {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.escape_ascii().to_string())
        .collect();
    paths.join(" ")
}

/// The folder tree the fake answers from.
#[derive(Debug, Clone, Default)]
pub struct FakeTree {
    /// What `FolderTreeStatus` answers.
    pub status: FolderTreeStatus,
    /// What `FolderTreeSummary` answers.
    pub summary: FolderTreeSummary,
    /// The sizes are being worked out: `ListRemoteFolders` leaves them out until `FolderTreeSummary`, which
    /// waits for them, was asked.
    pub sizes_late: bool,
    /// The folders, the top level first, each with all of its subfolders in order;
    /// `ListRemoteFolders` cuts the pages. Empty: nothing was read yet (`TreeNotReady`).
    pub folders: Vec<RemoteFolderPage>,
    /// How many of the next `ListRemoteFolders` and `FindRemoteFolder` answer `Busy`.
    pub busy: u32,
    /// What `ListUnusableItems` gives pages of.
    pub unusable: Vec<UnusableItem>,
    /// The excluded folders.
    pub excluded: Vec<String>,
    /// What `ListRemoteOthers` gives pages of, for every folder.
    pub others: Vec<RemoteOther>,
    /// What `PreviewSelection` answers.
    pub preview: SelectionPreview,
    /// What `ApplySelection` answers instead of taking the choice.
    pub not_now: Option<SelectionResult>,
    /// The choice that waits, under [`FakeTree::CHANGE`].
    pub waiting: Option<Vec<String>>,
}

impl FakeTree {
    /// The id of the change that waits.
    pub const CHANGE: &'static str = "000000000000000000000000000000e1";
}

impl FakeState {
    /// The id of the client drafts it gives.
    pub const DRAFT: &'static str = "000000000000000000000000000000d7";
}

impl Default for FakeState {
    fn default() -> Self {
        Self {
            removal: Removal::default(),
            accounts: Vec::new(),
            store: SecretStoreState {
                state: SecretStoreAvailability::Available,
                reason: None,
            },
            operation_id: "00000000000000000000000000000001".to_owned(),
            address: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?client_id=x"
                .to_owned(),
            providers: vec![(
                PROVIDER_ONEDRIVE.to_owned(),
                PROVIDER_ONEDRIVE_NAME.to_owned(),
            )],
            client: ClientDraft {
                draft: Some(FakeState::DRAFT.to_owned()),
                client_id: Some("1-a.apps.googleusercontent.com".to_owned()),
                ..ClientDraft::default()
            },
            client_check: ClientCheck {
                draft: Some(FakeState::DRAFT.to_owned()),
                ..ClientCheck::default()
            },
            received: Vec::new(),
            google_page: "https://console.cloud.google.com/auth/overview/personal".to_owned(),
            pasted: PastedAddress::Taken,
            calls: Vec::new(),
            callers: Vec::new(),
            problem: AccountProblem::default(),
            hold: None,
            not_started: false,
            tree: FakeTree::default(),
            syncing: FakeSyncing::default(),
            settings: Settings {
                start_at_login: StartAtLogin {
                    on: Some(true),
                    ..StartAtLogin::default()
                },
                show_tray: true,
                tray_available: Some(true),
                appearance: Appearance::System,
                pause_on_metered: true,
                metered: Some(false),
            },
            login: None,
            requested: RequestedPage::default(),
            diagnostics: DiagnosticsPreview {
                id: "000000000000000000000000000000e5".to_owned(),
                files: Vec::new(),
            },
            install_kind: InstallKind::Source,
            released_at: None,
            new_version: NewVersion::new(NewVersionResult::None),
            files: FakeFiles::default(),
            libraries: FakeLibraries::default(),
        }
    }
}

/// A [`Backend`] that answers from a [`FakeState`] and records every call.
#[derive(Debug, Default)]
pub struct FakeBackend {
    state: Mutex<FakeState>,
}

impl FakeBackend {
    /// A fake answering from `state`.
    #[must_use]
    pub fn new(state: FakeState) -> Self {
        Self {
            state: Mutex::new(state),
        }
    }

    /// The state, to read the calls or change the answers.
    ///
    /// # Panics
    ///
    /// When a test panicked while holding it.
    pub fn state(&self) -> MutexGuard<'_, FakeState> {
        #[expect(
            clippy::unwrap_used,
            reason = "test support: a poisoned lock fails the test"
        )]
        self.state.lock().unwrap()
    }

    /// `Busy`, as long as [`FakeTree::busy`] says so.
    fn busy(&self) -> Result<(), DaemonError> {
        let mut state = self.state();
        if state.tree.busy == 0 {
            return Ok(());
        }
        state.tree.busy -= 1;
        Err(DaemonError::Busy(
            "the folder tree is being written".to_owned(),
        ))
    }

    fn record(&self, caller: Option<&OwnedUniqueName>, call: String) {
        let mut state = self.state();
        state.calls.push(call);
        state.callers.push(caller.map(ToString::to_string));
    }

    fn account<T>(
        &self,
        account: &str,
        pick: impl FnOnce(&FakeAccount) -> T,
    ) -> Result<T, DaemonError> {
        let state = self.state();
        let libraries = state.libraries.list.iter().map(|library| &library.shown);
        let mut known = state.accounts.iter().chain(libraries);
        known
            .find(|known| known.summary.id == account)
            .map(pick)
            .ok_or_else(no_account)
    }

    /// The same for what only an account has: a library is refused.
    fn only_account<T>(
        &self,
        account: &str,
        pick: impl FnOnce(&FakeAccount) -> T,
    ) -> Result<T, DaemonError> {
        let libraries = self.state().libraries.list.clone();
        if libraries.iter().any(|known| known.summary.id == account) {
            return Err(DaemonError::InvalidArgument(
                "that is a SharePoint library; only its account has this".to_owned(),
            ));
        }
        self.account(account, pick)
    }

    /// Records `call` and answers `pick` of the libraries.
    fn libraries<T>(
        &self,
        caller: Option<&OwnedUniqueName>,
        call: String,
        pick: impl FnOnce(&mut FakeLibraries) -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        self.record(caller, call);
        let mut state = self.state();
        if state.libraries.unsupported {
            return Err(DaemonError::NotSupported(
                "this daemon has no SharePoint libraries".to_owned(),
            ));
        }
        pick(&mut state.libraries)
    }

    /// The same about one library; an account is refused.
    fn library<T>(
        &self,
        library: &str,
        call: String,
        pick: impl FnOnce(&mut FakeLibrary) -> T,
    ) -> Result<T, DaemonError> {
        let mut accounts = self.state().accounts.clone().into_iter();
        let is_account = accounts.any(|known| known.summary.id == library);
        self.libraries(None, call, |known| {
            let mut all = known.list.iter_mut();
            let found = all.find(|known| known.summary.id == library);
            found.map(pick).ok_or_else(|| {
                if is_account {
                    DaemonError::InvalidArgument("that is an account, not a library".to_owned())
                } else {
                    no_account()
                }
            })
        })
    }

    /// Records `call` and answers `pick` of the syncing, for an account the fake knows.
    fn syncing<T>(
        &self,
        caller: Option<&OwnedUniqueName>,
        account: &str,
        call: String,
        pick: impl FnOnce(&mut FakeSyncing) -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        self.record(caller, call);
        self.account(account, |_| ())?;
        pick(&mut self.state().syncing)
    }

    /// Records `call` and answers `pick` of the files on demand, for an account the fake knows or for none.
    fn files<T>(
        &self,
        caller: Option<&OwnedUniqueName>,
        account: Option<&str>,
        call: String,
        pick: impl FnOnce(&mut FakeFiles) -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        self.record(caller, call);
        if self.state().files.unsupported {
            return Err(DaemonError::NotSupported(
                "this daemon has no files on demand".to_owned(),
            ));
        }
        if let Some(account) = account {
            self.account(account, |_| ())?;
        }
        pick(&mut self.state().files)
    }

    /// Records `call`, the user's decision about `items` of `group`, and takes it as the core does: only while
    /// something syncs the account.
    fn settled(
        &self,
        account: &str,
        call: String,
        group: IssueGroup,
        items: &[String],
    ) -> Result<u32, DaemonError> {
        self.record(None, call);
        let state = self.account(account, |known| known.status.state)?;
        if matches!(
            state,
            AccountState::Paused
                | AccountState::SignedOut
                | AccountState::SetupNotFinished
                | AccountState::SetupAgain
                | AccountState::FolderProblem
        ) {
            return Err(DaemonError::NotSyncing(
                "nothing syncs this account now".to_owned(),
            ));
        }
        Ok(self.state().syncing.settle(group, items))
    }

    /// Reads `file` to its end, as the core does, and keeps it.
    fn receive(&self, file: OwnedFile) {
        let mut text = String::new();
        #[expect(clippy::expect_used, reason = "test support: a failure fails the test")]
        let _ = std::fs::File::from(file)
            .read_to_string(&mut text)
            .expect("cannot read the descriptor");
        self.state().received.push(text);
    }

    fn checked(syncing: &FakeSyncing, path: &str) -> FolderCheck {
        syncing
            .checks
            .get(path)
            .cloned()
            .unwrap_or_else(|| FolderCheck {
                path: Some(path.to_owned()),
                check_token: Some(FakeSyncing::TOKEN.to_owned()),
                ..FolderCheck::new(FolderCheckResult::New)
            })
    }
}

/// `value`, once `hold` was notified (at once without one).
fn held<'a, T: Send + 'a>(hold: Option<Arc<tokio::sync::Notify>>, value: T) -> BoxFuture<'a, T> {
    Box::pin(async move {
        if let Some(hold) = hold {
            hold.notified().await;
        }
        value
    })
}

fn ready<'a, T: Send + 'a>(value: T) -> BoxFuture<'a, T> {
    Box::pin(std::future::ready(value))
}

impl Backend for FakeBackend {
    fn list_accounts(&self) -> BoxFuture<'_, Result<Vec<AccountSummary>, DaemonError>> {
        self.record(None, "ListAccounts()".to_owned());
        let state = self.state();
        let answer = if state.not_started {
            Err(DaemonError::Failed(
                "the daemon could not start; its log says why".to_owned(),
            ))
        } else {
            Ok(state
                .accounts
                .iter()
                .map(|account| account.summary.clone())
                .collect())
        };
        drop(state);
        ready(answer)
    }

    fn caller_left(&self, caller: &OwnedUniqueName) {
        self.record(Some(caller), "CallerLeft()".to_owned());
    }

    fn account_status(&self, account: String) -> BoxFuture<'_, Result<AccountStatus, DaemonError>> {
        self.record(None, format!("AccountStatus({account})"));
        ready(self.account(&account, |known| known.status.clone()))
    }

    fn account_storage(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountStorage, DaemonError>> {
        self.record(None, format!("AccountStorage({account})"));
        ready(self.only_account(&account, |known| known.storage.clone()))
    }

    fn account_details(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountDetails, DaemonError>> {
        self.record(None, format!("AccountDetails({account})"));
        ready(self.account(&account, |known| known.details.clone()))
    }

    fn account_problem(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<AccountProblem, DaemonError>> {
        self.record(None, format!("AccountProblem({account})"));
        let problem = self.state().problem.clone();
        ready(self.account(&account, |_| problem))
    }

    fn check_now(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(None, format!("CheckNow({account})"));
        ready(self.account(&account, |_| ()))
    }

    fn check_secret_store(&self) -> BoxFuture<'_, SecretStoreState> {
        self.record(None, "CheckSecretStore()".to_owned());
        ready(self.state().store.clone())
    }

    fn unlock_keyring(&self) -> BoxFuture<'_, ()> {
        self.record(None, "UnlockKeyring()".to_owned());
        ready(())
    }

    fn begin_sign_in(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.record(
            Some(&caller),
            format!("BeginSignIn({provider}, {})", client_id.unwrap_or_default()),
        );
        let hold = self.state().hold.clone();
        held(hold, Ok(self.state().operation_id.clone()))
    }

    fn begin_device_sign_in(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let client_id = client_id.unwrap_or_default();
        self.record(
            Some(&caller),
            format!("BeginDeviceSignIn({provider}, {client_id})"),
        );
        let hold = self.state().hold.clone();
        held(hold, Ok(self.state().operation_id.clone()))
    }

    fn reauthenticate_with_device_code(
        &self,
        caller: OwnedUniqueName,
        account: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let client_id = client_id.unwrap_or_default();
        self.record(
            Some(&caller),
            format!("ReauthenticateWithDeviceCode({account}, {client_id})"),
        );
        let id = self.state().operation_id.clone();
        let hold = self.state().hold.clone();
        held(hold, self.only_account(&account, |_| id))
    }

    fn cancel_sign_in(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(Some(&caller), format!("CancelSignIn({id})"));
        ready(Ok(()))
    }

    fn sign_in_address(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.record(Some(&caller), format!("SignInAddress({id})"));
        ready(Ok(self.state().address.clone()))
    }

    fn submit_sign_in_address(
        &self,
        caller: OwnedUniqueName,
        id: String,
        address: String,
    ) -> BoxFuture<'_, Result<PastedAddress, DaemonError>> {
        self.record(
            Some(&caller),
            format!("SubmitSignInAddress({id}, {address})"),
        );
        ready(Ok(self.state().pasted))
    }

    fn providers(&self) -> Vec<(String, String)> {
        self.state().providers.clone()
    }

    fn read_client_file(
        &self,
        caller: OwnedUniqueName,
        file: OwnedFile,
    ) -> BoxFuture<'_, Result<ClientDraft, DaemonError>> {
        self.record(Some(&caller), "ReadClientFile()".to_owned());
        self.receive(file);
        ready(Ok(self.state().client.clone()))
    }

    fn check_client(
        &self,
        caller: OwnedUniqueName,
        client_id: String,
        secret: OwnedFile,
    ) -> BoxFuture<'_, Result<ClientCheck, DaemonError>> {
        self.record(Some(&caller), format!("CheckClient({client_id})"));
        self.receive(secret);
        ready(Ok(self.state().client_check.clone()))
    }

    fn use_client_of(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<ClientDraft, DaemonError>> {
        self.record(Some(&caller), format!("UseClientOf({account})"));
        let client = self.state().client.clone();
        ready(self.only_account(&account, |_| client))
    }

    fn drop_client(
        &self,
        caller: OwnedUniqueName,
        draft: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(Some(&caller), format!("DropClient({draft})"));
        ready(Ok(()))
    }

    fn begin_sign_in_with_client(
        &self,
        caller: OwnedUniqueName,
        provider: String,
        draft: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.record(
            Some(&caller),
            format!("BeginSignInWithClient({provider}, {draft})"),
        );
        let hold = self.state().hold.clone();
        held(hold, Ok(self.state().operation_id.clone()))
    }

    fn set_client(
        &self,
        caller: OwnedUniqueName,
        account: String,
        draft: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.record(Some(&caller), format!("SetClient({account}, {draft})"));
        let id = self.state().operation_id.clone();
        let hold = self.state().hold.clone();
        held(hold, self.only_account(&account, |_| id))
    }

    fn google_page(
        &self,
        caller: OwnedUniqueName,
        account: Option<String>,
        draft: Option<String>,
        page: GooglePage,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.record(
            Some(&caller),
            format!(
                "GooglePage({}, {}, {page:?})",
                account.unwrap_or_default(),
                draft.unwrap_or_default()
            ),
        );
        ready(Ok(self.state().google_page.clone()))
    }

    fn reauthenticate_account(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.record(Some(&caller), format!("ReauthenticateAccount({account})"));
        let id = self.state().operation_id.clone();
        let hold = self.state().hold.clone();
        held(hold, self.only_account(&account, |_| id))
    }

    fn set_client_id(
        &self,
        caller: OwnedUniqueName,
        account: String,
        client_id: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.record(
            Some(&caller),
            format!("SetClientId({account}, {})", client_id.unwrap_or_default()),
        );
        let id = self.state().operation_id.clone();
        let hold = self.state().hold.clone();
        held(hold, self.only_account(&account, |_| id))
    }

    fn rename_account(
        &self,
        account: String,
        name: String,
    ) -> BoxFuture<'_, Result<RenameResult, DaemonError>> {
        self.record(None, format!("RenameAccount({account}, {name})"));
        let mut state = self.state();
        let result = match state
            .accounts
            .iter_mut()
            .find(|known| known.summary.id == account)
        {
            Some(known) => {
                known.summary.name = name;
                Ok(RenameResult::Ok)
            }
            None => Err(DaemonError::UnknownAccount(
                "no account has this id".to_owned(),
            )),
        };
        ready(result)
    }

    fn sign_out(
        &self,
        caller: OwnedUniqueName,
        account: String,
        when_store_unreachable: WhenStoreUnreachable,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        self.record(
            Some(&caller),
            format!("SignOut({account}, {when_store_unreachable:?})"),
        );
        let id = self.state().operation_id.clone();
        ready(self.only_account(&account, |_| id))
    }

    fn cancel_sign_out(
        &self,
        caller: OwnedUniqueName,
        id: String,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(Some(&caller), format!("CancelSignOut({id})"));
        ready(Ok(()))
    }

    fn report_view(
        &self,
        caller: OwnedUniqueName,
        account: Option<String>,
        page: Page,
        focused: bool,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(
            Some(&caller),
            format!(
                "ReportView({}, {page:?}, {focused})",
                account.unwrap_or_default()
            ),
        );
        let hold = self.state().hold.clone();
        held(hold, Ok(()))
    }

    fn folder_tree_status(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FolderTreeStatus, DaemonError>> {
        self.record(None, format!("FolderTreeStatus({account})"));
        let status = self.state().tree.status.clone();
        ready(self.account(&account, |_| status))
    }

    fn folder_tree_summary(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FolderTreeSummary, DaemonError>> {
        self.record(None, format!("FolderTreeSummary({account})"));
        let summary = {
            let mut state = self.state();
            state.tree.sizes_late = false;
            state.tree.summary.clone()
        };
        ready(self.account(&account, |_| summary))
    }

    fn list_remote_folders(
        &self,
        account: String,
        folder: Option<String>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> BoxFuture<'_, Result<RemoteFolderPage, DaemonError>> {
        self.record(
            None,
            format!(
                "ListRemoteFolders({account}, {}, {}, {limit})",
                folder.as_deref().unwrap_or_default(),
                after.as_ref().map_or("", |(_, id)| id)
            ),
        );
        let busy = self.busy();
        let (folders, sizes_late) = {
            let state = self.state();
            (state.tree.folders.clone(), state.tree.sizes_late)
        };
        let page = self.account(&account, |_| ()).and_then(|()| {
            busy?;
            if folders.is_empty() {
                return Err(DaemonError::TreeNotReady("nothing was read yet".to_owned()));
            }
            let mut page = match &folder {
                None => folders.first(),
                Some(id) => folders.iter().find(|known| known.id == *id),
            }
            .cloned()
            .ok_or_else(|| DaemonError::UnknownFolder("no folder has this id".to_owned()))?;
            if let Some(after) = &after {
                page.subfolders
                    .retain(|known| (&known.name, &known.id) > (&after.0, &after.1));
            }
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            page.more = page.subfolders.len() > limit;
            page.subfolders.truncate(limit);
            if sizes_late {
                page.contents = None;
                for subfolder in &mut page.subfolders {
                    subfolder.contents = None;
                }
            }
            Ok(page)
        });
        ready(page)
    }

    fn find_remote_folder(
        &self,
        account: String,
        path: Vec<String>,
    ) -> BoxFuture<'_, Result<FoundFolder, DaemonError>> {
        self.record(
            None,
            format!("FindRemoteFolder({account}, {})", path.join("/")),
        );
        let busy = self.busy();
        let folders = self.state().tree.folders.clone();
        let found = self.account(&account, |_| ()).and_then(|()| {
            busy?;
            if folders.is_empty() {
                return Err(DaemonError::TreeNotReady("nothing was read yet".to_owned()));
            }
            let id = folders
                .iter()
                .find(|known| known.path == path)
                .map(|known| known.id.clone());
            Ok(FoundFolder {
                result: if id.is_some() {
                    FindResult::Found
                } else {
                    FindResult::NotFound
                },
                id,
            })
        });
        ready(found)
    }

    fn list_unusable_items(
        &self,
        account: String,
        after: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<UnusableItemPage, DaemonError>> {
        self.record(
            None,
            format!(
                "ListUnusableItems({account}, {}, {limit})",
                after.as_deref().unwrap_or_default()
            ),
        );
        let mut items = self.state().tree.unusable.clone();
        items.retain(|item| after.as_ref().is_none_or(|after| item.id > *after));
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = items.len() > limit;
        items.truncate(limit);
        ready(self.account(&account, |_| UnusableItemPage { items, more }))
    }

    fn selection(&self, account: String) -> BoxFuture<'_, Result<Selection, DaemonError>> {
        self.record(None, format!("Selection({account})"));
        let excluded = self.state().tree.excluded.clone();
        ready(self.account(&account, |_| Selection { excluded }))
    }

    fn set_selection(
        &self,
        account: String,
        excluded: Vec<String>,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(
            None,
            format!("SetSelection({account}, {})", excluded.join(" ")),
        );
        let known = self.account(&account, |_| ());
        if known.is_ok() {
            self.state().tree.excluded = excluded;
        }
        ready(known)
    }

    fn list_remote_others(
        &self,
        account: String,
        folder: Option<String>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> BoxFuture<'_, Result<RemoteOtherPage, DaemonError>> {
        self.record(
            None,
            format!(
                "ListRemoteOthers({account}, {}, {}, {limit})",
                folder.as_deref().unwrap_or_default(),
                after.as_ref().map_or("", |(_, id)| id)
            ),
        );
        let mut others = self.state().tree.others.clone();
        if let Some(after) = &after {
            others.retain(|known| (&known.name, &known.id) > (&after.0, &after.1));
        }
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = others.len() > limit;
        others.truncate(limit);
        ready(self.account(&account, |_| RemoteOtherPage { others, more }))
    }

    fn preview_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
        excluded: Vec<String>,
        include: Vec<String>,
        check: Option<String>,
    ) -> BoxFuture<'_, Result<SelectionPreview, DaemonError>> {
        self.record(
            Some(&caller),
            format!(
                "PreviewSelection({account}, {}, {}, {})",
                excluded.join(" "),
                include.join(" "),
                check.as_deref().unwrap_or_default()
            ),
        );
        let preview = self.state().tree.preview.clone();
        ready(self.account(&account, |_| preview))
    }

    fn apply_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
        excluded: Vec<String>,
        include: Vec<String>,
        grace: u32,
    ) -> BoxFuture<'_, Result<SelectionAnswer, DaemonError>> {
        self.record(
            Some(&caller),
            format!(
                "ApplySelection({account}, {}, {}, {grace})",
                excluded.join(" "),
                include.join(" ")
            ),
        );
        let answer = self.account(&account, |_| ()).map(|()| {
            let mut state = self.state();
            let tree = &mut state.tree;
            let (result, change) = if let Some(refusal) = tree.not_now {
                (refusal, None)
            } else if grace == 0 {
                tree.waiting = None;
                tree.excluded = excluded;
                (SelectionResult::Applied, None)
            } else {
                tree.waiting = Some(excluded);
                (SelectionResult::Waiting, Some(FakeTree::CHANGE.to_owned()))
            };
            SelectionAnswer { result, change }
        });
        let hold = self.state().hold.clone();
        held(hold, answer)
    }

    fn pending_selection(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<PendingSelection, DaemonError>> {
        self.record(Some(&caller), format!("PendingSelection({account})"));
        let waiting = self.state().tree.waiting.clone();
        ready(self.account(&account, |_| PendingSelection {
            change: waiting.as_ref().map(|_| FakeTree::CHANGE.to_owned()),
            excluded: waiting.unwrap_or_default(),
        }))
    }

    fn pending_change(
        &self,
        caller: OwnedUniqueName,
        id: String,
        step: ChangeStep,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(Some(&caller), format!("PendingChange({id}, {step:?})"));
        let mut state = self.state();
        if id == FakeSyncing::CHANGE {
            return ready(state.syncing.step(step));
        }
        if id == FakeFiles::CHANGE {
            return ready(state.files.step(step));
        }
        let tree = &mut state.tree;
        if id != FakeTree::CHANGE || tree.waiting.is_none() {
            let text = "no change waits under this id".to_owned();
            return ready(Err(DaemonError::UnknownChange(text)));
        }
        match step {
            ChangeStep::Hold | ChangeStep::Release => {}
            ChangeStep::Commit => tree.excluded = tree.waiting.take().unwrap_or_default(),
            ChangeStep::Cancel => tree.waiting = None,
        }
        ready(Ok(()))
    }

    fn dismiss_tree_notice(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(None, format!("DismissTreeNotice({account})"));
        let known = self.account(&account, |_| ());
        if known.is_ok() {
            let mut state = self.state();
            state.tree.status.notice = None;
            state.tree.status.notice_at = None;
        }
        ready(known)
    }

    fn proposed_sync_root(&self, account: String) -> BoxFuture<'_, Result<String, DaemonError>> {
        let call = format!("ProposedSyncRoot({account})");
        ready(self.syncing(None, &account, call, |syncing| Ok(syncing.proposed.clone())))
    }

    fn check_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        let call = format!("CheckSyncRoot({account}, {path})");
        ready(self.syncing(Some(&caller), &account, call, |syncing| {
            Ok(Self::checked(syncing, &path))
        }))
    }

    fn locate_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        let call = format!("LocateSyncRoot({account}, {path})");
        ready(self.syncing(Some(&caller), &account, call, |syncing| {
            Ok(Self::checked(syncing, &path))
        }))
    }

    fn finish_setup(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
        excluded: Vec<String>,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let call = format!(
            "FinishSetup({account}, {check_token}, {})",
            excluded.join(" ")
        );
        ready(self.syncing(Some(&caller), &account, call, |syncing| {
            Ok(syncing.setup.clone())
        }))
    }

    fn use_sync_root(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let call = format!("UseSyncRoot({account}, {check_token})");
        ready(self.syncing(Some(&caller), &account, call, |syncing| {
            Ok(syncing.setup.clone())
        }))
    }

    fn download_again(&self, account: String) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let call = format!("DownloadAgain({account})");
        ready(self.syncing(None, &account, call, |syncing| Ok(syncing.setup.clone())))
    }

    fn continue_with_folder(
        &self,
        account: String,
        files: u64,
        more: bool,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let call = format!("ContinueWithFolder({account}, {files}, {more})");
        ready(self.syncing(None, &account, call, |syncing| Ok(syncing.setup.clone())))
    }

    fn prepare_adopt_drive(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<DriveAdoption, DaemonError>> {
        let call = format!("PrepareAdoptDrive({account})");
        ready(self.syncing(Some(&caller), &account, call, |syncing| {
            syncing
                .adoption
                .clone()
                .ok_or_else(|| DaemonError::NotReplaced("the drive was not replaced".to_owned()))
        }))
    }

    fn adopt_replaced_drive(
        &self,
        caller: OwnedUniqueName,
        account: String,
        drive_token: String,
    ) -> BoxFuture<'_, Result<AdoptResult, DaemonError>> {
        let call = format!("AdoptReplacedDrive({account}, {drive_token})");
        ready(self.syncing(
            Some(&caller),
            &account,
            call,
            |syncing| match &syncing.adoption {
                None => Err(DaemonError::NotReplaced(
                    "the drive was not replaced".to_owned(),
                )),
                Some(adoption) if adoption.drive_token == drive_token => Ok(AdoptResult::Ok),
                Some(_) => Ok(AdoptResult::Changed),
            },
        ))
    }

    fn adopt_drive_in_folder(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: String,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let call = format!("AdoptDriveInFolder({account}, {check_token})");
        ready(self.syncing(
            Some(&caller),
            &account,
            call,
            |syncing| match &syncing.adoption {
                None => Err(DaemonError::NotReplaced(
                    "the drive was not replaced".to_owned(),
                )),
                Some(_) => Ok(syncing.setup.clone()),
            },
        ))
    }

    fn sync_both_ways(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("SyncBothWays({account})");
        ready(self.syncing(None, &account, call, |syncing| {
            syncing.root.two_way = true;
            Ok(())
        }))
    }

    fn sync_root_status(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<SyncRootStatus, DaemonError>> {
        let call = format!("SyncRootStatus({account})");
        ready(self.syncing(None, &account, call, |syncing| Ok(syncing.root.clone())))
    }

    fn sync_progress(&self, account: String) -> BoxFuture<'_, Result<SyncProgress, DaemonError>> {
        let call = format!("SyncProgress({account})");
        ready(self.syncing(None, &account, call, |syncing| Ok(syncing.progress.clone())))
    }

    fn activity(
        &self,
        account: String,
        before: Option<u64>,
        limit: u32,
    ) -> BoxFuture<'_, Result<ActivityPage, DaemonError>> {
        let call = format!(
            "Activity({account}, {}, {limit})",
            before.unwrap_or_default()
        );
        ready(self.syncing(None, &account, call, |syncing| {
            let mut entries = syncing.activity.clone();
            entries.retain(|entry| before.is_none_or(|before| entry.id < before));
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let more = entries.len() > limit;
            entries.truncate(limit);
            Ok(ActivityPage { entries, more })
        }))
    }

    fn sync_issues(&self, account: String) -> BoxFuture<'_, Result<SyncIssues, DaemonError>> {
        let call = format!("SyncIssues({account})");
        ready(self.syncing(None, &account, call, |syncing| Ok(syncing.issues.clone())))
    }

    fn sync_issue_items(
        &self,
        account: String,
        group: IssueGroup,
        section: IssueSection,
        after_id: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<IssuePage, DaemonError>> {
        let call = format!(
            "SyncIssueItems({account}, {group:?}, {section:?}, {}, {limit})",
            after_id.as_deref().unwrap_or_default()
        );
        ready(self.syncing(None, &account, call, |syncing| {
            let mut items = syncing
                .issue_items
                .get(&(group, section))
                .cloned()
                .unwrap_or_default();
            items.retain(|item| after_id.as_ref().is_none_or(|after| item.id > *after));
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let more = items.len() > limit;
            items.truncate(limit);
            Ok(IssuePage { items, more })
        }))
    }

    fn conflicts(
        &self,
        account: String,
        before: Option<u64>,
        limit: u32,
    ) -> BoxFuture<'_, Result<ConflictPage, DaemonError>> {
        let call = format!(
            "Conflicts({account}, {}, {limit})",
            before.unwrap_or_default()
        );
        ready(self.syncing(None, &account, call, |syncing| {
            let mut conflicts = syncing.conflicts.clone();
            conflicts.retain(|conflict| before.is_none_or(|before| conflict.id < before));
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let more = conflicts.len() > limit;
            conflicts.truncate(limit);
            Ok(ConflictPage {
                next: conflicts.last().filter(|_| more).map(|last| last.id),
                conflicts,
                not_found: if more { 0 } else { syncing.conflicts_not_found },
                waits_for: syncing.conflicts_wait_for,
            })
        }))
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
        let call =
            format!("KeepConflictVersion({account}, {conflict}, {generation}, {keep:?}, {grace})");
        let answer = self.syncing(Some(&caller), &account, call, |syncing| {
            let known = syncing.conflicts.iter().find(|known| known.id == conflict);
            let refusal = match known {
                Some(known) if known.generation != generation => Some(ConflictResult::Changed),
                Some(known) if !known.offers.contains(&keep) => Some(ConflictResult::NotOffered),
                _ => None,
            };
            if let Some(result) = refusal {
                return Ok(ConflictAnswer {
                    result,
                    change: None,
                    count: 1,
                    waits_for: None,
                });
            }
            Ok(syncing.decide(FakeDecision::Keep(conflict, keep), grace))
        });
        let hold = self.state().hold.clone();
        held(hold, answer)
    }

    fn review_conflict(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflict: u64,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        let call = format!("ReviewConflict({account}, {conflict}, {grace})");
        let answer = self.syncing(Some(&caller), &account, call, |syncing| {
            Ok(syncing.decide(FakeDecision::Review(conflict), grace))
        });
        let hold = self.state().hold.clone();
        held(hold, answer)
    }

    fn review_conflicts(
        &self,
        caller: OwnedUniqueName,
        account: String,
        conflicts: Vec<u64>,
        grace: u32,
    ) -> BoxFuture<'_, Result<ConflictAnswer, DaemonError>> {
        let named: Vec<_> = conflicts.iter().map(u64::to_string).collect();
        let call = format!("ReviewConflicts({account}, {}, {grace})", named.join(" "));
        let answer = self.syncing(Some(&caller), &account, call, |syncing| {
            Ok(syncing.decide(FakeDecision::ReviewAll(conflicts), grace))
        });
        let hold = self.state().hold.clone();
        held(hold, answer)
    }

    fn retry_sync_issues(
        &self,
        account: String,
        group: IssueGroup,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("RetrySyncIssues({account}, {group:?})");
        ready(self.syncing(None, &account, call, |_| Ok(())))
    }

    fn dismiss_sync_issues(
        &self,
        account: String,
        group: IssueGroup,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("DismissSyncIssues({account}, {group:?})");
        ready(self.syncing(None, &account, call, |syncing| {
            for known in &mut syncing.issues.groups {
                known.news &= known.group != group;
            }
            Ok(())
        }))
    }

    fn dismiss_trash_notices(
        &self,
        account: String,
        until: i64,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("DismissTrashNotices({account}, {until})");
        ready(self.syncing(None, &account, call, |syncing| {
            syncing.read(IssueGroup::ChangedInTrash, until);
            Ok(())
        }))
    }

    fn dismiss_notices(
        &self,
        account: String,
        group: IssueGroup,
        until: i64,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("DismissNotices({account}, {group:?}, {until})");
        ready(self.syncing(None, &account, call, |syncing| {
            syncing.read(group, until);
            Ok(())
        }))
    }

    fn answer_deleted_links(
        &self,
        account: String,
        items: Vec<String>,
        answer: LinkAnswer,
    ) -> BoxFuture<'_, Result<u32, DaemonError>> {
        let call = format!(
            "AnswerDeletedLinks({account}, {}, {answer:?})",
            items.join(" ")
        );
        ready(self.settled(&account, call, IssueGroup::LinkDeleted, &items))
    }

    fn restore_documents(
        &self,
        account: String,
        items: Vec<String>,
    ) -> BoxFuture<'_, Result<u32, DaemonError>> {
        let call = format!("RestoreDocuments({account}, {})", items.join(" "));
        if !self.state().syncing.root.two_way {
            self.record(None, call);
            return ready(Err(DaemonError::OnlyDownloads(
                "the account only downloads".to_owned(),
            )));
        }
        ready(self.settled(&account, call, IssueGroup::LinkInTrash, &items))
    }

    fn web_page(
        &self,
        account: String,
        item: Option<String>,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let item = item.unwrap_or_default();
        let call = format!("WebPage({account}, {item})");
        ready(self.syncing(None, &account, call, |_| {
            Ok(format!("https://drive.google.com/fake/{item}"))
        }))
    }

    fn safety_stops(&self, account: String) -> BoxFuture<'_, Result<Vec<SafetyStop>, DaemonError>> {
        let call = format!("SafetyStops({account})");
        ready(self.syncing(None, &account, call, |syncing| {
            Ok(syncing.stops.iter().map(|(stop, _)| stop.clone()).collect())
        }))
    }

    fn safety_stop_files(
        &self,
        account: String,
        stop: String,
        offset: u32,
        limit: u32,
        sort: StopSort,
    ) -> BoxFuture<'_, Result<StopFilePage, DaemonError>> {
        let call = format!("SafetyStopFiles({account}, {stop}, {offset}, {limit}, {sort:?})");
        ready(self.syncing(None, &account, call, |syncing| {
            let (_, files) = syncing
                .stops
                .iter()
                .find(|(known, _)| known.id == stop)
                .ok_or_else(|| DaemonError::UnknownStop("no safety stop has this id".to_owned()))?;
            let mut files: Vec<StopFile> = files
                .iter()
                .skip(usize::try_from(offset).unwrap_or(usize::MAX))
                .cloned()
                .collect();
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let more = files.len() > limit;
            files.truncate(limit);
            Ok(StopFilePage { files, more })
        }))
    }

    fn resolve_safety_stop(
        &self,
        account: String,
        stop: String,
        choice: StopChoice,
    ) -> BoxFuture<'_, Result<StopAnswer, DaemonError>> {
        let call = format!("ResolveSafetyStop({account}, {stop}, {choice:?})");
        ready(self.syncing(None, &account, call, |syncing| {
            let Some(at) = syncing.stops.iter().position(|(known, _)| known.id == stop) else {
                return Ok(StopAnswer::Changed);
            };
            if !syncing.stops[at].0.choices.contains(&choice) {
                return Ok(StopAnswer::NotOffered);
            }
            syncing.stops.remove(at);
            Ok(StopAnswer::Ok)
        }))
    }

    fn pause(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("Pause({account})");
        ready(self.syncing(None, &account, call, |_| Ok(())))
    }

    fn resume(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("Resume({account})");
        ready(self.syncing(None, &account, call, |_| Ok(())))
    }

    fn open_sync_root(
        &self,
        account: String,
        activation_token: Option<String>,
    ) -> BoxFuture<'_, Result<ShowResult, DaemonError>> {
        let call = format!(
            "OpenSyncRoot({account}, {})",
            activation_token.unwrap_or_default()
        );
        ready(self.syncing(None, &account, call, |syncing| Ok(syncing.shown)))
    }

    fn show_in_folder(
        &self,
        account: String,
        path: String,
        activation_token: Option<String>,
    ) -> BoxFuture<'_, Result<ShowResult, DaemonError>> {
        let call = format!(
            "ShowInFolder({account}, {path}, {})",
            activation_token.unwrap_or_default()
        );
        ready(self.syncing(None, &account, call, |syncing| Ok(syncing.shown)))
    }

    fn sync_anyway(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("SyncAnyway({account})");
        ready(self.syncing(None, &account, call, |_| Ok(())))
    }

    fn settings(&self) -> BoxFuture<'_, Result<Settings, DaemonError>> {
        self.record(None, "Settings()".to_owned());
        ready(Ok(self.state().settings.clone()))
    }

    fn set_start_at_login(&self, on: bool) -> BoxFuture<'_, Result<StartAtLogin, DaemonError>> {
        self.record(None, format!("SetStartAtLogin({on})"));
        let mut state = self.state();
        let login = state.login.clone().unwrap_or(StartAtLogin {
            on: Some(on),
            ..StartAtLogin::default()
        });
        state.settings.start_at_login = login.clone();
        ready(Ok(login))
    }

    fn set_show_tray(&self, shown: bool) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(None, format!("SetShowTray({shown})"));
        self.state().settings.show_tray = shown;
        ready(Ok(()))
    }

    fn set_appearance(&self, appearance: Appearance) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(None, format!("SetAppearance({appearance:?})"));
        self.state().settings.appearance = appearance;
        ready(Ok(()))
    }

    fn set_pause_on_metered(&self, on: bool) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(None, format!("SetPauseOnMetered({on})"));
        self.state().settings.pause_on_metered = on;
        ready(Ok(()))
    }

    fn take_requested_page(&self) -> BoxFuture<'_, Result<RequestedPage, DaemonError>> {
        self.record(None, "TakeRequestedPage()".to_owned());
        ready(Ok(std::mem::take(&mut self.state().requested)))
    }

    fn prepare_diagnostics(
        &self,
        caller: OwnedUniqueName,
        include_names: bool,
    ) -> BoxFuture<'_, Result<DiagnosticsPreview, DaemonError>> {
        let call = format!("PrepareDiagnostics({include_names})");
        self.record(Some(&caller), call);
        ready(Ok(self.state().diagnostics.clone()))
    }

    fn save_diagnostics(
        &self,
        caller: OwnedUniqueName,
        id: String,
        file: OwnedFile,
    ) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(Some(&caller), format!("SaveDiagnostics({id})"));
        let prepared = self.state().diagnostics.clone();
        if id != prepared.id {
            let text = "no report was prepared under this id".to_owned();
            return ready(Err(DaemonError::UnknownCheck(text)));
        }
        let texts = prepared.files.iter().map(|file| file.text.as_str());
        let texts: String = texts.collect();
        let written = std::fs::File::from(file).write_all(texts.as_bytes());
        ready(written.map_err(|error| DaemonError::Failed(error.to_string())))
    }

    fn before_removal(&self) -> BoxFuture<'_, Result<Removal, DaemonError>> {
        self.record(None, "BeforeRemoval()".to_owned());
        ready(Ok(self.state().removal.clone()))
    }

    fn make_ready_for_removal(&self, told: u64) -> BoxFuture<'_, Result<Removal, DaemonError>> {
        self.record(None, format!("MakeReadyForRemoval({told})"));
        let mut state = self.state();
        let folders = state.removal.folders.iter();
        let online: u64 = folders.map(|folder| folder.online_only_files).sum();
        state.removal.done = online <= told;
        ready(Ok(state.removal.clone()))
    }

    fn quit(&self) -> BoxFuture<'_, Result<(), DaemonError>> {
        self.record(None, "Quit()".to_owned());
        ready(Ok(()))
    }

    fn install_kind(&self) -> InstallKind {
        self.state().install_kind
    }

    fn released_at(&self) -> Option<i64> {
        self.state().released_at
    }

    fn check_new_version(&self) -> BoxFuture<'_, Result<NewVersion, DaemonError>> {
        self.record(None, "CheckNewVersion()".to_owned());
        let hold = self.state().hold.clone();
        Box::pin(async move {
            if let Some(hold) = hold {
                hold.notified().await;
            }
            Ok(self.state().new_version.clone())
        })
    }

    fn cancel_new_version(&self) {
        self.record(None, "CancelNewVersion()".to_owned());
        let mut state = self.state();
        if let Some(hold) = state.hold.clone() {
            state.new_version = NewVersion::new(NewVersionResult::Cancelled);
            hold.notify_one();
        }
    }

    fn finish_setup_as(
        &self,
        caller: OwnedUniqueName,
        account: String,
        check_token: Option<String>,
        excluded: Vec<String>,
        files: FilesMode,
    ) -> BoxFuture<'_, Result<SetupAnswer, DaemonError>> {
        let call = format!(
            "FinishSetupAs({account}, {}, {}, {files:?})",
            check_token.unwrap_or_default(),
            excluded.join(" ")
        );
        let setup = self.state().syncing.setup.clone();
        ready(self.files(Some(&caller), Some(&account), call, |known| {
            if setup.result == SetupResult::Ok {
                known.here.files = files;
            }
            Ok(setup)
        }))
    }

    fn files_here(&self, account: String) -> BoxFuture<'_, Result<FilesHere, DaemonError>> {
        let call = format!("FilesHere({account})");
        ready(self.files(None, Some(&account), call, |known| Ok(known.here.clone())))
    }

    fn change_files(
        &self,
        account: String,
        files: FilesMode,
        free_up: bool,
    ) -> BoxFuture<'_, Result<ChangeFilesAnswer, DaemonError>> {
        let call = format!("ChangeFiles({account}, {files:?}, {free_up})");
        ready(self.files(None, Some(&account), call, |known| {
            if let Some(answer) = known.not_changed.clone() {
                return Ok(answer);
            }
            known.here.files = files;
            Ok(ChangeFilesAnswer::new(ChangeFilesResult::Ok))
        }))
    }

    fn place_for_files(
        &self,
        account: String,
        folder: Option<String>,
    ) -> BoxFuture<'_, Result<FolderCheck, DaemonError>> {
        let folder = folder.unwrap_or_default();
        let call = format!("PlaceForFiles({account}, {folder})");
        ready(self.files(None, Some(&account), call, |known| {
            let place = known.places.get(&folder).cloned();
            Ok(place.unwrap_or_else(|| {
                let above = if folder.is_empty() {
                    "/home/ada"
                } else {
                    &folder
                };
                FolderCheck {
                    path: Some(format!("{above}/Files")),
                    ..FolderCheck::new(FolderCheckResult::New)
                }
            }))
        }))
    }

    fn keep_everything_in(
        &self,
        account: String,
        path: String,
    ) -> BoxFuture<'_, Result<ChangeFilesAnswer, DaemonError>> {
        let call = format!("KeepEverythingIn({account}, {path})");
        ready(self.files(None, Some(&account), call, |known| {
            if let Some(answer) = known.not_changed.clone() {
                return Ok(answer);
            }
            known.here.files = FilesMode::Everything;
            Ok(ChangeFilesAnswer::new(ChangeFilesResult::Ok))
        }))
    }

    fn list_always_kept(
        &self,
        account: String,
        after: Option<String>,
        limit: u32,
    ) -> BoxFuture<'_, Result<AlwaysKeptPage, DaemonError>> {
        let shown_after = after.clone().unwrap_or_default();
        let call = format!("ListAlwaysKept({account}, {shown_after}, {limit})");
        ready(self.files(None, Some(&account), call, |known| {
            let mut kept: Vec<AlwaysKept> = known
                .kept
                .iter()
                .filter(|kept| after.as_ref().is_none_or(|after| kept.path > *after))
                .cloned()
                .collect();
            let limit = usize::try_from(limit).unwrap_or(usize::MAX);
            let more = kept.len() > limit;
            kept.truncate(limit);
            Ok(AlwaysKeptPage { kept, more })
        }))
    }

    fn set_always_kept(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        kept: bool,
        grace: u32,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        let NamedFiles {
            account,
            are,
            paths,
        } = files;
        let call = format!(
            "SetAlwaysKept({}, {are:?}, {}, {kept}, {grace}, {tell:?})",
            account.as_deref().unwrap_or_default(),
            shown(&paths)
        );
        let answer = self.files(Some(&caller), account.as_deref(), call, |known| {
            Ok(known.take(paths, tell))
        });
        let hold = self.state().hold.clone();
        held(hold, answer)
    }

    fn free_up_space(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        grace: u32,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        let NamedFiles {
            account,
            are,
            paths,
        } = files;
        let call = format!(
            "FreeUpSpace({}, {are:?}, {}, {grace}, {tell:?})",
            account.as_deref().unwrap_or_default(),
            shown(&paths)
        );
        let answer = self.files(Some(&caller), account.as_deref(), call, |known| {
            Ok(known.free(paths, grace, tell))
        });
        let hold = self.state().hold.clone();
        held(hold, answer)
    }

    fn download_now(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        tell: TellBy,
    ) -> BoxFuture<'_, Result<FilesAnswer, DaemonError>> {
        let NamedFiles {
            account,
            are,
            paths,
        } = files;
        let call = format!(
            "DownloadNow({}, {are:?}, {}, {tell:?})",
            account.as_deref().unwrap_or_default(),
            shown(&paths)
        );
        ready(
            self.files(Some(&caller), account.as_deref(), call, |known| {
                Ok(known.take(paths, tell))
            }),
        )
    }

    fn freed_up(
        &self,
        caller: OwnedUniqueName,
        account: String,
        change: String,
    ) -> BoxFuture<'_, Result<FreedUp, DaemonError>> {
        let call = format!("FreedUp({account}, {change})");
        ready(self.files(Some(&caller), Some(&account), call, |known| {
            known.ended(&change)
        }))
    }

    fn stop_fetch(&self, account: String, fetch: u64) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("StopFetch({account}, {fetch})");
        let known = self.files(None, Some(&account), call, |_| Ok(()));
        if known.is_ok() {
            let mut state = self.state();
            let transfers = &mut state.syncing.progress.transfers;
            transfers.retain(|transfer| transfer.fetch != Some(fetch));
        }
        ready(known)
    }

    fn files_not_opened(
        &self,
        account: String,
    ) -> BoxFuture<'_, Result<FilesNotOpened, DaemonError>> {
        let call = format!("FilesNotOpened({account})");
        ready(self.files(None, Some(&account), call, |known| {
            Ok(known.not_opened.clone())
        }))
    }

    fn dismiss_files_not_opened(&self, account: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("DismissFilesNotOpened({account})");
        ready(self.files(None, Some(&account), call, |known| {
            known.not_opened = FilesNotOpened::default();
            Ok(())
        }))
    }

    fn list_libraries(&self) -> BoxFuture<'_, Result<Vec<LibrarySummary>, DaemonError>> {
        ready(self.libraries(None, "ListLibraries()".to_owned(), |known| {
            let list = known.list.iter();
            Ok(list.map(|library| library.summary.clone()).collect())
        }))
    }

    fn library_details(
        &self,
        library: String,
    ) -> BoxFuture<'_, Result<LibraryDetails, DaemonError>> {
        let call = format!("LibraryDetails({library})");
        ready(self.library(&library, call, |known| known.details.clone()))
    }

    fn sites_access(
        &self,
        account: String,
        again: bool,
    ) -> BoxFuture<'_, Result<SitesAccessAnswer, DaemonError>> {
        let call = format!("SitesAccess({account}, {again})");
        let answer = self.libraries(None, call, |known| Ok(known.access.clone()));
        ready(self.only_account(&account, |_| ()).and(answer))
    }

    fn begin_permission(
        &self,
        caller: OwnedUniqueName,
        account: String,
        permission: Permission,
    ) -> BoxFuture<'_, Result<String, DaemonError>> {
        let call = format!("BeginPermission({account}, {permission:?})");
        let id = self.state().operation_id.clone();
        let answer = self.libraries(Some(&caller), call, |_| Ok(id));
        let hold = self.state().hold.clone();
        held(hold, self.only_account(&account, |_| ()).and(answer))
    }

    fn find_sites(
        &self,
        caller: OwnedUniqueName,
        account: String,
        words: String,
        next: Option<String>,
    ) -> BoxFuture<'_, Result<SitePage, DaemonError>> {
        let key = FakeLibraries::key(&words, next.as_deref());
        let call = format!("FindSites({account}, {key})");
        let answer = self.libraries(Some(&caller), call, |known| {
            Ok(known.sites.get(&key).cloned().unwrap_or_default())
        });
        let hold = self.state().hold.clone();
        held(hold, self.only_account(&account, |_| ()).and(answer))
    }

    fn site_libraries(
        &self,
        caller: OwnedUniqueName,
        account: String,
        site: String,
        next: Option<String>,
    ) -> BoxFuture<'_, Result<SiteLibraryPage, DaemonError>> {
        let key = FakeLibraries::key(&site, next.as_deref());
        let call = format!("SiteLibraries({account}, {key})");
        let answer = self.libraries(Some(&caller), call, |known| {
            Ok(known.of_site.get(&key).cloned().unwrap_or_default())
        });
        ready(self.only_account(&account, |_| ()).and(answer))
    }

    fn look_at_address(
        &self,
        caller: OwnedUniqueName,
        account: String,
        address: String,
    ) -> BoxFuture<'_, Result<AddressAnswer, DaemonError>> {
        let call = format!("LookAtAddress({account}, {address})");
        let answer = self.libraries(Some(&caller), call, |known| {
            let answer = known.addresses.get(&address).cloned();
            Ok(answer.unwrap_or_else(|| AddressAnswer::new(AddressLeadsTo::Nothing)))
        });
        ready(self.only_account(&account, |_| ()).and(answer))
    }

    fn library_shortcuts(
        &self,
        caller: OwnedUniqueName,
        account: String,
    ) -> BoxFuture<'_, Result<LibraryShortcuts, DaemonError>> {
        let call = format!("LibraryShortcuts({account})");
        let answer = self.libraries(Some(&caller), call, |known| Ok(known.shortcuts.clone()));
        ready(self.only_account(&account, |_| ()).and(answer))
    }

    fn add_library(
        &self,
        caller: OwnedUniqueName,
        account: String,
        drive: String,
        starts_with: Option<StartFolder>,
    ) -> BoxFuture<'_, Result<AddLibraryAnswer, DaemonError>> {
        let folder = starts_with.as_ref().map_or("", |folder| &folder.id);
        let call = format!("AddLibrary({account}, {drive}, {folder})");
        let owner = self.only_account(&account, Clone::clone);
        let answer = self.libraries(Some(&caller), call, |known| {
            let owner = owner?;
            if let Some(answer) = &known.not_added {
                return Ok(answer.clone());
            }
            let id = FakeLibraries::NEW;
            let mut library = FakeLibrary::new(id, &owner, "Marketing", "Documents");
            library.details.starts_with = starts_with;
            known.list.push(library);
            Ok(AddLibraryAnswer {
                result: Some(AddResult::Added),
                library: Some(id.to_owned()),
                trouble: None,
            })
        });
        ready(answer)
    }

    fn stop_library(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("StopLibrary({library})");
        let known = self.library(&library, call, |_| ());
        if known.is_ok() {
            let mut state = self.state();
            let list = &mut state.libraries.list;
            list.retain(|known| known.summary.id != library);
        }
        ready(known)
    }

    fn cancel_library(&self, library: String) -> BoxFuture<'_, Result<bool, DaemonError>> {
        let call = format!("CancelLibrary({library})");
        let ends = self.library(&library, call, |known| !known.summary.setup_finished);
        if matches!(ends, Ok(true)) {
            let mut state = self.state();
            let list = &mut state.libraries.list;
            list.retain(|known| known.summary.id != library);
        }
        ready(ends)
    }

    fn try_writing_again(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("TryWritingAgain({library})");
        ready(self.library(&library, call, |known| {
            known.summary.read_only = false;
            known.details.writing = Writing::NotKnown;
            known.details.read_only_news = None;
        }))
    }

    fn dismiss_read_only(&self, library: String) -> BoxFuture<'_, Result<(), DaemonError>> {
        let call = format!("DismissReadOnly({library})");
        ready(self.library(&library, call, |known| {
            known.details.read_only_news = None;
        }))
    }
}

impl DaemonInterface {
    /// An object answering from a fresh [`FakeBackend`], taking this test program for our own:
    /// for tests that need a daemon on the bus and not its accounts.
    ///
    /// # Panics
    ///
    /// When the test program cannot be found.
    #[must_use]
    pub fn for_tests(version: &str) -> Self {
        Self::with_fake(version, Arc::new(FakeBackend::default()))
    }

    /// An object answering from `fake`, taking this test program for our own.
    ///
    /// # Panics
    ///
    /// When the test program cannot be found.
    #[must_use]
    pub fn with_fake(version: &str, fake: Arc<FakeBackend>) -> Self {
        #[expect(clippy::expect_used, reason = "test support: a failure fails the test")]
        let this_program = std::env::current_exe().expect("cannot find the test program");
        Self::new(
            About {
                version: version.to_owned(),
                redirect_uri: "http://localhost".to_owned(),
            },
            fake,
            CallerPolicy::trusting([this_program]),
        )
    }
}
