//! The library of a site, which others share (ARCHITECTURE §5, "SharePoint libraries"): access that is taken away is no
//! deletion, a library that takes no changes gets none and loses nobody here a file, and the first upload shows whether it
//! takes any.

#[cfg(unix)]
use super::online::turn_on;
use super::{both_ways::leave_out, *};
#[cfg(unix)]
use crate::give_writing_back;
use crate::{State, Waiting, absence::GONE_AFTER};

fn is_there(world: &World, id: &str) -> bool {
    world.fake.cloud().nodes.contains_key(id)
}

/// What the user is told, with where, by the places.
fn told(worker: &Worker<Fake>) -> Vec<(Group, String)> {
    let issues = worker.view.issues.iter();
    let mut told: Vec<_> = issues
        .map(|issue| {
            // With the same strokes on every system.
            let names = issue.path.iter().map(|name| name.to_string_lossy());
            (issue.group, names.collect::<Vec<_>>().join("/"))
        })
        .collect();
    told.sort_by(|one, other| one.1.cmp(&other.1));
    told
}

/// Which of two files here is the smaller one, or else comes first.
fn smaller<'n>(world: &World, one: &'n str, other: &'n str) -> [&'n str; 2] {
    let size = |name: &str| fs::metadata(world.path(name)).unwrap().len();
    if size(one) <= size(other) {
        [one, other]
    } else {
        [other, one]
    }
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

/// `hours` go by, and the engine rests.
fn later(world: &mut World, worker: &mut Worker<Fake>, hours: i64) {
    *world.now.lock().unwrap() += hours * 3600;
    world.sync_with(worker);
}

/// So long that what was not found once is asked for again.
const LONG: i64 = GONE_AFTER / 3600;

/// `count` cycles, an hour apart from each other.
fn hours(world: &mut World, worker: &mut Worker<Fake>, count: usize) {
    for _ in 0..count {
        world.feed();
        worker.cycle().unwrap();
        *world.now.lock().unwrap() += 3600;
    }
}

/// The program ends at each step after another, begins again and comes to rest: then `holds` looks. Hours go by meanwhile.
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
                world.tries_writing &= world.writes == Writes::Untried;
            }
            *world.now.lock().unwrap() += 2 * 3600;
            end.is_err()
        });
        unhook();
        drop(worker);
        world.restart();
        let mut worker = world.sync();
        later(&mut world, &mut worker, LONG);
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
    assert_eq!(world.names(), ["a", "b", "c"], "nobody can be sure yet");
    assert_eq!(told(&worker), [(Group::NoAccess, "a".to_owned())]);
    later(&mut world, &mut worker, LONG);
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
    later(&mut world, &mut worker, LONG);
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
    // Once, and not each thing that is in it.
    assert_eq!(told(&worker), [(Group::NoAccess, "d".to_owned())]);
    let asked = world.fake.cloud().asked;
    for _ in 0..3 {
        later(&mut world, &mut worker, 1);
    }
    assert_eq!(world.fake.cloud().asked, asked, "not in every cycle");
    assert_eq!(told(&worker), [(Group::NoAccess, "d".to_owned())]);
}

/// `SharePoint` may say of what the account may not see that it is not there.
#[test]
fn what_a_library_does_not_find_goes_only_when_it_is_missing_for_long() {
    let mut world = World::library(20);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    let mut worker = world.sync();
    world.fake.cloud().hide(&id, usize::MAX);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(number));
    assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
    // Neither a start nor the user shortens that time, or begins it anew.
    drop(worker);
    world.restart();
    *world.now.lock().unwrap() += (LONG - 1) * 3600;
    let mut worker = world.sync();
    worker.note(Message::Retry);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(number));
    later(&mut world, &mut worker, 1);
    assert_eq!(world.names(), ["b"]);
    assert_eq!(world.trashed(), BTreeSet::from([number]));
    // The account may see it again: it comes back.
    world.fake.cloud().allow_all();
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(number));
    world.check().unwrap();
}

/// It was only out of reach for a moment.
#[test]
fn what_a_library_finds_again_in_time_stays_and_has_all_the_time_anew() {
    let mut world = World::library(21);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    let mut worker = world.sync();
    for _ in 0..3 {
        world.fake.cloud().hide(&id, usize::MAX);
        world.sync_with(&mut worker);
        later(&mut world, &mut worker, LONG - 1);
        assert_eq!(world.read("a"), Some(number));
        world.fake.cloud().allow_all();
        world.sync_with(&mut worker);
    }
    later(&mut world, &mut worker, LONG);
    assert_eq!(world.read("a"), Some(number));
    assert!(world.trashed().is_empty());
}

#[test]
fn a_folder_that_a_library_does_not_find_asks_before_it_goes() {
    for verdict in [Verdict::Delete, Verdict::Restore] {
        let mut world = World::library(22);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (_, number) = world.put(&folder, "a");
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        world.fake.cloud().hide(&folder, usize::MAX);
        world.sync_with(&mut worker);
        later(&mut world, &mut worker, LONG);
        let stop = worker.view.stop.clone().expect("the user is asked");
        assert!(stop.may_be_hidden);
        assert_eq!(stop.deletes, Whose::Here);
        assert_eq!(world.read("d/a"), Some(number));
        let answered = world.shared.desk().answer(stop.id, verdict);
        assert_eq!(answered, Answered::Accepted);
        world.sync_with(&mut worker);
        if verdict == Verdict::Delete {
            assert_eq!(world.names(), ["keep"]);
            assert_eq!(world.trashed(), BTreeSet::from([number]));
        } else {
            assert_eq!(world.read("d/a"), Some(number));
            assert!(world.trashed().is_empty());
        }
    }
}

/// What a site calls deleted may only be hidden from the account, so far fewer files than in the user's own drive stop a
/// library and ask: 21 of 121, which is below the usual limit. Twenty go to the trash without a question.
#[test]
fn more_than_twenty_deletions_in_a_library_ask_before_they_go() {
    for gone in [20, 21] {
        let mut world = World::library(41);
        let files: Vec<_> = (0..121)
            .map(|n| world.put(ROOT, &format!("{n:03}")).0)
            .collect();
        let mut worker = world.sync();
        for id in &files[..gone] {
            world.fake.cloud().remove(id);
        }
        world.sync_with(&mut worker);
        later(&mut world, &mut worker, LONG);
        if gone == 20 {
            assert_eq!(worker.view.stop, None);
            assert_eq!(world.trashed().len(), 20);
            assert_eq!(world.names().len(), 101);
            continue;
        }
        let stop = worker.view.stop.clone().expect("the user is asked");
        assert!(stop.may_be_hidden);
        assert_eq!(stop.deletes, Whose::Here);
        assert_eq!(stop.files.len(), 21);
        assert!(world.trashed().is_empty());
        assert_eq!(world.names().len(), 121);
    }
}

/// It says twice that the file is not there, and the truth only when it is asked directly before the file goes.
#[test]
fn what_turns_out_to_be_hidden_at_the_last_question_stays() {
    let mut world = World::library(23);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (id, number) = world.put(ROOT, "a");
    let (in_folder, other) = world.put(&folder, "b");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.fake.cloud().hide(&id, 2);
    world.fake.cloud().hide(&in_folder, 2);
    world.sync_with(&mut worker);
    later(&mut world, &mut worker, LONG);
    assert_eq!(world.read("a"), Some(number));
    assert_eq!(world.read("d/b"), Some(other));
    assert!(world.trashed().is_empty());
    let expected = [
        (Group::NoAccess, "a".to_owned()),
        (Group::NoAccess, "d/b".to_owned()),
    ];
    assert_eq!(told(&worker), expected);
}

/// What cannot be looked at here is not gone, and what is gone there waits for its time all the same.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_read_here_changes_nothing_in_a_library() {
    use std::os::unix::fs::PermissionsExt as _;
    let set_mode = |world: &World, mode: u32| {
        fs::set_permissions(world.path("d"), fs::Permissions::from_mode(mode)).unwrap();
    };
    let mut world = read_only(24);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, inside) = world.put(&folder, "inside");
    let (gone, _) = world.put(ROOT, "gone");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let before = world.fake.cloud().nodes.len();
    world.fake.cloud().remove(&gone);
    set_mode(&world, 0o000);
    if fs::read_dir(world.path("d")).is_err() {
        hours(&mut world, &mut worker, 8);
        assert!(world.trashed().len() <= 1, "nothing of the folder went");
    }
    set_mode(&world, 0o700);
    worker.note(Message::Look);
    world.sync_with(&mut worker);
    later(&mut world, &mut worker, LONG);
    assert_eq!(world.read("d/inside"), Some(inside));
    assert_eq!(world.names(), ["d", "d/inside", "keep"]);
    assert_eq!(world.fake.cloud().nodes.len(), before - 1);
}

/// A file was moved out of a folder that the account may not see any more, and the folder is no longer synced. The file is the
/// user's: it goes up, or they are told why not.
#[test]
fn what_was_moved_out_of_a_folder_that_may_not_be_seen_is_not_forgotten() {
    for case in 0..12 {
        // Whether the folder was left out, whether changes came only from the drive for a while, and when access went.
        let (is_left_out, is_one_way, denied) = (case % 2 == 1, case / 2 % 2 == 1, case / 4);
        let mut world = World::library(43);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (id, number) = world.put(&folder, "a");
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        if is_one_way {
            world.shared.desk().both_ways = false;
            world.sync_with(&mut worker);
        }
        fs::rename(world.path("d/a"), world.path("moved")).unwrap();
        worker.note(Message::Look);
        if is_left_out {
            leave_out(&world, &[&folder]);
        }
        match denied {
            0 => world.fake.cloud().deny(&folder),
            1 => {
                world.feed();
                let _ = worker.cycle();
                world.fake.cloud().deny(&folder);
            }
            _ => world.fake.cloud().deny(&id),
        }
        world.sync_with(&mut worker);
        if is_one_way {
            world.shared.desk().both_ways = true;
            worker.note(Message::Look);
        }
        world.sync_with(&mut worker);
        later(&mut world, &mut worker, LONG);
        later(&mut world, &mut worker, 25);
        assert_eq!(world.read("moved"), Some(number));
        let is_told = told(&worker).iter().any(|(_, path)| path == "moved");
        let is_up = world
            .fake
            .cloud()
            .nodes
            .values()
            .any(|node| node.name == "moved");
        assert!(is_told || is_up, "{case}: {:?}", told(&worker));
    }
}

/// The folder has a file that never came here, and that a full listing leaves out because the account may not see it any more.
/// Nobody can say more of it: the engine rests, and does not delete the folder with it there.
#[test]
fn a_file_that_never_came_and_may_not_be_seen_is_no_question_without_an_end() {
    let mut world = World::library(42);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "a");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let (never_here, _) = world.put(&folder, "b");
    world.feed();
    world.fake.cloud().deny(&never_here);
    world.sync_with(&mut worker);
    world.resync(ResyncKind::ApplyDifferences);
    world.sync_with(&mut worker);
    fs::remove_dir_all(world.path("d")).unwrap();
    worker.note(Message::Look);
    world.sync_with(&mut worker);
    later(&mut world, &mut worker, LONG);
    assert!(is_there(&world, &folder));
    let is_untouched = world
        .fake
        .cloud()
        .library()
        .denied
        .contains_key(&never_here);
    assert!(is_untouched, "what nobody here may see was deleted");
    assert_eq!(world.names(), ["keep"]);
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
    later(&mut world, &mut worker, LONG);
    // The other file goes with a folder, so the user is asked.
    assert!(
        worker
            .view
            .stop
            .as_ref()
            .is_some_and(|stop| stop.may_be_hidden)
    );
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

/// It is there when it is asked for, and no list has it. That answer does not hold for ever.
#[test]
fn what_is_there_and_no_list_has_is_asked_for_again_after_a_day() {
    let mut world = World::library(40);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    let mut worker = world.sync();
    {
        let mut cloud = world.fake.cloud();
        cloud.library().mistold.insert(id.clone());
        let changed = cloud.touch();
        cloud.nodes.get_mut(&id).unwrap().changed = changed;
    }
    world.feed();
    world.fake.cloud().unlisted.insert(id.clone());
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(number));
    let asked = world.fake.cloud().asked;
    later(&mut world, &mut worker, 1);
    assert_eq!(world.fake.cloud().asked, asked, "not in every cycle");
    // What the user does with it meanwhile they know to wait.
    let mine = world.write("a");
    world.sync_with(&mut worker);
    assert_eq!(told(&worker), [(Group::TryLater, "a".to_owned())]);
    assert_eq!(world.read("a"), Some(mine));
    later(&mut world, &mut worker, 25);
    assert!(world.fake.cloud().asked > asked);
    assert_eq!(world.read("a"), Some(mine));
    assert!(!world.trashed().contains(&number));
}

/// For all these hours nothing goes up, and nobody would know why.
#[test]
fn what_was_changed_here_while_a_library_does_not_show_it_is_told() {
    let mut world = World::library(41);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, inside) = world.put(&folder, "inside");
    let (edited, _) = world.put(ROOT, "edited");
    let (moved, moved_content) = world.put(ROOT, "moved");
    let (untouched, _) = world.put(ROOT, "untouched");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    for id in [&folder, &edited, &moved, &untouched] {
        world.fake.cloud().hide(id, usize::MAX);
    }
    world.sync_with(&mut worker);
    assert_eq!(told(&worker), [], "nothing of the user's waits");

    let mine = world.write("edited");
    let new = world.write("d/new");
    fs::rename(world.path("moved"), world.path("renamed")).unwrap();
    world.sync_with(&mut worker);
    let expected = ["d", "edited", "renamed"].map(|path| (Group::TryLater, path.to_owned()));
    assert_eq!(told(&worker), expected);
    let detail = worker.view.issues[0].detail.as_deref().unwrap();
    assert!(detail.contains("does not show this item"), "{detail}");
    assert_eq!(world.fake.cloud().uploads, 0);

    world.fake.cloud().allow_all();
    world.sync_with(&mut worker);
    assert_eq!(told(&worker), []);
    {
        let cloud = world.fake.cloud();
        assert_eq!(cloud.nodes[&edited].content, Some(mine));
        assert_eq!(cloud.nodes[&moved].name, "renamed");
        assert_eq!(cloud.map()[Path::new("d").join("new").as_path()], Some(new));
    }
    assert_eq!(world.read("d/inside"), Some(inside));
    assert_eq!(world.read("renamed"), Some(moved_content));
    world.check().unwrap();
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
        let expected = [(Group::NoAccess, "d/hidden".to_owned())];
        // A program that ends while a file goes to the trash cannot tell whether it was changed a moment before, and says so.
        let mut told = told(worker);
        told.retain(|issue| *issue != (Group::ChangedInTrash, "gone".to_owned()));
        assert_eq!(told, expected, "{after}");
    });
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
    // One look is not enough to believe that it is gone.
    assert_eq!(world.read("a"), Some(mine));
    assert_eq!(told(&worker), [(Group::TryLater, "a".to_owned())]);
    later(&mut world, &mut worker, LONG);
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
    assert_eq!(
        world.database.store().uploads(world.root).unwrap(),
        [] as [String; 0]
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
    assert_eq!(
        world.database.store().uploads(world.root).unwrap(),
        [] as [String; 0]
    );
}

/// Nobody can say whether others see a file that this account may not see any more. It was waited for without an end, and
/// nothing else was uploaded to the library.
#[test]
fn a_first_file_that_is_hidden_does_not_keep_the_others_from_going_up() {
    let mut world = untried(21);
    // Else the drive looks empty once the first one is hidden.
    world.put(ROOT, "there");
    world.sync();
    let no_answer = Err(DriveError::Failed("a fault".to_owned()));
    world.fake.cloud().library().says_instead = Some(no_answer);
    let first = world.write("first");
    let mut worker = world.worker();
    for _ in 0..3 {
        world.feed();
        worker.cycle().unwrap();
    }
    assert_eq!(world.fake.cloud().uploads, 1);
    let id = {
        let cloud = world.fake.cloud();
        let mut nodes = cloud.nodes.iter();
        nodes
            .find(|(_, node)| node.name == "first")
            .unwrap()
            .0
            .clone()
    };
    world.fake.cloud().deny(&id);
    let second = world.write("second");
    world.feed();
    worker.cycle().unwrap();
    assert_eq!(world.fake.cloud().uploads, 1, "it may be back soon");

    for _ in 0..8 {
        later(&mut world, &mut worker, 2);
    }
    world.fake.cloud().library().says_instead = None;
    later(&mut world, &mut worker, 2);
    assert_eq!(world.fake.cloud().uploads, 2);
    assert_eq!(
        worker.view.writes,
        Writes::Allowed,
        "the second one shows it"
    );
    assert_eq!(
        (world.read("first"), world.read("second")),
        (Some(first), Some(second))
    );
    assert_eq!(told(&worker), [(Group::NoAccess, "first".to_owned())]);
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
        // The file that was there may have been checked out by hand, so it shows nothing.
        let expected = if is_new {
            Writes::Never
        } else {
            Writes::Untried
        };
        assert_eq!(worker.view.writes, expected);
        assert_eq!(world.read(name), Some(mine));
        assert_eq!(told(&worker), [(Group::CheckedOutThere, name.to_owned())]);
        // What the service said of it is for the user.
        let said = worker.view.issues[0].detail.as_deref();
        assert_eq!(said, is_new.then_some("A column is empty."));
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
            // That the library takes changes is kept by the program around the engine. When it ends before it could, the next
            // file shows it anew.
            let is_forgotten = !checks_out && worker.view.writes == Writes::Untried;
            assert!(
                worker.view.writes == expected || is_forgotten,
                "{after}: {:?}",
                worker.view.writes
            );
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
fn a_folder_that_takes_nothing_is_asked_twice_and_told_once() {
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
    assert_eq!(world.fake.cloud().library().refused, 2);
    assert_eq!(told(&worker), [(Group::NoPermission, "d".to_owned())]);
    assert_eq!(world.fake.cloud().uploads, 1, "what is elsewhere goes on");

    // In its time one file is tried, and then all of them go.
    *world.now.lock().unwrap() += 2 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().library().refused, 3);
    assert_eq!(told(&worker), [(Group::NoPermission, "d".to_owned())]);
    world.fake.cloud().library().refuses.clear();
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 11);
    assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
}

/// A name, or a kind of file, may be all that is refused.
#[test]
fn one_file_that_is_refused_does_not_keep_the_others_of_its_folder() {
    let mut world = World::library(25);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "there");
    let mut worker = world.sync();
    world
        .fake
        .cloud()
        .library()
        .picky
        .insert("a bad one".to_owned());
    world.write("d/a bad one");
    for at in 0..5 {
        world.write(&format!("d/new {at}"));
    }
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 5);
    let expected = [(Group::NoPermission, "d/a bad one".to_owned())];
    assert_eq!(told(&worker), expected);
    // It is tried again in its time, and what comes later goes all the same.
    world.write("d/later");
    later(&mut world, &mut worker, 2);
    assert_eq!(world.fake.cloud().uploads, 6);
    assert_eq!(told(&worker), expected);
}

/// The two that were refused first are refused for ever; the next try begins with another file, and the folder is as any
/// other from then on.
#[test]
fn a_folder_that_was_wrongly_taken_for_one_that_takes_nothing_goes_on() {
    let mut world = World::library(26);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "there");
    let mut worker = world.sync();
    for name in ["a", "b"] {
        world.fake.cloud().library().picky.insert(name.to_owned());
        world.write(&format!("d/{name}"));
    }
    world.sync_with(&mut worker);
    for at in 0..5 {
        world.write(&format!("d/new {at}"));
    }
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 0);
    assert_eq!(told(&worker), [(Group::NoPermission, "d".to_owned())]);
    later(&mut world, &mut worker, 2);
    assert_eq!(world.fake.cloud().uploads, 5);
    // The two say nothing of the folder any more, however often they are refused.
    let expected = ["d/a", "d/b"].map(|path| (Group::NoPermission, path.to_owned()));
    assert_eq!(told(&worker), expected);
    world.write("d/later");
    later(&mut world, &mut worker, 25);
    assert_eq!(world.fake.cloud().uploads, 6);
    assert_eq!(told(&worker), expected);
}

/// Whoever may put nothing into a folder can take nothing out of it either.
#[test]
fn a_deletion_waits_while_its_folder_takes_nothing() {
    let mut world = World::library(27);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (old, _) = world.put(&folder, "old");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.fake.cloud().library().refuses.insert(folder);
    world.write("d/one");
    world.write("d/two");
    world.sync_with(&mut worker);
    world.delete("d/old");
    world.sync_with(&mut worker);
    assert!(is_there(&world, &old));
    assert_eq!(told(&worker), [(Group::NoPermission, "d".to_owned())]);
    world.fake.cloud().library().refuses.clear();
    later(&mut world, &mut worker, 25);
    assert!(!is_there(&world, &old));
    assert_eq!(world.fake.cloud().uploads, 2);
    assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
}

/// What such a folder never took is only here, also when the folder is not synced any more: that does not hold up the rest.
#[test]
fn a_folder_that_takes_nothing_can_be_left_out() {
    let mut world = World::library(28);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "old");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.fake.cloud().library().refuses.insert(folder.clone());
    let mine: Vec<usize> = (0..4)
        .map(|at| world.write(&format!("d/new {at}")))
        .collect();
    world.sync_with(&mut worker);
    leave_out(&world, &[&folder]);
    worker.note(Message::TreeChanged);
    world.sync_with(&mut worker);
    assert!(!world.path("d/old").exists());
    assert!(mine.iter().all(|number| all_here(&world).contains(number)));
    let mut expected = vec![(Group::LikeUnsynced, "d".to_owned())];
    expected.extend((0..4).map(|at| (Group::OnlyHere, format!("d/new {at}"))));
    assert_eq!(told(&worker), expected);
    world.check().unwrap();
}

/// A new version is refused for the file, and says nothing of the folder.
#[test]
fn new_versions_that_are_refused_are_told_one_by_one() {
    let mut world = World::library(17);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    for at in 0..4 {
        world.put(&folder, &format!("file {at}"));
    }
    let mut worker = world.sync();
    world.fake.cloud().library().refuses.insert(folder);
    let mine: Vec<usize> = (0..4)
        .map(|at| world.write(&format!("d/file {at}")))
        .collect();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().library().refused, 4);
    let expected: Vec<_> = (0..4)
        .map(|at| (Group::NoPermission, format!("d/file {at}")))
        .collect();
    assert_eq!(told(&worker), expected);
    assert!(mine.iter().all(|number| all_here(&world).contains(number)));
}

/// The drive answers, and not that others see the file: that is no answer.
#[test]
fn nothing_else_goes_up_until_the_library_says_how_the_first_file_stands() {
    let failed = DriveError::Failed("a fault".to_owned());
    for says in [Ok(None), Err(failed)] {
        let mut world = untried(29);
        world.put(ROOT, "there");
        world.sync();
        world.fake.cloud().library().says_instead = Some(says);
        world.write("one");
        world.write("two");
        let [first, _] = smaller(&world, "one", "two");
        let mut worker = world.worker();
        hours(&mut world, &mut worker, 2);
        // What others do there comes meanwhile.
        let (_, theirs) = world.put(ROOT, "theirs");
        hours(&mut world, &mut worker, 6);
        assert_eq!(world.read("theirs"), Some(theirs));
        assert_eq!(world.fake.cloud().uploads, 1);
        assert_eq!(worker.view.writes, Writes::Untried);
        assert_eq!(told(&worker), [(Group::TryLater, first.to_owned())]);
        assert!(worker.trial_until().is_some(), "it is asked again");
        // The same after a start.
        drop(worker);
        world.restart();
        let mut worker = world.worker();
        hours(&mut world, &mut worker, 2);
        assert_eq!(world.fake.cloud().uploads, 1);
        world.fake.cloud().library().says_instead = None;
        world.sync_with(&mut worker);
        assert_eq!(worker.view.writes, Writes::Allowed);
        assert_eq!(world.fake.cloud().uploads, 2);
        assert!(worker.view.issues.is_empty(), "{:?}", told(&worker));
    }
}

/// Somebody deletes it before the library has said anything.
#[test]
fn a_first_file_that_is_gone_shows_nothing_and_the_next_one_does() {
    let mut world = untried(30);
    world.put(ROOT, "there");
    world.sync();
    world.fake.cloud().library().says_instead = Some(Ok(None));
    world.write("one");
    let mut worker = world.worker();
    hours(&mut world, &mut worker, 2);
    let id = world.fake.cloud().named(ROOT, "one").unwrap();
    world.fake.cloud().remove(&id);
    world.write("two");
    hours(&mut world, &mut worker, 3);
    // The next one is asked about now.
    assert_eq!(world.fake.cloud().uploads, 2);
    world.fake.cloud().library().says_instead = None;
    world.sync_with(&mut worker);
    assert_eq!(worker.view.writes, Writes::Allowed);
}

#[test]
fn a_file_that_changes_while_it_is_sent_does_not_hold_up_the_others() {
    let mut world = untried(31);
    world.put(ROOT, "there");
    world.sync();
    world
        .fake
        .cloud()
        .library()
        .restless
        .insert("a log".to_owned());
    world.write("a log");
    let mut worker = world.worker();
    hours(&mut world, &mut worker, 4);
    assert_eq!(worker.view.writes, Writes::Untried);
    world.write("b");
    world.write("c");
    hours(&mut world, &mut worker, 6);
    assert_eq!(worker.view.writes, Writes::Allowed);
    assert_eq!(world.fake.cloud().uploads, 2);
    world.fake.cloud().library().restless.clear();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 3);
}

/// Nor does one that is refused, and new versions wait for the new files.
#[test]
fn the_smallest_new_file_that_is_taken_shows_it() {
    let mut world = untried(32);
    world.put(ROOT, "there");
    world.sync();
    world.write("there");
    world.write("a");
    world.write("b");
    let [refused, taken] = smaller(&world, "a", "b");
    world
        .fake
        .cloud()
        .library()
        .picky
        .insert(refused.to_owned());
    let mut worker = world.worker();
    world.feed();
    worker.cycle().unwrap();
    assert_eq!(world.fake.cloud().uploads, 0, "the first one is refused");
    world.feed();
    worker.cycle().unwrap();
    assert_eq!(world.fake.cloud().uploads, 1);
    assert!(world.fake.cloud().named(ROOT, taken).is_some());
    world.sync_with(&mut worker);
    assert_eq!(worker.view.writes, Writes::Allowed);
    assert_eq!(world.fake.cloud().uploads, 2);
    assert_eq!(told(&worker), [(Group::NoPermission, refused.to_owned())]);
}

/// The program wrote down what the user wants and ended before the engine had begun with it.
#[test]
fn the_wish_to_try_a_library_again_outlives_a_start() {
    let make = || {
        let mut world = untried(33);
        world.put(ROOT, "there");
        world.sync();
        world.fake.cloud().library().checks_out = true;
        world.write("one");
        world.write("two");
        let worker = world.sync();
        assert_eq!(worker.view.writes, Writes::Never);
        drop(worker);
        world.fake.cloud().library().checks_out = false;
        world.restart();
        (world.writes, world.tries_writing) = (Writes::Untried, true);
        world
    };
    crash_everywhere(make, |world, worker, after| {
        assert_eq!(worker.view.writes, Writes::Allowed, "{after}");
        assert_eq!(world.fake.cloud().uploads, 2, "{after}");
        assert!(worker.view.issues.is_empty(), "{after}: {:?}", told(worker));
    });
    // Without the wish the engine still knows better.
    let mut world = make();
    world.tries_writing = false;
    assert_eq!(world.sync().view.writes, Writes::Never);
    assert_eq!(world.fake.cloud().uploads, 1);
}

/// The organisation wants it from now on.
#[test]
fn a_library_that_begins_to_check_files_out_is_noticed() {
    for tells_at_once in [true, false] {
        let mut world = World::library(34);
        world.write("first");
        let mut worker = world.sync();
        assert_eq!(world.fake.cloud().library().looks, 1, "of the first ones");
        world.write("second");
        world.sync_with(&mut worker);
        assert_eq!(world.fake.cloud().library().looks, 1, "once a day");
        {
            let mut cloud = world.fake.cloud();
            cloud.library().checks_out = true;
            cloud.library().tells_at_once = tells_at_once;
        }
        world.write("third");
        world.write("fourth");
        world.sync_with(&mut worker);
        if !tells_at_once {
            assert_eq!(worker.view.writes, Writes::Allowed);
            world.write("fifth");
            later(&mut world, &mut worker, 24);
        }
        assert_eq!(worker.view.writes, Writes::Never, "{tells_at_once}");
        let uploads = world.fake.cloud().uploads;
        world.write("last");
        later(&mut world, &mut worker, 1);
        assert_eq!(world.fake.cloud().uploads, uploads);
        let told = told(&worker);
        if tells_at_once {
            assert!(world.fake.cloud().library().checked_out.is_empty());
            assert_eq!(told, [(Group::ReadOnlyHere, "last".to_owned())]);
        } else {
            // What went up a while ago may be checked out by hand by now: it is told, and stays as it is.
            let expected = [
                (Group::CheckedOutThere, "fourth".to_owned()),
                (Group::ReadOnlyHere, "last".to_owned()),
                (Group::CheckedOutThere, "third".to_owned()),
            ];
            assert_eq!(told, expected);
        }
    }
}

/// Many went up before that. Each is asked about once, a few at a time, and the rest of the work does not wait for them.
#[test]
fn what_went_up_earlier_is_asked_about_in_parts_and_only_once() {
    let mut world = World::library(42);
    world.write("first");
    let mut worker = world.sync();
    for at in 0..65 {
        world.write(&format!("earlier {at}"));
    }
    world.sync_with(&mut worker);
    {
        let mut cloud = world.fake.cloud();
        assert_eq!(cloud.library().looks, 1);
        cloud.library().checks_out = true;
        cloud.library().tells_at_once = true;
        // Whoever asks how a file stands does not reach the drive.
        cloud.library().says_instead = Some(Err(DriveError::Offline));
    }
    world.write("last");
    let is_offline = (0..8).any(|_| {
        world.feed();
        worker.cycle() == Err(Halt::Drive(DriveError::Offline))
    });
    assert!(is_offline);
    assert_eq!(worker.view.writes, Writes::Never);
    let (_, new) = world.put(ROOT, "new there");
    world.fake.cloud().library().says_instead = None;
    let looks = world.fake.cloud().library().looks;
    // The first of these cycles only takes the write permission of the files, where there is one.
    for asked in [30, 60] {
        world.feed();
        worker.cycle().unwrap();
        assert_eq!(world.fake.cloud().library().looks, looks + asked);
    }
    assert_eq!(world.read("new there"), Some(new), "the plan goes on");
    assert!(worker.trial_until().is_some(), "the others come soon");
    world.sync_with(&mut worker);
    later(&mut world, &mut worker, 1);
    assert_eq!(world.fake.cloud().library().looks, looks + 65, "each once");
    assert_eq!(worker.trial_until(), None);
    assert_eq!(told(&worker), []);
}

/// Every file that the answers say is checked out is seen to, wherever the program ends.
#[test]
fn files_that_are_checked_out_later_are_all_seen_to_after_a_crash() {
    let make = || {
        let mut world = World::library(35);
        world.put(ROOT, "there");
        world.sync();
        let mut cloud = world.fake.cloud();
        cloud.library().checks_out = true;
        cloud.library().tells_at_once = true;
        drop(cloud);
        for at in 0..3 {
            world.write(&format!("new {at}"));
        }
        world
    };
    crash_everywhere(make, |world, worker, after| {
        assert_eq!(worker.view.writes, Writes::Never, "{after}");
        assert!(
            world.fake.cloud().library().checked_out.is_empty(),
            "{after}"
        );
        assert_eq!(all_here(world).len(), 4, "{after}");
    });
}

/// Somebody has it checked out by hand, perhaps the user, and that says nothing of the library.
#[test]
fn a_new_version_that_is_checked_out_is_told_and_changes_nothing_else() {
    let mut world = World::library(36);
    world.put(ROOT, "a");
    let mut worker = world.sync();
    {
        let mut cloud = world.fake.cloud();
        cloud.library().checks_out = true;
        cloud.library().tells_at_once = true;
    }
    world.write("a");
    world.sync_with(&mut worker);
    assert_eq!(worker.view.writes, Writes::Allowed);
    assert_eq!(told(&worker), [(Group::CheckedOutThere, "a".to_owned())]);
    assert_eq!(world.fake.cloud().library().check_ins, 0);
}

#[cfg(unix)]
fn may_write(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(path).unwrap().permissions().mode() & 0o200 != 0
}

/// A program saves a file in the place of the old one, with the permissions that one had.
#[cfg(unix)]
fn save_as_it_was(world: &World, path: &str) -> usize {
    let permissions = fs::metadata(world.path(path)).unwrap().permissions();
    let number = save(world, path);
    fs::set_permissions(world.path(path), permissions).unwrap();
    number
}

/// Where the content `number` is here.
#[cfg(unix)]
fn place_of_content(world: &World, number: usize) -> PathBuf {
    let user = world.user.borrow();
    let is_it = |path: &PathBuf| user.number_here(path) == Some(number);
    user.all().into_iter().find(is_it).unwrap()
}

/// Nobody could go on with their own version otherwise.
#[cfg(unix)]
#[test]
fn a_file_that_becomes_the_users_own_can_be_written_to() {
    let mut world = read_only(37);
    world.put(ROOT, "edited");
    let (gone, _) = world.put(ROOT, "gone there");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let copy = save_as_it_was(&world, "edited");
    let own = save_as_it_was(&world, "gone there");
    world.fake.cloud().remove(&gone);
    assert!(!may_write(&world.path("edited")));
    world.sync_with(&mut worker);
    later(&mut world, &mut worker, LONG);
    for number in [copy, own] {
        assert!(may_write(&place_of_content(&world, number)));
    }
    assert!(!may_write(&world.path("edited")), "the library's own");
    assert!(!may_write(&world.path("keep")));
}

/// A folder that is synced no more leaves what the user changed in it, and only that.
#[cfg(unix)]
#[test]
fn what_stays_of_a_folder_that_is_left_out_can_be_written_to() {
    let mut world = read_only(43);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "edited");
    world.put(&folder, "as it was");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let own = save_as_it_was(&world, "d/edited");
    assert!(!may_write(&world.path("d/edited")));
    leave_out(&world, &[&folder]);
    worker.note(Message::TreeChanged);
    world.sync_with(&mut worker);
    assert!(may_write(&place_of_content(&world, own)));
    assert!(!world.path("d/as it was").exists());
    assert!(!may_write(&world.path("keep")));
}

#[cfg(unix)]
fn has_a_record(world: &World) -> bool {
    let kept = world.database.store().uploads(world.root).unwrap();
    !kept.is_empty()
}

/// What cannot be looked at keeps no other file from being written to again, and is not forgotten.
#[cfg(unix)]
#[test]
fn files_get_their_write_permission_back_though_a_folder_cannot_be_read() {
    use std::os::unix::fs::PermissionsExt as _;
    let set_mode = |world: &World, mode: u32| {
        fs::set_permissions(world.path("d"), fs::Permissions::from_mode(mode)).unwrap();
    };
    let mut world = read_only(44);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "inside");
    world.put(ROOT, "keep");
    drop(world.sync());
    assert!(!may_write(&world.path("keep")) && !may_write(&world.path("d/inside")));
    world.writes = Writes::Allowed;
    let mut worker = world.worker();
    set_mode(&world, 0o000);
    if fs::read_dir(world.path("d")).is_err() {
        for _ in 0..3 {
            world.feed();
            worker.cycle().unwrap();
        }
        assert!(may_write(&world.path("keep")));
        assert!(has_a_record(&world), "one of them has none yet");
    }
    set_mode(&world, 0o700);
    // No time passes: it is not waited for once everything can be seen.
    for _ in 0..2 {
        world.sync_with(&mut worker);
    }
    assert!(may_write(&world.path("d/inside")));
    assert!(!has_a_record(&world));
}

/// Of a folder that is watched only what changed is looked at, and no file changed when the library takes changes again.
#[cfg(unix)]
#[test]
fn files_get_their_write_permission_back_at_once_in_a_watched_folder() {
    let mut world = read_only(45);
    world.put(ROOT, "a");
    let mut worker = world.sync();
    worker.is_watched = true;
    world.sync_with(&mut worker);
    assert!(!may_write(&world.path("a")));
    worker.note(Message::TryWritingAgain);
    world.sync_with(&mut worker);
    assert!(may_write(&world.path("a")));
    assert!(!has_a_record(&world));
}

/// The database was lost, and the folder is bound again: nothing says that the files were synced but the drive, which has
/// them in the same places.
#[cfg(unix)]
#[test]
fn files_get_their_write_permission_back_when_the_database_was_lost() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut world = untried(46);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, number) = world.put(&folder, "a");
    fs::create_dir(world.path("d")).unwrap();
    fs::write(world.path("d/a"), content(number)).unwrap();
    fs::set_permissions(world.path("d/a"), fs::Permissions::from_mode(0o444)).unwrap();
    crate::note_writing_lost(&world.database, world.root).unwrap();
    assert!(has_a_record(&world));

    let mut worker = world.sync();
    assert!(may_write(&world.path("d/a")));
    world.sync_with(&mut worker);
    assert!(!has_a_record(&world), "it is over once the files are known");
    let mine = world.write("d/a");
    world.sync_with(&mut worker);
    assert_eq!(world.read("d/a"), Some(mine));
    assert_eq!(world.fake.cloud().uploads, 1);
    world.check().unwrap();
}

/// A file that is marked for that needs it, though the library takes no changes.
#[cfg(unix)]
#[test]
fn files_get_their_write_permission_back_when_they_are_to_be_on_demand() {
    let mut world = read_only(39);
    let (_, number) = world.put(ROOT, "a");
    drop(world.sync());
    assert!(!may_write(&world.path("a")));
    world.with_plain();
    turn_on(&world);
    let worker = world.sync();
    assert_eq!(worker.view.writes, Writes::Never);
    assert_eq!(world.read("a"), Some(number));
    assert!(may_write(&world.path("a")));
    let kept = world.database.store().uploads(world.root).unwrap();
    assert!(kept.is_empty(), "{kept:?}");
}

/// No file is without its write permission while nobody knows that it was taken away.
#[cfg(unix)]
#[test]
fn that_the_write_permission_goes_is_written_down_before_it_does() {
    let make = || {
        let mut world = World::library(38);
        world.put(ROOT, "a");
        world.sync();
        world.writes = Writes::Never;
        // Also of what is downloaded only now.
        world.put(ROOT, "b");
        world
    };
    quiet_crashes();
    for after in 1.. {
        let mut world = make();
        world.feed();
        let mut worker = world.worker();
        world.hook(after, Event::Crash);
        let end = catch_unwind(AssertUnwindSafe(|| {
            (0..4).for_each(|_| drop(worker.cycle()));
        }));
        unhook();
        let paths = ["a", "b"].map(|name| world.path(name));
        let is_any = paths.iter().any(|path| path.exists() && !may_write(path));
        let kept = world.database.store().uploads(world.root).unwrap();
        assert!(!is_any || !kept.is_empty(), "{after}");
        drop(worker);
        world.restart();
        assert!(give_writing_back(&world.database, (world.drive, world.root)).unwrap());
        assert!(
            paths.iter().all(|path| !path.exists() || may_write(path)),
            "{after}"
        );
        let kept = world.database.store().uploads(world.root).unwrap();
        assert!(kept.is_empty(), "{after}: {kept:?}");
        // Once more does nothing.
        assert!(give_writing_back(&world.database, (world.drive, world.root)).unwrap());
        if end.is_ok() {
            assert!(after > 3, "nothing was done");
            return;
        }
    }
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
