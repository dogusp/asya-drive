//! The mounting program on a bus of the test's own: whom it serves, and what it does when the daemon is gone. The
//! daemon's check itself is tested in `asya-drive-ipc`; here a debug build takes the owner of the daemon's name for it.

#![cfg(all(target_os = "linux", debug_assertions))]
#![allow(clippy::unwrap_used, clippy::print_stderr, reason = "tests")]

use std::{
    io::{BufRead as _, BufReader, Write as _},
    os::{
        fd::OwnedFd,
        unix::{fs::PermissionsExt, net::UnixStream},
    },
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use asya_drive_ipc::{BUS_NAME, DEVELOPMENT_VARIABLE, OwnerCheck};
use asya_drive_test_bus::{TestBus, wait_for_owner};
use asya_drive_vfs::{
    Contents, FetchFailed, FileId, Filling, Finished, MOUNT_NAME, MOUNT_PATH, Mark, Moment,
    MountFailed, MountId, Mounter, Served, State, Storage, Wanted, is_mounted, mounted_at,
    places_of, prepare, set, start, unmount,
};
use rustix::process::{Pid, Signal, kill_process};

const LONG: Duration = Duration::from_secs(20);

/// One of these tests at a time. The kernel gives the number of a mount that is gone to the next one, whoever asks for it,
/// and a mounting program takes away what has the number it was told. A user has one such program; each of these tests
/// has its own, which would take away the mount of another test.
static ALONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Running(Child);

/// The mounting program of a test, which is alone for as long as it has this.
struct Program {
    running: Running,
    _alone: tokio::sync::MutexGuard<'static, ()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The mounting program of these tests is in no unit, so its owner is taken as it is.
fn mounter(connection: &zbus::Connection) -> Mounter {
    Mounter::new(connection, OwnerCheck::unchecked_for_development())
}

/// Whether this machine is to have mounts. Without `/dev/fuse` or `fusermount3` the tests then fail and say why.
fn possible() -> bool {
    if std::env::var_os("ASYA_DRIVE_TEST_NO_FUSE").is_some_and(|value| !value.is_empty()) {
        eprintln!("SKIPPED: ASYA_DRIVE_TEST_NO_FUSE is set");
        return false;
    }
    true
}

fn place(folder: &Path) -> PathBuf {
    let place = folder.canonicalize().unwrap().join("place");
    prepare(&place, "x").unwrap();
    place
}

async fn soon(what: impl FnMut() -> bool) {
    let mut what = what;
    let wait = async {
        while !what() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    tokio::time::timeout(LONG, wait).await.unwrap();
}

/// So that the temporary folder can be deleted.
fn open_again(place: &Path) {
    std::fs::set_permissions(place, PermissionsExt::from_mode(0o700)).unwrap();
}

/// A bus with the mounting program, and a connection that owns the daemon's name.
async fn asked() -> (Program, zbus::Connection, TestBus) {
    let alone = ALONE.lock().await;
    let bus = TestBus::builder().start_or_fail();
    let program = (bus.command(env!("CARGO_BIN_EXE_asya-drive-mount")))
        .env(DEVELOPMENT_VARIABLE, "1")
        .spawn()
        .unwrap();
    let program = Program {
        running: Running(program),
        _alone: alone,
    };
    let daemon = bus.connect().await.unwrap();
    daemon.request_name(BUS_NAME).await.unwrap();
    wait_for_owner(&daemon, MOUNT_NAME, LONG).await.unwrap();
    (program, daemon, bus)
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_daemon_is_served() {
    let (_program, daemon, bus) = asked().await;
    let folder = tempfile::tempdir().unwrap();
    let stranger = mounter(&bus.connect().await.unwrap());
    let refused = stranger.mount(folder.path()).await.unwrap_err();
    assert!(refused.to_string().contains("only the daemon"), "{refused}");
    assert!(stranger.unmount(folder.path()).await.is_err());
    // The daemon gets as far as the place, which was not prepared.
    let refused = mounter(&daemon).mount(folder.path()).await.unwrap_err();
    assert!(matches!(refused, MountFailed::PlaceTaken(_)), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_goes_with_the_daemon_that_asked_for_it() {
    if !possible() {
        return;
    }
    let (mut program, daemon, _bus) = asked().await;
    let folder = tempfile::tempdir().unwrap();
    let place = place(folder.path());
    let asks = mounter(&daemon);
    let device = asks.mount(&place).await.unwrap();
    assert!(is_mounted(&place).unwrap());
    asks.unmount(&place).await.unwrap();
    assert!(!is_mounted(&place).unwrap());
    drop(device);
    let device = asks.mount(&place).await.unwrap();
    drop(asks);
    daemon.close().await.unwrap();
    drop(device);
    soon(|| !is_mounted(&place).unwrap()).await;
    // And the program too: the next daemon may be a newer one, and gets a newer one.
    soon(|| {
        (program.running.0)
            .try_wait()
            .unwrap()
            .is_some_and(|done| done.success())
    })
    .await;
    open_again(&place);
}

/// Two `SharePoint` libraries of one organisation, side by side in an ordinary folder, and one name begins as the other does.
#[tokio::test(flavor = "multi_thread")]
async fn of_two_mounts_side_by_side_one_can_go_alone() {
    if !possible() {
        return;
    }
    let (_program, daemon, _bus) = asked().await;
    let folder = tempfile::tempdir().unwrap();
    let real = folder.path().canonicalize().unwrap();
    let [goes, stays] = ["Marketing", "Marketing - Documents"].map(|name| {
        let place = real.join(name);
        prepare(&place, "x").unwrap();
        place
    });
    std::fs::write(real.join("beside"), "beside").unwrap();
    let asks = mounter(&daemon);
    let first = asks.mount(&goes).await.unwrap();
    let second = asks.mount(&stays).await.unwrap();
    let id = mounted_at(&stays).unwrap().unwrap();
    assert_ne!(mounted_at(&goes).unwrap().unwrap(), id);

    asks.unmount(&goes).await.unwrap();
    drop(first);
    assert!(!is_mounted(&goes).unwrap());
    assert_eq!(mounted_at(&stays).unwrap(), Some(id));
    assert_eq!(places_of(id).unwrap(), std::slice::from_ref(&stays));
    let beside = std::fs::read_to_string(real.join("beside")).unwrap();
    assert_eq!(beside, "beside");

    // It comes back beside the other, and both go with the daemon.
    let first = asks.mount(&goes).await.unwrap();
    assert!(is_mounted(&goes).unwrap() && is_mounted(&stays).unwrap());
    drop(asks);
    daemon.close().await.unwrap();
    drop((first, second));
    soon(|| !is_mounted(&goes).unwrap() && !is_mounted(&stays).unwrap()).await;
    open_again(&goes);
    open_again(&stays);
}

/// A folder above it is renamed while it is mounted: the path it was made at leads nowhere, and it goes all the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_mount_is_found_when_a_folder_above_it_was_renamed() {
    if !possible() {
        return;
    }
    let (_program, daemon, _bus) = asked().await;
    let folder = tempfile::tempdir().unwrap();
    let real = folder.path().canonicalize().unwrap();
    let (old, new) = (real.join("old"), real.join("new"));
    std::fs::create_dir(&old).unwrap();
    let before = place(&old);
    let after = new.join(before.file_name().unwrap());
    let asks = mounter(&daemon);
    let device = asks.mount(&before).await.unwrap();
    let id = mounted_at(&before).unwrap().unwrap();
    std::fs::rename(&old, &new).unwrap();
    assert_eq!(places_of(id).unwrap(), std::slice::from_ref(&after));
    assert!(asks.unmount(&before).await.is_err(), "nothing is there");
    asks.unmount_all_of(id).await.unwrap();
    // Not a second time: the kernel may have given the number to a mount of another test by now.
    assert!(!is_mounted(&after).unwrap());
    drop(device);

    // The daemon ends without a word, and its folder was renamed too.
    let device = asks.mount(&after).await.unwrap();
    std::fs::rename(&new, &old).unwrap();
    drop(asks);
    daemon.close().await.unwrap();
    drop(device);
    soon(|| !is_mounted(&before).unwrap()).await;
    open_again(&before);
}

#[tokio::test(flavor = "multi_thread")]
async fn told_to_end_it_leaves_the_folders_of_a_daemon_that_runs() {
    if !possible() {
        return;
    }
    let (mut program, daemon, _bus) = asked().await;
    let folder = tempfile::tempdir().unwrap();
    let place = place(folder.path());
    let device = mounter(&daemon).mount(&place).await.unwrap();
    kill_process(Pid::from_child(&program.running.0), Signal::TERM).unwrap();
    soon(|| {
        (program.running.0)
            .try_wait()
            .unwrap()
            .is_some_and(|done| done.success())
    })
    .await;
    assert!(is_mounted(&place).unwrap());
    drop(device);
    unmount(&place).unwrap();
    open_again(&place);
}

/// A drive with nothing on it.
struct Nothing;

impl Contents for Nothing {
    fn knows(&self, _: FileId, _: &Mark) -> bool {
        false
    }

    fn cutting(&self, _: FileId, _: &Mark) -> Result<(), FetchFailed> {
        Ok(())
    }

    fn was_cut(&self, _: FileId, _: &Mark, _: bool) {}

    fn fetch(&self, _: Wanted, _: Filling) {}

    fn state(&self, _: &Path) -> Option<State> {
        None
    }
}

/// A program that changes a file in a memory map and never says that it is to be written.
struct Mapping {
    program: Running,
    tell: ChildStdin,
    hear: BufReader<ChildStdout>,
}

impl Mapping {
    /// Changes the first bytes to each line it gets, and answers when that is done.
    fn of(file: &Path) -> Self {
        let script = "import mmap, sys\n\
            file = open(sys.argv[1], 'r+b')\n\
            bytes = mmap.mmap(file.fileno(), 0)\n\
            file.close()\n\
            for line in sys.stdin.buffer:\n    \
                line = line.strip()\n    \
                bytes[:len(line)] = line\n    \
                print('done', flush=True)\n";
        let mut program = Command::new("python3")
            .args(["-I", "-c", script])
            .arg(file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tell, hear) = (
            program.stdin.take().unwrap(),
            program.stdout.take().unwrap(),
        );
        Self {
            program: Running(program),
            tell,
            hear: BufReader::new(hear),
        }
    }

    fn change(&mut self, to: &str) {
        writeln!(self.tell, "{to}").unwrap();
        let mut answer = String::new();
        self.hear.read_line(&mut answer).unwrap();
        assert_eq!(answer, "done\n");
    }
}

/// A drive that knows every mark and has the same content for each.
struct Giving;

impl Contents for Giving {
    fn knows(&self, _: FileId, _: &Mark) -> bool {
        true
    }

    fn cutting(&self, _: FileId, _: &Mark) -> Result<(), FetchFailed> {
        Ok(())
    }

    fn was_cut(&self, _: FileId, _: &Mark, _: bool) {}

    fn fetch(&self, _: Wanted, mut to: Filling) {
        to.write(b"came").unwrap();
        to.done().unwrap();
    }

    fn state(&self, _: &Path) -> Option<State> {
        None
    }
}

/// Mounts something of another type over `folder`, which nobody serves. Not over a mount of ours: only root could, as the
/// kernel shows it to nobody but the user, and to `fusermount3` neither.
fn cover(folder: &Path) {
    let (ours, theirs) = UnixStream::pair().unwrap();
    let done = Command::new("fusermount3")
        .args(["-o", "rw,nosuid,nodev,fsname=another,subtype=another", "--"])
        .arg(folder)
        .env("_FUSE_COMMFD", "0")
        .stdin(Stdio::from(OwnedFd::from(theirs)))
        .status()
        .unwrap();
    assert!(done.success());
    drop(ours);
}

/// A served folder with the file `a`, which holds `before`.
async fn shown(
    asks: &Mounter,
    folder: &Path,
    contents: impl Contents,
) -> (Served, MountId, PathBuf, PathBuf) {
    let place = place(folder);
    let storage = place.with_file_name("storage");
    std::fs::create_dir(&storage).unwrap();
    open_again(&storage);
    std::fs::write(storage.join("a"), "before").unwrap();
    let opened = Storage::open(&storage).unwrap();
    // It may end with an error: one test cuts the connection.
    let served = start(asks, &place, opened, Arc::new(contents), |_| ()).await;
    let (served, id) = (served.unwrap(), mounted_at(&place).unwrap().unwrap());
    // Older kernels do not say it.
    assert!(served.id().is_none_or(|known| known == id));
    (served, id, place, storage)
}

/// The kernel keeps such a change for up to half a minute, and nobody would answer for the mount by then.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_program_changed_in_a_memory_map_is_there_after_the_end() {
    if !possible() {
        return;
    }
    let (_program, daemon, _bus) = asked().await;
    let asks = mounter(&daemon);
    let folder = tempfile::tempdir().unwrap();
    let (served, id, place, storage) = shown(&asks, folder.path(), Nothing).await;
    let file = place.join("a");
    // Beside the runtime: the mount is asked from here.
    let mut maps = tokio::task::spawn_blocking(move || {
        let mut maps = Mapping::of(&file);
        maps.change("change");
        maps
    })
    .await
    .unwrap();
    let kept = || std::fs::read_to_string(storage.join("a")).unwrap();
    assert_eq!(kept(), "before", "it is still in the kernel alone");
    let ended = served.end(&asks, id, Duration::from_millis(200)).await;
    assert_eq!(ended.unwrap(), Finished::StillInUse);
    assert_eq!(kept(), "change");
    assert!(!is_mounted(&place).unwrap());

    // It goes on in the folder that is no longer shown, until the last moment.
    let mut maps = tokio::task::spawn_blocking(move || {
        maps.change("latest");
        maps
    })
    .await
    .unwrap();
    assert!(served.write_back(id, LONG).await);
    assert_eq!(kept(), "latest");
    drop(maps.tell);
    maps.program.0.wait().unwrap();
    assert_eq!(served.wait(LONG), Finished::Ended);
    // Once more does nothing, also not to a mount that has its number by now.
    let again = served.end(&asks, id, LONG).await;
    assert_eq!(again.unwrap(), Finished::Ended);
    assert!(served.write_back(id, LONG).await);
    open_again(&place);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_cannot_be_unmounted_goes_on_fetching() {
    if !possible() {
        return;
    }
    let (_program, daemon, _bus) = asked().await;
    let asks = mounter(&daemon);
    let folder = tempfile::tempdir().unwrap();
    let (served, id, place, storage) = shown(&asks, folder.path(), Giving).await;
    for name in ["first", "second"] {
        let modified = Moment {
            seconds: 1_600_000_000,
            nanos: 0,
        };
        let mark = Mark::new(name, "a", 4, modified).unwrap();
        set(
            &std::fs::File::create_new(storage.join(name)).unwrap(),
            &mark,
        )
        .unwrap();
    }
    let read = |name: &str| {
        let path = place.join(name);
        tokio::task::spawn_blocking(move || std::fs::read(path))
    };
    assert_eq!(read("first").await.unwrap().unwrap(), b"came");

    let above = place.parent().unwrap().to_owned();
    let at = above.clone();
    tokio::task::spawn_blocking(move || cover(&at))
        .await
        .unwrap();
    let refused = served.end(&asks, id, LONG).await.unwrap_err();
    assert!(refused.to_string().contains("something else"), "{refused}");
    let uncovered = Command::new("fusermount3")
        .args(["-u", "-z", "--"])
        .arg(&above)
        .status()
        .unwrap();
    assert!(uncovered.success());
    assert_eq!(mounted_at(&place).unwrap(), Some(id));
    assert_eq!(read("second").await.unwrap().unwrap(), b"came");

    // Whoever asks for the end and does not wait for it gets it all the same.
    let given_up = tokio::time::timeout(Duration::ZERO, served.end(&asks, id, LONG)).await;
    drop(given_up);
    soon(|| !is_mounted(&place).unwrap()).await;
    let again = served.end(&asks, id, LONG).await;
    assert_eq!(again.unwrap(), Finished::Ended);
    open_again(&place);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_mount_whose_connection_is_cut_has_ended() {
    if !possible() {
        return;
    }
    let (_program, daemon, _bus) = asked().await;
    let asks = mounter(&daemon);
    let folder = tempfile::tempdir().unwrap();
    let (served, id, place, _) = shown(&asks, folder.path(), Nothing).await;
    // The folder is there also where nothing is mounted on it, as in most containers. Now it has ours, or shows none.
    let shows_some = std::fs::read_dir("/sys/fs/fuse/connections")
        .is_ok_and(|mut connections| connections.next().is_some());
    if !shows_some {
        eprintln!("SKIPPED: this system does not show its FUSE connections");
        assert!(id.abort().is_err());
        assert_eq!(served.end(&asks, id, LONG).await.unwrap(), Finished::Ended);
        open_again(&place);
        return;
    }
    id.abort().unwrap();
    assert_eq!(served.wait(LONG), Finished::Ended);
    let look = place.join("a");
    let looked = tokio::task::spawn_blocking(move || std::fs::metadata(look)).await;
    assert!(looked.unwrap().is_err());
    asks.unmount_all_of(id).await.unwrap();
    assert!(!is_mounted(&place).unwrap());
    open_again(&place);
}

/// Another program under the mounting program's name.
struct Impostor {
    asked: Arc<AtomicUsize>,
    ends: Vec<UnixStream>,
}

#[zbus::interface(name = "io.github.dogusp.AsyaDrive.Mount1")]
impl Impostor {
    fn mount(&mut self, place: Vec<u8>) -> zbus::OwnedFd {
        drop(place);
        self.asked.fetch_add(1, Ordering::SeqCst);
        let (one, other) = UnixStream::pair().unwrap();
        self.ends.push(one);
        OwnedFd::from(other).into()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_impostor_is_not_asked_and_what_it_sends_is_not_served() {
    let bus = TestBus::builder().start_or_fail();
    let asked = Arc::new(AtomicUsize::new(0));
    let impostor = bus.connect().await.unwrap();
    let service = Impostor {
        asked: Arc::clone(&asked),
        ends: Vec::new(),
    };
    impostor
        .object_server()
        .at(MOUNT_PATH, service)
        .await
        .unwrap();
    impostor.request_name(MOUNT_NAME).await.unwrap();
    let daemon = bus.connect().await.unwrap();
    let folder = tempfile::tempdir().unwrap();
    let place = place(folder.path());
    // It is not the main process of the installed unit.
    let checked = Mounter::new(&daemon, OwnerCheck::systemd());
    let refused = checked.mount(&place).await.unwrap_err();
    assert!(matches!(refused, MountFailed::System(_)), "{refused:?}");
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    // Even if it passed: a socket is not the device.
    let refused = mounter(&daemon).mount(&place).await.unwrap_err();
    assert!(refused.to_string().contains("device"), "{refused}");
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    open_again(&place);
}
