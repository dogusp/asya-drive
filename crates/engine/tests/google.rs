//! A Google drive over HTTP: the whole engine on its own thread, the real provider crate with its change
//! feed, and the small Google Drive of `crates/gdrive/tests`, which can lose any answer.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::cast_possible_truncation,
    unreachable_pub,
    missing_docs,
    reason = "test helpers: a panic is how a test fails, and test files are small"
)]

mod by_system;
#[path = "../../gdrive/tests/common/mod.rs"]
mod common;
#[path = "../../gdrive/tests/fake_drive/mod.rs"]
mod fake_drive;

use std::{ffi::OsStr, fs, path::PathBuf, sync::Arc, time::Duration};

use asya_drive_engine::{
    Database, Engine, GoogleDrive, Group, Limits, LinkAnswer, Settings, State, View,
};
use asya_drive_gdrive::{Cursor, FeedAnswer, MyDrive, NativeKind, ReadFrom, link_file_content};
use asya_drive_local::Places;
use asya_drive_state::{
    AccountKey, DeltaItem, DriveId, DriveKey, HashKind, ItemId, ItemKind, PageLink, RootKey, Store,
};
use common::ROOT;
use fake_drive::{Break, FakeDrive, Request};
use tempfile::TempDir;

struct Machine {
    dir: TempDir,
    folder: PathBuf,
    database: Arc<Database>,
    drive: DriveKey,
    root: RootKey,
}

impl Machine {
    fn new() -> Self {
        let dir = TempDir::with_prefix("engine-").unwrap();
        by_system::private_folder(&dir.path().join("home")).unwrap();
        let mut places = Places::new(&dir.path().join("home"), |_| None, OsStr::new(""));
        places.temporary = vec![dir.path().join("temporary")];
        places.refuse_memory = false;
        let path = dir.path().join("home/Google Drive");
        let checked = asya_drive_local::check(&path, &places, &[]).unwrap();
        let bound = asya_drive_local::bind(&checked.token, &checked.found, &places, &[]).unwrap();
        let account = AccountKey::new("0123456789abcdef0123456789abcdef").unwrap();
        let mut store = Store::open(&dir.path().join("state"), &account, None)
            .unwrap()
            .store;
        let drive = store
            .add_drive(&DriveId::new(ROOT).unwrap(), HashKind::Md5)
            .unwrap();
        let record = bound.record();
        let root = store
            .add_sync_root(
                drive,
                &ItemId::new(ROOT).unwrap(),
                bound.path(),
                asya_drive_engine::kept_identity(record.identity),
                &asya_drive_engine::kept_mark(&record),
            )
            .unwrap();
        Self {
            folder: bound.path().to_owned(),
            dir,
            database: Arc::new(Database::new(store)),
            drive,
            root,
        }
    }

    /// Takes in what the change feed has; whether that was anything.
    async fn feed(&self, drive: &MyDrive) -> bool {
        let mut is_new = false;
        loop {
            let _turn = self.database.feed_turn().await;
            let cursor = self.database.store().cursor(self.drive).unwrap();
            let from = cursor
                .link()
                .map(|link| Cursor::new(link.as_str()).unwrap());
            let asked = drive
                .feed_page(from.as_ref().map_or(ReadFrom::Start, ReadFrom::Cursor))
                .await;
            let Ok(FeedAnswer::Page(page)) = asked else {
                // An answer that was lost: the next look brings it.
                return is_new;
            };
            let page = GoogleDrive::delta_page(page).unwrap();
            let is_last = matches!(page.link, PageLink::Final(_));
            // The first listing ends with such a page too, and is complete with it.
            let is_listed = self
                .database
                .store()
                .tree(self.drive)
                .status()
                .unwrap()
                .settled();
            if is_last && page.items.is_empty() && is_listed {
                return is_new;
            }
            is_new = true;
            let mut store = self.database.store();
            store.apply_delta_page(self.drive, &cursor, &page).unwrap();
            if is_last {
                return is_new;
            }
        }
    }

    fn start(&self, fake: &FakeDrive) -> Engine {
        let mut settings = Settings::new(
            self.dir.path().join("journal.db"),
            by_system::trash(&self.dir.path().join("home")),
            "laptop".to_owned(),
        );
        settings.open_quiet = Duration::ZERO;
        settings.two_way = true;
        settings.limits = Limits::new(90, 10_000).unwrap();
        Engine::start(
            Arc::clone(&self.database),
            GoogleDrive::new(fake.drive()),
            (self.drive, self.root),
            settings,
            tokio::runtime::Handle::current(),
        )
        .unwrap()
    }

    /// Feeds the engine until it rests and `right` is true.
    async fn until(&self, engine: &Engine, fake: &FakeDrive, right: impl Fn(&View) -> bool) {
        let drive = fake.drive();
        for _ in 0..600 {
            if self.feed(&drive).await {
                engine.tree_changed();
            }
            let view = engine.view().borrow().clone();
            if view.state == State::UpToDate && right(&view) {
                return;
            }
            // It waits after an answer that was lost.
            engine.retry();
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("not shown: {:#?}", engine.view().borrow());
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.folder.join(name)).ok()
    }
}

async fn stop(engine: Engine) {
    tokio::task::spawn_blocking(move || engine.stop())
        .await
        .unwrap();
}

fn bytes(length: usize) -> Vec<u8> {
    (0..length).map(|n| (n * 7 + n / 251) as u8).collect()
}

/// The page of the document `id`, called `name`.
fn page(id: &str, name: &str) -> Vec<u8> {
    link_file_content(NativeKind::Document, &common::id(id), name).into_bytes()
}

/// The ids of what is called `name` and is not in the trash.
fn named(fake: &FakeDrive, name: &str) -> Vec<String> {
    let state = fake.state();
    let items = state.items.iter();
    items
        .filter(|(_, item)| item.name == name && !item.trashed)
        .map(|(id, _)| id.clone())
        .collect()
}

fn has(view: &View, group: Group, id: &str) -> bool {
    let mut issues = view.issues.iter();
    issues.any(|issue| issue.group == group && issue.id.as_deref() == Some(id))
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_here_reach_the_drive_once_whatever_answer_is_lost() {
    for lost in [None, Some(false), Some(true)] {
        let fake = FakeDrive::start().await;
        fake.state().file("KEEP", "keep", ROOT, b"keep");
        let machine = Machine::new();
        let engine = machine.start(&fake);
        machine
            .until(&engine, &fake, |_| machine.read("keep").is_some())
            .await;
        let lose = || {
            fake.state().forget_breaks();
            if let Some(is_done) = lost {
                let how = if is_done {
                    Break::LostAfter
                } else {
                    Break::LostBefore
                };
                fake.next(Request::writes, how);
            }
        };
        // One goes in a session, one in a single request.
        let (first, second) = (bytes(1_500_000), bytes(40_000));

        lose();
        fs::write(machine.folder.join("a"), &first).unwrap();
        machine
            .until(&engine, &fake, |_| named(&fake, "a").len() == 1)
            .await;
        let ids = named(&fake, "a");
        assert_eq!(fake.state().content(&ids[0]), first);

        lose();
        fs::write(machine.folder.join("a"), &second).unwrap();
        machine
            .until(&engine, &fake, |_| fake.state().content(&ids[0]) == second)
            .await;

        lose();
        fs::create_dir(machine.folder.join("d")).unwrap();
        fs::rename(machine.folder.join("a"), machine.folder.join("d/b")).unwrap();
        machine
            .until(&engine, &fake, |_| named(&fake, "b") == ids)
            .await;
        let folder = named(&fake, "d");
        assert_eq!(folder.len(), 1, "{lost:?}");
        assert_eq!(fake.state().items[&ids[0]].parents, folder);

        lose();
        fs::remove_dir_all(machine.folder.join("d")).unwrap();
        machine
            .until(&engine, &fake, |_| named(&fake, "d").is_empty())
            .await;
        {
            let state = fake.state();
            // The file went by itself, and not with its folder.
            assert!(state.items[&ids[0]].trashed && state.items[&folder[0]].trashed);
            assert!(!state.items["KEEP"].trashed);
        }
        assert!(engine.view().borrow().issues.is_empty(), "{lost:?}");
        stop(engine).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_document_is_a_page_and_goes_to_the_trash_only_with_an_answer() {
    let fake = FakeDrive::start().await;
    fake.state().file("KEEP", "keep", ROOT, b"keep");
    fake.state().native("DOC", "Plan", "document", ROOT);
    let machine = Machine::new();
    let engine = machine.start(&fake);
    machine
        .until(&engine, &fake, |view| has(view, Group::Documents, "DOC"))
        .await;
    assert_eq!(machine.read("Plan.html"), Some(page("DOC", "Plan")));

    fs::rename(
        machine.folder.join("Plan.html"),
        machine.folder.join("New.html"),
    )
    .unwrap();
    machine
        .until(&engine, &fake, |_| {
            machine.read("New.html") == Some(page("DOC", "New"))
        })
        .await;
    assert_eq!(named(&fake, "New"), ["DOC"]);

    fs::remove_file(machine.folder.join("New.html")).unwrap();
    machine
        .until(&engine, &fake, |view| has(view, Group::LinkDeleted, "DOC"))
        .await;
    assert!(!fake.state().items["DOC"].trashed);
    // What is not shown cannot be answered for.
    let ids = [ItemId::new("DOC").unwrap(), ItemId::new("KEEP").unwrap()];
    assert_eq!(engine.answer_links(&ids[1..], LinkAnswer::Trash), 0);
    assert_eq!(engine.answer_links(&ids, LinkAnswer::Trash), 1);
    machine
        .until(&engine, &fake, |_| fake.state().items["DOC"].trashed)
        .await;
    assert!(!fake.state().items["KEEP"].trashed);
    stop(engine).await;
}

/// Google does not list its top folder; the first page has it all the same, and once.
#[tokio::test]
async fn only_the_first_page_has_the_top_folder() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.page_size = 2;
        for number in 0..5 {
            state.file(&format!("F{number}"), "a", ROOT, b"a");
        }
    }
    let drive = fake.drive();
    let mut cursor: Option<Cursor> = None;
    let mut tops = Vec::new();
    loop {
        let from = cursor.as_ref().map_or(ReadFrom::Start, ReadFrom::Cursor);
        let FeedAnswer::Page(page) = drive.feed_page(from).await.unwrap() else {
            panic!("no page");
        };
        let page = GoogleDrive::delta_page(page).unwrap();
        let is_top = |item: &&DeltaItem| matches!(item, DeltaItem::Present(entry) if entry.kind == ItemKind::Root);
        let found: Vec<&str> = page
            .items
            .iter()
            .filter(is_top)
            .map(|item| item.id().as_str())
            .collect();
        assert!(found.iter().all(|id| *id == ROOT));
        tops.push(found.len());
        match page.link {
            PageLink::Next(link) => cursor = Some(Cursor::new(link.as_str()).unwrap()),
            PageLink::Final(_) => break,
        }
    }
    assert!(tops.len() > 1);
    assert_eq!(tops[0], 1);
    assert!(tops[1..].iter().all(|count| *count == 0), "{tops:?}");
}

/// Google takes nothing out of a folder that is in the trash: the folder has to come out first.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_comes_back_brings_its_document_back() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.file("KEEP", "keep", ROOT, b"keep");
        state.folder("D", "d", ROOT);
        state.native("DOC", "Plan", "document", "D");
    }
    let machine = Machine::new();
    let engine = machine.start(&fake);
    machine
        .until(&engine, &fake, |view| has(view, Group::Documents, "DOC"))
        .await;
    let away = machine.dir.path().join("home/away");
    fs::rename(machine.folder.join("d"), &away).unwrap();
    machine
        .until(&engine, &fake, |view| has(view, Group::LinkDeleted, "DOC"))
        .await;
    let ids = [ItemId::new("DOC").unwrap()];
    // It is not in the trash.
    assert_eq!(engine.restore_documents(&ids), 0);
    assert_eq!(engine.answer_links(&ids, LinkAnswer::Trash), 1);
    machine
        .until(&engine, &fake, |_| {
            let state = fake.state();
            state.items["DOC"].trashed && state.items["D"].trashed
        })
        .await;

    fs::rename(&away, machine.folder.join("d")).unwrap();
    machine
        .until(&engine, &fake, |view| {
            let state = fake.state();
            let is_out = !state.items["DOC"].trashed && !state.items["D"].trashed;
            is_out && has(view, Group::Documents, "DOC")
        })
        .await;
    assert_eq!(machine.read("d/Plan.html"), Some(page("DOC", "Plan")));
    assert_eq!(named(&fake, "d"), ["D"]);
    stop(engine).await;
}

/// The document of a copy that somebody else put into the trash comes back when the user asks for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_document_in_the_trash_is_told_and_restored_on_demand() {
    let fake = FakeDrive::start().await;
    fake.state().file("KEEP", "keep", ROOT, b"keep");
    fake.state().native("DOC", "Plan", "document", ROOT);
    let machine = Machine::new();
    let engine = machine.start(&fake);
    machine
        .until(&engine, &fake, |view| has(view, Group::Documents, "DOC"))
        .await;
    fs::copy(
        machine.folder.join("Plan.html"),
        machine.folder.join("copy.html"),
    )
    .unwrap();
    machine
        .until(&engine, &fake, |view| {
            view.issues.iter().any(|one| one.group == Group::LinkCopy)
        })
        .await;
    fake.state().trash("DOC");
    machine
        .until(&engine, &fake, |view| has(view, Group::LinkInTrash, "DOC"))
        .await;
    assert!(fake.state().items["DOC"].trashed);
    let ids = [ItemId::new("KEEP").unwrap(), ItemId::new("DOC").unwrap()];
    assert_eq!(engine.restore_documents(&ids), 1);
    machine
        .until(&engine, &fake, |view| {
            !fake.state().items["DOC"].trashed && has(view, Group::Documents, "DOC")
        })
        .await;
    stop(engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn who_is_overtaken_by_an_upload_is_told_of() {
    let fake = FakeDrive::start().await;
    fake.state().file("FILE", "file", ROOT, b"first");
    let machine = Machine::new();
    let engine = machine.start(&fake);
    machine
        .until(&engine, &fake, |_| machine.read("file").is_some())
        .await;
    // Somebody saves it when the request with the new version is on its way.
    fake.before(
        |request| request.writes() && request.path.contains("FILE"),
        |state| state.write("FILE", b"theirs"),
    );
    fs::write(machine.folder.join("file"), b"ours").unwrap();
    machine
        .until(&engine, &fake, |view| has(view, Group::Overtaken, "FILE"))
        .await;
    {
        let state = fake.state();
        let revisions = state.items["FILE"].revisions.iter();
        let contents: Vec<&[u8]> = revisions.map(|(_, content)| content.as_slice()).collect();
        assert_eq!(contents, [&b"first"[..], b"theirs", b"ours"]);
    }
    let since = engine.view().borrow().issues[0].since;
    engine.dismiss_group(Group::Overtaken, since);
    machine
        .until(&engine, &fake, |view| view.issues.is_empty())
        .await;
    stop(engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn what_google_has_and_a_folder_cannot_have_is_told_and_left_alone() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.file("KEEP", "keep", ROOT, b"keep");
        state.folder("D", "d", ROOT);
        state.file("BOTH", "both", ROOT, b"both");
        state
            .items
            .get_mut("BOTH")
            .unwrap()
            .parents
            .push("D".to_owned());
        state.file("ONE", "same", "D", b"one");
        state.file("TWO", "same", "D", b"two");
        state.file("SLASH", "a/b", ROOT, b"slash");
        state.file("SHUT", "shut", ROOT, b"shut");
        state.items.get_mut("SHUT").unwrap().says =
            serde_json::json!({ "capabilities": { "canDownload": false } });
        state.native("CUT", "cut", "shortcut", ROOT);
        state.file("LEAVES", "leaves", ROOT, b"leaves");
    }
    let machine = Machine::new();
    let engine = machine.start(&fake);
    machine
        .until(&engine, &fake, |view| {
            has(view, Group::SeveralFolders, "BOTH")
                && has(view, Group::RenameThere, "SLASH")
                && has(view, Group::NotOffered, "SHUT")
                && has(view, Group::NotSupported, "CUT")
        })
        .await;
    assert_eq!(machine.read("leaves").as_deref(), Some(&b"leaves"[..]));
    assert!(machine.read("shut").is_none());
    // Two files of one name are no problem: one of them has a number here.
    assert_eq!(machine.read("d/same").as_deref(), Some(&b"one"[..]));
    assert_eq!(machine.read("d/same (2)").as_deref(), Some(&b"two"[..]));
    {
        // Its owner takes the folder away it was in: it still exists.
        let mut state = fake.state();
        state.items.get_mut("LEAVES").unwrap().parents.clear();
        state.changed("LEAVES");
    }
    machine
        .until(&engine, &fake, |view| has(view, Group::LeftDrive, "LEAVES"))
        .await;
    assert_eq!(machine.read("leaves").as_deref(), Some(&b"leaves"[..]));
    engine.dismiss_group(Group::LeftDrive, i64::MAX);
    machine
        .until(&engine, &fake, |view| {
            !has(view, Group::LeftDrive, "LEAVES")
        })
        .await;
    assert_eq!(machine.read("leaves").as_deref(), Some(&b"leaves"[..]));
    assert!(fake.state().items.values().all(|item| !item.trashed));
    stop(engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_goes_on_in_its_session_after_a_restart() {
    let fake = FakeDrive::start().await;
    fake.state().file("KEEP", "keep", ROOT, b"keep");
    let machine = Machine::new();
    let engine = machine.start(&fake);
    machine
        .until(&engine, &fake, |_| machine.read("keep").is_some())
        .await;
    // Larger than one part, of which the second gets no answer.
    let content = bytes(10_000_000);
    let is_second = |request: &Request| {
        let range = request.headers.get("content-range");
        request.is_part() && range.is_some_and(|range| !range.starts_with("bytes 0-"))
    };
    fake.next(is_second, Break::Hang);
    fs::write(machine.folder.join("large"), &content).unwrap();
    engine.look();
    for _ in 0..300 {
        if fake.count(is_second) > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    stop(engine).await;

    let is_first = |request: &Request| {
        let range = request.headers.get("content-range");
        range.is_some_and(|range| range.starts_with("bytes 0-"))
    };
    let begun = fake.count(is_first);
    let engine = machine.start(&fake);
    machine
        .until(&engine, &fake, |_| named(&fake, "large").len() == 1)
        .await;
    assert_eq!(fake.count(is_first), begun, "nothing is sent twice");
    let id = named(&fake, "large").remove(0);
    assert_eq!(fake.state().content(&id), content);
    stop(engine).await;
}
