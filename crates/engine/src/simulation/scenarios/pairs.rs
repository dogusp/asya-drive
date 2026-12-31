//! Conflicts whose two versions are both here, and what the user makes of them.

use asya_drive_state::ConflictNote;

use super::{
    both_ways::{both_ways, kinds, leave_out, read_there},
    *,
};
use crate::{Conflict, KeepAnswer, conflicts::conflict, view::Done};

/// "a" was edited on both sides: what is there, its id, and the numbers of this computer's version and of
/// the drive's.
fn edited_twice(mut world: World) -> (World, String, usize, usize) {
    world.two_way = true;
    let (id, _) = world.put(ROOT, "a");
    world.sync();
    let mine = world.write("a");
    let theirs = world.edit_there(&id);
    (world, id, mine, theirs)
}

/// The same, with both versions on both sides.
fn conflicting(world: World) -> (World, String, usize, usize) {
    let (mut world, id, mine, theirs) = edited_twice(world);
    world.sync();
    (world, id, mine, theirs)
}

fn all(world: &World) -> Vec<Conflict> {
    let reader = world.database.store().reader().unwrap();
    let page = conflicts(&reader, world.drive, world.root, None, 10).unwrap();
    assert_eq!(page.next, None);
    page.conflicts
}

fn only(world: &World) -> Conflict {
    let mut all = all(world);
    assert_eq!(all.len(), 1, "{all:?}");
    all.remove(0)
}

/// The user wants `keep` of the pair as it is shown now.
fn want(world: &World, keep: Keep) -> KeepAnswer {
    let shown = only(world);
    want_of(world, &shown, keep)
}

fn want_of(world: &World, shown: &Conflict, keep: Keep) -> KeepAnswer {
    let number = |path: &Path| world.read(path.to_str().unwrap());
    let versions = (number(&shown.local.path), number(&shown.remote.path));
    let key = (world.drive, world.root);
    let (seen, may_write) = (&shown.generation, || true);
    let answer = keep_version(&world.database, key, shown.key, seen, keep, may_write).unwrap();
    if answer == KeepAnswer::Accepted {
        world.user.borrow_mut().keeps(shown.key, keep, versions);
    }
    answer
}

/// Only `number` is left of the two, on both sides and under the file's name, and nobody is asked anything.
fn is_settled(world: &World, worker: &Worker<Fake>, number: usize, what: &str) {
    world.check().unwrap();
    world
        .agree()
        .unwrap_or_else(|problem| panic!("{what}: {problem}"));
    assert_eq!(world.names(), ["a"], "{what}");
    assert_eq!(world.read("a"), Some(number), "{what}");
    assert!(all(world).is_empty(), "{what}");
    let store = world.database.store();
    assert_eq!(store.count_conflicts(world.root).unwrap().all, 0, "{what}");
    drop(store);
    assert!(worker.view.stop.is_none(), "{what}");
    let issues = &worker.view.issues;
    assert!(issues.is_empty(), "{what}: {issues:?}");
}

/// Both versions are still here and there.
fn both_stay(world: &World, note: Option<ConflictNote>, what: &str) {
    world.check().unwrap();
    world
        .agree()
        .unwrap_or_else(|problem| panic!("{what}: {problem}"));
    assert_eq!(world.names().len(), 2, "{what}");
    let left = only(world);
    assert_eq!((left.note, left.under_way), (note, None), "{what}");
}

#[test]
fn both_versions_are_listed_and_the_list_says_what_is_where() {
    for world in kinds(120) {
        let (mut world, id, mine, theirs) = conflicting(world);
        let shown = only(&world);
        assert_eq!(shown.remote.path, Path::new("a"));
        assert_eq!(world.read("a"), Some(theirs));
        let copy = shown.local.path.to_str().unwrap().to_owned();
        assert!(copy.starts_with("a (conflict, laptop, 20"), "{copy}");
        assert_eq!(world.read(&copy), Some(mine));
        assert!(shown.uploaded && !shown.reviewed);
        assert_eq!((shown.under_way, shown.note), (None, None));
        assert_eq!(shown.local.size, content(mine).len() as u64);
        assert_eq!(shown.happened, *world.now.lock().unwrap());
        // Nothing happens to it by itself, nor by being looked at.
        let mut worker = world.sync();
        let before = world.shared.conflicts_seen();
        world.sync_with(&mut worker);
        assert_eq!(world.shared.conflicts_seen(), before);
        assert_eq!(only(&world), shown);
        // Any change of either side makes another generation, and is told.
        world.edit_there(&id);
        world.sync_with(&mut worker);
        assert_ne!(only(&world).generation, shown.generation);
        assert!(world.shared.conflicts_seen() > before);
    }
}

/// The user gave the drive's version another name, and then keeps the one of this computer. It gets that name as a new
/// version of the same item, which has its history, its links and its sharing still.
#[test]
fn the_kept_version_of_a_file_that_was_moved_is_its_next_version() {
    for world in kinds(190) {
        let (mut world, id, mine, _) = conflicting(world);
        let mut worker = world.sync();
        fs::rename(world.path("a"), world.path("b")).unwrap();
        // The drive does not take the new name, so the base has the old one while the version is kept.
        world.fake.cloud().moods.push(Mood::Offline);
        assert!(worker.cycle().is_err());
        assert_eq!(only(&world).remote.path, Path::new("b"));
        let known = (world.database.store()).base_item(world.root, &item_id(&id));
        assert_eq!(known.unwrap().unwrap().name.as_str(), "a");
        assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
        world.sync_with(&mut worker);
        world.check().unwrap();
        world.agree().unwrap();
        assert_eq!(world.names(), ["b"]);
        assert_eq!(world.read("b"), Some(mine));
        let there = world
            .fake
            .cloud()
            .nodes
            .get(&id)
            .and_then(|node| node.content);
        assert_eq!(there, Some(mine), "the same item");
        assert_eq!(all(&world), []);
    }
}

/// Google's counter goes up for a share or a comment, and for things of its own: the user is not asked
/// again for that, neither before they choose nor after.
#[test]
fn a_counter_that_goes_up_by_itself_ends_no_choice() {
    for keep in [Keep::Drive, Keep::Here] {
        let (mut world, _, mine, theirs) = conflicting(World::google(161));
        let count = |world: &World| {
            let mut cloud = world.fake.cloud();
            let ids: Vec<String> = cloud.nodes.keys().cloned().collect();
            for id in ids {
                let changed = cloud.touch();
                cloud.nodes.get_mut(&id).unwrap().changed = changed;
            }
        };
        let shown = only(&world);
        count(&world);
        let mut worker = world.sync();
        assert_eq!(only(&world), shown, "{keep:?}");
        assert_eq!(want_of(&world, &shown, keep), KeepAnswer::Accepted);
        count(&world);
        world.sync_with(&mut worker);
        let kept = if keep == Keep::Drive { theirs } else { mine };
        is_settled(&world, &worker, kept, "counted");
    }
}

/// At the next step `at` the user says something else of their one conflict: to keep a version, or both.
fn changes_their_mind(world: &World, at: &'static str, says: Option<Keep>) -> Rc<Cell<bool>> {
    let (database, key) = (Arc::clone(&world.database), (world.drive, world.root));
    let (user, has_spoken) = (Rc::clone(&world.user), Rc::new(Cell::new(false)));
    let speaks = Rc::clone(&has_spoken);
    crate::STEPS.set(Some(Box::new(move |step| {
        if step != at || speaks.replace(true) {
            return Ok(());
        }
        let reader = database.store().reader().unwrap();
        let mut page = conflicts(&reader, key.0, key.1, None, 10).unwrap();
        let shown = page.conflicts.remove(0);
        if let Some(keep) = says {
            let mut user = user.borrow_mut();
            let number = |path: &Path| number_of(&fs::read(user.root.join(path)).unwrap());
            let versions = (number(&shown.local.path), number(&shown.remote.path));
            let seen = &shown.generation;
            let answer = keep_version(&database, key, shown.key, seen, keep, || true);
            assert_eq!(answer.unwrap(), KeepAnswer::Accepted);
            user.keeps(shown.key, keep, versions);
        } else {
            let withdrawn = database.store().withdraw_conflict(key.1, shown.key);
            assert_eq!(withdrawn.unwrap(), Decided::Done, "nothing was begun");
            user.borrow_mut().kept.remove(&shown.key);
        }
        Ok(())
    })));
    has_spoken
}

/// The files are compared for a while, and meanwhile the user changes their mind: only the last word counts.
#[test]
fn a_choice_that_changes_during_the_look_is_the_one_that_is_done() {
    let other = |keep| match keep {
        Keep::Drive => Keep::Here,
        Keep::Here => Keep::Drive,
    };
    for first in [Keep::Drive, Keep::Here] {
        for then in [Some(other(first)), None] {
            for uploaded in [false, true] {
                for world in kinds(163) {
                    let what = format!("{first:?}, then {then:?}, uploaded: {uploaded}");
                    let (mut world, id, mine, theirs) = edited_twice(world);
                    let mut worker = world.worker();
                    world.feed();
                    if uploaded {
                        world.sync_with(&mut worker);
                    }
                    while all(&world).is_empty() {
                        worker.cycle().unwrap();
                    }
                    assert_eq!(only(&world).uploaded, uploaded, "{what}");
                    assert_eq!(want(&world, first), KeepAnswer::Accepted, "{what}");
                    let spoken = changes_their_mind(&world, "begin to keep a version", then);
                    worker.cycle().unwrap();
                    unhook();
                    assert!(spoken.get(), "{what}: the step was not met");
                    // Nothing was done for the word before.
                    assert_eq!(world.names().len(), 2, "{what}");
                    let versions = [mine, theirs].into();
                    assert!(world.trashed().is_disjoint(&versions), "{what}");
                    let now = only(&world);
                    assert_eq!((now.under_way, now.note), (then, None), "{what}");

                    world.sync_with(&mut worker);
                    let Some(last) = then else {
                        both_stay(&world, None, &what);
                        continue;
                    };
                    let kept = if last == Keep::Drive { theirs } else { mine };
                    is_settled(&world, &worker, kept, &what);
                    assert_eq!(world.fake.cloud().shown(&id), Some(kept), "{what}");
                    let told = |keep| {
                        let mut all = worker.view.activity.iter();
                        all.any(|one| one.what == Done::VersionKept(keep))
                    };
                    assert!(told(last) && !told(first), "{what}");
                }
            }
        }
    }
}

/// The engine is about to say that the versions changed, and the user has just chosen among the new ones.
#[test]
fn a_new_choice_is_not_given_up_with_the_one_before() {
    for keep in [Keep::Drive, Keep::Here] {
        for world in kinds(164) {
            let what = format!("{keep:?}");
            let (mut world, id, _, theirs) = conflicting(world);
            let copy = only(&world).local.path;
            assert_eq!(want(&world, keep), KeepAnswer::Accepted, "{what}");
            let mine = world.write(copy.to_str().unwrap());
            world.feed();
            let mut worker = world.worker();
            let spoken = changes_their_mind(&world, "give up keeping a version", Some(keep));
            worker.cycle().unwrap();
            unhook();
            assert!(spoken.get(), "{what}: the step was not met");
            let now = only(&world);
            assert_eq!((now.under_way, now.note), (Some(keep), None), "{what}");
            world.sync_with(&mut worker);
            let kept = if keep == Keep::Drive { theirs } else { mine };
            is_settled(&world, &worker, kept, &what);
            assert_eq!(world.fake.cloud().shown(&id), Some(kept), "{what}");
        }
    }
}

/// The disk hangs while a version is looked at: everybody else goes on with the database. What changed
/// meanwhile counts, and nothing is written for somebody who does not wait any more.
#[test]
fn a_look_that_hangs_keeps_the_database_from_nobody() {
    const LOOK: &str = "look at both versions";
    // A change after it is found only where it is written.
    const LOOKED: &str = "looked at both versions";
    enum Meanwhile {
        Syncs,
        Edited,
        /// What the user wanted before begins.
        Begins,
        /// It is done here, so one file is gone.
        IsHere,
    }
    use Meanwhile::{Begins, Edited, IsHere, Syncs};
    for (at, meanwhile, may, expected) in [
        (LOOK, Syncs, true, (KeepAnswer::Accepted, 1)),
        (LOOK, Syncs, false, (KeepAnswer::TooLate, 1)),
        (LOOK, Edited, true, (KeepAnswer::Changed, 0)),
        (LOOKED, Edited, true, (KeepAnswer::Changed, 1)),
        (LOOK, Begins, true, (KeepAnswer::UnderWay, 1)),
        (LOOKED, Begins, true, (KeepAnswer::UnderWay, 1)),
        (LOOK, IsHere, true, (KeepAnswer::UnderWay, 0)),
        (LOOKED, IsHere, true, (KeepAnswer::UnderWay, 1)),
    ] {
        let (mut world, id, ..) = conflicting(World::new(162));
        let shown = only(&world);
        if matches!(meanwhile, Begins | IsHere) {
            assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
            world.feed();
        }
        let (database, key) = (Arc::clone(&world.database), (world.drive, world.root));
        let (pair, seen) = (shown.key, shown.generation.clone());
        let (looks, is_looking) = mpsc::channel();
        let (goes_on, may_go_on) = mpsc::channel::<()>();
        let asking = std::thread::spawn(move || {
            crate::STEPS.set(Some(Box::new(move |step| {
                if step == at {
                    looks.send(()).unwrap();
                    // It ends too when the test has failed and nobody is there any more.
                    let _ = may_go_on.recv();
                }
                Ok(())
            })));
            let mut asked = 0;
            let may_write = || {
                asked += 1;
                may
            };
            let answer = keep_version(&database, key, pair, &seen, Keep::Drive, may_write);
            (answer.unwrap(), asked)
        });
        is_looking.recv().unwrap();
        let is_free = world.database.idle_turn().is_some();
        assert!(is_free, "the look holds the database");
        match meanwhile {
            Syncs => {
                world.write("another");
                world.sync();
                assert!(read_there(&world, "another").is_some());
            }
            // The files here stay as they are: only the drive's tree tells.
            Edited => {
                world.edit_there(&id);
                world.feed();
            }
            Begins => {
                let mut store = world.database.store();
                let begun = store.begin_conflict(key.1, pair, Keep::Here, &shown.generation);
                assert!(begun.unwrap());
            }
            IsHere => {
                world.fake.cloud().moods = vec![Mood::Offline];
                let end = world.worker().cycle();
                assert_eq!(end, Err(Halt::Drive(DriveError::Offline)));
                assert_eq!(world.names(), ["a"]);
            }
        }
        goes_on.send(()).unwrap();
        assert_eq!(asking.join().unwrap(), expected);
        world.check().unwrap();
        let wanted = match meanwhile {
            Syncs if may => Some(Keep::Drive),
            Syncs | Edited => None,
            Begins => Some(Keep::Here),
            // It is not shown any more.
            IsHere => continue,
        };
        assert_eq!(only(&world).under_way, wanted);
    }
}

#[test]
fn reviewing_touches_no_file() {
    let (mut world, ..) = conflicting(World::new(121));
    let shown = only(&world);
    let mut store = world.database.store();
    let reviewed = store.review_conflict(world.root, shown.key).unwrap();
    assert_eq!(reviewed, Decided::Done);
    drop(store);
    world.sync();
    let now = only(&world);
    assert!(now.reviewed);
    assert_eq!(now.generation, shown.generation);
    both_stay(&world, None, "reviewed");
}

#[test]
fn the_drives_version_is_kept() {
    for world in kinds(122) {
        let (mut world, id, mine, theirs) = conflicting(world);
        // One deletion is more than these allow without a word.
        world.limits = Limits::new(1, 1).unwrap();
        assert_eq!(want(&world, Keep::Drive), KeepAnswer::Accepted);
        assert_eq!(only(&world).under_way, Some(Keep::Drive));
        let worker = world.sync();
        is_settled(&world, &worker, theirs, "the drive's");
        assert!(world.trashed().contains(&mine));
        let there = world.fake.cloud().shown(&id);
        assert_eq!(there, Some(theirs), "the same item");
        let told = Done::VersionKept(Keep::Drive);
        assert!(worker.view.activity.iter().any(|one| one.what == told));
    }
}

/// The item stays the same one there: with its history, its links and whoever it is shared with.
#[test]
fn this_computers_version_is_kept_as_a_new_version_of_the_item() {
    for world in kinds(123) {
        let (mut world, id, mine, theirs) = conflicting(world);
        world.limits = Limits::new(1, 1).unwrap();
        assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
        let worker = world.sync();
        is_settled(&world, &worker, mine, "this computer's");
        assert!(world.trashed().contains(&theirs));
        let there = world.fake.cloud().shown(&id);
        assert_eq!(there, Some(mine), "the same item");
    }
}

/// Its copy there does not go before the drive has the version in its first place.
#[test]
fn the_uploaded_copy_goes_only_after_the_new_version_is_there() {
    let (mut world, id, mine, theirs) = conflicting(World::new(124));
    assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
    world.fake.cloud().moods = vec![Mood::Locked];
    let mut worker = world.sync();
    assert_eq!(world.fake.cloud().shown(&id), Some(theirs));
    let both = world.fake.cloud().map();
    assert!(both.values().any(|number| *number == Some(mine)));
    assert_eq!(
        (world.names(), world.read("a")),
        (vec!["a".to_owned()], Some(mine))
    );
    world.check().unwrap();
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    is_settled(&world, &worker, mine, "in the end");
}

/// The user wants what they saw: something else is not touched, whenever it changed.
#[test]
fn a_version_that_changed_since_is_left_alone() {
    for keep in [Keep::Drive, Keep::Here] {
        for (after, changes) in [
            (false, "here"),
            (true, "here"),
            (false, "there"),
            (true, "there"),
        ] {
            let what = format!("{keep:?}, {changes}, after the request: {after}");
            let (mut world, id, ..) = conflicting(World::new(125));
            let shown = only(&world);
            let copy = shown.local.path.to_str().unwrap().to_owned();
            if after {
                assert_eq!(want(&world, keep), KeepAnswer::Accepted, "{what}");
            }
            if changes == "here" {
                world.write(&copy);
            } else {
                world.edit_there(&id);
                world.feed();
            }
            if after {
                world.sync();
                both_stay(&world, Some(ConflictNote::Changed), &what);
            } else {
                assert_eq!(want_of(&world, &shown, keep), KeepAnswer::Changed, "{what}");
                world.sync();
                both_stay(&world, None, &what);
            }
        }
    }
}

/// A program changed the copy and left its size and its time as they were.
#[test]
fn a_change_the_time_does_not_tell_is_found_by_the_hash() {
    let (mut world, ..) = conflicting(World::new(126));
    let shown = only(&world);
    let path = world.path(shown.local.path.to_str().unwrap());
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    let before = fs::read(&path).unwrap();
    assert_eq!(want(&world, Keep::Drive), KeepAnswer::Accepted);
    let bytes = {
        let mut user = world.user.borrow_mut();
        let number = std::iter::repeat_with(|| user.new_content())
            .find(|&number| content(number).len() == before.len())
            .unwrap();
        user.edited(number_of(&before), number);
        user.own.insert(number);
        content(number)
    };
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    (&file).write_all(&bytes).unwrap();
    file.set_modified(time).unwrap();
    drop(file);
    world.sync();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(only(&world).note, Some(ConflictNote::Changed));
}

#[test]
fn a_refusing_trash_leaves_both_and_says_so() {
    for keep in [Keep::Drive, Keep::Here] {
        let (mut world, ..) = conflicting(World::new(127));
        assert_eq!(want(&world, keep), KeepAnswer::Accepted);
        refuse(&["move to the trash"]);
        world.sync();
        unhook();
        both_stay(&world, Some(ConflictNote::TrashRefused), "refused");
        assert_eq!(world.fake.cloud().taken_away, [] as [(usize, &str); 0]);
        // The user tries again, once it works.
        let number = match keep {
            Keep::Drive => world.read("a"),
            Keep::Here => world.read(only(&world).local.path.to_str().unwrap()),
        };
        assert_eq!(want(&world, keep), KeepAnswer::Accepted);
        let worker = world.sync();
        is_settled(&world, &worker, number.unwrap(), "at last");
    }
}

/// A copy the drive never took is this file only. The user's word for an uploaded one does not cover it, nor
/// the other way round.
#[test]
fn a_copy_that_is_nowhere_else_is_another_generation() {
    let (mut world, ..) = edited_twice(World::new(128));
    world.fake.cloud().moods = vec![Mood::Forbids, Mood::Fine];
    let mut worker = world.sync();
    let alone = only(&world);
    assert!(!alone.uploaded);
    *world.now.lock().unwrap() += 25 * 3600;
    worker.issues.retry_now();
    world.sync_with(&mut worker);
    let shown = only(&world);
    assert!(shown.uploaded);
    assert_ne!(shown.generation, alone.generation);
    assert_eq!(want_of(&world, &alone, Keep::Drive), KeepAnswer::Changed);

    let (mut world, ..) = edited_twice(World::new(129));
    // The first request is for the drive's version.
    world.fake.cloud().moods = vec![Mood::Forbids, Mood::Fine];
    world.sync();
    assert!(!only(&world).uploaded);
    assert_eq!(want(&world, Keep::Drive), KeepAnswer::Accepted);
    let worker = world.sync();
    is_settled(&world, &worker, world.read("a").unwrap(), "never uploaded");
}

/// While nothing may change on the drive, only what does not need that is offered: letting go of a copy that
/// is nowhere but here.
#[test]
fn a_root_that_only_downloads_offers_what_stays_here() {
    for is_uploaded in [false, true] {
        let (mut world, _, mine, theirs) = edited_twice(World::new(130));
        world.two_way = is_uploaded;
        world.sync();
        world.two_way = false;
        world.sync();
        let shown = only(&world);
        assert_eq!(shown.uploaded, is_uploaded);
        let drive = world.fake.cloud().nodes.clone();
        assert_eq!(want(&world, Keep::Here), KeepAnswer::NotOffered);
        let answer = want(&world, Keep::Drive);
        world.sync();
        assert_eq!(world.fake.cloud().nodes, drive);
        assert_eq!(world.read("a"), Some(theirs));
        if is_uploaded {
            assert_eq!(answer, KeepAnswer::NotOffered);
            assert_eq!(only(&world), shown);
        } else {
            assert_eq!(answer, KeepAnswer::Accepted);
            assert_eq!(world.names(), ["a"]);
            assert!(world.trashed().contains(&mine));
            assert_eq!(all(&world), [] as [crate::conflicts::Conflict; 0]);
        }
    }
}

/// Moved, renamed and saved anew by an editor, also while no engine runs.
#[test]
fn the_pair_follows_its_files() {
    for world in kinds(131) {
        let (mut world, _, mine, theirs) = conflicting(world);
        let shown = only(&world);
        fs::create_dir(world.path("d")).unwrap();
        fs::rename(world.path("a"), world.path("d/new name")).unwrap();
        fs::rename(
            world.path(shown.local.path.to_str().unwrap()),
            world.path("mine"),
        )
        .unwrap();
        world.user.borrow_mut().moved.extend([mine, theirs]);
        world.restart();
        world.sync();
        let moved = only(&world);
        assert_eq!(moved.key, shown.key);
        assert_eq!(moved.remote.path, Path::new("d/new name"));
        assert_eq!(moved.local.path, Path::new("mine"));

        // An editor writes a new file over the old one.
        let number = world.user.borrow_mut().new_content();
        world.user.borrow_mut().edited(Some(mine), number);
        fs::write(world.path("mine.tmp"), content(number)).unwrap();
        fs::rename(world.path("mine.tmp"), world.path("mine")).unwrap();
        world.user.borrow_mut().own.insert(number);
        world.sync();
        let saved = only(&world);
        assert_eq!(saved.key, shown.key);
        assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
        world.sync();
        world.agree().unwrap();
        world.check().unwrap();
        assert_eq!(world.names(), ["d", "d/new name"]);
        assert_eq!(world.read("d/new name"), Some(number));
    }
}

/// What the user wanted is done once the files are found again.
#[test]
fn a_file_moved_after_the_request_is_found_first() {
    let (mut world, _, mine, theirs) = conflicting(World::new(132));
    let copy = only(&world).local.path;
    assert_eq!(want(&world, Keep::Drive), KeepAnswer::Accepted);
    fs::rename(world.path(copy.to_str().unwrap()), world.path("elsewhere")).unwrap();
    world.user.borrow_mut().moved.insert(mine);
    world.sync();
    world.check().unwrap();
    world.agree().unwrap();
    assert_eq!(world.read("a"), Some(theirs));
    assert_eq!(world.names(), ["a"]);
    assert_eq!(all(&world), [] as [crate::conflicts::Conflict; 0]);
}

#[test]
fn a_pair_of_which_one_is_gone_is_over() {
    for (gone_there, original) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut world, id, ..) = conflicting(World::new(133));
        let copy = only(&world).local.path;
        let copy = copy.to_str().unwrap();
        if gone_there {
            let twin = {
                let cloud = world.fake.cloud();
                let mut ids = cloud.nodes.keys();
                ids.find(|other| **other != id).cloned().unwrap()
            };
            let gone = if original { &id } else { &twin };
            world.fake.cloud().remove(gone);
        } else {
            world.delete(if original { "a" } else { copy });
        }
        world.sync();
        world.check().unwrap();
        world.agree().unwrap();
        assert_eq!(world.names().len(), 1);
        let store = world.database.store();
        let count = store.count_conflicts(world.root).unwrap();
        assert_eq!(count.all, 0, "{gone_there} {original}");
    }
}

/// Both went up before the folder left; what is not here is no pair.
#[test]
fn a_pair_leaves_with_its_folder() {
    let mut world = both_ways(134);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (id, _) = world.put(&folder, "a");
    world.sync();
    let mine = world.write("d/a");
    let theirs = world.edit_there(&id);
    world.sync();
    assert_eq!(all(&world).len(), 1);
    leave_out(&world, &[&folder]);
    let worker = world.sync();
    assert_eq!(world.names(), [] as [String; 0]);
    assert_eq!(all(&world), [] as [crate::conflicts::Conflict; 0]);
    let store = world.database.store();
    assert_eq!(store.count_conflicts(world.root).unwrap().all, 0);
    drop(store);
    assert_eq!(read_there(&world, "d/a"), Some(theirs));
    let there = world.fake.cloud().map();
    assert!(there.values().any(|number| *number == Some(mine)));
    assert!(worker.view.issues.is_empty());
}

/// Somebody saved the uploaded copy there in the moment it was to go.
#[test]
fn a_copy_that_changed_there_at_the_last_moment_comes_back() {
    for keep in [Keep::Drive, Keep::Here] {
        let (mut world, id, ..) = conflicting(World::new(135));
        assert_eq!(want(&world, keep), KeepAnswer::Accepted);
        let twin = {
            let cloud = world.fake.cloud();
            let mut ids = cloud.nodes.keys();
            ids.find(|other| **other != id).cloned().unwrap()
        };
        // The engine has not heard of it when it begins.
        let mut worker = world.worker();
        let number = world.edit_there(&twin);
        let _ = worker.cycle();
        world.sync_with(&mut worker);
        world.check().unwrap();
        world.agree().unwrap();
        let here = World::numbers_in(&world.path(""));
        assert!(here.contains(&number), "{keep:?}: {:?}", world.names());
        assert_eq!(only(&world).note, Some(ConflictNote::Changed), "{keep:?}");
    }
}

/// Other deletions of the user's do not slip through with the one they named.
#[test]
fn other_deletions_still_ask() {
    let (mut world, ..) = conflicting(World::new(136));
    for n in 0..6 {
        world.put(ROOT, &format!("f{n}"));
    }
    world.sync();
    world.limits = Limits::new(30, 500).unwrap();
    assert_eq!(want(&world, Keep::Drive), KeepAnswer::Accepted);
    for n in 0..4 {
        world.delete(&format!("f{n}"));
    }
    let worker = world.sync();
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!(stop.files.len(), 4, "the copy is not among them");
    assert_eq!(world.fake.cloud().nodes.len(), 8);
    world.check().unwrap();
}

/// The pair and four other files, "f0" to "f3"; the pair's items.
fn with_others(seed: u64) -> (World, Vec<String>, usize, usize) {
    let (mut world, _, mine, theirs) = conflicting(World::new(seed));
    let pair = world.fake.cloud().nodes.keys().cloned().collect();
    for n in 0..4 {
        world.put(ROOT, &format!("f{n}"));
    }
    world.limits = Limits::new(30, 500).unwrap();
    (world, pair, mine, theirs)
}

/// Both versions went on the drive, with others. What the user saw of the pair is not so any more, and they are
/// told that at once, whatever they answered to the stop.
#[test]
fn a_version_that_a_stop_asks_about_cannot_be_kept_from_an_old_look() {
    for verdict in [Verdict::Delete, Verdict::Restore] {
        for keep in [Keep::Here, Keep::Drive] {
            let (mut world, pair, mine, theirs) = with_others(162);
            let mut worker = world.sync();
            let shown = only(&world);
            for id in &pair {
                world.fake.cloud().remove(id);
            }
            world.sync_with(&mut worker);
            let stop = worker.view.stop.clone().unwrap();
            assert_eq!(stop.files.len(), 2);
            let answered = world.shared.desk().answer(stop.id, verdict);
            assert_eq!(answered, Answered::Accepted);
            assert_eq!(want_of(&world, &shown, keep), KeepAnswer::Changed);
            world.sync_with(&mut worker);
            world.check().unwrap();
            world.agree().unwrap();
            assert!(worker.view.stop.is_none());
            let here = World::numbers_in(&world.path(""));
            for number in [mine, theirs] {
                let is_kept = verdict == Verdict::Restore;
                assert_eq!(here.contains(&number), is_kept, "{verdict:?} {keep:?}");
                assert_eq!(world.trashed().contains(&number), !is_kept);
            }
        }
    }
}

/// The user lets everything go; the pair comes back before that is done, and they keep one version. The later
/// word holds, though the earlier one is still open for another file.
#[test]
fn a_version_that_came_back_is_not_under_an_earlier_answer() {
    let (mut world, pair, mine, _) = with_others(163);
    let mut worker = world.sync();
    let nodes: Vec<Node> = {
        let cloud = world.fake.cloud();
        pair.iter().map(|id| cloud.nodes[id].clone()).collect()
    };
    let other = world
        .fake
        .cloud()
        .nodes
        .keys()
        .find(|id| !pair.contains(id))
        .cloned();
    let other = other.unwrap();
    for id in pair.iter().chain([&other]) {
        world.fake.cloud().remove(id);
    }
    world.sync_with(&mut worker);
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!(stop.files.len(), 3);
    let answered = world.shared.desk().answer(stop.id, Verdict::Delete);
    assert_eq!(answered, Answered::Accepted);
    asya_drive_local::on_step(|what| {
        if what == "move to the trash" {
            return Err(std::io::Error::from_raw_os_error(crate::by_system::DENIED));
        }
        Ok(())
    });
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 6);
    for (id, mut node) in pair.iter().zip(nodes) {
        let mut cloud = world.fake.cloud();
        node.changed = cloud.touch();
        cloud.nodes.insert(id.clone(), node);
    }
    world.sync_with(&mut worker);
    unhook();
    let decided = world.shared.desk().decisions.clone();
    let decided: Vec<&str> = decided.iter().map(|one| one.id.as_str()).collect();
    assert_eq!(decided, [other.as_str()]);
    assert!(worker.view.stop.as_ref().unwrap().answered);

    assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(mine));
    assert_eq!(world.names().len(), 4);
    assert!(worker.view.stop.is_none());
    world.agree().unwrap();
}

/// A list in pages has every pair once, the newest first.
#[test]
fn the_list_comes_in_pages() {
    let mut world = both_ways(137);
    let names: Vec<String> = (0..5).map(|n| format!("f{n}")).collect();
    let ids: Vec<String> = names.iter().map(|name| world.put(ROOT, name).0).collect();
    world.sync();
    for (name, id) in names.iter().zip(&ids) {
        world.write(name);
        world.edit_there(id);
    }
    world.sync();
    let reader = world.database.store().reader().unwrap();
    let (mut before, mut found) = (None, Vec::new());
    loop {
        let page = conflicts(&reader, world.drive, world.root, before, 2).unwrap();
        assert!(page.conflicts.len() <= 2);
        found.extend(page.conflicts);
        before = page.next;
        if before.is_none() {
            break;
        }
    }
    assert_eq!(found.len(), 5);
    assert!(found.is_sorted_by(|a, b| a.key > b.key));
    let one = conflict(&reader, world.drive, world.root, found[2].key).unwrap();
    assert_eq!(one.as_ref(), Some(&found[2]));
}

/// A crash at any step, of the engine or of the database: what the user wanted is done in the end, and
/// nothing is lost.
#[test]
fn a_version_is_kept_whatever_step_is_the_last() {
    quiet_crashes();
    std::thread::scope(|scope| {
        for keep in [Keep::Drive, Keep::Here] {
            for google in [false, true] {
                for in_database in [false, true] {
                    scope.spawn(move || crash_at_every_step(keep, google, in_database));
                }
            }
        }
    });
}

fn crash_at_every_step(keep: Keep, google: bool, in_database: bool) {
    let mut unseen = 0;
    for after in 1.. {
        let world = if google {
            World::google(138)
        } else {
            World::new(138)
        };
        let (mut world, _, mine, theirs) = conflicting(world);
        assert_eq!(want(&world, keep), KeepAnswer::Accepted);
        world.feed();
        let mut worker = world.worker();
        if in_database {
            stop_after(after - 1, StateStop::Crash);
        } else {
            world.hook(after as usize, Event::Crash);
        }
        let result = catch_unwind(AssertUnwindSafe(|| worker.cycle()));
        let was_hit = result.is_err();
        let is_over = in_database && never_stopped();
        unhook();
        let at = format!("{keep:?}, {google}, {in_database}, after {after} steps");
        world.check().unwrap();
        let anywhere = World::numbers_in(world.dir.path());
        assert!(anywhere.is_superset(&[mine, theirs].into()), "{at}");
        drop(worker);
        if let Err(crash) = &result {
            crash_name(&**crash).unwrap();
            world.restart();
        }
        *world.now.lock().unwrap() += 25 * 3600;
        let mut worker = world.sync();
        let kept = if keep == Keep::Drive { theirs } else { mine };
        let gone = if keep == Keep::Drive { mine } else { theirs };
        if let [notice] = worker.view.issues.as_slice() {
            // The crash came between the way to the trash and the look at it there: nobody can say any more
            // that it was not changed at that moment.
            assert!(was_hit, "{at}: {notice:?}");
            assert_eq!(notice.group, Group::ChangedInTrash, "{at}");
            assert!(world.trashed().contains(&gone), "{at}");
            unseen += 1;
            worker.note(Message::Dismiss(Group::ChangedInTrash, i64::MAX));
            world.sync_with(&mut worker);
        }
        is_settled(&world, &worker, kept, &at);
        if !was_hit {
            assert!(is_over || !in_database, "{at}");
            let least = if in_database { 3 } else { 6 };
            assert!(after > least, "only {after} steps were met");
            assert!(unseen <= 4, "{at}: {unseen} crashes were told of");
            break;
        }
    }
}

/// The drive has this computer's version, and nobody here has heard of it. What was asked for
/// before the drive could say so was about something else, so the user is asked again. Whatever they choose
/// then, the item in the first place stays the same one.
#[test]
fn an_upload_nobody_heard_of_is_asked_about_before_a_version_goes() {
    for keep in [Keep::Drive, Keep::Here] {
        for is_edited in [false, true] {
            for ends in [false, true] {
                for world in kinds(143) {
                    let what = format!("{keep:?}, edited: {is_edited}, restarted: {ends}");
                    let (mut world, id, mine, theirs) = edited_twice(world);
                    let mut worker = world.worker();
                    world.feed();
                    while all(&world).iter().all(|pair| is_edited && !pair.uploaded) {
                        worker.cycle().unwrap();
                        world.feed();
                    }
                    let mut mine = mine;
                    if is_edited {
                        // The next version of the uploaded copy.
                        mine = world.write(only(&world).local.path.to_str().unwrap());
                    }
                    world.fake.cloud().moods = vec![Mood::Unheard];
                    let end = worker.cycle();
                    assert_eq!(end, Err(Halt::Drive(DriveError::Offline)), "{what}");
                    let there = world.fake.cloud().map();
                    assert!(there.values().any(|one| *one == Some(mine)), "{what}");
                    assert_eq!(want(&world, keep), KeepAnswer::Accepted, "{what}");
                    if ends {
                        drop(worker);
                        world.restart();
                        worker = world.worker();
                    }
                    // Not told by the feed yet.
                    let _ = worker.cycle();
                    world.check().unwrap();
                    world.sync_with(&mut worker);
                    both_stay(&world, Some(ConflictNote::Changed), &what);
                    assert_eq!(world.fake.cloud().shown(&id), Some(theirs), "{what}");
                    assert!(world.fake.cloud().recycled.is_empty(), "{what}");

                    assert_eq!(want(&world, keep), KeepAnswer::Accepted, "{what}");
                    world.sync_with(&mut worker);
                    let kept = if keep == Keep::Drive { theirs } else { mine };
                    is_settled(&world, &worker, kept, &what);
                    assert_eq!(world.fake.cloud().shown(&id), Some(kept), "{what}");
                }
            }
        }
    }
}

/// The drive says that an upload was not made, and it arrives after all, in the moment the version was kept.
/// It cannot claim the kept file, or the item in the first place would count as deleted here.
#[test]
fn an_upload_that_arrives_late_takes_nothing_away() {
    for keep in [Keep::Drive, Keep::Here] {
        for is_told in [false, true] {
            for world in kinds(153) {
                let what = format!("{keep:?}, told at once: {is_told}");
                let (mut world, id, mine, theirs) = edited_twice(world);
                let mut worker = world.worker();
                world.feed();
                while all(&world).is_empty() {
                    worker.cycle().unwrap();
                }
                world.feed();
                world.fake.cloud().moods = vec![Mood::Late];
                let end = worker.cycle();
                assert_eq!(end, Err(Halt::Drive(DriveError::Offline)), "{what}");
                assert_eq!(world.fake.cloud().nodes.len(), 1, "{what}: not there yet");
                assert_eq!(want(&world, keep), KeepAnswer::Accepted, "{what}");

                let (fake, database, drive) =
                    (world.fake.clone(), Arc::clone(&world.database), world.drive);
                let pages = Rc::clone(&world.pages);
                let has_arrived = Rc::new(Cell::new(false));
                let arrives = Rc::clone(&has_arrived);
                crate::STEPS.set(Some(Box::new(move |step| {
                    if step == "write down that a version was kept" && !arrives.replace(true) {
                        assert!(matches!(fake.cloud().arrives(), Wrote::Done(_)));
                        if is_told {
                            pages.borrow_mut().feed(&database, drive, &fake, true);
                        }
                    }
                    Ok(())
                })));
                // The first one asks what became of the upload.
                for _ in 0..3 {
                    if !has_arrived.get() {
                        worker.cycle().unwrap();
                        world.check().unwrap();
                    }
                }
                unhook();
                assert!(has_arrived.get(), "{what}: nothing was kept");
                world.sync_with(&mut worker);
                world.check().unwrap();
                world.agree().unwrap();
                let kept = if keep == Keep::Drive { theirs } else { mine };
                assert_eq!(world.read("a"), Some(kept), "{what}");
                assert_eq!(world.fake.cloud().shown(&id), Some(kept), "{what}");
                assert!(!world.fake.cloud().recycled.contains(&id), "{what}");
                // What came late is a file as any other, if it is there still.
                let mut others = world.names();
                others.retain(|name| name != "a");
                assert!(others.len() <= 1, "{what}: {others:?}");
                assert!(
                    others.iter().all(|name| world.read(name) == Some(mine)),
                    "{what}"
                );
            }
        }
    }
}

/// Being offline ends no wait: only what the drive has said counts.
#[test]
fn an_order_is_not_given_up_while_the_drive_cannot_be_reached() {
    let (mut world, id, _, theirs) = conflicting(World::new(154));
    // It has another name there, which has not come here yet.
    world.fake.cloud().relocate(&id, ROOT, &"x".repeat(300));
    world.feed();
    assert_eq!(want(&world, Keep::Drive), KeepAnswer::Accepted);
    let mut worker = world.worker();
    for _ in 0..20 {
        // The change feed brings nothing.
        worker.cycle().unwrap();
        assert_eq!(only(&world).under_way, Some(Keep::Drive));
    }
    // Now it can be reached, and gives a name that can be here.
    world.fake.cloud().relocate(&id, ROOT, "a");
    world.sync_with(&mut worker);
    let after = only(&world);
    assert_eq!(
        after.note,
        Some(ConflictNote::Changed),
        "the drive's file is another"
    );
    assert_eq!(want(&world, Keep::Drive), KeepAnswer::Accepted);
    world.sync_with(&mut worker);
    is_settled(&world, &worker, theirs, "in the end");
}

/// The newer version is known and cannot be fetched: cycles that end at the drive do not count either.
#[test]
fn an_order_waits_for_a_newer_version_that_cannot_be_fetched() {
    let (mut world, id, _, _) = conflicting(World::new(155));
    let number = world.edit_there(&id);
    world.feed();
    let versions = only(&world);
    assert_eq!(
        want_of(&world, &versions, Keep::Drive),
        KeepAnswer::Accepted
    );
    let mut worker = world.worker();
    let mut offline = 0;
    for _ in 0..20 {
        world.fake.cloud().moods = vec![Mood::Offline];
        world.feed();
        offline += usize::from(worker.cycle() == Err(Halt::Drive(DriveError::Offline)));
        assert_eq!(only(&world).under_way, Some(Keep::Drive));
    }
    assert!(offline > 10, "{offline}");
    world.fake.cloud().moods.clear();
    world.sync_with(&mut worker);
    world.check().unwrap();
    assert_eq!(world.read("a"), Some(number));
    // The file here is another one since: the user is asked again.
    both_stay(&world, Some(ConflictNote::Changed), "fetched");
}

/// The base turns out to be of another folder, and is bound anew. A pair that rests stays, and nothing that
/// was asked for before is done to the files of this one.
#[test]
fn a_pair_outlives_binding_the_folder_anew() {
    for order in [None, Some(Keep::Drive), Some(Keep::Here)] {
        for world in kinds(156) {
            let what = format!("{order:?}");
            let (mut world, _, mine, theirs) = conflicting(world);
            let before = only(&world);
            if let Some(keep) = order {
                assert_eq!(want(&world, keep), KeepAnswer::Accepted);
            }
            world.feed();
            let mut worker = world.worker();
            // An order is looked at once more before anything is planned.
            for _ in 0..3 {
                cycle_elsewhere(&world, &mut worker).unwrap();
                assert_eq!(world.names().len(), 2, "{what}");
            }
            assert_eq!(only(&world).under_way, None, "{what}: it was bound anew");
            world.sync_with(&mut worker);
            let note = order.map(|_| ConflictNote::Changed);
            both_stay(&world, note, &what);
            let after = only(&world);
            assert_eq!((after.key, after.uploaded), (before.key, true), "{what}");
            assert_eq!(after.generation, before.generation, "{what}");
            assert!(
                world.trashed().is_disjoint(&[mine, theirs].into()),
                "{what}"
            );
            assert!(world.fake.cloud().taken_away.is_empty(), "{what}");
            // It is still a pair in every way.
            assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted, "{what}");
            world.sync_with(&mut worker);
            is_settled(&world, &worker, mine, &what);
        }
    }
}

/// The same after the step here: what was still to go from the drive comes again, and nothing is lost.
#[test]
fn binding_anew_in_the_middle_of_it_loses_nothing() {
    for keep in [Keep::Drive, Keep::Here] {
        for world in kinds(157) {
            let (mut world, _, kept) = half_kept(world, keep);
            let mut worker = world.worker();
            for _ in 0..3 {
                cycle_elsewhere(&world, &mut worker).unwrap();
            }
            world.sync_with(&mut worker);
            world.check().unwrap();
            world.agree().unwrap();
            assert!(World::numbers_in(&world.path("")).contains(&kept));
            assert_eq!(world.fake.cloud().taken_away, [] as [(usize, &str); 0]);
            let store = world.database.store();
            let pairs = store.conflicts(world.root, None, 10).unwrap();
            assert!(pairs.iter().all(|pair| pair.order.is_none()), "{pairs:?}");
        }
    }
}

/// Between the step here and the upload somebody saves the item there: those are two versions again, and a
/// conflict of its own.
#[test]
fn a_kept_version_that_meets_a_newer_one_is_a_new_conflict() {
    for is_told in [false, true] {
        for world in kinds(144) {
            let (mut world, id, mine) = half_kept(world, Keep::Here);
            let store = world.database.store();
            let before = store.conflicts(world.root, None, 2).unwrap()[0].key;
            drop(store);
            let number = world.edit_there(&id);
            let mut worker = world.worker();
            if !is_told {
                // The drive says so only when the version is sent.
                let _ = worker.cycle();
                world.check().unwrap();
            }
            world.sync_with(&mut worker);
            world.check().unwrap();
            world.agree().unwrap();
            assert_eq!(world.read("a"), Some(number));
            assert_eq!(world.names().len(), 2);
            let new = only(&world);
            assert!(new.key > before);
            assert_eq!((new.note, new.under_way, new.uploaded), (None, None, true));
            assert_eq!(world.read(new.local.path.to_str().unwrap()), Some(mine));
            let told = Done::VersionKept(Keep::Here);
            assert!(worker.view.activity.iter().all(|one| one.what != told));
            let there = world.fake.cloud().shown(&id);
            assert_eq!(there, Some(number), "the same item");
        }
    }
}

/// A kept version met a newer one of the drive, and their conflict is not on the drive yet.
fn kept_and_met_again(world: World) -> (World, Worker<Fake>, String, usize, Conflict) {
    let (mut world, id, mine) = half_kept(world, Keep::Here);
    world.edit_there(&id);
    world.feed();
    let mut worker = world.worker();
    for _ in 0..5 {
        if all(&world).iter().all(|pair| pair.under_way.is_some()) {
            worker.cycle().unwrap();
        }
    }
    let mut new = all(&world);
    new.retain(|pair| pair.under_way.is_none());
    assert_eq!(new.len(), 1, "{new:?}");
    let new = new.remove(0);
    assert!(!new.uploaded);
    assert_eq!(world.fake.cloud().nodes.len(), 2, "nothing was sent yet");
    (world, worker, id, mine, new)
}

/// The base gives the item the kept file before the upload: that is no proof that the drive has it, and the
/// copy uploaded for the first conflict stays there until it does.
#[test]
fn an_older_copy_goes_only_after_the_version_kept_again_is_there() {
    for world in kinds(158) {
        let (mut world, mut worker, id, mine, new) = kept_and_met_again(world);
        let answer = want_of(&world, &new, Keep::Here);
        assert_eq!(answer, KeepAnswer::Accepted);
        world.fake.cloud().moods = vec![Mood::Locked];
        for _ in 0..4 {
            world.feed();
            worker.cycle().unwrap();
            world.check().unwrap();
        }
        assert!(
            world.fake.cloud().moods.is_empty(),
            "the upload was refused"
        );
        assert_ne!(world.fake.cloud().shown(&id), Some(mine));
        assert_eq!(world.read("a"), Some(mine));
        let there = world.fake.cloud().map();
        assert!(there.values().any(|number| *number == Some(mine)));
        assert!(world.fake.cloud().recycled.is_empty());

        *world.now.lock().unwrap() += 25 * 3600;
        world.sync_with(&mut worker);
        is_settled(&world, &worker, mine, "in the end");
        assert_eq!(world.fake.cloud().shown(&id), Some(mine), "the same item");
    }
}

/// The user moves the kept file over a second one before it was uploaded, and both items were edited there.
/// The first item goes where its file is, beside the second, which comes again, and is a conflict once more.
/// Neither of them is a proof that the drive has the version.
#[test]
fn an_older_copy_waits_for_a_kept_file_that_was_moved_over_another() {
    for world in kinds(160) {
        // The day is the one where the test runs.
        let day = crate::local_date(*world.now.lock().unwrap());
        let place = format!("b (conflict, laptop, {day})");
        let place = place.as_str();
        let (second, before) = world.put(ROOT, "b");
        let (mut world, first, mine, _) = conflicting(world);
        assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
        world.feed();
        let mut worker = world.worker();
        // Not offline: after a cycle that did not end the base would know nothing of the second item.
        world.fake.cloud().moods = vec![Mood::Locked];
        worker.cycle().unwrap();
        assert_eq!(world.fake.cloud().moods, [] as [Mood; 0]);
        assert_eq!(world.names(), ["a", "b"]);

        let back = world.edit_there(&first);
        let newer = world.edit_there(&second);
        fs::rename(world.path("a"), world.path("b")).unwrap();
        {
            let mut user = world.user.borrow_mut();
            user.edited(Some(before), mine);
            user.moved.insert(mine);
        }
        world.feed();
        let has_copy = |world: &World| {
            let cloud = world.fake.cloud();
            let is_there = cloud.map().values().any(|number| *number == Some(mine));
            is_there && cloud.recycled.is_empty()
        };
        for _ in 0..5 {
            if all(&world).iter().all(|pair| pair.under_way.is_some()) {
                worker.cycle().unwrap();
                world.check().unwrap();
                assert!(has_copy(&world), "nothing has the version but the copy");
            }
        }
        let mut new = all(&world);
        new.retain(|pair| pair.under_way.is_none());
        assert_eq!(new.len(), 1, "{new:?}");
        assert_eq!(new[0].remote.path, Path::new(place));
        assert!(!new[0].uploaded);
        assert_eq!(world.read(place), Some(back));
        assert_eq!(world.read("b"), Some(newer));

        let answer = want_of(&world, &new[0], Keep::Here);
        assert_eq!(answer, KeepAnswer::Accepted);
        world.fake.cloud().moods = vec![Mood::Locked];
        for _ in 0..4 {
            world.feed();
            worker.cycle().unwrap();
            world.check().unwrap();
            assert!(has_copy(&world), "the upload was refused");
        }
        assert_eq!(world.fake.cloud().moods, [] as [crate::simulation::Mood; 0]);
        assert_eq!(world.read(place), Some(mine));

        // It waits no longer than that.
        *world.now.lock().unwrap() += 25 * 3600;
        world.sync_with(&mut worker);
        world.check().unwrap();
        world.agree().unwrap();
        assert_eq!(world.names(), ["b", place]);
        assert_eq!(world.fake.cloud().shown(&first), Some(mine));
        assert_eq!(world.fake.cloud().shown(&second), Some(newer));
        assert_eq!(world.fake.cloud().nodes.len(), 2, "the copy is gone");
        assert_eq!(all(&world), [] as [crate::conflicts::Conflict; 0]);
    }
}

/// The answer to the upload of the second conflict's copy is lost, and the user has chosen before it is
/// known: the copy is found to be theirs, and they are asked again.
#[test]
fn an_unheard_upload_of_a_second_conflict_belongs_to_it() {
    for keep in [Keep::Drive, Keep::Here] {
        for world in kinds(159) {
            let what = format!("{keep:?}");
            let (mut world, mut worker, id, mine, new) = kept_and_met_again(world);
            let theirs = world.read("a").unwrap();
            world.fake.cloud().moods = vec![Mood::Unheard];
            let end = worker.cycle();
            assert_eq!(end, Err(Halt::Drive(DriveError::Offline)), "{what}");
            assert_eq!(world.fake.cloud().nodes.len(), 3, "{what}: it is there");
            let answer = want_of(&world, &new, keep);
            assert_eq!(answer, KeepAnswer::Accepted, "{what}");
            worker.cycle().unwrap();
            world.check().unwrap();
            world.sync_with(&mut worker);
            both_stay(&world, Some(ConflictNote::Changed), &what);
            assert!(only(&world).uploaded, "{what}");
            assert_eq!(world.fake.cloud().shown(&id), Some(theirs), "{what}");

            assert_eq!(want(&world, keep), KeepAnswer::Accepted, "{what}");
            world.sync_with(&mut worker);
            let kept = if keep == Keep::Drive { theirs } else { mine };
            is_settled(&world, &worker, kept, &what);
            assert_eq!(world.fake.cloud().shown(&id), Some(kept), "{what}");
        }
    }
}

/// The base does not have the uploaded copy any more: it comes again, and the user is told.
#[test]
fn a_pair_whose_copy_the_base_forgot_is_given_up() {
    let (mut world, id, ..) = conflicting(World::new(145));
    assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
    let twin = {
        let cloud = world.fake.cloud();
        let mut ids = cloud.nodes.keys();
        item_id(ids.find(|other| **other != id).unwrap())
    };
    let forgotten = asya_drive_state::BaseUpdate {
        remove: vec![twin],
        ..asya_drive_state::BaseUpdate::default()
    };
    let mut store = world.database.store();
    store.update_base(world.root, &forgotten).unwrap();
    drop(store);
    world.sync();
    both_stay(&world, Some(ConflictNote::Changed), "forgotten");
}

/// The drive gave the file a name this computer cannot have: that never comes, and the user hears of it.
#[test]
fn what_waits_for_a_change_that_cannot_come_is_given_up() {
    let (mut world, id, mine, theirs) = conflicting(World::new(146));
    world.fake.cloud().relocate(&id, ROOT, &"x".repeat(300));
    world.feed();
    assert_eq!(want(&world, Keep::Drive), KeepAnswer::Accepted);
    // Not within seconds, however often the drive is looked at: a file may only be held up for a moment.
    let mut worker = world.worker();
    let before = worker.view.feed_wanted;
    for _ in 0..40 {
        world.feed();
        worker.cycle().unwrap();
        *world.now.lock().unwrap() += 1;
        assert_eq!(only(&world).under_way, Some(Keep::Drive));
    }
    assert_eq!(worker.view.feed_wanted, before + 1, "not with every cycle");
    world.sync_with(&mut worker);
    world.check().unwrap();
    let here = World::numbers_in(&world.path(""));
    assert!(here.is_superset(&[mine, theirs].into()));
    let left = only(&world);
    assert_eq!(
        (left.note, left.under_way),
        (Some(ConflictNote::Changed), None)
    );
}

/// Stopped after the step here: the drive could not be reached.
fn half_kept(world: World, keep: Keep) -> (World, String, usize) {
    let (mut world, id, mine, theirs) = conflicting(world);
    assert_eq!(want(&world, keep), KeepAnswer::Accepted);
    world.feed();
    let mut worker = world.worker();
    world.fake.cloud().moods = vec![Mood::Offline];
    let end = worker.cycle();
    assert_eq!(end, Err(Halt::Drive(DriveError::Offline)));
    world.fake.cloud().moods.clear();
    let kept = if keep == Keep::Drive { theirs } else { mine };
    assert_eq!(world.names(), ["a"]);
    assert_eq!(world.fake.cloud().nodes.len(), 2);
    (world, id, kept)
}

/// The uploaded copy waits while nothing may change on the drive, and goes then.
#[test]
fn a_version_is_kept_to_its_end_after_a_time_of_only_downloading() {
    for keep in [Keep::Drive, Keep::Here] {
        let (mut world, id, kept) = half_kept(World::new(147), keep);
        world.two_way = false;
        let drive = world.fake.cloud().nodes.clone();
        world.sync();
        assert_eq!(world.fake.cloud().nodes, drive);
        assert_eq!(world.names(), ["a"], "the copy does not come again");
        world.two_way = true;
        let worker = world.sync();
        is_settled(&world, &worker, kept, "both ways again");
        assert_eq!(world.fake.cloud().shown(&id), Some(kept));
    }
}

/// The folder is left out in the middle of it. Chosen again before an engine saw that, nothing is different;
/// else the copy stays on the drive, and comes with its folder.
#[test]
fn a_version_is_kept_while_its_folder_leaves() {
    for is_seen in [false, true] {
        let mut world = both_ways(148);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (id, _) = world.put(&folder, "a");
        world.sync();
        let mine = world.write("d/a");
        world.edit_there(&id);
        world.sync();
        assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
        world.feed();
        world.fake.cloud().moods = vec![Mood::Offline];
        assert!(world.worker().cycle().is_err());
        world.fake.cloud().moods.clear();
        assert_eq!(world.names(), ["d", "d/a"]);
        leave_out(&world, &[&folder]);
        if is_seen {
            world.sync();
            assert_eq!(world.names(), [] as [String; 0]);
        }
        leave_out(&world, &[]);
        world.sync();
        world.check().unwrap();
        world.agree().unwrap();
        assert_eq!(world.read("d/a"), Some(mine));
        assert_eq!(world.fake.cloud().shown(&id), Some(mine), "the same item");
        assert_eq!(world.names().len(), if is_seen { 3 } else { 2 });
        assert_eq!(all(&world), [] as [crate::conflicts::Conflict; 0]);
    }
}

/// A program that has the file open is no refusing trash. A Mac does not say that one has: what it saves then goes
/// to the Trash with the file (ARCHITECTURE §8).
#[cfg(not(target_os = "macos"))]
#[test]
fn a_version_that_is_open_in_a_program_is_waited_for() {
    for keep in [Keep::Drive, Keep::Here] {
        let (mut world, _, mine, theirs) = conflicting(World::new(149));
        let shown = only(&world);
        let lost = if keep == Keep::Drive {
            &shown.local.path
        } else {
            &shown.remote.path
        };
        let open = fs::OpenOptions::new()
            .append(true)
            .open(world.path(lost.to_str().unwrap()))
            .unwrap();
        assert_eq!(want(&world, keep), KeepAnswer::Accepted);
        let mut worker = world.sync();
        both_there(&world, keep);
        let mut issues = worker.view.issues.iter();
        assert!(issues.any(|issue| issue.group == Group::InUse && issue.path == *lost));
        // It has begun, so it is too late for anything else, and nothing says that a file changed.
        for other in [Keep::Drive, Keep::Here] {
            assert_eq!(want(&world, other), KeepAnswer::UnderWay);
        }
        let mut store = world.database.store();
        let reviewed = store.review_conflict(world.root, shown.key).unwrap();
        assert_eq!(reviewed, Decided::UnderWay);
        drop(store);
        both_there(&world, keep);
        drop(open);
        world.sync_with(&mut worker);
        let kept = if keep == Keep::Drive { theirs } else { mine };
        is_settled(&world, &worker, kept, "closed");
    }
}

#[cfg(not(target_os = "macos"))]
fn both_there(world: &World, keep: Keep) {
    assert_eq!(world.names().len(), 2);
    let left = only(world);
    assert_eq!((left.note, left.under_way), (None, Some(keep)));
}

/// The checks of every scenario and course see what must not happen, done to the drive and the database
/// here as an engine with that fault would do it.
#[test]
fn the_checks_notice_the_wrong_item_and_a_conflict_nobody_is_told_of() {
    // The first item is recycled, and the uploaded copy takes its place.
    let (world, id, ..) = conflicting(World::new(150));
    world.check().unwrap();
    assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
    let number = world.fake.cloud().nodes[&id].content.unwrap();
    {
        let mut cloud = world.fake.cloud();
        cloud.taken_away.push((number, "deleted"));
        cloud.recycled.insert(id.clone());
        cloud.remove(&id);
    }
    let problem = world.check().unwrap_err();
    assert!(problem.contains("deleted there"), "{problem}");

    // Two uploaded copies go, and the drive has none left.
    let (world, id, mine, _) = conflicting(World::new(151));
    assert_eq!(want(&world, Keep::Here), KeepAnswer::Accepted);
    {
        let mut cloud = world.fake.cloud();
        let ids: Vec<String> = cloud
            .nodes
            .keys()
            .filter(|one| **one != id)
            .cloned()
            .collect();
        for one in ids {
            cloud.taken_away.push((mine, "deleted"));
            cloud.recycled.insert(one.clone());
            cloud.remove(&one);
        }
    }
    assert!(world.check().is_err());

    // Both versions are kept, and the record is an older one the user has answered already.
    let (mut world, ..) = edited_twice(World::new(152));
    let mut worker = world.worker();
    world.feed();
    while all(&world).is_empty() {
        worker.cycle().unwrap();
    }
    world.lists_conflicts(&worker).unwrap();
    let key = only(&world).key;
    let mut store = world.database.store();
    store
        .order_conflict(world.root, key, Keep::Here, "older")
        .unwrap();
    drop(store);
    // What was not done yet, also when it has begun and a program has the file open, ends in the next cycle.
    world.lists_conflicts(&worker).unwrap();
    let mut store = world.database.store();
    let begun = store.begin_conflict(world.root, key, Keep::Here, "older");
    assert!(begun.unwrap());
    drop(store);
    world.lists_conflicts(&worker).unwrap();
    world
        .database
        .store()
        .conflict_is_here(world.root, key)
        .unwrap();
    assert!(world.lists_conflicts(&worker).is_err());
}

/// Any other trouble at any step: both stay, or it is done, and nothing is lost.
#[test]
fn any_trouble_while_a_version_is_kept_loses_nothing() {
    std::thread::scope(|scope| {
        for scene in [
            (|| to_be_kept(World::new(139), Keep::Drive)) as fn() -> Scene,
            || to_be_kept(World::new(140), Keep::Here),
            || to_be_kept(World::google(141), Keep::Drive),
            || to_be_kept(World::google(142), Keep::Here),
        ] {
            for event in [Event::Fails, Event::Refuses(13), Event::Stop] {
                scope.spawn(move || every_step_of(scene, Hit::At(event), 6));
            }
            scope.spawn(move || every_step_of(scene, Hit::Database(StateStop::DiskFull), 3));
        }
    });
}

fn to_be_kept(world: World, keep: Keep) -> Scene {
    let (world, _, mine, theirs) = conflicting(world);
    assert_eq!(want(&world, keep), KeepAnswer::Accepted);
    Scene {
        world,
        there: Vec::new(),
        gone: Vec::new(),
        here: vec![if keep == Keep::Drive { theirs } else { mine }],
        kept: vec![mine, theirs],
        names: None,
        gone_if_ended: Vec::new(),
    }
}
