//! What goes wrong with the folder of a Google account, and what is left out of it, through the interface's
//! calls: the pages of documents in a folder that leaves and comes back, files that leave My Drive or go to
//! its trash unseen, a sign-in that ends, another drive, and a crash in the middle of an answer. A real
//! folder, state database, engine and trash, and the small Google Drive of `crates/gdrive/tests`. In all of
//! it nothing at Google goes to the trash that the user did not say.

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
#[cfg(target_os = "linux")]
#[path = "../../desktop/tests/support/mod.rs"]
mod support;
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
    Backend as _, DaemonError,
    types::{
        AccountState, AccountStatus, AdoptResult, FolderFiles, IssueCount, IssueGroup, IssueItem,
        IssueReason, LinkAnswer, SelectionResult, SetupResult, StopAnswer, StopChoice,
    },
};
use common::ROOT;
use fake_drive::{Break, FakeDrive, Request};
use serde_json::json;
use world::{
    Daemon, KeyringState, World, caller,
    google::{FakeGoogle, add},
};

/// The window whose calls these are.
const WINDOW: u32 = 1;

/// The top folder of another drive of the same person.
const OTHER_ROOT: &str = "OTHERROOTFOLDER";

/// How many files there are besides, so that the few that go are far below what stops for safety.
const MORE: usize = 12;

/// A computer, a Google that signs in, and the drive of whoever does.
struct Setting {
    world: World,
    google: FakeGoogle,
    drive: FakeDrive,
}

impl Setting {
    /// Plans holds two documents and notes.txt; Top holds stays.txt and the folder Sub with old.txt; More
    /// holds many files; keep.txt is in no folder.
    async fn new() -> Self {
        let mut world = World::new(Some(KeyringState::Unlocked)).await;
        // A look now is how a test has the feed and the engine see what it changed.
        world.timing.check_now_gap = Duration::ZERO;
        let google = FakeGoogle::start(&world).await;
        let drive = FakeDrive::start().await;
        google.script(|script| script.drive = Some(drive.uri.clone()));
        {
            let mut state = drive.state();
            state.file("KEEP", "keep.txt", ROOT, b"keep");
            state.folder("PLANS", "Plans", ROOT);
            state.native("DOC", "Plan", "document", "PLANS");
            state.native("DOC2", "Budget", "document", "PLANS");
            state.file("NOTES", "notes.txt", "PLANS", b"notes");
            state.folder("TOP", "Top", ROOT);
            state.file("STAYS", "stays.txt", "TOP", b"stays");
            state.folder("SUB", "Sub", "TOP");
            state.file("OLD", "old.txt", "SUB", b"old");
            state.folder("MORE", "More", ROOT);
            for number in 0..MORE {
                let content = format!("more {number}");
                let (id, name) = (format!("MORE{number}"), format!("{number}.txt"));
                state.file(&id, &name, "MORE", content.as_bytes());
            }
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

    fn trash(&self) -> PathBuf {
        self.world.trash()
    }

    /// Whether nothing of this computer went to the trash.
    fn is_trash_empty(&self) -> bool {
        fs::read_dir(self.trash()).map_or(true, |mut items| items.next().is_none())
    }

    async fn core(&self) -> Daemon {
        self.google.core(&self.world).await
    }

    /// A core with the account in step with its folder.
    async fn synced(&self) -> (Daemon, String) {
        let mut daemon = self.core().await;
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
        until_in_step(core, &id, || self.is_whole()).await;
        (daemon, id)
    }

    /// Whether everything of the drive is here as it was at first.
    fn is_whole(&self) -> bool {
        let folder = self.folder();
        let has = |path: &str, content: &[u8]| read(&folder.join(path)).as_deref() == Some(content);
        self.has_plans()
            && has("keep.txt", b"keep")
            && has("Top/stays.txt", b"stays")
            && has("Top/Sub/old.txt", b"old")
            && (0..MORE).all(|number| {
                let content = format!("more {number}");
                has(&format!("More/{number}.txt"), content.as_bytes())
            })
    }

    /// Whether "Plans" has the pages of its documents, and its file.
    fn has_plans(&self) -> bool {
        let has =
            |name: &str, content: &[u8]| read(&self.plans().join(name)).as_deref() == Some(content);
        has("Plan.html", &page("Plan", "DOC"))
            && has("Budget.html", &page("Budget", "DOC2"))
            && has("notes.txt", b"notes")
    }

    fn is_trashed(&self, id: &str) -> bool {
        self.drive.state().items[id].trashed
    }

    /// Nothing at Google went to the trash, by whomever.
    fn assert_nothing_trashed(&self) {
        let state = self.drive.state();
        let trashed: Vec<_> = state.items.iter().filter(|(_, one)| one.trashed).collect();
        assert!(trashed.is_empty(), "{trashed:?}");
    }

    /// How often the drive was asked to change the item `id`.
    fn asked_of(&self, id: &str) -> usize {
        let end = format!("/{id}");
        self.drive
            .count(|request| request.writes() && request.path.ends_with(&end))
    }

    /// Has the engine look at everything once more: it uploads the new file `name`.
    async fn once_more(&self, core: &Core, id: &str, name: &str) {
        fs::write(self.folder().join(name), name).unwrap();
        until_in_step(core, id, || named(&self.drive, name) == 1).await;
    }

    /// The state database, which nobody has open while no core runs.
    fn database(&self, id: &str) -> rusqlite::Connection {
        let file = self
            .world
            .state_folder()
            .join(format!("state/{id}.sqlite3"));
        rusqlite::Connection::open(file).unwrap()
    }

    /// Puts so many files into the drive's trash that syncing stops for safety.
    fn trash_many(&self) {
        let mut state = self.drive.state();
        for number in 0..MORE {
            state.trash(&format!("MORE{number}"));
        }
    }

    /// Nothing reaches the drive until its breaks are forgotten.
    fn disconnect(&self) {
        for _ in 0..5000 {
            self.drive.next(|_| true, Break::LostBefore);
        }
    }

    /// Whether the drive has the file `number` of the folder More, as it was.
    fn has_there(&self, number: usize) -> bool {
        let (name, content) = (format!("{number}.txt"), format!("more {number}"));
        let state = self.drive.state();
        state.items.values().any(|one| {
            let last = one.revisions.last();
            one.name == name
                && !one.trashed
                && one.parents == ["MORE"]
                && last.is_some_and(|(_, now)| now == content.as_bytes())
        })
    }

    /// The number of the safety stop that is remembered as told of the account.
    #[cfg(target_os = "linux")]
    fn told_stop(&self, id: &str) -> Option<u64> {
        let settings = fs::read(self.world.state_folder().join("settings.json")).ok()?;
        let kept: serde_json::Value = serde_json::from_slice(&settings).ok()?;
        kept["told"][id]["stop"].as_u64()
    }

    /// Deletes the folder Sub here. In the moment it goes to the trash there somebody adds new.txt to it,
    /// and puts the folder above into the trash, so that nothing comes out again.
    fn lose_a_file_with_its_folder(&self) {
        self.drive.before(
            |request| request.writes() && request.path.ends_with("/SUB"),
            |state| state.file("NEW", "new.txt", "SUB", b"new"),
        );
        self.drive.before(
            |request| {
                let search = request.query.get("q");
                search.is_some_and(|search| {
                    search.contains("'SUB' in parents") && search.contains("trashed = true")
                })
            },
            |state| state.trash("TOP"),
        );
        fs::remove_dir_all(self.folder().join("Top/Sub")).unwrap();
    }
}

/// The page of the document `id`, called `name`.
fn page(name: &str, id: &str) -> Vec<u8> {
    link_file_content(NativeKind::Document, &common::id(id), name).into_bytes()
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

/// How many items of the drive are called `name` and are not in its trash.
fn named(drive: &FakeDrive, name: &str) -> usize {
    let state = drive.state();
    let items = state.items.values();
    items.filter(|one| one.name == name && !one.trashed).count()
}

/// Waits until the account's status is as `accept` wants, having everything looked at meanwhile.
async fn until(core: &Core, id: &str, accept: impl Fn(&AccountStatus) -> bool) -> AccountStatus {
    let deadline = Instant::now() + world::WAIT;
    loop {
        let status = core.account_status(id.to_owned()).await.unwrap();
        if accept(&status) {
            return status;
        }
        if Instant::now() >= deadline {
            let issues = core.sync_issues(id.to_owned()).await;
            panic!("still {status:?}, {issues:?}");
        }
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn until_state(core: &Core, id: &str, state: AccountState) {
    until(core, id, |status| status.state == state).await;
}

/// Waits until all is synced, no folder is to leave any more, and `right` holds.
async fn until_in_step(core: &Core, id: &str, right: impl Fn() -> bool) {
    until(core, id, |status| {
        status.state == AccountState::UpToDate && status.folders_leaving.is_none() && right()
    })
    .await;
}

/// What the account says of the files of `group`.
async fn told(core: &Core, id: &str, group: IssueGroup) -> Vec<IssueItem> {
    let known = core.sync_issues(id.to_owned()).await.unwrap().groups;
    let mut items = Vec::new();
    for of in known.iter().filter(|known| known.group == group) {
        let page = core.sync_issue_items(id.to_owned(), group, of.section, None, 100);
        items.extend(page.await.unwrap().items);
    }
    items
}

/// Waits until `right` holds for what is told of `group`, and gives that.
async fn until_group(
    core: &Core,
    id: &str,
    group: IssueGroup,
    right: impl Fn(&[IssueItem]) -> bool,
) -> Vec<IssueItem> {
    let deadline = Instant::now() + world::WAIT;
    loop {
        let items = told(core, id, group).await;
        if right(&items) {
            return items;
        }
        if Instant::now() >= deadline {
            let status = core.account_status(id.to_owned()).await;
            let issues = core.sync_issues(id.to_owned()).await;
            panic!("{group:?}: still {items:?}; {status:?}, {issues:?}");
        }
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Waits until `group` has the item `item` of the drive, and gives what is told of it.
async fn until_told(core: &Core, id: &str, group: IssueGroup, item: &str) -> IssueItem {
    let is_it = |one: &IssueItem| one.item.as_deref() == Some(item);
    let items = until_group(core, id, group, |items| items.iter().any(is_it)).await;
    items.into_iter().find(is_it).unwrap()
}

/// Has the account leave out the folders `excluded`, at once.
async fn leave_out(core: &Core, id: &str, excluded: &[&str]) {
    let excluded = excluded.iter().map(|&one| one.to_owned()).collect();
    let answer = core.apply_selection(caller(WINDOW), id.to_owned(), excluded, Vec::new(), 0);
    assert_eq!(answer.await.unwrap().result, SelectionResult::Applied);
}

async fn pause(core: &Core, id: &str) {
    core.pause(id.to_owned()).await.unwrap();
    until_state(core, id, AccountState::Paused).await;
}

async fn answer(core: &Core, id: &str, item: &str, answer: LinkAnswer) -> u32 {
    let answered = core.answer_deleted_links(id.to_owned(), vec![item.to_owned()], answer);
    answered.await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn the_pages_of_a_folder_leave_with_it_and_come_back() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    leave_out(core, &id, &["PLANS"]).await;
    until_in_step(core, &id, || !setting.plans().exists()).await;
    let trashed = setting.trash().join("Plans");
    assert_eq!(read(&trashed.join("Plan.html")), Some(page("Plan", "DOC")));
    assert_eq!(read(&trashed.join("notes.txt")).unwrap(), b"notes");
    // Asya Drive took them away, and not the user: there is nothing to ask.
    for group in [IssueGroup::LinkDeleted, IssueGroup::Documents] {
        assert_eq!(told(core, &id, group).await, []);
    }

    leave_out(core, &id, &[]).await;
    until_in_step(core, &id, || setting.is_whole()).await;
    until_told(core, &id, IssueGroup::Documents, "DOC").await;
    assert_eq!(told(core, &id, IssueGroup::LinkDeleted).await, []);
    // All of it was here alone.
    assert_eq!(setting.drive.count(Request::writes), 0);
    daemon.stop().await;
}

/// The user wrote something of their own into a page: Google can't take it for the document, so it is all
/// there is of it.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_the_user_changed_stays_when_its_folder_leaves() {
    const OWN: &[u8] = b"<p>what I thought of it</p>";
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    let changed = setting.plans().join("Plan.html");
    pause(core, &id).await;
    fs::write(&changed, OWN).unwrap();
    leave_out(core, &id, &["PLANS"]).await;
    core.resume(id.clone()).await.unwrap();
    until_in_step(core, &id, || !setting.plans().join("Budget.html").exists()).await;
    assert_eq!(read(&changed).unwrap(), OWN);
    until_group(core, &id, IssueGroup::OnlyHere, |items| {
        items
            .iter()
            .any(|one| (one.folder.as_str(), one.name.as_str()) == ("Plans", "Plan.html"))
    })
    .await;
    assert_eq!(setting.drive.count(Request::writes), 0);

    // Chosen again there are both, whatever they are called then.
    leave_out(core, &id, &[]).await;
    until_in_step(core, &id, || {
        let there = contents(&setting.plans());
        there.iter().any(|content| content == OWN) && there.contains(&page("Plan", "DOC"))
    })
    .await;
    assert_eq!(told(core, &id, IssueGroup::LinkDeleted).await, []);
    setting.assert_nothing_trashed();
    daemon.stop().await;
}

/// What a preview says of a folder with documents: a page the user changed stays, as nothing can be done with
/// it at Google, a new file goes up first, and one that was only saved again just goes.
#[tokio::test(flavor = "multi_thread")]
async fn a_preview_knows_that_a_changed_page_stays() {
    let mut setting = Setting::new().await;
    // The look at the folder has all the time it needs, on a slow machine as well.
    setting.world.timing.engine_end = Duration::from_secs(120);
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    pause(core, &id).await;
    let plans = setting.plans();
    fs::write(plans.join("Plan.html"), "<p>what I thought of it</p>").unwrap();
    fs::write(plans.join("new.txt"), "never synced").unwrap();
    fs::write(plans.join("notes.txt"), "notes").unwrap();
    let excluded = vec!["PLANS".to_owned()];
    let shown = core.preview_selection(caller(WINDOW), id.clone(), excluded, Vec::new(), None);
    let shown = shown.await.unwrap();
    let one = || {
        Some(vec![FolderFiles {
            folder: "Plans".to_owned(),
            count: 1,
        }])
    };
    assert!(shown.two_way);
    assert_eq!(shown.remove_folders, 1);
    assert_eq!(shown.unuploaded, one());
    assert_eq!(shown.local_only, one());
    // Looking changed nothing.
    assert_eq!(setting.drive.count(Request::writes), 0);
    assert!(plans.join("Budget.html").exists());
    setting.assert_nothing_trashed();
    daemon.stop().await;
}

/// The user deletes a page of a folder they have just left out. They were told that nothing at Google is
/// deleted by this, so there is nothing to ask, now and when the folder is chosen again.
#[tokio::test(flavor = "multi_thread")]
async fn a_page_deleted_in_a_folder_that_is_left_out_asks_nothing() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    pause(core, &id).await;
    leave_out(core, &id, &["PLANS"]).await;
    fs::remove_file(setting.plans().join("Plan.html")).unwrap();
    core.resume(id.clone()).await.unwrap();
    until_in_step(core, &id, || !setting.plans().exists()).await;
    assert_eq!(told(core, &id, IssueGroup::LinkDeleted).await, []);

    leave_out(core, &id, &[]).await;
    until_in_step(core, &id, || setting.is_whole()).await;
    assert_eq!(told(core, &id, IssueGroup::LinkDeleted).await, []);
    assert_eq!(setting.drive.count(Request::writes), 0);
    daemon.stop().await;
}

/// The same, and the folder is chosen again before the engine saw anything of it.
#[tokio::test(flavor = "multi_thread")]
async fn it_asks_nothing_when_the_folder_is_chosen_again_at_once() {
    for restarts in [false, true] {
        let setting = Setting::new().await;
        let (mut daemon, id) = setting.synced().await;
        pause(&daemon.core, &id).await;
        leave_out(&daemon.core, &id, &["PLANS"]).await;
        fs::remove_file(setting.plans().join("Plan.html")).unwrap();
        if restarts {
            daemon.stop().await;
            daemon = setting.core().await;
        }
        let core = &daemon.core;
        leave_out(core, &id, &[]).await;
        core.resume(id.clone()).await.unwrap();
        let deadline = Instant::now() + world::WAIT;
        while !setting.is_whole() {
            let asked = told(core, &id, IssueGroup::LinkDeleted).await;
            assert_eq!(asked, [], "restarts: {restarts}");
            assert!(Instant::now() < deadline, "restarts: {restarts}");
            core.check_now(id.clone()).await.unwrap();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        until_in_step(core, &id, || setting.is_whole()).await;
        assert_eq!(told(core, &id, IssueGroup::LinkDeleted).await, []);
        assert_eq!(setting.drive.count(Request::writes), 0);
        daemon.stop().await;
    }
}

/// Somebody answers right after a start: until it is known which documents wait, no answer says that none does.
#[tokio::test(flavor = "multi_thread")]
async fn an_answer_right_after_a_start_is_not_told_that_nothing_waits() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    fs::remove_file(setting.plans().join("Plan.html")).unwrap();
    until_told(&daemon.core, &id, IssueGroup::LinkDeleted, "DOC").await;
    daemon.stop().await;

    let daemon = setting.core().await;
    let core = &daemon.core;
    let deadline = Instant::now() + world::WAIT;
    loop {
        let issues = core.sync_issues(id.clone()).await.unwrap();
        let has_it = |of: &IssueCount| of.group == IssueGroup::LinkDeleted;
        assert!(
            !issues.known || issues.groups.iter().any(has_it),
            "{issues:?}"
        );
        let status = core.account_status(id.clone()).await.unwrap();
        assert_ne!(status.files_to_review, Some(0), "{status:?}");
        let doc = vec!["DOC".to_owned()];
        match core
            .answer_deleted_links(id.clone(), doc, LinkAnswer::BringBack)
            .await
        {
            Ok(count) => {
                assert_eq!(count, 1);
                break;
            }
            Err(error) => assert!(matches!(error, DaemonError::NotSyncing(_)), "{error:?}"),
        }
        assert!(Instant::now() < deadline, "never known");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    until_in_step(core, &id, || setting.is_whole()).await;
    until_group(core, &id, IssueGroup::LinkDeleted, <[_]>::is_empty).await;
    // Now it is known, and none waits.
    assert_eq!(answer(core, &id, "DOC", LinkAnswer::BringBack).await, 0);
    daemon.stop().await;
}

/// The question about a page stands when its folder is left out: it is over, and a late answer does nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_about_a_page_ends_when_its_folder_is_left_out() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    fs::remove_file(setting.plans().join("Plan.html")).unwrap();
    until_told(core, &id, IssueGroup::LinkDeleted, "DOC").await;
    leave_out(core, &id, &["PLANS"]).await;
    until_in_step(core, &id, || !setting.plans().exists()).await;
    until_group(core, &id, IssueGroup::LinkDeleted, <[_]>::is_empty).await;
    assert_eq!(answer(core, &id, "DOC", LinkAnswer::Trash).await, 0);

    leave_out(core, &id, &[]).await;
    until_in_step(core, &id, || setting.is_whole()).await;
    assert_eq!(told(core, &id, IssueGroup::LinkDeleted).await, []);
    assert_eq!(setting.drive.count(Request::writes), 0);
    daemon.stop().await;
}

/// What the desktop is told, by notifications on the session bus.
#[cfg(target_os = "linux")]
mod notices {
    use std::time::{SystemTime, UNIX_EPOCH};

    use asya_drive_core::{Desktop, SessionBus};
    use asya_drive_desktop::{Surroundings, tray::TrayBus};
    use asya_drive_ipc::types::StopSort;
    use asya_drive_test_bus::TestBus;

    use super::{
        support::{self, Fake, member, reply},
        *,
    };

    /// The desktop of a session on the world's bus, without a window that could be started.
    async fn session(world: &World) -> Desktop {
        Desktop {
            session: Some(SessionBus {
                connection: world.bus().connect().await.unwrap(),
                tray: TrayBus::Address(world.bus().address().to_owned()),
                surroundings: Surroundings::Native,
                window: "/nowhere/asya-drive".into(),
            }),
            system: None,
        }
    }

    /// A server that shows every notification, under the number 7.
    async fn notification_server(bus: &TestBus) -> Fake {
        Fake::start(bus, "org.freedesktop.Notifications", |call| {
            match member(call).as_str() {
                "GetCapabilities" => reply(call, &vec!["actions", "body"]),
                "Notify" => reply(call, &7_u32),
                _ => reply(call, &()),
            }
        })
        .await
    }

    /// The title of the last of `count` notifications there were, once there are so many.
    async fn title(server: &Fake, count: usize) -> String {
        type Notify = (
            String,
            u32,
            String,
            String,
            String,
            Vec<String>,
            support::Options,
            i32,
        );
        let shown = server.called("Notify", count).await;
        let (_, _, _, title, ..): Notify = shown[count - 1].body().deserialize().unwrap();
        title
    }

    /// Waits until the clock is past `since`: the times of notices are kept in seconds.
    async fn until_later_than(since: i64) {
        let since = Duration::from_secs(u64::try_from(since).unwrap());
        let is_later = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs()
                > since.as_secs()
        };
        support::eventually(is_later).await;
    }

    /// Each of the three groups is told once, over restarts, and again only when something is added; of what asks
    /// for nothing not on the same day.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_notification_is_not_repeated_by_a_restart() {
        let mut setting = Setting::new().await;
        setting.world.timing.notice_after = Duration::from_millis(100);
        setting.world.timing.notice_files_after = Duration::from_millis(100);
        let server = notification_server(setting.world.bus()).await;
        setting.world.desktop = session(&setting.world).await;
        let settings = setting.world.state_folder().join("settings.json");
        // What was told is written down after the desktop has shown it.
        let is_kept = |group: &str| {
            let settings = settings.clone();
            let name = format!("\"{group}\"");
            async move {
                support::eventually(|| {
                    fs::read_to_string(&settings).is_ok_and(|text| text.contains(&name))
                })
                .await;
            }
        };
        let (daemon, id) = setting.synced().await;
        fs::remove_file(setting.plans().join("Plan.html")).unwrap();
        until_told(&daemon.core, &id, IssueGroup::LinkDeleted, "DOC").await;
        let first = "1 link to a Google document was deleted here";
        assert_eq!(title(&server, 1).await, first);
        is_kept("link_deleted").await;
        daemon.stop().await;

        // Another one that comes later is the next, so the first was not told again: it would have been due
        // before.
        let daemon = setting.core().await;
        let link = until_told(&daemon.core, &id, IssueGroup::LinkDeleted, "DOC").await;
        setting.drive.before(
            |request| request.writes() && request.path.contains("KEEP"),
            |state| state.write("KEEP", b"theirs"),
        );
        fs::write(setting.folder().join("keep.txt"), b"ours").unwrap();
        until_told(&daemon.core, &id, IssueGroup::Overtaken, "KEEP").await;
        let overtaken = "1 file changed in two places at the same moment";
        assert_eq!(title(&server, 2).await, overtaken);
        until_later_than(link.since).await;
        fs::remove_file(setting.plans().join("Budget.html")).unwrap();
        until_told(&daemon.core, &id, IssueGroup::LinkDeleted, "DOC2").await;
        let both = "2 links to Google documents were deleted here";
        assert_eq!(title(&server, 3).await, both);
        setting.lose_a_file_with_its_folder();
        until_told(&daemon.core, &id, IssueGroup::TookAlong, "NEW").await;
        let along = "1 file went to the trash with its folder";
        assert_eq!(title(&server, 4).await, along);
        is_kept("overtaken").await;
        is_kept("took_along").await;
        daemon.stop().await;

        // It was two days ago that the user was told of the overtaken one.
        let mut kept: serde_json::Value =
            serde_json::from_slice(&fs::read(&settings).unwrap()).unwrap();
        let at = &mut kept["told"][&id]["groups_at"]["overtaken"];
        *at = json!(at.as_i64().unwrap() - 2 * 24 * 60 * 60);
        fs::write(&settings, kept.to_string()).unwrap();

        // All three are still there, and none is told before one that is new.
        let daemon = setting.core().await;
        until_told(&daemon.core, &id, IssueGroup::LinkDeleted, "DOC2").await;
        let kept = until_told(&daemon.core, &id, IssueGroup::Overtaken, "KEEP").await;
        until_told(&daemon.core, &id, IssueGroup::TookAlong, "NEW").await;
        until_later_than(kept.since).await;
        setting.drive.before(
            |request| request.writes() && request.path.contains("NOTES"),
            |state| state.write("NOTES", b"theirs"),
        );
        fs::write(setting.plans().join("notes.txt"), b"ours").unwrap();
        until_told(&daemon.core, &id, IssueGroup::Overtaken, "NOTES").await;
        let overtaken = "2 files changed in two places at the same moment";
        assert_eq!(title(&server, 5).await, overtaken);
        daemon.stop().await;
        assert_eq!(server.calls("Notify").len(), 5);
    }

    /// A safety stop is the same one after a restart, so the desktop shows it once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_safety_stop_is_told_once_over_a_restart() {
        let mut setting = Setting::new().await;
        setting.world.timing.notice_after = Duration::from_millis(100);
        setting.world.timing.notice_files_after = Duration::from_millis(100);
        let server = notification_server(setting.world.bus()).await;
        setting.world.desktop = session(&setting.world).await;
        let (daemon, id) = setting.synced().await;
        setting.trash_many();
        until_state(&daemon.core, &id, AccountState::SafetyStop).await;
        let stopped = "Syncing stopped to keep your files safe";
        assert_eq!(title(&server, 1).await, stopped);
        let stops = daemon.core.safety_stops(id.clone()).await.unwrap();
        // What was told is written down after the desktop has shown it.
        support::eventually(|| setting.told_stop(&id).is_some()).await;
        daemon.stop().await;

        let daemon = setting.core().await;
        let core = &daemon.core;
        until_state(core, &id, AccountState::SafetyStop).await;
        // Long enough for it to be due, were it to be told again.
        tokio::time::sleep(Duration::from_secs(1)).await;
        let again = core.safety_stops(id.clone()).await.unwrap();
        assert_eq!((again.len(), &again[0].id), (1, &stops[0].id));
        assert_eq!(server.calls("Notify").len(), 1);

        let stop = again[0].id.clone();
        let answer = core.resolve_safety_stop(id.clone(), stop, StopChoice::ApplyDeletions);
        assert_eq!(answer.await.unwrap(), StopAnswer::Ok);
        until_in_step(core, &id, || !setting.folder().join("More/0.txt").exists()).await;
        // What comes next is told as ever.
        fs::remove_file(setting.plans().join("Plan.html")).unwrap();
        until_told(core, &id, IssueGroup::LinkDeleted, "DOC").await;
        let deleted = "1 link to a Google document was deleted here";
        assert_eq!(title(&server, 2).await, deleted);
        daemon.stop().await;
    }

    /// The answer to a safety stop could not be carried out before the computer was shut down. The question is
    /// there again, so the desktop tells it again, though not before the restart.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_safety_stop_whose_answer_was_lost_is_told_again() {
        let mut setting = Setting::new().await;
        setting.world.timing.notice_after = Duration::from_millis(100);
        let server = notification_server(setting.world.bus()).await;
        setting.world.desktop = session(&setting.world).await;
        let (daemon, id) = setting.synced().await;
        setting.trash_many();
        let core = &daemon.core;
        until_state(core, &id, AccountState::SafetyStop).await;
        let stopped = "Syncing stopped to keep your files safe";
        assert_eq!(title(&server, 1).await, stopped);
        support::eventually(|| setting.told_stop(&id).is_some()).await;
        let stop = core.safety_stops(id.clone()).await.unwrap().remove(0).id;

        // From now on nothing reaches the drive, and nothing goes to the trash without asking it.
        setting.disconnect();
        let resolve = |choice| core.resolve_safety_stop(id.clone(), stop.clone(), choice);
        let answer = resolve(StopChoice::ApplyDeletions).await;
        assert_eq!(answer.unwrap(), StopAnswer::Ok);
        assert_eq!(setting.told_stop(&id), None);
        // Long enough for it to be due, were it to be told twice.
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(server.calls("Notify").len(), 1);
        // It is there until it is carried out, and nobody is asked again.
        let stops = core.safety_stops(id.clone()).await.unwrap();
        assert_eq!((stops.len(), &stops[0].id), (1, &stop));
        assert!(
            stops[0].answered && stops[0].choices.is_empty(),
            "{stops:?}"
        );
        let files = core.safety_stop_files(id.clone(), stop.clone(), 0, 100, StopSort::Name);
        assert_eq!(files.await.unwrap().files.len(), MORE);
        let status = core.account_status(id.clone()).await.unwrap();
        assert_ne!(status.state, AccountState::SafetyStop);
        let opposite = resolve(StopChoice::BringBack).await;
        assert_eq!(
            opposite.unwrap(),
            StopAnswer::Changed,
            "the first one holds"
        );
        // The engine begins anew at once, without the answer: whoever gave it is told.
        pause(core, &id).await;
        // A stop is there for as long as its engine runs.
        world::eventually(|| async { core.safety_stops(id.clone()).await.unwrap().is_empty() })
            .await;
        core.resume(id.clone()).await.unwrap();
        until_state(core, &id, AccountState::SafetyStop).await;
        assert_eq!(title(&server, 2).await, stopped);
        support::eventually(|| setting.told_stop(&id).is_some()).await;
        let answer = resolve(StopChoice::ApplyDeletions).await;
        assert_eq!(answer.unwrap(), StopAnswer::Ok);
        daemon.stop().await;
        assert!(setting.is_whole(), "nothing was deleted");

        setting.drive.state().forget_breaks();
        let daemon = setting.core().await;
        until_state(&daemon.core, &id, AccountState::SafetyStop).await;
        assert_eq!(title(&server, 3).await, stopped);
        assert!(setting.is_whole(), "nothing was deleted");
        daemon.stop().await;
    }
}

/// While offline the user has the files of a safety stop brought back, and then leaves out their folder. The
/// last copies are the ones here, so they go up before the folder leaves: afterwards the user finds each in
/// its folder on the drive.
#[tokio::test(flavor = "multi_thread")]
async fn files_that_are_brought_back_are_on_the_drive_before_their_folder_leaves() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    setting.trash_many();
    until_state(core, &id, AccountState::SafetyStop).await;
    let stop = core.safety_stops(id.clone()).await.unwrap().remove(0).id;
    setting.disconnect();
    let answer = core.resolve_safety_stop(id.clone(), stop, StopChoice::BringBack);
    assert_eq!(answer.await.unwrap(), StopAnswer::Ok);
    leave_out(core, &id, &["MORE"]).await;
    until(core, &id, |status| {
        status.folders_leaving == Some(1) && status.leaving_waits_for.is_some()
    })
    .await;
    assert!(setting.is_whole(), "nothing leaves while offline");

    setting.drive.state().forget_breaks();
    let more = setting.folder().join("More");
    let is_kept = |number: usize| {
        // Here first: a file that went between the two looks is there already.
        let here = read(&more.join(format!("{number}.txt")));
        here.is_some_and(|here| here == format!("more {number}").as_bytes())
            || setting.has_there(number)
    };
    // At every look on the way, not only at the end.
    until(core, &id, |status| {
        for number in 0..MORE {
            assert!(is_kept(number), "{number}.txt is on neither side");
        }
        let is_in_step = status.state == AccountState::UpToDate && status.folders_leaving.is_none();
        is_in_step && !more.exists()
    })
    .await;
    for number in 0..MORE {
        assert!(setting.has_there(number), "{number}.txt");
    }
    assert!(!setting.is_trashed("MORE"));
    assert!(setting.has_plans(), "nothing else changed");
    daemon.stop().await;
}

/// Somebody takes a file out of My Drive, and another is deleted there for good or not shared any more:
/// Google does not say which. The copies here are the last ones the user has.
#[tokio::test(flavor = "multi_thread")]
async fn what_left_the_drive_stays_here_and_is_told_until_it_is_read() {
    let setting = Setting::new().await;
    {
        let mut state = setting.drive.state();
        state.file("GONE", "gone.txt", "PLANS", b"gone");
        state.file("AWAY", "away.txt", "PLANS", b"away");
    }
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    let (gone, away) = (
        setting.plans().join("gone.txt"),
        setting.plans().join("away.txt"),
    );
    until_in_step(core, &id, || gone.exists() && away.exists()).await;
    {
        let mut state = setting.drive.state();
        state.delete("GONE");
        state.items.get_mut("AWAY").unwrap().parents.clear();
        state.changed("AWAY");
    }
    let one = until_told(core, &id, IssueGroup::LeftDrive, "GONE").await;
    let other = until_told(core, &id, IssueGroup::LeftDrive, "AWAY").await;
    assert_eq!(
        (one.reason, one.folder.as_str(), one.name.as_str()),
        (Some(IssueReason::Gone), "Plans", "gone.txt")
    );
    assert_eq!(
        (other.reason, other.folder.as_str(), other.name.as_str()),
        (None, "Plans", "away.txt")
    );
    assert_eq!(read(&gone).unwrap(), b"gone");

    // They no longer sync, also what is changed in them.
    fs::write(&away, b"away, and changed here").unwrap();
    setting.once_more(core, &id, "later.txt").await;
    assert_eq!(setting.asked_of("AWAY"), 0);
    assert_eq!(setting.drive.state().content("AWAY"), b"away");
    assert_eq!(named(&setting.drive, "gone.txt"), 0);
    daemon.stop().await;

    // Nobody has read it yet, so it is told after a restart too, as it was.
    let daemon = setting.core().await;
    let core = &daemon.core;
    for (item, before) in [("GONE", &one), ("AWAY", &other)] {
        let again = until_told(core, &id, IssueGroup::LeftDrive, item).await;
        assert_eq!(
            (again.reason, &again.folder, &again.name, again.since),
            (before.reason, &before.folder, &before.name, before.since)
        );
    }
    let newest = told(core, &id, IssueGroup::LeftDrive).await;
    let newest = newest.iter().map(|one| one.since).max().unwrap();
    let read_of = core.dismiss_notices(id.clone(), IssueGroup::LeftDrive, newest);
    read_of.await.unwrap();
    assert_eq!(told(core, &id, IssueGroup::LeftDrive).await, []);
    // The engine has heard it when it did something that was asked of it later.
    setting.once_more(core, &id, "much later.txt").await;
    daemon.stop().await;

    let daemon = setting.core().await;
    setting.once_more(&daemon.core, &id, "last.txt").await;
    assert_eq!(told(&daemon.core, &id, IssueGroup::LeftDrive).await, []);
    assert_eq!(read(&gone).unwrap(), b"gone");
    assert_eq!(read(&away).unwrap(), b"away, and changed here");
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_went_to_the_trash_with_its_folder_is_told_until_it_is_read() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    setting.lose_a_file_with_its_folder();
    let notice = until_told(&daemon.core, &id, IssueGroup::TookAlong, "NEW").await;
    assert_eq!(
        (notice.folder.as_str(), notice.name.as_str()),
        ("Top/Sub", "new.txt")
    );
    // What the user deleted themselves is no news to them, nor what somebody else did.
    let all = told(&daemon.core, &id, IssueGroup::TookAlong).await;
    assert_eq!(all.len(), 1, "{all:?}");
    let place = daemon.core.web_page(id.clone(), Some("NEW".to_owned()));
    assert_eq!(place.await.unwrap(), "https://drive.google.com/open?id=NEW");
    // The folder above went by somebody's hand, and here it is in the trash.
    let top = setting.folder().join("Top");
    until_in_step(&daemon.core, &id, || !top.exists()).await;
    // It is told before the drive's item is taken as known, so that no crash between the two hides it; until
    // then it may be told anew, with a later time. Now it is known, and the time stays.
    let notice = until_told(&daemon.core, &id, IssueGroup::TookAlong, "NEW").await;
    daemon.stop().await;

    let daemon = setting.core().await;
    let core = &daemon.core;
    let again = until_told(core, &id, IssueGroup::TookAlong, "NEW").await;
    assert_eq!(again.since, notice.since);
    let read_of = core.dismiss_notices(id.clone(), IssueGroup::TookAlong, again.since);
    read_of.await.unwrap();
    assert_eq!(told(core, &id, IssueGroup::TookAlong).await, []);
    setting.once_more(core, &id, "later.txt").await;
    daemon.stop().await;

    let daemon = setting.core().await;
    setting.once_more(&daemon.core, &id, "last.txt").await;
    assert_eq!(told(&daemon.core, &id, IssueGroup::TookAlong).await, []);
    daemon.stop().await;
}

/// Somebody else put the folder of a document into the trash, of which there is a second link here. A
/// document comes out only with its folder, and so does everything else that is in it.
#[tokio::test(flavor = "multi_thread")]
async fn a_document_that_is_restored_brings_its_folder_back() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    let copy = setting.folder().join("copy.html");
    fs::copy(setting.plans().join("Plan.html"), &copy).unwrap();
    until_group(core, &id, IssueGroup::LinkCopy, |items| !items.is_empty()).await;
    setting.drive.state().trash("PLANS");
    until_in_step(core, &id, || !setting.plans().exists()).await;
    until_told(core, &id, IssueGroup::LinkInTrash, "DOC").await;
    // Nobody but the user takes out what somebody else put there.
    setting.once_more(core, &id, "later.txt").await;
    assert!(setting.is_trashed("PLANS"));
    assert_eq!(setting.asked_of("PLANS"), 0);

    let restored = core.restore_documents(id.clone(), vec!["DOC".to_owned()]);
    assert_eq!(restored.await, Ok(1));
    until_in_step(core, &id, || {
        !setting.is_trashed("PLANS") && setting.is_whole()
    })
    .await;
    setting.assert_nothing_trashed();
    until_group(core, &id, IssueGroup::LinkInTrash, <[_]>::is_empty).await;
    assert_eq!(read(&copy).unwrap(), page("Plan", "DOC"));
    // It is the same folder, and not a new one with its name.
    assert_eq!(named(&setting.drive, "Plans"), 1);
    daemon.stop().await;
}

/// The sign-in ends while the account has a folder. Until there is a new one nothing changes on either side,
/// and then what was done meanwhile goes on, with the question for the page that was deleted.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_waits_for_a_new_sign_in() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    setting
        .google
        .script(|script| script.ended = script.sign_ins);
    // The drive takes the token no more, and there is no other.
    "ya29.nobodys".clone_into(&mut setting.drive.state().token);
    until_state(&daemon.core, &id, AccountState::SignedOut).await;
    setting.drive.state().token.clear();

    let folder = setting.folder();
    fs::write(folder.join("keep.txt"), b"offline").unwrap();
    fs::write(folder.join("Plans/mine.txt"), b"mine").unwrap();
    fs::remove_file(folder.join("Plans/Plan.html")).unwrap();
    setting.drive.state().write("NOTES", b"meanwhile");
    daemon.stop().await;
    let mut daemon = setting.core().await;
    let core = daemon.core.clone();
    until_state(&core, &id, AccountState::SignedOut).await;
    for _ in 0..5 {
        core.check_now(id.clone()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let details = core.account_details(id.clone()).await.unwrap();
    assert_eq!(details.path.as_deref(), folder.to_str());
    assert_eq!(read(&folder.join("Plans/notes.txt")).unwrap(), b"notes");
    assert_eq!(setting.drive.count(Request::writes), 0);

    let begun = core.reauthenticate_account(caller(WINDOW), id.clone());
    let begun = begun.await.unwrap();
    assert_eq!(daemon.events.sign_in(&begun).await.1.unwrap(), id);
    until_in_step(&core, &id, || {
        let is_there = setting.drive.state().content("KEEP") == b"offline";
        is_there
            && named(&setting.drive, "mine.txt") == 1
            && read(&folder.join("Plans/notes.txt")).is_some_and(|content| content == b"meanwhile")
    })
    .await;
    until_told(&core, &id, IssueGroup::LinkDeleted, "DOC").await;
    setting.assert_nothing_trashed();
    assert_eq!(named(&setting.drive, "keep.txt"), 1);
    daemon.stop().await;
}

/// Another drive of the same person, with one file.
async fn another_drive() -> FakeDrive {
    let drive = FakeDrive::start().await;
    {
        let mut state = drive.state();
        state.folder(OTHER_ROOT, "My Drive", ROOT);
        state.items.get_mut(OTHER_ROOT).unwrap().parents.clear();
        // Whoever asks for the top folder is given this one.
        state.items.get_mut(ROOT).unwrap().says = json!({ "id": OTHER_ROOT });
        state.file("OTHER", "other.txt", OTHER_ROOT, b"other");
    }
    drive
}

/// Google gives the account another drive than the one its folder was synced with: nothing of it is read
/// before the user says so, and then nothing here is deleted.
#[tokio::test(flavor = "multi_thread")]
async fn another_drive_waits_for_the_user() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    daemon.stop().await;
    let other = another_drive().await;
    let give = |drive: &FakeDrive| {
        let uri = drive.uri.clone();
        setting.google.script(|script| script.drive = Some(uri));
    };
    give(&other);
    let daemon = setting.core().await;
    until_state(&daemon.core, &id, AccountState::DriveReplaced).await;
    for _ in 0..5 {
        daemon.core.check_now(id.clone()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let is_read = |request: &Request| {
        request.path.contains("/changes") || request.path == "/drive/v3/files" || request.writes()
    };
    assert_eq!(other.count(is_read), 0);
    assert!(setting.is_whole());
    assert!(setting.is_trash_empty());
    daemon.stop().await;

    // The old one is there again: all goes on, and nothing seems to be missing.
    give(&setting.drive);
    let daemon = setting.core().await;
    setting.once_more(&daemon.core, &id, "later.txt").await;
    assert!(setting.is_whole());
    assert_eq!(told(&daemon.core, &id, IssueGroup::LinkDeleted).await, []);
    daemon.stop().await;

    give(&other);
    let written = setting.drive.count(Request::writes);
    let daemon = setting.core().await;
    let core = &daemon.core;
    until_state(core, &id, AccountState::DriveReplaced).await;
    let adoption = core.prepare_adopt_drive(caller(WINDOW), id.clone());
    let token = adoption.await.unwrap().drive_token;
    let adopted = core.adopt_replaced_drive(caller(WINDOW), id.clone(), token);
    assert_eq!(adopted.await.unwrap(), AdoptResult::Ok);
    let new = setting.folder().join("other.txt");
    until_in_step(core, &id, || {
        read(&new).is_some_and(|content| content == b"other") && named(&other, "keep.txt") == 1
    })
    .await;
    // The pages open documents this drive does not have: they stay, and are no files for it.
    assert!(setting.is_whole());
    assert_eq!(named(&other, "Plan.html") + named(&other, "Plan"), 0);
    let copies = until_group(core, &id, IssueGroup::LinkCopy, |items| items.len() == 2).await;
    assert!(copies.iter().all(|one| one.folder == "Plans"), "{copies:?}");
    assert_eq!(setting.drive.count(Request::writes), written);
    setting.assert_nothing_trashed();
    daemon.stop().await;
}

/// The daemon is ended by force after the user said that a document goes to the trash: the database knows
/// that this was about to be asked, and the answer itself is forgotten.
async fn a_crash_after_the_answer(has_arrived: bool) {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let deleted = setting.plans().join("Plan.html");
    fs::remove_file(&deleted).unwrap();
    until_told(&daemon.core, &id, IssueGroup::LinkDeleted, "DOC").await;
    daemon.stop().await;
    let database = setting.database(&id);
    for mark in [
        "UPDATE base_item SET removing = 'remote' WHERE item_id = 'DOC'",
        "UPDATE remote_item SET own_trash = 'asked' WHERE item_id = 'DOC'",
    ] {
        assert_eq!(database.execute(mark, []).unwrap(), 1, "{mark}");
    }
    database.close().unwrap();
    if has_arrived {
        setting.drive.state().trash("DOC");
    }

    let daemon = setting.core().await;
    let core = &daemon.core;
    setting.once_more(core, &id, "later.txt").await;
    // It is only looked at what became of it.
    assert_eq!(setting.asked_of("DOC"), 0);
    assert!(!deleted.exists());
    if has_arrived {
        until_group(core, &id, IssueGroup::LinkDeleted, <[_]>::is_empty).await;
        assert!(setting.is_trashed("DOC"));
        // It is known that Asya Drive put it there: the page brings it back.
        fs::write(&deleted, page("Plan", "DOC")).unwrap();
        until_in_step(core, &id, || !setting.is_trashed("DOC")).await;
        until_told(core, &id, IssueGroup::Documents, "DOC").await;
        assert_eq!(told(core, &id, IssueGroup::LinkInTrash).await, []);
    } else {
        until_told(core, &id, IssueGroup::LinkDeleted, "DOC").await;
        assert!(!setting.is_trashed("DOC"));
        assert_eq!(answer(core, &id, "DOC", LinkAnswer::Trash).await, 1);
        until_in_step(core, &id, || setting.is_trashed("DOC")).await;
        until_group(core, &id, IssueGroup::LinkDeleted, <[_]>::is_empty).await;
        assert_eq!(setting.asked_of("DOC"), 1);
    }
    assert!(!setting.is_trashed("DOC2") && !setting.is_trashed("PLANS"));
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_is_asked_for_again_when_the_request_never_left() {
    a_crash_after_the_answer(false).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_that_went_before_the_crash_is_known_for_our_own_doing() {
    a_crash_after_the_answer(true).await;
}
