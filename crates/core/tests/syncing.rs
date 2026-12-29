//! An account's sync folder from its setup to its end, through the interface's calls: a real folder,
//! a real state database and engine, and a fake Graph that gives the files.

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
        AbsentFolder, AccountState, AccountStatus, ActivityKind, AdoptResult, FolderCheck,
        FolderCheckResult, FolderProblem, FolderRefusal, IssueGroup, IssueSection, SafetyStop,
        SetupResult, ShowResult, SignOutResult, SignOutStep, StopAnswer, StopChoice, StopReason,
        StopSide, StopSort, TreeNotice, WhenStoreUnreachable,
    },
};
use asya_drive_test_bus::keyring::KeyringState;
use common::{Account, Daemon, DeltaReply, Script, Unwritable, World, caller, deleted, root};

/// The window whose calls these are.
const WINDOW: u32 = 1;

async fn world() -> World {
    let mut world = World::new(Some(KeyringState::Unlocked)).await;
    // A look now is how a test has the feed and the engine see what it changed.
    world.timing.check_now_gap = Duration::ZERO;
    world.microsoft.script(|script| {
        let files = vec![
            root(),
            script.put_folder("DOC", "ROOT", "Documents"),
            script.put("F1", "DOC", "a.txt", "alpha"),
            script.put_folder("PIC", "ROOT", "Pictures"),
            script.put("F2", "PIC", "b.txt", "beta"),
            script.put("F3", "ROOT", "c.txt", "gamma"),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    world
}

/// Signs `account` in and waits until its drive is listed.
async fn add(world: &World, daemon: &mut Daemon, account: Account) -> String {
    world.microsoft.script(|script| script.sign_in_as = account);
    let core = &daemon.core;
    let sign_in = core.begin_sign_in(caller(WINDOW), "onedrive".to_owned(), None);
    let sign_in = sign_in.await.unwrap();
    let id = daemon.events.sign_in(&sign_in).await.1.unwrap();
    let deadline = Instant::now() + common::WAIT;
    loop {
        let status = core.folder_tree_status(id.clone()).await.unwrap();
        if status.up_to_date && status.complete {
            return id;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits until the account's status is as `accept` wants, having everything looked at meanwhile.
async fn until(core: &Core, id: &str, accept: impl Fn(&AccountStatus) -> bool) -> AccountStatus {
    let deadline = Instant::now() + common::WAIT;
    loop {
        let status = core.account_status(id.to_owned()).await.unwrap();
        if accept(&status) {
            return status;
        }
        if Instant::now() >= deadline {
            let tree = core.folder_tree_status(id.to_owned()).await;
            panic!("still {status:?}, and the tree {tree:?}");
        }
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn until_state(core: &Core, id: &str, state: AccountState) -> AccountStatus {
    until(core, id, |status| status.state == state).await
}

/// Only waits until the account's status is as `accept` wants: what has to happen for it, the core
/// does by itself. [`until`] would hide that it does not.
async fn waited(core: &Core, id: &str, accept: impl Fn(&AccountStatus) -> bool) -> AccountStatus {
    let deadline = Instant::now() + common::WAIT;
    loop {
        let status = core.account_status(id.to_owned()).await.unwrap();
        if accept(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn waited_state(core: &Core, id: &str, state: AccountState) -> AccountStatus {
    waited(core, id, |status| status.state == state).await
}

/// Lets the core go on until `count` has risen by `more`: for what must not happen meanwhile. It is
/// the core's own steps that are counted, so on a slow computer they take longer too.
async fn steps(world: &World, more: usize, count: impl Fn(&Script) -> usize) {
    let now = || world.microsoft.script(|script| count(script));
    let goal = now() + more;
    common::eventually(|| std::future::ready(now() >= goal)).await;
}

/// `steps` of the change feed.
async fn rounds(world: &World, more: usize) {
    steps(world, more, |script| script.delta_requests.len()).await;
}

/// Waits until `check` holds, having everything looked at meanwhile.
async fn looking(core: &Core, id: &str, check: impl Fn() -> bool) {
    until(core, id, |_| check()).await;
}

async fn check(core: &Core, id: &str, path: &Path) -> FolderCheck {
    let path = path.to_str().unwrap().to_owned();
    core.check_sync_root(caller(WINDOW), id.to_owned(), path)
        .await
        .unwrap()
}

/// Makes `path` the account's folder, leaving `excluded` out.
async fn set_up_at(core: &Core, id: &str, path: &Path, excluded: &[&str]) {
    let token = check(core, id, path).await.check_token.unwrap();
    let excluded = excluded.iter().map(|&id| id.to_owned()).collect();
    let answer = core
        .finish_setup(caller(WINDOW), id.to_owned(), token, excluded)
        .await
        .unwrap();
    assert_eq!(answer.result, SetupResult::Ok, "{answer:?}");
}

/// A core with a personal account that is in step with its folder.
async fn synced(world: &World) -> (Daemon, String, PathBuf) {
    let mut daemon = world.core().await;
    let id = add(world, &mut daemon, Account::Personal).await;
    let folder = world.home().join("OneDrive");
    set_up_at(&daemon.core, &id, &folder, &[]).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    (daemon, id, folder)
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn assert_all_here(folder: &Path) {
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    assert_eq!(read(&folder.join("Pictures/b.txt")), "beta");
    assert_eq!(read(&folder.join("c.txt")), "gamma");
}

/// The same, once the engine is through.
async fn assert_all_here_soon(core: &Core, id: &str, folder: &Path) {
    let names = ["Documents/a.txt", "Pictures/b.txt", "c.txt"];
    looking(core, id, || {
        names.iter().all(|name| folder.join(name).exists())
    })
    .await;
    assert_all_here(folder);
}

/// The files of account `id` beside the state databases.
fn kept_of(world: &World, id: &str) -> Vec<String> {
    let names = fs::read_dir(world.state_folder().join("state")).unwrap();
    names
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.starts_with(id))
        .collect()
}

/// The name of the one journal account `id` has.
fn journal_of(world: &World, id: &str) -> String {
    let mut names = kept_of(world, id);
    names.retain(|name| name.ends_with(".journal"));
    assert_eq!(names.len(), 1, "{names:?}");
    names.remove(0)
}

/// Removes the state database of account `id`, as a disk that lost it.
fn lose_database(world: &World, id: &str) {
    for name in kept_of(world, id) {
        if name.contains(".sqlite3") {
            fs::remove_file(world.state_folder().join("state").join(name)).unwrap();
        }
    }
}

/// Changes the account file while no core runs.
fn edit_folder(world: &World, change: impl FnOnce(&mut serde_json::Value)) {
    let mut file = world.account_file_json();
    change(&mut file["accounts"][0]["folder"]);
    fs::write(world.account_file(), file.to_string()).unwrap();
}

/// An account whose user has not agreed yet that changes made here reach the drive: its file, as it was
/// written before that was asked, does not say.
fn only_downloads(world: &World) {
    edit_folder(world, |folder| {
        let said = folder.as_object_mut().unwrap().remove("two_way");
        assert_eq!(said, Some(true.into()));
    });
}

/// What was changed on the drive so far.
fn changes(world: &World) -> Vec<String> {
    world.microsoft.script(|script| script.changes.clone())
}

fn downloads(world: &World) -> usize {
    world
        .microsoft
        .script(|script| script.content_requests.len())
}

/// Two of the three files are gone from the drive.
fn delete_two_there(world: &World) {
    world.microsoft.script(|script| {
        let gone = vec![script.take("F1"), script.take("F3")];
        let page = DeltaReply::Last(gone, "second");
        script.delta.insert("first", page);
    });
}

fn is_error<T: std::fmt::Debug>(result: &Result<T, DaemonError>, name: &str) {
    let text = format!("{result:?}");
    assert!(text.starts_with(&format!("Err({name}(")), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_set_up_and_kept_in_step() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let core = daemon.core.clone();
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(status.state, AccountState::SetupNotFinished);

    let folder = world.home().join("OneDrive");
    let proposed = core.proposed_sync_root(id.clone()).await.unwrap();
    assert_eq!(Path::new(&proposed), folder);
    let checked = check(&core, &id, &folder).await;
    assert_eq!(checked.result, FolderCheckResult::New);
    assert_eq!(checked.path.as_deref(), folder.to_str());
    assert_eq!(checked.needed_bytes, Some(14));
    assert!(checked.free_bytes.is_some() && checked.space.is_some());
    assert!(!folder.exists(), "a check changes nothing");

    // Another connection's token, one that never was, and one for another account's setup.
    let token = checked.check_token.unwrap();
    let other = core.finish_setup(caller(2), id.clone(), token.clone(), Vec::new());
    is_error(&other.await, "UnknownCheck");
    let made_up = core.finish_setup(caller(WINDOW), id.clone(), "0".repeat(32), Vec::new());
    is_error(&made_up.await, "UnknownCheck");
    // A token goes with its connection.
    core.connection_closed(&caller(WINDOW));
    let left = core.finish_setup(caller(WINDOW), id.clone(), token, Vec::new());
    is_error(&left.await, "UnknownCheck");
    assert!(!folder.exists());

    set_up_at(&core, &id, &folder, &[]).await;
    let status = until_state(&core, &id, AccountState::UpToDate).await;
    assert!(status.last_sync.is_some());
    assert_eq!(
        (
            status.files_to_fix,
            status.files_to_review,
            status.files_waiting
        ),
        (Some(0), Some(0), Some(0))
    );
    assert_all_here(&folder);
    let details = core.account_details(id.clone()).await.unwrap();
    assert_eq!(details.path.as_deref(), folder.to_str());
    let accounts = core.list_accounts().await.unwrap();
    assert!(accounts[0].setup_finished);

    let activity = core.activity(id.clone(), None, 100).await.unwrap();
    let downloads = activity.entries.iter();
    let downloads = downloads.filter(|entry| entry.kind == ActivityKind::Downloaded);
    assert_eq!(downloads.map(|entry| entry.count).sum::<u64>(), 3);
    let progress = core.sync_progress(id.clone()).await.unwrap();
    assert_eq!((progress.total_files, progress.downloading), (Some(3), 0));
    let disk = core.sync_root_status(id.clone()).await.unwrap();
    assert!(disk.free_bytes.is_some() && disk.trash_problem.is_none());
    // The setup says so, and there was nothing to send.
    assert!(disk.two_way);
    assert_eq!(changes(&world), Vec::<String>::new());
    for wanted in [
        Event::SyncProgressChanged(id.clone()),
        Event::ActivityChanged(id.clone()),
        Event::AccountChanged(id.clone()),
    ] {
        let seen = daemon
            .events
            .wait_for(|event| (*event == wanted).then_some(()));
        seen.await;
    }

    // Only while there is no folder yet.
    let token = check(&core, &id, &world.home().join("Other")).await;
    let second = core.finish_setup(
        caller(WINDOW),
        id.clone(),
        token.check_token.unwrap(),
        Vec::new(),
    );
    is_error(&second.await, "HasSyncRoot");
    let selection = core.set_selection(id.clone(), vec!["PIC".to_owned()]);
    is_error(&selection.await, "HasSyncRoot");

    // The next start goes on, and downloads nothing again.
    let asked = world
        .microsoft
        .script(|script| script.content_requests.len());
    assert_eq!(asked, 3);
    daemon.stop().await;
    let daemon = world.core().await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_eq!(
        world
            .microsoft
            .script(|script| script.content_requests.len()),
        asked
    );
    assert_all_here(&folder);
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_files_is_merged_and_nothing_is_overwritten() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let folder = world.home().join("Mine");
    let mut private = fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
    private.create(&folder).unwrap();
    fs::write(folder.join("c.txt"), "my own").unwrap();
    fs::write(folder.join("only here.txt"), "stays").unwrap();
    let checked = check(&daemon.core, &id, &folder).await;
    assert_eq!(checked.result, FolderCheckResult::Holds);
    assert_eq!((checked.files, checked.folders), (Some(2), Some(0)));

    // Someone makes another folder of it before it is confirmed: that is shown first.
    let token = checked.check_token.unwrap();
    fs::rename(&folder, world.home().join("Moved")).unwrap();
    private.create(&folder).unwrap();
    let answer = daemon
        .core
        .finish_setup(caller(WINDOW), id.clone(), token, Vec::new())
        .await
        .unwrap();
    assert_eq!(answer.result, SetupResult::Changed);
    assert_eq!(answer.check.unwrap().result, FolderCheckResult::Empty);
    fs::remove_dir(&folder).unwrap();
    fs::rename(world.home().join("Moved"), &folder).unwrap();

    set_up_at(&daemon.core, &id, &folder, &[]).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_eq!(read(&folder.join("only here.txt")), "stays");
    let held: Vec<String> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .map(|path| fs::read_to_string(path).unwrap_or_default())
        .collect();
    assert!(held.contains(&"my own".to_owned()), "{held:?}");
    assert!(held.contains(&"gamma".to_owned()), "{held:?}");
    // The drive has all of them too, and its own is as it was.
    let content = |name: &str| {
        world
            .microsoft
            .script(|script| script.content_of("ROOT", name))
    };
    assert_eq!(content("only here.txt").as_deref(), Some(&b"stays"[..]));
    assert_eq!(content("c.txt").as_deref(), Some(&b"gamma"[..]));
    let sent = changes(&world);
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert!(sent.iter().all(|one| one.starts_with("new ")), "{sent:?}");
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_left_out_at_the_setup_do_not_come() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let folder = world.home().join("OneDrive");
    set_up_at(&daemon.core, &id, &folder, &["PIC"]).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
    assert!(!folder.join("Pictures/b.txt").exists());
    let selection = daemon.core.selection(id.clone()).await.unwrap();
    assert_eq!(selection.excluded, ["PIC"]);
    daemon.stop().await;
}

/// The daemon ends at once after the user's word, or between the account file and the database, or
/// after the database and before the account file says so: each start finishes it.
#[tokio::test(flavor = "multi_thread")]
async fn a_setup_cut_short_is_finished_by_the_next_start() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let folder = world.home().join("OneDrive");
    set_up_at(&daemon.core, &id, &folder, &["PIC"]).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    daemon.stop().await;
    // Only the end of the setup was not written down: all three know the same round of the marker.
    let marker = read(&folder.join(".asya-drive-root"));
    let round = marker.lines().nth(1).unwrap().split(' ').nth(1).unwrap();
    let round = u64::from_str_radix(round, 16).unwrap();
    let binding = |folder: &mut serde_json::Value| {
        folder["round"] = round.into();
        folder["state"] = "binding".into();
        folder["excluded"] = serde_json::json!(["PIC"]);
    };
    for lost in [false, true] {
        edit_folder(&world, binding);
        if lost {
            lose_database(&world, &id);
        }
        let daemon = world.core().await;
        let status = until_state(&daemon.core, &id, AccountState::UpToDate).await;
        assert_eq!(status.notice, None);
        assert_eq!(read(&folder.join("Documents/a.txt")), "alpha");
        assert!(!folder.join("Pictures/b.txt").exists());
        daemon.stop().await;
        let file = world.account_file_json();
        assert_eq!(file["accounts"][0]["folder"]["state"], "bound");
        // Nothing changed any more in the second run, so the marker did not count on.
        let now = read(&folder.join(".asya-drive-root"));
        if !lost {
            assert_eq!(now, marker);
        }
    }
}

/// Without the account file nothing is promised: the account stays without a folder, and what is in
/// the folder stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_setup_that_cannot_be_written_changes_nothing() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let folder = world.home().join("OneDrive");
    let token = check(&daemon.core, &id, &folder).await.check_token.unwrap();
    {
        let _unwritable = Unwritable::new(&world);
        let answer = daemon
            .core
            .finish_setup(caller(WINDOW), id.clone(), token, Vec::new())
            .await
            .unwrap();
        assert_eq!(answer.result, SetupResult::Failed);
        assert!(answer.details.is_some());
        let status = daemon.core.account_status(id.clone()).await.unwrap();
        assert_eq!(status.state, AccountState::SetupNotFinished);
    }
    // The marker that was written is no obstacle.
    set_up_at(&daemon.core, &id, &folder, &[]).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    daemon.stop().await;
}

/// Without its database nobody knows what was synced: nothing moves before the user confirmed the
/// folder again, and then it is merged.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_database_asks_for_the_folder_again() {
    let mut world = world().await;
    world.timing.changes = Duration::from_millis(50);
    let (daemon, id, folder) = synced(&world).await;
    daemon.stop().await;
    lose_database(&world, &id);
    fs::remove_file(folder.join("c.txt")).unwrap();
    let asked = world
        .microsoft
        .script(|script| script.content_requests.len());

    let daemon = world.core().await;
    let core = &daemon.core;
    let status = until_state(core, &id, AccountState::SetupAgain).await;
    assert_eq!(status.notice, Some(TreeNotice::Lost));
    core.dismiss_tree_notice(id.clone()).await.unwrap();
    // Another folder is not taken either: what was left out has to be confirmed with it.
    let other = check(core, &id, &world.home().join("Other")).await;
    let used = core.use_sync_root(caller(WINDOW), id.clone(), other.check_token.unwrap());
    assert_eq!(used.await.unwrap().result, SetupResult::NotOffered);
    // The drive is listed again and again, and still nothing is done.
    rounds(&world, 5).await;
    let status = until_state(core, &id, AccountState::SetupAgain).await;
    assert_eq!(status.notice, Some(TreeNotice::Lost));
    assert_eq!(
        world
            .microsoft
            .script(|script| script.content_requests.len()),
        asked
    );
    let proposed = core.proposed_sync_root(id.clone()).await.unwrap();
    assert_eq!(Path::new(&proposed), folder);

    let number = marker(&folder);
    set_up_at(core, &id, &folder, &[]).await;
    let status = until_state(core, &id, AccountState::UpToDate).await;
    assert_eq!(status.notice, None);
    // It is the same folder, not a copy of it.
    assert_eq!(marker(&folder), number);
    assert_all_here(&folder);
    daemon.stop().await;
}

/// `item` as the drive lists it when it was last changed at `time`.
fn dated(mut item: serde_json::Value, time: &str) -> serde_json::Value {
    item["lastModifiedDateTime"] = time.into();
    item["fileSystemInfo"] = serde_json::json!({ "lastModifiedDateTime": time });
    item
}

const LONG_AGO: &str = "2020-01-01T00:00:00Z";

/// An account whose drive has the folders Documents (`DOC`), with Work (`WORK`) and Deep (`DEEP`) in it, and
/// Pictures (`PIC`); Work and Pictures are left out. It was in step, its core has ended and its database is
/// lost.
async fn lost_with_folders_left_out(world: &World) -> (String, PathBuf) {
    world.microsoft.script(|script| {
        let files = vec![
            root(),
            dated(script.put_folder("DOC", "ROOT", "Documents"), LONG_AGO),
            script.put("F1", "DOC", "a.txt", "alpha"),
            dated(script.put_folder("WORK", "DOC", "Work"), LONG_AGO),
            dated(script.put_folder("DEEP", "WORK", "Deep"), LONG_AGO),
            dated(script.put_folder("PIC", "ROOT", "Pictures"), LONG_AGO),
            script.put("F2", "PIC", "b.txt", "beta"),
            script.put("F3", "ROOT", "c.txt", "gamma"),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let mut daemon = world.core().await;
    let id = add(world, &mut daemon, Account::Personal).await;
    let folder = world.home().join("OneDrive");
    set_up_at(&daemon.core, &id, &folder, &["WORK", "PIC"]).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    // The account file says so, which is all that is left of it.
    let deadline = Instant::now() + common::WAIT;
    while !world.account_file_json()["accounts"][0]["folder"]["in_step"].is_i64() {
        assert!(Instant::now() < deadline, "never written");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    daemon.stop().await;
    lose_database(world, &id);
    (id, folder)
}

/// The folders that are not in `folder`, by their ids, once the drive was listed again.
async fn absent(core: &Core, id: &str, folder: &Path) -> Vec<AbsentFolder> {
    let deadline = Instant::now() + common::WAIT;
    loop {
        let found = check(core, id, folder).await;
        assert_eq!(found.result, FolderCheckResult::Holds);
        assert_eq!(found.absent_folders.is_some(), found.absent_more.is_some());
        if let Some(mut absent) = found.absent_folders {
            assert_eq!(found.absent_more, Some(false));
            absent.sort_by(|one, other| one.id.cmp(&other.id));
            return absent;
        }
        assert!(Instant::now() < deadline, "never told");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// With the database the record of what was left out is gone. The folders of the drive that are not in the
/// folder are named, so that they can be left out again; at a first setup nobody asks for that.
#[tokio::test(flavor = "multi_thread")]
async fn setting_up_again_tells_which_folders_are_not_there() {
    let world = world().await;
    let (id, folder) = lost_with_folders_left_out(&world).await;
    // Made on the drive while the computer was off: nobody left it out.
    world.microsoft.script(|script| {
        let files = vec![
            root(),
            dated(script.put_folder("DOC", "ROOT", "Documents"), LONG_AGO),
            script.put("F1", "DOC", "a.txt", "alpha"),
            dated(script.put_folder("WORK", "DOC", "Work"), LONG_AGO),
            dated(script.put_folder("DEEP", "WORK", "Deep"), LONG_AGO),
            dated(script.put_folder("PIC", "ROOT", "Pictures"), LONG_AGO),
            script.put("F2", "PIC", "b.txt", "beta"),
            script.put("F3", "ROOT", "c.txt", "gamma"),
            dated(
                script.put_folder("NEW", "ROOT", "Vacation"),
                "2099-01-01T00:00:00Z",
            ),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });

    let mut daemon = world.core().await;
    let core = &daemon.core;
    until_state(core, &id, AccountState::SetupAgain).await;
    let absent = absent(core, &id, &folder).await;
    let ids: Vec<&str> = absent.iter().map(|folder| folder.id.as_str()).collect();
    assert_eq!(ids, ["PIC", "WORK"], "the topmost ones that are not new");
    // With the folders they are in, but for the drive's own.
    assert_eq!(absent[0].above, Vec::<String>::new());
    assert_eq!(absent[1].above, ["DOC"]);
    // Any other folder can have a common name in it.
    let other = world.home().join("Other");
    let new = check(core, &id, &other).await;
    assert_eq!((new.absent_folders, new.absent_more), (None, None));
    let mut private = fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
    private.create(&other).unwrap();
    private.create(other.join("Documents")).unwrap();
    let foreign = check(core, &id, &other).await;
    assert_eq!(foreign.result, FolderCheckResult::Holds);
    assert_eq!(foreign.absent_folders, None);

    set_up_at(core, &id, &folder, &ids).await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert!(folder.join("Documents/a.txt").exists() && folder.join("Vacation").exists());
    assert!(!folder.join("Documents/Work").exists() && !folder.join("Pictures").exists());

    // An account that was never set up is not asked this way.
    let second = add(&world, &mut daemon, Account::Work).await;
    let first = check(&daemon.core, &second, &other).await;
    assert_eq!(first.result, FolderCheckResult::Holds);
    assert_eq!(first.absent_folders, None);
    daemon.stop().await;
}

/// The database is lost in the first download: what is missing had only not come down yet.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_was_never_in_step_says_nothing_of_what_was_left_out() {
    let world = world().await;
    let (id, folder) = lost_with_folders_left_out(&world).await;
    edit_folder(&world, |folder| {
        let folder = folder.as_object_mut().unwrap();
        // The time shown can be of a folder before this one.
        assert!(folder["last_sync"].is_i64());
        folder.remove("in_step").unwrap();
    });
    let daemon = world.core().await;
    let core = &daemon.core;
    until_state(core, &id, AccountState::SetupAgain).await;
    // The bytes to download are known only once the drive was listed whole.
    let deadline = Instant::now() + common::WAIT;
    let found = loop {
        let found = check(core, &id, &folder).await;
        if found.needed_bytes.is_some() {
            break found;
        }
        assert!(Instant::now() < deadline, "never listed");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(found.result, FolderCheckResult::Holds);
    assert_eq!((found.absent_folders, found.absent_more), (None, None));
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paused_account_stays_paused_over_a_restart() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    daemon.core.pause(id.clone()).await.unwrap();
    until_state(&daemon.core, &id, AccountState::Paused).await;
    world.microsoft.script(|script| {
        let new = script.put("F4", "ROOT", "new.txt", "delta");
        let page = DeltaReply::Last(vec![new], "second");
        script.delta.insert("first", page);
    });
    daemon.stop().await;

    let daemon = world.core().await;
    until_state(&daemon.core, &id, AccountState::Paused).await;
    // The drive's changes are read all the same.
    let read_changes = || {
        world.microsoft.script(|script| {
            script
                .delta_requests
                .iter()
                .any(|(_, token)| token == "second")
        })
    };
    looking(&daemon.core, &id, read_changes).await;
    assert!(!folder.join("new.txt").exists());
    daemon.core.resume(id.clone()).await.unwrap();
    looking(&daemon.core, &id, || folder.join("new.txt").exists()).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_eq!(read(&folder.join("new.txt")), "delta");
    daemon.stop().await;
}

/// Signing out in the middle of a download stops it; the folder keeps all it has, and of the
/// account's own files nothing is left.
#[tokio::test(flavor = "multi_thread")]
async fn signing_out_while_files_come_keeps_the_folder() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let folder = world.home().join("OneDrive");
    world
        .microsoft
        .script(|script| script.content_delay = Duration::from_secs(60));
    set_up_at(&daemon.core, &id, &folder, &[]).await;
    fs::write(folder.join("mine.txt"), "mine").unwrap();
    looking(&daemon.core, &id, || {
        world
            .microsoft
            .script(|script| !script.content_requests.is_empty())
    })
    .await;

    let sign_out = daemon
        .core
        .sign_out(caller(WINDOW), id.clone(), WhenStoreUnreachable::Refuse)
        .await
        .unwrap();
    let steps = daemon.events.sign_out(&sign_out).await;
    assert!(
        matches!(
            steps.last(),
            Some(SignOutStep::Finished {
                result: SignOutResult::Ok,
                ..
            })
        ),
        "{steps:?}"
    );
    common::eventually(|| {
        let gone = kept_of(&world, &id).is_empty();
        async move { gone }
    })
    .await;
    assert_eq!(read(&folder.join("mine.txt")), "mine");
    assert!(!folder.join("c.txt").exists());
    is_error(&daemon.core.sync_progress(id).await, "UnknownAccount");
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_moved_is_found_again() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    let journal = journal_of(&world, &id);
    let number = marker(&folder);
    let asked = downloads(&world);
    let whole = || {
        world.microsoft.script(|script| {
            let whole = |(_, token): &&(String, String)| token.is_empty();
            script.delta_requests.iter().filter(whole).count()
        })
    };
    let listed = whole();
    let moved = world.home().join("Cloud");
    fs::rename(&folder, &moved).unwrap();
    let status = until_state(core, &id, AccountState::FolderProblem).await;
    assert_eq!(status.folder_problem, Some(FolderProblem::Missing));
    // This is for a folder that lost only its marker.
    let answer = core
        .continue_with_folder(id.clone(), 3, false)
        .await
        .unwrap();
    assert_eq!(answer.result, SetupResult::NotOffered);

    let path = moved.to_str().unwrap().to_owned();
    let found = core.locate_sync_root(caller(WINDOW), id.clone(), path);
    let found = found.await.unwrap();
    assert_eq!(found.result, FolderCheckResult::Same);
    assert_eq!(found.check_token, None);
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&moved);
    assert!(!folder.exists());
    let details = core.account_details(id.clone()).await.unwrap();
    assert_eq!(details.path.as_deref(), moved.to_str());
    // It is the folder it was, and what is known of it holds: nothing came or went again, and a file
    // deleted now is one that was in step before.
    assert_eq!(
        (journal_of(&world, &id), marker(&moved), whole()),
        (journal, number, listed)
    );
    assert_eq!(downloads(&world), asked);
    assert_eq!(changes(&world), Vec::<String>::new());
    world.microsoft.script(|script| {
        let new = script.put("F4", "PIC", "d.txt", "delta");
        let page = DeltaReply::Last(vec![new], "second");
        script.delta.insert("first", page);
    });
    looking(core, &id, || moved.join("Pictures/d.txt").exists()).await;
    until_state(core, &id, AccountState::UpToDate).await;
    fs::remove_file(moved.join("c.txt")).unwrap();
    looking(core, &id, || !changes(&world).is_empty()).await;
    assert_eq!(changes(&world), ["recycle F3"]);
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_gone_is_downloaded_again() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    let answer = core.download_again(id.clone()).await.unwrap();
    assert_eq!(answer.result, SetupResult::NotOffered);
    fs::rename(&folder, world.home().join("Kept")).unwrap();
    until_state(core, &id, AccountState::FolderProblem).await;
    let answer = core.download_again(id.clone()).await.unwrap();
    assert_eq!(answer.result, SetupResult::Ok, "{answer:?}");
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    assert_all_here(&world.home().join("Kept"));
    daemon.stop().await;
}

/// Another folder in place of the account's is a merge too, and the old one keeps its files.
#[tokio::test(flavor = "multi_thread")]
async fn another_folder_can_be_used() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    let other = world.home().join("Other");
    let path = other.to_str().unwrap().to_owned();
    let found = core.locate_sync_root(caller(WINDOW), id.clone(), path);
    let found = found.await.unwrap();
    assert_eq!(found.result, FolderCheckResult::New);
    let token = found.check_token.unwrap();
    let used = core.use_sync_root(caller(WINDOW), id.clone(), token);
    assert_eq!(used.await.unwrap().result, SetupResult::Ok);
    looking(core, &id, || other.join("c.txt").exists()).await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&other);
    assert_all_here(&folder);
    journal_of(&world, &id);
    daemon.stop().await;
}

/// The state database is made anew for the other folder: the feed, which waits for the drive's answer
/// meanwhile, lets it go.
#[tokio::test(flavor = "multi_thread")]
async fn another_folder_can_be_used_while_the_drive_does_not_answer() {
    let world = world().await;
    let (daemon, id, _) = synced(&world).await;
    let core = &daemon.core;
    let asked = || world.microsoft.script(|script| script.delta_requests.len());
    world.microsoft.script(|script| {
        let late = DeltaReply::Last(Vec::new(), "first");
        let late = DeltaReply::After(Duration::from_secs(60), Box::new(late));
        script.delta.insert("first", late);
    });
    let before = asked();
    core.check_now(id.clone()).await.unwrap();
    looking(core, &id, || asked() > before).await;

    let other = world.home().join("Other");
    let path = other.to_str().unwrap().to_owned();
    let found = core.locate_sync_root(caller(WINDOW), id.clone(), path);
    let token = found.await.unwrap().check_token.unwrap();
    let used = core.use_sync_root(caller(WINDOW), id.clone(), token);
    assert_eq!(used.await.unwrap().result, SetupResult::Ok);
    assert_all_here_soon(core, &id, &other).await;
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_lost_its_marker_goes_on_with_the_users_word() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    fs::remove_file(folder.join(".asya-drive-root")).unwrap();
    let status = until_state(core, &id, AccountState::FolderProblem).await;
    assert_eq!(status.folder_problem, Some(FolderProblem::Unmarked));
    let path = folder.to_str().unwrap().to_owned();
    let check = core.locate_sync_root(caller(WINDOW), id.clone(), path);
    let told = check.await.unwrap().files.unwrap();
    // One goes missing after the user was asked: it would count as deleted by them.
    let kept = world.home().join("kept");
    fs::rename(folder.join("c.txt"), &kept).unwrap();
    let answer = core
        .continue_with_folder(id.clone(), told, false)
        .await
        .unwrap();
    assert_eq!(answer.result, SetupResult::Changed);
    assert_eq!(answer.check.unwrap().files, Some(told - 1));
    assert!(!folder.join(".asya-drive-root").exists());

    fs::rename(&kept, folder.join("c.txt")).unwrap();
    // Nor is it the folder the user was told of when there was more in that one than was counted.
    let answer = core.continue_with_folder(id.clone(), told, true).await;
    assert_eq!(answer.unwrap().result, SetupResult::Changed);
    assert!(!folder.join(".asya-drive-root").exists());

    let answer = core
        .continue_with_folder(id.clone(), told, false)
        .await
        .unwrap();
    assert_eq!(answer.result, SetupResult::Ok, "{answer:?}");
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    daemon.stop().await;
}

/// More than the limit gone from the drive waits for the user, whose answer holds for that stop
/// only.
#[tokio::test(flavor = "multi_thread")]
async fn a_safety_stop_waits_for_its_answer() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    assert_eq!(core.safety_stops(id.clone()).await.unwrap().len(), 0);
    delete_two_there(&world);
    until_state(core, &id, AccountState::SafetyStop).await;
    assert_all_here(&folder);
    let stop = core.safety_stops(id.clone()).await.unwrap().remove(0);
    assert_eq!((stop.count, stop.percent), (2, 66));
    assert_eq!(stop.reason, StopReason::Limit);
    assert_eq!((stop.side, stop.retention_days), (StopSide::Remote, None));
    assert_eq!(
        stop.choices,
        [StopChoice::BringBack, StopChoice::ApplyDeletions]
    );
    let files = core.safety_stop_files(id.clone(), stop.id.clone(), 0, 1, StopSort::Name);
    let files = files.await.unwrap();
    assert!(files.more);
    assert_eq!(files.files[0].name, "a.txt");
    assert_eq!(files.files[0].folder, "Documents");
    assert_eq!(files.files[0].size, Some(5));

    let made_up = core.safety_stop_files(id.clone(), "0".repeat(32), 0, 1, StopSort::Name);
    is_error(&made_up.await, "UnknownStop");
    let resolve =
        |stop: &str, choice| core.resolve_safety_stop(id.clone(), stop.to_owned(), choice);
    let changed = resolve(&"0".repeat(32), StopChoice::ApplyDeletions).await;
    assert_eq!(changed.unwrap(), StopAnswer::Changed);
    let not_offered = resolve(&stop.id, StopChoice::KeepHere).await;
    assert_eq!(not_offered.unwrap(), StopAnswer::NotOffered);
    // Sorted otherwise, they are the same files with the same sizes.
    let files = core.safety_stop_files(id.clone(), stop.id.clone(), 0, 9, StopSort::Folder);
    let files = files.await.unwrap();
    assert!(!files.more);
    let found: Vec<_> = files
        .files
        .iter()
        .map(|file| (file.name.as_str(), file.size))
        .collect();
    assert_eq!(found, [("c.txt", Some(5)), ("a.txt", Some(5))]);
    assert_eq!(changes(&world), Vec::<String>::new());
    let back = resolve(&stop.id, StopChoice::BringBack).await;
    assert_eq!(back.unwrap(), StopAnswer::Ok);
    looking(core, &id, || changes(&world).len() == 2).await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    let mut sent = changes(&world);
    sent.sort();
    assert_eq!(sent, ["new a.txt", "new c.txt"]);
    let content = |parent: &str, name: &str| {
        world
            .microsoft
            .script(|script| script.content_of(parent, name))
    };
    assert_eq!(content("DOC", "a.txt").as_deref(), Some(&b"alpha"[..]));
    assert_eq!(content("ROOT", "c.txt").as_deref(), Some(&b"gamma"[..]));
    daemon.stop().await;
}

/// An account that only downloads cannot upload them again: they can stay here, and then nothing is
/// done on either side.
#[tokio::test(flavor = "multi_thread")]
async fn a_safety_stop_of_an_account_that_only_downloads_keeps_the_files_here() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    daemon.stop().await;
    only_downloads(&world);
    delete_two_there(&world);
    let daemon = world.core().await;
    let core = &daemon.core;
    until_state(core, &id, AccountState::SafetyStop).await;
    let stop = core.safety_stops(id.clone()).await.unwrap().remove(0);
    assert_eq!(
        stop.choices,
        [StopChoice::KeepHere, StopChoice::ApplyDeletions]
    );
    let resolve = |choice| core.resolve_safety_stop(id.clone(), stop.id.clone(), choice);
    let not_offered = resolve(StopChoice::BringBack).await;
    assert_eq!(not_offered.unwrap(), StopAnswer::NotOffered);
    let kept = resolve(StopChoice::KeepHere).await;
    assert_eq!(kept.unwrap(), StopAnswer::Ok);
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// More than the limit deleted here waits too, before anything of it reaches the drive; brought back,
/// they are downloaded again.
#[tokio::test(flavor = "multi_thread")]
async fn many_deletions_here_wait_before_they_reach_the_drive() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    let asked = downloads(&world);
    fs::remove_file(folder.join("Documents/a.txt")).unwrap();
    fs::remove_file(folder.join("c.txt")).unwrap();
    until_state(core, &id, AccountState::SafetyStop).await;
    let stop = core.safety_stops(id.clone()).await.unwrap().remove(0);
    assert_eq!((stop.count, stop.side), (2, StopSide::Local));
    assert_eq!(stop.reason, StopReason::Limit);
    assert_eq!(stop.retention_days, Some(30));
    assert_eq!(
        stop.choices,
        [StopChoice::BringBack, StopChoice::ApplyDeletions]
    );
    assert_eq!(changes(&world), Vec::<String>::new());
    let back = core.resolve_safety_stop(id.clone(), stop.id, StopChoice::BringBack);
    assert_eq!(back.await.unwrap(), StopAnswer::Ok);
    looking(core, &id, || {
        folder.join("Documents/a.txt").exists() && folder.join("c.txt").exists()
    })
    .await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    assert_eq!(downloads(&world), asked + 2);
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// What the user does in the folder reaches the drive, and is told as done there.
#[tokio::test(flavor = "multi_thread")]
async fn changes_made_here_reach_the_drive() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    let new = folder.join("New");
    fs::create_dir(&new).unwrap();
    fs::write(new.join("x & y.txt"), "made here").unwrap();
    looking(core, &id, || changes(&world).len() == 2).await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_eq!(changes(&world), ["folder New", "new x & y.txt"]);

    fs::write(folder.join("Documents/a.txt"), "alpha, changed here").unwrap();
    looking(core, &id, || changes(&world).len() == 3).await;
    until_state(core, &id, AccountState::UpToDate).await;
    // One of four: no reason to ask.
    fs::remove_file(folder.join("c.txt")).unwrap();
    looking(core, &id, || changes(&world).len() == 4).await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_eq!(changes(&world)[2..], ["replace F1", "recycle F3"]);
    world.microsoft.script(|script| {
        let made = script.find("ROOT", "New").unwrap();
        let made = made["id"].as_str().unwrap();
        assert_eq!(
            script.content_of(made, "x & y.txt").as_deref(),
            Some(&b"made here"[..])
        );
        assert_eq!(
            script.content_of("DOC", "a.txt").as_deref(),
            Some(&b"alpha, changed here"[..])
        );
    });

    let activity = core.activity(id.clone(), None, 100).await.unwrap();
    let count = |kind| {
        let of_kind = activity.entries.iter().filter(|entry| entry.kind == kind);
        of_kind.map(|entry| entry.count).sum::<u64>()
    };
    for kind in [
        ActivityKind::FolderAddedThere,
        ActivityKind::Uploaded,
        ActivityKind::UpdatedThere,
        ActivityKind::Recycled,
    ] {
        assert_eq!(count(kind), 1, "{kind:?}");
    }
    // The next start does nothing of it again.
    daemon.stop().await;
    let daemon = world.core().await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_eq!(changes(&world).len(), 4);
    daemon.stop().await;
}

/// A work drive makes the file of a replacement only by a last request, and tells of it like of any
/// other change: what was sent does not come back.
#[tokio::test(flavor = "multi_thread")]
async fn a_changed_file_replaces_the_one_of_a_work_drive() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Work).await;
    let core = &daemon.core;
    let folder = world.home().join("OneDrive");
    set_up_at(core, &id, &folder, &[]).await;
    until_state(core, &id, AccountState::UpToDate).await;
    let asked = downloads(&world);
    fs::write(folder.join("Documents/a.txt"), "alpha, changed here").unwrap();
    looking(core, &id, || !changes(&world).is_empty()).await;
    until_state(core, &id, AccountState::UpToDate).await;
    // The drive's changes were read since, with the new version among them.
    until(core, &id, |_| {
        world.microsoft.script(|script| script.told_all())
    })
    .await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_eq!(changes(&world), ["replace F1"]);
    assert_eq!(downloads(&world), asked);
    world.microsoft.script(|script| {
        assert_eq!(script.deferred, 1);
        let content = script.content_of("DOC", "a.txt");
        assert_eq!(content.as_deref(), Some(&b"alpha, changed here"[..]));
    });
    assert_eq!(read(&folder.join("Documents/a.txt")), "alpha, changed here");
    daemon.stop().await;
}

/// An account of a file that does not say whether changes go both ways only downloads, until the user
/// says that they do; both sides are merged then.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_uploaded_before_the_user_agreed() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    daemon.stop().await;
    only_downloads(&world);
    let new = folder.join("mine.txt");
    fs::write(&new, "mine").unwrap();
    fs::remove_file(folder.join("Pictures/b.txt")).unwrap();

    let daemon = world.core().await;
    let core = &daemon.core;
    let two_way = async || {
        let root = core.sync_root_status(id.clone()).await.unwrap();
        root.two_way
    };
    // Something that came from the drive says that the engine has looked.
    world.microsoft.script(|script| {
        let new = script.put("F4", "ROOT", "new.txt", "delta");
        let page = DeltaReply::Last(vec![new], "second");
        script.delta.insert("first", page);
    });
    looking(core, &id, || folder.join("new.txt").exists()).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    assert!(!two_way().await);
    assert_eq!(changes(&world), Vec::<String>::new());
    assert_eq!(read(&new), "mine");

    // A word that cannot be kept is not taken.
    {
        let _unwritable = Unwritable::new(&world);
        is_error(&core.sync_both_ways(id.clone()).await, "Failed");
        assert!(!two_way().await);
    }
    assert_eq!(changes(&world), Vec::<String>::new());

    core.sync_both_ways(id.clone()).await.unwrap();
    assert!(two_way().await);
    looking(core, &id, || !changes(&world).is_empty()).await;
    until_state(core, &id, AccountState::UpToDate).await;
    // Merged: what is missing here comes back, and nothing is deleted there.
    assert_eq!(changes(&world), ["new mine.txt"]);
    assert_eq!(read(&folder.join("Pictures/b.txt")), "beta");
    // Said twice it is the same.
    core.sync_both_ways(id.clone()).await.unwrap();
    daemon.stop().await;
    let file = world.account_file_json();
    assert_eq!(file["accounts"][0]["folder"]["two_way"], true);

    // From now on a deletion here is one.
    let daemon = world.core().await;
    fs::remove_file(&new).unwrap();
    looking(&daemon.core, &id, || changes(&world).len() == 2).await;
    assert!(changes(&world)[1].starts_with("recycle "));
    daemon.stop().await;
}

/// The account's drive was replaced: nothing of the new one is read before the user takes it, and
/// then nothing of the folder is deleted.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_drive_waits_for_the_user() {
    let mut world = world().await;
    // The account is looked at all the time.
    world.timing.refresh = Duration::from_millis(50);
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Work).await;
    let core = daemon.core.clone();
    let proposed = core.proposed_sync_root(id.clone()).await.unwrap();
    assert_eq!(
        Path::new(&proposed),
        world.home().join("OneDrive - Contoso Test")
    );
    let folder = world.home().join("OneDrive");
    set_up_at(&core, &id, &folder, &[]).await;
    until_state(&core, &id, AccountState::UpToDate).await;
    let prepared = core.prepare_adopt_drive(caller(WINDOW), id.clone());
    is_error(&prepared.await, "NotReplaced");

    world.microsoft.script(|script| {
        script.graph_as = Some(Account::WorkNewDrive);
        script.new_drive();
        let new = vec![root(), script.put("N1", "ROOT", "new.txt", "new")];
        script.delta.insert("", DeltaReply::Last(new, "new"));
        script.delta_requests.clear();
    });
    waited_state(&core, &id, AccountState::DriveReplaced).await;
    steps(&world, 5, |script| script.identity_requests).await;
    assert_eq!(
        world.microsoft.script(|script| script
            .delta_requests
            .iter()
            .filter(|(_, token)| token.is_empty())
            .count()),
        0
    );
    assert_all_here(&folder);
    // Over a restart too.
    daemon.stop().await;
    let daemon = world.core().await;
    let core = &daemon.core;
    until_state(core, &id, AccountState::DriveReplaced).await;
    let other = check(core, &id, &world.home().join("Other")).await;
    let used = core.use_sync_root(caller(WINDOW), id.clone(), other.check_token.unwrap());
    assert_eq!(used.await.unwrap().result, SetupResult::NotOffered);

    let journal = journal_of(&world, &id);
    let number = marker(&folder);
    let adoption = core.prepare_adopt_drive(caller(WINDOW), id.clone());
    let adoption = adoption.await.unwrap();
    // The drive has one name for every caller, by which a script agrees to it.
    let again = core.prepare_adopt_drive(caller(2), id.clone());
    assert_eq!(again.await.unwrap().drive, adoption.drive);
    let token = adoption.drive_token;
    let other = core.adopt_replaced_drive(caller(2), id.clone(), token.clone());
    is_error(&other.await, "UnknownCheck");
    let adopted = core.adopt_replaced_drive(caller(WINDOW), id.clone(), token);
    assert_eq!(adopted.await.unwrap(), AdoptResult::Ok);
    waited(core, &id, |_| folder.join("new.txt").exists()).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    // The folder is the same, and what was begun for the old drive is not finished for the new one.
    assert_eq!(marker(&folder), number);
    assert_ne!(journal_of(&world, &id), journal);
    daemon.stop().await;
}

/// The drive was replaced and the folder is not where it was: the user names the folder for the new
/// drive, and nothing of either folder is deleted.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_drive_can_have_another_folder() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Work).await;
    let core = &daemon.core;
    let folder = world.home().join("OneDrive");
    set_up_at(core, &id, &folder, &[]).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    let early = check(core, &id, &world.home().join("Early")).await;
    let early = core.adopt_drive_in_folder(caller(WINDOW), id.clone(), early.check_token.unwrap());
    is_error(&early.await, "NotReplaced");
    world.microsoft.script(|script| {
        script.graph_as = Some(Account::WorkNewDrive);
        script.new_drive();
        let new = vec![root(), script.put("N1", "ROOT", "new.txt", "new")];
        script.delta.insert("", DeltaReply::Last(new, "new"));
    });
    until_state(core, &id, AccountState::DriveReplaced).await;
    let moved = world.home().join("Moved");
    fs::rename(&folder, &moved).unwrap();
    // The way out is said where it is needed.
    let prepared = core.prepare_adopt_drive(caller(WINDOW), id.clone()).await;
    assert!(
        matches!(&prepared, Err(DaemonError::Failed(said)) if said.contains("choose another folder")),
        "{prepared:?}"
    );
    let checked = check(core, &id, &moved).await;
    assert_eq!(checked.result, FolderCheckResult::Holds);
    let token = checked.check_token.unwrap();
    let done = core.adopt_drive_in_folder(caller(WINDOW), id.clone(), token);
    let done = done.await.unwrap();
    assert_eq!(done.result, SetupResult::Ok, "{done:?}");
    waited(core, &id, |_| moved.join("new.txt").exists()).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&moved);
    assert!(!folder.exists());
    let details = core.account_details(id.clone()).await.unwrap();
    assert_eq!(details.path.as_deref(), moved.to_str());
    daemon.stop().await;
}

/// The account's drive was replaced by one with a single file; returns the old one.
fn replace_drive(script: &mut Script) -> common::writing::PutAside {
    script.graph_as = Some(Account::WorkNewDrive);
    let old = script.new_drive();
    let new = vec![root(), script.put("N1", "ROOT", "new.txt", "new")];
    script.delta.insert("", DeltaReply::Last(new, "new"));
    old
}

/// Takes the drive in the place of the account's, with the folder at `path`.
async fn adopt_in(core: &Core, id: &str, path: &Path) {
    let token = check(core, id, path).await.check_token.unwrap();
    let done = core.adopt_drive_in_folder(caller(WINDOW), id.to_owned(), token);
    let done = done.await.unwrap();
    assert_eq!(done.result, SetupResult::Ok, "{done:?}");
    until_state(core, id, AccountState::UpToDate).await;
}

/// The old drive comes back, and with it the folder it was synced with: the user was promised a merge,
/// so what was deleted there meanwhile comes back and is not deleted on the drive.
#[tokio::test(flavor = "multi_thread")]
async fn a_drive_that_comes_back_is_merged_too() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Work).await;
    let core = &daemon.core;
    let first = world.home().join("First");
    set_up_at(core, &id, &first, &[]).await;
    until_state(core, &id, AccountState::UpToDate).await;
    let old = world.microsoft.script(replace_drive);
    until_state(core, &id, AccountState::DriveReplaced).await;
    let second = world.home().join("Second");
    adopt_in(core, &id, &second).await;
    assert_eq!(read(&second.join("new.txt")), "new");
    // One of three, which is no reason to ask.
    fs::remove_file(first.join("c.txt")).unwrap();

    world.microsoft.script(|script| {
        script.graph_as = None;
        script.old_drive(old);
    });
    until_state(core, &id, AccountState::DriveReplaced).await;
    adopt_in(core, &id, &first).await;
    looking(core, &id, || first.join("c.txt").exists()).await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&first);
    assert_eq!(changes(&world), Vec::<String>::new());
    assert_eq!(read(&second.join("new.txt")), "new");
    daemon.stop().await;
}

/// A folder is moved to where the one of the drive before was, which the state database still knows.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_can_be_moved_to_where_an_older_one_was() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Work).await;
    let core = &daemon.core;
    let first = world.home().join("First");
    set_up_at(core, &id, &first, &[]).await;
    until_state(core, &id, AccountState::UpToDate).await;
    world.microsoft.script(replace_drive);
    until_state(core, &id, AccountState::DriveReplaced).await;
    let second = world.home().join("Second");
    adopt_in(core, &id, &second).await;
    fs::rename(&first, world.home().join("Kept")).unwrap();
    fs::rename(&second, &first).unwrap();
    until_state(core, &id, AccountState::FolderProblem).await;
    let path = first.to_str().unwrap().to_owned();
    let found = core.locate_sync_root(caller(WINDOW), id.clone(), path);
    assert_eq!(found.await.unwrap().result, FolderCheckResult::Same);
    until_state(core, &id, AccountState::UpToDate).await;
    assert_eq!(read(&first.join("new.txt")), "new");
    assert_all_here(&world.home().join("Kept"));
    assert_eq!(changes(&world), Vec::<String>::new());
    daemon.stop().await;
}

/// The setup is asked for again while the state database still knows the very folder: it is a merge as
/// every setup, so what was deleted meanwhile comes back.
#[tokio::test(flavor = "multi_thread")]
async fn a_setup_done_again_uses_nothing_of_the_first() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    daemon.stop().await;
    edit_folder(&world, |folder| folder["state"] = "again".into());
    fs::remove_file(folder.join("c.txt")).unwrap();
    let daemon = world.core().await;
    let core = &daemon.core;
    set_up_at(core, &id, &folder, &[]).await;
    looking(core, &id, || folder.join("c.txt").exists()).await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    assert_eq!(changes(&world), Vec::<String>::new());
    // One of four files may go without a question.
    world.microsoft.script(|script| {
        let new = script.put("F4", "PIC", "d.txt", "delta");
        let page = DeltaReply::Last(vec![new], "second");
        script.delta.insert("first", page);
    });
    looking(core, &id, || folder.join("Pictures/d.txt").exists()).await;
    until_state(core, &id, AccountState::UpToDate).await;
    // Once it is bound the promise is kept, and a deletion is one.
    fs::remove_file(folder.join("c.txt")).unwrap();
    looking(core, &id, || !changes(&world).is_empty()).await;
    assert_eq!(changes(&world), ["recycle F3"]);
    daemon.stop().await;
}

/// Everything seems to be gone from the drive: it can only be put there again.
#[tokio::test(flavor = "multi_thread")]
async fn a_drive_that_looks_empty_gets_everything_back() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    world.microsoft.script(|script| {
        let mut gone = ["F1", "F2", "F3"].map(|id| script.take(id)).to_vec();
        for id in ["DOC", "PIC"] {
            script.take(id);
            gone.push(deleted(id, "ROOT"));
        }
        let page = DeltaReply::Last(gone, "second");
        script.delta.insert("first", page);
    });
    until_state(core, &id, AccountState::SafetyStop).await;
    let stop = core.safety_stops(id.clone()).await.unwrap().remove(0);
    assert_eq!(stop.reason, StopReason::LooksEmpty);
    assert_eq!(stop.choices, [StopChoice::BringBack]);
    let back = core.resolve_safety_stop(id.clone(), stop.id, StopChoice::BringBack);
    assert_eq!(back.await.unwrap(), StopAnswer::Ok);
    let is_back = || {
        world.microsoft.script(|script| {
            let holds = |folder: &str, name: &str| {
                let folder = script.find("ROOT", folder);
                let id = folder.and_then(|folder| Some(folder["id"].as_str()?.to_owned()));
                id.is_some_and(|id| script.content_of(&id, name).is_some())
            };
            holds("Documents", "a.txt")
                && holds("Pictures", "b.txt")
                && script.content_of("ROOT", "c.txt").is_some()
        })
    };
    looking(core, &id, is_back).await;
    until_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    daemon.stop().await;
}

/// Two accounts never share a folder, nor have one inside the other's.
#[tokio::test(flavor = "multi_thread")]
async fn accounts_do_not_share_folders() {
    let world = world().await;
    let (mut daemon, _, folder) = synced(&world).await;
    let id = add(&world, &mut daemon, Account::OtherPersonal).await;
    let core = &daemon.core;
    let refused = async |path: &Path| {
        let checked = check(core, &id, path).await;
        assert_eq!(checked.check_token, None);
        checked.reason
    };
    assert_eq!(refused(&folder).await, Some(FolderRefusal::AlreadySynced));
    let inside = folder.join("Documents/inside");
    assert_eq!(refused(&inside).await, Some(FolderRefusal::InsideOther));
    assert_eq!(refused(&world.home()).await, Some(FolderRefusal::Home));
    let hidden = world.home().join(".config/x");
    assert_eq!(refused(&hidden).await, Some(FolderRefusal::Settings));
    let relative = refused(Path::new("OneDrive")).await;
    assert_eq!(relative, Some(FolderRefusal::NotFullPath));
    let link = world.home().join("link");
    std::os::unix::fs::symlink(world.home().join("nowhere"), &link).unwrap();
    assert_eq!(refused(&link).await, Some(FolderRefusal::DeadLink));
    let proposed = core.proposed_sync_root(id.clone()).await.unwrap();
    assert_eq!(Path::new(&proposed), world.home().join("OneDrive (2)"));
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_is_in_the_folder_is_shown() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    let token = Some("token".to_owned());
    let opened = core.open_sync_root(id.clone(), token.clone()).await;
    assert_eq!(opened.unwrap(), ShowResult::Shown);
    fs::write(world.home().join("secret.txt"), "x").unwrap();
    std::os::unix::fs::symlink(world.home(), folder.join("out")).unwrap();
    let show = async |path: &str| {
        let shown = core.show_in_folder(id.clone(), path.to_owned(), None);
        shown.await.unwrap()
    };
    assert_eq!(show("Documents/a.txt").await, ShowResult::Shown);
    for outside in [
        "../secret.txt",
        "out/secret.txt",
        "/etc/passwd",
        "gone.txt",
        "",
    ] {
        assert_eq!(show(outside).await, ShowResult::Gone, "{outside}");
    }
    let real = fs::canonicalize(&folder).unwrap();
    assert_eq!(
        world.files.shown(),
        [(real.clone(), token), (real.join("Documents/a.txt"), None)]
    );
    daemon.stop().await;
}

/// Every call about a folder, for an account without one and for one that is not there.
#[tokio::test(flavor = "multi_thread")]
async fn without_a_folder_there_is_nothing_to_tell() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let core = &daemon.core;
    let token = || "0".repeat(32);
    for (account, error) in [(id, "NoSyncRoot"), (token(), "UnknownAccount")] {
        let id = || account.clone();
        let path = || "/x".to_owned();
        is_error(&core.sync_root_status(id()).await, error);
        is_error(&core.sync_progress(id()).await, error);
        is_error(&core.activity(id(), None, 1).await, error);
        is_error(&core.sync_issues(id()).await, error);
        let (group, section) = (IssueGroup::InUse, IssueSection::Waiting);
        let items = core.sync_issue_items(id(), group, section, None, 1);
        is_error(&items.await, error);
        is_error(&core.retry_sync_issues(id(), group).await, error);
        is_error(&core.dismiss_sync_issues(id(), group).await, error);
        is_error(&core.dismiss_trash_notices(id(), 1).await, error);
        is_error(&core.safety_stops(id()).await, error);
        let files = core.safety_stop_files(id(), token(), 0, 1, StopSort::Size);
        is_error(&files.await, error);
        let answer = core.resolve_safety_stop(id(), token(), StopChoice::KeepHere);
        is_error(&answer.await, error);
        is_error(&core.pause(id()).await, error);
        is_error(&core.resume(id()).await, error);
        is_error(&core.open_sync_root(id(), None).await, error);
        is_error(&core.show_in_folder(id(), path(), None).await, error);
        let located = core.locate_sync_root(caller(WINDOW), id(), path());
        is_error(&located.await, error);
        let used = core.use_sync_root(caller(WINDOW), id(), token());
        is_error(&used.await, error);
        is_error(&core.download_again(id()).await, error);
        is_error(&core.continue_with_folder(id(), 3, false).await, error);
        is_error(&core.sync_both_ways(id()).await, error);
        let prepared = core.prepare_adopt_drive(caller(WINDOW), id());
        is_error(&prepared.await, error);
        let adopted = core.adopt_replaced_drive(caller(WINDOW), id(), token());
        is_error(&adopted.await, error);
    }
    daemon.stop().await;
}

/// Everything from the setup to a pause and back happens by itself, without a look anybody asked for.
#[tokio::test(flavor = "multi_thread")]
async fn a_setup_and_a_pause_need_nobody_to_ask_again() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let core = &daemon.core;
    let folder = world.home().join("OneDrive");
    set_up_at(core, &id, &folder, &[]).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    core.pause(id.clone()).await.unwrap();
    waited_state(core, &id, AccountState::Paused).await;
    core.resume(id.clone()).await.unwrap();
    waited_state(core, &id, AccountState::UpToDate).await;
    // Another folder goes the same way.
    let other = world.home().join("Other");
    let token = check(core, &id, &other).await.check_token.unwrap();
    let used = core.use_sync_root(caller(WINDOW), id.clone(), token);
    assert_eq!(used.await.unwrap().result, SetupResult::Ok);
    waited(core, &id, |_| other.join("c.txt").exists()).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&other);
    daemon.stop().await;
}

/// A file changed on the drive after it was listed: the engine finds that out, asks for the drive's
/// changes, which would come by themselves only in five minutes, and is told of them.
#[tokio::test(flavor = "multi_thread")]
async fn the_engine_gets_the_changes_it_asks_for() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    world.microsoft.script(|script| {
        let changed = script.put("F1", "DOC", "a.txt", "alpha, changed");
        let page = DeltaReply::Last(vec![changed], "second");
        script.delta.insert("first", page);
    });
    let folder = world.home().join("OneDrive");
    set_up_at(&daemon.core, &id, &folder, &[]).await;
    let file = folder.join("Documents/a.txt");
    waited(&daemon.core, &id, |_| file.exists()).await;
    waited_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_eq!(read(&file), "alpha, changed");
    daemon.stop().await;
}

/// Reading the drive's changes, which happens all the time, has the engine look at the whole folder
/// only when there are some.
#[tokio::test(flavor = "multi_thread")]
async fn a_quiet_drive_leaves_the_engine_alone() {
    let mut world = world().await;
    world.timing.changes = Duration::from_millis(50);
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Personal).await;
    let core = &daemon.core;
    let folder = world.home().join("OneDrive");
    set_up_at(core, &id, &folder, &[]).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    // Each look that finds both sides in step moves this time on. There may be some more after the
    // first.
    let deadline = Instant::now() + common::WAIT;
    let mut last = None;
    loop {
        let now = waited_state(core, &id, AccountState::UpToDate)
            .await
            .last_sync;
        if now == last {
            break;
        }
        assert!(Instant::now() < deadline, "the engine looks all the time");
        last = now;
        // More than the seconds this time is told in.
        tokio::time::sleep(Duration::from_millis(2500)).await;
        rounds(&world, 5).await;
    }

    world.microsoft.script(|script| {
        let new = script.put("F4", "ROOT", "new.txt", "delta");
        let page = DeltaReply::Last(vec![new], "second");
        script.delta.insert("first", page);
    });
    waited(core, &id, |_| folder.join("new.txt").exists()).await;
    daemon.stop().await;
}

/// The engine does not run before the account file says that the folder is bound: the marker counts
/// on with it, and the file would have the folder bound again as it was.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_syncs_before_the_binding_is_written() {
    let mut world = world().await;
    world.timing.changes = Duration::from_millis(50);
    let mut daemon = world.core().await;
    // The drive cannot be listed yet, so the folder is not bound at once.
    let listing = world.microsoft.script(|script| {
        script.sign_in_as = Account::Personal;
        script.delta.insert("", DeltaReply::Status(500)).unwrap()
    });
    let core = daemon.core.clone();
    let sign_in = core.begin_sign_in(caller(WINDOW), "onedrive".to_owned(), None);
    let sign_in = sign_in.await.unwrap();
    let id = daemon.events.sign_in(&sign_in).await.1.unwrap();
    let folder = world.home().join("OneDrive");
    set_up_at(&core, &id, &folder, &[]).await;
    // The database is open from here on.
    rounds(&world, 1).await;
    {
        let _unwritable = Unwritable::new(&world);
        world
            .microsoft
            .script(|script| script.delta.insert("", listing));
        common::eventually(|| {
            let (core, id) = (core.clone(), id.clone());
            async move {
                let status = core.folder_tree_status(id).await.unwrap();
                status.up_to_date && status.complete
            }
        })
        .await;
        rounds(&world, 10).await;
        let status = core.account_status(id.clone()).await.unwrap();
        assert_eq!(status.state, AccountState::GettingReady);
        let asked = world
            .microsoft
            .script(|script| script.content_requests.len());
        assert_eq!(asked, 0);
    }
    waited_state(&core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    let file = world.account_file_json();
    assert_eq!(file["accounts"][0]["folder"]["state"], "bound");
    daemon.stop().await;
}

/// Two accounts are given the same folder in the same moment: one of them gets it.
#[tokio::test(flavor = "multi_thread")]
async fn two_setups_at_once_do_not_take_one_folder() {
    let world = world().await;
    let mut daemon = world.core().await;
    let one = add(&world, &mut daemon, Account::Personal).await;
    let two = add(&world, &mut daemon, Account::OtherPersonal).await;
    let core = &daemon.core;
    let folder = world.home().join("OneDrive");
    let tokens = [
        check(core, &one, &folder).await.check_token.unwrap(),
        check(core, &two, &folder).await.check_token.unwrap(),
    ];
    let [first, second] = tokens;
    let (first, second) = tokio::join!(
        core.finish_setup(caller(WINDOW), one, first, Vec::new()),
        core.finish_setup(caller(WINDOW), two, second, Vec::new()),
    );
    let (first, second) = (first.unwrap(), second.unwrap());
    let (done, refused) = if first.result == SetupResult::Ok {
        (first, second)
    } else {
        (second, first)
    };
    assert_eq!(done.result, SetupResult::Ok);
    assert_eq!(refused.result, SetupResult::Changed);
    let reason = refused.check.unwrap().reason;
    assert_eq!(reason, Some(FolderRefusal::AlreadySynced));
    daemon.stop().await;
}

fn private_folder(path: &Path) {
    let mut private = fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut private, 0o700);
    private.create(path).unwrap();
}

/// Copies a folder with everything in it, as `cp -a` does.
fn copy(from: &Path, to: &Path) {
    private_folder(to);
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let there = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &there);
        } else {
            fs::copy(entry.path(), &there).unwrap();
        }
    }
}

fn marker(folder: &Path) -> String {
    let marker = read(&folder.join(".asya-drive-root"));
    let number = marker.lines().nth(1).unwrap().split(' ').next();
    number.unwrap().to_owned()
}

/// A copy of the account's folder has its marker, and is another folder all the same: it is not found
/// as the one that moved, and gets a marker, and with it a journal, of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_the_folder_is_not_the_folder() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    core.pause(id.clone()).await.unwrap();
    waited_state(core, &id, AccountState::Paused).await;
    let other = world.home().join("Copy");
    copy(&folder, &other);
    let number = marker(&folder);
    assert_eq!(marker(&other), number);
    let first = journal_of(&world, &id);
    let path = other.to_str().unwrap().to_owned();
    let found = core.locate_sync_root(caller(WINDOW), id.clone(), path);
    let found = found.await.unwrap();
    assert_eq!(found.result, FolderCheckResult::Holds);
    let details = core.account_details(id.clone()).await.unwrap();
    assert_eq!(details.path.as_deref(), folder.to_str());

    let token = found.check_token.unwrap();
    let used = core.use_sync_root(caller(WINDOW), id.clone(), token);
    assert_eq!(used.await.unwrap().result, SetupResult::Ok);
    assert_ne!(marker(&other), number);
    assert_eq!(marker(&folder), number);
    core.resume(id.clone()).await.unwrap();
    waited_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&other);
    assert_all_here(&folder);
    let own = journal_of(&world, &id);
    assert_ne!(own, first);
    daemon.stop().await;
}

/// The user goes on with a folder that lost its marker, and it is emptied before the call comes: the
/// marker is not written, or everything would count as deleted here.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_was_emptied_does_not_go_on() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    let core = &daemon.core;
    fs::remove_file(folder.join(".asya-drive-root")).unwrap();
    let unmarked = |status: &AccountStatus| status.folder_problem == Some(FolderProblem::Unmarked);
    until(core, &id, unmarked).await;
    for name in ["Documents", "Pictures"] {
        fs::remove_dir_all(folder.join(name)).unwrap();
    }
    fs::remove_file(folder.join("c.txt")).unwrap();
    let answer = core
        .continue_with_folder(id.clone(), 3, false)
        .await
        .unwrap();
    assert_eq!(answer.result, SetupResult::NotOffered);
    assert!(!folder.join(".asya-drive-root").exists());

    let emptied = |status: &AccountStatus| status.folder_problem == Some(FolderProblem::Emptied);
    until(core, &id, emptied).await;
    let answer = core.download_again(id.clone()).await.unwrap();
    assert_eq!(answer.result, SetupResult::Ok, "{answer:?}");
    waited_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    daemon.stop().await;
}

/// The files of a safety stop go to the trash on the user's word, which holds for the stop they saw before a
/// restart too: it is the same one. From the first moment syncing is told of again it is what is shown.
#[tokio::test(flavor = "multi_thread")]
async fn the_deletions_of_a_safety_stop_go_to_the_trash() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    delete_two_there(&world);
    until_state(&daemon.core, &id, AccountState::SafetyStop).await;
    let old = daemon
        .core
        .safety_stops(id.clone())
        .await
        .unwrap()
        .remove(0);
    daemon.stop().await;

    let daemon = world.core().await;
    let core = &daemon.core;
    // Known once an engine has told anything: never something else first.
    let status = waited(core, &id, |status| status.files_to_fix.is_some()).await;
    assert_eq!(status.state, AccountState::SafetyStop);
    assert!(core.sync_issues(id.clone()).await.unwrap().known);
    let stop = core.safety_stops(id.clone()).await.unwrap().remove(0);
    assert_eq!((&stop.id, stop.count), (&old.id, old.count));
    let files = core.safety_stop_files(id.clone(), old.id, 0, 9, StopSort::Name);
    assert_eq!(files.await.unwrap().files.len(), 2);
    let resolve = |stop| core.resolve_safety_stop(id.clone(), stop, StopChoice::ApplyDeletions);
    assert_eq!(resolve("0".repeat(32)).await.unwrap(), StopAnswer::Changed);
    assert_all_here(&folder);

    assert_eq!(resolve(stop.id.clone()).await.unwrap(), StopAnswer::Ok);
    // From here on nobody is asked about it, whether it is carried out already or not.
    let stops = core.safety_stops(id.clone()).await.unwrap();
    let is_done = |stop: &SafetyStop| stop.answered && stop.choices.is_empty();
    assert!(stops.iter().all(is_done), "{stops:?}");
    let status = core.account_status(id.clone()).await.unwrap();
    assert_ne!(status.state, AccountState::SafetyStop);
    waited_state(core, &id, AccountState::UpToDate).await;
    assert!(!folder.join("Documents/a.txt").exists());
    assert!(!folder.join("c.txt").exists());
    assert_eq!(read(&folder.join("Pictures/b.txt")), "beta");
    let trash = world.home().join(".local/share/Trash/files");
    assert_eq!(read(&trash.join("a.txt")), "alpha");
    assert_eq!(read(&trash.join("c.txt")), "gamma");
    assert_eq!(core.safety_stops(id.clone()).await.unwrap().len(), 0);
    assert_eq!(
        resolve(stop.id).await.unwrap(),
        StopAnswer::Changed,
        "an answer is for one time"
    );
    daemon.stop().await;
}

/// The user takes the new drive for the folder they had. Another one that is at its path by then, as
/// the empty folder of a disk that is not mounted, is not touched.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_drive_gets_only_the_folder_that_was_bound() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Work).await;
    let core = &daemon.core;
    let folder = world.home().join("OneDrive");
    set_up_at(core, &id, &folder, &[]).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    world.microsoft.script(|script| {
        script.graph_as = Some(Account::WorkNewDrive);
        script.new_drive();
        let new = vec![root(), script.put("N1", "ROOT", "new.txt", "new")];
        script.delta.insert("", DeltaReply::Last(new, "new"));
    });
    until_state(core, &id, AccountState::DriveReplaced).await;
    let prepare = async || {
        let prepared = core.prepare_adopt_drive(caller(WINDOW), id.clone());
        prepared.await.map(|adoption| adoption.drive_token)
    };
    let adopt = |token| core.adopt_replaced_drive(caller(WINDOW), id.clone(), token);

    // It is exchanged after the user was asked.
    let token = prepare().await.unwrap();
    let aside = world.home().join("Aside");
    fs::rename(&folder, &aside).unwrap();
    private_folder(&folder);
    fs::write(folder.join("theirs.txt"), "theirs").unwrap();
    is_error(&adopt(token).await, "Failed");
    // And before.
    is_error(&prepare().await, "Failed");
    let names: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["theirs.txt"], "nothing was written there");
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(status.state, AccountState::DriveReplaced);

    fs::rename(&folder, world.home().join("Theirs")).unwrap();
    fs::rename(&aside, &folder).unwrap();
    let token = prepare().await.unwrap();
    assert_eq!(adopt(token).await.unwrap(), AdoptResult::Ok);
    waited(core, &id, |_| folder.join("new.txt").exists()).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    daemon.stop().await;
}

/// The database is lost and the drive was replaced: the drive is decided first, and that word is
/// enough for both.
#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_drive_comes_before_a_lost_database() {
    let world = world().await;
    let mut daemon = world.core().await;
    let id = add(&world, &mut daemon, Account::Work).await;
    let folder = world.home().join("OneDrive");
    set_up_at(&daemon.core, &id, &folder, &[]).await;
    waited_state(&daemon.core, &id, AccountState::UpToDate).await;
    daemon.stop().await;
    lose_database(&world, &id);
    world.microsoft.script(|script| {
        script.graph_as = Some(Account::WorkNewDrive);
        script.new_drive();
        let new = vec![root(), script.put("N1", "ROOT", "new.txt", "new")];
        script.delta.insert("", DeltaReply::Last(new, "new"));
    });

    let daemon = world.core().await;
    let core = &daemon.core;
    until_state(core, &id, AccountState::DriveReplaced).await;
    common::eventually(|| {
        let file = world.account_file_json();
        std::future::ready(file["accounts"][0]["folder"]["state"] == "again")
    })
    .await;
    let token = check(core, &id, &folder).await.check_token.unwrap();
    let finished = core.finish_setup(caller(WINDOW), id.clone(), token, Vec::new());
    assert_eq!(finished.await.unwrap().result, SetupResult::NotOffered);

    let adoption = core.prepare_adopt_drive(caller(WINDOW), id.clone());
    let token = adoption.await.unwrap().drive_token;
    let adopted = core.adopt_replaced_drive(caller(WINDOW), id.clone(), token);
    assert_eq!(adopted.await.unwrap(), AdoptResult::Ok);
    waited(core, &id, |_| folder.join("new.txt").exists()).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    assert_all_here(&folder);
    daemon.stop().await;
}

/// The newest of `group`, and whether the user has not seen it.
async fn told(core: &Core, id: &str, group: IssueGroup) -> Option<(Option<i64>, bool)> {
    let groups = core.sync_issues(id.to_owned()).await.unwrap().groups;
    let one = groups.iter().find(|one| one.group == group)?;
    assert_eq!(one.count, 1);
    Some((one.newest_at, one.news))
}

/// What the drive's tree holds back is news once, and not after every start.
#[tokio::test(flavor = "multi_thread")]
async fn what_was_seen_is_no_news_after_a_restart() {
    let world = world().await;
    world.microsoft.script(|script| {
        let files = vec![
            root(),
            script.put("F1", "ROOT", "a.txt", "alpha"),
            script.put("F2", "ROOT", "a/b", "no name Linux has"),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let (daemon, id, _) = synced(&world).await;
    let group = IssueGroup::RenameThere;
    let core = &daemon.core;
    let (since, news) = told(core, &id, group).await.unwrap();
    assert!(news);
    core.dismiss_sync_issues(id.clone(), group).await.unwrap();
    assert_eq!(told(core, &id, group).await, Some((since, false)));
    daemon.stop().await;
    // Until what is noted anew would have a later time.
    tokio::time::sleep(Duration::from_millis(1100)).await;

    let daemon = world.core().await;
    waited_state(&daemon.core, &id, AccountState::UpToDate).await;
    // The engine reads them from its journal as it starts; until then it says that it does not know.
    let known = async || daemon.core.sync_issues(id.clone()).await.unwrap().known;
    for _ in 0..500 {
        if known().await {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let again = told(&daemon.core, &id, group).await;
    assert_eq!(again, Some((since, false)));
    daemon.stop().await;
}

/// The journal of account `id`'s folder, while no engine has it open.
fn journal(world: &World, id: &str) -> rusqlite::Connection {
    let folder = world.state_folder().join("state");
    rusqlite::Connection::open(folder.join(journal_of(world, id))).unwrap()
}

/// How many notices the engine keeps.
fn notices(world: &World, id: &str) -> i64 {
    let count = "SELECT count(*) FROM issue WHERE entry LIKE '%changed_in_trash%'";
    let journal = journal(world, id);
    journal.query_row(count, [], |row| row.get(0)).unwrap()
}

/// Since when the notice of [`put_notice`] waits.
const NOTICE_SINCE: i64 = 1_700_000_000;

/// Puts a changed file into the trash and the line the engine writes for it into its journal, which no
/// engine has open; returns where the file is.
fn put_notice(world: &World, id: &str, folder: &Path) -> PathBuf {
    let trash = world.home().join(".local/share/Trash/files");
    fs::create_dir_all(&trash).unwrap();
    let trashed = trash.join("report.txt");
    fs::write(&trashed, "the last change").unwrap();
    let entry = serde_json::json!(["t1-1", {
        "group": "changed_in_trash",
        "path": b"Documents/report.txt",
        "detail": "It was changed at the last moment.",
        "since": NOTICE_SINCE,
        "retry_at": null,
        "trashed": trashed.to_str().unwrap().as_bytes(),
        "tries": 0,
        "version": null,
        "leaving": null,
    }]);
    let number = u128::from_str_radix(&marker(folder), 16).unwrap();
    let written = journal(world, id).execute(
        "INSERT INTO issue (root, key, entry) VALUES (?1, 't1-1', ?2)",
        (number.to_be_bytes().as_slice(), entry.to_string()),
    );
    assert_eq!(written.unwrap(), 1);
    trashed
}

/// The user takes another folder before they have read of a change that went to the trash: they are
/// told of it all the same, though the first folder's journal is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_notice_is_not_lost_with_the_folder() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    daemon.stop().await;
    let trashed = put_notice(&world, &id, &folder);
    let first = journal_of(&world, &id);
    let daemon = world.core().await;
    let core = &daemon.core;
    waited_state(core, &id, AccountState::UpToDate).await;
    let other = world.home().join("Other");
    let token = check(core, &id, &other).await.check_token.unwrap();
    let used = core.use_sync_root(caller(WINDOW), id.clone(), token);
    assert_eq!(used.await.unwrap().result, SetupResult::Ok);
    waited(core, &id, |_| other.join("c.txt").exists()).await;
    waited_state(core, &id, AccountState::UpToDate).await;
    let group = IssueGroup::ChangedInTrash;
    let news = Some((Some(NOTICE_SINCE), true));
    assert_eq!(told(core, &id, group).await, news);
    daemon.stop().await;
    assert_ne!(journal_of(&world, &id), first);
    assert_eq!(notices(&world, &id), 1);
    assert_eq!(read(&trashed), "the last change");
}

/// A file was changed in the very moment it went to the trash. That moment cannot be made here, so
/// the line the engine writes for it is put into its journal; from there on everything is as it is
/// for the user: the engine tells of it, over a restart too, until they have read it.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_went_to_the_trash_is_told_until_it_was_read() {
    let world = world().await;
    let (daemon, id, folder) = synced(&world).await;
    assert_eq!(
        told(&daemon.core, &id, IssueGroup::ChangedInTrash).await,
        None
    );
    daemon.stop().await;
    let trashed = put_notice(&world, &id, &folder);
    let since = NOTICE_SINCE;

    // Twice: as long as nobody has read it.
    for _ in 0..2 {
        let daemon = world.core().await;
        let core = &daemon.core;
        let status = waited_state(core, &id, AccountState::UpToDate).await;
        // Nothing in it waits to sync.
        assert_eq!(
            (status.files_to_fix, status.files_to_review),
            (Some(0), Some(1))
        );
        let group = IssueGroup::ChangedInTrash;
        assert_eq!(told(core, &id, group).await, Some((Some(since), true)));
        let items = core.sync_issue_items(id.clone(), group, IssueSection::Fix, None, 9);
        let items = items.await.unwrap().items;
        assert_eq!(items.len(), 1);
        assert_eq!(
            (items[0].folder.as_str(), items[0].name.as_str()),
            ("Documents", "report.txt")
        );
        assert_eq!(items[0].trashed.as_deref(), trashed.to_str());
        assert!(!items[0].local);
        // One that is in the trash is not missing among those in step.
        let progress = core.sync_progress(id.clone()).await.unwrap();
        assert_eq!(progress.synced_files, Some(3));
        // Up to an earlier one: this one was not read.
        core.dismiss_trash_notices(id.clone(), since - 1)
            .await
            .unwrap();
        assert_eq!(told(core, &id, group).await, Some((Some(since), true)));
        daemon.stop().await;
        assert_eq!(notices(&world, &id), 1);
    }

    let daemon = world.core().await;
    let core = &daemon.core;
    waited_state(core, &id, AccountState::UpToDate).await;
    core.dismiss_trash_notices(id.clone(), since).await.unwrap();
    assert_eq!(told(core, &id, IssueGroup::ChangedInTrash).await, None);
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(status.files_to_review, Some(0));
    // The engine ends it too, and the file stays where it is.
    common::eventually(|| std::future::ready(notices(&world, &id) == 0)).await;
    daemon.stop().await;
    let daemon = world.core().await;
    waited_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_eq!(
        told(&daemon.core, &id, IssueGroup::ChangedInTrash).await,
        None
    );
    assert_eq!(read(&trashed), "the last change");
    daemon.stop().await;
}
