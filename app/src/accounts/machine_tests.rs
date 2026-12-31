use std::cell::Cell;

use asya_drive_ipc::types::{
    AccountKind, ActivityEntry, ActivityKind, AlwaysKept, ChangeFilesResult, ChangeResult,
    ClientFileProblem, ClientIdProblem, ClientSecretProblem, Conflict, ConflictResult,
    DiagnosticsFile, DiagnosticsPreview, Direction, FilesResult, FolderCheckResult, FolderProblem,
    FolderRefusal, FreedUpResult, IssueCount, IssueItem, KeptVersion, LeavingWait, LoginAnswer,
    NewVersionResult, Phase, RemoteOther, RemoteSubfolder, SelectionResult, SetupResult,
    ShowResult, Space, StayedFile, StayedReason, StopFile, StopReason, StopSide, StorageError,
    StorageLevel, Transfer, TreeProblem, Writing,
};
use proptest::prelude::*;

use super::*;
use crate::accounts::system::as_here;
use crate::accounts::{
    format::tests::{NOW, clock},
    issues,
    paged::PAGE,
    stops,
    tree::{self, TOP},
    view::{ClientFocus, GoogleView, Line, ListRow, Look, RowKind, ServicesView},
    words::{NOT_OFFERED, STILL_WORKING},
};

#[path = "machine/choosing_tests.rs"]
mod choosing;
#[path = "machine/conflicts_tests.rs"]
mod conflicts;
#[path = "machine/documents_tests.rs"]
mod documents;
#[path = "machine/libraries_tests.rs"]
mod libraries;
#[path = "machine/on_demand_tests.rs"]
mod on_demand;
#[path = "machine/version_tests.rs"]
mod version;

const ADDRESS: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize?client_id=1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f&state=secret";
const CLIENT: &str = "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f";
const REDIRECT: &str = "http://localhost";
const HOME: &str = "/home/alex";
const FOLDER: &str = "/home/alex/OneDrive";
/// The folder of every library.
const LIBRARY_FOLDER: &str = "/home/alex/Contoso/Marketing - Documents";
/// The token of a check.
const TOKEN: &str = "c4ec4ec4ec4ec4ec4ec4ec4ec4ec4ec4";

/// The id of account, sign-in or sign-out number `n`.
fn id(n: u32) -> String {
    format!("{n:032x}")
}

fn summary(n: u32, state: AccountState) -> AccountSummary {
    AccountSummary {
        id: id(n),
        name: format!("Account {n}"),
        provider: "onedrive".to_owned(),
        kind: AccountKind::Personal,
        email: format!("user{n}@example.com"),
        state,
        setup_finished: false,
    }
}

/// A folder that can be taken, for a drive that fits.
fn usable(result: FolderCheckResult) -> FolderCheck {
    FolderCheck {
        path: Some(FOLDER.to_owned()),
        free_bytes: Some(200 << 30),
        disk_bytes: Some(500 << 30),
        needed_bytes: Some(12 << 30),
        space: Some(Space::Fits),
        check_token: Some(TOKEN.to_owned()),
        ..FolderCheck::new(result)
    }
}

fn answer(result: SetupResult) -> SetupAnswer {
    SetupAnswer {
        result,
        check: None,
        details: None,
    }
}

/// A daemon as the machine sees it: answers the reads by itself from what it holds, and leaves
/// the other calls to the test.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is one thing the daemon was told to say"
)]
struct Daemon {
    machine: Machine,
    accounts: Vec<AccountSummary>,
    /// The `SharePoint` libraries; `None` for a daemon that doesn't know any.
    libraries: Option<Vec<LibrarySummary>>,
    /// What only the page of a library needs.
    library: LibraryDetails,
    /// `LibraryDetails` fails.
    library_unread: bool,
    /// What `FolderTreeSummary` says.
    counted: FolderTreeSummary,
    /// Of a library: it waits for its account.
    waits_for_account: bool,
    reason: Option<StatusReason>,
    problem: AccountProblem,
    builtin: bool,
    storage: AccountStorage,
    /// What `AccountStatus` says besides the state, the reason and the address.
    facts: AccountStatus,
    /// The path of every account's folder.
    path: Option<String>,
    /// What every look at a folder finds; `None` to leave them to the test.
    check: Option<FolderCheck>,
    /// The drive was listed whole.
    listed: bool,
    progress: SyncProgress,
    activity: Vec<ActivityEntry>,
    /// The user has agreed to both ways.
    two_way: bool,
    /// The folders of the drive, each after the one it is in; `None` to leave the calls about them, and
    /// about what a choice of them does, to the test.
    folders: Option<Vec<(String, RemoteSubfolder)>>,
    /// What cannot be chosen.
    others: Vec<(String, RemoteOther)>,
    /// What is left out.
    excluded: Vec<String>,
    /// The number of the tree.
    revision: u64,
    /// What `FolderTreeStatus` says of the reading.
    tree_problem: Option<TreeProblem>,
    /// When the service can be asked again.
    retry_at: Option<i64>,
    /// What a choice does; `None` to leave it to the test.
    preview: Option<SelectionPreview>,
    issues: Vec<IssueCount>,
    /// Whether nothing has synced the account since the daemon started.
    issues_unknown: bool,
    /// The files of every group.
    items: Vec<IssueItem>,
    /// The files that changed in two places, the newest first.
    conflicts: Vec<Conflict>,
    /// How many more there are whose files are not found.
    not_found: u64,
    /// What keeps the choices about them from being done.
    waits_for: Option<LeavingWait>,
    stops: Vec<SafetyStop>,
    /// How many files every stop has.
    stop_files: u32,
    /// What `Settings` says.
    preferences: Settings,
    /// What `Settings` fails with.
    settings_error: Option<CallError>,
    /// What accounts can be added of.
    providers: Vec<(String, String)>,
    /// What it says of its own package and release, or why it does not.
    build: Result<(InstallKind, Option<i64>), CallError>,
    /// The page a notification asked for, until it is taken.
    page: Cell<RequestedPage>,
    /// What the pages of the long lists fail with.
    list_error: Option<CallError>,
    /// What `ListAccounts` fails with.
    accounts_error: Option<CallError>,
    /// What `AccountStatus` fails with.
    status_error: Option<CallError>,
    /// What `AccountStorage` fails with.
    storage_error: Option<CallError>,
    /// How the files of every account are kept; `None` for a service without files on demand.
    here: Option<FilesHere>,
    /// What `FilesHere` answers in place of that.
    here_answer: Option<Result<Reply, CallError>>,
    /// `FilesHere` is left to the test.
    here_waits: bool,
    /// What is always kept.
    kept: Vec<AlwaysKept>,
    /// What could not be opened.
    not_opened: FilesNotOpened,
    /// The calls it was asked and did not answer by itself.
    asked: Vec<(u64, Call)>,
    /// Every other effect.
    effects: Vec<Effect>,
    /// Everything it was ever asked.
    calls: Vec<Call>,
}

impl Daemon {
    fn new(accounts: Vec<AccountSummary>) -> Self {
        Self {
            machine: Machine::new(None).with_home(Some(HOME.to_owned())),
            accounts,
            reason: None,
            problem: AccountProblem::default(),
            builtin: true,
            storage: AccountStorage {
                used: Some(1 << 30),
                total: Some(5 << 30),
                level: StorageLevel::Normal,
                updated_at: Some(NOW - 60),
                checking: false,
                last_error: None,
                used_in_drive: None,
                used_in_trash: None,
            },
            libraries: None,
            library: LibraryDetails {
                address: Some(
                    "https://contoso.sharepoint.com/sites/marketing/Documents".to_owned(),
                ),
                organisation: Some("Contoso".to_owned()),
                writing: Writing::Possible,
                read_only_news: None,
                starts_with: None,
            },
            library_unread: false,
            counted: FolderTreeSummary::default(),
            waits_for_account: false,
            facts: AccountStatus {
                files_to_fix: Some(0),
                ..AccountStatus::new(AccountState::Unknown, String::new())
            },
            path: None,
            check: Some(usable(FolderCheckResult::New)),
            listed: true,
            progress: SyncProgress::default(),
            activity: Vec::new(),
            two_way: false,
            folders: Some(Vec::new()),
            others: Vec::new(),
            excluded: Vec::new(),
            revision: 1,
            tree_problem: None,
            retry_at: None,
            preview: Some(SelectionPreview::default()),
            issues: Vec::new(),
            issues_unknown: false,
            items: Vec::new(),
            conflicts: Vec::new(),
            not_found: 0,
            waits_for: None,
            stops: Vec::new(),
            stop_files: 0,
            preferences: Settings {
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
            settings_error: None,
            providers: vec![("onedrive".to_owned(), "OneDrive".to_owned())],
            // 3 December.
            build: Ok((InstallKind::Flatpak, Some(NOW - 19 * 86_400))),
            page: Cell::default(),
            list_error: None,
            accounts_error: None,
            status_error: None,
            storage_error: None,
            here: None,
            here_answer: None,
            here_waits: false,
            kept: Vec::new(),
            not_opened: FilesNotOpened::default(),
            asked: Vec::new(),
            effects: Vec::new(),
            calls: Vec::new(),
        }
    }

    /// Connected, with an account that has a folder and is in `state`.
    fn syncing(state: AccountState) -> Self {
        let mut daemon = Self::new(vec![AccountSummary {
            setup_finished: true,
            ..summary(1, state)
        }]);
        daemon.path = Some(FOLDER.to_owned());
        daemon.connect();
        daemon
    }

    /// Connected, on the Folder step of account 1.
    fn choosing() -> Self {
        let mut daemon = Self::with(1);
        daemon.act(Action::ContinueSetup);
        daemon
    }

    /// Account 1 is in `state` from now on.
    fn becomes(&mut self, state: AccountState) {
        self.accounts[0].state = state;
        self.input(Input::AccountChanged(id(1)));
    }

    /// `time` passes: what waits no longer than that is over.
    fn pass(&mut self, time: Duration) {
        let (over, rest): (Vec<Effect>, Vec<Effect>) = mem::take(&mut self.effects)
            .into_iter()
            .partition(|effect| matches!(effect, Effect::Wait(_, wait) if *wait <= time));
        self.effects = rest;
        for effect in over {
            if let Effect::Wait(timer, _) = effect {
                self.input(Input::Elapsed(timer));
            }
        }
    }

    /// How often `wanted` was asked.
    fn count(&self, wanted: &Call) -> usize {
        self.calls.iter().filter(|call| *call == wanted).count()
    }

    /// The paths that were checked, in order.
    fn checked(&self) -> Vec<&str> {
        self.calls
            .iter()
            .filter_map(|call| match call {
                Call::CheckFolder(_, path) => Some(path.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Connected, with `count` accounts whose setup is not finished.
    fn with(count: u32) -> Self {
        let accounts = (1..=count)
            .map(|n| summary(n, AccountState::SetupNotFinished))
            .collect();
        let mut daemon = Self::new(accounts);
        daemon.connect();
        daemon
    }

    fn connect(&mut self) {
        self.input(Input::Connected(crate::VERSION.to_owned()));
    }

    fn input(&mut self, input: Input) {
        let effects = self.machine.handle(input);
        self.take(effects);
    }

    fn act(&mut self, action: Action) {
        self.input(Input::Act(action));
    }

    fn take(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            let Effect::Call(request, call) = effect else {
                self.effects.push(effect);
                continue;
            };
            self.calls.push(call.clone());
            match self.reply(&call) {
                Some(reply) => self.input(Input::Answered(request, reply)),
                None => self.asked.push((request, call)),
            }
        }
    }

    #[allow(clippy::too_many_lines, reason = "one answer for each call")]
    fn reply(&self, call: &Call) -> Option<Result<Reply, CallError>> {
        let failure = match call {
            Call::Accounts => self.accounts_error.clone(),
            Call::Status(_) => self.status_error.clone(),
            Call::Storage(_) => self.storage_error.clone(),
            Call::Settings => self.settings_error.clone(),
            Call::IssueItems(..)
            | Call::Entries(..)
            | Call::Conflicts(..)
            | Call::StopFiles(..)
            | Call::Stops(_) => self.list_error.clone(),
            _ => None,
        };
        if let Some(error) = failure {
            return Some(Err(error));
        }
        let known = |id: &String| self.accounts.iter().find(|account| account.id == *id);
        let library = |id: &String| {
            self.libraries
                .iter()
                .flatten()
                .find(|library| library.id == *id)
        };
        let gone = || {
            Err(CallError::Refused(DaemonError::UnknownAccount(
                String::new(),
            )))
        };
        Some(match call {
            Call::Accounts => Ok(Reply::Accounts(self.accounts.clone())),
            Call::RedirectUri => Ok(Reply::RedirectUri(REDIRECT.to_owned())),
            Call::Libraries => self
                .libraries
                .clone()
                .map(Reply::Libraries)
                .ok_or(CallError::Unsupported),
            Call::LibraryDetails(_) if self.library_unread => Err(CallError::Refused(
                DaemonError::Failed("made up".to_owned()),
            )),
            Call::LibraryDetails(_) => Ok(Reply::LibraryDetails(Box::new(self.library.clone()))),
            Call::Status(id) if library(id).is_some() => Ok(Reply::Status(AccountStatus {
                state: library(id)?.state,
                waits_for_account: self.waits_for_account.then_some(true),
                ..self.facts.clone()
            })),
            Call::Details(id) if library(id).is_some() => Ok(Reply::Details(AccountDetails {
                client_id: String::new(),
                builtin_client_id: true,
                path: library(id)?
                    .setup_finished
                    .then(|| LIBRARY_FOLDER.to_owned()),
            })),
            Call::Status(id) => known(id).map_or_else(gone, |account| {
                Ok(Reply::Status(AccountStatus {
                    state: account.state,
                    reason: self.reason,
                    email: account.email.clone(),
                    ..self.facts.clone()
                }))
            }),
            Call::Problem(id) => {
                known(id).map_or_else(gone, |_| Ok(Reply::Problem(self.problem.clone())))
            }
            Call::Storage(id) => {
                known(id).map_or_else(gone, |_| Ok(Reply::Storage(self.storage.clone())))
            }
            Call::Details(id) => known(id).map_or_else(gone, |_| {
                Ok(Reply::Details(AccountDetails {
                    client_id: if known(id).is_some_and(|known| known.provider == "google") {
                        GOOGLE_ID.to_owned()
                    } else {
                        CLIENT.to_owned()
                    },
                    builtin_client_id: self.builtin,
                    path: self.path.clone(),
                }))
            }),
            Call::Report(_) | Call::DropClient(_) => Ok(Reply::Done),
            Call::Settings => Ok(Reply::Settings(self.preferences.clone())),
            Call::TakePage => Ok(Reply::Page(self.page.take())),
            Call::Providers => Ok(Reply::Providers(self.providers.clone())),
            Call::Installed => self
                .build
                .clone()
                .map(|(kind, released_at)| Reply::Installed(kind, released_at)),
            Call::ProposedFolder(_) => Ok(Reply::Path(FOLDER.to_owned())),
            Call::CheckFolder(..) => Ok(Reply::Check(Box::new(self.check.clone()?))),
            Call::Tree(_) => Ok(Reply::Tree(FolderTreeStatus {
                complete: self.listed,
                up_to_date: self.tree_problem.is_none(),
                problem: self.tree_problem,
                retry_at: self.retry_at,
                revision: self.revision,
                ..FolderTreeStatus::default()
            })),
            Call::Level(_, ask) => {
                let folders = self.folders.as_ref()?;
                Ok(level(ask, folders, &self.others))
            }
            Call::Selection(_) => {
                self.folders.as_ref()?;
                Ok(Reply::Selection(self.excluded.clone()))
            }
            Call::Summary(_) => Ok(Reply::Summary(self.counted.clone())),
            Call::Weigh(..) => Ok(Reply::Preview(Box::new(self.preview.clone()?))),
            Call::Folder(_) => Ok(Reply::Folder(SyncRootStatus {
                two_way: self.two_way,
                ..SyncRootStatus::default()
            })),
            Call::Progress(_) => Ok(Reply::Progress(self.progress.clone())),
            Call::Activity(_) => Ok(Reply::Activity(ActivityPage {
                entries: self.activity.clone(),
                more: false,
            })),
            Call::Entries(_, cursor) => {
                let (entries, more) = page(&self.activity, |entry| match cursor {
                    Cursor::Before(before) => entry.id < *before,
                    _ => true,
                });
                Ok(Reply::Activity(ActivityPage { entries, more }))
            }
            Call::Conflicts(_, cursor) => {
                let (conflicts, more) = page(&self.conflicts, |conflict| match cursor {
                    Cursor::Before(before) => conflict.id < *before,
                    _ => true,
                });
                Ok(Reply::Conflicts(ConflictPage {
                    next: conflicts.last().filter(|_| more).map(|last| last.id),
                    not_found: if more { 0 } else { self.not_found },
                    waits_for: self.waits_for,
                    conflicts,
                }))
            }
            Call::Issues(_) => Ok(Reply::Issues(SyncIssues {
                known: !self.issues_unknown,
                groups: self.issues.clone(),
            })),
            Call::IssueItems(_, _, _, cursor) => {
                let (items, more) = page(&self.items, |item| match cursor {
                    Cursor::After(after) => item.id > *after,
                    _ => true,
                });
                Ok(Reply::IssueItems(IssuePage { items, more }))
            }
            Call::FilesHere(_) if self.here_waits => return None,
            Call::FilesHere(_) if self.here_answer.is_some() => return self.here_answer.clone(),
            Call::FilesHere(_) => self
                .here
                .clone()
                .map(|here| Reply::FilesHere(Box::new(here)))
                .ok_or(CallError::Unsupported),
            Call::NotOpened(_) => Ok(Reply::NotOpened(Box::new(self.not_opened.clone()))),
            Call::Kept(_, after, limit) => {
                let mut kept: Vec<AlwaysKept> = self
                    .kept
                    .iter()
                    .filter(|kept| after.as_ref().is_none_or(|after| kept.path > *after))
                    .cloned()
                    .collect();
                let limit = usize::try_from(*limit).unwrap();
                let more = kept.len() > limit;
                kept.truncate(limit);
                Ok(Reply::Kept(AlwaysKeptPage { kept, more }))
            }
            Call::Stops(_) => Ok(Reply::Stops(self.stops.clone())),
            Call::StopPreview(..) => Ok(Reply::StopFiles(StopFilePage {
                files: (0..self.stop_files.min(Call::PREVIEW))
                    .map(stop_file)
                    .collect(),
                more: self.stop_files > Call::PREVIEW,
            })),
            Call::StopFiles(_, _, _, cursor) => {
                let from = match cursor {
                    Cursor::Offset(rows) => *rows,
                    _ => 0,
                };
                let to = self.stop_files.min(from.saturating_add(PAGE));
                Ok(Reply::StopFiles(StopFilePage {
                    files: (from..to).map(stop_file).collect(),
                    more: to < self.stop_files,
                }))
            }
            _ => return None,
        })
    }

    /// The last call left to the test.
    fn last(&self) -> &Call {
        &self.asked.last().expect("a call was made").1
    }

    /// Yes to what the dialog about a folder asks.
    fn confirm(&mut self) {
        let question = self.dialog().question;
        self.input(Input::AnswerFolder(question));
    }

    /// Answers the first call left to the test.
    fn answer_first(&mut self, result: Result<Reply, CallError>) {
        let (request, _) = self.asked.remove(0);
        self.input(Input::Answered(request, result));
    }

    /// Answers the last call left to the test.
    fn answer(&mut self, result: Result<Reply, CallError>) {
        let (request, _) = self.asked.pop().expect("a call was made");
        self.input(Input::Answered(request, result));
    }

    fn refuse(&mut self, error: DaemonError) {
        self.answer(Err(CallError::Refused(error)));
    }

    fn step(&mut self, step: SignInStep) {
        self.input(Input::SignIn(id(100), step));
    }

    fn out(&mut self, step: SignOutStep) {
        self.input(Input::SignOut(id(200), step));
    }

    fn finished(&mut self, result: SignOutResult) {
        self.out(SignOutStep::Finished {
            result,
            reason: None,
            details: None,
        });
    }

    fn view(&self) -> View {
        self.machine.view(&clock())
    }

    fn screen(&self) -> Screen {
        self.view().screen
    }

    fn dialog(&self) -> DialogView {
        self.view().dialog
    }

    /// Opens this tab of Settings.
    fn settings(&mut self, tab: usize) {
        self.act(Action::OpenSettings);
        self.input(Input::Tab(tab));
    }

    /// Opens the flow and starts a sign-in whose id is 100.
    fn begin(&mut self) {
        self.act(Action::AddAccount);
        self.act(Action::StartSignIn);
        self.answer(Ok(Reply::Started(id(100))));
    }

    /// Opens the browser for it.
    fn browse(&mut self) {
        self.begin();
        self.step(SignInStep::BrowserOpened {
            host: "login.microsoftonline.com".to_owned(),
        });
    }

    /// Opens the sign-out dialog of account `n` and starts sign-out 200.
    fn begin_sign_out(&mut self, n: u32) {
        self.settings(tabs::ACCOUNTS);
        self.input(Input::AskSignOut(id(n)));
        self.act(Action::SignOut);
        self.answer(Ok(Reply::Started(id(200))));
    }
}

/// What is in the folder of `ask`.
fn level(
    ask: &Ask,
    folders: &[(String, RemoteSubfolder)],
    others: &[(String, RemoteOther)],
) -> Reply {
    let limit = usize::try_from(tree::PAGE).unwrap();
    let after = |name: &String, id: &String| {
        ask.after
            .as_ref()
            .is_none_or(|after| (name, id) > (&after.0, &after.1))
    };
    if ask.others {
        let mut others: Vec<RemoteOther> = others
            .iter()
            .filter(|(parent, other)| *parent == ask.folder && after(&other.name, &other.id))
            .map(|(_, other)| other.clone())
            .collect();
        others.sort_by(|one, other| (&one.name, &one.id).cmp(&(&other.name, &other.id)));
        let more = others.len() > limit;
        others.truncate(limit);
        return Reply::Others(RemoteOtherPage { others, more });
    }
    let mut subfolders: Vec<RemoteSubfolder> = folders
        .iter()
        .filter(|(parent, folder)| *parent == ask.folder && after(&folder.name, &folder.id))
        .map(|(_, folder)| folder.clone())
        .collect();
    subfolders.sort_by(|one, other| (&one.name, &one.id).cmp(&(&other.name, &other.id)));
    let more = subfolders.len() > limit;
    subfolders.truncate(limit);
    Reply::Folders(Box::new(RemoteFolderPage {
        id: ask.folder.clone(),
        files: 3,
        file_bytes: 12 << 20,
        subfolders,
        more,
        ..RemoteFolderPage::default()
    }))
}

/// The first page of the rows that are `wanted`, and whether more follow.
fn page<T: Clone>(rows: &[T], wanted: impl Fn(&T) -> bool) -> (Vec<T>, bool) {
    let mut rows: Vec<T> = rows.iter().filter(|row| wanted(row)).cloned().collect();
    let size = usize::try_from(PAGE).unwrap();
    let more = rows.len() > size;
    rows.truncate(size);
    (rows, more)
}

fn stop_file(n: u32) -> StopFile {
    StopFile {
        name: format!("{n:05}.jpg"),
        folder: "Photos".to_owned(),
        size: Some(1024),
        online_only: None,
    }
}

fn failed(code: &str) -> SignInStep {
    SignInStep::Failed(SignInError {
        code: code.to_owned(),
        ..SignInError::default()
    })
}

// ---- Loading -------------------------------------------------------------------------------

#[test]
fn nothing_shows_before_the_daemon_said_what_there_is() {
    let machine = Machine::new(Some(id(1)));
    assert_eq!(machine.view(&clock()).screen, Screen::Loading);
    let mut machine = Machine::new(None);
    let effects = machine.handle(Input::Connected(crate::VERSION.to_owned()));
    assert_eq!(
        effects,
        [
            Effect::Call(0, Call::Accounts),
            Effect::Call(1, Call::Libraries),
            Effect::Call(2, Call::RedirectUri),
            Effect::Call(3, Call::Settings),
            Effect::Call(4, Call::TakePage),
            Effect::Call(5, Call::Providers),
            Effect::Call(6, Call::Installed)
        ]
    );
    assert_eq!(machine.view(&clock()).screen, Screen::Loading);
}

#[test]
fn no_accounts_is_the_first_run() {
    let daemon = Daemon::with(0);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Welcome);
    assert!(!view.sidebar);
}

/// Answers the other reads of a new connection: an older daemon, which knows none.
fn say_what_it_opens_with(machine: &mut Machine) {
    for request in [1, 3, 4, 5, 6] {
        machine.handle(Input::Answered(request, Err(CallError::Unsupported)));
    }
}

#[test]
fn a_list_that_cannot_be_loaded_never_shows_welcome() {
    let mut machine = Machine::new(None);
    machine.handle(Input::Connected(crate::VERSION.to_owned()));
    machine.handle(Input::Answered(
        0,
        Err(CallError::Refused(DaemonError::Failed(
            "accounts.toml is a folder\u{202E}".to_owned(),
        ))),
    ));
    let view = machine.view(&clock());
    assert_eq!(view.screen, Screen::Unavailable);
    assert_eq!(
        view.unavailable.detail,
        "Details: \u{2068}accounts.toml is a folder\\u{202E}\u{2069}"
    );
    // Nothing else can be reached from there.
    for action in [Action::AddAccount, Action::OpenSettings] {
        assert_eq!(machine.handle(Input::Act(action)), []);
        assert_eq!(machine.view(&clock()).screen, Screen::Unavailable);
    }
    let copied = machine.handle(Input::Act(Action::CopyDetails));
    assert!(matches!(&copied[..], [Effect::Copy(text)]
        if text.starts_with("Asya Drive error: accounts_unavailable\naccounts.toml")));

    // Try again asks once, and says it is busy; a second failure ends that.
    let again = machine.handle(Input::Act(Action::LoadAccounts));
    assert!(matches!(&again[..], [Effect::Call(7, Call::Accounts)]));
    assert!(machine.view(&clock()).unavailable.retrying);
    assert_eq!(machine.handle(Input::Act(Action::LoadAccounts)), []);
    machine.handle(Input::Answered(
        7,
        Err(CallError::Refused(DaemonError::Failed(String::new()))),
    ));
    assert!(!machine.view(&clock()).unavailable.retrying);
    machine.handle(Input::Act(Action::LoadAccounts));
    machine.handle(Input::Answered(8, Ok(Reply::Accounts(Vec::new()))));
    assert_eq!(
        machine.view(&clock()).screen,
        Screen::Loading,
        "which page was asked for, and light or dark, come first"
    );
    say_what_it_opens_with(&mut machine);
    assert_eq!(machine.view(&clock()).screen, Screen::Welcome);
}

#[test]
fn a_list_this_version_cannot_read_is_unavailable_too() {
    let mut machine = Machine::new(None);
    machine.handle(Input::Connected(crate::VERSION.to_owned()));
    machine.handle(Input::Answered(0, Err(CallError::Unsupported)));
    assert_eq!(machine.view(&clock()).screen, Screen::Unavailable);
}

#[test]
fn the_page_waits_for_the_header_of_its_account() {
    let mut machine = Machine::new(None);
    machine.handle(Input::Connected(crate::VERSION.to_owned()));
    say_what_it_opens_with(&mut machine);
    let list = vec![summary(1, AccountState::SignedOut)];
    let effects = machine.handle(Input::Answered(0, Ok(Reply::Accounts(list))));
    let request = |wanted: &Call, effects: &[Effect]| {
        effects.iter().find_map(|effect| match effect {
            Effect::Call(request, call) if call == wanted => Some(*request),
            _ => None,
        })
    };
    let details = request(&Call::Details(id(1)), &effects).unwrap();
    let status = request(&Call::Status(id(1)), &effects).unwrap();
    assert_eq!(machine.view(&clock()).screen, Screen::Loading);
    machine.handle(Input::Answered(details, Err(CallError::Unsupported)));
    let effects = machine.handle(Input::Answered(
        status,
        Ok(Reply::Status(AccountStatus {
            reason: Some(StatusReason::Ended),
            ..AccountStatus::new(AccountState::SignedOut, "user1@example.com".to_owned())
        })),
    ));
    assert_eq!(
        machine.view(&clock()).screen,
        Screen::Loading,
        "Show details would appear a moment after the header"
    );
    let problem = request(&Call::Problem(id(1)), &effects).unwrap();
    machine.handle(Input::Answered(problem, Err(CallError::Unsupported)));
    let view = machine.view(&clock());
    assert_eq!(view.screen, Screen::Account);
    assert_eq!(view.account.title, "You're signed out");
    assert_eq!(view.account.details, "", "an older daemon has none");
}

#[test]
fn the_remembered_account_shows_and_a_missing_one_does_not() {
    let mut daemon = Daemon::with(3);
    assert_eq!(daemon.view().current, Some(0));
    assert_eq!(daemon.effects, [Effect::Remember(Some(id(1)))]);
    daemon.machine = Machine::new(Some(id(2)));
    daemon.effects.clear();
    daemon.connect();
    assert_eq!(daemon.view().current, Some(1));
    assert_eq!(daemon.effects, []);
    daemon.machine = Machine::new(Some(id(9)));
    daemon.connect();
    assert_eq!(daemon.view().current, Some(0));
}

#[test]
fn ids_and_doubles_that_no_daemon_sends_are_dropped() {
    let mut bad = summary(1, AccountState::SetupNotFinished);
    bad.id = "../../etc".to_owned();
    let mut daemon = Daemon::new(vec![
        bad,
        summary(2, AccountState::SetupNotFinished),
        summary(2, AccountState::SignedOut),
    ]);
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.rows[0].name, "Account 2");
}

// ---- Live updates --------------------------------------------------------------------------

#[test]
fn a_changed_account_is_read_again_and_an_answer_is_never_an_old_one() {
    let mut machine = Machine::new(None);
    machine.handle(Input::Connected(crate::VERSION.to_owned()));
    // Two changes while the first read runs make one more read, sent after it.
    assert_eq!(machine.handle(Input::AccountsChanged), []);
    assert_eq!(machine.handle(Input::AccountsChanged), []);
    let effects = machine.handle(Input::Answered(0, Ok(Reply::Accounts(Vec::new()))));
    let calls = effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Call(_, Call::Accounts)))
        .count();
    assert_eq!(calls, 1);
}

#[test]
fn a_state_change_reaches_the_sidebar_and_the_header() {
    let mut daemon = Daemon::with(2);
    daemon.accounts[1].state = AccountState::SignedOut;
    daemon.reason = Some(StatusReason::Ended);
    daemon.input(Input::AccountChanged(id(2)));
    let view = daemon.view();
    assert_eq!(view.rows[1].state, "Needs attention");
    assert_eq!(
        view.account.title, "Finish setting up",
        "another account shows"
    );
    daemon.problem.details = Some("Asya Drive error: ended".to_owned());
    daemon.input(Input::Show(id(2)));
    let view = daemon.view();
    assert_eq!(view.account.title, "You're signed out");
    assert_eq!(view.account.details, "Asya Drive error: ended");
    // Signed in again elsewhere: the old details leave with the old state.
    daemon.accounts[1].state = AccountState::SetupNotFinished;
    daemon.reason = None;
    daemon.input(Input::AccountChanged(id(2)));
    assert_eq!(daemon.view().account.title, "Finish setting up");
    assert_eq!(daemon.view().account.details, "");
}

#[test]
fn an_account_removed_elsewhere_gives_its_place_to_the_next() {
    let mut daemon = Daemon::with(3);
    daemon.input(Input::Show(id(2)));
    daemon.accounts.remove(1);
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.view().account.name, "Account 3");
    daemon.accounts.pop();
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.view().account.name, "Account 1");
    daemon.accounts.clear();
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.screen(), Screen::Welcome);
    assert_eq!(daemon.effects.last(), Some(&Effect::Remember(None)));
}

#[test]
fn about_opens_settings_at_its_last_tab() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::OpenAbout);
    assert_eq!(daemon.screen(), Screen::Settings);
    assert_eq!(daemon.view().tab, tabs::ABOUT);
    // Settings asked for while it is open stays where it is; About goes there from any tab.
    daemon.act(Action::OpenSettings);
    assert_eq!(daemon.view().tab, tabs::ABOUT);
    daemon.input(Input::Tab(tabs::GENERAL));
    daemon.act(Action::OpenAbout);
    assert_eq!(daemon.view().tab, tabs::ABOUT);
    daemon.act(Action::Back);
    daemon.act(Action::OpenSettings);
    assert_eq!(daemon.view().tab, tabs::GENERAL);

    let mut nobody = Daemon::with(0);
    nobody.act(Action::OpenAbout);
    assert_eq!(nobody.screen(), Screen::Welcome, "there is nothing to set");
}

#[test]
fn settings_without_accounts_leaves_for_welcome() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::OpenSettings);
    assert_eq!(daemon.screen(), Screen::Settings);
    daemon.accounts.clear();
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.screen(), Screen::Welcome);
}

#[test]
fn an_account_the_daemon_no_longer_knows_brings_the_list_again() {
    let mut daemon = Daemon::with(2);
    daemon.accounts.remove(0);
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view();
    assert_eq!(view.rows.len(), 1);
    assert_eq!(view.account.name, "Account 2");
}

/// A status the daemon could not give: the header says so, the page does not stay without one,
/// and **Try again** asks for it again.
#[test]
fn a_status_that_cannot_be_read_has_its_header() {
    let failed = CallError::Refused(DaemonError::Failed("made up".to_owned()));
    let mut daemon = Daemon::new(vec![summary(1, AccountState::SetupNotFinished)]);
    daemon.status_error = Some(failed);
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Account);
    assert!(view.account.ready);
    assert_eq!(
        view.account.title,
        "Asya Drive can't show this account's state"
    );
    let details = "Asya Drive error: account_unavailable\nmade up";
    assert_eq!(view.account.details, details);
    // The sidebar does not say a state either.
    assert_eq!(view.rows[0].state, "");
    assert!(!view.rows[0].accessible.contains("Setup not finished"));
    daemon.act(Action::CopyDetails);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::Copy(details.to_owned())),
        "what is copied is what is shown"
    );

    daemon.status_error = None;
    daemon.act(Action::CheckNow);
    assert_eq!(daemon.last(), &Call::CheckNow(id(1)));
    let view = daemon.view();
    assert_eq!(view.account.title, "Finish setting up");
    assert_eq!(view.account.details, "");
    assert_eq!(view.rows[0].state, "Setup not finished");
    assert!(view.rows[0].accessible.contains("Setup not finished"));

    // An old state is not kept as if it were the state now, and a daemon of another version is
    // named as the reason.
    daemon.status_error = Some(CallError::Unsupported);
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view();
    assert_eq!(
        view.account.title,
        "Asya Drive can't show this account's state"
    );
    assert!(view.account.detail.contains("another version"));
    assert_eq!(view.rows[0].state, "");
    assert!(
        view.account
            .details
            .starts_with("Asya Drive error: unsupported\n")
    );
    assert_eq!(view.account.primary, Button::default());

    // Read at last, with a problem of its own: the header changes once, to that.
    daemon.status_error = None;
    daemon.accounts[0].state = AccountState::SignedOut;
    daemon.reason = Some(StatusReason::Ended);
    daemon.problem.details = Some("Asya Drive error: ended".to_owned());
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view();
    assert_eq!(view.account.title, "You're signed out");
    assert_eq!(view.account.details, "Asya Drive error: ended");
}

/// A failure from before an account was first opened is not what its page opens with.
#[test]
fn an_account_opened_first_waits_for_its_own_answer() {
    let mut daemon = Daemon::with(2);
    daemon.status_error = Some(CallError::Refused(DaemonError::Failed("old".to_owned())));
    daemon.input(Input::AccountChanged(id(2)));
    assert_eq!(daemon.view().rows[1].state, "");

    let effects = daemon.machine.handle(Input::Show(id(2)));
    let request = |wanted: &Call| {
        effects.iter().find_map(|effect| match effect {
            Effect::Call(request, call) if call == wanted => Some(*request),
            _ => None,
        })
    };
    let status = request(&Call::Status(id(2))).unwrap();
    let details = request(&Call::Details(id(2))).unwrap();
    daemon.input(Input::Answered(
        details,
        Ok(Reply::Details(AccountDetails {
            client_id: CLIENT.to_owned(),
            builtin_client_id: true,
            path: None,
        })),
    ));
    assert!(!daemon.view().account.ready, "the old failure is no header");
    daemon.input(Input::Answered(
        status,
        Ok(Reply::Status(AccountStatus::new(
            AccountState::SetupNotFinished,
            "user2@example.com".to_owned(),
        ))),
    ));
    let view = daemon.view();
    assert!(view.account.ready);
    assert_eq!(view.account.title, "Finish setting up");
    assert_eq!(view.account.details, "");
}

/// While **Try again** asks for the status its button is busy, and the answer about the problem
/// of an earlier status does not take the words of this failure away.
#[test]
fn a_failed_status_keeps_its_words_until_the_next_one() {
    let mut daemon = Daemon::with(1);
    daemon.reason = Some(StatusReason::Ended);
    let request = |effects: &[Effect], wanted: &Call| {
        effects.iter().find_map(|effect| match effect {
            Effect::Call(request, call) if call == wanted => Some(*request),
            _ => None,
        })
    };
    let status = Call::Status(id(1));
    let signed_out = || {
        Ok(Reply::Status(AccountStatus {
            reason: Some(StatusReason::Ended),
            ..AccountStatus::new(AccountState::SignedOut, "user1@example.com".to_owned())
        }))
    };
    let effects = daemon.machine.handle(Input::AccountChanged(id(1)));
    let first = request(&effects, &status).unwrap();
    let effects = daemon.machine.handle(Input::Answered(first, signed_out()));
    let problem = request(&effects, &Call::Problem(id(1))).unwrap();
    let effects = daemon.machine.handle(Input::AccountChanged(id(1)));
    let second = request(&effects, &status).unwrap();
    let failed = CallError::Refused(DaemonError::Failed("made up".to_owned()));
    daemon.machine.handle(Input::Answered(second, Err(failed)));
    daemon.machine.handle(Input::Answered(
        problem,
        Ok(Reply::Problem(AccountProblem::default())),
    ));
    let account = daemon.view().account;
    assert_eq!(
        account.details,
        "Asya Drive error: account_unavailable\nmade up"
    );
    assert!(!account.primary.busy);

    let effects = daemon.machine.handle(Input::Act(Action::CheckNow));
    let check = request(&effects, &Call::CheckNow(id(1))).unwrap();
    let third = request(&effects, &status).unwrap();
    daemon
        .machine
        .handle(Input::Answered(check, Ok(Reply::Done)));
    let account = daemon.view().account;
    assert_eq!(account.title, "Asya Drive can't show this account's state");
    assert!(account.primary.busy, "it is asked for again");
    let effects = daemon.machine.handle(Input::Act(Action::CheckNow));
    assert_eq!(request(&effects, &status), None, "once at a time");
    daemon.machine.handle(Input::Answered(
        third,
        Ok(Reply::Status(AccountStatus::new(
            AccountState::SetupNotFinished,
            "user1@example.com".to_owned(),
        ))),
    ));
    assert_eq!(daemon.view().account.title, "Finish setting up");
}

/// The Storage card is never left out without a word.
#[test]
fn a_storage_that_cannot_be_read_says_so() {
    let mut daemon = Daemon::new(vec![summary(1, AccountState::SetupNotFinished)]);
    daemon.storage_error = Some(CallError::Refused(DaemonError::Failed(String::new())));
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.storage.figure, "Couldn't read your storage.");
    assert_eq!(view.rows[0].storage, view.storage, "Settings says it too");
    assert!(!daemon.machine.follows_time(), "no age to keep current");

    // From Settings, whose button names the account.
    daemon.storage_error = None;
    daemon.input(Input::CheckAccount(id(1)));
    assert_eq!(daemon.last(), &Call::CheckNow(id(1)));
    daemon.answer(Ok(Reply::Done));
    let view = daemon.view();
    assert_eq!(view.storage.figure, "1 GB of 5 GB used");
    assert_eq!(view.storage.freshness, "");
    assert_eq!(view.storage.retry, Button::default());

    // The figure read before stays, and says how old it is.
    daemon.storage_error = Some(CallError::Unsupported);
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view();
    assert_eq!(view.storage.figure, "1 GB of 5 GB used");
    assert_eq!(
        view.storage.freshness,
        "Last updated 1 minute ago. The background service is another version than this window."
    );
    assert!(daemon.machine.follows_time());
}

/// The card's **Try again** is busy until the figure is there, not only while the daemon checks.
#[test]
fn a_storage_asked_for_again_keeps_its_button_busy() {
    let mut daemon = Daemon::with(1);
    daemon.storage_error = Some(CallError::Refused(DaemonError::Failed(String::new())));
    daemon.input(Input::AccountChanged(id(1)));
    assert!(!daemon.view().storage.retry.busy);

    let effects = daemon.machine.handle(Input::CheckAccount(id(1)));
    let request = |wanted: &Call| {
        effects.iter().find_map(|effect| match effect {
            Effect::Call(request, call) if call == wanted => Some(*request),
            _ => None,
        })
    };
    let check = request(&Call::CheckNow(id(1))).unwrap();
    let storage = request(&Call::Storage(id(1))).unwrap();
    assert!(daemon.view().storage.retry.busy);
    daemon.input(Input::Answered(check, Ok(Reply::Done)));
    assert!(daemon.view().storage.retry.busy, "still being read");
    let read = daemon.storage.clone();
    daemon.input(Input::Answered(storage, Ok(Reply::Storage(read))));
    assert_eq!(daemon.view().storage.retry, Button::default());
    assert_eq!(daemon.view().storage.figure, "1 GB of 5 GB used");
}

/// An account the daemon does not know is asked about in the list; no answer at all is the
/// connection's to say. The figure stays as it was.
#[test]
fn a_storage_of_no_account_or_without_an_answer() {
    let lists = |daemon: &Daemon| {
        let accounts = |call: &&Call| **call == Call::Accounts;
        daemon.calls.iter().filter(accounts).count()
    };
    let unknown = CallError::Refused(DaemonError::UnknownAccount(String::new()));
    for (error, more) in [(unknown, 1), (CallError::Lost, 0)] {
        let mut daemon = Daemon::with(1);
        let (before, shown) = (lists(&daemon), daemon.view().storage);
        daemon.storage_error = Some(error.clone());
        daemon.input(Input::AccountChanged(id(1)));
        assert_eq!(lists(&daemon), before + more, "{error:?}");
        assert_eq!(daemon.view().storage, shown, "{error:?}");
    }
}

// ---- What is reported ----------------------------------------------------------------------

#[test]
fn the_daemon_is_told_what_shows_and_only_when_it_changes() {
    let mut daemon = Daemon::with(1);
    daemon.input(Input::Focused(true));
    daemon.input(Input::Focused(true));
    daemon.act(Action::OpenSettings);
    daemon.act(Action::Back);
    daemon.act(Action::AddAccount);
    let reports: Vec<_> = daemon
        .calls
        .iter()
        .filter_map(|call| match call {
            Call::Report(shown) => Some((shown.page, shown.account.is_some(), shown.focused)),
            _ => None,
        })
        .collect();
    assert_eq!(
        reports,
        [
            (ReportedPage::Account, true, false),
            (ReportedPage::Account, true, true),
            (ReportedPage::Settings, false, true),
            (ReportedPage::Account, true, true),
            (ReportedPage::AddAccount, false, true),
        ]
    );
    // A daemon that started again knows nothing: it is told.
    let before = daemon.calls.len();
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert!(
        daemon.calls[before..]
            .iter()
            .any(|call| matches!(call, Call::Report(_)))
    );
}

// ---- Adding an account ---------------------------------------------------------------------

#[test]
fn an_account_is_added_from_the_first_run() {
    let mut daemon = Daemon::with(0);
    daemon.act(Action::AddAccount);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::AddAccount);
    assert!(!view.sidebar, "nothing to list yet");
    assert_eq!(view.sign_in.stage, SignInStage::Ready);
    assert_eq!(view.sign_in.title, "Sign in to OneDrive");
    daemon.act(Action::StartSignIn);
    assert_eq!(daemon.last(), &Call::BeginSignIn(None));
    let view = daemon.view();
    assert_eq!(view.sign_in.stage, SignInStage::Starting);
    assert!(view.sign_in.primary.busy);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(SignInStep::CheckingStore);
    daemon.step(SignInStep::CreatingKeyring);
    assert_eq!(daemon.view().sign_in.title, "Set up your keyring");
    daemon.step(SignInStep::WaitingForKeyring);
    assert_eq!(daemon.view().sign_in.title, as_here("Unlock your keyring"));
    daemon.step(SignInStep::BrowserOpened {
        host: "login.example\u{202E}".to_owned(),
    });
    let view = daemon.view();
    assert_eq!(view.sign_in.title, "Continue in your browser");
    assert!(
        view.sign_in.body.contains("from login.microsoftonline.com"),
        "a host that is no host is not shown: {}",
        view.sign_in.body
    );
    daemon.accounts = vec![summary(1, AccountState::SetupNotFinished)];
    daemon.step(SignInStep::Succeeded { account: id(1) });
    // It goes on to the folder, which says as whom.
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Folder);
    assert_eq!(view.current, Some(0));
    assert_eq!(view.setup.step, "Step 2 of 3");
    assert_eq!(
        view.setup.who,
        "Signed in as \u{2068}user1@example.com\u{2069}"
    );
    assert_eq!(view.toast.text, "");
    assert!(daemon.effects.contains(&Effect::Alert), "nobody is looking");
}

#[test]
fn a_window_being_looked_at_asks_for_no_attention() {
    let mut daemon = Daemon::with(0);
    daemon.input(Input::Focused(true));
    daemon.browse();
    daemon.accounts = vec![summary(1, AccountState::SetupNotFinished)];
    daemon.step(SignInStep::Succeeded { account: id(1) });
    assert!(!daemon.effects.contains(&Effect::Alert));
}

#[test]
fn the_flow_goes_back_to_where_it_was_opened() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::OpenSettings);
    daemon.act(Action::AddAccount);
    assert!(daemon.view().sidebar);
    daemon.act(Action::CancelSetup);
    assert_eq!(daemon.screen(), Screen::Settings);
    daemon.act(Action::Back);
    daemon.act(Action::AddAccount);
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Account);
}

#[test]
fn esc_stops_the_attempt_first_and_the_flow_second() {
    let mut daemon = Daemon::with(1);
    daemon.browse();
    daemon.act(Action::Back);
    assert_eq!(daemon.last(), &Call::CancelSignIn(id(100)));
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Ready);
    // Once the daemon has ended it, nothing it says afterwards counts.
    daemon.step(failed(codes::ABORTED));
    daemon.step(SignInStep::Succeeded { account: id(1) });
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Ready);
    assert_eq!(daemon.view().toast.text, "");
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Account);
}

#[test]
fn a_sign_in_cancelled_before_it_has_an_id_is_cancelled_when_it_gets_one() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::AddAccount);
    daemon.act(Action::StartSignIn);
    let (first, _) = daemon.asked.pop().unwrap();
    daemon.act(Action::CancelAttempt);
    daemon.act(Action::StartSignIn);
    daemon.input(Input::Answered(first, Ok(Reply::Started(id(99)))));
    assert_eq!(daemon.last(), &Call::CancelSignIn(id(99)));
    daemon.asked.pop();
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Starting);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(SignInStep::BrowserFailed);
    let view = daemon.view();
    assert!(view.sign_in.address_first);
}

#[test]
fn steps_that_come_before_the_id_wait_for_it() {
    let mut daemon = Daemon::with(0);
    daemon.act(Action::AddAccount);
    daemon.act(Action::StartSignIn);
    daemon.input(Input::SignIn(id(5), failed(codes::OFFLINE)));
    daemon.step(SignInStep::CheckingStore);
    daemon.step(failed(codes::NO_KEYRING_OPEN));
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Starting);
    daemon.answer(Ok(Reply::Started(id(100))));
    assert_eq!(daemon.view().sign_in.title, "No keyring is open");
}

#[test]
fn trying_again_keeps_the_error_until_something_else_shows() {
    let mut daemon = Daemon::with(0);
    daemon.begin();
    daemon.step(failed(codes::KEYRING_STILL_LOCKED));
    let error = daemon.view().sign_in;
    assert_eq!(error.stage, SignInStage::Error);
    daemon.act(Action::StartSignIn);
    let busy = daemon.view().sign_in;
    assert!(busy.primary.busy);
    assert_eq!(busy.title, error.title);
    daemon.act(Action::CancelAttempt);
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Ready);
}

#[test]
fn every_refusal_to_start_has_its_row() {
    for (error, title) in [
        (
            DaemonError::TooManyAccounts("m".to_owned()),
            "Asya Drive can't add more accounts",
        ),
        (
            DaemonError::TooManySignIns("m".to_owned()),
            "Too many sign-ins at once",
        ),
        (
            DaemonError::Failed("m".to_owned()),
            "Sign-in couldn't start",
        ),
        (
            DaemonError::InvalidArgument("m".to_owned()),
            "Sign-in didn't work",
        ),
    ] {
        let mut daemon = Daemon::with(1);
        daemon.act(Action::AddAccount);
        daemon.act(Action::StartSignIn);
        daemon.refuse(error);
        let view = daemon.view().sign_in;
        assert_eq!(view.title, title);
        assert!(view.details.ends_with("\nm"), "{}", view.details);
    }
}

#[test]
fn a_program_the_daemon_does_not_trust_is_told_so() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::AddAccount);
    daemon.act(Action::StartSignIn);
    daemon.refuse(DaemonError::NotAllowed(String::new()));
    assert_eq!(daemon.dialog().kind, DialogKind::Refused);
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Ready);
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn a_client_id_is_used_only_when_it_is_one() {
    let mut daemon = Daemon::with(0);
    daemon.act(Action::AddAccount);
    daemon.input(Input::TypeClientId("1a2b".to_owned()));
    daemon.act(Action::StartSignIn);
    assert_eq!(daemon.asked, []);
    daemon.input(Input::TypeClientId(format!(" {}", CLIENT.to_uppercase())));
    daemon.act(Action::StartSignIn);
    assert_eq!(daemon.last(), &Call::BeginSignIn(Some(CLIENT.to_owned())));
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(failed(codes::ADMIN_CONSENT_REQUIRED));
    let view = daemon.view().sign_in;
    assert!(view.advanced && view.advanced_open);
    daemon.act(Action::CopyRequest);
    assert!(matches!(daemon.effects.last(), Some(Effect::Copy(text))
        if text.contains(&format!("(client ID {CLIENT})"))));
}

#[test]
fn an_account_already_added_can_be_shown() {
    let mut daemon = Daemon::with(2);
    daemon.begin();
    daemon.step(SignInStep::Failed(SignInError {
        code: codes::ALREADY_ADDED.to_owned(),
        account_id: Some(id(2)),
        ..SignInError::default()
    }));
    daemon.act(Action::ShowAccount);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Folder, "its setup goes on");
    assert_eq!(view.current, Some(1));

    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.begin();
    daemon.step(SignInStep::Failed(SignInError {
        code: codes::ALREADY_ADDED.to_owned(),
        account_id: Some(id(1)),
        ..SignInError::default()
    }));
    daemon.act(Action::ShowAccount);
    assert_eq!(daemon.screen(), Screen::Account, "it has a folder");
}

#[test]
fn the_address_is_copied_and_opened_only_while_it_is_waited_for() {
    let mut daemon = Daemon::with(0);
    daemon.begin();
    daemon.act(Action::CopySignInAddress);
    assert_eq!(daemon.asked, [], "there is no address yet");
    daemon.step(SignInStep::BrowserFailed);
    let address = SignInAddress::new(ADDRESS).unwrap();
    daemon.act(Action::CopySignInAddress);
    daemon.act(Action::CopySignInAddress);
    assert_eq!(daemon.asked.len(), 1, "asked once");
    daemon.answer(Ok(Reply::Address(address.clone())));
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::CopyAddress(address.clone()))
    );
    assert_eq!(daemon.view().toast.text, "Address copied");
    assert!(
        !format!("{:?}", daemon.effects).contains("secret"),
        "the address must not reach a log"
    );
    daemon.act(Action::OpenSignInAddress);
    daemon.answer(Ok(Reply::Address(address.clone())));
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::OpenAddress(id(100), address.clone()))
    );
    daemon.input(Input::AddressOpened(id(99), true));
    assert!(daemon.view().sign_in.address_first, "of another sign-in");
    daemon.input(Input::AddressOpened(id(100), true));
    assert!(!daemon.view().sign_in.address_first);
    // The answer to a sign-in that was cancelled meanwhile is not copied.
    daemon.act(Action::CopySignInAddress);
    let (request, _) = daemon.asked.pop().unwrap();
    daemon.act(Action::CancelAttempt);
    daemon.effects.clear();
    daemon.input(Input::Answered(request, Ok(Reply::Address(address))));
    assert_eq!(daemon.effects, []);
}

#[test]
fn an_account_removed_before_it_showed_ends_the_flow() {
    let mut daemon = Daemon::with(0);
    daemon.browse();
    daemon.step(SignInStep::Succeeded { account: id(7) });
    assert_eq!(daemon.screen(), Screen::Welcome);
}

const SIGNED_IN: &str = "Signed in as \u{2068}user2@example.com\u{2069}";

/// The daemon added account 2 at the end of sign-in `n`.
fn succeeds(daemon: &mut Daemon, n: u32) {
    if daemon.accounts.len() < 2 {
        daemon
            .accounts
            .push(summary(2, AccountState::SetupNotFinished));
    }
    daemon.input(Input::SignIn(
        id(n),
        SignInStep::Succeeded { account: id(2) },
    ));
}

/// Account 2 is on screen and named.
fn assert_named(daemon: &Daemon) {
    let view = daemon.view();
    assert_eq!(view.toast.text, SIGNED_IN);
    assert_eq!(view.current, Some(1));
    assert_eq!(view.screen, Screen::Account);
}

/// Only one call went unanswered: the daemon and its sign-in live on.
#[test]
fn a_sign_in_that_outlives_a_lost_call_is_cancelled_and_named_if_it_succeeds() {
    let mut daemon = Daemon::with(1);
    daemon.browse();
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(daemon.last(), &Call::CancelSignIn(id(100)));
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Ready);
    succeeds(&mut daemon, 100);
    assert_named(&daemon);

    // It succeeded while nobody was asked: said once the window can say it.
    let mut daemon = Daemon::with(1);
    daemon.browse();
    daemon.input(Input::Disconnected);
    succeeds(&mut daemon, 100);
    assert_eq!(daemon.view().toast.text, "", "no page to say it on");
    daemon.connect();
    assert_named(&daemon);
    assert_eq!(daemon.asked, [], "it has ended");
}

/// The call that starts it went unanswered, so its id was never heard.
#[test]
fn a_sign_in_whose_id_was_never_heard_is_cancelled_and_named_if_it_succeeds() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::AddAccount);
    daemon.act(Action::StartSignIn);
    daemon.input(Input::Disconnected);
    daemon.asked.clear();
    daemon.connect();
    daemon.step(SignInStep::CheckingStore);
    daemon.step(SignInStep::BrowserFailed);
    let cancelled: Vec<_> = daemon.asked.iter().map(|(_, call)| call.clone()).collect();
    assert_eq!(cancelled, [Call::CancelSignIn(id(100))], "once");
    succeeds(&mut daemon, 100);
    assert_named(&daemon);
}

/// Every sentence waits for its turn, whatever happens meanwhile.
#[test]
fn what_is_to_be_said_stays_until_it_was_shown() {
    let mut daemon = Daemon::with(1);
    let say = |daemon: &mut Daemon, text: &str| daemon.machine.toast(text.to_owned());
    let shown = |daemon: &mut Daemon| {
        let serial = daemon.view().toast.serial;
        daemon.input(Input::ToastShown(serial));
    };
    assert_eq!(daemon.view().toast, Toast::default());
    say(&mut daemon, "one");
    assert!(!daemon.view().toast.waiting);
    say(&mut daemon, "two");
    say(&mut daemon, "two");
    let first = daemon.view().toast;
    assert_eq!((first.text.as_str(), first.waiting), ("one", true));

    // The daemon leaves and comes back; the pages go with it, the sentences do not.
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(daemon.view().toast, first);

    // Said again while it is on screen, it starts afresh, and the end of its first time is not
    // the end of the second.
    say(&mut daemon, "one");
    let again = daemon.view().toast;
    assert_eq!(again.text, "one");
    assert_ne!(again.serial, first.serial);
    daemon.input(Input::ToastShown(first.serial));
    assert_eq!(daemon.view().toast, again);

    shown(&mut daemon);
    let second = daemon.view().toast;
    assert_eq!((second.text.as_str(), second.waiting), ("two", false));
    shown(&mut daemon);
    assert_eq!(daemon.view().toast, Toast::default(), "said once");
    daemon.machine.toast_serial = u32::MAX;
    say(&mut daemon, "three");
    assert_eq!(daemon.view().toast.serial, 1, "0 is none");
}

/// Two accounts added while nobody looked are both named.
#[test]
fn a_second_sign_in_does_not_hide_whom_the_first_one_was() {
    let mut daemon = Daemon::with(1);
    daemon.browse();
    daemon.act(Action::CancelAttempt);
    daemon.asked.clear();
    daemon.act(Action::StartSignIn);
    daemon.answer(Ok(Reply::Started(id(101))));
    daemon.act(Action::CancelAttempt);
    succeeds(&mut daemon, 100);
    daemon
        .accounts
        .push(summary(3, AccountState::SetupNotFinished));
    daemon.input(Input::SignIn(
        id(101),
        SignInStep::Succeeded { account: id(3) },
    ));
    let first = daemon.view().toast;
    assert_eq!(first.text, SIGNED_IN);
    daemon.input(Input::ToastShown(first.serial));
    assert!(daemon.view().toast.text.contains("user3@example.com"));
}

#[test]
fn leaving_while_the_new_account_is_on_its_way_still_names_it() {
    let leave: [fn(&mut Daemon); 3] = [
        |daemon| daemon.input(Input::Show(id(1))),
        |daemon| daemon.act(Action::OpenSettings),
        |daemon| daemon.act(Action::CancelSetup),
    ];
    for leave in leave {
        let mut daemon = Daemon::with(1);
        daemon.browse();
        daemon
            .accounts
            .push(summary(2, AccountState::SetupNotFinished));
        // The list is asked for and not answered yet.
        let effects = daemon.machine.handle(Input::SignIn(
            id(100),
            SignInStep::Succeeded { account: id(2) },
        ));
        leave(&mut daemon);
        assert_eq!(daemon.view().toast.text, "");
        daemon.take(effects);
        assert_named(&daemon);
    }
}

#[test]
fn a_sign_in_that_succeeds_as_it_is_cancelled_is_named() {
    let mut daemon = Daemon::with(1);
    daemon.browse();
    daemon.act(Action::CancelAttempt);
    assert_eq!(daemon.last(), &Call::CancelSignIn(id(100)));
    // Its end is on the way as the daemon answers that it knows none.
    daemon.refuse(DaemonError::UnknownSignIn(String::new()));
    succeeds(&mut daemon, 100);
    assert_named(&daemon);

    // Before the window heard its id, and in the dialog of an account.
    let mut daemon = Daemon::with(1);
    daemon.act(Action::AddAccount);
    daemon.act(Action::StartSignIn);
    daemon
        .accounts
        .push(summary(2, AccountState::SetupNotFinished));
    daemon.step(SignInStep::Succeeded { account: id(2) });
    daemon.act(Action::CancelAttempt);
    assert_named(&daemon);

    let mut daemon = signed_out(StatusReason::Ended, true);
    daemon.act(Action::SignIn);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.act(Action::CloseDialog);
    succeeds(&mut daemon, 100);
    assert_named(&daemon);
}

#[test]
fn another_sign_in_under_way_keeps_its_page_when_the_one_before_succeeds() {
    let mut daemon = Daemon::with(1);
    daemon.browse();
    daemon.act(Action::CancelAttempt);
    daemon.asked.clear();
    daemon.act(Action::StartSignIn);
    daemon.answer(Ok(Reply::Started(id(101))));
    succeeds(&mut daemon, 100);
    let view = daemon.view();
    assert_eq!(view.toast.text, SIGNED_IN);
    assert_eq!(view.current, Some(1));
    assert_eq!(view.screen, Screen::AddAccount);
    assert_eq!(view.sign_in.stage, SignInStage::Starting);
}

#[test]
fn losing_the_daemon_while_the_new_account_is_on_its_way_still_names_it() {
    let mut daemon = Daemon::with(1);
    daemon.browse();
    daemon.machine.handle(Input::SignIn(
        id(100),
        SignInStep::Succeeded { account: id(2) },
    ));
    daemon.input(Input::Disconnected);
    daemon
        .accounts
        .push(summary(2, AccountState::SetupNotFinished));
    daemon.connect();
    assert_named(&daemon);
}

/// The request's text and its link are about the same app: the one the attempt used.
#[test]
fn the_administrator_s_request_names_the_client_id_the_sign_in_used() {
    const OTHER: &str = "9f8e7d6c-9f8e-9f8e-9f8e-9f8e7d6c5b4a";
    let copied = |daemon: &mut Daemon| {
        daemon.act(Action::CopyRequest);
        match daemon.effects.last() {
            Some(Effect::Copy(text)) => text.clone(),
            other => panic!("{other:?}"),
        }
    };
    let refused = |id: Option<&str>| {
        SignInStep::Failed(SignInError {
            code: codes::ADMIN_CONSENT_REQUIRED.to_owned(),
            admin_consent_address: id.map(|id| {
                format!("https://login.microsoftonline.com/{CLIENT}/adminconsent?client_id={id}")
            }),
            ..SignInError::default()
        })
    };
    for address in [Some(CLIENT), None] {
        let mut daemon = Daemon::with(0);
        daemon.act(Action::AddAccount);
        daemon.input(Input::TypeClientId(CLIENT.to_owned()));
        daemon.act(Action::StartSignIn);
        daemon.answer(Ok(Reply::Started(id(100))));
        daemon.step(refused(address));
        daemon.input(Input::TypeClientId(OTHER.to_owned()));
        let text = copied(&mut daemon);
        assert!(text.contains(&format!("(client ID {CLIENT})")), "{text}");
        assert!(!text.contains(OTHER), "{text}");
        assert_eq!(address.is_some(), text.contains("client_id="), "{text}");
    }
    // Whatever the window believes, the link decides.
    let mut daemon = signed_out(StatusReason::Ended, true);
    daemon.act(Action::SignIn);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(refused(Some(OTHER)));
    let text = copied(&mut daemon);
    assert!(text.contains(&format!("(client ID {OTHER})")), "{text}");
    assert!(text.contains(&format!("client_id={OTHER}")), "{text}");
    assert!(!text.contains(&format!("(client ID {CLIENT})")), "{text}");
}

/// A dialog that cannot be seen while the list is unavailable is still closed for good.
#[test]
fn closing_a_dialog_while_the_list_is_unavailable_stops_its_sign_in() {
    for action in [Action::CloseDialog, Action::Back] {
        let mut daemon = signed_out(StatusReason::Ended, true);
        daemon.act(Action::SignIn);
        daemon.answer(Ok(Reply::Started(id(100))));
        let effects = daemon.machine.handle(Input::AccountsChanged);
        let [
            Effect::Call(request, Call::Accounts),
            Effect::Call(_, Call::Libraries),
        ] = effects[..]
        else {
            panic!("{effects:?}");
        };
        daemon.input(Input::Answered(
            request,
            Err(CallError::Refused(DaemonError::Failed(String::new()))),
        ));
        assert_eq!(daemon.screen(), Screen::Unavailable);
        daemon.act(action);
        assert_eq!(daemon.last(), &Call::CancelSignIn(id(100)));
        assert_eq!(daemon.dialog().kind, DialogKind::None);
    }
}

// ---- Signing in again ----------------------------------------------------------------------

fn signed_out(reason: StatusReason, builtin: bool) -> Daemon {
    let mut daemon = Daemon::new(vec![
        summary(1, AccountState::SignedOut),
        summary(2, AccountState::SetupNotFinished),
    ]);
    daemon.reason = Some(reason);
    daemon.builtin = builtin;
    daemon.connect();
    daemon
}

#[test]
fn signing_in_again_runs_in_a_dialog() {
    let mut daemon = signed_out(StatusReason::Ended, true);
    daemon.act(Action::SignIn);
    assert_eq!(daemon.last(), &Call::SignInAgain(id(1)));
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::SignIn);
    assert_eq!(dialog.title, "Sign in to \u{2068}Account 1\u{2069}");
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Starting);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(SignInStep::BrowserFailed);
    daemon.accounts[0].state = AccountState::SetupNotFinished;
    daemon.step(SignInStep::Succeeded { account: id(1) });
    let view = daemon.view();
    assert_eq!(view.dialog.kind, DialogKind::None);
    assert_eq!(view.toast.text, "Signed in");
    assert_eq!(view.account.title, "Finish setting up");
}

#[test]
fn a_refused_own_client_id_goes_back_to_the_built_in_one() {
    let mut daemon = signed_out(StatusReason::ClientRefused, false);
    assert_eq!(
        daemon.view().account.primary.action,
        Some(Action::SignInBuiltIn)
    );
    daemon.act(Action::SignInBuiltIn);
    assert_eq!(daemon.last(), &Call::SetClientId(id(1), None));
}

#[test]
fn a_busy_account_says_so_in_the_dialog() {
    let mut daemon = signed_out(StatusReason::Ended, true);
    daemon.act(Action::SignIn);
    daemon.refuse(DaemonError::Busy(String::new()));
    assert_eq!(
        daemon.view().sign_in.title,
        "\u{2068}Account 1\u{2069} is busy"
    );
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn closing_the_dialog_stops_its_sign_in() {
    let mut daemon = signed_out(StatusReason::Ended, true);
    daemon.act(Action::SignIn);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(SignInStep::WaitingForKeyring);
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.last(), &Call::CancelSignIn(id(100)));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn a_sign_in_cancelled_elsewhere_closes_its_dialog() {
    let mut daemon = signed_out(StatusReason::Ended, true);
    daemon.act(Action::SignIn);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(failed(codes::ABORTED));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn a_dialog_closes_when_its_account_leaves() {
    let mut daemon = signed_out(StatusReason::Ended, true);
    daemon.act(Action::SignIn);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.accounts.remove(0);
    daemon.input(Input::AccountsChanged);
    let view = daemon.view();
    assert_eq!(view.dialog.kind, DialogKind::None);
    assert_eq!(view.account.name, "Account 2");
}

#[test]
fn the_client_id_dialog_saves_goes_back_and_offers_the_built_in_one() {
    let mut daemon = Daemon::with(1);
    daemon.builtin = false;
    daemon.input(Input::AccountChanged(id(1)));
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::ChangeClientId(id(1)));
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::ClientId);
    assert!(dialog.built_in);
    assert_eq!(dialog.redirect_uri, REDIRECT);
    daemon.input(Input::SaveClientId("no".to_owned()));
    assert_eq!(daemon.asked, []);
    daemon.input(Input::SaveClientId(CLIENT.to_owned()));
    assert_eq!(
        daemon.last(),
        &Call::SetClientId(id(1), Some(CLIENT.to_owned()))
    );
    assert!(daemon.dialog().primary.busy);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(failed(codes::PROVIDER_ERROR));
    let dialog = daemon.dialog();
    assert_eq!(dialog.primary.text, "Try again");
    assert_eq!(dialog.back.action, Some(Action::EditClientId));
    daemon.act(Action::EditClientId);
    assert_eq!(daemon.dialog().primary.text, "Save and sign in");
    daemon.act(Action::UseBuiltInId);
    assert_eq!(daemon.last(), &Call::SetClientId(id(1), None));
}

// ---- Settings ------------------------------------------------------------------------------

#[test]
fn a_name_is_checked_before_it_is_sent() {
    let mut daemon = Daemon::with(1);
    daemon.input(Input::Rename(id(1), "  ".to_owned()));
    assert_eq!(daemon.view().rows[0].name_error, "Enter a name.");
    daemon.input(Input::Rename(id(1), " Account 1 ".to_owned()));
    assert_eq!(daemon.view().rows[0].name_error, "");
    assert_eq!(daemon.asked, [], "it is the same name");
    daemon.input(Input::Rename(id(1), " Home ".to_owned()));
    assert_eq!(daemon.last(), &Call::Rename(id(1), "Home".to_owned()));
    daemon.accounts[0].name = "Home".to_owned();
    daemon.answer(Ok(Reply::Renamed(RenameResult::Ok)));
    assert_eq!(daemon.view().rows[0].name, "Home");
    daemon.input(Input::Rename(id(1), "Work".to_owned()));
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(
        daemon.view().rows[0].name_error,
        "Asya Drive couldn't save the name. Try again."
    );
}

/// The renames the daemon was asked for, of account 1.
fn renames(daemon: &Daemon) -> Vec<&str> {
    daemon
        .calls
        .iter()
        .filter_map(|call| match call {
            Call::Rename(_, name) => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_name_changed_back_at_once_is_changed_back() {
    let mut daemon = Daemon::with(1);
    daemon.input(Input::Rename(id(1), "Home".to_owned()));
    // One call at a time, and only the last of what was typed meanwhile.
    daemon.input(Input::Rename(id(1), "Attic".to_owned()));
    daemon.input(Input::Rename(id(1), "Account 1".to_owned()));
    assert_eq!(renames(&daemon), ["Home"]);
    daemon.accounts[0].name = "Home".to_owned();
    daemon.answer(Ok(Reply::Renamed(RenameResult::Ok)));
    assert_eq!(renames(&daemon), ["Home", "Account 1"]);
    // The same name again meanwhile asks nothing.
    daemon.input(Input::Rename(id(1), "Account 1".to_owned()));
    daemon.accounts[0].name = "Account 1".to_owned();
    daemon.answer(Ok(Reply::Renamed(RenameResult::Ok)));
    assert_eq!(renames(&daemon).len(), 2);
    assert_eq!(daemon.view().rows[0].name, "Account 1");
    // One that failed can be tried again; one changed elsewhere, changed back.
    daemon.input(Input::Rename(id(1), "Home".to_owned()));
    daemon.refuse(DaemonError::Failed(String::new()));
    daemon.input(Input::Rename(id(1), "Home".to_owned()));
    daemon.accounts[0].name = "Home".to_owned();
    daemon.answer(Ok(Reply::Renamed(RenameResult::Ok)));
    daemon.accounts[0].name = "Elsewhere".to_owned();
    daemon.input(Input::AccountsChanged);
    daemon.input(Input::Rename(id(1), "Home".to_owned()));
    assert_eq!(
        renames(&daemon),
        ["Home", "Account 1", "Home", "Home", "Home"]
    );
}

#[test]
fn a_name_being_typed_is_saved_when_its_field_leaves_the_screen() {
    let leave: [fn(&mut Daemon); 5] = [
        |daemon| daemon.input(Input::Show(id(2))),
        |daemon| daemon.act(Action::AddAccount),
        |daemon| daemon.act(Action::Back),
        |daemon| daemon.input(Input::Tab(tabs::ABOUT)),
        |daemon| daemon.input(Input::Closing),
    ];
    for leave in leave {
        let mut daemon = Daemon::with(2);
        daemon.settings(tabs::ACCOUNTS);
        daemon.input(Input::TypeName(id(1), "Home".to_owned()));
        assert_eq!(renames(&daemon), [""; 0], "still being typed");
        assert!(!daemon.machine.saving());
        leave(&mut daemon);
        assert_eq!(renames(&daemon), ["Home"]);
        assert!(daemon.machine.saving());
        daemon.answer(Ok(Reply::Renamed(RenameResult::Ok)));
        assert!(!daemon.machine.saving());
    }
    // Given up with Esc, or no name at all: nothing to save.
    for typed in ["Account 1", "  "] {
        let mut daemon = Daemon::with(1);
        daemon.settings(tabs::ACCOUNTS);
        daemon.input(Input::TypeName(id(1), "Home".to_owned()));
        daemon.input(Input::TypeName(id(1), typed.to_owned()));
        daemon.act(Action::Back);
        assert_eq!(renames(&daemon), [""; 0]);
        assert_eq!(daemon.view().rows[0].name_error, "");
    }
}

/// The daemon is lost before it has the name typed last: it gets it when it is back, once.
#[test]
fn a_name_the_daemon_was_not_there_for_is_sent_when_it_is_back() {
    let typed = |text: &str| Input::TypeName(id(1), text.to_owned());
    let entered = |text: &str| Input::Rename(id(1), text.to_owned());
    // Still in its field; waiting for the call before; both, the later one counts; entered
    // just after the daemon left.
    let cases: [(&[Input], &[Input], &str); 5] = [
        (&[typed("Home")], &[], "Home"),
        (&[entered("Attic"), entered("Home")], &[], "Home"),
        (
            &[entered("Attic"), entered("Cellar"), typed("Home")],
            &[],
            "Home",
        ),
        (
            &[entered("Attic"), entered("Home"), typed(" ")],
            &[],
            "Home",
        ),
        (&[], &[entered("Home")], "Home"),
    ];
    for (before, after, wanted) in cases {
        let mut daemon = Daemon::with(2);
        daemon.settings(tabs::ACCOUNTS);
        for input in before {
            daemon.input(input.clone());
        }
        daemon.input(Input::Disconnected);
        for input in after {
            daemon.input(input.clone());
        }
        daemon.asked.clear();
        daemon.calls.clear();
        daemon.connect();
        assert_eq!(renames(&daemon), [wanted], "{before:?} {after:?}");
        assert_eq!(daemon.view().rows[0].given_name, wanted);
        assert!(daemon.machine.saving());
        daemon.accounts[0].name = wanted.to_owned();
        daemon.answer(Ok(Reply::Renamed(RenameResult::Ok)));
        daemon.input(Input::Disconnected);
        daemon.connect();
        assert_eq!(renames(&daemon), [wanted], "once");
    }

    // Its account is gone, or the text is no name: nothing to send.
    let mut daemon = Daemon::with(2);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(typed("Home"));
    daemon.input(Input::TypeName(id(2), "  ".to_owned()));
    daemon.input(Input::Disconnected);
    daemon.accounts.remove(0);
    daemon.connect();
    assert_eq!(renames(&daemon), [""; 0]);
}

/// A name that was sent and not answered is sent once more; after that it is given up, and said.
#[test]
fn a_name_that_was_not_answered_is_sent_once_more() {
    let lost = "Asya Drive couldn't save the name \u{2068}Home\u{2069}. Try again in Settings.";
    // The call fails before the connection is given up, or is dropped with it.
    for call_fails in [true, false] {
        let mut daemon = Daemon::with(1);
        daemon.settings(tabs::ACCOUNTS);
        let go = |daemon: &mut Daemon| {
            if call_fails {
                daemon.answer(Err(CallError::Lost));
                // A list on its way still arrives: the name is not sent into the silence.
                let sent = renames(daemon).len();
                daemon.input(Input::AccountsChanged);
                assert_eq!(renames(daemon).len(), sent);
                assert!(!daemon.machine.saving());
            }
            daemon.input(Input::Disconnected);
            daemon.asked.clear();
        };
        daemon.input(Input::Rename(id(1), "Home".to_owned()));
        go(&mut daemon);
        assert_eq!(daemon.view().toast.text, "", "not lost yet");
        // Gone and back more than once before it can be sent.
        daemon.input(Input::Disconnected);
        daemon.connect();
        assert_eq!(renames(&daemon), ["Home", "Home"], "{call_fails}");
        assert_eq!(daemon.view().rows[0].given_name, "Home");
        go(&mut daemon);
        assert_eq!(daemon.view().toast.text, lost);
        for _ in 0..2 {
            daemon.connect();
            daemon.input(Input::Disconnected);
        }
        daemon.connect();
        assert_eq!(renames(&daemon), ["Home", "Home"], "not for ever");
        assert_eq!(daemon.view().rows[0].given_name, "Account 1");

        // Entered again, it is a new name.
        daemon.input(Input::Rename(id(1), "Home".to_owned()));
        go(&mut daemon);
        daemon.connect();
        assert_eq!(renames(&daemon), ["Home"; 4]);
        daemon.accounts[0].name = "Home".to_owned();
        daemon.answer(Ok(Reply::Renamed(RenameResult::Ok)));
        assert_eq!(daemon.view().rows[0].name, "Home");
    }
}

/// The name entered after the one that was not answered is the one that counts, and has both of
/// its chances.
#[test]
fn a_name_behind_an_unanswered_one_is_sent() {
    for call_fails in [true, false] {
        let mut daemon = Daemon::with(1);
        daemon.settings(tabs::ACCOUNTS);
        daemon.input(Input::Rename(id(1), "Attic".to_owned()));
        daemon.input(Input::Rename(id(1), "Home".to_owned()));
        for _ in 0..2 {
            if call_fails {
                daemon.answer(Err(CallError::Lost));
            }
            daemon.input(Input::Disconnected);
            daemon.asked.clear();
            assert_eq!(daemon.view().toast.text, "");
            daemon.connect();
        }
        assert_eq!(renames(&daemon), ["Attic", "Home", "Home"], "{call_fails}");
    }

    // The daemon had taken the first one, and only its answer was lost: nothing to send.
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::Rename(id(1), "Home".to_owned()));
    daemon.accounts[0].name = "Home".to_owned();
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(renames(&daemon), ["Home"]);
    assert_eq!(daemon.view().rows[0].name, "Home");
    assert_eq!(daemon.view().toast.text, "");
}

/// A name refused after its field left the screen is said too.
#[test]
fn a_name_refused_after_settings_closed_is_said() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::TypeName(id(1), "Home".to_owned()));
    daemon.act(Action::Back);
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(
        daemon.view().toast.text,
        "Asya Drive couldn't save the name \u{2068}Home\u{2069}. Try again in Settings."
    );

    // Under its field, that is enough.
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::Rename(id(1), "Home".to_owned()));
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_ne!(daemon.view().rows[0].name_error, "");
    assert_eq!(daemon.view().toast.text, "");
}

/// Esc gives back the name that was sent last, and a name typed is compared with that one.
#[test]
fn the_name_given_is_the_one_sent_last() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::ACCOUNTS);
    let given = |daemon: &Daemon| daemon.view().rows[0].given_name.clone();
    assert_eq!(given(&daemon), "Account 1");
    daemon.input(Input::Rename(id(1), "Home".to_owned()));
    assert_eq!(given(&daemon), "Home");
    assert_eq!(daemon.view().rows[0].name, "Account 1");
    // The old name typed again and left in the field is a change.
    daemon.input(Input::TypeName(id(1), "Account 1".to_owned()));
    daemon.act(Action::Back);
    assert_eq!(given(&daemon), "Account 1");
    daemon.accounts[0].name = "Home".to_owned();
    daemon.answer(Ok(Reply::Renamed(RenameResult::Ok)));
    assert_eq!(renames(&daemon), ["Home", "Account 1"]);
    // One that was refused is not the name.
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(given(&daemon), "Home");
}

#[test]
fn a_refused_name_never_takes_the_place_of_an_open_dialog() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::Rename(id(1), "Home".to_owned()));
    let (request, _) = daemon.asked.pop().unwrap();
    daemon.input(Input::AskSignOut(id(1)));
    daemon.input(Input::Answered(
        request,
        Err(CallError::Refused(DaemonError::NotAllowed(String::new()))),
    ));
    let view = daemon.view();
    assert_eq!(view.dialog.kind, DialogKind::SignOut);
    assert_eq!(
        view.rows[0].name_error,
        "Asya Drive couldn't save the name. Try again."
    );
}

#[test]
fn signing_out_removes_the_card_and_moves_on_to_the_next() {
    let mut daemon = Daemon::with(3);
    daemon.begin_sign_out(2);
    assert!(daemon.dialog().primary.busy);
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.dialog().kind, DialogKind::SignOut, "its end decides");
    daemon.out(SignOutStep::WaitingForKeyring);
    assert_eq!(daemon.dialog().title, as_here("Unlock your keyring"));
    daemon.accounts.remove(1);
    // The list can come before the end.
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.dialog().kind, DialogKind::SignOut);
    daemon.finished(SignOutResult::Ok);
    let view = daemon.view();
    assert_eq!(view.dialog.kind, DialogKind::None);
    assert_eq!(view.screen, Screen::Settings);
    assert_eq!(view.rows.len(), 2);
    assert_eq!(view.toast.text, "Signed out of \u{2068}Account 2\u{2069}");
    assert_eq!((view.focus_card.serial, view.focus_card.value), (1, 1));
}

#[test]
fn signing_out_of_the_last_account_shows_welcome() {
    let mut daemon = Daemon::with(1);
    daemon.begin_sign_out(1);
    daemon.accounts.clear();
    daemon.finished(SignOutResult::Ok);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Welcome);
    assert_eq!(view.focus_card.serial, 0);
}

#[test]
fn a_locked_keyring_leaves_two_ways_out() {
    let mut daemon = Daemon::with(1);
    daemon.begin_sign_out(1);
    daemon.finished(SignOutResult::KeyringStillLocked);
    let dialog = daemon.dialog();
    assert_eq!(dialog.title, "The sign-in couldn't be deleted");
    assert_eq!(dialog.destructive.action, Some(Action::RemoveAnyway));
    daemon.act(Action::SignOut);
    assert_eq!(daemon.last(), &Call::SignOut(id(1), false));
    daemon.answer(Ok(Reply::Started(id(200))));
    daemon.finished(SignOutResult::KeyringStillLocked);
    daemon.act(Action::RemoveAnyway);
    assert_eq!(daemon.last(), &Call::SignOut(id(1), true));
    daemon.answer(Ok(Reply::Started(id(200))));
    daemon.finished(SignOutResult::Failed);
    let dialog = daemon.dialog();
    assert_eq!(
        dialog.title,
        "Couldn't sign out of \u{2068}Account 1\u{2069}"
    );
    assert!(dialog.body.starts_with("Nothing was changed"));
    // Trying again keeps the choice.
    daemon.act(Action::SignOut);
    assert_eq!(daemon.last(), &Call::SignOut(id(1), true));
}

#[test]
fn only_what_the_user_confirmed_is_asked() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::AskSignOut(id(1)));
    daemon.act(Action::RemoveAnyway);
    assert_eq!(daemon.asked, [], "not offered here");
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    daemon.act(Action::SignOut);
    daemon.act(Action::RemoveAnyway);
    assert_eq!(daemon.asked, []);
}

#[test]
fn a_keyring_window_waited_for_can_be_given_up() {
    let mut daemon = Daemon::with(1);
    daemon.begin_sign_out(1);
    daemon.out(SignOutStep::WaitingForKeyring);
    daemon.act(Action::CloseDialog);
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.last(), &Call::CancelSignOut(id(200)));
    assert_eq!(daemon.asked.len(), 1, "asked once");
    assert!(daemon.dialog().cancel.busy);
    daemon.finished(SignOutResult::Cancelled);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.view().rows.len(), 1);
}

#[test]
fn a_result_this_version_does_not_know_asks_the_list() {
    let mut daemon = Daemon::with(2);
    daemon.begin_sign_out(1);
    daemon.finished(SignOutResult::Unknown);
    assert!(!daemon.dialog().report);
    assert_eq!(
        daemon.dialog().title,
        "Couldn't sign out of \u{2068}Account 1\u{2069}"
    );
    daemon.act(Action::SignOut);
    daemon.answer(Ok(Reply::Started(id(200))));
    daemon.accounts.remove(0);
    daemon.finished(SignOutResult::Unknown);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert!(daemon.view().toast.text.starts_with("Signed out of"));
}

#[test]
fn an_account_being_signed_out_elsewhere_is_busy() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::AskSignOut(id(1)));
    daemon.act(Action::SignOut);
    daemon.refuse(DaemonError::Busy(String::new()));
    assert_eq!(daemon.dialog().title, "\u{2068}Account 1\u{2069} is busy");
    // When it is done, the dialog leaves with the account.
    daemon.accounts.clear();
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn the_background_service_s_version_shows_only_when_it_is_another() {
    let mut daemon = Daemon::with(1);
    assert_eq!(daemon.view().service, "");
    daemon.input(Input::Connected("9.8.7".to_owned()));
    assert!(daemon.view().service.contains("version 9.8.7."));
    daemon.input(Input::Connected("no\nversion".to_owned()));
    assert_eq!(daemon.view().service, "");
}

// ---- Checking ------------------------------------------------------------------------------

#[test]
fn a_check_runs_once_at_a_time_and_only_on_the_account_page() {
    let mut daemon = Daemon::with(1);
    daemon.storage.last_error = Some(StorageError::Offline);
    daemon.input(Input::AccountChanged(id(1)));
    assert!(daemon.machine.follows_time());
    daemon.act(Action::CheckNow);
    daemon.act(Action::CheckNow);
    assert_eq!(daemon.asked.len(), 1);
    assert!(daemon.view().storage.retry.busy);
    daemon.answer(Ok(Reply::Done));
    assert!(!daemon.view().storage.retry.busy);
    daemon.settings(tabs::ACCOUNTS);
    daemon.act(Action::CheckNow);
    assert_eq!(daemon.asked, []);
    daemon.input(Input::CheckAccount(id(1)));
    assert_eq!(daemon.last(), &Call::CheckNow(id(1)));
}

#[test]
fn unlock_asks_the_password_store_once() {
    let mut daemon = Daemon::new(vec![summary(1, AccountState::KeyringLocked)]);
    daemon.connect();
    daemon.act(Action::Unlock);
    daemon.act(Action::Unlock);
    assert_eq!(daemon.asked.len(), 1);
    assert!(daemon.view().account.primary.busy);
}

// ---- The daemon goes away ------------------------------------------------------------------

#[test]
fn the_daemon_going_away_ends_a_sign_in_and_keeps_the_page() {
    let mut daemon = Daemon::with(2);
    daemon.input(Input::Show(id(2)));
    daemon.act(Action::AddAccount);
    daemon.input(Input::TypeClientId(CLIENT.to_owned()));
    daemon.act(Action::StartSignIn);
    let (request, _) = daemon.asked.pop().unwrap();
    daemon.input(Input::Disconnected);
    assert_eq!(daemon.screen(), Screen::Loading);
    // An answer from before does not count, and has nothing to cancel at the new daemon.
    daemon.input(Input::Answered(request, Ok(Reply::Started(id(100)))));
    assert_eq!(daemon.asked, []);
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.screen, Screen::AddAccount);
    assert_eq!(view.sign_in.stage, SignInStage::Ready);
    assert_eq!(view.sign_in.client_id, CLIENT);
    daemon.act(Action::Back);
    assert_eq!(daemon.view().current, Some(1));
}

#[test]
fn the_daemon_going_away_closes_a_sign_out() {
    let mut daemon = Daemon::with(2);
    daemon.begin_sign_out(2);
    daemon.input(Input::Disconnected);
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.dialog.kind, DialogKind::None);
    assert_eq!(view.screen, Screen::Settings);
}

#[test]
fn a_call_that_got_no_answer_leaves_no_busy_button() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::AddAccount);
    daemon.act(Action::StartSignIn);
    daemon.answer(Err(CallError::Lost));
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Ready);
}

// ---- The Folder step -----------------------------------------------------------------------

#[test]
fn the_proposed_folder_is_checked_and_syncing_starts_with_it() {
    let mut daemon = Daemon::choosing();
    let setup = daemon.view().setup;
    assert_eq!(
        (setup.path.serial, setup.path.value.as_str()),
        (1, "~/OneDrive")
    );
    assert_eq!(daemon.checked(), ["~/OneDrive"]);
    assert_eq!(
        setup.result.text,
        "Asya Drive will create this folder, readable only by you."
    );
    assert!(setup.can_start && !setup.held);
    daemon.act(Action::StartSyncing);
    assert_eq!(daemon.asked, [], "the folders come first");
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.view().choose.step, "Step 3 of 3");
    daemon.act(Action::StartSyncing);
    daemon.act(Action::StartSyncing);
    assert_eq!(daemon.asked.len(), 1, "once");
    assert_eq!(
        daemon.last(),
        &Call::FinishSetup(id(1), TOKEN.to_owned(), Vec::new())
    );
    let view = daemon.view();
    assert!(view.choose.primary.busy && view.choose.held && view.setup.held);
    // Nothing takes the step away meanwhile.
    daemon.input(Input::TypeFolder("/srv/other".to_owned()));
    daemon.act(Action::CancelSetup);
    daemon.act(Action::ChooseFolder);
    assert_eq!(daemon.asked.len(), 1);

    daemon.accounts[0].setup_finished = true;
    daemon.accounts[0].state = AccountState::GettingReady;
    daemon.facts.phase = Some(Phase::Listing);
    daemon.path = Some(FOLDER.to_owned());
    daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::Ok)))));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Account);
    assert_eq!(view.account.title, "Getting ready");
    assert!(view.account.spinner && view.account.quiet);
    assert_eq!(view.folder.path, "~/OneDrive");
    assert_eq!(
        view.toast.text,
        "\u{2068}Account 1\u{2069} is ready. Your files are downloading to \
         \u{2068}~/OneDrive\u{2069}."
    );
}

#[test]
fn typing_is_checked_once_it_stops() {
    let mut daemon = Daemon::choosing();
    for text in ["/", "/s", "/srv ", "/srv"] {
        daemon.input(Input::TypeFolder(text.to_owned()));
    }
    let setup = daemon.view().setup;
    assert_eq!(setup.result.look, Look::Checking);
    assert!(!setup.can_start, "what was found is of another path");
    assert_eq!(setup.path.serial, 1, "the text is the user's");
    assert_eq!(daemon.checked(), ["~/OneDrive"]);
    daemon.pass(Duration::from_millis(300));
    assert_eq!(daemon.checked(), ["~/OneDrive", "/srv"]);
    // The field says again what it holds.
    daemon.input(Input::TypeFolder("/srv".to_owned()));
    daemon.pass(Duration::from_millis(300));
    assert_eq!(daemon.checked().len(), 2);

    // Nothing to check.
    daemon.input(Input::TypeFolder("  ".to_owned()));
    daemon.pass(Duration::from_millis(300));
    let setup = daemon.view().setup;
    assert_eq!(setup.result, Line::default());
    assert!(!setup.can_start);
    assert_eq!(daemon.checked().len(), 2);
}

#[test]
fn one_folder_is_checked_at_a_time_and_an_old_answer_does_not_count() {
    let mut daemon = Daemon::with(1);
    daemon.check = None;
    daemon.act(Action::ContinueSetup);
    let (first, _) = daemon.asked.pop().unwrap();
    for text in ["/srv/a", "/srv/b"] {
        daemon.input(Input::TypeFolder(text.to_owned()));
        daemon.pass(Duration::from_millis(300));
    }
    assert_eq!(daemon.checked(), ["~/OneDrive"], "it waits for the first");
    let found = || Ok(Reply::Check(Box::new(usable(FolderCheckResult::Empty))));
    daemon.input(Input::Answered(first, found()));
    assert_eq!(daemon.view().setup.result.look, Look::Checking);
    assert!(!daemon.view().setup.can_start);
    assert_eq!(daemon.checked(), ["~/OneDrive", "/srv/b"]);
    daemon.answer(found());
    assert_eq!(daemon.view().setup.result.look, Look::Good);
    assert!(daemon.view().setup.can_start);
}

#[test]
fn a_folder_that_cannot_be_used_says_why_and_can_be_tried_again() {
    let mut daemon = Daemon::with(1);
    daemon.check = Some(FolderCheck {
        command: Some("sudo install -d /mnt/disk/.Trash-1000".to_owned()),
        ..FolderCheck::refused(FolderRefusal::NoTrash)
    });
    daemon.act(Action::ContinueSetup);
    let setup = daemon.view().setup;
    assert_eq!(setup.result.look, Look::Error);
    assert!(!setup.can_start);
    assert_eq!(setup.command, "sudo install -d /mnt/disk/.Trash-1000");
    daemon.act(Action::ToFolders);
    assert_eq!(
        daemon.screen(),
        Screen::Folder,
        "there is nothing to go on with"
    );
    daemon.act(Action::StartSyncing);
    assert_eq!(daemon.asked, []);
    daemon.act(Action::CopyCommand);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::Copy(setup.command.clone()))
    );
    assert_eq!(daemon.view().toast.text, "Command copied");

    daemon.check = Some(usable(FolderCheckResult::Empty));
    daemon.act(Action::CheckFolder);
    let setup = daemon.view().setup;
    assert!(setup.can_start);
    assert_eq!(
        (setup.command.as_str(), setup.retry.text.as_str()),
        ("", "")
    );

    // The daemon could not look at all.
    daemon.check = None;
    daemon.act(Action::CheckFolder);
    daemon.refuse(DaemonError::Failed("I/O error".to_owned()));
    let setup = daemon.view().setup;
    assert_eq!(setup.retry.action, Some(Action::CheckFolder));
    assert_eq!(setup.details, "Asya Drive error: local_failure\nI/O error");
    daemon.act(Action::CopyDetails);
    assert_eq!(daemon.effects.last(), Some(&Effect::Copy(setup.details)));
}

#[test]
fn the_size_shows_once_the_drive_was_listed_and_is_asked_for_once() {
    let mut daemon = Daemon::with(1);
    daemon.listed = false;
    daemon.check = Some(FolderCheck {
        needed_bytes: None,
        space: None,
        ..usable(FolderCheckResult::New)
    });
    daemon.act(Action::ContinueSetup);
    let setup = daemon.view().setup;
    assert!(
        setup.space.text.contains("still listing"),
        "{:?}",
        setup.space
    );
    assert!(setup.can_start, "syncing can start before");
    assert_eq!(daemon.checked().len(), 1);

    // Listed, and still no size: that is not asked for ever.
    daemon.listed = true;
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.checked().len(), 2);
    daemon.check = Some(usable(FolderCheckResult::New));
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.checked().len(), 3);
    assert!(daemon.view().setup.space.text.starts_with("Downloads "));
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.checked().len(), 3, "it is known");
}

#[test]
fn the_desktop_s_chooser_fills_the_field() {
    let mut daemon = Daemon::choosing();
    daemon.act(Action::ChooseFolder);
    daemon.act(Action::ChooseFolder);
    let chooser = Effect::ChooseFolder(Some(HOME.to_owned()));
    let opened = daemon.effects.iter().filter(|effect| **effect == chooser);
    assert_eq!(opened.count(), 1);
    assert!(daemon.view().setup.choosing);
    daemon.input(Input::FolderChosen(Choice::Cancelled));
    let setup = daemon.view().setup;
    assert!(!setup.choosing);
    assert_eq!(setup.path.serial, 1);

    // A name that ends in a space is that name.
    daemon.act(Action::ChooseFolder);
    daemon.input(Input::FolderChosen(Choice::Folder(
        "/home/alex/My ".to_owned(),
    )));
    let setup = daemon.view().setup;
    assert_eq!((setup.path.serial, setup.path.value.as_str()), (2, "~/My "));
    assert_eq!(daemon.checked().last(), Some(&"~/My "));

    daemon.act(Action::ChooseFolder);
    daemon.input(Input::FolderChosen(Choice::NotText));
    let setup = daemon.view().setup;
    assert_eq!(setup.path.value, "");
    assert_eq!(setup.result.look, Look::Error);
    assert!(!setup.can_start);

    daemon.act(Action::ChooseFolder);
    daemon.input(Input::FolderChosen(Choice::Unavailable));
    assert_eq!(
        daemon.view().toast.text,
        "Asya Drive couldn't open your desktop's folder chooser. Type the path instead."
    );
    // One that nobody waits for changes nothing.
    daemon.input(Input::FolderChosen(Choice::Folder("/srv".to_owned())));
    assert_eq!(daemon.view().setup.path.value, "");
}

#[test]
fn a_setup_that_does_not_go_through_stays_on_the_step() {
    // The folder is another by now.
    let mut daemon = Daemon::choosing();
    daemon.act(Action::ToFolders);
    daemon.act(Action::StartSyncing);
    daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
        check: Some(FolderCheck::refused(FolderRefusal::AFile)),
        ..answer(SetupResult::Changed)
    }))));
    let view = daemon.view();
    assert_eq!(
        view.screen,
        Screen::Folder,
        "that is said beside the folder"
    );
    let setup = view.setup;
    assert_eq!(setup.result.text, "This is a file, not a folder.");
    assert!(!setup.held && !setup.can_start);

    // The daemon forgot the check: it looks again.
    let mut daemon = Daemon::choosing();
    daemon.act(Action::ToFolders);
    daemon.act(Action::StartSyncing);
    daemon.refuse(DaemonError::UnknownCheck(String::new()));
    assert_eq!(daemon.checked().len(), 2);
    assert_eq!(daemon.screen(), Screen::Choose);
    assert!(daemon.view().choose.can_apply);

    // Something failed.
    daemon.act(Action::StartSyncing);
    daemon.refuse(DaemonError::Failed("disk full".to_owned()));
    let choose = daemon.view().choose;
    assert_eq!(choose.note.look, Look::Error);
    assert_eq!(choose.details, "Asya Drive error: local_failure\ndisk full");
    assert!(choose.can_apply, "it can be tried again");
    daemon.act(Action::StartSyncing);
    assert_eq!(daemon.view().choose.note, Line::default());

    // It has a folder already.
    daemon.accounts[0].setup_finished = true;
    daemon.accounts[0].state = AccountState::UpToDate;
    daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::NotOffered)))));
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.view().account.title, "Up to date");
}

#[test]
fn giving_the_setup_up_removes_the_account_without_a_question() {
    let mut daemon = Daemon::choosing();
    daemon.act(Action::CancelSetup);
    assert_eq!(daemon.last(), &Call::SignOut(id(1), false));
    let view = daemon.view();
    assert_eq!(view.dialog.kind, DialogKind::None, "nothing is asked");
    assert!(view.setup.cancel.busy && view.setup.held);
    assert!(!view.setup.another.busy);
    daemon.answer(Ok(Reply::Started(id(200))));
    daemon.accounts.clear();
    daemon.finished(SignOutResult::Ok);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Welcome);
    assert_eq!(view.toast.text, "Setup cancelled");

    // **Use another account** goes back to signing in.
    let mut daemon = Daemon::choosing();
    daemon.act(Action::UseAnotherAccount);
    assert!(daemon.view().setup.another.busy);
    daemon.answer(Ok(Reply::Started(id(200))));
    daemon.accounts.clear();
    daemon.finished(SignOutResult::Ok);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::AddAccount);
    assert_eq!(view.sign_in.stage, SignInStage::Ready);
    assert_eq!(view.toast.text, "");
}

#[test]
fn a_setup_that_cannot_be_given_up_says_so() {
    let mut daemon = Daemon::choosing();
    daemon.act(Action::CancelSetup);
    daemon.answer(Ok(Reply::Started(id(200))));
    daemon.finished(SignOutResult::Failed);
    let view = daemon.view();
    assert_eq!(
        view.dialog.title,
        "Couldn't remove \u{2068}Account 1\u{2069}"
    );
    assert_eq!(view.screen, Screen::Folder);
    daemon.act(Action::CloseDialog);
    let setup = daemon.view().setup;
    assert!(!setup.held && setup.can_start, "the step goes on");
}

#[test]
fn leaving_the_step_keeps_the_account_and_its_setup() {
    let mut daemon = Daemon::with(2);
    daemon.act(Action::ContinueSetup);
    // Esc never throws a sign-in away.
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Folder);
    daemon.input(Input::Show(id(2)));
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.asked, []);
    daemon.input(Input::Show(id(1)));
    let view = daemon.view();
    assert_eq!(view.account.primary.action, Some(Action::ContinueSetup));
    assert_eq!(view.rows.len(), 2);
}

#[test]
fn a_setup_done_again_never_removes_the_account() {
    let mut daemon = Daemon::syncing(AccountState::SetupAgain);
    assert_eq!(
        daemon.view().account.primary.action,
        Some(Action::ContinueSetup)
    );
    daemon.act(Action::ContinueSetup);
    let setup = daemon.view().setup;
    assert_eq!((setup.step, setup.cancel.text.as_str()), ("", "Not now"));
    assert_eq!(setup.another, Button::default());
    daemon.act(Action::UseAnotherAccount);
    assert_eq!(daemon.screen(), Screen::Folder);
    daemon.act(Action::CancelSetup);
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.asked, []);
}

#[test]
fn the_step_comes_back_with_the_daemon_and_with_what_was_typed() {
    let mut daemon = Daemon::choosing();
    daemon.input(Input::TypeFolder("/srv/mine".to_owned()));
    daemon.pass(Duration::from_millis(300));
    daemon.act(Action::ToFolders);
    daemon.act(Action::StartSyncing);
    assert!(daemon.view().choose.primary.busy);
    daemon.input(Input::Disconnected);
    assert_eq!(daemon.screen(), Screen::Loading);
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Choose);
    assert_eq!(daemon.checked(), ["~/OneDrive", "/srv/mine", "/srv/mine"]);
    assert!(view.choose.can_apply && !view.choose.primary.busy);
    daemon.act(Action::Back);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Folder);
    assert_eq!(view.setup.path.value, "/srv/mine");
    daemon.act(Action::ToFolders);

    // Set up from elsewhere meanwhile.
    daemon.accounts[0].setup_finished = true;
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.view().account.title, "Syncing");
}

// ---- Syncing -------------------------------------------------------------------------------

fn moving() -> SyncProgress {
    SyncProgress {
        downloading: 5,
        bytes_left: 30 << 20,
        transfers: vec![Transfer {
            name: "Report.pdf".to_owned(),
            folder: "Documents".to_owned(),
            direction: Direction::Download,
            done: 12 << 20,
            size: Some(48 << 20),
            queued: false,
            fetch: None,
            opened_by: None,
        }],
        more_transfers: 4,
        ..SyncProgress::default()
    }
}

#[test]
fn syncing_and_up_to_date_change_calmly() {
    let second = Duration::from_secs(1);
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    // A flash of syncing never shows.
    daemon.becomes(AccountState::Syncing);
    assert_eq!(daemon.view().account.title, "Up to date");
    assert_eq!(daemon.view().rows[0].state, "Up to date");
    daemon.becomes(AccountState::UpToDate);
    daemon.pass(second);
    assert_eq!(daemon.view().account.title, "Up to date");

    // One that lasts does, and after three seconds its files.
    daemon.progress = moving();
    daemon.becomes(AccountState::Syncing);
    daemon.pass(second);
    let view = daemon.view();
    assert_eq!(view.account.title, "Syncing");
    assert_eq!(view.rows[0].state, "Syncing 5 files");
    assert_eq!(view.transfers.rows, []);
    daemon.pass(Duration::from_secs(3));
    let transfers = daemon.view().transfers;
    assert_eq!(transfers.rows[0].name, "Report.pdf");
    assert_eq!(transfers.more, "and 4 more");

    // What is wrong shows at once, and a timer of before does not bring syncing back.
    daemon.becomes(AccountState::UpToDate);
    daemon.becomes(AccountState::Offline);
    assert_eq!(daemon.view().account.title, "Offline");
    assert_eq!(daemon.view().transfers.rows, []);
    daemon.pass(Duration::from_secs(3));
    assert_eq!(daemon.view().account.title, "Offline");
}

/// The list and the status say the same thing: the list alone does not break the calm.
#[test]
fn a_list_does_not_hurry_the_sidebar() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.input(Input::AccountsChanged);
    let view = daemon.view();
    assert_eq!(view.rows[0].state, "Up to date");
    assert_eq!(view.account.title, "Up to date");
    daemon.pass(Duration::from_secs(1));
    assert_eq!(daemon.view().account.title, "Syncing");
}

#[test]
fn an_account_that_syncs_already_opens_with_its_transfers() {
    let mut daemon = Daemon::new(vec![AccountSummary {
        setup_finished: true,
        ..summary(1, AccountState::Syncing)
    }]);
    daemon.path = Some(FOLDER.to_owned());
    daemon.progress = moving();
    daemon.connect();
    assert_eq!(daemon.view().transfers.rows.len(), 1);
    // News are read when they come.
    daemon.progress.more_transfers = 0;
    daemon.input(Input::ProgressChanged(id(1)));
    assert_eq!(daemon.view().transfers.more, "");
    daemon.input(Input::ProgressChanged(id(7)));
    assert_eq!(daemon.count(&Call::Progress(id(7))), 0);
}

#[test]
fn an_account_without_a_folder_is_not_asked_about_syncing() {
    let mut daemon = Daemon::with(1);
    for input in [
        Input::ProgressChanged(id(1)),
        Input::ActivityChanged(id(1)),
        Input::AccountChanged(id(1)),
    ] {
        daemon.input(input);
    }
    for call in [
        Call::Progress(id(1)),
        Call::Activity(id(1)),
        Call::Folder(id(1)),
    ] {
        assert_eq!(daemon.count(&call), 0, "{call:?}");
    }
    assert!(!daemon.view().activity.shows);
}

#[test]
fn the_folder_opens_once_and_a_failure_offers_its_path() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.act(Action::OpenFolder);
    daemon.act(Action::OpenFolder);
    assert_eq!(daemon.asked.len(), 1);
    assert_eq!(daemon.last(), &Call::OpenFolder(id(1)));
    assert!(daemon.view().account.primary.busy);
    // The desktop takes its time: the button does not wait for it for ever.
    daemon.pass(Duration::from_secs(2));
    assert!(!daemon.view().account.primary.busy);
    daemon.answer(Ok(Reply::Shown(ShowResult::Failed)));
    let toast = daemon.view().toast;
    assert_eq!(
        toast.text,
        "Asya Drive couldn't open a file manager. The folder is \u{2068}/home/alex/OneDrive\u{2069}."
    );
    assert_eq!(toast.button.action, Some(Action::CopyPath));
    daemon.act(Action::CopyPath);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::Copy(FOLDER.to_owned()))
    );
    assert_eq!(daemon.view().toast.text, "Path copied");
    daemon.act(Action::CopyPath);
    assert_eq!(daemon.view().toast.text, "Path copied", "it has no path");

    // From Settings, too.
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::OpenFolder(id(1)));
    daemon.answer(Ok(Reply::Shown(ShowResult::Shown)));
    assert_eq!(daemon.count(&Call::OpenFolder(id(1))), 2);
}

#[test]
fn an_entry_of_the_activity_shows_its_file() {
    let entry = |id: u64, kind: ActivityKind| ActivityEntry {
        id,
        kind,
        name: Some("Notes.txt".to_owned()),
        folder: "Documents".to_owned(),
        count: 1,
        at: NOW - 60,
        moved_from: None,
        other_name: None,
        opened_by: None,
    };
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    assert!(daemon.view().activity.shows, "that it is empty is said");
    daemon.activity = vec![
        entry(9, ActivityKind::Trashed),
        entry(8, ActivityKind::Downloaded),
    ];
    daemon.input(Input::ActivityChanged(id(1)));
    let rows = daemon.view().activity.rows;
    assert_eq!((rows[0].shows, rows[1].shows), (false, true));
    for unknown in ["9", "7", ""] {
        daemon.input(Input::ShowFile(id(1), unknown.to_owned()));
    }
    assert_eq!(daemon.asked, []);
    daemon.input(Input::ShowFile(id(1), "8".to_owned()));
    daemon.input(Input::ShowFile(id(1), "8".to_owned()));
    assert_eq!(daemon.asked.len(), 1, "a double click asks once");
    assert_eq!(
        daemon.last(),
        &Call::ShowFile(id(1), "Documents/Notes.txt".to_owned())
    );
    daemon.answer(Ok(Reply::Shown(ShowResult::Gone)));
    assert_eq!(
        daemon.view().toast.text,
        "\u{2068}Notes.txt\u{2069} isn't there any more."
    );
}

/// The entries of every account count from 1, and the page can change under a click.
#[test]
fn a_click_on_the_activity_of_the_account_before_shows_nothing_of_this_one() {
    let row = |n| AccountSummary {
        setup_finished: true,
        ..summary(n, AccountState::UpToDate)
    };
    let mut daemon = Daemon::new(vec![row(1), row(2)]);
    daemon.path = Some(FOLDER.to_owned());
    daemon.activity = vec![ActivityEntry {
        id: 8,
        kind: ActivityKind::Downloaded,
        name: Some("Notes.txt".to_owned()),
        folder: "Documents".to_owned(),
        count: 1,
        at: NOW - 60,
        moved_from: None,
        other_name: None,
        opened_by: None,
    }];
    daemon.connect();
    daemon.input(Input::Show(id(1)));
    daemon.input(Input::Show(id(2)));
    assert!(daemon.view().activity.rows[0].shows);
    daemon.input(Input::ShowFile(id(1), "8".to_owned()));
    assert_eq!(daemon.asked, []);
    daemon.input(Input::ShowFile(id(2), "8".to_owned()));
    assert_eq!(
        daemon.last(),
        &Call::ShowFile(id(2), "Documents/Notes.txt".to_owned())
    );
}

#[test]
fn an_account_is_paused_and_resumed() {
    let mut daemon = Daemon::syncing(AccountState::Syncing);
    assert_eq!(daemon.view().account.secondary.action, Some(Action::Pause));
    daemon.act(Action::Pause);
    daemon.act(Action::Pause);
    assert_eq!(daemon.asked.len(), 1);
    assert!(daemon.view().account.secondary.busy);
    daemon.accounts[0].state = AccountState::Paused;
    daemon.answer(Ok(Reply::Done));
    let account = daemon.view().account;
    assert_eq!(account.title, "Paused");
    assert_eq!(account.primary.action, Some(Action::Resume));
    daemon.act(Action::Resume);
    assert_eq!(daemon.last(), &Call::Resume(id(1)));
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(
        daemon.view().toast.text,
        "Asya Drive couldn't change whether \u{2068}Account 1\u{2069} syncs. Try again."
    );
    assert_eq!(daemon.view().account.title, "Paused");
}

#[test]
fn checking_during_a_rest_says_when_it_ends() {
    let mut daemon = Daemon::syncing(AccountState::Waiting);
    daemon.facts.problem = Some(TreeProblem::ListedTooOften);
    daemon.facts.retry_at = Some(NOW + 3600);
    daemon.input(Input::AccountChanged(id(1)));
    daemon.act(Action::CheckNow);
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.view().toast.text, "");
    daemon.pass(Duration::from_secs(3));
    assert_eq!(
        daemon.view().toast.text,
        "Asya Drive checked a few minutes ago. It checks again at 11:25."
    );

    // It helped: there is nothing to explain.
    let serial = daemon.view().toast.serial;
    daemon.input(Input::ToastShown(serial));
    daemon.act(Action::CheckNow);
    daemon.facts.problem = None;
    daemon.facts.retry_at = None;
    daemon.becomes(AccountState::UpToDate);
    daemon.pass(Duration::from_secs(3));
    assert_eq!(daemon.view().toast.text, "");
}

// ---- The folder is not what it was ---------------------------------------------------------

fn broken(problem: FolderProblem) -> Daemon {
    let mut daemon = Daemon::syncing(AccountState::FolderProblem);
    daemon.facts.folder_problem = Some(problem);
    daemon.input(Input::AccountChanged(id(1)));
    daemon
}

#[test]
fn a_folder_that_moved_is_found() {
    let mut daemon = broken(FolderProblem::Missing);
    assert_eq!(
        daemon.view().account.primary.action,
        Some(Action::LocateFolder)
    );
    daemon.act(Action::LocateFolder);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::ChooseFolder(Some(HOME.to_owned())))
    );
    assert!(daemon.view().account.primary.busy);
    daemon.input(Input::FolderChosen(Choice::Folder("/srv/Moved".to_owned())));
    assert_eq!(
        daemon.last(),
        &Call::LocateFolder(id(1), "/srv/Moved".to_owned())
    );
    daemon.accounts[0].state = AccountState::UpToDate;
    daemon.answer(Ok(Reply::Check(Box::new(FolderCheck {
        path: Some("/srv/Moved".to_owned()),
        ..usable(FolderCheckResult::Same)
    }))));
    let view = daemon.view();
    assert_eq!(view.dialog.kind, DialogKind::None);
    assert_eq!(
        view.toast.text,
        "Found \u{2068}/srv/Moved\u{2069}. Syncing again."
    );
    assert_eq!(view.account.title, "Up to date");
}

#[test]
fn another_folder_is_asked_about_before_it_is_used() {
    let mut daemon = broken(FolderProblem::Replaced);
    daemon.act(Action::UseFolder);
    assert_eq!(daemon.last(), &Call::LocateFolder(id(1), FOLDER.to_owned()));
    daemon.answer(Ok(Reply::Check(Box::new(FolderCheck {
        files: Some(3),
        ..usable(FolderCheckResult::Holds)
    }))));
    assert_eq!(daemon.dialog().title, "Use this folder instead?");
    daemon.confirm();
    daemon.confirm();
    assert_eq!(daemon.asked.len(), 1);
    assert_eq!(daemon.last(), &Call::UseFolder(id(1), TOKEN.to_owned()));
    let dialog = daemon.dialog();
    assert!(dialog.primary.busy && dialog.cancel.busy);
    daemon.act(Action::CloseDialog);
    assert_eq!(
        daemon.dialog().kind,
        DialogKind::Folder,
        "its answer decides"
    );
    // It changed meanwhile, and cannot be used any more.
    daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
        check: Some(FolderCheck::refused(FolderRefusal::NotWritable)),
        ..answer(SetupResult::Changed)
    }))));
    let dialog = daemon.dialog();
    assert_eq!(dialog.body, "You can't write to this folder.");
    assert_eq!(dialog.primary.action, Some(Action::LocateFolder));
    daemon.act(Action::LocateFolder);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert!(matches!(
        daemon.effects.last(),
        Some(Effect::ChooseFolder(_))
    ));
    daemon.input(Input::FolderChosen(Choice::Cancelled));
    assert_eq!(daemon.asked, [], "nothing was changed");
}

/// A second press meant for the question before must not agree to what has just taken its place.
#[test]
fn an_answer_counts_only_for_the_question_it_was_given_to() {
    let mut daemon = broken(FolderProblem::Replaced);
    daemon.act(Action::UseFolder);
    daemon.answer(Ok(Reply::Check(Box::new(usable(FolderCheckResult::Empty)))));
    let empty = daemon.dialog();
    assert!(empty.question > 0);
    // Without the number it is no answer.
    daemon.act(Action::ConfirmFolder);
    assert_eq!(daemon.asked, []);
    daemon.confirm();
    assert_eq!(daemon.dialog().question, empty.question, "still the same");

    // The folder holds files by now, which would be uploaded.
    daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
        check: Some(FolderCheck {
            files: Some(3),
            ..usable(FolderCheckResult::Holds)
        }),
        ..answer(SetupResult::Changed)
    }))));
    let holds = daemon.dialog();
    assert!(holds.question != empty.question && holds.body != empty.body);
    daemon.input(Input::AnswerFolder(empty.question));
    assert_eq!(daemon.asked, []);
    daemon.confirm();
    assert_eq!(daemon.last(), &Call::UseFolder(id(1), TOKEN.to_owned()));
}

#[test]
fn downloading_again_asks_first() {
    for (problem, emptied) in [
        (FolderProblem::Missing, false),
        (FolderProblem::Emptied, true),
    ] {
        let mut daemon = broken(problem);
        daemon.act(Action::DownloadAgain);
        let dialog = daemon.dialog();
        assert!(dialog.careful, "Enter does not say yes");
        assert_eq!(dialog.body.contains("OneDrive's website"), emptied);
        daemon.act(Action::CloseDialog);
        assert_eq!(daemon.asked, [], "no");
        daemon.act(Action::DownloadAgain);
        daemon.confirm();
        assert_eq!(daemon.last(), &Call::DownloadAgain(id(1)));
        daemon.accounts[0].state = AccountState::Syncing;
        daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::Ok)))));
        let view = daemon.view();
        assert_eq!(view.dialog.kind, DialogKind::None);
        assert_eq!(
            view.toast.text,
            "Your files are downloading to \u{2068}~/OneDrive\u{2069} again."
        );
    }
}

#[test]
fn a_new_onedrive_is_taken_only_after_a_question() {
    let mut daemon = Daemon::syncing(AccountState::DriveReplaced);
    daemon.two_way = true;
    daemon.input(Input::AccountChanged(id(1)));
    daemon.act(Action::AdoptDrive);
    assert_eq!(daemon.last(), &Call::PrepareAdopt(id(1)));
    daemon.answer(Ok(Reply::Adoption(DriveAdoption {
        files: 1204,
        excluded_folders: 0,
        drive_token: TOKEN.to_owned(),
        drive: None,
    })));
    let dialog = daemon.dialog();
    assert_eq!(dialog.title, "Sync with the new OneDrive?");
    assert!(dialog.careful && dialog.body.contains("1,204 files"));
    daemon.confirm();
    assert_eq!(daemon.last(), &Call::AdoptDrive(id(1), TOKEN.to_owned()));
    daemon.accounts[0].state = AccountState::GettingReady;
    daemon.answer(Ok(Reply::Adopted(AdoptResult::Ok)));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.view().toast.text, "Syncing with the new OneDrive");
}

#[test]
fn a_way_out_that_fails_says_what_failed() {
    let mut daemon = broken(FolderProblem::Missing);
    daemon.act(Action::DownloadAgain);
    daemon.confirm();
    daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
        details: Some("mkdir: read-only file system".to_owned()),
        ..answer(SetupResult::Failed)
    }))));
    let dialog = daemon.dialog();
    assert_eq!(dialog.title, "Asya Drive couldn't do this");
    assert_eq!(
        dialog.details,
        "Asya Drive error: local_failure\nmkdir: read-only file system"
    );
    daemon.act(Action::CopyDetails);
    assert_eq!(daemon.effects.last(), Some(&Effect::Copy(dialog.details)));
    daemon.act(Action::CloseDialog);

    // An answer about an account that has left does not get in the way.
    daemon.act(Action::DownloadAgain);
    daemon.confirm();
    daemon.accounts.clear();
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.screen(), Screen::Welcome);
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

// ---- What does not sync ------------------------------------------------------------------

fn counted_in(group: IssueGroup, section: IssueSection, count: u64) -> IssueCount {
    IssueCount {
        group,
        section,
        count,
        oldest_at: Some(NOW - 100),
        newest_at: Some(NOW),
        retry_at: None,
        news: false,
    }
}

/// File number `n` of a group, in it since `n` seconds.
fn issue(n: u32) -> IssueItem {
    IssueItem {
        id: id(n),
        item: None,
        name: format!("{n}.txt"),
        folder: "Notes".to_owned(),
        reason: None,
        same_name: None,
        detail: Some(format!("detail {n}")),
        trashed: None,
        local: true,
        since: i64::from(n),
        retry_at: None,
    }
}

/// The same, of a Google document.
fn document(n: u32) -> IssueItem {
    IssueItem {
        item: Some(format!("made-up-{n}")),
        ..issue(n)
    }
}

fn keys(view: &View) -> Vec<&str> {
    view.list_rows.iter().map(|row| row.key.as_str()).collect()
}

fn files_of(view: &View) -> Vec<&ListRow> {
    view.list_rows
        .iter()
        .filter(|row| row.kind == RowKind::File)
        .collect()
}

/// On the page "Files that can't sync", with these groups and `items` files in each.
fn reviewing(groups: Vec<IssueCount>, items: u32) -> Daemon {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.issues = groups;
    daemon.items = (0..items).map(issue).collect();
    daemon.input(Input::IssuesChanged(id(1)));
    daemon.act(Action::ReviewFiles);
    assert_eq!(daemon.screen(), Screen::Files);
    daemon
}

#[test]
fn the_only_group_to_fix_is_open_and_the_others_are_not() {
    let daemon = reviewing(
        vec![
            counted_in(IssueGroup::RenameThere, IssueSection::Fix, 2),
            counted_in(IssueGroup::InUse, IssueSection::Waiting, 1),
        ],
        2,
    );
    let view = daemon.view();
    assert_eq!(
        keys(&view),
        [
            "section To fix",
            "group RenameThere Fix",
            &format!("file {}", id(0)),
            &format!("file {}", id(1)),
            "section Waiting",
            "group InUse Waiting",
        ]
    );
    assert_eq!(view.list.caption, "Account 1");
    assert_eq!(view.list.title, "Files that can't sync");
    assert_eq!(
        daemon.calls.iter().rev().find_map(|call| match call {
            Call::Report(shown) => Some((shown.page, shown.account.clone())),
            _ => None,
        }),
        Some((ReportedPage::Files, Some(id(1))))
    );

    let daemon = reviewing(
        vec![
            counted_in(IssueGroup::RenameThere, IssueSection::Fix, 2),
            counted_in(IssueGroup::Unreadable, IssueSection::Fix, 1),
        ],
        2,
    );
    assert!(files_of(&daemon.view()).is_empty(), "the user chooses");
}

#[test]
fn a_group_opens_in_place_of_the_other_and_closes() {
    let mut daemon = reviewing(
        vec![
            counted_in(IssueGroup::RenameThere, IssueSection::Fix, 3),
            counted_in(IssueGroup::InUse, IssueSection::Waiting, 3),
        ],
        3,
    );
    daemon.input(Input::OpenRow("group InUse Waiting".to_owned()));
    let view = daemon.view();
    let opened = |view: &View| {
        view.list_rows
            .iter()
            .filter(|row| row.kind == RowKind::Group && row.opened)
            .map(|row| row.key.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(opened(&view), ["group InUse Waiting"]);
    assert_eq!(files_of(&view).len(), 3);
    daemon.input(Input::OpenRow("group InUse Waiting".to_owned()));
    assert_eq!(opened(&daemon.view()), Vec::<String>::new());
    // It stays closed, whatever changes.
    daemon.input(Input::IssuesChanged(id(1)));
    assert_eq!(opened(&daemon.view()), Vec::<String>::new());
}

#[test]
fn thousands_of_files_are_read_as_the_reader_comes_to_them() {
    let mut daemon = reviewing(
        vec![counted_in(IssueGroup::Unreadable, IssueSection::Fix, 3000)],
        3000,
    );
    assert_eq!(files_of(&daemon.view()).len(), 100);
    assert_eq!(
        daemon.view().list_rows.last().unwrap().kind,
        RowKind::Reading
    );
    let mut last = 0;
    for _ in 0..200 {
        let view = daemon.view();
        let files = files_of(&view);
        assert!(files.len() <= 500, "only the pages around the reader");
        let place = files
            .iter()
            .position(|row| row.key == format!("file {}", id(last)))
            .expect("the row on screen stays");
        let next = (place + 20).min(files.len() - 1);
        let (first, end) = (files[place].key.clone(), files[next].key.clone());
        last += u32::try_from(next - place).unwrap();
        daemon.input(Input::RowsSeen(first, end));
    }
    assert_eq!(last, 2999, "the end is reached");
    let view = daemon.view();
    assert_eq!(
        view.list_rows.last().unwrap().key,
        format!("file {}", id(2999))
    );
    // And back: the pages let go are read again.
    for _ in 0..200 {
        let view = daemon.view();
        let files = files_of(&view);
        let place = files
            .iter()
            .position(|row| row.key == format!("file {}", id(last)))
            .unwrap();
        let next = place.saturating_sub(20);
        let (first, end) = (files[next].key.clone(), files[place].key.clone());
        last -= u32::try_from(place - next).unwrap();
        daemon.input(Input::RowsSeen(first, end));
    }
    assert_eq!(last, 0);
}

/// Before anything synced the account no files is not "none", and a group that isn't there is not done.
#[test]
fn files_that_are_not_known_yet_are_not_none() {
    let mut daemon = reviewing(
        vec![counted_in(IssueGroup::Unreadable, IssueSection::Fix, 2)],
        2,
    );
    let news = daemon.view().list.news.value.clone();
    daemon.issues_unknown = true;
    daemon.input(Input::IssuesChanged(id(1)));
    let view = daemon.view();
    assert_eq!(files_of(&view).len(), 2);
    assert_eq!(view.list.body, Service::ONEDRIVE.fill(issues::MORE_UNKNOWN));

    daemon.issues.clear();
    daemon.input(Input::IssuesChanged(id(1)));
    let view = daemon.view();
    assert!(view.list_rows.is_empty());
    assert!(!view.list.loading);
    assert_eq!(view.list.empty_title, "Not known yet");
    assert_eq!(
        view.list.empty_text,
        Service::ONEDRIVE.fill(issues::NOT_KNOWN)
    );
    assert_eq!(view.list.news.value, news, "nothing is said to be done");

    daemon.issues_unknown = false;
    daemon.input(Input::IssuesChanged(id(1)));
    assert_eq!(daemon.view().list.empty_title, "Everything syncs");
}

#[test]
fn a_page_that_cannot_be_read_offers_another_try() {
    let mut daemon = reviewing(
        vec![
            counted_in(IssueGroup::Unreadable, IssueSection::Fix, 3),
            counted_in(IssueGroup::RenameThere, IssueSection::Fix, 3),
        ],
        3,
    );
    daemon.list_error = Some(CallError::Refused(DaemonError::Failed(String::new())));
    daemon.input(Input::OpenRow("group Unreadable Fix".to_owned()));
    let view = daemon.view();
    let failed = view
        .list_rows
        .iter()
        .find(|row| row.kind == RowKind::Failed)
        .expect("the failure has its row");
    assert_eq!(failed.button.action, Some(Action::ReadAgain));
    let asked = daemon.calls.len();
    daemon.input(Input::Focused(true));
    assert!(
        !daemon.calls[asked..]
            .iter()
            .any(|call| matches!(call, Call::IssueItems(..))),
        "it is not asked for by itself"
    );
    daemon.list_error = None;
    daemon.input(Input::PressRow("failed".to_owned()));
    assert_eq!(files_of(&daemon.view()).len(), 3);
}

/// **Got it** is for the whole group as it was on screen, whether its files show or not: neither which of
/// them were read, nor how the times lie in their order, changes that. A file that joins later is told of
/// again.
#[test]
fn got_it_goes_as_far_as_what_was_shown() {
    let group = || counted_in(IssueGroup::ChangedInTrash, IssueSection::Fix, 5);
    let press = |daemon: &mut Daemon| {
        daemon.input(Input::PressRow("group ChangedInTrash Fix".to_owned()));
        daemon.last().clone()
    };
    let mut daemon = reviewing(vec![group()], 5);
    // The newest is neither the first nor the last, and further down than what was on screen.
    for (item, since) in daemon.items.iter_mut().zip([40, 10, 30, NOW, 20]) {
        item.since = since;
    }
    daemon.input(Input::IssuesChanged(id(1)));
    daemon.input(Input::RowsSeen(
        "section To fix".to_owned(),
        format!("file {}", id(2)),
    ));
    assert_eq!(
        press(&mut daemon),
        Call::DismissNotices(id(1), IssueGroup::ChangedInTrash, NOW)
    );
    // A second press while it runs is none.
    daemon.input(Input::PressRow("group ChangedInTrash Fix".to_owned()));
    assert_eq!(daemon.asked.len(), 1);
    assert!(daemon.view().list_rows[1].button.busy);
    daemon.issues.clear();
    daemon.answer(Ok(Reply::Done));
    let view = daemon.view();
    assert_eq!(view.list.empty_title, "Everything syncs");
    assert_eq!(
        view.list.news.value,
        as_here("files were changed as they went to the trash: done")
    );

    // Only its card was shown.
    let mut daemon = reviewing(
        vec![
            group(),
            counted_in(IssueGroup::Unreadable, IssueSection::Fix, 1),
        ],
        5,
    );
    assert_eq!(
        press(&mut daemon),
        Call::DismissNotices(id(1), IssueGroup::ChangedInTrash, NOW)
    );
}

#[test]
fn files_left_on_this_computer_need_nothing_until_another_joins() {
    let group = |news| IssueCount {
        news,
        ..counted_in(IssueGroup::OnlyHere, IssueSection::Fix, 2)
    };
    let mut daemon = reviewing(vec![group(true)], 2);
    assert_eq!(daemon.view().banners.rows.len(), 1);
    let button = daemon.view().list_rows[1].button.clone();
    assert_eq!(button.text, "Leave them here");
    daemon.input(Input::PressRow("group OnlyHere Fix".to_owned()));
    assert_eq!(
        daemon.last(),
        &Call::DismissIssues(id(1), IssueGroup::OnlyHere)
    );
    daemon.issues = vec![group(false)];
    daemon.answer(Ok(Reply::Done));
    let view = daemon.view();
    assert_eq!(view.list_rows[0].title, "Good to know");
    assert_eq!(view.list_rows[1].button, Button::default());
    assert_eq!(
        view.banners.rows,
        [] as [crate::accounts::view::BannerView; 0]
    );
}

#[test]
fn files_that_waited_too_long_are_tried_again() {
    let mut daemon = reviewing(vec![counted_in(IssueGroup::InUse, IssueSection::Fix, 1)], 1);
    let key = "group InUse Fix".to_owned();
    daemon.input(Input::PressRow(key.clone()));
    assert_eq!(daemon.last(), &Call::RetryIssues(id(1), IssueGroup::InUse));
    daemon.refuse(DaemonError::Busy(String::new()));
    assert_eq!(daemon.view().toast.text, STILL_WORKING);
    let serial = daemon.view().toast.serial;
    daemon.input(Input::ToastShown(serial));
    daemon.input(Input::PressRow(key));
    daemon.answer(Ok(Reply::Done));
    assert!(daemon.view().toast.text.contains("tries them again"));
}

#[test]
fn a_file_is_shown_its_details_open_and_are_copied() {
    let mut daemon = reviewing(
        vec![counted_in(IssueGroup::Unreadable, IssueSection::Fix, 2)],
        2,
    );
    let key = format!("file {}", id(1));
    daemon.input(Input::OpenRow(key.clone()));
    let view = daemon.view();
    assert_eq!(files_of(&view)[1].details, "detail 1");
    assert_eq!(files_of(&view)[0].details, "");
    daemon.input(Input::CopyRow(key.clone()));
    assert_eq!(daemon.view().toast.text, "", "it is not in the trash");
    daemon.input(Input::CopyRowDetails(key.clone()));
    assert!(
        daemon
            .effects
            .contains(&Effect::Copy("detail 1".to_owned()))
    );
    assert_eq!(daemon.view().toast.text, "Details copied");
    daemon.input(Input::ShowRow(key.clone()));
    daemon.input(Input::ShowRow(key));
    assert_eq!(
        daemon.count(&Call::ShowFile(id(1), "Notes/1.txt".to_owned())),
        1
    );
}

/// Such a file has both, and each button copies what stands beside it.
#[test]
fn a_file_in_the_trash_has_its_place_and_its_details_copied() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.issues = vec![counted_in(IssueGroup::ChangedInTrash, IssueSection::Fix, 1)];
    daemon.items = vec![IssueItem {
        trashed: Some("/srv/.Trash-1000/files/0.txt".to_owned()),
        ..issue(0)
    }];
    daemon.input(Input::IssuesChanged(id(1)));
    daemon.act(Action::ReviewFiles);
    let key = format!("file {}", daemon.items[0].id);
    daemon.input(Input::OpenRow(key.clone()));
    for (input, copied, said) in [
        (
            Input::CopyRow(key.clone()),
            "/srv/.Trash-1000/files/0.txt",
            "Path copied",
        ),
        (Input::CopyRowDetails(key), "detail 0", "Details copied"),
    ] {
        daemon.input(input);
        assert_eq!(
            daemon.effects.last(),
            Some(&Effect::Copy(copied.to_owned()))
        );
        let toast = daemon.view().toast;
        assert_eq!(toast.text, said);
        daemon.input(Input::ToastShown(toast.serial));
    }
}

#[test]
fn a_list_page_goes_back_and_goes_with_its_account() {
    let mut daemon = reviewing(Vec::new(), 0);
    assert_eq!(daemon.view().list.empty_title, "Everything syncs");
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Account);
    assert!(daemon.view().list_rows.is_empty());
    daemon.act(Action::ReviewFiles);
    daemon.accounts.clear();
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.screen(), Screen::Welcome);

    // The daemon comes back: the page is where it was, read anew.
    let mut daemon = reviewing(
        vec![counted_in(IssueGroup::Unreadable, IssueSection::Fix, 2)],
        2,
    );
    daemon.input(Input::Disconnected);
    assert_eq!(daemon.screen(), Screen::Loading);
    daemon.items.push(issue(2));
    daemon.connect();
    assert_eq!(daemon.screen(), Screen::Files);
    assert_eq!(files_of(&daemon.view()).len(), 3);
    assert_eq!(daemon.view().list.news.serial, 0, "nothing was done");
}

#[test]
fn everything_that_was_done_is_listed_and_new_entries_join() {
    let entry = |n: u64| ActivityEntry {
        id: n,
        at: NOW - 60,
        kind: ActivityKind::Downloaded,
        count: 1,
        name: Some(format!("{n}.txt")),
        folder: String::new(),
        moved_from: None,
        other_name: None,
        opened_by: None,
    };
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.activity = (1..=150).rev().map(entry).collect();
    daemon.act(Action::ShowActivity);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Activity);
    assert_eq!(view.list_rows.len(), 101);
    assert!(daemon.machine.follows_time());
    daemon.input(Input::RowsSeen("120".to_owned(), "80".to_owned()));
    assert_eq!(daemon.view().list_rows.len(), 150);
    daemon.activity.insert(0, entry(151));
    daemon.input(Input::ActivityChanged(id(1)));
    let view = daemon.view();
    assert_eq!(view.list_rows[0].key, "151");
    assert_eq!(view.list_rows.last().unwrap().key, "1");
    daemon.input(Input::ShowRow("7".to_owned()));
    assert_eq!(daemon.last(), &Call::ShowFile(id(1), "7.txt".to_owned()));
}

#[test]
fn a_banner_s_command_is_copied_and_its_news_is_read_once() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.issues = vec![IssueCount {
        news: true,
        ..counted_in(IssueGroup::LivePhoto, IssueSection::Info, 4)
    }];
    daemon.input(Input::IssuesChanged(id(1)));
    let view = daemon.view();
    assert_eq!(
        view.banners.rows[0].button.action,
        Some(Action::DismissPhotos)
    );
    assert_eq!(view.folder.files.action, Some(Action::ReviewFiles));
    daemon.act(Action::DismissPhotos);
    daemon.act(Action::DismissPhotos);
    assert_eq!(daemon.asked.len(), 1);
    assert!(daemon.view().banners.rows[0].button.busy);
    daemon.issues[0].news = false;
    daemon.answer(Ok(Reply::Done));
    assert_eq!(
        daemon.view().banners.rows,
        [] as [crate::accounts::view::BannerView; 0]
    );
    daemon.act(Action::CopyTrashCommand);
    assert!(
        !daemon
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::Copy(_))),
        "there is no command"
    );
}

// ---- The safety stop ----------------------------------------------------------------------

fn stop(n: u32, side: StopSide) -> SafetyStop {
    SafetyStop {
        id: id(n),
        side,
        reason: StopReason::Limit,
        count: 250,
        percent: 40,
        main_folder: None,
        limit_percent: 20,
        limit_files: 500,
        retention_days: Some(30),
        choices: vec![StopChoice::BringBack, StopChoice::ApplyDeletions],
        answered: false,
        online_only: None,
    }
}

/// On the safety page, with these stops.
fn stopped(stops: Vec<SafetyStop>) -> Daemon {
    let mut daemon = Daemon::syncing(AccountState::SafetyStop);
    daemon.stops = stops;
    daemon.stop_files = 250;
    assert_eq!(
        daemon.view().account.primary.action,
        Some(Action::ReviewStop)
    );
    daemon.act(Action::ReviewStop);
    assert_eq!(daemon.screen(), Screen::Stop);
    daemon
}

fn give(daemon: &mut Daemon, stop: u32, choice: &str) {
    daemon.input(Input::AnswerStop(id(stop), choice.to_owned()));
}

#[test]
fn a_stop_is_answered_and_the_other_side_is_asked_about_next() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local), stop(2, StopSide::Remote)]);
    let view = daemon.view().stop;
    assert_eq!(view.id, id(1));
    assert_eq!(view.note, "");
    assert_eq!(view.files.len(), 5);
    assert_eq!(view.all.text, "Review all 250");
    assert_eq!(view.cards[1].button.text, "Move to recycle bin");

    give(&mut daemon, 1, "applyDeletions");
    assert_eq!(
        daemon.last(),
        &Call::AnswerStop(id(1), id(1), StopChoice::ApplyDeletions)
    );
    let view = daemon.view().stop;
    assert!(view.held && view.cards[1].button.busy && !view.cards[0].button.busy);
    // Neither a second answer nor another one.
    give(&mut daemon, 1, "bringBack");
    assert_eq!(daemon.asked.len(), 1);

    daemon.stops.remove(0);
    daemon.answer(Ok(Reply::StopAnswer(StopAnswer::Ok)));
    let view = daemon.view();
    assert!(view.toast.text.contains("the OneDrive recycle bin"));
    assert_eq!(view.stop.id, id(2));
    assert_eq!(view.stop.note, stops::ONE_MORE);
    assert_eq!(view.stop.cards[1].button.text, as_here("Move to trash"));
    assert!(!view.stop.held);

    give(&mut daemon, 2, "bringBack");
    daemon.stops.clear();
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.answer(Ok(Reply::StopAnswer(StopAnswer::Ok)));
    assert_eq!(daemon.screen(), Screen::Account);
}

/// The next stop can be read before the daemon has replied to the answer.
#[test]
fn a_reply_that_comes_after_the_next_stop_does_not_lock_the_page() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local), stop(2, StopSide::Remote)]);
    give(&mut daemon, 1, "applyDeletions");
    daemon.stops.remove(0);
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view().stop;
    assert_eq!((view.id, view.note.as_str()), (id(2), ""));
    assert!(!view.held && !view.cards.iter().any(|card| card.button.busy));

    daemon.answer(Ok(Reply::StopAnswer(StopAnswer::Ok)));
    let view = daemon.view();
    assert!(view.toast.text.contains("recycle bin"), "what it did");
    assert_eq!(view.stop.note, stops::ONE_MORE);
    assert!(!view.stop.held);
    give(&mut daemon, 2, "bringBack");
    assert_eq!(
        daemon.last(),
        &Call::AnswerStop(id(1), id(2), StopChoice::BringBack)
    );
}

#[test]
fn a_late_reply_leaves_the_answer_to_the_next_stop_alone() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local), stop(2, StopSide::Remote)]);
    give(&mut daemon, 1, "applyDeletions");
    daemon.stops.remove(0);
    daemon.input(Input::AccountChanged(id(1)));
    give(&mut daemon, 2, "bringBack");
    daemon.answer_first(Ok(Reply::StopAnswer(StopAnswer::Changed)));
    let view = daemon.view();
    assert!(view.stop.held && view.stop.cards[0].button.busy);
    assert_eq!(view.stop.note, "");
    assert_eq!(
        view.toast.text,
        stops::EARLIER_NOT_DONE,
        "what became of the first"
    );
}

#[test]
fn an_answer_is_told_also_after_the_next_stop_was_answered() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local), stop(2, StopSide::Remote)]);
    give(&mut daemon, 1, "applyDeletions");
    daemon.stops.remove(0);
    daemon.input(Input::AccountChanged(id(1)));
    give(&mut daemon, 2, "bringBack");
    daemon.answer_first(Ok(Reply::StopAnswer(StopAnswer::Ok)));
    let view = daemon.view();
    assert!(view.toast.text.contains("recycle bin"));
    assert!(view.stop.held && view.stop.cards[0].button.busy);
    let first = view.toast.serial;
    daemon.stops.clear();
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.answer(Ok(Reply::StopAnswer(StopAnswer::Ok)));
    daemon.input(Input::ToastShown(first));
    assert_eq!(daemon.screen(), Screen::Account);
    let second = daemon.view().toast;
    assert!(!second.text.is_empty() && !second.waiting, "both were told");
}

/// The stops could not be read while the answer was on its way: that there is none left is what
/// the answer did.
#[test]
fn a_stop_that_could_not_be_read_before_the_reply_does_not_end_twice() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    give(&mut daemon, 1, "applyDeletions");
    daemon.list_error = Some(CallError::Refused(DaemonError::Failed(String::new())));
    daemon.input(Input::AccountChanged(id(1)));
    assert_eq!(daemon.view().stop.id, "");
    daemon.list_error = None;
    daemon.stops.clear();
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.answer(Ok(Reply::StopAnswer(StopAnswer::Ok)));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Account);
    assert!(view.toast.text.contains("recycle bin"));
    assert!(!view.toast.waiting, "nothing follows it");
}

#[test]
fn a_stop_that_is_gone_before_the_reply_says_what_the_answer_did() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    give(&mut daemon, 1, "applyDeletions");
    daemon.stops.clear();
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Stop);
    assert!(view.stop.held);
    assert_eq!(view.toast.text, "");
    daemon.answer(Ok(Reply::StopAnswer(StopAnswer::Ok)));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Account);
    assert!(view.toast.text.contains("recycle bin"));
}

/// The files the user decides about are those on the page, and no others.
#[test]
fn an_answer_to_another_stop_is_not_sent() {
    let mut daemon = stopped(vec![stop(1, StopSide::Remote)]);
    give(&mut daemon, 2, "applyDeletions");
    give(&mut daemon, 1, "keepHere");
    give(&mut daemon, 1, "");
    assert_eq!(daemon.asked, []);

    // The stop became another one while the user read.
    daemon.stops = vec![stop(2, StopSide::Remote)];
    daemon.input(Input::AccountChanged(id(1)));
    assert_eq!(daemon.view().stop.note, stops::CHANGED);
    give(&mut daemon, 1, "applyDeletions");
    assert_eq!(daemon.asked, []);

    // The page is not on screen.
    daemon.act(Action::ReviewStopFiles);
    give(&mut daemon, 2, "applyDeletions");
    assert_eq!(daemon.asked, []);
}

#[test]
fn every_answer_that_did_not_count_says_so() {
    let refused = |error| Err(CallError::Refused(error));
    for (answer, note) in [
        (Ok(Reply::StopAnswer(StopAnswer::Changed)), stops::CHANGED),
        (
            Ok(Reply::StopAnswer(StopAnswer::NotOffered)),
            stops::NOT_OFFERED,
        ),
        (Ok(Reply::StopAnswer(StopAnswer::Unknown)), stops::UNCLEAR),
        (Err(CallError::Unsupported), stops::UNCLEAR),
        (
            refused(DaemonError::UnknownStop(String::new())),
            stops::CHANGED,
        ),
        (refused(DaemonError::Busy(String::new())), STILL_WORKING),
        (refused(DaemonError::Failed(String::new())), stops::NOT_DONE),
        (refused(DaemonError::NotAllowed(String::new())), ""),
    ] {
        let mut daemon = stopped(vec![stop(1, StopSide::Remote)]);
        give(&mut daemon, 1, "applyDeletions");
        daemon.answer(answer);
        let view = daemon.view();
        assert_eq!(view.stop.note, note);
        assert!(!view.stop.held, "it can be answered again");
        assert_eq!(view.toast.text, "");
        assert_eq!(view.dialog.kind == DialogKind::Refused, note.is_empty());
    }
}

/// A stop keeps its number over a restart, so its page stays; one the daemon has not looked for yet is
/// not said to have ended.
#[test]
fn a_stop_stays_on_the_page_over_a_restart() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    let before = daemon.view().stop;
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(daemon.screen(), Screen::Stop);
    assert_eq!(daemon.view().stop, before);
    assert_eq!(daemon.view().toast.text, "");

    daemon.input(Input::Disconnected);
    daemon.stops.clear();
    daemon.connect();
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.view().toast.text, "");
}

/// The stop on the page is answered, and the daemon carries that out.
fn answered(daemon: &mut Daemon) {
    give(daemon, 1, "bringBack");
    daemon.stops[0].answered = true;
    daemon.stops[0].choices.clear();
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.answer(Ok(Reply::StopAnswer(StopAnswer::Ok)));
    let view = daemon.view();
    assert_eq!(
        view.screen,
        Screen::Stop,
        "it stays though the state is another"
    );
    assert_eq!(view.stop.title, "Your answer is being carried out");
    assert!(view.stop.answered && view.stop.held);
    assert!(view.stop.cards.is_empty() && view.stop.files.is_empty());
    assert_eq!(view.stop.check, Button::default());
    assert_eq!(view.stop.note, "");
}

/// It stays until it is carried out, which only the progress tells, and that comes all the time.
#[test]
fn an_answered_stop_stays_until_it_is_carried_out() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    let reads = |daemon: &Daemon| {
        daemon
            .calls
            .iter()
            .filter(|call| matches!(call, Call::Stops(_)))
            .count()
    };
    let waits = |daemon: &Daemon| {
        daemon
            .effects
            .iter()
            .filter(|effect| matches!(effect, Effect::Wait(Timer::StopRest, _)))
            .count()
    };
    // While it waits for the user the progress says nothing about it.
    daemon.input(Input::ProgressChanged(id(1)));
    assert_eq!(waits(&daemon), 0);

    // Once by itself: the signal can have come before the answer was read.
    answered(&mut daemon);
    assert_eq!(waits(&daemon), 1);
    let before = reads(&daemon);
    for _ in 0..50 {
        daemon.input(Input::ProgressChanged(id(1)));
    }
    assert_eq!((reads(&daemon), waits(&daemon)), (before, 1));
    daemon.input(Input::Elapsed(Timer::StopRest));
    assert_eq!(reads(&daemon), before + 1);
    assert_eq!(daemon.screen(), Screen::Stop);
    assert_eq!(
        waits(&daemon),
        1,
        "without a signal it is not asked for ever"
    );

    let toast = daemon.view().toast.serial;
    daemon.stops.clear();
    daemon.input(Input::ProgressChanged(id(1)));
    daemon.input(Input::Elapsed(Timer::StopRest));
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(
        daemon.view().toast.serial,
        toast,
        "the answer was told before"
    );
    // Late ones do nothing.
    daemon.input(Input::Elapsed(Timer::StopRest));
}

/// It was carried out while the first read after the answer was on its way: no signal follows.
#[test]
fn an_answered_stop_that_was_done_at_once_goes_without_a_signal() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    answered(&mut daemon);
    daemon.stops.clear();
    daemon.input(Input::Elapsed(Timer::StopRest));
    assert_eq!(daemon.screen(), Screen::Account);
}

/// Paused elsewhere: no stop is listed while nothing syncs the account, though it still waits for an answer.
#[test]
fn a_pause_does_not_say_that_a_stop_is_settled() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    daemon.stops.clear();
    daemon.becomes(AccountState::Paused);
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(
        daemon.view().toast.text,
        "Syncing doesn't wait for this answer now. If it is still needed, Asya Drive asks again."
    );
    // It is there again with the sync, and can be answered.
    daemon.stops = vec![stop(1, StopSide::Local)];
    daemon.becomes(AccountState::SafetyStop);
    daemon.act(Action::ReviewStop);
    let view = daemon.view().stop;
    assert!(!view.held && view.cards.len() == 2);
}

/// Another window or the command line answered it, and the files are open.
#[test]
fn a_stop_that_is_answered_elsewhere_asks_nothing_any_more() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    daemon.act(Action::ReviewStopFiles);
    assert_eq!(daemon.screen(), Screen::StopFiles);
    daemon.stops[0].answered = true;
    daemon.stops[0].choices.clear();
    daemon.input(Input::AccountChanged(id(1)));
    assert_eq!(daemon.screen(), Screen::Stop);
    assert!(daemon.view().stop.answered);
    give(&mut daemon, 1, "bringBack");
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    // One that still waits for the user comes first.
    daemon.stops.push(stop(2, StopSide::Remote));
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view().stop;
    assert_eq!(view.id, id(2));
    assert!(!view.held && !view.answered);
    assert_eq!(view.note, stops::ONE_MORE);
}

/// The daemon kept running: what the lost connection left open is known again.
#[test]
fn an_answer_that_holds_after_a_lost_connection_shows() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    give(&mut daemon, 1, "bringBack");
    daemon.input(Input::Disconnected);
    daemon.asked.clear();
    daemon.stops[0].answered = true;
    daemon.stops[0].choices.clear();
    daemon.connect();
    let view = daemon.view().stop;
    assert!(view.answered);
    assert_eq!(view.note, "");
    // The engine starts anew and lost it: the user is asked again.
    daemon.stops = vec![stop(1, StopSide::Local)];
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view().stop;
    assert!(!view.held && view.cards.len() == 2);
    assert_eq!(view.note, stops::UNCLEAR);
}

/// The folder or the record can't be used: that comes first, whatever the list of stops says.
#[test]
fn a_problem_of_the_folder_or_the_record_comes_before_the_stop() {
    for state in [
        AccountState::FolderProblem,
        AccountState::Database,
        AccountState::DatabaseNewer,
    ] {
        let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
        daemon.becomes(state);
        assert_eq!(daemon.screen(), Screen::Account, "{state:?}");
        assert_eq!(daemon.view().toast.text, "", "{state:?}");
    }
}

/// The answer was taken and the daemon restarted before it was carried out: the stop comes back, and takes
/// another answer.
#[test]
fn a_stop_that_was_answered_before_a_restart_can_be_answered_again() {
    let mut daemon = stopped(vec![stop(1, StopSide::Local)]);
    answered(&mut daemon);
    daemon.input(Input::Disconnected);
    daemon.stops = vec![stop(1, StopSide::Local)];
    daemon.connect();
    let view = daemon.view().stop;
    assert_eq!(view.id, id(1));
    assert!(!view.held);
    assert_eq!(view.note, stops::UNCLEAR);
    give(&mut daemon, 1, "bringBack");
    assert_eq!(
        daemon.last(),
        &Call::AnswerStop(id(1), id(1), StopChoice::BringBack)
    );
}

#[test]
fn a_stop_that_ended_or_cannot_be_read_says_so() {
    let mut daemon = stopped(vec![stop(1, StopSide::Remote)]);
    daemon.stops.clear();
    daemon.input(Input::AccountChanged(id(1)));
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.view().toast.text, stops::ENDED);

    let mut daemon = stopped(vec![stop(1, StopSide::Remote)]);
    daemon.list_error = Some(CallError::Refused(DaemonError::Failed(String::new())));
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view().stop;
    assert!(view.id.is_empty() && view.cards.is_empty() && !view.loading);
    assert_eq!(view.check.action, Some(Action::ReadAgain));
    daemon.list_error = None;
    daemon.act(Action::ReadAgain);
    assert_eq!(daemon.view().stop.id, id(1));
}

#[test]
fn an_answer_the_daemon_went_away_with_is_not_called_done() {
    let mut daemon = stopped(vec![stop(1, StopSide::Remote)]);
    give(&mut daemon, 1, "applyDeletions");
    daemon.input(Input::Disconnected);
    daemon.asked.clear();
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Stop);
    assert_eq!(view.stop.note, stops::UNCLEAR);
    assert!(!view.stop.held);
}

#[test]
fn all_the_files_of_a_stop_are_listed_and_sorted() {
    let mut daemon = stopped(vec![stop(1, StopSide::Remote)]);
    daemon.act(Action::ReviewStopFiles);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::StopFiles);
    assert_eq!(view.list_rows.len(), 101);
    assert_eq!(view.list.sorted, 0);
    daemon.act(Action::SortBySize);
    assert_eq!(daemon.view().list.sorted, 2);
    assert!(daemon.calls.contains(&Call::StopFiles(
        id(1),
        id(1),
        StopSort::Size,
        Cursor::Start
    )));
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Stop);
    // Another stop takes its files off the screen: they are not what is decided about any more.
    daemon.act(Action::ReviewStopFiles);
    daemon.stops = vec![stop(2, StopSide::Remote)];
    daemon.input(Input::AccountChanged(id(1)));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Stop);
    assert_eq!(view.stop.note, stops::CHANGED);
}

// ---- Busy, and not offered any more ---------------------------------------------------------

#[test]
fn another_folder_is_named_for_a_new_drive() {
    let mut daemon = Daemon::syncing(AccountState::DriveReplaced);
    daemon.act(Action::AdoptDrive);
    daemon.refuse(DaemonError::Failed("the folder was copied".to_owned()));
    let dialog = daemon.dialog();
    assert_eq!(dialog.title, "Choose the folder to go on with");
    assert!(dialog.details.contains("the folder was copied"));
    daemon.act(Action::LocateFolder);
    assert!(matches!(
        daemon.effects.last(),
        Some(Effect::ChooseFolder(_))
    ));
    daemon.input(Input::FolderChosen(Choice::Folder(FOLDER.to_owned())));
    assert_eq!(
        daemon.last(),
        &Call::CheckForDrive(id(1), FOLDER.to_owned())
    );
    daemon.answer(Ok(Reply::Check(Box::new(usable(FolderCheckResult::Holds)))));
    assert!(daemon.dialog().careful);
    daemon.confirm();
    assert_eq!(daemon.last(), &Call::AdoptIn(id(1), TOKEN.to_owned()));
    // The drive was replaced once more: the user is asked about that one.
    daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
        check: Some(usable(FolderCheckResult::Holds)),
        ..answer(SetupResult::Changed)
    }))));
    assert_eq!(
        daemon.dialog().title,
        "Sync this folder with the new OneDrive?"
    );
    daemon.confirm();
    daemon.accounts[0].state = AccountState::GettingReady;
    daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::Ok)))));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

// ---- What a service is called (DESIGN §18.9) ---------------------------------------------

/// Connected, with a synced account of `provider`, on whose folder nothing says "OneDrive".
fn of_provider(provider: &str) -> Daemon {
    let mut daemon = Daemon::new(vec![AccountSummary {
        provider: provider.to_owned(),
        kind: AccountKind::Unknown,
        setup_finished: true,
        ..summary(1, AccountState::UpToDate)
    }]);
    daemon.path = Some("/home/alex/Cloud".to_owned());
    daemon.check = Some(FolderCheck {
        path: daemon.path.clone(),
        files: Some(3),
        ..usable(FolderCheckResult::Holds)
    });
    daemon.connect();
    daemon
}

/// Nothing the window shows, reads out or copies is about Microsoft's service.
fn names_no_onedrive(daemon: &Daemon, at: &str) {
    let view = View {
        // What accounts can be added of is said only where the page is about none in particular.
        services: ServicesView::default(),
        ..daemon.view()
    };
    let said = format!("{view:?}{:?}", daemon.effects);
    for wrong in ["OneDrive", "Microsoft", "recycle bin"] {
        let near = said.find(wrong).map(|found| {
            said.chars()
                .skip(said[..found].chars().count().saturating_sub(80))
                .take(200)
                .collect::<String>()
        });
        assert_eq!(near, None, "{at}");
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "one row for each thing it can say")]
fn an_account_of_another_service_never_hears_of_onedrive() {
    for provider in ["google", "something_new"] {
        let mut daemon = of_provider(provider);
        names_no_onedrive(&daemon, "up to date");

        for state in [
            AccountState::SetupNotFinished,
            AccountState::SignedOut,
            AccountState::KeyringLocked,
            AccountState::SecretStoreMissing,
            AccountState::NoDefaultKeyring,
            AccountState::DriveReplaced,
            AccountState::SafetyStop,
            AccountState::DatabaseNewer,
            AccountState::Database,
            AccountState::SetupAgain,
            AccountState::DiskFull,
            AccountState::Paused,
            AccountState::Offline,
            AccountState::Metered,
            AccountState::Syncing,
            AccountState::Unknown,
        ] {
            daemon.becomes(state);
            names_no_onedrive(&daemon, &format!("{provider}: {state:?}"));
        }
        for reason in [
            StatusReason::Ended,
            StatusReason::AccountMismatch,
            StatusReason::Missing,
            StatusReason::AdminConsentRequired,
            StatusReason::BlockedByPolicy,
            StatusReason::PermissionsNotGranted,
            StatusReason::ClientRefused,
            StatusReason::Unknown,
        ] {
            daemon.reason = Some(reason);
            daemon.becomes(AccountState::SignedOut);
            names_no_onedrive(&daemon, &format!("{provider}: {reason:?}"));
        }
        daemon.reason = None;
        for problem in [
            FolderProblem::Missing,
            FolderProblem::DiskNotConnected,
            FolderProblem::Replaced,
            FolderProblem::OtherTime,
            FolderProblem::Emptied,
            FolderProblem::Unmarked,
            FolderProblem::OthersCanWrite,
            FolderProblem::Unreadable,
            FolderProblem::ReadOnly,
            FolderProblem::Unknown,
        ] {
            daemon.facts.folder_problem = Some(problem);
            daemon.becomes(AccountState::FolderProblem);
            names_no_onedrive(&daemon, &format!("{provider}: {problem:?}"));
        }
        for problem in [
            TreeProblem::Offline,
            TreeProblem::Throttled,
            TreeProblem::Provider,
            TreeProblem::DriveNotFound,
            TreeProblem::ChangesUnreadable,
            TreeProblem::ListedTooOften,
            TreeProblem::Unknown,
        ] {
            daemon.facts.problem = Some(problem);
            daemon.becomes(AccountState::Waiting);
            names_no_onedrive(&daemon, &format!("{provider}: {problem:?}"));
        }
        for phase in [Phase::Listing, Phase::Scanning, Phase::Comparing] {
            daemon.facts.phase = Some(phase);
            daemon.becomes(AccountState::GettingReady);
            names_no_onedrive(&daemon, &format!("{provider}: {phase:?}"));
        }
        for level in [
            StorageLevel::NearlyFull,
            StorageLevel::Full,
            StorageLevel::Over,
            StorageLevel::NoLimit,
        ] {
            daemon.storage.level = level;
            daemon.input(Input::CheckAccount(id(1)));
            daemon.becomes(AccountState::UpToDate);
            names_no_onedrive(&daemon, &format!("{provider}: {level:?}"));
        }
    }
}

#[test]
#[allow(clippy::too_many_lines, reason = "one row for each thing it can say")]
fn the_dialogs_and_lists_of_another_service_never_name_onedrive() {
    for provider in ["google", "something_new"] {
        // The ways out of a folder's problem, and both ways.
        let mut daemon = of_provider(provider);
        daemon.act(Action::SyncBothWays);
        assert_eq!(daemon.dialog().kind, DialogKind::Folder);
        names_no_onedrive(&daemon, "both ways");
        daemon.act(Action::CloseDialog);
        for problem in [FolderProblem::Missing, FolderProblem::Emptied] {
            daemon.facts.folder_problem = Some(problem);
            daemon.becomes(AccountState::FolderProblem);
            daemon.act(Action::DownloadAgain);
            assert_eq!(daemon.dialog().kind, DialogKind::Folder);
            names_no_onedrive(&daemon, "download again");
            daemon.confirm();
            daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
                details: Some("made up".to_owned()),
                ..answer(SetupResult::Failed)
            }))));
            names_no_onedrive(&daemon, "download again failed");
            daemon.act(Action::CloseDialog);
        }
        daemon.becomes(AccountState::DriveReplaced);
        daemon.act(Action::AdoptDrive);
        daemon.answer(Ok(Reply::Adoption(DriveAdoption {
            files: 1204,
            excluded_folders: 2,
            drive_token: TOKEN.to_owned(),
            drive: None,
        })));
        assert!(daemon.dialog().title.starts_with("Sync with the new "));
        names_no_onedrive(&daemon, "new drive");
        daemon.confirm();
        daemon.accounts[0].state = AccountState::UpToDate;
        daemon.answer(Ok(Reply::Adopted(AdoptResult::Ok)));
        assert!(
            daemon
                .view()
                .toast
                .text
                .starts_with("Syncing with the new ")
        );
        names_no_onedrive(&daemon, "new drive taken");

        // Signing out, and signing in again when that fails.
        daemon.settings(tabs::ACCOUNTS);
        names_no_onedrive(&daemon, "settings");
        let row = daemon.view().rows[0].clone();
        let google = provider == "google";
        assert_eq!((row.changes_client, row.google_client), (google, google));
        daemon.input(Input::ChangeClientId(id(1)));
        if google {
            assert_eq!(daemon.dialog().kind, DialogKind::GoogleClient);
            names_no_onedrive(&daemon, "changing the client");
            daemon.act(Action::CloseDialog);
        } else {
            assert_eq!(daemon.dialog().kind, DialogKind::None, "it has none");
        }
        daemon.input(Input::AskSignOut(id(1)));
        assert_eq!(daemon.dialog().kind, DialogKind::SignOut);
        names_no_onedrive(&daemon, "sign out");
        daemon.act(Action::CloseDialog);

        let mut daemon = of_provider(provider);
        daemon.becomes(AccountState::SignedOut);
        daemon.act(Action::SignIn);
        daemon.answer(Ok(Reply::Started(id(100))));
        names_no_onedrive(&daemon, "signing in");
        daemon.step(failed(codes::ADMIN_CONSENT_REQUIRED));
        assert_eq!(daemon.dialog().kind, DialogKind::SignIn);
        names_no_onedrive(&daemon, "sign-in failed");

        // Everything that does not sync, everything that was done, and either side's stop.
        let mut daemon = of_provider(provider);
        daemon.issues = [
            IssueGroup::RenameThere,
            IssueGroup::OnlyHere,
            IssueGroup::Refused,
            IssueGroup::ChangedInTrash,
            IssueGroup::Quota,
            IssueGroup::NotSupported,
        ]
        .map(|group| counted_in(group, IssueSection::Fix, 2))
        .to_vec();
        daemon.items = (0..2).map(issue).collect();
        daemon.input(Input::IssuesChanged(id(1)));
        names_no_onedrive(&daemon, "banners");
        daemon.act(Action::ReviewFiles);
        assert_eq!(daemon.screen(), Screen::Files);
        names_no_onedrive(&daemon, "files");

        for side in [StopSide::Local, StopSide::Remote] {
            let mut daemon = of_provider(provider);
            daemon.stops = vec![stop(1, side)];
            daemon.stop_files = 250;
            daemon.becomes(AccountState::SafetyStop);
            daemon.act(Action::ReviewStop);
            assert_eq!(daemon.screen(), Screen::Stop);
            names_no_onedrive(&daemon, "stop");
            give(&mut daemon, 1, "applyDeletions");
            daemon.stops.clear();
            daemon.answer(Ok(Reply::StopAnswer(StopAnswer::Ok)));
            assert_ne!(daemon.view().toast.text, "");
            names_no_onedrive(&daemon, "stop answered");
        }
    }
}

/// The window can add an account of `OneDrive` and of nothing else yet, and says so to nobody.
#[test]
fn what_is_about_no_account_offers_only_what_can_be_added() {
    let mut daemon = Daemon::with(0);
    daemon.act(Action::AddAccount);
    let view = daemon.view();
    assert_eq!(view.sign_in.title, "Sign in to OneDrive");
    assert!(view.sign_in.body.contains("on Microsoft's own page"));
    // The type of a part of the view has the name in it too.
    let said = format!("{view:?}").replace("GoogleView", "");
    assert!(!said.contains("Google"), "{said}");
}

/// The Folder step says what the folder is for, and then what syncing does to it.
#[test]
fn the_folder_step_names_the_service_of_its_account() {
    for (provider, about, deleted) in [
        (
            "onedrive",
            "Asya Drive keeps a copy of your OneDrive in this folder.",
            "goes to the OneDrive recycle bin",
        ),
        (
            "google",
            "Asya Drive keeps a copy of your Google Drive in this folder.",
            "goes to the trash on Google Drive",
        ),
        (
            "something_new",
            "Asya Drive keeps a copy of your cloud drive in this folder.",
            "goes to its trash",
        ),
    ] {
        let mut daemon = Daemon::new(vec![AccountSummary {
            provider: provider.to_owned(),
            ..summary(1, AccountState::SetupNotFinished)
        }]);
        daemon.connect();
        daemon.act(Action::ContinueSetup);
        let setup = daemon.view().setup;
        assert_eq!(setup.about, about);
        assert!(setup.note.contains(deleted), "{}", setup.note);
    }
}

/// Nothing here reaches the drive before the user has read what that means and said yes.
#[test]
fn both_ways_is_asked_for_and_only_then_sent() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    assert_eq!(
        daemon.view().folder.both_ways.action,
        Some(Action::SyncBothWays)
    );
    daemon.act(Action::SyncBothWays);
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    let dialog = daemon.dialog();
    assert!(dialog.careful && dialog.body.contains("deleted on OneDrive too"));
    daemon.act(Action::CloseDialog);
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    daemon.act(Action::SyncBothWays);
    daemon.confirm();
    assert_eq!(daemon.last(), &Call::SyncBothWays(id(1)));
    daemon.refuse(DaemonError::Busy(String::new()));
    assert_eq!(daemon.dialog().body, STILL_WORKING);
    daemon.act(Action::CloseDialog);
    daemon.act(Action::SyncBothWays);
    daemon.confirm();
    daemon.two_way = true;
    daemon.answer(Ok(Reply::Done));
    let view = daemon.view();
    assert_eq!(view.toast.text, "Syncing both ways");
    assert_eq!(view.folder.note, "");
    daemon.act(Action::SyncBothWays);
    assert_eq!(
        daemon.dialog().kind,
        DialogKind::None,
        "there is nothing to ask"
    );
}

/// The user may have gone on to another account while a setup starts.
#[test]
fn an_answer_about_one_setup_leaves_the_step_of_another_alone() {
    for refused in [false, true] {
        let mut daemon = Daemon::with(2);
        daemon.input(Input::Show(id(1)));
        daemon.act(Action::ContinueSetup);
        daemon.act(Action::ToFolders);
        daemon.act(Action::StartSyncing);
        assert_eq!(
            daemon.last(),
            &Call::FinishSetup(id(1), TOKEN.to_owned(), Vec::new())
        );
        daemon.input(Input::Show(id(2)));
        daemon.act(Action::ContinueSetup);
        daemon.act(Action::ToFolders);
        daemon.act(Action::StartSyncing);
        assert_eq!(
            daemon.last(),
            &Call::FinishSetup(id(2), TOKEN.to_owned(), Vec::new())
        );
        daemon.answer_first(if refused {
            Err(CallError::Refused(DaemonError::NotAllowed(String::new())))
        } else {
            Ok(Reply::Setup(Box::new(answer(SetupResult::NotOffered))))
        });
        let view = daemon.view();
        assert_eq!(view.screen, Screen::Choose);
        assert!(view.setup.who.contains("user2@example.com"));
        assert!(view.choose.primary.busy, "its own call still runs");
        assert_eq!(view.toast.text, "");
    }
}

#[test]
fn a_busy_daemon_and_a_way_out_that_is_gone_have_their_words() {
    let mut daemon = broken(FolderProblem::Missing);
    daemon.act(Action::DownloadAgain);
    daemon.confirm();
    daemon.refuse(DaemonError::Busy(String::new()));
    assert_eq!(daemon.dialog().body, STILL_WORKING);
    daemon.act(Action::CloseDialog);
    daemon.act(Action::DownloadAgain);
    daemon.confirm();
    daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::NotOffered)))));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.view().toast.text, NOT_OFFERED);

    let mut daemon = Daemon::choosing();
    daemon.act(Action::ToFolders);
    daemon.act(Action::StartSyncing);
    daemon.refuse(DaemonError::Busy(String::new()));
    let choose = daemon.view().choose;
    assert_eq!(choose.note.text, STILL_WORKING);
    assert!(choose.can_apply, "the check still holds");
    assert_eq!(choose.details, "");
}

#[test]
fn the_folder_step_says_what_deleting_does() {
    let note = Daemon::choosing().view().setup.note;
    assert!(note.contains("deleted on OneDrive too") && note.contains("recycle bin"));
}

// ---- The settings of Asya Drive ------------------------------------------------------------

/// Every wait for the desktop's answer that was started.
fn login_waits(daemon: &Daemon) -> usize {
    daemon
        .effects
        .iter()
        .filter(|effect| matches!(effect, Effect::Wait(Timer::Login(_), _)))
        .count()
}

#[test]
fn settings_open_on_the_first_tab_and_no_tab_is_past_the_last() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::OpenSettings);
    let view = daemon.view();
    assert_eq!(view.tab, tabs::GENERAL);
    assert!(view.settings.known);
    assert_eq!(view.settings.trouble, "");
    assert_eq!(view.settings.appearance, Some(ColourChoice::FollowSystem));
    daemon.input(Input::Tab(99));
    assert_eq!(daemon.view().tab, tabs::ABOUT);
}

#[test]
fn a_switch_moves_at_once_and_the_last_choice_is_sent_last() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::GENERAL);
    let shown = |daemon: &Daemon| daemon.view().settings.tray.on;
    daemon.input(Input::Switch(Switch::Tray, false));
    assert_eq!(shown(&daemon), Some(false));
    assert_eq!(daemon.last(), &Call::SetTray(false));
    // Twice more while the daemon saves: only where it ends is sent, and only if it differs.
    daemon.input(Input::Switch(Switch::Tray, true));
    daemon.input(Input::Switch(Switch::Tray, false));
    daemon.input(Input::Switch(Switch::Tray, true));
    assert_eq!(shown(&daemon), Some(true));
    assert_eq!(daemon.asked.len(), 1);
    daemon.preferences.show_tray = false;
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.last(), &Call::SetTray(true));
    assert_eq!(shown(&daemon), Some(true));
    daemon.preferences.show_tray = true;
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.asked, []);
    assert_eq!(shown(&daemon), Some(true));

    daemon.input(Input::Switch(Switch::Metered, false));
    daemon.input(Input::Switch(Switch::Metered, true));
    daemon.input(Input::Switch(Switch::Metered, false));
    daemon.preferences.pause_on_metered = false;
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.asked, [], "it is so already");
    assert_eq!(daemon.view().settings.metered.on, Some(false));
}

#[test]
fn a_setting_that_was_not_saved_goes_back_and_says_so() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::SYNC);
    daemon.input(Input::Switch(Switch::Metered, false));
    daemon.input(Input::Switch(Switch::Metered, true));
    daemon.input(Input::Switch(Switch::Metered, false));
    daemon.refuse(DaemonError::Failed("the disk is full".to_owned()));
    let view = daemon.view();
    assert_eq!(view.settings.metered.on, Some(true));
    assert_eq!(
        view.toast.text,
        "Asya Drive couldn't save this setting. Try again."
    );
    assert_eq!(daemon.asked, []);
}

#[test]
fn the_settings_are_read_again_when_they_change() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::GENERAL);
    daemon.preferences.appearance = Appearance::Dark;
    daemon.preferences.start_at_login.on = None;
    assert_eq!(daemon.view().appearance, ColourChoice::FollowSystem);
    daemon.input(Input::SettingsChanged);
    let view = daemon.view();
    assert_eq!(view.appearance, ColourChoice::Dark);
    assert_eq!(view.settings.login.on, None, "not known is not off");
    assert_ne!(view.settings.login.line, "");
}

#[test]
fn the_appearance_changes_the_window_at_once_and_outlives_the_daemon() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::GENERAL);
    daemon.input(Input::ChooseAppearance(ColourChoice::Dark));
    assert_eq!(daemon.last(), &Call::SetAppearance(Appearance::Dark));
    daemon.input(Input::ChooseAppearance(ColourChoice::Dark));
    assert_eq!(daemon.asked.len(), 1, "it is that already");
    assert_eq!(daemon.view().appearance, ColourChoice::Dark);
    assert_eq!(daemon.view().settings.appearance, Some(ColourChoice::Dark));
    daemon.preferences.appearance = Appearance::Dark;
    daemon.answer(Ok(Reply::Done));
    daemon.input(Input::Disconnected);
    assert_eq!(daemon.view().appearance, ColourChoice::Dark);
    assert!(!daemon.view().settings.known);

    // One of a newer daemon: none of the rows, and the window stays as it is.
    daemon.preferences.appearance = Appearance::Unknown;
    daemon.connect();
    assert_eq!(daemon.view().settings.appearance, None);
    assert_eq!(daemon.view().appearance, ColourChoice::Dark);

    let machine = Machine::new(None).with_look(ColourChoice::Light);
    assert_eq!(machine.view(&clock()).appearance, ColourChoice::Light);
}

#[test]
fn settings_that_cannot_be_read_are_not_shown_as_off() {
    for (error, details) in [
        (
            CallError::Refused(DaemonError::Failed("made up".to_owned())),
            "Asya Drive error: settings_unavailable\nmade up",
        ),
        (CallError::Unsupported, "Asya Drive error: unsupported\n"),
    ] {
        let mut daemon = Daemon::with(1);
        daemon.settings_error = Some(error);
        daemon.input(Input::SettingsChanged);
        daemon.settings(tabs::GENERAL);
        let settings = daemon.view().settings;
        assert!(!settings.known);
        assert_ne!(settings.trouble, "");
        assert!(settings.details.starts_with(details), "{details}");
        daemon.effects.clear();
        daemon.act(Action::CopyDetails);
        assert_eq!(daemon.effects, [Effect::Copy(settings.details)]);
        // Nothing is changed that nobody sees.
        daemon.input(Input::Switch(Switch::Tray, false));
        daemon.input(Input::Switch(Switch::Login, false));
        daemon.input(Input::ChooseAppearance(ColourChoice::Dark));
        assert_eq!(daemon.asked, []);

        daemon.settings_error = None;
        assert_eq!(settings.retry.action, Some(Action::ReadSettings));
        daemon.act(Action::ReadSettings);
        assert!(daemon.view().settings.known);
    }
}

#[test]
fn starting_at_login_waits_for_the_desktop() {
    let mut daemon = Daemon::with(1);
    daemon.preferences.start_at_login.on = Some(false);
    daemon.input(Input::SettingsChanged);
    daemon.settings(tabs::GENERAL);
    let login = |daemon: &Daemon| daemon.view().settings.login;
    daemon.input(Input::Switch(Switch::Login, true));
    assert_eq!(daemon.last(), &Call::SetLogin(true));
    assert_eq!(login(&daemon).on, Some(false), "where it was");
    assert!(login(&daemon).busy);
    assert_eq!(login(&daemon).line, "");
    daemon.input(Input::Switch(Switch::Login, true));
    assert_eq!(daemon.asked.len(), 1, "it is being asked");

    let asking = StartAtLogin {
        on: Some(false),
        answer: Some(LoginAnswer::Asking),
        details: None,
    };
    daemon.preferences.start_at_login = asking.clone();
    daemon.answer(Ok(Reply::Login(asking)));
    assert!(login(&daemon).busy);
    assert_eq!(login_waits(&daemon), 1, "one wait for the whole question");
    daemon.pass(Duration::from_secs(2));
    assert!(login(&daemon).line.starts_with("Waiting for your desktop"));

    // What the user answered there comes as a change.
    daemon.preferences.start_at_login = StartAtLogin {
        on: Some(true),
        ..StartAtLogin::default()
    };
    daemon.input(Input::SettingsChanged);
    assert_eq!(login(&daemon).on, Some(true));
    assert!(!login(&daemon).busy);
    assert_eq!(login(&daemon).line, "");
}

#[test]
fn a_wait_that_is_over_says_nothing_about_the_next_one() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::GENERAL);
    let done = StartAtLogin {
        on: Some(false),
        ..StartAtLogin::default()
    };
    daemon.input(Input::Switch(Switch::Login, false));
    daemon.answer(Ok(Reply::Login(done)));
    let first = daemon
        .effects
        .iter()
        .find_map(|effect| match effect {
            Effect::Wait(timer @ Timer::Login(_), _) => Some(timer.clone()),
            _ => None,
        })
        .unwrap();
    daemon.input(Input::Switch(Switch::Login, true));
    daemon.input(Input::Elapsed(first));
    assert_eq!(daemon.view().settings.login.line, "");
}

#[test]
fn starting_at_login_that_failed_is_tried_again_as_it_was_asked() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::GENERAL);
    daemon.input(Input::Switch(Switch::Login, false));
    daemon.refuse(DaemonError::Failed("made up".to_owned()));
    let login = daemon.view().settings.login;
    assert_eq!(login.on, Some(true), "where it was");
    assert!(login.warning && login.details.contains("made up"));
    daemon.effects.clear();
    daemon.act(Action::CopyDetails);
    assert_eq!(daemon.effects, [Effect::Copy(login.details)]);
    daemon.act(Action::RetryLogin);
    assert_eq!(daemon.last(), &Call::SetLogin(false));
    assert_eq!(daemon.view().settings.login.details, "");

    // Before this window opened: the other way than it is.
    let mut daemon = Daemon::with(1);
    daemon.preferences.start_at_login.answer = Some(LoginAnswer::NoEffect);
    daemon.input(Input::SettingsChanged);
    daemon.settings(tabs::GENERAL);
    daemon.act(Action::RetryLogin);
    assert_eq!(daemon.last(), &Call::SetLogin(false));
}

/// What was asked for here and done is no wish any more: what fails after it was asked elsewhere.
#[test]
fn trying_again_never_asks_for_a_wish_that_was_granted() {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::GENERAL);
    daemon.input(Input::Switch(Switch::Login, false));
    let off = StartAtLogin {
        on: Some(false),
        ..StartAtLogin::default()
    };
    daemon.preferences.start_at_login = off.clone();
    daemon.answer(Ok(Reply::Login(off)));
    daemon.preferences.start_at_login.answer = Some(LoginAnswer::NoEffect);
    daemon.input(Input::SettingsChanged);
    daemon.act(Action::RetryLogin);
    assert_eq!(daemon.last(), &Call::SetLogin(true));

    // One that failed here stays the wish, also when the settings are read again.
    let mut daemon = Daemon::with(1);
    daemon.preferences.start_at_login.on = None;
    daemon.input(Input::SettingsChanged);
    daemon.settings(tabs::GENERAL);
    daemon.input(Input::Switch(Switch::Login, false));
    daemon.refuse(DaemonError::Failed("made up".to_owned()));
    daemon.input(Input::SettingsChanged);
    daemon.act(Action::RetryLogin);
    assert_eq!(daemon.last(), &Call::SetLogin(false));
}

#[test]
fn what_an_administrator_decided_is_not_asked_again() {
    let mut daemon = Daemon::with(1);
    daemon.preferences.start_at_login.answer = Some(LoginAnswer::OnForEveryone);
    daemon.input(Input::SettingsChanged);
    daemon.settings(tabs::GENERAL);
    assert!(daemon.view().settings.login.held);
    daemon.input(Input::Switch(Switch::Login, false));
    assert_eq!(daemon.asked, []);
}

// ---- Quitting, and the page that was asked for ---------------------------------------------

#[test]
fn quitting_stops_the_daemon_and_closes_the_window() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::Quit);
    assert_eq!(daemon.asked, [], "only from Settings");
    daemon.settings(tabs::GENERAL);
    daemon.act(Action::Quit);
    daemon.act(Action::Quit);
    assert_eq!(daemon.asked.len(), 1);
    assert!(daemon.view().settings.quit.busy);
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(
        daemon.view().toast.text,
        "Asya Drive couldn't quit. Try again."
    );

    // From the tray, too: also after the connection has ended.
    for lost in [false, true] {
        daemon.effects.clear();
        if lost {
            daemon.input(Input::Disconnected);
        }
        daemon.input(Input::Quitting);
        assert!(daemon.effects.contains(&Effect::Quit), "{lost}");
    }
}

fn wants(page: ReportedPage, n: u32) -> RequestedPage {
    RequestedPage {
        page: Some(page),
        account: Some(id(n)),
        ..RequestedPage::default()
    }
}

impl Daemon {
    /// A notification asks for `page`.
    fn request(&mut self, page: RequestedPage) {
        self.page.set(page);
        self.input(Input::PageRequested);
    }
}

/// Two accounts with folders, the first one shown.
fn two_with_folders(state: AccountState) -> Daemon {
    let mut daemon = Daemon::new(
        (1..=2)
            .map(|n| AccountSummary {
                setup_finished: true,
                ..summary(n, state)
            })
            .collect(),
    );
    daemon.path = Some(FOLDER.to_owned());
    daemon.connect();
    daemon
}

#[test]
fn a_requested_page_opens_for_its_account() {
    for (page, screen) in [
        (ReportedPage::Account, Screen::Account),
        (ReportedPage::SafetyStop, Screen::Stop),
        (ReportedPage::Files, Screen::Files),
        (ReportedPage::Activity, Screen::Activity),
        (ReportedPage::Conflicts, Screen::Conflicts),
        (ReportedPage::ChooseFolders, Screen::Choose),
    ] {
        let mut daemon = two_with_folders(AccountState::SafetyStop);
        daemon.stops = vec![stop(1, StopSide::Local)];
        daemon.request(wants(page, 2));
        let view = daemon.view();
        assert_eq!((view.screen, view.current), (screen, Some(1)), "{page:?}");
    }
    let mut daemon = two_with_folders(AccountState::UpToDate);
    for (page, screen) in [
        (ReportedPage::Settings, Screen::Settings),
        (ReportedPage::AddAccount, Screen::AddAccount),
    ] {
        daemon.request(RequestedPage {
            page: Some(page),
            ..RequestedPage::default()
        });
        assert_eq!(daemon.screen(), screen);
    }
}

#[test]
fn the_window_opens_on_the_page_that_was_asked_for() {
    let mut daemon = Daemon::new(
        (1..=2)
            .map(|n| summary(n, AccountState::SetupNotFinished))
            .collect(),
    );
    daemon.page.set(wants(ReportedPage::Account, 2));
    daemon.connect();
    assert_eq!(daemon.view().current, Some(1));
    let reported: Vec<_> = daemon
        .calls
        .iter()
        .filter_map(|call| match call {
            Call::Report(shown) => shown.account.clone(),
            _ => None,
        })
        .collect();
    assert_eq!(reported, [id(2)], "the first one never showed");
}

#[test]
fn nothing_requested_and_an_account_that_left_change_nothing() {
    let mut daemon = two_with_folders(AccountState::UpToDate);
    daemon.act(Action::ShowActivity);
    daemon.request(RequestedPage::default());
    assert_eq!(daemon.screen(), Screen::Activity);
    daemon.request(wants(ReportedPage::Files, 7));
    assert_eq!(daemon.screen(), Screen::Activity);
    assert_eq!(daemon.view().toast.text, "");
}

#[test]
fn a_notification_signs_in_only_what_is_still_signed_out() {
    let sign_in = RequestedPage {
        sign_in: Some(true),
        ..wants(ReportedPage::Account, 2)
    };
    let mut daemon = two_with_folders(AccountState::SignedOut);
    daemon.request(sign_in.clone());
    assert_eq!(daemon.dialog().kind, DialogKind::SignIn);
    assert_eq!(daemon.last(), &Call::SignInAgain(id(2)));
    // Asked for once more: it is what the dialog does already.
    daemon.request(sign_in.clone());
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.accounts[1].state = AccountState::UpToDate;
    daemon.step(SignInStep::Succeeded { account: id(2) });
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.asked, []);

    let mut daemon = two_with_folders(AccountState::UpToDate);
    daemon.request(sign_in);
    assert_eq!(daemon.view().current, Some(1));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

/// The notification comes with the news, and can be clicked before the window has read them.
#[test]
fn a_notification_signs_in_what_was_signed_out_a_moment_ago() {
    let mut daemon = two_with_folders(AccountState::UpToDate);
    daemon.accounts[1].state = AccountState::SignedOut;
    let reads = daemon.machine.handle(Input::AccountChanged(id(2)));
    daemon.request(RequestedPage {
        sign_in: Some(true),
        ..wants(ReportedPage::Account, 2)
    });
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    daemon.take(reads);
    assert_eq!(daemon.view().current, Some(1));
    assert_eq!(daemon.dialog().kind, DialogKind::SignIn);
    assert_eq!(daemon.last(), &Call::SignInAgain(id(2)));
}

/// An account whose folder was chosen a moment ago has its pages as soon as the window knows of it.
#[test]
fn a_page_asked_for_with_the_news_of_the_account_opens() {
    for (page, screen) in [
        (ReportedPage::Files, Screen::Files),
        (ReportedPage::Activity, Screen::Activity),
        (ReportedPage::Conflicts, Screen::Conflicts),
        (ReportedPage::ChooseFolders, Screen::Choose),
    ] {
        let mut daemon = Daemon::new(vec![summary(1, AccountState::SetupNotFinished)]);
        daemon.connect();
        daemon.accounts[0] = AccountSummary {
            setup_finished: true,
            ..summary(1, AccountState::UpToDate)
        };
        daemon.path = Some(FOLDER.to_owned());
        let reads = daemon.machine.handle(Input::AccountsChanged);
        daemon.request(wants(page, 1));
        daemon.take(reads);
        assert_eq!(daemon.screen(), screen, "{page:?}");
    }
}

/// A window opened for a page shows no other one first, also while the account's news are on their way.
#[test]
fn the_first_page_is_the_one_asked_for() {
    let accounts = (1..=2)
        .map(|n| AccountSummary {
            setup_finished: true,
            ..summary(n, AccountState::UpToDate)
        })
        .collect();
    let mut daemon = Daemon::new(accounts);
    daemon.path = Some(FOLDER.to_owned());
    daemon.page.set(wants(ReportedPage::Activity, 2));
    // Its state changes while the window opens, and the read of it is answered last.
    let mut waiting = Vec::new();
    let mut effects = daemon
        .machine
        .handle(Input::Connected(crate::VERSION.to_owned()));
    while let Some(effect) = effects.pop() {
        let Effect::Call(request, call) = effect else {
            continue;
        };
        if call == Call::Status(id(2)) {
            waiting.push((request, call));
            continue;
        }
        let reply = daemon.reply(&call).expect("an answer");
        effects.extend(daemon.machine.handle(Input::Answered(request, reply)));
        if call == Call::Accounts {
            effects.extend(daemon.machine.handle(Input::AccountChanged(id(2))));
        }
        assert_eq!(daemon.screen(), Screen::Loading, "after {call:?}");
    }
    assert_eq!(waiting.len(), 1);
    for (request, call) in waiting {
        let reply = daemon.reply(&call).expect("an answer");
        let effects = daemon.machine.handle(Input::Answered(request, reply));
        daemon.take(effects);
    }
    assert_eq!(
        (daemon.screen(), daemon.view().current),
        (Screen::Activity, Some(1))
    );
}

#[test]
fn a_requested_page_ends_nothing_that_is_under_way() {
    // After a dialog that works on something, it follows.
    let mut daemon = two_with_folders(AccountState::UpToDate);
    daemon.begin_sign_out(1);
    daemon.request(wants(ReportedPage::Activity, 2));
    assert_eq!(daemon.dialog().kind, DialogKind::SignOut);
    assert_eq!(daemon.screen(), Screen::Settings);
    daemon.finished(SignOutResult::Cancelled);
    let view = daemon.view();
    assert_eq!((view.screen, view.current), (Screen::Activity, Some(1)));

    // One that only asks or tells gives way.
    daemon.act(Action::Shortcuts);
    daemon.request(wants(ReportedPage::Account, 1));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.view().current, Some(0));

    // A sign-in of a new account goes on.
    daemon.browse();
    daemon.request(wants(ReportedPage::Account, 2));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::AddAccount);
    assert_eq!(view.sign_in.stage, SignInStage::Waiting);
    assert_eq!(
        view.toast.text,
        "Finish or cancel adding the account first."
    );
    // It was told, and does not come back later.
    daemon.act(Action::CancelSetup);
    assert_eq!(daemon.view().current, Some(0));
}

#[test]
fn a_request_for_the_page_that_shows_leaves_it_as_it_is() {
    let mut daemon = two_with_folders(AccountState::SafetyStop);
    daemon.stops = vec![stop(1, StopSide::Local)];
    daemon.request(wants(ReportedPage::SafetyStop, 1));
    // An answer is under way.
    give(&mut daemon, 1, "applyDeletions");
    for page in [
        ReportedPage::SafetyStop,
        ReportedPage::Activity,
        ReportedPage::Files,
    ] {
        // The first is open already; the others open once.
        if page != ReportedPage::SafetyStop {
            daemon.request(wants(page, 1));
        }
        let (view, calls) = (daemon.view(), daemon.calls.len());
        daemon.request(wants(page, 1));
        assert_eq!(daemon.view(), view, "{page:?}");
        assert_eq!(daemon.calls.len(), calls + 1, "{page:?}: only TakePage");
    }
    // The same page of the other account is another one.
    daemon.request(wants(ReportedPage::Files, 2));
    assert_eq!(daemon.view().current, Some(1));
}

/// The daemon gives a page only once, so the window keeps it over a lost connection.
#[test]
fn a_requested_page_outlives_the_connection() {
    let mut daemon = two_with_folders(AccountState::UpToDate);
    daemon.begin_sign_out(1);
    daemon.request(wants(ReportedPage::Activity, 2));
    assert_eq!(daemon.screen(), Screen::Settings, "it waits for the dialog");
    daemon.input(Input::Disconnected);
    daemon.connect();
    let view = daemon.view();
    assert_eq!((view.screen, view.current), (Screen::Activity, Some(1)));
}

// ---- Metered networks, and a question that stays what it was --------------------------------

#[test]
fn large_files_are_let_go_on_a_metered_network() {
    let mut daemon = Daemon::syncing(AccountState::Metered);
    let account = daemon.view().account;
    assert_eq!(account.title, "Waiting for an unmetered network");
    assert_eq!(account.secondary.action, Some(Action::SyncAnyway));
    daemon.act(Action::SyncAnyway);
    daemon.act(Action::SyncAnyway);
    assert_eq!(daemon.asked.len(), 1);
    assert_eq!(daemon.last(), &Call::SyncAnyway(id(1)));
    assert!(daemon.view().account.secondary.busy);
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.answer(Ok(Reply::Done));
    daemon.pass(Duration::from_secs(1));
    assert_eq!(daemon.view().account.title, "Syncing");

    // A click made for a page that has gone since then lets nothing go.
    daemon.act(Action::SyncAnyway);
    assert_eq!(daemon.asked, []);

    // A small change in between does not make the page flash.
    daemon.becomes(AccountState::Metered);
    daemon.pass(Duration::from_secs(1));
    daemon.becomes(AccountState::Syncing);
    assert_eq!(
        daemon.view().account.title,
        "Waiting for an unmetered network"
    );
    daemon.becomes(AccountState::Metered);
    daemon.pass(Duration::from_secs(1));
    assert_eq!(
        daemon.view().account.title,
        "Waiting for an unmetered network"
    );
}

#[test]
fn a_question_keeps_its_words_while_it_is_open() {
    let mut daemon = Daemon::syncing(AccountState::DriveReplaced);
    daemon.act(Action::AdoptDrive);
    daemon.answer(Ok(Reply::Adoption(DriveAdoption {
        files: 1204,
        excluded_folders: 0,
        drive_token: TOKEN.to_owned(),
        drive: None,
    })));
    let asked = daemon.dialog();
    // Turned on from the command line meanwhile.
    daemon.two_way = true;
    daemon.input(Input::AccountChanged(id(1)));
    assert_eq!(daemon.dialog(), asked);
}

// ---- A Google account (DESIGN §18) ---------------------------------------------------------

const GOOGLE_ID: &str = "123456789012-madeup.apps.googleusercontent.com";
const OTHER_ID: &str = "210987654321-other.apps.googleusercontent.com";

fn both_services() -> Vec<(String, String)> {
    [("onedrive", "OneDrive"), ("google", "Google Drive")]
        .map(|(id, name)| (id.to_owned(), name.to_owned()))
        .to_vec()
}

fn sealed() -> Sealed {
    Sealed::new("GOCSPX-madeup".to_owned()).unwrap()
}

/// Draft `n`, of a file that names its project.
fn read(n: u32) -> ClientDraft {
    ClientDraft {
        draft: Some(id(n)),
        client_id: Some(GOOGLE_ID.to_owned()),
        project: Some("asya-drive-1".to_owned()),
        ..ClientDraft::default()
    }
}

fn clients_page() -> GoogleAddress {
    GoogleAddress::of(
        GooglePage::Clients,
        "https://console.developers.google.com/auth/clients?project=asya-drive-1",
    )
    .unwrap()
}

impl Daemon {
    /// Connected, where accounts of both services can be added.
    fn offering_both(accounts: Vec<AccountSummary>) -> Self {
        let mut daemon = Self::new(accounts);
        daemon.providers = both_services();
        daemon.connect();
        daemon
    }

    /// On the page where a client is given.
    fn at_google() -> Self {
        let mut daemon = Self::offering_both(Vec::new());
        daemon.act(Action::AddAccount);
        daemon.input(Input::ChooseService("google".to_owned()));
        daemon
    }

    /// With the client of draft 7.
    fn with_client() -> Self {
        let mut daemon = Self::at_google();
        daemon.input(Input::ClientFile(ClientFile::Given(sealed())));
        daemon.answer(Ok(Reply::Client(Box::new(read(7)))));
        daemon
    }

    /// Waiting in the browser with it.
    fn at_googles_page() -> Self {
        let mut daemon = Self::with_client();
        daemon.act(Action::StartSignIn);
        daemon.answer(Ok(Reply::Started(id(100))));
        daemon.google_opens();
        daemon
    }

    fn google_opens(&mut self) {
        self.step(SignInStep::BrowserOpened {
            host: "accounts.google.com".to_owned(),
        });
    }

    /// Settings, with an account of Google Drive whose client is [`GOOGLE_ID`].
    fn changing_a_client() -> Self {
        let mut daemon = Self::offering_both(vec![google(1, AccountState::UpToDate)]);
        daemon.path = Some("/home/alex/Google Drive".to_owned());
        daemon.settings(tabs::ACCOUNTS);
        daemon.input(Input::CardShown(id(1)));
        daemon.input(Input::ChangeClientId(id(1)));
        daemon
    }

    fn types(&mut self, client: &str) {
        self.act(Action::EditClient);
        self.input(Input::TypeClient(TypedId::of(client), sealed()));
    }

    /// The client that was typed is right: it is draft `n` now.
    fn passes(&mut self, n: u32) {
        self.answer(Ok(Reply::ClientChecked(ClientCheck {
            draft: Some(id(n)),
            ..ClientCheck::default()
        })));
    }
}

fn google(n: u32, state: AccountState) -> AccountSummary {
    AccountSummary {
        provider: "google".to_owned(),
        setup_finished: state != AccountState::SetupNotFinished,
        ..summary(n, state)
    }
}

/// With one service nothing asks which: the window is as it was before there were two.
#[test]
fn the_service_is_asked_only_where_there_are_several() {
    let mut daemon = Daemon::with(0);
    daemon.act(Action::AddAccount);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::AddAccount);
    assert_eq!(view.sign_in.title, "Sign in to OneDrive");
    assert_eq!(
        (view.sign_in.step, view.sign_in.back),
        ("Step 1 of 3", Button::default())
    );
    assert!(!view.services.several);
    assert_eq!(view.services.names, "OneDrive");
    assert_eq!(daemon.view().google, GoogleView::default());

    // One that has never heard of the question behaves the same.
    let mut old = Daemon::new(Vec::new());
    old.providers = Vec::new();
    old.connect();
    old.act(Action::AddAccount);
    assert_eq!(old.screen(), Screen::AddAccount);
    assert_eq!(old.view().services.names, "OneDrive");

    let mut daemon = Daemon::offering_both(Vec::new());
    assert_eq!(daemon.view().services.names, "OneDrive or Google Drive");
    daemon.act(Action::AddAccount);
    assert_eq!(daemon.screen(), Screen::Services);
    daemon.input(Input::ChooseService("onedrive".to_owned()));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::AddAccount);
    assert_eq!(view.sign_in.step, "Step 1 of 3");
    assert_eq!(view.sign_in.back.action, Some(Action::Back));
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Services);
    assert!(daemon.view().services.rows[0].chosen);
    // From the choice, back leaves the flow.
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Welcome);
}

#[test]
fn a_service_of_the_future_says_why_it_cannot_be_chosen() {
    let mut daemon = Daemon::new(Vec::new());
    daemon.providers = both_services();
    daemon
        .providers
        .push(("something_new".to_owned(), "New\u{202E}".to_owned()));
    daemon.connect();
    daemon.act(Action::AddAccount);
    let row = daemon.view().services.rows[2].clone();
    assert!(!row.known);
    assert_eq!(row.name, "New\\u{202E}");
    assert!(row.caption.contains("older than the background service"));
    assert_eq!(daemon.view().services.names, "OneDrive or Google Drive");
    daemon.input(Input::ChooseService("something_new".to_owned()));
    assert_eq!(daemon.screen(), Screen::Services);

    // The only one there is: nothing says that it is OneDrive.
    let mut daemon = Daemon::new(Vec::new());
    daemon.providers = vec![("something_new".to_owned(), "New Drive".to_owned())];
    daemon.connect();
    assert_eq!(daemon.view().services.names, "New Drive");
    daemon.act(Action::AddAccount);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Services);
    assert!(!view.services.rows[0].known);
    daemon.input(Input::ChooseService("something_new".to_owned()));
    daemon.act(Action::StartSignIn);
    assert_eq!(daemon.screen(), Screen::Services);
    assert!(daemon.asked.is_empty(), "nothing was started");
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Welcome);

    // Google's alone goes straight to its page.
    let mut daemon = Daemon::new(Vec::new());
    daemon.providers = vec![("google".to_owned(), "Google Drive".to_owned())];
    daemon.connect();
    daemon.act(Action::AddAccount);
    assert_eq!(daemon.screen(), Screen::GoogleClient);
}

#[test]
fn a_file_makes_a_client_and_a_bad_one_changes_nothing() {
    let mut daemon = Daemon::at_google();
    let view = daemon.view();
    assert_eq!(view.screen, Screen::GoogleClient);
    assert!(!view.google.ready);
    assert_eq!(view.google.focus, ClientFocus::Make);
    daemon.act(Action::ChooseClientFile);
    daemon.act(Action::ChooseClientFile);
    assert_eq!(daemon.effects, [Effect::ChooseClientFile], "one chooser");
    daemon.input(Input::ClientFile(ClientFile::Given(sealed())));
    assert_eq!(daemon.view().google.result.look, Look::Checking);
    daemon.answer(Ok(Reply::Client(Box::new(read(7)))));
    let google = daemon.view().google;
    assert!(google.ready);
    assert_eq!(
        google.result.text,
        "Client \u{2068}123456789012\u{2069}… is ready."
    );
    assert!(google.note.starts_with("Delete the downloaded file"));
    assert_eq!(google.choose.text, "Change");
    assert!(google.switch_on.contains("asya-drive-1"));
    assert_eq!(google.wiped, 1, "the fields are emptied");

    daemon.input(Input::ClientFile(ClientFile::Given(sealed())));
    daemon.answer(Ok(Reply::Client(Box::new(ClientDraft {
        problem: Some(ClientFileProblem::NotDesktop),
        ..ClientDraft::default()
    }))));
    let google = daemon.view().google;
    assert!(google.ready, "the one before is still there");
    assert_eq!(google.result.look, Look::Error);
    assert!(
        google
            .result
            .text
            .ends_with("Asya Drive keeps the client you chose before.")
    );
    // One the system does not open has details, which can be copied.
    daemon.input(Input::ClientFile(ClientFile::Unreadable(
        "denied".to_owned(),
    )));
    assert!(daemon.view().google.details.contains("denied"));
    daemon.effects.clear();
    daemon.act(Action::CopyDetails);
    assert!(matches!(&daemon.effects[..], [Effect::Copy(text)] if text.contains("denied")));

    // A better one takes its place, and the daemon forgets the one before.
    daemon.input(Input::ClientFile(ClientFile::Given(sealed())));
    daemon.answer(Ok(Reply::Client(Box::new(read(8)))));
    assert_eq!(daemon.count(&Call::DropClient(id(7))), 1);
    // Back keeps it, and leaving the flow drops it.
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Services);
    daemon.input(Input::ChooseService("google".to_owned()));
    assert_eq!(daemon.view().google.focus, ClientFocus::Start);
    daemon.act(Action::CancelSetup);
    assert_eq!(daemon.count(&Call::DropClient(id(8))), 1);
}

#[test]
fn only_the_answer_to_the_last_question_counts() {
    let mut daemon = Daemon::at_google();
    daemon.input(Input::ClientFile(ClientFile::Given(sealed())));
    daemon.input(Input::ClientFile(ClientFile::Given(sealed())));
    daemon.answer(Ok(Reply::Client(Box::new(read(8)))));
    daemon.answer_first(Ok(Reply::Client(Box::new(read(7)))));
    assert_eq!(daemon.count(&Call::DropClient(id(7))), 1);
    assert_eq!(daemon.count(&Call::DropClient(id(8))), 0);
    assert!(daemon.view().google.ready);
    // One that comes when the flow was left is dropped too.
    daemon.input(Input::ClientFile(ClientFile::Given(sealed())));
    daemon.act(Action::CancelSetup);
    daemon.answer(Ok(Reply::Client(Box::new(read(9)))));
    assert_eq!(daemon.count(&Call::DropClient(id(9))), 1);
}

#[test]
fn typed_text_is_judged_where_it_stands() {
    let mut daemon = Daemon::at_google();
    // A secret in the ID's field: only that it was one is known, and nobody is sent it as an ID.
    daemon.types("GOCSPX-madeup");
    assert!(matches!(daemon.last(), Call::CheckClient(sent, _) if sent.is_empty()));
    daemon.answer(Ok(Reply::ClientChecked(ClientCheck {
        id_problem: Some(ClientIdProblem::Empty),
        ..ClientCheck::default()
    })));
    let google = daemon.view().google;
    assert!(google.id_error.starts_with("This is the client secret."));
    assert_eq!(google.client_id, "");
    assert!(!format!("{:?}", daemon.view()).contains("GOCSPX"));
    // The errors are about what stood there before the next key.
    daemon.act(Action::EditClient);
    assert_eq!(daemon.view().google.id_error, "");

    // An empty field says nothing until the sign-in is wanted.
    daemon.types(GOOGLE_ID);
    daemon.answer(Ok(Reply::ClientChecked(ClientCheck {
        secret_problem: Some(ClientSecretProblem::Empty),
        ..ClientCheck::default()
    })));
    assert_eq!(daemon.view().google.secret_error, "");
    daemon.act(Action::StartSignIn);
    assert_eq!(
        daemon.view().google.secret_error,
        "Enter the client secret."
    );
    assert_eq!(daemon.screen(), Screen::GoogleClient);

    daemon.types(GOOGLE_ID);
    daemon.passes(7);
    assert!(daemon.view().google.ready);
    assert_eq!(daemon.view().google.client_id, GOOGLE_ID);
    assert_eq!(daemon.view().google.note, "", "there is no file to delete");
    // Another key, and what was there is no client any more.
    daemon.act(Action::EditClient);
    assert!(!daemon.view().google.ready);
    assert_eq!(daemon.count(&Call::DropClient(id(7))), 1);
}

#[test]
fn enter_starts_the_sign_in_once_the_client_was_checked() {
    let mut daemon = Daemon::at_google();
    daemon.types(GOOGLE_ID);
    daemon.act(Action::StartSignIn);
    assert_eq!(daemon.asked.len(), 1, "the check goes first");
    daemon.passes(7);
    assert_eq!(*daemon.last(), Call::BeginWithClient(id(7)));
    // It was asked for while the check ran, so an empty secret says so at once.
    let mut daemon = Daemon::at_google();
    daemon.types(GOOGLE_ID);
    daemon.act(Action::StartSignIn);
    daemon.answer(Ok(Reply::ClientChecked(ClientCheck {
        secret_problem: Some(ClientSecretProblem::Empty),
        ..ClientCheck::default()
    })));
    assert_eq!(
        daemon.view().google.secret_error,
        "Enter the client secret."
    );
    // Asked for with nothing at all, both fields say so.
    let mut daemon = Daemon::at_google();
    daemon.act(Action::StartSignIn);
    let google = daemon.view().google;
    assert_eq!(google.id_error, "Enter the client ID.");
    assert_eq!(google.secret_error, "Enter the client secret.");
}

#[test]
fn a_lost_client_is_asked_for_again() {
    let lost = "Asya Drive doesn't have this client any more. Choose its file again, or enter it \
                again.";
    let mut daemon = Daemon::with_client();
    daemon.act(Action::StartSignIn);
    daemon.refuse(DaemonError::UnknownClient(String::new()));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::GoogleClient);
    assert_eq!(view.google.result.text, lost);
    assert_eq!(view.google.focus, ClientFocus::Give);

    // One that was typed is typed again: Enter must not ask for a secret that seems to be there.
    let mut daemon = Daemon::at_google();
    daemon.types(GOOGLE_ID);
    daemon.passes(7);
    let wiped = daemon.view().google.wiped;
    daemon.act(Action::StartSignIn);
    daemon.refuse(DaemonError::UnknownClient(String::new()));
    let google = daemon.view().google;
    assert_eq!(google.result.text, lost);
    assert_ne!(google.wiped, wiped, "the fields are emptied");
    assert_eq!(google.client_id, "");
    assert_eq!((google.id_error, google.secret_error), ("", ""));
    daemon.act(Action::StartSignIn);
    let google = daemon.view().google;
    assert_eq!(google.id_error, "Enter the client ID.");
    assert_eq!(google.secret_error, "Enter the client secret.");

    // The dialog of an account goes back to its own ID.
    let mut daemon = Daemon::changing_a_client();
    daemon.types(OTHER_ID);
    daemon.passes(7);
    daemon.act(Action::SaveClient);
    daemon.refuse(DaemonError::UnknownClient(String::new()));
    let google = daemon.view().google;
    assert_eq!(google.result.text, lost);
    assert_eq!(google.client_id, GOOGLE_ID);
    assert_ne!(google.wiped, 0);

    // A new daemon has none of the old one's.
    let mut daemon = Daemon::with_client();
    daemon.input(Input::Disconnected);
    daemon.connect();
    let view = daemon.view();
    assert_eq!(
        view.screen,
        Screen::GoogleClient,
        "the flow stays where it was"
    );
    assert_eq!(view.google.result.text, lost);
    assert!(!view.google.ready);
}

#[test]
fn what_googles_page_says_is_looked_up_while_the_sign_in_goes_on() {
    let mut daemon = Daemon::at_googles_page();
    let view = daemon.view();
    assert_eq!(view.screen, Screen::AddAccount);
    assert!(
        view.sign_in
            .body
            .contains("If Google shows a box for Google Drive")
    );
    assert_ne!(
        view.sign_in.answers,
        [] as [crate::accounts::view::GoogleAnswer; 0]
    );

    daemon.input(Input::GoogleSays("access_denied".to_owned()));
    let shown = daemon.view().sign_in;
    assert_eq!(shown.title, "Your account isn't on the project's list");
    assert_eq!(shown.primary.action, Some(Action::BackToWaiting));
    assert_eq!((shown.details.as_str(), shown.report), ("", false));
    daemon.act(Action::Back);
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Waiting);
    assert_eq!(daemon.count(&Call::CancelSignIn(id(100))), 0);

    // Another dialog over it closes at the first press, and the page behind stays as it is.
    daemon.input(Input::GoogleSays("access_denied".to_owned()));
    daemon.act(Action::Shortcuts);
    assert_eq!(daemon.dialog().kind, DialogKind::Shortcuts);
    daemon.act(Action::Back);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(
        daemon.view().sign_in.primary.action,
        Some(Action::BackToWaiting)
    );
    daemon.act(Action::Back);
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Waiting);

    // Where a new client is the answer, the way back stands beside it.
    daemon.input(Input::GoogleSays("deleted_client".to_owned()));
    let shown = daemon.view().sign_in;
    assert_eq!(shown.primary.action, Some(Action::ChangeClient));
    assert_eq!(shown.waits.action, Some(Action::BackToWaiting));
    // The browser's own answer wins.
    daemon.step(failed(codes::DECLINED));
    assert_eq!(daemon.view().sign_in.title, "Sign-in was cancelled");
    // A code nobody knows changes nothing.
    let mut daemon = Daemon::at_googles_page();
    daemon.input(Input::GoogleSays("new".to_owned()));
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Waiting);
    // Another client ends the attempt.
    daemon.input(Input::GoogleSays("invalid_client".to_owned()));
    daemon.act(Action::ChangeClient);
    assert_eq!(daemon.count(&Call::CancelSignIn(id(100))), 1);
    assert_eq!(daemon.screen(), Screen::GoogleClient);
    assert_eq!(daemon.view().google.focus, ClientFocus::Give);
}

#[test]
fn the_api_that_is_off_stands_before_the_folder() {
    let mut daemon = Daemon::at_googles_page();
    daemon.accounts = vec![google(1, AccountState::SetupNotFinished)];
    daemon.facts.problem = Some(TreeProblem::ApiNotEnabled);
    daemon.problem = AccountProblem {
        project: Some("asya-drive-1".to_owned()),
        details: Some("Asya Drive error: api_not_enabled".to_owned()),
        ..AccountProblem::default()
    };
    daemon.step(SignInStep::Succeeded { account: id(1) });
    let view = daemon.view();
    assert_eq!(view.screen, Screen::SwitchOn);
    assert!(view.switch_on.body.contains("user1@example.com"));
    assert!(view.switch_on.body.contains("asya-drive-1"));
    assert!(!view.switch_on.opened);
    assert_eq!(
        daemon.count(&Call::ProposedFolder(id(1))),
        0,
        "Google would refuse"
    );
    // The daemon looks at Google again soon while it knows that the page shows.
    assert!(daemon.calls.iter().rev().any(|call| matches!(call,
        Call::Report(shown) if shown.account == Some(id(1)) && shown.page == ReportedPage::Account)));

    daemon.act(Action::GooglePage(GooglePage::EnableApi));
    assert_eq!(
        *daemon.last(),
        Call::GooglePage(Some(id(1)), None, GooglePage::EnableApi, false)
    );
    daemon.answer(Ok(Reply::GooglePage(clients_page())));
    assert!(daemon.view().switch_on.opened);
    daemon.act(Action::CheckNow);
    assert!(daemon.view().switch_on.check.busy);
    daemon.answer(Ok(Reply::Done));

    daemon.facts.problem = None;
    daemon.input(Input::AccountChanged(id(1)));
    assert_eq!(daemon.screen(), Screen::Folder);
    assert_eq!(daemon.count(&Call::ProposedFolder(id(1))), 1);
    // Another account of the same service.
    daemon.act(Action::UseAnotherAccount);
    daemon.answer(Ok(Reply::Started(id(200))));
    daemon.accounts.clear();
    daemon.finished(SignOutResult::Ok);
    assert_eq!(daemon.screen(), Screen::GoogleClient);
}

#[test]
fn a_page_of_googles_is_about_the_client_in_hand() {
    let mut daemon = Daemon::with_client();
    daemon.act(Action::GooglePage(GooglePage::EnableApi));
    daemon.act(Action::GooglePage(GooglePage::EnableApi));
    assert_eq!(daemon.asked.len(), 1, "one page for two clicks");
    assert_eq!(
        *daemon.last(),
        Call::GooglePage(None, Some(id(7)), GooglePage::EnableApi, false)
    );
    daemon.answer(Ok(Reply::GooglePage(clients_page())));
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::OpenGoogle(clients_page()))
    );
    assert!(daemon.view().google.switched);
    daemon.input(Input::GoogleNotOpened(clients_page()));
    assert!(
        daemon
            .view()
            .toast
            .text
            .ends_with("Copy the address instead.")
    );
    daemon.act(Action::CopyGooglePage(GooglePage::NewClient));
    daemon.answer(Ok(Reply::GooglePage(clients_page())));
    assert!(matches!(daemon.effects.last(), Some(Effect::Copy(text))
        if text == clients_page().as_str()));
    assert!(daemon.view().google.made);
    // The longer way makes a project of its own.
    daemon.act(Action::LongerWay);
    daemon.act(Action::GooglePage(GooglePage::Branding));
    assert_eq!(
        *daemon.last(),
        Call::GooglePage(None, None, GooglePage::Branding, false)
    );
}

#[test]
fn a_new_secret_is_saved_without_signing_in() {
    let mut daemon = Daemon::changing_a_client();
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::GoogleClient);
    assert_eq!(dialog.primary.text, "Save");
    assert_eq!(
        dialog.note,
        "Only the secret changes. You don't have to sign in again."
    );
    assert_eq!(daemon.view().google.client_id, GOOGLE_ID);
    daemon.types(GOOGLE_ID);
    daemon.passes(7);
    daemon.act(Action::SaveClient);
    assert_eq!(*daemon.last(), Call::SetClient(id(1), id(7)));
    daemon.answer(Ok(Reply::Started(id(100))));
    let dialog = daemon.dialog();
    assert_eq!(dialog.spinner, "Checking with Google…");
    assert!(dialog.primary.busy && dialog.cancel.busy);

    daemon.step(failed(codes::CLIENT_SECRET_REPLACED_OR_GONE));
    assert_eq!(
        daemon.view().google.secret_error,
        "Google doesn't accept this secret. The old one is still saved."
    );
    assert_eq!(daemon.dialog().primary.action, Some(Action::SaveClient));
    // Another secret is another matter.
    daemon.types(GOOGLE_ID);
    assert_eq!(daemon.view().google.secret_error, "");
    daemon.passes(8);
    daemon.act(Action::SaveClient);
    daemon.answer(Ok(Reply::Started(id(101))));
    daemon.input(Input::SignIn(id(101), failed(codes::OFFLINE)));
    assert!(daemon.dialog().trouble.ends_with("You're offline."));

    daemon.act(Action::SaveClient);
    daemon.answer(Ok(Reply::Started(id(102))));
    daemon.input(Input::SignIn(
        id(102),
        SignInStep::Saved {
            account: id(1),
            goes_on: false,
        },
    ));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.view().toast.text, "New secret saved");
    assert_eq!(daemon.count(&Call::DropClient(id(8))), 1);
}

#[test]
fn another_client_or_an_ended_sign_in_goes_on_in_the_browser() {
    let mut daemon = Daemon::changing_a_client();
    daemon.types(OTHER_ID);
    daemon.passes(7);
    let dialog = daemon.dialog();
    assert_eq!(dialog.primary.text, "Save and sign in");
    assert!(dialog.note.contains("user1@example.com"));
    daemon.act(Action::SaveClient);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.google_opens();
    assert_eq!(daemon.dialog().primary, Button::default());
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Waiting);
    daemon.step(failed(codes::CLIENT_NOT_FOUND));
    assert_eq!(daemon.dialog().primary.action, Some(Action::ChangeClient));
    daemon.act(Action::ChangeClient);
    assert_eq!(daemon.dialog().primary.action, Some(Action::SaveClient));

    // The secret was right, and the sign-in had ended: it is saved, and the browser opens.
    let mut daemon = Daemon::changing_a_client();
    daemon.types(GOOGLE_ID);
    daemon.passes(7);
    daemon.act(Action::SaveClient);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(SignInStep::Saved {
        account: id(1),
        goes_on: true,
    });
    assert_eq!(daemon.dialog().kind, DialogKind::SignIn);
    let toast = daemon.view().toast;
    assert_eq!(toast.text, "New secret saved");
    daemon.input(Input::ToastShown(toast.serial));
    daemon.google_opens();
    assert_eq!(daemon.view().sign_in.stage, SignInStage::Waiting);
    // Once more needs no client: the daemon has it.
    daemon.step(failed(codes::DECLINED));
    daemon.act(Action::StartSignIn);
    assert_eq!(*daemon.last(), Call::SignInAgain(id(1)));
    daemon.answer(Ok(Reply::Started(id(101))));
    daemon.input(Input::SignIn(
        id(101),
        SignInStep::Succeeded { account: id(1) },
    ));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.view().toast.text, "Signed in");
}

#[test]
fn a_refused_client_is_changed_from_the_accounts_page_and_from_its_dialog() {
    let mut daemon = Daemon::offering_both(vec![google(1, AccountState::SignedOut)]);
    daemon.reason = Some(StatusReason::ClientRefused);
    daemon.facts.client_problem = Some(codes::CLIENT_DELETED.to_owned());
    daemon.input(Input::AccountChanged(id(1)));
    let account = daemon.view().account;
    assert_eq!(account.title, "This client was deleted");
    assert_eq!(account.primary.action, Some(Action::ChangeClient));
    daemon.act(Action::ChangeClient);
    assert_eq!(daemon.dialog().kind, DialogKind::GoogleClient);
    daemon.act(Action::CloseDialog);

    // Signing in finds out the same.
    daemon.act(Action::SignIn);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(failed(codes::CLIENT_MISSING));
    assert_eq!(
        daemon.view().sign_in.title,
        "Asya Drive doesn't have your client any more"
    );
    daemon.act(daemon.dialog().primary.action.unwrap());
    assert_eq!(daemon.dialog().kind, DialogKind::GoogleClient);
}

#[test]
fn an_accounts_client_can_serve_another_account() {
    let mut daemon = Daemon::offering_both(vec![
        summary(1, AccountState::SetupNotFinished),
        google(2, AccountState::UpToDate),
    ]);
    daemon.act(Action::AddAccount);
    daemon.input(Input::ChooseService("google".to_owned()));
    let owners = daemon.view().google.owners;
    assert_eq!(owners.len(), 1, "OneDrive's is of no use here");
    daemon.input(Input::UseClientOf(owners[0].id.clone()));
    assert_eq!(*daemon.last(), Call::UseClientOf(id(2)));
    daemon.answer(Ok(Reply::Client(Box::new(read(7)))));
    assert!(daemon.view().google.ready);
}

#[test]
fn leaving_a_google_account_says_what_stays_at_google() {
    let mut daemon = Daemon::changing_a_client();
    daemon.act(Action::CloseDialog);
    daemon.input(Input::AskSignOut(id(1)));
    let dialog = daemon.dialog();
    assert!(dialog.connections);
    assert!(dialog.note.starts_with("Its client secret is deleted"));
    daemon.effects.clear();
    daemon.act(Action::GooglePage(GooglePage::Connections));
    assert_eq!(
        *daemon.last(),
        Call::GooglePage(None, None, GooglePage::Connections, false)
    );
    let page = "https://myaccount.google.com/connections";
    let page = GoogleAddress::of(GooglePage::Connections, page).unwrap();
    daemon.answer(Ok(Reply::GooglePage(page.clone())));
    assert_eq!(daemon.effects.last(), Some(&Effect::OpenGoogle(page)));
    assert_eq!(daemon.dialog().kind, DialogKind::SignOut);
    // The help is only to be read.
    daemon.act(Action::CloseDialog);
    daemon.input(Input::ClientHelp(id(1)));
    assert_eq!(daemon.dialog().kind, DialogKind::GoogleHelp);
    assert_eq!(daemon.dialog().primary.action, Some(Action::CloseDialog));
}

// ---- Any order -----------------------------------------------------------------------------

fn any_error() -> impl Strategy<Value = SignInError> {
    prop_oneof![
        Just(codes::ABORTED),
        Just(codes::OFFLINE),
        Just(codes::KEYRING_STILL_LOCKED),
        Just(codes::ALREADY_ADDED),
        Just("new"),
    ]
    .prop_map(|code| SignInError {
        code: code.to_owned(),
        account_id: Some(id(1)),
        ..SignInError::default()
    })
}

fn any_sign_in_step() -> impl Strategy<Value = SignInStep> {
    prop_oneof![
        Just(SignInStep::CheckingStore),
        Just(SignInStep::WaitingForKeyring),
        Just(SignInStep::CreatingKeyring),
        Just(SignInStep::BrowserFailed),
        Just(SignInStep::BrowserOpened {
            host: "login.microsoftonline.com".to_owned()
        }),
        (1u32..4).prop_map(|n| SignInStep::Succeeded { account: id(n) }),
        (1u32..4, any::<bool>()).prop_map(|(n, goes_on)| SignInStep::Saved {
            account: id(n),
            goes_on
        }),
        any_error().prop_map(SignInStep::Failed),
        Just(SignInStep::Unknown("later".to_owned())),
    ]
}

fn any_sign_out_step() -> impl Strategy<Value = SignOutStep> {
    prop_oneof![
        Just(SignOutStep::WaitingForKeyring),
        Just(SignOutStep::Unknown("later".to_owned())),
        prop_oneof![
            Just(SignOutResult::Ok),
            Just(SignOutResult::Cancelled),
            Just(SignOutResult::KeyringStillLocked),
            Just(SignOutResult::Failed),
            Just(SignOutResult::Unknown),
        ]
        .prop_map(|result| SignOutStep::Finished {
            result,
            reason: None,
            details: None
        }),
    ]
}

/// What can happen to a window, in terms of a [`Daemon`].
#[derive(Debug, Clone)]
enum Event {
    Input(Box<Input>),
    /// The accounts the daemon holds become these, all in this state.
    Accounts(Vec<u32>, AccountState),
    /// This account is set up, and its page for the folders is asked for.
    Folders(String),
    /// How the files of every account are kept changes, in one of a few ways, and this one is told of.
    Here(String, u32),
    /// The stops of every account become these.
    Stops(Vec<SafetyStop>),
    /// So do the groups of files that can't sync.
    Issues(Vec<IssueCount>),
    /// The oldest call left open is answered.
    Answer(Result<Option<u32>, DaemonError>),
    /// The first thing that is waited for is over.
    Elapsed,
    Reconnect,
    /// The accounts are read, and from now on that is refused, or not any more.
    Refused(bool),
    /// A notification asks for a page.
    Page(RequestedPage),
}

impl Event {
    fn input(input: Input) -> Self {
        Self::Input(Box::new(input))
    }
}

fn any_state() -> impl Strategy<Value = AccountState> {
    prop_oneof![
        3 => Just(AccountState::SetupNotFinished),
        2 => Just(AccountState::Syncing),
        2 => Just(AccountState::UpToDate),
        1 => Just(AccountState::SetupAgain),
        1 => Just(AccountState::FolderProblem),
        1 => Just(AccountState::DriveReplaced),
        1 => Just(AccountState::Waiting),
        1 => Just(AccountState::Paused),
        1 => Just(AccountState::Metered),
        1 => Just(AccountState::SignedOut),
        2 => Just(AccountState::SafetyStop),
    ]
}

fn any_choice() -> impl Strategy<Value = Choice> {
    prop_oneof![
        Just(Choice::Folder(FOLDER.to_owned())),
        Just(Choice::NotText),
        Just(Choice::Cancelled),
        Just(Choice::Unavailable),
    ]
}

// ---- Save diagnostics (DESIGN §9.5) ------------------------------------------------------------

const REPORT: &str = "asya-drive-diagnostics-2026-12-29.tar.gz";

/// Report `n`, with these files of 2 KiB.
fn report(n: u32, files: &[&str]) -> Reply {
    Reply::Diagnostics(Box::new(DiagnosticsPreview {
        id: id(n),
        files: files
            .iter()
            .map(|name| DiagnosticsFile {
                name: (*name).to_owned(),
                size: 2048,
                text: format!("{name} of report {n}\n"),
            })
            .collect(),
    }))
}

/// A file for a report, in a folder whose path means something to the user, or not.
fn report_file(path: Option<&str>) -> ReportFile {
    ReportFile {
        file: sealed(),
        folder: sealed(),
        name: REPORT.to_owned(),
        path: path.map(ToOwned::to_owned),
    }
}

impl Daemon {
    /// On the About tab, with "Save diagnostics" open and nothing prepared yet.
    fn saving() -> Self {
        let mut daemon = Self::syncing(AccountState::UpToDate);
        daemon.settings(tabs::ABOUT);
        daemon.effects.clear();
        daemon.act(Action::SaveDiagnostics);
        daemon
    }

    /// The same, with report 7 on screen.
    fn with_report() -> Self {
        let mut daemon = Self::saving();
        daemon.answer(Ok(report(7, &["version.txt", "log.txt"])));
        daemon
    }

    /// **Save…** was pressed: the number of the question where.
    fn asks_where(&mut self) -> u32 {
        self.act(Action::SaveReport);
        match self.effects.last() {
            Some(Effect::ChooseReportPlace(question)) => *question,
            other => panic!("nobody was asked where: {other:?}"),
        }
    }

    /// The user chose a place, and `file` is open there.
    fn opens(&mut self, file: &ReportFile) {
        let question = self.asks_where();
        self.input(Input::ReportPlace(
            question,
            Place::At("file:///tmp/report".to_owned()),
        ));
        self.input(Input::ReportFile(question, Ok(file.clone())));
    }

    /// The names of the files on screen, and what the first one holds.
    fn reported(&self) -> (Vec<String>, String) {
        let shown = self.dialog().diagnostics;
        (
            shown.rows.iter().map(|row| row.name.clone()).collect(),
            shown
                .files
                .first()
                .map(|file| file.text.clone())
                .unwrap_or_default(),
        )
    }
}

#[test]
fn a_report_is_read_before_it_is_saved() {
    let mut daemon = Daemon::saving();
    assert_eq!(daemon.asked.len(), 1);
    assert_eq!(*daemon.last(), Call::PrepareDiagnostics(false));
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::Diagnostics);
    assert_eq!(dialog.title, "Save diagnostics");
    assert_eq!(dialog.diagnostics.heading, "Preparing…");
    assert!(dialog.diagnostics.preparing);
    assert!(dialog.careful, "Enter alone saves nothing");
    // Nothing was read yet, so nothing is saved.
    daemon.act(Action::SaveReport);
    assert!(daemon.effects.is_empty(), "{:?}", daemon.effects);

    daemon.answer(Ok(report(7, &["version.txt", "accounts.txt", "log.txt"])));
    let shown = daemon.dialog().diagnostics;
    assert_eq!(shown.heading, "The archive holds:");
    assert_eq!(
        shown.spoken,
        "The archive holds 3 files: version.txt, accounts.txt and log.txt."
    );
    assert_eq!(shown.rows.len(), 3);
    assert_eq!(shown.rows[0].size, "2 KB");
    assert_eq!(shown.files[2].text, "log.txt of report 7\n");
    assert!(!shown.names && !shown.held && !shown.preparing);

    let question = daemon.asks_where();
    let dialog = daemon.dialog();
    assert!(dialog.primary.busy && dialog.diagnostics.held);
    // Once is enough, and the report stays as it is meanwhile.
    daemon.act(Action::SaveReport);
    daemon.input(Input::IncludeNames(true));
    assert!(!daemon.dialog().diagnostics.names);
    let address = "file:///home/alex/report.tar.gz".to_owned();
    daemon.input(Input::ReportPlace(question, Place::At(address.clone())));
    assert_eq!(
        daemon.effects,
        [
            Effect::ChooseReportPlace(question),
            Effect::OpenReportFile(question, address),
        ]
    );
    let file = report_file(Some(HOME));
    daemon.input(Input::ReportFile(question, Ok(file.clone())));
    assert_eq!(*daemon.last(), Call::SaveDiagnostics(id(7), file.clone()));
    assert!(daemon.dialog().primary.busy);
    daemon.answer(Ok(Reply::Done));

    assert_eq!(daemon.dialog().kind, DialogKind::None);
    let toast = daemon.view().toast;
    assert_eq!(toast.text, "Diagnostics saved");
    assert_eq!(toast.button.text, "Show in folder");
    daemon.act(Action::ShowSaved);
    assert_eq!(daemon.effects.last(), Some(&Effect::ShowReport(file)));
    assert_eq!(daemon.view().toast.serial, 0, "it has done its work");
    daemon.act(Action::ShowSaved);
    assert_eq!(daemon.effects.len(), 3, "there is nothing to show");
}

#[test]
fn a_report_is_offered_only_on_the_page_about_the_program() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.act(Action::SaveDiagnostics);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    daemon.settings(tabs::ABOUT);
    daemon.effects.clear();
    daemon.act(Action::Shortcuts);
    daemon.act(Action::SaveDiagnostics);
    assert_eq!(daemon.dialog().kind, DialogKind::Shortcuts);
    // Nothing of its own does anything without it.
    daemon.act(Action::CloseDialog);
    for input in [
        Input::Act(Action::PrepareReport),
        Input::Act(Action::SaveReport),
        Input::Act(Action::ShowSaved),
        Input::IncludeNames(true),
        Input::ReportPlace(1, Place::At("file:///tmp/a".to_owned())),
        Input::ReportFile(1, Ok(report_file(None))),
    ] {
        daemon.input(input);
    }
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    assert!(daemon.effects.is_empty(), "{:?}", daemon.effects);
}

#[test]
fn the_names_are_included_only_when_they_are_wanted() {
    let mut daemon = Daemon::with_report();
    daemon.input(Input::IncludeNames(true));
    assert_eq!(*daemon.last(), Call::PrepareDiagnostics(true));
    let dialog = daemon.dialog();
    assert!(dialog.diagnostics.names && dialog.diagnostics.preparing);
    // The one before stays on screen, so nothing jumps; it can't be saved.
    assert_eq!(daemon.reported().1, "version.txt of report 7\n");
    let before = dialog.diagnostics.serial;
    daemon.act(Action::SaveReport);
    assert!(daemon.effects.is_empty(), "{:?}", daemon.effects);

    // Cleared and ticked while one is prepared: the last word counts, and one runs at a time.
    daemon.input(Input::IncludeNames(false));
    assert_eq!(daemon.asked.len(), 1);
    daemon.answer(Ok(report(8, &["version.txt"])));
    assert_eq!(*daemon.last(), Call::PrepareDiagnostics(false));
    assert_eq!(
        daemon.reported().1,
        "version.txt of report 7\n",
        "one with names is not shown without the tick"
    );
    daemon.answer(Ok(report(9, &["version.txt"])));
    let shown = daemon.dialog().diagnostics;
    assert!(!shown.preparing && !shown.names);
    assert_eq!(shown.files[0].text, "version.txt of report 9\n");
    assert_ne!(shown.serial, before);
    assert_eq!(shown.spoken, "The archive holds 1 file: version.txt.");
    daemon.opens(&report_file(None));
    assert!(matches!(daemon.last(), Call::SaveDiagnostics(saved, _) if *saved == id(9)));
}

#[test]
fn a_report_that_cannot_be_prepared_says_why() {
    let mut daemon = Daemon::saving();
    daemon.refuse(DaemonError::Failed("the log can't be read".to_owned()));
    let dialog = daemon.dialog();
    assert_eq!(dialog.trouble, "Asya Drive couldn't prepare the report.");
    assert!(dialog.details.contains("diagnostics_not_prepared"));
    assert!(dialog.details.contains("the log can't be read"));
    assert_eq!(dialog.primary.text, "Try again");
    assert_eq!(dialog.diagnostics.heading, "");
    daemon.act(Action::CopyDetails);
    assert_eq!(daemon.effects, [Effect::Copy(dialog.details)]);
    daemon.act(Action::PrepareReport);
    assert_eq!(daemon.dialog().trouble, "");
    assert_eq!(*daemon.last(), Call::PrepareDiagnostics(false));

    // An older daemon doesn't know the call; one with names is not left out silently.
    daemon.answer(Err(CallError::Unsupported));
    let dialog = daemon.dialog();
    assert!(dialog.trouble.contains("is another version"));
    assert!(dialog.details.contains("unsupported"));

    // What was on screen is not what was asked for.
    let mut daemon = Daemon::with_report();
    daemon.input(Input::IncludeNames(true));
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(
        daemon.dialog().diagnostics.rows,
        [] as [crate::accounts::view::DiagnosticsRow; 0]
    );

    let mut daemon = Daemon::saving();
    daemon.refuse(DaemonError::NotAllowed(String::new()));
    assert_eq!(daemon.dialog().kind, DialogKind::Refused);
}

#[test]
fn a_place_that_cannot_be_written_to_asks_for_another() {
    let mut daemon = Daemon::with_report();
    let question = daemon.asks_where();
    daemon.input(Input::ReportPlace(question, Place::Cancelled));
    let dialog = daemon.dialog();
    assert_eq!((dialog.trouble.as_str(), dialog.primary.busy), ("", false));

    let question = daemon.asks_where();
    daemon.input(Input::ReportPlace(question, Place::Unavailable));
    let dialog = daemon.dialog();
    assert_eq!(
        dialog.trouble,
        "Asya Drive couldn't open your desktop's save dialog."
    );
    assert!(dialog.details.contains("no_file_chooser"));

    // The next try takes the sentence away.
    let question = daemon.asks_where();
    assert_eq!(daemon.dialog().trouble, "");
    daemon.input(Input::ReportPlace(
        question,
        Place::At("file:///usr/report".to_owned()),
    ));
    daemon.input(Input::ReportFile(
        question,
        Err("Permission denied".to_owned()),
    ));
    let dialog = daemon.dialog();
    assert_eq!(
        dialog.trouble,
        "Asya Drive can't write there. Choose another place."
    );
    assert!(dialog.details.contains("Permission denied"));
    assert!(!dialog.primary.busy);
    assert!(daemon.asked.is_empty(), "the daemon was not asked");
    // An answer to an older question counts no more.
    let old = question;
    let question = daemon.asks_where();
    daemon.input(Input::ReportPlace(old, Place::Cancelled));
    assert!(daemon.dialog().primary.busy);
    daemon.input(Input::ReportPlace(question, Place::Cancelled));
    assert!(!daemon.dialog().primary.busy);
}

#[test]
fn a_report_that_is_not_written_is_not_called_saved() {
    let mut daemon = Daemon::with_report();
    daemon.opens(&report_file(Some(HOME)));
    daemon.refuse(DaemonError::Failed("the disk is full".to_owned()));
    let dialog = daemon.dialog();
    assert!(dialog.trouble.contains("couldn't save the report"));
    assert!(dialog.details.contains("the disk is full"));
    assert!(!dialog.primary.busy);
    assert_eq!(daemon.view().toast.serial, 0);

    // The daemon has forgotten it: another one is prepared, and read first.
    daemon.opens(&report_file(Some(HOME)));
    daemon.refuse(DaemonError::UnknownCheck(String::new()));
    assert_eq!(*daemon.last(), Call::PrepareDiagnostics(false));
    assert!(daemon.dialog().trouble.contains("isn't saved yet"));
    let saves = |daemon: &Daemon| {
        daemon
            .calls
            .iter()
            .filter(|call| matches!(call, Call::SaveDiagnostics(..)))
            .count()
    };
    assert_eq!(saves(&daemon), 2);
    daemon.answer(Ok(report(8, &["version.txt"])));
    assert_eq!(saves(&daemon), 2, "nobody has read this one");
    assert!(
        daemon
            .dialog()
            .trouble
            .contains("Look at it, then save it.")
    );
    daemon.opens(&report_file(Some(HOME)));
    assert_eq!(daemon.dialog().trouble, "");
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.view().toast.text, "Diagnostics saved");

    let mut daemon = Daemon::with_report();
    daemon.opens(&report_file(None));
    daemon.refuse(DaemonError::NotAllowed(String::new()));
    assert_eq!(daemon.dialog().kind, DialogKind::Refused);
}

#[test]
fn a_daemon_lost_while_it_writes_leaves_a_word_about_the_file() {
    let mut daemon = Daemon::with_report();
    daemon.opens(&report_file(Some(HOME)));
    daemon.input(Input::Disconnected);
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.dialog.kind, DialogKind::None);
    assert_eq!(
        view.toast.text,
        "Asya Drive can't tell whether the diagnostics were saved. Check the file, or save them again."
    );

    // Nothing was being written: nothing to say.
    let mut daemon = Daemon::with_report();
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(daemon.view().toast.serial, 0);
}

#[test]
fn a_dialog_that_was_closed_leaves_no_question_open() {
    // While it is prepared: the late answer opens nothing.
    let mut daemon = Daemon::saving();
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    let (request, _) = daemon.asked.remove(0);
    daemon.act(Action::SaveDiagnostics);
    daemon.input(Input::Answered(request, Ok(report(6, &["old.txt"]))));
    assert!(daemon.dialog().diagnostics.preparing);
    daemon.answer(Ok(report(7, &["version.txt"])));
    assert_eq!(daemon.reported().0, ["version.txt"]);

    // While the desktop asks where, and while the file is opened: nothing is written.
    let question = daemon.asks_where();
    daemon.act(Action::Back);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    let place = Place::At("file:///tmp/a".to_owned());
    assert_eq!(daemon.effects.last(), Some(&Effect::CloseReportPlace));
    // Chosen in the moment the desktop's dialog was to close: it is not done, and not passed over.
    let unsaved = "The diagnostics weren't saved: their window was closed.";
    daemon.input(Input::ReportPlace(question, place.clone()));
    assert_eq!(daemon.view().toast.text, unsaved);
    daemon.input(Input::ToastShown(daemon.view().toast.serial));
    assert_eq!(daemon.view().toast.serial, 0);
    daemon.act(Action::SaveDiagnostics);
    daemon.answer(Ok(report(8, &["version.txt"])));
    let question = daemon.asks_where();
    daemon.input(Input::ReportPlace(question, place));
    daemon.effects.clear();
    daemon.act(Action::CloseDialog);
    assert_eq!(
        daemon.effects,
        [],
        "the desktop's dialog has closed already"
    );
    daemon.input(Input::ReportFile(question, Ok(report_file(None))));
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    assert_eq!(daemon.view().toast.text, unsaved);

    // Once it is written, how it ended is said all the same.
    let mut daemon = Daemon::with_report();
    daemon.opens(&report_file(None));
    daemon.act(Action::CloseDialog);
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.view().toast.text, "Diagnostics saved");
    let mut daemon = Daemon::with_report();
    daemon.opens(&report_file(None));
    daemon.act(Action::CloseDialog);
    daemon.refuse(DaemonError::UnknownCheck(String::new()));
    assert_eq!(
        daemon.view().toast.text,
        "Asya Drive couldn't save the diagnostics"
    );
    assert_eq!(daemon.dialog().kind, DialogKind::None);

    // The daemon has gone, and the report with it.
    let mut daemon = Daemon::with_report();
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn a_folder_that_does_not_open_is_named_only_where_that_helps() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.input(Input::ReportShown(
        report_file(Some("/home/alex/Reports")),
        ShowResult::Failed,
    ));
    let toast = daemon.view().toast;
    assert!(toast.text.contains("/home/alex/Reports"));
    daemon.act(Action::CopyPath);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::Copy("/home/alex/Reports".to_owned()))
    );

    // In the Flatpak its path is one nobody chose.
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.input(Input::ReportShown(report_file(None), ShowResult::Failed));
    let toast = daemon.view().toast;
    assert_eq!(
        toast.text,
        "Asya Drive couldn't open a file manager. The report is where you saved it."
    );
    assert_eq!(toast.button, Button::default());

    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.input(Input::ReportShown(report_file(None), ShowResult::Shown));
    assert_eq!(daemon.view().toast.serial, 0);
}

/// An answer that fits `call`; `n` picks which.
#[allow(clippy::too_many_lines, reason = "one arm for each call")]
fn fitting(call: &Call, n: u32) -> Reply {
    let check = match n % 3 {
        0 => usable(FolderCheckResult::Same),
        1 => usable(FolderCheckResult::New),
        _ => FolderCheck::refused(FolderRefusal::Home),
    };
    match call {
        Call::CheckFolder(..) | Call::LocateFolder(..) | Call::CheckForDrive(..) => {
            Reply::Check(Box::new(check))
        }
        Call::CountFolder(..) => Reply::Check(Box::new(match n % 3 {
            0 => usable(FolderCheckResult::Holds),
            _ => check,
        })),
        Call::Level(_, ask) => level(ask, &tree_of(n), &[]),
        Call::Selection(_) => Reply::Selection((0..n % 3).map(|n| format!("top{n}")).collect()),
        Call::Weigh(..) => Reply::Preview(Box::new(SelectionPreview {
            remove_folders: u64::from(n % 2),
            space: Some(if n.is_multiple_of(3) {
                Space::TooSmall
            } else {
                Space::Fits
            }),
            ..SelectionPreview::default()
        })),
        Call::Apply(..) => Reply::Applied(match n % 3 {
            0 => SelectionAnswer {
                result: SelectionResult::Applied,
                change: None,
            },
            1 => SelectionAnswer {
                result: SelectionResult::Waiting,
                change: Some(id(n)),
            },
            _ => SelectionAnswer {
                result: SelectionResult::SafetyStop,
                change: None,
            },
        }),
        Call::Change(..) => Reply::Done,
        Call::CheckNewVersion => {
            let answer = NewVersion {
                version: Some("1.2.0".to_owned()),
                ..NewVersion::new(match n % 3 {
                    0 => NewVersionResult::Newer,
                    1 => NewVersionResult::Newest,
                    _ => NewVersionResult::Offline,
                })
            };
            Reply::NewVersion(Box::new(answer), NOW)
        }
        Call::FinishSetup(..)
        | Call::FinishSetupAs(..)
        | Call::UseFolder(..)
        | Call::AdoptIn(..)
        | Call::DownloadAgain(_)
        | Call::GoOnWithFolder(..) => Reply::Setup(Box::new(match n % 3 {
            0 => answer(SetupResult::Ok),
            1 => SetupAnswer {
                check: Some(check),
                ..answer(SetupResult::Changed)
            },
            _ => answer(SetupResult::Failed),
        })),
        Call::PrepareAdopt(_) => Reply::Adoption(DriveAdoption {
            files: u64::from(n),
            excluded_folders: 0,
            drive_token: TOKEN.to_owned(),
            drive: None,
        }),
        Call::ReadClientFile(_) | Call::UseClientOf(_) => {
            Reply::Client(Box::new(if n.is_multiple_of(3) {
                ClientDraft {
                    problem: Some(ClientFileProblem::NotAClient),
                    ..ClientDraft::default()
                }
            } else {
                read(n)
            }))
        }
        Call::CheckClient(..) => Reply::ClientChecked(ClientCheck {
            draft: (!n.is_multiple_of(3)).then(|| id(n)),
            secret_problem: n.is_multiple_of(3).then_some(ClientSecretProblem::Empty),
            id_problem: None,
        }),
        Call::GooglePage(..) | Call::WebPage(..) => Reply::GooglePage(clients_page()),
        Call::IssueIds(..) => Reply::IssueItems(IssuePage {
            items: (0..n % 4).map(document).collect(),
            more: n.is_multiple_of(3),
        }),
        Call::AnswerLinks(..) | Call::RestoreDocuments(..) => Reply::Taken(n % 3),
        Call::ConflictIds(..) => Reply::Conflicts(ConflictPage {
            conflicts: (0..u64::from(n % 4)).map(conflicts::conflict).collect(),
            next: n.is_multiple_of(3).then_some(1),
            ..ConflictPage::default()
        }),
        Call::Decide(..) => {
            let (result, change) = match n % 4 {
                0 => (ConflictResult::Applied, None),
                1 => (ConflictResult::Waiting, Some(id(n))),
                2 => (ConflictResult::Changed, None),
                _ => (ConflictResult::UnderWay, None),
            };
            conflicts::decided(result, change, u64::from(n % 3))
        }
        Call::PlaceForFiles(..) => Reply::Check(Box::new(check)),
        Call::KeepEverythingIn(..) if n.is_multiple_of(5) => {
            Reply::FilesChanged(Box::new(ChangeFilesAnswer {
                place: Some(check),
                ..ChangeFilesAnswer::new(ChangeFilesResult::PlaceRefused)
            }))
        }
        Call::ChangeFiles(..) | Call::KeepEverythingIn(..) => {
            Reply::FilesChanged(Box::new(ChangeFilesAnswer::new(match n % 4 {
                0 => ChangeFilesResult::InUse,
                1 => ChangeFilesResult::NoSpace,
                _ => ChangeFilesResult::Ok,
            })))
        }
        Call::SetKept(..) | Call::FreeUp(..) => Reply::Files(Box::new(match n % 3 {
            0 => FilesAnswer::new(FilesResult::Ok),
            1 => FilesAnswer {
                change: Some(id(n)),
                ..FilesAnswer::new(FilesResult::Waiting)
            },
            _ => FilesAnswer::new(FilesResult::Refused),
        })),
        Call::FreedUp(..) => Reply::Freed(Box::new(FreedUp {
            freed_bytes: 1 << 20,
            stayed: u64::from(n % 2),
            files: (n % 2 == 1).then(stayed_file).into_iter().collect(),
            ..FreedUp::new(match n % 3 {
                0 => FreedUpResult::Done,
                1 => FreedUpResult::UnderWay,
                _ => FreedUpResult::Unreachable,
            })
        })),
        Call::PrepareDiagnostics(_) => report(n, &["version.txt", "log.txt"]),
        Call::AdoptDrive(..) => Reply::Adopted(AdoptResult::Ok),
        Call::OpenFolder(_) | Call::ShowFile(..) => Reply::Shown(ShowResult::Failed),
        Call::SetLogin(on) => Reply::Login(StartAtLogin {
            on: (!n.is_multiple_of(3)).then_some(*on),
            answer: n.is_multiple_of(2).then_some(LoginAnswer::Asking),
            details: None,
        }),
        Call::AnswerStop(..) => Reply::StopAnswer(match n % 4 {
            0 => StopAnswer::Ok,
            1 => StopAnswer::Changed,
            2 => StopAnswer::NotOffered,
            _ => StopAnswer::Unknown,
        }),
        _ => Reply::Started(id(n)),
    }
}

/// A few folders in each other.
fn tree_of(n: u32) -> Vec<(String, RemoteSubfolder)> {
    let folder = |parent: &str, id: String, has_subfolders| {
        let folder = RemoteSubfolder {
            name: id.clone(),
            id,
            has_subfolders,
            ..RemoteSubfolder::default()
        };
        (parent.to_owned(), folder)
    };
    let mut folders = Vec::new();
    for top in 0..n % 4 {
        folders.push(folder(TOP, format!("top{top}"), true));
        folders.push(folder(&format!("top{top}"), format!("sub{top}"), false));
    }
    folders
}

fn any_row() -> impl Strategy<Value = String> {
    prop_oneof![
        any_folder(),
        Just("failed".to_owned()),
        Just("reading".to_owned()),
        Just("group TryLater Fix".to_owned()),
        Just("group ChangedInTrash Fix".to_owned()),
        Just("group LinkDeleted Fix".to_owned()),
        Just("group LinkInTrash Fix".to_owned()),
        (0u32..250).prop_map(|n| format!("file {}", id(n))),
    ]
}

fn stayed_file() -> StayedFile {
    StayedFile {
        path: "Work/a.txt".to_owned(),
        reason: StayedReason::Open,
    }
}

fn any_files() -> impl Strategy<Value = Chosen> {
    prop_oneof![
        3 => (0usize..3, any::<bool>()).prop_map(|(count, elsewhere)| Chosen::Files {
            paths: vec![b"/home/alex/OneDrive/Work".to_vec(); count],
            elsewhere,
        }),
        1 => Just(Chosen::Cancelled),
        1 => Just(Chosen::Unavailable),
    ]
}

fn any_folder() -> impl Strategy<Value = String> {
    prop_oneof![
        (0u32..4).prop_map(|n| format!("folder top{n}")),
        (0u32..4).prop_map(|n| format!("folder sub{n}")),
        Just(format!("read {TOP}")),
        Just("files".to_owned()),
    ]
}

fn any_client_file() -> impl Strategy<Value = ClientFile> {
    prop_oneof![
        3 => Just(()).prop_map(|()| ClientFile::Given(sealed())),
        1 => Just(ClientFile::Unreadable("no permission".to_owned())),
        1 => Just(ClientFile::Cancelled),
        1 => Just(ClientFile::Unavailable),
    ]
}

#[allow(clippy::too_many_lines, reason = "one arm for each event")]
fn any_event() -> impl Strategy<Value = Event> {
    let account = (1u32..4).prop_map(id);
    prop_oneof![
        6 => proptest::sample::select(Action::ALL.to_vec())
            .prop_map(|action| Event::input(Input::Act(action))),
        4 => ((99u32..102).prop_map(id), any_sign_in_step())
            .prop_map(|(id, step)| Event::input(Input::SignIn(id, step))),
        3 => ((99u32..102).prop_map(id), any_sign_out_step())
            .prop_map(|(id, step)| Event::input(Input::SignOut(id, step))),
        1 => (1u32..5).prop_map(|n| Event::input(Input::Show(id(n)))),
        2 => account.clone().prop_map(|id| Event::input(Input::AskSignOut(id))),
        1 => account.clone().prop_map(|id| Event::input(Input::ChangeClientId(id))),
        1 => account.clone().prop_map(|id| Event::input(Input::AccountChanged(id))),
        1 => Just(Event::input(Input::SaveClientId(CLIENT.to_owned()))),
        3 => prop_oneof![Just("onedrive"), Just("google"), Just("something_new")]
            .prop_map(|name| Event::input(Input::ChooseService(name.to_owned()))),
        3 => prop_oneof![Just(GOOGLE_ID), Just(""), Just("GOCSPX-madeup")]
            .prop_map(|text| Event::input(Input::TypeClient(TypedId::of(text), sealed()))),
        2 => any_client_file().prop_map(|file| Event::input(Input::ClientFile(file))),
        1 => (1u32..4).prop_map(|n| Event::input(Input::UseClientOf(id(n)))),
        1 => (1u32..4).prop_map(|n| Event::input(Input::ClientHelp(id(n)))),
        2 => prop_oneof![Just("invalid_client"), Just("access_denied"), Just("new")]
            .prop_map(|code| Event::input(Input::GoogleSays(code.to_owned()))),
        1 => (account.clone(), "[ab ]{0,2}")
            .prop_map(|(id, name)| Event::input(Input::Rename(id, name))),
        1 => (account, "[ab ]{0,2}")
            .prop_map(|(id, name)| Event::input(Input::TypeName(id, name))),
        1 => Just(Event::input(Input::Closing)),
        1 => any::<bool>().prop_map(|on| Event::input(Input::Focused(on))),
        1 => (0u32..6).prop_map(|serial| Event::input(Input::ToastShown(serial))),
        2 => (1u32..4).prop_map(|n| Event::input(Input::TreeChanged(id(n)))),
        // An account whose setup is done, with its page for the folders.
        3 => (1u32..4).prop_map(|n| Event::Folders(id(n))),
        6 => any_folder().prop_map(|key| Event::input(Input::TurnRow(key))),
        1 => any_folder().prop_map(|key| Event::input(Input::OpenBeside(key))),
        1 => (0u32..6, any::<bool>())
            .prop_map(|(serial, held)| Event::input(Input::ToastHeld(serial, held))),
        2 => ((99u32..102).prop_map(id), proptest::sample::select(vec![
            ChangeResult::Applied,
            ChangeResult::Cancelled,
            ChangeResult::Failed,
            ChangeResult::Changed,
            ChangeResult::NotOffered,
            ChangeResult::UnderWay,
            ChangeResult::Unknown,
        ]))
            .prop_map(|(change, result)| Event::input(Input::ChangeFinished(
                change,
                ChangeOutcome { result, details: None },
            ))),
        1 => (1u32..4).prop_map(|n| Event::input(Input::OpenFolder(id(n)))),
        2 => "[/ab ]{0,3}".prop_map(|text| Event::input(Input::TypeFolder(text))),
        2 => any_choice().prop_map(|choice| Event::input(Input::FolderChosen(choice))),
        2 => any_files().prop_map(|chosen| Event::input(Input::FilesChosen(chosen))),
        2 => (1u32..4, proptest::sample::select(vec![
            Action::ChangeFiles,
            Action::StopEverything,
            Action::ShowStillOnline,
        ]))
            .prop_map(|(n, action)| Event::input(Input::ActOnAccount(id(n), action))),
        2 => prop_oneof![Just("Work"), Just("gone")]
            .prop_map(|path| Event::input(Input::StopKeeping(path.to_owned()))),
        1 => prop_oneof![Just("7"), Just("none")]
            .prop_map(|fetch| Event::input(Input::StopFetch(fetch.to_owned()))),
        1 => any::<bool>().prop_map(|on| Event::input(Input::FreeUpNow(on))),
        2 => (1u32..4, 0u32..5).prop_map(|(n, how)| Event::Here(id(n), how)),
        3 => any_row().prop_map(|key| Event::input(Input::OpenRow(key))),
        2 => any_row().prop_map(|key| Event::input(Input::PressRow(key))),
        3 => (any_row(), proptest::sample::select(vec![
            Action::BringBackLink,
            Action::BinDocument,
            Action::RestoreDocument,
            Action::SeeOnWeb,
            Action::BinDocuments,
            Action::SeeWebTrash,
        ]))
            .prop_map(|(key, action)| Event::input(Input::ActOnRow(key, action))),
        1 => Just(Event::input(Input::ConflictsChanged(id(1)))),
        4 => (0u64..5, proptest::sample::select(vec![
            Action::KeepDriveVersion,
            Action::KeepHereVersion,
            Action::KeepBoth,
            Action::KeepAllBoth,
            Action::ShowHereVersion,
        ]))
            .prop_map(|(key, action)| Event::input(Input::ActOnConflict(
                key.to_string(),
                "generation".to_owned(),
                action,
            ))),
        1 => any_row().prop_map(|key| Event::input(Input::CopyRow(key))),
        1 => any_row().prop_map(|key| Event::input(Input::CopyRowDetails(key))),
        2 => (0_u32..6).prop_map(|question| Event::input(Input::AnswerFolder(question))),
        1 => any_row().prop_map(|key| Event::input(Input::ShowRow(key))),
        2 => (any_row(), any_row()).prop_map(|(from, to)| Event::input(Input::RowsSeen(from, to))),
        3 => (1u32..3, proptest::sample::select(vec!["bringBack", "applyDeletions", "none"]))
            .prop_map(|(stop, choice)| {
                Event::input(Input::AnswerStop(id(stop), choice.to_owned()))
            }),
        2 => prop::collection::vec((1u32..3).prop_map(|n| stop(n, StopSide::Local)), 0..3)
            .prop_map(Event::Stops),
        2 => (0u64..3, 0u64..3, 0u64..2).prop_map(|(fix, trashed, links)| Event::Issues(vec![
            counted_in(IssueGroup::TryLater, IssueSection::Fix, fix),
            counted_in(IssueGroup::ChangedInTrash, IssueSection::Fix, trashed),
            counted_in(IssueGroup::LinkDeleted, IssueSection::Fix, links),
            counted_in(IssueGroup::LinkInTrash, IssueSection::Fix, links),
        ])),
        3 => Just(Event::Elapsed),
        2 => (proptest::sample::subsequence(vec![1, 2, 3], 0..=3), any_state())
            .prop_map(|(numbers, state)| Event::Accounts(numbers, state)),
        5 => prop_oneof![
            4 => (99u32..102).prop_map(|n| Ok(Some(n))),
            1 => Just(Ok(None)),
            1 => Just(Err(DaemonError::Busy(String::new()))),
            1 => Just(Err(DaemonError::NotAllowed(String::new()))),
            1 => Just(Err(DaemonError::UnknownAccount(String::new()))),
        ].prop_map(Event::Answer),
        1 => Just(Event::Reconnect),
        2 => any::<bool>().prop_map(Event::Refused),
        2 => any_requested_page().prop_map(Event::Page),
        1 => (0usize..5).prop_map(|tab| Event::input(Input::Tab(tab))),
        2 => (
            proptest::sample::select(vec![Switch::Login, Switch::Tray, Switch::Metered]),
            any::<bool>(),
        )
            .prop_map(|(switch, on)| Event::input(Input::Switch(switch, on))),
        2 => any::<bool>().prop_map(|names| Event::input(Input::IncludeNames(names))),
        3 => (1u32..8, prop_oneof![
            3 => Just(Place::At("file:///tmp/report".to_owned())),
            1 => Just(Place::Cancelled),
            1 => Just(Place::Unavailable),
        ])
            .prop_map(|(question, place)| Event::input(Input::ReportPlace(question, place))),
        3 => (1u32..8, any::<bool>()).prop_map(|(question, opened)| {
            let file = if opened {
                Ok(report_file(None))
            } else {
                Err("no permission".to_owned())
            };
            Event::input(Input::ReportFile(question, file))
        }),
        1 => proptest::sample::select(ColourChoice::ALL.to_vec())
            .prop_map(|look| Event::input(Input::ChooseAppearance(look))),
    ]
}

fn any_requested_page() -> impl Strategy<Value = RequestedPage> {
    let page = proptest::sample::select(vec![
        ReportedPage::Welcome,
        ReportedPage::AddAccount,
        ReportedPage::Account,
        ReportedPage::Settings,
        ReportedPage::SafetyStop,
        ReportedPage::Files,
        ReportedPage::Activity,
        ReportedPage::Conflicts,
        ReportedPage::ChooseFolders,
    ]);
    (
        prop::option::of(page),
        prop::option::of((1u32..5).prop_map(id)),
        prop::option::of(any::<bool>()),
        prop::option::of(any::<bool>()),
    )
        .prop_map(|(page, account, sign_in, files_here)| RequestedPage {
            page,
            account,
            sign_in,
            files_here,
        })
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// Whatever happens in whatever order, the window never says something untrue: welcome only
    /// without accounts, a sign-in error only for a sign-in, a dialog only for an account that
    /// is there or is being signed out, and the sidebar's selection is always a row.
    #[test]
    fn no_order_of_events_breaks_the_window(
        several in any::<bool>(),
        api_off in any::<bool>(),
        events in prop::collection::vec(any_event(), 0..60),
    ) {
        let mut daemon = Daemon::new(vec![
            summary(1, AccountState::SetupNotFinished),
            summary(2, AccountState::SetupNotFinished),
        ]);
        if several {
            daemon.providers = both_services();
            daemon.accounts[1].provider = "google".to_owned();
        }
        daemon.facts.problem = api_off.then_some(TreeProblem::ApiNotEnabled);
        daemon.connect();
        daemon.check = None;
        // Sometimes the daemon knows its folders at once, sometimes they come in any order too.
        daemon.folders = several.then(|| tree_of(3));
        daemon.preview = None;
        daemon.items = (0..250).map(document).collect();
        daemon.two_way = several;
        daemon.stop_files = 250;
        // Sometimes the service has files on demand, and sometimes it is one of before.
        daemon.here = several.then(on_demand::opened);
        daemon.kept = vec![on_demand::kept("Work")];
        for event in events {
            match event {
                Event::Input(input) => daemon.input(*input),
                Event::Accounts(numbers, state) => {
                    let setup_finished = state != AccountState::SetupNotFinished;
                    daemon.path = setup_finished.then(|| FOLDER.to_owned());
                    daemon.accounts = numbers
                        .into_iter()
                        .map(|n| AccountSummary {
                            setup_finished,
                            provider: if several && n > 1 { "google" } else { "onedrive" }
                                .to_owned(),
                            ..summary(n, state)
                        })
                        .collect();
                    daemon.input(Input::AccountsChanged);
                }
                Event::Folders(id) => {
                    if let Some(account) = daemon.accounts.iter_mut().find(|known| known.id == id) {
                        account.setup_finished = true;
                        account.state = AccountState::UpToDate;
                    }
                    daemon.path = Some(FOLDER.to_owned());
                    daemon.input(Input::AccountsChanged);
                    daemon.input(Input::ChooseFolders(id));
                }
                Event::Here(id, how) => {
                    daemon.here = on_demand::any_here(how);
                    daemon.input(Input::FilesHereChanged(id));
                }
                Event::Stops(stops) => {
                    daemon.stops = stops;
                    daemon.input(Input::AccountChanged(id(1)));
                }
                Event::Issues(issues) => {
                    daemon.issues = issues;
                    daemon.input(Input::IssuesChanged(id(1)));
                }
                Event::Answer(result) => {
                    if !daemon.asked.is_empty() {
                        let (request, call) = daemon.asked.remove(0);
                        let result = match result {
                            Ok(Some(n)) => Ok(fitting(&call, n)),
                            Ok(None) => Ok(Reply::Done),
                            Err(error) => Err(CallError::Refused(error)),
                        };
                        daemon.input(Input::Answered(request, result));
                    }
                }
                Event::Elapsed => {
                    let first = daemon
                        .effects
                        .iter()
                        .position(|effect| matches!(effect, Effect::Wait(..)));
                    if let Some(first) = first
                        && let Effect::Wait(timer, _) = daemon.effects.remove(first)
                    {
                        daemon.input(Input::Elapsed(timer));
                    }
                }
                Event::Page(page) => {
                    daemon.page.set(page);
                    daemon.input(Input::PageRequested);
                }
                Event::Refused(refused) => {
                    daemon.accounts_error = refused.then(|| {
                        CallError::Refused(DaemonError::Failed(String::new()))
                    });
                    daemon.input(Input::AccountsChanged);
                }
                Event::Reconnect => {
                    daemon.input(Input::Disconnected);
                    daemon.asked.clear();
                    daemon.connect();
                }
            }
            let view = daemon.view();
            prop_assert_eq!(view.screen == Screen::Welcome,
                view.rows.is_empty()
                    && !matches!(view.screen, Screen::Unavailable | Screen::AddAccount | Screen::Folder
                        | Screen::Choose | Screen::Services | Screen::GoogleClient | Screen::SwitchOn));
            prop_assert!(several || !matches!(view.screen, Screen::Services | Screen::GoogleClient));
            if view.screen == Screen::GoogleClient {
                prop_assert_eq!(view.sign_in.primary.action, Some(Action::StartSignIn));
                prop_assert!(!view.sign_in.title.is_empty() && !view.google.choose.text.is_empty());
            }
            if view.screen == Screen::SwitchOn {
                prop_assert!(!view.switch_on.body.is_empty() && !view.setup.cancel.text.is_empty());
            }
            prop_assert_eq!(view.current.is_none(), view.rows.is_empty());
            prop_assert!(view.current.is_none_or(|row| row < view.rows.len()));
            prop_assert!(!view.sidebar || !view.rows.is_empty());
            prop_assert_eq!(view.toast.serial == 0, view.toast.text.is_empty());
            if view.screen == Screen::AddAccount {
                prop_assert!(!view.sign_in.title.is_empty());
                prop_assert!(!matches!(view.dialog.kind,
                    DialogKind::SignIn | DialogKind::ClientId | DialogKind::SignOut));
            }
            if view.screen == Screen::Folder {
                // Nothing starts without a checked folder, and there is always a way out.
                prop_assert!(!view.setup.can_start
                    || (!view.setup.held && !view.setup.result.text.is_empty()));
                prop_assert!(!view.setup.cancel.text.is_empty());
                prop_assert!(!matches!(view.dialog.kind,
                    DialogKind::SignIn | DialogKind::ClientId | DialogKind::Folder));
            }
            if view.screen == Screen::Stop {
                // Only the stop on the page can be answered, and only once.
                prop_assert_eq!(view.stop.id.is_empty(), view.stop.cards.is_empty());
                prop_assert!(!view.stop.title.is_empty());
                prop_assert!(!view.stop.id.is_empty()
                    || view.stop.loading
                    || !view.stop.check.text.is_empty());
            }
            if matches!(view.screen, Screen::Files | Screen::Activity | Screen::StopFiles) {
                // There is always something on the page, and no row twice.
                prop_assert!(view.list.loading
                    || !view.list.empty_title.is_empty()
                    || !view.list_rows.is_empty());
                let keys: std::collections::HashSet<&str> =
                    view.list_rows.iter().map(|row| row.key.as_str()).collect();
                prop_assert_eq!(keys.len(), view.list_rows.len());
            } else if view.screen == Screen::Choose {
                // The tree or what stands in its place, never both, and always a way out.
                prop_assert_eq!(view.list_rows.is_empty(), !view.choose.place.title.is_empty());
                let keys: std::collections::HashSet<&str> =
                    view.list_rows.iter().map(|row| row.key.as_str()).collect();
                prop_assert_eq!(keys.len(), view.list_rows.len());
                prop_assert!(!view.choose.cancel.text.is_empty());
                prop_assert!(!view.choose.summary.text.is_empty());
                prop_assert!(!view.choose.can_apply || !view.choose.held);
            } else if view.screen != Screen::Unavailable {
                // That page covers the others, which stay as they were.
                prop_assert!(view.list_rows.is_empty());
            }
            if view.screen == Screen::FilesHere {
                // It always says something.
                prop_assert!(!view.files.caption.is_empty());
                prop_assert!(view.files.loading
                    || !view.files.trouble.is_empty()
                    || !view.files.keep_folder.text.is_empty());
            }
            if view.dialog.kind == DialogKind::ChangeFiles {
                prop_assert!(!view.dialog.body.is_empty() && !view.dialog.cancel.text.is_empty());
                prop_assert!(!view.dialog.blocked || !view.dialog.trouble.is_empty());
            }
            // GitHub is asked only while the card says so, and the card can always be used.
            let card = &view.new_version;
            let looking = card.check.action == Some(Action::CancelVersion);
            prop_assert!(!looking || view.screen == Screen::Settings && view.tab == tabs::ABOUT);
            prop_assert!(!card.shown || !card.title.is_empty() && !card.check.text.is_empty()
                || !card.open.text.is_empty());
            if view.dialog.kind != DialogKind::None {
                prop_assert!(!view.dialog.title.is_empty());
            }
            if view.dialog.kind == DialogKind::Diagnostics {
                // Only what is on screen can be saved; without anything it is tried again.
                let report = &view.dialog.diagnostics;
                let primary = &view.dialog.primary;
                prop_assert!(!view.dialog.cancel.busy);
                prop_assert_eq!(report.rows.len(), report.files.len());
                prop_assert!(report.preparing
                    || report.rows.is_empty() == (primary.action == Some(Action::PrepareReport)));
                prop_assert_eq!(report.held, primary.busy);
            }
            // Every state has a way on: a button that can be pressed, or work under way.
            if matches!(view.dialog.kind, DialogKind::SignIn | DialogKind::ClientId) {
                let cancel = &view.dialog.cancel;
                // What Google's page says has its way back among the text (DESIGN §18.6).
                let shown = &view.sign_in;
                let goes_back = [&shown.primary, &shown.secondary, &shown.waits]
                    .iter()
                    .any(|button| button.action == Some(Action::BackToWaiting) && !button.busy);
                prop_assert!(goes_back || !cancel.busy && !cancel.text.is_empty());
            }
        }
        // Nothing the daemon runs for this window is left behind: a new one starts clean.
        daemon.input(Input::Disconnected);
        daemon.asked.clear();
        daemon.connect();
        prop_assert!(!matches!(daemon.dialog().kind,
            DialogKind::SignIn | DialogKind::SignOut | DialogKind::GoogleClient
                | DialogKind::Documents | DialogKind::Diagnostics));
    }

    /// The steps of one sign-in, in any order and with the id arriving anywhere among them,
    /// show the same as the same steps after the id.
    #[test]
    fn the_moment_the_id_arrives_changes_nothing(
        steps in prop::collection::vec(any_sign_in_step(), 0..12),
        at in 0usize..12,
    ) {
        let run = |at: usize| {
            let mut daemon = Daemon::with(1);
            daemon.act(Action::AddAccount);
            daemon.act(Action::StartSignIn);
            for (index, step) in steps.iter().enumerate() {
                if index == at {
                    daemon.answer(Ok(Reply::Started(id(100))));
                }
                daemon.step(step.clone());
            }
            if at >= steps.len() {
                daemon.answer(Ok(Reply::Started(id(100))));
            }
            let view = daemon.view();
            (view.screen, view.sign_in, view.toast)
        };
        prop_assert_eq!(run(at), run(0));
    }
}
