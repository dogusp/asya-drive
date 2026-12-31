//! Files on demand in the database: the version an online-only file stands for, the root's mode, and
//! what the user wants of the content of each file.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a panic is how a test fails"
)]

mod common;

use asya_drive_state::{
    BaseContent, BaseFacts, BaseItem, BaseKind, BaseUpdate, DriveKey, Error, ItemId, LocalIdentity,
    LocalState, Pin, Pinned, RootKey, RootMark, Said, Store, Timestamp, Wish,
    fuzzing::{Stop, memory_store, never_stopped, stop_after},
};
use common::{ACCOUNT, absolute, account, apply, id, last, store_in};

fn who(inode: u64) -> LocalIdentity {
    LocalIdentity {
        fs_id: 7,
        inode,
        birth: None,
    }
}

fn mark(byte: u8) -> RootMark {
    RootMark {
        id: [byte; 16],
        disk: None,
        round: 1,
    }
}

fn bind(store: &mut Store, drive: DriveKey, remote: &str, byte: u8) -> RootKey {
    let path = absolute(&format!("/home/u/{byte}"));
    store
        .add_sync_root(drive, &id(remote), &path, who(byte.into()), &mark(byte))
        .unwrap()
}

fn facts(online: Option<&str>, local_hash: Option<&str>) -> BaseFacts {
    BaseFacts {
        kind: BaseKind::File,
        size: Some(3),
        hash: Some("h".to_owned()),
        etag: None,
        ctag: None,
        modified_ms: None,
        local: LocalState {
            identity: who(9),
            size: 0,
            mtime: Timestamp { sec: 1, nsec: 0 },
        },
        local_hash: local_hash.map(str::to_owned),
        altered: false,
        online: online.map(str::to_owned),
    }
}

fn step(item: &str, facts: BaseFacts) -> BaseUpdate {
    BaseUpdate {
        id: Some(id(item)),
        place: Some((id("root"), item.to_owned())),
        facts: Some(facts),
        ..BaseUpdate::default()
    }
}

fn item(store: &Store, root: RootKey, item: &str) -> BaseItem {
    store.base_item(root, &id(item)).unwrap().unwrap()
}

#[test]
fn an_item_is_online_only_until_its_content_is_here() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    let known = |store: &Store| {
        let known = item(store, root, "a");
        (known.online, known.local_hash)
    };
    let (version, hash) = (Some("hash:h".to_owned()), Some("h".to_owned()));
    store
        .update_base(root, &step("a", facts(Some("hash:h"), None)))
        .unwrap();
    assert_eq!(known(&store), (version.clone(), None));
    // Its content came.
    store
        .update_base(root, &step("a", facts(None, Some("h"))))
        .unwrap();
    assert_eq!(known(&store), (None, hash));
    // Its space is freed: the hash of what was here is not kept as that of nothing.
    store
        .update_base(root, &step("a", facts(Some("hash:h"), None)))
        .unwrap();
    assert_eq!(known(&store), (version.clone(), None));
    // Moving it changes nothing of that.
    let moved = BaseUpdate {
        id: Some(id("a")),
        place: Some((id("root"), "b".to_owned())),
        ..BaseUpdate::default()
    };
    store.update_base(root, &moved).unwrap();
    assert_eq!(known(&store), (version, None));
    // Its content is here again, and nobody knows its hash.
    store
        .update_base(root, &step("a", facts(None, None)))
        .unwrap();
    assert_eq!(known(&store), (None, None));
}

#[test]
fn only_a_file_without_a_content_can_be_online_only() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    store
        .update_base(root, &step("a", facts(Some("hash:h"), None)))
        .unwrap();
    let good = item(&store, root, "a");
    store.record_base(root, &good).unwrap();
    let hashed = BaseItem {
        local_hash: Some("h".to_owned()),
        ..good.clone()
    };
    let folder = BaseItem {
        kind: BaseKind::Folder,
        ..good.clone()
    };
    let empty = BaseItem {
        online: Some(String::new()),
        ..good.clone()
    };
    for bad in [hashed, folder, empty] {
        let result = store.record_base(root, &bad);
        assert!(matches!(result, Err(Error::InvalidBase(_))), "{bad:?}");
        assert_eq!(item(&store, root, "a"), good);
    }
}

#[test]
fn a_root_has_files_on_demand_when_it_was_told_so() {
    let (mut store, drive) = memory_store();
    let one = bind(&mut store, drive, "root", 1);
    bind(&mut store, drive, "other", 2);
    let told = |store: &Store| {
        let roots = store.sync_roots(drive).unwrap();
        [roots[0].on_demand, roots[1].on_demand]
    };
    assert_eq!(told(&store), [false, false]);
    store.set_on_demand(one, true).unwrap();
    assert_eq!(told(&store), [true, false]);
    // It is a choice of the user's, and stays with another folder.
    store
        .rebind_root(one, &id("root"), who(5), &mark(5))
        .unwrap();
    assert_eq!(told(&store), [true, false]);
    store.set_on_demand(one, false).unwrap();
    assert_eq!(told(&store), [false, false]);
}

fn wishes(store: &Store, root: RootKey) -> Vec<(ItemId, Wish)> {
    store.wishes(root).unwrap()
}

#[test]
fn the_latest_wish_holds_and_ends_only_as_itself() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, drive) = store_in(dir.path());
    let root = bind(&mut store, drive, "root", 1);
    let other = bind(&mut store, drive, "other", 2);
    let (a, b) = (id("a"), id("b"));
    store
        .wish(root, &[b.clone(), a.clone()], Wish::Free)
        .unwrap();
    store
        .wish(root, std::slice::from_ref(&a), Wish::Fetch)
        .unwrap();
    let both = [(a.clone(), Wish::Fetch), (b.clone(), Wish::Free)];
    assert_eq!(wishes(&store, root), both);
    assert_eq!(store.reader().unwrap().wishes(root).unwrap(), both);
    assert_eq!(wishes(&store, other), []);
    // What was carried out was an earlier wish.
    store.end_wishes(root, &[(a.clone(), Wish::Free)]).unwrap();
    assert_eq!(wishes(&store, root), both);
    store.end_wishes(root, &both).unwrap();
    assert_eq!(wishes(&store, root), []);
    // Always kept: to fetch it says nothing new, to free it does.
    store
        .wish(root, std::slice::from_ref(&a), Wish::Keep)
        .unwrap();
    store
        .wish(root, std::slice::from_ref(&a), Wish::Fetch)
        .unwrap();
    assert_eq!(wishes(&store, root), [(a.clone(), Wish::Keep)]);
    store.wish(root, &[id("A")], Wish::Free).unwrap();
    assert_eq!(wishes(&store, root), [(a, Wish::Free)]);
    store.close().unwrap();
    let store = store_again(dir.path());
    assert_eq!(wishes(&store, root).len(), 1);
}

fn store_again(folder: &std::path::Path) -> Store {
    Store::open(folder, &common::account(), None).unwrap().store
}

#[test]
fn an_item_is_wished_for_as_the_drive_writes_its_id() {
    let (mut store, drive) = memory_store();
    let page = last(
        vec![common::root(), common::folder("Docs", "root", "d")],
        "one",
    );
    apply(&mut store, drive, &page);
    let root = bind(&mut store, drive, "root", 1);
    store.wish(root, &[id("dOCS")], Wish::Keep).unwrap();
    assert_eq!(wishes(&store, root)[0].0.as_str(), "Docs");
}

#[test]
fn wishes_follow_new_ids_and_one_time_ones_end_with_the_folder() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    store
        .wish(root, &[id("a"), id("root")], Wish::Keep)
        .unwrap();
    store.wish(root, &[id("b")], Wish::Fetch).unwrap();
    store
        .update_base(root, &step("a", facts(Some("hash:h"), None)))
        .unwrap();
    // Wherever it stops, the wish names the item as the base does.
    for at in 0.. {
        let (old, new) = (format!("a{at}"), format!("a{}", at + 1));
        let old = if at == 0 { "a" } else { old.as_str() };
        let renamed = BaseUpdate {
            replaces: Some(id(old)),
            ..step(&new, facts(Some("hash:h"), None))
        };
        stop_after(at, Stop::DiskFull);
        let result = store.update_base(root, &renamed);
        let is_whole = never_stopped();
        assert_eq!(result.is_ok(), is_whole);
        let now = if is_whole { new.as_str() } else { old };
        assert!(wishes(&store, root).contains(&(id(now), Wish::Keep)));
        assert!(store.base_item(root, &id(now)).unwrap().is_some());
        if is_whole {
            break;
        }
        // The next round begins with the name this one would have given.
        store.update_base(root, &renamed).unwrap();
        assert!(wishes(&store, root).contains(&(id(&new), Wish::Keep)));
    }
    store.replace_root_id(root, &id("root-2")).unwrap();
    assert!(wishes(&store, root).contains(&(id("root-2"), Wish::Keep)));
    store
        .rebind_root(root, &id("root-2"), who(5), &mark(5))
        .unwrap();
    let left = wishes(&store, root);
    assert_eq!(left.len(), 2);
    assert!(left.iter().all(|(_, wish)| *wish == Wish::Keep));
}

#[test]
fn wishes_are_written_all_or_not_at_all() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    let ids = [id("a"), id("b")];
    stop_after(1, Stop::DiskFull);
    store.wish(root, &ids, Wish::Keep).unwrap_err();
    assert!(!never_stopped());
    assert_eq!(wishes(&store, root), []);
    store.wish(root, &ids, Wish::Keep).unwrap();
    let all = wishes(&store, root);
    stop_after(1, Stop::DiskFull);
    store.end_wishes(root, &all).unwrap_err();
    assert!(!never_stopped());
    assert_eq!(wishes(&store, root), all);
}

#[test]
fn a_wish_for_a_folder_ends_the_earlier_ones_in_it() {
    let (mut store, drive) = memory_store();
    let page = last(
        vec![
            common::root(),
            common::folder("d", "root", "d"),
            common::folder("e", "d", "e"),
            common::folder("beside", "root", "beside"),
        ],
        "one",
    );
    apply(&mut store, drive, &page);
    let root = bind(&mut store, drive, "root", 1);
    // One the base has in there, and the drive's tree does not know.
    let known = BaseUpdate {
        place: Some((id("e"), "f".to_owned())),
        ..step("f", facts(None, Some("h")))
    };
    store.update_base(root, &known).unwrap();
    let once = [id("e"), id("f"), id("beside")];
    store.wish(root, &once, Wish::Fetch).unwrap();
    store.wish(root, &[id("kept")], Wish::Keep).unwrap();
    // The one above says nothing of what is said of the folder itself, or beside it.
    store.wish(root, &[id("e")], Wish::Free).unwrap();
    assert_eq!(
        wishes(&store, root),
        [
            (id("beside"), Wish::Fetch),
            (id("e"), Wish::Free),
            (id("kept"), Wish::Keep),
        ]
    );
    // In any letter case, and what is always kept stays so.
    store.wish(root, &[id("f")], Wish::Keep).unwrap();
    store.wish(root, &[id("D")], Wish::Free).unwrap();
    assert_eq!(
        wishes(&store, root),
        [
            (id("beside"), Wish::Fetch),
            (id("d"), Wish::Free),
            (id("f"), Wish::Keep),
            (id("kept"), Wish::Keep),
        ]
    );
    // A later one in it holds beside the folder's.
    store.wish(root, &[id("e")], Wish::Fetch).unwrap();
    assert_eq!(wishes(&store, root).len(), 5);
}

/// Each of a group is recorded or not by itself, all of them at once, and one that the base cannot have takes back the rest.
#[test]
fn a_group_is_recorded_together_and_each_by_its_own_check() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    let stub = |name: &str| step(name, facts(Some("hash:h"), None));
    let known = store.update_base_if(root, &id("known"), None, || true, &stub("known"));
    assert!(known.unwrap());
    let then = item(&store, root, "known").content();
    let changes = [
        (id("a"), None, stub("a")),
        // The base has it by now, and the plan did not know.
        (id("known"), None, stub("known")),
        (id("b"), None, stub("b")),
        (id("known"), Some(then), stub("known")),
        (id("c"), None, stub("c")),
    ];
    let mut asked = Vec::new();
    let recorded = store.update_bases_if(root, &changes, |at| {
        asked.push(at);
        at != 2
    });
    assert_eq!(recorded.unwrap(), [true, false, false, true, true]);
    assert_eq!(asked, [0, 2, 3, 4]);
    for (name, is_there) in [("a", true), ("b", false), ("c", true)] {
        let item = store.base_item(root, &id(name)).unwrap();
        assert_eq!(item.is_some(), is_there, "{name}");
    }
    // Something to record without the item's id is refused.
    let nameless = BaseUpdate {
        id: None,
        ..stub("e")
    };
    let changes = [(id("d"), None, stub("d")), (id("e"), None, nameless)];
    let refused = store.update_bases_if(root, &changes, |_| true);
    assert!(matches!(refused, Err(Error::InvalidBase(_))), "{refused:?}");
    assert!(store.base_item(root, &id("d")).unwrap().is_none());
}

/// A program cut the file to nothing after the plan was made: the plan must not say again that it is online
/// only.
#[test]
fn an_older_plan_never_writes_over_what_a_program_did() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    let stub = step("a", facts(Some("hash:h"), None));
    let a = id("a");
    // The base has nothing yet, as the plan knew.
    let recorded = store.update_base_if(root, &a, None, || true, &stub);
    assert!(recorded.unwrap());
    let planned = item(&store, root, "a").content();
    assert!(
        !store
            .update_base_if(root, &a, None, || true, &stub)
            .unwrap()
    );
    // Cut to nothing: an ordinary file that nobody has seen the content of.
    let cut = BaseContent {
        local: LocalState {
            mtime: Timestamp {
                sec: i64::MIN,
                nsec: 0,
            },
            ..planned.local
        },
        local_hash: None,
        online: None,
    };
    let was_cut = store.record_content_if(root, &a, &planned, || true, &cut);
    assert!(was_cut.unwrap());
    let after = item(&store, root, "a");
    assert_eq!(after.content(), cut);
    assert_eq!((&after.hash, after.size), (&Some("h".to_owned()), Some(3)));
    let before = Some(&planned);
    assert!(
        !store
            .update_base_if(root, &a, before, || true, &stub)
            .unwrap()
    );
    let again = store.record_content_if(root, &a, &planned, || true, &planned);
    assert!(!again.unwrap());
    assert_eq!(item(&store, root, "a"), after);
    // The base says the same, and the mark is gone from the file.
    assert!(
        !store
            .update_base_if(root, &a, Some(&cut), || false, &stub)
            .unwrap()
    );
    let unmarked = store.record_content_if(root, &a, &cut, || false, &planned);
    assert!(!unmarked.unwrap());
    assert_eq!(item(&store, root, "a"), after);
    // Of an item that is not there nothing is said.
    let unknown = store.record_content_if(root, &id("b"), &cut, || true, &planned);
    assert!(!unknown.unwrap());
    assert!(store.base_item(root, &id("b")).unwrap().is_none());
    assert!(
        store
            .update_base_if(root, &a, Some(&cut), || true, &stub)
            .unwrap()
    );
    assert_eq!(item(&store, root, "a").content(), planned);
}

#[test]
fn a_comparison_that_is_cut_short_changes_nothing() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    let a = id("a");
    store
        .update_base(root, &step("a", facts(Some("hash:h"), None)))
        .unwrap();
    let before = item(&store, root, "a");
    let here = step("a", facts(None, Some("h")));
    for at in 0.. {
        stop_after(at, Stop::DiskFull);
        let planned = before.content();
        let result = store.update_base_if(root, &a, Some(&planned), || true, &here);
        if never_stopped() {
            assert!(result.unwrap());
            break;
        }
        result.unwrap_err();
        assert_eq!(item(&store, root, "a"), before);
    }
    assert_eq!(item(&store, root, "a").online, None);
}

fn pinned(item: &str, pin: Pin, next: Option<Pin>) -> Pinned {
    Pinned {
        id: id(item),
        // The numbers of a disk can have the highest bit.
        inode: u64::MAX - 1,
        pin,
        next,
    }
}

#[test]
fn a_pin_is_known_until_there_is_none_or_its_item_goes() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    let other = bind(&mut store, drive, "other", 2);
    for one in ["a", "b"] {
        let update = step(one, facts(Some("hash:h"), None));
        store.update_base(root, &update).unwrap();
    }
    let all = [
        pinned("a", Pin::Keep, None),
        pinned("b", Pin::None, Some(Pin::Keep)),
        // The sync folder itself is in no base.
        pinned("root", Pin::Free, Some(Pin::None)),
    ];
    store.record_pins(root, &Said::default(), &all).unwrap();
    assert_eq!(store.pins(root).unwrap(), all);
    assert_eq!(store.pins(other).unwrap(), []);
    assert_eq!(store.pin_of(root, &id("A")).unwrap(), Some(all[0].clone()));
    assert_eq!(store.pin_of(root, &id("c")).unwrap(), None);
    store.note_pin(root, &pinned("b", Pin::None, None)).unwrap();
    assert_eq!(store.pins(root).unwrap(), [all[0].clone(), all[2].clone()]);
    // What the base has no more may come again as another file.
    let update = BaseUpdate {
        forget: Some(id("a")),
        ..BaseUpdate::default()
    };
    store.update_base(root, &update).unwrap();
    store.record_pins(root, &Said::default(), &[]).unwrap();
    assert_eq!(store.pins(root).unwrap(), all[2..]);
    // Another folder has other files.
    store
        .rebind_root(root, &id("root"), who(5), &mark(5))
        .unwrap();
    assert_eq!(store.pins(root).unwrap(), []);
}

/// A word of the user's and that it was heard are written together, or it would count twice, or never.
#[test]
fn what_the_user_said_is_written_down_with_the_pin_or_not_at_all() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    for one in ["a", "b", "c"] {
        let update = step(one, facts(Some("hash:h"), None));
        store.update_base(root, &update).unwrap();
    }
    store.wish(root, &[id("c")], Wish::Keep).unwrap();
    let said = Said {
        wishes: vec![(id("a"), Wish::Keep), (id("b"), Wish::Free)],
        ended: vec![(id("c"), Wish::Keep)],
    };
    let pins = [
        pinned("a", Pin::Keep, None),
        pinned("b", Pin::Free, Some(Pin::None)),
    ];
    for at in 0.. {
        stop_after(at, Stop::DiskFull);
        let result = store.record_pins(root, &said, &pins);
        if never_stopped() {
            result.unwrap();
            assert!(at > 3, "only {at} steps were met");
            break;
        }
        result.unwrap_err();
        assert_eq!(wishes(&store, root), [(id("c"), Wish::Keep)]);
        assert_eq!(store.pins(root).unwrap(), []);
    }
    let now = [(id("a"), Wish::Keep), (id("b"), Wish::Free)];
    assert_eq!(wishes(&store, root), now);
    assert_eq!(store.pins(root).unwrap(), pins);
}

#[test]
fn a_pin_goes_with_the_new_id_of_its_item() {
    let (mut store, drive) = memory_store();
    let root = bind(&mut store, drive, "root", 1);
    store
        .update_base(root, &step("a", facts(Some("hash:h"), None)))
        .unwrap();
    store.note_pin(root, &pinned("a", Pin::Keep, None)).unwrap();
    let renamed = BaseUpdate {
        replaces: Some(id("a")),
        ..step("b", facts(Some("hash:h"), None))
    };
    store.update_base(root, &renamed).unwrap();
    assert_eq!(store.pins(root).unwrap(), [pinned("b", Pin::Keep, None)]);
}

/// Before the first release version 2 could still change, so a build in between may have left a database without this
/// table. That is an error with the file's name, and the rest of the database is there.
#[test]
fn a_database_without_the_pins_is_an_error_that_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let (mut store, drive) = store_in(dir.path());
    let root = bind(&mut store, drive, "root", 1);
    store.close().unwrap();
    let path = dir.path().join(format!("{ACCOUNT}.sqlite3"));
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch("DROP TABLE shown_pin").unwrap();
    conn.close().unwrap();
    let mut store = Store::open(dir.path(), &account(), None).unwrap().store;
    for failed in [
        store.pins(root).map(drop),
        store.pin_of(root, &id("a")).map(drop),
        store.note_pin(root, &pinned("a", Pin::Keep, None)),
    ] {
        match failed.unwrap_err() {
            Error::Unavailable { path: told, source } => {
                let place = |path: &std::path::Path| std::fs::canonicalize(path).unwrap();
                assert_eq!(place(&told), place(&path));
                assert!(source.to_string().contains("shown_pin"), "{source}");
            }
            other => panic!("{other:?}"),
        }
    }
    assert_eq!(wishes(&store, root), []);
}
