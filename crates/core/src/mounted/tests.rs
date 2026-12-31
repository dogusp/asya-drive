//! The engine itself over a real mount, with a drive in memory: what a program sees of files on demand on Linux.
//!
//! They need `/dev/fuse` and `fusermount3`, as the tests of `crates/vfs` do, and fail where one is missing;
//! `ASYA_DRIVE_TEST_NO_FUSE=1` leaves them out on a machine that cannot have them. No window is opened, and everything is in a
//! temporary folder.
#![allow(
    clippy::unwrap_used,
    clippy::print_stderr,
    reason = "a panic is how a test fails, and one that is left out says so"
)]

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::{self, OpenOptions},
    future::Future,
    io::Write as _,
    os::unix::fs::{MetadataExt as _, PermissionsExt as _},
    path::PathBuf,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use asya_drive_engine::{
    self as engine, Database, DriveError, Engine, FetchError, Fetched, FilesOnDemand, Group, Known,
    Limits, Recycled, Relocation, Restored, Settings, Trash, UploadTo, Wrote,
};
use asya_drive_local::{Places, RootRecord};
use asya_drive_onedrive::{Partial, QuickXorHash, QuickXorHasher};
use asya_drive_state::{
    AccountKey, Answer, DeltaItem, DeltaLink, DeltaPage, DriveId, DriveKey, HashKind, ItemId,
    ItemKind, PageLink, RemoteEntry, RootKey, Store, Tombstone, Wish,
};
use asya_drive_vfs::{ATTRIBUTE, Callers, Storage, mount, prepare, serve, unmount};
use proptest::prelude::*;
use rustix::{fs::XattrFlags, io::Errno};
use tempfile::TempDir;
use tokio::{
    io::{AsyncWrite, AsyncWriteExt as _},
    runtime::Runtime,
};

use super::*;

const LONG: Duration = Duration::from_secs(30);
const TOP: &str = "top";
/// When everything on the drive was changed, in seconds since 1970.
const THEN: i64 = 1_600_000_000;

/// A drive that has a few files in its top folder and takes none.
#[derive(Clone, Default)]
struct Shelf(Arc<Inside>);

#[derive(Default)]
struct Inside {
    files: Mutex<BTreeMap<String, Vec<u8>>>,
    is_away: AtomicBool,
    fetches: AtomicUsize,
}

fn id(id: &str) -> ItemId {
    ItemId::new(id).unwrap()
}

impl Shelf {
    fn files(&self) -> MutexGuard<'_, BTreeMap<String, Vec<u8>>> {
        self.0.files.lock().unwrap()
    }

    fn put(&self, name: &str, content: &[u8]) {
        self.files().insert(name.to_owned(), content.to_vec());
    }

    fn fetches(&self) -> usize {
        self.0.fetches.load(Ordering::SeqCst)
    }

    fn reached(&self) -> Result<(), DriveError> {
        if self.0.is_away.load(Ordering::SeqCst) {
            Err(DriveError::Offline)
        } else {
            Ok(())
        }
    }

    /// A file has its name as its id.
    fn entry(&self, name: &str) -> Option<RemoteEntry> {
        let files = self.files();
        let content = files.get(name)?;
        let hash = QuickXorHash::of(content).to_string();
        Some(RemoteEntry {
            id: id(name),
            parent: Some(id(TOP)),
            also_in: Vec::new(),
            name: name.to_owned(),
            kind: ItemKind::File,
            size: Some(content.len() as u64),
            etag: Some(format!("e{hash}")),
            ctag: Some(format!("c{hash}")),
            hash: Some(hash),
            modified_ms: Some(THEN * 1000),
        })
    }

    fn entries(&self) -> Vec<DeltaItem> {
        let names: Vec<String> = self.files().keys().cloned().collect();
        let entries = names.iter().filter_map(|name| self.entry(name));
        entries.map(DeltaItem::Present).collect()
    }
}

fn takes_nothing<T>() -> Result<T, DriveError> {
    Err(DriveError::Failed("this drive takes nothing".to_owned()))
}

#[expect(
    clippy::unused_async_trait_impl,
    reason = "the real drives ask over the network here"
)]
impl engine::Drive for Shelf {
    type Hash = QuickXorHasher;
    type Partial = Partial;

    fn service(&self) -> &'static str {
        "The drive"
    }

    fn takes_name(&self, _: &[u8], _: bool, _: bool) -> bool {
        true
    }

    fn name_key(&self, name: &str) -> String {
        name.to_owned()
    }

    fn names_repeat(&self) -> bool {
        false
    }

    fn page_limit(&self) -> Option<usize> {
        None
    }

    fn page_in(&self, _: &[u8]) -> Option<ItemId> {
        None
    }

    fn fits_page(&self, _: &[u8]) -> bool {
        false
    }

    fn trashes_each(&self) -> bool {
        false
    }

    fn hides_lost_access(&self) -> bool {
        false
    }

    fn is_library(&self) -> bool {
        false
    }

    async fn reach(&self) -> Result<(), DriveError> {
        self.reached()
    }

    async fn is_checked_out(&self, _: &ItemId) -> Result<Option<bool>, DriveError> {
        Ok(Some(false))
    }

    async fn check_in(&self, _: &ItemId) -> Result<engine::CheckIn, DriveError> {
        takes_nothing()
    }

    fn can_overtake(&self) -> bool {
        false
    }

    async fn ask(&self, item: &ItemId) -> Result<Answer, DriveError> {
        self.reached()?;
        Ok(match self.entry(item.as_str()) {
            Some(entry) => Answer::Item(DeltaItem::Present(entry)),
            None => Answer::NotFound,
        })
    }

    async fn fetch<W>(
        &self,
        wanted: &engine::Wanted,
        _: &mut Partial,
        writer: &mut W,
        mut progress: impl FnMut(u64) + Send,
        _: impl Future<Output = ()> + Send,
    ) -> Result<Fetched, FetchError>
    where
        W: AsyncWrite + Unpin + Send,
    {
        self.reached()?;
        self.0.fetches.fetch_add(1, Ordering::SeqCst);
        let content = self.files().get(wanted.file.id.as_str()).cloned();
        let content = content.ok_or(FetchError::Changed)?;
        let hash = QuickXorHash::of(&content).to_string();
        if wanted.file.hash.as_ref() != Some(&hash) {
            return Err(FetchError::Changed);
        }
        let mut size = 0;
        for piece in content.chunks(1000) {
            let written = writer.write_all(piece).await;
            written.map_err(|_| FetchError::Write)?;
            size += piece.len() as u64;
            progress(size);
        }
        Ok(Fetched { size, hash })
    }

    async fn children(&self, _: &ItemId) -> Result<Option<Vec<DeltaItem>>, DriveError> {
        self.reached()?;
        Ok(Some(self.entries()))
    }

    async fn new_id(&self) -> Result<Option<ItemId>, DriveError> {
        Ok(None)
    }

    async fn create_folder(
        &self,
        _: &engine::Place,
        _: Option<&ItemId>,
    ) -> Result<Wrote, DriveError> {
        takes_nothing()
    }

    async fn relocate(&self, _: &Known, _: &Relocation) -> Result<Wrote, DriveError> {
        takes_nothing()
    }

    async fn recycle(&self, _: &Known, _: &[Known], _: &[ItemId]) -> Result<Recycled, DriveError> {
        takes_nothing()
    }

    async fn look_in_trash(&self, _: &Known, _: &[ItemId]) -> Result<Option<Recycled>, DriveError> {
        takes_nothing()
    }

    async fn restore(&self, _: &ItemId) -> Result<Restored, DriveError> {
        takes_nothing()
    }

    async fn overtaken(
        &self,
        _: &ItemId,
        _: &str,
        _: &str,
    ) -> Result<engine::Overtaken, DriveError> {
        takes_nothing()
    }

    async fn upload<S: engine::Source>(
        &self,
        upload: &engine::Upload,
        _: Option<&str>,
        _: &Arc<S>,
        _: &(dyn Fn(Option<&str>) + Send + Sync),
        _: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<Wrote, DriveError> {
        assert!(
            matches!(upload.to, UploadTo::New { .. }),
            "the drive's own file was to be replaced"
        );
        takes_nothing()
    }
}

fn soon(what: &str, is_so: impl Fn() -> bool) {
    let begun = Instant::now();
    while !is_so() {
        assert!(begun.elapsed() < LONG, "it did not happen: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// A sync folder with files on demand: its storage, bound and in the database.
struct Folder {
    dir: TempDir,
    storage: PathBuf,
    record: RootRecord,
    database: Arc<Database>,
    keys: (DriveKey, RootKey),
    pages: u32,
}

impl Folder {
    fn new() -> Self {
        let dir = TempDir::with_prefix("mounted-").unwrap();
        let home = dir.path().join("home");
        fs::create_dir(&home).unwrap();
        fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
        let mut places = Places::new(&home, |_| None, OsStr::new(""));
        places.temporary = vec![dir.path().join("temporary")];
        places.refuse_memory = false;
        let checked = asya_drive_local::check(&home.join("storage"), &places, &[]).unwrap();
        let bound = asya_drive_local::bind(&checked.token, &checked.found, &places, &[]).unwrap();
        fs::set_permissions(bound.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let account = AccountKey::new("0123456789abcdef0123456789abcdef").unwrap();
        let opened = Store::open(&dir.path().join("state"), &account, None).unwrap();
        let mut store = opened.store;
        let drive = store
            .add_drive(&DriveId::new("drive").unwrap(), HashKind::QuickXor)
            .unwrap();
        let record = bound.record();
        let root = store
            .add_sync_root(
                drive,
                &id(TOP),
                bound.path(),
                engine::kept_identity(record.identity),
                &engine::kept_mark(&record),
            )
            .unwrap();
        store.set_on_demand(root, true).unwrap();
        Self {
            storage: bound.path().to_owned(),
            dir,
            record,
            database: Arc::new(Database::new(store)),
            keys: (drive, root),
            pages: 0,
        }
    }

    fn root(&self) -> SyncRoot {
        SyncRoot::open(&self.storage, self.record).unwrap()
    }

    /// Applies a page of the change feed.
    fn feed(&mut self, mut items: Vec<DeltaItem>) {
        items.insert(
            0,
            DeltaItem::Present(RemoteEntry {
                id: id(TOP),
                parent: None,
                also_in: Vec::new(),
                name: TOP.to_owned(),
                kind: ItemKind::Root,
                size: None,
                hash: None,
                etag: None,
                ctag: None,
                modified_ms: None,
            }),
        );
        self.pages += 1;
        let link = DeltaLink::new(&format!("https://drive.example/{}", self.pages)).unwrap();
        let mut store = self.database.store();
        let cursor = store.cursor(self.keys.0).unwrap();
        let link = PageLink::Final(link);
        let page = DeltaPage { items, link };
        store.apply_delta_page(self.keys.0, &cursor, &page).unwrap();
    }

    /// Opened as the engine opens it to look at a mark: to read it would end the engine's hold on it.
    fn marked(&self, name: &str) -> Marked {
        let (file, _) = open_item_to_show(&self.storage, &rel(name)).unwrap();
        read(file).unwrap()
    }

    /// Which version the base has as online only.
    fn online(&self, name: &str) -> Option<String> {
        let store = self.database.store();
        let item = store.base_item(self.keys.1, &id(name)).unwrap();
        item.and_then(|item| item.online)
    }

    fn is_in_base(&self, name: &str) -> bool {
        let store = self.database.store();
        store.base_item(self.keys.1, &id(name)).unwrap().is_some()
    }

    /// Whether the file is online only, on the disk and in the base, for what is in `content`.
    fn is_online(&self, name: &str, content: &[u8]) -> bool {
        let version = format!("hash:{}", QuickXorHash::of(content));
        let path = self.storage.join(name);
        let is_marked = path.exists()
            && matches!(self.marked(name), Marked::OnlineOnly(mark) if mark.version() == version);
        is_marked && fs::metadata(path).unwrap().len() == 0 && self.online(name) == Some(version)
    }

    /// Whether the file is an ordinary one with this content, on the disk and in the base.
    fn is_here(&self, name: &str, content: &[u8]) -> bool {
        fs::read(self.storage.join(name)).is_ok_and(|here| here == content)
            && self.marked(name) == Marked::No
            && self.is_in_base(name)
            && self.online(name).is_none()
    }
}

/// The folder mounted, with an engine that runs.
struct World {
    folder: Folder,
    place: PathBuf,
    shelf: Shelf,
    supply: Arc<Supply>,
    served: Arc<Served>,
    engine: Option<Engine>,
    runtime: Runtime,
}

/// Whether there can be a mount here.
fn is_possible() -> bool {
    if std::env::var_os("ASYA_DRIVE_TEST_NO_FUSE").is_some_and(|value| !value.is_empty()) {
        eprintln!("SKIPPED: ASYA_DRIVE_TEST_NO_FUSE is set");
        return false;
    }
    true
}

/// A mounted folder of a drive that has `files`, up to date.
fn world(files: &[(&str, &[u8])]) -> Option<World> {
    if !is_possible() {
        return None;
    }
    let mut folder = Folder::new();
    let shelf = Shelf::default();
    for (name, content) in files {
        shelf.put(name, content);
    }
    folder.feed(shelf.entries());
    let place = folder.dir.path().canonicalize().unwrap().join("One Drive");
    prepare(&place, "It isn't running.").unwrap();
    let supply = Supply::new();
    let device = mount(&place).unwrap();
    let served = serve(
        device,
        Storage::open(&folder.storage).unwrap(),
        Arc::new(FromTheDrive(Arc::clone(&supply))),
        Callers::default(),
        |ended| ended.unwrap(),
    );
    let mut world = World {
        folder,
        place,
        shelf,
        supply,
        served: Arc::new(served.unwrap()),
        engine: None,
        runtime: Runtime::new().unwrap(),
    };
    world.start();
    for (name, content) in files {
        soon("the files are shown", || {
            world.folder.is_online(name, content)
        });
    }
    Some(world)
}

impl World {
    fn start(&mut self) {
        let home = self.folder.dir.path().join("home");
        let mut settings = Settings::new(
            self.folder.dir.path().join("journal.db"),
            Trash::new(&home.join(".local/share")).home_only(),
            "laptop".to_owned(),
        );
        settings.open_quiet = Duration::ZERO;
        settings.limits = Limits::new(90, 10_000).unwrap();
        settings.on_demand = Some(FilesOnDemand {
            system: Arc::new(Mounted(Arc::clone(&self.served))),
            supply: Arc::clone(&self.supply),
        });
        let started = Engine::start(
            Arc::clone(&self.folder.database),
            self.shelf.clone(),
            self.folder.keys,
            settings,
            self.runtime.handle().clone(),
        );
        self.engine = Some(started.unwrap());
    }

    fn stop(&mut self) {
        if let Some(engine) = self.engine.take() {
            engine.stop();
        }
    }

    fn engine(&self) -> &Engine {
        self.engine.as_ref().unwrap()
    }

    fn feed(&mut self, items: Vec<DeltaItem>) {
        self.folder.feed(items);
        self.engine().tree_changed();
    }

    fn wish(&self, name: &str, wish: Wish) {
        let mut store = self.folder.database.store();
        store.wish(self.folder.keys.1, &[id(name)], wish).unwrap();
        drop(store);
        self.engine().look();
    }

    /// Reads a file as a program does.
    fn read(&self, name: &str) -> io::Result<Vec<u8>> {
        fs::read(self.place.join(name))
    }

    fn state(&self, name: &str) -> Option<State> {
        FromTheDrive(Arc::clone(&self.supply)).state(Path::new(name))
    }

    /// Waits until a plan was carried out that knew everything there is now: a new file of the drive is shown.
    fn goes_round(&mut self, name: &str) {
        self.shelf.put(name, b"another");
        self.feed(self.shelf.entries());
        soon("a new file is shown", || {
            self.folder.is_online(name, b"another")
        });
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.stop();
        self.served.stop();
        let done = unmount(&self.place);
        // So that the temporary folder can be deleted.
        let _ = fs::set_permissions(&self.place, fs::Permissions::from_mode(0o700));
        if !thread::panicking() {
            done.unwrap();
        }
    }
}

fn bytes(length: usize) -> Vec<u8> {
    (0..=250).cycle().take(length).collect()
}

const ONLINE: State = State {
    place: Place::Online,
    keep: Keep::No,
};

#[test]
fn a_file_is_here_once_a_program_opened_it() {
    let film = bytes(300_000);
    let Some(world) = world(&[("film", &film), ("empty", b"")]) else {
        return;
    };
    let shown = fs::metadata(world.place.join("film")).unwrap();
    assert_eq!((shown.len(), shown.mtime()), (300_000, THEN));
    soon("the state is told", || world.state("film") == Some(ONLINE));
    assert_eq!(world.shelf.fetches(), 0);

    assert_eq!(world.read("film").unwrap(), film);
    soon("it is recorded", || world.folder.is_here("film", &film));
    let here = fs::metadata(world.folder.storage.join("film")).unwrap();
    assert_eq!(here.mtime(), THEN);
    soon("the state is told", || {
        world
            .state("film")
            .is_some_and(|now| now.place == Place::Here)
    });
    assert_eq!(world.read("film").unwrap(), film);
    assert_eq!(world.shelf.fetches(), 1);

    // For nothing the drive is not asked.
    assert_eq!(world.read("empty").unwrap(), b"");
    soon("it is recorded", || world.folder.is_here("empty", b""));
    assert_eq!(world.shelf.fetches(), 1);
}

#[test]
fn a_program_is_told_at_once_that_the_drive_is_away() {
    let Some(world) = world(&[("a", b"first")]) else {
        return;
    };
    world.shelf.0.is_away.store(true, Ordering::SeqCst);
    let said = world.read("a").unwrap_err().raw_os_error();
    assert_eq!(said, Some(Errno::NETUNREACH.raw_os_error()));
    assert!(world.folder.is_online("a", b"first"));
    world.shelf.0.is_away.store(false, Ordering::SeqCst);
    assert_eq!(world.read("a").unwrap(), b"first");
}

#[test]
fn a_file_is_fetched_and_its_space_given_back_as_the_user_wishes() {
    let film = bytes(50_000);
    let Some(world) = world(&[("film", &film), ("fixed", b"read only")]) else {
        return;
    };
    for name in ["film", "fixed"] {
        world.wish(name, Wish::Fetch);
    }
    soon("they are here", || {
        world.folder.is_here("film", &film) && world.folder.is_here("fixed", b"read only")
    });
    assert_eq!(world.shelf.fetches(), 2);

    // To hold this one its permissions are changed for a moment, which is no change of the file.
    let fixed = world.folder.storage.join("fixed");
    fs::set_permissions(&fixed, fs::Permissions::from_mode(0o444)).unwrap();
    for name in ["film", "fixed"] {
        world.wish(name, Wish::Free);
    }
    soon("their space is given back", || {
        world.folder.is_online("film", &film) && world.folder.is_online("fixed", b"read only")
    });
    let mode = fs::metadata(&fixed).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o444);
    assert_eq!(world.read("film").unwrap(), film);
    assert_eq!(world.read("fixed").unwrap(), b"read only");
}

/// A program edits files that are here, and before the engine has noticed their space is wanted back. One edit shows, one has
/// the size and the time of before, and one of these is in a file that was made read-only since, of which only its content
/// tells.
#[test]
fn an_edited_file_whose_space_is_wanted_keeps_its_bytes() {
    let names = ["shows", "hidden", "fixed"];
    let (first, mine) = (b"the drive's", b"the user's!");
    let Some(world) = world(&names.map(|name| (name, &first[..]))) else {
        return;
    };
    for name in names {
        world.wish(name, Wish::Fetch);
    }
    soon("they are here", || {
        names.iter().all(|name| world.folder.is_here(name, first))
    });
    for name in names {
        let mut open = OpenOptions::new();
        let file = open.write(true).open(world.place.join(name)).unwrap();
        file.write_all_at(mine, 0).unwrap();
        if name != "shows" {
            let then = Duration::from_secs(THEN.unsigned_abs());
            file.set_modified(std::time::UNIX_EPOCH + then).unwrap();
        }
    }
    let fixed = world.folder.storage.join("fixed");
    fs::set_permissions(&fixed, fs::Permissions::from_mode(0o444)).unwrap();
    for name in names {
        world.wish(name, Wish::Free);
    }
    soon("nothing is wanted any more", || {
        world.engine().retry();
        let store = world.folder.database.store();
        store.wishes(world.folder.keys.1).unwrap().is_empty()
    });
    for name in names {
        assert_eq!(world.folder.marked(name), Marked::No, "{name}");
        assert_eq!(world.read(name).unwrap(), mine, "{name}");
    }
    assert_eq!(world.shelf.fetches(), names.len());
}

#[test]
fn a_file_that_a_program_has_open_keeps_its_content() {
    let Some(world) = world(&[("a", b"first")]) else {
        return;
    };
    let open = File::open(world.place.join("a")).unwrap();
    soon("it is recorded", || world.folder.is_here("a", b"first"));
    world.wish("a", Wish::Free);
    soon("it is said", || {
        let view = world.engine().view();
        let view = view.borrow();
        view.issues.iter().any(|issue| issue.group == Group::InUse)
    });
    assert!(world.folder.is_here("a", b"first"));
    let mut buffer = [0; 5];
    open.read_exact_at(&mut buffer, 0).unwrap();
    assert_eq!(&buffer, b"first");
    drop(open);
    soon("its space is given back", || {
        world.engine().retry();
        world.folder.is_online("a", b"first")
    });
}

#[test]
fn what_changes_on_the_drive_changes_here() {
    let Some(mut world) = world(&[("a", b"first"), ("b", b"one"), ("c", b"two")]) else {
        return;
    };
    world.shelf.put("a", b"the second");
    world.shelf.files().remove("b");
    let mut items = world.shelf.entries();
    items.push(DeltaItem::Deleted(Tombstone {
        id: id("b"),
        parent: Some(id(TOP)),
        name: None,
        kind: None,
    }));
    world.feed(items);
    soon("the new version is shown", || {
        world.folder.is_online("a", b"the second")
    });
    soon("the deleted file is gone", || {
        !world.folder.storage.join("b").exists() && !world.folder.is_in_base("b")
    });
    assert_eq!(world.shelf.fetches(), 0);
    assert!(!world.place.join("b").exists());
    assert_eq!(fs::metadata(world.place.join("a")).unwrap().len(), 10);
    assert_eq!(world.read("a").unwrap(), b"the second");
    assert!(world.folder.is_online("c", b"two"));
}

#[test]
fn a_file_that_a_program_cuts_is_its_own() {
    let Some(mut world) = world(&[("a", b"first")]) else {
        return;
    };
    let mut open = OpenOptions::new();
    let mut file = (open.write(true).truncate(true))
        .open(world.place.join("a"))
        .unwrap();
    // Written down before the program goes on.
    assert_eq!(world.folder.online("a"), None);
    file.write_all(b"mine").unwrap();
    drop(file);
    world.goes_round("new");
    assert_eq!(world.read("a").unwrap(), b"mine");
    assert_eq!(world.folder.marked("a"), Marked::No);
    assert_eq!(world.shelf.fetches(), 0);
}

#[test]
fn a_mark_that_was_lost_is_put_back() {
    let Some(mut world) = world(&[("a", b"first")]) else {
        return;
    };
    world.stop();
    // Without an engine nothing is known, and nothing is changed.
    assert!(world.read("a").is_err());
    assert!(strip(File::open(world.folder.storage.join("a")).unwrap()).unwrap());
    assert_eq!(world.folder.marked("a"), Marked::No);
    world.start();
    soon("it has its mark again", || {
        world.folder.is_online("a", b"first")
    });
    assert_eq!(world.read("a").unwrap(), b"first");
}

/// A mount of `folder` without an engine.
struct Bare {
    folder: Folder,
    place: PathBuf,
    mounted: Mounted,
}

fn bare() -> Option<Bare> {
    if !is_possible() {
        return None;
    }
    let folder = Folder::new();
    let place = folder.dir.path().canonicalize().unwrap().join("One Drive");
    prepare(&place, "It isn't running.").unwrap();
    let served = serve(
        mount(&place).unwrap(),
        Storage::open(&folder.storage).unwrap(),
        Arc::new(FromTheDrive(Supply::new())),
        Callers::default(),
        |ended| ended.unwrap(),
    );
    Some(Bare {
        folder,
        place,
        mounted: Mounted(Arc::new(served.unwrap())),
    })
}

impl Drop for Bare {
    fn drop(&mut self) {
        self.mounted.0.stop();
        let done = unmount(&self.place);
        let _ = fs::set_permissions(&self.place, fs::Permissions::from_mode(0o700));
        if !thread::panicking() {
            done.unwrap();
        }
    }
}

fn shows(version: &str, size: u64) -> Shows {
    Shows {
        mark: OnlineMark {
            id: RemoteId::new("item"),
            version: Version::new(version),
        },
        size,
        modified: Timestamp::new(THEN, 0).unwrap(),
    }
}

/// The file `name` in the folder.
fn rel(name: &str) -> RelPath {
    RelPath::root().join(&Name::from_disk(name).unwrap())
}

fn state_of(root: &SyncRoot, path: &str) -> FileState {
    *root.look(&rel(path)).unwrap().unwrap().as_file().unwrap()
}

impl Bare {
    fn make(&self, root: &SyncRoot, name: &str, shows: &Shows) -> Result<(), DiskError> {
        let (temp, top) = (TempName::new().unwrap(), RelPath::root());
        let name = root.new_name(&top, name).unwrap();
        self.mounted.create(root, (&top, &name), temp, shows)
    }
}

#[test]
fn an_online_only_file_never_takes_the_place_of_another() {
    let Some(at) = bare() else { return };
    let root = at.folder.root();
    fs::write(at.folder.storage.join("a"), "mine").unwrap();
    let refused = at.make(&root, "a", &shows("v1", 7));
    assert!(matches!(refused, Err(DiskError::Occupied)));
    assert_eq!(fs::read(at.folder.storage.join("a")).unwrap(), b"mine");
    at.make(&root, "b", &shows("v1", 7)).unwrap();
    let state = state_of(&root, "b");
    assert_eq!((state.size, state.mtime.sec()), (0, THEN));
    let marking = at.mounted.mark(&root, &rel("b"), &state).unwrap();
    assert_eq!(marking, Marking::OnlineOnly(shows("v1", 7).mark));
    // Of an item no attribute can name nothing is made.
    assert!(at.make(&root, "c", &shows("", 7)).is_err());
    assert!(!at.folder.storage.join("c").exists());
}

#[test]
fn a_mark_that_says_nothing_is_not_taken_for_none() {
    let Some(at) = bare() else { return };
    let root = at.folder.root();
    let path = at.folder.storage.join("a");
    fs::write(&path, "mine").unwrap();
    let state = state_of(&root, "a");
    let mark = |state: &FileState| at.mounted.mark(&root, &rel("a"), state);
    assert_eq!(mark(&state).unwrap(), Marking::No);
    let file = File::open(&path).unwrap();
    rustix::fs::fsetxattr(&file, ATTRIBUTE, b"nonsense", XattrFlags::empty()).unwrap();
    // It is not the file any more that was seen.
    assert!(mark(&state).is_err());
    assert_eq!(mark(&state_of(&root, "a")).unwrap(), Marking::Unknown);
    let gone = at.mounted.mark(&root, &rel("b"), &state);
    assert!(matches!(gone, Err(DiskError::NotFound)));
}

#[test]
fn a_held_file_is_changed_only_from_what_the_caller_says_it_is() {
    let Some(at) = bare() else { return };
    let root = at.folder.root();
    let path = at.folder.storage.join("a");
    // Another test may start a program at this moment, which has every open file too until it runs.
    let take = |purpose| {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            match at.mounted.hold(&root, &rel("a"), purpose) {
                Err(NotHeld::InUse) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                held => return held.unwrap(),
            }
        }
    };
    let changed = |done| matches!(done, Err(NotDone::Changed));
    let (first, second) = (shows("v1", 4), shows("v2", 9));

    fs::write(&path, "mine").unwrap();
    let state = state_of(&root, "a");
    {
        let held = take(HeldFor::Freeing);
        assert!(held.is_as(&state).unwrap() && !held.is_empty().unwrap());
        // It has a content: it can neither be marked as if it had lost its mark, nor removed.
        assert!(changed(held.stand_for(None, &first)));
        assert!(changed(held.stand_for(Some(&first.mark), &second)));
        assert!(changed(held.remove(&first.mark)));
        // Not with the size of another content either.
        assert!(changed(held.free(&state, &second)));
        let other = FileState { size: 5, ..state };
        assert!(!held.is_as(&other).unwrap());
        assert!(changed(held.free(&other, &first)));
        let mut buffer = [0; 9];
        assert_eq!(held.read_at(&mut buffer, 1).unwrap(), 3);
        assert_eq!(&buffer[..3], b"ine");
        held.free(&state, &first).unwrap();
        assert!(held.is_empty().unwrap());
        assert_eq!(
            held.marking().unwrap(),
            Marking::OnlineOnly(first.mark.clone())
        );
        held.stand_for(Some(&first.mark), &second).unwrap();
    }
    {
        let held = take(HeldFor::Removing);
        assert!(changed(held.remove(&first.mark)));
        held.remove(&second.mark).unwrap();
    }
    assert!(!path.exists());
    let gone = at.mounted.hold(&root, &rel("a"), HeldFor::Removing);
    assert!(matches!(gone, Err(NotHeld::NotThere)));
}

/// To hold a file that its user made read-only it is opened up for a moment. That moves the time no program can set, which
/// tells an edit of any other file.
#[test]
fn only_a_read_only_file_may_have_another_time_of_change() {
    let Some(at) = bare() else { return };
    let root = at.folder.root();
    let take = |name| {
        at.mounted
            .hold(&root, &rel(name), HeldFor::Freeing)
            .unwrap()
    };

    let fixed = at.folder.storage.join("fixed");
    fs::write(&fixed, "mine").unwrap();
    fs::set_permissions(&fixed, fs::Permissions::from_mode(0o444)).unwrap();
    let state = state_of(&root, "fixed");
    {
        let held = take("fixed");
        assert!(held.is_as(&state).unwrap());
        held.free(&state, &shows("v1", 4)).unwrap();
    }
    let marking = at
        .mounted
        .mark(&root, &rel("fixed"), &state_of(&root, "fixed"));
    assert_eq!(marking.unwrap(), Marking::OnlineOnly(shows("v1", 4).mark));
    let mode = fs::metadata(&fixed).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o444);

    let path = at.folder.storage.join("a");
    fs::write(&path, "mine").unwrap();
    let state = state_of(&root, "a");
    // Two changes in one moment may have the same time.
    thread::sleep(Duration::from_millis(50));
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    let mut open = OpenOptions::new();
    let file = open.write(true).open(&path).unwrap();
    file.write_all_at(b"ours", 0).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    let now = state_of(&root, "a");
    assert_eq!((now.size, now.mtime), (state.size, state.mtime));
    assert!(!take("a").is_as(&state).unwrap());
    assert!(take("a").is_as(&now).unwrap());
}

#[test]
fn a_file_with_several_names_keeps_its_content() {
    let Some(at) = bare() else { return };
    let root = at.folder.root();
    let path = at.folder.storage.join("a");
    fs::write(&path, "mine").unwrap();
    fs::hard_link(&path, at.folder.storage.join("b")).unwrap();
    let state = state_of(&root, "a");
    let held = at.mounted.hold(&root, &rel("a"), HeldFor::Freeing);
    let done = held.unwrap().free(&state, &shows("v1", 4));
    assert!(matches!(done, Err(NotDone::SeveralNames)));
    assert_eq!(fs::read(&path).unwrap(), b"mine");
    assert_eq!(at.folder.marked("a"), Marked::No);
}

#[test]
fn every_reason_arrives_as_what_it_is() {
    let both_ways = [
        (NoContent::Offline, FetchFailed::Offline),
        (NoContent::NoRoom, FetchFailed::NoRoom),
        (NoContent::NotAllowed, FetchFailed::NotAllowed),
        (NoContent::Changed, FetchFailed::Changed),
        (NoContent::NotTheFile, FetchFailed::Incomplete),
        (NoContent::Disk, FetchFailed::Disk),
        (NoContent::Stopped, FetchFailed::Stopped),
        (NoContent::Failed, FetchFailed::Failed),
    ];
    for (ours, theirs) in both_ways {
        assert_eq!(fetch_failed(ours), theirs);
        assert_eq!(no_content(theirs), ours);
    }
    assert_eq!(no_content(FetchFailed::Silent), NoContent::Offline);
    assert_eq!(no_content(FetchFailed::Interrupted), NoContent::Stopped);
}

#[test]
fn a_full_disk_is_told_from_a_forbidden_file() {
    let said = |errno: Errno| on_disk("try it", errno.into());
    assert!(matches!(said(Errno::NOSPC), DiskError::NoSpace));
    assert!(matches!(said(Errno::DQUOT), DiskError::NoSpace));
    assert!(matches!(said(Errno::ACCESS), DiskError::Denied { .. }));
    assert!(matches!(said(Errno::ROFS), DiskError::ReadOnly));
    assert!(matches!(said(Errno::NOENT), DiskError::NotFound));
    assert!(matches!(said(Errno::IO), DiskError::Io { .. }));
}

proptest! {
    #[test]
    fn a_mark_says_what_the_engine_said(
        item in "[!-~]{1,40}",
        version in "[ -~]{1,60}",
        size in 0..=i64::MAX as u64,
        sec: i64,
        nsec in 0..1_000_000_000_u32,
    ) {
        let shows = Shows {
            mark: OnlineMark { id: RemoteId::new(&item), version: Version::new(&version) },
            size,
            modified: Timestamp::new(sec, nsec).unwrap(),
        };
        let mark = mark_for(&shows).unwrap();
        prop_assert_eq!(version_of(&mark), shows.mark);
        prop_assert_eq!(mark.size(), size);
        prop_assert_eq!(timestamp(mark.modified()), Some(shows.modified));
    }
}
