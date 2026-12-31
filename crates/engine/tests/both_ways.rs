//! Changes that go both ways, over HTTP: the whole engine on its own thread, the real provider crate
//! and the small OneDrive of `crates/onedrive/tests`, which can lose any answer.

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
#[path = "../../onedrive/tests/common/mod.rs"]
mod common;
#[allow(dead_code, reason = "these tests use part of it")]
#[path = "../../onedrive/tests/fake_drive/mod.rs"]
mod fake_drive;

use std::{collections::BTreeMap, ffi::OsStr, fs, path::PathBuf, sync::Arc, time::Duration};

use asya_drive_engine::{Database, Engine, Limits, OneDrive, Settings, State, View, Writes};
use asya_drive_local::Places;
use asya_drive_onedrive::QuickXorHash;
use asya_drive_state::{
    AccountKey, DeltaItem, DeltaLink, DeltaPage, DriveId, DriveKey, HashKind, ItemId, ItemKind,
    PageLink, RemoteEntry, RootKey, Store,
};
use fake_drive::{DRIVE, Elsewhere, FakeDrive, Fault, ROOT};
use tempfile::TempDir;

struct Machine {
    dir: TempDir,
    folder: PathBuf,
    database: Arc<Database>,
    drive: DriveKey,
    root: RootKey,
    pages: u32,
}

impl Machine {
    fn new() -> Self {
        let dir = TempDir::with_prefix("engine-").unwrap();
        by_system::private_folder(&dir.path().join("home")).unwrap();
        let mut places = Places::new(&dir.path().join("home"), |_| None, OsStr::new(""));
        places.temporary = vec![dir.path().join("temporary")];
        places.refuse_memory = false;
        let path = dir.path().join("home/OneDrive");
        let checked = asya_drive_local::check(&path, &places, &[]).unwrap();
        let bound = asya_drive_local::bind(&checked.token, &checked.found, &places, &[]).unwrap();
        let account = AccountKey::new("0123456789abcdef0123456789abcdef").unwrap();
        let mut store = Store::open(&dir.path().join("state"), &account, None)
            .unwrap()
            .store;
        let drive = store
            .add_drive(&DriveId::new(DRIVE).unwrap(), HashKind::QuickXor)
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
            pages: 0,
        }
    }

    /// Applies a page of the change feed that has everything there is.
    fn feed(&mut self, fake: &FakeDrive) {
        let items = {
            let state = fake.state();
            let ids = state.items.keys();
            ids.map(|id| DeltaItem::Present(entry(&state, id)))
                .collect()
        };
        self.pages += 1;
        let link = DeltaLink::new(&format!("https://drive.example/{}", self.pages)).unwrap();
        let mut store = self.database.store();
        let cursor = store.cursor(self.drive).unwrap();
        let link = PageLink::Final(link);
        let page = DeltaPage { items, link };
        store.apply_delta_page(self.drive, &cursor, &page).unwrap();
    }

    fn start(&self, fake: &FakeDrive) -> Engine {
        self.start_as(fake, None)
    }

    /// With `library`, the drive is a site's, of which that is known.
    fn start_as(&self, fake: &FakeDrive, library: Option<Writes>) -> Engine {
        let mut settings = Settings::new(
            self.dir.path().join("journal.db"),
            by_system::trash(&self.dir.path().join("home")),
            "laptop".to_owned(),
        );
        settings.open_quiet = Duration::ZERO;
        settings.two_way = true;
        // One of two files may go.
        settings.limits = Limits::new(90, 10_000).unwrap();
        let drive = asya_drive_onedrive::DriveId::new(DRIVE).unwrap();
        let mut drive = OneDrive::new(fake.graph.clone(), drive);
        if let Some(writes) = library {
            drive = drive.of_a_site();
            settings.writes = writes;
        }
        Engine::start(
            Arc::clone(&self.database),
            drive,
            (self.drive, self.root),
            settings,
            tokio::runtime::Handle::current(),
        )
        .unwrap()
    }
}

fn entry(state: &fake_drive::State, id: &str) -> RemoteEntry {
    let item = &state.items[id];
    let is_root = id == ROOT;
    RemoteEntry {
        id: ItemId::new(id).unwrap(),
        parent: (!is_root).then(|| ItemId::new(&item.parent).unwrap()),
        also_in: Vec::new(),
        name: item.name.clone(),
        kind: match &item.content {
            _ if is_root => ItemKind::Root,
            Some(_) => ItemKind::File,
            None => ItemKind::Folder,
        },
        size: item.content.as_ref().map(|content| content.len() as u64),
        hash: item
            .content
            .as_ref()
            .map(|content| QuickXorHash::of(content).to_string()),
        etag: Some(state.etag(id)),
        ctag: Some(state.ctag(id)),
        modified_ms: None,
    }
}

async fn until(engine: &Engine, right: impl Fn(&View) -> bool) {
    let mut view = engine.view();
    let shown = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let now = view.borrow_and_update().clone();
            if right(&now) {
                return;
            }
            view.changed().await.unwrap();
        }
    });
    assert!(
        shown.await.is_ok(),
        "not shown: {:#?}",
        engine.view().borrow()
    );
}

/// Waits until the engine rests and the drive has `files` by name, and nothing else.
async fn until_there(engine: &Engine, fake: &FakeDrive, files: &[(&str, &[u8])]) {
    let wanted: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(name, content)| ((*name).to_owned(), content.to_vec()))
        .collect();
    let there = || -> Vec<(String, Vec<u8>)> {
        let state = fake.state();
        let items = state.items.values();
        items
            .filter_map(|item| Some((item.name.clone(), item.content.clone()?)))
            .collect()
    };
    for _ in 0..600 {
        let files = there();
        let is_rested = engine.view().borrow().state == State::UpToDate;
        let are_right = files.len() == wanted.len()
            && files
                .iter()
                .all(|(name, content)| wanted.get(name) == Some(content));
        if is_rested && are_right {
            return;
        }
        // It waits after an answer that was lost, or a refusal.
        engine.retry();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let names: Vec<String> = there().into_iter().map(|(name, _)| name).collect();
    panic!("the drive has {names:?}: {:#?}", engine.view().borrow());
}

async fn stop(engine: Engine) {
    tokio::task::spawn_blocking(move || engine.stop())
        .await
        .unwrap();
}

fn bytes(length: usize) -> Vec<u8> {
    (0..length).map(|n| (n * 7 + n / 251) as u8).collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn changes_here_reach_the_drive_once_whatever_answer_is_lost() {
    // At which request, counted from the change, and what happens to it.
    let faults = [
        None,
        Some((0, Fault::LostBefore)),
        Some((0, Fault::LostAfter)),
        Some((1, Fault::LostAfter)),
        Some((0, Fault::FailedAfter(504))),
        Some((1, Fault::Refuse(503))),
    ];
    for fault in faults {
        let fake = FakeDrive::start().await;
        fake.state().add("A!1", ROOT, "keep", Some(b"keep"));
        let mut machine = Machine::new();
        machine.feed(&fake);
        let engine = machine.start(&fake);
        until(&engine, |view| view.state == State::UpToDate).await;
        let lose = || {
            let mut state = fake.state();
            state.faults.clear();
            if let Some((at, fault)) = fault {
                let fine = std::iter::repeat_n(Fault::Fine, at);
                state.faults.extend(fine.chain([fault]));
            }
        };
        let first = bytes(700_000);
        let second = bytes(400_000);
        let keep: (&str, &[u8]) = ("keep", b"keep");

        lose();
        fs::write(machine.folder.join("a"), &first).unwrap();
        until_there(&engine, &fake, &[keep, ("a", &first)]).await;
        let id = fake.state().find(ROOT, "a").unwrap();

        lose();
        fs::write(machine.folder.join("a"), &second).unwrap();
        until_there(&engine, &fake, &[keep, ("a", &second)]).await;

        lose();
        fs::rename(machine.folder.join("a"), machine.folder.join("b")).unwrap();
        until_there(&engine, &fake, &[keep, ("b", &second)]).await;
        assert_eq!(fake.state().find(ROOT, "b"), Some(id), "the same item");

        lose();
        fs::remove_file(machine.folder.join("b")).unwrap();
        until_there(&engine, &fake, &[keep]).await;
        assert_eq!(fake.state().recycled.len(), 1, "{fault:?}");
        assert!(engine.view().borrow().issues.is_empty(), "{fault:?}");
        stop(engine).await;
    }
}

/// Whether the answer to the upload says so or only a question does, and whatever was known of the library before.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_file_that_a_library_checks_out_is_checked_in_and_nothing_follows_it() {
    for (tells, before) in [
        (true, Writes::Allowed),
        (true, Writes::Untried),
        (false, Writes::Allowed),
        (false, Writes::Untried),
    ] {
        let fake = FakeDrive::start().await;
        {
            let mut state = fake.state();
            state.checks_out_new = true;
            state.tells_publication = tells;
        }
        let mut machine = Machine::new();
        machine.feed(&fake);
        fs::write(machine.folder.join("new"), b"new").unwrap();
        let engine = machine.start_as(&fake, Some(before));
        until(&engine, |view| view.writes == Writes::Never).await;
        fs::write(machine.folder.join("later"), b"later").unwrap();
        engine.look();
        until(&engine, |view| {
            let mut issues = view.issues.iter();
            issues.any(|issue| issue.path == std::path::Path::new("later"))
        })
        .await;
        stop(engine).await;
        let state = fake.state();
        let id = state.find(ROOT, "new").unwrap();
        assert_eq!(state.publications[&id]["level"], "published");
        assert!(state.find(ROOT, "later").is_none(), "{tells} {before:?}");
    }
}

/// The user's own drive is never asked who sees a file, nor is anything checked in there, even where its answers
/// say that a file is checked out: whoever keeps one so in their OneDrive means it.
#[tokio::test(flavor = "multi_thread")]
async fn only_a_sites_library_is_asked_who_sees_its_files() {
    for library in [None, Some(Writes::Allowed)] {
        let fake = FakeDrive::start().await;
        {
            let mut state = fake.state();
            state.add("A!1", ROOT, "keep", Some(b"keep"));
            state.checks_out_new = true;
            state.tells_publication = true;
        }
        let mut machine = Machine::new();
        machine.feed(&fake);
        let engine = machine.start_as(&fake, library);
        until(&engine, |view| view.state == State::UpToDate).await;
        fs::write(machine.folder.join("a"), b"first").unwrap();
        let keep: (&str, &[u8]) = ("keep", b"keep");
        if library.is_some() {
            until(&engine, |view| view.writes == Writes::Never).await;
        } else {
            until_there(&engine, &fake, &[keep, ("a", b"first")]).await;
            fs::write(machine.folder.join("a"), b"the second").unwrap();
            until_there(&engine, &fake, &[keep, ("a", b"the second")]).await;
            fs::rename(machine.folder.join("a"), machine.folder.join("b")).unwrap();
            until_there(&engine, &fake, &[keep, ("b", b"the second")]).await;
            fs::remove_file(machine.folder.join("b")).unwrap();
            until_there(&engine, &fake, &[keep]).await;
            assert_eq!(engine.view().borrow().writes, Writes::Allowed);
        }
        let is_checked_in = || {
            let state = fake.state();
            let mut said = state.publications.values();
            said.any(|said| said["level"] == "published")
        };
        for _ in 0..600 {
            if library.is_none() || is_checked_in() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        stop(engine).await;
        assert_eq!(is_checked_in(), library.is_some());
        let state = fake.state();
        assert_eq!(state.publications.len(), 1);
        let asks = state
            .seen
            .iter()
            .filter(|seen| seen.query.contains("publication") || seen.path.ends_with("/checkin"));
        assert_eq!(asks.count() > 0, library.is_some(), "{library:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upload_goes_on_in_its_session_after_a_restart() {
    let fake = FakeDrive::start().await;
    fake.state().add("A!1", ROOT, "keep", Some(b"keep"));
    let mut machine = Machine::new();
    machine.feed(&fake);
    let engine = machine.start(&fake);
    until(&engine, |view| view.state == State::UpToDate).await;
    fake.state().holds_parts = true;
    let content = bytes(3_000_000);
    fs::write(machine.folder.join("large"), &content).unwrap();
    engine.look();
    let sessions = || {
        let state = fake.state();
        let seen = state.seen.iter();
        seen.filter(|seen| seen.path.contains("createUploadSession"))
            .count()
    };
    until(&engine, |view| {
        let mut transfers = view.transfers.iter();
        transfers.any(|transfer| transfer.is_upload)
    })
    .await;
    let kept = || {
        let store = machine.database.store();
        let names = store.uploads(machine.root).unwrap();
        let texts = names.iter().map(|name| store.upload(machine.root, name));
        texts.map(|text| text.unwrap().unwrap()).collect::<Vec<_>>()
    };
    // Stopped before the session is written down, the engine would begin another.
    let has_session = || {
        let kept = kept();
        kept.len() == 1 && !kept[0].contains("\"session\":null")
    };
    for _ in 0..600 {
        if has_session() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!((has_session(), sessions()), (true, 1));
    stop(engine).await;
    fake.state().holds_parts = false;

    let engine = machine.start(&fake);
    until_there(&engine, &fake, &[("keep", b"keep"), ("large", &content)]).await;
    assert_eq!(sessions(), 1, "the session was gone on with");
    assert_eq!(kept(), [] as [String; 0]);
    stop(engine).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_with_something_nobody_heard_of_is_not_deleted() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.add("D!1", ROOT, "folder", None);
        state.add("A!1", "D!1", "known", Some(b"known"));
        state.add("A!2", ROOT, "keep", Some(b"keep"));
    }
    let mut machine = Machine::new();
    machine.feed(&fake);
    let engine = machine.start(&fake);
    until(&engine, |view| view.state == State::UpToDate).await;
    fake.state().add("A!3", "D!1", "new", Some(b"new"));
    fs::remove_dir_all(machine.folder.join("folder")).unwrap();
    engine.look();
    until(&engine, |view| view.feed_wanted > 0).await;
    assert!(fake.state().recycled.is_empty());
    machine.feed(&fake);
    engine.tree_changed();
    let new = machine.folder.join("folder/new");
    until(&engine, |view| {
        view.state == State::UpToDate && new.exists()
    })
    .await;
    assert_eq!(fs::read(new).unwrap(), b"new");
    assert!(fake.state().items.contains_key("A!3"));
    stop(engine).await;
}

/// The first look was before anything was written down; something comes before the second one, which is
/// directly before the request.
#[tokio::test(flavor = "multi_thread")]
async fn what_comes_into_a_folder_directly_before_it_goes_stays() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.add("D!1", ROOT, "folder", None);
        state.add("A!1", "D!1", "known", Some(b"known"));
        state.add("A!2", ROOT, "keep", Some(b"keep"));
    }
    let mut machine = Machine::new();
    machine.feed(&fake);
    let engine = machine.start(&fake);
    until(&engine, |view| view.state == State::UpToDate).await;
    let at = {
        let mut state = fake.state();
        let at = state.seen.len() + 1;
        let new = Elsewhere::Create("D!1".to_owned(), "new".to_owned(), b"new".to_vec());
        state.elsewhere.insert(at, new);
        at
    };
    fs::remove_dir_all(machine.folder.join("folder")).unwrap();
    engine.look();
    until(&engine, |view| view.feed_wanted > 0).await;
    {
        let state = fake.state();
        assert_eq!(state.changed_at, Some(at));
        assert!(state.recycled.is_empty());
        let seen = &state.seen;
        assert!(seen.iter().all(|seen| seen.method != "DELETE"));
    }
    machine.feed(&fake);
    engine.tree_changed();
    let new = machine.folder.join("folder/new");
    until(&engine, |view| {
        view.state == State::UpToDate && new.exists()
    })
    .await;
    assert_eq!(fs::read(new).unwrap(), b"new");
    assert!(fake.state().find("D!1", "new").is_some());
    stop(engine).await;
}

/// Folders that are not to be synced never go from the drive: not when their copy here went before the
/// engine heard of the choice, not when they come later, and not when nobody could store the choice.
/// The live tests (`live/guard.rs`) leave the rest of a real drive alone by this.
#[tokio::test(flavor = "multi_thread")]
async fn an_excluded_folder_is_never_deleted_on_the_drive() {
    let fake = FakeDrive::start().await;
    {
        let mut state = fake.state();
        state.add("A!1", ROOT, "keep", Some(b"keep"));
        state.add("A!2", ROOT, "keep too", Some(b"keep too"));
        state.add("D!1", ROOT, "synced", None);
        state.add("A!3", "D!1", "a", Some(b"a"));
        state.add("D!2", ROOT, "never synced", None);
        state.add("A!4", "D!2", "b", Some(b"b"));
    }
    let id = |id: &str| ItemId::new(id).unwrap();
    let mut machine = Machine::new();
    machine.feed(&fake);
    let exclude = |machine: &Machine, folders: &[ItemId]| {
        let mut store = machine.database.store();
        store.set_exclusions(machine.drive, folders)
    };
    exclude(&machine, &[id("D!2")]).unwrap();
    let engine = machine.start(&fake);
    let synced = machine.folder.join("synced");
    until(&engine, |view| {
        view.state == State::UpToDate && synced.join("a").exists()
    })
    .await;
    assert!(!machine.folder.join("never synced").exists());
    stop(engine).await;

    // Its copy here is gone already when it is excluded: that looks like a deletion.
    fs::remove_dir_all(&synced).unwrap();
    exclude(&machine, &[id("D!1"), id("D!2")]).unwrap();
    // One that comes later, and a choice that is refused whole.
    fake.state().add("D!3", ROOT, "later", None);
    fake.state().add("A!5", "D!3", "c", Some(b"c"));
    assert!(exclude(&machine, &[id("D!1"), id("D!2"), id("D!3")]).is_err());
    machine.feed(&fake);
    let engine = machine.start(&fake);
    let later = machine.folder.join("later/c");
    until(&engine, |view| {
        view.state == State::UpToDate && later.exists()
    })
    .await;
    stop(engine).await;

    // Without any exclusion the folders come again.
    exclude(&machine, &[]).unwrap();
    let engine = machine.start(&fake);
    let back = [synced.join("a"), machine.folder.join("never synced/b")];
    until(&engine, |view| {
        view.state == State::UpToDate && back.iter().all(|file| file.exists())
    })
    .await;
    stop(engine).await;
    let state = fake.state();
    assert!(state.recycled.is_empty());
    assert!(state.seen.iter().all(|seen| seen.method != "DELETE"));
    let there = state.items.keys().map(String::as_str);
    let mut all = ["A!1", "A!2", "A!3", "A!4", "A!5", "D!1", "D!2", "D!3", ROOT];
    all.sort_unstable();
    assert_eq!(there.collect::<Vec<_>>(), all);
}
