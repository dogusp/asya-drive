//! Files on demand with Windows itself. Each test has a folder of its own in the user's profile, registered under a test's
//! name; both are gone at the end, also after a panic.
//!
//! This process never fetches by reading (`CF_CONNECT_FLAG_BLOCK_SELF_IMPLICIT_HYDRATION`), so what a program does is done by
//! this program once more, as [`child`].

#![cfg(windows)]
#![allow(unsafe_code, reason = "a program that maps a file, as an editor may")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::print_stdout,
    reason = "integration tests: a panic is how a test fails"
)]

use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{Read as _, Seek as _, SeekFrom, Write as _},
    os::windows::{fs::OpenOptionsExt as _, io::AsRawHandle as _},
    path::{Path, PathBuf},
    process::{Child, Command},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use asya_drive_cloud_files::*;
use asya_drive_local::{Name, Places, RelPath, ScanEvent, Trash, bind, check};
use asya_drive_watch::{Options, Report, Scan, Update, Updates, Watcher};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::Memory::{
        CreateFileMappingW, FILE_MAP_ALL_ACCESS, MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile,
        PAGE_READWRITE, UnmapViewOfFile,
    },
};

const FILE_READ_ATTRIBUTES: u32 = 0x80;
/// Folders open with the first, and a link or a placeholder itself with the second.
const TO_LOOK: u32 = 0x0200_0000 | 0x0020_0000;
const LONG: Duration = Duration::from_secs(60);

// ---- what a program does ----

/// Not a test: this program started once more, as another one. Without its variables it does nothing.
#[test]
fn child() {
    let Ok(what) = std::env::var("ASYA_DRIVE_TEST_CHILD") else {
        return;
    };
    let path = PathBuf::from(std::env::var_os("ASYA_DRIVE_TEST_FILE").unwrap());
    let result = PathBuf::from(std::env::var_os("ASYA_DRIVE_TEST_RESULT").unwrap());
    let said = match what.as_str() {
        "read" => fs::read(&path).map(|content| format!("{} {:x}", content.len(), sum(&content))),
        "append" => OpenOptions::new()
            .append(true)
            .open(&path)
            .and_then(|mut file| file.write_all(b"mine"))
            .map(|()| "done".to_owned()),
        "extend" => OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|mut file| {
                file.seek(SeekFrom::End(0))?;
                file.write_all(b"mine")
            })
            .map(|()| "done".to_owned()),
        "cut" => OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .map(|_| "done".to_owned()),
        // Another program of the user's takes the registration back.
        "unregister" => unregister(&path, ROOT, MayLose::OnlineOnly)
            .map(|()| "done".to_owned())
            .map_err(std::io::Error::other),
        // The first bytes, and the size stays.
        "overwrite" => OpenOptions::new()
            .write(true)
            .open(&path)
            .and_then(|mut file| file.write_all(b"mine"))
            .map(|()| "done".to_owned()),
        "map" => {
            let map = Map::of(&path);
            map.write(0, b"mine");
            Ok("done".to_owned())
        }
        // Goes on writing through a map until its result is taken away; no handle is open.
        "keep mapped" => {
            let map = Map::of(&path);
            map.write(0, b"mine");
            fs::write(&result, "open").unwrap();
            while result.exists() {
                map.write(4, b"more");
                thread::sleep(Duration::from_millis(20));
            }
            return;
        }
        "open" => {
            // Keeps it open until its result is taken away.
            let file = File::open(&path).unwrap();
            fs::write(&result, "open").unwrap();
            while result.exists() {
                thread::sleep(Duration::from_millis(20));
            }
            drop(file);
            return;
        }
        "renew" => {
            renew_for_ever(&path);
            return;
        }
        other => panic!("{other}"),
    };
    let said = said.unwrap_or_else(|error| format!("error {:?}", error.raw_os_error()));
    fs::write(&result, said).unwrap();
}

/// A whole file in the memory of this program, without a handle on it.
struct Map(MEMORY_MAPPED_VIEW_ADDRESS);

impl Map {
    fn of(path: &Path) -> Self {
        let file = OpenOptions::new().read(true).write(true).open(path);
        let file = file.unwrap();
        // SAFETY: the handle is open while it is used, no name and no attributes are given, and both handles are closed once.
        unsafe {
            let section = CreateFileMappingW(
                file.as_raw_handle(),
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                0,
                std::ptr::null(),
            );
            assert!(!section.is_null(), "{}", std::io::Error::last_os_error());
            let view = MapViewOfFile(section, FILE_MAP_ALL_ACCESS, 0, 0, 0);
            assert!(!view.Value.is_null(), "{}", std::io::Error::last_os_error());
            CloseHandle(section);
            Self(view)
        }
    }

    /// The files of the tests are longer than what is written here.
    fn write(&self, at: usize, bytes: &[u8]) {
        // SAFETY: the view has at least as many bytes, and nobody else in this program knows it.
        unsafe {
            let to = self.0.Value.cast::<u8>().add(at);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
        }
    }
}

impl Drop for Map {
    fn drop(&mut self) {
        // SAFETY: the view is this one's, and is used no more.
        unsafe { UnmapViewOfFile(self.0) };
    }
}

fn sum(content: &[u8]) -> u64 {
    content.iter().fold(0xcbf2_9ce4_8422_2325, |sum, byte| {
        (sum ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A program at work, and where it says how it went.
struct Program {
    child: Child,
    result: PathBuf,
}

static NUMBER: AtomicU32 = AtomicU32::new(0);

fn number() -> String {
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    format!("{}-{number}", std::process::id())
}

impl Program {
    fn start(what: &str, path: &Path) -> Self {
        let result = std::env::temp_dir().join(format!("asya-drive-test-{}", number()));
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "child", "--test-threads", "1"])
            .env("ASYA_DRIVE_TEST_CHILD", what)
            .env("ASYA_DRIVE_TEST_FILE", path)
            .env("ASYA_DRIVE_TEST_RESULT", &result)
            .spawn()
            .unwrap();
        Self { child, result }
    }

    fn end(mut self) -> String {
        self.child.wait().unwrap();
        fs::read_to_string(&self.result).unwrap()
    }

    fn wait_until_open(&self) {
        wait_for(|| self.result.exists());
    }
}

impl Drop for Program {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.result);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_for(so: impl Fn() -> bool) {
    let begun = Instant::now();
    while !so() {
        assert!(begun.elapsed() < LONG, "it does not come");
        thread::sleep(Duration::from_millis(20));
    }
}

fn read(path: &Path) -> String {
    Program::start("read", path).end()
}

fn told(content: &[u8]) -> String {
    format!("{} {:x}", content.len(), sum(content))
}

// ---- the drive ----

/// What the drive has, and what the database knows.
#[derive(Default)]
struct Drive {
    contents: Mutex<HashMap<String, Vec<u8>>>,
    known: Mutex<HashMap<u64, Mark>>,
    /// Takes the downloads instead of the drive.
    by_hand: Mutex<Option<mpsc::Sender<(Wanted, Filling)>>>,
    asked: AtomicU32,
}

impl Contents for Drive {
    fn knows(&self, file: u64, mark: &Mark) -> bool {
        self.known.lock().unwrap().get(&file) == Some(mark)
    }

    fn fetch(&self, wanted: Wanted, mut to: Filling) {
        self.asked.fetch_add(1, Ordering::Relaxed);
        if let Some(hand) = &*self.by_hand.lock().unwrap() {
            hand.send((wanted, to)).unwrap();
            return;
        }
        let content = self.contents.lock().unwrap();
        let content = content.get(wanted.mark.version()).cloned();
        thread::spawn(move || {
            to.started();
            let Some(content) = content else {
                return to.fail(FetchFailed::Offline);
            };
            to.write(&content).unwrap();
            to.done().unwrap();
        });
    }
}

/// A folder that is connected.
struct World {
    folder: PathBuf,
    id: &'static str,
    drive: Arc<Drive>,
    connection: Option<Connection>,
    spool: tempfile::TempDir,
}

const ROOT: &str = "test";

fn connect(folder: &Path, spool: &Path, drive: &Arc<Drive>) -> Start {
    connect_as(ROOT, folder, spool, drive)
}

fn connect_as(id: &str, folder: &Path, spool: &Path, drive: &Arc<Drive>) -> Start {
    let root = Root {
        folder,
        id,
        name: "Asya Drive test",
        version: "1",
        icon: None,
    };
    let drive = Arc::clone(drive) as Arc<dyn Contents>;
    Connection::start(&root, spool.to_owned(), drive, || Ok(())).unwrap()
}

impl World {
    fn new() -> Self {
        let profile = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        let folder = profile.join(format!("asya-drive-test-{}", number()));
        fs::create_dir(&folder).unwrap();
        Self::at(folder, ROOT)
    }

    /// For a folder that is there.
    fn at(folder: PathBuf, id: &'static str) -> Self {
        let (spool, drive) = (tempfile::tempdir().unwrap(), Arc::default());
        let start = connect_as(id, &folder, spool.path(), &drive);
        assert!(start.is_new);
        Self {
            folder,
            id,
            drive,
            connection: Some(start.connection),
            spool,
        }
    }

    fn connection(&self) -> &Connection {
        self.connection.as_ref().unwrap()
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.join(name)
    }

    /// Puts a version on the drive, and gives its mark.
    fn version(&self, version: &str, size: usize) -> (Mark, Vec<u8>) {
        let content = content(version, size);
        let mut contents = self.drive.contents.lock().unwrap();
        contents.insert(version.to_owned(), content.clone());
        (mark(version, size), content)
    }

    fn knows(&self, name: &str, mark: &Mark) {
        let file = facts(&open(&self.path(name))).unwrap().file;
        self.drive.known.lock().unwrap().insert(file, mark.clone());
    }

    /// Makes an online-only file.
    fn online(&self, name: &str, version: &str, size: usize) -> (Mark, Vec<u8>) {
        let (mark, content) = self.version(version, size);
        create(&open(&self.folder), OsStr::new(name), &mark).unwrap();
        self.knows(name, &mark);
        (mark, content)
    }

    fn marked(&self, name: &str) -> Marked {
        look(&open(&self.path(name))).unwrap().marked()
    }

    fn hold(&self, name: &str, purpose: Purpose) -> Result<Held<'_>, NotHeld> {
        self.connection().hold(&open(&self.path(name)), purpose)
    }

    fn asked(&self) -> u32 {
        self.drive.asked.load(Ordering::Relaxed)
    }

    fn by_hand(&self) -> mpsc::Receiver<(Wanted, Filling)> {
        let (sender, receiver) = mpsc::channel();
        *self.drive.by_hand.lock().unwrap() = Some(sender);
        receiver
    }
}

impl Drop for World {
    fn drop(&mut self) {
        self.connection = None;
        let mut gone = unregister(&self.folder, self.id, MayLose::OnlineOnly);
        if let Err(NotUnregistered::OnlyHere(path)) = &gone {
            // A test left it so on purpose.
            let _ = fs::remove_file(path);
            gone = unregister(&self.folder, self.id, MayLose::OnlineOnly);
        }
        let _ = fs::remove_dir_all(&self.folder);
        if !thread::panicking() {
            gone.unwrap();
        }
    }
}

fn content(version: &str, size: usize) -> Vec<u8> {
    let seed = sum(version.as_bytes()) as usize;
    (0..size)
        .map(|at| (at / 4096 + at + seed) as u8 | 1)
        .collect()
}

fn mark(version: &str, size: usize) -> Mark {
    let modified = Moment {
        seconds: 1_600_000_000,
        nanos: 123_456_700,
    };
    Mark::new("item", version, size as u64, modified).unwrap()
}

/// As `asya-drive-local` opens an item: only to look, and itself.
fn open(path: &Path) -> File {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(TO_LOOK)
        .open(path)
        .unwrap()
}

const SIZE: usize = 3 * 1024 * 1024 + 77;

// ---- the tests ----

#[test]
fn a_program_that_opens_a_file_gets_all_of_it() {
    let world = World::new();
    let (mark, content) = world.online("a.bin", "one", SIZE);
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(mark.clone()));
    let about = fs::metadata(world.path("a.bin")).unwrap();
    assert_eq!(about.len(), SIZE as u64);
    let shown = facts(&open(&world.path("a.bin"))).unwrap();
    assert_eq!(shown.modified, mark.modified());
    // To list the folder and to look at the file is no use of it.
    assert_eq!(fs::read_dir(&world.folder).unwrap().count(), 1);
    assert_eq!(world.asked(), 0);

    assert_eq!(read(&world.path("a.bin")), told(&content));
    assert_eq!(world.asked(), 1);
    let seen = look(&open(&world.path("a.bin"))).unwrap();
    assert_eq!(seen.marked(), Marked::No);
    assert!(seen.is_in_sync);
    let then = facts(&open(&world.path("a.bin"))).unwrap();
    assert_eq!((then.file, then.modified), (shown.file, shown.modified));
    // Now it is an ordinary one.
    assert_eq!(read(&world.path("a.bin")), told(&content));
    assert_eq!(world.asked(), 1);
}

#[test]
fn sizes_around_a_page_and_a_piece_come_whole() {
    let world = World::new();
    for size in [1, 4095, 4096, 4097, 1024 * 1024, 1024 * 1024 + 1] {
        let name = format!("{size}.bin");
        let (_, content) = world.online(&name, &name, size);
        assert_eq!(read(&world.path(&name)), told(&content), "{size}");
        assert_eq!(world.marked(&name), Marked::No);
    }
}

#[test]
fn nothing_is_made_over_anything() {
    let world = World::new();
    fs::write(world.path("a"), "the user's").unwrap();
    fs::create_dir(world.path("b")).unwrap();
    let (one, _) = world.online("c", "one", 10);
    let (two, _) = world.version("two", 20);
    for name in ["a", "A", "b", "c"] {
        let made = create(&open(&world.folder), OsStr::new(name), &two);
        assert!(matches!(made, Err(NotMade::Occupied)), "{name}: {made:?}");
    }
    assert_eq!(fs::read(world.path("a")).unwrap(), b"the user's");
    assert_eq!(world.marked("c"), Marked::OnlineOnly(one));
}

#[test]
fn a_path_longer_than_programs_like_is_no_different() {
    let world = World::new();
    let mut deep = PathBuf::from(format!(r"\\?\{}", world.folder.display()));
    for _ in 0..3 {
        deep.push("d".repeat(120));
        fs::create_dir(&deep).unwrap();
    }
    let (mark, content) = world.version("one", SIZE);
    create(&open(&deep), OsStr::new("a.bin"), &mark).unwrap();
    let path = deep.join("a.bin");
    let file = facts(&open(&path)).unwrap().file;
    world.drive.known.lock().unwrap().insert(file, mark.clone());
    assert_eq!(
        look(&open(&path)).unwrap().marked(),
        Marked::OnlineOnly(mark)
    );
    assert_eq!(read(&path), told(&content));
}

#[test]
fn a_fetch_that_fails_is_an_error_and_the_file_is_as_before() {
    let world = World::new();
    let (mark, _) = world.online("a.bin", "one", SIZE);
    world.drive.contents.lock().unwrap().clear();
    assert!(read(&world.path("a.bin")).starts_with("error"));
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(mark.clone()));
    let (sender, told) = mpsc::channel();
    world
        .connection()
        .fetch(&open(&world.path("a.bin")), move |came| {
            sender.send(came).unwrap();
        });
    assert_eq!(told.recv_timeout(LONG).unwrap(), Err(FetchFailed::Offline));
    // One the database does not know is not even asked for.
    world.drive.known.lock().unwrap().clear();
    let asked = world.asked();
    assert!(read(&world.path("a.bin")).starts_with("error"));
    assert_eq!(world.asked(), asked);
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(mark));
}

#[test]
fn the_engine_fetches_as_a_program_does() {
    let world = World::new();
    let fetch = |name: &str| {
        let (sender, told) = mpsc::channel();
        world
            .connection()
            .fetch(&open(&world.path(name)), move |came| {
                sender.send(came).unwrap();
            });
        told.recv_timeout(LONG).unwrap()
    };
    let (_, content) = world.online("a.bin", "one", SIZE);
    fetch("a.bin").unwrap();
    assert_eq!(fs::read(world.path("a.bin")).unwrap(), content);
    fetch("a.bin").unwrap();
    assert_eq!(world.asked(), 1);
    let (empty, _) = world.online("empty", "empty", 0);
    assert_eq!(world.marked("empty"), Marked::OnlineOnly(empty));
    fetch("empty").unwrap();
    assert_eq!(world.marked("empty"), Marked::No);
}

#[test]
fn a_program_reads_while_the_file_comes_slowly() {
    let world = World::new();
    let hand = world.by_hand();
    let (_, content) = world.online("a.bin", "one", SIZE);
    let program = Program::start("read", &world.path("a.bin"));
    let (wanted, mut to) = hand.recv_timeout(LONG).unwrap();
    assert_eq!(wanted.mark.version(), "one");
    assert!(wanted.program.is_some(), "who asks is not known");
    let path = wanted.path.unwrap();
    assert!(path.ends_with("a.bin"), "{}", path.display());
    to.started();
    to.write(&content[..SIZE / 2]).unwrap();
    // Longer than Windows waits for one that says nothing.
    let begun = Instant::now();
    while begun.elapsed() < Duration::from_secs(75) {
        thread::sleep(Duration::from_secs(5));
        to.started();
        assert!(!to.is_stopped(), "Windows gave up");
    }
    assert_eq!(look(&open(&world.path("a.bin"))).unwrap().on_disk, 0);
    to.write(&content[SIZE / 2..]).unwrap();
    to.done().unwrap();
    assert_eq!(program.end(), told(&content));
}

#[test]
fn two_programs_wait_for_one_download_and_one_that_goes_takes_nothing() {
    let world = World::new();
    let hand = world.by_hand();
    let (_, content) = world.online("a.bin", "one", SIZE);
    let first = Program::start("read", &world.path("a.bin"));
    let (_, mut to) = hand.recv_timeout(LONG).unwrap();
    let second = Program::start("read", &world.path("a.bin"));
    thread::sleep(Duration::from_secs(2));
    assert!(hand.try_recv().is_err(), "it was asked for twice");
    drop(first);
    thread::sleep(Duration::from_secs(2));
    // Should Windows end the question with the program that asked it, the other's comes anew.
    if to.is_stopped() {
        to = hand.recv_timeout(LONG).unwrap().1;
    }
    to.write(&content).unwrap();
    to.done().unwrap();
    assert_eq!(second.end(), told(&content));
}

#[test]
fn a_program_that_is_killed_ends_its_download() {
    let world = World::new();
    let hand = world.by_hand();
    let (mark, _) = world.online("a.bin", "one", SIZE);
    let program = Program::start("read", &world.path("a.bin"));
    let (_, to) = hand.recv_timeout(LONG).unwrap();
    drop(program);
    wait_for(|| to.is_stopped());
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(mark));
}

#[test]
fn an_edit_is_an_edit_and_is_never_freed() {
    let world = World::new();
    let (mark, mut content) = world.online("a.bin", "one", SIZE);
    // It gets the content first.
    assert_eq!(Program::start("extend", &world.path("a.bin")).end(), "done");
    content.extend_from_slice(b"mine");
    let seen = look(&open(&world.path("a.bin"))).unwrap();
    assert_eq!(seen.marked(), Marked::No);
    assert!(!seen.is_in_sync);
    let held = world.hold("a.bin", Purpose::Free).unwrap();
    let then = held.facts().unwrap();
    assert!(matches!(held.free(&mark, &then), Err(NotDone::Changed)));
    drop(held);
    assert_eq!(fs::read(world.path("a.bin")).unwrap(), content);
}

/// A program that opened a long online-only file only to write at its end gets an error from Windows itself the first time
/// (`ERROR_NO_SYSTEM_RESOURCES`, seen on Windows Server 2025), after all of the content has come. Nothing is lost by it, and the
/// next time it works.
#[test]
fn a_file_opened_only_to_append_has_its_content_afterwards() {
    let world = World::new();
    let (_, mut content) = world.online("a.bin", "one", SIZE);
    let first = Program::start("append", &world.path("a.bin")).end();
    if first == "done" {
        content.extend_from_slice(b"mine");
    } else {
        assert_eq!(first, "error Some(1450)");
    }
    assert_eq!(world.marked("a.bin"), Marked::No);
    assert_eq!(fs::read(world.path("a.bin")).unwrap(), content);
    assert_eq!(Program::start("append", &world.path("a.bin")).end(), "done");
    content.extend_from_slice(b"mine");
    assert_eq!(fs::read(world.path("a.bin")).unwrap(), content);
}

/// What is in a file that was empty on the drive is the user's from its first byte, and an empty one that came is an ordinary
/// file.
#[test]
fn an_empty_file_that_is_written_to_is_its_users() {
    let world = World::new();
    for what in ["append", "overwrite"] {
        world.online(what, "empty", 0);
        assert_eq!(Program::start(what, &world.path(what)).end(), "done");
        let seen = look(&open(&world.path(what))).unwrap();
        assert_eq!(seen.marked(), Marked::No);
        assert!(!seen.is_in_sync, "{seen:?}");
        assert_eq!(fs::read(world.path(what)).unwrap(), b"mine");
    }
}

#[test]
fn a_file_that_a_program_cuts_is_its_own() {
    let world = World::new();
    world.online("a.bin", "one", SIZE);
    assert_eq!(Program::start("cut", &world.path("a.bin")).end(), "done");
    assert_eq!(world.marked("a.bin"), Marked::No);
    assert_eq!(facts(&open(&world.path("a.bin"))).unwrap().size, 0);
}

fn free(world: &World, name: &str, mark: &Mark) -> Result<(), NotDone> {
    let held = world.hold(name, Purpose::Free).unwrap();
    let then = held.facts().unwrap();
    held.free(mark, &then)
}

#[test]
fn a_file_is_freed_and_comes_again() {
    let world = World::new();
    let (mark, content) = world.version("one", SIZE);
    // One that never was a placeholder, and that its user closed to writing.
    fs::write(world.path("a.bin"), &content).unwrap();
    let mut closed = fs::metadata(world.path("a.bin")).unwrap().permissions();
    closed.set_readonly(true);
    fs::set_permissions(world.path("a.bin"), closed).unwrap();
    let before = facts(&open(&world.path("a.bin"))).unwrap();
    {
        let held = world.hold("a.bin", Purpose::Free).unwrap();
        let mut piece = [0; 100];
        assert_eq!(held.read_at(&mut piece, 5).unwrap(), 100);
        assert_eq!(piece, content[5..105]);
        held.free(&mark, &before).unwrap();
        assert!(held.read_at(&mut piece, 5).is_err());
        // A program that comes meanwhile is told so, and fetches nothing.
        assert_eq!(read(&world.path("a.bin")), "error Some(32)");
    }
    assert_eq!(world.asked(), 0);
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(mark.clone()));
    let recalled = || is_recalled(&fs::symlink_metadata(world.path("a.bin")).unwrap());
    assert!(recalled());
    let after = fs::metadata(world.path("a.bin")).unwrap();
    assert!(after.permissions().readonly());
    assert_eq!(
        facts(&open(&world.path("a.bin"))).unwrap().file,
        before.file
    );
    world.knows("a.bin", &mark);
    assert_eq!(read(&world.path("a.bin")), told(&content));
    // Its content is here again, and it shows that at once.
    assert!(!recalled());
}

#[test]
fn a_file_in_use_or_with_two_names_or_to_be_kept_is_not_freed() {
    let world = World::new();
    let (mark, content) = world.version("one", SIZE);
    for name in ["open", "linked", "kept"] {
        fs::write(world.path(name), &content).unwrap();
    }
    let program = Program::start("open", &world.path("open"));
    program.wait_until_open();
    for purpose in [Purpose::Free, Purpose::Renew, Purpose::Remove] {
        let held = world.hold("open", purpose);
        assert!(matches!(held, Err(NotHeld::InUse)), "{held:?}");
    }
    drop(program);
    free(&world, "open", &mark).unwrap();

    fs::hard_link(world.path("linked"), world.path("other")).unwrap();
    let freed = free(&world, "linked", &mark);
    assert!(matches!(freed, Err(NotDone::SeveralNames)), "{freed:?}");
    assert_eq!(fs::read(world.path("other")).unwrap(), content);

    {
        let held = world.hold("kept", Purpose::Free).unwrap();
        let then = held.facts().unwrap();
        held.settle(&mark, &then).unwrap();
        assert!(held.look().unwrap().is_in_sync);
    }
    set_pin(&open(&world.path("kept")), Pin::Keep, false).unwrap();
    assert_eq!(pin(&open(&world.path("kept"))).unwrap(), Pin::Keep);
    let freed = free(&world, "kept", &mark);
    assert!(matches!(freed, Err(NotDone::Changed)), "{freed:?}");
    assert_eq!(fs::read(world.path("kept")).unwrap(), content);
}

#[test]
fn a_file_that_changed_since_it_was_read_keeps_its_content() {
    let world = World::new();
    let (mark, content) = world.version("one", SIZE);
    fs::write(world.path("a.bin"), &content).unwrap();
    let then = facts(&open(&world.path("a.bin"))).unwrap();
    let mut other = content.clone();
    other[7] ^= 0xFF;
    fs::write(world.path("a.bin"), &other).unwrap();
    let held = world.hold("a.bin", Purpose::Free).unwrap();
    assert!(matches!(held.free(&mark, &then), Err(NotDone::Changed)));
    drop(held);
    assert_eq!(fs::read(world.path("a.bin")).unwrap(), other);
}

#[test]
fn a_file_stands_for_another_version_and_never_for_a_mixture() {
    let world = World::new();
    let (mut old, _) = world.online("a.bin", "one", SIZE);
    // Longer, shorter, to nothing, and from nothing.
    for (version, size) in [
        ("two", 2 * SIZE),
        ("three", 10),
        ("four", 0),
        ("five", SIZE),
    ] {
        let (new, content) = world.version(version, size);
        let held = world.hold("a.bin", Purpose::Renew).unwrap();
        held.renew(&old, &new).unwrap();
        assert!(matches!(held.renew(&old, &new), Err(NotDone::Changed)));
        drop(held);
        assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(new.clone()));
        let shown = facts(&open(&world.path("a.bin"))).unwrap();
        assert_eq!((shown.size, shown.modified), (size as u64, new.modified()));
        world.knows("a.bin", &new);
        if size == SIZE {
            assert_eq!(read(&world.path("a.bin")), told(&content));
        }
        old = new;
    }
    assert_eq!(world.asked(), 1);
}

#[test]
fn a_kept_file_gets_its_next_version_and_stays_kept() {
    let world = World::new();
    let (old, _) = world.online("a.bin", "one", SIZE);
    let (new, _) = world.version("two", SIZE + 1);
    set_pin(&open(&world.path("a.bin")), Pin::Keep, false).unwrap();
    let held = world.hold("a.bin", Purpose::Renew).unwrap();
    held.renew(&old, &new).unwrap();
    drop(held);
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(new));
    assert_eq!(pin(&open(&world.path("a.bin"))).unwrap(), Pin::Keep);
}

#[test]
fn a_new_version_ends_the_download_of_the_old_one() {
    let world = World::new();
    let hand = world.by_hand();
    let (old, content) = world.online("a.bin", "one", SIZE);
    let program = Program::start("read", &world.path("a.bin"));
    let (_, mut to) = hand.recv_timeout(LONG).unwrap();
    // To free it is refused as long as somebody waits for it.
    let held = world.hold("a.bin", Purpose::Free);
    assert!(matches!(held, Err(NotHeld::InUse)), "{held:?}");
    let begun = Instant::now();
    let held = loop {
        match world.hold("a.bin", Purpose::Renew) {
            Ok(held) => break held,
            // The program still has it open.
            Err(NotHeld::InUse) => assert!(begun.elapsed() < LONG),
            Err(why) => panic!("{why:?}"),
        }
        thread::sleep(Duration::from_millis(50));
    };
    let (new, _) = world.version("two", SIZE);
    held.renew(&old, &new).unwrap();
    drop(held);
    assert_eq!(to.write(&content), Err(FetchFailed::Stopped));
    assert!(to.done().is_err());
    assert!(program.end().starts_with("error"));
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(new));
}

#[test]
fn an_online_only_file_is_removed_and_nothing_else() {
    let world = World::new();
    let (mark, content) = world.online("a.bin", "one", SIZE);
    let (other, _) = world.version("two", SIZE);
    {
        let held = world.hold("a.bin", Purpose::Remove).unwrap();
        assert!(matches!(held.remove(&other), Err(NotDone::Changed)));
        held.remove(&mark).unwrap();
    }
    assert!(!world.path("a.bin").exists());
    world.online("b.bin", "one", SIZE);
    assert_eq!(read(&world.path("b.bin")), told(&content));
    let held = world.hold("b.bin", Purpose::Remove).unwrap();
    assert!(matches!(held.remove(&mark), Err(NotDone::Changed)));
}

#[test]
fn without_the_service_programs_get_an_error_and_nothing_is_lost() {
    let mut world = World::new();
    let (mark, content) = world.online("a.bin", "one", SIZE);
    world.online("b.bin", "two", 100);
    read(&world.path("b.bin"));
    fs::write(world.path("mine"), "mine").unwrap();
    world.connection = None;
    assert!(read(&world.path("a.bin")).starts_with("error"));
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(mark.clone()));
    assert_eq!(read(&world.path("b.bin")).split(' ').next(), Some("100"));

    let still = unregister(&world.folder, ROOT, MayLose::Nothing);
    assert!(
        matches!(still, Err(NotUnregistered::StillOnline(1))),
        "{still:?}"
    );
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(mark));
    let other = unregister(&world.folder, "another", MayLose::OnlineOnly);
    assert!(matches!(other, Err(NotUnregistered::NotOurs)), "{other:?}");

    // It goes on where it was.
    let start = connect(&world.folder, world.spool.path(), &world.drive);
    assert!(!start.is_new);
    world.connection = Some(start.connection);
    assert_eq!(read(&world.path("a.bin")), told(&content));

    world.online("c.bin", "three", 100);
    world.connection = None;
    unregister(&world.folder, ROOT, MayLose::OnlineOnly).unwrap();
    assert!(!world.path("c.bin").exists());
    assert_eq!(fs::read(world.path("a.bin")).unwrap(), content);
    assert_eq!(fs::read(world.path("mine")).unwrap(), b"mine");
}

#[test]
fn a_folder_in_another_one_that_is_kept_in_sync_is_refused() {
    let world = World::new();
    let inside = world.path("inside");
    fs::create_dir(&inside).unwrap();
    for folder in [&inside, &inside.join("not there yet")] {
        let refused = possible(folder, Some("another"));
        assert!(
            matches!(&refused, Err(Refused::OfAnother(name)) if name == "Asya Drive test"),
            "{refused:?}"
        );
    }
    possible(&world.folder, Some(ROOT)).unwrap();
    possible(&world.folder, None).unwrap();
}

/// Two `SharePoint` libraries of one organisation: each folder is a root of its own, and the end of one is not felt in the
/// other.
#[test]
fn of_two_folders_side_by_side_one_can_go_alone() {
    let profile = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let organisation = tempfile::tempdir_in(profile).unwrap();
    // One name begins as the other does.
    let world = |id: &'static str, name: &str| {
        let folder = organisation.path().join(name);
        fs::create_dir(&folder).unwrap();
        World::at(folder, id)
    };
    let mut goes = world("first", "Marketing");
    let stays = world("second", "Marketing - Documents");
    let (_, content) = goes.online("here.bin", "one", 5000);
    assert_eq!(read(&goes.path("here.bin")), told(&content));
    goes.online("online.bin", "two", 5000);
    fs::write(goes.path("mine"), "mine").unwrap();
    let (mark, other) = stays.online("online.bin", "three", 5000);
    let beside = organisation.path().join("beside");
    fs::write(&beside, "beside").unwrap();

    // Neither can be taken for the other.
    let refused = possible(&goes.folder, Some(stays.id));
    assert!(matches!(refused, Err(Refused::OfAnother(_))), "{refused:?}");
    goes.connection = None;
    let not_ours = unregister(&goes.folder, stays.id, MayLose::OnlineOnly);
    assert!(
        matches!(not_ours, Err(NotUnregistered::NotOurs)),
        "{not_ours:?}"
    );

    unregister(&goes.folder, goes.id, MayLose::OnlineOnly).unwrap();
    assert!(!is_registered(&goes.folder, goes.id).unwrap());
    assert!(!goes.path("online.bin").exists());
    assert_eq!(fs::read(goes.path("here.bin")).unwrap(), content);
    assert_eq!(fs::read(goes.path("mine")).unwrap(), b"mine");
    assert_eq!(fs::read(&beside).unwrap(), b"beside");

    assert!(is_registered(&stays.folder, stays.id).unwrap());
    assert_eq!(stays.marked("online.bin"), Marked::OnlineOnly(mark));
    assert_eq!(read(&stays.path("online.bin")), told(&other));
}

/// Lets the file stand for one version after the other, until somebody kills this program.
/// What is said before a folder is chosen holds when it is made: true also on a disk without Windows' part for such
/// files, where most tests here have nothing to try.
#[test]
fn a_folder_that_is_possible_can_be_shown_and_no_other() {
    let profile = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let place = tempfile::tempdir_in(profile).unwrap();
    let spool = tempfile::tempdir().unwrap();
    let said = possible(place.path(), None);
    let root = Root {
        folder: place.path(),
        id: ROOT,
        name: "Asya Drive test",
        version: "1",
        icon: None,
    };
    let drive: Arc<Drive> = Arc::default();
    let shown = Connection::start(&root, spool.path().to_owned(), drive, || Ok(()));
    match said {
        Ok(()) => {
            drop(shown.unwrap().connection);
            unregister(place.path(), ROOT, MayLose::Nothing).unwrap();
        }
        Err(Refused::NotRunning) => assert!(matches!(shown, Err(Refused::NotRunning))),
        Err(other) => panic!("{other:?}"),
    }
}

fn renew_for_ever(path: &Path) {
    let spool = tempfile::tempdir().unwrap();
    let folder = path.parent().unwrap();
    let start = connect(folder, spool.path(), &Arc::default());
    let mut old = mark("0", SIZE);
    let mut number = 0_usize;
    loop {
        number += 1;
        // Now shorter, now longer, now nothing.
        let new = mark(&number.to_string(), number % 3 * SIZE);
        let held = start.connection.hold(&open(path), Purpose::Renew).unwrap();
        held.renew(&old, &new).unwrap();
        old = new;
    }
}

/// Whatever the step it is killed in: the file has one of its marks with the size that belongs to it, and nothing in it.
#[test]
fn a_crash_between_any_two_steps_leaves_a_file_that_explains_itself() {
    for wait in [0, 3, 7, 13, 29, 51] {
        let mut world = World::new();
        world.online("a.bin", "0", SIZE);
        world.connection = None;
        let program = Program::start("renew", &world.path("a.bin"));
        let begin = open(&world.path("a.bin"));
        let first = look(&begin).unwrap().identity;
        wait_for(|| look(&begin).unwrap().identity != first);
        thread::sleep(Duration::from_millis(wait));
        drop(begin);
        drop(program);
        let seen = look(&open(&world.path("a.bin"))).unwrap();
        match seen.marked() {
            Marked::OnlineOnly(mark) => {
                let number: usize = mark.version().parse().unwrap();
                let size = if number == 0 { SIZE } else { number % 3 * SIZE };
                assert_eq!(mark.size(), size as u64);
            }
            Marked::No | Marked::Damaged => panic!("{seen:?}"),
        }
    }
}

/// A crash after the mark and before the content goes: the file is as it was.
#[test]
fn a_file_with_a_mark_and_its_content_is_an_ordinary_one() {
    let world = World::new();
    let (mark, content) = world.version("one", SIZE);
    fs::write(world.path("a.bin"), &content).unwrap();
    {
        let held = world.hold("a.bin", Purpose::Free).unwrap();
        let then = held.facts().unwrap();
        held.settle(&mark, &then).unwrap();
    }
    let seen = look(&open(&world.path("a.bin"))).unwrap();
    assert_ne!(seen.identity, [] as [u8; 0]);
    assert_eq!(seen.marked(), Marked::No);
    assert_eq!(read(&world.path("a.bin")), told(&content));
    assert_eq!(world.asked(), 0);
    free(&world, "a.bin", &mark).unwrap();
}

/// What was deleted on another device goes to the Recycle Bin from here: a file, and a folder with what is in it. Out of
/// the folder its files are ordinary ones again, which changes them; that is no edit of the user's. An edit is one.
#[test]
fn what_windows_was_told_of_goes_to_the_recycle_bin() {
    let world = World::new();
    let (mark, content) = world.version("one", SIZE);
    for folder in ["folder", "edited"] {
        fs::create_dir(world.path(folder)).unwrap();
        settle_folder(&open(&world.path(folder)), "item of a folder").unwrap();
    }
    let files = [r"folder\a.bin", r"edited\a.bin", "a.bin"];
    for name in files {
        fs::write(world.path(name), &content).unwrap();
        let held = world.hold(name, Purpose::Free).unwrap();
        let then = held.facts().unwrap();
        held.settle(&mark, &then).unwrap();
    }
    let home = tempfile::tempdir().unwrap();
    let mut places = Places::new(home.path(), |_| None, OsStr::new(""));
    places.temporary = Vec::new();
    let checked = check(&world.folder, &places, &[]).unwrap();
    let root = bind(&checked.token, &checked.found, &places, &[]).unwrap();
    let trash = Trash::new(home.path());
    let at = |path: &str| {
        path.split('/').fold(RelPath::root(), |folder, name| {
            folder.join(&Name::from_disk(name).unwrap())
        })
    };
    let state = |path: &str| *root.look(&at(path)).unwrap().unwrap().as_file().unwrap();

    let trashed = root.trash_file(&trash, &at("a.bin"), &state("a.bin"));
    let mut binned = vec![trashed.unwrap().path];
    for folder in ["folder", "edited"] {
        let then = state(&format!("{folder}/a.bin"));
        if folder == "edited" {
            fs::write(world.path(r"edited\a.bin"), "an edit").unwrap();
        }
        let identity = root.look(&at(folder)).unwrap().unwrap().identity();
        let trashed = root.trash_folder(&trash, &at(folder), &identity, &mut |event| match event {
            ScanEvent::File { state, .. } => state.is_untouched(&then),
            _ => true,
        });
        if folder == "edited" {
            assert!(trashed.is_err(), "{trashed:?}");
            assert_eq!(fs::read(world.path(r"edited\a.bin")).unwrap(), b"an edit");
        } else {
            binned.push(trashed.unwrap().path);
        }
    }
    assert!(!world.path("a.bin").exists() && !world.path("folder").exists());
    assert_eq!(fs::read(&binned[0]).unwrap(), content);
    assert_eq!(fs::read(binned[1].join("a.bin")).unwrap(), content);
    fs::remove_file(&binned[0]).unwrap();
    fs::remove_dir_all(&binned[1]).unwrap();
}

/// What this process itself reads fetches nothing: its scans and hashes never do.
#[test]
fn this_program_fetches_nothing_by_reading() {
    let world = World::new();
    let (mark, _) = world.online("a.bin", "one", SIZE);
    let mut content = Vec::new();
    let came = File::open(world.path("a.bin")).and_then(|mut file| file.read_to_end(&mut content));
    assert!(came.is_err(), "{came:?}");
    assert_eq!(world.asked(), 0);
    assert_eq!(world.marked("a.bin"), Marked::OnlineOnly(mark));
}

// ---- what Explorer shows and says ----

fn pin_at(world: &World, name: &str) -> Pin {
    pin(&open(&world.path(name))).unwrap()
}

/// Synced files and folders show a pin once Windows was told of them, and only what was written.
#[test]
fn a_folder_and_what_is_in_it_can_have_a_pin() {
    let world = World::new();
    fs::create_dir(world.path("folder")).unwrap();
    fs::write(world.path(r"folder\mine"), "mine").unwrap();
    // Windows takes it for what it was never told of, too.
    set_pin(&open(&world.path("folder")), Pin::Keep, false).unwrap();
    assert_eq!(pin_at(&world, "folder"), Pin::Keep);
    for _ in 0..2 {
        settle_folder(&open(&world.path("folder")), "item of a folder").unwrap();
        let seen = look(&open(&world.path("folder"))).unwrap();
        assert!(seen.is_placeholder && seen.is_in_sync, "{seen:?}");
    }
    // It is a folder as any other, for this program too.
    assert!(fs::symlink_metadata(world.path("folder")).unwrap().is_dir());
    assert_eq!(fs::read(world.path(r"folder\mine")).unwrap(), b"mine");
    let (mark, _) = world.version("one", 100);
    create(&open(&world.path("folder")), OsStr::new("a.bin"), &mark).unwrap();
    for word in [Pin::Keep, Pin::Free, Pin::None] {
        for name in ["folder", r"folder\a.bin"] {
            set_pin(&open(&world.path(name)), word, false).unwrap();
            assert_eq!(pin_at(&world, name), word, "{name}");
        }
    }
    assert_eq!(world.asked(), 0, "a pin fetches nothing");
    assert_eq!(world.marked(r"folder\a.bin"), Marked::OnlineOnly(mark));
}

/// Explorer writes a word into everything in a folder. What is made in a kept one afterwards is only told here: whether
/// it is born kept is Windows' decision, and the engine takes either.
#[test]
fn a_word_for_a_folder_reaches_what_is_in_it() {
    let world = World::new();
    fs::create_dir(world.path("folder")).unwrap();
    settle_folder(&open(&world.path("folder")), "item of a folder").unwrap();
    let (mark, _) = world.version("one", 100);
    create(&open(&world.path("folder")), OsStr::new("before"), &mark).unwrap();
    set_pin(&open(&world.path("folder")), Pin::Keep, true).unwrap();
    assert_eq!(pin_at(&world, "folder"), Pin::Keep);
    assert_eq!(pin_at(&world, r"folder\before"), Pin::Keep);
    create(&open(&world.path("folder")), OsStr::new("after"), &mark).unwrap();
    let after = pin_at(&world, r"folder\after");
    println!("a new file in a kept folder has {after:?}");
    assert_ne!(after, Pin::Free);
}

/// Whoever writes after a file was told as synced has a file that is not.
#[test]
fn a_write_after_the_word_makes_a_file_unsettled() {
    let world = World::new();
    let (mark, content) = world.version("one", SIZE);
    fs::write(world.path("a.bin"), &content).unwrap();
    let settle = |then: &Facts| {
        let held = world.hold("a.bin", Purpose::Free).unwrap();
        held.settle(&mark, then)
    };
    let then = facts(&open(&world.path("a.bin"))).unwrap();
    // Between the reading and the word, with its size and time put back.
    let time = fs::metadata(world.path("a.bin"))
        .unwrap()
        .modified()
        .unwrap();
    // Windows' clock for files goes on in steps, of which the longest is 16 ms.
    thread::sleep(Duration::from_millis(50));
    let mut file = OpenOptions::new()
        .write(true)
        .open(world.path("a.bin"))
        .unwrap();
    file.write_all(b"mine").unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    assert!(matches!(settle(&then), Err(NotDone::Changed)));
    assert!(!look(&open(&world.path("a.bin"))).unwrap().is_in_sync);

    let shown = facts(&open(&world.path("a.bin"))).unwrap();
    let mark = Mark::new("item", "two", SIZE as u64, shown.modified).unwrap();
    world
        .hold("a.bin", Purpose::Free)
        .unwrap()
        .settle(&mark, &shown)
        .unwrap();
    let after = facts(&open(&world.path("a.bin"))).unwrap();
    assert_eq!(
        (after.file, after.size, after.modified),
        (shown.file, shown.size, shown.modified)
    );
    assert!(look(&open(&world.path("a.bin"))).unwrap().is_in_sync);
    assert_eq!(Program::start("append", &world.path("a.bin")).end(), "done");
    let seen = look(&open(&world.path("a.bin"))).unwrap();
    assert!(!seen.is_in_sync, "{seen:?}");
    assert_eq!(seen.marked(), Marked::No);
}

/// Our name and icon, where this user may write them, and nothing of it afterwards.
#[test]
fn explorer_is_told_our_name_and_forgets_it() {
    /// What Windows' own program says of the entry.
    fn listed(id: &str) -> String {
        let list = r"HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager";
        let said = Command::new("reg")
            .args(["query", list, "/s", "/f", id])
            .output()
            .unwrap();
        String::from_utf8_lossy(&said.stdout).into_owned()
    }

    let profile = PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
    let id = format!("explorer-{}", number());
    let folder = profile.join(format!("asya-drive-test-{id}"));
    fs::create_dir(&folder).unwrap();
    let spool = tempfile::tempdir().unwrap();
    let icon = std::env::current_exe().unwrap();
    let root = Root {
        folder: &folder,
        id: &id,
        name: "Asya Drive test",
        version: "1",
        icon: Some(&icon),
    };
    let drive: Arc<Drive> = Arc::default();
    let start = Connection::start(&root, spool.path().to_owned(), drive, || Ok(())).unwrap();
    let there = listed(&id);
    drop(start);
    unregister(&folder, &id, MayLose::Nothing).unwrap();
    let after = listed(&id);
    fs::remove_dir_all(&folder).unwrap();
    // The folder works either way, so where the list is closed to the user that is told, and is no failure.
    println!("Explorer's list: {there}");
    assert!(!after.contains(&format!("!{id}")), "{after}");
}

/// Which files are not here is told by their numbers, in folders too, and nothing is fetched for it.
#[test]
fn online_only_files_are_found_by_their_numbers() {
    let world = World::new();
    fs::create_dir(world.path("folder")).unwrap();
    fs::write(world.path("mine"), "mine").unwrap();
    assert_eq!(not_whole_in(&world.folder).unwrap(), NotWhole::default());
    let (mark, _) = world.online("a.bin", "one", 100);
    create(&open(&world.path("folder")), OsStr::new("b.bin"), &mark).unwrap();
    let number = |name: &str| facts(&open(&world.path(name))).unwrap().file;
    // An empty one has no attribute that says so.
    world.online("empty", "nothing", 0);
    let mut wanted = [number("a.bin"), number(r"folder\b.bin"), number("empty")];
    let found = not_whole_in(&world.folder).unwrap();
    assert_eq!(found.only_here, [] as [PathBuf; 0]);
    let mut found = found.online;
    found.sort_unstable();
    wanted.sort_unstable();
    assert_eq!(found, wanted);
    assert_eq!(world.asked(), 0);
}

// ---- what Windows says of files that are here ----

/// Has Windows keep the file compressed, or with holes, as its own programs do.
fn with_windows_program(program: &str, arguments: &[&str], path: &Path) {
    let said = Command::new(program)
        .args(arguments)
        .arg(path)
        .output()
        .unwrap();
    assert!(said.status.success(), "{program}: {said:?}");
}

/// A whole file is never taken for one without its content, however few bytes of the disk it takes: Windows keeps tiny ones in
/// its table, and compressed ones and ones with holes take less than they show.
#[test]
fn a_whole_file_is_whole_however_little_of_the_disk_it_takes() {
    let world = World::new();
    let mut names = Vec::new();
    for size in [1, 100, 700, 5000, SIZE] {
        for kind in ["plain", "compressed", "holes"] {
            let name = format!("{kind}-{size}");
            let (mark, mut content) = world.version(&name, size);
            if kind != "plain" {
                content.fill(0);
                world
                    .drive
                    .contents
                    .lock()
                    .unwrap()
                    .insert(name.clone(), content.clone());
            }
            let path = world.path(&name);
            fs::write(&path, &content).unwrap();
            match kind {
                "compressed" => with_windows_program("compact", &["/c", "/q"], &path),
                "holes" => with_windows_program("fsutil", &["sparse", "setflag"], &path),
                _ => {}
            }
            let held = world.hold(&name, Purpose::Free).unwrap();
            held.settle(&mark, &held.facts().unwrap()).unwrap();
            drop(held);
            names.push((name, mark, content));
        }
    }
    for (name, mark, content) in &names {
        let seen = look(&open(&world.path(name))).unwrap();
        println!("{name}: {seen:?}");
        assert_eq!(seen.marked(), Marked::No, "{name}: {seen:?}");
        free(&world, name, mark).unwrap();
        assert_eq!(
            world.marked(name),
            Marked::OnlineOnly(mark.clone()),
            "{name}"
        );
        world.knows(name, mark);
        assert_eq!(read(&world.path(name)), told(content), "{name}");
        let seen = look(&open(&world.path(name))).unwrap();
        println!("{name} once it came: {seen:?}");
        assert_eq!(seen.marked(), Marked::No, "{name}: {seen:?}");
    }
}

/// An edit that changes neither the size nor, at once, the times: with a handle, and through a map whose handle is closed.
#[test]
fn an_edit_in_place_is_seen_and_the_file_is_never_without_its_content() {
    let world = World::new();
    for (name, size) in [("tiny", 100), ("large", SIZE)] {
        for how in ["overwrite", "map"] {
            let name = format!("{name}-{how}");
            let (_, content) = world.online(&name, &name, size);
            read(&world.path(&name));
            assert_eq!(Program::start(how, &world.path(&name)).end(), "done");
            let seen = look(&open(&world.path(&name))).unwrap();
            println!("{name}: {seen:?}");
            assert_eq!(seen.marked(), Marked::No, "{name}: {seen:?}");
            // What comes through a map is written later; that it was is only told here.
            assert!(how == "map" || !seen.is_in_sync, "{name}: {seen:?}");
            let now = fs::read(world.path(&name)).unwrap();
            assert_eq!(now.len(), content.len());
            assert_eq!(&now[..4], b"mine", "{name}");
            assert_eq!(now[4..], content[4..], "{name}");
        }
    }
}

/// A program can go on writing through a map of a file whose handle it has closed: no open handle tells of it. Such a file
/// must keep its content.
#[test]
fn a_file_that_is_still_mapped_is_not_emptied() {
    let world = World::new();
    let (mark, content) = world.version("one", SIZE);
    fs::write(world.path("a.bin"), &content).unwrap();
    let program = Program::start("keep mapped", &world.path("a.bin"));
    program.wait_until_open();
    match world.hold("a.bin", Purpose::Free) {
        Err(NotHeld::InUse) => {}
        Err(why) => panic!("{why:?}"),
        Ok(held) => {
            let freed = held.free(&mark, &held.facts().unwrap());
            println!("a mapped file is freed: {freed:?}");
            assert!(matches!(freed, Err(NotDone::InUse)), "{freed:?}");
        }
    }
    assert_eq!(world.marked("a.bin"), Marked::No);
    drop(program);
    assert_eq!(fs::read(world.path("a.bin")).unwrap()[8..], content[8..]);
}

/// Any program of the user's can take a registration back, also of a folder that is connected. Windows then removes what is
/// online only, and `is_registered` has to say so once that is over. What it says in between is only printed: the engine
/// waits a minute after the last file that went ([`the_order_in_which_a_registration_and_its_files_go`]).
#[test]
fn a_registration_that_is_gone_is_seen() {
    let mut world = World::new();
    world.online("a.bin", "one", SIZE);
    world.online("empty", "nothing", 0);
    fs::write(world.path("mine"), "mine").unwrap();
    assert!(is_registered(&world.folder, ROOT).unwrap());
    assert!(!is_registered(&world.folder, "another").unwrap());
    let other = Program::start("unregister", &world.folder);
    let begun = Instant::now();
    // As close to the moment as it can be had.
    while world.path("a.bin").exists() && begun.elapsed() < Duration::from_secs(20) {
        thread::yield_now();
    }
    let is_gone = !world.path("a.bin").exists();
    let is_registered_then = is_registered(&world.folder, ROOT).unwrap();
    let said = other.end();
    println!(
        "taken back while connected: {said}; the file is gone: {is_gone}, and the folder was registered then: \
         {is_registered_then}"
    );
    // Where Windows refuses it for a connected folder nothing may be missing either.
    assert_eq!(is_gone, said == "done", "{said}");
    assert_eq!(is_registered(&world.folder, ROOT).unwrap(), !is_gone);
    println!("the empty one is there: {}", world.path("empty").exists());
    assert_eq!(fs::read(world.path("mine")).unwrap(), b"mine");
    // The old connection is of no use, and does not stand in the way of a new one.
    world.connection = None;
    let start = connect(&world.folder, world.spool.path(), &world.drive);
    assert_eq!(start.is_new, is_gone);
    world.connection = Some(start.connection);
    let (_, content) = world.online("again", "two", SIZE);
    assert_eq!(read(&world.path("again")), told(&content));
}

/// Whether the files or the registration go first, and how long the files take: printed, as the engine is safe either way
/// while less than a minute goes by between two files.
#[test]
fn the_order_in_which_a_registration_and_its_files_go() {
    const COUNT: usize = 10_000;
    let mut world = World::new();
    let (mark, _) = world.version("one", 100);
    let folder = open(&world.folder);
    for n in 0..COUNT {
        create(&folder, OsStr::new(&format!("{n}.bin")), &mark).unwrap();
    }
    drop(folder);
    world.connection = None;
    let other = Program::start("unregister", &world.folder);
    let begun = Instant::now();
    let (mut before, mut last_gone, mut longest) = (None, begun, Duration::ZERO);
    while begun.elapsed() < Duration::from_secs(120) {
        // The files first: when some are gone and the folder is registered after that, they went first.
        let left = fs::read_dir(&world.folder).unwrap().count();
        let is_up = is_registered(&world.folder, ROOT).unwrap();
        if before != Some((left, is_up)) {
            println!("{:?}: {left} files, registered: {is_up}", begun.elapsed());
            if before.is_some_and(|(files, _)| files != left) {
                longest = longest.max(last_gone.elapsed());
                last_gone = Instant::now();
            }
            before = Some((left, is_up));
        }
        if left == 0 && !is_up {
            break;
        }
    }
    assert_eq!(other.end(), "done");
    println!("the longest time without a file that went: {longest:?}");
    assert_eq!(before, Some((0, false)));
    assert!(longest < Duration::from_secs(60), "{longest:?}");
}

/// `FILE_ATTRIBUTE_OFFLINE` can be set by anybody, and says nothing of where a content is.
#[test]
fn a_file_that_a_program_calls_offline_is_as_whole_as_before() {
    let world = World::new();
    let (_, content) = world.online("a.bin", "one", SIZE);
    let path = world.path("a.bin");
    read(&path);
    // An edit that Windows may not count.
    assert_eq!(Program::start("map", &path).end(), "done");
    with_windows_program("attrib", &["+o"], &path);
    let seen = look(&open(&path)).unwrap();
    println!("called offline: {seen:?}");
    assert_eq!(seen.marked(), Marked::No, "{seen:?}");
    assert_eq!(not_whole_in(&world.folder).unwrap(), NotWhole::default());
    with_windows_program("attrib", &["-o"], &path);
    let now = fs::read(&path).unwrap();
    assert_eq!(&now[..4], b"mine");
    assert_eq!(now[4..], content[4..]);
}

/// A file that is not whole and has something of the user's: the folder is not ended, whatever may go.
#[test]
fn a_part_with_an_edit_in_it_keeps_the_folder_registered() {
    let mut world = World::new();
    world.online("a.bin", "one", SIZE);
    // As no program can do it while the folder is connected: nobody is there to bring the content first.
    world.connection = None;
    let grown = OpenOptions::new().write(true).open(world.path("a.bin"));
    let grown = grown.and_then(|file| file.set_len(SIZE as u64 + 4096));
    let seen = look(&open(&world.path("a.bin"))).unwrap();
    println!("made longer without its content: {grown:?}, {seen:?}");
    let ended = unregister(&world.folder, ROOT, MayLose::OnlineOnly);
    if seen.is_only_here() {
        assert!(matches!(&ended, Err(NotUnregistered::OnlyHere(path)) if path.ends_with("a.bin")));
        assert!(world.path("a.bin").exists());
        assert!(is_registered(&world.folder, ROOT).unwrap());
    } else {
        // Then nobody can write into such a file, and nothing in it is only here.
        assert_eq!(seen.edited, 0, "{seen:?}");
        ended.unwrap();
    }
}

/// What the watcher tells next, or nothing for ten seconds.
fn next_look(updates: &mut Updates) -> Option<Scan> {
    let time = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    let next = async { tokio::time::timeout(Duration::from_secs(10), updates.next()).await };
    match time.block_on(next) {
        Ok(Some(Update::Look(Report { scan, .. }))) => Some(scan),
        Ok(None) => panic!("the watcher ended"),
        _ => None,
    }
}

fn told_everything(updates: &mut Updates) -> bool {
    matches!(next_look(updates), Some(Scan::Everything))
}

fn told_places(updates: &mut Updates) -> Vec<PathBuf> {
    match next_look(updates) {
        Some(Scan::Places(places)) => places.into_iter().map(|place| place.path).collect(),
        _ => Vec::new(),
    }
}

/// The watcher takes a folder that Windows was told of for a folder: it hears what happens in it, also when the folder was
/// told of only while it is watched.
#[test]
fn the_watcher_goes_on_in_a_folder_windows_was_told_of() {
    let world = World::new();
    let told_of = |name: &str| {
        settle_folder(&open(&world.path(name)), "item of a folder").unwrap();
        let about = fs::symlink_metadata(world.path(name)).unwrap();
        assert!(about.is_dir() && !about.is_symlink(), "{about:?}");
    };
    for name in ["before", "while"] {
        fs::create_dir(world.path(name)).unwrap();
    }
    told_of("before");
    let mut options = Options::new(world.folder.clone());
    options.timing.settle = Duration::from_millis(50);
    options.timing.longest = Duration::from_millis(500);
    let folder = File::options()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(TO_LOOK)
        .open(&world.folder)
        .unwrap();
    let (watcher, mut updates) = Watcher::start(options, &folder).unwrap();
    // It begins with a look at everything, which is no word of what comes now.
    let begun = Instant::now();
    while !told_everything(&mut updates) {
        assert!(begun.elapsed() < LONG, "it does not begin");
    }
    told_of("while");
    for name in [r"before\a", r"while\a"] {
        fs::write(world.path(name), "x").unwrap();
        let begun = Instant::now();
        let wanted = Path::new(name);
        while !told_places(&mut updates).iter().any(|path| path == wanted) {
            assert!(begun.elapsed() < LONG, "{name} is not told");
        }
    }
    watcher.stop();
}
