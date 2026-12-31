//! The program itself, run as a user runs it, against the daemon's own D-Bus interface with a
//! fake core behind it: on a private bus on Linux, over a pipe or a socket of the test's own on Windows and a Mac.
//! Nothing here reaches the user's own daemon (`common`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

use std::{
    path::Path,
    process::{Output, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_ipc::{
    About, CallerPolicy, DaemonInterface, Event,
    testing::{
        FakeAccount, FakeBackend, FakeFiles, FakeLibraries, FakeLibrary, FakeState, FakeSyncing,
        FakeTree,
    },
    types::{
        AbsentFolder, Access, AccountDetails, AccountKind, AccountState, AccountStatus,
        AccountStorage, AccountSummary, AddLibraryAnswer, AddResult, AddressAnswer, AddressFolder,
        AddressLeadsTo, AlwaysKept, ChangeFilesAnswer, ChangeFilesResult, Conflict, ConflictResult,
        ConflictVersion, DriveAdoption, FilesAnswer, FilesMode, FilesNotOpened, FilesResult,
        FolderCheck, FolderCheckResult, FolderContents, FolderFiles, FolderProblem, FolderRefusal,
        FolderTreeStatus, FoundLibrary, FoundSite, FreedUp, FreedUpResult, InstallKind, IssueCount,
        IssueGroup, IssueItem, IssueReason, IssueSection, KeptVersion, LeavingWait, LibraryHere,
        LoginAnswer, NewVersion, NewVersionResult, NotOpenedReason, OutOfReach, PathRefusal,
        PermissionAccess, RefusedPath, RemoteFolderPage, RemoteSubfolder, RemovalFolder,
        SafetyStop, SelectionPreview, SelectionResult, SetupAnswer, SetupResult, SignInError,
        SignInStep, SiteLibraryPage, SitePage, SitesReason, SitesTrouble, Space, StartAtLogin,
        StayedFile, StayedReason, StopChoice, StopFile, StopReason, StopSide, StorageLevel,
        SyncProgress, TreeProblem, WhenOpened, WhenOpenedResult, Writing,
    },
};
use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

mod common;

use common::{Service, System};

const PROGRAM: &str = env!("CARGO_BIN_EXE_asya-drive-cli");

fn account(n: u8, name: &str, email: &str) -> FakeAccount {
    FakeAccount {
        summary: AccountSummary {
            id: format!("{n:032x}"),
            name: name.to_owned(),
            provider: "onedrive".to_owned(),
            kind: AccountKind::Personal,
            email: email.to_owned(),
            state: AccountState::SetupNotFinished,
            setup_finished: false,
        },
        status: AccountStatus::new(AccountState::SetupNotFinished, email.to_owned()),
        storage: AccountStorage {
            used: None,
            total: None,
            level: StorageLevel::Normal,
            updated_at: None,
            checking: false,
            last_error: None,
            used_in_drive: None,
            used_in_trash: None,
        },
        details: AccountDetails {
            client_id: String::new(),
            builtin_client_id: true,
            path: None,
        },
    }
}

fn contents(folders: u64, files: u64, bytes: u64) -> FolderContents {
    FolderContents {
        folders,
        files,
        bytes,
    }
}

fn sub(id: &str, name: &str, has_subfolders: bool, bytes: u64) -> RemoteSubfolder {
    RemoteSubfolder {
        id: id.to_owned(),
        name: name.to_owned(),
        has_subfolders,
        excluded: false,
        partly: false,
        leaving: false,
        contents: Some(contents(u64::from(has_subfolders), 1, bytes)),
    }
}

/// Documents with Work in it, Pictures, and a name that would clear the screen and turn the text
/// around.
fn tree() -> FakeTree {
    let page = |id: &str, path: &[&str], subfolders| RemoteFolderPage {
        id: id.to_owned(),
        path: path.iter().map(|&name| name.to_owned()).collect(),
        contents: Some(contents(4, 5, 4096)),
        subfolders,
        ..RemoteFolderPage::default()
    };
    FakeTree {
        status: FolderTreeStatus {
            complete: true,
            up_to_date: true,
            revision: 7,
            ..FolderTreeStatus::default()
        },
        folders: vec![
            page(
                "ROOT",
                &[],
                vec![
                    sub("DOC", "Documents", true, 2048),
                    RemoteSubfolder {
                        excluded: true,
                        ..sub("PIC", "Pictures", false, 1_258_291)
                    },
                    sub("BAD", "x\u{1b}[2J\u{202e}y\nz", false, 0),
                ],
            ),
            page("DOC", &["Documents"], vec![sub("WORK", "Work", false, 12)]),
        ],
        ..FakeTree::default()
    }
}

struct World {
    system: System,
    fake: Arc<FakeBackend>,
    daemon: Service,
}

impl World {
    /// A daemon with `accounts` and [`tree`], which takes `own` for its own programs.
    async fn trusting(accounts: Vec<FakeAccount>, own: &Path) -> Self {
        let system = System::new();
        let fake = Arc::new(FakeBackend::new(FakeState {
            accounts,
            tree: tree(),
            ..FakeState::default()
        }));
        let about = About {
            version: "1".to_owned(),
            redirect_uri: "http://localhost".to_owned(),
        };
        let own = std::fs::canonicalize(own).unwrap();
        let interface = DaemonInterface::new(about, fake.clone(), CallerPolicy::trusting([own]));
        let daemon = system.serve(interface).await;
        Self {
            system,
            fake,
            daemon,
        }
    }

    async fn new(accounts: Vec<FakeAccount>) -> Self {
        Self::trusting(accounts, Path::new(PROGRAM)).await
    }

    async fn run(&self, arguments: &[&str]) -> Ran {
        run(&self.system, arguments, true).await
    }
}

struct Ran {
    code: i32,
    out: String,
    err: String,
}

/// The program in `system`, which has nothing of the user's.
fn program(system: &System, arguments: &[&str], unchecked: bool) -> tokio::process::Command {
    let mut command = system.command(PROGRAM, unchecked);
    command
        .args(arguments)
        .env_remove("ASYA_DRIVE_LOG")
        // A machine without a desktop.
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    command.into()
}

/// Runs the program until it ends.
async fn run(system: &System, arguments: &[&str], unchecked: bool) -> Ran {
    let Output {
        status,
        stdout,
        stderr,
    } = tokio::time::timeout(
        Duration::from_secs(40),
        program(system, arguments, unchecked)
            // Nobody to ask, wherever the tests run.
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .unwrap()
    .unwrap();
    Ran {
        code: status.code().unwrap(),
        out: String::from_utf8(stdout).unwrap(),
        err: String::from_utf8(stderr).unwrap(),
    }
}

/// Runs the program at a terminal of the test's own, where `typed` was typed. A test has none on Windows.
#[cfg(unix)]
async fn at_a_terminal(world: &World, arguments: &[&str], typed: &str) -> Ran {
    use rustix::{
        fs::{Mode, OFlags, open},
        pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt},
    };

    let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
    let ours = openpt(flags).unwrap();
    grantpt(&ours).unwrap();
    unlockpt(&ours).unwrap();
    let name = ptsname(&ours, Vec::new()).unwrap();
    let flags = OFlags::RDWR | OFlags::NOCTTY;
    let terminal = open(name.as_c_str(), flags, Mode::empty()).unwrap();
    // It waits there until it is read.
    rustix::io::write(&ours, typed.as_bytes()).unwrap();
    let output = program(&world.system, arguments, true)
        .stdin(Stdio::from(terminal))
        .kill_on_drop(true)
        .output();
    let output = tokio::time::timeout(Duration::from_secs(40), output).await;
    let Output {
        status,
        stdout,
        stderr,
    } = output.unwrap().unwrap();
    Ran {
        code: status.code().unwrap(),
        out: String::from_utf8(stdout).unwrap(),
        err: String::from_utf8(stderr).unwrap(),
    }
}

/// Whether `text` says `parts` one after the other.
fn says_in_order(text: &str, parts: &[&str]) -> bool {
    let mut rest = text;
    parts.iter().all(|part| {
        rest.split_once(part).is_some_and(|(_, after)| {
            rest = after;
            true
        })
    })
}

fn one() -> Vec<FakeAccount> {
    vec![account(1, "Personal", "ada@example.com")]
}

fn two() -> Vec<FakeAccount> {
    let mut accounts = one();
    accounts.push(account(2, "Contoso", "ada@contoso.example"));
    accounts
}

#[tokio::test(flavor = "multi_thread")]
async fn the_top_level_is_shown_with_dangerous_names_escaped() {
    let world = World::new(one()).await;
    let ran = world.run(&["folders"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""), "{}", ran.out);
    let lines: Vec<&str> = ran.out.lines().collect();
    assert_eq!(
        lines,
        [
            "       SIZE     FILES  FOLDER",
            "       4 KB         5  /",
            "       2 KB         1    Documents",
            "     1.2 MB         1    Pictures  (not kept)",
            "    0 bytes         1    x\\u{1b}[2J\\u{202e}y\\nz",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_and_a_depth_are_followed() {
    let world = World::new(two()).await;
    let ran = world.run(&["folders", "contoso", "--depth", "2"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(ran.out.contains("    Documents\n"), "{}", ran.out);
    assert!(ran.out.contains("      Work\n"), "{}", ran.out);
    for account in ["ADA@example.com", "Personal", &format!("{:032x}", 1)] {
        let ran = world.run(&["folders", account, "Documents"]).await;
        assert_eq!(ran.code, 0, "{}", ran.err);
        assert!(ran.out.contains("  /Documents\n"), "{}", ran.out);
        assert!(!ran.out.contains("Pictures"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn json_holds_the_names_as_they_are() {
    let world = World::new(one()).await;
    let ran = world.run(&["folders", "--json", "--depth", "9"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(!ran.out.contains(['\u{1b}', '\u{202e}']));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["status"]["complete"], true);
    assert_eq!(shown["folder"]["contents"]["bytes"], 4096);
    let folders = shown["folders"].as_array().unwrap();
    let paths: Vec<String> = folders
        .iter()
        .map(|folder| folder["path"].to_string())
        .collect();
    assert_eq!(paths.len(), 4);
    assert_eq!(folders[1]["path"], serde_json::json!(["Documents", "Work"]));
    assert_eq!(folders[3]["path"][0], "x\u{1b}[2J\u{202e}y\nz");

    let ran = world.run(&["accounts", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["accounts"][0]["email"], "ada@example.com");
    assert_eq!(shown["accounts"][0]["state"], "setup_not_finished");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_large_folder_is_shown_whole() {
    let world = World::new(one()).await;
    world.fake.state().tree.folders[0].subfolders = (0..1201)
        .map(|n| sub(&format!("ID{n:05}"), &format!("F{n:05}"), false, 1))
        .collect();
    let ran = world.run(&["folders"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(ran.out.lines().count(), 1203);
    assert!(ran.out.ends_with("F01200\n"));
}

/// The daemon gives the names before the sizes are worked out; the program waits for them.
#[tokio::test(flavor = "multi_thread")]
async fn sizes_that_come_late_are_waited_for() {
    let world = World::new(one()).await;
    let whole = world.run(&["folders"]).await;
    assert_eq!(whole.code, 0, "{}", whole.err);
    {
        let mut state = world.fake.state();
        state.tree.sizes_late = true;
        state.tree.summary.files = Some(3);
    }
    let ran = world.run(&["folders"]).await;
    assert_eq!((ran.code, ran.out), (0, whole.out));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_not_there_is_said_with_its_status() {
    let world = World::new(two()).await;
    let ran = world.run(&["folders"]).await;
    assert_eq!(ran.code, 2);
    assert!(ran.err.contains("Personal") && ran.err.contains("Contoso"));
    let ran = world.run(&["folders", "nobody\u{1b}"]).await;
    assert_eq!(ran.code, 4);
    assert!(ran.err.contains("nobody\\u{1b}"), "{}", ran.err);
    let ran = world.run(&["folders", "Personal", "/Nowhere"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (4, ""));
    assert!(
        ran.err.contains("there is no folder /Nowhere"),
        "{}",
        ran.err
    );
    let ran = world.run(&["fetch"]).await;
    assert_eq!(ran.code, 2);
    assert!(ran.err.contains("--help"), "{}", ran.err);

    let nobody = World::new(Vec::new()).await;
    assert_eq!(nobody.run(&["folders"]).await.code, 4);
    let ran = nobody.run(&["accounts"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(ran.err.contains("No accounts yet"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tree_that_is_not_whole_says_so() {
    let world = World::new(one()).await;
    {
        let mut state = world.fake.state();
        state.tree.status.complete = false;
        state.tree.status.up_to_date = false;
        state.tree.status.problem = Some(TreeProblem::Offline);
        for folder in &mut state.tree.folders {
            folder.contents = None;
            for subfolder in &mut folder.subfolders {
                subfolder.contents = None;
            }
        }
    }
    let ran = world.run(&["folders"]).await;
    assert_eq!(ran.code, 0);
    assert!(
        ran.out.contains("       …         …    Documents\n"),
        "{}",
        ran.out
    );
    assert!(
        ran.err.contains("hasn't been read whole yet"),
        "{}",
        ran.err
    );
    assert!(ran.err.contains("can't be reached"), "{}", ran.err);

    world.fake.state().tree.folders.clear();
    let ran = world.run(&["folders"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (5, ""));
    assert!(ran.err.contains("can't be reached"), "{}", ran.err);
}

/// A tree being written is asked for again, for a while.
#[tokio::test(flavor = "multi_thread")]
async fn a_busy_daemon_is_asked_again_but_not_for_ever() {
    let world = World::new(one()).await;
    world.fake.state().tree.busy = 2;
    let ran = world.run(&["folders"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.contains("Documents"), "{}", ran.out);
    assert_eq!(world.fake.state().tree.busy, 0);

    world.fake.state().tree.busy = 1000;
    let ran = world.run(&["folders"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("being written"), "{}", ran.err);
    assert_eq!(world.fake.state().tree.busy, 990);
}

/// The program that owns the daemon's name is checked as the window checks it: here nothing
/// vouches for it, and nothing is asked of it.
#[tokio::test(flavor = "multi_thread")]
async fn an_owner_that_is_not_the_daemon_is_refused() {
    let world = World::new(one()).await;
    for arguments in [&["accounts"][..], &["folders"]] {
        let ran = run(&world.system, arguments, false).await;
        assert_eq!((ran.code, ran.out.as_str()), (3, ""), "{}", ran.err);
        assert!(
            ran.err.contains("not taken for the Asya Drive daemon"),
            "{}",
            ran.err
        );
    }
    assert_eq!(world.fake.state().calls, Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn no_daemon_has_its_own_status() {
    let ran = run(&System::new(), &["accounts"], true).await;
    assert_eq!(ran.code, 3, "{}", ran.err);
    assert!(ran.err.contains("not running"), "{}", ran.err);
}

#[cfg(target_os = "linux")]
#[test]
fn no_bus_has_the_same_status() {
    let output = std::process::Command::new(PROGRAM)
        .arg("accounts")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
}

/// The daemon decides who is its own command line; to another copy it gives no folder names.
#[tokio::test(flavor = "multi_thread")]
async fn a_daemon_that_does_not_know_the_program_gives_no_folders() {
    let world = World::trusting(one(), &std::env::current_exe().unwrap()).await;
    assert_eq!(world.run(&["accounts"]).await.code, 0);
    let ran = world.run(&["folders"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("Asya Drive"), "{}", ran.err);
}

/// `asya-drive-cli folders | head`: a reader that has seen enough is no failure.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_output_is_no_failure() {
    let world = World::new(one()).await;
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = program(&world.system, &["folders"], true)
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .await
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("write"));
}

/// [`one`], whose folder is set up and in step.
fn synced() -> Vec<FakeAccount> {
    let mut accounts = one();
    let only = &mut accounts[0];
    only.summary.state = AccountState::UpToDate;
    only.summary.setup_finished = true;
    only.status = AccountStatus::new(AccountState::UpToDate, "ada@example.com".to_owned());
    only.details.path = Some("/home/ada/OneDrive".to_owned());
    accounts
}

/// The calls the core received that change something, or lead to it.
fn changes(world: &World) -> Vec<String> {
    let names = [
        "FinishSetup",
        "ApplySelection",
        "SyncBothWays",
        "CheckSyncRoot",
        "Pause",
        "Resume",
        "DismissTrashNotices",
        "DismissNotices",
        "AnswerDeletedLinks",
        "RestoreDocuments",
        "KeepConflictVersion",
        "ReviewConflict",
        "ResolveSafetyStop",
        "LocateSyncRoot",
        "UseSyncRoot",
        "DownloadAgain",
        "ContinueWithFolder",
        "AdoptReplacedDrive",
        "AdoptDriveInFolder",
        "SyncAnyway",
        "ChangeFiles",
        "SetAlwaysKept",
        "FreeUpSpace",
        "DownloadNow",
        "PendingChange",
        "SetStartAtLogin",
        "SetShowTray",
        "SetPauseOnMetered",
        "Quit",
    ];
    let state = world.fake.state();
    state
        .calls
        .iter()
        .filter(|call| names.iter().any(|name| call.starts_with(name)))
        .cloned()
        .collect()
}

fn was_set_up(world: &World) -> bool {
    changes(world)
        .iter()
        .any(|call| call.starts_with("FinishSetup"))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_set_up_with_what_is_left_out() {
    let world = World::new(one()).await;
    world.fake.state().tree.excluded = vec!["PIC".to_owned()];
    let ran = world
        .run(&["setup", "--yes", "--exclude", "/Documents"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""), "{}", ran.out);
    assert!(ran.out.contains("2 folders of your OneDrive won't be kept"));
    // Also with --yes, what it means is said.
    assert!(ran.out.contains("Changes go both ways"), "{}", ran.out);
    let id = format!("{:032x}", 1);
    // The folder Asya Drive proposed, the token of its check, and both choices.
    assert_eq!(
        changes(&world),
        [
            format!("CheckSyncRoot({id}, /home/ada/OneDrive)"),
            format!("FinishSetup({id}, {}, PIC DOC)", FakeSyncing::TOKEN),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_set_up_without_a_yes() {
    let world = World::new(one()).await;
    for arguments in [
        &["setup", "/home/ada/One"][..],
        &["setup", "/home/ada/One", "--json"],
    ] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 1, "{}", ran.out);
        assert!(
            ran.err.contains("nothing was changed; add --yes"),
            "{}",
            ran.err
        );
        // What it is about is said where the question would be asked.
        if !arguments.contains(&"--json") {
            assert_eq!(ran.out, "");
            assert!(ran.err.contains("Changes go both ways"), "{}", ran.err);
        }
    }
    assert!(!was_set_up(&world));
}

/// A sign-in somebody else finished must not get the user's files: whose drive it is stands before the
/// folder and in the question, at every provider, and with `--yes` it is still said.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn whose_drive_it_is_is_said_before_the_question() {
    let mut accounts = one();
    let mut google = account(3, "Work", "eve\u{202e}@example.org");
    google.summary.provider = "google".to_owned();
    accounts.push(google);
    let world = World::new(accounts).await;
    for (name, address, drive) in [
        ("Personal", "ada@example.com", "OneDrive"),
        ("Work", "eve\\u{202e}@example.org", "Google Drive"),
    ] {
        let arguments = ["setup", name, "/srv/one"];
        let who = format!("Signed in as {address}\n");
        let question = format!("Sync /srv/one both ways with the {drive} of {address}? [y/N]");
        let order = [
            who.as_str(),
            "/srv/one\n",
            "Changes go both ways",
            &question,
        ];
        for (typed, code) in [("n\n", 1), ("y\n", 0)] {
            let ran = at_a_terminal(&world, &arguments, typed).await;
            assert_eq!(ran.code, code, "{}", ran.err);
            assert!(says_in_order(&ran.err, &order), "{}", ran.err);
            assert_eq!(was_set_up(&world), code == 0);
        }
        let ran = world.run(&[&arguments[..], &["--yes"]].concat()).await;
        assert_eq!((ran.code, ran.err.as_str()), (0, ""));
        assert!(says_in_order(&ran.out, &order[..3]), "{}", ran.out);
        world.fake.state().calls.clear();
        world.fake.state().callers.clear();
    }
    // A script reads it too, and whoever reads its log.
    let arguments = ["setup", "Personal", "/srv/one", "--json"];
    let ran = world.run(&arguments).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["account"]["email"], "ada@example.com");
    let ran = world.run(&[&arguments[..], &["--yes"]].concat()).await;
    let said = "Signed in as ada@example.com\n";
    assert_eq!((ran.code, ran.err.as_str()), (0, said));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["result"], "ok");
}

/// A script says whose account it means; with any other nothing is even looked at.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_of_somebody_else_is_refused_before_anything_is_set_up() {
    let world = World::new(one()).await;
    let other = ["--as", "eve\u{202e}@example.org", "--yes"];
    for command in [
        &["setup", "/srv/one"][..],
        &["setup", "/srv/one", "--json"],
        &["choose", "--exclude", "/Documents/Work"],
        &["locate", "/srv/one"],
        &["use-new-drive"],
    ] {
        let ran = world.run(&[command, &other].concat()).await;
        assert_eq!((ran.code, ran.out.as_str()), (1, ""), "{command:?}");
        for part in [
            "nothing was changed",
            "eve\\u{202e}@example.org",
            "ada@example.com",
        ] {
            assert!(ran.err.contains(part), "{part}: {}", ran.err);
        }
        assert_eq!(changes(&world), Vec::<String>::new(), "{command:?}");
    }
    let mine = ["setup", "/srv/one", "--as", "Ada@Example.com", "--yes"];
    let ran = world.run(&mine).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(was_set_up(&world));

    // One the provider gave no address of is nobody's that could be named.
    let mut nameless = one();
    nameless[0].summary.email = String::new();
    let world = World::new(nameless).await;
    let ran = world.run(&mine).await;
    assert_eq!(ran.code, 1);
    assert!(!was_set_up(&world));
}

/// The same for every other command that has files synced with an account, or others than before.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn every_command_that_syncs_a_folder_says_whose_drive_it_is() {
    let who = "Signed in as ada@example.com\n";
    let asked = async |world: &World, arguments: &[&str], question: &str| {
        let ran = at_a_terminal(world, arguments, "n\n").await;
        assert_eq!(ran.code, 1, "{arguments:?}: {}", ran.out);
        assert!(says_in_order(&ran.err, &[who, question]), "{}", ran.err);
    };
    let world = World::new(synced()).await;
    world.fake.state().syncing.root.two_way = false;
    asked(
        &world,
        &["setup"],
        "both ways with the OneDrive of ada@example.com? [y/N]",
    )
    .await;

    let problem = |problem| World::new(stopped(AccountState::FolderProblem, Some(problem)));
    let world = problem(FolderProblem::Missing).await;
    asked(
        &world,
        &["locate", "/srv/two"],
        "Sync /srv/two with the OneDrive of ada@example.com? [y/N]",
    )
    .await;
    asked(
        &world,
        &["locate", "--download-again"],
        "Download the OneDrive of ada@example.com into",
    )
    .await;

    let world = problem(FolderProblem::Unmarked).await;
    world.fake.state().syncing.checks.insert(
        "/home/ada/OneDrive".to_owned(),
        FolderCheck {
            files: Some(12),
            ..FolderCheck::new(FolderCheckResult::Holds)
        },
    );
    asked(
        &world,
        &["locate", "--same-folder"],
        "with the OneDrive of ada@example.com? [y/N]",
    )
    .await;

    let world = World::new(stopped(AccountState::DriveReplaced, None)).await;
    world.fake.state().syncing.adoption = Some(DriveAdoption {
        files: 12,
        excluded_folders: 0,
        drive_token: DRIVE.to_owned(),
        drive: Some("a1b2".to_owned()),
    });
    let question = "with the new drive of ada@example.com? [y/N]";
    asked(&world, &["use-new-drive"], question).await;
    asked(&world, &["locate", "/srv/two"], question).await;

    let world = choosing().await;
    asked(
        &world,
        &["choose", "--exclude", "/Documents/Work"],
        "Do this for the OneDrive of ada@example.com? [y/N]",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_cannot_be_used_is_refused_with_the_reason() {
    let world = World::new(one()).await;
    {
        let mut state = world.fake.state();
        let checks = &mut state.syncing.checks;
        checks.insert(
            "/home/ada".to_owned(),
            FolderCheck::refused(FolderRefusal::Home),
        );
        checks.insert(
            "/small".to_owned(),
            FolderCheck {
                free_bytes: Some(1024),
                needed_bytes: Some(4096),
                space: Some(Space::TooSmall),
                check_token: Some(FakeSyncing::TOKEN.to_owned()),
                ..FolderCheck::new(FolderCheckResult::Empty)
            },
        );
    }
    let ran = world.run(&["setup", "/home/ada", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.out.contains("This is your home folder."), "{}", ran.out);

    let ran = world.run(&["setup", "/home/ada", "--yes", "--json"]).await;
    assert_eq!(ran.code, 1);
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["result"], "not_set_up");
    assert_eq!(shown["folder"]["reason"], "home");

    let ran = world.run(&["setup", "/small", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("--exclude"), "{}", ran.err);
    assert!(!was_set_up(&world));

    // With folders left out it may fit: the user has seen the figures.
    let ran = world
        .run(&["setup", "/small", "--yes", "--exclude", "Documents"])
        .await;
    assert_eq!(ran.code, 0, "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setup_that_ends_otherwise_is_told() {
    let world = World::new(one()).await;
    world.fake.state().syncing.setup = SetupAnswer {
        result: SetupResult::Changed,
        check: Some(FolderCheck {
            check_token: Some(FakeSyncing::TOKEN.to_owned()),
            ..FolderCheck::new(FolderCheckResult::Holds)
        }),
        details: None,
    };
    let ran = world.run(&["setup", "--yes", "--json"]).await;
    assert_eq!(ran.code, 1);
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["result"], "changed");
    assert_eq!(shown["folder"]["result"], "holds");
    // Of use to nobody else, so never shown.
    assert!(!ran.out.contains(FakeSyncing::TOKEN));

    world.fake.state().syncing.setup = SetupAnswer {
        result: SetupResult::Failed,
        check: None,
        details: Some("disk\u{1b}[2J".to_owned()),
    };
    let ran = world.run(&["setup", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("disk\\u{1b}[2J"), "{}", ran.err);

    // An account with a folder is not given another.
    let world = World::new(synced()).await;
    let ran = world.run(&["setup", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("has a sync folder already"), "{}", ran.err);
    assert_eq!(changes(&world), Vec::<String>::new());
}

/// An account that only downloads asks for the user's word in `setup`, and `status` says how it is.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_only_downloads_can_go_both_ways() {
    let world = World::new(synced()).await;
    world.fake.state().syncing.root.two_way = false;
    let ran = world.run(&["status"]).await;
    assert!(ran.out.contains("only downloads"), "{}", ran.out);

    for arguments in [&["setup"][..], &["setup", "--json"]] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 1, "{}", ran.out);
        assert!(
            ran.err.contains("nothing was changed; add --yes"),
            "{}",
            ran.err
        );
    }
    // Another folder is not what is asked here.
    for more in [&["/home/ada/One"][..], &["--exclude", "/Pictures"]] {
        let ran = world.run(&[&["setup", "--yes"][..], more].concat()).await;
        assert_eq!(ran.code, 1);
        assert!(ran.err.contains("has a sync folder already"), "{}", ran.err);
    }
    assert_eq!(changes(&world), Vec::<String>::new());

    // A script that is run once more agrees to nothing new.
    for arguments in [&["setup", "--yes"][..], &["setup", "--yes", "--json"]] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 1, "{}", ran.out);
        assert!(ran.err.contains("add --both-ways"), "{}", ran.err);
    }
    assert_eq!(changes(&world), Vec::<String>::new());

    let ran = world.run(&["setup", "--yes", "--both-ways"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""), "{}", ran.out);
    assert!(ran.out.contains("Changes go both ways"), "{}", ran.out);
    let id = format!("{:032x}", 1);
    assert_eq!(changes(&world), [format!("SyncBothWays({id})")]);
    let ran = world.run(&["status", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["accounts"][0]["disk"]["two_way"], true);

    world.fake.state().syncing.root.two_way = false;
    let ran = world
        .run(&["setup", "--yes", "--both-ways", "--json"])
        .await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(
        (&shown["result"], &shown["two_way"]),
        (&Value::from("ok"), &Value::from(true))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_to_leave_out_has_to_be_there() {
    let world = World::new(one()).await;
    let ran = world
        .run(&["setup", "--yes", "--exclude", "/Nowhere"])
        .await;
    assert_eq!(ran.code, 4);
    assert!(ran.err.contains("there is no folder /Nowhere"));
    world.fake.state().tree.folders.clear();
    let ran = world
        .run(&["setup", "--yes", "--exclude", "/Pictures"])
        .await;
    assert_eq!(ran.code, 5, "{}", ran.err);
    assert_eq!(changes(&world), Vec::<String>::new());
}

/// After its record was lost the account is set up again, and what the folder does not have is said: here
/// nothing is left out that the command line does not name.
#[tokio::test(flavor = "multi_thread")]
async fn setting_up_again_says_which_folders_are_not_there() {
    let mut accounts = synced();
    accounts[0].summary.state = AccountState::SetupAgain;
    accounts[0].status.state = AccountState::SetupAgain;
    accounts[0].status.last_sync = Some(1_700_000_000);
    accounts[0].details.path = Some("/srv/one".to_owned());
    let world = World::new(accounts).await;
    {
        let mut state = world.fake.state();
        state.tree.folders.push(RemoteFolderPage {
            id: "OLD".to_owned(),
            path: vec!["Photos".to_owned(), "Old\u{202e}".to_owned()],
            ..RemoteFolderPage::default()
        });
        let check = FolderCheck {
            path: Some("/srv/one".to_owned()),
            files: Some(3),
            absent_folders: Some(vec![
                AbsentFolder {
                    id: "OLD".to_owned(),
                    above: vec!["PIC".to_owned()],
                },
                AbsentFolder {
                    id: "GONE".to_owned(),
                    above: Vec::new(),
                },
            ]),
            absent_more: Some(false),
            check_token: Some(FakeSyncing::TOKEN.to_owned()),
            ..FolderCheck::new(FolderCheckResult::Holds)
        };
        state.syncing.checks.insert("/srv/one".to_owned(), check);
    }
    let ran = world.run(&["setup", "/srv/one", "--yes"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let said = "2 folders of your OneDrive aren't in this folder: /Photos/Old\\u{202e} and 1 more.";
    assert!(ran.out.contains(said), "{}", ran.out);
    let ran = world.run(&["setup", "/srv/one", "--yes", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    let folder = &shown["folder"];
    assert_eq!(folder["absent_folders"], serde_json::json!(["OLD", "GONE"]));
    assert_eq!(folder["absent_more"], false);
    assert_eq!(shown["excluded"], serde_json::json!([]));

    // What is in a folder that is left out already is not downloaded.
    {
        let mut state = world.fake.state();
        state.tree.folders.push(RemoteFolderPage {
            id: "PIC".to_owned(),
            path: vec!["Photos".to_owned()],
            ..RemoteFolderPage::default()
        });
        state.tree.excluded = vec!["PIC".to_owned()];
    }
    let ran = world.run(&["setup", "/srv/one", "--yes"]).await;
    assert!(
        ran.out
            .contains("1 folder of your OneDrive isn't in this folder. It is")
    );
    // All that are named are left out already, but there may be others.
    {
        let mut state = world.fake.state();
        state.tree.excluded.push("GONE".to_owned());
        let check = state.syncing.checks.get_mut("/srv/one").unwrap();
        check.absent_more = Some(true);
    }
    let ran = world.run(&["setup", "/srv/one", "--yes"]).await;
    let said = "couldn't compare all folders of your OneDrive";
    assert!(ran.out.contains(said), "{}", ran.out);
    world.fake.state().tree.excluded.clear();

    // When it cannot be told, that is said before the folder is set up.
    let ask = async |complete: bool, result: FolderCheckResult| {
        {
            let mut state = world.fake.state();
            state.tree.status.complete = complete;
            let check = state.syncing.checks.get_mut("/srv/one").unwrap();
            check.result = result;
            (check.absent_folders, check.absent_more) = (None, None);
        }
        let ran = world.run(&["setup", "/srv/one"]).await;
        assert_ne!(ran.code, 0, "nobody agreed");
        ran.err
    };
    let listing = ask(false, FolderCheckResult::Holds).await;
    assert!(listing.contains("can't tell yet which folders you had left out"));
    // Perhaps only for the moment; of a folder with nothing in it never.
    let said = "can't tell which folders you had left out";
    let again = "Or try again in a moment.";
    let perhaps = ask(true, FolderCheckResult::Holds).await;
    assert!(perhaps.contains(said) && perhaps.contains(again));
    let of_empty = ask(true, FolderCheckResult::Empty).await;
    assert!(of_empty.contains(said) && !of_empty.contains(again));
}

/// An account that syncs all but Pictures, and what the next choice would do.
async fn choosing() -> World {
    let world = World::new(synced()).await;
    {
        let mut state = world.fake.state();
        for (id, path) in [
            ("PIC", vec!["Pictures"]),
            ("WORK", vec!["Documents", "Work"]),
        ] {
            state.tree.folders.push(RemoteFolderPage {
                id: id.to_owned(),
                path: path.into_iter().map(str::to_owned).collect(),
                ..RemoteFolderPage::default()
            });
        }
        state.tree.excluded = vec!["PIC".to_owned()];
        state.tree.preview = SelectionPreview {
            id: "a1b2".to_owned(),
            download_bytes: Some(0),
            remove_folders: 1,
            remove_bytes: 12,
            unuploaded: Some(vec![FolderFiles {
                folder: "Documents/Work".to_owned(),
                count: 2,
            }]),
            local_only: Some(Vec::new()),
            two_way: true,
            ..SelectionPreview::default()
        };
    }
    world
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_are_chosen_only_as_they_were_shown() {
    let world = choosing().await;
    let id = format!("{:032x}", 1);
    // Without a terminal: what it does is said, and how to agree to just that.
    let ran = world.run(&["choose", "--exclude", "/Documents/Work"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("moved to the trash"), "{}", ran.err);
    assert!(
        ran.err.contains("2 files in /Documents/Work"),
        "{}",
        ran.err
    );
    assert!(ran.err.contains("--yes --preview a1b2"), "{}", ran.err);
    for (more, said) in [
        (&["--yes"][..], "needs --preview"),
        (&["--yes", "--preview", "c3d4"], "others by now"),
    ] {
        let mut arguments = vec!["choose", "--exclude", "/Documents/Work"];
        arguments.extend(more);
        let ran = world.run(&arguments).await;
        assert_eq!(ran.code, 1, "{more:?}");
        assert!(ran.err.contains(said), "{}", ran.err);
    }
    let ran = world
        .run(&["choose", "--exclude", "/Documents/Work", "--json"])
        .await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!((ran.code, &shown["result"]), (1, &"not_done".into()));
    assert_eq!(shown["preview"]["id"], "a1b2");
    assert_eq!(shown["preview"]["unuploaded"][0]["count"], 2);
    assert_eq!(shown["preview"]["two_way"], true);
    assert_eq!(changes(&world), Vec::<String>::new());

    let ran = world
        .run(&[
            "choose",
            "--exclude",
            "/Documents/Work",
            "--yes",
            "--preview",
            "a1b2",
        ])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    // What was left out before stays so, and nothing waits: the program ends.
    assert_eq!(
        changes(&world),
        [format!("ApplySelection({id}, PIC WORK, , 0)")]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_comes_back_but_for_what_is_left_out_of_it() {
    let world = choosing().await;
    let id = format!("{:032x}", 1);
    let agreed = ["--yes", "--preview", "a1b2"];
    let run = async |arguments: &[&str]| {
        let mut all = vec!["choose"];
        all.extend(arguments);
        all.extend(agreed);
        world.run(&all).await
    };
    assert_eq!(run(&["--include", "/Pictures"]).await.code, 0);
    world.fake.state().tree.excluded = vec!["DOC".to_owned()];
    let ran = run(&["--include", "/Documents", "--exclude", "/Documents/Work"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert_eq!(
        changes(&world),
        [
            format!("ApplySelection({id}, , PIC, 0)"),
            // Said as a whole: the service would take what is below an included folder back in.
            format!("ApplySelection({id}, WORK, , 0)"),
        ]
    );

    // One that lies in a folder that is left out would not come, and does not take the others with it.
    world.fake.state().tree.excluded = vec!["DOC".to_owned()];
    let ran = run(&["--include", "/Documents/Work"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("/Documents is left out"), "{}", ran.err);
    let ran = run(&["--include", "/Pictures", "--exclude", "/Pictures"]).await;
    assert_eq!(ran.code, 2);
    let ran = run(&["--exclude", "/Nowhere"]).await;
    assert_eq!(ran.code, 4);
    assert_eq!(changes(&world).len(), 2);

    world.fake.state().tree.not_now = Some(SelectionResult::SafetyStop);
    let ran = run(&["--exclude", "/Pictures"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("asya-drive-cli review"), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_status_of_all_accounts_or_one_is_shown() {
    let mut accounts = synced();
    accounts.push(account(2, "Contoso", "ada@contoso.example"));
    let world = World::new(accounts).await;
    world.fake.state().syncing.progress = SyncProgress {
        downloading: 2,
        bytes_left: 2048,
        ..SyncProgress::default()
    };
    let ran = world.run(&["status"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let lines: Vec<&str> = ran.out.lines().collect();
    assert_eq!(
        lines[..5],
        [
            "Personal",
            "  ada@example.com, up to date",
            "  folder /home/ada/OneDrive",
            "  downloading 2 files, 2 KB left",
            "Contoso",
        ]
    );

    let ran = world.run(&["status", "personal", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["accounts"].as_array().unwrap().len(), 1);
    let only = &shown["accounts"][0];
    assert_eq!(only["state"], "up_to_date");
    assert_eq!(only["folder"], "/home/ada/OneDrive");
    assert_eq!(only["progress"]["downloading"], 2);

    // Without a folder there is no progress to ask for.
    let ran = world.run(&["status", "Contoso", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["accounts"][0]["progress"], Value::Null);
    assert_eq!(world.run(&["status", "nobody"]).await.code, 4);
}

fn issue_count(group: IssueGroup, section: IssueSection, count: u64) -> IssueCount {
    IssueCount {
        group,
        section,
        count,
        oldest_at: None,
        newest_at: None,
        retry_at: None,
        news: false,
    }
}

fn issue_item(name: &str, since: i64) -> IssueItem {
    IssueItem {
        id: name.to_owned(),
        item: Some(name.to_uppercase()),
        name: name.to_owned(),
        folder: "Work".to_owned(),
        reason: None,
        same_name: None,
        detail: None,
        trashed: None,
        local: false,
        since,
        retry_at: None,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn all_files_that_do_not_sync_are_listed() {
    let world = World::new(synced()).await;
    let ran = world.run(&["issues"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(ran.err.contains("Nothing is kept from syncing"));
    world.fake.state().syncing.issues.known = false;
    let ran = world.run(&["issues"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(!ran.err.contains("Nothing"), "{}", ran.err);
    assert!(ran.err.contains("isn't known"), "{}", ran.err);
    let ran = world.run(&["issues", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(
        (&shown["known"], &shown["groups"]),
        (&serde_json::json!(false), &serde_json::json!([]))
    );
    world.fake.state().syncing.issues.known = true;
    let waiting = (IssueGroup::InUse, IssueSection::Waiting);
    let names = (IssueGroup::RenameThere, IssueSection::Fix);
    {
        let mut state = world.fake.state();
        state.syncing.issues.groups = vec![
            issue_count(waiting.0, waiting.1, 1),
            issue_count(names.0, names.1, 1201),
        ];
        let items = (0..1201)
            .map(|n| IssueItem {
                reason: Some(IssueReason::SameName),
                ..issue_item(&format!("{n:05}\u{1b}"), 5)
            })
            .collect();
        state.syncing.issue_items.insert(names, items);
        state
            .syncing
            .issue_items
            .insert(waiting, vec![issue_item("open.odt", 5)]);
    }
    let ran = world.run(&["issues"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let lines: Vec<&str> = ran.out.lines().collect();
    // Two headings, two groups and every file, over three pages.
    assert_eq!(lines.len(), 2 + 2 + 1202);
    assert_eq!(lines[0], "To fix");
    assert_eq!(
        lines[2],
        "    /Work/00000\\u{1b}  (another item in this folder has the same name)"
    );
    assert_eq!(lines[lines.len() - 1], "    /Work/open.odt");

    world.fake.state().syncing.issues.groups[1] = IssueCount {
        newest_at: Some(5),
        news: true,
        ..issue_count(names.0, names.1, 1201)
    };
    let ran = world.run(&["issues", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["groups"][0]["group"], "rename_there");
    assert_eq!(shown["groups"][0]["newest_at"], 5);
    assert_eq!(shown["groups"][0]["news"], true);
    assert_eq!(shown["groups"][1]["news"], false);
    assert_eq!(shown["groups"][0]["files"].as_array().unwrap().len(), 1201);
    assert_eq!(shown["groups"][0]["files"][7]["name"], "00007\u{1b}");
    assert_eq!(shown["known"], true);

    // What the drive's tree holds back is known before the rest.
    world.fake.state().syncing.issues.known = false;
    let ran = world.run(&["issues"]).await;
    assert_eq!(ran.out.lines().count(), 2 + 2 + 1202);
    assert!(ran.err.contains("Whether more files"), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_went_to_the_trash_is_told_until_it_was_listed() {
    let world = World::new(synced()).await;
    let which = (IssueGroup::ChangedInTrash, IssueSection::Fix);
    {
        let mut state = world.fake.state();
        state.syncing.issues.groups = vec![issue_count(which.0, which.1, 2)];
        let changed = IssueItem {
            detail: Some("It was changed.\u{1b}".to_owned()),
            trashed: Some("/home/ada/.local/share/Trash/files/a\u{202e}".to_owned()),
            ..issue_item("a", 70)
        };
        state
            .syncing
            .issue_items
            .insert(which, vec![changed, issue_item("b", 60)]);
    }
    // Looking at them ends nothing.
    let ran = world.run(&["issues"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.contains("may be only in the trash"), "{}", ran.out);
    assert!(
        ran.out.contains(
            "    /Work/a\n      It was changed.\\u{1b}\n      \
             in the trash: /home/ada/.local/share/Trash/files/a\\u{202e}\n    /Work/b\n"
        ),
        "{}",
        ran.out
    );
    assert_eq!(changes(&world), Vec::<String>::new());

    let ran = world.run(&["issues", "--dismiss", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(
        shown["groups"][0]["files"][0]["trashed"],
        "/home/ada/.local/share/Trash/files/a\u{202e}"
    );
    // Up to the newest that was listed, and not up to now.
    let id = format!("{:032x}", 1);
    assert_eq!(
        changes(&world),
        [format!("DismissNotices({id}, ChangedInTrash, 70)")]
    );
    let ran = world.run(&["issues", "--dismiss"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert_eq!(changes(&world).len(), 1);
}

/// A file that changed in two places.
fn conflict(id: u64, name: &str) -> Conflict {
    let version = |name: String| ConflictVersion {
        folder: "Work".to_owned(),
        name,
        size: 2048,
        modified_at: 5,
    };
    Conflict {
        id,
        generation: format!("a{id}"),
        remote: version(format!("{name}.md")),
        local: version(format!("{name} (conflict).md")),
        uploaded: true,
        happened_at: 6,
        offers: vec![KeptVersion::Remote, KeptVersion::Local],
        under_way: None,
        trouble: None,
    }
}

/// A synced account in which two files changed in two places.
async fn with_conflicts() -> World {
    let mut accounts = synced();
    accounts[0].status.conflicts = Some(2);
    let world = World::new(accounts).await;
    world.fake.state().syncing.conflicts = vec![conflict(7, "Plan"), conflict(3, "List")];
    world
}

#[tokio::test(flavor = "multi_thread")]
async fn files_that_changed_in_two_places_are_listed() {
    let world = with_conflicts().await;
    let ran = world.run(&["status"]).await;
    assert!(
        ran.out.contains("2 files changed in two places"),
        "{}",
        ran.out
    );
    let ran = world.run(&["conflicts"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(
        says_in_order(
            &ran.out,
            &[
                "7  /Work/Plan.md",
                "/Work/Plan.md  (2 KB",
                "/Work/Plan (conflict).md",
                "3  /Work/List.md",
                "--up-to 7 --keep both",
            ]
        ),
        "{}",
        ran.out
    );
    let ran = world.run(&["conflicts", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    let first = &shown["conflicts"][0];
    assert_eq!(
        (&first["id"], &first["as_shown"]),
        (&7.into(), &"a7".into())
    );
    assert_eq!(first["computer"]["name"], "Plan (conflict).md");
    assert_eq!(first["can_keep"][1], "computer");
    assert_eq!(changes(&world), Vec::<String>::new());

    let world = World::new(synced()).await;
    let ran = world.run(&["conflicts"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(ran.err.contains("No file"), "{}", ran.err);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn one_version_is_kept_only_as_both_were_shown() {
    let world = with_conflicts().await;
    let id = format!("{:032x}", 1);
    let keep = ["conflicts", "--conflict", "7", "--keep", "computer"];
    // Without a terminal: what would go, and how to agree to just that.
    let ran = world.run(&keep).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(
        says_in_order(
            &ran.err,
            &[
                "The file it replaces here would go to the trash",
                "uploaded copy to the recycle bin on OneDrive",
            ]
        ),
        "{}",
        ran.err
    );
    assert!(ran.err.contains("/Work/Plan (conflict).md"), "{}", ran.err);
    assert!(ran.err.contains("--yes --as-shown a7"), "{}", ran.err);
    for (more, said) in [
        (&["--yes"][..], "needs --as-shown"),
        (&["--yes", "--as-shown", "b1"], "another one by now"),
        (&["--json"], "--yes --as-shown a7"),
    ] {
        let ran = world.run(&[&keep[..], more].concat()).await;
        assert_eq!(ran.code, 1, "{more:?}");
        assert!(ran.err.contains(said), "{}", ran.err);
    }
    let ran = world
        .run(&["conflicts", "--conflict", "9", "--keep", "drive"])
        .await;
    assert_eq!(ran.code, 4, "{}", ran.err);
    // At a terminal "no" is the default.
    let ran = at_a_terminal(&world, &keep, "\n").await;
    assert_eq!(ran.code, 1);
    assert_eq!(changes(&world), Vec::<String>::new());

    let ran = at_a_terminal(&world, &keep, "y\n").await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(
        ran.out
            .contains("The file it replaces here goes to the trash, and"),
        "{}",
        ran.out
    );
    world.fake.state().syncing.conflicts_wait_for = Some(LeavingWait::Paused);
    let ran = world
        .run(&[
            "conflicts",
            "--conflict=3",
            "--keep=drive",
            "--yes",
            "--as-shown",
            "a3",
        ])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.contains("once syncing is resumed"), "{}", ran.out);
    assert_eq!(
        changes(&world),
        [
            format!("KeepConflictVersion({id}, 7, a7, Local, 0)"),
            format!("KeepConflictVersion({id}, 3, a3, Remote, 0)"),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_of_a_google_account_is_told_in_its_words() {
    let world = with_conflicts().await;
    world.fake.state().accounts[0].summary.provider = "google".to_owned();
    let status = world.run(&["status"]).await;
    let listed = world.run(&["conflicts"]).await;
    let asked = world
        .run(&["conflicts", "--conflict=7", "--keep=computer"])
        .await;
    world.fake.state().syncing.conflicts_wait_for = Some(LeavingWait::Offline);
    let kept = world
        .run(&[
            "conflicts",
            "--conflict=7",
            "--keep=computer",
            "--yes",
            "--as-shown=a7",
        ])
        .await;
    assert_eq!(
        [status.code, listed.code, asked.code, kept.code],
        [0, 0, 1, 0]
    );
    for (text, said) in [
        (&status.out, "2 files changed in two places"),
        (&listed.out, "on Google Drive, by someone else"),
        (&asked.err, "uploaded copy to the trash on Google Drive"),
        (&kept.out, "uploaded copy to the trash on Google Drive"),
        (&kept.out, "once Google Drive can be reached"),
    ] {
        assert!(text.contains(said), "{said}: {text}");
        assert!(
            !text.contains("OneDrive") || said.starts_with("2 files"),
            "{text}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn why_a_version_was_not_kept_is_said() {
    let world = with_conflicts().await;
    let keep = [
        "conflicts",
        "--conflict=7",
        "--keep=drive",
        "--yes",
        "--as-shown=a7",
        "--json",
    ];
    for (result, name, said) in [
        (ConflictResult::Changed, "changed", "look at them again"),
        (ConflictResult::UnderWay, "under_way", "already being kept"),
        (ConflictResult::SafetyStop, "safety_stop", "cli review"),
        (
            ConflictResult::FolderProblem,
            "folder_problem",
            "can't be used",
        ),
    ] {
        world.fake.state().syncing.conflicts_not_now = Some(result);
        let ran = world.run(&keep).await;
        assert_eq!(ran.code, 1);
        assert!(ran.err.contains(said), "{}", ran.err);
        let shown: Value = serde_json::from_str(&ran.out).unwrap();
        assert_eq!(
            (&shown["result"], &shown["keep"]),
            (&name.into(), &"drive".into())
        );
    }
    // What isn't offered is not asked about.
    {
        let mut state = world.fake.state();
        state.syncing.conflicts_not_now = None;
        state.syncing.conflicts[0].offers.clear();
        state.calls.clear();
    }
    let ran = world.run(&keep).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("--both-ways"), "{}", ran.err);
    assert_eq!(changes(&world), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn both_versions_stay_without_a_question() {
    let world = with_conflicts().await;
    let id = format!("{:032x}", 1);
    let ran = world
        .run(&["conflicts", "--keep", "both", "--conflict", "3"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(
        ran.out.contains("Both versions of 1 file stay"),
        "{}",
        ran.out
    );
    let ran = world
        .run(&["conflicts", "--keep", "both", "--up-to", "7", "--json"])
        .await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(
        (ran.code, &shown["keep"], &shown["count"]),
        (0, &"both".into(), &1.into())
    );
    assert_eq!(
        (&shown["conflicts"], &shown["not_found"]),
        (&serde_json::json!([7]), &0.into())
    );
    assert_eq!(
        changes(&world),
        [
            format!("ReviewConflict({id}, 3, 0)"),
            format!("ReviewConflicts({id}, 7, 0)"),
        ]
    );
}

/// The status counts a conflict whose file was moved while syncing was paused: the list says so too.
#[tokio::test(flavor = "multi_thread")]
async fn conflicts_that_cannot_be_listed_are_told_of() {
    let world = with_conflicts().await;
    let id = format!("{:032x}", 1);
    {
        let mut state = world.fake.state();
        state.syncing.conflicts_not_found = 1;
        state.syncing.conflicts_wait_for = Some(LeavingWait::Paused);
    }
    let ran = world.run(&["conflicts"]).await;
    assert!(
        says_in_order(
            &ran.out,
            &["--up-to 7", "1 more file changed", "syncing is resumed."]
        ),
        "{}",
        ran.out
    );
    // One that is not listed cannot be chosen about, and why is said.
    let ran = world
        .run(&["conflicts", "--conflict", "1", "--keep", "drive"])
        .await;
    assert_eq!(ran.code, 4);
    assert!(ran.err.contains("1 more file changed"), "{}", ran.err);

    // Only what is listed is named, and each is shown.
    let ran = world
        .run(&["conflicts", "--keep", "both", "--up-to", "8"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(
        says_in_order(
            &ran.out,
            &[
                "Both versions of 2 files stay",
                "7  /Work/Plan.md",
                "3  /Work/List.md",
                "1 more file changed",
            ]
        ),
        "{}",
        ran.out
    );
    assert_eq!(changes(&world), [format!("ReviewConflicts({id}, 7 3, 0)")]);

    // An empty list that is not all.
    let ran = world.run(&["conflicts"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(ran.err.contains("1 file changed"), "{}", ran.err);
    assert!(!ran.err.contains("No file"), "{}", ran.err);
    let ran = world.run(&["conflicts", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["not_found"], 1);
}

/// A synced Google account with documents that wait: two whose links were deleted, one in the trash there.
async fn with_documents() -> World {
    let mut accounts = synced();
    "google".clone_into(&mut accounts[0].summary.provider);
    let world = World::new(accounts).await;
    let deleted = (IssueGroup::LinkDeleted, IssueSection::Fix);
    let trashed = (IssueGroup::LinkInTrash, IssueSection::Fix);
    {
        let mut state = world.fake.state();
        let syncing = &mut state.syncing;
        syncing.issues.groups = vec![
            issue_count(deleted.0, deleted.1, 2),
            issue_count(trashed.0, trashed.1, 1),
        ];
        let links = vec![issue_item("a.html", 5), issue_item("b.html", 6)];
        syncing.issue_items.insert(deleted, links);
        let link = issue_item("c.html", 7);
        syncing.issue_items.insert(trashed, vec![link]);
    }
    world
}

#[tokio::test(flavor = "multi_thread")]
async fn documents_go_to_the_trash_only_as_they_were_shown() {
    let world = with_documents().await;
    let id = format!("{:032x}", 1);
    let ran = world.run(&["documents"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    for said in ["    /Work/a.html\n", "    /Work/c.html\n", "--trash"] {
        assert!(ran.out.contains(said), "{said}: {}", ran.out);
    }
    let ran = world.run(&["documents", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    let list = shown["deleted_links"]["list"].as_str().unwrap().to_owned();
    assert_eq!(shown["deleted_links"]["files"][1]["item"], "B.HTML");
    assert_eq!(shown["in_trash"]["files"][0]["name"], "c.html");

    // Without a terminal: which they are, and how to agree to just these.
    let ran = world.run(&["documents", "--trash"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("2 documents would go"), "{}", ran.err);
    let options = format!("--yes --list {list}");
    assert!(ran.err.contains(&options), "{}", ran.err);
    for (more, said) in [
        (&["--yes"][..], "needs --list"),
        (&["--yes", "--list", "c1"], "others by now"),
        // Of one of them the list is another.
        (
            &["--yes", "--list", list.as_str(), "--only", "/Work/a.html"],
            "others by now",
        ),
    ] {
        let mut arguments = vec!["documents", "--trash"];
        arguments.extend(more);
        let ran = world.run(&arguments).await;
        assert_eq!(ran.code, 1, "{more:?}");
        assert!(ran.err.contains(said), "{}", ran.err);
    }
    assert_eq!(changes(&world), Vec::<String>::new());

    let ran = world
        .run(&["documents", "--trash", "--yes", "--list", &list])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.contains("\n2 documents go"), "{}", ran.out);
    assert_eq!(
        changes(&world),
        [format!("AnswerDeletedLinks({id}, A.HTML B.HTML, Trash)")]
    );
    // Nothing is left to answer.
    let ran = world.run(&["documents", "--bring-back"]).await;
    assert_eq!(ran.code, 1);
    assert_eq!(changes(&world).len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn links_and_documents_come_back_without_a_question() {
    let world = with_documents().await;
    let id = format!("{:032x}", 1);
    let ran = world
        .run(&["documents", "--bring-back", "--only", "/Work/b.html"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let ran = world.run(&["documents", "--restore", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!((ran.code, &shown["documents"]), (0, &1.into()));
    assert_eq!(shown["choice"], "restore");
    assert_eq!(
        changes(&world),
        [
            format!("AnswerDeletedLinks({id}, B.HTML, BringBack)"),
            format!("RestoreDocuments({id}, C.HTML)"),
        ]
    );
    let ran = world
        .run(&["documents", "--bring-back", "--only", "/Work/c.html"])
        .await;
    assert_eq!(ran.code, 4, "{}", ran.err);
}

/// A paused account takes no answer. The documents still wait, and that is what is said.
#[tokio::test(flavor = "multi_thread")]
async fn no_answer_is_taken_while_the_account_does_not_sync() {
    let world = with_documents().await;
    for (state, said) in [
        (AccountState::Paused, "`asya-drive-cli resume`"),
        (
            AccountState::SignedOut,
            "`asya-drive-cli status` shows how it is",
        ),
    ] {
        world.fake.state().accounts[0].status.state = state;
        for choice in ["--bring-back", "--restore"] {
            let ran = world.run(&["documents", choice]).await;
            assert_eq!((ran.code, ran.out.as_str()), (1, ""), "{state:?}");
            assert!(ran.err.contains("nothing was changed"), "{}", ran.err);
            assert!(ran.err.contains(said), "{}", ran.err);
            assert!(!ran.err.contains("any more"), "{}", ran.err);
        }
    }
    world.fake.state().accounts[0].status.state = AccountState::UpToDate;
    let ran = world.run(&["documents", "--bring-back"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.starts_with("2 links come back"), "{}", ran.out);
}

/// An account that only downloads takes nothing out of the drive's trash. The document waits all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_document_is_not_restored_by_an_account_that_only_downloads() {
    let world = with_documents().await;
    world.fake.state().syncing.root.two_way = false;
    let ran = world.run(&["documents", "--restore"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("only downloads"), "{}", ran.err);
    assert!(ran.err.contains("--both-ways"), "{}", ran.err);
    assert!(!ran.err.contains("any more"), "{}", ran.err);
    let ran = world.run(&["documents"]).await;
    assert!(ran.out.contains("/Work/c.html"), "{}", ran.out);
}

/// After a restart while the account is paused nobody knows yet whether a question stands.
#[tokio::test(flavor = "multi_thread")]
async fn that_nothing_waits_is_said_only_when_it_is_known() {
    let mut accounts = synced();
    accounts[0].summary.provider = "google".to_owned();
    let world = World::new(accounts).await;
    world.fake.state().syncing.issues.known = false;
    let ran = world.run(&["documents"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(ran.err.contains("isn't known"), "{}", ran.err);
    let ran = world.run(&["documents", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["known"], false);
    let ran = world.run(&["documents", "--bring-back"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("isn't known"), "{}", ran.err);
    let ran = world.run(&["web-page", "/a"]).await;
    assert_eq!(ran.code, 4);
    assert!(ran.err.contains("isn't known"), "{}", ran.err);

    world.fake.state().syncing.issues.known = true;
    let ran = world.run(&["documents"]).await;
    assert_eq!(ran.err, "No document waits for you.\n");
    let ran = world.run(&["web-page", "/a"]).await;
    assert_eq!(ran.code, 4);
    assert!(ran.err.contains("asya-drive-cli issues"), "{}", ran.err);
}

/// What Google refused to restore says so, and what left the drive says how, each beside its own file.
#[tokio::test(flavor = "multi_thread")]
async fn a_document_says_what_became_of_it() {
    let world = with_documents().await;
    let left = (IssueGroup::LeftDrive, IssueSection::Fix);
    {
        let mut state = world.fake.state();
        let syncing = &mut state.syncing;
        syncing.issues.groups.push(issue_count(left.0, left.1, 2));
        let with = |name: &str, reason| IssueItem {
            reason,
            ..issue_item(name, 5)
        };
        let gone = with("gone", Some(IssueReason::Gone));
        let refused = with("c.html", Some(IssueReason::NotRestored));
        let items = vec![gone, with("moved", None)];
        syncing.issue_items.insert(left, items);
        let trashed = (IssueGroup::LinkInTrash, IssueSection::Fix);
        syncing.issue_items.insert(trashed, vec![refused]);
    }
    let ran = world.run(&["issues"]).await;
    for said in [
        "/Work/gone  (it was deleted there for good",
        "/Work/moved  (it is still on Google Drive, but not under My Drive)",
    ] {
        assert!(ran.out.contains(said), "{said}: {}", ran.out);
    }
    assert!(!ran.out.contains("still exist"), "{}", ran.out);
    for arguments in [["issues"], ["documents"]] {
        let ran = world.run(&arguments).await;
        let said = "/Work/c.html  (Google Drive didn't restore the document. Open its trash";
        assert!(ran.out.contains(said), "{}", ran.out);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_is_printed_and_nothing_is_opened() {
    let world = with_documents().await;
    let ran = world.run(&["web-page", "/Work/a.html"]).await;
    assert_eq!(
        (ran.code, ran.out.as_str()),
        (0, "https://drive.google.com/fake/A.HTML\n")
    );
    let ran = world.run(&["web-page", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["address"], "https://drive.google.com/fake/");
    assert_eq!(world.run(&["web-page", "/Work/x"]).await.code, 4);

    // The files whose name is what is wrong are the ones looked for: as `issues` shows them.
    {
        let mut state = world.fake.state();
        let which = (IssueGroup::RenameThere, IssueSection::Fix);
        state.syncing.issues.groups = vec![issue_count(which.0, which.1, 4)];
        let item = |id: &str, folder: &str, name: &str| IssueItem {
            item: Some(id.to_owned()),
            folder: folder.to_owned(),
            ..issue_item(name, 5)
        };
        let items = vec![
            item("SLASH", "Work", "a/b"),
            item("EMPTY", "Work", ""),
            item("TOP", "", "c/"),
            item("PLAIN", "", "c"),
        ];
        state.syncing.issue_items.insert(which, items);
    }
    for (path, id) in [
        ("/Work/a/b", "SLASH"),
        ("/Work/", "EMPTY"),
        ("/c/", "TOP"),
        ("/c", "PLAIN"),
        ("//Work//a//b", "SLASH"),
    ] {
        let ran = world.run(&["web-page", path]).await;
        let page = format!("https://drive.google.com/fake/{id}\n");
        assert_eq!((ran.code, ran.out), (0, page), "{path}: {}", ran.err);
    }

    let world = World::new(synced()).await;
    let ran = world.run(&["web-page"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("only a Google account"), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_is_paused_and_resumed() {
    let world = World::new(synced()).await;
    let ran = world.run(&["pause"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, "Paused \"Personal\".\n"));
    let ran = world.run(&["resume", "Personal", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["paused"], false);
    let id = format!("{:032x}", 1);
    assert_eq!(
        changes(&world),
        [format!("Pause({id})"), format!("Resume({id})")]
    );
    // With several, one has to be named.
    let world = World::new(two()).await;
    assert_eq!(world.run(&["pause"]).await.code, 2);
    assert_eq!(changes(&world), Vec::<String>::new());
}

/// Ids as the daemon makes them.
const FIRST: &str = "000000000000000000000000000000a1";
const SECOND: &str = "000000000000000000000000000000b2";
const OTHER: &str = "000000000000000000000000000000c3";
const DRIVE: &str = "000000000000000000000000000000d1";

/// [`synced`], in `state`.
fn stopped(state: AccountState, problem: Option<FolderProblem>) -> Vec<FakeAccount> {
    let mut accounts = synced();
    accounts[0].summary.state = state;
    accounts[0].status.state = state;
    accounts[0].status.folder_problem = problem;
    accounts
}

fn safety_stop(id: &str, side: StopSide, count: u64) -> (SafetyStop, Vec<StopFile>) {
    let stop = SafetyStop {
        id: id.to_owned(),
        side,
        reason: StopReason::Limit,
        count,
        percent: 40,
        online_only: Some(1),
        main_folder: Some("Work".to_owned()),
        limit_percent: 10,
        limit_files: 500,
        retention_days: Some(30),
        choices: vec![StopChoice::BringBack, StopChoice::ApplyDeletions],
        answered: false,
    };
    let files = (0..count)
        .map(|n| StopFile {
            name: format!("{n:04}\u{1b}"),
            folder: "Work".to_owned(),
            size: Some(2048),
            // The first is.
            online_only: Some(n == 0),
        })
        .collect();
    (stop, files)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_safety_stop_is_shown_with_all_its_files_and_choices() {
    let world = World::new(stopped(AccountState::SafetyStop, None)).await;
    let ran = world.run(&["review"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(ran.err.contains("Nothing waits"), "{}", ran.err);

    world.fake.state().syncing.stops = vec![safety_stop(FIRST, StopSide::Local, 1201)];
    let ran = world.run(&["review"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let files = ran
        .out
        .lines()
        .filter(|line| line.starts_with("    /Work/"));
    assert_eq!(files.count(), 1201);
    let online = "/Work/0000\\u{1b}  (2 KB, online only)\n    /Work/0001\\u{1b}  (2 KB)\n";
    assert!(ran.out.contains(online), "{}", ran.out);
    assert!(ran.out.contains("1 of them is online only"), "{}", ran.out);
    assert!(ran.out.contains("review --bring-back`"), "{}", ran.out);
    assert!(
        ran.out.contains(&format!("--yes --stop {FIRST}")),
        "{}",
        ran.out
    );

    let ran = world.run(&["review", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    let stop = &shown["stops"][0];
    assert_eq!(
        (&stop["id"], &stop["side"]),
        (&FIRST.into(), &"local".into())
    );
    assert_eq!(stop["choices"][1], "apply_deletions");
    assert_eq!(stop["files"].as_array().unwrap().len(), 1201);
    assert_eq!(stop["online_only"], 1);
    assert_eq!(stop["files"][0]["online_only"], true);
    // Looking at it decides nothing.
    assert_eq!(changes(&world), Vec::<String>::new());
}

/// While an answer is carried out nobody is asked again, and the one that has none goes first.
#[tokio::test(flavor = "multi_thread")]
async fn an_answered_safety_stop_says_that_it_is_being_carried_out() {
    let world = World::new(stopped(AccountState::Offline, None)).await;
    let (mut stop, files) = safety_stop(FIRST, StopSide::Local, 3);
    (stop.answered, stop.choices) = (true, Vec::new());
    world.fake.state().syncing.stops = vec![(stop, files)];
    let ran = world.run(&["review"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let end = "/Work/0002\\u{1b}  (2 KB)\n  Your answer is being carried out.\n";
    assert!(ran.out.ends_with(end), "{}", ran.out);
    let ran = world.run(&["review", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["stops"][0]["answered"], true);
    for arguments in [
        &["review", "--delete"][..],
        &["review", "--delete", "--yes", "--stop", FIRST],
    ] {
        let ran = world.run(arguments).await;
        assert_eq!((ran.code, ran.out.as_str()), (1, ""));
        assert!(ran.err.contains("being carried out"), "{}", ran.err);
    }
    assert_eq!(changes(&world), Vec::<String>::new());

    let other = safety_stop(SECOND, StopSide::Remote, 3);
    world.fake.state().syncing.stops.push(other);
    let ran = world.run(&["review", "--delete"]).await;
    assert!(ran.err.contains(&format!("--stop {SECOND}")), "{}", ran.err);
    let ran = world
        .run(&["review", "--delete", "--yes", "--stop", SECOND])
        .await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(!ran.err.contains("One more"), "{}", ran.err);
}

/// The answer is for exactly the files the user saw, and never given by accident.
#[tokio::test(flavor = "multi_thread")]
async fn a_safety_stop_is_answered_only_for_the_files_that_were_seen() {
    let world = World::new(stopped(AccountState::SafetyStop, None)).await;
    world.fake.state().syncing.stops = vec![
        safety_stop(FIRST, StopSide::Local, 30),
        safety_stop(SECOND, StopSide::Remote, 3),
    ];
    // Nobody to ask: what it is about is said beside the question.
    let ran = world.run(&["review", "--delete"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("on the drive too"), "{}", ran.err);
    assert!(ran.err.contains("... and 10 more"), "{}", ran.err);
    assert!(
        ran.err.contains(&format!("add --yes --stop {FIRST}")),
        "{}",
        ran.err
    );
    for (arguments, why) in [
        (&["review", "--delete", "--yes"][..], "--yes needs --stop"),
        (
            &["review", "--delete", "--yes", "--stop", OTHER],
            "others by now",
        ),
        (
            &["review", "--keep-here", "--yes", "--stop", FIRST],
            "isn't offered",
        ),
        (&["review", "--delete", "--json"], "add --yes --stop 0"),
    ] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 1, "{}", ran.out);
        assert!(ran.err.contains(why), "{}", ran.err);
    }
    assert_eq!(changes(&world), Vec::<String>::new());

    let ran = world
        .run(&["review", "--bring-back", "--yes", "--stop", FIRST])
        .await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(ran.err.contains("One more to look at"), "{}", ran.err);
    let ran = world
        .run(&["review", "--delete", "--yes", "--stop", SECOND, "--json"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(
        (&shown["result"], &shown["stop"], &shown["choice"]),
        (&"ok".into(), &SECOND.into(), &"apply_deletions".into())
    );
    let id = format!("{:032x}", 1);
    assert_eq!(
        changes(&world),
        [
            format!("ResolveSafetyStop({id}, {FIRST}, BringBack)"),
            format!("ResolveSafetyStop({id}, {SECOND}, ApplyDeletions)"),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_was_moved_is_found_again() {
    let missing = || stopped(AccountState::FolderProblem, Some(FolderProblem::Missing));
    let world = World::new(missing()).await;
    world.fake.state().syncing.checks.insert(
        "/srv/one".to_owned(),
        FolderCheck {
            path: Some("/srv/one".to_owned()),
            ..FolderCheck::new(FolderCheckResult::Same)
        },
    );
    let id = format!("{:032x}", 1);
    // The same folder needs no question.
    let ran = world.run(&["locate", "/srv/one"]).await;
    assert_eq!(
        (ran.code, ran.out.as_str()),
        (0, "Found /srv/one. Syncing again.\n"),
        "{}",
        ran.err
    );
    assert_eq!(changes(&world), [format!("LocateSyncRoot({id}, /srv/one)")]);

    // Another one is merged, and that is asked.
    let world = World::new(missing()).await;
    let ran = world.run(&["locate", "/srv/two"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("may come back"), "{}", ran.err);
    assert!(ran.err.contains("add --yes"), "{}", ran.err);
    let ran = world.run(&["locate", "/srv/two", "--yes", "--json"]).await;
    let who = "Signed in as ada@example.com\n";
    assert_eq!((ran.code, ran.err.as_str()), (0, who));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["result"], "ok");
    assert!(!ran.out.contains(FakeSyncing::TOKEN));
    let look = format!("LocateSyncRoot({id}, /srv/two)");
    assert_eq!(
        changes(&world),
        [
            look.clone(),
            look,
            format!("UseSyncRoot({id}, {})", FakeSyncing::TOKEN),
        ]
    );

    // Without a folder it says what can be done, and does nothing.
    let world = World::new(missing()).await;
    for arguments in [&["locate"][..], &["locate", "--yes"]] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 1);
        assert!(ran.err.contains("--download-again"), "{}", ran.err);
    }
    assert_eq!(changes(&world), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_downloaded_again_when_the_user_says_so() {
    let id = format!("{:032x}", 1);
    for (problem, option, warning, call) in [
        (
            FolderProblem::Emptied,
            "--download-again",
            "connect it instead",
            "DownloadAgain",
        ),
        (
            FolderProblem::Missing,
            "--download-again",
            "connect it instead",
            "DownloadAgain",
        ),
    ] {
        let world = World::new(stopped(AccountState::FolderProblem, Some(problem))).await;
        let ran = world.run(&["locate", option]).await;
        assert_eq!((ran.code, ran.out.as_str()), (1, ""));
        assert!(ran.err.contains(warning), "{}", ran.err);
        assert_eq!(changes(&world), Vec::<String>::new());
        let ran = world.run(&["locate", option, "--yes"]).await;
        assert_eq!((ran.code, ran.err.as_str()), (0, ""));
        assert_eq!(changes(&world), [format!("{call}({id})")]);

        // What came of it is told as it was.
        world.fake.state().syncing.setup.result = SetupResult::NotOffered;
        let ran = world.run(&["locate", option, "--yes"]).await;
        assert_eq!(ran.code, 1);
        assert!(ran.err.contains("nothing was done"), "{}", ran.err);
    }
    // An account that is in order has nothing to decide.
    let world = World::new(synced()).await;
    let ran = world.run(&["locate", "/srv/one", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("nothing has to be decided"), "{}", ran.err);
    assert_eq!(changes(&world), Vec::<String>::new());
}

/// What is missing in the folder counts as deleted, so a script names how much it saw there.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_gone_on_with_only_as_it_was_seen() {
    let own = "/home/ada/OneDrive";
    let holds = |files| FolderCheck {
        path: Some(own.to_owned()),
        files: Some(files),
        ..FolderCheck::new(FolderCheckResult::Holds)
    };
    let world = World::new(stopped(
        AccountState::FolderProblem,
        Some(FolderProblem::Unmarked),
    ))
    .await;
    let found = |check| {
        let mut state = world.fake.state();
        state.syncing.checks.insert(own.to_owned(), check);
    };
    found(holds(12));
    let went_on = || {
        let calls = changes(&world);
        calls.iter().any(|call| call.starts_with("Continue"))
    };
    for arguments in [
        &["locate", "--same-folder"][..],
        &["locate", "--same-folder", "--yes"],
        &["locate", "--same-folder", "--json"],
    ] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 1, "{arguments:?}");
        assert!(ran.err.contains("--files 12"), "{}", ran.err);
        assert!(!went_on(), "{arguments:?}");
    }
    let ran = world.run(&["locate", "--same-folder"]).await;
    assert!(ran.err.contains("It holds 12 files"), "{}", ran.err);
    assert!(ran.err.contains("count as deleted by you"), "{}", ran.err);

    // Meanwhile there are fewer.
    found(holds(3));
    let agreed = ["locate", "--same-folder", "--files", "12", "--yes"];
    let ran = world.run(&agreed).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("holds 3 files, not 12"), "{}", ran.err);
    assert!(!went_on());

    found(holds(12));
    let ran = world.run(&agreed).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let id = format!("{:032x}", 1);
    assert_eq!(
        changes(&world).last(),
        Some(&format!("ContinueWithFolder({id}, 12, false)"))
    );
    world.fake.state().syncing.setup.result = SetupResult::NotOffered;
    let ran = world.run(&agreed).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("nothing was done"), "{}", ran.err);

    // The count ended early: the number says nothing of the files after it.
    world.fake.state().syncing.setup.result = SetupResult::Ok;
    let continued = || {
        let calls = changes(&world);
        let calls = calls.iter().filter(|call| call.starts_with("Continue"));
        calls.count()
    };
    let before = continued();
    found(FolderCheck {
        more: Some(true),
        ..holds(100_000)
    });
    for arguments in [
        &["locate", "--same-folder"][..],
        &["locate", "--same-folder", "--yes"],
        &["locate", "--same-folder", "--files", "100000"],
        &["locate", "--same-folder", "--files", "100000", "--yes"],
        &[
            "locate",
            "--same-folder",
            "--files",
            "100000",
            "--yes",
            "--json",
        ],
    ] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 1, "{arguments:?}");
        assert!(
            ran.err.contains("holds more than 100000 files"),
            "{}",
            ran.err
        );
        assert!(
            ran.err.contains("at a terminal, without --yes"),
            "{}",
            ran.err
        );
        assert!(!ran.err.contains("add --"), "{}", ran.err);
    }
    assert_eq!(continued(), before);

    // Who reads it there can, and the daemon is told that they know.
    let ran = at_a_terminal(&world, &["locate", "--same-folder"], "y\n").await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    let said = format!("{}{}", ran.out, ran.err);
    assert!(said.contains("more than 100000 files"), "{said}");
    let id = format!("{:032x}", 1);
    assert_eq!(
        changes(&world).last(),
        Some(&format!("ContinueWithFolder({id}, 100000, true)"))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn only_a_folder_that_lost_its_marker_is_gone_on_with() {
    let agreed = ["locate", "--same-folder", "--files", "12", "--yes"];
    // For anything else that is wrong with a folder this is no answer.
    let world = World::new(stopped(
        AccountState::FolderProblem,
        Some(FolderProblem::Replaced),
    ))
    .await;
    let ran = world.run(&agreed).await;
    assert_eq!(ran.code, 1);
    assert!(
        ran.err.contains("asya-drive-cli locate FOLDER"),
        "{}",
        ran.err
    );
    assert_eq!(changes(&world), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_drive_is_used_when_the_user_says_so() {
    let world = World::new(synced()).await;
    let ran = world.run(&["use-new-drive", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("not replaced"), "{}", ran.err);

    let world = World::new(stopped(AccountState::DriveReplaced, None)).await;
    world.fake.state().syncing.adoption = Some(DriveAdoption {
        files: 12,
        excluded_folders: 1,
        drive_token: DRIVE.to_owned(),
        drive: Some("a1b2".to_owned()),
    });
    let ran = world.run(&["use-new-drive"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("The 12 files in it"), "{}", ran.err);
    assert!(ran.err.contains("every folder syncs"), "{}", ran.err);
    assert!(ran.err.contains("--yes --drive a1b2"), "{}", ran.err);
    // Agreed to is only the drive that was shown.
    let ran = world.run(&["use-new-drive", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("needs --drive"), "{}", ran.err);
    let ran = world
        .run(&["use-new-drive", "--drive", "c3d4", "--yes"])
        .await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("another one by now"), "{}", ran.err);
    let ran = world.run(&["use-new-drive", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!((ran.code, &shown["result"]), (1, &"not_done".into()));
    assert_eq!(
        (&shown["drive"], &shown["files"]),
        (&"a1b2".into(), &12.into())
    );
    assert!(!ran.out.contains(DRIVE));
    assert_eq!(changes(&world), Vec::<String>::new());
    let ran = world
        .run(&["use-new-drive", "--drive", "a1b2", "--yes"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let id = format!("{:032x}", 1);
    assert_eq!(
        changes(&world),
        [format!("AdoptReplacedDrive({id}, {DRIVE})")]
    );

    // With a folder somewhere else it is that one that is merged with the new drive, which is said first
    // and agreed to by itself.
    for arguments in [
        &["locate", "/srv/two"][..],
        &["locate", "/srv/two", "--yes"],
        &["locate", "/srv/two", "--json"],
    ] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 1, "{arguments:?}");
        assert!(ran.err.contains("--new-drive"), "{}", ran.err);
        if !arguments.contains(&"--json") {
            assert!(ran.err.contains("has another drive"), "{}", ran.err);
            assert!(ran.err.contains("is uploaded there"), "{}", ran.err);
            assert!(ran.err.contains("every folder"), "{}", ran.err);
        }
    }
    assert!(
        !changes(&world)
            .iter()
            .any(|call| call.starts_with("AdoptDriveIn"))
    );
    let before = changes(&world).len();
    let ran = world
        .run(&["locate", "/srv/two", "--new-drive", "--yes"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert_eq!(
        changes(&world)[before..],
        [
            format!("LocateSyncRoot({id}, /srv/two)"),
            format!("AdoptDriveInFolder({id}, {})", FakeSyncing::TOKEN),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn large_files_go_on_a_metered_network_when_the_user_says_so() {
    let world = World::new(stopped(AccountState::Metered, None)).await;
    let ran = world.run(&["sync-anyway"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(ran.err.contains("No file waits"), "{}", ran.err);
    assert_eq!(changes(&world), Vec::<String>::new());

    world.fake.state().syncing.progress = SyncProgress {
        metered_files: 2,
        metered_bytes: 30 << 20,
        ..SyncProgress::default()
    };
    let ran = world.run(&["status", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["accounts"][0]["state"], "metered");
    assert_eq!(shown["accounts"][0]["progress"]["metered_files"], 2);
    let ran = world.run(&["sync-anyway"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.starts_with("Syncing 2 files that waited (30 MB)"));
    let id = format!("{:032x}", 1);
    assert_eq!(changes(&world), [format!("SyncAnyway({id})")]);
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_are_shown_and_changed() {
    let world = World::new(Vec::new()).await;
    let ran = world.run(&["settings"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert_eq!(ran.out.lines().count(), 3);
    let ran = world.run(&["settings", "tray", "off", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!((ran.code, &shown["show_tray"]), (0, &false.into()));
    let ran = world.run(&["settings", "wait-on-metered", "off"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(ran.out.contains("wait-on-metered  off"), "{}", ran.out);

    // Turned down by the desktop, it is no success.
    world.fake.state().login = Some(StartAtLogin {
        on: Some(false),
        answer: Some(LoginAnswer::Denied),
        details: None,
    });
    let ran = world.run(&["settings", "start-at-login", "on"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    let said = if cfg!(target_os = "linux") {
        "doesn't allow it"
    } else {
        "It is turned off in"
    };
    assert!(ran.err.contains(said), "{}", ran.err);
    assert_eq!(
        changes(&world),
        [
            "SetShowTray(false)",
            "SetPauseOnMetered(false)",
            "SetStartAtLogin(true)",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn asya_drive_is_stopped_and_never_started_for_it() {
    let world = World::new(Vec::new()).await;
    let ran = world.run(&["quit"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.contains("stops"), "{}", ran.out);
    assert_eq!(changes(&world), ["Quit()"]);

    let ran = run(&System::new(), &["quit", "--json"], true).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["was_running"], false);
}

/// The packages act on the exit status (ARCHITECTURE §9).
#[tokio::test(flavor = "multi_thread")]
async fn before_a_removal_online_only_files_are_confirmed() {
    let world = World::new(one()).await;
    world.fake.state().removal.folders = vec![RemovalFolder {
        account: format!("{:032x}", 1),
        name: "Personal".to_owned(),
        path: "/home/ada/OneDrive".to_owned(),
        online_only_files: 12,
        online_only_bytes: Some(4096),
        unreadable_folders: 0,
        gone_from: None,
    }];
    let made = |world: &World| {
        let calls = world.fake.state().calls.clone();
        let made = calls.iter().filter(|call| call.starts_with("MakeReady"));
        made.cloned().collect::<Vec<_>>()
    };
    let ran = world.run(&["before-removal", "--check"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (7, ""));
    let parts = ["/home/ada/OneDrive", "12 files are online only (4 KB)"];
    assert!(says_in_order(&ran.out, &parts), "{}", ran.out);
    let ran = world.run(&["before-removal", "--check", "--json"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (7, ""));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["online_only_files"], 12);
    assert_eq!(shown["folders"][0]["name"], "Personal");
    for arguments in [
        &["before-removal"][..],
        &["before-removal", "--yes"],
        &["before-removal", "--yes", "--online-only", "11"],
    ] {
        let ran = world.run(arguments).await;
        assert_eq!(ran.code, 7, "{arguments:?}");
        assert!(ran.err.contains("nothing was changed"), "{}", ran.err);
    }
    assert_eq!(made(&world), [""; 0]);

    // It ends only once the daemon is gone.
    let arguments = ["before-removal", "--yes", "--online-only", "12"];
    let ends = async {
        while made(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // Its answer goes out first.
        tokio::time::sleep(Duration::from_millis(500)).await;
        world.daemon.stop().await;
    };
    let (ran, ()) = tokio::join!(world.run(&arguments), ends);
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(made(&world), ["MakeReadyForRemoval(12)"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_version_is_told_with_its_command_and_page() {
    let world = World::new(Vec::new()).await;
    {
        let mut state = world.fake.state();
        state.install_kind = InstallKind::RpmDnf;
        state.new_version = NewVersion {
            version: Some("1.2.0".to_owned()),
            released_at: Some(1_802_606_400),
            ..NewVersion::new(NewVersionResult::Newer)
        };
    }
    let page = "https://github.com/dogusp/asya-drive/releases/tag/v1.2.0";
    let ran = world.run(&["new-version"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let parts = [
        "Asya Drive 1.2.0 is out, released on 14 February 2027.",
        "Download the .rpm files",
        "sudo dnf install ./asya-drive*.rpm",
        page,
    ];
    assert!(says_in_order(&ran.out, &parts), "{}", ran.out);

    let ran = world.run(&["new-version", "--json"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(
        shown,
        serde_json::json!({
            "result": "newer",
            "version": "1.2.0",
            "released_at": 1_802_606_400,
            "retry_at": null,
            "details": null,
            "installed_as": "rpm_dnf",
            "command": "sudo dnf install ./asya-drive*.rpm",
            "page": page,
        })
    );
    // Without a message bus the end of each connection is heard of too.
    let mut calls = world.fake.state().calls.clone();
    calls.retain(|call| call != "CallerLeft()");
    assert_eq!(calls, ["CheckNewVersion()", "CheckNewVersion()"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn that_github_did_not_answer_is_a_failure() {
    let world = World::new(Vec::new()).await;
    // Nothing released is an answer.
    let ran = world.run(&["new-version"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.contains("No version has been released yet"));
    for (result, said) in [
        (NewVersionResult::Offline, "you're offline"),
        (NewVersionResult::Limited, "GitHub asks you to wait"),
        (NewVersionResult::Failed, "GitHub didn't answer"),
        (NewVersionResult::Cancelled, "cancelled"),
    ] {
        world.fake.state().new_version = NewVersion::new(result);
        let ran = world.run(&["new-version"]).await;
        assert_eq!((ran.code, ran.out.as_str()), (1, ""), "{result:?}");
        assert!(ran.err.contains(said), "{}", ran.err);
        let ran = world.run(&["new-version", "--json"]).await;
        assert_eq!(ran.code, 1, "{result:?}");
        let shown: Value = serde_json::from_str(&ran.out).unwrap();
        assert_eq!(shown["result"], serde_json::json!(result));
        assert_eq!(shown["version"], Value::Null);
    }
}

/// A daemon from before there was such a question, of this version.
#[cfg(target_os = "linux")]
struct Older(&'static str);

#[cfg(target_os = "linux")]
#[zbus::interface(name = "io.github.dogusp.AsyaDrive.Daemon1")]
impl Older {
    #[zbus(property)]
    fn version(&self) -> String {
        self.0.to_owned()
    }
}

/// After an update the old service may still run.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_service_of_another_version_cannot_check() {
    for (version, is_another) in [("0.0.1", true), (env!("CARGO_PKG_VERSION"), false)] {
        let system = System::new();
        let daemon = system.connect().await;
        let object = asya_drive_ipc::OBJECT_PATH;
        let is_served = daemon.object_server().at(object, Older(version)).await;
        is_served.unwrap();
        daemon.request_name(asya_drive_ipc::BUS_NAME).await.unwrap();
        for arguments in [&["new-version"][..], &["new-version", "--json"]] {
            let ran = run(&system, arguments, true).await;
            assert_eq!((ran.code, ran.out.as_str()), (1, ""), "{}", ran.err);
            let said = "it is another version than this program. Log out and back in";
            assert_eq!(ran.err.contains(said), is_another, "{}", ran.err);
        }
    }
}

/// No other command has GitHub asked.
#[tokio::test(flavor = "multi_thread")]
async fn only_its_own_command_asks_for_a_new_version() {
    let world = World::new(synced()).await;
    for arguments in [
        &["accounts"][..],
        &["status"],
        &["issues"],
        &["settings"],
        &["folders"],
        &["quit"],
    ] {
        world.run(arguments).await;
    }
    let calls = world.fake.state().calls.clone();
    assert_ne!(calls, [""; 0]);
    assert!(
        !calls.iter().any(|call| call.contains("NewVersion")),
        "{calls:?}"
    );
}

/// A sign-in that runs: the program, and the daemon that tells it of the steps.
struct SigningIn<'a> {
    world: &'a World,
    child: tokio::process::Child,
    /// Who the steps are for.
    to: zbus::names::OwnedUniqueName,
}

impl<'a> SigningIn<'a> {
    /// Starts the program, types `input`, and waits until the daemon got `call`.
    async fn begin(world: &'a World, arguments: &[&str], input: &str, call: &str) -> Self {
        let mut child = program(&world.system, arguments, true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let keyboard = child.stdin.as_mut().unwrap();
        keyboard.write_all(input.as_bytes()).await.unwrap();
        let to = world.called(call).await;
        Self { world, child, to }
    }

    async fn step(&self, step: SignInStep) {
        let event = Event::SignInProgress {
            to: self.to.clone(),
            id: self.world.fake.state().operation_id.clone(),
            step,
        };
        self.world.daemon.emit(event).await;
    }

    async fn types(&mut self, line: &str) {
        let keyboard = self.child.stdin.as_mut().unwrap();
        keyboard.write_all(line.as_bytes()).await.unwrap();
        keyboard.write_all(b"\n").await.unwrap();
    }

    /// Waits for the program's end. Its input stays open: it must not wait for that.
    async fn ends(mut self) -> Ran {
        let (mut out, mut err) = (String::new(), String::new());
        let mut stdout = self.child.stdout.take().unwrap();
        let mut stderr = self.child.stderr.take().unwrap();
        let _keyboard = self.child.stdin.take();
        let all = async {
            let (read_out, read_err, status) = tokio::join!(
                stdout.read_to_string(&mut out),
                stderr.read_to_string(&mut err),
                self.child.wait()
            );
            read_out.unwrap();
            read_err.unwrap();
            status.unwrap().code().unwrap()
        };
        let code = tokio::time::timeout(Duration::from_secs(40), all)
            .await
            .unwrap();
        Ran { code, out, err }
    }
}

impl World {
    /// Waits until the daemon was called like this: by whom.
    async fn called(&self, call: &str) -> zbus::names::OwnedUniqueName {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            {
                let state = self.fake.state();
                if let Some(at) = state.calls.iter().position(|one| one == call) {
                    let caller = state.callers[at].clone().unwrap();
                    return zbus::names::OwnedUniqueName::try_from(caller).unwrap();
                }
                assert!(Instant::now() < deadline, "{call}: only {:?}", state.calls);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Has the daemon offer Google Drive too, with one Google account.
    async fn with_google() -> Self {
        let mut google = account(3, "Work", "ada@example.org");
        "google".clone_into(&mut google.summary.provider);
        let mut accounts = one();
        accounts.push(google);
        let world = Self::new(accounts).await;
        world.fake.state().providers = vec![
            ("onedrive".to_owned(), "OneDrive".to_owned()),
            ("google".to_owned(), "Google Drive".to_owned()),
        ];
        world
    }
}

const DRAFT: &str = "000000000000000000000000000000d7";

fn opened() -> SignInStep {
    SignInStep::BrowserOpened {
        host: "accounts.google.com".to_owned(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_google_account_is_added_with_the_file_of_a_client() {
    let world = World::with_google().await;
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), "made up").unwrap();
    let path = file.path().to_str().unwrap();
    let begun = format!("BeginSignInWithClient(google, {DRAFT})");
    let arguments = ["add", "google", "--client", path];
    let mut running = SigningIn::begin(&world, &arguments, "", &begun).await;
    assert_eq!(world.fake.state().received, ["made up"]);
    running.step(SignInStep::CheckingStore).await;
    running.step(opened()).await;
    // The browser is on another device: the address is pasted.
    let id = world.fake.state().operation_id.clone();
    running.types("http://127.0.0.1:1/?state=a&code=b").await;
    let pasted = format!("SubmitSignInAddress({id}, http://127.0.0.1:1/?state=a&code=b)");
    world.called(&pasted).await;
    let account = format!("{:032x}", 3);
    // The command that comes next names the account by its id, to be copied as it is.
    let setup = format!("`asya-drive-cli setup {account}`");
    running.step(SignInStep::Succeeded { account }).await;
    let address = world.fake.state().address.clone();
    let ran = running.ends().await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(
        ran.out
            .starts_with("Added \"Work\", signed in as ada@example.org.\n")
    );
    assert!(ran.out.contains(&setup), "{}", ran.out);
    assert!(ran.err.contains(&address), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_typed_secret_goes_through_a_pipe_alone() {
    let world = World::with_google().await;
    let id = "1-a.apps.googleusercontent.com";
    let arguments = ["sign-in", "Work", "--client-id", id, "--json"];
    let account = format!("{:032x}", 3);
    let begun = format!("SetClient({account}, {DRAFT})");
    let running = SigningIn::begin(&world, &arguments, " GOCSPX-made-up \n", &begun).await;
    assert_eq!(world.fake.state().received, ["GOCSPX-made-up"]);
    let calls = world.fake.state().calls.concat();
    assert!(!calls.contains("GOCSPX"), "{calls}");
    let goes_on = false;
    running.step(SignInStep::Saved { account, goes_on }).await;
    let ran = running.ends().await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    let said: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(said["result"], "secret_saved");
    assert_eq!(said["account"]["name"], "Work");
    assert!(!ran.err.contains("GOCSPX"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_sign_in_says_why_and_where_it_is_mended() {
    let world = World::with_google().await;
    let account = format!("{:032x}", 3);
    let begun = format!("ReauthenticateAccount({account})");
    let mut running = SigningIn::begin(&world, &["sign-in", "Work"], "", &begun).await;
    running.step(opened()).await;
    // What Google's own page shows, the daemon never hears of.
    running.types("ACCESS_DENIED").await;
    let page = format!("GooglePage({account}, , Audience)");
    world.called(&page).await;
    running
        .step(SignInStep::Failed(SignInError {
            code: "client_deleted".to_owned(),
            details: "Asya Drive error: client_deleted\n".to_owned(),
            ..SignInError::default()
        }))
        .await;
    let ran = running.ends().await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    let command = format!("sign-in {account} --client FILE");
    for said in [
        "isn't on the project's list",
        "This client was deleted.",
        "Asya Drive error: client_deleted",
        &command,
    ] {
        assert!(ran.err.contains(said), "{said}: {}", ran.err);
    }
}

fn code() -> SignInStep {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    SignInStep::DeviceCode {
        address: "https://microsoft.com/devicelogin".to_owned(),
        code: "FAKE1234".to_owned(),
        expires_at: i64::try_from(now.as_secs()).unwrap() + 899,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_code_adds_an_account_when_it_is_asked_for() {
    let world = World::new(one()).await;
    let arguments = ["add", "--device-code", "--json"];
    let running = SigningIn::begin(&world, &arguments, "", "BeginDeviceSignIn(onedrive, )").await;
    running.step(SignInStep::CheckingStore).await;
    running.step(code()).await;
    let account = format!("{:032x}", 1);
    running.step(SignInStep::Succeeded { account }).await;
    let ran = running.ends().await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    for said in [
        "  https://microsoft.com/devicelogin\n  FAKE1234\n",
        "The code is good for 14 minutes.",
        "Nobody else should ever ask you for it",
    ] {
        assert!(ran.err.contains(said), "{said}: {}", ran.err);
    }
    let said: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(said["result"], "added");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_device_code_says_what_to_do_next() {
    let world = World::new(one()).await;
    let account = format!("{:032x}", 1);
    let begun = format!("ReauthenticateWithDeviceCode({account}, 1-a)");
    let arguments = ["sign-in", "--device-code", "--client-id", "1-a"];
    let running = SigningIn::begin(&world, &arguments, "", &begun).await;
    running.step(code()).await;
    running
        .step(SignInStep::Failed(SignInError {
            code: "blocked_by_policy".to_owned(),
            details: "Asya Drive error: blocked_by_policy\n".to_owned(),
            ..SignInError::default()
        }))
        .await;
    let ran = running.ends().await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    for said in [
        "another account is refused",
        "run the command without --device-code",
    ] {
        assert!(ran.err.contains(said), "{said}: {}", ran.err);
    }
}

/// The service is told that the program is gone, which ends the sign-in there.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn ctrl_c_ends_a_sign_in_with_a_device_code() {
    let world = World::new(one()).await;
    let begun = "BeginDeviceSignIn(onedrive, )";
    let mut running = SigningIn::begin(&world, &["add", "--device-code"], "", begun).await;
    running.step(code()).await;
    // Once the code is shown the program listens for the key.
    let mut stderr = running.child.stderr.take().unwrap();
    let mut shown = Vec::new();
    while !String::from_utf8_lossy(&shown).contains("FAKE1234") {
        let mut some = [0; 512];
        let read = tokio::time::timeout(Duration::from_secs(40), stderr.read(&mut some));
        let count = read.await.unwrap().unwrap();
        assert_ne!(count, 0, "{}", String::from_utf8_lossy(&shown));
        shown.extend_from_slice(&some[..count]);
    }
    let id = i32::try_from(running.child.id().unwrap()).unwrap();
    let id = rustix::process::Pid::from_raw(id).unwrap();
    rustix::process::kill_process(id, rustix::process::Signal::INT).unwrap();
    let mut rest = String::new();
    let read = tokio::time::timeout(Duration::from_secs(40), stderr.read_to_string(&mut rest));
    read.await.unwrap().unwrap();
    let status = running.child.wait().await.unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(rest.contains("run the command again"), "{rest}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_service_that_stops_ends_the_wait() {
    let world = World::new(one()).await;
    let account = format!("{:032x}", 1);
    let begun = format!("ReauthenticateAccount({account})");
    let running = SigningIn::begin(&world, &["sign-in"], "", &begun).await;
    world.daemon.stop().await;
    let ran = running.ends().await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("service stopped"), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_added_is_refused_before_anything_begins() {
    let world = World::with_google().await;
    for (arguments, code, said) in [
        (
            &["add"][..],
            2,
            "add onedrive` or `asya-drive-cli add google",
        ),
        (&["add", "other"], 2, "can't add an account of"),
        (&["add", "google"], 1, "--client FILE"),
        (&["add", "onedrive", "--client", "x"], 2, "Google accounts"),
        (
            &["add", "google", "--client", "/nowhere/x"],
            1,
            "can't be opened",
        ),
        (
            &["add", "google", "--client-of", "Personal"],
            2,
            "no Google account",
        ),
        (
            &["add", "google", "--device-code"],
            2,
            "Google has no such codes",
        ),
        (
            &["sign-in", "Work", "--device-code"],
            2,
            "Google has no such codes",
        ),
    ] {
        let ran = world.run(arguments).await;
        assert_eq!((ran.code, ran.out.as_str()), (code, ""), "{}", ran.err);
        assert!(ran.err.contains(said), "{arguments:?}: {}", ran.err);
    }
    let calls = world.fake.state().calls.clone();
    let begins = |call: &String| call.contains("SignIn") || call.contains("Reauthenticate");
    assert!(!calls.iter().any(begins), "{calls:?}");
}

/// [`synced`], whose files download when they are opened: 1 GB is here, 2 GB in 7 files is online only.
async fn on_demand() -> World {
    let world = World::new(synced()).await;
    {
        let mut state = world.fake.state();
        let here = &mut state.files.here;
        here.files = FilesMode::WhenOpened;
        (here.here_bytes, here.online_bytes) = (Some(1 << 30), Some(2 << 30));
        (here.online_files, here.free_bytes) = (Some(7), Some(100 << 30));
    }
    world
}

fn when_opened(result: WhenOpenedResult) -> FolderCheck {
    FolderCheck {
        check_token: Some(FakeSyncing::TOKEN.to_owned()),
        when_opened: Some(WhenOpened::new(result)),
        needed_bytes: Some(2 << 30),
        free_bytes: Some(1 << 30),
        space: Some(Space::TooSmall),
        ..FolderCheck::new(FolderCheckResult::New)
    }
}

/// Where it can be, files download as they are opened, and a drive that doesn't fit is no obstacle.
#[tokio::test(flavor = "multi_thread")]
async fn a_setup_says_how_files_are_kept_and_does_only_that() {
    let id = format!("{:032x}", 1);
    let token = FakeSyncing::TOKEN;
    for (can, options, files) in [
        (true, &[][..], Some("WhenOpened")),
        (true, &["--when-opened"], Some("WhenOpened")),
        // It doesn't fit.
        (true, &["--everything"], None),
        (false, &[], None),
        (false, &["--when-opened"], None),
    ] {
        let world = World::new(one()).await;
        let check = when_opened(if can {
            WhenOpenedResult::Possible
        } else {
            WhenOpenedResult::Flatpak
        });
        world
            .fake
            .state()
            .syncing
            .checks
            .insert("/srv/one".to_owned(), check);
        let ran = world
            .run(&[&["setup", "/srv/one", "--yes"][..], options].concat())
            .await;
        let set_up: Vec<String> = changes(&world)
            .into_iter()
            .filter(|call| call.starts_with("FinishSetup"))
            .collect();
        if let Some(files) = files {
            assert_eq!((ran.code, ran.err.as_str()), (0, ""), "{}", ran.out);
            assert_eq!(set_up, [format!("FinishSetupAs({id}, {token}, , {files})")]);
            let said = [
                "almost no space now",
                "Files download when you open them",
                "Set up.",
            ];
            assert!(says_in_order(&ran.out, &said), "{}", ran.out);
        } else {
            assert_eq!((ran.code, set_up.len()), (1, 0), "{}", ran.out);
            let said = if can {
                "--when-opened"
            } else if options.is_empty() {
                "doesn't fit"
            } else {
                "The Flatpak of Asya Drive can't do this"
            };
            assert!(ran.err.contains(said), "{}", ran.err);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_setup_without_files_on_demand_keeps_everything_and_says_why() {
    let world = World::new(one()).await;
    let check = FolderCheck {
        space: Some(Space::Fits),
        ..when_opened(WhenOpenedResult::NotAllowed)
    };
    world
        .fake
        .state()
        .syncing
        .checks
        .insert("/srv/one".to_owned(), check);
    let ran = world.run(&["setup", "/srv/one", "--yes", "--json"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["files"], "everything");
    assert_eq!(shown["folder"]["when_opened"]["result"], "not_allowed");
    let world = World::new(one()).await;
    let check = FolderCheck {
        space: Some(Space::Fits),
        ..when_opened(WhenOpenedResult::NotAllowed)
    };
    world
        .fake
        .state()
        .syncing
        .checks
        .insert("/srv/one".to_owned(), check);
    let ran = world.run(&["setup", "/srv/one", "--yes"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(
        ran.out.contains("Its administrator can allow it"),
        "{}",
        ran.out
    );
    assert!(changes(&world).last().unwrap().ends_with(", Everything)"));
}

#[tokio::test(flavor = "multi_thread")]
async fn what_is_here_and_what_is_online_only_is_shown() {
    let world = on_demand().await;
    let kept = |n: u32| AlwaysKept {
        path: format!("Work/{n:04}\u{1b}"),
        folder: false,
        bytes: Some(2048),
        left_bytes: Some(0),
        waits_for: None,
        online_only_files: None,
    };
    world.fake.state().files.kept = (0..501).map(kept).collect();
    let ran = world.run(&["files"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let start = "Files download when you open them.\n1 GB on this computer, 2 GB online only\nAlways \
                 kept:\n  /Work/0000\\u{1b}  (2 KB)\n";
    assert!(ran.out.starts_with(start), "{}", ran.out);
    // More than one page.
    assert_eq!(ran.out.lines().count(), 3 + 501);

    let ran = world.run(&["files", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["files"]["files"], "when_opened");
    assert_eq!(shown["files"]["online_files"], 7);
    assert_eq!(shown["always_kept"][500]["path"], "/Work/0500\u{1b}");

    let ran = world.run(&["status"]).await;
    let line = "\n  1 GB on this computer, 2 GB online only\n";
    assert!(ran.out.contains(line), "{}", ran.out);
    let ran = world.run(&["status", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["accounts"][0]["files"]["here_bytes"], 1 << 30);
    assert_eq!(changes(&world), Vec::<String>::new());
}

/// An older service has no such calls: what was there before goes on, and the new commands say why they don't.
#[tokio::test(flavor = "multi_thread")]
async fn an_older_service_is_told_apart_from_a_failure() {
    let world = on_demand().await;
    world.fake.state().files.unsupported = true;
    let ran = world.run(&["status"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(!ran.out.contains("online only"), "{}", ran.out);
    for arguments in [
        &["files"][..],
        &["files", "--everything", "--yes"],
        &["always-keep", "/Work"],
        &["download", "/Work"],
        &["free-up", "--all", "--yes"],
    ] {
        let ran = world.run(arguments).await;
        assert_eq!((ran.code, ran.out.as_str()), (1, ""), "{arguments:?}");
        assert!(ran.err.contains("another version"), "{}", ran.err);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn how_files_are_kept_is_changed_after_a_yes() {
    let world = on_demand().await;
    let id = format!("{:032x}", 1);
    let ran = world.run(&["files", "--everything"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("7 files, 2 GB"), "{}", ran.err);
    assert!(ran.err.contains("add --yes"), "{}", ran.err);
    assert_eq!(changes(&world), Vec::<String>::new());

    let ran = world.run(&["files", "--everything", "--yes"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert!(ran.out.contains("being downloaded"), "{}", ran.out);
    let ran = world.run(&["files", "--when-opened", "--yes"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let end = "Nothing was removed. `asya-drive-cli free-up --all` frees up space.\n";
    assert!(ran.out.ends_with(end), "{}", ran.out);
    let done = [
        format!("ChangeFiles({id}, Everything, false)"),
        format!("ChangeFiles({id}, WhenOpened, false)"),
    ];
    assert_eq!(changes(&world), done);
    // It is so already.
    let ran = world.run(&["files", "--when-opened"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert_eq!(changes(&world), done);

    // Stopping takes nothing away, and nobody is asked.
    {
        let here = &mut world.fake.state().files.here;
        here.changing_to = Some(FilesMode::Everything);
        here.left_bytes = Some(1 << 30);
    }
    let ran = world.run(&["files", "--when-opened"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(ran.out.starts_with("Stopped."), "{}", ran.out);
}

/// Where the system had chosen the folder (a Mac), the user reads where the files go before agreeing.
#[tokio::test(flavor = "multi_thread")]
async fn everything_goes_to_a_place_that_is_said_before() {
    let world = on_demand().await;
    let id = format!("{:032x}", 1);
    // Elsewhere there is nothing to choose.
    let folder = [
        "files",
        "--everything",
        "--yes",
        "--folder",
        "/home/ada/Mine",
    ];
    let ran = world.run(&folder).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""), "{}", ran.err);
    world.fake.state().files.here.when_opened.folder_by_system = Some(true);
    let ran = world.run(&["files", "--everything"]).await;
    assert_eq!(ran.code, 1);
    assert!(
        ran.err.contains("The files go to /home/ada/Files."),
        "{}",
        ran.err
    );
    let refused = FolderCheck::refused(FolderRefusal::AnotherDisk);
    let stick = "/Volumes/Stick".to_owned();
    world.fake.state().files.places.insert(stick, refused);
    let stick = [
        "files",
        "--everything",
        "--yes",
        "--folder",
        "/Volumes/Stick",
    ];
    let ran = world.run(&stick).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("another disk"), "{}", ran.err);
    let calls = |call: &str| {
        let state = world.fake.state();
        let calls = state.calls.iter().filter(|made| made.starts_with(call));
        calls.cloned().collect::<Vec<_>>()
    };
    assert_eq!(calls("KeepEverythingIn("), Vec::<String>::new());

    let ran = world.run(&folder).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert_eq!(
        calls("KeepEverythingIn("),
        [format!("KeepEverythingIn({id}, /home/ada/Mine/Files)")]
    );
    assert_eq!(calls("ChangeFiles("), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn files_that_cannot_be_kept_that_way_say_why() {
    let world = on_demand().await;
    world.fake.state().files.here.free_bytes = Some(1 << 30);
    let ran = world.run(&["files", "--everything", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(
        ran.err.contains("2 GB to download and 1 GB free"),
        "{}",
        ran.err
    );
    assert_eq!(changes(&world), Vec::<String>::new());

    let mut answer = ChangeFilesAnswer::new(ChangeFilesResult::InUse);
    answer.programs = Some(vec!["LibreOffice".to_owned()]);
    {
        let files = &mut world.fake.state().files;
        files.here.files = FilesMode::Everything;
        files.not_changed = Some(answer);
    }
    let ran = world
        .run(&["files", "--when-opened", "--yes", "--json"])
        .await;
    assert_eq!(ran.code, 1);
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["result"], "not_changed");
    assert!(ran.err.contains("LibreOffice has files"), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn files_are_always_kept_or_downloaded_by_name() {
    let world = on_demand().await;
    let id = format!("{:032x}", 1);
    let ran = world
        .run(&[
            "always-keep",
            "/Work//Plan.md",
            "/two\nlines",
            "--",
            "--stop",
        ])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert_eq!(ran.out, "3 items are always kept on this computer now.\n");
    let ran = world
        .run(&["always-keep", "personal", "Work", "--stop"])
        .await;
    assert_eq!(
        ran.out,
        "/Work is no longer always kept. Nothing was removed.\n"
    );
    let ran = world.run(&["download", "/Work"]).await;
    assert!(ran.out.starts_with("Downloading."), "{}", ran.out);
    assert_eq!(
        changes(&world),
        [
            format!(
                "SetAlwaysKept({id}, Drive, /Work/Plan.md /two\\nlines /--stop, true, 0, Answer)"
            ),
            format!("SetAlwaysKept({id}, Drive, /Work, false, 0, Answer)"),
            format!("DownloadNow({id}, Drive, /Work, Answer)"),
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_path_that_is_not_taken_is_named() {
    let world = on_demand().await;
    let refused = |index, reason| RefusedPath {
        index,
        reason,
        covered_by: (reason == PathRefusal::CoveredBy).then(|| "Work".to_owned()),
    };
    world.fake.state().files.answer = Some(FilesAnswer {
        refused: vec![refused(1, PathRefusal::NotFound)],
        refused_count: 1,
        ..FilesAnswer::new(FilesResult::Ok)
    });
    let ran = world.run(&["always-keep", "/a", "/b\u{1b}"]).await;
    assert_eq!(ran.code, 1);
    assert_eq!(ran.out, "1 item is always kept on this computer now.\n");
    assert!(
        ran.err.starts_with("there is no /b\\u{1b}\n"),
        "{}",
        ran.err
    );
    let ran = world.run(&["always-keep", "/a", "/b", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["refused"][0]["path"], "/b");
    assert_eq!(shown["refused"][0]["reason"], "not_found");

    let all = |reason| {
        Some(FilesAnswer {
            refused: vec![refused(0, reason)],
            refused_count: 1,
            ..FilesAnswer::new(FilesResult::Refused)
        })
    };
    world.fake.state().files.answer = all(PathRefusal::NotFound);
    assert_eq!(world.run(&["download", "/b"]).await.code, 4);
    // It is kept with its folder: what was wanted holds. Its space is not freed.
    world.fake.state().files.answer = all(PathRefusal::CoveredBy);
    let ran = world.run(&["always-keep", "/Work/a"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (0, ""));
    assert!(
        ran.err
            .contains("is in /Work, which is always kept already")
    );
    let ran = world.run(&["free-up", "/Work/a", "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(
        ran.err.contains("stop always keeping that first"),
        "{}",
        ran.err
    );

    let mut answer = FilesAnswer::new(FilesResult::NoSpace);
    (answer.bytes, answer.free_bytes) = (Some(2048), Some(1024));
    world.fake.state().files.answer = Some(answer);
    let ran = world.run(&["download", "/Work"]).await;
    assert_eq!(ran.code, 1);
    assert!(
        ran.err.contains("2 KB to download and 1 KB free"),
        "{}",
        ran.err
    );
}

/// 2 MB can be freed, and two files stay.
async fn with_something_to_free() -> World {
    let world = on_demand().await;
    let stayed = |path: &str, reason| StayedFile {
        path: path.to_owned(),
        reason,
    };
    {
        let files = &mut world.fake.state().files;
        files.under_way = 2;
        files.will_free = FreedUp {
            freed_bytes: 2 << 20,
            stayed: 2,
            files: vec![
                stayed("Work/open.odt", StayedReason::Open),
                stayed("new\u{1b}", StayedReason::NotUploaded),
            ],
            ..FreedUp::new(FreedUpResult::Done)
        };
    }
    world
}

#[tokio::test(flavor = "multi_thread")]
async fn space_is_freed_and_what_stayed_is_told() {
    let world = with_something_to_free().await;
    let id = format!("{:032x}", 1);
    let ran = world.run(&["free-up", "--all", "--yes"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert_eq!(
        ran.out,
        "The OneDrive of ada@example.com:\nFreed up 2 MB\n2 files stayed on this computer:\n  /Work/open.odt  (open in a program)\n  \
         /new\\u{1b}  (changed, and not uploaded yet)\n"
    );
    assert_eq!(
        changes(&world),
        [format!("FreeUpSpace({id}, Drive, , 0, Answer)")]
    );

    let ran = world.run(&["free-up", "/Work", "--yes", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!((ran.code, &shown["result"]), (0, &"done".into()));
    assert_eq!(shown["freed_bytes"], 2 << 20);
    assert_eq!(shown["files"][1]["reason"], "not_uploaded");

    world.fake.state().files.will_free = FreedUp::new(FreedUpResult::Unreachable);
    let ran = world.run(&["free-up", "--all", "--yes"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("can't reach it now"), "{}", ran.err);
}

/// Without a yes nothing is freed, and nothing waits that would be freed by itself.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_freed_without_a_yes() {
    let world = with_something_to_free().await;
    let ran = world.run(&["free-up", "/Work", "--json"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("add --yes"), "{}", ran.err);
    assert_eq!(changes(&world), Vec::<String>::new());
    let ran = world.run(&["free-up", "/Work"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    let id = format!("{:032x}", 1);
    let asked = [
        format!("FreeUpSpace({id}, Drive, /Work, 60, Answer)"),
        format!("PendingChange({}, Cancel)", FakeFiles::CHANGE),
    ];
    assert_eq!(changes(&world), asked);
    assert!(!world.fake.state().files.waiting);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_question_says_how_much_is_freed() {
    let world = with_something_to_free().await;
    let question = "Free up 2 MB in the OneDrive of ada@example.com? They stay on OneDrive and download when \
                    opened. [y/N]";
    let ran = at_a_terminal(&world, &["free-up", "--all"], "n\n").await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains(question), "{}", ran.err);
    let commit = format!("PendingChange({}, Commit)", FakeFiles::CHANGE);
    assert!(!changes(&world).contains(&commit));
    let ran = at_a_terminal(&world, &["free-up", "--all"], "y\n").await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(ran.out.contains(":\nFreed up 2 MB\n"), "{}", ran.out);
    assert_eq!(changes(&world).last(), Some(&commit));
}

/// What was agreed to is what is freed: when it is clearly more by then, the user is asked again.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn more_than_was_agreed_to_is_asked_about_again() {
    let world = with_something_to_free().await;
    let id = format!("{:032x}", 1);
    let ask = format!("FreeUpSpace({id}, Drive, , 60, Answer)");
    let step = |step: &str| format!("PendingChange({}, {step})", FakeFiles::CHANGE);
    for (typed, code, end) in [("y\ny\n", 0, "Commit"), ("y\nn\n", 1, "Cancel")] {
        {
            let mut state = world.fake.state();
            state.calls.clear();
            state.callers.clear();
            state.files.will_free.freed_bytes = 2 << 20;
            state.files.then_free = Some(FreedUp {
                freed_bytes: 64 << 20,
                ..FreedUp::new(FreedUpResult::Done)
            });
        }
        let ran = at_a_terminal(&world, &["free-up", "--all"], typed).await;
        assert_eq!(ran.code, code, "{}", ran.err);
        let asked = ["Free up 2 MB in", "more by now", "Free up 64 MB in"];
        assert!(says_in_order(&ran.err, &asked), "{}", ran.err);
        let mut calls = vec![ask.clone(), step("Cancel"), ask.clone(), step("Cancel")];
        if end == "Commit" {
            calls.extend([ask.clone(), step(end)]);
            assert!(ran.out.ends_with(":\nFreed up 64 MB\n"), "{}", ran.out);
        }
        assert_eq!(changes(&world), calls);
        assert!(!world.fake.state().files.waiting);
    }
}

/// A freeing that doesn't say that it waits may be under way: asking about it would be a pretence.
#[tokio::test(flavor = "multi_thread")]
async fn nobody_is_asked_about_a_freeing_that_may_not_wait() {
    let world = with_something_to_free().await;
    let ask = format!("FreeUpSpace({:032x}, Drive, , 60, Answer)", 1);
    for change in [None, Some("x".to_owned())] {
        let result = if change.is_some() {
            FilesResult::Later
        } else {
            FilesResult::Waiting
        };
        {
            let mut state = world.fake.state();
            state.calls.clear();
            state.callers.clear();
            state.files.answer = Some(FilesAnswer {
                change: change.clone(),
                ..FilesAnswer::new(result)
            });
        }
        let ran = world.run(&["free-up", "--all"]).await;
        assert_eq!((ran.code, ran.out.as_str()), (1, ""));
        assert!(ran.err.contains("you weren't asked"), "{}", ran.err);
        assert!(!ran.err.contains("--yes"), "{}", ran.err);
        // An id that is none of the service's does not even reach the core.
        assert_eq!(changes(&world), [ask.as_str()]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_script_learns_what_is_not_known_and_what_was_refused() {
    let world = on_demand().await;
    let unknown = ChangeFilesAnswer::new(ChangeFilesResult::Unknown);
    world.fake.state().files.not_changed = Some(unknown);
    let ran = world
        .run(&["files", "--everything", "--yes", "--json"])
        .await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!((ran.code, &shown["result"]), (1, &"unknown".into()));

    let refused = RefusedPath {
        index: 0,
        reason: PathRefusal::NotFound,
        covered_by: None,
    };
    {
        let files = &mut world.fake.state().files;
        files.answer = Some(FilesAnswer {
            change: Some(FakeFiles::CHANGE.to_owned()),
            refused: vec![refused],
            refused_count: 700,
            ..FilesAnswer::new(FilesResult::Ok)
        });
        files.will_free = FreedUp {
            details: Some("the disk said no".to_owned()),
            ..FreedUp::new(FreedUpResult::Failed)
        };
    }
    let ran = world.run(&["free-up", "/a", "/b", "--yes", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!((ran.code, &shown["result"]), (1, &"failed".into()));
    assert_eq!(shown["details"], "the disk said no");
    assert_eq!(shown["refused_count"], 700);
    assert_eq!(shown["refused"][0]["path"], "/a");
}

#[tokio::test(flavor = "multi_thread")]
async fn files_that_could_not_be_opened_are_in_the_status() {
    let world = on_demand().await;
    world.fake.state().files.not_opened = FilesNotOpened {
        count: 2,
        name: Some("a\u{1b}.odt".to_owned()),
        reason: Some(NotOpenedReason::NoSpace),
        ..FilesNotOpened::default()
    };
    let ran = world.run(&["status"]).await;
    let line = "\n  2 files couldn't be opened; the last was a\\u{1b}.odt: there was no space for it on \
                this disk\n";
    assert!(ran.out.contains(line), "{}", ran.out);
    let ran = world.run(&["status", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    let told = &shown["accounts"][0]["files_not_opened"];
    assert_eq!(told["count"], 2);
    assert_eq!(told["reason"], "no_space");
}

/// Files that download when they are opened are not all downloaded when their folder is created again.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_created_again_says_how_its_files_come() {
    let missing = stopped(AccountState::FolderProblem, Some(FolderProblem::Missing));
    let world = World::new(missing).await;
    world.fake.state().files.here.files = FilesMode::WhenOpened;
    let ran = world.run(&["status"]).await;
    assert!(
        ran.out.contains("which download when you open them"),
        "{}",
        ran.out
    );
    let ran = world.run(&["locate", "--download-again", "--yes"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    let said = [
        "files download when you open them",
        "Files download when you open them.",
    ];
    assert!(says_in_order(&ran.out, &said), "{}", ran.out);
    assert!(!ran.out.contains("Downloading"), "{}", ran.out);
}

/// The menus of the file managers, which exist only on Linux.
#[cfg(target_os = "linux")]
mod from_file_manager {
    use std::{collections::HashMap, sync::Mutex};

    use asya_drive_ipc::types::PATHS_BYTES_MAX;
    use futures_util::StreamExt as _;
    use zbus::{
        MessageStream, OwnedVariant,
        message::{Message, Type},
    };

    use super::*;

    /// Runs `arguments` with `input`.
    async fn hand_over(system: &System, arguments: &[&str], input: Vec<u8>) -> Ran {
        let mut child = program(system, arguments, true)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut keyboard = child.stdin.take().unwrap();
        let typing = tokio::spawn(async move {
            // It need not read all of what is too much.
            let _ = keyboard.write_all(&input).await;
        });
        let output = tokio::time::timeout(Duration::from_secs(50), child.wait_with_output());
        let output = output.await.unwrap().unwrap();
        typing.await.unwrap();
        Ran {
            code: output.status.code().unwrap(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    fn input(paths: &[Vec<u8>]) -> Vec<u8> {
        let ended = |path: &Vec<u8>| [path.as_slice(), &[0]].concat();
        paths.iter().flat_map(ended).collect()
    }

    const NOTIFICATIONS: &str = "org.freedesktop.Notifications";
    const WINDOW: &str = "io.github.dogusp.AsyaDrive";

    /// What `Notify` is called with.
    type Notify = (
        String,
        u32,
        String,
        String,
        String,
        Vec<String>,
        HashMap<String, OwnedVariant>,
        i32,
    );

    /// Answers `call` to a desktop as its server of notifications and its open window do.
    fn answer(call: &Message) -> Message {
        let header = call.header();
        let answer = Message::method_return(&header);
        match header.member().unwrap().as_str() {
            "GetCapabilities" => answer.build(&vec!["actions", "body"]),
            "Notify" => answer.build(&7_u32),
            _ => answer.build(&()),
        }
        .unwrap()
    }

    /// Runs `arguments` on a desktop where the button of every notification is pressed: how it ended, and the
    /// title and text of what was shown.
    async fn on_a_desktop(
        system: &System,
        arguments: &[&str],
        input: Vec<u8>,
    ) -> (Ran, Vec<[String; 2]>) {
        let desktop = system.connect().await;
        let calls: Arc<Mutex<Vec<Message>>> = Arc::default();
        let (kept, mut messages) = (Arc::clone(&calls), MessageStream::from(&desktop));
        let sender = desktop.clone();
        let answering = tokio::spawn(async move {
            while let Some(Ok(message)) = messages.next().await {
                if message.message_type() == Type::MethodCall {
                    kept.lock().unwrap().push(message.clone());
                    sender.send(&answer(&message)).await.unwrap();
                }
            }
        });
        desktop.request_name(NOTIFICATIONS).await.unwrap();
        desktop.request_name(WINDOW).await.unwrap();
        let called = |member: &str| -> Vec<Message> {
            let calls = calls.lock().unwrap();
            let named = |call: &&Message| call.header().member().unwrap() == member;
            calls.iter().filter(named).cloned().collect()
        };
        let ending = hand_over(system, arguments, input);
        tokio::pin!(ending);
        let ran = loop {
            tokio::select! {
                ran = &mut ending => break ran,
                () = tokio::time::sleep(Duration::from_millis(50)) => {}
            }
            // Again and again: the first may come before the program knows its notification.
            if !called("Notify").is_empty() {
                let path = "/org/freedesktop/Notifications";
                let pressed = (7_u32, "button");
                desktop
                    .emit_signal(None::<&str>, path, NOTIFICATIONS, "ActionInvoked", &pressed)
                    .await
                    .unwrap();
            }
        };
        let shown: Vec<[String; 2]> = called("Notify")
            .iter()
            .map(|call| {
                let told: Notify = call.body().deserialize().unwrap();
                assert_eq!(told.5[2..], ["button", "Open Asya Drive"]);
                [told.3, told.4]
            })
            .collect();
        // The button does what it says.
        assert_eq!(called("Activate").len(), shown.len());
        for name in [NOTIFICATIONS, WINDOW] {
            assert!(desktop.release_name(name).await.unwrap());
        }
        answering.abort();
        (ran, shown)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn each_choice_reaches_the_service_with_the_files_as_they_are() {
        // Of two accounts: the service finds out whose each is.
        let world = World::new(two()).await;
        let paths = [
            b"/home/ada/OneDrive/two\nlines".to_vec(),
            b"/home/ada/Work/--stop".to_vec(),
            b"/home/ada/Work/caf\xe9 $(x)".to_vec(),
        ];
        let named = "Local, /home/ada/OneDrive/two\\nlines /home/ada/Work/--stop /home/ada/Work/caf\\xe9 \
                     $(x)";
        for (arguments, call) in [
            (
                &["download", "--from-file-manager"][..],
                format!("DownloadNow(, {named}, Notification)"),
            ),
            (
                &["always-keep", "--from-file-manager"],
                format!("SetAlwaysKept(, {named}, true, 0, Notification)"),
            ),
            (
                &["always-keep", "--from-file-manager", "--stop"],
                format!("SetAlwaysKept(, {named}, false, 0, Notification)"),
            ),
            (
                &["free-up", "--from-file-manager"],
                format!("FreeUpSpace(, {named}, 0, Notification)"),
            ),
        ] {
            let (ran, shown) = on_a_desktop(&world.system, arguments, input(&paths)).await;
            assert_eq!((ran.code, ran.out + &ran.err), (0, String::new()));
            // The service tells the rest.
            assert!(shown.is_empty(), "{shown:?}");
            assert_eq!(world.fake.state().files.named, paths);
            assert_eq!(changes(&world), [call]);
            let mut state = world.fake.state();
            state.calls.clear();
            state.callers.clear();
        }
    }

    /// Far more than a command line holds.
    #[tokio::test(flavor = "multi_thread")]
    async fn three_megabytes_of_paths_arrive() {
        let world = World::new(one()).await;
        let folder = "a".repeat(250);
        let paths: Vec<Vec<u8>> = (0..12_000)
            .map(|n| format!("/home/ada/{folder}/{n}").into_bytes())
            .collect();
        let input = input(&paths);
        assert!(input.len() > 3_000_000);
        let ran = hand_over(&world.system, &["download", "--from-file-manager"], input).await;
        assert_eq!((ran.code, ran.out + &ran.err), (0, String::new()));
        let is_same = world.fake.state().files.named == paths;
        assert!(is_same, "3 MB of names came otherwise");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn what_cannot_be_handed_over_is_told_in_a_notification() {
        let free_up = &["free-up", "--from-file-manager"];
        let good = || {
            b"/home/ada/OneDrive/a"
                .iter()
                .copied()
                .chain([0])
                .collect::<Vec<u8>>()
        };
        // No service, and none that could be started.
        let system = System::new();
        let (ran, shown) = on_a_desktop(&system, free_up, good()).await;
        assert_eq!((ran.code, ran.out + &ran.err), (3, String::new()));
        let [[title, body]] = shown.as_slice() else {
            panic!("{shown:?}");
        };
        assert_eq!(title, "Asya Drive couldn't do that");
        assert!(body.contains("isn't running"), "{body}");

        // One that is older, and input that is none.
        let world = World::new(one()).await;
        world.fake.state().files.unsupported = true;
        let too_much = vec![b'a'; PATHS_BYTES_MAX + 1_000_000];
        for (input, said) in [
            (good(), "another version"),
            (Vec::new(), "didn't say which files"),
            (b"relative\0".to_vec(), "didn't say which files"),
            (b"/cut".to_vec(), "didn't say which files"),
            (too_much, "too long together"),
        ] {
            let (ran, shown) = on_a_desktop(&world.system, free_up, input).await;
            // Not 2: that means that the program is too old for the call.
            assert_eq!((ran.code, ran.out + &ran.err), (1, String::new()));
            let [[_, body]] = shown.as_slice() else {
                panic!("{shown:?}");
            };
            assert!(body.contains(said), "{body}");
        }
    }

    /// The service reads the request and says nothing: a click leaves no program behind, and the user learns that it
    /// may still be done.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_service_that_never_answers_is_not_waited_for_without_end() {
        let world = World::new(one()).await;
        world.fake.state().hold = Some(Arc::default());
        let good = b"/home/ada/OneDrive/a\0".to_vec();
        let free_up = &["free-up", "--from-file-manager"];
        let (ran, shown) = on_a_desktop(&world.system, free_up, good).await;
        assert_eq!((ran.code, ran.out + &ran.err), (1, String::new()));
        let [[title, body]] = shown.as_slice() else {
            panic!("{shown:?}");
        };
        assert_eq!(title, "Asya Drive may not have done that");
        assert!(
            body.ends_with("didn't answer. It may still do it."),
            "{body}"
        );
        assert_eq!(world.fake.state().files.named.len(), 1);
    }

    /// The service tells only what it could not do of a request it took.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_that_was_not_taken_is_told() {
        let world = World::new(one()).await;
        for (result, said) in [
            (FilesResult::Taken, None),
            (FilesResult::Ok, None),
            (FilesResult::Later, None),
            (FilesResult::Refused, Some("None of these files")),
            (FilesResult::NoSpace, Some("2 KB to download, 1 KB free")),
            (FilesResult::EverythingHere, Some("keeps everything")),
            (FilesResult::Waiting, Some("It may still do it")),
            (FilesResult::Unknown, Some("It may still do it")),
        ] {
            world.fake.state().files.answer = Some(FilesAnswer {
                bytes: Some(2048),
                free_bytes: Some(1024),
                ..FilesAnswer::new(result)
            });
            let good = b"/home/ada/OneDrive/a\0".to_vec();
            let download = &["download", "--from-file-manager"];
            let (ran, shown) = on_a_desktop(&world.system, download, good).await;
            assert_eq!(ran.code, i32::from(said.is_some()), "{result:?}");
            assert_eq!(ran.out + &ran.err, "", "{result:?}");
            assert_eq!(shown.len(), usize::from(said.is_some()), "{result:?}");
            if let (Some(said), [[_, body]]) = (said, shown.as_slice()) {
                assert!(body.contains(said), "{body}");
            }
        }
    }

    /// Where nothing shows notifications, standard error is what is left, and the status says that nobody was told.
    #[tokio::test(flavor = "multi_thread")]
    async fn without_a_desktop_the_reason_is_printed() {
        let good = b"/home/ada/OneDrive/a\0".to_vec();
        let ran = hand_over(&System::new(), &["free-up", "--from-file-manager"], good).await;
        assert_eq!((ran.code, ran.out.as_str()), (6, ""));
        assert!(ran.err.contains("not running"), "{}", ran.err);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_name_that_is_no_text_is_taken_only_from_the_input() {
        use std::os::unix::ffi::OsStrExt as _;

        let world = World::new(one()).await;
        let mut command = program(&world.system, &["download"], true);
        command.arg(std::ffi::OsStr::from_bytes(b"/caf\xe9"));
        let output = command.stdin(Stdio::null()).output().await.unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("not valid UTF-8"));
    }
}

const MARKETING: &str = "https://contoso.sharepoint.com/sites/marketing/Shared%20Documents";

/// A work account in step, beside a personal one.
fn with_work() -> Vec<FakeAccount> {
    let mut accounts = synced();
    let mut work = account(2, "Contoso", "ada@contoso.example");
    work.summary.kind = AccountKind::Work;
    work.summary.state = AccountState::UpToDate;
    work.summary.setup_finished = true;
    work.status = AccountStatus::new(AccountState::UpToDate, "ada@contoso.example".to_owned());
    work.details.path = Some("/home/ada/OneDrive - Contoso".to_owned());
    accounts.push(work);
    accounts
}

/// "Plans - Documents" of the work account, synced in a folder, and what [`MARKETING`] leads to.
async fn with_library() -> World {
    let world = World::new(with_work()).await;
    {
        let mut state = world.fake.state();
        let library = FakeLibrary::new(
            &format!("{:032x}", 9),
            &state.accounts[1],
            "Plans",
            "Documents",
        )
        .in_folder(
            "/home/ada/Contoso/Plans - Documents",
            AccountState::UpToDate,
        );
        state.libraries.list.push(library);
        let answer = AddressAnswer {
            library: Some(marketing()),
            site_name: Some("Marketing".to_owned()),
            ..AddressAnswer::new(AddressLeadsTo::Library)
        };
        state
            .libraries
            .addresses
            .insert(MARKETING.to_owned(), answer);
    }
    world
}

fn marketing() -> FoundLibrary {
    FoundLibrary {
        drive: "b!marketing".to_owned(),
        name: "Documents".to_owned(),
        address: Some(MARKETING.to_owned()),
        added: None,
        also_with: None,
    }
}

/// The calls that add or end a library, or set one up.
fn of_libraries(world: &World) -> Vec<String> {
    let calls = world.fake.state().calls.clone();
    let names = ["AddLibrary", "CancelLibrary", "StopLibrary", "FinishSetup"];
    let is_one = |call: &String| names.iter().any(|name| call.starts_with(name));
    calls.into_iter().filter(is_one).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_stands_below_its_account_and_wherever_an_account_does() {
    let world = with_library().await;
    let name = "Plans - Documents";
    let ran = world.run(&["status"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let order = [
        "Personal\n",
        "Contoso\n  ada@contoso.example, up to date\n",
        "\n  Plans - Documents\n    ada@contoso.example, up to date\n",
        "    folder ",
    ];
    assert!(says_in_order(&ran.out, &order), "{}", ran.out);
    // Alone it is not indented, and an account comes with its libraries.
    let ran = world.run(&["status", name]).await;
    assert!(
        ran.out.starts_with("Plans - Documents\n  ada@"),
        "{}",
        ran.out
    );
    assert!(!ran.out.contains("Contoso\n"), "{}", ran.out);
    let ran = world.run(&["status", "Contoso", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["accounts"].as_array().unwrap().len(), 1);
    let library = &shown["libraries"][0];
    assert_eq!(library["name"], name);
    assert_eq!(library["account"], format!("{:032x}", 2));
    assert_eq!(library["site"], "Plans");
    assert_eq!(library["read_only"], false);
    assert_eq!(library["state"], "up_to_date");

    let ran = world.run(&["pause", name]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    assert_eq!(changes(&world), [format!("Pause({:032x})", 9)]);
    assert_eq!(world.run(&["folders", name]).await.code, 0);
    // The list of accounts is one of accounts, and only they sign in.
    let ran = world.run(&["accounts"]).await;
    assert!(!ran.out.contains("Plans"), "{}", ran.out);
    let ran = world.run(&["sign-in", name]).await;
    assert_eq!((ran.code, ran.out.as_str()), (4, ""), "{}", ran.err);
    let ran = world.run(&["libraries", "--json"]).await;
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["libraries"][0]["name"], name);
    assert!(shown["libraries"][0]["folder"].is_string());
}

/// What `status` says of the library of [`with_library`] after `change`.
async fn status_with(world: &World, change: impl FnOnce(&mut FakeLibrary)) -> String {
    change(&mut world.fake.state().libraries.list[0]);
    let ran = world.run(&["status", "Plans - Documents"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    ran.out
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_says_what_holds_it() {
    let world = with_library().await;
    let said = status_with(&world, |library| {
        library.shown.status.state = AccountState::SignedOut;
        library.shown.status.waits_for_account = Some(true);
        library.shown.status.sign_in_ends = Some(1);
    })
    .await;
    assert!(said.contains("waiting for its account"), "{said}");
    assert!(!said.contains("asya-drive-cli"), "{said}");
    let said = status_with(&world, |library| {
        library.shown.status.state = AccountState::Paused;
        library.shown.status.waits_for_account = None;
        library.shown.status.paused_with_account = Some(true);
    })
    .await;
    assert!(said.contains("when the account is resumed"), "{said}");
    let said = status_with(&world, |library| {
        library.shown.status.state = AccountState::Waiting;
        library.shown.status.paused_with_account = None;
        library.shown.status.problem = Some(TreeProblem::DriveNotFound);
        library.shown.status.out_of_reach = Some(OutOfReach::NoAccess);
        library.details.writing = Writing::CheckOut;
    })
    .await;
    for part in [
        "you can't open this library any more",
        "Your files here stay as they are",
        "Files are only read here",
        "checked out before it is changed",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert!(!said.contains("isn't there"), "{said}");
}

/// A service of version 1.0.0 has no libraries: everything about accounts goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_service_without_libraries_is_no_failure() {
    let world = World::new(synced()).await;
    world.fake.state().libraries.unsupported = true;
    for arguments in [&["status"][..], &["folders"], &["pause", "Personal"]] {
        let ran = world.run(arguments).await;
        assert_eq!((ran.code, ran.err.as_str()), (0, ""), "{arguments:?}");
    }
    let ran = world.run(&["libraries"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("another version"), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_is_added_by_its_address_and_set_up() {
    let world = with_library().await;
    // The only account that can have libraries needs no name; without a word of agreement nothing is added.
    let ran = world.run(&["add-library", MARKETING]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    assert!(ran.err.contains("add --yes"), "{}", ran.err);
    assert_eq!(of_libraries(&world), Vec::<String>::new());

    let ran = world
        .run(&["add-library", "Contoso", MARKETING, "/srv/m", "--yes"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let order = [
        "Marketing - Documents",
        "deleted for everyone who uses this site.",
        "Signed in as ada@contoso.example",
        "/srv/m",
        "Set up.",
    ];
    assert!(says_in_order(&ran.out, &order), "{}", ran.out);
    let calls = of_libraries(&world);
    let new = FakeLibraries::NEW;
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0], format!("AddLibrary({:032x}, b!marketing, )", 2));
    assert!(calls[1].starts_with("FinishSetup") && calls[1].contains(new));
}

/// With the address of a folder nobody gets the whole library.
#[tokio::test(flavor = "multi_thread")]
async fn the_address_of_a_folder_keeps_that_folder_alone() {
    let world = with_library().await;
    let folder = AddressFolder {
        id: "DOC".to_owned(),
        name: Some("Documents".to_owned()),
        path: None,
    };
    {
        let mut state = world.fake.state();
        let answer = state.libraries.addresses.get_mut(MARKETING).unwrap();
        answer.folder = Some(folder);
    }
    let ran = world.run(&["add-library", MARKETING, "--yes"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(ran.err.contains("Only /Documents is kept"), "{}", ran.err);
    let calls = of_libraries(&world);
    assert!(calls[0].ends_with("b!marketing, DOC)"), "{calls:?}");
    assert!(calls[1].contains(", PIC BAD"), "{calls:?}");
}

/// A setup that comes to nothing leaves no half library behind; one that was here before stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_library_that_is_not_set_up_goes_again() {
    let world = with_library().await;
    world.fake.state().syncing.setup = SetupAnswer {
        result: SetupResult::Failed,
        check: None,
        details: Some("disk error".to_owned()),
    };
    let ran = world.run(&["add-library", MARKETING, "--yes"]).await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("disk error"), "{}", ran.err);
    let new = FakeLibraries::NEW;
    let stopped = format!("CancelLibrary({new})");
    assert_eq!(of_libraries(&world).last(), Some(&stopped));
    assert_eq!(world.fake.state().libraries.list.len(), 1);

    {
        let mut state = world.fake.state();
        state.calls.clear();
        state.callers.clear();
        let library = FakeLibrary::new(new, &state.accounts[1], "Marketing", "Documents");
        state.libraries.list.push(library);
        let answer = state.libraries.addresses.get_mut(MARKETING).unwrap();
        answer.library.as_mut().unwrap().added = Some(LibraryHere {
            library: new.to_owned(),
            path: None,
        });
    }
    let ran = world.run(&["add-library", MARKETING, "--yes"]).await;
    assert_eq!(ran.code, 1);
    let calls = of_libraries(&world);
    assert!(
        calls.len() == 1 && calls[0].starts_with("FinishSetup"),
        "{calls:?}"
    );
}

/// Somebody finishes the setup in the window while the command line gives it up: the library stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_library_that_the_window_set_up_stays() {
    let world = with_library().await;
    let new = FakeLibraries::NEW;
    {
        let mut state = world.fake.state();
        let library = FakeLibrary::new(new, &state.accounts[1], "Marketing", "Documents")
            .in_folder("/home/ada/Marketing", AccountState::UpToDate);
        state.libraries.list.push(library);
        // To the command line it was added just now.
        state.libraries.not_added = Some(AddLibraryAnswer {
            result: Some(AddResult::Added),
            library: Some(new.to_owned()),
            trouble: None,
        });
    }
    let ran = world.run(&["add-library", MARKETING, "--yes"]).await;
    assert_eq!(ran.code, 1, "{}", ran.out);
    let given_up = format!("CancelLibrary({new})");
    assert_eq!(of_libraries(&world).last(), Some(&given_up));
    assert_eq!(world.fake.state().libraries.list.len(), 2);
}

/// The commands `text` prints, as they are typed. One with a name from outside would hold a part of it.
fn printed(text: &str) -> Vec<String> {
    let commands = text.split("`asya-drive-cli ").skip(1);
    commands
        .map(|after| after.split('`').next().unwrap().to_owned())
        .collect()
}

/// What `command` prints, all of it about the account or library `id`.
async fn printed_about(world: &World, id: &str, command: &[&str]) -> Vec<String> {
    let ran = world.run(command).await;
    let said = format!("{}{}", ran.out, ran.err);
    assert!(!said.contains("<run"), "{said}");
    let commands = printed(&said);
    assert!(!commands.is_empty(), "{command:?}: {said}");
    for one in &commands {
        assert_eq!(one.split(' ').nth(1), Some(id), "{one}: {said}");
    }
    commands
}

/// A library and its account both wait for the user. What is printed for the one, typed as it is, is about that one:
/// also the answer that deletes.
#[tokio::test(flavor = "multi_thread")]
async fn a_printed_command_is_about_what_it_was_printed_for() {
    let world = with_library().await;
    // Names that a shell would carry out in a command that was copied.
    let name = "$(touch x)`id`";
    let library = format!("{:032x}", 9);
    let account = format!("{:032x}", 2);
    {
        let mut state = world.fake.state();
        state.accounts[1].summary.name = name.to_owned();
        let status = &mut state.accounts[1].status;
        status.state = AccountState::SafetyStop;
        status.conflicts = Some(2);
        let known = &mut state.libraries.list[0];
        known.summary.site = Some(name.to_owned());
        known.shown.status.state = AccountState::SafetyStop;
        known.shown.status.conflicts = Some(2);
        state.files.here.files = FilesMode::WhenOpened;
        state.files.will_free = FreedUp {
            freed_bytes: 2 << 20,
            ..FreedUp::new(FreedUpResult::Done)
        };
    }
    let of_library = format!("The library \"{name} - Documents\":\n");
    let headings = [
        of_library.as_str(),
        "The OneDrive of ada@contoso.example:\n",
    ];
    for (id, heading) in [&library, &account].into_iter().zip(headings) {
        {
            let mut state = world.fake.state();
            state.calls.clear();
            state.callers.clear();
            state.tree.excluded.clear();
            state.tree.preview.id = "a1b2".to_owned();
            state.syncing.stops = vec![safety_stop(FIRST, StopSide::Local, 3)];
            state.syncing.conflicts = vec![conflict(7, "Plan"), conflict(3, "List")];
        }
        // With an account come its libraries, each with its own commands.
        let said = printed(&world.run(&["status", id]).await.out);
        for verb in ["review", "conflicts"] {
            assert!(said.contains(&format!("{verb} {id}")), "{said:?}");
        }
        let choose = [
            "choose",
            id,
            "--exclude=/Documents",
            "--yes",
            "--preview=a1b2",
        ];
        printed_about(&world, id, &choose).await;

        let ran = world.run(&["review", id]).await;
        assert!(ran.out.starts_with(heading), "{}", ran.out);
        let said = printed_about(&world, id, &["review", id]).await;
        let delete = said.iter().find(|one| one.ends_with("--delete")).unwrap();
        let mut typed: Vec<&str> = delete.split(' ').collect();
        let asked = world.run(&typed).await;
        assert!(asked.err.starts_with(heading), "{}", asked.err);
        typed.extend(["--yes", "--stop", FIRST]);
        assert_eq!(world.run(&typed).await.code, 0);

        let ran = world.run(&["conflicts", id]).await;
        assert!(ran.out.starts_with(heading), "{}", ran.out);
        let said = printed_about(&world, id, &["conflicts", id]).await;
        let both = said.iter().find(|one| one.contains("--up-to")).unwrap();
        let typed: Vec<&str> = both.split(' ').collect();
        assert_eq!(world.run(&typed).await.code, 0);

        let how = ["files", id, "--when-opened", "--yes"];
        let said = printed_about(&world, id, &how).await;
        let mut typed: Vec<&str> = said[0].split(' ').collect();
        typed.push("--yes");
        let ran = world.run(&typed).await;
        assert!(ran.out.starts_with(heading), "{}{}", ran.out, ran.err);

        let calls = changes(&world);
        for call in [
            format!("ResolveSafetyStop({id}, {FIRST}, ApplyDeletions)"),
            format!("ReviewConflicts({id}, 7 3, 0)"),
            format!("FreeUpSpace({id}, Drive, , 0, Answer)"),
        ] {
            assert!(calls.contains(&call), "{call}: {calls:?}");
        }
        let other = if *id == library { &account } else { &library };
        assert!(!calls.iter().any(|call| call.contains(other)), "{calls:?}");
    }
}

/// Which of two libraries of one name is meant is asked, with what tells them apart.
#[tokio::test(flavor = "multi_thread")]
async fn of_two_libraries_with_one_name_none_is_guessed() {
    let world = with_library().await;
    let second = format!("{:032x}", 10);
    {
        let mut state = world.fake.state();
        let library = FakeLibrary::new(&second, &state.accounts[0], "Plans", "Documents")
            .in_folder("/home/ada/Plans", AccountState::UpToDate);
        state.libraries.list.push(library);
    }
    let ran = world.run(&["pause", "Plans - Documents"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (2, ""));
    for part in ["ada@contoso.example", "ada@example.com", second.as_str()] {
        assert!(ran.err.contains(part), "{part}: {}", ran.err);
    }
    assert_eq!(changes(&world), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_address_that_leads_to_no_library_says_why() {
    let world = with_library().await;
    let other = "https://contoso.sharepoint.com/sites/x";
    for (leads_to, said) in [
        (AddressLeadsTo::NotSharepoint, "sharepoint.com in them"),
        (AddressLeadsTo::SomethingElse, "somebody else's OneDrive"),
        (AddressLeadsTo::NoAccess, "ada@contoso.example can't open"),
        (AddressLeadsTo::Nothing, "found nothing there"),
        (AddressLeadsTo::SiteNeedsPermission, "--allow sites"),
    ] {
        let answer = AddressAnswer::new(leads_to);
        let known = |state: &mut FakeState| {
            state.libraries.addresses.insert(other.to_owned(), answer);
        };
        known(&mut world.fake.state());
        let ran = world.run(&["add-library", other, "--yes"]).await;
        assert_eq!((ran.code, ran.out.as_str()), (1, ""));
        assert!(ran.err.contains(said), "{said}: {}", ran.err);
    }
    // A site with several libraries doesn't say which.
    {
        let mut state = world.fake.state();
        let site = FoundSite {
            id: "s1".to_owned(),
            name: "X".to_owned(),
            address: None,
        };
        let answer = AddressAnswer {
            site: Some(site),
            ..AddressAnswer::new(AddressLeadsTo::Site)
        };
        state.libraries.addresses.insert(other.to_owned(), answer);
        let page = SiteLibraryPage {
            libraries: vec![marketing(), marketing()],
            ..SiteLibraryPage::default()
        };
        state.libraries.of_site.insert("s1".to_owned(), page);
    }
    let ran = world.run(&["add-library", other, "--yes"]).await;
    assert_eq!((ran.code, ran.out.as_str()), (2, ""));
    assert!(ran.err.contains(MARKETING), "{}", ran.err);
    assert_eq!(of_libraries(&world), Vec::<String>::new());
    // A personal account has none.
    let ran = world
        .run(&["add-library", "Personal", other, "--yes"])
        .await;
    assert_eq!(ran.code, 1);
    assert!(ran.err.contains("work or school"), "{}", ran.err);
}

#[tokio::test(flavor = "multi_thread")]
async fn sites_are_found_page_by_page_and_their_libraries_listed() {
    let world = with_library().await;
    let site = |n: u8| FoundSite {
        id: format!("contoso.sharepoint.com,{n},{n}"),
        name: format!("Team\u{1b} {n}"),
        address: None,
    };
    {
        let mut state = world.fake.state();
        let first = SitePage {
            sites: vec![site(1)],
            next: Some(FIRST.to_owned()),
            trouble: None,
        };
        let second = SitePage {
            sites: vec![site(2)],
            ..SitePage::default()
        };
        state.libraries.sites.insert("team".to_owned(), first);
        let next = format!("team|{FIRST}");
        state.libraries.sites.insert(next, second);
        let page = SiteLibraryPage {
            libraries: vec![marketing()],
            ..SiteLibraryPage::default()
        };
        state.libraries.of_site.insert(site(2).id, page);
    }
    let ran = world.run(&["sites", "team"]).await;
    assert_eq!(ran.code, 0, "{}", ran.err);
    assert!(
        says_in_order(&ran.out, &["Team\\u{1b} 1\n", "Team\\u{1b} 2\n"]),
        "{}",
        ran.out
    );
    let ran = world
        .run(&["libraries", "Contoso", &site(2).id, "--json"])
        .await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["libraries"][0]["drive"], "b!marketing");

    // What is in the way is told to a script too.
    {
        let trouble = SitesTrouble {
            permission: Some(PermissionAccess {
                access: Access::ConsentMissing,
                own_client: false,
                consent_address: None,
                details: None,
            }),
            ..SitesTrouble::new(SitesReason::Permission)
        };
        let page = SitePage {
            trouble: Some(trouble),
            ..SitePage::default()
        };
        world
            .fake
            .state()
            .libraries
            .sites
            .insert(String::new(), page);
    }
    let ran = world.run(&["sites", "--json"]).await;
    assert_eq!(ran.code, 1);
    let command = format!("sign-in {:032x} --allow sites", 2);
    assert!(ran.err.contains(&command), "{}", ran.err);
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["trouble"]["access"], "consent_missing");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_permission_is_asked_for_in_a_sign_in() {
    let world = with_library().await;
    let id = format!("{:032x}", 2);
    let begun = format!("BeginPermission({id}, Sites)");
    let arguments = ["sign-in", "Contoso", "--allow", "sites"];
    for (access, code) in [(Access::Granted, 0), (Access::AdminApproval, 1)] {
        {
            let mut state = world.fake.state();
            state.calls.clear();
            state.callers.clear();
            state.libraries.access.access = Some(PermissionAccess {
                access,
                own_client: false,
                consent_address: Some(
                    "https://login.microsoftonline.com/x/v2.0/adminconsent".to_owned(),
                ),
                details: None,
            });
        }
        let running = SigningIn::begin(&world, &arguments, "", &begun).await;
        let account = id.clone();
        running.step(SignInStep::Succeeded { account }).await;
        let ran = running.ends().await;
        assert_eq!(ran.code, code, "{}", ran.err);
        assert_eq!(ran.out.contains("is signed in as"), code == 0);
        assert_eq!(ran.err.contains("/adminconsent"), code == 1);
    }

    // A script learns that the sign-in worked and the permission is missing all the same.
    world.fake.state().calls.clear();
    world.fake.state().callers.clear();
    let arguments = [&arguments[..], &["--json"]].concat();
    let running = SigningIn::begin(&world, &arguments, "", &begun).await;
    running
        .step(SignInStep::Succeeded {
            account: id.clone(),
        })
        .await;
    let ran = running.ends().await;
    assert_eq!(ran.code, 1, "{}", ran.err);
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["result"], "not_allowed");
    assert_eq!(shown["account"]["id"], id.as_str());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_ends_only_after_a_word() {
    let world = with_library().await;
    let name = "Plans - Documents";
    {
        let mut state = world.fake.state();
        state.files.here.files = FilesMode::WhenOpened;
        state.files.here.online_files = Some(7);
        state.syncing.progress.uploading = 2;
    }
    let ran = world.run(&["stop-library", name]).await;
    assert_eq!((ran.code, ran.out.as_str()), (1, ""));
    for part in [
        "nothing changes on the site",
        "7 files",
        "2 changes haven't been uploaded",
        "add --yes",
    ] {
        assert!(ran.err.contains(part), "{part}: {}", ran.err);
    }
    assert_eq!(of_libraries(&world), Vec::<String>::new());
    for none in ["Contoso", "nobody"] {
        let ran = world.run(&["stop-library", none, "--yes"]).await;
        assert_eq!(ran.code, 4, "{}", ran.err);
    }
    let ran = world.run(&["stop-library", name, "--yes", "--json"]).await;
    assert_eq!((ran.code, ran.err.as_str()), (0, ""));
    let shown: Value = serde_json::from_str(&ran.out).unwrap();
    assert_eq!(shown["result"], "ok");
    assert_eq!(of_libraries(&world), [format!("StopLibrary({:032x})", 9)]);
}
