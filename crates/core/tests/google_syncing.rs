//! The folder of a Google account from its setup on, through the interface's calls (DESIGN §18): a real
//! folder, a real state database and engine, and the small Google Drive of `crates/gdrive/tests`, which
//! can lose any answer.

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
    Backend as _, DaemonError,
    types::{
        AccountState, ActivityKind, IssueGroup, IssueItem, IssueReason, LinkAnswer, SetupResult,
    },
};
use common::ROOT;
use fake_drive::{Break, FakeDrive, Request};
use world::{
    Daemon, DeltaReply, KeyringState, World, caller,
    google::{FakeGoogle, add},
    root,
};

/// The window whose calls these are.
const WINDOW: u32 = 1;

/// A computer, a Google that signs in, and the drive of whoever does.
struct Setting {
    world: World,
    google: FakeGoogle,
    drive: FakeDrive,
}

impl Setting {
    /// The drive has a file, and a document in a folder.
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

    /// A core with the account in step with its folder.
    async fn synced(&self) -> (Daemon, String) {
        let mut daemon = self.google.core(&self.world).await;
        let id = add(&mut daemon).await;
        listed(&daemon.core, &id).await;
        set_up_at(&daemon.core, &id, &self.folder()).await;
        until(&daemon.core, &id, || self.has_page("Plan", "DOC")).await;
        (daemon, id)
    }

    /// Whether the folder "Plans" has the page of the document `id`, called `name`.
    fn has_page(&self, name: &str, id: &str) -> bool {
        let page = link_file_content(NativeKind::Document, &common::id(id), name);
        let path = self.folder().join(format!("Plans/{name}.html"));
        fs::read(path).is_ok_and(|content| content == page.into_bytes())
    }

    fn is_trashed(&self, id: &str) -> bool {
        self.drive.state().items[id].trashed
    }
}

/// Waits until the account's drive is listed.
async fn listed(core: &Core, id: &str) {
    let deadline = Instant::now() + world::WAIT;
    loop {
        let status = core.folder_tree_status(id.to_owned()).await.unwrap();
        if status.up_to_date && status.complete {
            return;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits until the account is in step and `right` holds, having everything looked at meanwhile.
async fn until(core: &Core, id: &str, right: impl Fn() -> bool) {
    let deadline = Instant::now() + world::WAIT;
    loop {
        let status = core.account_status(id.to_owned()).await.unwrap();
        if status.state == AccountState::UpToDate && right() {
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

/// Makes `path` the account's folder.
async fn set_up_at(core: &Core, id: &str, path: &Path) {
    let path = path.to_str().unwrap().to_owned();
    let check = core.check_sync_root(caller(WINDOW), id.to_owned(), path);
    let token = check.await.unwrap().check_token.unwrap();
    let answer = core
        .finish_setup(caller(WINDOW), id.to_owned(), token, Vec::new())
        .await
        .unwrap();
    assert_eq!(answer.result, SetupResult::Ok, "{answer:?}");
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

/// Waits until `group` has the item `item` of the drive, and gives what is told of it.
async fn until_told(core: &Core, id: &str, group: IssueGroup, item: &str) -> IssueItem {
    let deadline = Instant::now() + world::WAIT;
    loop {
        let items = told(core, id, group).await;
        let mut items = items.into_iter();
        if let Some(found) = items.find(|one| one.item.as_deref() == Some(item)) {
            return found;
        }
        assert!(Instant::now() < deadline, "{group:?} never has {item}");
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn read(path: &Path) -> Option<Vec<u8>> {
    fs::read(path).ok()
}

/// The ids of what is called `name` on the drive and is not in its trash.
fn named(drive: &FakeDrive, name: &str) -> Vec<String> {
    let state = drive.state();
    let items = state.items.iter();
    items
        .filter(|(_, item)| item.name == name && !item.trashed)
        .map(|(id, _)| id.clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_is_set_up_and_syncs_both_ways() {
    let setting = Setting::new().await;
    let mut daemon = setting.google.core(&setting.world).await;
    let id = add(&mut daemon).await;
    listed(&daemon.core, &id).await;
    let proposed = daemon.core.proposed_sync_root(id.clone()).await.unwrap();
    assert_eq!(Path::new(&proposed), setting.folder());
    // The account is there without a folder over a restart, as one made before Google could sync.
    daemon.stop().await;
    let daemon = setting.google.core(&setting.world).await;
    let core = &daemon.core;
    let status = core.account_status(id.clone()).await.unwrap();
    assert_eq!(status.state, AccountState::SetupNotFinished);
    listed(core, &id).await;
    set_up_at(core, &id, &setting.folder()).await;
    until(core, &id, || setting.has_page("Plan", "DOC")).await;
    let folder = setting.folder();
    assert_eq!(read(&folder.join("keep.txt")).unwrap(), b"keep");
    let root = core.sync_root_status(id.clone()).await.unwrap();
    assert!(root.two_way);
    let document = until_told(core, &id, IssueGroup::Documents, "DOC").await;
    assert_eq!(
        (document.folder.as_str(), document.name.as_str()),
        ("Plans", "Plan.html")
    );

    fs::write(folder.join("Plans/new.txt"), b"from here").unwrap();
    until(core, &id, || named(&setting.drive, "new.txt").len() == 1).await;
    let new = named(&setting.drive, "new.txt").remove(0);
    {
        let state = setting.drive.state();
        assert_eq!(state.content(&new), b"from here");
        assert_eq!(state.items[&new].parents, ["PLANS"]);
    }
    setting.drive.state().write("KEEP", b"from there");
    until(core, &id, || {
        read(&folder.join("keep.txt")).is_some_and(|content| content == b"from there")
    })
    .await;
    let done = core.activity(id.clone(), None, 100).await.unwrap().entries;
    let has = |kind| done.iter().any(|entry| entry.kind == kind);
    assert!(
        has(ActivityKind::Uploaded) && has(ActivityKind::Updated),
        "{done:?}"
    );

    // What changes on both sides while nothing runs is there afterwards.
    daemon.stop().await;
    fs::write(folder.join("keep.txt"), b"offline").unwrap();
    setting.drive.state().write(&new, b"meanwhile");
    let daemon = setting.google.core(&setting.world).await;
    until(&daemon.core, &id, || {
        let is_there = setting.drive.state().content("KEEP") == b"offline";
        is_there
            && read(&folder.join("Plans/new.txt")).is_some_and(|content| content == b"meanwhile")
    })
    .await;
    assert_eq!(named(&setting.drive, "keep.txt"), ["KEEP"]);
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_page_renamed_here_renames_its_document_over_a_restart_too() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let plans = setting.folder().join("Plans");
    fs::rename(plans.join("Plan.html"), plans.join("Budget.html")).unwrap();
    until(&daemon.core, &id, || {
        named(&setting.drive, "Budget") == ["DOC"] && setting.has_page("Budget", "DOC")
    })
    .await;

    // The drive does it, and its answer is lost with the core that asked.
    setting.drive.next(Request::writes, Break::LostAfter);
    fs::rename(plans.join("Budget.html"), plans.join("Costs.html")).unwrap();
    daemon.core.check_now(id.clone()).await.unwrap();
    world::eventually(|| std::future::ready(named(&setting.drive, "Costs") == ["DOC"])).await;
    daemon.stop().await;
    let daemon = setting.google.core(&setting.world).await;
    until(&daemon.core, &id, || setting.has_page("Costs", "DOC")).await;
    let names: Vec<_> = fs::read_dir(&plans)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(names, ["Costs.html"]);
    assert_eq!(named(&setting.drive, "Costs"), ["DOC"]);
    assert_eq!(
        told(&daemon.core, &id, IssueGroup::LinkDeleted).await,
        [] as [asya_drive_ipc::types::IssueItem; 0]
    );
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_goes_to_the_trash_only_with_an_answer_for_it() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    let page = setting.folder().join("Plans/Plan.html");
    let answer = async |item: &str, answer| {
        core.answer_deleted_links(id.clone(), vec![item.to_owned()], answer)
            .await
    };
    assert_eq!(answer("DOC", LinkAnswer::Trash).await, Ok(0), "not asked");

    fs::remove_file(&page).unwrap();
    until_told(core, &id, IssueGroup::LinkDeleted, "DOC").await;
    assert!(!setting.is_trashed("DOC"));
    assert_eq!(answer("KEEP", LinkAnswer::Trash).await, Ok(0));
    let unknown = answer("DOC", LinkAnswer::Unknown).await;
    assert!(matches!(unknown, Err(DaemonError::InvalidArgument(_))));
    assert_eq!(answer("DOC", LinkAnswer::BringBack).await, Ok(1));
    until(core, &id, || setting.has_page("Plan", "DOC")).await;
    assert!(!setting.is_trashed("DOC"));

    // A paused account takes no answer, and does not say that nothing waits for one.
    fs::remove_file(&page).unwrap();
    until_told(core, &id, IssueGroup::LinkDeleted, "DOC").await;
    core.pause(id.clone()).await.unwrap();
    let refused = answer("DOC", LinkAnswer::BringBack).await;
    assert!(matches!(refused, Err(DaemonError::NotSyncing(_))));
    let refused = core.restore_documents(id.clone(), vec!["DOC".to_owned()]);
    assert!(matches!(refused.await, Err(DaemonError::NotSyncing(_))));
    until_told(core, &id, IssueGroup::LinkDeleted, "DOC").await;
    core.resume(id.clone()).await.unwrap();
    until(core, &id, || true).await;
    until_told(core, &id, IssueGroup::LinkDeleted, "DOC").await;
    assert_eq!(answer("DOC", LinkAnswer::BringBack).await, Ok(1));
    until(core, &id, || setting.has_page("Plan", "DOC")).await;

    // The question outlives the core that asked it.
    fs::remove_file(&page).unwrap();
    until_told(core, &id, IssueGroup::LinkDeleted, "DOC").await;
    daemon.stop().await;
    let daemon = setting.google.core(&setting.world).await;
    until_told(&daemon.core, &id, IssueGroup::LinkDeleted, "DOC").await;
    assert!(!setting.is_trashed("DOC"));
    let answered = daemon.core.answer_deleted_links(
        id.clone(),
        vec!["DOC".to_owned(), "KEEP".to_owned()],
        LinkAnswer::Trash,
    );
    assert_eq!(answered.await, Ok(1));
    until(&daemon.core, &id, || setting.is_trashed("DOC")).await;
    assert!(!setting.is_trashed("KEEP") && !page.exists());
    daemon.stop().await;
}

/// Somebody else puts a document into the trash of which there is a second link here.
#[tokio::test(flavor = "multi_thread")]
async fn a_document_in_the_trash_there_comes_back_when_asked_for() {
    let setting = Setting::new().await;
    // One of few would be a question first.
    for name in ["one", "two", "three"] {
        setting.drive.state().file(name, name, ROOT, b"more");
    }
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    let plans = setting.folder().join("Plans");
    fs::copy(plans.join("Plan.html"), plans.join("copy.html")).unwrap();
    // The copy is no item of the drive.
    let deadline = Instant::now() + world::WAIT;
    while told(core, &id, IssueGroup::LinkCopy).await.is_empty() {
        assert!(Instant::now() < deadline, "nobody told of the copy");
        core.check_now(id.clone()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    setting.drive.state().trash("DOC");
    until_told(core, &id, IssueGroup::LinkInTrash, "DOC").await;
    assert!(setting.is_trashed("DOC"));

    let trash = core.web_page(id.clone(), None).await.unwrap();
    assert_eq!(trash, "https://drive.google.com/drive/trash");
    let restore = |items: &[&str]| {
        let items = items.iter().map(|&item| item.to_owned()).collect();
        core.restore_documents(id.clone(), items)
    };
    assert_eq!(restore(&["KEEP"]).await, Ok(0));
    assert_eq!(restore(&["KEEP", "DOC"]).await, Ok(1));
    until(core, &id, || !setting.is_trashed("DOC")).await;
    until_told(core, &id, IssueGroup::Documents, "DOC").await;
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_a_folder_cannot_have_is_told_with_its_place_on_the_web() {
    let setting = Setting::new().await;
    {
        let mut state = setting.drive.state();
        state.file("ONE", "same", "PLANS", b"one");
        state.file("TWO", "same", "PLANS", b"two");
        state.folder("THREE", "twice", "PLANS");
        state.folder("FOUR", "twice", "PLANS");
        state.file("SLASH", "a/b", ROOT, b"slash");
        state.file("SHUT", "shut", ROOT, b"shut");
        let shut = state.items.get_mut("SHUT").unwrap();
        shut.says = serde_json::json!({ "capabilities": { "canDownload": false } });
    }
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    for item in ["THREE", "FOUR"] {
        let same = until_told(core, &id, IssueGroup::RenameThere, item).await;
        assert_eq!(same.reason, Some(IssueReason::SameName), "{same:?}");
        assert_eq!((same.same_name, same.folder.as_str()), (Some(2), "Plans"));
    }
    let slash = until_told(core, &id, IssueGroup::RenameThere, "SLASH").await;
    assert_eq!(slash.reason, Some(IssueReason::Slash));
    until_told(core, &id, IssueGroup::NotOffered, "SHUT").await;
    // Each once, though the tree and the engine both know of them.
    assert_eq!(told(core, &id, IssueGroup::RenameThere).await.len(), 3);
    // Files of one name come under names of their own, and keep the drive's there.
    let plans = setting.folder().join("Plans");
    until(core, &id, || {
        let read = |name: &str| fs::read(plans.join(name)).unwrap_or_default();
        // The lower id has the plain name.
        read("same") == b"one" && read("same (2)") == b"two"
    })
    .await;
    assert_eq!(told(core, &id, IssueGroup::NotOffered).await.len(), 1);

    let page = |item: &str| core.web_page(id.clone(), Some(item.to_owned()));
    let at = |id: &str| Ok(format!("https://drive.google.com/open?id={id}"));
    // Where the name is the matter, the folder with all that is beside it.
    assert_eq!(page("THREE").await, at("PLANS"));
    assert_eq!(page("SLASH").await, at(ROOT));
    assert_eq!(page("SHUT").await, at("SHUT"));
    // One that is fine is not told of, and what is no id reaches no address.
    for item in ["KEEP", "ONE", "NOBODY", "../trash", "a&b=c"] {
        let refused = page(item).await;
        assert!(
            matches!(refused, Err(DaemonError::InvalidArgument(_))),
            "{item}: {refused:?}"
        );
    }
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_that_was_overtaken_is_told_until_it_is_read() {
    let setting = Setting::new().await;
    let (daemon, id) = setting.synced().await;
    let core = &daemon.core;
    // Somebody saves it when the request with the new version is on its way.
    setting.drive.before(
        |request| request.writes() && request.path.contains("KEEP"),
        |state| state.write("KEEP", b"theirs"),
    );
    fs::write(setting.folder().join("keep.txt"), b"ours").unwrap();
    let notice = until_told(core, &id, IssueGroup::Overtaken, "KEEP").await;
    until(core, &id, || {
        setting.drive.state().content("KEEP") == b"ours"
    })
    .await;

    let read = |group, until| core.dismiss_notices(id.clone(), group, until);
    let stays = read(IssueGroup::Documents, notice.since).await;
    assert!(matches!(stays, Err(DaemonError::InvalidArgument(_))));
    // One that is older than what was read of, and another group.
    read(IssueGroup::Overtaken, notice.since - 1).await.unwrap();
    read(IssueGroup::TookAlong, notice.since).await.unwrap();
    assert_eq!(told(core, &id, IssueGroup::Overtaken).await.len(), 1);
    read(IssueGroup::Overtaken, notice.since).await.unwrap();
    assert_eq!(
        told(core, &id, IssueGroup::Overtaken).await,
        [] as [asya_drive_ipc::types::IssueItem; 0]
    );
    // The engine has heard it when it did something that was asked of it later.
    fs::write(setting.folder().join("later.txt"), b"later").unwrap();
    until(core, &id, || named(&setting.drive, "later.txt").len() == 1).await;
    daemon.stop().await;
    // And after a restart.
    let daemon = setting.google.core(&setting.world).await;
    until(&daemon.core, &id, || true).await;
    let left = told(&daemon.core, &id, IssueGroup::Overtaken).await;
    assert!(left.is_empty(), "{left:?}");
    daemon.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_account_at_onedrive_beside_it_stays_as_it_is() {
    let setting = Setting::new().await;
    setting.world.microsoft.script(|script| {
        let files = vec![root(), script.put("F1", "ROOT", "a.txt", "alpha")];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let mut daemon = setting.google.core(&setting.world).await;
    let sign_in = daemon
        .core
        .begin_sign_in(caller(WINDOW), "onedrive".to_owned(), None);
    let sign_in = sign_in.await.unwrap();
    let microsoft = daemon.events.sign_in(&sign_in).await.1.unwrap();
    let google = add(&mut daemon).await;
    let core = &daemon.core;
    let folder = setting.world.home().join("OneDrive");
    for (id, path) in [(&microsoft, &folder), (&google, &setting.folder())] {
        listed(core, id).await;
        set_up_at(core, id, path).await;
    }
    until(core, &microsoft, || {
        read(&folder.join("a.txt")).is_some_and(|content| content == b"alpha")
    })
    .await;
    until(core, &google, || setting.has_page("Plan", "DOC")).await;

    fs::write(setting.folder().join("mine.txt"), b"mine").unwrap();
    until(core, &google, || {
        named(&setting.drive, "mine.txt").len() == 1
    })
    .await;
    until(core, &microsoft, || true).await;
    let there = setting
        .world
        .microsoft
        .script(|script| script.changes.clone());
    assert_eq!(there, Vec::<String>::new());
    let here: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !name.starts_with('.'))
        .collect();
    assert_eq!(here, ["a.txt"]);
    // Nothing of Google's is offered for it.
    let page = core.web_page(microsoft.clone(), None).await;
    assert!(matches!(page, Err(DaemonError::InvalidArgument(_))));
    let answer =
        core.answer_deleted_links(microsoft.clone(), vec!["F1".to_owned()], LinkAnswer::Trash);
    assert_eq!(answer.await, Ok(0));
    daemon.stop().await;
}
