//! Choosing other folders for an account that syncs, through the interface's calls: a real folder, a real
//! state database, engine and trash, and a fake Graph. Above all, that no file is lost by it, whatever
//! happens in the seconds in which a choice can be taken back and while the folders leave.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use asya_drive_core::Core;
use asya_drive_ipc::{
    Backend as _, DaemonError, Event,
    types::{
        AccountState, AccountStatus, ActivityEntry, ActivityKind, ChangeOutcome, ChangeResult,
        ChangeStep, FolderFiles, IssueGroup, IssueSection, LeavingWait, OtherKind,
        PendingSelection, SelectionAnswer, SelectionPreview, SelectionResult, SetupResult,
        WhenStoreUnreachable,
    },
};
use common::{Account, Daemon, DeltaReply, KeyringState, World, caller, private_folder, root};
use serde_json::json;

/// The window whose calls these are, and another connection.
const WINDOW: u32 = 1;
const OTHER: u32 = 2;

/// A grace period that no test sees the end of, in seconds.
const LONG: u32 = 60;

/// One whose end a test waits for: long enough for the call that holds it.
const SHORT: u32 = 3;

/// Documents holds a.txt and the folder Old with old.txt; Pictures holds b.txt; c.txt is in no folder.
async fn world() -> World {
    let mut world = World::new(Some(KeyringState::Unlocked)).await;
    world.timing.check_now_gap = Duration::ZERO;
    world.timing.undo_hold = Duration::from_secs(600);
    // A look at the folders that would leave has all the time it needs, on a slow machine as well.
    world.timing.engine_end = Duration::from_secs(120);
    world.microsoft.script(|script| {
        let files = vec![
            root(),
            script.put_folder("DOC", "ROOT", "Documents"),
            script.put("F1", "DOC", "a.txt", "alpha"),
            script.put_folder("OLD", "DOC", "Old"),
            script.put("F4", "OLD", "old.txt", "ancient"),
            script.put_folder("PIC", "ROOT", "Pictures"),
            script.put("F2", "PIC", "b.txt", "beta"),
            script.put("F3", "ROOT", "c.txt", "gamma"),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    world
}

/// Signs in and waits until the drive is listed.
async fn add(world: &World, daemon: &mut Daemon) -> String {
    world
        .microsoft
        .script(|script| script.sign_in_as = Account::Personal);
    let core = &daemon.core;
    let sign_in = core.begin_sign_in(caller(WINDOW), "onedrive".to_owned(), None);
    let sign_in = sign_in.await.unwrap();
    let id = daemon.events.sign_in(&sign_in).await.1.unwrap();
    common::eventually(|| async {
        let status = core.folder_tree_status(id.clone()).await.unwrap();
        status.up_to_date && status.complete
    })
    .await;
    id
}

/// A core with an account that is in step with its folder.
async fn synced(world: &World) -> (Daemon, String, PathBuf) {
    let mut daemon = world.core().await;
    let id = add(world, &mut daemon).await;
    let folder = world.home().join("OneDrive");
    let path = folder.to_str().unwrap().to_owned();
    let core = &daemon.core;
    let check = core.check_sync_root(caller(WINDOW), id.clone(), path);
    let token = check.await.unwrap().check_token.unwrap();
    let setup = core.finish_setup(caller(WINDOW), id.clone(), token, Vec::new());
    assert_eq!(setup.await.unwrap().result, SetupResult::Ok);
    until_in_step(core, &id).await;
    (daemon, id, folder)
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

/// Waits until all is synced and no folder is to leave any more.
async fn until_in_step(core: &Core, id: &str) {
    until(core, id, |status| {
        status.state == AccountState::UpToDate && status.folders_leaving.is_none()
    })
    .await;
}

fn texts(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|&id| id.to_owned()).collect()
}

/// Has `from` leave out `excluded` after `grace` seconds.
async fn apply(
    core: &Core,
    from: u32,
    id: &str,
    excluded: &[&str],
    grace: u32,
) -> Result<SelectionAnswer, DaemonError> {
    core.apply_selection(
        caller(from),
        id.to_owned(),
        texts(excluded),
        Vec::new(),
        grace,
    )
    .await
}

/// The same from the window, which can take it back: the change's id.
async fn waits(core: &Core, id: &str, excluded: &[&str], grace: u32) -> String {
    let answer = apply(core, WINDOW, id, excluded, grace).await.unwrap();
    assert_eq!(answer.result, SelectionResult::Waiting);
    answer.change.unwrap()
}

/// The same at once.
async fn now(core: &Core, id: &str, excluded: &[&str]) {
    let answer = apply(core, WINDOW, id, excluded, 0).await.unwrap();
    assert_eq!(
        (answer.result, answer.change),
        (SelectionResult::Applied, None)
    );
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

async fn left_out(core: &Core, id: &str) -> Vec<String> {
    core.selection(id.to_owned()).await.unwrap().excluded
}

async fn preview(core: &Core, id: &str, excluded: &[&str]) -> SelectionPreview {
    let excluded = texts(excluded);
    let preview = core.preview_selection(caller(WINDOW), id.to_owned(), excluded, Vec::new(), None);
    preview.await.unwrap()
}

/// The entries of folders that went, the newest first.
async fn removed(core: &Core, id: &str) -> Vec<ActivityEntry> {
    let page = core.activity(id.to_owned(), None, 100).await.unwrap();
    let mut entries = page.entries;
    entries.retain(|entry| entry.kind == ActivityKind::RemovedHere);
    entries
}

/// The same once there is one: the end of a folder is shown a moment after the last step was made.
async fn told(core: &Core, id: &str) -> Vec<ActivityEntry> {
    common::eventually(|| async { !removed(core, id).await.is_empty() }).await;
    removed(core, id).await
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn trash(world: &World) -> PathBuf {
    world.trash()
}

/// What was changed on the drive so far.
fn changes(world: &World) -> Vec<String> {
    world.microsoft.script(|script| script.changes.clone())
}

fn assert_nothing_recycled(world: &World) {
    let changes = changes(world);
    assert!(
        !changes.iter().any(|one| one.starts_with("recycle")),
        "{changes:?}"
    );
}

fn is_error<T: std::fmt::Debug>(result: &Result<T, DaemonError>, name: &str) {
    let text = format!("{result:?}");
    assert!(text.starts_with(&format!("Err({name}(")), "{text}");
}

fn files(folder: &str, count: u64) -> Vec<FolderFiles> {
    vec![FolderFiles {
        folder: folder.to_owned(),
        count,
    }]
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_goes_to_the_trash_when_the_time_is_over() {
    let world = world().await;
    let (mut daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    // Held, so that its time cannot be over before all was looked at.
    let change = waits(&core, &id, &["DOC"], SHORT).await;
    step(&core, &change, ChangeStep::Hold).await.unwrap();
    // Until then nothing at all has changed, whoever asks.
    assert_eq!(left_out(&core, &id).await, Vec::<String>::new());
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    let waiting = core.pending_selection(caller(WINDOW), id.clone()).await;
    assert_eq!(
        waiting.unwrap(),
        PendingSelection {
            change: Some(change.clone()),
            excluded: texts(&["DOC"]),
        }
    );
    let others = core.pending_selection(caller(OTHER), id.clone()).await;
    assert_eq!(others.unwrap(), PendingSelection::default());

    step(&core, &change, ChangeStep::Release).await.unwrap();
    assert_eq!(
        ended(&mut daemon, &change).await,
        ChangeOutcome {
            result: ChangeResult::Applied,
            details: None,
        }
    );
    assert_eq!(left_out(&core, &id).await, ["DOC"]);
    until_in_step(&core, &id).await;
    assert!(!folder.join("Documents").exists());
    assert_eq!(read(&trash(&world).join("Documents/a.txt")), "alpha");
    assert_eq!(
        read(&trash(&world).join("Documents/Old/old.txt")),
        "ancient"
    );
    assert_eq!(read(&folder.join("Pictures/b.txt")), "beta");
    // The drive has them all.
    assert_eq!(changes(&world), Vec::<String>::new());

    let removed = told(&core, &id).await;
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0].name.as_deref(), Some("Documents"));
    assert_eq!((removed[0].folder.as_str(), removed[0].count), ("", 0));
    // One entry for the folder, whatever was in it.
    let entries = core.activity(id.clone(), None, 100).await.unwrap().entries;
    assert!(
        entries
            .iter()
            .all(|entry| entry.kind != ActivityKind::Trashed),
        "{entries:?}"
    );

    // It comes back when it is chosen again.
    now(&core, &id, &[]).await;
    until(&core, &id, |status| {
        status.state == AccountState::UpToDate && folder.join("Documents/Old/old.txt").exists()
    })
    .await;
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_choice_is_taken_back_held_let_go_and_made_at_once() {
    let world = world().await;
    let (mut daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let change = waits(&core, &id, &["DOC"], SHORT).await;
    step(&core, &change, ChangeStep::Hold).await.unwrap();
    // Longer than its time.
    tokio::time::sleep(Duration::from_secs((SHORT + 1).into())).await;
    assert_eq!(left_out(&core, &id).await, Vec::<String>::new());
    // Another connection has no say in it.
    for action in [ChangeStep::Release, ChangeStep::Commit, ChangeStep::Cancel] {
        let other = core.pending_change(caller(OTHER), change.clone(), action);
        is_error(&other.await, "UnknownChange");
    }
    step(&core, &change, ChangeStep::Cancel).await.unwrap();
    assert_eq!(
        ended(&mut daemon, &change).await.result,
        ChangeResult::Cancelled
    );
    is_error(
        &step(&core, &change, ChangeStep::Commit).await,
        "UnknownChange",
    );
    assert_eq!(left_out(&core, &id).await, Vec::<String>::new());
    assert!(folder.join("Documents/a.txt").exists());

    // A commit answers when the choice is written down.
    let change = waits(&core, &id, &["PIC"], LONG).await;
    step(&core, &change, ChangeStep::Hold).await.unwrap();
    step(&core, &change, ChangeStep::Release).await.unwrap();
    step(&core, &change, ChangeStep::Commit).await.unwrap();
    assert_eq!(left_out(&core, &id).await, ["PIC"]);
    until_in_step(&core, &id).await;
    assert!(!folder.join("Pictures").exists());
    assert_nothing_recycled(&world);
    daemon.stop().await;
}

/// The window closes, the account is signed out, the daemon stops: none of it makes the change.
#[tokio::test(flavor = "multi_thread")]
async fn a_choice_that_waits_goes_with_its_maker_its_account_and_the_daemon() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let gone = waits(&core, &id, &["DOC"], LONG).await;
    core.connection_closed(&caller(WINDOW));
    is_error(
        &step(&core, &gone, ChangeStep::Commit).await,
        "UnknownChange",
    );
    waits(&core, &id, &["DOC"], LONG).await;
    daemon.stop().await;
    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    until_in_step(&core, &id).await;
    let waiting = core.pending_selection(caller(WINDOW), id.clone()).await;
    assert_eq!(waiting.unwrap(), PendingSelection::default());
    assert_eq!(left_out(&core, &id).await, Vec::<String>::new());

    let change = waits(&core, &id, &["DOC"], LONG).await;
    let sign_out = core.sign_out(caller(OTHER), id.clone(), WhenStoreUnreachable::Refuse);
    let sign_out = sign_out.await.unwrap();
    assert_eq!(
        ended(&mut daemon, &change).await.result,
        ChangeResult::Cancelled
    );
    daemon.events.sign_out(&sign_out).await;
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    assert!(!trash(&world).join("Documents").exists());
    is_error(
        &apply(&core, WINDOW, &id, &["DOC"], 0).await,
        "UnknownAccount",
    );
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_newer_choice_takes_the_place_of_the_one_that_waits() {
    let world = world().await;
    let (mut daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let first = waits(&core, &id, &["DOC"], LONG).await;
    // One that is refused takes nobody's place.
    is_error(
        &apply(&core, WINDOW, &id, &["GONE"], LONG).await,
        "UnknownFolder",
    );
    let second = waits(&core, &id, &["PIC"], LONG).await;
    assert_eq!(
        ended(&mut daemon, &first).await.result,
        ChangeResult::Cancelled
    );
    step(&core, &second, ChangeStep::Commit).await.unwrap();
    assert_eq!(left_out(&core, &id).await, ["PIC"]);

    // Somebody else's choice is not written over by one that was made before it.
    let late = waits(&core, &id, &["DOC"], LONG).await;
    let answer = apply(&core, OTHER, &id, &["PIC", "OLD"], 0).await.unwrap();
    assert_eq!(answer.result, SelectionResult::Applied);
    is_error(&step(&core, &late, ChangeStep::Commit).await, "Failed");
    let end = ended(&mut daemon, &late).await;
    assert_eq!(end.result, ChangeResult::Failed);
    assert!(end.details.is_some());
    assert_eq!(left_out(&core, &id).await, ["OLD", "PIC"]);
    until_in_step(&core, &id).await;
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    assert_nothing_recycled(&world);
    daemon.stop().await;
}

/// Unchecked, checked and unchecked again without waiting for anything: what is here in the end is what
/// was chosen last, and every content is somewhere.
#[tokio::test(flavor = "multi_thread")]
async fn quick_choices_one_after_the_other_lose_nothing() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    for _ in 0..4 {
        now(&core, &id, &["DOC", "PIC"]).await;
        now(&core, &id, &["OLD"]).await;
    }
    until(&core, &id, |status| {
        status.state == AccountState::UpToDate
            && status.folders_leaving.is_none()
            && folder.join("Documents/a.txt").exists()
            && folder.join("Pictures/b.txt").exists()
            && !folder.join("Documents/Old").exists()
    })
    .await;
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    assert_eq!(read(&folder.join("Pictures/b.txt")), "beta");
    assert_nothing_recycled(&world);
    daemon.stop().await;
}

/// The user works in the folder while the toast is there: the change and the new file go up before the folder
/// leaves, and what the drive never gets stays.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_changed_in_the_folder_meanwhile_is_not_lost() {
    let world = world().await;
    let (mut daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let documents = folder.join("Documents");
    let change = waits(&core, &id, &["DOC"], LONG).await;
    // The engine cannot take them before the folder is left out.
    core.pause(id.clone()).await.unwrap();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    fs::write(documents.join("a.txt"), "alpha and more").unwrap();
    fs::write(documents.join("new.txt"), "never synced").unwrap();
    common::link(&documents.join("a.txt"), &documents.join("link"));
    // Saved again as it was: nothing of it has to go up, and it leaves like one nobody touched.
    fs::write(documents.join("Old/old.txt"), "ancient").unwrap();

    let shown = preview(&core, &id, &["DOC"]).await;
    assert!(shown.two_way);
    assert_eq!(shown.unuploaded, Some(files("Documents", 2)));
    assert_eq!(shown.local_only, Some(files("Documents", 1)));
    step(&core, &change, ChangeStep::Commit).await.unwrap();
    assert_eq!(
        ended(&mut daemon, &change).await.result,
        ChangeResult::Applied
    );
    // A paused account keeps it all, and says what it waits for.
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(status.folders_leaving, Some(1));
    assert_eq!(status.leaving_waits_for, Some(LeavingWait::Paused));
    assert!(documents.join("Old/old.txt").exists());

    core.resume(id.clone()).await.unwrap();
    until_in_step(&core, &id).await;
    for (name, content) in [("a.txt", "alpha and more"), ("new.txt", "never synced")] {
        let there = world
            .microsoft
            .script(|script| script.content_of("DOC", name));
        assert_eq!(there.as_deref(), Some(content.as_bytes()), "{name}");
        assert_eq!(read(&trash(&world).join(name)), content);
        assert!(!documents.join(name).exists(), "{name}");
    }
    assert!(!documents.join("Old").exists());
    // With its folder or by itself.
    let trashed = ["Old/old.txt", "old.txt"].map(|at| trash(&world).join(at));
    let trashed: Vec<_> = trashed.iter().filter(|at| at.exists()).collect();
    assert_eq!(trashed.len(), 1, "{trashed:?}");
    assert_eq!(read(trashed[0]), "ancient");
    assert!(documents.join("link").is_symlink());
    let removed = told(&core, &id).await;
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0].count, 1);
    // What stayed is told where links are told of, as good to know, and nothing is left to do.
    for (group, section, expected) in [
        (IssueGroup::Links, IssueSection::Info, &["link"][..]),
        (IssueGroup::OnlyHere, IssueSection::Fix, &[][..]),
    ] {
        let page = core.sync_issue_items(id.clone(), group, section, None, 100);
        let items = page.await.unwrap().items;
        let names: Vec<_> = items.iter().map(|item| item.name.as_str()).collect();
        assert_eq!(names, expected, "{group:?}");
    }
    assert_nothing_recycled(&world);
    daemon.stop().await;
}

/// Nothing goes to the drive before the user agreed to that, also not of a folder that leaves: what is new
/// or was changed stays, and the preview says so.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_that_only_downloads_keeps_what_is_new_and_changed() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    daemon.core.pause(id.clone()).await.unwrap();
    daemon.stop().await;
    // Its account file, as it was written before that was asked, does not say.
    let mut file = world.account_file_json();
    let of_folder = file["accounts"][0]["folder"].as_object_mut().unwrap();
    assert_eq!(of_folder.remove("two_way"), Some(true.into()));
    fs::write(world.account_file(), file.to_string()).unwrap();
    let documents = folder.join("Documents");
    fs::write(documents.join("a.txt"), "alpha and more").unwrap();
    fs::write(documents.join("new.txt"), "never synced").unwrap();
    // Saved again as it was: that is no change, and it goes.
    fs::write(documents.join("Old/old.txt"), "ancient").unwrap();

    let daemon = world.core().await;
    let core = daemon.core.clone();
    // Before an engine looked at it, and after.
    for runs in [false, true] {
        if runs {
            core.resume(id.clone()).await.unwrap();
            until_in_step(&core, &id).await;
        } else {
            until(&core, &id, |status| status.state == AccountState::Paused).await;
        }
        let shown = preview(&core, &id, &["DOC"]).await;
        assert!(!shown.two_way);
        assert_eq!(shown.unuploaded, Some(Vec::new()), "{runs}");
        assert_eq!(shown.local_only, Some(files("Documents", 2)), "{runs}");
    }
    now(&core, &id, &["DOC"]).await;
    let removed = told(&core, &id).await;
    assert_eq!(removed.len(), 1, "{removed:?}");
    assert_eq!(removed[0].count, 2);
    until_in_step(&core, &id).await;
    assert_eq!(read(&documents.join("a.txt")), "alpha and more");
    assert_eq!(read(&documents.join("new.txt")), "never synced");
    assert!(!documents.join("Old").exists());
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// How much is in the trash is known while the account is paused, also right after a start, when no engine
/// ran yet that could say.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_account_says_what_is_in_the_trash_after_a_start() {
    let world = world().await;
    let (daemon, id, _) = synced(&world).await;
    now(&daemon.core, &id, &["DOC"]).await;
    told(&daemon.core, &id).await;
    until_in_step(&daemon.core, &id).await;
    let status = daemon.core.sync_root_status(id.clone()).await.unwrap();
    let before = status.trashed_bytes;
    // "alpha" and "ancient".
    assert_eq!(before, Some(12));
    daemon.core.pause(id.clone()).await.unwrap();
    daemon.stop().await;

    let daemon = world.core().await;
    let core = daemon.core.clone();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    let status = core.sync_root_status(id.clone()).await.unwrap();
    assert_eq!(status.trashed_bytes, before);
    // The user empties the trash.
    fs::remove_dir_all(trash(&world)).unwrap();
    let status = core.sync_root_status(id.clone()).await.unwrap();
    assert_eq!(status.trashed_bytes, Some(0));
    daemon.stop().await;

    // What cannot be read is not nothing.
    let mut journals = 0;
    for entry in fs::read_dir(world.state_folder().join("state")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|end| end == "journal") {
            fs::write(path, "no journal at all").unwrap();
            journals += 1;
        }
    }
    assert_eq!(journals, 1);
    let daemon = world.core().await;
    let core = daemon.core.clone();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    let status = core.sync_root_status(id.clone()).await.unwrap();
    assert_eq!(status.trashed_bytes, None);
    // The rest is known all the same.
    assert!(status.free_bytes.is_some());
    daemon.stop().await;
}

/// The folder has another name and place on the drive by the time the choice is made: it is the same one.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_was_moved_on_the_drive_meanwhile_is_the_one_that_leaves() {
    let world = world().await;
    let (mut daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let change = waits(&core, &id, &["OLD", "PIC"], LONG).await;
    world.microsoft.script(|script| {
        let moved = script.put_folder("OLD", "ROOT", "Archive");
        // The other one is not there any more: it is passed over.
        let gone = [
            script.take("F2"),
            json!({ "id": "PIC", "deleted": {}, "folder": {} }),
        ];
        script.items.remove("PIC");
        let page = [vec![moved], gone.to_vec()].concat();
        script
            .delta
            .insert("first", DeltaReply::Last(page, "second"));
    });
    until(&core, &id, |status| {
        status.state == AccountState::UpToDate
            && folder.join("Archive/old.txt").exists()
            && !folder.join("Pictures").exists()
    })
    .await;
    step(&core, &change, ChangeStep::Commit).await.unwrap();
    assert_eq!(
        ended(&mut daemon, &change).await.result,
        ChangeResult::Applied
    );
    assert_eq!(left_out(&core, &id).await, ["OLD"]);
    until_in_step(&core, &id).await;
    assert!(!folder.join("Archive").exists());
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    assert_eq!(told(&core, &id).await[0].name.as_deref(), Some("Archive"));
    assert_nothing_recycled(&world);
    daemon.stop().await;
}

/// The daemon ends right after the choice was written down, and before anything went.
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_goes_on_with_what_is_to_leave() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    daemon.core.pause(id.clone()).await.unwrap();
    now(&daemon.core, &id, &["DOC"]).await;
    daemon.stop().await;
    assert!(folder.join("Documents/a.txt").exists());

    let daemon = world.core().await;
    let core = daemon.core.clone();
    let status = until(&core, &id, |status| status.folders_leaving.is_some()).await;
    assert_eq!(
        (status.folders_leaving, status.leaving_waits_for),
        (Some(1), Some(LeavingWait::Paused))
    );
    let page = core.list_remote_folders(id.clone(), None, None, 10).await;
    let page = page.unwrap();
    let of = |name: &str| {
        let folder = page.subfolders.iter().find(|folder| folder.name == name);
        let folder = folder.unwrap();
        (folder.excluded, folder.partly, folder.leaving)
    };
    assert_eq!(of("Documents"), (true, false, true));
    assert_eq!(of("Pictures"), (false, false, false));
    core.resume(id.clone()).await.unwrap();
    until_in_step(&core, &id).await;
    assert!(!folder.join("Documents").exists());
    assert_eq!(told(&core, &id).await.len(), 1);
    let page = core.list_remote_folders(id.clone(), None, None, 10).await;
    let page = page.unwrap();
    assert!(page.subfolders.iter().all(|folder| !folder.leaving));

    // A choice for something deeper shows on the way down.
    now(&core, &id, &["OLD"]).await;
    let page = core.list_remote_folders(id.clone(), None, None, 10).await;
    let documents = page.unwrap().subfolders.remove(0);
    assert_eq!((documents.excluded, documents.partly), (false, true));
    daemon.stop().await;
}

/// What the user does with a folder that waits to leave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByHand {
    Deleted,
    MovedAway,
}

/// The account is paused, the folder left out, and the user takes it away by hand: they were just told that
/// nothing on the drive is deleted by this. Then they choose it again, and go on.
async fn comes_back_after(by_hand: ByHand, restarts: bool) {
    let world = world().await;
    let (mut daemon, id, folder) = synced(&world).await;
    let documents = folder.join("Documents");
    let backup = world.home().join("Backup");
    daemon.core.pause(id.clone()).await.unwrap();
    until(&daemon.core, &id, |status| {
        status.state == AccountState::Paused
    })
    .await;
    now(&daemon.core, &id, &["DOC"]).await;
    match by_hand {
        ByHand::Deleted => fs::remove_dir_all(&documents).unwrap(),
        ByHand::MovedAway => fs::rename(&documents, &backup).unwrap(),
    }
    if restarts {
        daemon.stop().await;
        daemon = world.core().await;
    }
    now(&daemon.core, &id, &[]).await;
    if restarts {
        // What is known of it does not end with the daemon.
        daemon.stop().await;
        daemon = world.core().await;
    }
    let core = daemon.core.clone();
    core.resume(id.clone()).await.unwrap();
    until(&core, &id, |status| {
        assert_ne!(status.state, AccountState::SafetyStop, "{by_hand:?}");
        status.state == AccountState::UpToDate && documents.join("Old/old.txt").exists()
    })
    .await;
    assert_eq!(read(&documents.join("a.txt")), "alpha");
    assert_eq!(read(&documents.join("Old/old.txt")), "ancient");
    assert_eq!(read(&folder.join("Pictures/b.txt")), "beta");
    if by_hand == ByHand::MovedAway {
        assert_eq!(read(&backup.join("a.txt")), "alpha");
        assert_eq!(read(&backup.join("Old/old.txt")), "ancient");
    }
    assert_nothing_recycled(&world);
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_deleted_here_while_left_out_comes_back_when_it_is_chosen_again() {
    comes_back_after(ByHand::Deleted, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn it_comes_back_over_restarts_too() {
    comes_back_after(ByHand::Deleted, true).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_moved_away_while_left_out_comes_back_when_it_is_chosen_again() {
    comes_back_after(ByHand::MovedAway, false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_moved_away_comes_back_over_restarts_too() {
    comes_back_after(ByHand::MovedAway, true).await;
}

/// Leaves out Documents, in which `a.txt` was changed while the account was paused, and goes on until all
/// that can leave did.
async fn leaves_but_for_a_txt(core: &Core, id: &str, documents: &Path) {
    now(core, id, &["DOC"]).await;
    core.resume(id.to_owned()).await.unwrap();
    until(core, id, |_| !documents.join("Old").exists()).await;
    // Were it to take the file as well, it would do so now.
    for _ in 0..5 {
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A program still writes into a file of the folder: it stays until that is done, and then goes up first. A Mac
/// does not say that one does (ARCHITECTURE §8).
#[cfg(not(target_os = "macos"))]
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_is_open_stays_until_it_is_closed_and_uploaded() {
    use std::io::Write as _;

    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let documents = folder.join("Documents");
    core.pause(id.clone()).await.unwrap();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    let mut open = fs::File::options()
        .append(true)
        .open(documents.join("a.txt"))
        .unwrap();
    open.write_all(b" and more").unwrap();
    leaves_but_for_a_txt(&core, &id, &documents).await;
    assert_eq!(read(&documents.join("a.txt")), "alpha and more");
    assert!(!trash(&world).join("a.txt").exists());
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(status.folders_leaving, Some(1));

    open.write_all(b", to the end").unwrap();
    drop(open);
    until_in_step(&core, &id).await;
    let whole = "alpha and more, to the end";
    let content = world
        .microsoft
        .script(|script| script.content_of("DOC", "a.txt"));
    assert_eq!(content.as_deref(), Some(whole.as_bytes()));
    assert!(!documents.join("a.txt").exists());
    assert_nothing_recycled(&world);
    daemon.stop().await;
}

/// A changed file that nobody may read can be neither compared nor uploaded: it stays as it is.
#[tokio::test(flavor = "multi_thread")]
async fn a_file_that_cannot_be_read_stays() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let documents = folder.join("Documents");
    let file = documents.join("a.txt");
    core.pause(id.clone()).await.unwrap();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    fs::write(&file, "alpha and more").unwrap();
    common::system::let_read(&file, false);
    // Nobody is told that it goes up first.
    let shown = preview(&core, &id, &["DOC"]).await;
    assert_eq!(shown.unuploaded, Some(Vec::new()));
    assert_eq!(shown.local_only, Some(files("Documents", 1)));
    leaves_but_for_a_txt(&core, &id, &documents).await;
    assert!(file.exists());
    assert!(!trash(&world).join("a.txt").exists());
    let content = world
        .microsoft
        .script(|script| script.content_of("DOC", "a.txt"));
    assert_eq!(content.as_deref(), Some(&b"alpha"[..]));
    daemon.stop().await;
    common::system::let_read(&file, true);
    assert_eq!(read(&file), "alpha and more");
    assert_nothing_recycled(&world);
}

/// The daemon is ended by force while the folder leaves: a file is in the trash, and the database only knows
/// that this was about to happen. That is no deletion of the user's, whether the folder is still left out or
/// chosen again.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_while_a_folder_leaves_deletes_nothing_on_the_drive() {
    for chosen_again in [false, true] {
        let world = world().await;
        let (daemon, id, folder) = synced(&world).await;
        let documents = folder.join("Documents");
        daemon.core.pause(id.clone()).await.unwrap();
        now(&daemon.core, &id, &["DOC"]).await;
        daemon.stop().await;
        let database = world.state_folder().join(format!("state/{id}.sqlite3"));
        let database = rusqlite::Connection::open(database).unwrap();
        let marked = database.execute(
            "UPDATE base_item SET removing = 'local' WHERE item_id = 'F1'",
            [],
        );
        assert_eq!(marked.unwrap(), 1);
        database.close().unwrap();
        fs::create_dir_all(trash(&world)).unwrap();
        fs::rename(documents.join("a.txt"), trash(&world).join("a.txt")).unwrap();

        let daemon = world.core().await;
        let core = daemon.core.clone();
        if chosen_again {
            now(&core, &id, &[]).await;
        }
        core.resume(id.clone()).await.unwrap();
        if chosen_again {
            until(&core, &id, |status| {
                status.state == AccountState::UpToDate && documents.join("a.txt").exists()
            })
            .await;
            assert_eq!(read(&documents.join("a.txt")), "alpha");
            assert_eq!(read(&documents.join("Old/old.txt")), "ancient");
        } else {
            until_in_step(&core, &id).await;
            assert!(!documents.exists());
        }
        assert_eq!(read(&trash(&world).join("a.txt")), "alpha");
        assert_nothing_recycled(&world);
        daemon.stop().await;
    }
}

/// The folder has another name on the drive after it left, and a new one is in its old place: what happens
/// in that one is told as anywhere else.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_folder_in_the_old_place_is_told_of() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let documents = folder.join("Documents");
    now(&core, &id, &["DOC"]).await;
    until_in_step(&core, &id).await;
    assert!(!documents.exists());
    world.microsoft.script(|script| {
        let page = vec![
            script.put_folder("DOC", "ROOT", "Archive"),
            script.put_folder("NEW", "ROOT", "Documents"),
            script.put("N1", "NEW", "one.txt", "one"),
            script.put("N2", "NEW", "two.txt", "two"),
            script.put("N3", "NEW", "three.txt", "three"),
        ];
        script
            .delta
            .insert("first", DeltaReply::Last(page, "second"));
    });
    until(&core, &id, |status| {
        status.state == AccountState::UpToDate && documents.join("three.txt").exists()
    })
    .await;
    assert!(!folder.join("Archive").exists());
    world.microsoft.script(|script| {
        let page = vec![script.take("N1")];
        script
            .delta
            .insert("second", DeltaReply::Last(page, "third"));
    });
    until(&core, &id, |status| {
        status.state == AccountState::UpToDate && !documents.join("one.txt").exists()
    })
    .await;
    common::eventually(|| async {
        let page = core.activity(id.clone(), None, 100).await.unwrap();
        page.entries.iter().any(|entry| {
            entry.kind == ActivityKind::Trashed && entry.name.as_deref() == Some("one.txt")
        })
    })
    .await;
    daemon.stop().await;
}

/// The drive has a newer version that did not come down: what is here is not what the drive has, so it does
/// not go, and the preview says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_preview_counts_an_older_version_among_what_stays() {
    let world = world().await;
    let (daemon, id, _) = synced(&world).await;
    let core = daemon.core.clone();
    core.pause(id.clone()).await.unwrap();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    assert_eq!(
        preview(&core, &id, &["DOC"]).await.local_only,
        Some(Vec::new())
    );
    world.microsoft.script(|script| {
        let page = vec![script.put("F1", "DOC", "a.txt", "alpha the second")];
        script
            .delta
            .insert("first", DeltaReply::Last(page, "second"));
    });
    common::eventually(|| async {
        core.check_now(id.clone()).await.unwrap();
        preview(&core, &id, &["DOC"]).await.local_only == Some(files("Documents", 1))
    })
    .await;
    assert_eq!(
        preview(&core, &id, &["DOC"]).await.unuploaded,
        Some(Vec::new())
    );
    daemon.stop().await;
}

/// OneDrive cannot hold every name Linux and a Mac can: such a file never goes up, also when no engine has said so
/// yet. Windows itself takes no such name.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_preview_knows_the_names_the_drive_cannot_hold() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    core.pause(id.clone()).await.unwrap();
    until(&core, &id, |status| status.state == AccountState::Paused).await;
    let documents = folder.join("Documents");
    fs::write(documents.join("new.txt"), "new").unwrap();
    fs::write(documents.join("why?"), "new").unwrap();
    fs::create_dir_all(documents.join("New/12:30")).unwrap();
    fs::write(documents.join("New/fits.txt"), "new").unwrap();
    fs::write(documents.join("New/12:30/fits.txt"), "new").unwrap();
    let shown = preview(&core, &id, &["DOC"]).await;
    assert_eq!(shown.unuploaded, Some(files("Documents", 2)));
    assert_eq!(shown.local_only, Some(files("Documents", 2)));
    daemon.stop().await;
}

/// The window asks at every box, and waits only for the last answer.
#[tokio::test(flavor = "multi_thread")]
async fn the_newest_preview_is_always_answered() {
    let world = world().await;
    let (daemon, id, _) = synced(&world).await;
    let core = daemon.core.clone();
    let ask = |excluded: &[&str]| {
        core.preview_selection(
            caller(WINDOW),
            id.clone(),
            texts(excluded),
            Vec::new(),
            None,
        )
    };
    let (first, second, last) = tokio::join!(ask(&["DOC"]), ask(&["PIC"]), ask(&["DOC", "PIC"]));
    // An older one was either faster or is ended.
    for older in [first, second] {
        assert!(
            matches!(older, Ok(_) | Err(DaemonError::Failed(_))),
            "{older:?}"
        );
    }
    assert_eq!(last.unwrap().remove_folders, 2);
    daemon.stop().await;
}

/// Without a trash nothing is removed, the user is told, and it goes on by itself once there is one.
#[tokio::test(flavor = "multi_thread")]
async fn a_trash_that_takes_nothing_keeps_the_folder_here() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let data = world.machine().data_home;
    fs::create_dir_all(&data).unwrap();
    // A file is in its place.
    let in_the_way = data.join("Trash");
    let before = data.join("Trash before");
    let had_one = in_the_way.exists();
    if had_one {
        fs::rename(&in_the_way, &before).unwrap();
    }
    fs::write(&in_the_way, "").unwrap();
    now(&core, &id, &["DOC"]).await;
    until(&core, &id, |status| {
        status.leaving_waits_for == Some(LeavingWait::Trash)
    })
    .await;
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    assert_eq!(read(&folder.join("Documents/Old/old.txt")), "ancient");
    assert_eq!(removed(&core, &id).await, Vec::new());

    fs::remove_file(&in_the_way).unwrap();
    if had_one && let Err(error) = fs::rename(&before, &in_the_way) {
        // The daemon was quicker, and made itself a new one.
        assert!(in_the_way.is_dir(), "{error}");
    }
    until_in_step(&core, &id).await;
    assert!(!folder.join("Documents").exists());
    assert_eq!(read(&trash(&world).join("Documents/a.txt")), "alpha");
    daemon.stop().await;
}

/// While a safety stop or the folder itself waits for the user nothing is chosen, and a choice whose time
/// ends then fails.
#[tokio::test(flavor = "multi_thread")]
async fn no_folder_leaves_while_something_is_wrong() {
    let world = world().await;
    let (mut daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let change = waits(&core, &id, &["PIC"], LONG).await;
    world.microsoft.script(|script| {
        let gone = vec![script.take("F1"), script.take("F3"), script.take("F4")];
        script
            .delta
            .insert("first", DeltaReply::Last(gone, "second"));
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
        let answer = apply(&core, WINDOW, &id, &["PIC"], grace).await.unwrap();
        assert_eq!(
            (answer.result, answer.change),
            (SelectionResult::SafetyStop, None)
        );
    }
    assert_eq!(left_out(&core, &id).await, Vec::<String>::new());
    assert_eq!(read(&folder.join("Pictures/b.txt")), "beta");
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_folder_is_chosen_for_a_sync_folder_that_is_gone() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    fs::rename(&folder, world.home().join("Moved")).unwrap();
    until(&core, &id, |status| {
        status.state == AccountState::FolderProblem
    })
    .await;
    let answer = apply(&core, WINDOW, &id, &["PIC"], 0).await.unwrap();
    assert_eq!(answer.result, SelectionResult::FolderProblem);
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preview_says_what_comes_and_goes_and_changes_nothing() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = daemon.core.clone();
    let nothing = preview(&core, &id, &[]).await;
    assert_eq!(nothing.download_bytes, Some(0));
    assert_eq!((nothing.remove_folders, nothing.remove_bytes), (0, 0));
    assert_eq!(nothing.unuploaded, Some(Vec::new()));

    // A folder below another that goes is not counted.
    let both = preview(&core, &id, &["DOC", "OLD", "PIC"]).await;
    assert_eq!((both.remove_folders, both.remove_bytes), (2, 16));
    assert_eq!(both.download_bytes, Some(0));
    assert!(both.free_bytes.is_some() && both.disk_bytes.is_some() && both.space.is_some());
    assert_eq!(both.present_unchecked, None);
    // The same choice said otherwise has the same name, another one has another.
    assert_eq!(preview(&core, &id, &["PIC", "DOC"]).await.id, both.id);
    assert_ne!(preview(&core, &id, &["PIC"]).await.id, both.id);
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    assert_eq!(left_out(&core, &id).await, Vec::<String>::new());

    now(&core, &id, &["DOC"]).await;
    until_in_step(&core, &id).await;
    // One comes back without the folder in it, another one goes.
    let next = preview(&core, &id, &["OLD", "PIC"]).await;
    assert_eq!(next.download_bytes, Some(5));
    assert_eq!((next.remove_folders, next.remove_bytes), (1, 4));
    // Everything below a folder that is checked comes, whatever was left out in it.
    let include = core.preview_selection(
        caller(WINDOW),
        id.clone(),
        texts(&["OLD"]),
        texts(&["DOC"]),
        None,
    );
    assert_eq!(include.await.unwrap().download_bytes, Some(12));
    let unknown = core.preview_selection(
        caller(WINDOW),
        id.clone(),
        texts(&["GONE"]),
        Vec::new(),
        None,
    );
    is_error(&unknown.await, "UnknownFolder");
    daemon.stop().await;
}

/// Before there is a folder the choice is only written down, and a preview tells what of it is already in
/// the folder the user has in mind.
#[tokio::test(flavor = "multi_thread")]
async fn an_account_without_a_folder_can_be_asked_and_told_too() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon).await;
    let core = daemon.core.clone();
    let folder = world.home().join("Mine");
    private_folder(&folder);
    private_folder(&folder.join("Pictures"));
    let path = folder.to_str().unwrap().to_owned();
    let check = core.check_sync_root(caller(WINDOW), id.clone(), path);
    let token = check.await.unwrap().check_token.unwrap();
    let ask = |from, token: String| {
        core.preview_selection(
            caller(from),
            id.clone(),
            texts(&["DOC", "PIC"]),
            Vec::new(),
            Some(token),
        )
    };
    let shown = ask(WINDOW, token.clone()).await.unwrap();
    assert_eq!(shown.present_unchecked, Some(1));
    assert_eq!((shown.download_bytes, shown.remove_folders), (Some(5), 0));
    assert!(shown.space.is_some());
    // The token is another connection's, or nobody's.
    is_error(&ask(OTHER, token).await, "UnknownCheck");
    is_error(&ask(WINDOW, "0".repeat(32)).await, "UnknownCheck");
    let shown = preview(&core, &id, &["DOC"]).await;
    assert_eq!((shown.download_bytes, shown.space), (Some(9), None));

    now(&core, &id, &["DOC"]).await;
    assert_eq!(left_out(&core, &id).await, ["DOC"]);
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(status.folders_leaving, None);
    assert!(folder.join("Pictures").exists());
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_cannot_be_chosen_is_listed_with_its_kind() {
    let world = world().await;
    world.microsoft.script(|script| {
        let mut notebook = script.put_folder("NOTE", "ROOT", "Notes");
        notebook.as_object_mut().unwrap().remove("folder");
        notebook["package"] = json!({ "type": "oneNote" });
        let shared = json!({
            "id": "SHARE", "name": "Team",
            "parentReference": { "id": "ROOT" },
            "remoteItem": { "id": "X!1", "name": "Team", "folder": {} },
        });
        // Longer than any system takes, in whatever it counts.
        let long = "ü".repeat(260);
        let files = vec![
            root(),
            notebook,
            shared,
            script.put_folder("LONG", "ROOT", &long),
            script.put_folder("DOC", "ROOT", "Documents"),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon).await;
    let core = daemon.core.clone();
    let mut after = None;
    let mut found = Vec::new();
    loop {
        let page = core.list_remote_others(id.clone(), None, after, 2).await;
        let page = page.unwrap();
        assert!(!page.others.is_empty() && page.others.len() <= 2);
        found.extend(
            page.others
                .iter()
                .map(|other| (other.id.clone(), other.kind)),
        );
        let last = page.others.last().unwrap();
        after = Some((last.name.clone(), last.id.clone()));
        if !page.more {
            break;
        }
    }
    let kind = |id: &str, kind| (id.to_owned(), kind);
    assert_eq!(
        found,
        [
            kind("NOTE", OtherKind::Notebook),
            kind("SHARE", OtherKind::SharedFolder),
            kind("LONG", OtherKind::Name),
        ]
    );
    let none = core.list_remote_others(id.clone(), Some("GONE".to_owned()), None, 2);
    is_error(&none.await, "UnknownFolder");
    daemon.stop().await;
}
