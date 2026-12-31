//! What only Google Drive needs of the database: documents that are a page here, items in several
//! folders, items outside the drive, and a trash that takes along what is in a folder.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a panic is how a test fails"
)]

mod common;

use asya_drive_state::{
    Answer, Contents, DeltaItem, DriveKey, Error, Fate, ItemId, ItemKind, ItemState, Lookup,
    OwnChange, Relisting, Store, Tombstone, UnusableItem, UnusableReason,
    fuzzing::{check_tree, memory_store},
};
use common::{answer, apply, file, folder, id, last, next, path, root};

/// `item` in `others` as well.
fn also(item: DeltaItem, others: &[&str]) -> DeltaItem {
    let DeltaItem::Present(mut entry) = item else {
        panic!("{item:?}");
    };
    entry.also_in = others.iter().map(|other| id(other)).collect();
    DeltaItem::Present(entry)
}

fn page(item: &str, parent: &str, name: &str, kind: ItemKind) -> DeltaItem {
    let DeltaItem::Present(mut entry) = file(item, parent, name, 700) else {
        unreachable!();
    };
    entry.kind = kind;
    DeltaItem::Present(entry)
}

fn trashed(item: &str, parent: &str, by_itself: Option<bool>) -> DeltaItem {
    DeltaItem::Trashed {
        item: Tombstone {
            id: id(item),
            parent: Some(id(parent)),
            name: None,
            kind: None,
        },
        by_itself,
    }
}

fn unusable(item: &str, reason: UnusableReason, parent: Option<&str>) -> DeltaItem {
    DeltaItem::Unusable(UnusableItem {
        id: id(item),
        reason,
        name: Some(item.to_owned()),
        parent: parent.map(id),
    })
}

fn shown(store: &Store, drive: DriveKey, item: &str) -> Option<Vec<String>> {
    store.tree(drive).path_of(&id(item)).unwrap()
}

fn listed(items: Vec<DeltaItem>) -> (Store, DriveKey) {
    let (mut store, drive) = memory_store();
    let mut all = vec![root()];
    all.extend(items);
    apply(&mut store, drive, &last(all, "0"));
    check_tree(&store.tree(drive));
    (store, drive)
}

/// Asya Drive put `item` into the trash.
fn put_away(store: &mut Store, drive: DriveKey, item: &str, by_itself: Option<bool>) {
    let seen = store.tree(drive).item(&id(item)).unwrap().unwrap();
    let parent = seen.parent.clone().unwrap();
    let change = OwnChange {
        item: trashed(item, parent.as_str(), by_itself),
        seen: Some(seen),
    };
    assert_eq!(store.record_written(drive, &[change]).unwrap().taken, 1);
}

fn along(store: &Store, drive: DriveKey) -> Vec<(String, Vec<String>)> {
    let text = |id: &ItemId| id.as_str().to_owned();
    let along = store.tree(drive).took_along().unwrap();
    along
        .iter()
        .map(|along| {
            (
                text(&along.item.id),
                along.folders.iter().map(text).collect(),
            )
        })
        .collect()
}

#[test]
fn a_page_is_found_and_counted_as_a_file() {
    let (store, drive) = listed(vec![
        folder("docs", "root", "Docs"),
        page("plan", "docs", "Plan.html", ItemKind::Document),
        page("secret", "docs", "Secret.html", ItemKind::Encrypted),
        file("a", "docs", "a.txt", 5),
    ]);
    let tree = store.tree(drive);
    let Lookup::Found(plan) = tree.lookup(&["Docs", "Plan.html"]).unwrap() else {
        panic!("not found");
    };
    assert_eq!(plan.kind, Some(ItemKind::Document));
    let in_docs = Contents {
        files: 3,
        folders: 0,
        bytes: 1405,
    };
    assert_eq!(tree.outline().unwrap().contents(&id("docs")), Some(in_docs));
    assert_eq!(tree.folder(&id("docs")).unwrap().files, 3);
    let found = tree.lookup_any_case(&["docs", "secret.HTML"]).unwrap();
    assert!(matches!(found, Lookup::Found(item) if item.id == id("secret")));
}

#[test]
fn an_item_in_several_folders_stays_where_it_was_shown() {
    let (mut store, drive) = listed(vec![
        folder("a", "root", "A"),
        folder("b", "root", "B"),
        folder("c", "root", "C"),
        also(file("x", "b", "x", 1), &["c"]),
    ]);
    assert_eq!(shown(&store, drive, "x"), Some(path(&["B", "x"])));
    // Named in another order, and in one more: nothing moves here.
    let again = also(file("x", "a", "x", 1), &["b", "c"]);
    apply(&mut store, drive, &last(vec![again], "1"));
    assert_eq!(shown(&store, drive, "x"), Some(path(&["B", "x"])));
    let item = store.tree(drive).item(&id("x")).unwrap().unwrap();
    assert_eq!(item.also_in, [id("a"), id("c")]);
    // Taken out of that one at the provider: it is in one of the others.
    let left = also(file("x", "a", "x", 1), &["c"]);
    apply(&mut store, drive, &last(vec![left], "2"));
    assert_eq!(shown(&store, drive, "x"), Some(path(&["A", "x"])));
    // And in one alone it is an item like any other.
    apply(&mut store, drive, &last(vec![file("x", "c", "x", 1)], "3"));
    let item = store.tree(drive).item(&id("x")).unwrap().unwrap();
    assert_eq!((item.parent, item.also_in), (Some(id("c")), vec![]));
    check_tree(&store.tree(drive));
}

/// The provider says only that the folder is gone. What is in another one too is there still.
#[test]
fn an_item_in_several_folders_does_not_go_with_one_of_them() {
    for ask in [false, true] {
        let (mut store, drive) = listed(vec![
            folder("a", "root", "A"),
            folder("deep", "a", "Deep"),
            folder("b", "root", "B"),
            also(folder("x", "deep", "X"), &["b", "nowhere"]),
            file("in", "x", "in", 1),
            // Brought into reach by the one before it.
            also(file("y", "deep", "y", 1), &["x"]),
            file("z", "deep", "z", 1),
        ]);
        if ask {
            // The listing left the folder out, and it is gone when asked for.
            let mut rest = vec![root(), folder("b", "root", "B"), file("in", "x", "in", 1)];
            rest.push(also(folder("x", "deep", "X"), &["b", "nowhere"]));
            rest.push(also(file("y", "deep", "y", 1), &["x"]));
            assert_eq!(store.list_in_full(drive).unwrap(), Relisting::Now);
            apply(&mut store, drive, &last(rest, "1"));
            answer(&mut store, drive, |_| Answer::NotFound);
        } else {
            apply(
                &mut store,
                drive,
                &last(vec![trashed("a", "root", Some(true))], "1"),
            );
        }
        assert_eq!(shown(&store, drive, "in"), Some(path(&["B", "X", "in"])));
        assert_eq!(shown(&store, drive, "y"), Some(path(&["B", "X", "y"])));
        let z = store.tree(drive).item(&id("z")).unwrap().unwrap();
        assert_ne!(z.state, ItemState::Present);
        check_tree(&store.tree(drive));
    }
}

#[test]
fn folders_that_make_no_sense_refuse_the_page() {
    let (mut store, drive) = listed(vec![folder("a", "root", "A"), folder("b", "root", "B")]);
    let cursor = store.cursor(drive).unwrap();
    let DeltaItem::Present(mut lost) = also(file("x", "a", "x", 1), &["b"]) else {
        unreachable!();
    };
    lost.parent = None;
    let many: Vec<String> = (0..1000).map(|number| format!("f{number}")).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    for item in [
        also(file("x", "a", "x", 1), &["x"]),
        also(file("x", "a", "x", 1), &["A"]),
        also(file("x", "a", "x", 1), &["b", "B"]),
        also(file("x", "a", "x", 1), &many),
        DeltaItem::Present(lost),
    ] {
        let page = last(vec![item], "1");
        let refused = store.apply_delta_page(drive, &cursor, &page);
        assert!(matches!(refused, Err(Error::InvalidPage(_))), "{refused:?}");
    }
    // One less is taken, and read back.
    let page = last(vec![also(file("x", "a", "x", 1), &many[1..])], "1");
    apply(&mut store, drive, &page);
    let item = store.tree(drive).item(&id("x")).unwrap().unwrap();
    assert_eq!(item.also_in.len(), 999);
    store.check_integrity().unwrap();
}

/// What was not to be seen, or not in the drive, was never listed: only a full listing tells what is
/// in it.
#[test]
fn a_folder_that_can_be_seen_now_has_the_drive_listed() {
    for reason in [UnusableReason::Hidden, UnusableReason::Outside] {
        let parent = (reason == UnusableReason::Hidden).then_some("root");
        let (mut store, drive) = listed(vec![
            unusable("shy", reason, parent),
            unusable("file", UnusableReason::Outside, None),
        ]);
        // No deletion, and no path.
        let fate = |store: &Store, item: &str| {
            let tree = store.tree(drive);
            tree.settled(|tree| tree.fate(&id(item))).unwrap()
        };
        assert!(matches!(fate(&store, "shy"), Fate::Wait(_)));
        // Listed again as it was, or a file: nothing to list.
        let same = vec![
            unusable("shy", reason, parent),
            file("file", "root", "file", 1),
        ];
        let applied = apply(&mut store, drive, &last(same, "1"));
        assert_eq!(applied.relisting, Relisting::No);
        apply(
            &mut store,
            drive,
            &next(vec![folder("shy", "root", "Shy")], "2"),
        );
        // Listed twice in the sequence: still the same news.
        let again = last(vec![folder("shy", "root", "Shy")], "3");
        assert_eq!(apply(&mut store, drive, &again).relisting, Relisting::Now);
        check_tree(&store.tree(drive));
    }
}

#[test]
fn what_went_along_with_a_folder_of_ours_is_told_until_it_is_settled() {
    let (mut store, drive) = listed(vec![
        folder("top", "root", "Top"),
        folder("sub", "top", "Sub"),
        file("a", "sub", "a", 1),
        file("b", "sub", "b", 1),
        folder("theirs", "root", "Theirs"),
    ]);
    // Bottom up, as it is done.
    put_away(&mut store, drive, "a", Some(true));
    // Somebody else had put this one there.
    put_away(&mut store, drive, "b", None);
    assert_eq!(store.begin_trash(drive, &id("sub")).unwrap(), [id("b")]);
    let asked = store.tree(drive).asked_trash().unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].id, id("sub"));
    // After a crash the same is asked again.
    assert_eq!(store.begin_trash(drive, &id("sub")).unwrap(), [id("b")]);
    put_away(&mut store, drive, "sub", Some(true));
    assert_eq!(
        store.tree(drive).asked_trash().unwrap(),
        [] as [asya_drive_state::RemoteItem; 0]
    );
    store.begin_trash(drive, &id("top")).unwrap();
    put_away(&mut store, drive, "top", Some(true));
    assert!(store.tree(drive).is_own_trash(&id("top")).unwrap());
    // The feed says what we know.
    let known = vec![
        trashed("top", "root", Some(true)),
        trashed("sub", "top", Some(true)),
        trashed("a", "sub", Some(true)),
        trashed("b", "sub", None),
        // Somebody else's folder is not our business.
        trashed("theirs", "root", Some(true)),
        trashed("in-theirs", "theirs", Some(false)),
    ];
    apply(&mut store, drive, &last(known, "1"));
    assert_eq!(along(&store, drive), [] as [(String, Vec<String>); 0]);
    // Someone had added one, and had taken ours out again.
    let news = vec![
        trashed("new", "sub", Some(false)),
        trashed("a", "sub", Some(false)),
        trashed("alone", "sub", Some(true)),
    ];
    apply(&mut store, drive, &last(news, "2"));
    let both = vec!["top".to_owned(), "sub".to_owned()];
    let expected = [("a".to_owned(), both.clone()), ("new".to_owned(), both)];
    assert_eq!(along(&store, drive), expected);
    // The user knows of one; the folders are taken out for the other.
    store.accept_trash(drive, &[id("a")]).unwrap();
    assert_eq!(along(&store, drive).len(), 1);
    let back = vec![folder("top", "root", "Top"), folder("sub", "top", "Sub")];
    apply(&mut store, drive, &last(back, "3"));
    assert!(!store.tree(drive).is_own_trash(&id("top")).unwrap());
    assert_eq!(along(&store, drive), [] as [(String, Vec<String>); 0]);
    check_tree(&store.tree(drive));
    store.check_integrity().unwrap();
}

/// A folder above one that took something along does not hide it.
#[test]
fn a_folder_above_does_not_make_what_went_along_known() {
    let (mut store, drive) = listed(vec![
        folder("top", "root", "Top"),
        folder("sub", "top", "Sub"),
        folder("old", "top", "Old"),
    ]);
    // In the trash with everything in it before we came.
    let theirs = vec![
        trashed("old", "top", Some(true)),
        trashed("in-old", "old", Some(false)),
    ];
    apply(&mut store, drive, &last(theirs, "1"));
    store.begin_trash(drive, &id("sub")).unwrap();
    put_away(&mut store, drive, "sub", Some(true));
    let new = vec![trashed("new", "sub", None)];
    apply(&mut store, drive, &last(new, "2"));
    let known = store.begin_trash(drive, &id("top")).unwrap();
    assert_eq!(known, [id("in-old")]);
    put_away(&mut store, drive, "top", Some(true));
    let folders = vec!["top".to_owned(), "sub".to_owned()];
    assert_eq!(along(&store, drive), [("new".to_owned(), folders)]);
}

#[test]
fn a_trashed_folder_is_forgotten_when_it_is_gone_for_good_or_was_refused() {
    let (mut store, drive) = listed(vec![
        folder("a", "root", "A"),
        folder("b", "root", "B"),
        page("doc", "root", "Doc.html", ItemKind::Document),
        file("file", "root", "file", 1),
    ]);
    store.begin_trash(drive, &id("b")).unwrap();
    store.end_trash(drive, &id("b")).unwrap();
    assert_eq!(
        store.tree(drive).asked_trash().unwrap(),
        [] as [asya_drive_state::RemoteItem; 0]
    );
    for item in ["a", "doc", "file"] {
        put_away(&mut store, drive, item, Some(true));
    }
    let own = |store: &Store, item: &str| store.tree(drive).is_own_trash(&id(item)).unwrap();
    assert!(own(&store, "a") && own(&store, "doc") && !own(&store, "file"));
    // The feed says that both are in the trash still: they stay remembered.
    let still = vec![
        trashed("a", "root", Some(true)),
        trashed("doc", "root", Some(true)),
    ];
    apply(&mut store, drive, &last(still, "1"));
    assert!(own(&store, "a") && own(&store, "doc"));
    let gone = vec![
        common::deleted("a"),
        page("doc", "root", "Doc.html", ItemKind::Document),
    ];
    apply(&mut store, drive, &last(gone, "2"));
    assert!(!own(&store, "a") && !own(&store, "doc"));
    // What the drive never listed cannot be put there.
    let unknown = store.begin_trash(drive, &id("nobody"));
    assert!(matches!(unknown, Err(Error::NotAFolder(_))));
}

/// The feed can tell of the trashing before the answer is recorded, or in its place.
#[test]
fn what_we_were_about_to_trash_and_is_there_is_ours() {
    let (mut store, drive) = listed(vec![
        page("doc", "root", "Doc.html", ItemKind::Document),
        page("other", "root", "Other.html", ItemKind::Document),
        file("file", "root", "file", 1),
    ]);
    for item in ["doc", "file"] {
        assert_eq!(
            store.begin_trash(drive, &id(item)).unwrap(),
            [] as [asya_drive_state::ItemId; 0]
        );
    }
    let is = |store: &Store, item: &str| {
        let tree = store.tree(drive);
        let own = tree.is_own_trash(&id(item)).unwrap();
        (own, tree.is_in_trash(&id(item)).unwrap())
    };
    assert_eq!(is(&store, "doc"), (false, false), "asked is not done");
    let told = ["doc", "other"].map(|item| trashed(item, "root", Some(true)));
    apply(&mut store, drive, &last(told.to_vec(), "1"));
    assert_eq!(is(&store, "doc"), (true, true));
    assert_eq!(is(&store, "other"), (false, true), "somebody else's");
    // It is still to be looked at what became of both.
    assert_eq!(store.tree(drive).asked_trash().unwrap().len(), 2);
    for item in ["doc", "file"] {
        put_away(&mut store, drive, item, Some(true));
    }
    assert_eq!(
        store.tree(drive).asked_trash().unwrap(),
        [] as [asya_drive_state::RemoteItem; 0]
    );
    assert_eq!(is(&store, "doc"), (true, true));
    apply(&mut store, drive, &last(vec![common::deleted("doc")], "2"));
    assert_eq!(is(&store, "doc"), (false, false), "gone for good");
    store.check_integrity().unwrap();
}

/// An ordinary file is ours only when an answer said that our request put it there.
#[test]
fn only_an_answer_makes_a_trashed_file_ours() {
    let (mut store, drive) = listed(vec![
        file("heard", "root", "heard", 1),
        file("feed-first", "root", "feed-first", 1),
        file("was-there", "root", "was-there", 1),
        file("lost", "root", "lost", 1),
        file("others", "root", "others", 1),
        file("not-asked", "root", "not-asked", 1),
    ]);
    let own = |store: &Store| {
        let tree = store.tree(drive);
        let mut files = vec![
            "feed-first",
            "heard",
            "lost",
            "not-asked",
            "others",
            "was-there",
        ];
        files.retain(|file| tree.is_own_trash(&id(file)).unwrap());
        files
    };
    let nothing = [] as [&str; 0];
    for item in ["heard", "feed-first", "was-there", "lost"] {
        store.begin_trash(drive, &id(item)).unwrap();
    }
    assert_eq!(own(&store), nothing, "asked is not done");
    put_away(&mut store, drive, "heard", Some(true));
    // It was in the trash when our request came: whoever did that.
    put_away(&mut store, drive, "was-there", None);
    put_away(&mut store, drive, "not-asked", Some(true));
    assert_eq!(own(&store), ["heard"]);

    // The feed tells of it before our answer is recorded, which then changes nothing else.
    let seen = store.tree(drive).item(&id("feed-first")).unwrap();
    let told = ["feed-first", "lost", "others"].map(|item| trashed(item, "root", Some(true)));
    apply(&mut store, drive, &last(told.to_vec(), "1"));
    assert_eq!(own(&store), ["heard"]);
    let answer = OwnChange {
        item: trashed("feed-first", "root", Some(true)),
        seen,
    };
    assert_eq!(store.record_written(drive, &[answer]).unwrap().taken, 0);
    assert_eq!(own(&store), ["feed-first", "heard"]);
    assert!(store.tree(drive).is_own_trash(&id("heard")).unwrap());
    // Without an answer it is only looked for, and found there it may be anybody's.
    assert!(!store.tree(drive).is_own_trash(&id("lost")).unwrap());
    put_away(&mut store, drive, "lost", None);
    assert_eq!(own(&store), ["feed-first", "heard"]);

    // What the feed says again changes nothing. What came out or is gone for good is forgotten, and also when
    // somebody else puts it there later.
    let again = vec![
        trashed("heard", "root", Some(true)),
        file("feed-first", "root", "feed-first", 1),
    ];
    apply(&mut store, drive, &last(again, "2"));
    assert_eq!(own(&store), ["heard"]);
    let later = vec![
        common::deleted("heard"),
        trashed("feed-first", "root", Some(true)),
    ];
    apply(&mut store, drive, &last(later, "3"));
    assert_eq!(own(&store), nothing);
    store.check_integrity().unwrap();
}

/// Asked about by its id, an item in the trash is gone, and counts like one the feed told of.
#[test]
fn an_answer_from_the_trash_is_a_deletion() {
    let (mut store, drive) = listed(vec![folder("top", "root", "Top"), file("a", "top", "a", 1)]);
    store.begin_trash(drive, &id("top")).unwrap();
    // The tree still has the file in it: a question for the provider.
    put_away(&mut store, drive, "top", Some(true));
    let answered = answer(&mut store, drive, |item| {
        Answer::Item(trashed(item, "top", None))
    });
    assert_eq!(answered.deleted, 1);
    assert_eq!(
        along(&store, drive),
        [("a".to_owned(), vec!["top".to_owned()])]
    );
    let fate = store
        .tree(drive)
        .settled(|tree| tree.fate(&id("a")))
        .unwrap();
    assert!(matches!(fate, Fate::Gone(_)));
    assert!(store.tree(drive).was_in_trash(&id("a")).unwrap());
    check_tree(&store.tree(drive));
}

/// Gone for good, an item is not in the trash any more, and it stays known that it was deleted.
#[test]
fn what_was_in_the_trash_is_known_after_it_is_gone_for_good() {
    let (mut store, drive) = listed(vec![
        file("told", "root", "told", 1),
        file("lost", "root", "lost", 3),
        file("back", "root", "back", 4),
    ]);
    let is = |store: &Store, item: &str| {
        let tree = store.tree(drive);
        let was = tree.was_in_trash(&id(item)).unwrap();
        (tree.is_in_trash(&id(item)).unwrap(), was)
    };
    assert_eq!(is(&store, "told"), (false, false));
    let gone = ["told", "back"].map(|item| trashed(item, "root", Some(true)));
    apply(&mut store, drive, &last(gone.to_vec(), "1"));
    assert_eq!(is(&store, "told"), (true, true));
    let gone = ["told", "back", "lost"].map(common::deleted);
    apply(&mut store, drive, &last(gone.to_vec(), "2"));
    for item in ["told", "back"] {
        assert_eq!(is(&store, item), (false, true), "{item}");
    }
    assert_eq!(is(&store, "lost"), (false, false));
    // Listed again, it begins anew.
    let back = vec![file("back", "root", "back", 4)];
    apply(&mut store, drive, &last(back, "3"));
    assert_eq!(is(&store, "back"), (false, false));
    let gone = vec![common::deleted("back")];
    apply(&mut store, drive, &last(gone, "4"));
    assert_eq!(is(&store, "back"), (false, false));
    check_tree(&store.tree(drive));
    store.check_integrity().unwrap();
}

/// The names files have here whose own another item has: all of them at once, each only for the name it was made from.
#[test]
fn names_given_here_are_kept_for_the_name_they_were_made_from() {
    use asya_drive_state::{GivenName, LocalIdentity, RootMark};

    let dir = tempfile::tempdir().unwrap();
    let name = |id: &str, here: &str| GivenName {
        id: ItemId::new(id).unwrap(),
        here: here.to_owned(),
        there: "a.txt".to_owned(),
    };
    let (b, c) = (name("b", "a (2).txt"), name("c", "a (3).txt"));
    let root = {
        let (mut store, drive) = common::store_in(dir.path());
        let who = LocalIdentity {
            fs_id: 7,
            inode: 1,
            birth: None,
        };
        let mark = RootMark {
            id: [1; 16],
            disk: None,
            round: 0,
        };
        let path = common::absolute("/home/u/drive");
        let root = store.add_sync_root(drive, &id("root"), &path, who, &mark);
        let root = root.unwrap();
        assert_eq!(
            store.given_names(root).unwrap(),
            [] as [asya_drive_state::GivenName; 0]
        );
        store
            .set_given_names(root, &[c.clone(), b.clone()])
            .unwrap();
        root
    };
    let (mut store, _) = common::store_in(dir.path());
    assert_eq!(store.given_names(root).unwrap(), [b.clone(), c.clone()]);
    let here = |store: &Store, id: &str, there: &str| {
        store
            .name_here(root, &ItemId::new(id).unwrap(), there)
            .unwrap()
    };
    assert_eq!(here(&store, "b", "a.txt"), "a (2).txt");
    assert_eq!(here(&store, "b", "b.txt"), "b.txt");
    assert_eq!(here(&store, "d", "a.txt"), "a.txt");
    // One that cannot be is refused with all of them, and the old ones stay.
    let wrong = GivenName {
        here: "a.txt".to_owned(),
        ..b.clone()
    };
    assert!(store.set_given_names(root, &[wrong]).is_err());
    assert_eq!(store.given_names(root).unwrap().len(), 2);
    store
        .set_given_names(root, std::slice::from_ref(&c))
        .unwrap();
    assert_eq!(store.given_names(root).unwrap(), std::slice::from_ref(&c));
    // One alone, new and in the place of what it had.
    store.set_given_name(root, &b).unwrap();
    let other = GivenName {
        here: "b (2).txt".to_owned(),
        there: "b.txt".to_owned(),
        ..c
    };
    store.set_given_name(root, &other).unwrap();
    assert_eq!(store.given_names(root).unwrap(), [b, other]);
}
