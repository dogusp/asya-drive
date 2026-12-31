//! The watcher as the engine uses it: its thread, its handles, real disks that go away.

#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

mod common;

use std::{
    collections::BTreeSet,
    fs::{self, File},
    io::Write as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use asya_drive_portable::open_folder;
use asya_drive_watch::{
    Depth, Report, RootLost, Scan, StartError, Stopped, Update, Updates, Watcher,
};
use common::{next_places, quick, soon, start};

/// What a watcher that is stopped with a report nobody took still tells. `None` when a Mac had not told it of the
/// change yet.
fn told_after_the_stop() -> Option<Vec<(PathBuf, Depth)>> {
    let dir = tempfile::tempdir().unwrap();
    let (watcher, mut updates) = start(dir.path());
    fs::write(dir.path().join("a"), "x").unwrap();
    assert_eq!(next_places(&mut updates), [("a".into(), Depth::Entry)]);

    // A Mac with much to do tells of a change much later: another watcher says when it has.
    let witness = cfg!(target_os = "macos").then(|| start(dir.path()));
    fs::write(dir.path().join("b"), "x").unwrap();
    if let Some((witness, mut seen)) = witness {
        while !next_places(&mut seen).contains(&("b".into(), Depth::Entry)) {}
        witness.stop();
    }
    // Until the watcher has it too.
    std::thread::sleep(Duration::from_millis(200));
    watcher.stop();
    if !cfg!(target_os = "macos") {
        let places = next_places(&mut updates);
        assert!(soon(&mut updates).is_none());
        return Some(places);
    }
    // A Mac may tell of the same change twice, that the file was made and that it was written to: in the same
    // report or in one of its own.
    let mut places = Vec::new();
    while let Some(update) = soon(&mut updates) {
        let Update::Look(Report {
            scan: Scan::Places(more),
            ..
        }) = update
        else {
            panic!("{update:?}");
        };
        places.extend(more.into_iter().map(|place| (place.path, place.depth)));
    }
    places.retain(|(path, _)| path != Path::new("a"));
    (!places.is_empty()).then_some(places)
}

#[test]
fn changes_arrive_and_everything_ends_cleanly() {
    // It tells each watcher in its own time, so one can be stopped before it was told.
    let places = (0..10).find_map(|_| told_after_the_stop()).unwrap();
    assert_eq!(places, [("b".into(), Depth::Entry)]);

    let dir = tempfile::tempdir().unwrap();
    // Either handle ends it.
    let (watcher, updates) = start(dir.path());
    drop(updates);
    watcher.stop();
    let (watcher, mut updates) = start(dir.path());
    drop(watcher);
    assert!(soon(&mut updates).is_none());
}

#[test]
fn reports_not_taken_are_merged() {
    let dir = tempfile::tempdir().unwrap();
    let (watcher, mut updates) = start(dir.path());
    for name in ["a", "b", "c", "d"] {
        fs::write(dir.path().join(name), "x").unwrap();
        std::thread::sleep(Duration::from_millis(500));
    }
    // A busy system may tell of the first two together, and a Mac of the same change twice. Whatever the first message
    // leaves is in the second one.
    let names = |places: Vec<(PathBuf, Depth)>| places.into_iter().map(|(path, _)| path);
    let first: BTreeSet<PathBuf> = names(next_places(&mut updates)).collect();
    assert!((1..4).contains(&first.len()), "{first:?}");
    let second: BTreeSet<PathBuf> = names(next_places(&mut updates)).collect();
    let all: BTreeSet<PathBuf> = first.union(&second).cloned().collect();
    assert_eq!(all, ["a", "b", "c", "d"].map(PathBuf::from).into());
    if !cfg!(target_os = "macos") {
        assert!(first.is_disjoint(&second), "{first:?} {second:?}");
    }
    watcher.stop();
}

#[test]
fn a_lost_folder_is_the_last_message() {
    let dir = tempfile::tempdir().unwrap();
    let sync = dir.path().join("sync");
    fs::create_dir(&sync).unwrap();
    let (watcher, mut updates) = start(&sync);
    fs::remove_dir(&sync).unwrap();
    // Only Linux says what became of it.
    let reason = if cfg!(target_os = "linux") {
        RootLost::Deleted
    } else {
        RootLost::Missing
    };
    let last = soon(&mut updates);
    assert!(
        matches!(last, Some(Update::Stopped(Stopped::Root(root))) if root == reason),
        "{last:?}"
    );
    assert!(soon(&mut updates).is_none());
    watcher.stop();
}

#[test]
fn another_folder_at_the_path_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let started = Watcher::start(quick(dir.path()), &open_folder(other.path()).unwrap());
    assert!(matches!(started, Err(StartError::Root(RootLost::Replaced))));
}

#[test]
fn a_mistake_inside_ends_with_a_reason() {
    let dir = tempfile::tempdir().unwrap();
    let mut options = quick(dir.path());
    options.skip = std::sync::Arc::new(|name, _| {
        assert_ne!(name, "cursed");
        false
    });
    let (watcher, mut updates) =
        Watcher::start(options, &open_folder(dir.path()).unwrap()).unwrap();
    soon(&mut updates);
    fs::write(dir.path().join("cursed"), "x").unwrap();
    let mut last = None;
    while let Some(update) = soon(&mut updates) {
        last = Some(update);
    }
    assert!(matches!(last, Some(Update::Stopped(Stopped::Internal))));
    watcher.stop();
}

#[test]
fn stopping_never_hangs_whenever_it_comes() {
    let dir = tempfile::tempdir().unwrap();
    for n in 0..300 {
        let (watcher, mut updates) =
            Watcher::start(quick(dir.path()), &open_folder(dir.path()).unwrap()).unwrap();
        if n % 2 == 0 {
            soon(&mut updates);
        }
        std::thread::sleep(Duration::from_micros(n * 3));
        watcher.stop();
    }
}

/// Takes reports until every path of `wanted` was in one, and fails when that takes too long.
#[track_caller]
fn until_told(updates: &mut Updates, wanted: &[&str]) {
    let began = Instant::now();
    let mut left: BTreeSet<&Path> = wanted.iter().map(Path::new).collect();
    while !left.is_empty() {
        assert!(
            began.elapsed() < Duration::from_secs(20),
            "not told: {left:?}"
        );
        let Some(Update::Look(report)) = soon(updates) else {
            panic!("it ended; not told: {left:?}");
        };
        let Scan::Places(places) = report.scan else {
            return;
        };
        left.retain(|path| {
            !places.iter().any(|place| match place.depth {
                Depth::Tree => path.starts_with(&place.path),
                Depth::Folder => path.parent() == Some(&place.path),
                Depth::Entry => *path == place.path,
            })
        });
    }
}

/// Each change alone, then all of them at once.
#[test]
fn whatever_changes_is_in_a_report() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("a/b")).unwrap();
    fs::write(root.join("a/b/file"), "x").unwrap();
    fs::write(root.join("a/other"), "x").unwrap();
    fs::create_dir_all(outside.path().join("came/deep")).unwrap();
    fs::write(outside.path().join("came/deep/file"), "x").unwrap();
    let (watcher, mut updates) = start(root);

    let append = |path: &str| {
        let mut file = File::options().append(true).open(root.join(path)).unwrap();
        file.write_all(b"more").unwrap();
    };
    append("a/b/file");
    until_told(&mut updates, &["a/b/file"]);
    fs::rename(root.join("a/b/file"), root.join("a/b/\u{fc} name")).unwrap();
    until_told(&mut updates, &["a/b/file", "a/b/\u{fc} name"]);
    fs::rename(root.join("a/b"), root.join("c")).unwrap();
    until_told(&mut updates, &["a/b", "c", "c/\u{fc} name"]);
    // In a folder that got another name while it is watched.
    append("c/\u{fc} name");
    until_told(&mut updates, &["c/\u{fc} name"]);
    // A folder that comes with something in it, of which nobody says a word.
    fs::rename(outside.path().join("came"), root.join("came")).unwrap();
    until_told(&mut updates, &["came", "came/deep", "came/deep/file"]);
    append("came/deep/file");
    until_told(&mut updates, &["came/deep/file"]);
    fs::remove_dir_all(root.join("came")).unwrap();
    until_told(&mut updates, &["came"]);
    let time = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let file = File::options()
        .write(true)
        .open(root.join("a/other"))
        .unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    until_told(&mut updates, &["a/other"]);

    // A folder made with everything in it, faster than anybody could watch it.
    let deep: PathBuf = (0..30).map(|n| format!("d{n}")).collect();
    fs::create_dir_all(root.join("new").join(&deep)).unwrap();
    fs::write(root.join("new").join(&deep).join("last"), "x").unwrap();
    let last = PathBuf::from("new").join(&deep).join("last");
    until_told(&mut updates, &["new", last.to_str().unwrap()]);

    // More at once than there is room for: places, or everything.
    let names: Vec<String> = (0..3_000).map(|n| format!("c/{n}")).collect();
    for name in &names {
        fs::write(root.join(name), "x").unwrap();
    }
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    until_told(&mut updates, &names);
    watcher.stop();
}

/// A file somebody writes to is not told as finished.
#[test]
fn a_file_being_written_is_open_or_may_be() {
    let dir = tempfile::tempdir().unwrap();
    let (watcher, mut updates) = start(dir.path());
    let mut file = File::create(dir.path().join("log")).unwrap();
    // On Linux an open file is told only now and then while it is written to, so another change makes
    // the report.
    file.write_all(b"line").unwrap();
    fs::write(dir.path().join("a"), "x").unwrap();
    let Some(Update::Look(report)) = soon(&mut updates) else {
        panic!("no report");
    };
    let is_named = report
        .open
        .iter()
        .any(|open| open.path == Path::new("log") && !open.settled);
    assert!(is_named || report.more_open, "{report:?}");
    drop(file);
    watcher.stop();
}

/// A junction is a link: what happens behind it is elsewhere. The folder beside it is watched as before.
#[test]
#[cfg(windows)]
fn what_is_behind_a_junction_is_not_in_the_folder() {
    let (dir, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    fs::create_dir(dir.path().join("beside")).unwrap();
    let junction = dir.path().join("junction");
    let made = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .args([&junction, &outside.path().to_owned()])
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let (watcher, mut updates) = start(dir.path());
    fs::write(outside.path().join("a"), "x").unwrap();
    fs::write(junction.join("b"), "x").unwrap();
    std::thread::sleep(Duration::from_millis(700));
    fs::write(dir.path().join("beside").join("c"), "x").unwrap();
    let mut told = Vec::new();
    while !told.iter().any(|(path, _)| path == Path::new("beside/c")) {
        told.extend(next_places(&mut updates));
    }
    let is_inside = |path: &Path| path.starts_with("junction") && path != Path::new("junction");
    assert!(!told.iter().any(|(path, _)| is_inside(path)), "{told:?}");
    // Nor is all of it looked through when the junction itself is told of.
    let deep = told
        .iter()
        .any(|(path, depth)| path == Path::new("junction") && *depth != Depth::Entry);
    assert!(!deep, "{told:?}");
    watcher.stop();
    // Only the link goes, and what is behind it stays.
    fs::remove_dir(&junction).unwrap();
    assert!(outside.path().join("a").exists());
}
