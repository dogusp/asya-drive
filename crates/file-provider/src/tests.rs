//! The view on a real folder, with a drive and a system that do what a test says.

use std::{
    collections::HashMap,
    fs,
    io::{Seek as _, Write as _},
    os::unix::fs::{FileExt as _, PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use asya_drive_engine::{
    FileKey, HeldFile as _, HeldFor, IsWanted, Needed, NoContent, NotDone, NotHeld, OnlineMark,
    RemoteId, Shows, Sink, Standing, Version, WhenKnown,
};
use asya_drive_local::{FileState, Name, RelPath, Timestamp};
use proptest::prelude::*;

use crate::{
    Contents, NotEvicted, Outside, Resolved, Storage, View,
    files::Seen,
    mark,
    message::{Ask, Asked, Item, Kind, New, ROOT, Refusal, Tell},
};

const LONG: Duration = Duration::from_secs(20);

/// What is done when the file with this name is looked at.
type Meanwhile = (String, Box<dyn FnOnce() + Send>);

/// The drive and the database.
#[derive(Default)]
struct Drive {
    contents: Mutex<HashMap<String, Vec<u8>>>,
    refuses_cuts: AtomicBool,
    cuts: Mutex<Vec<Option<bool>>>,
    /// Fetches are answered by the test.
    by_hand: AtomicBool,
    sinks: Mutex<Vec<Box<dyn Sink>>>,
    /// Whether a file is known is answered by the test too.
    is_told_later: AtomicBool,
    later: Mutex<Vec<(IsWanted, WhenKnown)>>,
    /// Done once, when the file with this name is looked at.
    meanwhile: Mutex<Option<Meanwhile>>,
}

struct Shared(Arc<Drive>);

impl Contents for Shared {
    fn knows(&self, _: FileKey, mark: &OnlineMark) -> bool {
        self.0
            .contents
            .lock()
            .unwrap()
            .contains_key(mark.id.as_str())
    }

    fn when_known(&self, file: FileKey, mark: &OnlineMark, is_wanted: IsWanted, then: WhenKnown) {
        if self.0.is_told_later.load(Ordering::SeqCst) {
            self.0.later.lock().unwrap().push((is_wanted, then));
        } else {
            then(self.knows(file, mark));
        }
    }

    fn cutting(&self, _: FileKey, _: &OnlineMark) -> Result<(), NoContent> {
        if self.0.refuses_cuts.load(Ordering::SeqCst) {
            return Err(NoContent::Failed);
        }
        self.0.cuts.lock().unwrap().push(None);
        Ok(())
    }

    fn was_cut(&self, _: FileKey, is_done: bool) {
        self.0.cuts.lock().unwrap().push(Some(is_done));
    }

    fn fetch(&self, needed: Needed, mut sink: Box<dyn Sink>) {
        if self.0.by_hand.load(Ordering::SeqCst) {
            self.0.sinks.lock().unwrap().push(sink);
            return;
        }
        let content = self.0.contents.lock().unwrap()[needed.shows.mark.id.as_str()].clone();
        sink.started();
        for piece in content.chunks(2) {
            sink.write(piece).unwrap();
        }
        sink.done().unwrap();
    }

    fn state(&self, path: &Path) -> Option<Standing> {
        let act = {
            let mut meanwhile = self.0.meanwhile.lock().unwrap();
            meanwhile.take_if(|(name, _)| path.ends_with(name))
        };
        if let Some((_, act)) = act {
            act();
        }
        None
    }
}

/// macOS.
#[derive(Default)]
struct System {
    signals: AtomicUsize,
    /// It was called, and has not asked yet.
    is_called: AtomicBool,
    imports: AtomicUsize,
    keeps: AtomicBool,
    evicted: Mutex<Vec<String>>,
}

impl Outside for System {
    fn signal(&self) {
        self.signals.fetch_add(1, Ordering::SeqCst);
        self.is_called.store(true, Ordering::SeqCst);
    }

    fn resolved(&self, _: Resolved) {}

    fn evict(&self, id: &str) -> Result<(), NotEvicted> {
        if self.keeps.load(Ordering::SeqCst) {
            return Err(NotEvicted);
        }
        self.evicted.lock().unwrap().push(id.to_owned());
        Ok(())
    }

    fn download(&self, _: Vec<String>) {}

    fn import_again(&self) {
        self.imports.fetch_add(1, Ordering::SeqCst);
    }
}

struct World {
    dir: tempfile::TempDir,
    drive: Arc<Drive>,
    system: Arc<System>,
    storage: Arc<Storage>,
    view: Arc<View>,
    freed: Arc<Mutex<Vec<PathBuf>>>,
    /// The state the system knows.
    anchor: Mutex<Option<String>>,
}

fn path(text: &str) -> RelPath {
    text.split('/').fold(RelPath::root(), |path, name| {
        path.join(&Name::from_disk(name).unwrap())
    })
}

fn shows(id: &str, version: &str, size: usize) -> Shows {
    Shows {
        mark: OnlineMark {
            id: RemoteId::new(id),
            version: Version::new(version),
        },
        size: size as u64,
        modified: Timestamp::new(1_700_000_000, 0).unwrap(),
    }
}

fn file(content: &str) -> fs::File {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(content.as_bytes()).unwrap();
    file.rewind().unwrap();
    file
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("files")).unwrap();
        fs::create_dir(dir.path().join("trash")).unwrap();
        Self::on(dir, Arc::default())
    }

    fn on(dir: tempfile::TempDir, drive: Arc<Drive>) -> Self {
        let system = Arc::new(System::default());
        let contents = Arc::new(Shared(Arc::clone(&drive)));
        let (files, incoming) = (dir.path().join("files"), dir.path().join("incoming"));
        let trash = dir.path().join("trash");
        let to_trash = |path: &Path| fs::rename(path, trash.join(path.file_name().unwrap()));
        let storage = Storage::open(&files, &incoming, contents, &to_trash).unwrap();
        let freed = Arc::new(Mutex::new(Vec::new()));
        let told = Arc::clone(&freed);
        let view = View::open(
            Arc::clone(&storage),
            &dir.path().join("index"),
            Arc::clone(&system) as Arc<dyn Outside>,
            "mac".to_owned(),
            Box::new(move |paths| told.lock().unwrap().extend(paths)),
        )
        .unwrap();
        Self {
            dir,
            drive,
            system,
            storage,
            view,
            freed,
            anchor: Mutex::default(),
        }
    }

    /// The daemon ends by force and starts again.
    fn restart(self) -> Self {
        let Self {
            dir,
            drive,
            view,
            storage,
            anchor,
            ..
        } = self;
        drop((view, storage));
        let world = Self {
            anchor,
            ..Self::on(dir, drive)
        };
        world.view.connected();
        world
    }

    fn at(&self, path: &str) -> PathBuf {
        self.dir.path().join("files").join(path)
    }

    /// The drive's side writes a file as the engine does: another one in its place.
    fn comes(&self, path: &str, content: &str) {
        let temp = self.dir.path().join("temp");
        fs::write(&temp, content).unwrap();
        fs::rename(temp, self.at(path)).unwrap();
    }

    fn is_online(&self, path: &str, id: &str, content: &str) {
        let file = fs::File::create_new(self.at(path)).unwrap();
        mark::make(&file, &shows(id, "v1", content.len())).unwrap();
        let mut contents = self.drive.contents.lock().unwrap();
        contents.insert(id.to_owned(), content.as_bytes().to_vec());
    }

    fn look(&self) {
        while self.view.look().unwrap() {}
    }

    fn ask(&self, ask: Ask, file: Option<fs::File>) -> (Tell, Option<fs::File>) {
        self.ask_as(1, ask, file).recv_timeout(LONG).unwrap()
    }

    /// The answers, without word of progress.
    fn ask_as(
        &self,
        n: u64,
        ask: Ask,
        file: Option<fs::File>,
    ) -> mpsc::Receiver<(Tell, Option<fs::File>)> {
        let (sender, receiver) = mpsc::channel();
        let reply: crate::Reply = Arc::new(move |tell, file| {
            if !matches!(tell, Tell::Progress { .. }) {
                sender.send((tell, file)).unwrap();
            }
        });
        self.view.ask(0, Asked { n, ask }, file, &reply);
        receiver
    }

    fn item(&self, name: &str) -> Item {
        self.find(name).unwrap()
    }

    fn find(&self, name: &str) -> Option<Item> {
        let folder = ROOT.to_owned();
        match self.ask(Ask::List { folder, page: None }, None).0 {
            Tell::Page { items, .. } => items.into_iter().find(|item| item.name == name),
            other => panic!("{other:?}"),
        }
    }

    fn item_in(&self, folder: &Item, name: &str) -> Item {
        let folder = folder.id.clone();
        match self.ask(Ask::List { folder, page: None }, None).0 {
            Tell::Page { items, .. } => items.into_iter().find(|item| item.name == name).unwrap(),
            other => panic!("{other:?}"),
        }
    }

    /// The system hears of everything, in its own order: it asks from the state it knows, and only when it was called.
    fn hears(&self) {
        let mut known = self.anchor.lock().unwrap();
        if known.is_none() {
            // Its folder is new.
            match self.ask(Ask::Anchor, None).0 {
                Tell::Anchor { anchor } => *known = Some(anchor),
                other => panic!("{other:?}"),
            }
        }
        while self.system.is_called.swap(false, Ordering::SeqCst) {
            loop {
                let anchor = known.clone().unwrap();
                match self.ask(Ask::Changes { anchor }, None).0 {
                    Tell::Changes { anchor, more, .. } => {
                        *known = Some(anchor);
                        if !more {
                            break;
                        }
                    }
                    other => panic!("{other:?}"),
                }
            }
        }
    }

    /// The names in a folder beside the files.
    fn beside(&self, folder: &str) -> Vec<String> {
        let entries = fs::read_dir(self.dir.path().join(folder)).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    fn move_to(&self, item: &Item, parent: &Item, content: Option<&str>) -> Tell {
        let ask = Ask::Modify {
            id: item.id.clone(),
            base: item.version.clone(),
            name: None,
            parent: Some(parent.id.clone()),
            modified: None,
            contents: content.is_some(),
        };
        self.ask(ask, content.map(file)).0
    }

    fn edit(&self, item: &Item, content: &str) -> Tell {
        let ask = Ask::Modify {
            id: item.id.clone(),
            base: item.version.clone(),
            name: None,
            parent: None,
            modified: None,
            contents: true,
        };
        self.ask(ask, Some(file(content))).0
    }

    fn create(&self, name: &str, kind: Kind, content: Option<&str>, may_exist: bool) -> Tell {
        let new = New {
            parent: ROOT.to_owned(),
            name: name.to_owned(),
            kind,
            modified: None,
            contents: content.is_some(),
            empty: false,
        };
        self.ask(Ask::Create { new, may_exist }, content.map(file))
            .0
    }

    fn delete(&self, item: &Item) -> Tell {
        let (id, base) = (item.id.clone(), item.version.clone());
        let recursive = true;
        self.ask(
            Ask::Delete {
                id,
                base,
                recursive,
            },
            None,
        )
        .0
    }

    fn names(&self) -> Vec<String> {
        let entries = fs::read_dir(self.at("")).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn state(&self, path: &str) -> FileState {
        let seen = Seen::of(&fs::symlink_metadata(self.at(path)).unwrap());
        FileState {
            identity: asya_drive_local::Identity {
                fs_id: 0,
                inode: seen.key.inode,
                birth: seen.key.born,
            },
            size: seen.size,
            mtime: seen.modified,
            ctime: seen.changed,
            mode: 0o644,
            links: 1,
        }
    }
}

fn refused(tell: &Tell) -> Refusal {
    match tell {
        Tell::Refused { why, .. } => *why,
        other => panic!("{other:?}"),
    }
}

fn done(tell: Tell) -> (Item, bool) {
    match tell {
        Tell::Item { item, fetch } => (item, fetch),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_edit_takes_the_place_of_what_it_was_made_from_and_can_come_twice() {
    let world = World::new();
    world.comes("a.txt", "one");
    world.look();
    let before = world.item("a.txt");
    let (after, fetch) = done(world.edit(&before, "two"));
    assert!(!fetch);
    assert_eq!(after.id, before.id);
    assert_ne!(after.version, before.version);
    assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"two");
    // The answer got lost with the daemon.
    let world = world.restart();
    let (again, fetch) = done(world.edit(&before, "two"));
    assert!(!fetch);
    assert_eq!(again, after);
    assert_eq!(world.names(), ["a.txt"]);
}

#[test]
fn an_edit_of_an_older_version_is_kept_beside_the_newer_one_and_only_once() {
    let world = World::new();
    world.comes("a.txt", "one");
    world.look();
    let before = world.item("a.txt");
    world.comes("a.txt", "from the drive");
    for _ in 0..2 {
        let (now, fetch) = done(world.edit(&before, "mine"));
        assert!(fetch);
        assert_eq!((now.id, now.size), (before.id.clone(), 14));
        assert_eq!(world.names(), ["a (conflict, mac).txt", "a.txt"]);
        assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"from the drive");
        assert_eq!(
            fs::read(world.at("a (conflict, mac).txt")).unwrap(),
            b"mine"
        );
    }
    done(world.edit(&before, "another"));
    assert_eq!(
        fs::read(world.at("a (conflict, mac, 2).txt")).unwrap(),
        b"another"
    );
}

#[test]
fn an_edit_of_a_file_that_was_deleted_here_is_kept() {
    let world = World::new();
    world.comes("a.txt", "one");
    world.look();
    let before = world.item("a.txt");
    fs::remove_file(world.at("a.txt")).unwrap();
    done(world.edit(&before, "mine"));
    assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"mine");
}

#[test]
fn what_is_made_twice_is_there_once_and_what_differs_is_not_replaced() {
    let world = World::new();
    let (first, _) = done(world.create("a.txt", Kind::File, Some("mine"), false));
    let (second, _) = done(world.create("a.txt", Kind::File, Some("mine"), false));
    assert_eq!(first.id, second.id);
    let other = world.create("a.txt", Kind::File, Some("other"), true);
    assert_eq!(refused(&other), Refusal::Taken);
    assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"mine");
    let (folder, _) = done(world.create("b", Kind::Folder, None, false));
    let (again, _) = done(world.create("b", Kind::Folder, None, true));
    assert_eq!(folder.id, again.id);
    assert_eq!(
        refused(&world.create("a.txt", Kind::Folder, None, false)),
        Refusal::Taken
    );
    // Without its content nothing is made, and least of all an empty file.
    assert_eq!(world.create("c", Kind::File, None, true), Tell::Done);
    assert_eq!(
        refused(&world.create("c", Kind::File, None, false)),
        Refusal::CannotSync
    );
    assert_eq!(
        refused(&world.create("l", Kind::Other, None, false)),
        Refusal::LeftOut
    );
    assert_eq!(
        refused(&world.create(".DS_Store", Kind::File, Some("x"), false)),
        Refusal::LeftOut
    );
    assert_eq!(world.names(), ["a.txt", "b"]);
    // The system knows all that already.
    world.look();
    assert_eq!(world.system.signals.load(Ordering::SeqCst), 0);
}

/// macOS takes the letters of a name apart before it hands it over. On another system nobody finds such a file by typing
/// its name, so it is put together again, but for one the drive has that way.
#[test]
fn a_name_whose_letters_were_taken_apart_is_put_together() {
    let (apart, whole) = ("g\u{306}u\u{308}", "\u{11f}\u{fc}");
    let world = World::new();
    world.comes("a", "one");
    world.comes("e\u{301}", "two");
    world.look();
    let rename = |item: &Item, name: &str| {
        let ask = Ask::Modify {
            id: item.id.clone(),
            base: item.version.clone(),
            name: Some(name.to_owned()),
            parent: None,
            modified: None,
            contents: false,
        };
        done(world.ask(ask, None).0).0.name
    };
    let file = world.create(&format!("{apart}.txt"), Kind::File, Some("new"), false);
    assert_eq!(done(file).0.name, format!("{whole}.txt"));
    let folder = world.create(&format!("{apart} d"), Kind::Folder, None, false);
    assert_eq!(done(folder).0.name, format!("{whole} d"));
    assert_eq!(rename(&world.item("a"), apart), whole);
    // Its own name once more, as the system says it with an edit.
    assert_eq!(rename(&world.item("e\u{301}"), "e\u{301}"), "e\u{301}");
    let mut names = world.names();
    names.sort();
    let mut all = [
        "e\u{301}".to_owned(),
        whole.to_owned(),
        format!("{whole} d"),
        format!("{whole}.txt"),
    ];
    all.sort();
    assert_eq!(names, all);
}

#[test]
fn a_rename_replaces_nothing_and_a_folder_does_not_go_into_itself() {
    let world = World::new();
    world.comes("a", "one");
    world.comes("b", "two");
    fs::create_dir_all(world.at("f/g")).unwrap();
    world.look();
    let rename = |item: &Item, name: Option<&str>, parent: Option<&str>| {
        let ask = Ask::Modify {
            id: item.id.clone(),
            base: item.version.clone(),
            name: name.map(str::to_owned),
            parent: parent.map(str::to_owned),
            modified: None,
            contents: false,
        };
        world.ask(ask, None).0
    };
    let (a, f) = (world.item("a"), world.item("f"));
    assert_eq!(refused(&rename(&a, Some("b"), None)), Refusal::Taken);
    let (moved, _) = done(rename(&a, Some("c"), Some(&f.id)));
    assert_eq!(
        (moved.id, moved.parent.as_str()),
        (a.id.clone(), f.id.as_str())
    );
    assert_eq!(fs::read(world.at("f/c")).unwrap(), b"one");
    let (stays, _) = done(rename(&f, None, Some(&f.id)));
    assert_eq!(stays.parent, ROOT);
    assert_eq!(world.names(), ["b", "f"]);
}

#[test]
fn nothing_is_deleted_that_the_system_was_not_told_of() {
    let world = World::new();
    fs::create_dir(world.at("f")).unwrap();
    world.comes("f/old", "one");
    world.comes("a", "one");
    world.look();
    world.hears();
    let (folder, a) = (world.item("f"), world.item("a"));
    // It came after the user looked, and no look here has seen it either.
    world.comes("f/new", "two");
    assert_eq!(refused(&world.delete(&folder)), Refusal::NotDeleted);
    world.look();
    assert_eq!(refused(&world.delete(&folder)), Refusal::NotDeleted);
    world.hears();
    assert_eq!(world.delete(&folder), Tell::Done);
    assert_eq!(world.delete(&folder), Tell::Done);
    world.comes("a", "a newer one");
    assert_eq!(refused(&world.delete(&a)), Refusal::NotDeleted);
    assert_eq!(world.names(), ["a"]);
    assert_eq!(world.beside("incoming"), [""; 0]);
    assert_eq!(world.beside("trash"), [""; 0]);
}

#[test]
fn a_file_is_fetched_when_the_system_asks_and_is_the_same_version_before_and_after() {
    let world = World::new();
    world.is_online("a.txt", "item", "hello");
    world.look();
    let item = world.item("a.txt");
    assert_eq!(item.size, 5);
    let ask = Ask::Fetch {
        id: item.id.clone(),
        finder: false,
    };
    let (told, file) = world.ask_as(7, ask, None).recv_timeout(LONG).unwrap();
    assert_eq!(told, Tell::Content { item: item.clone() });
    let mut content = [0; 5];
    file.unwrap().read_exact_at(&mut content, 0).unwrap();
    assert_eq!(&content, b"hello");
    // While it is copied its bytes stay.
    let hold = || world.storage.hold_file(&path("a.txt"), HeldFor::Freeing);
    assert!(matches!(hold().err(), Some(NotHeld::InUse)));
    let finished = Ask::Finished {
        fetch: 7,
        copied: true,
    };
    world.ask_as(8, finished, None);
    world.look();
    // The system has an edit we don't know, or the file is open there.
    world.system.keeps.store(true, Ordering::SeqCst);
    let state = world.state("a.txt");
    let free = || hold().unwrap().free(&state, &shows("item", "v1", 5));
    assert!(matches!(free(), Err(NotDone::InUse)));
    assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"hello");
    world.system.keeps.store(false, Ordering::SeqCst);
    free().unwrap();
    assert_eq!(fs::metadata(world.at("a.txt")).unwrap().len(), 0);
    assert_eq!(
        *world.system.evicted.lock().unwrap(),
        std::slice::from_ref(&item.id)
    );
    world.look();
    assert_eq!(world.item("a.txt"), item);
}

/// The item is on its way out of the drive's trash: before the answer nothing of the file is touched, and a file that is not
/// known in the end keeps its bytes.
#[test]
fn a_file_that_is_about_to_be_known_is_waited_for() {
    let world = World::new();
    world.is_online("a.txt", "item", "hello");
    world.look();
    let id = world.item("a.txt").id;
    let ask = || Ask::Fetch {
        id: id.clone(),
        finder: false,
    };
    world.drive.is_told_later.store(true, Ordering::SeqCst);
    let next = || world.drive.later.lock().unwrap().remove(0);
    let length = || fs::metadata(world.at("a.txt")).unwrap().len();
    let unknown = world.ask_as(1, ask(), None);
    let (is_wanted, then) = next();
    assert!(is_wanted());
    let file = fs::OpenOptions::new().append(true).open(world.at("a.txt"));
    file.unwrap().write_all(b"mine").unwrap();
    then(false);
    assert_eq!(
        refused(&unknown.recv_timeout(LONG).unwrap().0),
        Refusal::Later
    );
    assert_eq!(length(), 4);
    // Nobody waits any more, and the answer comes all the same.
    let stopped = world.ask_as(2, ask(), None);
    let (is_wanted, then) = next();
    world.storage.stop_fetches();
    assert!(!is_wanted());
    then(true);
    assert_eq!(
        refused(&stopped.recv_timeout(LONG).unwrap().0),
        Refusal::Stopped
    );
    assert_eq!(length(), 4);
    let came = world.ask_as(3, ask(), None);
    let (_, then) = next();
    then(true);
    assert!(matches!(
        came.recv_timeout(LONG).unwrap().0,
        Tell::Content { .. }
    ));
    assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"hello");
}

#[test]
fn a_fetch_that_fails_or_is_stopped_leaves_the_file_online_only() {
    let world = World::new();
    world.is_online("a.txt", "item", "hello");
    world.look();
    world.drive.by_hand.store(true, Ordering::SeqCst);
    let item = world.item("a.txt");
    let ask = || Ask::Fetch {
        id: item.id.clone(),
        finder: false,
    };
    let sink = || world.drive.sinks.lock().unwrap().pop().unwrap();
    let is_untouched = || {
        assert_eq!(fs::metadata(world.at("a.txt")).unwrap().len(), 0);
        world.look();
        assert_eq!(world.item("a.txt"), item);
    };
    let answers = world.ask_as(1, ask(), None);
    let mut first = sink();
    first.write(b"hel").unwrap();
    first.fail(NoContent::Offline);
    assert_eq!(
        refused(&answers.recv_timeout(LONG).unwrap().0),
        Refusal::Offline
    );
    is_untouched();
    // Less than there should be is not the file.
    let answers = world.ask_as(2, ask(), None);
    let mut short = sink();
    short.write(b"hel").unwrap();
    assert_eq!(short.done(), Err(NoContent::NotTheFile));
    assert_eq!(
        refused(&answers.recv_timeout(LONG).unwrap().0),
        Refusal::Later
    );
    is_untouched();
    // Two wait for the same; it ends with the last of them.
    let (one, two) = (world.ask_as(3, ask(), None), world.ask_as(4, ask(), None));
    let mut third = sink();
    let is_over = |n| Ask::Finished {
        fetch: n,
        copied: false,
    };
    world.ask_as(5, is_over(3), None);
    assert!(!third.is_stopped());
    world.ask_as(6, is_over(4), None);
    assert!(third.is_stopped());
    assert_eq!(third.write(b"hello"), Err(NoContent::Stopped));
    drop(third);
    is_untouched();
    drop((one, two));
    // Nothing came for too long.
    let answers = world.ask_as(9, ask(), None);
    let silent = sink();
    world.storage.stop_silent(Duration::ZERO);
    assert!(!silent.is_stopped(), "its turn has not come");
    silent.started();
    world.storage.stop_silent(Duration::ZERO);
    assert!(silent.is_stopped());
    silent.fail(NoContent::Stopped);
    assert_eq!(
        refused(&answers.recv_timeout(LONG).unwrap().0),
        Refusal::Offline
    );
}

#[test]
fn a_mark_from_elsewhere_fetches_nothing_and_keeps_the_bytes() {
    let world = World::new();
    fs::write(world.at("a"), b"content").unwrap();
    let file = fs::File::options().write(true).open(world.at("a")).unwrap();
    mark::write(&file, &shows("unknown", "v1", 7)).unwrap();
    world.look();
    let ask = Ask::Fetch {
        id: world.item("a").id,
        finder: false,
    };
    assert_eq!(refused(&world.ask(ask, None).0), Refusal::Later);
    assert_eq!(fs::read(world.at("a")).unwrap(), b"content");
}

#[test]
fn an_edit_of_an_online_only_file_is_told_to_the_base_before_and_after() {
    let world = World::new();
    world.is_online("a.txt", "item", "hello");
    world.look();
    let item = world.item("a.txt");
    world.drive.refuses_cuts.store(true, Ordering::SeqCst);
    assert_eq!(refused(&world.edit(&item, "mine")), Refusal::Later);
    assert_eq!(fs::metadata(world.at("a.txt")).unwrap().len(), 0);
    world.drive.refuses_cuts.store(false, Ordering::SeqCst);
    done(world.edit(&item, "mine"));
    assert_eq!(*world.drive.cuts.lock().unwrap(), [None, Some(true)]);
    assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"mine");
}

#[test]
fn what_the_system_gave_up_is_told_once_and_not_right_after_it_came() {
    let world = World::new();
    world.comes("a", "one");
    world.look();
    let id = world.item("a").id;
    let number = std::cell::Cell::new(0);
    let list = |ids: Vec<String>| {
        number.set(number.get() + 1);
        whole(number.get(), ids)
    };
    world.ask(list(vec![id.clone()]), None);
    world.ask(list(vec![]), None);
    world.ask(list(vec![]), None);
    assert_eq!(*world.freed.lock().unwrap(), [PathBuf::from("a")]);
    done(world.create("b", Kind::File, Some("new"), false));
    world.ask(list(vec![]), None);
    assert_eq!(world.freed.lock().unwrap().len(), 1);
}

#[test]
fn an_identifier_of_another_time_is_never_said_to_be_gone() {
    let world = World::new();
    world.comes("a", "one");
    world.look();
    let mut item = world.item("a");
    item.id = "0123456789abcdef-1".to_owned();
    assert_eq!(refused(&world.edit(&item, "mine")), Refusal::Later);
    assert_eq!(refused(&world.delete(&item)), Refusal::Later);
    let anchor = "0123456789abcdef:4".to_owned();
    assert_eq!(
        refused(&world.ask(Ask::Changes { anchor }, None).0),
        Refusal::Later
    );
    assert_eq!(world.system.imports.load(Ordering::SeqCst), 1);
    assert_eq!(fs::read(world.at("a")).unwrap(), b"one");
}

#[test]
fn what_lies_aside_from_a_crash_goes_and_the_files_stay() {
    let world = World::new();
    world.comes("a", "one");
    let aside = world.dir.path().join("incoming");
    fs::write(aside.join("came-1-3"), b"half").unwrap();
    // Its user made it read-only.
    fs::create_dir(aside.join("came-1-4")).unwrap();
    fs::write(aside.join("came-1-4/x"), b"half").unwrap();
    fs::set_permissions(aside.join("came-1-4"), fs::Permissions::from_mode(0o500)).unwrap();
    // Whether these were looked at to the end nobody knows any more.
    fs::create_dir(aside.join("went-1-5 My photos")).unwrap();
    fs::write(aside.join("went-1-5 My photos/x"), b"deleted").unwrap();
    fs::write(aside.join("7"), b"of an older version").unwrap();
    let world = world.restart();
    assert_eq!(world.beside("incoming"), [""; 0]);
    let mut thrown = world.beside("trash");
    thrown.sort();
    assert_eq!(thrown, ["7", "My photos"]);
    assert_eq!(world.names(), ["a"]);
}

#[test]
fn what_the_trash_does_not_take_stays_beside_the_files_and_keeps_nobody_from_them() {
    let world = World::new();
    let (files, aside) = (world.at(""), world.dir.path().join("incoming"));
    fs::write(aside.join("went-1-5 a"), b"deleted").unwrap();
    let refuses =
        |_: &Path| -> std::io::Result<()> { Err(std::io::ErrorKind::PermissionDenied.into()) };
    let contents = Arc::new(Shared(Arc::clone(&world.drive)));
    Storage::open(&files, &aside, contents, &refuses).unwrap();
    assert_eq!(fs::read(aside.join("a")).unwrap(), b"deleted");
}

/// The one list that has all in one part.
fn whole(list: u64, ids: Vec<String>) -> Ask {
    Ask::Materialized {
        list,
        part: 0,
        of: 1,
        ids,
    }
}

#[test]
fn only_a_whole_list_counts_and_none_while_the_system_goes_through_all_it_has() {
    let world = World::new();
    world.comes("a", "one");
    world.comes("b", "two");
    world.look();
    let (a, b) = (world.item("a").id, world.item("b").id);
    let part = |list, part, ids: Vec<String>| Ask::Materialized {
        list,
        part,
        of: 2,
        ids,
    };
    let freed = || world.freed.lock().unwrap().len();
    world.ask(whole(1, vec![a.clone(), b.clone()]), None);
    // The parts come in any order, and one alone says nothing. The system's own names are of no account.
    let own = "__fp/fs/docID(12)".to_owned();
    world.ask(part(2, 1, vec![b.clone(), own]), None);
    assert_eq!(freed(), 0);
    world.ask(part(2, 0, vec![a.clone()]), None);
    assert_eq!(freed(), 0);
    // An older one that is late, and one whose rest never comes.
    world.ask(whole(1, vec![]), None);
    world.ask(part(3, 0, vec![]), None);
    assert_eq!(freed(), 0);
    // It brings in everything anew: what is not in its list may only not be there yet.
    let same = world.create("a", Kind::File, Some("one"), true);
    assert_eq!(done(same).0.id, a);
    world.ask(whole(4, vec![a.clone()]), None);
    assert_eq!(freed(), 0);
    assert_eq!(world.ask(Ask::Imported, None).0, Tell::Done);
    world.ask(whole(5, vec![a.clone()]), None);
    assert_eq!(*world.freed.lock().unwrap(), [PathBuf::from("b")]);
    // With a folder made anew it has nothing, which is no wish to free anything.
    world.view.has_a_new_folder().unwrap();
    world.ask(whole(6, vec![]), None);
    assert_eq!(freed(), 1);
    assert_eq!(world.system.imports.load(Ordering::SeqCst), 0);
}

#[test]
fn an_edit_outlives_the_deletion_of_its_file() {
    let world = World::new();
    world.comes("a.txt", "one");
    fs::create_dir_all(world.at("f/g")).unwrap();
    world.comes("f/g/b.txt", "one");
    world.look();
    world.hears();
    let a = world.item("a.txt");
    let b = world.item_in(&world.item_in(&world.item("f"), "g"), "b.txt");
    // The drive deletes both, and a file takes one's name, before the user saves.
    fs::remove_file(world.at("a.txt")).unwrap();
    fs::remove_dir_all(world.at("f")).unwrap();
    world.look();
    world.comes("a.txt", "another");
    world.look();
    let (saved, fetch) = done(world.edit(&a, "mine"));
    assert_eq!((&saved.id, fetch), (&a.id, false));
    assert_eq!(saved.name, "a (conflict, mac).txt");
    // The answer got lost: it is found again, and not made twice.
    let world = world.restart();
    assert_eq!(done(world.edit(&a, "mine")).0, saved);
    let (saved, _) = done(world.edit(&b, "mine too"));
    assert_eq!(
        (saved.id.as_str(), saved.parent.as_str()),
        (b.id.as_str(), ROOT)
    );
    assert_eq!(world.names(), ["a (conflict, mac).txt", "a.txt", "b.txt"]);
    assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"another");
    assert_eq!(fs::read(world.at("b.txt")).unwrap(), b"mine too");
    // What the system knows to be gone is made anew by it, and never said to be gone while it holds an edit.
    fs::remove_file(world.at("b.txt")).unwrap();
    world.look();
    world.hears();
    assert_eq!(refused(&world.edit(&b, "again")), Refusal::Later);
    let fetch = Ask::Fetch {
        id: b.id,
        finder: false,
    };
    assert_eq!(refused(&world.ask(fetch, None).0), Refusal::NoSuchItem);
}

#[test]
fn an_edit_that_moves_into_a_deleted_folder_is_kept_where_the_file_is() {
    let world = World::new();
    world.comes("a.txt", "one");
    fs::create_dir(world.at("f")).unwrap();
    world.look();
    let (a, f) = (world.item("a.txt"), world.item("f"));
    fs::remove_dir(world.at("f")).unwrap();
    world.look();
    let (saved, _) = done(world.move_to(&a, &f, Some("mine")));
    assert_eq!(
        (saved.id.as_str(), saved.parent.as_str()),
        (a.id.as_str(), ROOT)
    );
    assert_eq!(fs::read(world.at("a.txt")).unwrap(), b"mine");
    // Without an edit the folder is named, never the file.
    let refusal = world.move_to(&saved, &f, None);
    assert_eq!(refused(&refusal), Refusal::NoSuchFolder);
    let new = New {
        parent: f.id,
        name: "new".to_owned(),
        kind: Kind::File,
        modified: None,
        contents: true,
        empty: false,
    };
    let ask = Ask::Create {
        new,
        may_exist: false,
    };
    let made = world.ask(ask, Some(file("new"))).0;
    assert_eq!(refused(&made), Refusal::NoSuchFolder);
}

#[test]
fn what_comes_into_a_folder_while_it_is_deleted_brings_it_back() {
    let world = World::new();
    fs::create_dir_all(world.at("f/g")).unwrap();
    world.comes("f/g/x", "one");
    world.look();
    world.hears();
    let folder = world.item("f");
    // The folder's own list was read by then.
    let new = world.at("f/new");
    let act: Box<dyn FnOnce() + Send> =
        Box::new(move || fs::write(new, b"from the drive").unwrap());
    *world.drive.meanwhile.lock().unwrap() = Some(("x".to_owned(), act));
    assert_eq!(refused(&world.delete(&folder)), Refusal::NotDeleted);
    assert!(world.drive.meanwhile.lock().unwrap().is_none());
    assert_eq!(fs::read(world.at("f/new")).unwrap(), b"from the drive");
    assert_eq!(fs::read(world.at("f/g/x")).unwrap(), b"one");
    assert_eq!(world.beside("incoming"), [""; 0]);
    world.look();
    world.hears();
    assert_eq!(world.item("f").id, folder.id);
    assert_eq!(world.delete(&folder), Tell::Done);
}

#[test]
fn links_are_never_taken_for_something_else_and_never_go_unseen() {
    let world = World::new();
    fs::create_dir(world.at("f")).unwrap();
    symlink("elsewhere", world.at("f/link")).unwrap();
    symlink("elsewhere", world.at("taken")).unwrap();
    world.comes("a", "one");
    world.look();
    world.hears();
    let folder = world.item("f");
    assert_eq!(refused(&world.delete(&folder)), Refusal::HoldsOthers);
    let made = world.create("taken", Kind::File, Some("mine"), false);
    assert_eq!(refused(&made), Refusal::CannotSync);
    assert_eq!(world.names(), ["a", "f", "taken"]);
    // What macOS shows, with a link that a program made there.
    let shown = tempfile::tempdir().unwrap();
    let count_at = |at: &Path, is_named| world.view.only_in_the_copy(at, is_named).unwrap();
    let count = || count_at(shown.path(), true);
    symlink("elsewhere", shown.path().join("own")).unwrap();
    assert_eq!(count(), 0);
    let made = world.create("own", Kind::Other, None, false);
    assert_eq!(refused(&made), Refusal::LeftOut);
    world.create(".DS_Store", Kind::File, Some("x"), false);
    assert_eq!(count(), 1);
    // A place that macOS did not name says nothing about what is gone.
    let elsewhere = tempfile::tempdir().unwrap();
    assert_eq!(count_at(elsewhere.path(), false), 0);
    assert!(world.view.may_have_more().unwrap());
    assert_eq!(count(), 1);
    fs::remove_file(shown.path().join("own")).unwrap();
    assert_eq!(count(), 0);
    assert!(!world.view.may_have_more().unwrap());
}

#[test]
fn an_empty_new_file_is_made_and_replaces_nothing() {
    let world = World::new();
    let make = |name: &str| {
        let new = New {
            parent: ROOT.to_owned(),
            name: name.to_owned(),
            kind: Kind::File,
            modified: None,
            contents: false,
            empty: true,
        };
        let may_exist = false;
        world.ask(Ask::Create { new, may_exist }, None).0
    };
    let (first, _) = done(make("a"));
    assert_eq!(first.size, 0);
    assert_eq!(done(make("a")).0.id, first.id);
    world.comes("b", "one");
    assert_eq!(refused(&make("b")), Refusal::Taken);
    assert_eq!(fs::read(world.at("b")).unwrap(), b"one");
}

#[test]
fn a_question_that_was_given_up_before_its_answer_leaves_no_file_in_use() {
    let world = World::new();
    world.comes("a", "one");
    world.look();
    let id = world.item("a").id;
    let fetch = || Ask::Fetch {
        id: id.clone(),
        finder: false,
    };
    let hold = || world.storage.hold_file(&path("a"), HeldFor::Freeing);
    let given_up = Ask::Finished {
        fetch: 7,
        copied: false,
    };
    world.ask_as(8, given_up, None);
    let answers = world.ask_as(7, fetch(), None);
    assert_eq!(
        refused(&answers.recv_timeout(LONG).unwrap().0),
        Refusal::Stopped
    );
    assert!(hold().is_ok());
    // One whose connection ended, before and after its answer.
    let ask = |connection, n| {
        let (sender, receiver) = mpsc::channel();
        let reply: crate::Reply = Arc::new(move |tell, _| sender.send(tell).unwrap());
        let ask = fetch();
        world.view.ask(connection, Asked { n, ask }, None, &reply);
        receiver.recv_timeout(LONG).unwrap()
    };
    world.view.begins(1);
    assert!(matches!(ask(1, 1), Tell::Content { .. }));
    assert!(matches!(hold().err(), Some(NotHeld::InUse)));
    world.view.ends(1);
    assert!(hold().is_ok());
    assert_eq!(refused(&ask(1, 2)), Refusal::Stopped);
    world.view.begins(2);
    assert!(matches!(ask(2, 1), Tell::Content { .. }));
    // The end of the first one is told late.
    world.view.ends(1);
    assert!(matches!(hold().err(), Some(NotHeld::InUse)));
}

#[test]
fn the_files_are_free_for_another_run_only_when_nobody_writes_any_more() {
    let world = World::new();
    world.is_online("a", "item", "hello");
    world.look();
    world.drive.by_hand.store(true, Ordering::SeqCst);
    let id = world.item("a").id;
    let fetch = || Ask::Fetch {
        id: id.clone(),
        finder: false,
    };
    let answers = world.ask_as(1, fetch(), None);
    let mut sink = world.drive.sinks.lock().unwrap().pop().unwrap();
    assert!(!world.storage.end(Duration::from_millis(50)));
    assert_eq!(sink.write(b"hello"), Err(NoContent::Stopped));
    sink.fail(NoContent::Stopped);
    assert!(world.storage.end(LONG));
    assert_eq!(
        refused(&answers.recv_timeout(LONG).unwrap().0),
        Refusal::Stopped
    );
    let late = world.ask_as(2, fetch(), None);
    assert_eq!(
        refused(&late.recv_timeout(LONG).unwrap().0),
        Refusal::Stopped
    );
    assert!(world.drive.sinks.lock().unwrap().is_empty());
}

#[test]
fn no_two_runs_or_folders_of_one_process_give_the_same_name_aside() {
    let mut names: Vec<_> = (0..100)
        .flat_map(|_| [Storage::name_for_new(), Storage::name_for_old("a")])
        .collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 200);
    let long = "ü".repeat(127);
    let name = Storage::name_for_old(&long);
    assert!(name.len() <= 255 && name.ends_with('ü'));
}

#[derive(Debug, Clone)]
enum Act {
    /// The drive has a new version.
    Drive(u8),
    /// The user edits what the system showed last, and the answer may get lost.
    Edit {
        file: u8,
        lost: bool,
    },
    /// The drive deletes it.
    Gone(u8),
    /// The system hears of everything.
    Hears,
    Restart,
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        (0_u8..3).prop_map(Act::Drive),
        (0_u8..3, any::<bool>()).prop_map(|(file, lost)| Act::Edit { file, lost }),
        (0_u8..3).prop_map(Act::Gone),
        Just(Act::Hears),
        Just(Act::Restart),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, ..ProptestConfig::default() })]

    /// Whatever comes together: a content the user wrote is there until the user writes over it, having seen it.
    #[test]
    fn no_edit_is_ever_lost(acts in proptest::collection::vec(act(), 1..25)) {
        let mut world = World::new();
        for at in 0..3 {
            world.comes(&format!("{at}.txt"), "first");
        }
        world.look();
        let mut shown: HashMap<u8, Item> =
            (0..3).map(|at| (at, world.item(&format!("{at}.txt")))).collect();
        // What of the user's has to be there, by the file whose edit it is.
        let mut mine: Vec<(u8, String, String)> = Vec::new();
        for (number, act) in acts.into_iter().enumerate() {
            match act {
                Act::Drive(at) => {
                    let name = format!("{at}.txt");
                    // The engine keeps an edit that was not sent beside the drive's version.
                    let now = fs::read_to_string(world.at(&name)).unwrap_or_default();
                    if mine.iter().any(|(_, _, content)| *content == now) {
                        fs::rename(world.at(&name), world.at(&format!("{at}-{number}-kept"))).unwrap();
                    }
                    world.comes(&name, &format!("drive {number}"));
                }
                Act::Edit { file: at, lost } => {
                    let content = format!("mine {number}");
                    let base = shown[&at].clone();
                    let mut told = world.edit(&base, &content);
                    let is_new = matches!(told, Tell::Refused { why: Refusal::Later, .. });
                    if is_new {
                        // It had been told that the file is gone, so it makes a new one of the edit.
                        let name = format!("{at}-{number}.txt");
                        told = world.create(&name, Kind::File, Some(&content), false);
                    }
                    let (item, _) = done(told);
                    if lost && !is_new {
                        world = world.restart();
                        let (again, _) = done(world.edit(&base, &content));
                        prop_assert_eq!(&again.id, &item.id);
                    }
                    // It was made from this one, which the user saw.
                    mine.retain(|(_, version, _)| *version != base.version);
                    let (now, _) = done(world.ask(Ask::Item { id: item.id }, None).0);
                    mine.push((at, now.version.clone(), content));
                    shown.insert(at, now);
                }
                Act::Gone(at) => {
                    let name = world.at(&format!("{at}.txt"));
                    let now = fs::read_to_string(&name).unwrap_or_default();
                    // The engine sends an edit again instead.
                    if name.exists() && !mine.iter().any(|(_, _, content)| *content == now) {
                        fs::remove_file(name).unwrap();
                    }
                    world.look();
                }
                Act::Hears => {
                    world.look();
                    world.hears();
                    for at in 0..3 {
                        if let Some(item) = world.find(&format!("{at}.txt")) {
                            shown.insert(at, item);
                        }
                    }
                }
                Act::Restart => world = world.restart(),
            }
            let there: Vec<String> = world
                .names()
                .iter()
                .map(|name| fs::read_to_string(world.at(name)).unwrap())
                .collect();
            for (_, _, content) in &mine {
                prop_assert!(there.contains(content), "{content} is lost: {there:?}");
            }
        }
    }
}
