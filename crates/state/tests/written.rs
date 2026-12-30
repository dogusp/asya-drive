//! What Asya Drive changed on the drive itself, in the drive's tree before the change feed tells of
//! it; and what a root keeps for the way to the drive.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a panic is how a test fails"
)]

mod common;

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
};

use asya_drive_state::{
    BaseFacts, BaseKind, BaseUpdate, DeltaItem, DriveKey, Error, Fate, ItemState, LocalIdentity,
    LocalState, OwnChange, RemoteItem, RootKey, RootMark, Store, Timestamp, Tombstone,
    fuzzing::{all_items, check_tree, memory_store, never_stopped, stop_after},
};
use common::{absolute, apply, file, folder, id, last, root, store_in};
use proptest::prelude::*;

fn listed() -> (Store, DriveKey) {
    let (mut store, drive) = memory_store();
    let items = vec![
        root(),
        folder("docs", "root", "Docs"),
        folder("deep", "docs", "Deep"),
        file("a", "docs", "a", 1),
        file("b", "deep", "b", 2),
        file("c", "root", "c", 3),
    ];
    apply(&mut store, drive, &last(items, "one"));
    (store, drive)
}

fn seen(store: &Store, drive: DriveKey, item: &str) -> Option<RemoteItem> {
    store.tree(drive).item(&id(item)).unwrap()
}

fn state(store: &Store, drive: DriveKey, item: &str) -> ItemState {
    seen(store, drive, item).unwrap().state
}

fn deleted(store: &Store, drive: DriveKey, item: &str) -> OwnChange {
    let seen = seen(store, drive, item).unwrap();
    OwnChange {
        item: DeltaItem::Deleted(Tombstone {
            id: seen.id.clone(),
            parent: seen.parent.clone(),
            name: seen.name.clone(),
            kind: seen.kind,
        }),
        seen: Some(seen),
    }
}

fn made(item: DeltaItem) -> OwnChange {
    OwnChange { item, seen: None }
}

#[test]
fn the_tree_has_what_was_made_and_changed_at_once_and_stays_settled() {
    let (mut store, drive) = listed();
    let before = store.tree(drive).status().unwrap();
    let changed = OwnChange {
        item: file("c", "docs", "renamed", 9),
        seen: seen(&store, drive, "c"),
    };
    let taken = store
        .record_written(
            drive,
            &[
                made(folder("new", "docs", "New")),
                made(file("in", "new", "in", 4)),
                changed,
            ],
        )
        .unwrap();
    assert_eq!((taken.taken, taken.before), (3, before.revision));
    let after = store.tree(drive).status().unwrap();
    assert_eq!(after.revision, taken.revision);
    assert!(after.settled());
    let tree = store.tree(drive);
    assert_eq!(
        tree.path_of(&id("in")).unwrap().unwrap(),
        ["Docs", "New", "in"]
    );
    assert_eq!(
        tree.path_of(&id("c")).unwrap().unwrap(),
        ["Docs", "renamed"]
    );
    check_tree(&tree);
    // The feed tells the same later; a folder that is new to a sequence of changes would else have
    // what was said of deletions doubted.
    let news = vec![folder("new", "docs", "New"), file("in", "new", "in", 4)];
    let applied = apply(&mut store, drive, &last(news, "two"));
    assert_eq!((applied.missing, applied.went_with_folder), (0, 0));
    assert!(store.tree(drive).status().unwrap().settled());
}

#[test]
fn an_answer_older_than_the_tree_changes_nothing() {
    let (mut store, drive) = listed();
    let late = OwnChange {
        item: file("c", "root", "ours", 3),
        seen: seen(&store, drive, "c"),
    };
    let gone = deleted(&store, drive, "a");
    let new = made(file("n", "root", "n", 1));
    let later = vec![
        file("c", "root", "theirs", 7),
        file("a", "docs", "a", 8),
        file("n", "docs", "n", 2),
    ];
    apply(&mut store, drive, &last(later, "two"));
    let before = all_items(&store.tree(drive));
    let taken = store.record_written(drive, &[late, gone, new]).unwrap();
    assert_eq!((taken.taken, taken.before), (0, taken.revision));
    assert_eq!(all_items(&store.tree(drive)), before);
}

#[test]
fn a_deleted_folder_takes_what_was_known_in_it_and_asks_for_the_rest() {
    let (mut store, drive) = listed();
    let known: Vec<_> = ["docs", "deep", "a"]
        .map(|item| deleted(&store, drive, item))
        .into();
    store.record_written(drive, &known).unwrap();
    assert_eq!(state(&store, drive, "docs"), ItemState::Deleted);
    assert_eq!(state(&store, drive, "deep"), ItemState::Deleted);
    assert_eq!(state(&store, drive, "a"), ItemState::Deleted);
    // Nobody knew of it when the folder was deleted, so nobody may take it for deleted.
    assert_eq!(state(&store, drive, "b"), ItemState::WentWithFolder);
    assert!(seen(&store, drive, "docs").unwrap().held);
    let fate = store
        .tree(drive)
        .settled(|tree| tree.fate(&id("b")))
        .unwrap();
    assert!(matches!(fate, Fate::Ask(_)), "{fate:?}");
    let rest = deleted(&store, drive, "b");
    store.record_written(drive, &[rest]).unwrap();
    assert!(!seen(&store, drive, "docs").unwrap().held);
    assert_eq!(state(&store, drive, "c"), ItemState::Present);
    check_tree(&store.tree(drive));
}

#[test]
fn a_full_listing_that_leaves_a_new_item_out_makes_a_question_of_it() {
    let (mut store, drive) = listed();
    // It began before the item was made.
    asya_drive_state::fuzzing::resync(
        &mut store,
        drive,
        asya_drive_state::ResyncKind::ApplyDifferences,
    )
    .unwrap();
    apply(
        &mut store,
        drive,
        &common::next(vec![root(), folder("docs", "root", "Docs")], "half"),
    );
    store
        .record_written(drive, &[made(file("n", "docs", "n", 1))])
        .unwrap();
    let rest = vec![
        folder("deep", "docs", "Deep"),
        file("a", "docs", "a", 1),
        file("b", "deep", "b", 2),
        file("c", "root", "c", 3),
    ];
    apply(&mut store, drive, &last(rest, "all"));
    assert_eq!(state(&store, drive, "n"), ItemState::Missing);
    assert_eq!(state(&store, drive, "a"), ItemState::Present);
}

#[test]
fn what_breaks_a_rule_is_refused_whole() {
    let (mut store, drive) = listed();
    let before = all_items(&store.tree(drive));
    let good = made(file("n", "docs", "n", 1));
    let bad = made(file("x", "x", "x", 1));
    let error = store.record_written(drive, &[good, bad]).unwrap_err();
    assert!(matches!(error, Error::InvalidPage(_)), "{error}");
    assert_eq!(all_items(&store.tree(drive)), before);
    // The root is the feed's alone.
    let taken = store.record_written(
        drive,
        &[OwnChange {
            item: root(),
            seen: seen(&store, drive, "root"),
        }],
    );
    assert_eq!(taken.unwrap().taken, 0);
}

fn who(inode: u64) -> LocalIdentity {
    LocalIdentity {
        fs_id: 7,
        inode,
        birth: None,
    }
}

fn bind(store: &mut Store, drive: DriveKey, path: &Path, remote: &str, byte: u8) -> RootKey {
    let mark = RootMark {
        id: [byte; 16],
        disk: None,
        round: 1,
    };
    store
        .add_sync_root(drive, &id(remote), Path::new(path), who(byte.into()), &mark)
        .unwrap()
}

#[test]
fn a_root_that_was_moved_keeps_everything_and_a_copy_of_it_is_not_that_root() {
    let (mut store, drive) = listed();
    let one = bind(&mut store, drive, &absolute("/home/u/one"), "root", 1);
    bind(&mut store, drive, &absolute("/home/u/two"), "docs", 2);
    store.set_two_way(one, true).unwrap();
    store.keep_upload(one, "u", "s").unwrap();
    let to = absolute("/mnt/one");
    let to = to.as_path();
    store.move_root(one, to, &who(1)).unwrap();
    let root = |store: &Store| store.sync_roots(drive).unwrap().swap_remove(0);
    let moved = root(&store);
    assert_eq!((moved.key, moved.local_path.as_path()), (one, to));
    assert!(moved.two_way);
    assert_eq!(store.uploads(one).unwrap(), ["u"]);
    for (path, identity) in [(absolute("/x"), who(9)), ("relative".into(), who(1))] {
        let error = store.move_root(one, &path, &identity).unwrap_err();
        assert!(matches!(error, Error::InvalidBase(_)), "{error}");
    }
    let error = store.move_root(one, &absolute("/home/u/two"), &who(1));
    assert!(matches!(error, Err(Error::RootTaken)));
    assert_eq!(root(&store), moved);
}

#[test]
fn what_an_upload_needs_is_kept_for_its_root_and_goes_with_the_folder() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, drive) = store_in(dir.path());
    apply(
        &mut store,
        drive,
        &last(vec![root(), folder("docs", "root", "Docs")], "one"),
    );
    let one = bind(&mut store, drive, &absolute("/home/u/one"), "root", 1);
    let two = bind(&mut store, drive, &absolute("/home/u/two"), "docs", 2);
    let secret = "https://upload.invalid/a-right-to-write";
    store.keep_upload(one, "first", "older").unwrap();
    store.keep_upload(one, "first", secret).unwrap();
    store.keep_upload(two, "first", "other").unwrap();
    for (name, session) in [("", "s"), ("a b", "s"), ("n", ""), ("n", "a\0b")] {
        let error = store.keep_upload(one, name, session).unwrap_err();
        assert!(matches!(error, Error::InvalidBase(_)), "{error}");
    }
    let error = store
        .keep_upload(one, "n", &secret.repeat(10_000))
        .unwrap_err();
    assert!(!format!("{error} {error:?}").contains("right-to-write"));
    store.close().unwrap();
    let mut store = Store::open(dir.path(), &common::account(), None)
        .unwrap()
        .store;
    assert_eq!(store.upload(one, "first").unwrap().as_deref(), Some(secret));
    store.forget_upload(two, "first").unwrap();
    assert_eq!(store.upload(two, "first").unwrap(), None);
    assert_eq!(store.uploads(one).unwrap(), ["first"]);
    let mark = RootMark {
        id: [9; 16],
        disk: None,
        round: 1,
    };
    store.rebind_root(one, &id("root"), who(5), &mark).unwrap();
    assert_eq!(store.uploads(one).unwrap(), [] as [String; 0]);
}

/// Wherever it stops, the tree and the base know of a step of ours together or not at all.
#[test]
fn a_step_of_ours_is_in_the_tree_and_the_base_or_in_neither() {
    let facts = BaseFacts {
        kind: BaseKind::File,
        size: Some(1),
        hash: Some("h".to_owned()),
        etag: Some("e".to_owned()),
        ctag: None,
        modified_ms: None,
        local: LocalState {
            identity: who(4),
            size: 1,
            mtime: Timestamp { sec: 1, nsec: 0 },
        },
        local_hash: Some("h".to_owned()),
        altered: false,
        online: None,
    };
    let update = BaseUpdate {
        id: Some(id("n")),
        place: Some((id("docs"), "n".to_owned())),
        facts: Some(facts),
        ..BaseUpdate::default()
    };
    let mut stops = 0;
    for how in [
        asya_drive_state::fuzzing::Stop::Crash,
        asya_drive_state::fuzzing::Stop::DiskFull,
    ] {
        for at in 0.. {
            let (mut store, drive) = listed();
            let one = bind(&mut store, drive, &absolute("/home/u/one"), "root", 1);
            store.keep_upload(one, "u", "s").unwrap();
            stop_after(at, how);
            let changes = [made(file("n", "docs", "n", 1))];
            let done = catch_unwind(AssertUnwindSafe(|| {
                store.record_own_step((drive, one), &changes, &update, Some("u"))
            }));
            let whole = never_stopped();
            stops += usize::from(!whole);
            assert_eq!(matches!(done, Ok(Ok(_))), whole);
            assert_eq!(seen(&store, drive, "n").is_some(), whole, "{at}");
            assert_eq!(store.base_item(one, &id("n")).unwrap().is_some(), whole);
            assert_eq!(store.uploads(one).unwrap().is_empty(), whole);
            if whole {
                break;
            }
        }
    }
    assert!(stops >= 8, "{stops}");
}

/// A deleted folder waits for what is still in it, and for no longer than that.
#[test]
fn a_folder_that_is_gone_is_released_when_its_last_item_moves_out() {
    let (mut store, drive) = listed();
    let new = |item| OwnChange { item, seen: None };
    let made = [
        new(folder("d", "root", "d")),
        new(file("f", "root", "f", 1)),
    ];
    store.record_written(drive, &made).unwrap();
    let gone = deleted(&store, drive, "d");
    store.record_written(drive, &[gone]).unwrap();
    let move_to = |store: &mut Store, parent: &str| {
        let change = OwnChange {
            item: file("f", parent, "f", 1),
            seen: seen(store, drive, "f"),
        };
        store.record_written(drive, &[change]).unwrap();
        seen(store, drive, "d").unwrap().held
    };
    assert!(move_to(&mut store, "d"));
    assert!(!move_to(&mut store, "root"));
}

/// A folder is deleted, is there again and is deleted once more, and nobody ever said what became of what
/// was in it: the second deletion is no more certain than the first.
#[test]
fn a_folder_that_is_gone_twice_waits_for_what_the_first_time_left_open() {
    let (mut store, drive) = listed();
    let new = |item| OwnChange { item, seen: None };
    let made = [new(folder("d", "root", "d")), new(file("f", "d", "f", 1))];
    store.record_written(drive, &made).unwrap();
    let is_held = |store: &mut Store| {
        let gone = deleted(store, drive, "d");
        store.record_written(drive, &[gone]).unwrap();
        seen(store, drive, "d").unwrap().held
    };
    assert!(is_held(&mut store));
    let back = OwnChange {
        item: folder("d", "root", "d"),
        seen: seen(&store, drive, "d"),
    };
    store.record_written(drive, &[back]).unwrap();
    assert!(is_held(&mut store));
}

/// Changes of ours as a course: each made from what the tree has.
fn ours() -> impl Strategy<Value = Vec<(u8, u8, u8)>> {
    prop::collection::vec((0..3_u8, 0..12_u8, 0..12_u8), 1..20)
}

proptest! {
    /// Whatever is recorded, the tree keeps every rule its readers count on, and a crash or a full
    /// disk in between leaves it as it was.
    #[test]
    fn own_changes_keep_the_trees_rules(course in ours(), stop in 0..4_u32) {
        let (mut store, drive) = listed();
        for (what, item, to) in course {
            let name = format!("x{item}");
            let parent = match to {
                0..4 => "root".to_owned(),
                4..8 => "docs".to_owned(),
                other => format!("x{other}"),
            };
            let now = seen(&store, drive, &name);
            let change = match (what, &now) {
                (0, Some(_)) => deleted(&store, drive, &name),
                (1, _) => OwnChange { item: folder(&name, &parent, &name), seen: now },
                _ => OwnChange { item: file(&name, &parent, &name, to.into()), seen: now },
            };
            let before = all_items(&store.tree(drive));
            let changes = [change];
            stop_after(stop, asya_drive_state::fuzzing::Stop::Crash);
            let done = catch_unwind(AssertUnwindSafe(|| store.record_written(drive, &changes)));
            if !never_stopped() {
                prop_assert!(done.is_err());
                prop_assert_eq!(&all_items(&store.tree(drive)), &before);
            }
            match store.record_written(drive, &changes) {
                Ok(_) => {}
                Err(Error::InvalidPage(_)) => {
                    prop_assert_eq!(parent, name);
                }
                Err(error) => return Err(TestCaseError::fail(error.to_string())),
            }
            check_tree(&store.tree(drive));
            prop_assert!(store.tree(drive).status().unwrap().settled());
        }
    }
}
