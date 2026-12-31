#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use super::*;
use crate::{
    testing::{link, place, resolved},
    tree::stored::Amount,
};

fn names(names: &[&str]) -> Vec<OsString> {
    names.iter().map(OsString::from).collect()
}

/// `path` as a call brings it.
fn sent(path: &Path) -> Vec<u8> {
    path.to_str().unwrap().as_bytes().to_vec()
}

#[test]
fn a_path_is_in_a_folder_only_name_by_name() {
    let root = PathBuf::from(place("/home/ada/OneDrive"));
    let of = |path: &str| below(&root, Path::new(&place(path)));
    assert_eq!(
        of("/home/ada/OneDrive"),
        Some(Vec::new()),
        "the whole of it"
    );
    assert_eq!(
        of("/home/ada/OneDrive/Work/a.txt"),
        Some(names(&["Work", "a.txt"]))
    );
    // A folder above it is not "everything below".
    for path in [
        "/",
        "/home/ada",
        "/home/ada/OneDrive2",
        "/home/ada/OneDrive 2/a.txt",
        "/etc",
    ] {
        assert_eq!(of(path), None, "{path}");
    }
    assert_eq!(of("/home/ada/OneDrive/../x"), None);
}

#[test]
fn the_drives_slash_is_the_whole_drive() {
    assert_eq!(on_the_drive(b"/"), names(&[]));
    assert_eq!(on_the_drive(b"/Work/a b.txt"), names(&["Work", "a b.txt"]));
}

#[test]
fn paths_are_sorted_by_the_folder_they_are_in_also_through_a_link() {
    let dir = tempfile::tempdir().unwrap();
    let top = resolved(dir.path());
    let (one, two) = (top.join("one"), top.join("two"));
    std::fs::create_dir_all(one.join("Work")).unwrap();
    std::fs::create_dir(&two).unwrap();
    link(&one, &top.join("link"));
    // A link in the folder is itself what is named, not what it leads to.
    link(&two, &one.join("out"));
    let roots = [("1".to_owned(), one.clone()), ("2".to_owned(), two.clone())];
    let paths = [
        one.join("Work"),
        top.join("link").join("Work"),
        two.join("gone.txt"),
        top.clone(),
        one.join("out"),
        top.join("nowhere/x"),
    ];
    let paths: Vec<_> = paths.iter().map(|path| sent(path)).collect();
    let sorted = sort(&roots, &paths);
    let work = names(&["Work"]);
    assert_eq!(
        sorted.of["1"].paths,
        [(0, work.clone()), (1, work), (4, names(&["out"]))]
    );
    assert_eq!(sorted.of["2"].paths, [(2, names(&["gone.txt"]))]);
    let outside: Vec<u32> = sorted.outside.iter().map(|path| path.index).collect();
    assert_eq!(outside, [3, 5]);
}

fn taken(index: u32, path: &str, online: u64) -> (u32, String, Synced) {
    let synced = Synced {
        id: ItemId::new(&format!("ID{index}")).unwrap(),
        is_kept: false,
        covered_by: None,
        amount: Amount {
            online,
            online_files: 1,
            ..Amount::default()
        },
    };
    (index, path.to_owned(), synced)
}

#[test]
fn what_is_named_with_its_folder_is_counted_once() {
    let mut chosen = Chosen {
        taken: vec![
            taken(0, "Work/a.txt", 5),
            taken(1, "Work", 100),
            taken(2, "Work 2", 7),
            taken(3, "Work", 100),
        ],
        refused: Vec::new(),
    };
    assert_eq!(chosen.missing_bytes(), Some(107));
    chosen.taken[2].2.amount.unsized_files = true;
    assert_eq!(chosen.missing_bytes(), None, "an unknown size is not 0");
    // Everything, and something in it.
    chosen.taken = vec![taken(0, "b", 1), taken(1, "", 50)];
    assert_eq!(chosen.missing_bytes(), Some(50));
}

#[test]
fn one_answer_says_what_could_not_be_done() {
    let one = |result, index| answer(result, vec![refusal(index, PathRefusal::NotFound)]);
    let outside = vec![refusal(1, PathRefusal::Outside)];
    let all = joined(
        vec![one(FilesResult::Ok, 4), one(FilesResult::NoSpace, 0)],
        outside.clone(),
    );
    assert_eq!(all.result, FilesResult::NoSpace);
    let refused: Vec<u32> = all.refused.iter().map(|path| path.index).collect();
    assert_eq!((refused, all.refused_count), (vec![0, 1, 4], 3));
    assert_eq!(joined(Vec::new(), outside).result, FilesResult::Refused);
    // No more than are told, and all are counted.
    let many = (0..)
        .take(TOLD_MAX + 5)
        .map(|index| refusal(index, PathRefusal::NotSynced));
    let all = joined(vec![answer(FilesResult::Ok, many.collect())], Vec::new());
    assert_eq!(all.refused.len(), TOLD_MAX);
    assert_eq!(all.refused_count, TOLD_MAX as u64 + 5);
}

#[test]
fn a_freeing_that_is_dropped_says_so() {
    let (freeing, is) = Freeing::new();
    drop(freeing);
    assert_eq!(is.borrow().result, FreedUpResult::Cancelled);
    let (freeing, is) = Freeing::new();
    freeing.is(FreedUp::new(FreedUpResult::UnderWay));
    drop(freeing);
    assert_eq!(is.borrow().result, FreedUpResult::Unreachable);
    let (freeing, is) = Freeing::new();
    freeing.is(FreedUp::new(FreedUpResult::Done));
    drop(freeing);
    assert_eq!(is.borrow().result, FreedUpResult::Done);
}

#[test]
fn freeings_are_their_callers_and_the_oldest_that_ended_goes_first() {
    let caller = |n: u32| OwnedUniqueName::try_from(format!(":1.{n}")).unwrap();
    let freeings = Freeings::default();
    let (waits, is) = Freeing::new();
    freeings.remember("first".to_owned(), caller(1), is);
    for n in 0..REMEMBERED {
        let (_, is) = Freeing::new();
        freeings.remember(format!("n{n}"), caller(1), is);
    }
    let of = |id: &str, n| freeings.of(id, &caller(n)).map(|freed| freed.result);
    assert_eq!(of("first", 1), Some(FreedUpResult::Waiting));
    assert_eq!(of("first", 2), None);
    assert_eq!(of("n0", 1), None);
    assert_eq!(of("n1", 1), Some(FreedUpResult::Cancelled));
    drop(waits);
}

/// Of the files the database has as online only, those whose content is on the disk are here, as the disk has them.
#[test]
fn only_what_the_disk_has_came_down() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("here.txt"), b"alpha").unwrap();
    std::fs::write(dir.path().join("empty.txt"), b"").unwrap();
    std::fs::create_dir(dir.path().join("folder")).unwrap();
    let file = |path: &str| FileHere {
        id: ItemId::new(path).unwrap(),
        path: PathBuf::from(path),
        bytes: 0,
        size: Some(11),
        is_kept: false,
        is_same: None,
        was: LocalState {
            identity: asya_drive_state::LocalIdentity {
                fs_id: 1,
                inode: 1,
                birth: None,
            },
            size: 0,
            mtime: Timestamp { sec: 0, nsec: 0 },
        },
        is_online: true,
    };
    let here = came_down(dir.path(), file("here.txt")).unwrap();
    assert_eq!((here.bytes, here.is_same), (5, Some(true)));
    // Nobody takes it for one that was changed since.
    assert!(is_as_synced(&dir.path().join("here.txt"), &here.was));
    for path in ["empty.txt", "folder", "nothing.txt"] {
        assert_eq!(came_down(dir.path(), file(path)), None, "{path}");
    }
    // Only what is not here is still to come, and one whose size is not known makes the sum unknown.
    let missing = |files: Vec<FileHere>| missing_of(dir.path(), files);
    assert_eq!(missing(vec![file("here.txt")]), Some(0));
    assert_eq!(
        missing(vec![
            file("here.txt"),
            file("nothing.txt"),
            file("gone.txt")
        ]),
        Some(22)
    );
    let unsized_file = |path| FileHere {
        size: None,
        ..file(path)
    };
    assert_eq!(missing(vec![unsized_file("here.txt")]), Some(0));
    assert_eq!(
        missing(vec![file("nothing.txt"), unsized_file("gone.txt")]),
        None
    );
    let written_down = FileHere {
        is_online: false,
        ..file("nothing.txt")
    };
    assert_eq!(missing(vec![written_down]), Some(0));
}

/// The calls, with an account whose files are in a storage folder.
#[cfg(target_os = "linux")]
mod on_linux {
    use asya_drive_ipc::types::ChangeStep;

    use super::*;
    use crate::on_demand::tests::{World, id_of};

    const FILES: &[(&str, &[u8])] = &[
        ("a.txt", b"alpha"),
        ("Work/b.txt", b"beta beta"),
        ("Work/c.txt", b"gamma"),
    ];

    fn me() -> OwnedUniqueName {
        OwnedUniqueName::try_from(":1.7").unwrap()
    }

    fn on_drive(world: &World, paths: &[&str]) -> NamedFiles {
        NamedFiles {
            account: Some(world.id.clone()),
            are: PathsAre::Drive,
            paths: paths.iter().map(|path| path.as_bytes().to_vec()).collect(),
        }
    }

    fn here(paths: &[PathBuf]) -> NamedFiles {
        NamedFiles {
            account: None,
            are: PathsAre::Local,
            paths: paths.iter().map(|path| sent(path)).collect(),
        }
    }

    async fn keep(world: &World, files: NamedFiles, kept: bool, grace: u32) -> FilesAnswer {
        let running = world.running();
        let kept = running.set_always_kept(me(), files, kept, grace, TellBy::Answer);
        kept.await.unwrap()
    }

    async fn free(world: &World, files: NamedFiles, grace: u32) -> FilesAnswer {
        let running = world.running();
        let freed = running.free_up_space(me(), files, grace, TellBy::Answer);
        freed.await.unwrap()
    }

    fn reasons(answer: &FilesAnswer) -> Vec<(u32, PathRefusal)> {
        let refused = answer.refused.iter();
        refused.map(|path| (path.index, path.reason)).collect()
    }

    async fn wished(world: &World, path: &str, wish: Wish) -> bool {
        let ids = vec![id_of(path)];
        let wished = world.tree.is_wished(world.drive.clone(), ids, wish).await;
        wished.unwrap()
    }

    /// Waits for the end of the freeing `answer` began.
    async fn end_of(world: &World, answer: &FilesAnswer) -> FreedUp {
        let id = answer.change.as_deref().unwrap();
        let wait = async {
            loop {
                let freed = world.running().freed_up(&me(), &world.id, id).unwrap();
                if !matches!(
                    freed.result,
                    FreedUpResult::Waiting | FreedUpResult::UnderWay
                ) {
                    return freed;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(60), wait)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn what_is_always_kept_is_listed_and_covers_what_is_in_it() {
        let world = World::stored(FILES).await;
        world.set_online("Work/b.txt", true).await;
        let place = world.place();
        let answer = keep(
            &world,
            here(&[
                place.join("Work"),
                world.home.clone(),
                place.join("nothing.txt"),
            ]),
            true,
            0,
        )
        .await;
        // The account is paused: it is written down, and done later.
        assert_eq!((answer.result, answer.bytes), (FilesResult::Later, Some(9)));
        let expected = [(1, PathRefusal::Outside), (2, PathRefusal::NotFound)];
        assert_eq!(reasons(&answer), expected);
        assert!(wished(&world, "Work", Wish::Keep).await);
        assert!(!wished(&world, "root", Wish::Keep).await);

        let answer = keep(&world, on_drive(&world, &["/Work/c.txt"]), true, 0).await;
        assert_eq!(answer.result, FilesResult::Refused);
        assert_eq!(answer.refused[0].covered_by.as_deref(), Some("Work"));
        let page = world
            .running()
            .list_always_kept(&world.id, None, 10)
            .await
            .unwrap();
        assert!(!page.more);
        let [kept] = &page.kept[..] else {
            panic!("{page:?}");
        };
        assert_eq!((kept.path.as_str(), kept.folder), ("Work", true));
        assert_eq!((kept.bytes, kept.left_bytes), (Some(14), Some(9)));
        assert_eq!(kept.waits_for, Some(FilesWait::Paused));
        let next = world
            .running()
            .list_always_kept(&world.id, Some("Work"), 10)
            .await;
        assert_eq!(next.unwrap().kept, []);

        // Not freed: neither it, nor what is in it.
        let answer = free(&world, on_drive(&world, &["/Work", "/Work/c.txt"]), 0).await;
        let expected = [(0, PathRefusal::AlwaysKept), (1, PathRefusal::CoveredBy)];
        assert_eq!(reasons(&answer), expected);
        world.end().await;
    }

    #[tokio::test]
    async fn keeping_it_no_longer_can_be_taken_back() {
        let world = World::stored(FILES).await;
        let work = || on_drive(&world, &["/Work"]);
        assert_eq!(keep(&world, work(), true, 0).await.result, FilesResult::Ok);
        let answer = keep(&world, work(), false, 600).await;
        assert_eq!(answer.result, FilesResult::Waiting);
        let change = answer.change.unwrap();
        let running = world.running();
        assert!(wished(&world, "Work", Wish::Keep).await);
        running
            .pending_change(&me(), &change, ChangeStep::Cancel)
            .await
            .unwrap();
        assert!(wished(&world, "Work", Wish::Keep).await);
        // Keeping it again is a newer word than one that waits.
        let change = keep(&world, work(), false, 600).await.change.unwrap();
        keep(&world, work(), true, 0).await;
        let late = running
            .pending_change(&me(), &change, ChangeStep::Commit)
            .await;
        assert!(
            matches!(late, Err(DaemonError::UnknownChange(_))),
            "{late:?}"
        );
        assert!(wished(&world, "Work", Wish::Keep).await);
        assert_eq!(keep(&world, work(), false, 0).await.result, FilesResult::Ok);
        assert!(!wished(&world, "Work", Wish::Keep).await);
        world.end().await;
    }

    #[tokio::test]
    async fn freeing_says_what_was_freed_and_why_the_rest_stayed() {
        let world = World::stored(FILES).await;
        world.pretend_engine();
        keep(&world, on_drive(&world, &["/Work/c.txt"]), true, 0).await;
        std::fs::write(world.hidden().join("Work/b.txt"), b"changed since").unwrap();
        let answer = free(&world, on_drive(&world, &["/"]), 0).await;
        assert_eq!((answer.result, answer.bytes), (FilesResult::Ok, Some(14)));
        assert!(wished(&world, "root", Wish::Free).await);
        // What the engine does.
        world.set_online("a.txt", true).await;
        let ended = world
            .tree
            .end_wish(world.drive.clone(), vec![id_of("root")], Wish::Free);
        ended.await.unwrap();
        let freed = end_of(&world, &answer).await;
        assert_eq!(freed.result, FreedUpResult::Done);
        assert_eq!((freed.freed_bytes, freed.stayed), (5, 2));
        let mut stayed: Vec<_> = (freed.files.iter())
            .map(|file| (file.path.as_str(), file.reason))
            .collect();
        stayed.sort_unstable_by_key(|(path, _)| *path);
        let expected = [
            ("Work/b.txt", StayedReason::NotUploaded),
            ("Work/c.txt", StayedReason::AlwaysKept),
        ];
        assert_eq!(stayed, expected);
        // Nobody else follows it.
        let other = OwnedUniqueName::try_from(":1.8").unwrap();
        let id = answer.change.as_deref().unwrap();
        assert!(world.running().freed_up(&other, &world.id, id).is_err());
        world.end().await;
    }

    /// A program opened it a moment ago, and the engine did not write down yet that it is here. To say that its space is
    /// free would be wrong: the engine is asked, and says when it is.
    #[tokio::test]
    async fn a_file_that_just_came_down_is_freed_too() {
        let world = World::stored(FILES).await;
        world.pretend_engine();
        world.set_online("a.txt", true).await;
        let answer = free(&world, on_drive(&world, &["/a.txt"]), 0).await;
        assert_eq!((answer.result, answer.bytes), (FilesResult::Ok, Some(5)));
        assert!(wished(&world, "a.txt", Wish::Free).await);
        std::fs::write(world.hidden().join("a.txt"), b"").unwrap();
        let ended = world
            .tree
            .end_wish(world.drive.clone(), vec![id_of("a.txt")], Wish::Free);
        ended.await.unwrap();
        let freed = end_of(&world, &answer).await;
        assert_eq!(freed.result, FreedUpResult::Done);
        assert_eq!((freed.freed_bytes, freed.stayed), (5, 0));

        // Now it is online only, and nothing is to be done.
        let answer = free(&world, on_drive(&world, &["/a.txt"]), 0).await;
        assert_eq!((answer.result, answer.bytes), (FilesResult::Ok, Some(0)));
        assert!(!wished(&world, "a.txt", Wish::Free).await);
        world.end().await;
    }

    /// Freed at a time nobody expects would be a surprise: it is not written down.
    #[tokio::test]
    async fn nothing_is_freed_later_when_the_drive_cannot_be_asked_now() {
        let world = World::stored(FILES).await;
        let answer = free(&world, on_drive(&world, &["/a.txt"]), 0).await;
        assert_eq!(
            end_of(&world, &answer).await.result,
            FreedUpResult::Unreachable
        );
        assert!(!wished(&world, "a.txt", Wish::Free).await);
        // It goes offline in the middle of it.
        world.pretend_engine();
        let answer = free(&world, on_drive(&world, &["/a.txt"]), 0).await;
        assert!(wished(&world, "a.txt", Wish::Free).await);
        world.change(|live| live.record.paused = true);
        assert_eq!(
            end_of(&world, &answer).await.result,
            FreedUpResult::Unreachable
        );
        assert!(!wished(&world, "a.txt", Wish::Free).await);
        world.end().await;
    }

    #[tokio::test]
    async fn a_freeing_that_waits_is_taken_back() {
        let world = World::stored(FILES).await;
        world.pretend_engine();
        let all = NamedFiles {
            paths: Vec::new(),
            ..on_drive(&world, &[])
        };
        let answer = free(&world, all, 600).await;
        assert_eq!(
            (answer.result, answer.bytes),
            (FilesResult::Waiting, Some(19))
        );
        let change = answer.change.clone().unwrap();
        let running = world.running();
        running
            .pending_change(&me(), &change, ChangeStep::Cancel)
            .await
            .unwrap();
        assert_eq!(
            end_of(&world, &answer).await.result,
            FreedUpResult::Cancelled
        );
        assert!(!wished(&world, "root", Wish::Free).await);
        world.end().await;
    }

    #[tokio::test]
    async fn how_the_files_are_kept_is_told_and_changed() {
        let world = World::new(FILES).await;
        let running = world.running();
        let files = running.files_here(&world.id).await.unwrap();
        assert_eq!(
            (files.files, files.changing_to),
            (FilesMode::Everything, None)
        );
        assert_eq!(files.here_bytes, Some(19));
        assert_eq!(
            files.freeable_bytes, None,
            "nothing is freed of ordinary files"
        );
        // Nothing to keep or free yet.
        let kept = keep(&world, on_drive(&world, &["/Work"]), true, 0).await;
        assert_eq!(kept.result, FilesResult::EverythingHere);

        let change = |files, free_up| running.change_files(&world.id, files, free_up);
        world.fake.asked().possible = Some(WhenOpened {
            programs: Some(vec!["LibreOffice".to_owned()]),
            ..WhenOpened::new(WhenOpenedResult::FolderInUse)
        });
        let answer = change(FilesMode::WhenOpened, false).await.unwrap();
        assert_eq!(answer.result, ChangeFilesResult::InUse);
        assert_eq!(answer.programs, Some(vec!["LibreOffice".to_owned()]));
        world.fake.asked().possible = Some(WhenOpened::new(WhenOpenedResult::NoFuse));
        let answer = change(FilesMode::WhenOpened, false).await.unwrap();
        assert_eq!(answer.result, ChangeFilesResult::NotPossible);
        assert!(!world.folder().when_opened);
        world.fake.asked().possible = None;
        let answer = change(FilesMode::WhenOpened, false).await.unwrap();
        assert_eq!(answer.result, ChangeFilesResult::Ok);
        assert!(world.folder().when_opened);
        let files = running.files_here(&world.id).await.unwrap();
        assert_eq!(files.changing_to, Some(FilesMode::WhenOpened));
        world.host();
        world
            .until("it is stored", |live| {
                let folder = live.record.folder.as_ref().unwrap();
                folder.is_stored() && live.sync.shelf.shows(folder)
            })
            .await;

        world.set_online("Work/b.txt", true).await;
        let files = running.files_here(&world.id).await.unwrap();
        assert_eq!(
            (files.files, files.changing_to),
            (FilesMode::WhenOpened, None)
        );
        assert_eq!((files.here_bytes, files.online_bytes), (Some(10), Some(9)));
        assert_eq!(
            (files.online_files, files.freeable_bytes),
            (Some(1), Some(10))
        );
        assert_eq!(files.left_bytes, None);
        // Everything is to be here: what is not comes first, and the folder stays as it is until then.
        assert_eq!(
            change(FilesMode::Everything, false).await.unwrap().result,
            ChangeFilesResult::Ok
        );
        let files = running.files_here(&world.id).await.unwrap();
        assert_eq!(files.changing_to, Some(FilesMode::Everything));
        assert_eq!(
            (files.left_bytes, files.waits_for),
            (Some(9), Some(FilesWait::Paused))
        );
        assert_eq!(files.remaining_files, None, "it has not tried yet");
        assert!(world.folder().is_stored());
        // And that is stopped, with the space freed in the same word.
        assert_eq!(
            change(FilesMode::WhenOpened, true).await.unwrap().result,
            ChangeFilesResult::Ok
        );
        let folder = world.folder();
        assert!(folder.when_opened && folder.free_up && folder.is_stored());
        world.end().await;
    }

    #[tokio::test]
    async fn a_file_manager_is_told_at_once_and_the_user_later() {
        let world = World::stored(FILES).await;
        let running = world.running();
        let told = running.download_now(
            me(),
            here(std::slice::from_ref(&world.home)),
            TellBy::Notification,
        );
        let told = told.await.unwrap();
        assert_eq!(
            (told.result, reasons(&told)),
            (FilesResult::Refused, vec![(0, PathRefusal::Outside)])
        );
        world.set_online("a.txt", true).await;
        let files = here(&[world.place().join("a.txt")]);
        let told = running
            .download_now(me(), files, TellBy::Notification)
            .await
            .unwrap();
        assert_eq!(told.result, FilesResult::Taken);
        world
            .until("it is told", |live| {
                live.synced
                    .news
                    .as_ref()
                    .is_some_and(|news| news.what == Told::Later(Some(FilesWait::Paused)))
            })
            .await;
        assert!(wished(&world, "a.txt", Wish::Fetch).await);
        let files = here(&[world.place().join("a.txt")]);
        let told = running
            .free_up_space(me(), files, 0, TellBy::Notification)
            .await
            .unwrap();
        assert_eq!(told.result, FilesResult::Taken);
        world
            .until("it is told too", |live| {
                live.synced
                    .news
                    .as_ref()
                    .is_some_and(|news| news.what == Told::Unreachable(Some(FilesWait::Paused)))
            })
            .await;
        world.end().await;
    }

    /// A thousand changes in a moment are one or two signals, and the last one is not lost.
    #[tokio::test]
    async fn changes_are_told_at_most_once_a_second() {
        let mut world = World::new(FILES).await;
        for _ in 0..1000 {
            shelf::changed(&world.shared, &world.id, &world.sync);
        }
        let count = |world: &mut World| {
            let mut count = 0;
            while let Ok(event) = world.events.try_recv() {
                count += usize::from(matches!(event, Event::FilesHereChanged(_)));
            }
            count
        };
        assert_eq!(count(&mut world), 1);
        let last = tokio::time::timeout(Duration::from_secs(30), async {
            while !matches!(world.events.recv().await, Some(Event::FilesHereChanged(_))) {}
        });
        last.await.unwrap();
        assert_eq!(count(&mut world), 0);
        world.end().await;
    }
}

#[test]
fn what_is_always_kept_is_not_freed_by_the_systems_file_manager() {
    let synced = |index, change: fn(&mut Synced)| {
        let mut synced = taken(index, "x", 0).2;
        change(&mut synced);
        Named::Synced(Box::new(synced))
    };
    let named = vec![
        synced(1, |_| {}),
        synced(2, |synced| synced.is_kept = true),
        synced(3, |synced| synced.covered_by = Some(PathBuf::from("Work"))),
        Named::NotSynced,
        Named::Nothing,
    ];
    assert_eq!(freeable(named), [ItemId::new("ID1").unwrap()]);
}
