//! Disks that come and go in and under the sync folder.

#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

mod common;

use std::{
    fs::{self, File},
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use asya_drive_watch::{Depth, RootLost, Stopped, Update};
use common::{next_places, start};

fn mount(target: &Path) {
    let status = Command::new("mount")
        .args(["-t", "tmpfs", "none"])
        .arg(target)
        .status();
    assert!(status.unwrap().success());
}

fn unmount(target: &Path) {
    // Refused with "busy" if the watcher held anything open in it.
    assert!(
        Command::new("umount")
            .arg(target)
            .status()
            .unwrap()
            .success()
    );
}

/// Mounting needs a user namespace, which containers (the CI) refuse. Run it with
///
/// ```sh
/// unshare --user --map-root-user --mount \
///     cargo test -p asya-drive-watch --test mounts_linux -- --ignored
/// ```
#[test]
#[ignore = "mounts: run it inside `unshare --user --map-root-user --mount`"]
fn mounts_come_and_go() {
    let dir = tempfile::tempdir().unwrap();
    let sync = dir.path().join("sync");
    fs::create_dir(&sync).unwrap();
    mount(&sync);
    let inner = sync.join("a/my disk");
    fs::create_dir_all(&inner).unwrap();
    let (watcher, mut updates) = start(&sync);

    let disk = [(PathBuf::from("a/my disk"), Depth::Tree)];
    mount(&inner);
    assert_eq!(next_places(&mut updates), disk);
    // Another mount is not followed, so this is nobody's news.
    fs::write(inner.join("file"), "x").unwrap();
    unmount(&inner);
    assert_eq!(next_places(&mut updates), disk);
    fs::write(inner.join("file"), "x").unwrap();
    assert_eq!(
        next_places(&mut updates),
        [("a/my disk/file".into(), Depth::Entry)]
    );

    // Also while a file is written to without a pause.
    let writing = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let writer = std::thread::spawn({
        let writing = writing.clone();
        let mut log = File::create(sync.join("log")).unwrap();
        move || {
            while writing.load(std::sync::atomic::Ordering::Relaxed) {
                log.write_all(b"line").unwrap();
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    });
    std::thread::sleep(Duration::from_millis(100));
    let mounting = std::time::Instant::now();
    mount(&inner);
    assert_eq!(next_places(&mut updates), disk);
    assert!(mounting.elapsed() < Duration::from_secs(1));
    unmount(&inner);
    assert_eq!(next_places(&mut updates), disk);
    writing.store(false, std::sync::atomic::Ordering::Relaxed);
    writer.join().unwrap();
    assert_eq!(next_places(&mut updates), [("log".into(), Depth::Entry)]);

    // Something mounted over the sync folder, then its own disk unmounted.
    mount(&sync);
    assert!(matches!(
        updates.blocking_next(),
        Some(Update::Stopped(Stopped::Root(RootLost::Replaced)))
    ));
    watcher.stop();
    unmount(&sync);
    let (watcher, mut updates) = start(&sync);
    unmount(&sync);
    assert!(matches!(
        updates.blocking_next(),
        Some(Update::Stopped(Stopped::Root(
            RootLost::Unmounted | RootLost::Replaced
        )))
    ));
    watcher.stop();
}
