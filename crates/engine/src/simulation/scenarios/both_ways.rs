//! The same with changes that go both ways.

use super::{googles::crash_at, *};
use crate::{
    UploadProblem, Way,
    view::{Done, State, Whose},
};

pub(super) fn both_ways(seed: u64) -> World {
    let mut world = World::new(seed);
    world.two_way = true;
    world
}

/// The id of what the drive has at `path`.
fn there(world: &World, path: &str) -> Option<String> {
    let cloud = world.fake.cloud();
    let mut ids = cloud.nodes.keys();
    ids.find(|id| cloud.path(id) == Path::new(path)).cloned()
}

pub(super) fn read_there(world: &World, path: &str) -> Option<usize> {
    world.fake.cloud().map().get(Path::new(path)).copied()?
}

/// At the first step `at` from now, somebody writes `number` into the file `path` here.
fn write_at(world: &World, at: &'static str, path: &str, number: usize) {
    let path = world.path(path);
    let before = number_of(&fs::read(&path).unwrap());
    let mut user = world.user.borrow_mut();
    user.own.insert(number);
    user.edited(before, number);
    let mut is_done = false;
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == at && !is_done {
            is_done = true;
            fs::write(&path, content(number)).unwrap();
        }
        Ok(())
    })));
}

#[test]
fn what_is_done_here_is_done_there() {
    let mut world = both_ways(68);
    let (edited, _) = world.put(ROOT, "edited");
    world.put(ROOT, "deleted");
    let (moved, stays) = world.put(ROOT, "moved");
    world.sync();
    let mine = world.write("edited");
    world.delete("deleted");
    fs::create_dir(world.path("new")).unwrap();
    let fresh = world.write("new/fresh");
    fs::rename(world.path("moved"), world.path("new/name")).unwrap();
    let worker = world.sync();
    world.agree().unwrap();
    world.check().unwrap();
    assert_eq!(read_there(&world, "edited"), Some(mine));
    assert_eq!(read_there(&world, "new/fresh"), Some(fresh));
    assert_eq!(read_there(&world, "new/name"), Some(stays));
    // They are the same items.
    assert_eq!(there(&world, "edited"), Some(edited));
    assert_eq!(there(&world, "new/name"), Some(moved));
    assert_eq!(world.fake.cloud().uploads, 2, "nothing is sent twice");
    let done: Vec<&Done> = worker.view.activity.iter().map(|one| &one.what).collect();
    for what in [
        Done::UpdatedThere,
        Done::Uploaded,
        Done::FolderMadeThere,
        Done::MovedThere("moved".into()),
        Done::Recycled,
    ] {
        assert!(done.contains(&&what), "{what:?} is not in {done:?}");
    }
    assert!(worker.view.issues.is_empty());
    assert_eq!((worker.view.changes, worker.view.queued_up), (0, 0));
    assert!(world.trashed().is_empty());
}

#[test]
fn an_answer_that_never_came_makes_no_second_item() {
    let changes: [fn(&World); 5] = [
        |world| {
            world.write("new");
        },
        |world| {
            world.write("a");
        },
        |world| fs::create_dir(world.path("folder")).unwrap(),
        |world| fs::rename(world.path("a"), world.path("c")).unwrap(),
        |world| world.delete("a"),
    ];
    for (n, change) in changes.into_iter().enumerate() {
        for is_told in [false, true] {
            for ends in [false, true] {
                let mut world = both_ways(69);
                world.put(ROOT, "a");
                world.put(ROOT, "b");
                let mut worker = world.sync();
                change(&world);
                world.fake.cloud().moods = vec![Mood::Unheard];
                assert_eq!(worker.cycle(), Err(Halt::Drive(DriveError::Offline)), "{n}");
                let done = world.fake.cloud().map();
                assert_eq!(done, world.map(), "{n}: it was done");
                if ends {
                    drop(worker);
                    world.restart();
                    worker = world.worker();
                }
                if !is_told {
                    // The change feed has not told of it: the drive is asked for the same again.
                    worker.cycle().unwrap();
                    assert_eq!(world.fake.cloud().map(), done, "{n}");
                }
                world.sync_with(&mut worker);
                world.agree().unwrap();
                assert_eq!(world.fake.cloud().map(), done, "{n}");
                assert!(world.fake.cloud().uploads <= 1);
                assert!(worker.view.issues.is_empty());
            }
        }
    }
}

#[test]
fn an_upload_goes_on_after_the_program_ended() {
    let mut world = both_ways(70);
    world.put(ROOT, "a");
    world.sync();
    world.user.borrow_mut().contents = 13;
    let number = world.write("long");
    world.fake.cloud().moods = vec![Mood::Breaks];
    let mut worker = world.worker();
    assert_eq!(worker.cycle(), Err(Halt::Drive(DriveError::Offline)));
    let kept = || world.database.store().uploads(world.root).unwrap().len();
    assert_eq!(kept(), 1);
    drop(worker);
    world.restart();
    world.sync();
    assert_eq!(read_there(&world, "long"), Some(number));
    let cloud = world.fake.cloud();
    assert_eq!((cloud.sessions.len(), cloud.resumed), (1, 1));
    drop(cloud);
    assert_eq!(
        world.database.store().uploads(world.root).unwrap(),
        [] as [String; 0]
    );
}

#[test]
fn an_upload_nobody_wants_any_more_is_forgotten() {
    let mut world = both_ways(71);
    world.put(ROOT, "a");
    world.sync();
    world.write("new");
    world.fake.cloud().moods = vec![Mood::Breaks];
    let mut worker = world.worker();
    worker.cycle().unwrap_err();
    world.delete("new");
    world.sync_with(&mut worker);
    // The session at once: it is a secret. The rest once nothing can be on its way there any more.
    let kept = |world: &World| {
        let store = world.database.store();
        let names = store.uploads(world.root).unwrap();
        let texts = names.iter().map(|name| store.upload(world.root, name));
        texts.map(|text| text.unwrap().unwrap()).collect::<Vec<_>>()
    };
    let left = kept(&world);
    assert!(left.len() == 1 && !left[0].contains("session 0"));
    *world.now.lock().unwrap() += 3601;
    world.sync_with(&mut worker);
    assert_eq!(kept(&world), [] as [String; 0]);
    assert_eq!(world.fake.cloud().nodes.len(), 1);
}

/// How the program goes on after a change whose answer nobody heard.
#[derive(Debug, Clone, Copy, PartialEq)]
enum After {
    /// The connection was lost: the cycle ended, and its round.
    GoesOn,
    /// The same, and then the program ended.
    Ends,
    /// The program was killed as soon as the drive had made it.
    Crashes,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Act {
    Rename,
    Delete,
    Edit,
}

/// What the drive made and nobody heard of is that here too, whatever the user does with it before
/// anybody knows.
#[test]
fn what_nobody_heard_of_stays_one_item_when_the_user_goes_on() {
    for act in [Act::Rename, Act::Delete, Act::Edit] {
        for after in [After::GoesOn, After::Ends, After::Crashes] {
            for case in 0..8 {
                nobody_heard_of(act, after, (case & 1 > 0, case & 2 > 0, case & 4 > 0));
            }
        }
    }
}

fn nobody_heard_of(act: Act, after: After, (is_folder, is_told, takes_ids): (bool, bool, bool)) {
    let what =
        format!("{act:?}, {after:?}, folder {is_folder}, told {is_told}, takes ids {takes_ids}");
    let mut world = both_ways(94);
    world.fake.cloud().takes_ids = takes_ids;
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    // Small files need no session, and leave none.
    world.fake.cloud().sessionless = true;
    if is_folder {
        fs::create_dir(world.path("new")).unwrap();
    } else {
        world.write("new");
    }
    if after == After::Crashes {
        quiet_crashes();
        let crash = "the drive did it";
        at_step(crash, 1, move || resume_unwind(Box::new(Crashed(crash))));
        assert!(catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err());
        unhook();
    } else {
        world.fake.cloud().moods = vec![Mood::Unheard];
        worker.cycle().unwrap_err();
    }
    let id = there(&world, "new").unwrap();
    match act {
        Act::Rename => fs::rename(world.path("new"), world.path("renamed")).unwrap(),
        Act::Delete => world.delete("new"),
        Act::Edit if is_folder => {
            world.write("new/inside");
        }
        Act::Edit => {
            world.write("new");
        }
    }
    if after != After::GoesOn {
        drop(worker);
        world.restart();
        worker = world.worker();
    }
    if !is_told {
        worker.cycle().unwrap();
    }
    world.sync_with(&mut worker);
    world.agree().unwrap();
    world.check().unwrap();
    let kept = world.database.store().uploads(world.root).unwrap();
    assert!(kept.is_empty(), "{what}");
    assert!(worker.view.issues.is_empty(), "{what}");
    let name = if act == Act::Rename { "renamed" } else { "new" };
    if act == Act::Delete && after != After::Crashes {
        // The round had ended, so it is a deletion as any other.
        assert_eq!(there(&world, name), None, "{what}");
        assert_eq!(world.fake.cloud().gone.last().unwrap().id, id, "{what}");
    } else {
        // What is missing after a crash comes again, once, and can be deleted then.
        assert_eq!(there(&world, name), Some(id), "{what}");
        let inside = usize::from(is_folder && act == Act::Edit);
        assert_eq!(world.fake.cloud().nodes.len(), 2 + inside, "{what}");
        world.delete(name);
        world.sync_with(&mut worker);
    }
    assert_eq!(world.fake.cloud().nodes.len(), 1, "{what}");
}

/// With an id of its own a new item is known again also when somebody renamed it there meanwhile.
#[test]
fn what_has_an_id_of_ours_is_found_wherever_it_is() {
    for is_folder in [false, true] {
        let mut world = both_ways(108);
        world.fake.cloud().takes_ids = true;
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        if is_folder {
            fs::create_dir(world.path("new")).unwrap();
        } else {
            world.write("new");
        }
        world.fake.cloud().moods = vec![Mood::Unheard];
        worker.cycle().unwrap_err();
        let id = there(&world, "new").unwrap();
        world.fake.cloud().relocate(&id, ROOT, "theirs");
        // The feed says nothing yet: the drive is asked.
        worker.cycle().unwrap();
        world.sync_with(&mut worker);
        world.agree().unwrap();
        assert_eq!(there(&world, "theirs"), Some(id));
        assert_eq!(world.names(), ["keep", "theirs"]);
        assert_eq!(world.fake.cloud().nodes.len(), 2);
    }
}

#[test]
fn an_id_is_written_down_before_it_is_used_and_used_again() {
    let mut world = both_ways(109);
    world.fake.cloud().takes_ids = true;
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.write("new");
    world.fake.cloud().moods = vec![Mood::Offline];
    worker.cycle().unwrap_err();
    let names = world.database.store().uploads(world.root).unwrap();
    let text = world.database.store().upload(world.root, &names[0]);
    assert!(text.unwrap().unwrap().contains("own1"));
    // Also for another content: the request that seemed lost may still arrive.
    world.write("new");
    world.sync_with(&mut worker);
    assert_eq!(there(&world, "new").as_deref(), Some("own1"));
    assert_eq!(world.fake.cloud().given, 1);
}

#[test]
fn an_id_that_something_had_is_not_used_a_third_time() {
    for is_folder in [false, true] {
        let mut world = both_ways(110);
        world.fake.cloud().takes_ids = true;
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        if is_folder {
            fs::create_dir(world.path("new")).unwrap();
        } else {
            world.write("new");
        }
        world.fake.cloud().moods = vec![Mood::Unheard];
        worker.cycle().unwrap_err();
        // Somebody deletes it there before anybody here knows of it.
        let id = there(&world, "new").unwrap();
        world.fake.cloud().remove(&id);
        world.sync_with(&mut worker);
        world.agree().unwrap();
        assert_eq!(there(&world, "new").as_deref(), Some("own2"));
        assert!(worker.view.issues.is_empty());
    }
}

/// A personal drive tells of a deleted folder and not of what was in it. The file that was moved into it
/// just before is edited here, and must not wait for good for a word that never comes.
#[test]
fn an_edit_of_a_file_that_was_deleted_without_a_word_is_uploaded_again() {
    let mut world = both_ways(149);
    let (id, _) = world.put(ROOT, "a");
    let folder = world.fake.cloud().add(ROOT, "folder", None);
    let mut worker = world.sync();
    let mine = world.write("a");
    fs::rename(world.path("a"), world.path("mine")).unwrap();
    {
        let mut cloud = world.fake.cloud();
        cloud.relocate(&id, &folder, "a");
        cloud.remove(&folder);
    }
    world.sync_with(&mut worker);
    assert_eq!(there(&world, "mine"), None, "the feed still has its time");
    *world.now.lock().unwrap() += 301;
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    assert_eq!(world.names(), ["mine"]);
    assert_eq!(world.read("mine"), Some(mine));
    assert!(there(&world, "mine").is_some_and(|now| now != id));
    world.agree().unwrap();
}

/// The same, and nobody touches the file here: once a week the drive is listed in full, also when the
/// program was started anew meanwhile.
#[test]
fn a_file_that_was_deleted_without_a_word_goes_within_a_week() {
    let mut world = both_ways(150);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    let folder = world.fake.cloud().add(ROOT, "folder", None);
    let mut worker = world.sync();
    {
        let mut cloud = world.fake.cloud();
        cloud.relocate(&id, &folder, "a");
        cloud.remove(&folder);
    }
    world.sync_with(&mut worker);
    let wanted = worker.view.feed_wanted;
    drop(worker);
    world.restart();
    *world.now.lock().unwrap() += crate::worker::LISTED_EVERY - 1;
    let mut worker = world.sync();
    assert_eq!(world.names(), ["a", "b"]);
    *world.now.lock().unwrap() += 1;
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["b"]);
    assert_eq!(world.trashed(), [number].into());
    // Not again before the next week is over.
    let listed = worker.view.feed_wanted;
    assert!(listed <= wanted + 1);
    *world.now.lock().unwrap() += crate::worker::LISTED_EVERY - 1;
    world.sync_with(&mut worker);
    assert_eq!(worker.view.feed_wanted, listed);
    world.agree().unwrap();
}

/// The drive's version is here and the user's still has a temporary name when a step fails; then the user
/// renames the drive's.
#[test]
fn both_versions_are_told_of_also_when_one_was_renamed_before_the_other_had_its_name() {
    let mut world = both_ways(152);
    world.write("e");
    world.put(ROOT, "e");
    let mut worker = world.worker();
    let mut failed = false;
    on_steps(move |what| {
        let fails = what == "write down a conflict" && !std::mem::replace(&mut failed, true);
        if fails { Err(EIO) } else { Ok(()) }
    });
    world.feed();
    let halted = (0..5).find_map(|_| worker.cycle().err());
    assert!(matches!(halted, Some(Halt::Database(_))), "{halted:?}");
    // Of another name it would be a new file, and "e" be downloaded once more beside it.
    fs::rename(world.path("e"), world.path("E")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 2, "{:?}", world.names());
    let pairs = world.database.store();
    let pairs = pairs.conflicts(world.root, None, usize::MAX).unwrap();
    assert_eq!(pairs.len(), 1);
    assert!(
        world
            .path(pairs[0].original.path.to_str().unwrap())
            .exists()
    );
    assert!(world.path(pairs[0].copy.path.to_str().unwrap()).exists());
}

/// The user renames what the drive may have made, and the drive does not say whether it did.
#[test]
fn what_may_be_there_already_is_not_made_again_under_a_new_name() {
    for is_folder in [false, true] {
        let mut world = both_ways(111);
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        world.fake.cloud().sessionless = true;
        if is_folder {
            fs::create_dir(world.path("new")).unwrap();
        } else {
            world.write("new");
        }
        world.fake.cloud().moods = vec![Mood::Unheard];
        worker.cycle().unwrap_err();
        let id = there(&world, "new").unwrap();
        fs::rename(world.path("new"), world.path("renamed")).unwrap();
        world.fake.cloud().moods = vec![Mood::Fails];
        worker.cycle().unwrap();
        assert_eq!(world.fake.cloud().nodes.len(), 2);
        let issue = &worker.view.issues[0];
        assert_eq!(
            (issue.group, issue.path.as_path()),
            (Group::TryLater, Path::new("renamed"))
        );
        // It says so the next time.
        worker.cycle().unwrap();
        world.sync_with(&mut worker);
        world.agree().unwrap();
        assert_eq!(there(&world, "renamed"), Some(id));
        assert_eq!(world.fake.cloud().nodes.len(), 2);
        assert!(worker.view.issues.is_empty());
    }
}

#[test]
fn the_drive_is_asked_again_when_the_feed_told_something_meanwhile() {
    let mut world = both_ways(112);
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.fake.cloud().sessionless = true;
    world.write("new");
    world.fake.cloud().moods = vec![Mood::Unheard];
    worker.cycle().unwrap_err();
    let id = there(&world, "new").unwrap();
    fs::rename(world.path("new"), world.path("renamed")).unwrap();
    let (pages, fake) = (Rc::clone(&world.pages), world.fake.clone());
    let (database, drive) = (Arc::clone(&world.database), world.drive);
    at_step(LISTING, 1, move || {
        pages.borrow_mut().feed(&database, drive, &fake, true);
    });
    worker.cycle().unwrap();
    unhook();
    assert_eq!(there(&world, "renamed"), Some(id));
    assert_eq!(world.fake.cloud().nodes.len(), 2);
    world.sync_with(&mut worker);
    world.agree().unwrap();
}

/// At the `n`th step `at` from now, `act`.
fn at_step(at: &'static str, n: usize, act: impl FnOnce() + 'static) {
    let (mut met, mut act) = (0, Some(act));
    crate::STEPS.set(Some(Box::new(move |what| {
        met += usize::from(what == at);
        if met == n
            && let Some(act) = act.take()
        {
            act();
        }
        Ok(())
    })));
}

#[test]
fn what_comes_into_a_folder_directly_before_it_goes_there_stays() {
    for is_edit in [false, true] {
        let mut world = both_ways(95);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (one, _) = world.put(&folder, "one");
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        world.delete("d");
        let number = world.user.borrow_mut().new_content();
        let fake = world.fake.clone();
        // The first look was before anything was written down.
        at_step(LISTING, 2, move || {
            if is_edit {
                fake.cloud().edit(&one, number);
            } else {
                fake.cloud().add(&folder, "new", Some(number));
            }
        });
        assert_eq!(worker.cycle(), Ok(Next::Waits));
        unhook();
        assert_eq!(world.fake.cloud().taken_away, [] as [(usize, &str); 0]);
        world.sync_with(&mut worker);
        world.agree().unwrap();
        world.check().unwrap();
        let name = if is_edit { "d/one" } else { "d/new" };
        assert_eq!(world.read(name), Some(number));
        assert!(worker.view.issues.is_empty());
    }
}

#[test]
fn what_is_put_back_here_directly_before_it_goes_there_stays() {
    let mut world = both_ways(96);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, number) = world.put(&folder, "one");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let (path, aside) = (world.path("d"), world.dir.path().join("aside"));
    fs::rename(&path, &aside).unwrap();
    at_step("look here once more", 1, move || {
        fs::rename(&aside, &path).unwrap();
    });
    worker.cycle().unwrap();
    unhook();
    assert_eq!(world.fake.cloud().taken_away, [] as [(usize, &str); 0]);
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert_eq!(read_there(&world, "d/one"), Some(number));
}

#[test]
fn a_folder_that_holds_something_the_feed_never_tells_is_told_of() {
    let mut world = both_ways(97);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "one");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let (hidden, _) = world.put(&folder, "hidden");
    world.fake.cloud().unlisted.insert(hidden.clone());
    world.delete("d");
    for _ in 0..3 {
        let next = worker.cycle().unwrap();
        assert_eq!(next, Next::Waits);
        worker.rest(next);
        assert_eq!(worker.view.state, State::Syncing);
        assert!(worker.view.issues.is_empty());
    }
    *world.now.lock().unwrap() += 301;
    // Told, and the drive is listed in full once, which leaves it out as well.
    assert_eq!(worker.cycle(), Ok(Next::Waits));
    assert_eq!(worker.view.issues[0].group, Group::StillHere);
    world.feed();
    let next = worker.cycle().unwrap();
    assert_eq!(next, Next::Rest);
    worker.rest(next);
    assert_eq!(worker.view.state, State::UpToDate);
    let issue = worker.view.issues[0].clone();
    assert_eq!((issue.group, issue.path), (Group::StillHere, "d".into()));
    // It is told of also while the feed has its time again.
    assert_eq!(worker.cycle(), Ok(Next::Rest));
    assert_eq!(worker.view.issues.len(), 1);
    assert_eq!(world.fake.cloud().taken_away, [] as [(usize, &str); 0]);
    // Somebody takes it away.
    world.fake.cloud().remove(&hidden);
    *world.now.lock().unwrap() += 3601;
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert_eq!(world.names(), ["keep"]);
    assert!(worker.view.issues.is_empty());
}

#[test]
fn nobody_says_that_all_is_done_while_a_change_waits_for_the_feed() {
    let mut world = both_ways(98);
    let (id, _) = world.put(ROOT, "a");
    let mut worker = world.sync();
    world.write("a");
    world.edit_there(&id);
    for _ in 0..3 {
        assert_eq!(worker.cycle(), Ok(Next::Waits));
        assert!(worker.view.issues.is_empty());
    }
    world.sync_with(&mut worker);
    world.agree().unwrap();
    world.check().unwrap();
}

#[test]
fn a_file_a_program_keeps_writing_to_is_told_of() {
    let mut world = both_ways(99);
    world.put(ROOT, "a");
    let mut worker = world.sync();
    let mine = world.write("a");
    worker.open.paths = ["a".into()].into();
    assert_eq!(worker.cycle(), Ok(Next::Waits));
    assert!(worker.view.issues.is_empty());
    let until = worker.written_until().unwrap();
    *world.now.lock().unwrap() = until;
    assert_eq!(worker.cycle(), Ok(Next::Rest));
    let issue = &worker.view.issues[0];
    assert_eq!(
        (issue.group, issue.path.as_path()),
        (Group::InUse, Path::new("a"))
    );
    assert!(worker.written_until().is_none());
    worker.open.paths.clear();
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "a"), Some(mine));
    assert!(worker.view.issues.is_empty());
}

#[test]
fn what_waits_behind_another_change_is_told_of() {
    let mut world = both_ways(100);
    world.put(ROOT, "a");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    fs::create_dir(world.path("new")).unwrap();
    world.write("new/inside");
    fs::rename(world.path("a"), world.path("new/a")).unwrap();
    world.fake.cloud().moods = vec![Mood::Forbids];
    assert_eq!(worker.cycle(), Ok(Next::Rest));
    let mut issues: Vec<(PathBuf, Group)> = worker
        .view
        .issues
        .iter()
        .map(|issue| (issue.path.clone(), issue.group))
        .collect();
    issues.sort_by(|a, b| a.0.cmp(&b.0));
    // Of what is in the new folder its own issue tells.
    let expected: [(PathBuf, Group); 2] = [
        ("a".into(), Group::TryLater),
        ("new".into(), Group::NoPermission),
    ];
    assert_eq!(issues, expected);
    *world.now.lock().unwrap() += 3601;
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert!(worker.view.issues.is_empty());
}

#[test]
fn an_edit_goes_to_the_drive_also_when_the_new_name_does_not() {
    for into_folder in [false, true] {
        let mut world = both_ways(101);
        let (id, _) = world.put(ROOT, "a");
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        let to = if into_folder {
            fs::create_dir(world.path("b")).unwrap();
            world.fake.cloud().moods = vec![Mood::Forbids];
            "b/a"
        } else {
            // Somebody has the name there, and the feed does not say so.
            let (hidden, _) = world.put(ROOT, "b");
            world.fake.cloud().unlisted.insert(hidden);
            "b"
        };
        fs::rename(world.path("a"), world.path(to)).unwrap();
        let mine = world.write(to);
        world.feed();
        worker.cycle().unwrap();
        assert_eq!(read_there(&world, "a"), Some(mine), "{to}");
        assert_eq!(there(&world, "a"), Some(id.clone()), "{to}");
        world.sync_with(&mut worker);
        assert_eq!(world.fake.cloud().uploads, 1, "{to}: not sent again");
        // The next edit does not wait for the name either.
        let mine = world.write(to);
        world.sync_with(&mut worker);
        assert_eq!(read_there(&world, "a"), Some(mine), "{to}");
        world.check().unwrap();
        let mut mine = mine;
        if !into_folder {
            // Nor when the user was told of the name.
            assert!(worker.view.issues.is_empty());
            *world.now.lock().unwrap() += 301;
            world.sync_with(&mut worker);
            assert_eq!(worker.view.issues[0].group, Group::RenameHere);
            mine = world.write(to);
            world.sync_with(&mut worker);
            assert_eq!(read_there(&world, "a"), Some(mine));
            assert_eq!(worker.view.issues.len(), 1);
            fs::rename(world.path("b"), world.path("c")).unwrap();
        }
        *world.now.lock().unwrap() += 3601;
        world.sync_with(&mut worker);
        let last = if into_folder { "b/a" } else { "c" };
        assert_eq!(there(&world, last), Some(id), "{to}");
        assert_eq!(read_there(&world, last), Some(mine), "{to}");
        assert!(worker.view.issues.is_empty(), "{to}");
    }
}

#[test]
fn a_full_disk_here_does_not_keep_changes_from_the_drive() {
    let mut world = both_ways(102);
    world.put(ROOT, "gone");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let (_, theirs) = world.put(ROOT, "theirs");
    let mine = world.write("mine");
    world.delete("gone");
    world.feed();
    let full = |what: &str| {
        if what == "create a temporary file" {
            Err(by_system::DISK_FULL)
        } else {
            Ok(())
        }
    };
    on_steps(full);
    assert_eq!(worker.cycle(), Ok(Next::Now));
    assert_eq!(read_there(&world, "mine"), Some(mine));
    assert!(there(&world, "gone").is_none());
    // Only what needs space is left.
    assert_eq!(worker.cycle(), Err(Halt::DiskFull));
    unhook();
    world.sync_with(&mut worker);
    assert_eq!(world.read("theirs"), Some(theirs));
    world.agree().unwrap();
}

/// The change feed holds its turn from before it asks for a page until that page is applied.
#[test]
fn a_page_older_than_a_change_of_ours_does_not_undo_it() {
    let mut world = both_ways(103);
    let (id, _) = world.put(ROOT, "a");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.write("a");
    let cursor = world.database.store().cursor(world.drive).unwrap();
    let link = DeltaLink::new("https://drive.example/older").unwrap();
    let page = DeltaPage {
        items: vec![DeltaItem::Present(world.fake.cloud().describe(&id))],
        link: PageLink::Final(link),
    };
    let (database, drive) = (Arc::clone(&world.database), world.drive);
    let (applied, is_applied) = mpsc::channel();
    at_step("the drive did it", 1, move || {
        let (has_turn, waits) = mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            let turn = runtime.block_on(database.feed_turn());
            has_turn.send(()).unwrap();
            // Long enough for a change that does not wait for the turn.
            std::thread::sleep(Duration::from_millis(500));
            let mut store = database.store();
            store.apply_delta_page(drive, &cursor, &page).unwrap();
            drop(store);
            drop(turn);
            applied.send(()).unwrap();
        });
        waits.recv().unwrap();
    });
    worker.cycle().unwrap();
    unhook();
    is_applied.recv().unwrap();
    let known = {
        let store = world.database.store();
        let item = store.tree(drive).item(&item_id(&id)).unwrap();
        item.unwrap().ctag
    };
    assert_eq!(known, world.fake.cloud().describe(&id).ctag);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["a", "keep"]);
    world.agree().unwrap();
}

#[test]
fn a_session_in_a_folder_made_by_the_same_plan_goes_on() {
    let mut world = both_ways(104);
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.user.borrow_mut().contents = 13;
    fs::create_dir(world.path("new")).unwrap();
    let number = world.write("new/long");
    // The last one is for the first request, which makes the folder.
    world.fake.cloud().moods = vec![Mood::LockedLate, Mood::Fine];
    assert_eq!(worker.cycle(), Ok(Next::Now));
    assert!(there(&world, "new").is_some());
    assert_eq!(worker.view.issues[0].group, Group::Locked);
    world.sync_with(&mut worker);
    *world.now.lock().unwrap() += 3601;
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "new/long"), Some(number));
    let cloud = world.fake.cloud();
    assert_eq!((cloud.begun, cloud.resumed), (1, 1));
}

#[test]
fn large_files_wait_and_everything_else_goes_on() {
    let mut world = both_ways(105);
    let (edited, _) = world.put(ROOT, "edited");
    let folder = world.fake.cloud().add(ROOT, "moved", None);
    world.put(&folder, "inside");
    world.put(ROOT, "gone");
    let mut worker = world.sync();
    // Those with a number that 7 divides have 9000 bytes and more.
    world.user.borrow_mut().contents = 13;
    let down = world.edit_there(&edited);
    let small = world.write("small");
    let (_, fresh) = world.put(ROOT, "fresh");
    world.user.borrow_mut().contents = 20;
    // The new file has the name of a folder, which has to be gone from there first.
    fs::rename(world.path("moved"), world.path("other")).unwrap();
    let up = world.write("moved");
    world.delete("gone");
    let bytes = [down, up].map(|number| content(number).len() as u64);
    assert!(bytes.iter().all(|bytes| *bytes >= 9000));

    worker.note(Message::LargeFilesWait(Some(1000)));
    world.sync_with(&mut worker);
    let next = worker.cycle().unwrap();
    assert_eq!(next, Next::Waits);
    worker.rest(next);
    assert_eq!(worker.view.state, State::Syncing);
    let held = (worker.view.large_files, worker.view.large_bytes);
    assert_eq!(held, (2, bytes[0] + bytes[1]));
    assert!(worker.view.issues.is_empty());
    assert_eq!(read_there(&world, "small"), Some(small));
    assert_eq!(world.read("fresh"), Some(fresh));
    assert!(there(&world, "other").is_some() && there(&world, "gone").is_none());
    assert!(there(&world, "moved").is_none());
    assert_ne!(world.read("edited"), Some(down));
    world.check().unwrap();
    // While nothing can go on, they do not wait for the network.
    worker.halt(&Halt::Drive(DriveError::Offline), Duration::ZERO);
    assert_eq!((worker.view.large_files, worker.view.large_bytes), (0, 0));

    worker.note(Message::LargeFilesWait(None));
    world.sync_with(&mut worker);
    assert_eq!((worker.view.large_files, worker.view.large_bytes), (0, 0));
    assert_eq!(world.read("edited"), Some(down));
    assert_eq!(read_there(&world, "moved"), Some(up));
    world.agree().unwrap();
    world.check().unwrap();
}

#[test]
fn a_large_file_the_drive_has_already_does_not_wait() {
    let mut world = both_ways(106);
    world.put(ROOT, "keep");
    world.sync();
    world.user.borrow_mut().contents = 13;
    let number = world.write("same");
    world.fake.cloud().add(ROOT, "same", Some(number));
    let mut worker = world.worker();
    worker.settings.large_files_wait = Some(1000);
    world.sync_with(&mut worker);
    assert_eq!(worker.cycle(), Ok(Next::Rest));
    assert_eq!(worker.view.large_files, 0);
    let cloud = world.fake.cloud();
    assert_eq!((cloud.uploads, cloud.fetches), (0, 1));
}

#[test]
fn a_large_transfer_under_way_stops_where_it_can_go_on() {
    for is_upload in [false, true] {
        let mut world = both_ways(107);
        world.runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        world.user.borrow_mut().contents = 13;
        let number = if is_upload {
            world.write("long")
        } else {
            world.put(ROOT, "long").1
        };
        let size = content(number).len() as u64;
        world.feed();
        world.fake.cloud().moods = vec![Mood::Hangs];
        worker.one_by_one = false;
        let (fake, sender) = (world.fake.clone(), worker.sender.clone());
        let network = std::thread::spawn(move || {
            while fake.cloud().hanging == 0 {
                std::thread::sleep(Duration::from_millis(5));
            }
            let _ = sender.send(Message::LargeFilesWait(Some(1000)));
        });
        assert_eq!(worker.cycle(), Ok(Next::Waits));
        network.join().unwrap();
        let held = (worker.view.large_files, worker.view.large_bytes);
        assert_eq!(held, (1, size));
        assert!(worker.view.issues.is_empty());
        assert_eq!(worker.cycle(), Ok(Next::Waits), "it is not begun again");

        worker.note(Message::LargeFilesWait(None));
        world.sync_with(&mut worker);
        world.agree().unwrap();
        assert_eq!(world.read("long"), Some(number));
        assert_eq!(worker.view.large_files, 0);
        let cloud = world.fake.cloud();
        if is_upload {
            assert_eq!((cloud.begun, cloud.resumed), (1, 1));
        } else {
            assert_eq!(cloud.began_at.last(), Some(&(size / 2)));
        }
    }
}

/// The first sync of a large drive takes hours: what the user does meanwhile does not wait for its end.
#[test]
fn a_change_here_does_not_wait_until_a_long_plan_is_through() {
    a_change_during_a_long_plan(false);
}

/// The same in the first cycle after a crash, in which nothing that is missing counts as deleted.
#[test]
fn a_change_here_does_not_wait_after_a_crash_either() {
    a_change_during_a_long_plan(true);
}

fn a_change_during_a_long_plan(is_after_a_crash: bool) {
    let mut world = both_ways(108);
    world.runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    world.put(ROOT, "keep");
    let (_, unwanted) = world.put(ROOT, "gone");
    let mut worker = world.sync();
    if is_after_a_crash {
        quiet_crashes();
        world.put(ROOT, "before");
        world.feed();
        on_steps(|what| match what {
            "record a round" => std::panic::panic_any(Crashed(what)),
            _ => Ok(()),
        });
        catch_unwind(AssertUnwindSafe(|| worker.cycle())).unwrap_err();
        unhook();
        drop(worker);
        world.restart();
        worker = world.worker();
    }
    world.user.borrow_mut().contents = 13;
    let (_, long) = world.put(ROOT, "long");
    let size = content(long).len() as u64;
    world.feed();
    world.fake.cloud().moods = vec![Mood::Hangs];
    worker.one_by_one = false;
    worker.cut_after = Duration::ZERO;
    let new = world.user.borrow_mut().new_content();
    world.user.borrow_mut().own.insert(new);
    world.user.borrow_mut().let_go.extend([unwanted]);
    let (fake, sender) = (world.fake.clone(), worker.sender.clone());
    let (path, gone) = (world.path("new"), world.path("gone"));
    let user = std::thread::spawn(move || {
        while fake.cloud().hanging == 0 {
            std::thread::sleep(Duration::from_millis(5));
        }
        fs::write(path, content(new)).unwrap();
        fs::remove_file(gone).unwrap();
        let report = Report {
            scan: Scan::Everything,
            open: Vec::new(),
            more_open: false,
        };
        let _ = sender.send(Message::Watch(0, Update::Look(report)));
    });
    assert_eq!(worker.cycle(), Err(Halt::News));
    user.join().unwrap();
    // The window goes on saying what is on its way.
    assert_eq!(worker.view.state, State::Syncing);
    assert_ne!(worker.view.transfers, Vec::new());
    assert!(worker.view.issues.is_empty());
    assert_eq!(worker.cut_after, Duration::ZERO);

    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "new"), Some(new));
    assert!(there(&world, "gone").is_none(), "it does not come back");
    assert_eq!(world.read("long"), Some(long));
    // It goes on where it was. After a crash another download is under way beside it, begun before or after it.
    assert!(world.fake.cloud().began_at.contains(&(size / 2)));
    assert_eq!(worker.cut_after, crate::worker::CUT_AFTER);
    assert_eq!(worker.view.transfers, Vec::new());
    world.agree().unwrap();
    world.check().unwrap();
}

/// What the engine itself puts into the folder is no news.
#[test]
fn only_what_somebody_else_did_is_news() {
    let mut world = both_ways(109);
    let mut worker = world.sync();
    for (own, is_news) in [(true, false), (false, true)] {
        let place = asya_drive_watch::Place {
            path: "a".into(),
            depth: Depth::Entry,
            own,
        };
        let report = Report {
            scan: Scan::Places(vec![place]),
            open: Vec::new(),
            more_open: false,
        };
        worker.note(Message::Watch(0, Update::Look(report)));
        assert_eq!(worker.news.here, is_news);
    }
    let (soon, later) = (Duration::from_secs(9), Duration::from_secs(10));
    let after = crate::worker::CUT_AFTER;
    assert!(!worker.news.cut(soon, after) && worker.news.cut(later, after));
    worker.news = crate::worker::News::default();
    worker.note(Message::TreeChanged);
    assert!(!worker.news.cut(later, after));
    assert!(worker.news.cut(Duration::from_secs(300), after));
}

#[test]
fn a_file_that_changes_while_it_is_sent_is_not_taken_for_synced() {
    for at in ["the drive has a part", "the drive did it"] {
        for is_new in [false, true] {
            let mut world = both_ways(72);
            world.put(ROOT, "keep");
            if !is_new {
                world.put(ROOT, "a");
            }
            let mut worker = world.sync();
            world.user.borrow_mut().contents = 13;
            world.write("a");
            let last = world.user.borrow_mut().new_content();
            write_at(&world, at, "a", last);
            worker.cycle().unwrap();
            unhook();
            world.sync_with(&mut worker);
            assert_eq!(world.names(), ["a", "keep"], "{at}: no second version");
            assert_eq!(read_there(&world, "a"), Some(last), "{at}");
            world.agree().unwrap();
            world.check().unwrap();
        }
    }
}

#[test]
fn a_file_that_is_still_being_written_waits() {
    let mut world = both_ways(93);
    let (_, before) = world.put(ROOT, "edited");
    let mut worker = world.sync();
    let edited = world.write("edited");
    let new = world.write("new");
    let other = world.write("other");
    worker.open.paths = ["edited".into(), "new".into()].into();
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "edited"), Some(before));
    assert!(there(&world, "new").is_none());
    assert_eq!(read_there(&world, "other"), Some(other));
    worker.open.paths.clear();
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "edited"), Some(edited));
    assert_eq!(read_there(&world, "new"), Some(new));
    world.agree().unwrap();
}

#[test]
fn an_edit_after_an_upload_nobody_heard_of_is_no_conflict() {
    for is_new in [false, true] {
        let mut world = both_ways(73);
        world.put(ROOT, "keep");
        if !is_new {
            world.put(ROOT, "a");
        }
        let mut worker = world.sync();
        world.write("a");
        world.fake.cloud().moods = vec![Mood::Unheard];
        worker.cycle().unwrap_err();
        let last = world.write("a");
        drop(worker);
        world.restart();
        world.sync();
        assert_eq!(world.names(), ["a", "keep"]);
        assert_eq!(read_there(&world, "a"), Some(last));
        world.agree().unwrap();
        world.check().unwrap();
    }
}

/// Once an upload has begun, the content that was synced counts for nothing here: whoever puts it back
/// made a new version.
#[test]
fn the_old_content_put_back_after_an_upload_is_the_newest_version() {
    let mut world = both_ways(92);
    let (_, old) = world.put(ROOT, "a");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.write("a");
    world.fake.cloud().moods = vec![Mood::Unheard];
    worker.cycle().unwrap_err();
    // Nothing is known of the session either.
    let kept = world.database.store().uploads(world.root).unwrap();
    assert_eq!(kept.len(), 1);
    for name in kept {
        let mut store = world.database.store();
        store.forget_upload(world.root, &name).unwrap();
    }
    fs::write(world.path("a"), content(old)).unwrap();
    {
        let mut user = world.user.borrow_mut();
        user.let_go.remove(&old);
        user.own.insert(old);
    }
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert!(World::numbers_in(&world.path("")).contains(&old));
}

#[test]
fn both_versions_of_a_conflict_are_on_both_sides() {
    let mut world = both_ways(74);
    let (id, _) = world.put(ROOT, "notes.md");
    world.sync();
    let mine = world.write("notes.md");
    let theirs = world.edit_there(&id);
    world.sync();
    world.agree().unwrap();
    world.check().unwrap();
    let there = world.fake.cloud().map();
    assert_eq!(there.len(), 2);
    assert_eq!(there.get(Path::new("notes.md")), Some(&Some(theirs)));
    assert!(there.values().any(|number| *number == Some(mine)));
}

#[test]
fn nothing_the_plan_did_not_know_is_deleted_or_replaced_there() {
    // A file came into the folder, one was edited, and nobody has told yet.
    let mut world = both_ways(75);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "one");
    let (edited, _) = world.put(ROOT, "edited");
    let (deleted, _) = world.put(ROOT, "deleted");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let (_, new) = world.put(&folder, "new");
    let theirs = world.edit_there(&edited);
    let other = world.edit_there(&deleted);
    let mine = world.write("edited");
    world.delete("d");
    world.delete("deleted");
    worker.cycle().unwrap();
    assert_eq!(world.fake.cloud().taken_away, [] as [(usize, &str); 0]);
    assert!(worker.view.feed_wanted > 0);
    world.sync_with(&mut worker);
    world.agree().unwrap();
    world.check().unwrap();
    assert_eq!(world.read("d/new"), Some(new));
    assert_eq!(world.read("deleted"), Some(other));
    assert_eq!(world.read("edited"), Some(theirs));
    assert!(World::numbers_in(&world.path("")).contains(&mine));
}

#[test]
fn many_deletions_here_ask_before_they_reach_the_drive() {
    for verdict in [Verdict::Restore, Verdict::Delete] {
        let mut world = both_ways(76);
        world.limits = Limits::new(30, 500).unwrap();
        for n in 0..6 {
            world.put(ROOT, &format!("f{n}"));
        }
        let mut worker = world.sync();
        for n in 0..4 {
            world.delete(&format!("f{n}"));
        }
        worker.cycle().unwrap();
        let stop = worker.view.stop.clone().unwrap();
        assert_eq!((stop.deletes, stop.files.len()), (Whose::There, 4));
        assert_eq!(world.fake.cloud().nodes.len(), 6);
        assert_eq!(
            world.shared.desk().answer(stop.id, verdict),
            Answered::Accepted
        );
        world.sync_with(&mut worker);
        world.agree().unwrap();
        let left = if verdict == Verdict::Restore { 6 } else { 2 };
        assert_eq!(world.names().len(), left);
    }
}

#[test]
fn a_stop_from_before_a_restart_offers_what_holds_now() {
    let mut world = both_ways(118);
    world.limits = Limits::new(30, 500).unwrap();
    for n in 0..6 {
        world.put(ROOT, &format!("f{n}"));
    }
    let mut worker = world.sync();
    for n in 0..4 {
        world.delete(&format!("f{n}"));
    }
    worker.cycle().unwrap();
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!(stop.deletes, Whose::There);
    drop(worker);
    world.restart();
    world.two_way = false;
    let worker = world.worker();
    assert!(worker.view.stop.is_none(), "nothing is deleted there now");
    drop(worker);
    world.two_way = true;
    let mut worker = world.worker();
    assert_eq!(worker.view.stop.as_ref(), Some(&stop));
    let answered = world.shared.desk().answer(stop.id, Verdict::Restore);
    assert_eq!(answered, Answered::Accepted);
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert_eq!(world.names().len(), 6);

    // Uploading everything again is offered before the first cycle too.
    let mut world = both_ways(119);
    let ids: Vec<String> = (0..3)
        .map(|n| world.put(ROOT, &format!("f{n}")).0)
        .collect();
    let mut worker = world.sync();
    for id in &ids {
        world.fake.cloud().remove(id);
    }
    world.feed();
    worker.cycle().unwrap();
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!(stop.reason, crate::StopReason::LooksEmpty);
    drop(worker);
    world.restart();
    let mut worker = world.worker();
    let answered = world.shared.desk().answer(stop.id, Verdict::Restore);
    assert_eq!(answered, Answered::Accepted);
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert_eq!(world.fake.cloud().nodes.len(), 3);
}

#[test]
fn stops_of_both_sides_come_one_after_the_other() {
    let mut world = both_ways(77);
    world.limits = Limits::new(30, 500).unwrap();
    let ids: Vec<String> = (0..10)
        .map(|n| world.put(ROOT, &format!("f{n}")).0)
        .collect();
    let mut worker = world.sync();
    for n in 0..4 {
        world.delete(&format!("f{n}"));
    }
    for id in &ids[4..8] {
        world.fake.cloud().remove(id);
    }
    for deletes in [Whose::There, Whose::Here] {
        world.feed();
        worker.cycle().unwrap();
        let stop = worker.view.stop.clone().unwrap();
        assert_eq!((stop.deletes, stop.files.len()), (deletes, 4));
        assert_eq!(
            world.names().len(),
            6,
            "nothing is done before the last answer"
        );
        assert_eq!(world.fake.cloud().nodes.len(), 6);
        let answered = world.shared.desk().answer(stop.id, Verdict::Delete);
        assert_eq!(answered, Answered::Accepted);
    }
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert_eq!(world.names(), ["f8", "f9"]);
}

#[test]
fn what_is_here_can_be_uploaded_again_when_the_drive_is_empty() {
    let mut world = both_ways(78);
    let ids: Vec<String> = (0..3)
        .map(|n| world.put(ROOT, &format!("f{n}")).0)
        .collect();
    let mut worker = world.sync();
    for id in &ids {
        world.fake.cloud().remove(id);
    }
    world.feed();
    worker.cycle().unwrap();
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!(stop.reason, crate::StopReason::LooksEmpty);
    let answer = |verdict| world.shared.desk().answer(stop.id, verdict);
    assert_eq!(answer(Verdict::Delete), Answered::NotOffered);
    assert_eq!(answer(Verdict::Restore), Answered::Accepted);
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert_eq!(world.names().len(), 3);
    assert!(world.trashed().is_empty());
}

#[test]
fn what_the_drive_refuses_is_told_and_tried_again() {
    for (mood, group) in [
        (Mood::Full, Group::Quota),
        (Mood::Locked, Group::Locked),
        (Mood::Forbids, Group::NoPermission),
        (Mood::NeedsPermission, Group::UploadPermission),
        (Mood::Fails, Group::TryLater),
    ] {
        let mut world = both_ways(79);
        world.put(ROOT, "a");
        let mut worker = world.sync();
        let mine = world.write("a");
        world.fake.cloud().moods = vec![mood];
        worker.cycle().unwrap();
        let issues = Arc::clone(&worker.view.issues);
        assert_eq!((issues.len(), issues[0].group), (1, group));
        assert_eq!(issues[0].path, Path::new("a"));
        let needs = (group == Group::UploadPermission).then_some(UploadProblem::AdminApproval);
        assert_eq!(issues[0].uploads, needs);
        assert_eq!(world.fake.cloud().uploads, 0);
        // Not before its time.
        world.sync_with(&mut worker);
        assert_eq!(world.fake.cloud().uploads, 0, "{group:?}");
        *world.now.lock().unwrap() += 3601;
        world.sync_with(&mut worker);
        assert_eq!(read_there(&world, "a"), Some(mine), "{group:?}");
        assert!(worker.view.issues.is_empty());
    }
}

#[test]
fn a_drive_without_space_for_one_file_takes_the_smaller_ones() {
    let mut world = both_ways(80);
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.user.borrow_mut().contents = 13;
    world.write("large");
    let small = world.write("small");
    world.fake.cloud().space = 100;
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "small"), Some(small));
    assert!(there(&world, "large").is_none());
    assert_eq!(worker.view.issues[0].group, Group::Quota);
}

#[test]
fn a_name_the_drive_does_not_take_is_told_and_the_file_stays() {
    let mut world = both_ways(81);
    world.put(ROOT, "keep");
    world.sync();
    // Windows has no such letter in a name.
    let refused = if cfg!(windows) { "a_vti_b" } else { "a:b" };
    let number = world.write(refused);
    let worker = world.sync();
    assert_eq!(worker.view.issues[0].group, Group::RenameHere);
    assert_eq!(world.fake.cloud().nodes.len(), 1);
    assert_eq!(world.read(refused), Some(number));
    fs::rename(world.path(refused), world.path("a b")).unwrap();
    let worker = world.sync();
    assert_eq!(read_there(&world, "a b"), Some(number));
    assert!(worker.view.issues.is_empty());
}

#[test]
fn a_file_the_drive_altered_when_it_took_it_in_can_be_edited_again() {
    let mut world = both_ways(82);
    world.put(ROOT, "keep");
    world.sync();
    world.fake.cloud().alters = true;
    world.write("report.docx");
    let worker = world.sync();
    assert!(worker.view.issues.is_empty(), "it was sent from here");
    drop(worker);
    let last = world.write("report.docx");
    world.sync();
    assert_eq!(world.names(), ["keep", "report.docx"], "no second version");
    assert_eq!(read_there(&world, "report.docx"), Some(last));
    assert_eq!(world.fake.cloud().uploads, 2);
    world.check().unwrap();
}

#[test]
fn when_both_ways_begin_nothing_that_is_missing_here_is_deleted_there() {
    let mut world = World::new(83);
    world.put(ROOT, "edited");
    let (_, back) = world.put(ROOT, "deleted");
    let (_, moved) = world.put(ROOT, "moved");
    let (_, covered) = world.put(ROOT, "covered");
    world.sync();
    let mine = world.write("edited");
    let new = world.write("new");
    world.delete("deleted");
    // One synced file has the place of another, which is gone.
    world.delete("covered");
    fs::rename(world.path("moved"), world.path("covered")).unwrap();
    let before = world.fake.cloud().map();
    world.sync();
    assert_eq!(world.fake.cloud().map(), before, "it only downloads");

    for _ in 0..2 {
        world.two_way = true;
        world.sync();
        world.agree().unwrap();
        world.check().unwrap();
        let here = World::numbers_in(&world.path(""));
        for number in [mine, new, back, moved, covered] {
            assert!(here.contains(&number), "{number}");
        }
        // Turned off, and on again: merged again.
        world.two_way = false;
        world.sync();
        world.delete("deleted");
        world.sync();
        assert!(there(&world, "deleted").is_some());
    }
}

#[test]
fn what_the_drive_may_only_have_lost_is_not_deleted_here() {
    for two_way in [false, true] {
        let mut world = World::new(84);
        world.two_way = two_way;
        world.put(ROOT, "keep");
        world.sync();
        let number = synced_and_never_listed(&world, "lost", "lost");
        world.fake.cloud().nodes.remove("i77");
        world.resync(ResyncKind::UploadDifferences);
        let mut worker = world.sync();
        assert!(!is_resync_open(&world));
        world.sync_with(&mut worker);
        assert_eq!(world.read("lost"), Some(number));
        assert!(world.trashed().is_empty());
        assert_eq!(read_there(&world, "lost"), two_way.then_some(number));
    }
}

/// The watcher tells of `path`.
fn report(worker: &mut Worker<Fake>, path: &str, depth: Depth) {
    let place = Watched {
        path: path.into(),
        depth,
        own: false,
    };
    let report = Report {
        scan: Scan::Places(vec![place]),
        open: Vec::new(),
        more_open: false,
    };
    worker.note(Message::Watch(0, Update::Look(report)));
}

#[test]
fn only_what_is_reported_is_looked_at_until_something_is_gone() {
    let mut world = both_ways(85);
    world.put(ROOT, "a");
    let mut worker = world.sync();
    worker.is_watched = true;
    world.sync_with(&mut worker);
    // Nobody tells of this one: that it is not found shows that not everything was looked at.
    let unseen = world.write("unseen");
    world.sync_with(&mut worker);
    assert!(there(&world, "unseen").is_none());

    let edited = world.write("a");
    report(&mut worker, "a", Depth::Entry);
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "a"), Some(edited));

    let new = world.write("new");
    fs::create_dir_all(world.path("folder/inner")).unwrap();
    let inner = world.write("folder/inner/file");
    report(&mut worker, "folder", Depth::Tree);
    report(&mut worker, "new", Depth::Entry);
    // Was there for a moment.
    report(&mut worker, "gone again", Depth::Entry);
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "new"), Some(new));
    assert_eq!(read_there(&world, "folder/inner/file"), Some(inner));
    assert!(there(&world, "unseen").is_none());

    // That something is gone needs a look at everything.
    world.delete("new");
    report(&mut worker, "new", Depth::Entry);
    world.sync_with(&mut worker);
    assert!(there(&world, "new").is_none());
    assert_eq!(read_there(&world, "unseen"), Some(unseen));
    world.agree().unwrap();
    world.check().unwrap();
}

#[test]
fn a_file_moved_to_another_folder_is_moved_there_also_when_only_one_end_is_told() {
    let mut world = both_ways(86);
    world.fake.cloud().add(ROOT, "d", None);
    let (id, number) = world.put(ROOT, "a");
    let mut worker = world.sync();
    worker.is_watched = true;
    world.sync_with(&mut worker);
    fs::rename(world.path("a"), world.path("d/b")).unwrap();
    report(&mut worker, "d/b", Depth::Entry);
    world.sync_with(&mut worker);
    assert_eq!(there(&world, "d/b"), Some(id));
    assert_eq!(read_there(&world, "d/b"), Some(number));
    assert_eq!(world.fake.cloud().uploads, 0);
}

#[test]
fn the_view_says_how_much_of_the_trash_is_the_engines() {
    let mut world = both_ways(87);
    let (id, old) = world.put(ROOT, "a");
    let mut worker = world.sync();
    assert_eq!(worker.view.trashed_bytes, 0);
    world.edit_there(&id);
    world.sync_with(&mut worker);
    let bytes = content(old).len() as u64;
    assert_eq!(worker.view.trashed_bytes, bytes);
    drop(worker);
    let mut worker = world.sync();
    assert_eq!(worker.view.trashed_bytes, bytes, "also after a restart");
    fs::remove_file(only_one_in(&trash_files(&world))).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(worker.view.trashed_bytes, 0);
}

/// The user chooses anew: all but `folders` is synced.
pub(super) fn leave_out(world: &World, folders: &[&str]) {
    let folders: Vec<ItemId> = folders.iter().map(|folder| item_id(folder)).collect();
    let mut store = world.database.store();
    store.set_exclusions(world.drive, &folders).unwrap();
}

/// A drive with "keep" and the folder "d", in which are "a" and the folder "e" with "b": what is there, the
/// ids of "d" and "e", and the numbers of "a" and "b".
fn with_a_folder(mut world: World) -> (World, [String; 2], [usize; 2]) {
    world.two_way = true;
    world.put(ROOT, "keep");
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let inner = world.fake.cloud().add(&folder, "e", None);
    let (_, a) = world.put(&folder, "a");
    let (_, b) = world.put(&inner, "b");
    world.sync();
    (world, [folder, inner], [a, b])
}

/// Both kinds of drives.
pub(super) fn kinds(seed: u64) -> [World; 2] {
    [World::new(seed), World::google(seed)]
}

const WHOLE: [&str; 5] = ["d", "d/a", "d/e", "d/e/b", "keep"];

/// Nothing of the drive was deleted, everything is here again, and nobody is asked anything.
fn is_all_there(world: &World, worker: &Worker<Fake>, (a, b): (usize, usize), what: &str) {
    world.check().unwrap();
    world
        .agree()
        .unwrap_or_else(|problem| panic!("{what}: {problem}"));
    assert_eq!(world.names(), WHOLE, "{what}");
    let here = (world.read("d/a"), world.read("d/e/b"));
    assert_eq!(here, (Some(a), Some(b)), "{what}");
    assert!(world.fake.cloud().taken_away.is_empty(), "{what}");
    assert!(world.fake.cloud().trash.is_empty(), "{what}");
    assert!(worker.view.stop.is_none(), "{what}");
    assert!(worker.view.issues.is_empty(), "{what}");
}

/// While no engine runs: nobody saw the folder go, so what is missing in it looks like a deletion.
#[test]
fn what_was_deleted_in_a_folder_that_was_left_out_comes_again_with_it() {
    for restarts in [false, true] {
        for world in kinds(92) {
            let (mut world, [folder, _], [a, b]) = with_a_folder(world);
            leave_out(&world, &[&folder]);
            world.delete("d");
            if restarts {
                world.restart();
            }
            leave_out(&world, &[]);
            if restarts {
                world.restart();
            }
            let mut worker = world.sync();
            is_all_there(&world, &worker, (a, b), "deleted");
            let store = world.database.store();
            assert_eq!(
                store.tree(world.drive).returned().unwrap(),
                [] as [(asya_drive_state::ItemId, u64); 0]
            );
            drop(store);
            // From here on it is a folder as any other.
            world.delete("d/a");
            world.sync_with(&mut worker);
            assert!(there(&world, "d/a").is_none() && there(&world, "d/e/b").is_some());
            world.check().unwrap();
        }
    }
}

/// The program dies right after the drive deleted a folder's files, and before that was counted; the user may leave the
/// folder out before the next cycle. The safety limits know of them all the same.
#[test]
fn a_deletion_cut_short_by_a_crash_is_counted_whatever_becomes_of_its_folder() {
    for leaves_out in [false, true] {
        for (is_google, world) in [false, true].into_iter().zip(kinds(96)) {
            let (mut world, [folder, _], _) = with_a_folder(world);
            // A folder that is left out has to be there still.
            for path in ["d/a", "d/e"] {
                world.delete(path);
            }
            let crashed = crash_at(&mut world, "record what was changed there", 1);
            assert!(crashed);
            let counted = |world: &World| {
                let store = world.database.store();
                let side = asya_drive_state::Side::Remote;
                store.recent_deletions(world.root, side, 0).unwrap()
            };
            assert_eq!(counted(&world), 0, "{is_google}: nothing was counted yet");
            let went = world.fake.cloud().nodes.len();
            assert!(went < 5, "{is_google}: the drive deleted something");
            if leaves_out {
                leave_out(&world, &[&folder]);
            }
            world.sync();
            let counted = counted(&world);
            assert!(
                (1..=2).contains(&counted),
                "{is_google} {leaves_out}: {counted}"
            );
        }
    }
}

#[test]
fn one_file_missing_in_it_comes_again_too() {
    for world in kinds(93) {
        let (mut world, [folder, _], [a, b]) = with_a_folder(world);
        leave_out(&world, &[&folder]);
        world.delete("d/e/b");
        leave_out(&world, &[]);
        let worker = world.sync();
        is_all_there(&world, &worker, (a, b), "one file");
        assert!(world.trashed().is_empty(), "the rest never went");
    }
}

/// Out of the sync folder: for the engine that is as deleted.
#[test]
fn what_was_moved_away_while_it_was_left_out_comes_again() {
    for restarts in [false, true] {
        for world in kinds(94) {
            let (mut world, [folder, _], [a, b]) = with_a_folder(world);
            leave_out(&world, &[&folder]);
            let away = world.dir.path().join("home/away");
            fs::rename(world.path("d"), &away).unwrap();
            leave_out(&world, &[]);
            if restarts {
                world.restart();
            }
            let worker = world.sync();
            is_all_there(&world, &worker, (a, b), "moved away");
            assert!(away.join("e/b").exists(), "nobody touches what is outside");
        }
    }
}

#[test]
fn a_folder_left_out_and_chosen_again_many_times_loses_nothing() {
    for world in kinds(95) {
        let (mut world, [folder, inner], [a, b]) = with_a_folder(world);
        // A folder in another: each choice alone, and both.
        leave_out(&world, &[&inner]);
        world.delete("d/e");
        leave_out(&world, &[&folder]);
        world.delete("d/a");
        leave_out(&world, &[&folder, &inner]);
        leave_out(&world, &[&inner]);
        leave_out(&world, &[]);
        leave_out(&world, &[&folder]);
        leave_out(&world, &[]);
        let mut worker = world.sync();
        is_all_there(&world, &worker, (a, b), "at once");

        // And with an engine in between.
        for _ in 0..3 {
            leave_out(&world, &[&folder]);
            world.sync_with(&mut worker);
            assert_eq!(world.names(), ["keep"]);
            leave_out(&world, &[&inner]);
            world.sync_with(&mut worker);
            assert_eq!(world.names(), ["d", "d/a", "keep"]);
            leave_out(&world, &[]);
            world.sync_with(&mut worker);
            is_all_there(&world, &worker, (a, b), "one after the other");
        }
    }
}

/// Its outer folder is chosen all the time: what is missing there was deleted, but nothing goes with it that
/// is left out.
#[test]
fn a_deleted_folder_does_not_take_one_along_that_was_left_out() {
    for world in kinds(96) {
        let (mut world, [_, inner], [_, b]) = with_a_folder(world);
        leave_out(&world, &[&inner]);
        world.delete("d");
        leave_out(&world, &[]);
        world.sync();
        assert_eq!(world.names(), ["d", "d/e", "d/e/b", "keep"]);
        assert_eq!(world.read("d/e/b"), Some(b));
        world.agree().unwrap();
        world.check().unwrap();
    }
}

/// Somebody changes the drive while the folder is left out.
#[test]
fn what_the_drive_moved_into_such_a_folder_or_out_of_it_stays_there() {
    for world in kinds(97) {
        let (mut world, [folder, _], [a, b]) = with_a_folder(world);
        let (into, number) = world.put(ROOT, "into");
        world.sync();
        leave_out(&world, &[&folder]);
        let out = there(&world, "d/a").unwrap();
        world.fake.cloud().relocate(&out, ROOT, "out");
        world.fake.cloud().relocate(&into, &folder, "into");
        world.feed();
        world.delete("d");
        world.delete("into");
        leave_out(&world, &[]);
        // Where each is by now counts as much as where it was.
        world.sync();
        world.agree().unwrap();
        world.check().unwrap();
        assert_eq!(world.read("out"), Some(a));
        assert_eq!(world.read("d/e/b"), Some(b));
        assert_eq!(world.read("d/into"), Some(number));
    }
}

#[test]
fn what_was_renamed_in_such_a_folder_keeps_its_name() {
    for world in kinds(98) {
        let (mut world, [folder, _], [a, b]) = with_a_folder(world);
        let id = there(&world, "d/a").unwrap();
        leave_out(&world, &[&folder]);
        fs::rename(world.path("d/a"), world.path("d/other")).unwrap();
        world.delete("d/e");
        leave_out(&world, &[]);
        world.sync();
        world.agree().unwrap();
        world.check().unwrap();
        assert_eq!(there(&world, "d/other"), Some(id));
        assert_eq!(world.read("d/other"), Some(a));
        assert_eq!(world.read("d/e/b"), Some(b));
    }
}

/// While an engine runs: at any step of the cycle that takes the folder away the user deletes the rest of it
/// and chooses it again.
#[test]
fn a_folder_chosen_again_at_any_step_comes_back_whole() {
    for after in 1.. {
        let (mut world, [folder, _], [a, b]) = with_a_folder(World::new(99));
        leave_out(&world, &[&folder]);
        world.feed();
        let mut worker = world.worker();
        let (database, drive) = (Arc::clone(&world.database), world.drive);
        let path = world.path("d");
        let user = Rc::clone(&world.user);
        let is_done = Rc::new(Cell::new(false));
        let done = Rc::clone(&is_done);
        let mut met = 0;
        on_steps(move |_| {
            met += 1;
            if met >= after
                && !done.get()
                && let Some(_turn) = database.idle_turn()
            {
                done.set(true);
                // With what is only a part of it, or its temporary names, the user is not concerned.
                if path.exists() {
                    user.borrow_mut().let_go.extend([a, b]);
                    user.borrow_mut()
                        .spared
                        .extend([(a, String::new()), (b, String::new())]);
                    fs::remove_dir_all(&path).unwrap();
                }
                database.store().set_exclusions(drive, &[]).unwrap();
            }
            Ok(())
        });
        let end = worker.cycle();
        unhook();
        let was_done = is_done.get();
        leave_out(&world, &[]);
        world.sync_with(&mut worker);
        let what = format!("after {after} steps, {end:?}");
        world.check().unwrap();
        world
            .agree()
            .unwrap_or_else(|problem| panic!("{what}: {problem}"));
        assert_eq!(world.names(), WHOLE, "{what}");
        let here = (world.read("d/a"), world.read("d/e/b"));
        assert_eq!(here, (Some(a), Some(b)), "{what}");
        assert!(world.fake.cloud().taken_away.is_empty(), "{what}");
        // Of what was gone in the very moment it was to go to the trash nobody knows where it is.
        let mut issues = worker.view.issues.iter();
        assert!(
            issues.all(|issue| issue.group == Group::ChangedInTrash),
            "{what}: {:?}",
            worker.view.issues
        );
        if !was_done {
            assert!(after > 10, "only {after} steps were met");
            break;
        }
    }
}

/// A page is no more than the rest of the folder: nobody asks about its document.
#[test]
fn a_page_deleted_in_a_folder_that_was_left_out_raises_no_question() {
    for restarts in [false, true] {
        let mut world = World::google(100);
        world.two_way = true;
        world.put(ROOT, "keep");
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let number = world.user.borrow_mut().new_content();
        let id = world.fake.cloud().add_document(&folder, "Plan", number);
        world.sync();
        leave_out(&world, &[&folder]);
        world.delete("d/Plan.html");
        leave_out(&world, &[]);
        if restarts {
            world.restart();
        }
        let worker = world.sync();
        let groups: Vec<Group> = worker.view.issues.iter().map(|issue| issue.group).collect();
        assert_eq!(groups, [Group::Documents]);
        assert_eq!(world.names(), ["d", "d/Plan.html", "keep"]);
        assert!(world.fake.cloud().nodes.contains_key(&id));
        world.check().unwrap();
    }
}

/// New files are uploaded before the copy here goes, and the end is told once.
#[test]
fn new_files_go_up_before_their_folder_leaves() {
    for world in kinds(101) {
        let (mut world, [folder, _], [a, b]) = with_a_folder(world);
        let new = world.write("d/new");
        fs::create_dir(world.path("d/sub")).unwrap();
        let deep = world.write("d/sub/deep");
        let edit = world.write("d/e/b");
        leave_out(&world, &[&folder]);
        let worker = world.sync();
        assert_eq!(world.names(), ["keep"]);
        assert_eq!(read_there(&world, "d/new"), Some(new));
        assert_eq!(read_there(&world, "d/sub/deep"), Some(deep));
        assert_eq!(read_there(&world, "d/e/b"), Some(edit));
        assert_eq!(world.trashed(), [a, edit, new, deep].into());
        assert!(!world.trashed().contains(&b));
        assert!(worker.view.issues.is_empty());
        let done = worker.view.activity.iter();
        let done: Vec<_> = done
            .filter(|one| matches!(one.what, Done::RemovedHere { .. } | Done::Trashed))
            .map(|one| (one.what.clone(), one.path.clone()))
            .collect();
        assert_eq!(
            done,
            [(Done::RemovedHere { stayed: 0 }, PathBuf::from("d"))]
        );
        world.check().unwrap();
        // It comes back with all of it.
        leave_out(&world, &[]);
        world.sync();
        world.agree().unwrap();
        assert_eq!(world.read("d/new"), Some(new));
    }
}

/// Another file there has the name already: nobody replaces it unseen.
#[test]
fn a_new_file_goes_up_beside_one_of_its_name() {
    let (mut world, [folder, _], _) = with_a_folder(World::new(102));
    leave_out(&world, &[&folder]);
    let (_, theirs) = world.put(&folder, "new");
    let mine = world.write("d/new");
    world.sync();
    assert_eq!(world.names(), ["keep"]);
    assert_eq!(read_there(&world, "d/new"), Some(theirs));
    let all = world.fake.cloud().map();
    let copy = all.iter().find(|(_, number)| **number == Some(mine));
    let (copy, _) = copy.expect("it went up first");
    let name = copy.strip_prefix("d").unwrap().to_str().unwrap();
    assert!(name.starts_with("new (conflict, laptop, 20"), "{name}");
    assert!(world.trashed().contains(&mine));
    world.check().unwrap();
}

/// What the drive does not take stays, is told, and is not tried in every cycle; the rest goes.
#[test]
fn what_the_drive_refuses_stays_when_its_folder_leaves() {
    let (mut world, [folder, _], _) = with_a_folder(World::new(103));
    let mine = world.write("d/new");
    leave_out(&world, &[&folder]);
    world.fake.cloud().moods = vec![Mood::Forbids];
    let mut worker = world.sync();
    assert_eq!(world.names(), ["d", "d/new", "keep"]);
    assert_eq!(world.read("d/new"), Some(mine));
    assert!(!world.trashed().contains(&mine));
    let ends = |worker: &Worker<Fake>| -> Vec<Done> {
        let done = worker.view.activity.iter().map(|one| one.what.clone());
        done.filter(|what| matches!(what, Done::RemovedHere { .. }))
            .collect()
    };
    assert_eq!(ends(&worker), [Done::RemovedHere { stayed: 1 }]);
    let is_told = |worker: &Worker<Fake>| {
        let mut issues = worker.view.issues.iter();
        issues.any(|issue| issue.group == Group::OnlyHere && issue.path == Path::new("d/new"))
    };
    assert!(is_told(&worker), "{:?}", worker.view.issues);
    for _ in 0..3 {
        *world.now.lock().unwrap() += 25 * 3600;
        world.sync_with(&mut worker);
        assert_eq!(world.read("d/new"), Some(mine));
        assert_eq!(ends(&worker).len(), 1, "told once");
        assert!(is_told(&worker));
        assert_eq!(world.fake.cloud().uploads, 0);
    }
    // Chosen again it is a new file as any other.
    leave_out(&world, &[]);
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "d/new"), Some(mine));
    world.agree().unwrap();
    world.check().unwrap();
}

/// With changes that only come from the drive nothing goes up: each file that stays is told by name, and goes
/// on being told.
#[test]
fn what_stays_is_told_by_name_also_where_nothing_goes_up() {
    let (mut world, [folder, _], [_, b]) = with_a_folder(World::new(110));
    world.two_way = false;
    let mut worker = world.sync();
    let edit = world.write("d/a");
    let new = world.write("d/new");
    leave_out(&world, &[&folder]);
    for _ in 0..3 {
        world.sync_with(&mut worker);
        assert_eq!(world.names(), ["d", "d/a", "d/new", "keep"]);
        assert_eq!(
            (world.read("d/a"), world.read("d/new")),
            (Some(edit), Some(new))
        );
        let issues = worker.view.issues.iter();
        let told: BTreeSet<&Path> = issues
            .filter(|issue| issue.group == Group::StaysHere)
            .map(|issue| issue.path.as_path())
            .collect();
        assert_eq!(told, [Path::new("d/a"), Path::new("d/new")].into());
        *world.now.lock().unwrap() += 25 * 3600;
    }
    assert!(world.trashed().contains(&b));
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// A file the drive gives no hash of is waited for, then it stays and the user is told why. One whose hash
/// comes meanwhile goes.
#[test]
fn a_file_the_drive_gives_no_hash_of_is_not_called_only_here() {
    for comes in [false, true] {
        let (mut world, [folder, _], [a, _]) = with_a_folder(World::new(111));
        let id = there(&world, "d/a").unwrap();
        let set = |world: &World, hashed| {
            let mut cloud = world.fake.cloud();
            let changed = cloud.touch();
            let node = cloud.nodes.get_mut(&id).unwrap();
            (node.hashed, node.changed) = (hashed, changed);
        };
        set(&world, false);
        world.sync();
        leave_out(&world, &[&folder]);
        let mut worker = world.worker();
        world.feed();
        assert_eq!(worker.cycle(), Ok(Next::Now));
        assert_eq!(world.read("d/a"), Some(a), "it waits");
        assert!(worker.view.issues.is_empty());
        if comes {
            set(&world, true);
        }
        world.sync_with(&mut worker);
        world.check().unwrap();
        if comes {
            assert_eq!(world.names(), ["keep"]);
            assert!(worker.view.issues.is_empty());
        } else {
            assert_eq!(world.read("d/a"), Some(a));
            let mut issues = worker.view.issues.iter();
            assert!(
                issues.any(
                    |issue| issue.group == Group::NotCompared && issue.path == Path::new("d/a")
                ),
                "{:?}",
                worker.view.issues
            );
        }
    }
}

/// The time both sides were in step comes with the revision of the tree it is of. The engine's own changes
/// move that on; a choice of folders that falls into the cycle does not.
#[test]
fn the_time_in_step_does_not_cover_a_choice_the_cycle_did_not_see() {
    let of_tree = |database: &Database, drive| {
        let store = database.store();
        store.tree(drive).status().unwrap().revision
    };
    for at in ["begin a round", "record what was changed there", "after it"] {
        let (mut world, [folder, _], _) = with_a_folder(World::new(116));
        let mut worker = world.worker();
        assert_eq!(worker.view.last_sync_revision, None);
        world.sync_with(&mut worker);
        worker.rest(Next::Rest);
        let first = of_tree(&world.database, world.drive);
        assert_eq!(worker.view.last_sync_revision, Some(first), "{at}");

        // The upload is taken into the tree, and nobody else wrote.
        world.write("one");
        worker.cycle().unwrap();
        worker.rest(Next::Rest);
        let second = of_tree(&world.database, world.drive);
        assert!(second > first, "{at}");
        assert_eq!(worker.view.last_sync_revision, Some(second), "{at}");

        world.write("two");
        let chosen = Rc::new(Cell::new(None));
        let choose = {
            let (chosen, database, drive) =
                (Rc::clone(&chosen), Arc::clone(&world.database), world.drive);
            move || {
                let mut store = database.store();
                store.set_exclusions(drive, &[item_id(&folder)]).unwrap();
                chosen.set(Some(store.tree(drive).status().unwrap().revision));
            }
        };
        let (falls, choose_now) = (Rc::clone(&chosen), choose.clone());
        crate::STEPS.set(Some(Box::new(move |step| {
            if step == at && falls.get().is_none() {
                choose_now();
            }
            Ok(())
        })));
        worker.cycle().unwrap();
        unhook();
        if chosen.get().is_none() {
            assert_eq!(at, "after it", "the step was not met");
            choose();
        }
        let chosen = chosen.get().unwrap();
        worker.rest(Next::Rest);
        let covered = worker.view.last_sync_revision.unwrap();
        assert!(covered < chosen, "{at}: {covered} and {chosen}");

        world.sync_with(&mut worker);
        worker.rest(Next::Rest);
        assert!(worker.view.last_sync_revision >= Some(chosen), "{at}");
        assert_eq!(world.names(), ["keep", "one", "two"], "{at}");
        world.check().unwrap();
    }
}

/// The files of a second folder are waited for as long as those of the first.
#[test]
fn each_folder_that_leaves_has_a_wait_for_hashes_of_its_own() {
    let mut world = both_ways(115);
    let folders = ["d", "e"].map(|name| world.fake.cloud().add(ROOT, name, None));
    let ids = folders.each_ref().map(|folder| world.put(folder, "a").0);
    world.sync();
    for id in &ids {
        let mut cloud = world.fake.cloud();
        let changed = cloud.touch();
        let node = cloud.nodes.get_mut(id).unwrap();
        (node.hashed, node.changed) = (false, changed);
    }
    let mut worker = world.sync();
    leave_out(&world, &[&folders[0]]);
    // While the change feed brings nothing no cycle counts.
    for _ in 0..20 {
        worker.cycle().unwrap();
    }
    let later = |world: &World, seconds: i64| *world.now.lock().unwrap() += seconds;
    for _ in 0..9 {
        later(&world, 60);
        world.feed();
        worker.cycle().unwrap();
    }
    let is_told = |worker: &Worker<Fake>, path: &str| {
        let mut issues = worker.view.issues.iter();
        issues.any(|issue| issue.group == Group::NotCompared && issue.path == Path::new(path))
    };
    assert!(!is_told(&worker, "d/a"));
    leave_out(&world, &[&folders[0], &folders[1]]);
    for _ in 0..9 {
        later(&world, 60);
        world.feed();
        worker.cycle().unwrap();
        assert!(!is_told(&worker, "e/a"), "it waits");
    }
    world.sync_with(&mut worker);
    assert!(is_told(&worker, "d/a") && is_told(&worker, "e/a"));
    assert_eq!(world.names(), ["d", "d/a", "e", "e/a"]);
}

/// Every page of the feed brings a cycle, so many can follow each other in no time, and the drive has not even
/// begun with the hash. A night without the drive is no wait either.
#[test]
fn a_hash_that_comes_late_is_waited_for_by_the_clock() {
    let mut world = both_ways(117);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (id, _) = world.put(&folder, "a");
    world.sync();
    let set = |world: &World, hashed| {
        let mut cloud = world.fake.cloud();
        let changed = cloud.touch();
        let node = cloud.nodes.get_mut(&id).unwrap();
        (node.hashed, node.changed) = (hashed, changed);
    };
    set(&world, false);
    let mut worker = world.sync();
    leave_out(&world, &[&folder]);
    let before = worker.view.feed_wanted;
    let waits = |world: &mut World, worker: &mut Worker<Fake>| {
        world.feed();
        worker.cycle().unwrap();
        assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
        assert_eq!(world.names(), ["d", "d/a"]);
    };
    for _ in 0..40 {
        waits(&mut world, &mut worker);
        *world.now.lock().unwrap() += 1;
    }
    assert_eq!(worker.view.feed_wanted, before + 1, "not with every cycle");
    *world.now.lock().unwrap() += 60;
    waits(&mut world, &mut worker);
    assert_eq!(worker.view.feed_wanted, before + 2);
    *world.now.lock().unwrap() += 12 * 3600;
    waits(&mut world, &mut worker);
    set(&world, true);
    world.sync_with(&mut worker);
    world.check().unwrap();
    assert!(world.names().is_empty(), "{:?}", world.names());
    assert!(worker.view.issues.is_empty());
}

/// The folder came back while nothing went to the drive, and then changes go both ways before the engine
/// looked: what is missing in it is still no deletion.
#[test]
fn a_folder_that_came_back_before_both_ways_begin_is_whole_again() {
    for world in kinds(112) {
        let (mut world, [folder, _], [a, b]) = with_a_folder(world);
        world.two_way = false;
        world.sync();
        leave_out(&world, &[&folder]);
        world.delete("d");
        leave_out(&world, &[]);
        world.two_way = true;
        let worker = world.sync();
        is_all_there(&world, &worker, (a, b), "both ways begin");
        let store = world.database.store();
        assert_eq!(
            store.tree(world.drive).returned().unwrap(),
            [] as [(asya_drive_state::ItemId, u64); 0]
        );
    }
}

/// A stop is open about other files while the folder is left out, deleted here and chosen again.
#[test]
fn a_folder_comes_back_whole_while_a_stop_is_open() {
    let (mut world, [folder, _], [a, b]) = with_a_folder(World::new(113));
    for n in 0..9 {
        world.put(ROOT, &format!("f{n}"));
    }
    let mut worker = world.sync();
    world.limits = Limits::new(30, 500).unwrap();
    worker.settings.limits = world.limits;
    for n in 0..5 {
        world.delete(&format!("f{n}"));
    }
    world.sync_with(&mut worker);
    assert_eq!(worker.view.stop.as_ref().unwrap().files.len(), 5);
    leave_out(&world, &[&folder]);
    world.delete("d");
    leave_out(&world, &[]);
    world.sync_with(&mut worker);
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!(stop.files.len(), 5, "nothing of the folder is in it");
    let answered = world.shared.desk().answer(stop.id, Verdict::Delete);
    assert_eq!(answered, Answered::Accepted);
    world.sync_with(&mut worker);
    world.agree().unwrap();
    world.check().unwrap();
    assert_eq!((world.read("d/a"), world.read("d/e/b")), (Some(a), Some(b)));
    assert_eq!(world.fake.cloud().trash.len(), 0);
}

/// Edited after it went up and before it went to the trash: the edit goes up too.
#[test]
fn a_new_file_edited_after_it_went_up_goes_up_again_before_its_folder_leaves() {
    for world in kinds(114) {
        let (mut world, [folder, _], _) = with_a_folder(world);
        let first = world.write("d/new");
        leave_out(&world, &[&folder]);
        let mut worker = world.worker();
        for _ in 0..10 {
            world.feed();
            if read_there(&world, "d/new").is_some() {
                break;
            }
            worker.cycle().unwrap();
        }
        assert_eq!(read_there(&world, "d/new"), Some(first));
        assert_eq!(world.read("d/new"), Some(first), "it is still here");
        let number = world.user.borrow_mut().new_content();
        write_at(&world, "mark what is about to be deleted", "d/new", number);
        world.sync_with(&mut worker);
        unhook();
        assert_eq!(world.names(), ["keep"]);
        assert_eq!(read_there(&world, "d/new"), Some(number));
        world.check().unwrap();
    }
}

/// What only waits, for the connection or for space, keeps its folder until it is up there.
#[test]
fn a_folder_waits_for_what_cannot_go_up_yet() {
    for mood in [Mood::Fails, Mood::Full, Mood::Locked] {
        let (mut world, [folder, _], _) = with_a_folder(World::new(104));
        let mine = world.write("d/new");
        leave_out(&world, &[&folder]);
        world.fake.cloud().moods = vec![mood];
        let mut worker = world.sync();
        assert_eq!(world.read("d/new"), Some(mine), "{mood:?}");
        assert!(world.path("d").exists() && !world.trashed().contains(&mine));
        let mut done = worker.view.activity.iter();
        assert!(
            !done.any(|one| matches!(one.what, Done::RemovedHere { .. })),
            "{mood:?}"
        );
        *world.now.lock().unwrap() += 25 * 3600;
        world.sync_with(&mut worker);
        assert_eq!(world.names(), ["keep"], "{mood:?}");
        assert_eq!(read_there(&world, "d/new"), Some(mine), "{mood:?}");
        world.check().unwrap();
    }
}

fn folder_that_leaves(world: World) -> Scene {
    let (world, [folder, _], [a, b]) = with_a_folder(world);
    let new = world.write("d/new");
    fs::create_dir(world.path("d/sub")).unwrap();
    let deep = world.write("d/sub/deep");
    leave_out(&world, &[&folder]);
    let keep = world.read("keep").unwrap();
    Scene {
        world,
        there: vec![("keep", keep)],
        gone: vec!["d"],
        here: Vec::new(),
        kept: vec![a, b, new, deep, keep],
        names: Some(1),
        gone_if_ended: Vec::new(),
    }
}

fn folder_that_comes_back(world: World) -> Scene {
    let (world, [folder, _], [a, b]) = with_a_folder(world);
    leave_out(&world, &[&folder]);
    world.delete("d/e");
    leave_out(&world, &[]);
    let keep = world.read("keep").unwrap();
    Scene {
        world,
        there: vec![("keep", keep), ("d/a", a), ("d/e/b", b)],
        gone: Vec::new(),
        here: Vec::new(),
        kept: vec![a, keep],
        names: Some(5),
        gone_if_ended: Vec::new(),
    }
}

/// Folders that leave, and that come back, on both kinds of drives, and how many steps each takes at least.
const CHOICES: [(fn() -> Scene, usize); 4] = [
    (|| folder_that_leaves(World::new(105)), 15),
    (|| folder_that_leaves(World::google(106)), 15),
    (|| folder_that_comes_back(World::new(107)), 6),
    (|| folder_that_comes_back(World::google(108)), 6),
];

#[test]
fn a_choice_comes_to_its_end_after_any_step() {
    std::thread::scope(|scope| {
        for (scene, least) in CHOICES {
            for event in [Event::Crash, Event::Fails, Event::Refuses(13), Event::Stop] {
                scope.spawn(move || every_step_of(scene, Hit::At(event), least));
            }
        }
    });
}

#[test]
fn a_choice_comes_to_its_end_after_any_write_of_the_database() {
    std::thread::scope(|scope| {
        for (scene, _) in CHOICES {
            for how in [StateStop::Crash, StateStop::DiskFull] {
                scope.spawn(move || every_step_of(scene, Hit::Database(how), 3));
            }
        }
    });
}

/// A file the drive will not take, or not send, as it holds malware: which way it was to go is told.
#[test]
fn of_malware_the_way_is_told() {
    let mut world = both_ways(109);
    world.put(ROOT, "keep");
    world.sync();
    world.put(ROOT, "coming");
    world.fake.cloud().moods = vec![Mood::Malware];
    let mut worker = world.sync();
    let told = |worker: &Worker<Fake>| -> Vec<_> {
        let issues = worker.view.issues.iter();
        let issues = issues.map(|issue| (issue.group, issue.way, issue.path.clone()));
        issues.collect()
    };
    let coming = (Group::Malware, Some(Way::Down), PathBuf::from("coming"));
    assert_eq!(told(&worker), std::slice::from_ref(&coming));
    assert!(world.read("coming").is_none());

    let mine = world.write("going");
    world.fake.cloud().moods = vec![Mood::Malware];
    world.sync_with(&mut worker);
    let going = (Group::Malware, Some(Way::Up), PathBuf::from("going"));
    assert_eq!(told(&worker), [coming.clone(), going.clone()]);
    assert_eq!(world.read("going"), Some(mine));
    // It is known after a restart too, and tried again only when it changes.
    drop(worker);
    world.restart();
    let worker = world.sync();
    assert_eq!(told(&worker), [coming, going]);
    assert_eq!(world.fake.cloud().uploads, 0);
}

fn one_of_each_there() -> Scene {
    let mut world = both_ways(88);
    world.put(ROOT, "edited");
    let (_, stays) = world.put(ROOT, "moved");
    let folder = world.fake.cloud().add(ROOT, "kept", None);
    let (_, inner) = world.put(&folder, "inner");
    world.sync();
    let mine = world.write("edited");
    fs::create_dir(world.path("new")).unwrap();
    let fresh = world.write("new/fresh");
    fs::rename(world.path("moved"), world.path("new/moved")).unwrap();
    fs::rename(world.path("kept"), world.path("renamed")).unwrap();
    Scene {
        world,
        there: vec![
            ("edited", mine),
            ("new/fresh", fresh),
            ("new/moved", stays),
            ("renamed/inner", inner),
        ],
        gone: vec!["moved", "kept"],
        here: Vec::new(),
        kept: vec![mine, fresh, stays, inner],
        names: Some(6),
        gone_if_ended: Vec::new(),
    }
}

fn swapped_here() -> Scene {
    let mut world = both_ways(89);
    let (_, first) = world.put(ROOT, "a");
    let (_, second) = world.put(ROOT, "b");
    world.sync();
    fs::rename(world.path("a"), world.path("x")).unwrap();
    fs::rename(world.path("b"), world.path("a")).unwrap();
    fs::rename(world.path("x"), world.path("b")).unwrap();
    Scene {
        world,
        there: vec![("a", second), ("b", first)],
        gone: Vec::new(),
        here: Vec::new(),
        kept: vec![first, second],
        names: Some(2),
        gone_if_ended: Vec::new(),
    }
}

fn deleted_here() -> Scene {
    let mut world = both_ways(90);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let inner = world.fake.cloud().add(&folder, "e", None);
    world.put(&folder, "one");
    world.put(&inner, "two");
    world.put(ROOT, "alone");
    let (_, keep) = world.put(ROOT, "keep");
    world.sync();
    world.delete("d");
    world.delete("alone");
    Scene {
        world,
        there: vec![("keep", keep)],
        gone: Vec::new(),
        here: Vec::new(),
        kept: vec![keep],
        names: None,
        gone_if_ended: vec!["d", "alone"],
    }
}

fn changed_on_both_sides() -> Scene {
    let mut world = both_ways(91);
    let (both, _) = world.put(ROOT, "both");
    let (gone, _) = world.put(ROOT, "gone");
    let (_, stays) = world.put(ROOT, "stays");
    world.sync();
    let mine = world.write("both");
    let theirs = world.edit_there(&both);
    // Deleted there and edited here: the edit wins.
    let edit = world.write("gone");
    world.fake.cloud().remove(&gone);
    // The same new folder on both sides.
    let folder = world.fake.cloud().add(ROOT, "folder", None);
    let (_, there) = world.put(&folder, "there");
    fs::create_dir(world.path("folder")).unwrap();
    let here = world.write("folder/here");
    Scene {
        world,
        there: vec![
            ("both", theirs),
            ("gone", edit),
            ("stays", stays),
            ("folder/there", there),
            ("folder/here", here),
        ],
        gone: Vec::new(),
        here: vec![mine],
        kept: vec![mine, edit, stays, here],
        names: None,
        gone_if_ended: Vec::new(),
    }
}

const BOTH_WAYS: [(fn() -> Scene, usize); 4] = [
    (one_of_each_there, 15),
    (swapped_here, 10),
    (deleted_here, 10),
    (changed_on_both_sides, 20),
];

#[test]
fn changes_there_come_to_their_end_after_any_step() {
    std::thread::scope(|scope| {
        for (scene, least) in BOTH_WAYS {
            for event in [Event::Crash, Event::Fails, Event::Refuses(13), Event::Stop] {
                scope.spawn(move || every_step_of(scene, Hit::At(event), least));
            }
        }
    });
}

#[test]
fn changes_there_come_to_their_end_after_any_write_of_the_database() {
    std::thread::scope(|scope| {
        for (scene, _) in BOTH_WAYS {
            for how in [StateStop::Crash, StateStop::DiskFull] {
                scope.spawn(move || every_step_of(scene, Hit::Database(how), 3));
            }
        }
    });
}

/// A work account's drive makes an empty file when it opens an upload session, and lists it only later. The program ended
/// before it heard of the session.
#[test]
fn an_empty_file_the_drive_began_becomes_the_file_that_was_to_go_there() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Then {
        Nothing,
        Renamed,
        Edited,
        Deleted,
        /// Somebody put something into the file there.
        Filled,
    }
    use Then::{Deleted, Edited, Filled, Nothing, Renamed};
    quiet_crashes();
    let mut begun = 0;
    for then in [Nothing, Renamed, Edited, Deleted, Filled] {
        for after in 1.. {
            let mut world = World::new(71);
            world.two_way = true;
            world.put(ROOT, "keep");
            let mut worker = world.sync();
            let mut number = world.write("a");
            worker.note(Message::Look);
            world.hook(after, Event::Crash);
            let crashed = catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err();
            unhook();
            drop(worker);
            if !crashed {
                break;
            }
            let was_asked = !(world.database.store().uploads(world.root).unwrap()).is_empty();
            let is_there = |world: &World| {
                let cloud = world.fake.cloud();
                cloud.nodes.values().any(|node| node.name == "a")
            };
            world.restart();
            if !was_asked || is_there(&world) {
                continue;
            }
            begun += 1;
            let id = world.fake.cloud().add(ROOT, "a", Some(NOTHING));
            let mut name = "a";
            match then {
                Nothing => {}
                Renamed => {
                    fs::rename(world.path("a"), world.path("b")).unwrap();
                    name = "b";
                }
                Edited => number = world.write("a"),
                Deleted => world.delete("a"),
                Filled => {
                    world.edit_there(&id);
                }
            }
            let mut worker = world.worker();
            world.sync_with(&mut worker);
            *world.now.lock().unwrap() += 400;
            world.sync_with(&mut worker);
            let about = format!("{then:?} after {after}: {:?}", world.names());
            let pairs = world
                .database
                .store()
                .conflicts(world.root, None, 9)
                .unwrap();
            let there: Vec<(String, Option<usize>)> = {
                let cloud = world.fake.cloud();
                let files = cloud.nodes.values().filter(|node| node.name != "keep");
                files
                    .filter(|node| node.content.is_some())
                    .map(|node| (node.name.clone(), node.content))
                    .collect()
            };
            match then {
                Filled => {
                    assert_eq!(pairs.len(), 1, "{about}");
                    assert!(
                        there.iter().any(|(_, content)| *content == Some(number)),
                        "{about}"
                    );
                }
                // As with a file that arrived whole: nobody saw the user delete it, so it comes back.
                Deleted => {
                    assert!(pairs.is_empty(), "{about}");
                    assert_eq!(there, [("a".to_owned(), Some(NOTHING))], "{about}");
                }
                _ => {
                    assert!(pairs.is_empty(), "{about}");
                    assert_eq!(there, [(name.to_owned(), Some(number))], "{about}");
                    assert_eq!(world.read(name), Some(number), "{about}");
                }
            }
        }
    }
    assert!(begun >= 5, "{begun}");
}
