//! Moving the files of a sync folder, ended at every step as a crash would end it; and an account whose folder is
//! shown by a stand-in for the mount ([`World`]), for the tests of the calls and of the host.
#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    os::unix::fs::{MetadataExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use asya_drive_engine::{
    FileKey, Needed, NoContent, OnlineMark, Placeholders, RemoteId, Shows, Sink, State, Version,
    kept_identity, kept_mark,
};
use asya_drive_ipc::{
    BoxFuture, Event,
    types::{
        AccountState, AdoptResult, ChangeFilesResult, FilesMode, FilesUnavailable,
        FolderCheckResult, FolderProblem, FolderRefusal, SetupResult, WhenOpened, WhenOpenedResult,
    },
};
use asya_drive_local::{Places, RootRecord, Trash};
use asya_drive_state::{
    BaseItem, BaseKind, DeltaItem, DeltaLink, DeltaPage, DriveId, HashKind, ItemId, ItemKind,
    LocalIdentity, LocalState, PageLink, RemoteEntry, Timestamp,
};
use asya_drive_vfs::{ATTRIBUTE, Mark, Marked, Moment, NOTE, prepare};
use proptest::prelude::*;
use rustix::fs::{Mode, OFlags, XattrFlags};
use tempfile::TempDir;
use tokio::sync::mpsc::UnboundedReceiver;

use super::{
    Fetch, Going, Kept, Means, NotShown, OnDemand, Show, Shown, Trouble,
    moves::{self, Known},
};
use crate::{
    databases::tests::shared_with_events,
    file::tests::{onedrive_identity, record},
    shared::{Account, Entry, Live, Runtime, Shared},
    syncing::{
        AccountSync, host,
        record::{FolderRecord, FolderState, Step},
        setup::Left,
        shelf,
        shown::tests::view,
    },
    testing::Session,
    tree::AccountTree,
};

/// Ending the work at one of its steps.
pub(crate) mod crash {
    use std::cell::{Cell, RefCell};

    use super::super::Trouble;

    /// The name of a step, and what is done at it.
    type Meanwhile = (&'static str, Box<dyn FnOnce()>);

    thread_local! {
        /// How many more steps are done before the end; `None`: no end.
        static LEFT: Cell<Option<usize>> = const { Cell::new(None) };
        static AT: RefCell<Option<&'static str>> = const { RefCell::new(None) };
        /// What another program does at the step with this name, once.
        static MEANWHILE: RefCell<Option<Meanwhile>> = const { RefCell::new(None) };
    }

    /// Runs `work`, in which another program does `meanwhile` at the first step called `name`.
    pub(super) fn with_another<T>(
        name: &'static str,
        meanwhile: impl FnOnce() + 'static,
        work: impl FnOnce() -> T,
    ) -> T {
        MEANWHILE.set(Some((name, Box::new(meanwhile))));
        let done = work();
        assert!(MEANWHILE.take().is_none(), "there was no step {name}");
        done
    }

    /// Called by the work at each step.
    pub(crate) fn at(name: &'static str) -> Result<(), Trouble> {
        let meanwhile = MEANWHILE.take();
        match meanwhile {
            Some((at, act)) if at == name => act(),
            other => MEANWHILE.set(other),
        }
        match LEFT.get() {
            None => Ok(()),
            Some(0) => {
                LEFT.set(None);
                AT.set(Some(name));
                Err(Trouble::Disk {
                    what: "go on: a test ended it",
                    source: std::io::Error::other(name),
                })
            }
            Some(left) => {
                LEFT.set(Some(left - 1));
                Ok(())
            }
        }
    }

    /// Runs `work` and ends it at its step number `steps`, from 0. The name of that step; `None` when it had fewer.
    pub(super) fn after<T>(steps: usize, work: impl FnOnce() -> T) -> (T, Option<&'static str>) {
        AT.set(None);
        LEFT.set(Some(steps));
        let done = work();
        LEFT.set(None);
        (done, AT.take())
    }
}

const PLACE: &str = "OneDrive";
const HIDDEN: &str = ".OneDrive (Asya Drive)";
/// The marker of a sync folder.
const MARKER: &str = ".asya-drive-root";

/// A folder that is bound, with files in it.
struct Bound {
    dir: TempDir,
    home: PathBuf,
    record: FolderRecord,
    /// What the state database would know.
    known: Known,
}

/// Binds a new folder at `path` in `home`.
fn bind(dir: &Path, path: &Path, home: &Path) -> RootRecord {
    let mut places = Places::new(home, |_| None, OsStr::new(""));
    places.temporary = vec![dir.join("temporary")];
    places.refuse_memory = false;
    let checked = asya_drive_local::check(path, &places, &[]).unwrap();
    asya_drive_local::bind(&checked.token, &checked.found, &places, &[])
        .unwrap()
        .record()
}

/// The record of the folder at `path`, which is bound as `root`.
fn bound_record(path: &Path, root: &RootRecord) -> FolderRecord {
    let mut record = FolderRecord::binding(path, root, None).unwrap();
    record.state = FolderState::Bound;
    record.merge = false;
    record
}

impl Bound {
    fn new() -> Self {
        let dir = crate::testing::temporary_folder();
        let home = dir.path().join("home");
        crate::testing::private_folder(&home);
        let path = home.join(PLACE);
        let root = bind(dir.path(), &path, &home);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
        Self {
            record: bound_record(&path, &root),
            dir,
            home,
            known: Known::new(),
        }
    }

    fn place(&self) -> PathBuf {
        self.home.join(PLACE)
    }

    fn hidden(&self) -> PathBuf {
        self.home.join(HIDDEN)
    }

    fn trash(&self) -> Trash {
        Trash::new(&self.dir.path().join("data")).home_only()
    }

    /// The record with the storage folder chosen, as far as `step`.
    fn on_the_way(&self, step: Step) -> FolderRecord {
        let mut record = self.record.clone();
        let mut storage = moves::choose(&record).unwrap();
        assert_eq!(storage.folder(), self.hidden());
        storage.step = step;
        record.storage = Some(storage);
        record
    }

    /// A folder whose files are in the storage folder, with its empty place, as after an end of Asya Drive.
    fn stored(self) -> (Self, FolderRecord) {
        let record = self.on_the_way(Step::Into);
        moves::into_storage(&record, &Known::new()).unwrap();
        prepare(&self.place(), "It isn't running.").unwrap();
        (self, record)
    }

    fn write(&self, folder: &Path, files: &[(&str, &[u8])]) {
        assert!(folder.starts_with(self.dir.path()));
        for (path, content) in files {
            let path = folder.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, content).unwrap();
        }
    }
}

/// Makes the file `path` online only, for the version `version` of ten bytes.
fn put_online(path: &Path, version: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let moment = Moment {
        seconds: 1_600_000_000,
        nanos: 0,
    };
    let mark = Mark::new("ID", version, 10, moment).unwrap();
    asya_drive_vfs::set(&fs::File::create_new(path).unwrap(), &mark).unwrap();
}

fn marking(path: &Path) -> Marked {
    asya_drive_vfs::read(fs::File::open(path).unwrap()).unwrap()
}

/// What the state database has of the online-only files in `folder`, when every mark in it is ours.
fn online_in(folder: &Path) -> Known {
    let files = files_in(folder).into_keys();
    files
        .filter_map(|name| {
            let path = folder.join(name);
            match marking(&path) {
                Marked::OnlineOnly(mark) => {
                    let inode = fs::metadata(&path).unwrap().ino();
                    Some((inode, mark.version().to_owned()))
                }
                Marked::No | Marked::Damaged => None,
            }
        })
        .collect()
}

/// Every file below `folder` but our own marker, by its path from there.
fn files_in(folder: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut left = vec![folder.to_owned()];
    while let Some(at) = left.pop() {
        for entry in fs::read_dir(at).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                left.push(path);
            } else if !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".asya-drive-root")
            {
                let name = path.strip_prefix(folder).unwrap();
                files.insert(name.to_str().unwrap().to_owned(), fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// Fails unless each of `contents` is there exactly once, wherever.
fn assert_all_there(bound: &Bound, contents: &[&[u8]], when: &str) {
    let all: Vec<Vec<u8>> = files_in(bound.dir.path()).into_values().collect();
    for content in contents {
        let count = all.iter().filter(|found| found == content).count();
        assert_eq!(count, 1, "{:?} {when}", String::from_utf8_lossy(content));
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().mode() & 0o7777
}

const MINE: &[(&str, &[u8])] = &[
    ("a.txt", b"alpha"),
    ("Work/b.txt", b"beta"),
    ("Work/deep/c.bin", b"gamma"),
];
const CONTENTS: &[&[u8]] = &[b"alpha", b"beta", b"gamma"];

fn mine() -> BTreeMap<String, Vec<u8>> {
    let files = MINE.iter();
    files
        .map(|(path, content)| ((*path).to_owned(), content.to_vec()))
        .collect()
}

/// Does `work` in a new folder of `make` again and again, ended one step later each time, looks with `check` at what
/// that left, and has it done to its end after that. The steps it was ended at.
fn at_every_step(
    make: impl Fn() -> (Bound, FolderRecord),
    work: impl Fn(&Bound, &FolderRecord) -> Result<(), Trouble>,
    check: impl Fn(&Bound, &str),
    end: impl Fn(&Bound),
) -> Vec<&'static str> {
    let mut steps = Vec::new();
    loop {
        let (bound, record) = make();
        let (done, at) = crash::after(steps.len(), || work(&bound, &record));
        let Some(at) = at else {
            done.unwrap();
            end(&bound);
            return steps;
        };
        assert!(done.is_err(), "ended at {at}");
        check(&bound, at);
        // The next start does it again.
        let again = work(&bound, &record);
        assert!(again.is_ok(), "after an end at {at}: {again:?}");
        end(&bound);
        // Also when it was done, and only that was not written down.
        let again = work(&bound, &record);
        assert!(again.is_ok(), "once more after {at}: {again:?}");
        end(&bound);
        steps.push(at);
        assert!(steps.len() < 100, "it does not end");
    }
}

#[test]
fn an_end_at_any_step_of_the_way_into_the_storage_folder_loses_nothing() {
    let steps = at_every_step(
        || {
            let bound = Bound::new();
            bound.write(&bound.place(), MINE);
            let record = bound.on_the_way(Step::Into);
            (bound, record)
        },
        |_, record| moves::into_storage(record, &Known::new()),
        |bound, at| {
            assert_all_there(bound, CONTENTS, at);
            // At one of the two places, and never at both.
            assert_ne!(bound.place().exists(), bound.hidden().exists(), "{at}");
        },
        |bound| {
            assert!(!bound.place().exists());
            assert_eq!(files_in(&bound.hidden()), mine());
            assert_eq!(mode(&bound.hidden()), 0o700);
        },
    );
    let expected = [
        "before the rename",
        "after the rename",
        "before the marks",
        "all is on the disk",
        "after the marks",
    ];
    assert_eq!(steps, expected);
}

#[test]
fn an_end_at_any_step_of_the_way_back_loses_nothing() {
    let steps = at_every_step(
        || {
            let bound = Bound::new();
            bound.write(&bound.place(), MINE);
            bound.stored()
        },
        |_, record| moves::back(record, &Known::new()).map(drop),
        |bound, at| assert_all_there(bound, CONTENTS, at),
        |bound| {
            assert!(!bound.hidden().exists());
            assert_eq!(files_in(&bound.place()), mine());
            assert_eq!(mode(&bound.place()), 0o750, "the permissions it had");
        },
    );
    let expected = [
        "all is on the disk",
        "the place is proved",
        "the note is gone",
        "the place is free",
        "after the way back",
        "the permissions are back",
    ];
    assert_eq!(steps, expected);
}

/// The most of it: files that are here, online only, half downloaded, and with a mark nobody can read.
#[test]
fn an_end_at_any_step_of_giving_files_on_demand_up_loses_nothing() {
    let contents: Vec<&[u8]> = [CONTENTS, &[b"half", b"damaged", b"restored"]].concat();
    let steps = at_every_step(
        || {
            let bound = Bound::new();
            bound.write(&bound.place(), MINE);
            let (mut bound, record) = bound.stored();
            let hidden = bound.hidden();
            put_online(&hidden.join("online.txt"), "v1");
            put_online(&hidden.join("Only/online/x.txt"), "v1");
            put_online(&hidden.join("Work/part.bin"), "v1");
            fs::write(hidden.join("Work/part.bin"), b"half").unwrap();
            fs::write(hidden.join("odd.txt"), b"damaged").unwrap();
            let odd = fs::File::open(hidden.join("odd.txt")).unwrap();
            rustix::fs::fsetxattr(&odd, ATTRIBUTE, b"what?", XattrFlags::empty()).unwrap();
            bound.known = online_in(&hidden);
            // Out of a backup, with the marks they had there: one with its content, and an empty one.
            for name in ["restored.txt", "restored empty.txt"] {
                put_online(&hidden.join(name), "v1");
            }
            fs::write(hidden.join("restored.txt"), b"restored").unwrap();
            (bound, record)
        },
        |bound, record| {
            let place = moves::leave(record, Some(&bound.known), &bound.trash())?;
            assert_eq!(place, bound.place());
            Ok(())
        },
        |bound, at| assert_all_there(bound, &contents, at),
        |bound| {
            assert!(!bound.hidden().exists());
            assert_all_there(bound, &contents, "at the end");
            let mut files = files_in(&bound.place());
            // In the trash, or in the folder when it was ended before it got there; never as if it were whole.
            if let Some(half) = files.remove("Work/part (incomplete).bin") {
                assert_eq!(half, b"half");
            }
            let mut expected = mine();
            expected.insert("odd.txt".to_owned(), b"damaged".to_vec());
            expected.insert("restored.txt".to_owned(), b"restored".to_vec());
            expected.insert("restored empty.txt".to_owned(), Vec::new());
            assert_eq!(files, expected);
            for name in ["odd.txt", "restored.txt", "restored empty.txt"] {
                assert_eq!(marking(&bound.place().join(name)), Marked::No, "{name}");
            }
            assert!(!bound.place().join("Only").exists(), "it had nothing else");
            assert_eq!(mode(&bound.place()), 0o750);
        },
    );
    for step in [
        "put aside",
        "before the trash",
        "cleaned",
        "the place is free",
        "after the way back",
    ] {
        assert!(steps.contains(&step), "{step}: {steps:?}");
    }
    // The last writes are there before anybody finds the files at their place.
    let at = |name: &str| steps.iter().position(|step| *step == name).unwrap();
    assert!(at("all is on the disk") < at("the place is free"));
    assert!(at("the place is free") < at("after the way back"));
}

/// The rename was done and is not on the disk yet: the folder above cannot be read, so it cannot be written there. The
/// next try finds the files at their new place, and is not content with that.
#[test]
fn a_move_that_is_not_on_the_disk_is_not_done() {
    type Work<'a> = &'a dyn Fn(&Bound, &FolderRecord) -> Result<(), Trouble>;

    if rustix::process::geteuid().is_root() {
        // Nothing is closed to it.
        return;
    }
    let close = |bound: &Bound, mode| {
        fs::set_permissions(&bound.home, fs::Permissions::from_mode(mode)).unwrap();
    };
    let into = |bound: &Bound, record: &FolderRecord| moves::into_storage(record, &bound.known);
    let back = |bound: &Bound, record: &FolderRecord| moves::back(record, &bound.known).map(drop);
    let leave = |bound: &Bound, record: &FolderRecord| {
        moves::leave(record, Some(&bound.known), &bound.trash()).map(drop)
    };
    let work: [(Work<'_>, bool); 3] = [(&into, false), (&back, true), (&leave, true)];
    for (number, (work, is_stored)) in work.into_iter().enumerate() {
        let bound = Bound::new();
        bound.write(&bound.place(), MINE);
        let (bound, record) = if is_stored {
            bound.stored()
        } else {
            let record = bound.on_the_way(Step::Into);
            (bound, record)
        };
        // Names in it can be changed, and it cannot be opened.
        close(&bound, 0o300);
        let first = work(&bound, &record);
        let second = work(&bound, &record);
        close(&bound, 0o700);
        for tried in [first, second] {
            assert!(
                matches!(tried, Err(Trouble::Disk { .. })),
                "{number}: {tried:?}"
            );
        }
        let (from, to) = if is_stored {
            (bound.hidden(), bound.place())
        } else {
            (bound.place(), bound.hidden())
        };
        assert!(!from.exists(), "{number}: it was moved");
        work(&bound, &record).unwrap();
        assert_eq!(files_in(&to), mine(), "{number}");
    }
}

/// A program writes into an online-only file in the moment it is taken away. That is the user's, under its own name, or
/// the next one that is free when somebody took that too.
#[test]
fn what_is_written_in_the_last_moment_keeps_its_name() {
    for is_taken in [false, true] {
        let bound = Bound::new();
        bound.write(&bound.place(), MINE);
        let (mut bound, record) = bound.stored();
        let hidden = bound.hidden();
        put_online(&hidden.join("Work/online.txt"), "v1");
        bound.known = online_in(&hidden);
        let folder = hidden.join("Work");
        let meanwhile = move || {
            fs::write(folder.join(".asya-drive-aside-0"), b"late").unwrap();
            if is_taken {
                fs::write(folder.join("online.txt"), b"new").unwrap();
            }
        };
        let left = crash::with_another("put aside", meanwhile, || {
            moves::leave(&record, Some(&bound.known), &bound.trash())
        });
        assert_eq!(left.unwrap(), bound.place());
        let mut expected = mine();
        if is_taken {
            expected.insert("Work/online.txt".to_owned(), b"new".to_vec());
            expected.insert("Work/online (2).txt".to_owned(), b"late".to_vec());
        } else {
            expected.insert("Work/online.txt".to_owned(), b"late".to_vec());
        }
        assert_eq!(files_in(&bound.place()), expected);
        for name in expected.keys() {
            assert_eq!(marking(&bound.place().join(name)), Marked::No, "{name}");
        }
    }
}

/// Whether this process may mount: it is the one that ran itself again as the only test `name`, in a namespace of its own,
/// where nobody else sees its mounts. In the first process the other one has passed when this is false, or it was left
/// out, which is said.
#[allow(clippy::print_stderr, reason = "a test that is left out says so")]
pub(crate) fn may_mount(name: &str) -> bool {
    use std::process::Command;

    const INSIDE: &str = "ASYA_DRIVE_TEST_IN_A_NAMESPACE";
    // As the user, not as its root: there the folders of the system would belong to neither of the two, and no sync
    // folder is taken below another person's folder.
    const NAMESPACE: [&str; 3] = ["-Um", "--map-current-user", "--keep-caps"];
    if std::env::var_os(INSIDE).is_some() {
        return true;
    }
    let dir = crate::testing::temporary_folder();
    // Some systems let nobody have such a namespace, and some let nobody mount in it.
    let tried = Command::new("unshare")
        .args(NAMESPACE)
        .args(["mount", "--bind"])
        .args([dir.path(), dir.path()])
        .output();
    match tried {
        Ok(tried) if tried.status.success() => {}
        why => {
            eprintln!("SKIPPED: no namespace to mount in: {why:?}");
            return false;
        }
    }
    let ran = Command::new("unshare")
        .args(NAMESPACE)
        .arg(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads=1"])
        .env(INSIDE, "1")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&ran.stdout);
    let (is_right, errors) = (ran.status.success(), String::from_utf8_lossy(&ran.stderr));
    assert!(is_right && said.contains("1 passed"), "{said}\n{errors}");
    false
}

/// Mounts the folder `from` at `at` too, for as long as this is kept: what is there could not be deleted otherwise.
pub(crate) struct AlsoAt(PathBuf);

impl AlsoAt {
    pub(crate) fn mount(from: &Path, at: &Path) -> Self {
        let mut mount = std::process::Command::new("mount");
        assert!(
            mount
                .arg("--bind")
                .args([from, at])
                .status()
                .unwrap()
                .success()
        );
        Self(at.to_owned())
    }

    /// The folder it is in was moved.
    fn moved(&mut self, to: &Path) {
        to.clone_into(&mut self.0);
    }
}

impl Drop for AlsoAt {
    fn drop(&mut self) {
        let _ = std::process::Command::new("umount").arg(&self.0).status();
    }
}

/// Another folder of the same disk is mounted in the sync folder. It moves along, and nothing in it is touched: neither
/// what looks online only, nor a mark.
#[test]
fn a_folder_that_is_mounted_in_the_folder_is_left_alone() {
    if !may_mount("on_demand::tests::a_folder_that_is_mounted_in_the_folder_is_left_alone") {
        return;
    }
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let theirs = bound.dir.path().join("theirs");
    bound.write(&theirs, &[("theirs.txt", b"theirs")]);
    put_online(&theirs.join("marked.txt"), "v1");
    let inner = |folder: &Path| folder.join("Inner");
    fs::create_dir(inner(&bound.place())).unwrap();
    let mut mounted = AlsoAt::mount(&theirs, &inner(&bound.place()));
    let assert_untouched = |when: &str| {
        assert_eq!(files_in(&theirs).len(), 2, "{when}");
        assert_eq!(fs::read(theirs.join("theirs.txt")).unwrap(), b"theirs");
        let mark = marking(&theirs.join("marked.txt"));
        assert!(matches!(mark, Marked::OnlineOnly(_)), "{when}: {mark:?}");
    };

    let (bound, mut record) = bound.stored();
    mounted.moved(&inner(&bound.hidden()));
    assert!(inner(&bound.hidden()).join("theirs.txt").exists());
    assert_untouched("in the storage folder");
    record.storage.as_mut().unwrap().step = Step::There;
    assert_eq!(moves::count(&record).unwrap(), 3);
    assert_eq!(super::online_only(&record, None).unwrap(), leaves(0, 0));
    // It is no online-only file of ours, so it keeps nothing here.
    moves::back(&record, &Known::new()).unwrap();
    mounted.moved(&inner(&bound.place()));
    assert_untouched("back");

    let (bound, record) = bound.stored();
    mounted.moved(&inner(&bound.hidden()));
    // Without the state database every empty file with a mark goes, but this one.
    moves::leave(&record, None, &bound.trash()).unwrap();
    mounted.moved(&inner(&bound.place()));
    assert_untouched("left");
    drop(mounted);
    assert_eq!(files_in(&bound.place()), mine());
}

#[test]
fn a_mark_that_came_with_a_file_is_taken_away_and_the_file_stays() {
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let (foreign, ours) = (bound.place().join("a.txt"), bound.place().join("ours.txt"));
    let file = fs::File::open(&foreign).unwrap();
    rustix::fs::fsetxattr(&file, ATTRIBUTE, b"from an archive", XattrFlags::empty()).unwrap();
    put_online(&ours, "v1");
    put_online(&bound.place().join("other.txt"), "v1");
    let known = Known::from([(fs::metadata(&ours).unwrap().ino(), "v1".to_owned())]);
    moves::into_storage(&bound.on_the_way(Step::Into), &known).unwrap();
    let hidden = bound.hidden();
    assert_eq!(marking(&hidden.join("a.txt")), Marked::No);
    assert_eq!(fs::read(hidden.join("a.txt")).unwrap(), b"alpha");
    assert!(matches!(
        marking(&hidden.join("ours.txt")),
        Marked::OnlineOnly(_)
    ));
    // Another program put it there: an empty file of the user's.
    assert_eq!(marking(&hidden.join("other.txt")), Marked::No);
}

#[test]
fn nothing_is_ever_put_over_anything() {
    // The name that was chosen is taken since.
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let record = bound.on_the_way(Step::Into);
    bound.write(&bound.hidden(), &[("theirs.txt", b"theirs")]);
    let taken = moves::into_storage(&record, &Known::new());
    assert!(matches!(taken, Err(Trouble::Taken(_))), "{taken:?}");
    assert_eq!(files_in(&bound.place()), mine());
    assert_eq!(files_in(&bound.hidden()).len(), 1);
    // Then another one is.
    let other = moves::choose(&bound.record).unwrap();
    assert_eq!(other.folder(), bound.home.join(".OneDrive (Asya Drive 2)"));

    // Something of the user's is where the files are to be again, beside our note.
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let (bound, record) = bound.stored();
    fs::set_permissions(bound.place(), fs::Permissions::from_mode(0o700)).unwrap();
    bound.write(&bound.place(), &[("new.txt", b"new")]);
    let taken = moves::back(&record, &Known::new());
    assert!(matches!(taken, Err(Trouble::Taken(_))), "{taken:?}");
    assert_eq!(files_in(&bound.hidden()), mine());
    assert_eq!(fs::read(bound.place().join("new.txt")).unwrap(), b"new");
    // Leaving for good, the files must not stay hidden: they go beside it, also when that is said twice.
    let beside = bound.home.join("OneDrive (2)");
    for _ in 0..2 {
        assert_eq!(
            moves::leave(&record, Some(&bound.known), &bound.trash()).unwrap(),
            beside
        );
        assert_eq!(files_in(&beside), mine());
        assert_eq!(fs::read(bound.place().join("new.txt")).unwrap(), b"new");
    }
}

fn leaves(files: u64, bytes: u64) -> super::Leaves {
    super::Leaves {
        files,
        bytes: Some(bytes),
        unreadable: 0,
    }
}

/// Before a removal the user is told of every file that leaves the folder, and of no other.
#[test]
fn what_would_leave_is_counted_and_nothing_changes() {
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let (bound, mut record) = bound.stored();
    record.storage.as_mut().unwrap().step = Step::There;
    put_online(&bound.hidden().join("Work/online.txt"), "v1");
    let known = online_in(&bound.hidden());
    // Its mark came with it: the state database does not know it.
    put_online(&bound.hidden().join("foreign.txt"), "v1");
    let before = files_in(&bound.hidden());
    let counted = |known: Option<&Known>| super::online_only(&record, known).unwrap();
    assert_eq!(counted(Some(&known)), leaves(1, 10));
    assert_eq!(counted(Some(&Known::new())), leaves(0, 0));
    assert_eq!(counted(None), leaves(2, 20));
    assert_eq!(files_in(&bound.hidden()), before);
    // It is what goes.
    record.storage.as_mut().unwrap().step = Step::Leave;
    moves::leave(&record, Some(&known), &bound.trash()).unwrap();
    assert_eq!(files_in(&bound.place()).len(), before.len() - 1);
}

/// What nobody can look into stays as it is, and is counted.
#[test]
fn folders_that_cannot_be_read_are_counted_and_stay() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let (bound, record) = bound.stored();
    let folder = |name: &str| bound.hidden().join(name);
    for name in ["closed", "names only"] {
        put_online(&folder(name).join("online.txt"), "v1");
        put_online(&folder(name).join("other.txt"), "v1");
    }
    let mode = |at: &Path, mode| fs::set_permissions(at, fs::Permissions::from_mode(mode)).unwrap();
    mode(&folder("closed"), 0o000);
    mode(&folder("names only"), 0o400);
    let mut there = record.clone();
    there.storage.as_mut().unwrap().step = Step::There;
    let counted = super::online_only(&there, None).unwrap();
    let left = moves::leave(&record, None, &bound.trash());
    for at in [bound.hidden(), bound.place()] {
        for name in ["closed", "names only"] {
            let at = at.join(name);
            if at.exists() {
                mode(&at, 0o700);
            }
        }
    }
    let expected = super::Leaves {
        unreadable: 2,
        ..leaves(0, 0)
    };
    assert_eq!(counted, expected);
    assert_eq!(left.unwrap(), bound.place());
    assert_eq!(files_in(&bound.place()).len(), MINE.len() + 4);
}

/// The daemon was cut off right after the file had its name again: it has it, and nothing of it is lost after that.
#[test]
fn an_end_right_after_a_file_was_put_back_leaves_its_name() {
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let (mut bound, record) = bound.stored();
    put_online(&bound.hidden().join("online.txt"), "v1");
    bound.known = online_in(&bound.hidden());
    let leave = || moves::leave(&record, Some(&bound.known), &bound.trash());
    // Which step that is.
    let mut steps = 0;
    loop {
        let hidden = bound.hidden();
        let write = move || fs::write(hidden.join(".asya-drive-aside-0"), b"late").unwrap();
        let (_, at) = crash::with_another("put aside", write, || crash::after(steps, leave));
        if at == Some("its name is back") {
            break;
        }
        assert_eq!(at, Some("put aside"), "nothing else comes before it");
        // As if that end had not been.
        let aside = bound.hidden().join(".asya-drive-aside-0");
        fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&aside)
            .unwrap();
        fs::rename(aside, bound.hidden().join("online.txt")).unwrap();
        steps += 1;
    }
    assert_eq!(
        fs::read(bound.hidden().join("online.txt")).unwrap(),
        b"late"
    );
    assert!(!bound.hidden().join(".asya-drive-aside-0").exists());
    // No part of a download, which would go to the trash.
    assert_eq!(marking(&bound.hidden().join("online.txt")), Marked::Damaged);
    leave().unwrap();
    let mut expected = mine();
    expected.insert("online.txt".to_owned(), b"late".to_vec());
    assert_eq!(files_in(&bound.place()), expected);
    assert_eq!(marking(&bound.place().join("online.txt")), Marked::No);
}

/// A program wrote more into an online-only file than the whole has. That is no part of a download.
#[test]
fn more_than_the_whole_is_no_part_of_a_file() {
    let bound = Bound::new();
    let (mut bound, record) = bound.stored();
    let path = bound.hidden().join("notes.txt");
    put_online(&path, "v1");
    bound.known = online_in(&bound.hidden());
    fs::write(&path, b"more than ten bytes").unwrap();
    moves::leave(&record, Some(&bound.known), &bound.trash()).unwrap();
    let expected = [("notes.txt".to_owned(), b"more than ten bytes".to_vec())];
    assert_eq!(files_in(&bound.place()), BTreeMap::from(expected));
}

/// A folder that lay in the open, with a read-only online-only file a program had written into.
fn written_in_the_open() -> (Bound, FolderRecord) {
    let mut bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let mut record = bound.on_the_way(Step::Into);
    record.own_marks = true;
    let path = bound.place().join("Work/notes.txt");
    put_online(&path, "v1");
    bound.known = online_in(&bound.place());
    fs::write(&path, b"typed").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    (bound, record)
}

/// The next download would write over it.
#[test]
fn an_end_at_any_step_keeps_what_was_written_in_the_open() {
    let typed = |bound: &Bound| {
        let files = files_in(bound.dir.path()).into_iter();
        let typed = files.filter(|(_, content)| content == b"typed");
        typed.map(|(name, _)| name).collect::<Vec<_>>()
    };
    let steps = at_every_step(
        written_in_the_open,
        |bound, record| moves::into_storage(record, &bound.known),
        |bound, at| {
            assert_all_there(bound, CONTENTS, at);
            assert!(!typed(bound).is_empty(), "{at}");
        },
        |bound| {
            assert_all_there(bound, CONTENTS, "at the end");
            let path = bound.hidden().join("Work/notes.txt");
            // The very file the state database knows, as if nobody had touched it.
            assert_eq!(online_in(&bound.hidden()), bound.known);
            assert_eq!(fs::read(&path).unwrap(), b"");
            assert_eq!(mode(&path), 0o444);
            let copies = typed(bound);
            assert_ne!(copies, Vec::<String>::new());
            for copy in copies {
                assert!(copy.contains("Work/notes (incomplete"), "{copy}");
                assert_eq!(mode(&bound.dir.path().join(copy)), 0o444);
            }
        },
    );
    assert!(steps.contains(&"the content is kept"), "{steps:?}");
}

/// A program that had the file open writes on while it is copied: nothing is emptied, and it is tried again.
#[test]
fn what_is_still_being_written_in_the_open_is_not_emptied() {
    let (bound, record) = written_in_the_open();
    let folder = bound.hidden().join("Work");
    let path = folder.join("notes.txt");
    let meanwhile = {
        let path = path.clone();
        move || {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
            fs::write(&path, b"typed on").unwrap();
        }
    };
    let into = || moves::into_storage(&record, &bound.known);
    let first = crash::with_another("the content is kept", meanwhile, into);
    assert!(matches!(first, Err(Trouble::Disk { .. })), "{first:?}");
    assert_eq!(fs::read(&path).unwrap(), b"typed on");
    assert!(!folder.join("notes (incomplete).txt").exists());
    into().unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"");
    let copy = fs::read(folder.join("notes (incomplete).txt")).unwrap();
    assert_eq!(copy, b"typed on");
}

#[test]
fn the_files_go_back_only_when_all_are_here() {
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let (bound, record) = bound.stored();
    put_online(&bound.hidden().join("Work/online.txt"), "v1");
    let mut there = record.clone();
    there.storage.as_mut().unwrap().step = Step::There;
    assert_eq!(moves::count(&there).unwrap(), 4, "the user sees them all");
    let known = online_in(&bound.hidden());
    let back = moves::back(&record, &known);
    assert!(matches!(back, Err(Trouble::StillOnline)), "{back:?}");
    assert!(bound.hidden().exists());
    assert!(bound.place().join(NOTE).exists(), "nothing was changed");
    // A mark the state database does not know is no reason to stay, or they would never go back.
    moves::back(&record, &Known::new()).unwrap();
    assert_eq!(marking(&bound.place().join("Work/online.txt")), Marked::No);
}

#[test]
fn a_folder_that_is_nowhere_is_not_made_up() {
    let bound = Bound::new();
    bound.write(&bound.place(), MINE);
    let record = bound.on_the_way(Step::Into);
    fs::rename(bound.place(), bound.home.join("elsewhere")).unwrap();
    // Another folder at its path is not it.
    fs::create_dir(bound.place()).unwrap();
    let choose = moves::choose(&bound.record);
    let into = moves::into_storage(&record, &Known::new());
    let back = moves::back(&record, &Known::new());
    let leave = moves::leave(&record, Some(&bound.known), &bound.trash());
    for trouble in [choose.map(drop), into, back.map(drop), leave.map(drop)] {
        assert!(matches!(trouble, Err(Trouble::Missing)), "{trouble:?}");
    }
    assert_eq!(files_in(&bound.home.join("elsewhere")), mine());
}

/// What the folder was known by is what counts, not its marker: with another one, or one nobody can read, its files are
/// still the user's, and must not stay hidden.
#[test]
fn a_folder_with_another_marker_is_still_moved() {
    let others = {
        let other = Bound::new();
        fs::read(other.place().join(MARKER)).unwrap()
    };
    for marker in [others, b"nobody can read this".to_vec()] {
        let mark = |folder: &Path| fs::write(folder.join(MARKER), &marker).unwrap();
        let new = || {
            let bound = Bound::new();
            bound.write(&bound.place(), MINE);
            bound
        };
        let bound = new();
        mark(&bound.place());
        moves::into_storage(&bound.on_the_way(Step::Into), &Known::new()).unwrap();
        assert_eq!(files_in(&bound.hidden()), mine());

        let (bound, record) = new().stored();
        mark(&bound.hidden());
        moves::back(&record, &Known::new()).unwrap();
        assert_eq!(files_in(&bound.place()), mine());

        let (bound, record) = new().stored();
        mark(&bound.hidden());
        let left = moves::leave(&record, Some(&bound.known), &bound.trash());
        assert_eq!(left.unwrap(), bound.place());
        assert_eq!(files_in(&bound.place()), mine());
    }
}

/// The state database is gone. A part of a file says so in its name; one that is whole keeps it; and nothing with
/// content is thrown away.
#[test]
fn without_the_state_database_nothing_with_content_goes() {
    let bound = Bound::new();
    let (bound, record) = bound.stored();
    let hidden = bound.hidden();
    for name in ["empty.txt", "part.txt", "whole.txt"] {
        put_online(&hidden.join(name), "v1");
    }
    fs::write(hidden.join("part.txt"), b"part").unwrap();
    fs::write(hidden.join("whole.txt"), b"ten bytes!").unwrap();
    moves::leave(&record, None, &bound.trash()).unwrap();
    let expected = [
        ("part (incomplete).txt", b"part".to_vec()),
        ("whole.txt", b"ten bytes!".to_vec()),
    ];
    let expected: BTreeMap<_, _> = expected.map(|(name, of)| (name.to_owned(), of)).into();
    assert_eq!(files_in(&bound.place()), expected);
    assert!(!bound.dir.path().join("data").exists(), "no trash was made");
}

/// Deeper than a path can be long.
#[test]
fn folders_are_followed_however_deep_they_are() {
    const DEEP: usize = 300;
    let bound = Bound::new();
    let name = "a folder with a long name";
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let mut at = rustix::fs::open(bound.place(), how, Mode::empty()).unwrap();
    for _ in 0..DEEP {
        rustix::fs::mkdirat(&at, name, Mode::RWXU).unwrap();
        at = rustix::fs::openat(&at, name, how, Mode::empty()).unwrap();
    }
    let new = OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC;
    drop(rustix::fs::openat(&at, "deep.txt", new, Mode::RUSR | Mode::WUSR).unwrap());
    drop(at);
    assert_eq!(moves::count(&bound.record).unwrap(), 1);
}

proptest! {
    /// What came of a file gets a name that a disk takes and that still says which file it was.
    #[test]
    fn a_name_with_a_word_in_it_is_one_a_disk_takes(
        name in "[^/\0]{1,120}",
        number in 1_u32..100,
    ) {
        let word = format!(" (incomplete {number})");
        let new = moves::with_word(OsStr::new(&name), &word);
        let new = new.to_str().unwrap();
        prop_assert!(new.len() <= 255 && new.contains(&word));
        let ending = Path::new(&name).extension().filter(|ending| ending.len() < 32);
        if let Some(ending) = ending {
            prop_assert!(new.ends_with(ending.to_str().unwrap()));
        }
        let before = &new[..new.rfind(&word).unwrap()];
        prop_assert!(name.starts_with(before));
    }
}

/// Stands in for the mount: it shows nothing, and remembers what it was asked for.
#[derive(Clone, Default)]
pub(crate) struct Fake(Arc<Mutex<Asked>>);

#[derive(Default)]
pub(crate) struct Asked {
    /// The answer to whether it is possible; `None`: it is.
    pub(crate) possible: Option<WhenOpened>,
    /// Why nothing can be shown.
    pub(crate) fails: Option<NotShown>,
    /// Why it cannot be taken away.
    pub(crate) stays: Option<String>,
    /// What is shown now, with whom to tell when it no longer is.
    pub(crate) shown: Option<(PathBuf, Box<dyn FnOnce() + Send>)>,
    /// It does not end what is shown while this is so, as when a disk does not answer.
    pub(crate) hangs: bool,
    /// The programs that use the folder.
    pub(crate) programs: Vec<String>,
    /// Those that do from the moment it goes out of view, once.
    pub(crate) late: Vec<String>,
    /// What happens when what an earlier run left is taken away, once.
    pub(crate) meanwhile: Option<BoxFuture<'static, ()>>,
    /// What the system kept when its folder went.
    pub(crate) kept: Option<Kept>,
    /// Why its folder cannot go.
    pub(crate) stuck: Option<String>,
    /// For each time its folder went, whether an account had it.
    pub(crate) had_account: Vec<bool>,
    /// The storage folders of which it was written down what was kept.
    pub(crate) forgotten: Vec<PathBuf>,
    /// The system chooses the folder, as on macOS.
    pub(crate) chooses: bool,
    /// The folder that was made among the storage folders, until its files go out of them.
    pub(crate) among: Option<PathBuf>,
    /// How often it was asked whether it is possible, which writes to the disk.
    pub(crate) looks: usize,
    /// How often something was shown.
    pub(crate) shows: usize,
    pub(crate) fetches: Vec<Fetch>,
    pub(crate) stopped: Vec<String>,
}

impl Fake {
    pub(crate) fn asked(&self) -> MutexGuard<'_, Asked> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hangs(&self) -> bool {
        self.asked().hangs
    }

    /// Somebody else unmounts it.
    fn lose(&self) {
        let (_, ended) = self.asked().shown.take().unwrap();
        ended();
    }
}

impl Means for Fake {
    fn possible(&self, _: &Path) -> WhenOpened {
        let mut asked = self.asked();
        asked.looks += 1;
        let answer = asked.possible.clone();
        answer.unwrap_or_else(|| WhenOpened::new(WhenOpenedResult::Possible))
    }

    fn show(&self, what: Show) -> BoxFuture<'_, Result<Arc<dyn Shown>, NotShown>> {
        Box::pin(async move {
            let mut asked = self.asked();
            if let Some(why) = &asked.fails {
                return Err(why.clone());
            }
            assert!(asked.shown.is_none(), "it is shown already");
            assert!(what.storage.is_dir());
            prepare(&what.place, &what.note).map_err(|problem| NotShown {
                why: FilesUnavailable::PlaceTaken,
                details: problem.to_string(),
                command: None,
                place: None,
            })?;
            asked.shown = Some((what.place, what.ended));
            asked.shows += 1;
            Ok(Arc::new(self.clone()) as Arc<dyn Shown>)
        })
    }

    fn forget(&self, what: Going) -> BoxFuture<'_, Result<Option<Kept>, String>> {
        Box::pin(async move {
            let meanwhile = self.asked().meanwhile.take();
            if let Some(meanwhile) = meanwhile {
                meanwhile.await;
            }
            let mut asked = self.asked();
            asked.had_account.push(what.has_account);
            asked.among = None;
            if let Some(why) = &asked.stuck {
                return Err(why.clone());
            }
            Ok(asked.kept.clone())
        })
    }

    fn forgotten(&self, storage: PathBuf) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.asked().forgotten.push(storage) })
    }

    fn chooses_folder(&self) -> bool {
        self.asked().chooses
    }

    fn lies_in_storage(&self, folder: &Path) -> bool {
        self.asked().among.as_deref() == Some(folder)
    }

    fn programs_in(&self, _: &Path) -> Vec<String> {
        self.asked().programs.clone()
    }
}

impl Shown for Fake {
    fn placeholders(&self) -> Arc<dyn Placeholders> {
        unreachable!("no engine runs in these tests")
    }

    fn fetches(&self) -> Vec<Fetch> {
        self.asked().fetches.clone()
    }

    fn stop_item(&self, item: &str) {
        self.asked().stopped.push(item.to_owned());
    }

    fn stop_fetches(&self) {
        self.asked().fetches.clear();
    }

    fn end(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            while self.hangs() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let mut asked = self.asked();
            if let Some(why) = &asked.stays {
                return Err(why.clone());
            }
            asked.shown = None;
            let late = std::mem::take(&mut asked.late);
            asked.programs.extend(late);
            Ok(())
        })
    }
}

/// An account whose folder is there and synced, with a stand-in for the mount. No task of it runs before
/// [`host`](Self::host).
pub(crate) struct World {
    pub(crate) shared: Arc<Shared>,
    pub(crate) id: String,
    pub(crate) drive: DriveId,
    pub(crate) tree: Arc<AccountTree>,
    pub(crate) sync: Arc<AccountSync>,
    pub(crate) fake: Fake,
    pub(crate) events: UnboundedReceiver<Event>,
    pub(crate) home: PathBuf,
    session: Session,
    dir: TempDir,
}

/// The id a file or folder of a [`World`] has.
pub(crate) fn id_of(path: &str) -> ItemId {
    ItemId::new(&format!("ID-{}", path.replace(['/', ' ', '.'], "-"))).unwrap()
}

fn entry(id: ItemId, parent: Option<ItemId>, name: &str, kind: ItemKind) -> DeltaItem {
    DeltaItem::Present(RemoteEntry {
        id,
        parent,
        also_in: Vec::new(),
        name: name.to_owned(),
        kind,
        size: None,
        hash: None,
        etag: None,
        ctag: None,
        modified_ms: None,
    })
}

/// What is at `path` as it was synced, in the file system `fs_id`.
fn local(path: &Path, fs_id: u64) -> LocalState {
    let found = fs::metadata(path).unwrap();
    LocalState {
        identity: LocalIdentity {
            fs_id,
            inode: found.ino(),
            birth: None,
        },
        size: found.len(),
        mtime: Timestamp {
            sec: found.mtime(),
            nsec: u32::try_from(found.mtime_nsec()).unwrap(),
        },
    }
}

impl World {
    /// With `files`, each synced as it is.
    pub(crate) async fn new(files: &[(&str, &[u8])]) -> Self {
        Self::patient(files, crate::Timing::default().engine_end).await
    }

    /// The same, where an engine or a mount has `engine_end` to end.
    #[allow(
        clippy::too_many_lines,
        reason = "an account with its folder, its database and what is in both, made in one go"
    )]
    async fn patient(files: &[(&str, &[u8])], engine_end: Duration) -> Self {
        let session = Session::start();
        let dir = crate::testing::temporary_folder();
        let home = dir.path().join("home");
        crate::testing::private_folder(&home);
        let place = home.join(PLACE);
        let root = bind(dir.path(), &place, &home);
        let fake = Fake::default();
        let mut machine = crate::Machine::new(&home);
        machine.places.temporary = vec![dir.path().join("temporary")];
        machine.places.refuse_memory = false;
        machine.on_demand = OnDemand::of(Arc::new(fake.clone()));
        let timing = crate::Timing {
            retry_min: Duration::from_millis(5),
            retry_max: Duration::from_millis(20),
            engine_end,
            ..crate::Timing::default()
        };
        let state = dir.path().join("state");
        crate::testing::private_folder(&state);
        let (shared, events) = shared_with_events(&session, &state, machine, &timing).await;
        let mut live = Account::new(record(1));
        live.record.folder = Some(bound_record(&place, &root));
        live.record.paused = true;
        let id = live.record.id.clone();
        let drive = DriveId::new(live.own.identity.drive_id().unwrap()).unwrap();
        let (tree, sync) = (Arc::clone(&live.tree), Arc::clone(&live.sync));
        shared.with(|state| state.accounts.push(live));
        tree.open(&shared, &id).await.unwrap();
        let mut items = vec![entry(id_of("root"), None, "root", ItemKind::Root)];
        let mut base = Vec::new();
        for (path, content) in files {
            let whole = place.join(path);
            fs::create_dir_all(whole.parent().unwrap()).unwrap();
            fs::write(&whole, content).unwrap();
            let mut above = id_of("root");
            let mut so_far = String::new();
            for name in path.split('/') {
                so_far = if so_far.is_empty() {
                    name.to_owned()
                } else {
                    format!("{so_far}/{name}")
                };
                let is_file = so_far == *path;
                let item = id_of(&so_far);
                let is_known = base.iter().any(|known: &BaseItem| known.id == item);
                if !is_known {
                    let kind = if is_file {
                        ItemKind::File
                    } else {
                        ItemKind::Folder
                    };
                    items.push(entry(item.clone(), Some(above.clone()), name, kind));
                    base.push(BaseItem {
                        id: item.clone(),
                        parent: above,
                        name: name.to_owned(),
                        kind: if is_file {
                            BaseKind::File
                        } else {
                            BaseKind::Folder
                        },
                        size: is_file.then_some(content.len() as u64),
                        hash: is_file.then(|| format!("hash of {path}")),
                        etag: None,
                        ctag: None,
                        modified_ms: None,
                        local: local(&place.join(&so_far), root.identity.fs_id),
                        local_hash: is_file.then(|| format!("hash of {path}")),
                        online: None,
                        altered: false,
                        interim: None,
                        removing: None,
                    });
                }
                above = item;
            }
        }
        let path = place.clone();
        tree.stage(drive.clone(), move |store, key| {
            let cursor = store.cursor(key)?;
            let link = DeltaLink::new("https://graph.example/delta").unwrap();
            let page = DeltaPage {
                items,
                link: PageLink::Final(link),
            };
            store.apply_delta_page(key, &cursor, &page)?;
            let kept = store.add_sync_root(
                key,
                &id_of("root"),
                &path,
                kept_identity(root.identity),
                &kept_mark(&root),
            )?;
            for item in &base {
                store.record_base(kept, item)?;
            }
            Ok(())
        })
        .await;
        Self {
            shared,
            id,
            drive,
            tree,
            sync,
            fake,
            events,
            home,
            session,
            dir,
        }
    }

    /// The same, whose files are in the storage folder and shown. Its host runs.
    pub(crate) async fn stored(files: &[(&str, &[u8])]) -> Self {
        Self::new(files).await.in_storage().await
    }

    async fn in_storage(self) -> Self {
        let world = self;
        world.change(|live| live.record.folder.as_mut().unwrap().when_opened = true);
        world.host();
        world.until("it is shown", is_shown).await;
        world
    }

    pub(crate) fn place(&self) -> PathBuf {
        self.home.join(PLACE)
    }

    pub(crate) fn hidden(&self) -> PathBuf {
        self.home.join(HIDDEN)
    }

    pub(crate) fn running(&self) -> crate::Running {
        crate::Running {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Runs the account's host, without a session.
    pub(crate) fn host(&self) {
        self.host_with(Runtime::new());
    }

    /// Runs the account's host, which finds the session in `runtime`.
    fn host_with(&self, runtime: Runtime) {
        self.shared.spawn(host::run(
            Arc::clone(&self.shared),
            self.id.clone(),
            runtime,
            Arc::clone(&self.tree),
            Arc::clone(&self.sync),
        ));
    }

    pub(crate) fn change(&self, change: impl FnOnce(&mut Live)) {
        self.shared.update(&self.id, change).unwrap();
        self.sync.poke();
    }

    pub(crate) fn folder(&self) -> FolderRecord {
        let folder = self
            .shared
            .with(|state| state.live(&self.id)?.record.folder.clone());
        folder.unwrap()
    }

    /// `is_so` is asked while the state is locked, so it cannot ask for the state itself.
    pub(crate) async fn until(&self, what: &str, is_so: impl Fn(&Entry<'_>) -> bool) {
        let is_so = || {
            self.shared
                .with(|state| state.live(&self.id).as_ref().is_some_and(&is_so))
        };
        Self::until_so(what, is_so).await;
    }

    /// Waits until no folder that was given up is left to be brought back.
    async fn until_nobody_leaves(&self) {
        let is_so = || self.shared.with(|state| state.leaving.is_empty());
        Self::until_so("nobody waits for a folder that was given up", is_so).await;
    }

    async fn until_so(what: &str, is_so: impl Fn() -> bool) {
        let wait = async {
            while !is_so() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let done = tokio::time::timeout(Duration::from_secs(60), wait).await;
        assert!(done.is_ok(), "it did not happen: {what}");
    }

    /// As if an engine ran and had everything in step: for what only asks for one.
    pub(crate) fn pretend_engine(&self) {
        self.shared.update(&self.id, |live| {
            live.record.paused = false;
            live.synced.running = true;
            live.synced.view = Some(Arc::new(view(State::UpToDate)));
        });
    }

    /// Does what an engine does when it frees the file `path`, or with `online` false fetches it.
    pub(crate) async fn set_online(&self, path: &'static str, online: bool) {
        self.tree
            .stage(self.drive.clone(), move |store, key| {
                let root = store.sync_roots(key)?.pop().unwrap();
                let mut item = store.base_item(root.key, &id_of(path))?.unwrap();
                item.online = online.then(|| "v1".to_owned());
                item.local_hash = (!online).then(|| format!("hash of {path}"));
                store.record_base(root.key, &item)
            })
            .await;
    }

    /// As [`set_online`](Self::set_online), and the content is not here: the file is empty where Asya Drive keeps it.
    pub(crate) async fn take_content(&self, path: &'static str) {
        fs::write(self.hidden().join(path), b"").unwrap();
        self.set_online(path, true).await;
    }

    /// Where the state database says that the files are, and whether new ones are only shown.
    async fn known(&self) -> (PathBuf, bool) {
        let found = self
            .tree
            .sync_root(self.drive.clone())
            .await
            .unwrap()
            .unwrap()
            .1;
        (found.local_path, found.on_demand)
    }

    pub(crate) async fn end(self) {
        self.shared.stop.cancel();
        self.shared.join(Duration::from_secs(20)).await;
        // So that it can be deleted: the place of a mount is closed.
        for path in [self.place(), self.hidden()] {
            if path.is_dir() {
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
            }
        }
        drop(self.dir);
    }
}

fn is_shown(live: &Entry<'_>) -> bool {
    let folder = live.record.folder.as_ref();
    folder.is_some_and(|folder| folder.is_stored() && live.sync.shelf.shows(folder))
}

fn state_of(live: &Entry<'_>) -> AccountState {
    live.status().state
}

#[tokio::test]
async fn an_account_goes_to_files_on_demand_and_back() {
    let world = World::stored(MINE).await;
    assert_eq!(files_in(&world.hidden()), mine());
    assert!(world.place().join(NOTE).exists());
    assert_eq!(world.known().await, (world.hidden(), true));
    assert_eq!(
        world.folder().folder(),
        world.place(),
        "the user's path stays"
    );
    // What the host does once an engine has everything here.
    world.change(|live| {
        let folder = live.record.folder.as_mut().unwrap();
        folder.when_opened = false;
        folder.storage.as_mut().unwrap().step = Step::Back;
    });
    world
        .until("it is ordinary", |live| {
            live.record.folder.as_ref().unwrap().storage.is_none()
        })
        .await;
    assert_eq!(files_in(&world.place()), mine());
    assert!(!world.hidden().exists());
    assert_eq!(world.known().await, (world.place(), false));
    assert!(world.fake.asked().shown.is_none());
    world.end().await;
}

/// The computer ended between moving the files and writing down that they are moved.
#[tokio::test]
async fn a_start_after_a_crash_finishes_the_step_that_was_written_down() {
    // Into the storage folder, with the state database behind.
    let world = World::new(MINE).await;
    let mut folder = world.folder();
    folder.when_opened = true;
    folder.storage = Some(moves::choose(&folder).unwrap());
    moves::into_storage(&folder, &Known::new()).unwrap();
    world.change(|live| live.record.folder = Some(folder));
    world.host();
    world.until("it is shown", is_shown).await;
    assert_eq!(world.known().await, (world.hidden(), true));
    world.end().await;

    // And back again.
    let world = World::new(MINE).await;
    let mut folder = world.folder();
    let mut storage = moves::choose(&folder).unwrap();
    storage.step = Step::Back;
    folder.storage = Some(storage);
    moves::into_storage(&folder, &Known::new()).unwrap();
    let marker = folder.marker.clone();
    let known = world
        .tree
        .files_are_at(world.drive.clone(), world.hidden(), marker, true);
    known.await.unwrap();
    moves::back(&folder, &Known::new()).unwrap();
    world.change(|live| live.record.folder = Some(folder));
    world.host();
    world
        .until("it is ordinary", |live| {
            live.record.folder.as_ref().unwrap().storage.is_none()
        })
        .await;
    assert_eq!(files_in(&world.place()), mine());
    assert_eq!(world.known().await, (world.place(), false));
    world.end().await;
}

#[tokio::test]
async fn a_folder_that_cannot_be_shown_says_so_and_is_tried_again() {
    let world = World::new(MINE).await;
    let why = NotShown {
        why: FilesUnavailable::NoFuse,
        details: "fusermount3 is missing".to_owned(),
        command: Some("sudo dnf install fuse3".to_owned()),
        place: None,
    };
    world.fake.asked().fails = Some(why);
    world.change(|live| live.record.folder.as_mut().unwrap().when_opened = true);
    world.host();
    world
        .until("it says so", |live| live.synced.away.is_some())
        .await;
    // Paused as the account is, that its files are not there is said first.
    let (state, reason, command) = world.shared.with(|state| {
        let status = state.live(&world.id).unwrap().status();
        (status.state, status.files_unavailable, status.files_command)
    });
    assert_eq!(state, AccountState::FilesUnavailable);
    assert_eq!(reason, Some(FilesUnavailable::NoFuse));
    assert_eq!(command.as_deref(), Some("sudo dnf install fuse3"));
    assert_eq!(files_in(&world.hidden()), mine());
    // Somebody installs it.
    world.fake.asked().fails = None;
    world
        .until("it is shown", |live| {
            is_shown(live) && state_of(live) != AccountState::FilesUnavailable
        })
        .await;
    // Somebody unmounts it: it comes back.
    world.fake.lose();
    world.sync.poke();
    let again = || world.fake.asked().shows == 2;
    world
        .until("it is shown again", |live| is_shown(live) && again())
        .await;
    world.end().await;
}

#[tokio::test]
async fn a_folder_the_user_has_yet_to_turn_on_is_known_by_its_place() {
    let world = World::new(MINE).await;
    let place = world.hidden().with_file_name("In the file manager");
    world.fake.asked().fails = Some(NotShown {
        why: FilesUnavailable::TurnedOff,
        place: Some(place.clone()),
        ..cannot()
    });
    world.change(|live| live.record.folder.as_mut().unwrap().when_opened = true);
    world.host();
    world
        .until("it says so", |live| live.synced.away.is_some())
        .await;
    // "Open folder" goes there: it is where the user turns it on.
    let (path, why) = world.shared.with(|state| {
        let live = state.live(&world.id).unwrap();
        let path = live.record.folder.as_ref().unwrap().path.clone();
        (path, live.status().files_unavailable)
    });
    assert_eq!(std::path::Path::new(&path), place);
    assert_eq!(why, Some(FilesUnavailable::TurnedOff));
    assert_eq!(files_in(&world.hidden()), mine());
    world.end().await;
}

#[tokio::test]
async fn files_are_not_moved_while_the_folder_is_shown() {
    let world = World::stored(MINE).await;
    world.fake.asked().stays = Some("a program uses it".to_owned());
    world.change(|live| {
        let folder = live.record.folder.as_mut().unwrap();
        folder.when_opened = false;
        folder.storage.as_mut().unwrap().step = Step::Back;
    });
    world
        .until("it says so", |live| live.synced.away.is_some())
        .await;
    assert_eq!(files_in(&world.hidden()), mine());
    world.fake.asked().stays = None;
    world
        .until("it is ordinary", |live| {
            live.record.folder.as_ref().unwrap().storage.is_none()
        })
        .await;
    assert_eq!(files_in(&world.place()), mine());
    world.end().await;
}

/// An account that is removed leaves an ordinary folder, without what only its drive has.
#[tokio::test]
async fn the_folder_of_an_account_that_is_gone_is_an_ordinary_one() {
    let world = World::stored(MINE).await;
    put_online(&world.hidden().join("online.txt"), "v1");
    let folder = world.folder();
    let marker = folder.marker.clone();
    world
        .shared
        .with(|state| state.reserve(world.id.clone(), "Account 1".to_owned(), folder));
    let sync = Arc::clone(&world.sync);
    assert!(shelf::end_of_folder(&world.shared, &marker, Some((&*sync, true)), None).await);
    assert_eq!(files_in(&world.place()), mine());
    assert!(!world.hidden().exists());
    assert!(world.shared.with(|state| state.leaving.is_empty()));
    assert!(world.fake.asked().shown.is_none());
    world.end().await;
}

/// The state database is gone, and with it what each online-only file stands for.
#[tokio::test]
async fn without_the_state_database_the_folder_becomes_ordinary_and_asks() {
    let world = World::stored(MINE).await;
    put_online(&world.hidden().join("online.txt"), "v1");
    world.change(|live| live.record.folder.as_mut().unwrap().state = FolderState::Again);
    world
        .until("it is ordinary", |live| {
            live.record.folder.as_ref().unwrap().storage.is_none()
        })
        .await;
    let folder = world.folder();
    assert_eq!(folder.state, FolderState::Again);
    assert!(folder.when_opened, "what the user wants stays known");
    assert_eq!(files_in(&world.place()), mine());
    world.end().await;
}

/// The user moved the folder that both the place and the storage folder are in.
#[tokio::test]
async fn a_folder_that_was_moved_is_found_with_its_storage_folder() {
    let world = World::stored(MINE).await;
    // Not shown again before both have moved.
    world.fake.asked().fails = Some(NotShown {
        why: FilesUnavailable::System,
        details: "not yet".to_owned(),
        command: None,
        place: None,
    });
    world.sync.shelf.put_away(false).await.unwrap();
    let new = world.home.join("New");
    fs::create_dir(&new).unwrap();
    fs::set_permissions(world.place(), fs::Permissions::from_mode(0o700)).unwrap();
    fs::rename(world.place(), new.join(PLACE)).unwrap();
    fs::rename(world.hidden(), new.join(HIDDEN)).unwrap();
    let me = zbus::names::OwnedUniqueName::try_from(":1.7").unwrap();
    let path = new.join(PLACE).to_str().unwrap().to_owned();
    let running = world.running();
    let found = running
        .locate_sync_root(&me, &world.id, path)
        .await
        .unwrap();
    assert_eq!(found.result, FolderCheckResult::Same);
    let folder = world.folder();
    assert_eq!(folder.folder(), new.join(PLACE));
    assert_eq!(folder.files(), new.join(HIDDEN));
    assert_eq!(world.known().await, (new.join(HIDDEN), true));
    assert_eq!(files_in(&new.join(HIDDEN)), mine());
    world.fake.asked().fails = None;
    world.until("it is shown there", is_shown).await;
    fs::set_permissions(new.join(PLACE), fs::Permissions::from_mode(0o700)).unwrap();
    world.end().await;
}

/// Each download has a number of its own for as long as it lasts.
#[tokio::test]
async fn a_download_is_stopped_by_its_number() {
    let world = World::stored(MINE).await;
    let fetch = |item: &str| Fetch {
        item: item.to_owned(),
        path: Some("a.txt".into()),
        program: None,
        size: 10,
        written: 0,
        since: std::time::Instant::now(),
    };
    world.fake.asked().fetches = vec![fetch("A"), fetch("B")];
    let shelf = &world.sync.shelf;
    let numbers: Vec<u64> = shelf
        .fetches(&world.folder())
        .iter()
        .map(|(number, _)| *number)
        .collect();
    assert_eq!(numbers.len(), 2);
    world.fake.asked().fetches.remove(0);
    let now: Vec<u64> = shelf
        .fetches(&world.folder())
        .iter()
        .map(|(number, _)| *number)
        .collect();
    assert_eq!(now, numbers[1..]);
    // One that ended already stops nothing else.
    shelf.stop_fetch(numbers[0]);
    assert_eq!(world.fake.asked().stopped, Vec::<String>::new());
    shelf.stop_fetch(numbers[1]);
    assert_eq!(world.fake.asked().stopped, ["B"]);
    world.end().await;
}

fn is_ordinary(live: &Entry<'_>) -> bool {
    let folder = live.record.folder.as_ref();
    folder.is_some_and(|folder| folder.storage.is_none())
}

fn me() -> zbus::names::OwnedUniqueName {
    zbus::names::OwnedUniqueName::try_from(":1.7").unwrap()
}

fn cannot() -> NotShown {
    NotShown {
        why: FilesUnavailable::System,
        details: "not now".to_owned(),
        command: None,
        place: None,
    }
}

impl World {
    /// Removes the account but for its folder, whose files are to be moved back.
    fn leaves(&self) -> String {
        let folder = self.folder();
        let marker = folder.marker.clone();
        self.shared.with(|state| {
            state.accounts.clear();
            state.reserve(self.id.clone(), "Account 1".to_owned(), folder);
        });
        marker
    }

    fn open(folder: &Path) {
        fs::set_permissions(folder, fs::Permissions::from_mode(0o700)).unwrap();
    }
}

/// A folder above has another name for a while. Nobody may take the files for gone: they would stay hidden for ever.
#[tokio::test]
async fn files_that_are_only_out_of_reach_are_not_given_up() {
    let world = World::stored(MINE).await;
    let marker = world.leaves();
    world.sync.shelf.put_away(true).await.unwrap();
    let elsewhere = world.dir.path().join("elsewhere");
    fs::rename(&world.home, &elsewhere).unwrap();
    let (shared, of) = (Arc::clone(&world.shared), marker.clone());
    let task = tokio::spawn(async move { shelf::end_of_folder(&shared, &of, None, None).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!task.is_finished());
    assert!(
        world.shared.with(|state| state.leaving.len() == 1
            && state
                .lost
                .iter()
                .all(|lost| lost.kind() == crate::file::LostKind::Waits)),
        "it may be told that they wait, never that they are gone"
    );
    assert_eq!(files_in(&elsewhere.join(HIDDEN)), mine());
    fs::rename(&elsewhere, &world.home).unwrap();
    assert!(task.await.unwrap());
    assert_eq!(files_in(&world.place()), mine());
    world.end().await;
}

/// Somebody took the storage folder away: that is the end of it, and the user hears where it was.
#[tokio::test]
async fn files_that_are_gone_are_told_of() {
    let world = World::stored(MINE).await;
    let marker = world.leaves();
    let taken = world.dir.path().join("taken");
    fs::rename(world.hidden(), &taken).unwrap();
    let sync = Some((&*world.sync, true));
    assert!(shelf::end_of_folder(&world.shared, &marker, sync, None).await);
    assert!(!world.place().exists(), "only our empty place was there");
    let lost = world.shared.with(|state| state.lost.clone());
    assert_eq!(lost.len(), 1);
    assert_eq!(Path::new(&lost[0].storage), world.hidden());
    // Nothing else says where they were: it is known after a restart too.
    let (stored, _) = world.shared.file().load().unwrap();
    assert_eq!(stored.lost_folders, lost);
    assert_eq!(files_in(&taken), mine());
    world.end().await;
}

/// The user names the hidden folder itself, where the files are.
#[tokio::test]
async fn the_storage_folder_is_not_taken_for_the_folder() {
    let world = World::stored(MINE).await;
    let new = world.home.join("New");
    fs::create_dir(&new).unwrap();
    world.fake.asked().fails = Some(cannot());
    world.sync.shelf.put_away(false).await.unwrap();
    fs::rename(world.hidden(), new.join(HIDDEN)).unwrap();
    let named = new.join(HIDDEN).to_str().unwrap().to_owned();
    let (running, caller) = (world.running(), me());
    let found = running.locate_sync_root(&caller, &world.id, named);
    assert_eq!(found.await.unwrap().result, FolderCheckResult::Same);
    let folder = world.folder();
    assert!(folder.is_valid() && folder.is_stored());
    assert_eq!(folder.folder(), new.join(PLACE));
    assert_eq!(folder.files(), new.join(HIDDEN));

    // They put the files back to the folder's own name by hand: they go into a storage folder again.
    world.sync.shelf.put_away(false).await.unwrap();
    if new.join(PLACE).exists() {
        World::open(&new.join(PLACE));
        fs::remove_dir_all(new.join(PLACE)).unwrap();
    }
    fs::rename(new.join(HIDDEN), new.join(PLACE)).unwrap();
    let named = new.join(PLACE).to_str().unwrap().to_owned();
    let (running, caller) = (world.running(), me());
    let found = running.locate_sync_root(&caller, &world.id, named);
    assert_eq!(found.await.unwrap().result, FolderCheckResult::Same);
    assert!(world.folder().is_valid());
    world.fake.asked().fails = None;
    world.until("it is shown", is_shown).await;
    assert_eq!(files_in(&new.join(HIDDEN)), mine());
    World::open(&new.join(PLACE));
    world.end().await;
}

/// With another drive in the place of the account's, neither the folder nor the hidden one can be taken for it as an
/// ordinary folder: the marks would be gone, and what is online only an empty file.
#[tokio::test]
async fn a_new_drive_does_not_get_the_storage_folder() {
    let world = World::stored(MINE).await;
    put_online(&world.hidden().join("online.txt"), "v1");
    world
        .shared
        .update_account(&world.id, |live| {
            live.own.replaced_by = Some(record(2).identity);
        })
        .unwrap();
    let named = world.hidden().to_str().unwrap().to_owned();
    let (running, caller) = (world.running(), me());
    let found = running.locate_sync_root(&caller, &world.id, named);
    let found = found.await.unwrap();
    assert_eq!(found.check_token, None, "{found:?}");
    assert_eq!(world.folder().files(), world.hidden());
    assert!(matches!(
        marking(&world.hidden().join("online.txt")),
        Marked::OnlineOnly(_)
    ));
    world.end().await;
}

/// The mounting program is gone. Whoever wants ordinary files again gets them, as far as they are here.
#[tokio::test]
async fn files_on_demand_can_be_turned_off_where_they_cannot_be_shown() {
    let world = World::stored(MINE).await;
    world.fake.asked().fails = Some(cannot());
    world.sync.shelf.put_away(false).await.unwrap();
    world.set_online("a.txt", true).await;
    world.change(|live| live.record.folder.as_mut().unwrap().when_opened = false);
    // One is only on the drive: it is said what helps.
    let says_how = |live: &Entry<'_>| {
        let away = live.synced.away.as_ref();
        matches!(away, Some(shelf::Away::Unavailable(not)) if not.details.contains("choose another folder"))
    };
    world.until("it says how it goes on", says_how).await;
    assert_eq!(files_in(&world.hidden()), mine());
    world.set_online("a.txt", false).await;
    world.sync.poke();
    world.until("it is ordinary", is_ordinary).await;
    assert_eq!(files_in(&world.place()), mine());
    assert_eq!(world.fake.asked().shows, 1, "without being shown again");
    world.end().await;

    // Not even begun: the files are where they were.
    let world = World::new(MINE).await;
    let mut folder = world.folder();
    folder.storage = Some(moves::choose(&folder).unwrap());
    world.change(|live| live.record.folder = Some(folder));
    world.host();
    world.until("it is ordinary", is_ordinary).await;
    assert_eq!(files_in(&world.place()), mine());
    assert!(!world.hidden().exists());
    assert_eq!(world.fake.asked().shows, 0);
    world.end().await;
}

/// The account takes another folder, in which files on demand are not possible, while the old one is shown.
#[tokio::test]
async fn another_folder_is_taken_while_the_old_one_is_stored() {
    let world = World::stored(MINE).await;
    put_online(&world.hidden().join("restored.txt"), "v1");
    fs::write(world.hidden().join("restored.txt"), b"restored").unwrap();
    let old = world.folder();
    let new = world.home.join("Other");
    let running = world.running();
    let path = new.to_str().unwrap().to_owned();
    let looked = running
        .check_sync_root(&me(), &world.id, path)
        .await
        .unwrap();
    world.fake.asked().possible = Some(WhenOpened::new(WhenOpenedResult::FileSystem));
    let token = looked.check_token.unwrap();
    let answer = running.use_sync_root(&me(), &world.id, &token).await;
    assert_eq!(answer.unwrap().result, SetupResult::Ok);
    let folder = world.folder();
    assert_eq!(folder.folder(), new);
    assert_ne!(folder.marker, old.marker);
    assert!(!folder.when_opened && folder.storage.is_none());
    world
        .until("the old one is free", |_| !world.hidden().exists())
        .await;
    world.until_nobody_leaves().await;
    let mut files = mine();
    // Its mark came with it: the state database knew none.
    files.insert("restored.txt".to_owned(), b"restored".to_vec());
    assert_eq!(files_in(&world.place()), files);
    assert!(world.fake.asked().shown.is_none());
    assert!(!world.sync.shelf.shows(&old) && !world.sync.shelf.shows(&folder));
    world.end().await;
}

/// A program that waits for the content of a file it opened.
struct Program(Option<tokio::sync::oneshot::Sender<NoContent>>);

impl Sink for Program {
    fn started(&self) {}

    fn write(&mut self, _: &[u8]) -> Result<(), NoContent> {
        panic!("this drive has nothing to give")
    }

    fn restart(&mut self) -> Result<(), NoContent> {
        Ok(())
    }

    fn is_stopped(&self) -> bool {
        false
    }

    fn on_stop(&self, _: Box<dyn FnOnce() + Send>) {}

    fn done(self: Box<Self>) -> Result<(), NoContent> {
        panic!("this drive has nothing to give")
    }

    fn fail(mut self: Box<Self>, why: NoContent) {
        self.0.take().unwrap().send(why).unwrap();
    }
}

/// A sign-in at a Microsoft that nobody reaches.
/// One user, two sessions with a message bus each, and so two daemons with the same accounts: the second one neither shows
/// nor moves what the first one has, and has it once that ends.
#[tokio::test]
async fn a_second_daemon_leaves_the_folder_alone() {
    let world = World::stored(MINE).await;
    let fake = Fake::default();
    let mut machine = crate::Machine::new(&world.home);
    machine.places.temporary = vec![world.dir.path().join("temporary")];
    machine.places.refuse_memory = false;
    machine.on_demand = OnDemand::of(Arc::new(fake.clone()));
    let state = world.dir.path().join("state");
    let timing = world.shared.env.timing;
    let (other, _events) = shared_with_events(&world.session, &state, machine, &timing).await;
    let live = Account::new(
        world
            .shared
            .with(|state| state.account(&world.id).unwrap().to_record()),
    );
    let (tree, sync) = (Arc::clone(&live.tree), Arc::clone(&live.sync));
    other.with(|state| state.accounts.push(live));
    let why = || {
        other.with(|state| match &state.live(&world.id)?.synced.away {
            Some(shelf::Away::Unavailable(not)) => Some(not.details.clone()),
            _ => None,
        })
    };
    let until = async |what: &str, is_so: &dyn Fn() -> bool| {
        let wait = async {
            while !is_so() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let done = tokio::time::timeout(Duration::from_secs(60), wait).await;
        assert!(done.is_ok(), "it did not happen: {what}");
    };
    other.spawn(host::run(
        Arc::clone(&other),
        world.id.clone(),
        Runtime::new(),
        tree,
        Arc::clone(&sync),
    ));
    until("it says so", &|| why().is_some()).await;
    assert!(why().unwrap().contains("another session"), "{:?}", why());
    // Neither does it take the files out, whatever its own user wants there.
    other.update(&world.id, |live| {
        live.record.folder.as_mut().unwrap().leaves();
    });
    sync.poke();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(files_in(&world.hidden()), mine());
    assert_eq!(fake.asked().shows, 0);
    assert_eq!(world.fake.asked().shows, 1);
    assert!(
        world
            .shared
            .with(|state| is_shown(&state.live(&world.id).unwrap()))
    );

    // The first one ends.
    other.update(&world.id, |live| {
        let folder = live.record.folder.as_mut().unwrap();
        folder.storage.as_mut().unwrap().step = Step::There;
    });
    world.shared.stop.cancel();
    world.shared.join(Duration::from_secs(20)).await;
    world.sync.shelf.put_away(true).await.unwrap();
    shelf::let_all_go(&world.shared);
    sync.poke();
    until("it has the folder", &|| fake.asked().shows == 1).await;
    assert_eq!(files_in(&world.hidden()), mine());
    other.stop.cancel();
    other.join(Duration::from_secs(20)).await;
    world.end().await;
}

impl World {
    /// The same as [`stored`](Self::stored), with `a.txt` online only and no host any more: what a call does alone.
    async fn without_a_host() -> Self {
        let world = Self::new(MINE).await;
        world.change(|live| live.record.folder.as_mut().unwrap().when_opened = true);
        let runtime = Runtime::new();
        world.host_with(runtime.clone());
        world.until("it is shown", is_shown).await;
        runtime.stop.cancel();
        // It waits for nothing else, so it ends as soon as it has its turn.
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        // The very file: the state database knows it by its number.
        let path = world.hidden().join("a.txt");
        let file = fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(path)
            .unwrap();
        let moment = Moment {
            seconds: 1_600_000_000,
            nanos: 0,
        };
        asya_drive_vfs::set(&file, &Mark::new("ID", "v1", 5, moment).unwrap()).unwrap();
        world.set_online("a.txt", true).await;
        world
    }

    /// As if the engine had found this of the folder.
    fn has_problem(&self, problem: FolderProblem, found: asya_drive_engine::FolderProblem) {
        self.pretend_engine();
        self.shared.update(&self.id, |live| {
            live.synced.view = Some(Arc::new(view(State::Folder(found))));
            live.synced.folder = Some(problem);
        });
    }

    /// Fails unless the files are an ordinary folder at their own place, without the one that was online only, and
    /// both sides are to be merged: what is missing here is not deleted there.
    fn is_ordinary_and_merges(&self) {
        let mut files = mine();
        files.remove("a.txt");
        assert_eq!(files_in(&self.place()), files);
        assert!(!self.hidden().exists());
        assert!(self.place().join(MARKER).exists());
        assert!(self.fake.asked().shown.is_none());
        let folder = self.folder();
        assert_eq!(folder.state, FolderState::Binding);
        assert!(folder.merge && folder.storage.is_none());
        assert!(folder.when_opened, "what the user wants stays known");
    }
}

/// Somebody deleted the marker in the storage folder.
#[tokio::test]
async fn a_storage_folder_without_its_marker_goes_on_as_the_user_says() {
    use asya_drive_engine::FolderProblem as Found;

    let world = World::without_a_host().await;
    let running = world.running();
    let go_on = async |files| {
        let answer = running.continue_with_folder(&world.id, files, false).await;
        answer.unwrap()
    };
    // Nothing is wrong yet.
    assert_eq!(go_on(3).await.result, SetupResult::NotOffered);
    fs::remove_file(world.hidden().join(MARKER)).unwrap();
    world.has_problem(FolderProblem::Unmarked, Found::Unmarked);
    // Not the number the user read: nothing is touched, and they are told the right one.
    let other = go_on(2).await;
    assert_eq!(other.result, SetupResult::Changed);
    assert_eq!(other.check.unwrap().files, Some(3));
    assert!(world.folder().is_stored());
    assert_eq!(files_in(&world.hidden()).len(), 3);
    assert_eq!(go_on(3).await.result, SetupResult::Ok);
    world.is_ordinary_and_merges();
    world.end().await;
}

/// The storage folder is gone: the drive's files come into a new folder at the old place, and the user is told where the
/// old one was.
#[tokio::test]
async fn a_storage_folder_that_is_gone_is_downloaded_again() {
    use asya_drive_engine::FolderProblem as Found;

    let world = World::without_a_host().await;
    let running = world.running();
    let not_yet = running.download_again(&world.id).await.unwrap();
    assert_eq!(not_yet.result, SetupResult::NotOffered);
    let taken = world.dir.path().join("taken");
    fs::rename(world.hidden(), &taken).unwrap();
    world.has_problem(FolderProblem::Missing, Found::Missing);
    let done = running.download_again(&world.id).await.unwrap();
    assert_eq!(done.result, SetupResult::Ok, "{done:?}");
    assert_eq!(files_in(&world.place()), BTreeMap::new());
    let folder = world.folder();
    assert_eq!(folder.state, FolderState::Binding);
    assert!(folder.merge && folder.storage.is_none() && folder.when_opened);
    assert_eq!(files_in(&taken).len(), 3, "nothing of it was touched");
    let lost = world.shared.with(|state| state.lost.clone());
    assert_eq!(Path::new(&lost[0].storage), world.hidden());
    world.end().await;
}

/// Where the system chooses the folder, one that has to be confirmed again is not left lying: it goes in with all that is
/// in it, also what no drive has yet.
#[tokio::test]
async fn a_folder_to_confirm_again_goes_into_the_storage_with_what_never_synced() {
    let world = World::new(MINE).await;
    world.change(|live| live.record.folder.as_mut().unwrap().state = FolderState::Again);
    fs::write(world.place().join("new.txt"), b"never synced").unwrap();
    let running = world.running();
    let done = running.confirm_own_folder(&world.id, Vec::new()).await;
    let done = done.unwrap().unwrap();
    assert_eq!(done.result, SetupResult::Ok, "{done:?}");
    let folder = world.folder();
    assert_eq!(folder.state, FolderState::Binding);
    assert!(folder.merge && folder.when_opened && folder.folder() == world.place());
    world.host();
    world.until("it is shown", is_shown).await;
    let mut files = mine();
    files.insert("new.txt".to_owned(), b"never synced".to_vec());
    assert_eq!(files_in(&world.hidden()), files);
    world.end().await;
}

/// A new, empty folder takes the place of that one only when it is certainly gone.
#[tokio::test]
async fn a_folder_to_confirm_again_is_waited_for_unless_it_is_gone() {
    let world = World::new(MINE).await;
    world.change(|live| live.record.folder.as_mut().unwrap().state = FolderState::Again);
    let running = world.running();
    let ask = || running.confirm_own_folder(&world.id, Vec::new());
    // Its disk is not connected: not even the folder above is there.
    let place = world.place().to_str().unwrap().to_owned();
    let set = |path: String| {
        world.change(|live| live.record.folder.as_mut().unwrap().path = path);
    };
    set(format!("{}/away/{PLACE}", world.home.display()));
    let waits = ask().await.unwrap().unwrap();
    assert_eq!(waits.result, SetupResult::Failed);
    assert!(waits.details.is_some());
    assert_eq!(world.folder().state, FolderState::Again);
    set(place);
    // Its files are still on their way out of a storage folder.
    let storage = moves::choose(&world.folder()).unwrap();
    world.change(|live| live.record.folder.as_mut().unwrap().storage = Some(storage));
    let busy = ask().await;
    assert!(
        matches!(busy, Err(asya_drive_ipc::DaemonError::Busy(_))),
        "{busy:?}"
    );
    world.change(|live| live.record.folder.as_mut().unwrap().storage = None);
    fs::rename(world.place(), world.home.join("taken")).unwrap();
    assert!(ask().await.unwrap().is_none());
    assert_eq!(files_in(&world.home.join("taken")), mine());
    world.end().await;
}

/// The user says where the files go when the system had chosen their folder, and sees the place before.
#[tokio::test]
async fn everything_is_kept_in_the_place_the_user_was_shown() {
    let world = World::without_a_host().await;
    let running = world.running();
    let place_for = async |within: Option<String>| {
        let place = running.place_for_files(&world.id, within.as_deref()).await;
        place.unwrap()
    };
    // A folder beside its storage has a place of its own.
    let refused = running.place_for_files(&world.id, None).await;
    assert!(
        matches!(
            refused,
            Err(asya_drive_ipc::DaemonError::InvalidArgument(_))
        ),
        "{refused:?}"
    );
    world.fake.asked().chooses = true;
    let here = running.files_here(&world.id).await.unwrap();
    assert_eq!(here.when_opened.folder_by_system, Some(true));

    // The service's name, in the home folder.
    let first = place_for(None).await.path.unwrap();
    assert_eq!(Path::new(&first).parent(), Some(world.home.as_path()));
    let name = Path::new(&first).file_name().unwrap().to_str().unwrap();
    let docs = world.home.join("Documents");
    fs::create_dir(&docs).unwrap();
    fs::create_dir(docs.join(name)).unwrap();
    let within = docs.to_str().unwrap().to_owned();
    let place = place_for(Some(within.clone())).await;
    assert_eq!(place.result, FolderCheckResult::New, "{place:?}");
    let shown = place.path.unwrap();
    assert_eq!(Path::new(&shown), docs.join(format!("{name} (2)")));
    let missing = place_for(Some(format!("{within}/none"))).await;
    assert_eq!(missing.result, FolderCheckResult::Failed);
    fs::write(docs.join("file"), "").unwrap();
    let file = place_for(Some(format!("{within}/file"))).await;
    assert_eq!(file.reason, Some(FolderRefusal::AFile));

    // Somebody took it since: the next one is shown, and nothing changes.
    fs::create_dir(&shown).unwrap();
    let keep = async |path: &str| {
        let kept = running.keep_everything_in(&world.id, path.to_owned()).await;
        kept.unwrap()
    };
    let refused = keep(&shown).await;
    assert_eq!(refused.result, ChangeFilesResult::PlaceRefused);
    let next = refused.place.unwrap().path.unwrap();
    assert_eq!(Path::new(&next), docs.join(format!("{name} (3)")));
    assert!(world.folder().when_opened && world.folder().goes_to.is_none());
    for _ in 0..2 {
        assert_eq!(keep(&next).await.result, ChangeFilesResult::Ok);
        assert!(!world.folder().when_opened);
        assert_eq!(world.folder().goes_to.as_deref(), Some(next.as_str()));
    }
    // The user thinks better of it.
    let back = running.change_files(&world.id, FilesMode::WhenOpened, false);
    assert_eq!(back.await.unwrap().result, ChangeFilesResult::Ok);
    assert!(world.folder().when_opened && world.folder().goes_to.is_none());
    world.end().await;
}

/// The folder was made among the storage folders, and the user wants every file here before the host began with it.
#[tokio::test]
async fn a_folder_made_among_the_storage_folders_comes_out_of_them_when_everything_is_kept() {
    let world = World::new(MINE).await;
    {
        let mut asked = world.fake.asked();
        asked.chooses = true;
        asked.among = Some(world.place());
    }
    let running = world.running();
    let here = running.files_here(&world.id).await.unwrap();
    assert_eq!(here.files, FilesMode::Everything);
    assert_eq!(here.when_opened.folder_by_system, Some(true));
    let place = running.place_for_files(&world.id, None).await.unwrap();
    assert_eq!(place.result, FolderCheckResult::New, "{place:?}");
    let place = place.path.unwrap();
    let kept = running.keep_everything_in(&world.id, place.clone()).await;
    assert_eq!(kept.unwrap().result, ChangeFilesResult::Ok);
    let folder = world.folder();
    assert!(!folder.when_opened && folder.storage.is_none());
    assert_eq!(folder.goes_to, Some(place));

    world.host();
    let is_out = || world.fake.asked().among.is_none();
    world
        .until("it is out", |live| {
            is_out() && live.record.folder.as_ref().unwrap().storage.is_none()
        })
        .await;
    // Where a folder goes on a Mac is told by the tests of `moves_macos.rs`: here it has a place of its own.
    assert_eq!(files_in(&world.place()), mine());
    assert_eq!(world.known().await, (world.place(), false));
    assert!(world.folder().goes_to.is_none());
    assert_eq!(world.fake.asked().shows, 0);
    world.end().await;
}

/// The files are at the first place, and the state database does not know it yet: only the record says where they are.
#[tokio::test]
async fn files_on_their_way_out_are_not_sent_to_another_place() {
    let world = World::stored(MINE).await;
    world.fake.asked().chooses = true;
    let docs = world.home.join("Documents");
    fs::create_dir(&docs).unwrap();
    let running = world.running();
    let first = running.place_for_files(&world.id, None).await.unwrap();
    let within = docs.to_str().unwrap();
    let other = running.place_for_files(&world.id, Some(within)).await;
    let (first, other) = (first.path.unwrap(), other.unwrap().path.unwrap());
    // Something else has the path in the state database, so it cannot take the folder's new one.
    let blocks = DriveId::new("another-drive").unwrap();
    let (of, taken) = (blocks.clone(), world.place());
    world
        .tree
        .stage(world.drive.clone(), move |store, key| {
            let root = store.sync_roots(key)?.pop().unwrap();
            let mut mark = root.mark;
            mark.id = [9; 16];
            let drive = store.add_drive(&of, HashKind::QuickXor)?;
            store.add_sync_root(drive, &id_of("root"), &taken, root.identity, &mark)?;
            Ok(())
        })
        .await;
    let keep = |path: &str| {
        let (running, id, path) = (world.running(), world.id.clone(), path.to_owned());
        async move { running.keep_everything_in(&id, path).await }
    };
    assert_eq!(keep(&first).await.unwrap().result, ChangeFilesResult::Ok);
    world
        .until("it cannot be written down", |live| {
            let folder = live.record.folder.as_ref().unwrap();
            folder.is_going_out() && live.synced.away.is_some()
        })
        .await;
    assert_eq!(files_in(&world.place()), mine());

    let busy = keep(&other).await;
    assert!(
        matches!(busy, Err(asya_drive_ipc::DaemonError::Busy(_))),
        "{busy:?}"
    );
    // Also for one who changes his mind and back again meanwhile.
    for files in [FilesMode::WhenOpened, FilesMode::Everything] {
        let changed = running.change_files(&world.id, files, false).await;
        assert_eq!(changed.unwrap().result, ChangeFilesResult::Ok);
        assert_eq!(world.folder().goes_to.as_deref(), Some(first.as_str()));
    }
    assert_eq!(keep(&first).await.unwrap().result, ChangeFilesResult::Ok);
    assert_eq!(world.folder().goes_to.as_deref(), Some(first.as_str()));

    world
        .tree
        .stage(blocks, |store, key| {
            let root = store.sync_roots(key)?.pop().unwrap();
            store.move_root(root.key, Path::new("/elsewhere"), &root.identity)
        })
        .await;
    world
        .until("it is ordinary", |live| {
            live.record.folder.as_ref().unwrap().storage.is_none()
        })
        .await;
    assert_eq!(files_in(&world.place()), mine());
    assert_eq!(world.known().await, (world.place(), false));
    assert!(world.folder().goes_to.is_none());
    world.end().await;
}

/// Everything is to stay before anything was moved: the folder has its own place, and is told no other.
#[tokio::test]
async fn a_folder_that_stays_where_it_is_has_no_other_place() {
    let world = World::new(MINE).await;
    world.fake.asked().chooses = true;
    let mut folder = world.folder();
    folder.storage = Some(moves::choose(&folder).unwrap());
    folder.goes_to = Some(world.home.join("Mine").to_str().unwrap().to_owned());
    world.change(|live| live.record.folder = Some(folder));
    let running = world.running();
    // It has a place of its own, where it still is.
    let here = running.files_here(&world.id).await.unwrap();
    assert_eq!(here.when_opened.folder_by_system, None);
    let refused = running.place_for_files(&world.id, None).await;
    assert!(
        matches!(
            refused,
            Err(asya_drive_ipc::DaemonError::InvalidArgument(_))
        ),
        "{refused:?}"
    );
    world.host();
    world
        .until("it stays", |live| {
            live.record.folder.as_ref().unwrap().storage.is_none()
        })
        .await;
    assert!(world.folder().goes_to.is_none());
    assert_eq!(files_in(&world.place()), mine());
    world.end().await;
}

/// A folder without an account has no window: why its files stay where they are is told, until they are back.
#[tokio::test]
async fn files_that_cannot_go_back_are_told_of_and_so_is_what_the_system_kept() {
    use crate::file::LostKind;

    let world = World::stored(MINE).await;
    let folder = world.folder();
    let marker = folder.marker.clone();
    let kinds = || {
        world.shared.with(|state| {
            let lost = state.lost.iter();
            lost.map(|lost| (lost.kind(), lost.unsure))
                .collect::<Vec<_>>()
        })
    };
    world.fake.asked().stuck = Some("the system doesn't answer".to_owned());
    world.shared.with(|state| {
        let name = state.live(&world.id).unwrap().record.name.clone();
        state.reserve(world.id.clone(), name, folder.clone())
    });
    world.change(|live| live.record.folder = None);
    shelf::leave_behind(
        &world.shared,
        marker,
        Some(Arc::clone(&world.sync)),
        Some(Known::new()),
    );
    let wait = async |is_so: &dyn Fn() -> bool| {
        while !is_so() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let limit = Duration::from_secs(60);
    let is_told = || kinds() == [(LostKind::Waits, false)];
    tokio::time::timeout(limit, wait(&is_told)).await.unwrap();
    {
        let mut asked = world.fake.asked();
        asked.stuck = None;
        asked.kept = Some(Kept {
            place: world.home.join("kept"),
            is_certain: false,
        });
    }
    let is_done = || kinds() == [(LostKind::Kept, true)] && !world.hidden().exists();
    tokio::time::timeout(limit, wait(&is_done)).await.unwrap();
    let (forgotten, had_account) = {
        let asked = world.fake.asked();
        (asked.forgotten.clone(), asked.had_account.last().copied())
    };
    assert_eq!(forgotten.last(), Some(&world.hidden()));
    assert_eq!(had_account, Some(false));
    assert_eq!(files_in(&world.place()), mine());
    world.end().await;
}

/// Another drive is in the place of the account's, and the user takes it with the folder as it is.
#[tokio::test]
async fn a_new_drive_gets_the_folder_without_what_only_the_old_one_had() {
    let world = World::without_a_host().await;
    let new = record(2).identity;
    world.shared.update_account(&world.id, |live| {
        live.own.replaced_by = Some(new.clone());
    });
    let running = world.running();
    let offered = running.prepare_adopt_drive(&me(), &world.id).await.unwrap();
    assert_eq!(offered.files, 3, "the user sees them all");
    let taken = running
        .adopt_replaced_drive(&me(), &world.id, &offered.drive_token)
        .await;
    assert_eq!(taken.unwrap(), AdoptResult::Ok);
    world.is_ordinary_and_merges();
    let now = world.shared.with(|state| {
        let record = &state.account(&world.id).unwrap().own;
        (record.identity.clone(), record.replaced_by.is_none())
    });
    assert_eq!(now, (new, true));
    world.end().await;
}

/// `FinishSetupAs`, from the choice in the setup to the folder that is shown.
#[tokio::test]
async fn a_setup_with_files_on_demand_ends_with_the_folder_shown() {
    let world = World::new(MINE).await;
    world.change(|live| live.record.folder = None);
    let running = world.running();
    let check = async || {
        let path = world.place().to_str().unwrap().to_owned();
        let check = running.check_sync_root(&me(), &world.id, path).await;
        check.unwrap()
    };
    let finish = async |token: String, when_opened| {
        let excluded = Vec::new();
        let caller = me();
        let done = running.finish_setup(&caller, &world.id, &token, excluded, Some(when_opened));
        done.await.unwrap()
    };
    let first = check().await;
    let can = first.when_opened.unwrap().result;
    assert_eq!(can, WhenOpenedResult::Possible);
    // By the time the user confirms it, it is not possible any more: they are told before anything is set up.
    world.fake.asked().possible = Some(WhenOpened::new(WhenOpenedResult::FileSystem));
    let not = finish(first.check_token.unwrap(), true).await;
    assert_eq!(not.result, SetupResult::Changed);
    let why = not.check.unwrap().when_opened.unwrap().result;
    assert_eq!(why, WhenOpenedResult::FileSystem);
    let has_none = |live: &Live| live.record.folder.is_none();
    assert!(
        world
            .shared
            .with(|state| has_none(state.live(&world.id).unwrap().live))
    );

    world.fake.asked().possible = None;
    let done = finish(check().await.check_token.unwrap(), true).await;
    assert_eq!(done.result, SetupResult::Ok, "{done:?}");
    world.host();
    world.until("it is shown", is_shown).await;
    assert_eq!(files_in(&world.hidden()), mine());
    assert_eq!(world.known().await, (world.hidden(), true));
    world.end().await;
}

/// Signing out takes the account, and leaves an ordinary folder with what is on this computer.
#[tokio::test]
async fn signing_out_leaves_an_ordinary_folder() {
    let world = World::without_a_host().await;
    let when = asya_drive_ipc::types::WhenStoreUnreachable::Defer;
    let running = world.running();
    running.sign_out(me(), world.id.clone(), when).unwrap();
    let is_done = || {
        world.shared.with(|state| {
            let is_free = state.accounts.is_empty() && state.leaving.is_empty();
            is_free && state.deletable_databases == [world.id.clone()]
        })
    };
    let wait = async {
        while !is_done() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let done = tokio::time::timeout(Duration::from_secs(60), wait).await;
    assert!(done.is_ok(), "the account is removed");
    let mut files = mine();
    files.remove("a.txt");
    assert_eq!(files_in(&world.place()), files);
    assert!(!world.hidden().exists());
    assert!(world.fake.asked().shown.is_none());
    let (stored, _) = world.shared.file().load().unwrap();
    assert!(stored.accounts.is_empty() && stored.leaving_folders.is_empty());
    world.end().await;
}

/// ARCHITECTURE §9: before the programs are removed the folder is an ordinary one, and the user was told of every file
/// that leaves it.
#[tokio::test]
async fn before_a_removal_the_folder_is_ordinary_and_the_account_stays() {
    let world = World::without_a_host().await;
    world.host();
    let running = world.running();
    let before = files_in(&world.hidden());

    let found = running.before_removal().await.unwrap();
    let [folder] = &found.folders[..] else {
        panic!("{found:?}")
    };
    assert!(!found.done && folder.online_only_files == 1, "{found:?}");
    assert_eq!(folder.account, world.id);
    assert_eq!(folder.path, world.place().to_str().unwrap());

    // More than the user was told of: nothing changes, and it goes on being shown.
    let refused = running.make_ready_for_removal(0).await.unwrap();
    assert!(!refused.done && refused.folders == found.folders);
    assert_eq!(files_in(&world.hidden()), before);
    world.until("it is shown", is_shown).await;
    assert!(world.folder().is_stored());

    let done = running.make_ready_for_removal(1).await.unwrap();
    assert!(done.done, "{done:?}");
    world.is_ordinary_and_merges();
    // The daemon ends now. Until it has, nobody moves or shows anything again.
    world.sync.poke();
    tokio::time::sleep(Duration::from_millis(300)).await;
    world.is_ordinary_and_merges();
    // The next start finds the account, and merges the folder: nothing that is missing counts as deleted.
    let (stored, _) = world.shared.file().load().unwrap();
    let folder = stored.accounts[0].folder.clone().unwrap();
    assert!(folder.merge && folder.when_opened && folder.storage.is_none());
    assert_eq!(folder.state, FolderState::Binding);
    world.end().await;
}

/// A folder that a program uses can't be brought back: no file is moved, and the account goes on.
#[tokio::test]
async fn a_removal_that_cannot_be_prepared_changes_nothing() {
    let world = World::without_a_host().await;
    world.host();
    let before = files_in(&world.hidden());
    world.fake.asked().stays = Some("a program uses it".to_owned());
    let refused = world.running().make_ready_for_removal(1).await;
    assert!(
        matches!(refused, Err(asya_drive_ipc::DaemonError::Failed(_))),
        "{refused:?}"
    );
    assert_eq!(files_in(&world.hidden()), before);
    assert!(world.folder().is_stored());
    assert!(
        !world
            .shared
            .is_removed
            .load(std::sync::atomic::Ordering::SeqCst)
    );
    world.fake.asked().stays = None;
    world.sync.poke();
    world.until("it is shown", is_shown).await;
    world.end().await;
}

/// The end of the mount waits for no program, so it is asked before: nothing goes out of view, and the user reads which one
/// it is.
#[tokio::test]
async fn a_removal_waits_for_the_programs_that_use_a_folder() {
    let world = World::without_a_host().await;
    world.fake.asked().programs = vec!["editor".to_owned()];
    let running = world.running();
    let refused = running.make_ready_for_removal(1).await;
    let Err(asya_drive_ipc::DaemonError::Failed(why)) = refused else {
        panic!("{refused:?}")
    };
    assert!(why.contains("editor") && why.contains(PLACE), "{why}");
    assert!(world.fake.asked().shown.is_some(), "it stayed in view");
    assert!(world.folder().is_stored());
    world.fake.asked().programs.clear();
    assert!(running.make_ready_for_removal(1).await.unwrap().done);
    world.is_ordinary_and_merges();
    world.end().await;
}

/// A program opens a file between the question and the unmount. Nothing is moved, and the folder comes into view again.
#[tokio::test]
async fn a_program_that_comes_in_the_last_moment_stops_a_removal() {
    let world = World::without_a_host().await;
    world.host();
    let before = files_in(&world.hidden());
    world.fake.asked().late = vec!["editor".to_owned()];
    let running = world.running();
    let refused = running.make_ready_for_removal(1).await;
    let Err(asya_drive_ipc::DaemonError::Failed(why)) = refused else {
        panic!("{refused:?}")
    };
    assert!(why.contains("editor") && why.contains(PLACE), "{why}");
    assert_eq!(files_in(&world.hidden()), before);
    world.until("it is shown again", is_shown).await;
    world.fake.asked().programs.clear();
    assert!(running.make_ready_for_removal(1).await.unwrap().done);
    world.is_ordinary_and_merges();
    world.end().await;
}

/// A setup that failed had reserved the folder, and the account does not have it any more: it was signed out, or came back
/// with another one. Nobody else would move the files back.
#[tokio::test]
async fn a_folder_nobody_has_after_a_failed_setup_is_moved_back() {
    for is_gone in [false, true] {
        let world = World::without_a_host().await;
        let running = world.running();
        let folder = world.folder();
        let reserved = running.reserve_left(&world.id, Some(&folder.marker));
        let (shared, tree) = (&world.shared, &world.tree);
        let known = shelf::known_in(shared, tree, world.drive.clone(), &folder).await;
        assert_eq!(known.as_ref().map(Known::len), Some(1));
        world.shared.with(|state| {
            if is_gone {
                state.accounts.clear();
            } else {
                state.live_mut(&world.id).unwrap().record.folder = None;
            }
        });
        let left = Left {
            marker: folder.marker.clone(),
            sync: Arc::clone(&world.sync),
            known,
        };
        running.unreserve(&world.id, reserved, Some(left));
        let is_free = async {
            while !world.shared.with(|state| state.leaving.is_empty()) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), is_free)
            .await
            .unwrap();
        let mut files = mine();
        files.remove("a.txt");
        assert_eq!(files_in(&world.place()), files, "{is_gone}");
        assert!(!world.hidden().exists());
        world.end().await;
    }
}

/// The folder was made among the storage folders, where nobody finds it, and the host had not begun with it when its account
/// went, or took another folder. Its files come out all the same, whatever marks they have.
#[tokio::test]
async fn a_folder_made_among_the_storage_folders_does_not_stay_there_when_its_account_goes() {
    let world = World::new(MINE).await;
    let folder = world.folder();
    assert!(folder.storage.is_none());
    // An ordinary folder is left as it is.
    assert_eq!(shelf::as_left(&world.shared, folder.clone()), folder);
    {
        let mut asked = world.fake.asked();
        asked.chooses = true;
        asked.among = Some(world.place());
    }
    let running = world.running();
    let reserved = running.reserve_left(&world.id, Some(&folder.marker));
    assert!(reserved.is_some());
    let left = world.shared.with(|state| state.leaving[0].folder.clone());
    let storage = left.storage.clone().unwrap();
    assert_eq!(
        (storage.folder(), storage.step),
        (world.place().as_path(), Step::Leave)
    );
    assert!(left.has_no_marks());
    // It is written down until its files are out.
    assert!(crate::file::LeavingFolder::of(&world.id, "Home", &left, None).is_some());
    // The account's own record is as it was, for the case that it stays.
    assert_eq!(world.folder(), folder);
    world.end().await;
}

/// The state database has another folder, so it can't say which marks are ours. None is taken away for that.
#[tokio::test]
async fn no_mark_goes_while_the_state_database_does_not_know_the_folder() {
    for step in [Step::Into, Step::Back] {
        let world = World::without_a_host().await;
        world.sync.shelf.put_away(false).await.unwrap();
        let other = |store: &mut asya_drive_state::Store, key| {
            let root = store.sync_roots(key)?.pop().unwrap();
            let mut mark = root.mark;
            mark.id = [7; 16];
            store.rebind_root(root.key, &root.remote_folder, root.identity, &mark)
        };
        world.tree.stage(world.drive.clone(), other).await;
        world.change(|live| {
            let folder = live.record.folder.as_mut().unwrap();
            folder.own_marks = step == Step::Into;
            folder.storage.as_mut().unwrap().step = step;
        });
        world.host();
        world
            .until("it says so", |live| live.synced.away.is_some())
            .await;
        let mark = marking(&world.hidden().join("a.txt"));
        assert!(matches!(mark, Marked::OnlineOnly(_)), "{step:?}: {mark:?}");
        world.end().await;
    }
}

/// What cannot be looked through may have online-only files nobody wrote down, so it is not said that all are known.
#[tokio::test]
async fn a_folder_that_cannot_be_looked_through_is_not_known() {
    let world = World::without_a_host().await;
    let folder = world.folder();
    let known = || shelf::known_in(&world.shared, &world.tree, world.drive.clone(), &folder);
    assert_eq!(known().await.map(|known| known.len()), Some(1));
    let away = world.home.join("away");
    fs::rename(world.hidden(), &away).unwrap();
    assert_eq!(known().await, None);
    fs::rename(&away, world.hidden()).unwrap();
    world.end().await;
}

/// The user signs the account out while its folder is brought back. The removal is not done as long as Asya Drive still has
/// something to do for that folder.
#[tokio::test]
async fn a_sign_out_during_a_removal_is_waited_for() {
    let world = World::without_a_host().await;
    let running = world.running();
    let (shared, id) = (Arc::clone(&world.shared), world.id.clone());
    world.fake.asked().meanwhile = Some(Box::pin(async move {
        let running = crate::Running { shared };
        let when = asya_drive_ipc::types::WhenStoreUnreachable::Defer;
        running.sign_out(me(), id, when).unwrap();
        while !running.shared.with(|state| state.accounts.is_empty()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }));
    let busy = running.make_ready_for_removal(1).await;
    let Err(asya_drive_ipc::DaemonError::Busy(why)) = busy else {
        panic!("{busy:?}")
    };
    // Should it never end, the user reads which folder it is.
    assert!(why.contains(HIDDEN) && why.contains("Account 1"), "{why}");
    let is_free = async {
        while !world.shared.with(|state| state.leaving.is_empty()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(60), is_free)
        .await
        .unwrap();
    assert!(running.make_ready_for_removal(0).await.unwrap().done);
    let mut files = mine();
    files.remove("a.txt");
    assert_eq!(files_in(&world.place()), files);
    assert!(!world.hidden().exists());
    world.end().await;
}

/// The account's own task was about to show the folder when all of them went out of view for a removal.
#[tokio::test]
async fn a_folder_is_not_shown_again_during_a_removal() {
    use std::sync::atomic::Ordering;

    let world = World::new(MINE).await;
    let turn = world.sync.shelf.take_turn().await;
    world.change(|live| live.record.folder.as_mut().unwrap().when_opened = true);
    world.host();
    let is_there = |live: &Entry<'_>| live.record.folder.as_ref().unwrap().is_stored();
    world.until("it is in the storage folder", is_there).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    world.shared.is_removed.store(true, Ordering::SeqCst);
    drop(turn);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.fake.asked().shows, 0);
    world.shared.is_removed.store(false, Ordering::SeqCst);
    world.sync.poke();
    world.until("it is shown", is_shown).await;
    world.end().await;
}

/// The limit of whoever takes a folder out of view is over before the unmount is. What comes of it is known all the same.
#[tokio::test]
async fn a_folder_that_goes_out_of_view_late_is_not_taken_for_shown() {
    let world = World::without_a_host().await;
    let shelf = &world.sync.shelf;
    let away = async |stays: Option<&str>| {
        world.fake.asked().hangs = true;
        world.fake.asked().stays = stays.map(str::to_owned);
        let limit = Duration::from_millis(100);
        assert!(
            tokio::time::timeout(limit, shelf.put_away(false))
                .await
                .is_err()
        );
        world.fake.asked().hangs = false;
        // The next one comes after it.
        drop(
            tokio::time::timeout(Duration::from_secs(60), shelf.take_turn())
                .await
                .unwrap(),
        );
        shelf.shows(&world.folder())
    };
    assert!(away(Some("a program holds it")).await, "it is still there");
    assert!(!away(None).await);
    world.end().await;
}

/// The user puts the storage folder at the folder's own place and says so. What is online only in it was put there by us,
/// also while the files are to go into a storage folder again. What a program wrote into such a file before that, in place,
/// is in the folder afterwards, whatever comes next.
#[tokio::test]
async fn a_folder_that_was_put_back_by_hand_keeps_its_online_only_files() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Then {
        Shown(bool),
        Removed,
        SignedOut,
    }
    // Nothing, no more than the whole file has, and more.
    for typed in ["", "typed", "typed a lot"] {
        for then in [
            Then::Shown(true),
            Then::Shown(false),
            Then::Removed,
            Then::SignedOut,
        ] {
            let case = format!("{then:?} {typed:?}");
            let world = World::without_a_host().await;
            world.sync.shelf.put_away(false).await.unwrap();
            World::open(&world.place());
            fs::remove_dir_all(world.place()).unwrap();
            fs::rename(world.hidden(), world.place()).unwrap();
            if !typed.is_empty() {
                fs::write(world.place().join("a.txt"), typed).unwrap();
            }
            let running = world.running();
            let place = world.place().to_str().unwrap().to_owned();
            let found = running.locate_sync_root(&me(), &world.id, place).await;
            assert_eq!(found.unwrap().result, FolderCheckResult::Same, "{case}");
            let folder = world.folder();
            assert_eq!(folder.storage.as_ref().unwrap().step, Step::Into);
            assert!(!folder.has_no_marks(), "{case}");
            // The next start knows it too.
            let (stored, _) = world.shared.file().load().unwrap();
            assert!(!stored.accounts[0].folder.as_ref().unwrap().has_no_marks());

            let mut files = mine();
            files.remove("a.txt");
            if !typed.is_empty() {
                // What is longer than the file it stood for is no part of that.
                let is_whole = typed.len() > 5 && !matches!(then, Then::Shown(_));
                let name = if is_whole {
                    "a.txt"
                } else {
                    "a (incomplete).txt"
                };
                files.insert(name.to_owned(), typed.as_bytes().to_vec());
            }
            match then {
                Then::Shown(when_opened) => {
                    world.change(|live| {
                        live.record.folder.as_mut().unwrap().when_opened = when_opened;
                    });
                    world.host();
                    world.until("it is shown", is_shown).await;
                    assert!(!world.folder().own_marks, "that is so by itself now");
                    let mark = marking(&world.hidden().join("a.txt"));
                    assert!(matches!(mark, Marked::OnlineOnly(_)), "{case}: {mark:?}");
                    files.insert("a.txt".to_owned(), Vec::new());
                    assert_eq!(files_in(&world.hidden()), files, "{case}");
                }
                Then::Removed => {
                    let found = running.before_removal().await.unwrap();
                    let leaves = u64::from(typed.len() <= 5);
                    assert_eq!(found.folders[0].online_only_files, leaves, "{case}");
                    assert!(running.make_ready_for_removal(leaves).await.unwrap().done);
                    assert_eq!(files_in(&world.place()), files, "{case}");
                    let folder = world.folder();
                    assert!(folder.merge && folder.storage.is_none(), "{case}");
                    assert_eq!(folder.state, FolderState::Binding);
                }
                Then::SignedOut => {
                    let when = asya_drive_ipc::types::WhenStoreUnreachable::Defer;
                    running.sign_out(me(), world.id.clone(), when).unwrap();
                    let is_free = async {
                        while !world
                            .shared
                            .with(|state| state.accounts.is_empty() && state.leaving.is_empty())
                        {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    };
                    tokio::time::timeout(Duration::from_secs(60), is_free)
                        .await
                        .unwrap();
                    assert_eq!(files_in(&world.place()), files, "{case}");
                }
            }
            world.end().await;
        }
    }
}

/// The engine was cut off between making an online-only file and writing that down, and the account is paused, so no
/// engine comes that would find it. It is no empty file of the user's.
#[tokio::test]
async fn an_online_only_file_nobody_wrote_down_leaves_too() {
    let world = World::without_a_host().await;
    let new = world.hidden().join("Work/new.txt");
    let moment = Moment {
        seconds: 1_600_000_000,
        nanos: 0,
    };
    let mark = Mark::new(id_of("Work/b.txt").as_str(), "v1", 4, moment).unwrap();
    asya_drive_vfs::set(&fs::File::create_new(new).unwrap(), &mark).unwrap();
    // Its mark came with it from elsewhere: the drive has nothing of that name.
    put_online(&world.hidden().join("foreign.txt"), "v1");
    let running = world.running();
    let found = running.before_removal().await.unwrap();
    assert_eq!(found.folders[0].online_only_files, 2);
    assert!(running.make_ready_for_removal(2).await.unwrap().done);
    let mut files = mine();
    files.remove("a.txt");
    files.insert("foreign.txt".to_owned(), Vec::new());
    assert_eq!(files_in(&world.place()), files);
    world.end().await;
}

/// What is always kept is still so after the folder was an ordinary one, and nothing that was synced is remembered: whoever
/// still took the folder for the one before would find files deleted in it.
#[tokio::test]
async fn an_ordinary_folder_keeps_the_wishes_and_forgets_what_was_synced() {
    let world = World::without_a_host().await;
    let wish = |store: &mut asya_drive_state::Store, key| {
        let root = store.sync_roots(key)?.pop().unwrap();
        store.wish(root.key, &[id_of("Work")], asya_drive_state::Wish::Keep)
    };
    world.tree.stage(world.drive.clone(), wish).await;
    assert!(
        world
            .running()
            .make_ready_for_removal(1)
            .await
            .unwrap()
            .done
    );
    assert_eq!(world.known().await, (world.place(), false));
    let look = |store: &mut asya_drive_state::Store, key| {
        let root = store.sync_roots(key)?.pop().unwrap();
        assert_eq!(store.base_items(root.key)?, []);
        let wishes = store.wishes(root.key)?;
        assert_eq!(wishes, [(id_of("Work"), asya_drive_state::Wish::Keep)]);
        Ok::<(), asya_drive_state::Error>(())
    };
    world.tree.stage(world.drive.clone(), look).await;
    world.end().await;
}

/// The state database knows another folder, so it can't say which folders of the drive are left out. They would all come:
/// the user is asked first.
#[tokio::test]
async fn an_unknown_choice_of_folders_is_asked_for_again() {
    let world = World::without_a_host().await;
    let other = |store: &mut asya_drive_state::Store, key| {
        let root = store.sync_roots(key)?.pop().unwrap();
        let mut mark = root.mark;
        mark.id = [7; 16];
        store.rebind_root(root.key, &root.remote_folder, root.identity, &mark)
    };
    world.tree.stage(world.drive.clone(), other).await;
    assert!(
        world
            .running()
            .make_ready_for_removal(1)
            .await
            .unwrap()
            .done
    );
    let folder = world.folder();
    assert_eq!(folder.state, FolderState::Again);
    assert!(folder.storage.is_none() && folder.excluded.is_none());
    let mut files = mine();
    files.remove("a.txt");
    assert_eq!(files_in(&world.place()), files);
    world.end().await;
}

/// A second folder cannot go back though everything looked well before: nothing can be renamed where it is. The first one,
/// which was done by then, goes on by itself, and neither loses a file.
#[tokio::test]
async fn a_removal_that_fails_at_the_second_folder_loses_nothing() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let world = World::without_a_host().await;
    let above = world.home.join("Second");
    fs::create_dir(&above).unwrap();
    let (place, hidden) = (above.join(PLACE), above.join(HIDDEN));
    let root = bind(world.dir.path(), &place, &world.home);
    fs::write(place.join("second.txt"), b"second").unwrap();
    let mut folder = bound_record(&place, &root);
    folder.storage = Some(moves::choose(&folder).unwrap());
    moves::into_storage(&folder, &Known::new()).unwrap();
    prepare(&place, "It isn't running.").unwrap();
    folder.storage.as_mut().unwrap().step = Step::There;
    folder.when_opened = true;
    folder.state = FolderState::Again;
    let mut live = Account::new(record(2));
    live.record.folder = Some(folder);
    world.shared.with(|state| state.accounts.push(live));
    world.host();

    let close = |mode| fs::set_permissions(&above, fs::Permissions::from_mode(mode)).unwrap();
    let running = world.running();
    close(0o500);
    let refused = running.make_ready_for_removal(1).await;
    close(0o700);
    assert!(
        matches!(refused, Err(asya_drive_ipc::DaemonError::Failed(_))),
        "{refused:?}"
    );
    assert_eq!(fs::read(hidden.join("second.txt")).unwrap(), b"second");
    assert!(
        !world
            .shared
            .is_removed
            .load(std::sync::atomic::Ordering::SeqCst)
    );

    // The drive is listed again where the state database had to be made anew. Then it is shown as before.
    let mut files = mine();
    files.remove("a.txt");
    let again = async {
        while !world
            .shared
            .with(|state| state.live(&world.id).as_ref().is_some_and(is_shown))
        {
            let is_ready = world.tree.view().is_ready();
            if !is_ready && world.tree.open(&world.shared, &world.id).await.is_ok() {
                let list = |store: &mut asya_drive_state::Store, key| {
                    let cursor = store.cursor(key)?;
                    let link = DeltaLink::new("https://graph.example/delta").unwrap();
                    let page = DeltaPage {
                        items: vec![entry(id_of("root"), None, "root", ItemKind::Root)],
                        link: PageLink::Final(link),
                    };
                    store.apply_delta_page(key, &cursor, &page).map(drop)
                };
                world.tree.stage(world.drive.clone(), list).await;
            }
            world.sync.poke();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let done = tokio::time::timeout(Duration::from_secs(60), again).await;
    assert!(done.is_ok(), "it is shown again: {:?}", world.folder());
    assert_eq!(files_in(&world.hidden()), files);
    assert!(world.folder().when_opened && world.folder().state == FolderState::Bound);

    // Once the second one can be moved, both are ordinary folders with every file.
    let done = running.make_ready_for_removal(0).await.unwrap();
    assert!(done.done, "{done:?}");
    assert_eq!(files_in(&world.place()), files);
    assert_eq!(fs::read(place.join("second.txt")).unwrap(), b"second");
    assert!(!world.hidden().exists() && !hidden.exists());
    world.end().await;
}

/// The unmount hangs. A call that needs the folder out of view gives up in time, and no other account waits for longer.
#[tokio::test]
async fn a_folder_that_does_not_go_out_of_view_holds_nobody_up() {
    const LIMIT: Duration = Duration::from_secs(1);
    // Far more than the limit, and far less than for ever.
    const SOON: Duration = Duration::from_secs(30);
    let world = World::patient(MINE, LIMIT).await.in_storage().await;
    let running = world.running();
    world.fake.asked().hangs = true;
    let place = world.place().to_str().unwrap().to_owned();
    let caller = me();
    let locate = running.locate_sync_root(&caller, &world.id, place);
    let others = async {
        // It has the turn first.
        tokio::time::sleep(Duration::from_millis(100)).await;
        drop(world.shared.setups.lock().await);
    };
    let both = async { tokio::join!(locate, others) };
    let (found, ()) = tokio::time::timeout(SOON, both).await.unwrap();
    assert!(
        matches!(found, Err(asya_drive_ipc::DaemonError::Busy(_))),
        "{found:?}"
    );
    assert_eq!(files_in(&world.hidden()), mine());

    // Another folder is taken all the same, and the old one waits.
    let new = world.home.join("Other").to_str().unwrap().to_owned();
    let caller = me();
    let looked = running.check_sync_root(&caller, &world.id, new.clone());
    let looked = tokio::time::timeout(SOON, looked).await.unwrap().unwrap();
    world.fake.asked().possible = Some(WhenOpened::new(WhenOpenedResult::FileSystem));
    let token = looked.check_token.unwrap();
    let caller = me();
    let answer = running.use_sync_root(&caller, &world.id, &token);
    let answer = tokio::time::timeout(SOON, answer).await.unwrap();
    assert_eq!(answer.unwrap().result, SetupResult::Ok);
    assert_eq!(world.folder().folder(), Path::new(&new));
    drop(
        tokio::time::timeout(SOON, world.shared.setups.lock())
            .await
            .unwrap(),
    );
    assert_eq!(files_in(&world.hidden()), mine());
    let waits = || world.shared.with(|state| state.leaving.len());
    assert_eq!(waits(), 1);

    world.fake.asked().hangs = false;
    world
        .until("the old one is free", |_| !world.hidden().exists())
        .await;
    world.until_nobody_leaves().await;
    assert_eq!(files_in(&world.place()), mine());
    world.end().await;
}

/// To find out whether files on demand are possible writes to the disk, and the window asks often. What the user can put
/// right in a moment is asked anew each time.
#[tokio::test]
async fn the_disk_is_tried_once_a_minute_for_each_folder() {
    let world = World::new(MINE).await;
    let running = world.running();
    let ask = async |result| {
        world.fake.asked().possible = Some(WhenOpened::new(result));
        world.fake.asked().looks = 0;
        for _ in 0..3 {
            let here = running.files_here(&world.id).await.unwrap();
            assert_eq!(here.when_opened.result, result);
        }
        world.fake.asked().looks
    };
    assert_eq!(ask(WhenOpenedResult::NoFuse).await, 3);
    assert_eq!(ask(WhenOpenedResult::NotAllowed).await, 3);
    assert_eq!(ask(WhenOpenedResult::FileSystem).await, 1);
    // Of another folder nothing is known by that.
    world.fake.asked().possible = None;
    let (shelf, means) = (&world.sync.shelf, &world.shared.env.machine.on_demand);
    let other = shelf.possible(&world.home.join("Other"), means);
    assert_eq!(other.result, WhenOpenedResult::Possible);
    assert_eq!(world.fake.asked().looks, 2);
    world.end().await;
}

/// A file that a program opened, as the mount says it.
fn opened(path: &str) -> asya_drive_engine::Opened {
    asya_drive_engine::Opened {
        item: Some(id_of(path).as_str().to_owned()),
        path: path.into(),
        program: Some("writer".to_owned()),
        size: Some(3),
    }
}

/// DESIGN §20.7: the mount says on a thread of its own what programs did not get, and the user is told why.
#[tokio::test]
async fn what_programs_could_not_open_is_told_until_it_is_over() {
    use asya_drive_ipc::types::{FilesNotOpened, NotOpenedReason};

    let mut world = World::stored(MINE).await;
    let supply = world.sync.shelf.supply(&world.folder()).unwrap();
    let say = |path: &'static str, came: Result<(), NoContent>| {
        let supply = Arc::clone(&supply);
        std::thread::spawn(move || supply.opened(opened(path), came))
            .join()
            .unwrap();
    };
    let told = || world.running().files_not_opened(&world.id).unwrap();
    let nothing = FilesNotOpened::default();
    assert_eq!(told(), nothing);
    // Somebody stopped it: they know.
    say("a.txt", Err(NoContent::Stopped));
    assert_eq!(told(), nothing);
    say("a.txt", Err(NoContent::Offline));
    say("Work/b.txt", Err(NoContent::NoRoom));
    let two = told();
    assert_eq!((two.count, two.name.as_deref()), (2, Some("b.txt")));
    assert_eq!(two.reason, Some(NotOpenedReason::NoSpace));
    assert_eq!(two.size_bytes, Some(3));
    assert!(two.free_bytes.is_some());
    // The drive is reached: only what has nothing to do with it is left.
    say("c.txt", Ok(()));
    assert_eq!(told().count, 1);
    world.running().dismiss_files_not_opened(&world.id).unwrap();
    assert_eq!(told(), nothing);
    // Nobody is signed in, and no engine runs.
    let out = (world.shared).update_account(&world.id, |live| live.token_missing = true);
    out.unwrap();
    world.sync.poke();
    say("a.txt", Err(NoContent::Failed));
    assert_eq!(told().reason, Some(NotOpenedReason::SignedOut));
    // Another account's files are nobody's business here.
    assert!(world.running().files_not_opened("nobody").is_err());

    let id = world.id.clone();
    let heard = async {
        while world.events.recv().await.unwrap() != Event::FilesHereChanged(id.clone()) {}
    };
    let heard = tokio::time::timeout(Duration::from_secs(60), heard).await;
    assert!(heard.is_ok(), "the window hears of it");
    world.end().await;
}

fn out_of_reach() -> crate::provider::Session {
    use asya_drive_onedrive::{ClientId, OAuthClient, RefreshToken, Session, TestEndpoints};

    let nobody = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = format!("http://{}/", nobody.local_addr().unwrap());
    drop(nobody);
    let endpoints = TestEndpoints {
        login: address.clone(),
        graph: address,
    };
    let client = ClientId::builtin();
    let oauth = OAuthClient::for_tests(client, endpoints).unwrap();
    let token = RefreshToken::new("made up".to_owned());
    let session = Session::from_refresh_token(oauth, &client, token, &onedrive_identity(1), |_| {});
    crate::provider::Session::OneDrive(session.unwrap())
}

impl World {
    /// Has only the drive have the content of `path`.
    async fn is_only_there(&self, path: &'static str, name: &'static str) {
        let stage = move |store: &mut asya_drive_state::Store, key| {
            let cursor = store.cursor(key)?;
            let mut there = entry(id_of(path), Some(id_of("root")), name, ItemKind::File);
            if let DeltaItem::Present(entry) = &mut there {
                entry.ctag = Some("v1".to_owned());
            }
            let page = DeltaPage {
                items: vec![there],
                link: PageLink::Final(DeltaLink::new("https://graph.example/delta").unwrap()),
            };
            store.apply_delta_page(key, &cursor, &page)?;
            let root = store.sync_roots(key)?.pop().unwrap();
            let mut item = store.base_item(root.key, &id_of(path))?.unwrap();
            item.online = Some("ctag:v1".to_owned());
            item.local_hash = None;
            store.record_base(root.key, &item)
        };
        self.tree.stage(self.drive.clone(), stage).await;
    }

    /// Why a program does not get the online-only file `path`.
    async fn why_not(&self, path: &str) -> NoContent {
        let supply = self.sync.shelf.supply(&self.folder()).unwrap();
        let (tell, told) = tokio::sync::oneshot::channel();
        let found = fs::metadata(self.hidden().join(path)).unwrap();
        let needed = Needed {
            file: FileKey {
                inode: found.ino(),
                born: None,
            },
            shows: Shows {
                mark: OnlineMark {
                    id: RemoteId::new(id_of(path).as_str()),
                    version: Version::new("ctag:v1"),
                },
                size: found.len(),
                modified: asya_drive_local::Timestamp::new(0, 0).unwrap(),
            },
        };
        supply.fetch(needed, Box::new(Program(Some(tell))));
        let told = tokio::time::timeout(Duration::from_secs(60), told).await;
        told.unwrap().unwrap()
    }

    /// Waits until a program that opens `path` gets this answer.
    async fn until_answered(&self, path: &str, why: NoContent) {
        let wait = async {
            while self.why_not(path).await != why {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let done = tokio::time::timeout(Duration::from_secs(60), wait).await;
        assert!(done.is_ok(), "programs never got the answer {why:?}");
    }
}

/// DESIGN §20.1: the user paused syncing, not their files. The drive is asked for what a program opens, without an
/// engine, and whatever has to be alone with the folder ends that.
#[tokio::test]
async fn a_paused_account_brings_what_programs_open() {
    let world = World::new(MINE).await;
    world.is_only_there("a.txt", "a.txt").await;
    world.change(|live| live.record.folder.as_mut().unwrap().when_opened = true);
    let runtime = Runtime::new();
    world.host_with(runtime.clone());
    world.until("it is shown", is_shown).await;
    // Nobody is signed in: nobody can be asked.
    assert_eq!(world.why_not("a.txt").await, NoContent::Failed);

    runtime.session.send_replace(Some(out_of_reach()));
    world.until_answered("a.txt", NoContent::Offline).await;
    let is_quiet = world.shared.with(|state| {
        let live = state.live(&world.id).unwrap();
        !live.synced.running && live.synced.failed.is_none()
    });
    assert!(is_quiet, "no engine runs");
    world
        .until("it is paused", |live| {
            state_of(live) == AccountState::Paused
        })
        .await;

    // Whoever needs the folder alone does not wait for ever, and until they are done nothing is brought.
    let hold = tokio::time::timeout(Duration::from_secs(60), world.sync.hold()).await;
    let hold = hold.expect("the host lets go of the folder");
    assert_eq!(world.why_not("a.txt").await, NoContent::Failed);
    drop(hold);
    world.until_answered("a.txt", NoContent::Offline).await;

    runtime.session.send_replace(None);
    world.until_answered("a.txt", NoContent::Failed).await;
    assert_eq!(world.folder().state, FolderState::Bound);
    world.end().await;
}
