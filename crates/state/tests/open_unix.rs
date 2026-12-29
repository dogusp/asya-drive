//! Opening a database on Linux and macOS: its permissions, and symbolic links.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;

use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    path::{Path, PathBuf},
};

use asya_drive_state::{Error, OpenEvent, Store};
use common::*;

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

fn database(dir: &Path) -> PathBuf {
    dir.join(format!("{ACCOUNT}.sqlite3"))
}

#[test]
fn a_new_database_is_private_and_so_is_one_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("state/asya-drive/state");
    let opened = Store::open(&folder, &account(), None).unwrap();
    assert_eq!(mode(&folder), 0o700);
    assert_eq!(mode(&database(&folder)), 0o600);
    // SQLite's files beside it take the database's permissions.
    for sidecar in ["-wal", "-shm"] {
        let path = PathBuf::from(format!("{}{sidecar}", database(&folder).display()));
        assert_eq!(mode(&path), 0o600, "{sidecar}");
    }
    opened.store.close().unwrap();

    fs::write(
        database(&folder),
        "no database, and long enough to be looked at",
    )
    .unwrap();
    let opened = Store::open(&folder, &account(), None).unwrap();
    let OpenEvent::Replaced { set_aside, .. } = opened.event else {
        panic!("{:?}", opened.event);
    };
    assert_eq!(mode(&set_aside), 0o600);
}

#[test]
fn links_and_other_users_files_are_refused_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("elsewhere.sqlite3");
    fs::write(&target, b"not followed").unwrap();
    let folder = dir.path().join("state");
    fs::create_dir(&folder).unwrap();
    std::os::unix::fs::symlink(&target, database(&folder)).unwrap();
    assert!(matches!(
        Store::open(&folder, &account(), None),
        Err(Error::NotOurs { .. })
    ));
    assert_eq!(fs::read(&target).unwrap(), b"not followed");
    assert!(
        fs::symlink_metadata(database(&folder))
            .unwrap()
            .is_symlink()
    );

    // The folder itself as a link.
    let linked = dir.path().join("linked");
    std::os::unix::fs::symlink(dir.path().join("real"), &linked).unwrap();
    fs::create_dir(dir.path().join("real")).unwrap();
    assert!(matches!(
        Store::open(&linked, &account(), None),
        Err(Error::NotOurs { .. })
    ));
    assert!(
        fs::read_dir(dir.path().join("real"))
            .unwrap()
            .next()
            .is_none()
    );

    // A folder where the file should be.
    let folder = dir.path().join("with-a-folder");
    fs::create_dir_all(database(&folder)).unwrap();
    assert!(matches!(
        Store::open(&folder, &account(), None),
        Err(Error::NotOurs { .. })
    ));
}

#[test]
fn a_database_others_could_read_is_made_private_again() {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path(), &account(), None)
        .unwrap()
        .store
        .close()
        .unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(database(dir.path()), fs::Permissions::from_mode(0o644)).unwrap();
    let opened = Store::open(dir.path(), &account(), None).unwrap();
    assert_eq!(opened.event, OpenEvent::Opened);
    assert_eq!(mode(dir.path()), 0o700);
    assert_eq!(mode(&database(dir.path())), 0o600);
}

/// `~/.local/state` may be a link to another disk; the state folder and the database may not.
#[test]
fn the_state_folders_parent_may_be_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let disk = dir.path().join("disk");
    fs::create_dir(&disk).unwrap();
    std::os::unix::fs::symlink(&disk, dir.path().join("state")).unwrap();
    let folder = dir.path().join("state/asya-drive/state");
    for event in [OpenEvent::Created, OpenEvent::Opened] {
        let opened = Store::open(&folder, &account(), None).unwrap();
        assert_eq!(opened.event, event);
        let real = disk.canonicalize().unwrap().join("asya-drive/state");
        assert_eq!(opened.store.path(), database(&real));
        opened.store.reader().unwrap();
    }
}
