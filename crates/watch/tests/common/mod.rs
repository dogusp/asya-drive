//! What the tests of the watcher share.

#![allow(dead_code, reason = "not every test program needs all of it")]
#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use asya_drive_portable::open_folder;
use asya_drive_watch::{Depth, Mode, Options, Report, Scan, Update, Updates, Watcher};

pub(crate) fn quick(path: &Path) -> Options {
    let mut options = Options::new(path.to_owned());
    options.timing.settle = Duration::from_millis(50);
    options.timing.longest = Duration::from_millis(500);
    options.timing.look_at_root = Duration::from_millis(500);
    options
}

pub(crate) fn start(path: &Path) -> (Watcher, Updates) {
    let (watcher, mut updates) = Watcher::start(quick(path), &open_folder(path).unwrap()).unwrap();
    assert!(matches!(
        soon(&mut updates),
        Some(Update::Mode(Mode::Watching { .. }))
    ));
    assert!(matches!(
        soon(&mut updates),
        Some(Update::Look(Report {
            scan: Scan::Everything,
            ..
        }))
    ));
    (watcher, updates)
}

/// The next message; a test does not wait for one that never comes.
#[track_caller]
pub(crate) fn soon(updates: &mut Updates) -> Option<Update> {
    let time = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap();
    time.block_on(async { tokio::time::timeout(Duration::from_secs(20), updates.next()).await })
        .unwrap()
}

pub(crate) fn next_places(updates: &mut Updates) -> Vec<(PathBuf, Depth)> {
    match soon(updates) {
        Some(Update::Look(Report {
            scan: Scan::Places(places),
            ..
        })) => places
            .into_iter()
            .map(|place| (place.path, place.depth))
            .collect(),
        other => panic!("{other:?}"),
    }
}
