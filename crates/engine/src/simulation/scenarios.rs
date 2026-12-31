//! One situation each (ARCHITECTURE §6, "The engine").

use std::cell::Cell;

use asya_drive_local::{RelPath, TempName};

mod acts;
mod back;
mod both_ways;
mod googles;
mod libraries;
mod online;
mod pairs;
mod pins;
mod programs;
mod questions;

use super::*;
use crate::{
    by_system,
    execute::Off,
    fetch::{self, Fetch, Trouble},
    issues::Issue,
};

#[test]
fn a_drive_comes_whole_and_then_nothing_is_left_to_do() {
    let mut world = World::new(1);
    let folder = world.fake.cloud().add(ROOT, "Photos", None);
    let (_, one) = world.put(&folder, "one.jpg");
    let (_, two) = world.put(ROOT, "two.txt");
    let worker = world.sync();
    assert_eq!(world.read("Photos/one.jpg"), Some(one));
    assert_eq!(world.read("two.txt"), Some(two));
    assert!(worker.view.issues.is_empty());
    let modified = fs::metadata(world.path("two.txt"))
        .unwrap()
        .modified()
        .unwrap();
    let secs = modified
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    assert_eq!(secs, 1_600_000_003, "the drive's time");
    let fetches = world.fake.cloud().fetches;
    world.sync();
    assert_eq!(world.fake.cloud().fetches, fetches);
}

#[test]
fn what_is_done_here_stays_here() {
    let mut world = World::new(2);
    let (edited, _) = world.put(ROOT, "edited");
    world.put(ROOT, "deleted");
    world.put(ROOT, "old name");
    world.sync();
    let mine = world.write("edited");
    let new = world.write("new");
    fs::remove_file(world.path("deleted")).unwrap();
    fs::rename(world.path("old name"), world.path("new name")).unwrap();
    let drive = world.fake.cloud().nodes.clone();
    world.sync();
    assert_eq!(world.names(), ["edited", "new", "new name"]);
    assert_eq!(
        (world.read("edited"), world.read("new")),
        (Some(mine), Some(new))
    );
    assert_eq!(world.fake.cloud().nodes, drive);

    // Edited here and deleted there: it stays, and is nobody's any more.
    world.fake.cloud().remove(&edited);
    world.sync();
    assert_eq!(world.read("edited"), Some(mine));
    assert!(world.trashed().is_empty());
}

#[test]
fn edited_on_both_sides_is_kept_twice() {
    let mut world = World::new(3);
    let (id, _) = world.put(ROOT, "notes.md");
    world.sync();
    let mine = world.write("notes.md");
    let theirs = world.edit_there(&id);
    world.sync();
    assert_eq!(world.read("notes.md"), Some(theirs));
    let names = world.names();
    assert_eq!(names.len(), 2);
    let copy = names.iter().find(|name| *name != "notes.md").unwrap();
    assert!(
        copy.starts_with("notes (conflict, laptop, 20") && copy.ends_with(").md"),
        "{copy}"
    );
    assert_eq!(world.read(copy), Some(mine));
    assert!(world.trashed().is_empty(), "the user's version is no waste");
}

#[test]
fn the_same_edit_on_both_sides_is_no_conflict() {
    let mut world = World::new(4);
    let (id, _) = world.put(ROOT, "a");
    world.sync();
    let number = world.edit_there(&id);
    fs::write(world.path("a"), content(number)).unwrap();
    world.sync();
    assert_eq!(
        (world.names(), world.read("a")),
        (vec!["a".to_owned()], Some(number))
    );

    // Nor without a hash to tell it beforehand.
    let number = world.edit_there(&id);
    world.fake.cloud().nodes.get_mut(&id).unwrap().hashed = false;
    fs::write(world.path("a"), content(number)).unwrap();
    world.sync();
    assert_eq!(
        (world.names(), world.read("a")),
        (vec!["a".to_owned()], Some(number))
    );
}

#[test]
fn a_newer_version_replaces_the_old_one_which_goes_to_the_trash() {
    let mut world = World::new(5);
    let (id, old) = world.put(ROOT, "a");
    world.sync();
    let new = world.edit_there(&id);
    world.sync();
    assert_eq!(world.read("a"), Some(new));
    assert_eq!(world.trashed(), [old].into());
}

#[test]
fn deleted_there_goes_to_the_trash_but_not_what_the_user_moved_into_it() {
    let mut world = World::new(6);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, there) = world.put(&folder, "there");
    world.put(ROOT, "keep");
    world.sync();
    let mine = world.write("d/mine");
    world.fake.cloud().remove(&folder);
    let worker = world.sync();
    assert_eq!(world.read("d/mine"), Some(mine));
    assert!(!world.trashed().contains(&mine));
    assert_eq!(world.trashed(), [there].into());
    drop(worker);
}

#[test]
fn a_moved_item_is_moved_and_never_deleted() {
    let mut world = World::new(7);
    let folder = world.fake.cloud().add(ROOT, "old", None);
    let (id, number) = world.put(&folder, "a");
    world.sync();
    let other = world.fake.cloud().add(ROOT, "new", None);
    world.fake.cloud().relocate(&id, &other, "b");
    world.fake.cloud().remove(&folder);
    let fetches = world.fake.cloud().fetches;
    world.sync();
    assert_eq!(world.names(), ["new", "new/b"]);
    assert_eq!(world.read("new/b"), Some(number));
    assert_eq!(world.fake.cloud().fetches, fetches, "moved, not fetched");
    assert!(world.trashed().is_empty());
}

#[test]
fn two_files_swap_their_names_and_a_crash_in_between_changes_nothing() {
    quiet_crashes();
    for after in 1..60 {
        let mut world = World::new(8);
        let (a, first) = world.put(ROOT, "a");
        let (b, second) = world.put(ROOT, "b");
        world.sync();
        world.fake.cloud().relocate(&a, ROOT, "x");
        world.fake.cloud().relocate(&b, ROOT, "a");
        world.fake.cloud().relocate(&a, ROOT, "b");
        world.feed();
        let mut worker = world.worker();
        world.hook(after, Event::Crash);
        let crashed = catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err();
        unhook();
        if crashed {
            // Whoever has a name of ours has it written down.
            let store = world.database.store();
            for name in world.names().iter().filter(|name| name.contains("(moving")) {
                let marked = [&a, &b].iter().any(|id| {
                    let item = store.base_item(world.root, &item_id(id)).unwrap();
                    item.and_then(|item| item.interim)
                        .is_some_and(|interim| interim.name == *name && interim.identity.is_some())
                });
                assert!(marked, "{name} is not written down after {after} steps");
            }
            drop(store);
            drop(worker);
            world.restart();
            world.sync();
        } else {
            drop(worker);
            world.sync();
        }
        assert_eq!(
            (world.read("a"), world.read("b"), world.names().len()),
            (Some(second), Some(first), 2),
            "after {after} steps"
        );
        assert!(world.trashed().is_empty());
    }
}

fn is_marker(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.starts_with(".asya-drive-root"))
}

#[test]
fn every_step_can_be_the_last() {
    every_step(Event::Crash);
}

#[test]
fn every_step_can_fail() {
    every_step(Event::Fails);
}

#[test]
fn every_step_can_be_refused() {
    std::thread::scope(|scope| {
        for code in REFUSALS {
            scope.spawn(move || every_step(Event::Refuses(code)));
        }
    });
}

#[test]
fn every_step_can_be_the_last_before_a_clean_end() {
    every_step(Event::Stop);
}

/// What happens in the middle of a cycle.
#[derive(Debug, Clone, Copy)]
enum Hit {
    At(Event),
    /// In the state database: before one of its writes, or in the middle of it.
    Database(StateStop),
}

/// A cycle that is about to do something, and what has come of it in the end whatever happens.
struct Scene {
    world: World,
    /// What is at a path then.
    there: Vec<(&'static str, usize)>,
    /// Where nothing is then.
    gone: Vec<&'static str>,
    /// What is somewhere in the sync folder then.
    here: Vec<usize>,
    /// What is on the disk all the time, if only in the trash.
    kept: Vec<usize>,
    /// How many names there are then, when that is the same whatever happens.
    names: Option<usize>,
    /// What is on neither side then, unless the cycle did not come to its end: what was deleted here
    /// before that comes again.
    gone_if_ended: Vec<&'static str>,
}

/// `event` at every single step of a cycle that does one thing of each kind.
fn every_step(event: Event) {
    every_step_of(one_of_each, Hit::At(event), 60);
}

fn one_of_each() -> Scene {
    let mut world = World::new(9);
    let (replaced, old) = world.put(ROOT, "replaced");
    let (both, _) = world.put(ROOT, "both");
    let (gone, waste) = world.put(ROOT, "gone");
    let (moved, stays) = world.put(ROOT, "moved");
    world.sync();
    let mine = world.write("both");
    let new = world.edit_there(&replaced);
    let theirs = world.edit_there(&both);
    world.fake.cloud().remove(&gone);
    let folder = world.fake.cloud().add(ROOT, "folder", None);
    world.fake.cloud().relocate(&moved, &folder, "here");
    let (_, fresh) = world.put(&folder, "fresh");
    Scene {
        world,
        there: vec![
            ("replaced", new),
            ("both", theirs),
            ("folder/here", stays),
            ("folder/fresh", fresh),
        ],
        gone: vec!["gone"],
        here: vec![mine],
        kept: vec![old, waste, mine],
        names: None,
        gone_if_ended: Vec::new(),
    }
}

fn swapped_names() -> Scene {
    let mut world = World::new(39);
    let (a, first) = world.put(ROOT, "a");
    let (b, second) = world.put(ROOT, "b");
    world.sync();
    world.fake.cloud().relocate(&a, ROOT, "x");
    world.fake.cloud().relocate(&b, ROOT, "a");
    world.fake.cloud().relocate(&a, ROOT, "b");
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

fn folder_deleted_there() -> Scene {
    let mut world = World::new(40);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let inner = world.fake.cloud().add(&folder, "e", None);
    let (_, one) = world.put(&folder, "one");
    let (_, two) = world.put(&inner, "two");
    let (_, keep) = world.put(ROOT, "keep");
    world.sync();
    world.fake.cloud().remove(&folder);
    Scene {
        world,
        there: vec![("keep", keep)],
        gone: vec!["d"],
        here: Vec::new(),
        kept: vec![one, two, keep],
        names: Some(1),
        gone_if_ended: Vec::new(),
    }
}

fn folder_not_chosen() -> Scene {
    let mut world = World::new(41);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let inner = world.fake.cloud().add(&folder, "e", None);
    let (_, one) = world.put(&folder, "one");
    let (_, two) = world.put(&inner, "two");
    let (_, keep) = world.put(ROOT, "keep");
    world.sync();
    exclude(&world, &folder);
    Scene {
        world,
        there: vec![("keep", keep)],
        gone: vec!["d"],
        here: Vec::new(),
        kept: vec![one, two, keep],
        names: Some(1),
        gone_if_ended: Vec::new(),
    }
}

/// The user chose not to sync `folder`.
fn exclude(world: &World, folder: &str) {
    world
        .database
        .store()
        .set_exclusions(world.drive, &[item_id(folder)])
        .unwrap();
}

/// `hit` at every single step of the cycle that `scene` is about to do, of which there are at least
/// `least`.
fn every_step_of(scene: fn() -> Scene, hit: Hit, least: usize) {
    every_step_then(scene, hit, least, |_| {});
}

/// The same, and `then` looks at what has come of it each time.
fn every_step_then(scene: fn() -> Scene, hit: Hit, least: usize, then: fn(&World)) {
    quiet_crashes();
    for after in 1.. {
        let mut scene = scene();
        let world = &mut scene.world;
        world.feed();
        let mut worker = world.worker();
        match hit {
            Hit::At(event) => world.hook(after, event),
            Hit::Database(how) => stop_after(after as u32 - 1, how),
        }
        let result = catch_unwind(AssertUnwindSafe(|| worker.cycle()));
        let was_hit = match hit {
            Hit::Database(_) => !never_stopped(),
            Hit::At(_) => {
                let user = world.user.borrow();
                user.log.iter().any(|line| line.contains(" at "))
            }
        };
        unhook();
        let at = format!("{hit:?} after {after} steps");
        world.check().unwrap();
        let anywhere = World::numbers_in(world.dir.path());
        for kept in &scene.kept {
            assert!(anywhere.contains(kept), "{kept} is lost: {at}");
        }
        drop(worker);
        if let Err(crash) = &result {
            crash_name(&**crash).unwrap();
            world.restart();
        }
        *world.now.lock().unwrap() += 25 * 3600;
        world.sync();
        for (path, number) in &scene.there {
            let there = world.user.borrow().number_here(&world.path(path));
            assert_eq!(there, Some(*number), "{path}: {at}");
        }
        then(world);
        for path in &scene.gone {
            assert!(!world.path(path).exists(), "{path}: {at}");
        }
        let here = World::numbers_in(&world.path(""));
        for number in &scene.here {
            assert!(here.contains(number), "{number} is not here: {at}");
        }
        if let Some(names) = scene.names {
            assert_eq!(world.names().len(), names, "{:?}: {at}", world.names());
        }
        if world.two_way {
            world
                .agree()
                .unwrap_or_else(|problem| panic!("{problem}: {at}"));
            world.check().unwrap();
            for path in &scene.gone_if_ended {
                assert!(was_hit || !world.path(path).exists(), "{path}: {at}");
            }
            let kept = world.database.store().uploads(world.root).unwrap();
            assert!(kept.is_empty(), "{kept:?}: {at}");
        }
        let mut paths = Vec::new();
        below(&world.path(""), &mut paths);
        // The marker, and the one it replaced when its writing was cut short, may be there.
        paths.retain(|path| is_ours(path) && !is_marker(path));
        assert!(paths.is_empty(), "left behind: {at}: {paths:?}");
        if !was_hit {
            assert!(after > least, "only {after} steps were met");
            break;
        }
    }
}

const SCENES: [fn() -> Scene; 4] = [
    one_of_each,
    swapped_names,
    folder_deleted_there,
    folder_not_chosen,
];

#[test]
fn every_write_of_the_state_database_can_fail_or_be_the_last() {
    std::thread::scope(|scope| {
        for scene in SCENES {
            for how in [StateStop::Crash, StateStop::DiskFull] {
                scope.spawn(move || every_step_of(scene, Hit::Database(how), 3));
            }
        }
    });
}

#[test]
fn renames_and_whole_folders_come_to_their_end_after_any_step() {
    std::thread::scope(|scope| {
        for scene in SCENES.into_iter().skip(1) {
            for event in [Event::Crash, Event::Fails, Event::Refuses(13), Event::Stop] {
                scope.spawn(move || every_step_of(scene, Hit::At(event), 15));
            }
        }
    });
}

#[test]
fn a_download_goes_on_where_it_broke_off() {
    let mut world = World::new(10);
    world.user.borrow_mut().contents = 13;
    world.put(ROOT, "long");
    world.fake.cloud().moods = vec![Mood::Breaks];
    world.feed();
    let mut worker = world.worker();
    worker.cycle().unwrap();
    assert_eq!(worker.view.issues[0].group, Group::TryLater);
    // The program ends, and the pause passes.
    drop(worker);
    world.restart();
    *world.now.lock().unwrap() += 61;
    world.sync();
    assert_eq!(world.read("long"), Some(14));
    let began = world.fake.cloud().began_at.clone();
    assert_eq!(began, [0, content(14).len() as u64 / 2]);
}

#[test]
fn being_offline_is_waiting_and_no_issue() {
    let mut world = World::new(11);
    world.put(ROOT, "a");
    world.feed();
    let mut worker = world.worker();
    world.fake.cloud().moods = vec![Mood::Offline];
    assert_eq!(worker.cycle(), Err(Halt::Drive(DriveError::Offline)));
    assert!(worker.view.issues.is_empty());
    world.sync_with(&mut worker);
    assert!(world.read("a").is_some());
}

/// The first cycle cannot end: the folder is away, then the drive cannot be reached. What the last run knew is
/// shown all the same, also what was mended since, until a cycle has looked again.
#[test]
fn what_did_not_sync_is_known_from_the_start() {
    let mut world = World::new(165);
    let (id, _) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    by_system::broken_link(&world.path("b")).unwrap();
    let mut worker = world.sync();
    world.edit_there(&id);
    world.sync_with(&mut worker);
    let before = Arc::clone(&worker.view.issues);
    assert_eq!(before.len(), 1);
    assert_eq!(before[0].group, Group::NameTakenHere);
    let trashed = worker.view.trashed_bytes;
    assert!(trashed > 0);
    drop(worker);

    fs::remove_file(world.path("b")).unwrap();
    world.put(ROOT, "c");
    world.feed();
    world.restart();
    assert!(!world.shared.shown().issues_known);
    let mut worker = world.worker();
    let shown = world.shared.shown();
    assert!(shown.issues_known);
    assert_eq!(shown.issues, before);
    let listing = crate::State::GettingReady(crate::Phase::Listing);
    assert_eq!((&shown.state, shown.last_sync), (&listing, None));
    worker.look_how_much_is_trashed();
    assert_eq!(world.shared.shown().trashed_bytes, trashed);

    let root = world.user.borrow().root.clone();
    let away = root.with_extension("away");
    fs::rename(&root, &away).unwrap();
    assert!(matches!(worker.cycle(), Err(Halt::Folder(_))));
    assert_eq!(worker.view.issues, before);
    fs::rename(&away, &root).unwrap();
    world.fake.cloud().moods = vec![Mood::Offline];
    assert_eq!(worker.cycle(), Err(Halt::Drive(DriveError::Offline)));
    assert_eq!(worker.view.issues, before);

    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty() && worker.view.issues_known);
    assert!(world.read("b").is_some() && world.read("c").is_some());
}

#[test]
fn what_cannot_be_read_from_the_journal_is_not_known() {
    let mut world = World::new(166);
    world.put(ROOT, "b");
    by_system::broken_link(&world.path("b")).unwrap();
    world.sync();
    let mut worker = world.worker();
    let journal = rusqlite::Connection::open(world.settings().journal).unwrap();
    journal
        .execute_batch("ALTER TABLE issue RENAME TO away")
        .unwrap();
    // As another root, so that they are read again.
    let another = asya_drive_local::RootId::from_bytes([9; 16]);
    assert!(worker.load_issues(another, 0).is_err());
    for _ in 0..2 {
        assert!(!worker.view.issues_known && worker.view.issues.is_empty());
        assert!(matches!(worker.cycle(), Err(Halt::Database(_))));
    }
    assert!(!worker.view.issues_known);
    journal
        .execute_batch("ALTER TABLE away RENAME TO issue")
        .unwrap();
    worker.cycle().unwrap();
    assert!(worker.view.issues_known);
    assert_eq!(worker.view.issues[0].group, Group::NameTakenHere);
}

/// The user comes back to the question they were asked, also while the drive cannot be reached.
#[test]
fn a_safety_stop_is_shown_again_from_the_start() {
    for verdict in [Verdict::Delete, Verdict::Restore] {
        let mut world = World::new(167);
        world.limits = Limits::new(30, 500).unwrap();
        let ids: Vec<String> = (0..12)
            .map(|n| world.put(ROOT, &format!("f{n}")).0)
            .collect();
        let folder = world.fake.cloud().add(ROOT, "d", None);
        world.put(&folder, "inside");
        let mut worker = world.sync();
        for id in &ids[..4] {
            world.fake.cloud().remove(id);
        }
        world.feed();
        worker.cycle().unwrap();
        let stop = worker.view.stop.clone().unwrap();
        assert_eq!(stop.files.len(), 4);
        drop(worker);

        // Of what was in it the drive has to be asked before there is a plan.
        world.fake.cloud().remove(&folder);
        world.feed();
        world.restart();
        let mut worker = world.worker();
        let shown = world.shared.shown();
        assert_eq!(shown.state, crate::State::SafetyStop);
        assert_eq!(shown.stop.as_ref(), Some(&stop));
        world.fake.cloud().moods = vec![Mood::Offline];
        let halt = worker.cycle().unwrap_err();
        assert_eq!(halt, Halt::Drive(DriveError::Offline));
        worker.halt(&halt, Duration::ZERO);
        assert!(matches!(worker.view.state, crate::State::Waiting { .. }));
        assert_eq!(worker.view.stop.as_ref(), Some(&stop));
        assert_eq!(world.names().len(), 14);

        let answered = world.shared.desk().answer(stop.id, verdict);
        assert_eq!(answered, Answered::Accepted);
        world.sync_with(&mut worker);
        assert!(worker.view.stop.is_none());
        let left = if verdict == Verdict::Delete { 8 } else { 12 };
        assert_eq!(world.names().len(), left);
        drop(worker);
        world.restart();
        assert!(world.worker().view.stop.is_none(), "it is over");
    }
}

#[test]
fn a_file_that_does_not_arrive_whole_waits_for_its_time() {
    let mut world = World::new(12);
    let (id, _) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    world.fake.cloud().moods = vec![Mood::Fine, Mood::Differs];
    let mut worker = world.sync();
    assert_eq!(worker.view.issues[0].group, Group::NotAsListed);
    assert!(world.read("a").is_none() && world.read("b").is_some());
    *world.now.lock().unwrap() += 1_000_000;
    let fetches = world.fake.cloud().fetches;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().fetches, fetches, "not asked for again");
    let new = world.edit_there(&id);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(new));
    assert!(worker.view.issues.is_empty());
}

#[test]
fn a_file_served_otherwise_is_kept_and_told_and_an_edit_of_it_too() {
    let mut world = World::new(13);
    let (id, number) = world.put(ROOT, "live.HEIC");
    world.fake.cloud().nodes.get_mut(&id).unwrap().altered = true;
    let mut worker = world.sync();
    assert_eq!(world.read("live.HEIC"), Some(number));
    assert_eq!(worker.view.issues[0].group, Group::LivePhoto);
    let fetches = world.fake.cloud().fetches;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().fetches, fetches, "not fetched again");
    let mine = world.write("live.HEIC");
    world.sync_with(&mut worker);
    assert_eq!(world.read("live.HEIC"), Some(mine));
}

#[test]
fn many_deletions_ask_first_and_the_answer_is_for_those_shown() {
    let mut world = World::new(14);
    world.limits = Limits::new(30, 500).unwrap();
    let ids: Vec<String> = (0..6)
        .map(|n| world.put(ROOT, &format!("f{n}")).0)
        .collect();
    let mut worker = world.sync();
    for id in &ids[..4] {
        world.fake.cloud().remove(id);
    }
    world.feed();
    worker.cycle().unwrap();
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!((stop.files.len(), stop.synced), (4, 6));
    assert_eq!(world.names().len(), 6);
    assert_eq!(
        world.shared.desk().answer(stop.id, Verdict::Restore),
        Answered::Accepted
    );
    world.sync_with(&mut worker);
    assert!(worker.view.stop.is_none());
    assert_eq!(world.names().len(), 6, "kept");
    // They are the user's own now.
    world.sync_with(&mut worker);
    assert!(world.trashed().is_empty());
}

#[test]
fn deletions_are_counted_until_the_user_is_asked_and_those_agreed_to_are_not() {
    let mut world = World::new(25);
    world.limits = Limits::new(30, 500).unwrap();
    let ids: Vec<String> = (0..8)
        .map(|n| world.put(ROOT, &format!("f{n}")).0)
        .collect();
    let mut worker = world.sync();
    let counted = |world: &World| {
        let store = world.database.store();
        store
            .recent_deletions(world.root, asya_drive_state::Side::Local, 0)
            .unwrap()
    };
    for (n, id) in ids[..2].iter().enumerate() {
        world.fake.cloud().remove(id);
        world.sync_with(&mut worker);
        assert_eq!(counted(&world), n as u64 + 1);
    }
    for id in &ids[2..6] {
        world.fake.cloud().remove(id);
    }
    world.feed();
    worker.cycle().unwrap();
    let stop = worker.view.stop.clone().unwrap();
    assert_eq!(
        world.shared.desk().answer(stop.id, Verdict::Delete),
        Answered::Accepted
    );
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["f6", "f7"]);
    assert_eq!(counted(&world), 0, "counted anew, without those agreed to");
}

#[test]
fn an_empty_drive_deletes_nothing() {
    let mut world = World::new(15);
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
    assert_eq!(
        world.shared.desk().answer(stop.id, Verdict::Delete),
        Answered::NotOffered
    );
    worker.cycle().unwrap();
    assert_eq!(world.names().len(), 3);
}

#[test]
fn without_a_trash_nothing_is_replaced_or_deleted_and_the_rest_goes_on() {
    let mut world = World::new(16);
    let (id, old) = world.put(ROOT, "a");
    let (gone, _) = world.put(ROOT, "gone");
    world.sync();
    // A file where the trash would be.
    let trash = by_system::trash_place(&world.dir.path().join("home"));
    fs::remove_dir_all(&trash).ok();
    fs::create_dir_all(trash.parent().unwrap()).unwrap();
    fs::write(&trash, "").unwrap();
    world.edit_there(&id);
    world.fake.cloud().remove(&gone);
    let (_, new) = world.put(ROOT, "new");
    let mut worker = world.sync();
    assert_eq!((world.read("a"), world.read("new")), (Some(old), Some(new)));
    assert!(world.read("gone").is_some());
    assert_eq!(worker.view.trash.as_ref().unwrap().waiting, 2);
    fs::remove_file(&trash).unwrap();
    world.sync_with(&mut worker);
    assert!(worker.view.trash.is_none());
    assert_ne!(world.read("a"), Some(old));
    assert!(world.read("gone").is_none());
}

#[test]
fn a_folder_that_is_gone_or_another_deletes_nothing() {
    let mut world = World::new(17);
    world.put(ROOT, "a");
    let mut worker = world.sync();
    let path = world.path("");
    let away = world.dir.path().join("away");
    fs::rename(&path, &away).unwrap();
    world.feed();
    assert_eq!(
        worker.cycle(),
        Err(Halt::Folder(crate::FolderProblem::Missing))
    );
    fs::create_dir(&path).unwrap();
    assert_eq!(
        worker.cycle(),
        Err(Halt::Folder(crate::FolderProblem::Replaced))
    );
    fs::remove_dir(&path).unwrap();
    fs::rename(&away, &path).unwrap();
    world.sync_with(&mut worker);
    assert!(world.read("a").is_some());
}

#[test]
fn a_file_missing_after_a_cycle_that_did_not_finish_comes_again() {
    quiet_crashes();
    let mut world = World::new(18);
    let (_, number) = world.put(ROOT, "a");
    world.sync();
    world.put(ROOT, "b");
    world.feed();
    let mut worker = world.worker();
    // As a copy of the disk made before "a" was written, opened after a crash.
    world.hook(12, Event::Crash);
    assert!(catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err());
    unhook();
    drop(worker);
    world.restart();
    fs::remove_file(world.path("a")).unwrap();
    world.sync();
    assert_eq!(world.read("a"), Some(number));
}

#[test]
fn after_a_crash_one_look_is_enough_and_deleting_works_again() {
    quiet_crashes();
    for after in 1.. {
        let mut world = World::new(26);
        world.put(ROOT, "a");
        world.sync();
        world.put(ROOT, "b");
        world.feed();
        let mut worker = world.worker();
        world.hook(after, Event::Crash);
        let crashed = catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err();
        unhook();
        drop(worker);
        if !crashed {
            assert!(after > 20);
            break;
        }
        world.restart();
        world.sync();
        assert_eq!(world.names(), ["a", "b"], "after {after} steps");
        fs::remove_file(world.path("a")).unwrap();
        world.sync();
        assert_eq!(world.names(), ["b"], "after {after} steps");
    }
}

#[test]
fn a_name_taken_by_a_link_is_told_and_the_link_stays() {
    let mut world = World::new(19);
    by_system::broken_link(&world.path("a")).unwrap();
    let (id, number) = world.put(ROOT, "a");
    let mut worker = world.sync();
    assert_eq!(worker.view.issues[0].group, Group::NameTakenHere);
    assert!(worker.issues.has(&id));
    assert!(world.path("a").is_symlink());
    fs::remove_file(world.path("a")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(number));
    assert!(worker.view.issues.is_empty());
}

#[test]
fn an_edit_at_the_last_moment_is_kept() {
    // At every step of a replacement the user saves the file once more.
    for after in 1..80 {
        let mut world = World::new(20);
        let (id, _) = world.put(ROOT, "a");
        world.sync();
        let theirs = world.edit_there(&id);
        world.feed();
        let mut worker = world.worker();
        let mine = world.user.borrow_mut().new_content();
        let (path, new) = (world.path("a"), world.dir.path().join("saving"));
        let over = Rc::new(RefCell::new(None));
        let saved_over = Rc::clone(&over);
        let mut left = after;
        asya_drive_local::on_step(move |_| {
            left -= i32::from(left > 0);
            if left == 0 && !new.with_extension("done").exists() {
                fs::write(&new, content(mine)).unwrap();
                *saved_over.borrow_mut() = read(&path).as_deref().and_then(number_of);
                fs::rename(&new, &path).unwrap();
                fs::write(new.with_extension("done"), "").unwrap();
            }
            Ok(())
        });
        let _ = worker.cycle();
        asya_drive_local::no_hook();
        if !world.dir.path().join("saving.done").exists() {
            assert!(after > 10);
            break;
        }
        world.sync_with(&mut worker);
        let here = World::numbers_in(&world.path(""));
        assert!(here.contains(&mine), "lost after {after} steps");
        // Unless the user saved over it, the drive's version is here as well.
        let was_over_it = *over.borrow() == Some(theirs);
        assert!(
            here.contains(&theirs) || was_over_it,
            "not come after {after} steps"
        );
    }
}

#[test]
fn an_unreadable_journal_is_set_aside_and_costs_nothing_but_a_download() {
    let mut world = World::new(21);
    world.put(ROOT, "a");
    world.sync();
    fs::write(world.dir.path().join("journal.db"), "no database at all").unwrap();
    let _ = fs::remove_file(world.dir.path().join("journal.db-wal"));
    world.put(ROOT, "b");
    world.sync();
    assert_eq!(world.names(), ["a", "b"]);
    let aside = fs::read_dir(world.dir.path())
        .unwrap()
        .flatten()
        .any(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .contains("journal.db.unreadable-")
        });
    assert!(aside);
}

#[test]
fn a_whole_folder_deleted_there_goes_to_the_trash_as_one() {
    let mut world = World::new(22);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let inner = world.fake.cloud().add(&folder, "e", None);
    let (_, one) = world.put(&folder, "one");
    let (_, two) = world.put(&inner, "two");
    let (_, keep) = world.put(ROOT, "keep");
    world.sync();
    world.fake.cloud().remove(&folder);
    let worker = world.sync();
    assert_eq!(
        (world.names(), world.read("keep")),
        (vec!["keep".to_owned()], Some(keep))
    );
    assert_eq!(world.trashed(), [one, two].into());
    let trash = trash_files(&world);
    assert_eq!(
        fs::read_dir(trash).unwrap().count(),
        1,
        "one entry to restore"
    );
    assert!(worker.view.issues.is_empty());
}

#[test]
fn what_was_put_into_a_folder_while_it_goes_stays() {
    // At every step of the deletion of a folder the user saves a file in it.
    for after in 1..200 {
        let mut world = World::new(23);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        world.put(&folder, "one");
        world.put(ROOT, "keep");
        world.sync();
        world.fake.cloud().remove(&folder);
        world.feed();
        let mut worker = world.worker();
        let mine = world.user.borrow_mut().new_content();
        let path = world.path("d/mine");
        let done = Rc::new(RefCell::new(None));
        let saved = Rc::clone(&done);
        let mut left = after;
        asya_drive_local::on_step(move |_| {
            left -= 1;
            if left == 0 {
                *saved.borrow_mut() = Some(fs::write(&path, content(mine)).is_ok());
            }
            Ok(())
        });
        let _ = worker.cycle();
        asya_drive_local::no_hook();
        let Some(was_saved) = *done.borrow() else {
            assert!(after > 5);
            break;
        };
        world.sync_with(&mut worker);
        if was_saved {
            let here = World::numbers_in(&world.path(""));
            assert!(here.contains(&mine), "lost after {after} steps");
        }
    }
}

#[test]
fn many_downloads_run_at_a_time_and_each_folder_comes_before_what_is_in_it() {
    let mut world = World::new(24);
    world.runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let mut expected = BTreeMap::new();
    let mut folder = ROOT.to_owned();
    let mut path = PathBuf::new();
    for depth in 0..5 {
        for n in 0..12 {
            let name = format!("f{n}");
            let (_, number) = world.put(&folder, &name);
            expected.insert(path.join(name), number);
        }
        let name = format!("d{depth}");
        folder = world.fake.cloud().add(&folder, &name, None);
        path.push(name);
    }
    let mut worker = world.worker();
    worker.one_by_one = false;
    world.sync_with(&mut worker);
    for (path, number) in expected {
        assert_eq!(world.read(path.to_str().unwrap()), Some(number), "{path:?}");
    }
    assert!(worker.view.transfers.is_empty() && worker.view.queued == 0);
    // And a deletion, whose question goes out beside them.
    let gone = world.fake.cloud().nodes.keys().next().unwrap().clone();
    world.fake.cloud().remove(&gone);
    world.sync_with(&mut worker);
    assert_eq!(world.trashed().len(), 1);
}

#[test]
fn a_folder_the_drive_has_under_another_id_is_the_same_folder() {
    let mut world = World::new(27);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, one) = world.put(&folder, "one");
    world.put(ROOT, "keep");
    world.sync();
    // Deleted and made again there, before anybody looked.
    world.fake.cloud().remove(&folder);
    let other = world.fake.cloud().add(ROOT, "d", None);
    let (_, two) = world.put(&other, "two");
    world.sync();
    assert_eq!(world.names(), ["d", "d/two", "keep"]);
    assert_eq!(world.read("d/two"), Some(two));
    assert_eq!(world.trashed(), [one].into());
    let store = world.database.store();
    let known = |id: &str| store.base_item(world.root, &item_id(id)).unwrap();
    assert!(known(&other).is_some() && known(&folder).is_none());
}

#[test]
fn a_download_that_panics_is_a_failure_of_that_file() {
    let mut world = World::new(28);
    world.runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    for n in 0..6 {
        world.put(ROOT, &format!("f{n}"));
    }
    world.fake.cloud().moods = vec![Mood::Panics];
    let mut worker = world.worker();
    worker.one_by_one = false;
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 5);
    assert_eq!(worker.view.issues[0].group, Group::TryLater);
    *world.now.lock().unwrap() += 61;
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 6);
}

#[test]
fn what_is_there_again_when_it_is_to_be_deleted_stays() {
    let mut world = World::new(29);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    let node = world.fake.cloud().nodes[&id].clone();
    world.fake.cloud().remove(&id);
    world.feed();
    // Restored from the recycle bin, and the feed has not told yet.
    world.fake.cloud().nodes.insert(id.clone(), node);
    let wanted = worker.view.feed_wanted;
    worker.cycle().unwrap();
    assert_eq!(world.read("a"), Some(number));
    assert!(world.trashed().is_empty());
    assert!(worker.view.feed_wanted > wanted, "the feed is asked for");
}

#[test]
fn a_step_is_not_done_when_the_drive_changed_since_it_was_planned() {
    let mut world = World::new(30);
    world.put(ROOT, "a");
    let (id, _) = world.put(ROOT, "b");
    world.feed();
    let mut worker = world.worker();
    // While the first file is fetched the feed tells of the other.
    let (fake, database) = (world.fake.clone(), Arc::clone(&world.database));
    let (drive, pages) = (world.drive, Rc::clone(&world.pages));
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == "record a download" && fake.cloud().nodes[&id].name == "b" {
            fake.cloud().relocate(&id, ROOT, "c");
            pages.borrow_mut().feed(&database, drive, &fake, true);
        }
        Ok(())
    })));
    worker.cycle().unwrap();
    unhook();
    assert_eq!(world.names(), ["a"]);
    assert_eq!(world.fake.cloud().fetches, 1);
}

#[test]
fn both_versions_stay_also_when_the_journal_is_lost_in_a_crash() {
    quiet_crashes();
    for after in 1.. {
        let mut world = World::new(31);
        let (id, _) = world.put(ROOT, "a");
        world.sync();
        let mine = world.write("a");
        let theirs = world.edit_there(&id);
        world.feed();
        let mut worker = world.worker();
        world.hook(after, Event::Crash);
        let crashed = catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err();
        unhook();
        drop(worker);
        if !crashed {
            assert!(after > 30);
            break;
        }
        world.restart();
        for name in ["journal.db", "journal.db-wal", "journal.db-shm"] {
            let _ = fs::remove_file(world.dir.path().join(name));
        }
        let worker = world.sync();
        // Whatever an exchange left under a temporary name stays, and the user knows where.
        let mut left = Vec::new();
        below(&world.path(""), &mut left);
        left.retain(|path| is_ours(path) && !is_marker(path));
        for left in left {
            let told = worker.view.issues.iter().any(|issue| {
                issue.group == Group::StillHere && world.path("").join(&issue.path) == left
            });
            assert!(told, "{left:?} after {after} steps");
        }
        let here = World::numbers_in(&world.path(""));
        assert_eq!(world.read("a"), Some(theirs), "after {after} steps");
        assert!(here.contains(&mine), "after {after} steps");
        assert!(
            world.names().len() <= 2,
            "{:?} after {after} steps",
            world.names()
        );
        assert!(!world.trashed().contains(&mine), "after {after} steps");
    }
}

#[test]
fn a_step_waits_for_those_before_it_also_while_they_wait_for_the_drive() {
    let mut world = World::new(32);
    world.runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "keep");
    world.sync();
    // The name is only free once the drive has said that the file is gone.
    world.fake.cloud().remove(&id);
    let folder = world.fake.cloud().add(ROOT, "a", None);
    let (_, inside) = world.put(&folder, "b");
    world.feed();
    world.fake.cloud().moods = vec![Mood::Slow];
    let mut worker = world.worker();
    worker.one_by_one = false;
    worker.cycle().unwrap();
    assert_eq!(world.read("a/b"), Some(inside), "all in one cycle");
    assert_eq!(world.trashed(), [number].into());
}

#[test]
fn a_file_the_feed_does_not_know_is_gone_is_not_asked_for_again_and_again() {
    let mut world = World::new(33);
    let (id, _) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    world.feed();
    world.fake.cloud().nodes.remove(&id);
    let mut worker = world.worker();
    worker.cycle().unwrap();
    // The feed is asked, and until it tells something the file waits, without an issue. Nobody says
    // that everything is done.
    assert_eq!(
        (worker.view.feed_wanted, world.fake.cloud().fetches),
        (1, 2)
    );
    assert_eq!(worker.cycle(), Ok(Next::Waits));
    assert!(worker.view.issues.is_empty() && worker.stale_until().is_some());
    assert_eq!(world.fake.cloud().fetches, 2);
    // It tells of something else: the file is asked for once more, and the feed still has its time.
    world.put(ROOT, "c");
    *world.now.lock().unwrap() += 100;
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty() && world.fake.cloud().fetches > 2);
    assert!(worker.stale_until().is_some());
    // In vain: the drive is listed in full, which leaves the file out, and it is asked for by its id.
    *world.now.lock().unwrap() += 200;
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    let fetches = world.fake.cloud().fetches;
    *world.now.lock().unwrap() += 1000;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().fetches, fetches);
    assert_eq!(world.names(), ["b", "c"]);
}

#[test]
fn a_feed_that_says_nothing_new_is_not_asked_without_a_pause() {
    let mut world = World::new(35);
    let (id, _) = world.put(ROOT, "a");
    world.put(ROOT, "b");
    world.feed();
    world.fake.cloud().nodes.remove(&id);
    let mut worker = world.worker();
    worker.cycle().unwrap();
    let mut heard = 0;
    let before = world.fake.cloud().fetches;
    for _ in 0..240 {
        // Every page brings a cycle, also one with nothing in it; and so does the time it is asked for again.
        let is_told = worker.view.feed_wanted > heard;
        heard = worker.view.feed_wanted;
        if is_told {
            world.feed();
        }
        if is_told || worker.stale_until().is_none() {
            worker.cycle().unwrap();
        }
        *world.now.lock().unwrap() += 1;
    }
    assert!((5..=10).contains(&heard), "asked {heard} times");
    let fetches = world.fake.cloud().fetches - before;
    assert!((5..=20).contains(&fetches), "{fetches} times");
    assert!(worker.view.issues.is_empty());
}

#[test]
fn a_deletion_cut_short_by_a_crash_is_counted_once() {
    quiet_crashes();
    for after in 1.. {
        let mut world = World::new(34);
        let (id, _) = world.put(ROOT, "a");
        world.put(ROOT, "keep");
        world.sync();
        world.fake.cloud().remove(&id);
        world.feed();
        let mut worker = world.worker();
        world.hook(after, Event::Crash);
        let crashed = catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err();
        unhook();
        drop(worker);
        if crashed {
            world.restart();
        }
        world.sync();
        assert!(world.read("a").is_none(), "after {after} steps");
        let store = world.database.store();
        let counted = store
            .recent_deletions(world.root, asya_drive_state::Side::Local, 0)
            .unwrap();
        assert_eq!(counted, 1, "after {after} steps");
        if !crashed {
            assert!(after > 20);
            break;
        }
    }
}

#[test]
fn a_place_that_would_make_the_base_a_loop_makes_it_forget_the_item() {
    let mut world = World::new(35);
    let outer = world.fake.cloud().add(ROOT, "outer", None);
    let inner = world.fake.cloud().add(&outer, "inner", None);
    let mut worker = world.sync();
    worker
        .record_base(&asya_drive_state::BaseUpdate {
            id: Some(item_id(&outer)),
            place: Some((item_id(&inner), "outer".to_owned())),
            ..asya_drive_state::BaseUpdate::default()
        })
        .unwrap();
    let known = |world: &World, id: &str| {
        let store = world.database.store();
        store.base_item(world.root, &item_id(id)).unwrap()
    };
    assert!(known(&world, &outer).is_none() && known(&world, &inner).is_some());
    // And both are in step again, with nothing moved.
    world.sync_with(&mut worker);
    assert_eq!(known(&world, &outer).unwrap().parent, item_id(ROOT));
    assert_eq!(world.names(), ["outer", "outer/inner"]);
}

#[test]
fn what_was_in_a_folder_that_is_gone_is_asked_about_until_nothing_is_left() {
    let mut world = World::new(36);
    let top = world.fake.cloud().add(ROOT, "d", None);
    let mut folder = top.clone();
    world.put(&folder, "file");
    for name in ["e", "f"] {
        folder = world.fake.cloud().add(&folder, name, None);
        world.put(&folder, "file");
    }
    world.put(ROOT, "keep");
    world.sync();
    world.fake.cloud().remove(&top);
    // One cycle asks for all of it.
    world.feed();
    let mut worker = world.worker();
    worker.cycle().unwrap();
    assert_eq!(world.names(), ["keep"]);
    assert_eq!(world.trashed().len(), 3);
}

/// The open root, and the file `path` in it.
fn look(
    world: &World,
    path: &str,
) -> (
    asya_drive_local::SyncRoot,
    asya_drive_local::RelPath,
    asya_drive_local::FileState,
) {
    let bound = world.database.store().sync_roots(world.drive).unwrap();
    let record = convert::root_record(&bound[0]);
    let root = asya_drive_local::SyncRoot::open(&bound[0].local_path, record).unwrap();
    let path = convert::rel_path(Path::new(path)).unwrap();
    let state = *root.look(&path).unwrap().unwrap().as_file().unwrap();
    (root, path, state)
}

/// "a" was moved to "b" and copied back, which is known, and then changed there. Its id, the old
/// content and the new one.
fn moved_and_copied_back() -> (World, Worker<Fake>, String, usize, usize) {
    let mut world = World::new(37);
    let (id, old) = world.put(ROOT, "a");
    world.sync();
    fs::rename(world.path("a"), world.path("b")).unwrap();
    fs::copy(world.path("b"), world.path("a")).unwrap();
    let mut worker = world.worker();
    let (root, path, state) = look(&world, "a");
    assert!(worker.hash(&root, &path, &state).unwrap().is_some());
    let new = world.edit_there(&id);
    world.feed();
    (world, worker, id, old, new)
}

#[test]
fn the_base_knows_which_file_is_the_item_before_it_is_replaced() {
    let (world, mut worker, id, ..) = moved_and_copied_back();
    let (database, root) = (Arc::clone(&world.database), world.root);
    let before = database.store().base_item(root, &item_id(&id)).unwrap();
    let before = before.unwrap().local.identity;
    let seen = Rc::new(RefCell::new(None));
    let saw = Rc::clone(&seen);
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == "give a download its name" {
            *saw.borrow_mut() = database.store().base_item(root, &item_id(&id)).unwrap();
        }
        Ok(())
    })));
    worker.cycle().unwrap();
    unhook();
    let known = seen.borrow_mut().take().unwrap();
    assert_ne!(
        known.local.identity, before,
        "not the one that was moved away"
    );
    assert_eq!(
        known.local.mtime.sec,
        i64::MIN,
        "and never taken for unchanged"
    );
}

#[test]
fn a_copy_under_the_old_name_is_replaced_and_the_moved_file_stays() {
    quiet_crashes();
    for event in [Event::Crash, Event::Fails, Event::Refuses(13), Event::Stop] {
        for after in 1.. {
            let (mut world, mut worker, _, old, new) = moved_and_copied_back();
            world.hook(after, event);
            let result = catch_unwind(AssertUnwindSafe(|| worker.cycle()));
            unhook();
            drop(worker);
            if result.is_err() {
                world.restart();
            }
            *world.now.lock().unwrap() += 25 * 3600;
            world.sync();
            let at = format!("{event:?} after {after} steps");
            assert_eq!(world.read("a"), Some(new), "{at}");
            assert_eq!(world.read("b"), Some(old), "{at}");
            let was_hit = world
                .user
                .borrow()
                .log
                .iter()
                .any(|line| line.contains(" at "));
            if !was_hit {
                assert!(after > 40);
                assert_eq!(world.names(), ["a", "b"]);
                break;
            }
        }
    }
}

#[test]
fn many_small_deletions_reach_the_limit_too_but_not_over_days() {
    for (pause, stops) in [(60, true), (25 * 3600, false)] {
        let mut world = World::new(38);
        world.limits = Limits::new(30, 500).unwrap();
        let ids: Vec<String> = (0..10)
            .map(|n| world.put(ROOT, &format!("f{n}")).0)
            .collect();
        let mut worker = world.sync();
        for id in &ids[..4] {
            *world.now.lock().unwrap() += pause;
            world.fake.cloud().remove(id);
            world.sync_with(&mut worker);
        }
        assert_eq!(worker.view.stop.is_some(), stops);
        assert_eq!(world.names().len(), if stops { 7 } else { 6 });
    }
}

fn known(world: &World, id: &str) -> Option<asya_drive_state::BaseItem> {
    let store = world.database.store();
    store.base_item(world.root, &item_id(id)).unwrap()
}

/// Refuses each step of `whats` until [`unhook`].
fn refuse(whats: &'static [&'static str]) {
    asya_drive_local::on_step(move |what| {
        if whats.contains(&what) {
            Err(std::io::Error::from_raw_os_error(by_system::DENIED))
        } else {
            Ok(())
        }
    });
}

#[test]
fn one_version_is_started_again_three_times_at_most_also_over_restarts() {
    for is_moved in [false, true] {
        let mut world = World::new(42);
        world.user.borrow_mut().contents = 13;
        let (id, _) = world.put(ROOT, "long");
        world.feed();
        let mut worker = world.worker();
        world.fake.cloud().moods = vec![Mood::Breaks, Mood::StartAgain, Mood::StartAgain];
        worker.cycle().unwrap();
        assert_eq!(worker.view.issues[0].group, Group::TryLater);
        drop(worker);
        world.restart();
        *world.now.lock().unwrap() += 61;
        if is_moved {
            // What was fetched is of no use in another folder; the count is.
            let folder = world.fake.cloud().add(ROOT, "d", None);
            world.fake.cloud().relocate(&id, &folder, "long");
        }
        world.fake.cloud().moods = vec![Mood::StartAgain, Mood::StartAgain];
        let mut worker = world.sync();
        assert_eq!(world.fake.cloud().moods, [] as [crate::simulation::Mood; 0]);
        assert_eq!(worker.view.issues[0].group, Group::NotAsListed);
        let fetches = world.fake.cloud().fetches;
        *world.now.lock().unwrap() += 1_000_000;
        world.sync_with(&mut worker);
        assert_eq!(world.fake.cloud().fetches, fetches, "not asked for again");
        // Another version counts anew.
        let new = world.edit_there(&id);
        world.fake.cloud().moods = vec![Mood::StartAgain; 3];
        world.sync_with(&mut worker);
        let path = if is_moved { "d/long" } else { "long" };
        assert_eq!(world.read(path), Some(new));
        assert!(worker.view.issues.is_empty());
    }
}

#[test]
fn a_file_served_otherwise_is_told_also_when_the_drive_gives_no_hash() {
    let mut world = World::new(43);
    let (id, number) = world.put(ROOT, "page.one");
    {
        let mut cloud = world.fake.cloud();
        let node = cloud.nodes.get_mut(&id).unwrap();
        (node.altered, node.hashed) = (true, false);
    }
    let mut worker = world.sync();
    assert_eq!(world.read("page.one"), Some(number));
    assert_eq!(worker.view.issues[0].group, Group::AsServed);
    let fetches = world.fake.cloud().fetches;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().fetches, fetches, "not fetched again");
}

#[test]
fn a_replaced_file_that_cannot_be_put_away_is_told_and_put_away_later() {
    for is_edited in [false, true] {
        let mut world = World::new(44);
        let (id, old) = world.put(ROOT, "a");
        world.sync();
        let before = if is_edited { world.write("a") } else { old };
        let new = world.edit_there(&id);
        world.feed();
        let mut worker = world.worker();
        refuse(&["move to the trash", "keep a replaced file"]);
        for _ in 0..3 {
            worker.cycle().unwrap();
            assert_eq!(world.read("a"), Some(new));
            assert!(World::numbers_in(&world.path("")).contains(&before));
            let issues = &worker.view.issues;
            let told = issues.iter().find(|issue| issue.group == Group::StillHere);
            let told = told.unwrap();
            assert!(is_ours(&told.path) && world.path("").join(&told.path).exists());
            let detail = told.detail.as_deref().unwrap();
            let whose = if is_edited { "your version" } else { "older" };
            assert!(
                detail.contains(whose) && detail.contains("\u{201c}a\u{201d}"),
                "{detail}"
            );
        }
        unhook();
        world.sync_with(&mut worker);
        assert!(worker.view.issues.is_empty());
        assert_eq!(world.read("a"), Some(new));
        if is_edited {
            assert!(World::numbers_in(&world.path("")).contains(&before));
            assert_eq!(world.names().len(), 2);
        } else {
            assert_eq!(world.trashed(), [before].into());
        }
    }
}

#[test]
fn a_mark_is_taken_back_only_when_it_is_certain_that_nothing_was_deleted() {
    let mut world = World::new(45);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "keep");
    world.sync();
    world.fake.cloud().remove(&id);
    world.feed();
    let mut worker = world.worker();
    refuse(&["move to the trash"]);
    worker.cycle().unwrap();
    unhook();
    assert_eq!(world.read("a"), Some(number));
    assert_eq!(known(&world, &id).unwrap().removing, None);
    assert_eq!(worker.view.issues[0].group, Group::StillHere);

    // It is moved, and before anybody can look at it the user has a new file there.
    *world.now.lock().unwrap() += 25 * 3600;
    let mine = world.user.borrow_mut().new_content();
    let path = world.path("a");
    asya_drive_local::on_step(move |what| {
        if what == "look at the trashed item" {
            fs::write(&path, content(mine)).unwrap();
            return Err(std::io::Error::from_raw_os_error(EIO));
        }
        Ok(())
    });
    worker.cycle().unwrap();
    unhook();
    assert_eq!(world.read("a"), Some(mine));
    let removing = known(&world, &id).unwrap().removing;
    assert_eq!(removing, Some(asya_drive_state::Side::Local));
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(
        world.read("a"),
        Some(mine),
        "never mistaken for the old one"
    );
    assert!(known(&world, &id).is_none());
}

/// Writes down that `path` here was synced once as the item `id`, which the drive had with the content
/// `there` and in the version `ctag`, and no page of changes tells of.
fn was_synced(world: &World, path: &str, id: &str, there: &[u8], ctag: String) {
    let (_, _, state) = look(world, path);
    let hash = QuickXorHash::of(there).to_string();
    let item = asya_drive_state::BaseItem {
        id: item_id(id),
        parent: item_id(ROOT),
        name: path.to_owned(),
        kind: asya_drive_state::BaseKind::File,
        size: Some(state.size),
        hash: Some(hash.clone()),
        etag: Some("e0".to_owned()),
        ctag: Some(ctag),
        modified_ms: None,
        local: convert::kept_file(&state),
        local_hash: Some(hash),
        online: None,
        altered: false,
        interim: None,
        removing: None,
    };
    let mut store = world.database.store();
    store.record_base(world.root, &item).unwrap();
}

/// The new file `path` here was synced once as "i77", which the drive has as `name` and no page of
/// changes tells of. Its content.
fn synced_and_never_listed(world: &World, path: &str, name: &str) -> usize {
    let number = world.write(path);
    was_synced(world, path, "i77", &content(number), format!("c{number}"));
    let node = Node {
        parent: ROOT.to_owned(),
        name: name.to_owned(),
        content: Some(number),
        history: vec![number],
        follows: Vec::new(),
        altered: false,
        hashed: true,
        changed: 0,
        is_document: false,
        also_in: Vec::new(),
        edited: 0,
    };
    world.fake.cloud().nodes.insert("i77".to_owned(), node);
    number
}

#[test]
fn an_item_the_drive_never_listed_has_everything_listed_once() {
    let mut world = World::new(46);
    world.put(ROOT, "keep");
    world.sync();
    let number = synced_and_never_listed(&world, "old name", "new name");
    world.feed();
    let mut worker = world.worker();
    assert_eq!(worker.cycle(), Err(Halt::Feed));
    assert_eq!(worker.view.feed_wanted, 1);
    assert_eq!(world.names(), ["keep", "old name"]);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["keep", "new name"]);
    assert_eq!(world.read("new name"), Some(number));
    assert_eq!(worker.view.feed_wanted, 1, "once");
}

#[test]
fn what_is_left_in_a_folder_nobody_knows_is_looked_at_and_stays() {
    let mut world = World::new(47);
    let (id, number) = world.put(ROOT, "a");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    // Its folder left the base and the drive, and it is gone from the drive as well.
    let mut item = known(&world, &id).unwrap();
    item.parent = item_id("i99");
    world
        .database
        .store()
        .record_base(world.root, &item)
        .unwrap();
    world.fake.cloud().remove(&id);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(number), "moved here, so it stays");
    assert!(world.trashed().is_empty());
    // It goes up once changes go both ways, and the base is rid of the old item.
    world.two_way = true;
    world.sync();
    assert!(known(&world, &id).is_none());
    assert_eq!(world.read("a"), Some(number));
    world.check().unwrap();
    world.agree().unwrap();
}

#[test]
fn a_drive_folder_with_another_id_keeps_all_that_is_in_it() {
    let mut world = World::new(48);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, number) = world.put(&folder, "a");
    world.sync();
    // As if it had been bound while the drive called it otherwise.
    let bound = |world: &World| {
        let store = world.database.store();
        store.sync_roots(world.drive).unwrap()[0]
            .remote_folder
            .clone()
    };
    let before = item_id("before");
    world
        .database
        .store()
        .replace_root_id(world.root, &before)
        .unwrap();
    assert_eq!(known(&world, &folder).unwrap().parent, before);
    let fetches = world.fake.cloud().fetches;
    world.sync();
    assert_eq!(bound(&world), item_id(ROOT));
    assert_eq!(known(&world, &folder).unwrap().parent, item_id(ROOT));
    assert_eq!(world.fake.cloud().fetches, fetches);
    assert_eq!(world.read("d/a"), Some(number));
    assert!(world.trashed().is_empty());
}

#[test]
fn a_folder_no_longer_chosen_goes_but_nothing_the_drive_does_not_have() {
    let mut world = World::new(49);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, first) = world.put(&folder, "a");
    let (_, second) = world.put(&folder, "b");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    // Edited in a way neither its size nor its time shows.
    let path = world.path("d/a");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    // Another content of the same length.
    let mine = first + 5;
    assert_eq!(content(mine).len(), content(first).len());
    fs::write(&path, content(mine)).unwrap();
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_modified(modified).unwrap();
    drop(file);
    world.user.borrow_mut().own.insert(mine);
    exclude(&world, &folder);
    let drive = world.fake.cloud().nodes.clone();
    world.sync_with(&mut worker);
    assert_eq!(world.read("d/a"), Some(mine));
    assert!(!world.trashed().contains(&mine));
    assert!(world.trashed().iter().all(|number| *number == second));
    assert_eq!(world.fake.cloud().nodes, drive);
}

/// The folder leaves the base with the first plan; a later one must not take what was moved out of it
/// for a part of it.
#[test]
fn what_was_moved_out_of_a_folder_no_longer_chosen_stays_for_good() {
    quiet_crashes();
    for event in [Event::User, Event::Crash, Event::Refuses(13)] {
        for after in 1.. {
            let mut world = World::new(50);
            let folder = world.fake.cloud().add(ROOT, "d", None);
            let (_, out) = world.put(&folder, "a");
            let (_, inside) = world.put(&folder, "b");
            world.sync();
            fs::rename(world.path("d/a"), world.path("a")).unwrap();
            exclude(&world, &folder);
            world.feed();
            let mut worker = world.worker();
            // The first round is without a disturbance.
            let is_quiet = matches!(event, Event::User);
            if !is_quiet {
                world.hook(after, event);
            }
            let crashed = catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err();
            unhook();
            drop(worker);
            if crashed {
                world.restart();
            }
            *world.now.lock().unwrap() += 25 * 3600;
            let mut worker = world.sync();
            // And once more, with what the first plans left in the base.
            world.sync_with(&mut worker);
            let at = format!("{event:?} after {after} steps");
            assert_eq!(world.read("a"), Some(out), "{at}");
            assert!(!world.path("d").exists(), "{at}");
            assert_eq!(world.trashed(), [inside].into(), "{at}");
            let user = world.user.borrow();
            let was_hit = user.log.iter().any(|line| line.contains(" at "));
            if is_quiet || !was_hit {
                break;
            }
        }
    }
}

/// Where the trash has what was moved to it.
fn trash_files(world: &World) -> PathBuf {
    by_system::trash_files(&world.dir.path().join("home"))
}

/// What the trash has, when that is one item.
fn only_one_in(folder: &Path) -> PathBuf {
    let mut entries = fs::read_dir(folder).unwrap();
    let entry = entries.next().unwrap().unwrap().path();
    assert!(entries.next().is_none());
    entry
}

/// The notices of something that may be only in the trash.
fn notices(worker: &Worker<Fake>) -> Vec<Issue> {
    let issues = worker.view.issues.iter();
    issues
        .filter(|issue| issue.group == Group::ChangedInTrash)
        .cloned()
        .collect()
}

#[test]
fn a_change_that_ended_in_the_trash_is_told_until_it_has_left_it() {
    for is_folder in [false, true] {
        let mut world = World::new(51);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        world.put(&folder, "one");
        let (file, _) = world.put(ROOT, "a");
        world.put(ROOT, "keep");
        world.sync();
        let (gone, name) = if is_folder {
            (folder, "d")
        } else {
            (file, "a")
        };
        world.fake.cloud().remove(&gone);
        world.feed();
        let mut worker = world.worker();
        let mine = world.user.borrow_mut().new_content();
        let newer = world.user.borrow_mut().new_content();
        let (path, trash) = (world.path(name), trash_files(&world));
        let saving = world.dir.path().join("saving");
        // It is changed on its way, and its name is taken again before it can be put back.
        asya_drive_local::on_step(move |what| {
            if what == "look at the trashed item" {
                let moved = only_one_in(&trash);
                if is_folder {
                    fs::write(moved.join("one"), content(mine)).unwrap();
                    fs::create_dir(&path).unwrap();
                } else {
                    fs::write(&saving, content(mine)).unwrap();
                    fs::rename(&saving, &moved).unwrap();
                    fs::write(&path, content(newer)).unwrap();
                }
            }
            Ok(())
        });
        worker.cycle().unwrap();
        unhook();
        let told = notices(&worker);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].path, Path::new(name));
        let trashed = told[0].trashed.clone().unwrap();
        assert_eq!(trashed, only_one_in(&trash_files(&world)));
        let detail = told[0].detail.as_deref().unwrap();
        let in_trash = trashed.file_name().unwrap().to_str().unwrap();
        assert!(
            detail.contains(&format!("\u{201c}{in_trash}\u{201d}")),
            "{detail}"
        );
        assert!(world.trashed().contains(&mine));
        assert!(world.path(name).exists(), "what came after it stays");

        // For good: over whole cycles, a request to try again and a restart.
        worker.issues.retry_now();
        world.sync_with(&mut worker);
        assert_eq!(notices(&worker), told);
        drop(worker);
        world.restart();
        let mut worker = world.sync();
        assert_eq!(notices(&worker), told);
        fs::rename(&trashed, world.dir.path().join("restored")).unwrap();
        world.sync_with(&mut worker);
        assert!(worker.view.issues.is_empty());
    }
}

#[test]
fn what_nobody_could_look_at_in_the_trash_is_told_until_it_is_back_or_read() {
    for is_put_back in [false, true] {
        let mut world = World::new(52);
        let (id, number) = world.put(ROOT, "a");
        world.put(ROOT, "keep");
        world.sync();
        world.fake.cloud().remove(&id);
        world.feed();
        let mut worker = world.worker();
        refuse(&["look at the trashed item"]);
        worker.cycle().unwrap();
        unhook();
        assert!(!world.path("a").exists() && known(&world, &id).is_none());
        assert_eq!(world.trashed(), [number].into());
        let told = notices(&worker);
        assert_eq!(told.len(), 1);
        assert_eq!(
            (told[0].path.as_path(), &told[0].trashed),
            (Path::new("a"), &None)
        );
        assert!(told[0].detail.is_some());
        drop(worker);
        world.restart();
        let mut worker = world.sync();
        assert_eq!(notices(&worker), told);
        if is_put_back {
            let trashed = only_one_in(&trash_files(&world));
            fs::rename(trashed, world.path("a")).unwrap();
        } else {
            // One that began later than what the user has read stays.
            worker.note(Message::Dismiss(Group::ChangedInTrash, told[0].since - 1));
            world.sync_with(&mut worker);
            assert_eq!(notices(&worker), told);
            worker.note(Message::Dismiss(Group::ChangedInTrash, told[0].since));
        }
        world.sync_with(&mut worker);
        assert!(worker.view.issues.is_empty());
        assert_eq!(world.path("a").exists(), is_put_back);
        drop(worker);
        world.restart();
        assert!(world.sync().view.issues.is_empty(), "also after a restart");
    }
}

#[test]
fn a_change_of_a_replaced_file_that_ended_in_the_trash_is_told() {
    for is_seen in [true, false] {
        let mut world = World::new(53);
        let (id, _) = world.put(ROOT, "a");
        world.sync();
        let new = world.edit_there(&id);
        world.feed();
        let mut worker = world.worker();
        let mine = world.user.borrow_mut().new_content();
        let (path, trash) = (world.path(""), trash_files(&world));
        let saving = world.dir.path().join("saving");
        let hidden = Rc::new(RefCell::new(None));
        let found = Rc::clone(&hidden);
        asya_drive_local::on_step(move |what| {
            if what == "move to the trash" {
                let mut paths = Vec::new();
                below(&path, &mut paths);
                // Under a name of ours, or the one it goes with.
                *found.borrow_mut() = paths
                    .into_iter()
                    .find(|path| !path.ends_with("a") && !is_marker(path));
            }
            if what == "look at the trashed item" {
                if !is_seen {
                    return Err(std::io::Error::from_raw_os_error(EIO));
                }
                fs::write(&saving, content(mine)).unwrap();
                fs::rename(&saving, only_one_in(&trash)).unwrap();
                fs::write(found.borrow().as_ref().unwrap(), "").unwrap();
            }
            Ok(())
        });
        worker.cycle().unwrap();
        unhook();
        assert_eq!(world.read("a"), Some(new));
        let told = notices(&worker);
        assert_eq!(told.len(), 1);
        assert_eq!(told[0].path, Path::new("a"));
        let trashed = is_seen.then(|| only_one_in(&trash_files(&world)));
        assert_eq!(told[0].trashed, trashed);
        assert_eq!(world.trashed().contains(&mine), is_seen);
        if is_seen {
            fs::remove_file(hidden.borrow().as_ref().unwrap()).unwrap();
        }
        world.sync_with(&mut worker);
        assert_eq!(*worker.view.issues, told);
        assert_eq!(world.names(), ["a"]);
    }
}

#[test]
fn a_crash_while_something_goes_to_the_trash_is_told_only_when_it_went() {
    quiet_crashes();
    for (at, is_told) in [
        ("move to the trash", false),
        ("look at the trashed item", true),
    ] {
        for is_replaced in [false, true] {
            let mut world = World::new(54);
            let (id, old) = world.put(ROOT, "a");
            world.put(ROOT, "keep");
            world.sync();
            if is_replaced {
                world.edit_there(&id);
            } else {
                world.fake.cloud().remove(&id);
            }
            world.feed();
            let mut worker = world.worker();
            asya_drive_local::on_step(move |what| {
                if what == at {
                    resume_unwind(Box::new(Crashed(what)));
                }
                Ok(())
            });
            assert!(catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err());
            unhook();
            drop(worker);
            world.restart();
            let worker = world.sync();
            let told = notices(&worker);
            assert_eq!(told.len(), usize::from(is_told), "{at}, {is_replaced}");
            assert!(told.iter().all(|one| one.path == Path::new("a")));
            assert_eq!(world.trashed(), [old].into());
        }
    }
}

fn is_resync_open(world: &World) -> bool {
    let store = world.database.store();
    let status = store.tree(world.drive).status().unwrap();
    status.resync.is_some()
}

#[test]
fn a_resync_ends_although_one_file_never_comes() {
    for kind in [ResyncKind::UploadDifferences, ResyncKind::ApplyDifferences] {
        let mut world = World::new(55);
        let (a, first) = world.put(ROOT, "a");
        let (b, before) = world.put(ROOT, "b");
        world.sync();
        world.resync(kind);
        world.edit_there(&b);
        world.fake.cloud().moods = vec![Mood::Differs];
        let mut worker = world.sync();
        assert!(!is_resync_open(&world));
        assert_eq!(worker.view.issues[0].group, Group::NotAsListed);
        assert_eq!(world.read("b"), Some(before));

        // From here on a newer version replaces the older one, as ever.
        let second = world.edit_there(&a);
        world.sync_with(&mut worker);
        assert_eq!(world.names(), ["a", "b"]);
        assert_eq!(world.read("a"), Some(second));
        assert_eq!(world.trashed(), [first].into());

        // Where the drive may have been behind, both versions of the file that waited stay.
        let after = world.edit_there(&b);
        world.sync_with(&mut worker);
        assert_eq!(world.read("b"), Some(after));
        let is_careful = kind == ResyncKind::UploadDifferences;
        assert_eq!(world.names().len(), if is_careful { 3 } else { 2 });
        let here = World::numbers_in(&world.path(""));
        assert_eq!(here.contains(&before), is_careful);
        assert_eq!(world.trashed().contains(&before), !is_careful);
        assert!(worker.view.issues.is_empty());
    }
}

#[test]
fn after_a_resync_that_may_be_behind_both_versions_stay() {
    let mut world = World::new(56);
    let (id, old) = world.put(ROOT, "a");
    let (_, other) = world.put(ROOT, "b");
    world.sync();
    world.resync(ResyncKind::UploadDifferences);
    let new = world.edit_there(&id);
    let fetches = world.fake.cloud().fetches;
    world.sync();
    assert!(!is_resync_open(&world));
    assert_eq!((world.read("a"), world.read("b")), (Some(new), Some(other)));
    assert_eq!(world.names().len(), 3);
    assert!(World::numbers_in(&world.path("")).contains(&old));
    assert!(world.trashed().is_empty());
    assert_eq!(world.fake.cloud().fetches, fetches + 1);
}

#[test]
fn an_answer_holds_until_its_files_are_gone_and_no_longer() {
    let mut world = World::new(57);
    world.limits = Limits::new(30, 500).unwrap();
    let ids: Vec<String> = (0..6)
        .map(|n| world.put(ROOT, &format!("f{n}")).0)
        .collect();
    let mut worker = world.sync();
    for id in &ids[..4] {
        world.fake.cloud().remove(id);
    }
    world.feed();
    worker.cycle().unwrap();
    let stop = worker.view.stop.clone().unwrap();
    let answered = world.shared.desk().answer(stop.id, Verdict::Delete);
    assert_eq!(answered, Answered::Accepted);
    // One of them cannot be moved.
    let is_first = Cell::new(true);
    asya_drive_local::on_step(move |what| {
        if what == "move to the trash" && is_first.replace(false) {
            return Err(std::io::Error::from_raw_os_error(by_system::DENIED));
        }
        Ok(())
    });
    world.sync_with(&mut worker);
    unhook();
    assert_eq!(world.names().len(), 3);
    let stop = worker.view.stop.as_ref().unwrap();
    assert!(stop.answered, "not asked again for it");
    let decided = world.shared.desk().decisions.clone();
    assert_eq!(decided.len(), 1);
    let left = ids[..4].iter().position(|id| known(&world, id).is_some());
    let left = left.unwrap();
    assert_eq!(decided[0].id.as_str(), ids[left]);
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["f4", "f5"]);
    assert_eq!(
        world.shared.desk().decisions,
        [] as [asya_drive_sync::Decision; 0]
    );
    assert!(worker.view.stop.is_none());
}

#[test]
fn a_part_of_a_download_does_not_keep_the_folder_it_is_in() {
    for is_moved_away in [false, true] {
        let mut world = World::new(58);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (_, one) = world.put(&folder, "one");
        world.put(ROOT, "keep");
        world.sync();
        world.user.borrow_mut().contents = 13;
        let (id, long) = world.put(&folder, "long");
        world.fake.cloud().moods = vec![Mood::Breaks];
        world.feed();
        let mut worker = world.worker();
        worker.cycle().unwrap();
        assert_eq!(worker.view.issues[0].group, Group::TryLater);
        assert_eq!(
            worker.journal.temp_files(world.bound_id()).unwrap().len(),
            1
        );
        if is_moved_away {
            world.fake.cloud().relocate(&id, ROOT, "long");
        }
        world.fake.cloud().remove(&folder);
        *world.now.lock().unwrap() += 61;
        world.sync_with(&mut worker);
        assert!(!world.path("d").exists());
        assert_eq!(world.read("long"), is_moved_away.then_some(long));
        assert_eq!(world.trashed(), [one].into());
        assert!(worker.view.issues.is_empty());
        let left = worker.journal.temp_files(world.bound_id()).unwrap();
        assert_eq!(left, [] as [crate::journal::Entry; 0]);
    }
}

#[test]
fn a_part_of_a_download_stays_while_the_drive_does_not_answer() {
    let mut world = World::new(59);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (id, _) = world.put(&folder, "long");
    world.put(ROOT, "keep");
    world.sync();
    world.user.borrow_mut().contents = 13;
    world.edit_there(&id);
    world.fake.cloud().moods = vec![Mood::Breaks];
    world.feed();
    let mut worker = world.worker();
    worker.cycle().unwrap();
    let parts = |world: &World, worker: &Worker<Fake>| {
        let entries = worker.journal.temp_files(world.bound_id());
        entries.unwrap()
    };
    let before = parts(&world, &worker);
    assert_eq!(before.len(), 1);
    // The folder is gone, and nobody says what became of the file.
    world.fake.cloud().remove(&folder);
    world.fake.cloud().moods = vec![Mood::Fails; 20];
    world.feed();
    assert_eq!(worker.cycle(), Ok(Next::Soon));
    assert_eq!(parts(&world, &worker), before);
    world.fake.cloud().moods.clear();
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["keep"]);
    assert_eq!(parts(&world, &worker), [] as [crate::journal::Entry; 0]);
}

#[test]
fn only_what_the_engine_deleted_counts_as_deleted_by_it_after_a_crash() {
    quiet_crashes();
    let mut world = World::new(60);
    let (id, _) = world.put(ROOT, "a");
    let (_, number) = world.put(ROOT, "b");
    world.put(ROOT, "keep");
    world.sync();
    world.fake.cloud().remove(&id);
    world.feed();
    let mut worker = world.worker();
    crate::STEPS.set(Some(Box::new(|what| {
        if what == "record a step" {
            resume_unwind(Box::new(Crashed(what)));
        }
        Ok(())
    })));
    assert!(catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err());
    unhook();
    drop(worker);
    world.restart();
    assert!(!world.path("a").exists());
    fs::remove_file(world.path("b")).unwrap();
    world.sync();
    let store = world.database.store();
    let counted = store
        .recent_deletions(world.root, asya_drive_state::Side::Local, 0)
        .unwrap();
    assert_eq!(counted, 1);
    drop(store);
    assert_eq!(world.names(), ["b", "keep"]);
    assert_eq!(world.read("b"), Some(number), "it comes again");
}

#[test]
fn a_folder_chosen_again_at_the_last_moment_stays() {
    let mut world = World::new(61);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (_, one) = world.put(&folder, "one");
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    exclude(&world, &folder);
    world.feed();
    let (database, drive) = (Arc::clone(&world.database), world.drive);
    let chosen = Rc::new(Cell::new(false));
    let was_chosen = Rc::clone(&chosen);
    // The plan is made by then, and none of its steps has begun.
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == "begin a round" {
            database.store().set_exclusions(drive, &[]).unwrap();
            was_chosen.set(true);
        }
        Ok(())
    })));
    worker.cycle().unwrap();
    unhook();
    assert!(chosen.get());
    assert_eq!(world.read("d/one"), Some(one));
    assert!(world.trashed().is_empty());
    let fetches = world.fake.cloud().fetches;
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["d", "d/one", "keep"]);
    assert_eq!(world.fake.cloud().fetches, fetches);
}

#[test]
fn an_edit_between_the_plan_and_its_record_is_an_edit() {
    let mut world = World::new(62);
    let (id, number) = world.put(ROOT, "a");
    // The same is here already, so nothing but the base is written.
    fs::write(world.path("a"), content(number)).unwrap();
    world.feed();
    let mut worker = world.worker();
    let mine = world.user.borrow_mut().new_content();
    world.user.borrow_mut().own.insert(mine);
    let path = world.path("a");
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == "record a step" {
            fs::write(&path, content(mine)).unwrap();
        }
        Ok(())
    })));
    worker.cycle().unwrap();
    unhook();
    assert!(known(&world, &id).is_some());
    assert_eq!(world.read("a"), Some(mine));
    let theirs = world.edit_there(&id);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(theirs));
    assert_eq!(world.names().len(), 2);
    world.check().unwrap();
    assert!(!world.trashed().contains(&mine));
}

/// A cycle after the disk's number changed, as some file systems' does with a restart: the base is of
/// another folder then, and nothing in it says anything about this one.
fn cycle_elsewhere(world: &World, worker: &mut Worker<Fake>) -> Result<Next, Halt> {
    let bound = world.database.store().sync_roots(world.drive).unwrap();
    let mut bound = bound.into_iter().next().unwrap();
    let record = convert::root_record(&bound);
    let root = asya_drive_local::SyncRoot::open(&bound.local_path, record)
        .map_err(|problem| Halt::Folder(problem.into()))?;
    bound.identity.fs_id ^= 1;
    worker.cycle_in(&bound, root)
}

#[test]
fn a_base_of_another_folder_is_emptied_and_both_versions_stay() {
    std::thread::scope(|scope| {
        for hit in [
            Hit::At(Event::Crash),
            Hit::At(Event::Fails),
            Hit::At(Event::Stop),
            Hit::Database(StateStop::Crash),
            Hit::Database(StateStop::DiskFull),
        ] {
            scope.spawn(move || every_step_in_another_folder(hit));
        }
    });
}

fn every_step_in_another_folder(hit: Hit) {
    quiet_crashes();
    for after in 1.. {
        let mut world = World::new(63);
        let (a, there) = world.put(ROOT, "a");
        let (same, equal) = world.put(ROOT, "same");
        let (away, missing) = world.put(ROOT, "away");
        world.sync();
        let ids = [a, same, away];
        let before = ids.each_ref().map(|id| known(&world, id).unwrap().local);
        // Kept elsewhere, so that no new file gets the number of an old one.
        let old = world.dir.path().join("old");
        fs::create_dir(&old).unwrap();
        for name in ["a", "same", "away"] {
            fs::rename(world.path(name), old.join(name)).unwrap();
        }
        let mine = world.write("a");
        let only = world.write("only here");
        fs::write(world.path("same"), content(equal)).unwrap();
        world.feed();

        let mut worker = world.worker();
        match hit {
            Hit::At(event) => world.hook(after, event),
            Hit::Database(how) => stop_after(after as u32 - 1, how),
        }
        let result = catch_unwind(AssertUnwindSafe(|| cycle_elsewhere(&world, &mut worker)));
        let was_hit = match hit {
            Hit::Database(_) => !never_stopped(),
            Hit::At(_) => {
                let user = world.user.borrow();
                user.log.iter().any(|line| line.contains(" at "))
            }
        };
        unhook();
        drop(worker);
        let at = format!("{hit:?} after {after} steps");
        world.check().unwrap();
        if let Err(crash) = &result {
            crash_name(&**crash).unwrap();
            world.restart();
        }
        *world.now.lock().unwrap() += 25 * 3600;
        // Until the base is bound to this folder it is of the other one.
        let is_of_the_other = |world: &World| {
            ids.iter().zip(&before).any(|(id, before)| {
                known(world, id).is_some_and(|item| item.local.identity == before.identity)
            })
        };
        let mut worker = world.worker();
        for _ in 0..5 {
            if is_of_the_other(&world) {
                cycle_elsewhere(&world, &mut worker).unwrap();
            }
        }
        assert!(!is_of_the_other(&world), "{at}");
        world.sync_with(&mut worker);
        world.check().unwrap();
        assert_eq!(world.read("a"), Some(there), "{at}");
        assert_eq!(world.read("same"), Some(equal), "{at}");
        assert_eq!(world.read("away"), Some(missing), "{at}");
        assert_eq!(world.read("only here"), Some(only), "{at}");
        let here = World::numbers_in(&world.path(""));
        assert!(here.contains(&mine), "{at}");
        assert_eq!(world.names().len(), 5, "{:?}: {at}", world.names());
        assert!(world.trashed().is_empty(), "{at}");
        if !was_hit {
            assert!(after > 3, "only {after} steps were met");
            break;
        }
    }
}

#[test]
fn an_item_the_drive_leaves_out_of_its_list_is_told_and_stays() {
    let mut world = World::new(64);
    world.put(ROOT, "keep");
    world.sync();
    let number = synced_and_never_listed(&world, "a", "a");
    // Not even when all of it is listed.
    world.fake.cloud().unlisted.insert("i77".to_owned());
    let mut worker = world.sync();
    assert_eq!(worker.view.feed_wanted, 1);
    assert_eq!(worker.view.issues.len(), 1);
    let issue = &worker.view.issues[0];
    assert_eq!(
        (issue.group, issue.path.as_path()),
        (Group::NoPlace, Path::new("a"))
    );
    assert_eq!(world.read("a"), Some(number));
    // A later change lists it: it is an item as any other.
    world.fake.cloud().unlisted.clear();
    world.fake.cloud().relocate("i77", ROOT, "b");
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty());
    assert_eq!(world.names(), ["b", "keep"]);
    assert_eq!(world.read("b"), Some(number));
}

#[test]
fn a_drive_without_a_top_folder_is_told() {
    let halt = Halt::from(crate::there::NotNow::NoTop("OneDrive"));
    let shown = crate::worker::halted(&halt, Duration::from_secs(5));
    let crate::State::Waiting {
        reason: crate::Waiting::Failed(what),
        ..
    } = shown
    else {
        panic!("{shown:?}");
    };
    assert!(what.contains("top folder"), "{what}");
}

#[test]
fn hashes_are_kept_only_of_files_that_are_there() {
    let mut world = World::new(65);
    world.put(ROOT, "a");
    world.put(ROOT, "b");
    let mut worker = world.sync();
    assert_eq!(worker.hashes.len(), 2);
    fs::remove_file(world.path("a")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(worker.hashes.len(), 1);
    let (_, _, state) = look(&world, "b");
    assert!(worker.hashes.contains_key(&state.identity));
}

#[test]
fn what_was_moved_out_is_forgotten_before_its_folder_goes() {
    for fails in [false, true] {
        let mut world = World::new(66);
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (out, moved) = world.put(&folder, "a");
        let (_, inside) = world.put(&folder, "b");
        world.put(ROOT, "keep");
        let mut worker = world.sync();
        fs::rename(world.path("d/a"), world.path("a")).unwrap();
        exclude(&world, &folder);
        world.feed();
        let (database, root) = (Arc::clone(&world.database), world.root);
        let id = item_id(&out);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let saw = Rc::clone(&seen);
        asya_drive_local::on_step(move |what| {
            if what == "move to the trash" {
                let item = database.store().base_item(root, &id).unwrap();
                saw.borrow_mut().push(item.is_some());
            }
            Ok(())
        });
        if fails {
            // The first thing the plan records is that it forgets the file.
            crate::STEPS.set(Some(Box::new(|what| match what {
                "record a step" => Err("no space".to_owned()),
                _ => Ok(()),
            })));
            assert!(matches!(worker.cycle(), Err(Halt::Database(_))));
            assert!(seen.borrow().is_empty(), "nothing went before that");
            assert!(world.trashed().is_empty());
            unhook();
            drop(worker);
            world.restart();
            worker = world.worker();
        }
        world.sync_with(&mut worker);
        unhook();
        if !fails {
            assert_eq!(*seen.borrow(), [false]);
        }
        assert_eq!(world.read("a"), Some(moved));
        assert!(!world.path("d").exists() && known(&world, &out).is_none());
        assert_eq!(world.trashed(), [inside].into());
        // It is a new file from here on, also when the old item changes there.
        world.edit_there(&out);
        world.sync_with(&mut worker);
        assert_eq!(world.read("a"), Some(moved));
        assert_eq!(world.names(), ["a", "keep"]);
    }
}

#[test]
fn a_download_that_is_called_off_while_it_is_checked_is_kept() {
    let mut world = World::new(67);
    world.put(ROOT, "a");
    world.sync();
    let (root, ..) = look(&world, "a");
    world.user.borrow_mut().contents = 13;
    let (id, number) = world.put(ROOT, "long");
    world.feed();
    let item = {
        let store = world.database.store();
        store
            .tree(world.drive)
            .item(&item_id(&id))
            .unwrap()
            .unwrap()
    };
    let job = |temp, written| Fetch {
        temp,
        written,
        wanted: Wanted {
            file: convert::known(&item),
            held: None,
        },
        modified: None,
        progress: Arc::default(),
        restarts: 1,
    };
    let is_called_off = |failed: &fetch::Failed| {
        matches!(failed.trouble, Trouble::Drive(FetchError::Cancelled))
            && failed.keep
            && failed.restarts == Some(1)
    };
    let name = TempName::new().unwrap();
    let temp = root.create_temp(&RelPath::root(), name, item.size).unwrap();
    let record = temp.record().clone();
    let path = record.folder.join(record.name.as_name());
    let (off, seen) = watch::channel(Off::default());
    let calls = off.clone();
    asya_drive_local::on_step(move |what| {
        if what == "read a piece of a file" {
            calls.send_modify(|off| off.all = true);
        }
        Ok(())
    });
    let handle = world.runtime.handle();
    let failed = fetch::run(&world.fake, handle, job(temp, None), seen.clone()).unwrap_err();
    asya_drive_local::no_hook();
    assert!(is_called_off(&failed), "{failed:?}");
    // Neither does one that is called off while its part is read end the engine.
    let again = || {
        let written = root.open_file(&path, None).unwrap();
        job(root.resume_temp(&record).unwrap(), Some(written))
    };
    let failed = fetch::run(&world.fake, handle, again(), seen.clone()).unwrap_err();
    assert!(is_called_off(&failed), "{failed:?}");
    off.send_replace(Off::default());
    let (ready, _) = fetch::run(&world.fake, handle, again(), seen).unwrap();
    assert_eq!(
        ready.record().sealed.unwrap().size,
        content(number).len() as u64
    );
    assert_eq!(
        world.fake.cloud().began_at.last(),
        Some(&(content(number).len() as u64)),
        "nothing was fetched twice"
    );
}
