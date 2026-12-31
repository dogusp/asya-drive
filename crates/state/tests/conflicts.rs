//! Conflicts whose two versions were both kept, as the database has them.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a panic is how a test fails"
)]

mod common;

use std::path::{Path, PathBuf};

use asya_drive_state::{
    BaseFacts, BaseKind, BaseUpdate, ConflictCount, ConflictFile, ConflictKey, ConflictNote,
    ConflictRecord, ConflictStage, Decided, DriveKey, Error, Keep, LocalIdentity, LocalState,
    NewConflict, RootKey, RootMark, Store, Timestamp,
    fuzzing::{Stop, memory_store, never_stopped, stop_after},
};
use common::{absolute, id, store_in};

fn who(inode: u64) -> LocalIdentity {
    LocalIdentity {
        fs_id: u64::MAX - 7,
        inode,
        birth: inode
            .is_multiple_of(2)
            .then_some(Timestamp { sec: 5, nsec: 6 }),
    }
}

fn file(path: &str, inode: u64) -> ConflictFile {
    ConflictFile {
        path: PathBuf::from(path),
        identity: who(inode),
    }
}

fn new(item: &str, original: (&str, u64), copy: (&str, u64)) -> NewConflict {
    NewConflict {
        item: id(item),
        original: file(original.0, original.1),
        copy: file(copy.0, copy.1),
        happened: 1_700_000_000,
    }
}

fn mark(byte: u8) -> RootMark {
    RootMark {
        id: [byte; 16],
        disk: None,
        round: 1,
    }
}

fn bind(store: &mut Store, drive: DriveKey, byte: u8) -> RootKey {
    let (path, remote) = (absolute(&format!("/home/u/{byte}")), format!("root-{byte}"));
    store
        .add_sync_root(drive, &id(&remote), Path::new(&path), who(1), &mark(byte))
        .unwrap()
}

/// The file `inode` is synced as `item`.
fn synced(item: &str, inode: u64) -> BaseUpdate {
    BaseUpdate {
        id: Some(id(item)),
        place: Some((id("root-1"), format!("{item}.txt"))),
        facts: Some(BaseFacts {
            kind: BaseKind::File,
            size: Some(1),
            hash: None,
            etag: None,
            ctag: None,
            modified_ms: None,
            local: LocalState {
                identity: who(inode),
                size: 1,
                mtime: Timestamp { sec: 1, nsec: 2 },
            },
            local_hash: None,
            altered: false,
            online: None,
        }),
        ..BaseUpdate::default()
    }
}

fn only(store: &Store, root: RootKey) -> ConflictRecord {
    let mut all = store.conflicts(root, None, 10).unwrap();
    assert_eq!(all.len(), 1);
    all.remove(0)
}

#[test]
fn a_conflict_is_kept_as_it_was_written_also_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, drive) = store_in(dir.path());
    let root = bind(&mut store, drive, 1);
    let conflict = new("a", ("d/a.txt", 2), ("d/a (conflict).txt", 3));
    let key = store.record_conflict(root, &conflict).unwrap();
    // The same copy again, under its second name: no other pair.
    let conflict = new("a", ("d/a.txt", 2), ("d/a (conflict) (2).txt", 3));
    assert_eq!(store.record_conflict(root, &conflict).unwrap(), key);
    let expected = ConflictRecord {
        key,
        item: id("a"),
        twin: None,
        original: conflict.original.clone(),
        copy: conflict.copy.clone(),
        happened: 1_700_000_000,
        reviewed: false,
        order: None,
        note: None,
    };
    assert_eq!(only(&store, root), expected);
    drop(store);
    let (store, _) = store_in(dir.path());
    assert_eq!(only(&store, root), expected);
    let reader = store.reader().unwrap();
    assert_eq!(reader.conflict(root, key).unwrap(), Some(expected));
    assert_eq!(
        reader.count_conflicts(root).unwrap(),
        ConflictCount {
            all: 1,
            unreviewed: 1
        }
    );
}

#[test]
fn a_path_outside_of_the_folder_is_refused() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    for path in ["", "/a", "../a"] {
        let refused = store.record_conflict(root, &new("a", (path, 2), ("b", 3)));
        assert!(matches!(refused, Err(Error::InvalidBase(_))), "{path}");
    }
    assert_eq!(
        store.conflicts(root, None, 10).unwrap(),
        [] as [asya_drive_state::ConflictRecord; 0]
    );
}

#[test]
fn pages_go_from_the_newest_to_the_oldest_and_reviewing_stops_at_a_key() {
    let (mut store, drive) = memory_store();
    let (root, other) = (bind(&mut store, drive, 1), bind(&mut store, drive, 2));
    let keys: Vec<ConflictKey> = (0..5)
        .map(|n| {
            let conflict = new(&format!("i{n}"), ("a", 100 + n), ("b", 200 + n));
            store.record_conflict(root, &conflict).unwrap()
        })
        .collect();
    let others = store
        .record_conflict(other, &new("i0", ("a", 100), ("b", 200)))
        .unwrap();
    let page = |store: &Store, before| -> Vec<ConflictKey> {
        let page = store.conflicts(root, before, 2).unwrap();
        page.into_iter().map(|record| record.key).collect()
    };
    assert_eq!(page(&store, None), [keys[4], keys[3]]);
    assert_eq!(page(&store, Some(keys[3])), [keys[2], keys[1]]);
    assert_eq!(page(&store, Some(keys[1])), [keys[0]]);
    assert_eq!(
        page(&store, Some(keys[0])),
        [] as [asya_drive_state::ConflictKey; 0]
    );

    assert_eq!(store.review_conflict(root, keys[1]).unwrap(), Decided::Done);
    assert_eq!(
        store.review_conflict(root, others).unwrap(),
        Decided::NotThere,
        "another root's"
    );
    assert_eq!(store.review_conflicts(root, keys[2]).unwrap(), 2);
    let count = store.count_conflicts(root).unwrap();
    assert_eq!((count.all, count.unreviewed), (5, 2));
    assert_eq!(store.count_conflicts(other).unwrap().unreviewed, 1);

    // A key is never given twice: what the user reviewed cannot cover a later one.
    store.end_conflict(root, keys[4], None).unwrap();
    store.end_conflict(other, others, None).unwrap();
    let later = store
        .record_conflict(root, &new("i9", ("a", 300), ("b", 301)))
        .unwrap();
    assert!(later > others);
    assert_eq!(ConflictKey::new(later.get()), later);
}

#[test]
fn the_uploaded_copy_is_known_by_its_file() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    store
        .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
        .unwrap();
    // The original's own record is not the copy's, whatever file it has.
    store.update_base(root, &synced("A", 4)).unwrap();
    store.update_base(root, &synced("c", 6)).unwrap();
    assert_eq!(only(&store, root).twin, None);
    // Odd numbers have no birth time: another file with the number is no copy.
    let mut reused = synced("d", 4);
    reused.facts.as_mut().unwrap().local.identity.birth = None;
    store.update_base(root, &reused).unwrap();
    assert_eq!(only(&store, root).twin, None);
    store.update_base(root, &synced("b", 4)).unwrap();
    assert_eq!(only(&store, root).twin, Some(id("b")));
    // A hard link of the copy is an item of its own, while the base has the copy.
    store.update_base(root, &synced("link", 4)).unwrap();
    assert_eq!(only(&store, root).twin, Some(id("b")));
    // Other ids for both.
    for (old, now) in [("a", "a-2"), ("b", "b-2")] {
        let mut update = synced(now, 10);
        update.replaces = Some(id(old));
        store.update_base(root, &update).unwrap();
    }
    let record = only(&store, root);
    assert_eq!((record.item, record.twin), (id("a-2"), Some(id("b-2"))));
}

#[test]
fn what_the_user_wants_goes_through_its_stages() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    let key = store
        .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
        .unwrap();
    let nobody = ConflictKey::new(99);
    assert!(!store.order_conflict(root, nobody, Keep::Here, "g").unwrap());
    assert!(store.order_conflict(root, key, Keep::Here, "g1").unwrap());
    let withdraws = |store: &mut Store, key| store.withdraw_conflict(root, key).unwrap();
    assert_eq!(withdraws(&mut store, nobody), Decided::NotThere);
    assert_eq!(withdraws(&mut store, key), Decided::Done);
    assert_eq!(only(&store, root).order, None);
    assert_eq!(
        withdraws(&mut store, key),
        Decided::Done,
        "nothing is wanted"
    );
    let begins = |store: &mut Store, keep, seen| store.begin_conflict(root, key, keep, seen);
    assert!(
        !begins(&mut store, Keep::Here, "g1").unwrap(),
        "nobody wants it"
    );
    assert!(store.order_conflict(root, key, Keep::Here, "g1").unwrap());
    assert!(store.order_conflict(root, key, Keep::Drive, "g2").unwrap());
    let order = only(&store, root).order.unwrap();
    assert_eq!(
        (order.keep, order.generation.as_str(), order.stage),
        (Keep::Drive, "g2", ConflictStage::Asked)
    );
    // Whoever still works on the word before changes nothing of this one.
    assert!(!begins(&mut store, Keep::Here, "g1").unwrap());
    assert!(!begins(&mut store, Keep::Drive, "g1").unwrap());
    let note = ConflictNote::Changed;
    for word in [(Keep::Here, "g1"), (Keep::Drive, "g1"), (Keep::Here, "g2")] {
        assert!(!store.give_up_conflict(root, key, word, note).unwrap());
        assert!(!store.end_conflict(root, key, Some(word)).unwrap());
    }
    assert!(!store.end_conflict(root, key, None).unwrap());
    store.conflict_is_here(root, key).unwrap();
    let record = only(&store, root);
    assert_eq!((record.order, record.note), (Some(order), None));

    assert!(begins(&mut store, Keep::Drive, "g2").unwrap());
    assert!(
        begins(&mut store, Keep::Drive, "g2").unwrap(),
        "after a crash"
    );
    // From here on it is too late for anything else.
    assert!(only(&store, root).has_begun());
    assert_eq!(withdraws(&mut store, key), Decided::UnderWay);
    assert!(!store.order_conflict(root, key, Keep::Here, "g3").unwrap());
    let word = (Keep::Drive, "g2");
    let note = ConflictNote::TrashRefused;
    assert!(store.give_up_conflict(root, key, word, note).unwrap());
    let record = only(&store, root);
    assert_eq!(
        (record.order, record.note),
        (None, Some(ConflictNote::TrashRefused))
    );
    // A new word takes the note away.
    assert!(store.order_conflict(root, key, Keep::Drive, "g4").unwrap());
    assert_eq!(only(&store, root).note, None);

    // Another folder in the place of the root's: nothing is done to its files for that.
    store
        .rebind_root(root, &id("root-1"), who(8), &mark(9))
        .unwrap();
    let record = only(&store, root);
    assert_eq!(
        (record.order, record.note),
        (None, Some(ConflictNote::Changed))
    );
}

/// Whoever wants one version has not settled for both: the pair is listed again, also when it cannot be done.
#[test]
fn a_reviewed_conflict_somebody_decides_is_not_reviewed_any_more() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    let key = store
        .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
        .unwrap();
    assert_eq!(store.review_conflict(root, key).unwrap(), Decided::Done);
    assert_eq!(store.count_conflicts(root).unwrap().unreviewed, 0);
    assert!(store.order_conflict(root, key, Keep::Here, "g").unwrap());
    assert_eq!(store.count_conflicts(root).unwrap().unreviewed, 1);
    let word = (Keep::Here, "g");
    let note = ConflictNote::TrashRefused;
    assert!(store.give_up_conflict(root, key, word, note).unwrap());
    let record = only(&store, root);
    assert_eq!(
        (record.reviewed, record.note),
        (false, Some(ConflictNote::TrashRefused))
    );
    assert_eq!(store.count_conflicts(root).unwrap().unreviewed, 1);

    // One that is too late, when the work has begun, changes nothing.
    store.order_conflict(root, key, Keep::Here, "g").unwrap();
    store.begin_conflict(root, key, Keep::Here, "g").unwrap();
    let before = only(&store, root);
    assert_eq!(store.review_conflict(root, key).unwrap(), Decided::UnderWay);
    assert!(!store.order_conflict(root, key, Keep::Drive, "g").unwrap());
    let word = (Keep::Drive, "g");
    let answer = store.order_conflict_if((drive, root), key, word, |_, _, _| Ok(true));
    assert_eq!(answer.unwrap(), Decided::UnderWay);
    assert_eq!(only(&store, root), before);
}

#[test]
fn a_word_is_written_only_while_all_is_as_it_was_seen() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    let key = store
        .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
        .unwrap();
    let seen = only(&store, root);
    for says in [false, true] {
        let answer = store
            .order_conflict_if(
                (drive, root),
                key,
                (Keep::Drive, "g"),
                |bound, record, tree| {
                    assert_eq!((bound.key, bound.drive), (root, drive));
                    assert_eq!(record, &seen);
                    assert!(tree.item(&record.item)?.is_none());
                    Ok(says)
                },
            )
            .unwrap();
        let expected = if says {
            Decided::Done
        } else {
            Decided::NotThere
        };
        assert_eq!(answer, expected);
        assert_eq!(only(&store, root).order.is_some(), says);
    }
    // Nothing of a failed look is left, and nobody is asked about what is not there.
    let failed = store.order_conflict_if((drive, root), key, (Keep::Here, "g"), |_, _, _| {
        Err(Error::UnknownDrive)
    });
    assert!(matches!(failed, Err(Error::UnknownDrive)));
    assert_eq!(only(&store, root).order.unwrap().keep, Keep::Drive);
    let nobody = ConflictKey::new(99);
    let written =
        store.order_conflict_if((drive, root), nobody, (Keep::Here, "g"), |_, _, _| Ok(true));
    assert_eq!(written.unwrap(), Decided::NotThere);
}

/// "Keep both" while the engine is at work for the word before: nothing is left of that.
#[test]
fn a_withdrawn_word_is_not_done_and_leaves_no_note() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    let key = store
        .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
        .unwrap();
    store.update_base(root, &synced("a", 2)).unwrap();
    store.update_base(root, &synced("b", 4)).unwrap();
    let (before, base) = (only(&store, root), store.base_items(root).unwrap());
    let word = (Keep::Here, "g");
    assert!(store.order_conflict(root, key, word.0, word.1).unwrap());
    assert_eq!(store.withdraw_conflict(root, key).unwrap(), Decided::Done);
    assert!(!store.begin_conflict(root, key, word.0, word.1).unwrap());
    store.conflict_is_here(root, key).unwrap();
    let note = ConflictNote::Changed;
    assert!(!store.give_up_conflict(root, key, word, note).unwrap());
    assert!(!store.end_conflict(root, key, Some(word)).unwrap());
    assert_eq!(only(&store, root), before);
    assert_eq!(store.base_items(root).unwrap(), base);
    assert!(store.end_conflict(root, key, None).unwrap());
    assert_eq!(
        store.conflicts(root, None, 10).unwrap(),
        [] as [asya_drive_state::ConflictRecord; 0]
    );
}

/// Keeping this computer's version: the copy's file is the original's from then on, and the uploaded copy
/// has the file that is gone. Whole or not at all.
#[test]
fn the_base_learns_at_once_whose_the_kept_file_is() {
    let dir = tempfile::tempdir().unwrap();
    let mut stops = 0;
    for after in 0.. {
        let place = dir.path().join(after.to_string());
        std::fs::create_dir(&place).unwrap();
        let (mut store, drive) = store_in(&place);
        let root = bind(&mut store, drive, 1);
        let key = store
            .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
            .unwrap();
        store.update_base(root, &synced("a", 12)).unwrap();
        store.update_base(root, &synced("b", 4)).unwrap();
        store.order_conflict(root, key, Keep::Here, "g").unwrap();
        store.begin_conflict(root, key, Keep::Here, "g").unwrap();
        stop_after(after, Stop::DiskFull);
        let done = store.conflict_is_here(root, key);
        let was_hit = !never_stopped();
        assert_eq!(done.is_err(), was_hit);
        let of = |item: &str| store.base_item(root, &id(item)).unwrap().unwrap();
        let record = only(&store, root);
        let stage = record.order.unwrap().stage;
        if was_hit {
            stops += 1;
            assert_eq!(of("b").local.identity, who(4));
            assert_eq!(stage, ConflictStage::Begun);
            continue;
        }
        // Else an original that has another name than in the base would count as deleted here.
        assert_eq!(of("a").local.identity, who(4), "wherever it is moved");
        assert_eq!(of("b").local.identity, who(12));
        assert_eq!(stage, ConflictStage::Here);
        // Done twice it says the same.
        let before = store.base_items(root).unwrap();
        store.conflict_is_here(root, key).unwrap();
        assert_eq!(store.base_items(root).unwrap(), before);
        // The new version of the original is no upload of the copy.
        store.update_base(root, &synced("a", 4)).unwrap();
        assert_eq!(only(&store, root).twin, Some(id("b")));
        break;
    }
    assert!(stops >= 2, "only {stops} steps were met");
}

/// Nobody knows of an upload of the copy: the kept file is the original's from then on, and edited, so no
/// upload that is heard of later can claim it.
#[test]
fn a_kept_file_without_a_known_upload_belongs_to_the_original() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    let key = store
        .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
        .unwrap();
    store.update_base(root, &synced("a", 2)).unwrap();
    store.order_conflict(root, key, Keep::Here, "g").unwrap();
    store.begin_conflict(root, key, Keep::Here, "g").unwrap();
    let before = store.base_item(root, &id("a")).unwrap().unwrap();
    for _ in 0..2 {
        // Also when it is done twice.
        store.conflict_is_here(root, key).unwrap();
        let after = store.base_item(root, &id("a")).unwrap().unwrap();
        assert_eq!(after.local.identity, who(4));
        assert_eq!(after.local.mtime.sec, before.local.mtime.sec - 1);
        assert_eq!(
            (after.etag, after.hash),
            (before.etag.clone(), before.hash.clone())
        );
    }
}

/// The item changed there before the kept version was on the drive: the same copy is one of two versions
/// again, and that is another conflict.
#[test]
fn a_conflict_of_a_kept_version_is_a_new_one() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    let conflict = new("a", ("a.txt", 2), ("b.txt", 4));
    let key = store.record_conflict(root, &conflict).unwrap();
    store.update_base(root, &synced("a", 2)).unwrap();
    store.update_base(root, &synced("b", 4)).unwrap();
    store.order_conflict(root, key, Keep::Here, "g").unwrap();
    store.begin_conflict(root, key, Keep::Here, "g").unwrap();
    assert_eq!(store.record_conflict(root, &conflict).unwrap(), key);
    store.conflict_is_here(root, key).unwrap();
    let again = new("a", ("a.txt", 6), ("c.txt", 4));
    let later = store.record_conflict(root, &again).unwrap();
    assert!(later > key);
    store.update_base(root, &synced("c", 4)).unwrap();
    let old = store.conflict(root, key).unwrap().unwrap();
    assert_eq!(old.twin, Some(id("b")));
    assert_eq!(old.order.unwrap().stage, ConflictStage::Here);
    let new = store.conflict(root, later).unwrap().unwrap();
    assert_eq!((new.twin, new.order), (Some(id("c")), None));
}

/// The drive's version was kept: the base stays as it is, so the copy is missing here.
#[test]
fn keeping_the_drives_version_changes_nothing_in_the_base() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    let key = store
        .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
        .unwrap();
    store.update_base(root, &synced("a", 2)).unwrap();
    store.update_base(root, &synced("b", 4)).unwrap();
    let before = store.base_items(root).unwrap();
    store.order_conflict(root, key, Keep::Drive, "g").unwrap();
    store.begin_conflict(root, key, Keep::Drive, "g").unwrap();
    store.conflict_is_here(root, key).unwrap();
    assert_eq!(store.base_items(root).unwrap(), before);
    assert_eq!(only(&store, root).order.unwrap().stage, ConflictStage::Here);
}

#[test]
fn both_files_are_followed() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, 1);
    let key = store
        .record_conflict(root, &new("a", ("a.txt", 2), ("b.txt", 4)))
        .unwrap();
    let (original, copy) = (file("d/a.txt", 2), file("b.txt", 6));
    store.follow_conflict(root, key, &original, &copy).unwrap();
    let record = only(&store, root);
    assert_eq!((record.original, record.copy), (original, copy));
}
