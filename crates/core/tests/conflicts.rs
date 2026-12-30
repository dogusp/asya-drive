//! Files that changed in two places, through the interface's calls: a real folder, a real state database,
//! engine and trash, and a fake Graph. Above all, that only the version the user saw and did not want goes,
//! and that it is in the trash then.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use asya_drive_core::Core;
use asya_drive_ipc::{
    Backend as _, DaemonError, Event,
    types::{
        AccountState, AccountStatus, ActivityKind, ChangeOutcome, ChangeResult, ChangeStep,
        Conflict, ConflictAnswer, ConflictPage, ConflictResult, KeptVersion, LeavingWait,
        SelectionResult, SetupResult,
    },
};
use common::{Account, Daemon, DeltaReply, KeyringState, RefreshAnswer, World, caller, root};

/// The window whose calls these are, and another connection.
const WINDOW: u32 = 1;
const OTHER: u32 = 2;

/// A grace period that no test sees the end of, in seconds.
const LONG: u32 = 60;

/// One whose end a test waits for.
const SHORT: u32 = 1;

const MINE: &str = "what was written here";
const THEIRS: &str = "written on the drive";

/// Documents holds a.txt and b.txt, and nothing else is there: each version that goes is far more than the
/// share of deletions that stops for safety, which a version the user has not kept is no part of.
async fn world() -> World {
    let mut world = World::new(Some(KeyringState::Unlocked)).await;
    world.timing.check_now_gap = Duration::ZERO;
    world.timing.undo_hold = Duration::from_secs(600);
    // A look at the folder has all the time it needs, on a slow machine as well.
    world.timing.engine_end = Duration::from_secs(120);
    world.microsoft.script(|script| {
        let files = vec![
            root(),
            script.put_folder("DOC", "ROOT", "Documents"),
            script.put("F1", "DOC", "a.txt", "alpha"),
            script.put("F2", "DOC", "b.txt", "beta"),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    world
}

/// A core with an account that is in step with its folder; Documents in it.
async fn synced(world: &World) -> (Daemon, String, PathBuf) {
    let mut daemon = world.core().await;
    world
        .microsoft
        .script(|script| script.sign_in_as = Account::Personal);
    let core = daemon.core.clone();
    let sign_in = core.begin_sign_in(caller(WINDOW), "onedrive".to_owned(), None);
    let sign_in = sign_in.await.unwrap();
    let id = daemon.events.sign_in(&sign_in).await.1.unwrap();
    common::eventually(|| async {
        let status = core.folder_tree_status(id.clone()).await.unwrap();
        status.up_to_date && status.complete
    })
    .await;
    let folder = world.home().join("OneDrive");
    let path = folder.to_str().unwrap().to_owned();
    let check = core.check_sync_root(caller(WINDOW), id.clone(), path);
    let token = check.await.unwrap().check_token.unwrap();
    let setup = core.finish_setup(caller(WINDOW), id.clone(), token, Vec::new());
    assert_eq!(setup.await.unwrap().result, SetupResult::Ok);
    until(&core, &id, is_in_step).await;
    (daemon, id, folder.join("Documents"))
}

/// The same with both files changed here and on the drive, and the copies uploaded.
async fn conflicting(world: &World) -> (Daemon, String, PathBuf) {
    let (daemon, id, documents) = synced(world).await;
    let core = &daemon.core;
    core.pause(id.clone()).await.unwrap();
    until(core, &id, |status| status.state == AccountState::Paused).await;
    for name in ["a.txt", "b.txt"] {
        fs::write(documents.join(name), MINE).unwrap();
    }
    world.microsoft.script(|script| {
        let changed = vec![
            script.put("F1", "DOC", "a.txt", THEIRS),
            script.put("F2", "DOC", "b.txt", THEIRS),
        ];
        script
            .delta
            .insert("first", DeltaReply::Last(changed, "second"));
    });
    core.resume(id.clone()).await.unwrap();
    until(core, &id, |status| {
        is_in_step(status) && status.conflicts == Some(2)
    })
    .await;
    common::eventually(|| async {
        let conflicts = list(core, &id).await.conflicts;
        conflicts.len() == 2 && conflicts.iter().all(|conflict| conflict.uploaded)
    })
    .await;
    (daemon, id, documents)
}

/// The files of Pictures.
const PICTURES: [&str; 4] = ["P1", "P2", "P3", "P4"];

/// Has the drive, as [`conflicting`] left it, give four more files, in Pictures; that folder here.
async fn with_pictures(world: &World, core: &Core, id: &str) -> PathBuf {
    world.microsoft.script(|script| {
        let mut new = vec![script.put_folder("PIC", "ROOT", "Pictures")];
        for file in PICTURES {
            new.push(script.put(file, "PIC", &format!("{file}.txt"), file));
        }
        script
            .delta
            .insert("second", DeltaReply::Last(new, "third"));
    });
    let pictures = world.home().join("OneDrive/Pictures");
    until(core, id, |status| {
        is_in_step(status) && contents(&pictures).len() == PICTURES.len()
    })
    .await;
    pictures
}

fn is_in_step(status: &AccountStatus) -> bool {
    status.state == AccountState::UpToDate
}

/// Waits until the account's status is as `accept` wants, having everything looked at meanwhile.
async fn until(core: &Core, id: &str, accept: impl Fn(&AccountStatus) -> bool) -> AccountStatus {
    let deadline = Instant::now() + common::WAIT;
    loop {
        let status = core.account_status(id.to_owned()).await.unwrap();
        if accept(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn list(core: &Core, id: &str) -> ConflictPage {
    core.conflicts(id.to_owned(), None, 10).await.unwrap()
}

/// The conflict about the file `name`.
async fn of(core: &Core, id: &str, name: &str) -> Conflict {
    let page = list(core, id).await;
    let mut found = page.conflicts.into_iter();
    found
        .find(|conflict| conflict.remote.name == name)
        .unwrap_or_else(|| panic!("no conflict of {name}"))
}

/// Has the window keep `keep` of `conflict` as it was shown.
async fn keep(
    core: &Core,
    id: &str,
    conflict: &Conflict,
    keep: KeptVersion,
    grace: u32,
) -> ConflictAnswer {
    let generation = conflict.generation.clone();
    core.keep_conflict_version(
        caller(WINDOW),
        id.to_owned(),
        conflict.id,
        generation,
        keep,
        grace,
    )
    .await
    .unwrap()
}

/// Has the connection `from` keep both versions of all of `conflicts`.
async fn review_all(
    core: &Core,
    from: u32,
    id: &str,
    conflicts: &[u64],
    grace: u32,
) -> ConflictAnswer {
    core.review_conflicts(caller(from), id.to_owned(), conflicts.to_vec(), grace)
        .await
        .unwrap()
}

/// The numbers of the status: how many wait for the user, and how many they have marked.
async fn counts(core: &Core, id: &str) -> (Option<u64>, Option<u64>) {
    let status = core.account_status(id.to_owned()).await.unwrap();
    (status.conflicts, status.conflicts_reviewed)
}

/// Has the window keep one version after [`LONG`]: the change's id.
async fn waits(core: &Core, id: &str, conflict: &Conflict, version: KeptVersion) -> String {
    let answer = keep(core, id, conflict, version, LONG).await;
    assert_eq!(
        (answer.result, answer.count, answer.waits_for),
        (ConflictResult::Waiting, 1, None)
    );
    answer.change.unwrap()
}

async fn step(core: &Core, change: &str, step: ChangeStep) -> Result<(), DaemonError> {
    core.pending_change(caller(WINDOW), change.to_owned(), step)
        .await
}

/// How the change ended, once it has.
async fn ended(daemon: &mut Daemon, change: &str) -> ChangeOutcome {
    let end = daemon.events.wait_for(|event| match event {
        Event::PendingChangeFinished { to, id, outcome } if id == change => {
            assert_eq!(*to, caller(WINDOW));
            Some(outcome.clone())
        }
        _ => None,
    });
    end.await
}

/// What the files in `folder` hold, by their names.
fn contents(folder: &Path) -> BTreeMap<String, String> {
    let Ok(entries) = fs::read_dir(folder) else {
        return BTreeMap::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.unwrap();
            let name = entry.file_name().into_string().unwrap();
            match fs::read_to_string(entry.path()) {
                Ok(text) => Some((name, text)),
                // The daemon works meanwhile, and has a name of its own there for a moment.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => panic!("{name}: {error}"),
            }
        })
        .collect()
}

/// What is in the trash, in any order of names.
fn trashed(world: &World) -> Vec<String> {
    let trash = world.trash();
    contents(&trash).into_values().collect()
}

/// What was recycled on the drive so far.
fn recycled(world: &World) -> usize {
    world.microsoft.script(|script| {
        let changes = script.changes.iter();
        changes.filter(|one| one.starts_with("recycle")).count()
    })
}

fn on_drive(world: &World, name: &str) -> Option<String> {
    let content = world
        .microsoft
        .script(|script| script.content_of("DOC", name));
    content.map(|content| String::from_utf8(content).unwrap())
}

fn is_error<T: std::fmt::Debug>(result: &Result<T, DaemonError>, name: &str) {
    let text = format!("{result:?}");
    assert!(text.starts_with(&format!("Err({name}(")), "{text}");
}

/// Both versions of both files are here and on the drive.
fn assert_all_there(world: &World, documents: &Path) {
    let here = contents(documents);
    assert_eq!(here.len(), 4, "{here:?}");
    for (name, content) in &here {
        assert_eq!(on_drive(world, name).as_ref(), Some(content), "{name}");
    }
    assert_eq!(trashed(world), Vec::<String>::new());
    assert_eq!(recycled(world), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn they_are_listed_counted_and_told_of() {
    let world = world().await;
    let (mut daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    let told = daemon.events.wait_for(|event| {
        let is_it = matches!(event, Event::ConflictsChanged(account) if *account == id);
        is_it.then_some(())
    });
    told.await;
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(
        (status.conflicts, status.conflicts_reviewed),
        (Some(2), None)
    );

    let conflict = of(&core, &id, "a.txt").await;
    assert_eq!(conflict.remote.folder, "Documents");
    assert_eq!(conflict.remote.size, THEIRS.len() as u64);
    assert_eq!(conflict.local.folder, "Documents");
    assert_eq!(conflict.local.size, MINE.len() as u64);
    assert!(conflict.local.name.starts_with("a (conflict"));
    assert_eq!(conflict.offers, [KeptVersion::Remote, KeptVersion::Local]);
    assert_eq!((conflict.under_way, conflict.trouble), (None, None));

    // In pages, the newest first.
    let first = core.conflicts(id.clone(), None, 1).await.unwrap();
    assert_eq!((first.conflicts.len(), first.waits_for), (1, None));
    let second = core.conflicts(id.clone(), first.next, 1).await.unwrap();
    assert_eq!(second.conflicts.len(), 1);
    assert!(second.conflicts[0].id < first.conflicts[0].id);
    if second.next.is_some() {
        let last = core.conflicts(id.clone(), second.next, 1).await.unwrap();
        assert_eq!((last.conflicts, last.next), (Vec::new(), None));
    }
    is_error(
        &core.conflicts("0".repeat(32), None, 10).await,
        "UnknownAccount",
    );
    assert_all_there(&world, &documents);
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_version_that_is_not_kept_goes_to_the_trash() {
    let world = world().await;
    let (mut daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();

    // The drive's, when the time is over. Held, so that it is not over before all was looked at.
    let conflict = of(&core, &id, "a.txt").await;
    let answer = keep(&core, &id, &conflict, KeptVersion::Remote, SHORT).await;
    assert_eq!(answer.result, ConflictResult::Waiting);
    let change = answer.change.unwrap();
    let held = step(&core, &change, ChangeStep::Hold).await;
    if held.is_ok() {
        assert_all_there(&world, &documents);
        step(&core, &change, ChangeStep::Release).await.unwrap();
    }
    assert_eq!(
        ended(&mut daemon, &change).await,
        ChangeOutcome {
            result: ChangeResult::Applied,
            details: None,
        }
    );
    until(&core, &id, |status| {
        is_in_step(status) && status.conflicts == Some(1)
    })
    .await;
    let here = contents(&documents);
    assert_eq!(here.len(), 3, "{here:?}");
    assert_eq!(here["a.txt"], THEIRS);
    assert!(!here.contains_key(&conflict.local.name));
    assert_eq!(on_drive(&world, "a.txt").as_deref(), Some(THEIRS));
    assert_eq!(on_drive(&world, &conflict.local.name), None);
    assert_eq!(trashed(&world), [MINE]);

    // This computer's, at once.
    let conflict = of(&core, &id, "b.txt").await;
    let answer = keep(&core, &id, &conflict, KeptVersion::Local, 0).await;
    assert_eq!(
        (answer.result, answer.change, answer.count),
        (ConflictResult::Applied, None, 1)
    );
    until(&core, &id, |status| {
        is_in_step(status) && status.conflicts.is_none()
    })
    .await;
    let here = contents(&documents);
    assert_eq!(here.len(), 2, "{here:?}");
    assert_eq!((&*here["a.txt"], &*here["b.txt"]), (THEIRS, MINE));
    assert_eq!(on_drive(&world, "b.txt").as_deref(), Some(MINE));
    assert_eq!(on_drive(&world, &conflict.local.name), None);
    let mut trash = trashed(&world);
    trash.sort();
    assert_eq!(trash, [MINE, THEIRS]);

    common::eventually(|| async {
        let page = core.activity(id.clone(), None, 100).await.unwrap();
        let count = |kind| {
            page.entries
                .iter()
                .filter(|entry| entry.kind == kind)
                .count()
        };
        (
            count(ActivityKind::KeptRemote),
            count(ActivityKind::KeptLocal),
        ) == (1, 1)
    })
    .await;
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decision_is_taken_back_replaced_and_goes_with_its_maker() {
    let world = world().await;
    let (mut daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    let (one, other) = (of(&core, &id, "a.txt").await, of(&core, &id, "b.txt").await);
    let change = waits(&core, &id, &one, KeptVersion::Remote).await;
    // Another connection has no say in it.
    let foreign = core.pending_change(caller(OTHER), change.clone(), ChangeStep::Commit);
    is_error(&foreign.await, "UnknownChange");
    step(&core, &change, ChangeStep::Cancel).await.unwrap();
    assert_eq!(
        ended(&mut daemon, &change).await.result,
        ChangeResult::Cancelled
    );

    // A newer word about the same conflict takes the place of the older; one about another does not.
    let first = waits(&core, &id, &one, KeptVersion::Remote).await;
    let beside = waits(&core, &id, &other, KeptVersion::Remote).await;
    let second = waits(&core, &id, &one, KeptVersion::Local).await;
    assert_eq!(
        ended(&mut daemon, &first).await.result,
        ChangeResult::Cancelled
    );
    step(&core, &beside, ChangeStep::Hold).await.unwrap();

    // The window goes, and with it what it had not said for good.
    core.connection_closed(&caller(WINDOW));
    for change in [&beside, &second] {
        is_error(
            &step(&core, change, ChangeStep::Commit).await,
            "UnknownChange",
        );
    }
    // So does the daemon.
    waits(&core, &id, &one, KeptVersion::Remote).await;
    daemon.stop().await;
    let daemon = world.core().await;
    let core = daemon.core.clone();
    until(&core, &id, |status| {
        is_in_step(status) && status.conflicts == Some(2)
    })
    .await;
    let conflicts = list(&core, &id).await.conflicts;
    assert!(
        conflicts
            .iter()
            .all(|conflict| conflict.under_way.is_none())
    );
    assert_all_there(&world, &documents);
    daemon.stop().await;
}

/// A version that was changed since the user saw it is one they said nothing about.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_changed_meanwhile_stays() {
    let world = world().await;
    let (mut daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    let seen = of(&core, &id, "a.txt").await;
    let change = waits(&core, &id, &seen, KeptVersion::Remote).await;
    let more = "and here is something new that nobody may lose";
    fs::write(documents.join(&seen.local.name), more).unwrap();

    // While it waits.
    is_error(&step(&core, &change, ChangeStep::Commit).await, "Failed");
    let end = ended(&mut daemon, &change).await;
    assert_eq!(end.result, ChangeResult::Changed);
    assert!(end.details.is_some());
    // And before the user says so.
    for grace in [0, LONG] {
        let answer = keep(&core, &id, &seen, KeptVersion::Remote, grace).await;
        assert_eq!(
            (answer.result, answer.change, answer.count),
            (ConflictResult::Changed, None, 0)
        );
    }
    until(&core, &id, |status| {
        is_in_step(status) && status.conflicts == Some(2)
    })
    .await;
    common::eventually(|| async { on_drive(&world, &seen.local.name).as_deref() == Some(more) })
        .await;
    assert_all_there(&world, &documents);

    // As it is shown now it can be kept. The drive's word of the upload may come in between, and make it
    // another one once more.
    common::eventually(|| async {
        core.check_now(id.clone()).await.unwrap();
        let page = list(&core, &id).await;
        let of_it = |conflict: &&Conflict| conflict.remote.name == "a.txt";
        if let Some(now) = page.conflicts.iter().find(of_it)
            && now.under_way.is_none()
        {
            assert_ne!(now.generation, seen.generation);
            keep(&core, &id, now, KeptVersion::Local, 0).await;
        }
        on_drive(&world, "a.txt").as_deref() == Some(more)
    })
    .await;
    assert!(trashed(&world).contains(&THEIRS.to_owned()));
    daemon.stop().await;
}

/// Paused, over a restart, and signed out: what was decided waits and is said to, and is done afterwards.
#[tokio::test(flavor = "multi_thread")]
async fn a_decision_waits_until_the_account_syncs() {
    let world = world().await;
    let (daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    core.pause(id.clone()).await.unwrap();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    let page = list(&core, &id).await;
    assert_eq!(page.waits_for, Some(LeavingWait::Paused));
    let conflict = of(&core, &id, "a.txt").await;
    let answer = keep(&core, &id, &conflict, KeptVersion::Remote, 0).await;
    assert_eq!(
        (answer.result, answer.waits_for),
        (ConflictResult::Applied, Some(LeavingWait::Paused))
    );
    assert_eq!(
        of(&core, &id, "a.txt").await.under_way,
        Some(KeptVersion::Remote)
    );
    assert_all_there(&world, &documents);
    daemon.stop().await;

    // Without the sign-in.
    world
        .microsoft
        .script(|script| script.refresh = RefreshAnswer::Expired);
    let daemon = world.core().await;
    let core = daemon.core.clone();
    core.resume(id.clone()).await.unwrap();
    until(&core, &id, |status| {
        status.state == AccountState::SignedOut && status.conflicts == Some(2)
    })
    .await;
    let page = list(&core, &id).await;
    assert_eq!(page.waits_for, Some(LeavingWait::SignedOut));
    let conflict = of(&core, &id, "b.txt").await;
    let answer = keep(&core, &id, &conflict, KeptVersion::Local, 0).await;
    assert_eq!(
        (answer.result, answer.waits_for),
        (ConflictResult::Applied, Some(LeavingWait::SignedOut))
    );
    assert_all_there(&world, &documents);
    daemon.stop().await;

    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    world.microsoft.script(|script| {
        script.refresh = RefreshAnswer::Rotate;
        script.sign_in_as = Account::Personal;
    });
    let sign_in = core.reauthenticate_account(caller(WINDOW), id.clone());
    let sign_in = sign_in.await.unwrap();
    assert_eq!(daemon.events.sign_in(&sign_in).await.1.unwrap(), id);
    until(&core, &id, |status| {
        is_in_step(status) && status.conflicts.is_none()
    })
    .await;
    let here = contents(&documents);
    assert_eq!(here.len(), 2, "{here:?}");
    assert_eq!((&*here["a.txt"], &*here["b.txt"]), (THEIRS, MINE));
    assert_eq!(on_drive(&world, "b.txt").as_deref(), Some(MINE));
    assert_eq!(trashed(&world).len(), 2);
    daemon.stop().await;
}

/// Nothing goes from the drive before the user agreed to that. That a copy was uploaded is from before.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_only_downloads_offers_nothing_that_changes_the_drive() {
    let world = world().await;
    let (daemon, id, documents) = conflicting(&world).await;
    daemon.core.pause(id.clone()).await.unwrap();
    daemon.stop().await;
    let mut file = world.account_file_json();
    let of_folder = file["accounts"][0]["folder"].as_object_mut().unwrap();
    assert_eq!(of_folder.remove("two_way"), Some(true.into()));
    fs::write(world.account_file(), file.to_string()).unwrap();

    let daemon = world.core().await;
    let core = daemon.core.clone();
    // Before an engine ran, and with one.
    for runs in [false, true] {
        if runs {
            core.resume(id.clone()).await.unwrap();
            until(&core, &id, is_in_step).await;
        }
        let conflict = of(&core, &id, "a.txt").await;
        assert_eq!(conflict.offers, []);
        for version in [KeptVersion::Remote, KeptVersion::Local] {
            for grace in [0, LONG] {
                let answer = keep(&core, &id, &conflict, version, grace).await;
                assert_eq!(answer.result, ConflictResult::NotOffered, "{runs}");
            }
        }
    }
    // Both stay: that touches nothing.
    let conflict = of(&core, &id, "a.txt").await;
    let review = core.review_conflict(caller(WINDOW), id.clone(), conflict.id, 0);
    assert_eq!(review.await.unwrap().result, ConflictResult::Applied);
    assert_all_there(&world, &documents);
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn both_versions_stay_when_the_user_says_so() {
    let world = world().await;
    let (mut daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    let listed = list(&core, &id).await;
    assert_eq!(listed.not_found, 0);
    let ids: Vec<u64> = listed.conflicts.iter().map(|one| one.id).collect();
    let newest = ids[0];
    let all = async |grace| review_all(&core, WINDOW, &id, &ids, grace).await;
    // Taken back: all are listed as before.
    let answer = all(LONG).await;
    assert_eq!(
        (answer.result, answer.count, answer.waits_for),
        (ConflictResult::Waiting, 2, None)
    );
    let change = answer.change.unwrap();
    step(&core, &change, ChangeStep::Cancel).await.unwrap();
    assert_eq!(
        ended(&mut daemon, &change).await.result,
        ChangeResult::Cancelled
    );
    assert_eq!(list(&core, &id).await.conflicts.len(), 2);

    let review = core.review_conflict(caller(WINDOW), id.clone(), newest, LONG);
    let change = review.await.unwrap().change.unwrap();
    step(&core, &change, ChangeStep::Commit).await.unwrap();
    let left = list(&core, &id).await.conflicts;
    assert_eq!(left.len(), 1);
    assert_ne!(left[0].id, newest);
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(
        (status.conflicts, status.conflicts_reviewed),
        (Some(1), Some(1))
    );

    let answer = all(0).await;
    assert_eq!((answer.result, answer.count), (ConflictResult::Applied, 1));
    assert_eq!(list(&core, &id).await.conflicts, []);
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(
        (status.conflicts, status.conflicts_reviewed),
        (None, Some(2))
    );
    assert_all_there(&world, &documents);
    daemon.stop().await;
}

/// A conflict that cannot be shown is told of, and marking what is shown leaves it: the user would never hear
/// of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_whose_file_was_moved_while_paused_is_told_of_and_not_marked() {
    let world = world().await;
    let (daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    core.pause(id.clone()).await.unwrap();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    // One that is older than what is shown, which "all up to this one" would have marked.
    let (older, newer) = {
        let conflicts = list(&core, &id).await.conflicts;
        (conflicts[1].clone(), conflicts[0].clone())
    };
    let moved = documents.join("moved.txt");
    fs::rename(documents.join(&older.local.name), &moved).unwrap();
    let page = list(&core, &id).await;
    assert_eq!(page.conflicts, std::slice::from_ref(&newer));
    assert_eq!((page.not_found, page.next), (1, None));
    assert_eq!(counts(&core, &id).await, (Some(2), None));

    let answer = review_all(&core, WINDOW, &id, &[newer.id], 0).await;
    assert_eq!((answer.result, answer.count), (ConflictResult::Applied, 1));
    assert_eq!(counts(&core, &id).await, (Some(1), Some(1)));
    let page = list(&core, &id).await;
    assert_eq!((page.conflicts, page.not_found), (Vec::new(), 1));

    // It is listed where it is now.
    core.resume(id.clone()).await.unwrap();
    common::eventually(|| async {
        core.check_now(id.clone()).await.unwrap();
        let page = list(&core, &id).await;
        let is_found = page.not_found == 0
            && matches!(&page.conflicts[..], [one] if one.id == older.id
                && one.local.name == "moved.txt");
        is_found && !documents.join(&older.local.name).exists()
    })
    .await;
    assert_eq!(fs::read_to_string(&moved).unwrap(), MINE);
    assert_eq!(trashed(&world), Vec::<String>::new());
    assert_eq!(recycled(&world), 0);
    daemon.stop().await;
}

/// Whoever wants one version has not settled for both, also when somebody else marked it in between: what
/// becomes of it is shown.
#[tokio::test(flavor = "multi_thread")]
async fn a_decision_about_a_conflict_another_connection_has_marked_is_shown() {
    let world = world().await;
    let (daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    core.pause(id.clone()).await.unwrap();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    let conflicts = list(&core, &id).await.conflicts;
    let ids: Vec<u64> = conflicts.iter().map(|one| one.id).collect();
    let answer = keep(&core, &id, &conflicts[0], KeptVersion::Remote, LONG).await;
    assert_eq!(
        (answer.result, answer.count, answer.waits_for),
        (ConflictResult::Waiting, 1, Some(LeavingWait::Paused))
    );
    let change = answer.change.unwrap();
    let answer = review_all(&core, OTHER, &id, &ids, 0).await;
    assert_eq!((answer.result, answer.count), (ConflictResult::Applied, 2));
    assert_eq!(counts(&core, &id).await, (None, Some(2)));

    step(&core, &change, ChangeStep::Commit).await.unwrap();
    assert_eq!(counts(&core, &id).await, (Some(1), Some(1)));
    let listed = list(&core, &id).await.conflicts;
    assert_eq!(listed.len(), 1);
    assert_eq!(
        (listed[0].id, listed[0].under_way),
        (ids[0], Some(KeptVersion::Remote))
    );
    assert_all_there(&world, &documents);

    core.resume(id.clone()).await.unwrap();
    until(&core, &id, |status| {
        is_in_step(status) && status.conflicts.is_none()
    })
    .await;
    assert_eq!(trashed(&world), [MINE]);
    assert_eq!(counts(&core, &id).await, (None, Some(1)));
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decision_that_is_refused_leaves_the_one_that_waits() {
    let world = world().await;
    let (daemon, id, _) = conflicting(&world).await;
    let core = daemon.core.clone();
    let seen = of(&core, &id, "a.txt").await;
    let change = waits(&core, &id, &seen, KeptVersion::Remote).await;
    let stale = Conflict {
        generation: "0".repeat(8),
        ..seen
    };
    for grace in [0, LONG] {
        let answer = keep(&core, &id, &stale, KeptVersion::Local, grace).await;
        assert_eq!(answer.result, ConflictResult::Changed);
    }
    step(&core, &change, ChangeStep::Commit).await.unwrap();
    until(&core, &id, |status| {
        is_in_step(status) && status.conflicts == Some(1)
    })
    .await;
    assert_eq!(trashed(&world), [MINE]);
    daemon.stop().await;
}

/// They are about different things: neither takes the place of the other.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_of_folders_and_a_conflict_wait_beside_each_other() {
    let world = world().await;
    let (mut daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    let pictures = with_pictures(&world, &core, &id).await;
    let choose = async || {
        let excluded = vec!["PIC".to_owned()];
        let chosen = core.apply_selection(caller(WINDOW), id.clone(), excluded, Vec::new(), LONG);
        let chosen = chosen.await.unwrap();
        assert_eq!(chosen.result, SelectionResult::Waiting);
        chosen.change.unwrap()
    };
    let conflict = of(&core, &id, "a.txt").await;
    // In both orders.
    let first = waits(&core, &id, &conflict, KeptVersion::Remote).await;
    let folders = choose().await;
    let version = waits(&core, &id, &conflict, KeptVersion::Remote).await;
    assert_eq!(
        ended(&mut daemon, &first).await.result,
        ChangeResult::Cancelled
    );
    for change in [&folders, &version] {
        step(&core, change, ChangeStep::Hold).await.unwrap();
    }
    assert_eq!(contents(&documents).len(), 4);
    assert_eq!(contents(&pictures).len(), PICTURES.len());

    step(&core, &folders, ChangeStep::Commit).await.unwrap();
    assert_eq!(of(&core, &id, "a.txt").await.under_way, None);
    step(&core, &version, ChangeStep::Commit).await.unwrap();
    until(&core, &id, |status| {
        is_in_step(status) && status.conflicts == Some(1) && !pictures.exists()
    })
    .await;
    let here = contents(&documents);
    assert_eq!(here.len(), 3, "{here:?}");
    assert_eq!(here["a.txt"], THEIRS);
    // The folder left this computer only.
    for file in PICTURES {
        let name = format!("{file}.txt");
        let there = world
            .microsoft
            .script(|script| script.content_of("PIC", &name));
        assert_eq!(there.as_deref(), Some(file.as_bytes()));
    }
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_version_goes_while_a_safety_stop_waits() {
    let world = world().await;
    let (mut daemon, id, documents) = conflicting(&world).await;
    let core = daemon.core.clone();
    with_pictures(&world, &core, &id).await;
    let conflict = of(&core, &id, "a.txt").await;
    let change = waits(&core, &id, &conflict, KeptVersion::Remote).await;
    step(&core, &change, ChangeStep::Hold).await.unwrap();
    // Half of all files.
    world.microsoft.script(|script| {
        let gone = PICTURES.map(|file| script.take(file)).to_vec();
        script
            .delta
            .insert("third", DeltaReply::Last(gone, "fourth"));
    });
    until(&core, &id, |status| {
        status.state == AccountState::SafetyStop
    })
    .await;
    is_error(&step(&core, &change, ChangeStep::Commit).await, "Failed");
    assert_eq!(
        ended(&mut daemon, &change).await.result,
        ChangeResult::Failed
    );
    for grace in [0, LONG] {
        let answer = keep(&core, &id, &conflict, KeptVersion::Remote, grace).await;
        assert_eq!(
            (answer.result, answer.change, answer.count),
            (ConflictResult::SafetyStop, None, 0)
        );
    }
    assert_eq!(of(&core, &id, "a.txt").await.under_way, None);
    assert_all_there(&world, &documents);
    // Both stay: that touches nothing.
    let answer = review_all(&core, WINDOW, &id, &[conflict.id], 0).await;
    assert_eq!((answer.result, answer.count), (ConflictResult::Applied, 1));
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_folder_there_is_nothing_to_decide() {
    let world = world().await;
    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    let sign_in = core.begin_sign_in(caller(WINDOW), "onedrive".to_owned(), None);
    let sign_in = sign_in.await.unwrap();
    let id = daemon.events.sign_in(&sign_in).await.1.unwrap();
    is_error(&core.conflicts(id.clone(), None, 10).await, "NoSyncRoot");
    let review = core.review_conflict(caller(WINDOW), id.clone(), 1, 0).await;
    is_error(&review, "NoSyncRoot");
    let status = core.account_status(id).await.unwrap();
    assert_eq!((status.conflicts, status.conflicts_reviewed), (None, None));
    daemon.stop().await;
}
