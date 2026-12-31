//! The library of a site, which others share (ARCHITECTURE §5, "SharePoint libraries"): access that is taken away is no
//! deletion, a library that takes no changes gets none and loses nobody here a file, and the first upload shows whether it
//! takes any.

use super::*;
use crate::{State, Waiting};

fn is_there(world: &World, id: &str) -> bool {
    world.fake.cloud().nodes.contains_key(id)
}

/// What the user is told, with where.
fn told(worker: &Worker<Fake>) -> Vec<(Group, String)> {
    let issues = worker.view.issues.iter();
    issues
        .map(|issue| (issue.group, issue.path.display().to_string()))
        .collect()
}

/// A library that takes no changes.
fn read_only(seed: u64) -> World {
    let mut world = World::library(seed);
    world.writes = Writes::Never;
    world
}

/// One nobody has uploaded to yet.
fn untried(seed: u64) -> World {
    let mut world = World::library(seed);
    world.writes = Writes::Untried;
    world
}

/// The user saves `path` as many programs do, in a new file that gets the name: that needs no permission to write to
/// the old one.
fn save(world: &World, path: &str) -> usize {
    let before = world.read(path);
    let number = world.write("saving");
    world.user.borrow_mut().edited(before, number);
    fs::rename(world.path("saving"), world.path(path)).unwrap();
    number
}

/// Every content in the sync folder.
fn all_here(world: &World) -> BTreeSet<usize> {
    World::numbers_in(&world.user.borrow().root)
}

/// The program ends at each step after another, begins again and comes to rest: then `holds` looks.
fn crash_everywhere(make: impl Fn() -> World, holds: impl Fn(&World, &Worker<Fake>, usize)) {
    quiet_crashes();
    for after in 1.. {
        let mut world = make();
        world.feed();
        let mut worker = world.worker();
        world.hook(after, Event::Crash);
        let crashed = (0..8).any(|_| {
            world.feed();
            let end = catch_unwind(AssertUnwindSafe(|| worker.cycle()));
            if end.is_ok() {
                world.writes = worker.view.writes;
            }
            end.is_err()
        });
        unhook();
        drop(worker);
        world.restart();
        let worker = world.sync();
        world.check().unwrap();
        holds(&world, &worker, after);
        if !crashed {
            assert!(after > 3, "nothing was done");
            return;
        }
    }
}

#[test]
fn what_the_account_may_not_see_any_more_stays_here_and_is_told() {
    let mut world = World::library(1);
    let (id, number) = world.put(ROOT, "a");
    let (gone, other) = world.put(ROOT, "b");
    world.put(ROOT, "c");
    let mut worker = world.sync();
    world.fake.cloud().deny(&id);
    world.fake.cloud().remove(&gone);
    world.sync_with(&mut worker);
    // One was deleted, and the other only looks so.
    assert_eq!(world.read("a"), Some(number));
    assert_eq!(world.names(), ["a", "c"]);
    assert_eq!(world.trashed(), BTreeSet::from([other]));
    assert_eq!(told(&worker), [(Group::NoAccess, "a".to_owned())]);

    // Also after the program was started anew, and when the file is asked for again.
    drop(worker);
    world.restart();
    *world.now.lock().unwrap() += 25 * 3600;
    let mut worker = world.sync();
    assert_eq!(world.read("a"), Some(number));
    assert_eq!(told(&worker), [(Group::NoAccess, "a".to_owned())]);

    world.fake.cloud().allow_all();
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
    assert_eq!(world.names(), ["a", "c"]);
    // Now it is deleted indeed: an old answer says nothing of that.
    world.fake.cloud().remove(&id);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["c"]);
    assert!(world.trashed().contains(&number));
    world.check().unwrap();
}

#[test]
fn a_folder_the_account_may_not_see_any_more_stays_with_all_that_is_in_it() {
    let mut world = World::library(2);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, one) = world.put(&folder, "one");
    let inner = world.fake.cloud().add(&folder, "inner", None);
    let (_, two) = world.put(&inner, "two");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.fake.cloud().deny(&folder);
    world.sync_with(&mut worker);
    assert_eq!(world.read("d/one"), Some(one));
    assert_eq!(world.read("d/inner/two"), Some(two));
    assert!(world.trashed().is_empty());
    let told = told(&worker);
    assert!(!told.is_empty());
    assert!(
        told.iter().all(|(group, _)| *group == Group::NoAccess),
        "{told:?}"
    );
}

/// The folder was deleted there, and one file of it was put out of the account's reach before.
#[test]
fn a_folder_that_is_deleted_stays_for_what_the_account_may_not_see_in_it() {
    let mut world = World::library(3);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (hidden, number) = world.put(&folder, "hidden");
    world.put(&folder, "other");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.fake.cloud().deny(&hidden);
    world.fake.cloud().remove(&folder);
    world.sync_with(&mut worker);
    assert_eq!(world.read("d/hidden"), Some(number));
    assert!(!world.trashed().contains(&number));
}

#[test]
fn what_the_feed_calls_gone_and_is_there_stays() {
    let mut world = World::library(4);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    let mut worker = world.sync();
    {
        let mut cloud = world.fake.cloud();
        cloud.library().mistold.insert(id.clone());
        let changed = cloud.touch();
        cloud.nodes.get_mut(&id).unwrap().changed = changed;
    }
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(number));
    assert!(world.trashed().is_empty());
    assert!(is_there(&world, &id));
    assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
}

/// Every item of a library that is closed looks as if it was gone.
#[test]
fn a_library_that_cannot_be_opened_stops_and_deletes_nothing() {
    for (why, waits) in [
        (DriveError::LibraryClosed, Waiting::NoAccess),
        (DriveError::LibraryNotFound, Waiting::NotFound),
    ] {
        let mut world = World::library(5);
        let ids: Vec<String> = (0..5)
            .map(|at| world.put(ROOT, &format!("file {at}")).0)
            .collect();
        let mut worker = world.sync();
        for id in &ids[..3] {
            world.fake.cloud().deny(id);
        }
        world.fake.cloud().library().closed = Some(why.clone());
        for _ in 0..3 {
            world.feed();
            let halt = worker.cycle().unwrap_err();
            assert_eq!(halt, Halt::Drive(why.clone()));
            worker.halt(&halt, Duration::from_secs(1));
            let State::Waiting { reason, .. } = &worker.view.state else {
                panic!("{:?}", worker.view.state);
            };
            assert_eq!(*reason, waits);
        }
        assert_eq!(world.names().len(), 5);
        assert!(world.trashed().is_empty());

        world.fake.cloud().library().closed = None;
        world.fake.cloud().allow_all();
        world.sync_with(&mut worker);
        assert_eq!(world.names().len(), 5);
        assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
    }
}

#[test]
fn lost_access_deletes_nothing_wherever_the_program_ends() {
    let make = || {
        let mut world = World::library(6);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (hidden, _) = world.put(&folder, "hidden");
        let (gone, _) = world.put(ROOT, "gone");
        world.put(ROOT, "keep");
        world.sync();
        world.fake.cloud().deny(&hidden);
        world.fake.cloud().remove(&gone);
        world
    };
    crash_everywhere(make, |world, worker, after| {
        assert_eq!(world.names(), ["d", "d/hidden", "keep"], "{after}");
        let expected = [(Group::NoAccess, by_system_path("d/hidden"))];
        assert_eq!(told(worker), expected, "{after}");
    });
}

/// `path` as the system writes it.
fn by_system_path(path: &str) -> String {
    path.split('/').collect::<PathBuf>().display().to_string()
}

#[test]
fn a_library_that_takes_no_changes_gets_none_and_nothing_here_is_lost() {
    let mut world = read_only(7);
    let (_, old) = world.put(ROOT, "edited");
    let (_, deleted) = world.put(ROOT, "deleted");
    world.put(ROOT, "old name");
    let mut worker = world.sync();
    let before = world.fake.cloud().nodes.clone();
    let mine = save(&world, "edited");
    let new = world.write("new");
    world.delete("deleted");
    fs::rename(world.path("old name"), world.path("new name")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes, before);
    assert_eq!(world.fake.cloud().uploads, 0);
    // The library's version is in its place, and the user's beside it.
    assert_eq!(world.read("edited"), Some(old));
    assert!(all_here(&world).contains(&mine));
    assert_eq!(world.read("deleted"), Some(deleted), "it comes back");
    assert_eq!(world.read("new"), Some(new));
    assert!(world.path("new name").exists());
    let told = told(&worker);
    assert_eq!(told.len(), 3, "{told:?}");
    assert!(
        told.iter().all(|(group, _)| *group == Group::ReadOnlyHere),
        "{told:?}"
    );
    world.check().unwrap();
}

#[test]
fn a_file_that_was_edited_here_and_deleted_in_a_library_that_takes_no_changes_stays() {
    let mut world = read_only(8);
    let (id, _) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    let mut worker = world.sync();
    let mine = save(&world, "a");
    world.fake.cloud().remove(&id);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(mine));
    assert_eq!(told(&worker), [(Group::ReadOnlyHere, "a".to_owned())]);
}

#[test]
fn nothing_is_lost_in_a_library_that_takes_no_changes_wherever_the_program_ends() {
    let make = || {
        let mut world = read_only(9);
        world.put(ROOT, "a");
        world.put(ROOT, "b");
        world.sync();
        save(&world, "a");
        world.delete("b");
        world
    };
    crash_everywhere(make, |world, _, after| {
        let contents: BTreeSet<usize> = {
            let cloud = world.fake.cloud();
            cloud
                .nodes
                .values()
                .filter_map(|node| node.content)
                .collect()
        };
        assert!(all_here(world).is_superset(&contents), "{after}");
        assert_eq!(all_here(world).len(), 3, "{after}: the user's own too");
        assert_eq!(world.fake.cloud().uploads, 0, "{after}");
    });
}

#[cfg(unix)]
#[test]
fn files_have_no_write_permission_while_a_library_takes_no_changes() {
    use std::os::unix::fs::PermissionsExt as _;
    let may_write = |world: &World, path: &str| {
        let mode = fs::metadata(world.path(path)).unwrap().permissions().mode();
        mode & 0o222 != 0
    };
    let mut world = World::library(10);
    let (id, _) = world.put(ROOT, "a");
    world.sync();
    let mine = world.write("mine");
    world.writes = Writes::Never;
    let mut worker = world.sync();
    world.put(ROOT, "later");
    world.edit_there(&id);
    world.sync_with(&mut worker);
    assert!(!may_write(&world, "a"));
    assert!(!may_write(&world, "later"));
    assert!(may_write(&world, "mine"), "it is the user's own");
    drop(worker);

    world.writes = Writes::Allowed;
    world.sync();
    assert!(may_write(&world, "a") && may_write(&world, "later"));
    assert_eq!(world.read("mine"), Some(mine));
    assert_eq!(world.fake.cloud().uploads, 1);
    assert!(
        world
            .database
            .store()
            .uploads(world.root)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn the_first_upload_goes_alone_and_shows_that_a_library_takes_changes() {
    let mut world = untried(11);
    world.put(ROOT, "there");
    world.sync();
    for at in 0..5 {
        world.write(&format!("new {at}"));
    }
    let mut worker = world.worker();
    world.feed();
    worker.cycle().unwrap();
    assert_eq!(world.fake.cloud().uploads, 1, "the others wait");
    assert_eq!(worker.view.writes, Writes::Untried);
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 5);
    assert_eq!(worker.view.writes, Writes::Allowed);
    assert_eq!(world.fake.cloud().library().looks, 1, "it is asked once");
    assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
    assert!(
        world
            .database
            .store()
            .uploads(world.root)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_new_file_that_is_checked_out_is_checked_in_once_and_nothing_more_goes_up() {
    let mut world = untried(12);
    world.sync();
    world.fake.cloud().library().checks_out = true;
    let numbers: Vec<usize> = (0..3).map(|at| world.write(&format!("new {at}"))).collect();
    let worker = world.sync();
    {
        let mut cloud = world.fake.cloud();
        assert_eq!((cloud.uploads, cloud.library().check_ins), (1, 1));
        assert!(cloud.library().checked_out.is_empty());
    }
    assert_eq!(worker.view.writes, Writes::Never);
    assert!(
        numbers
            .iter()
            .all(|number| all_here(&world).contains(number))
    );
    let told = told(&worker);
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(
        told.iter().all(|(group, _)| *group == Group::ReadOnlyHere),
        "{told:?}"
    );

    // The program ends before anybody kept that, and once more after somebody did.
    drop(worker);
    world.restart();
    let worker = world.sync();
    assert_eq!(worker.view.writes, Writes::Never);
    assert_eq!(world.fake.cloud().uploads, 1);
    drop(worker);
    world.restart();
    world.writes = Writes::Never;
    world.sync();
    assert_eq!(world.fake.cloud().uploads, 1);
}

#[test]
fn a_file_that_stays_checked_out_is_told_of() {
    // A new version of a file is never checked in by us, and a new file may not be let in.
    for is_new in [false, true] {
        let mut world = untried(13);
        world.put(ROOT, "a");
        world.sync();
        {
            let mut cloud = world.fake.cloud();
            cloud.library().checks_out = true;
            cloud.library().keeps_out = true;
        }
        let name = if is_new { "b" } else { "a" };
        let mine = world.write(name);
        let mut worker = world.sync();
        assert_eq!(worker.view.writes, Writes::Never);
        assert_eq!(world.read(name), Some(mine));
        assert_eq!(told(&worker), [(Group::CheckedOutThere, name.to_owned())]);
        let check_ins = world.fake.cloud().library().check_ins;
        assert_eq!(check_ins, usize::from(is_new));
        world.sync_with(&mut worker);
        assert_eq!(world.fake.cloud().library().check_ins, check_ins, "once");
    }
}

#[test]
fn the_first_upload_ends_the_same_wherever_the_program_ends() {
    for checks_out in [false, true] {
        let make = || {
            let mut world = untried(14);
            world.put(ROOT, "there");
            world.sync();
            world.fake.cloud().library().checks_out = checks_out;
            world.write("one");
            world.write("two");
            world
        };
        crash_everywhere(make, |world, worker, after| {
            let mut cloud = world.fake.cloud();
            let (uploads, expected) = if checks_out {
                (1, Writes::Never)
            } else {
                (2, Writes::Allowed)
            };
            assert_eq!(cloud.uploads, uploads, "{after}");
            assert_eq!(worker.view.writes, expected, "{after}");
            assert!(cloud.library().checked_out.is_empty(), "{after}");
            drop(cloud);
            assert_eq!(all_here(world).len(), 3, "{after}");
        });
    }
}

#[test]
fn a_library_is_tried_again_when_the_user_wants_it_and_nothing_is_deleted() {
    let mut world = read_only(15);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    let mut worker = world.sync();
    let new = world.write("new");
    world.sync_with(&mut worker);
    // It is missing at the moment the library is tried again.
    world.delete("a");
    worker.note(Message::TryWritingAgain);
    world.sync_with(&mut worker);
    assert_eq!(worker.view.writes, Writes::Allowed);
    assert!(is_there(&world, &id), "nobody deleted that there");
    assert_eq!(world.read("a"), Some(number));
    assert_eq!(world.read("new"), Some(new));
    assert_eq!(world.fake.cloud().uploads, 1);
    assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
}

#[test]
fn a_folder_that_takes_nothing_is_asked_once_and_told_once() {
    let mut world = World::library(16);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(ROOT, "there");
    let mut worker = world.sync();
    world.fake.cloud().library().refuses.insert(folder);
    for at in 0..10 {
        world.write(&format!("d/new {at}"));
    }
    world.write("elsewhere");
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().library().refused, 1);
    assert_eq!(told(&worker), [(Group::NoPermission, "d".to_owned())]);
    assert_eq!(world.fake.cloud().uploads, 1, "what is elsewhere goes on");

    // In its time one file is tried, and then all of them go.
    *world.now.lock().unwrap() += 2 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().library().refused, 2);
    world.fake.cloud().library().refuses.clear();
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 11);
    assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
}

/// A new version may be refused for one file alone, so a few are tried.
#[test]
fn new_versions_in_a_folder_that_takes_nothing_are_tried_a_few_times() {
    let mut world = World::library(17);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    for at in 0..10 {
        world.put(&folder, &format!("file {at}"));
    }
    let mut worker = world.sync();
    world.fake.cloud().library().refuses.insert(folder);
    let mine: Vec<usize> = (0..10)
        .map(|at| world.write(&format!("d/file {at}")))
        .collect();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().library().refused, 3);
    assert!(told(&worker).contains(&(Group::NoPermission, "d".to_owned())));
    assert!(mine.iter().all(|number| all_here(&world).contains(number)));
}

/// What a library does is asked of no other drive.
#[test]
fn a_drive_that_is_no_library_is_never_one_nobody_has_tried() {
    let mut world = World::new(18);
    world.two_way = true;
    world.writes = Writes::Untried;
    world.sync();
    for at in 0..3 {
        world.write(&format!("new {at}"));
    }
    let worker = world.sync();
    assert_eq!(worker.view.writes, Writes::Allowed);
    assert_eq!(world.fake.cloud().uploads, 3);
}
