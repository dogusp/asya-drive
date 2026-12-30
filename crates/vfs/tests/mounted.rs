//! The file system on a real mount in a temporary folder. It needs `/dev/fuse` and `fusermount3`, and fails where one is
//! missing: a green run says that mounts work. `ASYA_DRIVE_TEST_NO_FUSE=1` leaves these tests out on a machine that
//! cannot have them. No window and no display is opened.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, clippy::print_stderr, reason = "tests")]

use std::{
    collections::HashMap,
    ffi::OsStr,
    fs::{self, File, OpenOptions},
    io::{self, Read as _, Seek as _, SeekFrom, Write as _},
    os::unix::{
        ffi::OsStrExt as _,
        fs::{FileExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use asya_drive_vfs::{
    Callers, Contents, FetchFailed, FileId, Filling, Finished, Held, Keep, Mark, Marked, Moment,
    NOTE, NotDone, NotHeld, Place, Processes, Program, Purpose, Served, State, Storage, Wanted,
    is_mounted, mount, prepare, raise_file_limit, read, serve, set, unmount,
};
use rustix::{
    fs::{AtFlags, CWD, RenameFlags, Timespec, Timestamps, XattrFlags, renameat_with, utimensat},
    io::Errno,
};
use tempfile::TempDir;

const LONG: Duration = Duration::from_secs(20);
const THEN: i64 = 1_600_000_000;

enum Answer {
    Give(Vec<u8>),
    Fail(FetchFailed),
    /// The test gets it.
    Hand(Sender<(Wanted, Filling)>),
}

struct Drive {
    answer: Mutex<Answer>,
    fetches: AtomicUsize,
    /// Whether the database does not know the marks.
    strange: AtomicBool,
    /// What the engine says of each path.
    states: Mutex<HashMap<PathBuf, State>>,
}

impl Contents for Drive {
    fn knows(&self, _: FileId, _: &Mark) -> bool {
        !self.strange.load(Ordering::SeqCst)
    }

    fn cutting(&self, _: FileId, _: &Mark) -> Result<(), FetchFailed> {
        Ok(())
    }

    fn was_cut(&self, _: FileId, _: &Mark, _: bool) {}

    fn fetch(&self, wanted: Wanted, mut to: Filling) {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        match &*self.answer.lock().unwrap() {
            Answer::Give(content) => {
                for piece in content.chunks(1000) {
                    to.write(piece).unwrap();
                }
                to.done().unwrap();
            }
            Answer::Fail(why) => to.fail(*why),
            Answer::Hand(test) => test.send((wanted, to)).unwrap(),
        }
    }

    fn state(&self, path: &Path) -> Option<State> {
        self.states.lock().unwrap().get(path).copied()
    }
}

/// Every process is the search indexer while `true`.
struct Told(Arc<AtomicBool>);

impl Processes for Told {
    fn look(&self, _: u32) -> Option<Program> {
        self.0.load(Ordering::SeqCst).then(|| Program {
            path: "/usr/libexec/localsearch-3".into(),
            arguments: Vec::new(),
            started: 1,
            parent: 1,
        })
    }
}

struct Mounted {
    drive: Arc<Drive>,
    indexer: Arc<AtomicBool>,
    served: Served,
    place: PathBuf,
    storage: PathBuf,
    _folder: TempDir,
}

fn possible() -> bool {
    if std::env::var_os("ASYA_DRIVE_TEST_NO_FUSE").is_some_and(|value| !value.is_empty()) {
        eprintln!("SKIPPED: ASYA_DRIVE_TEST_NO_FUSE is set");
        return false;
    }
    let device = OpenOptions::new().read(true).write(true).open("/dev/fuse");
    assert!(
        device.is_ok(),
        "/dev/fuse can't be opened here ({device:?}); set ASYA_DRIVE_TEST_NO_FUSE=1 to leave out the tests with a mount"
    );
    let program = ["/usr/bin", "/bin", "/usr/sbin", "/run/wrappers/bin"]
        .iter()
        .any(|folder| Path::new(folder).join("fusermount3").exists());
    assert!(
        program,
        "fusermount3 is not installed (package fuse3); set ASYA_DRIVE_TEST_NO_FUSE=1 to leave out the tests with a mount"
    );
    true
}

/// A folder with a prepared place and a storage.
fn folders() -> (TempDir, PathBuf, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let top = folder.path().canonicalize().unwrap();
    let (place, storage) = (top.join("One Drive"), top.join("storage"));
    prepare(&place, "It isn't running.").unwrap();
    fs::create_dir(&storage).unwrap();
    fs::set_permissions(&storage, PermissionsExt::from_mode(0o700)).unwrap();
    (folder, place, storage)
}

fn mounted() -> Option<Mounted> {
    if !possible() {
        return None;
    }
    let (folder, place, storage) = folders();
    let drive = Arc::new(Drive {
        answer: Mutex::new(Answer::Fail(FetchFailed::Failed)),
        fetches: AtomicUsize::new(0),
        strange: AtomicBool::new(false),
        states: Mutex::default(),
    });
    let indexer = Arc::new(AtomicBool::new(false));
    let device = mount(&place).unwrap();
    let contents: Arc<dyn Contents> = drive.clone();
    let callers = Callers::told_by(Told(Arc::clone(&indexer)), "/nowhere");
    let opened = Storage::open(&storage).unwrap();
    let served = serve(device, opened, contents, callers, |ended| ended.unwrap()).unwrap();
    Some(Mounted {
        drive,
        indexer,
        served,
        place,
        storage,
        _folder: folder,
    })
}

impl Drop for Mounted {
    fn drop(&mut self) {
        self.served.stop();
        let done = unmount(&self.place);
        // So that the temporary folder can be deleted.
        let _ = fs::set_permissions(&self.place, PermissionsExt::from_mode(0o700));
        if !thread::panicking() {
            done.unwrap();
        }
    }
}

fn mark(version: &str, size: usize) -> Mark {
    let modified = Moment {
        seconds: THEN,
        nanos: 0,
    };
    Mark::new("item", version, size.try_into().unwrap(), modified).unwrap()
}

impl Mounted {
    /// As the engine does it: the file is complete before it gets its name.
    fn online_only(&self, name: &str, version: &str, size: usize) -> PathBuf {
        let new = self.storage.join(".asya-drive-tmp-test");
        set(&File::create_new(&new).unwrap(), &mark(version, size)).unwrap();
        fs::rename(new, self.storage.join(name)).unwrap();
        self.place.join(name)
    }

    fn answers(&self, answer: Answer) {
        *self.drive.answer.lock().unwrap() = answer;
    }

    fn hands(&self) -> Receiver<(Wanted, Filling)> {
        let (send, begun) = channel();
        self.answers(Answer::Hand(send));
        begun
    }

    fn fetches(&self) -> usize {
        self.drive.fetches.load(Ordering::SeqCst)
    }

    /// Holds a file as the engine does: again a little later while it is in use. The kernel says a moment later that a
    /// file was closed, and a program that another test starts has every open file of this process until it runs.
    fn hold(&self, path: &str, purpose: Purpose) -> Held {
        let begun = Instant::now();
        loop {
            match self.served.hold(Path::new(path), purpose) {
                Err(NotHeld::InUse) if begun.elapsed() < LONG => {
                    thread::sleep(Duration::from_millis(10));
                }
                held => return held.unwrap(),
            }
        }
    }

    fn marked(&self, name: &str) -> Marked {
        read(File::open(self.storage.join(name)).unwrap()).unwrap()
    }
}

fn code(result: io::Result<impl Sized>) -> Option<i32> {
    result.err().and_then(|problem| problem.raw_os_error())
}

/// `truncate(2)`, by name and without opening the file: neither Rust nor `truncate(1)` does that.
fn cut_by_name(path: &Path, size: &str) {
    let script = "import os, sys; os.truncate(sys.argv[1], int(sys.argv[2]))";
    let mut python = Command::new("python3");
    assert!(
        python
            .args(["-I", "-c", script])
            .arg(path)
            .arg(size)
            .status()
            .unwrap()
            .success()
    );
}

fn soon(what: impl Fn() -> bool) {
    let begun = Instant::now();
    while !what() {
        assert!(begun.elapsed() < LONG, "it did not happen");
        thread::sleep(Duration::from_millis(10));
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

#[test]
fn ordinary_files_pass_through() {
    let Some(at) = mounted() else { return };
    let (file, sub) = (at.place.join("a.txt"), at.place.join("sub"));
    fs::write(&file, "hello").unwrap();
    assert_eq!(fs::read(at.storage.join("a.txt")).unwrap(), b"hello");
    fs::create_dir(&sub).unwrap();
    fs::rename(&file, sub.join("b.txt")).unwrap();
    assert_eq!(names(&at.place), ["sub"]);
    assert_eq!(names(&sub), ["b.txt"]);
    let file = sub.join("b.txt");
    let mut open = OpenOptions::new()
        .read(true)
        .append(true)
        .open(&file)
        .unwrap();
    open.write_all(b" world").unwrap();
    open.sync_all().unwrap();
    open.seek(SeekFrom::Start(0)).unwrap();
    let mut text = String::new();
    open.read_to_string(&mut text).unwrap();
    assert_eq!(text, "hello world");
    fs::set_permissions(&file, PermissionsExt::from_mode(0o640)).unwrap();
    let stored = fs::metadata(at.storage.join("sub/b.txt")).unwrap();
    let shown = fs::metadata(&file).unwrap();
    assert_eq!(stored.mode(), shown.mode());
    assert_eq!(
        (stored.ino(), stored.mtime_nsec()),
        (shown.ino(), shown.mtime_nsec())
    );
    assert_eq!(stored.created().unwrap(), shown.created().unwrap());
    std::os::unix::fs::symlink("b.txt", sub.join("link")).unwrap();
    assert_eq!(fs::read_link(sub.join("link")).unwrap(), Path::new("b.txt"));
    assert_eq!(fs::read(sub.join("link")).unwrap(), b"hello world");
    assert_eq!(
        code(fs::remove_dir(&sub)),
        Some(Errno::NOTEMPTY.raw_os_error())
    );
    fs::remove_dir_all(&sub).unwrap();
    assert_eq!(names(&at.storage), [""; 0]);
    let (here, there) = (
        rustix::fs::statvfs(&at.place),
        rustix::fs::statvfs(&at.storage),
    );
    assert_eq!(here.unwrap().f_blocks, there.unwrap().f_blocks);
    assert_eq!(at.fetches(), 0);
}

#[test]
fn a_new_file_has_the_permissions_its_program_gave_it() {
    let Some(at) = mounted() else { return };
    let path = at.place.join("a");
    let mut open = (OpenOptions::new().write(true).create_new(true).mode(0o444))
        .open(&path)
        .unwrap();
    open.write_all(b"x").unwrap();
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o444);
    let again = OpenOptions::new().write(true).create_new(true).open(&path);
    assert_eq!(code(again), Some(Errno::EXIST.raw_os_error()));
}

#[test]
fn looking_at_a_folder_fetches_nothing() {
    let Some(at) = mounted() else { return };
    let path = at.online_only("film.mkv", "a", 5_000_000);
    at.online_only("empty", "a", 0);
    assert_eq!(names(&at.place), ["empty", "film.mkv"]);
    let shown = fs::metadata(&path).unwrap();
    assert_eq!(
        (shown.len(), shown.mtime(), shown.blocks()),
        (5_000_000, THEN, 1)
    );
    let mut listed = vec![0; 4096];
    let length = rustix::fs::listxattr(&path, &mut listed[..]).unwrap();
    assert_eq!(length, 0);
    let ours = rustix::fs::getxattr(&path, asya_drive_vfs::ATTRIBUTE, &mut listed[..]);
    assert_eq!(ours, Err(Errno::NODATA));
    at.indexer.store(true, Ordering::SeqCst);
    assert_eq!(code(File::open(&path)), Some(Errno::ACCESS.raw_os_error()));
    assert_eq!(at.fetches(), 0);
    // What is here is read by everybody.
    fs::write(at.storage.join("here"), "x").unwrap();
    assert_eq!(fs::read(at.place.join("here")).unwrap(), b"x");
}

#[test]
fn the_add_ons_of_file_managers_are_told_the_state() {
    let Some(at) = mounted() else { return };
    let begun = at.hands();
    at.online_only("film", "a", 2);
    fs::write(at.storage.join("own"), "x").unwrap();
    fs::create_dir(at.storage.join("sub")).unwrap();
    // Asked by the indexer, who gets no content.
    at.indexer.store(true, Ordering::SeqCst);
    let name = "user.asya-drive.state";
    let told = |path: &str| -> Result<String, Errno> {
        let mut text = vec![0; 255];
        let length = rustix::fs::getxattr(at.place.join(path), name, &mut text[..])?;
        assert_eq!(
            rustix::fs::getxattr_query(at.place.join(path), name),
            Ok(length)
        );
        text.truncate(length);
        Ok(String::from_utf8(text).unwrap())
    };
    let says = |path: &str, place, keep| {
        at.drive
            .states
            .lock()
            .unwrap()
            .insert(path.into(), State { place, keep });
    };
    assert_eq!(told("film"), Err(Errno::NODATA));
    says("film", Place::Here, Keep::Kept);
    assert_eq!(told("film").unwrap(), "online kept");
    says("own", Place::Online, Keep::KeptByFolder);
    assert_eq!(told("own").unwrap(), "here kept-by-folder");
    says("own", Place::NotSynced, Keep::No);
    assert_eq!(told("own").unwrap(), "not-synced no");
    says("sub", Place::Partly, Keep::No);
    assert_eq!(told("sub").unwrap(), "partly no");
    says("", Place::Online, Keep::No);
    assert_eq!(told("").unwrap(), "online no");
    assert_eq!(at.fetches(), 0);

    let (send, came) = channel();
    at.served
        .fetch(Path::new("film"), move |result| send.send(result).unwrap());
    let (_, mut to) = begun.recv_timeout(LONG).unwrap();
    assert_eq!(told("film").unwrap(), "downloading kept");
    to.write(b"ok").unwrap();
    to.done().unwrap();
    assert_eq!(came.recv_timeout(LONG).unwrap(), Ok(()));
    assert_eq!(told("film").unwrap(), "here kept");

    let film = at.place.join("film");
    let set = rustix::fs::setxattr(&film, name, b"here no", XattrFlags::empty());
    assert_eq!(set, Err(Errno::PERM));
    assert_eq!(rustix::fs::removexattr(&film, name), Err(Errno::PERM));
    let mut listed = vec![0; 4096];
    assert_eq!(rustix::fs::listxattr(&film, &mut listed[..]), Ok(0));
}

#[test]
fn opening_fetches_the_whole_file_once() {
    let Some(at) = mounted() else { return };
    let content: Vec<u8> = (0..300_000_u32).flat_map(u32::to_le_bytes).collect();
    let path = at.online_only("a", "a", content.len());
    let before = fs::metadata(&path).unwrap();
    at.answers(Answer::Give(content.clone()));
    assert_eq!(fs::read(&path).unwrap(), content);
    assert_eq!(fs::read(&path).unwrap(), content);
    let after = fs::metadata(&path).unwrap();
    assert_eq!(
        (after.ino(), after.len(), after.mtime()),
        (before.ino(), before.len(), THEN)
    );
    assert_eq!(at.marked("a"), Marked::No);
    assert_eq!(at.fetches(), 1);
}

#[test]
fn a_program_runs_from_the_mount() {
    // Running it maps it into memory.
    let Some(at) = mounted() else { return };
    let content = fs::read("/usr/bin/true").unwrap();
    let path = at.online_only("program", "a", content.len());
    fs::set_permissions(at.storage.join("program"), PermissionsExt::from_mode(0o700)).unwrap();
    at.answers(Answer::Give(content));
    assert!(Command::new(&path).status().unwrap().success());
    assert_eq!(at.fetches(), 1);
}

#[test]
fn a_file_that_does_not_come_is_an_error_and_stays_online_only() {
    let Some(at) = mounted() else { return };
    let path = at.online_only("a", "a", 4);
    for (why, errno) in [
        (FetchFailed::Offline, Errno::NETUNREACH),
        (FetchFailed::NoRoom, Errno::NOSPC),
        (FetchFailed::NotAllowed, Errno::ACCESS),
        (FetchFailed::Failed, Errno::IO),
    ] {
        at.answers(Answer::Fail(why));
        assert_eq!(code(File::open(&path)), Some(errno.raw_os_error()), "{why}");
        assert_eq!(at.marked("a"), Marked::OnlineOnly(mark("a", 4)));
        assert_eq!(fs::metadata(&path).unwrap().len(), 4);
        assert_eq!(fs::metadata(at.storage.join("a")).unwrap().len(), 0);
    }
}

#[test]
fn a_fetch_that_hangs_holds_up_nobody_else() {
    let Some(at) = mounted() else { return };
    let begun = at.hands();
    let paths: Vec<_> = (0..20)
        .map(|n| at.online_only(&format!("slow{n}"), "a", 4))
        .collect();
    let waiting: Vec<_> = (paths.into_iter())
        .map(|path| thread::spawn(move || code(File::open(path))))
        .collect();
    let held: Vec<_> = (0..20).map(|_| begun.recv_timeout(LONG).unwrap()).collect();
    assert_eq!(at.served.fetches().len(), 20);
    fs::write(at.place.join("other"), "x").unwrap();
    assert_eq!(fs::read(at.place.join("other")).unwrap(), b"x");
    assert_eq!(names(&at.place).len(), 21);
    at.served.stop();
    unmount(&at.place).unwrap();
    for thread in waiting {
        assert_eq!(thread.join().unwrap(), Some(Errno::CANCELED.raw_os_error()));
    }
    assert_eq!(at.served.wait(LONG), Finished::Ended);
    assert!(held.iter().all(|(_, to)| to.is_stopped()));
}

#[test]
fn a_program_that_is_stopped_ends_its_fetch() {
    let Some(at) = mounted() else { return };
    let begun = at.hands();
    let path = at.online_only("a", "a", 4);
    let mut cat = Command::new("cat")
        .arg(&path)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let (wanted, to) = begun.recv_timeout(LONG).unwrap();
    assert_eq!(wanted.path.as_deref(), Some(Path::new("a")));
    cat.kill().unwrap();
    cat.wait().unwrap();
    soon(|| to.is_stopped());
    assert_eq!(at.marked("a"), Marked::OnlineOnly(mark("a", 4)));
}

#[test]
fn a_file_that_is_cut_to_nothing_is_not_fetched() {
    let Some(at) = mounted() else { return };
    let (one, two) = (at.online_only("one", "a", 9), at.online_only("two", "a", 9));
    fs::write(&one, "mine").unwrap();
    cut_by_name(&two, "0");
    assert_eq!(fs::read(&one).unwrap(), b"mine");
    assert_eq!(fs::read(&two).unwrap(), b"");
    for name in ["one", "two"] {
        assert_eq!(at.marked(name), Marked::No);
        assert!(fs::metadata(at.storage.join(name)).unwrap().mtime() > THEN);
    }
    assert_eq!(at.fetches(), 0);
}

#[test]
fn a_change_fetches_first() {
    let Some(at) = mounted() else { return };
    at.answers(Answer::Give(b"content".to_vec()));
    let added = at.online_only("added", "a", 7);
    let mut open = OpenOptions::new().append(true).open(&added).unwrap();
    open.write_all(b" more").unwrap();
    assert_eq!(fs::read(&added).unwrap(), b"content more");
    let shorter = at.online_only("shorter", "a", 7);
    cut_by_name(&shorter, "3");
    assert_eq!(fs::read(at.storage.join("shorter")).unwrap(), b"con");
    let touched = at.online_only("touched", "a", 7);
    // By name, without opening it.
    let now = Timespec {
        tv_sec: THEN + 5,
        tv_nsec: 0,
    };
    let times = Timestamps {
        last_access: now,
        last_modification: now,
    };
    utimensat(CWD, &touched, &times, AtFlags::empty()).unwrap();
    assert_eq!(fs::metadata(&touched).unwrap().mtime(), THEN + 5);
    assert_eq!(fs::read(at.storage.join("touched")).unwrap(), b"content");
    assert_eq!(at.fetches(), 3);
}

#[test]
fn names_change_without_a_fetch() {
    let Some(at) = mounted() else { return };
    let (a, b) = (at.online_only("a", "a", 1), at.online_only("b", "b", 2));
    let again = renameat_with(CWD, &a, CWD, &b, RenameFlags::NOREPLACE);
    assert_eq!(again, Err(Errno::EXIST));
    renameat_with(CWD, &a, CWD, &b, RenameFlags::EXCHANGE).unwrap();
    assert_eq!(at.marked("a"), Marked::OnlineOnly(mark("b", 2)));
    assert_eq!(fs::metadata(&a).unwrap().len(), 2);
    fs::hard_link(&a, at.place.join("c")).unwrap();
    assert_eq!(fs::metadata(at.place.join("c")).unwrap().nlink(), 2);
    fs::rename(&a, &b).unwrap();
    fs::remove_file(&b).unwrap();
    assert_eq!(names(&at.place), ["c"]);
    at.answers(Answer::Give(b"ok".to_vec()));
    assert_eq!(fs::read(at.place.join("c")).unwrap(), b"ok");
    assert_eq!(at.fetches(), 1);
}

#[test]
fn what_is_ours_is_out_of_reach() {
    let Some(at) = mounted() else { return };
    fs::write(at.storage.join(".asya-drive-root"), "x").unwrap();
    assert_eq!(names(&at.place), [""; 0]);
    let root = at.place.join(".asya-drive-root");
    assert_eq!(code(fs::metadata(&root)), Some(Errno::NOENT.raw_os_error()));
    assert_eq!(
        code(File::create(at.place.join(".asya-drive-tmp-1"))),
        Some(Errno::PERM.raw_os_error())
    );
    let path = at.place.join("a");
    fs::write(&path, "x").unwrap();
    let set = |name: &str| rustix::fs::setxattr(&path, name, b"1", XattrFlags::empty());
    assert_eq!(set(asya_drive_vfs::ATTRIBUTE), Err(Errno::PERM));
    set("user.tag").unwrap();
    let mut listed = vec![0; 4096];
    let length = rustix::fs::listxattr(&path, &mut listed[..]).unwrap();
    assert_eq!(&listed[..length], b"user.tag\0");
    let length = rustix::fs::getxattr(&path, "user.tag", &mut listed[..]).unwrap();
    assert_eq!(&listed[..length], b"1");
    rustix::fs::removexattr(&path, "user.tag").unwrap();
}

#[test]
fn the_sync_folders_rights_do_not_reach_the_storage() {
    let Some(at) = mounted() else { return };
    let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o777;
    // Looked at first, as every such program does: until then the kernel does not know whose folder it is, and refuses
    // by itself.
    assert_eq!(mode(&at.place), 0o700);
    fs::set_permissions(&at.place, PermissionsExt::from_mode(0o755)).unwrap();
    assert_eq!((mode(&at.place), mode(&at.storage)), (0o700, 0o700));
    // The folder can be shown again at the next start.
    Storage::open(&at.storage).unwrap();
    // One that was opened in the storage itself is closed again before that.
    fs::set_permissions(&at.storage, PermissionsExt::from_mode(0o755)).unwrap();
    assert!(Storage::open(&at.storage).is_err());
    Storage::close_to_others(&at.storage).unwrap();
    Storage::open(&at.storage).unwrap();
    // The mount itself is no storage.
    assert!(Storage::close_to_others(&at.place).is_err());
}

#[test]
fn an_open_file_stays_the_same_when_another_takes_its_place() {
    let Some(at) = mounted() else { return };
    let path = at.place.join("a");
    fs::write(&path, "old").unwrap();
    let open = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    // As the engine brings a new version.
    fs::write(at.storage.join(".asya-drive-tmp-1"), "newer").unwrap();
    fs::rename(at.storage.join(".asya-drive-tmp-1"), at.storage.join("a")).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"newer");
    open.write_all_at(b"OLD", 0).unwrap();
    let mut old = [0; 3];
    open.read_exact_at(&mut old, 0).unwrap();
    assert_eq!(&old, b"OLD");
    assert_eq!(fs::read(at.storage.join("a")).unwrap(), b"newer");
    // Without any name at all.
    let open = File::options().read(true).write(true).open(&path).unwrap();
    fs::remove_file(&path).unwrap();
    open.set_len(3).unwrap();
    assert_eq!(open.metadata().unwrap().len(), 3);
}

#[test]
fn a_file_is_fetched_without_being_opened() {
    let Some(at) = mounted() else { return };
    at.online_only("a", "a", 2);
    std::os::unix::fs::symlink("a", at.storage.join("link")).unwrap();
    at.answers(Answer::Give(b"ok".to_vec()));
    let fetch = |path: &str| {
        let (send, came) = channel();
        at.served
            .fetch(Path::new(path), move |result| send.send(result).unwrap());
        came.recv_timeout(LONG).unwrap()
    };
    assert_eq!(fetch("a"), Ok(()));
    assert_eq!(fetch("a"), Ok(()));
    assert!(fetch("link").is_err() && fetch("none").is_err() && fetch("../storage/a").is_err());
    assert_eq!(at.fetches(), 1);
}

#[test]
fn a_folder_in_use_is_unmounted_and_served_to_the_end() {
    let Some(at) = mounted() else { return };
    fs::write(at.place.join("a"), "content").unwrap();
    let mut open = File::open(at.place.join("a")).unwrap();
    at.served.stop();
    unmount(&at.place).unwrap();
    assert!(!is_mounted(&at.place).unwrap());
    assert_eq!(names(&at.place), [NOTE]);
    assert_eq!(
        at.served.wait(Duration::from_millis(200)),
        Finished::StillInUse
    );
    let mut text = String::new();
    open.read_to_string(&mut text).unwrap();
    assert_eq!(text, "content");
    drop(open);
    assert_eq!(at.served.wait(LONG), Finished::Ended);
}

#[test]
fn what_a_dead_daemon_left_is_taken_away() {
    if !possible() {
        return;
    }
    let (_folder, place, _) = folders();
    drop(mount(&place).unwrap());
    assert!(is_mounted(&place).unwrap());
    assert_eq!(
        code(fs::read_dir(&place)),
        Some(Errno::NOTCONN.raw_os_error())
    );
    let device = mount(&place).unwrap();
    drop(device);
    unmount(&place).unwrap();
    assert!(!is_mounted(&place).unwrap());
    assert_eq!(names(&place), [NOTE]);
    assert_eq!(fs::metadata(&place).unwrap().mode() & 0o777, 0o500);
    fs::set_permissions(&place, PermissionsExt::from_mode(0o700)).unwrap();
}

#[test]
fn a_name_that_is_no_text_passes_too() {
    let Some(at) = mounted() else { return };
    let name = OsStr::from_bytes(b"caf\xe9");
    fs::write(at.place.join(name), "x").unwrap();
    assert_eq!(fs::read(at.storage.join(name)).unwrap(), b"x");
}

/// Opens and reads a file on a thread of its own.
fn reader(path: &Path) -> thread::JoinHandle<io::Result<Vec<u8>>> {
    let path = path.to_owned();
    thread::spawn(move || fs::read(path))
}

/// The fetch that goes on. When a hold needed a second try, the program had asked once more, and that ended too.
fn under_way(begun: &Receiver<(Wanted, Filling)>) -> (Wanted, Filling) {
    loop {
        let (wanted, filling) = begun.recv_timeout(LONG).unwrap();
        if !filling.is_stopped() {
            return (wanted, filling);
        }
    }
}

/// Long enough for a thread to come as far as the door.
fn a_moment() {
    thread::sleep(Duration::from_millis(200));
}

#[test]
fn space_is_given_back_only_while_nobody_uses_the_file() {
    let Some(at) = mounted() else { return };
    let path = at.place.join("a");
    fs::write(&path, "content").unwrap();
    let try_it = || at.served.hold(Path::new("a"), Purpose::Free);
    let open = File::open(&path).unwrap();
    assert!(matches!(try_it(), Err(NotHeld::InUse)));
    drop(open);
    let held = at.hold("a", Purpose::Free);
    assert!(matches!(try_it(), Err(NotHeld::InUse)));
    let waits = reader(&path);
    let seen = held.seen().unwrap();
    let mut content = vec![0; 7];
    held.file().read_exact_at(&mut content, 0).unwrap();
    assert_eq!(content, b"content");
    a_moment();
    assert!(!waits.is_finished());
    assert!(matches!(
        held.free(&mark("a", 8), &seen),
        Err(NotDone::Changed)
    ));
    held.free(&mark("a", 7), &seen).unwrap();
    assert_eq!(held.mark().unwrap(), Marked::OnlineOnly(mark("a", 7)));
    assert_eq!(held.seen().unwrap().size, 0);
    at.answers(Answer::Give(content));
    drop(held);
    assert_eq!(waits.join().unwrap().unwrap(), b"content");
    assert_eq!(at.fetches(), 1);
}

#[test]
fn space_is_not_given_back_when_anything_is_different() {
    let Some(at) = mounted() else { return };
    fs::write(at.place.join("a"), "content").unwrap();
    fs::hard_link(at.place.join("a"), at.place.join("b")).unwrap();
    let held = at.hold("a", Purpose::Free);
    let seen = held.seen().unwrap();
    assert!(matches!(
        held.free(&mark("a", 7), &seen),
        Err(NotDone::SeveralNames)
    ));
    fs::remove_file(at.storage.join("b")).unwrap();
    // The number of names is a part of what was seen.
    assert!(matches!(
        held.free(&mark("a", 7), &seen),
        Err(NotDone::Changed)
    ));
    let seen = held.seen().unwrap();
    held.file().write_all_at(b"CONTENT", 0).unwrap();
    assert!(matches!(
        held.free(&mark("a", 7), &seen),
        Err(NotDone::Changed)
    ));
    // A program that goes to the storage itself and waits there for the lease.
    let outside = reader(&at.storage.join("a"));
    let other = mark("other", 1);
    soon(|| matches!(held.renew(&other, &other), Err(NotDone::InUse)));
    let seen = held.seen().unwrap();
    assert!(matches!(
        held.free(&mark("a", 7), &seen),
        Err(NotDone::InUse)
    ));
    drop(held);
    assert_eq!(outside.join().unwrap().unwrap(), b"CONTENT");
    assert_eq!(at.marked("a"), Marked::No);
    for path in ["none", "../storage/a", "", "/etc/passwd"] {
        let held = at.served.hold(Path::new(path), Purpose::Free);
        assert!(matches!(held, Err(NotHeld::NotThere)), "{path}");
    }
}

/// The program has looked the file up already, as a short one, when it becomes a longer one.
#[test]
fn what_is_added_goes_to_the_end_of_the_new_version() {
    let Some(at) = mounted() else { return };
    let path = at.online_only("a", "a", 3);
    let held = at.hold("a", Purpose::Renew);
    let adds = {
        let path = path.clone();
        thread::spawn(move || {
            let mut open = OpenOptions::new().append(true).open(path)?;
            open.write_all(b"!")
        })
    };
    a_moment();
    assert!(!adds.is_finished());
    assert!(matches!(
        held.renew(&mark("b", 6), &mark("c", 6)),
        Err(NotDone::Changed)
    ));
    held.renew(&mark("a", 3), &mark("b", 6)).unwrap();
    at.answers(Answer::Give(b"longer".to_vec()));
    drop(held);
    adds.join().unwrap().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"longer!");
    assert_eq!(at.fetches(), 1);
}

#[test]
fn a_new_version_ends_the_fetch_of_the_old_one_and_nobody_notices() {
    let Some(at) = mounted() else { return };
    let begun = at.hands();
    let path = at.online_only("a", "a", 3);
    let waits = reader(&path);
    let (_, mut old) = begun.recv_timeout(LONG).unwrap();
    old.write(b"old").unwrap();
    let held = at.hold("a", Purpose::Renew);
    assert!(old.is_stopped());
    held.renew(&mark("a", 3), &mark("b", 6)).unwrap();
    drop(held);
    let (wanted, mut new) = under_way(&begun);
    assert_eq!(wanted.mark, mark("b", 6));
    new.write(b"longer").unwrap();
    new.done().unwrap();
    assert_eq!(waits.join().unwrap().unwrap(), b"longer");
}

/// The engine may need several tries to have a file for itself, and each ends the fetch. The kernel tries again once.
#[test]
fn a_program_waits_through_every_hold_that_ends_its_fetch() {
    let Some(at) = mounted() else { return };
    let begun = at.hands();
    let path = at.online_only("a", "a", 3);
    let ends_often = || {
        for _ in 0..4 {
            let (_, old) = begun.recv_timeout(LONG).unwrap();
            let held = at.hold("a", Purpose::Renew);
            assert!(old.is_stopped());
            drop(held);
        }
    };
    let dates = {
        let path = path.clone();
        thread::spawn(move || {
            let then = Timespec {
                tv_sec: 1_500_000_000,
                tv_nsec: 0,
            };
            let times = Timestamps {
                last_access: then,
                last_modification: then,
            };
            utimensat(CWD, &path, &times, AtFlags::empty())
        })
    };
    ends_often();
    let (_, mut new) = under_way(&begun);
    // Another program comes to wait for the same.
    let waits = reader(&path);
    a_moment();
    let held = at.hold("a", Purpose::Renew);
    assert!(new.is_stopped());
    drop(held);
    ends_often();
    (_, new) = under_way(&begun);
    new.write(b"new").unwrap();
    new.done().unwrap();
    dates.join().unwrap().unwrap();
    assert_eq!(waits.join().unwrap().unwrap(), b"new");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let since = modified.duration_since(std::time::UNIX_EPOCH).unwrap();
    assert_eq!(since.as_secs(), 1_500_000_000);
}

#[test]
fn an_online_only_file_is_taken_away_and_nothing_else() {
    let Some(at) = mounted() else { return };
    let path = at.online_only("a", "a", 3);
    let held = at.hold("a", Purpose::Remove);
    assert!(matches!(held.remove(&mark("b", 3)), Err(NotDone::Changed)));
    let waits = reader(&path);
    a_moment();
    held.remove(&mark("a", 3)).unwrap();
    drop(held);
    assert_eq!(
        code(waits.join().unwrap()),
        Some(Errno::NOENT.raw_os_error())
    );
    assert_eq!(names(&at.storage), [""; 0]);

    // The user puts a file of the same name there.
    let path = at.online_only("a", "a", 3);
    let held = at.hold("a", Purpose::Remove);
    fs::write(at.place.join("mine"), "mine").unwrap();
    fs::rename(at.place.join("mine"), &path).unwrap();
    assert!(matches!(held.remove(&mark("a", 3)), Err(NotDone::Changed)));
    drop(held);
    assert_eq!(fs::read(&path).unwrap(), b"mine");
    assert_eq!(at.fetches(), 0);
}

#[test]
fn a_mark_from_elsewhere_costs_no_content() {
    let Some(at) = mounted() else { return };
    let path = at.online_only("a", "a", 9);
    let mut stored = (OpenOptions::new().append(true))
        .open(at.storage.join("a"))
        .unwrap();
    stored.write_all(b"mine").unwrap();
    drop(stored);
    at.drive.strange.store(true, Ordering::SeqCst);
    assert_eq!(code(fs::read(&path)), Some(Errno::IO.raw_os_error()));
    let added = OpenOptions::new().append(true).open(&path);
    assert_eq!(code(added), Some(Errno::IO.raw_os_error()));
    assert_eq!(fs::read(at.storage.join("a")).unwrap(), b"mine");
    assert_eq!(at.fetches(), 0);
}

#[test]
fn what_a_crash_left_in_a_file_is_no_part_of_it() {
    let Some(at) = mounted() else { return };
    let path = at.online_only("a", "a", 4);
    let mut stored = (OpenOptions::new().append(true))
        .open(at.storage.join("a"))
        .unwrap();
    stored.write_all(b"half of something longer").unwrap();
    drop(stored);
    assert_eq!(fs::metadata(&path).unwrap().len(), 4);
    at.answers(Answer::Give(b"new!".to_vec()));
    assert_eq!(fs::read(&path).unwrap(), b"new!");
}

#[test]
fn a_file_may_be_renamed_and_deleted_while_it_is_fetched() {
    let Some(at) = mounted() else { return };
    let begun = at.hands();
    for delete in [false, true] {
        let path = at.online_only("a", "a", 4);
        let waits = reader(&path);
        let (_, mut to) = begun.recv_timeout(LONG).unwrap();
        to.write(b"co").unwrap();
        if delete {
            fs::remove_file(&path).unwrap();
        } else {
            fs::rename(&path, at.place.join("b")).unwrap();
        }
        to.write(b"me").unwrap();
        to.done().unwrap();
        assert_eq!(waits.join().unwrap().unwrap(), b"come");
    }
    assert_eq!(names(&at.place), ["b"]);
    assert_eq!(at.marked("b"), Marked::No);
}

#[test]
fn a_file_never_looks_shorter_than_it_is() {
    let Some(at) = mounted() else { return };
    let begun = at.hands();
    let path = at.online_only("a", "a", 400_000);
    let waits = reader(&path);
    let (_, mut to) = begun.recv_timeout(LONG).unwrap();
    let fills = thread::spawn(move || {
        for _ in 0..400 {
            to.write(&[7; 1000]).unwrap();
        }
        to.done().unwrap();
    });
    while !waits.is_finished() {
        assert_eq!(fs::metadata(&path).unwrap().len(), 400_000);
    }
    fills.join().unwrap();
    assert_eq!(waits.join().unwrap().unwrap().len(), 400_000);
}

#[test]
fn a_truncate_that_waits_can_be_stopped() {
    let Some(at) = mounted() else { return };
    let begun = at.hands();
    let path = at.online_only("a", "a", 4);
    let script = "import os, sys; os.truncate(sys.argv[1], 2)";
    let mut python = (Command::new("python3").args(["-I", "-c", script]))
        .arg(&path)
        .spawn()
        .unwrap();
    let (_, to) = begun.recv_timeout(LONG).unwrap();
    python.kill().unwrap();
    python.wait().unwrap();
    soon(|| to.is_stopped());
    assert_eq!(at.marked("a"), Marked::OnlineOnly(mark("a", 4)));
}

/// What programs do with files besides reading and writing: databases, office programs, copying.
#[test]
fn the_other_ways_to_use_a_file_work() {
    let Some(at) = mounted() else { return };
    let path = at.online_only("a", "a", 8192);
    at.answers(Answer::Give(vec![b'.'; 8192]));
    let script = r#"
import errno, fcntl, mmap, os, sys
path = sys.argv[1]
with open(path, "r+b") as file:
    with mmap.mmap(file.fileno(), 0) as shared:
        shared[4096:4100] = b"mmap"
        shared.flush()
    file.seek(4096)
    assert file.read(4) == b"mmap"
    os.posix_fallocate(file.fileno(), 0, 12288)
    assert os.stat(path).st_size == 12288
    fcntl.flock(file, fcntl.LOCK_EX)
    with open(path, "rb") as other:
        try:
            fcntl.flock(other, fcntl.LOCK_SH | fcntl.LOCK_NB)
            sys.exit("a second lock was given")
        except BlockingIOError:
            pass
    fcntl.lockf(file, fcntl.LOCK_EX, 10, 0)
direct = os.open(path, os.O_RDONLY | os.O_DIRECT)
page = mmap.mmap(-1, 4096)
assert os.preadv(direct, [page], 4096) == 4096
assert page[:4] == b"mmap"
copy = os.open(path + " copy", os.O_WRONLY | os.O_CREAT, 0o600)
try:
    assert os.copy_file_range(direct, copy, 4096, 4096, 0) > 0
except OSError as problem:
    # Python's own answer where the kernel does not copy: programs then read and write.
    assert problem.errno in (errno.ENOSYS, errno.EXDEV, errno.EOPNOTSUPP), problem
"#;
    let done = (Command::new("python3").args(["-I", "-c", script]))
        .arg(&path)
        .status()
        .unwrap();
    assert!(done.success());
    let stored = fs::read(at.storage.join("a")).unwrap();
    assert_eq!((stored.len(), &stored[4096..4100]), (12_288, &b"mmap"[..]));
    assert_eq!(at.fetches(), 1);
}

#[test]
fn a_folder_with_a_file_being_written_is_in_use_and_not_full() {
    let Some(at) = mounted() else { return };
    fs::create_dir(at.place.join("sub")).unwrap();
    fs::write(at.storage.join("sub/.asya-drive-tmp-1"), "x").unwrap();
    assert_eq!(names(&at.place.join("sub")), [""; 0]);
    assert_eq!(
        code(fs::remove_dir(at.place.join("sub"))),
        Some(Errno::BUSY.raw_os_error())
    );
    fs::remove_file(at.storage.join("sub/.asya-drive-tmp-1")).unwrap();
    fs::remove_dir(at.place.join("sub")).unwrap();
}

#[test]
fn the_limit_for_open_files_is_raised_to_the_most() {
    let most = raise_file_limit().unwrap();
    let now = rustix::process::getrlimit(rustix::process::Resource::Nofile);
    assert_eq!((now.current, now.maximum), (most, most));
}
