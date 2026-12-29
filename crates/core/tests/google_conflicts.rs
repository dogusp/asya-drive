//! Files that changed in two places in the folder of a Google account, through the interface's calls. Google
//! has no eTag, so what the user saw is known by what stands for it: the content's revision, its hash, size
//! and time. A real folder, state database, engine and trash, and the small Google Drive of
//! `crates/gdrive/tests`. `conflicts.rs` has what is the same for every provider.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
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
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use asya_drive_core::Core;
use asya_drive_gdrive::{NativeKind, link_file_content};
use asya_drive_ipc::{
    Backend as _, Event,
    types::{
        AccountState, AccountStatus, ActivityKind, ChangeResult, ChangeStep, Conflict,
        ConflictAnswer, ConflictResult, KeptVersion, SetupResult,
    },
};
use asya_drive_test_bus::keyring::KeyringState;
use common::ROOT;
use fake_drive::FakeDrive;
use world::{
    Daemon, World, caller,
    google::{FakeGoogle, add},
};

/// The window whose calls these are.
const WINDOW: u32 = 1;

/// A grace period that no test sees the end of, in seconds.
const LONG: u32 = 60;

const MINE: &[u8] = b"what was written here";
const THEIRS: &[u8] = b"written at Google";

/// A computer, a Google that signs in, and the drive of whoever does.
struct Setting {
    world: World,
    google: FakeGoogle,
    drive: FakeDrive,
}

impl Setting {
    /// Plans holds a document and notes.txt; keep.txt is in no folder.
    async fn new() -> Self {
        let mut world = World::new(Some(KeyringState::Unlocked)).await;
        world.timing.check_now_gap = Duration::ZERO;
        // A look at the folder has all the time it needs, on a slow machine as well.
        world.timing.engine_end = Duration::from_secs(120);
        world.timing.undo_hold = Duration::from_secs(600);
        let google = FakeGoogle::start(&world).await;
        let drive = FakeDrive::start().await;
        google.script(|script| script.drive = Some(drive.uri.clone()));
        {
            let mut state = drive.state();
            state.file("KEEP", "keep.txt", ROOT, b"keep");
            state.folder("PLANS", "Plans", ROOT);
            state.native("DOC", "Plan", "document", "PLANS");
            state.file("NOTES", "notes.txt", "PLANS", b"notes");
        }
        Self {
            world,
            google,
            drive,
        }
    }

    fn folder(&self) -> PathBuf {
        self.world.home().join("Google Drive")
    }

    fn plans(&self) -> PathBuf {
        self.folder().join("Plans")
    }

    /// The contents of what is in the trash of this computer.
    fn trashed_here(&self) -> Vec<Vec<u8>> {
        contents(&self.world.home().join(".local/share/Trash/files"))
    }

    /// The names of what is in the trash at Google.
    fn trashed_there(&self) -> Vec<String> {
        let state = self.drive.state();
        let trashed = state.items.values().filter(|one| one.trashed);
        trashed.map(|one| one.name.clone()).collect()
    }

    /// A core with the account in step with its folder.
    async fn synced(&self) -> (Daemon, String) {
        let mut daemon = self.google.core(&self.world).await;
        let id = add(&mut daemon).await;
        let core = &daemon.core;
        world::eventually(|| async {
            let status = core.folder_tree_status(id.clone()).await.unwrap();
            status.up_to_date && status.complete
        })
        .await;
        let path = self.folder().to_str().unwrap().to_owned();
        let check = core.check_sync_root(caller(WINDOW), id.clone(), path);
        let token = check.await.unwrap().check_token.unwrap();
        let setup = core.finish_setup(caller(WINDOW), id.clone(), token, Vec::new());
        assert_eq!(setup.await.unwrap().result, SetupResult::Ok);
        until(core, &id, |status| {
            is_in_step(status)
                && self.plans().join("Plan.html").exists()
                && read(&self.folder().join("keep.txt")).as_deref() == Some(&b"keep"[..])
        })
        .await;
        (daemon, id)
    }

    /// The same with keep.txt and notes.txt changed here and at Google, and the copies uploaded. `beside`
    /// changes something else in the same moment.
    async fn conflicting(&self, beside: impl FnOnce()) -> (Daemon, String) {
        let (daemon, id) = self.synced().await;
        let core = &daemon.core;
        core.pause(id.clone()).await.unwrap();
        until(core, &id, |status| status.state == AccountState::Paused).await;
        fs::write(self.folder().join("keep.txt"), MINE).unwrap();
        fs::write(self.plans().join("notes.txt"), MINE).unwrap();
        for item in ["KEEP", "NOTES"] {
            self.drive.state().write(item, THEIRS);
        }
        beside();
        core.resume(id.clone()).await.unwrap();
        until(core, &id, |status| {
            is_in_step(status) && status.conflicts == Some(2)
        })
        .await;
        world::eventually(|| async {
            let conflicts = list(core, &id).await;
            conflicts.len() == 2 && conflicts.iter().all(|conflict| conflict.uploaded)
        })
        .await;
        (daemon, id)
    }
}

fn read(path: &Path) -> Option<Vec<u8>> {
    fs::read(path).ok()
}

/// The contents of the files in `folder`.
fn contents(folder: &Path) -> Vec<Vec<u8>> {
    let Ok(entries) = fs::read_dir(folder) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| read(&entry.unwrap().path()))
        .collect()
}

fn is_in_step(status: &AccountStatus) -> bool {
    status.state == AccountState::UpToDate
}

/// Waits until the account's status is as `accept` wants, having everything looked at meanwhile.
async fn until(core: &Core, id: &str, accept: impl Fn(&AccountStatus) -> bool) {
    let deadline = Instant::now() + world::WAIT;
    loop {
        let status = core.account_status(id.to_owned()).await.unwrap();
        if accept(&status) {
            return;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn list(core: &Core, id: &str) -> Vec<Conflict> {
    let page = core.conflicts(id.to_owned(), None, 10).await.unwrap();
    page.conflicts
}

/// The conflict about the file `name`.
async fn of(core: &Core, id: &str, name: &str) -> Conflict {
    let mut found = list(core, id).await.into_iter();
    found
        .find(|conflict| conflict.remote.name == name)
        .unwrap_or_else(|| panic!("no conflict of {name}"))
}

async fn keep(
    core: &Core,
    id: &str,
    conflict: &Conflict,
    keep: KeptVersion,
    grace: u32,
) -> ConflictAnswer {
    let generation = conflict.generation.clone();
    let (id, conflict) = (id.to_owned(), conflict.id);
    core.keep_conflict_version(caller(WINDOW), id, conflict, generation, keep, grace)
        .await
        .unwrap()
}

async fn commit(core: &Core, change: &str) -> bool {
    let commit = core.pending_change(caller(WINDOW), change.to_owned(), ChangeStep::Commit);
    commit.await.is_ok()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_version_can_be_kept() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.conflicting(|| ()).await;
    let core = &daemon.core;
    let conflict = of(core, &id, "keep.txt").await;
    assert_eq!(conflict.offers, [KeptVersion::Remote, KeptVersion::Local]);
    assert_eq!(conflict.remote.size, THEIRS.len() as u64);
    assert_eq!(conflict.local.size, MINE.len() as u64);
    let copy = setting.folder().join(&conflict.local.name);
    assert_eq!(read(&copy).as_deref(), Some(MINE));

    // Google's: the copy goes, here and there.
    let answer = keep(core, &id, &conflict, KeptVersion::Remote, LONG).await;
    assert_eq!(answer.result, ConflictResult::Waiting);
    assert_eq!(setting.trashed_there(), Vec::<String>::new());
    assert!(commit(core, &answer.change.unwrap()).await);
    until(core, &id, |status| {
        is_in_step(status) && status.conflicts == Some(1)
    })
    .await;
    assert!(!copy.exists());
    let here = setting.folder().join("keep.txt");
    assert_eq!(read(&here).as_deref(), Some(THEIRS));
    assert_eq!(setting.drive.state().content("KEEP"), THEIRS);
    assert_eq!(setting.trashed_here(), [MINE]);
    assert_eq!(
        setting.trashed_there(),
        std::slice::from_ref(&conflict.local.name)
    );

    // This computer's: a new version of the same file there, so that its links and history stay.
    let other = of(core, &id, "notes.txt").await;
    let answer = keep(core, &id, &other, KeptVersion::Local, 0).await;
    assert_eq!(answer.result, ConflictResult::Applied);
    until(core, &id, |status| {
        is_in_step(status) && status.conflicts.is_none()
    })
    .await;
    let here = setting.plans().join("notes.txt");
    assert_eq!(read(&here).as_deref(), Some(MINE));
    assert!(!setting.plans().join(&other.local.name).exists());
    {
        let state = setting.drive.state();
        assert_eq!(state.content("NOTES"), MINE);
        assert!(!state.items["NOTES"].trashed);
    }
    let mut trashed = setting.trashed_there();
    trashed.sort();
    let mut copies = [conflict.local.name, other.local.name];
    copies.sort();
    assert_eq!(trashed, copies);
    assert_eq!(setting.trashed_here().len(), 2);
    world::eventually(|| async {
        let done = core.activity(id.clone(), None, 100).await.unwrap().entries;
        let has = |kind| done.iter().any(|entry| entry.kind == kind);
        has(ActivityKind::KeptRemote) && has(ActivityKind::KeptLocal)
    })
    .await;
    daemon.stop().await;
}

/// Somebody saves the file at Google in the seconds in which the choice waits: other content, and then the
/// same once more, of which nothing but the revision tells.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_changed_at_google_meanwhile_stays() {
    let setting = Setting::new().await;
    let (mut daemon, id) = setting.conflicting(|| ()).await;
    let core = daemon.core.clone();
    let newer: &[u8] = b"changed at Google";
    assert_eq!(newer.len(), THEIRS.len());
    for version in [KeptVersion::Remote, KeptVersion::Local] {
        let seen = of(&core, &id, "keep.txt").await;
        let answer = keep(&core, &id, &seen, version, LONG).await;
        let change = answer.change.unwrap();
        setting.drive.state().write("KEEP", newer);
        world::eventually(|| async {
            core.check_now(id.clone()).await.unwrap();
            let now = list(&core, &id).await;
            let now = now.iter().find(|one| one.id == seen.id);
            now.is_some_and(|now| now.generation != seen.generation)
        })
        .await;
        assert!(!commit(&core, &change).await);
        let end = daemon.events.wait_for(|event| match event {
            Event::PendingChangeFinished { id, outcome, .. } if *id == change => {
                Some(outcome.result)
            }
            _ => None,
        });
        assert_eq!(end.await, ChangeResult::Changed);
        // And of what was seen before nothing can be said any more.
        let late = keep(&core, &id, &seen, version, 0).await;
        assert_eq!(late.result, ConflictResult::Changed);

        let here = setting.folder().join("keep.txt");
        until(&core, &id, |status| {
            is_in_step(status)
                && status.conflicts == Some(2)
                && read(&here).as_deref() == Some(newer)
        })
        .await;
        let copy = setting.folder().join(&seen.local.name);
        assert_eq!(read(&copy).as_deref(), Some(MINE));
        assert_eq!(setting.drive.state().content("KEEP"), newer);
        assert_eq!(setting.trashed_there(), Vec::<String>::new());
    }
    daemon.stop().await;
}

/// The user wrote into the page of a document that got another name at Google in the same moment. Their text
/// stays, but it is no version of the document: there is nothing to choose between.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_of_a_document_is_no_conflict() {
    const OWN: &[u8] = b"<p>what I thought of it</p>";
    let setting = Setting::new().await;
    let beside = || {
        fs::write(setting.plans().join("Plan.html"), OWN).unwrap();
        let mut state = setting.drive.state();
        state.items.get_mut("DOC").unwrap().name = "Roadmap".to_owned();
        state.changed("DOC");
    };
    let (daemon, id) = setting.conflicting(beside).await;
    let core = &daemon.core;
    let page = link_file_content(NativeKind::Document, &common::id("DOC"), "Roadmap");
    until(core, &id, |status| {
        let there = contents(&setting.plans());
        is_in_step(status)
            && there.iter().any(|content| content == OWN)
            && there.iter().any(|content| content == page.as_bytes())
    })
    .await;
    // The two files, and nothing else, also not in what the status counts.
    let mut names: Vec<_> = list(core, &id)
        .await
        .into_iter()
        .map(|conflict| conflict.remote.name)
        .collect();
    names.sort();
    assert_eq!(names, ["keep.txt", "notes.txt"]);
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(
        (status.conflicts, status.conflicts_reviewed),
        (Some(2), None)
    );
    assert_eq!(setting.trashed_there(), Vec::<String>::new());
    daemon.stop().await;
}
