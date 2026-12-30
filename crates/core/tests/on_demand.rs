//! An account whose files come down when they are opened, from its setup on (ARCHITECTURE §7): the whole core with a
//! real mount, a real state database and engine, and the small Google Drive of `crates/gdrive/tests`, which counts the
//! downloads. Programs of the system read and write in the folder, as a user's do.

#![cfg(all(target_os = "linux", debug_assertions))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr,
    unreachable_pub,
    missing_docs,
    reason = "integration tests: a panic is how a test fails, and test files are small"
)]

// The fake drive looks for its helpers at `crate::common`.
#[path = "../../gdrive/tests/common/mod.rs"]
mod common;
#[path = "../../gdrive/tests/fake_drive/mod.rs"]
mod fake_drive;
#[path = "common/mod.rs"]
mod world;

use std::{
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use asya_drive_core::{Core, OnDemand};
use asya_drive_ipc::{
    BUS_NAME, Backend as _, NamedFiles, OwnerCheck,
    types::{
        AccountState, FilesMode, FilesResult, FreedUpResult, PathsAre, SetupResult, StayedFile,
        StayedReason, TellBy,
    },
};
use asya_drive_test_bus::wait_for_owner;
use asya_drive_vfs::{MOUNT_NAME, serve_mounts};
use common::ROOT;
use fake_drive::FakeDrive;
use tokio::{sync::oneshot, task::JoinHandle};
use world::{
    Daemon, KeyringState, World, caller,
    google::{FakeGoogle, add},
    started,
};

/// The window whose calls these are.
const WINDOW: u32 = 1;

/// A computer that can show folders, and the drive of whoever signs in.
struct Setting {
    world: World,
    google: FakeGoogle,
    drive: FakeDrive,
    /// The daemon's connection; it owns the daemon's name.
    session: zbus::Connection,
    stop: oneshot::Sender<()>,
    mounting: JoinHandle<zbus::Result<()>>,
}

impl Setting {
    /// `None` where there are to be no mounts.
    async fn new() -> Option<Self> {
        if std::env::var_os("ASYA_DRIVE_TEST_NO_FUSE").is_some_and(|value| !value.is_empty()) {
            eprintln!("SKIPPED: ASYA_DRIVE_TEST_NO_FUSE is set");
            return None;
        }
        let mut world = World::new(Some(KeyringState::Unlocked)).await;
        // A look now is how a test has the feed and the engine see what it changed.
        world.timing.check_now_gap = Duration::ZERO;
        let google = FakeGoogle::start(&world).await;
        let drive = FakeDrive::start().await;
        google.script(|script| script.drive = Some(drive.uri.clone()));
        let session = world.bus().connect().await.unwrap();
        session.request_name(BUS_NAME).await.unwrap();
        let program = world.bus().connect().await.unwrap();
        let (stop, stopped) = oneshot::channel();
        let mounting = tokio::spawn(async move {
            // The mounting program of a test is in no unit, and neither is its daemon.
            let check = OwnerCheck::unchecked_for_development();
            let stopped = async {
                // Also when the test is over.
                let _ = stopped.await;
            };
            serve_mounts(&program, check, Duration::from_secs(3600), stopped).await
        });
        wait_for_owner(&session, MOUNT_NAME, world::WAIT)
            .await
            .unwrap();
        Some(Self {
            world,
            google,
            drive,
            session,
            stop,
            mounting,
        })
    }

    fn folder(&self) -> PathBuf {
        self.world.home().join("Google Drive")
    }

    async fn core(&self) -> Daemon {
        let mut env = self.world.env().await;
        env.machine.on_demand = OnDemand::mounted(
            &self.session,
            &env.machine.system,
            OwnerCheck::unchecked_for_development(),
        );
        started(Core::with_google(
            env,
            std::sync::Arc::new(self.google.clone()),
        ))
        .await
    }

    /// A core with an account whose folder is shown.
    async fn shown(&self) -> (Daemon, String) {
        let mut daemon = self.core().await;
        let id = add(&mut daemon).await;
        let core = &daemon.core;
        let deadline = Instant::now() + world::WAIT;
        loop {
            let status = core.folder_tree_status(id.clone()).await.unwrap();
            if status.up_to_date && status.complete {
                break;
            }
            assert!(Instant::now() < deadline, "still {status:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let path = self.folder().to_str().unwrap().to_owned();
        let check = core.check_sync_root(caller(WINDOW), id.clone(), path).await;
        let check = check.unwrap();
        let answer = core
            .finish_setup_as(
                caller(WINDOW),
                id.clone(),
                check.check_token,
                Vec::new(),
                FilesMode::WhenOpened,
            )
            .await
            .unwrap();
        assert_eq!(answer.result, SetupResult::Ok, "{answer:?}");
        until(core, &id, || is_mounted(&self.folder())).await;
        (daemon, id)
    }

    /// How often a content was asked for.
    fn downloads(&self) -> usize {
        self.drive
            .count(|request| request.query.get("alt").is_some_and(|alt| alt == "media"))
    }

    async fn end(self, daemon: Daemon) {
        daemon.stop().await;
        assert!(!is_mounted(&self.folder()));
        self.stop.send(()).unwrap();
        self.mounting.await.unwrap().unwrap();
        // The place of a folder that isn't shown takes nothing; the test's folder has to go.
        run("chmod", &["-R", "u+rwX"], &self.world.home()).await;
    }
}

fn is_mounted(place: &Path) -> bool {
    asya_drive_vfs::is_mounted(place).unwrap()
}

/// Waits until the account is up to date and it is `right`.
async fn until(core: &Core, id: &str, right: impl Fn() -> bool) {
    let deadline = Instant::now() + world::WAIT;
    loop {
        let status = core.account_status(id.to_owned()).await.unwrap();
        if status.state == AccountState::UpToDate && tokio::task::block_in_place(&right) {
            return;
        }
        if Instant::now() >= deadline {
            let issues = core.sync_issues(id.to_owned()).await;
            panic!("still {status:?}, {issues:?}");
        }
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// What the program `name` of this system writes, given `options` and `path`.
async fn run(name: &str, options: &[&str], path: &Path) -> Vec<u8> {
    let mut command = Command::new(name);
    command.args(options).arg(path);
    // Beside the runtime: the mount answers from here.
    let output = tokio::task::spawn_blocking(move || command.output().unwrap());
    let output = output.await.unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{name} {}: {said}", path.display());
    output.stdout
}

/// The size of a file, and the space it takes on the disk, in bytes.
fn sizes(path: &Path) -> (u64, u64) {
    let found = std::fs::symlink_metadata(path).unwrap();
    (found.size(), found.blocks() * 512)
}

fn named(id: &str, path: &str) -> NamedFiles {
    NamedFiles {
        account: Some(id.to_owned()),
        are: PathsAre::Drive,
        paths: vec![format!("/{path}").into_bytes()],
    }
}

/// Frees the space of `path`, and says how it ended.
///
/// A file that a program has open stays, and that is said. The kernel tells of the end of a program that read it a moment
/// later than the program ends, so it is asked for again then; for no other reason.
async fn free(core: &Core, id: &str, path: &str) -> FreedUpResult {
    let deadline = Instant::now() + world::WAIT;
    loop {
        let files = named(id, path);
        let answer = core.free_up_space(caller(WINDOW), files, 0, TellBy::Answer);
        let answer = answer.await.unwrap();
        assert_eq!(answer.result, FilesResult::Ok, "{answer:?}");
        let change = answer.change.unwrap();
        let freed = loop {
            let freed = core.freed_up(caller(WINDOW), id.to_owned(), change.clone());
            let freed = freed.await.unwrap();
            if freed.result != FreedUpResult::UnderWay {
                break freed;
            }
            assert!(Instant::now() < deadline, "still {freed:?}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        if freed.stayed == 0 {
            return freed.result;
        }
        let is_open = |file: &StayedFile| file.reason == StayedReason::Open;
        assert!(freed.files.iter().all(is_open), "{freed:?}");
        assert!(Instant::now() < deadline, "still {freed:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

const BIG: usize = 3 << 20;

/// What an online-only [`BIG`] file says of itself: one block, as a file without any is taken for empty by `tar` and `cp`.
const ONLINE: (u64, u64) = (BIG as u64, 512);

#[tokio::test(flavor = "multi_thread")]
async fn files_come_down_when_a_program_opens_them_and_not_before() {
    let Some(setting) = Setting::new().await else {
        return;
    };
    let big: Vec<u8> = (0..=250).cycle().take(BIG).collect();
    {
        let mut state = setting.drive.state();
        state.folder("PLANS", "Plans", ROOT);
        state.file("BIG", "big.bin", "PLANS", &big);
        state.file("NOTE", "note.txt", ROOT, b"from there");
        state.native("DOC", "Plan", "document", "PLANS");
    }
    let (daemon, id) = setting.shown().await;
    let folder = setting.folder();
    let (plans, note) = (folder.join("Plans"), folder.join("note.txt"));
    let file = plans.join("big.bin");

    // Looking at it downloads nothing: names, sizes, kinds.
    let listed = String::from_utf8(run("ls", &["-lR"], &folder).await).unwrap();
    assert!(listed.contains("big.bin") && listed.contains(&BIG.to_string()));
    run("find", &["-L"], &folder).await;
    let looked = tokio::task::block_in_place(|| sizes(&file));
    assert_eq!(looked, ONLINE);
    assert_eq!(setting.downloads(), 0);

    // Opening it does, once.
    assert_eq!(run("cat", &[], &file).await, big);
    assert_eq!(setting.downloads(), 1);
    until(&daemon.core, &id, || sizes(&file).1 >= BIG as u64).await;
    assert_eq!(run("cat", &[], &file).await, big);
    assert_eq!(setting.downloads(), 1);

    // Its space is given back, and it comes again.
    assert_eq!(
        free(&daemon.core, &id, "Plans/big.bin").await,
        FreedUpResult::Done
    );
    until(&daemon.core, &id, || sizes(&file) == ONLINE).await;
    assert_eq!(run("cat", &[], &file).await, big);
    assert_eq!(setting.downloads(), 2);

    // What a program makes and changes in the folder goes up; what changes on the drive is seen here.
    let from = setting.world.home().join("from-here");
    std::fs::write(&from, b"from here").unwrap();
    run("cp", &[from.to_str().unwrap()], &plans.join("new.txt")).await;
    run("sed", &["-i", "s/there/both/"], &note).await;
    until(&daemon.core, &id, || {
        let state = setting.drive.state();
        let mut items = state.items.values();
        state.content("NOTE") == b"from both"
            && items.any(|item| item.name == "new.txt" && item.parents == ["PLANS"])
    })
    .await;
    let before = setting.downloads();
    setting.drive.state().write("BIG", b"smaller");
    until(&daemon.core, &id, || sizes(&file).0 == 7).await;
    assert_eq!(run("cat", &[], &file).await, b"smaller");
    assert!(setting.downloads() <= before + 1);

    // A start later the folder is as it was, and nothing came down or went away.
    let before = setting.downloads();
    daemon.stop().await;
    assert!(!is_mounted(&folder));
    let daemon = setting.core().await;
    until(&daemon.core, &id, || is_mounted(&folder)).await;
    assert_eq!(run("cat", &[], &note).await, b"from both");
    assert_eq!(setting.downloads(), before);
    assert!(
        setting
            .drive
            .state()
            .items
            .values()
            .all(|item| !item.trashed)
    );

    // A deleted file that was never here goes to the drive's trash.
    assert_eq!(
        free(&daemon.core, &id, "Plans/big.bin").await,
        FreedUpResult::Done
    );
    run("rm", &[], &file).await;
    until(&daemon.core, &id, || {
        setting.drive.state().items["BIG"].trashed
    })
    .await;
    assert_eq!(setting.downloads(), before);
    setting.end(daemon).await;
}

/// For a look by hand: shows a folder of made-up files under `ASYA_DRIVE_BY_HAND`, says each download, and ends when the
/// file `stop` appears there. What a file manager, a search index or a backup asks for is seen this way.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "by hand: set ASYA_DRIVE_BY_HAND to a folder with files for the drive"]
async fn by_hand() {
    let place = PathBuf::from(std::env::var_os("ASYA_DRIVE_BY_HAND").unwrap());
    let Some(setting) = Setting::new().await else {
        return;
    };
    {
        let mut state = setting.drive.state();
        let mut folders = vec![(place.join("drive"), ROOT.to_owned())];
        let mut number = 0;
        while let Some((folder, parent)) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                number += 1;
                let id = format!("MADEUP{number:06}");
                if entry.file_type().unwrap().is_dir() {
                    state.folder(&id, &name, &parent);
                    folders.push((entry.path(), id));
                } else {
                    let content = std::fs::read(entry.path()).unwrap();
                    state.file(&id, &name, &parent, &content);
                }
            }
        }
    }
    let (daemon, id) = setting.shown().await;
    eprintln!("SHOWN {}", setting.folder().display());
    let mut said = 0;
    while !place.join("stop").exists() {
        let asked: Vec<String> = {
            let state = setting.drive.state();
            let media = state
                .requests
                .iter()
                .filter(|request| request.query.get("alt").is_some_and(|alt| alt == "media"));
            media
                .map(|request| {
                    let id = request.path.rsplit('/').next().unwrap();
                    state.items[id].name.clone()
                })
                .collect()
        };
        for name in &asked[said..] {
            eprintln!("DOWNLOAD {name}");
        }
        said = asked.len();
        // `free` in the folder has what is to be online only again.
        if let Ok(path) = std::fs::read_to_string(place.join("free")) {
            std::fs::remove_file(place.join("free")).unwrap();
            let result = free(&daemon.core, &id, path.trim()).await;
            eprintln!("FREED {} {result:?}", path.trim());
        }
        daemon.core.check_now(id.clone()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    setting.end(daemon).await;
}
