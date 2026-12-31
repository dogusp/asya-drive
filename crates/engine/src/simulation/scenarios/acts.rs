//! What is done with an online-only file through the system (ARCHITECTURE §7): it is made, marked anew, filled, emptied
//! and removed, with a program, a crash or a refusal at the worst moment.

use std::sync::atomic::Ordering;

use super::{
    both_ways::{both_ways, leave_out, read_there},
    googles::{at_step, crash_at},
    online::{free, shows, turn_on, wish, wishes, with_online},
    questions::{cycle, delete_there},
    *,
};
use crate::KeepAnswer;

/// How many temporary files the journal still knows of.
fn parts(world: &World, worker: &Worker<Fake>) -> usize {
    let entries = worker.journal.temp_files(world.bound_id());
    entries.unwrap().len()
}

/// Whether `path` is online only, as its mark, the base and the program's memory say with one voice.
pub(super) fn is_online(world: &World, path: &str) -> bool {
    let plain = world.plain().unwrap();
    let (_, _, state) = look(world, path);
    let base = {
        let store = world.database.store();
        let identity = convert::kept_identity(state.identity);
        store.base_by_identity(world.root, &identity).unwrap()
    };
    assert_eq!(base.len(), 1, "{path}: {base:?}");
    let marked = plain.at(&world.path(path));
    let version = marked
        .as_ref()
        .map(|marked| marked.shows.mark.version.as_str());
    assert_eq!(base[0].online.as_deref(), version, "{path}");
    if let Some(marked) = &marked {
        let size = if plain.is_like_explorer() {
            marked.shows.size
        } else {
            0
        };
        assert_eq!(state.size, size, "{path}");
        assert_eq!(marked.shows.mark.id.as_str(), base[0].id.as_str(), "{path}");
        assert_eq!(base[0].local_hash, None, "{path}");
        assert!(
            plain.supply().knows(marked.file, &marked.shows.mark),
            "{path}"
        );
    }
    marked.is_some()
}

/// The content `path` has or stands for.
pub(super) fn number(world: &World, path: &str) -> Option<usize> {
    world.user.borrow().number_here(&world.path(path))
}

fn groups(worker: &Worker<Fake>) -> Vec<Group> {
    let issues = worker.view.issues.iter();
    issues.map(|issue| issue.group).collect()
}

/// The user keeps this computer's version of the one conflict there is.
fn keep_mine(world: &World) {
    let page = {
        let reader = world.database.store().reader().unwrap();
        conflicts(&reader, world.drive, world.root, None, 10).unwrap()
    };
    let shown = &page.conflicts[0];
    let user = world.user.borrow();
    let number = |path: &Path| user.number_here(&user.root.join(path));
    let versions = (number(&shown.local.path), number(&shown.remote.path));
    drop(user);
    let key = (world.drive, world.root);
    let seen = &shown.generation;
    let answer = keep_version(&world.database, key, shown.key, seen, Keep::Here, || true);
    assert_eq!(answer.unwrap(), KeepAnswer::Accepted);
    let mut user = world.user.borrow_mut();
    user.keeps(shown.key, Keep::Here, versions);
}

#[test]
fn a_new_file_is_shown_and_not_fetched() {
    for two_way in [false, true] {
        let mut world = World::new(330).on_demand();
        world.two_way = two_way;
        let folder = world.fake.cloud().add(ROOT, "d", None);
        let (_, one) = world.put(ROOT, "a");
        let (_, two) = world.put(&folder, "b");
        let mut worker = world.sync();
        assert!(is_online(&world, "a") && is_online(&world, "d/b"));
        assert_eq!(
            (number(&world, "a"), number(&world, "d/b")),
            (Some(one), Some(two))
        );
        world.sync_with(&mut worker);
        assert_eq!(world.fake.cloud().fetches, 0);
        assert_eq!(world.fake.cloud().uploads, 0);
        assert!(worker.view.issues.is_empty());
        world.agree().unwrap();
    }
}

/// Where the folder is no longer one with files on demand, what comes new is whole, and what stood for a file is filled.
#[test]
fn without_files_on_demand_everything_comes() {
    let (mut world, _, mut worker, _) = with_online(both_ways(331), 5, 3);
    let mut store = world.database.store();
    store.set_on_demand(world.root, false).unwrap();
    drop(store);
    let (_, new) = world.put(ROOT, "new");
    world.sync_with(&mut worker);
    for path in ["f00", "f01", "f02", "new"] {
        assert!(!is_online(&world, path));
    }
    assert_eq!(world.read("new"), Some(new));
    world.agree().unwrap();
}

#[test]
fn a_newer_version_is_shown_and_not_fetched() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(332), 5, 1);
    let newer = world.edit_there(&ids[0]);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00"));
    assert_eq!(number(&world, "f00"), Some(newer));
    let shown = plain.at(&world.path("f00")).unwrap().shows;
    assert_eq!(shown.size, content(newer).len() as u64);
    assert_eq!(world.fake.cloud().fetches, 5, "only the first time");
    assert!(world.trashed().is_empty());
}

#[test]
fn what_is_wanted_here_is_fetched_once_and_has_the_drives_time() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(333), 5, 2);
    let wanted = number(&world, "f00");
    let modified = plain.at(&world.path("f00")).unwrap().shows.modified;
    let fetches = world.fake.cloud().fetches;
    wish(&world, &ids[0], Wish::Fetch);
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), wanted);
    assert!(!is_online(&world, "f00") && is_online(&world, "f01"));
    assert_eq!(world.fake.cloud().fetches, fetches + 1);
    let (_, _, state) = look(&world, "f00");
    assert_eq!(state.mtime, modified);
    let now = known(&world, &ids[0]).unwrap();
    assert_eq!(
        now.local,
        convert::kept_file(&state),
        "it does not look edited"
    );
    assert_eq!(now.local_hash, now.hash);
    assert_eq!(wishes(&world).len(), 0);
    let mut done = worker.view.activity.iter();
    assert!(done.any(|done| done.what == Done::Downloaded && done.path == Path::new("f00")));
    // Nor does it go again by itself.
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), wanted);
}

#[test]
fn what_is_always_kept_comes_and_follows_the_drive() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(334), 5, 2);
    wish(&world, &ids[0], Wish::Keep);
    world.sync_with(&mut worker);
    assert!(!is_online(&world, "f00"));
    let newer = world.edit_there(&ids[0]);
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), Some(newer));
    // The space of what is kept is not given back.
    assert_eq!(wishes(&world), [(item_id(&ids[0]), Wish::Keep)]);
}

#[test]
fn space_is_given_back_for_what_the_drive_has() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(335), 5, 0);
    let before = number(&world, "f00");
    let fetches = world.fake.cloud().fetches;
    wish(&world, &ids[0], Wish::Free);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00"));
    assert_eq!(number(&world, "f00"), before);
    assert!(world.trashed().is_empty());
    assert_eq!(wishes(&world).len(), 0);
    assert_eq!(world.fake.cloud().fetches, fetches);
    assert_eq!(world.fake.cloud().uploads, 0);
    world.check().unwrap();
    world.agree().unwrap();
}

/// What was synced goes from here, though the drive has a newer version, and that is not fetched for it.
#[test]
fn space_is_given_back_without_fetching_the_newer_version() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(336), 5, 0);
    let fetches = world.fake.cloud().fetches;
    wish(&world, &ids[0], Wish::Free);
    let newer = world.edit_there(&ids[0]);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00"));
    assert_eq!(number(&world, "f00"), Some(newer));
    assert_eq!(world.fake.cloud().fetches, fetches);
    world.check().unwrap();
}

/// §7, rule 5: an edit nobody has sent stays, whatever was wanted.
#[test]
fn an_edited_file_keeps_its_content_until_the_drive_has_it() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(337), 5, 0);
    let mine = world.write("f00");
    wish(&world, &ids[0], Wish::Free);
    world.fake.cloud().space = 0;
    for _ in 0..3 {
        world.feed();
        let _full = worker.cycle();
        assert_eq!(world.read("f00"), Some(mine));
    }
    world.fake.cloud().space = u64::MAX;
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "f00"), Some(mine));
    world.check().unwrap();
}

/// The user writes into the file in the last moment before the engine holds it.
#[test]
fn an_edit_right_before_a_file_is_held_is_never_lost() {
    for (what, of) in [("free", Wish::Free), ("fetch", Wish::Fetch)] {
        let (mut world, ids, mut worker, plain) = with_online(both_ways(338), 5, 0);
        if of == Wish::Fetch {
            free(&world, &plain, "f00", &ids[0]);
            world.edit_there(&ids[0]);
        }
        wish(&world, &ids[0], of);
        let path = world.path("f00");
        let mine = {
            let mut user = world.user.borrow_mut();
            let before = user.number_at(&path);
            let mine = user.new_content();
            user.own.insert(mine);
            user.edited(before, mine);
            mine
        };
        let is_met = Rc::new(Cell::new(false));
        let met = Rc::clone(&is_met);
        at_step("hold a file", move || {
            met.set(true);
            if plain.at(&path).is_some() {
                plain.cut(&path).unwrap();
            }
            fs::write(&path, content(mine)).unwrap();
        });
        world.feed();
        worker.cycle().unwrap();
        unhook();
        assert!(is_met.get(), "{what}");
        world.sync_with(&mut worker);
        world.check().unwrap();
        let here = World::numbers_in(&world.path(""));
        let is_there = world
            .fake
            .cloud()
            .map()
            .values()
            .any(|one| *one == Some(mine));
        assert!(here.contains(&mine) || is_there, "{what}");
        assert!(is_there, "{what}: it was sent");
    }
}

/// While the engine is at a file nobody else gets at it, and after that everybody finds the truth.
#[test]
fn a_program_waits_while_a_file_is_held() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(339), 5, 0);
    wish(&world, &ids[0], Wish::Free);
    let path = world.path("f00");
    let is_met = Rc::new(Cell::new(false));
    let (met, at) = (Rc::clone(&is_met), Arc::clone(&plain));
    at_step("empty a file that has its mark", move || {
        met.set(at.is_held(&path) && at.read(&path).is_err() && at.cut(&path).is_err());
    });
    world.feed();
    worker.cycle().unwrap();
    unhook();
    assert!(is_met.get());
    assert!(!plain.is_held(&world.path("f00")));
    let wanted = number(&world, "f00");
    let bytes = plain.read(&world.path("f00")).unwrap();
    assert_eq!(number_of(&bytes), wanted);
}

#[test]
fn a_file_a_program_has_open_waits() {
    type Prepare = fn(&World, &[String]);
    let all: [(&str, usize, Prepare); 3] = [
        ("free", 0, |world, ids| wish(world, &ids[0], Wish::Free)),
        ("renew", 1, |world, ids| {
            world.edit_there(&ids[0]);
        }),
        ("remove", 1, |world, ids| delete_there(world, &ids[..1])),
    ];
    for (what, online, prepare) in all {
        let (mut world, ids, mut worker, plain) = with_online(both_ways(340), 5, online);
        let (_, _, state) = look(&world, "f00");
        plain.open.lock().unwrap().insert(state.identity.inode);
        prepare(&world, &ids);
        let (before, base) = (number(&world, "f00"), known(&world, &ids[0]));
        for _ in 0..3 {
            cycle(&mut world, &mut worker);
            assert_eq!(number(&world, "f00"), before, "{what}");
            assert_eq!(known(&world, &ids[0]), base, "{what}");
            assert!(groups(&worker).contains(&Group::InUse), "{what}");
        }
        plain.open.lock().unwrap().clear();
        *world.now.lock().unwrap() += 25 * 3600;
        world.sync_with(&mut worker);
        assert!(worker.view.issues.is_empty(), "{what}");
        match what {
            "remove" => assert!(!world.path("f00").exists()),
            _ => assert!(is_online(&world, "f00"), "{what}"),
        }
        world.agree().unwrap();
    }
}

#[test]
fn what_was_deleted_there_goes_from_here_into_no_trash() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(341), 5, 1);
    delete_there(&world, &ids[..1]);
    world.sync_with(&mut worker);
    assert!(!world.path("f00").exists());
    assert_eq!(known(&world, &ids[0]), None);
    assert!(world.trashed().is_empty());
    world.check().unwrap();
}

/// A folder is left out with files that are here and files that are not: only the first go to the trash.
#[test]
fn a_folder_that_leaves_puts_no_empty_file_into_the_trash() {
    let mut world = both_ways(342);
    world.put(ROOT, "keep");
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (online, _) = world.put(&folder, "a");
    let (_, here) = world.put(&folder, "b");
    drop(world.sync());
    turn_on(&world);
    let plain = world.with_plain();
    free(&world, &plain, "d/a", &online);
    leave_out(&world, &[&folder]);
    let mut worker = world.worker();
    world.sync_with(&mut worker);
    assert!(!world.path("d").exists());
    assert_eq!(world.trashed(), BTreeSet::from([here]));
    let mut thrown = Vec::new();
    below(
        &by_system::trash_files(&world.dir.path().join("home")),
        &mut thrown,
    );
    let empty = |path: &PathBuf| path.is_file() && path.metadata().unwrap().len() == 0;
    assert!(!thrown.iter().any(empty), "{thrown:?}");
    assert_eq!(known(&world, &online), None);
    assert!(world.fake.cloud().nodes.contains_key(&online));
    // And it comes again, still without its content.
    leave_out(&world, &[]);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "d/a"));
    world.agree().unwrap();
}

/// §7, rule 5: a file with several names is not emptied, which would empty all of them. That is told as long as it is
/// so, and nothing goes on trying.
#[test]
fn a_file_with_several_names_is_told_and_left() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(343), 5, 0);
    let (path, other) = (world.path("f00"), world.dir.path().join("home/other"));
    fs::hard_link(&path, &other).unwrap();
    let number = world.read("f00");
    wish(&world, &ids[0], Wish::Free);
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), number);
    assert_eq!(number_of(&fs::read(&other).unwrap()), number);
    assert_eq!(groups(&worker), [Group::StillHere]);
    assert_eq!(wishes(&world).len(), 0);
    world.sync_with(&mut worker);
    assert_eq!(groups(&worker), [Group::StillHere]);

    fs::remove_file(&other).unwrap();
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty());
    wish(&world, &ids[0], Wish::Free);
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00"));
}

/// A program changes the file `path` and puts its time back, as some do on purpose: neither that nor the size tells.
fn edit_unseen(world: &World, path: &str) -> usize {
    let (number, edit) = unseen(world, path);
    edit();
    number
}

/// The same, to be done later: what will be in the file, and what does it.
pub(super) fn unseen(world: &World, path: &str) -> (usize, impl FnOnce() + 'static + use<>) {
    let path = world.path(path);
    let time = fs::metadata(&path).unwrap().modified().unwrap();
    let before = fs::read(&path).unwrap();
    let mut user = world.user.borrow_mut();
    let number = std::iter::repeat_with(|| user.new_content())
        .find(|&number| content(number).len() == before.len())
        .unwrap();
    user.edited(number_of(&before), number);
    user.own.insert(number);
    let edit = move || {
        let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(&content(number)).unwrap();
        crate::simulation::plain::set_modified(&file, time).unwrap();
    };
    (number, edit)
}

/// §7, rule 5: what is in a file is read before it is emptied. An edit that is found then goes to the drive, and the
/// file is not read again and again.
#[test]
fn an_edit_the_time_does_not_tell_is_sent_when_its_space_is_wanted() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(354), 5, 0);
    let mine = edit_unseen(&world, "f00");
    wish(&world, &ids[0], Wish::Free);
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), Some(mine));
    assert_eq!(read_there(&world, "f00"), Some(mine));
    assert_eq!(wishes(&world).len(), 0);
    assert_eq!(plain.reads.load(Ordering::Relaxed), 1);
    assert!(worker.view.issues.is_empty());
    // Now the drive has it.
    wish(&world, &ids[0], Wish::Free);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00"));
    assert_eq!(number(&world, "f00"), Some(mine));
    assert_eq!(plain.reads.load(Ordering::Relaxed), 2);
    world.check().unwrap();
    world.agree().unwrap();
}

/// The same where the base does not say what was synced: nobody knows whether it is an edit. It stays, that is told, and
/// nothing goes on trying.
#[test]
fn a_file_of_which_nobody_knows_what_was_synced_is_told_and_left() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(355), 5, 0);
    let item = asya_drive_state::BaseItem {
        local_hash: None,
        ..known(&world, &ids[0]).unwrap()
    };
    let mut store = world.database.store();
    store.record_base(world.root, &item).unwrap();
    drop(store);
    let there = read_there(&world, "f00");
    let mine = edit_unseen(&world, "f00");
    wish(&world, &ids[0], Wish::Free);
    for _ in 0..2 {
        world.sync_with(&mut worker);
        assert_eq!(world.read("f00"), Some(mine));
        assert_eq!(read_there(&world, "f00"), there);
        assert_eq!(groups(&worker), [Group::StillHere]);
        assert_eq!(wishes(&world).len(), 0);
        assert_eq!(plain.reads.load(Ordering::Relaxed), 1);
        *world.now.lock().unwrap() += 25 * 3600;
    }
    // Saved again it is an edit as any other.
    let saved = world.write("f00");
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "f00"), Some(saved));
    assert!(worker.view.issues.is_empty());
    world.agree().unwrap();
}

/// Of a file that could not be removed the base does not say any more that it is going, or its absence later would be
/// taken for ours. Where nobody can see whether it is gone, the base still says so, or it would be taken for the user's.
#[test]
fn a_removal_that_failed_is_taken_back_only_when_the_file_is_seen() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(356), 5, 1);
    delete_there(&world, &ids[..1]);
    let is_met = Rc::new(Cell::new(false));
    let met = Rc::clone(&is_met);
    on_steps(move |what| {
        if what == "take the name of an online-only file away" {
            met.set(true);
            Err(by_system::DENIED)
        } else {
            Ok(())
        }
    });
    cycle(&mut world, &mut worker);
    unhook();
    assert!(is_met.get());
    assert_eq!(known(&world, &ids[0]).unwrap().removing, None);
    assert!(is_online(&world, "f00"));

    let mut world = both_ways(356);
    world.limits = Limits::new(90, 500).unwrap();
    world.put(ROOT, "keep");
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (id, _) = world.put(&folder, "a");
    drop(world.sync());
    turn_on(&world);
    let plain = world.with_plain();
    free(&world, &plain, "d/a", &id);
    let mut worker = world.worker();
    delete_there(&world, std::slice::from_ref(&id));
    let (place, aside) = (world.path("d"), world.dir.path().join("aside"));
    let (from, to) = (place.clone(), aside.clone());
    // The file goes, and at once nobody gets to where it was.
    *plain.removed.lock().unwrap() = Some(Box::new(move || {
        fs::rename(&from, to).unwrap();
        by_system::broken_link(&from).unwrap();
    }));
    cycle(&mut world, &mut worker);
    assert!(plain.removed.lock().unwrap().is_none());
    let going = known(&world, &id).unwrap().removing;
    assert_eq!(going, Some(asya_drive_state::Side::Local));
    fs::remove_file(&place).unwrap();
    fs::rename(&aside, &place).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(known(&world, &id), None);
    world.check().unwrap();
}

/// The program ended after the mark was set and before the content was taken away.
#[test]
fn a_file_that_was_to_be_emptied_is_emptied_after_a_crash() {
    for is_newer_there in [false, true] {
        let (mut world, ids, mut worker, plain) = with_online(both_ways(344), 5, 0);
        let item = known(&world, &ids[0]).unwrap();
        let (_, _, state) = look(&world, "f00");
        let version = format!("hash:{}", item.hash.as_ref().unwrap());
        plain.set(state.identity, shows(&item, &version));
        if is_newer_there {
            world.edit_there(&ids[0]);
        }
        world.sync_with(&mut worker);
        assert!(is_online(&world, "f00"));
        world.check().unwrap();
        world.agree().unwrap();
        assert_eq!(world.names().len(), 5);
    }
}

/// §7, rule 17: a mark that came with a backup costs a file nothing, and no program gets anything for it.
#[test]
fn a_mark_from_elsewhere_on_a_file_with_an_edit_changes_nothing() {
    for is_newer_there in [false, true] {
        let (mut world, ids, mut worker, plain) = with_online(both_ways(345), 5, 0);
        let mine = world.write("f00");
        let item = known(&world, &ids[0]).unwrap();
        let (_, _, state) = look(&world, "f00");
        let version = format!("hash:{}", item.hash.as_ref().unwrap());
        plain.set(state.identity, shows(&item, &version));
        if is_newer_there {
            world.edit_there(&ids[0]);
        }
        let there = read_there(&world, "f00");
        for _ in 0..4 {
            cycle(&mut world, &mut worker);
        }
        assert_eq!(world.read("f00"), Some(mine));
        assert!(groups(&worker).contains(&Group::OnlineUnknown));
        assert_eq!(read_there(&world, "f00"), there);
        assert_eq!(world.names().len(), 5);
        assert!(plain.read(&world.path("f00")).is_err());
        assert!(plain.cut(&world.path("f00")).is_err());
        assert_eq!(world.read("f00"), Some(mine));
        // Without the mark it is an edit as any other.
        plain.lose(&world.path("f00"));
        *world.now.lock().unwrap() += 25 * 3600;
        world.sync_with(&mut worker);
        world.check().unwrap();
        world.agree().unwrap();
    }
}

#[test]
fn a_lost_mark_is_set_again() {
    let (mut world, _, mut worker, plain) = with_online(both_ways(346), 5, 2);
    plain.lose(&world.path("f00"));
    plain.lose(&world.path("f01"));
    fs::rename(world.path("f01"), world.path("moved")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 0);
    assert!(world.trashed().is_empty());
    world.agree().unwrap();
    // Each stands for its file again, or has the content.
    for path in ["f00", "moved"] {
        assert!(is_online(&world, path) || world.read(path).is_some());
    }
}

/// With no hash from the drive nobody can prove that it has what is here.
#[test]
fn without_a_hash_a_file_can_be_shown_and_fetched_but_not_emptied() {
    let mut world = both_ways(347).on_demand();
    let (id, _) = world.put(ROOT, "a");
    world.fake.cloud().nodes.get_mut(&id).unwrap().hashed = false;
    let mut worker = world.sync();
    assert!(is_online(&world, "a"));
    let newer = world.edit_there(&id);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "a"));
    assert_eq!(number(&world, "a"), Some(newer));
    wish(&world, &id, Wish::Fetch);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(newer));
    wish(&world, &id, Wish::Free);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(newer));
    assert!(wishes(&world).is_empty(), "it can't be done");
    world.agree().unwrap();
}

/// No room for the content: the file stays online only, and comes once there is room.
#[test]
fn a_full_disk_leaves_a_file_online_only() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(348), 5, 1);
    let wanted = number(&world, "f00");
    wish(&world, &ids[0], Wish::Fetch);
    plain
        .is_full
        .store(true, std::sync::atomic::Ordering::SeqCst);
    for _ in 0..2 {
        world.feed();
        let _full = worker.cycle();
        assert!(plain.at(&world.path("f00")).is_some());
        assert!(known(&world, &ids[0]).unwrap().online.is_some());
    }
    plain
        .is_full
        .store(false, std::sync::atomic::Ordering::SeqCst);
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), wanted);
    world.agree().unwrap();
}

/// The drive says one size and sends another, always the same (ARCHITECTURE §5): the file can be had all the same.
#[test]
fn a_file_that_is_sent_with_another_size_than_listed_comes() {
    let mut world = both_ways(349).on_demand();
    let (id, wanted) = world.put(ROOT, "a");
    world.fake.cloud().nodes.get_mut(&id).unwrap().altered = true;
    let mut worker = world.sync();
    assert!(is_online(&world, "a"));
    wish(&world, &id, Wish::Fetch);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(wanted));
    assert!(!is_online(&world, "a"));
    assert_eq!(world.fake.cloud().uploads, 0);
    let item = known(&world, &id).unwrap();
    assert_ne!(item.local_hash, item.hash);
    // It is not taken for proven, so its space stays used.
    wish(&world, &id, Wish::Free);
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(wanted));
}

/// The user keeps this computer's version, and of the drive's there is only the mark: that goes into no trash.
fn mine_is_kept_over_an_online_one() -> Scene {
    let mut world = both_ways(350);
    let (id, _) = world.put(ROOT, "a");
    drop(world.sync());
    let mine = world.write("a");
    world.edit_there(&id);
    drop(world.sync());
    turn_on(&world);
    let plain = world.with_plain();
    free(&world, &plain, "a", &id);
    keep_mine(&world);
    Scene {
        world,
        there: vec![("a", mine)],
        gone: Vec::new(),
        here: vec![mine],
        kept: vec![mine],
        names: Some(1),
        gone_if_ended: Vec::new(),
    }
}

#[test]
fn a_kept_version_takes_the_place_of_one_that_is_online_only() {
    let mut scene = mine_is_kept_over_an_online_one();
    let world = &mut scene.world;
    world.sync();
    let mine = scene.kept[0];
    assert_eq!(world.read("a"), Some(mine));
    assert_eq!(read_there(world, "a"), Some(mine));
    assert_eq!(world.names(), ["a"]);
    assert!(
        world.trashed().is_empty(),
        "no empty file, and nothing else"
    );
    world.check().unwrap();
}

/// One of each: a file is made, marked anew, filled, emptied, emptied for a newer version, and removed.
fn one_of_each_act() -> Scene {
    let (world, ids, worker, plain) = with_online(both_ways(351), 6, 0);
    drop(worker);
    let mut world = world;
    // Nothing is asked in here.
    world.limits = Limits::new(90, 10_000).unwrap();
    for (n, id) in ids.iter().enumerate().take(3) {
        free(&world, &plain, &questions::name(n), id);
    }
    let (_, new) = world.put(ROOT, "new");
    let renewed = world.edit_there(&ids[0]);
    wish(&world, &ids[1], Wish::Fetch);
    let fetched = number(&world, "f01").unwrap();
    delete_there(&world, &ids[2..3]);
    wish(&world, &ids[3], Wish::Free);
    let freed = number(&world, "f03").unwrap();
    wish(&world, &ids[4], Wish::Free);
    let newer = world.edit_there(&ids[4]);
    let stays = number(&world, "f05").unwrap();
    Scene {
        world,
        there: vec![
            ("new", new),
            ("f00", renewed),
            ("f01", fetched),
            ("f03", freed),
            ("f04", newer),
            ("f05", stays),
        ],
        gone: vec!["f02"],
        here: vec![fetched, stays],
        kept: vec![stays],
        names: Some(6),
        gone_if_ended: Vec::new(),
    }
}

fn is_as_wanted(world: &World) {
    for path in ["new", "f00", "f03", "f04"] {
        assert!(is_online(world, path), "{path}");
    }
    for path in ["f01", "f05"] {
        assert!(!is_online(world, path), "{path}");
    }
    assert_eq!(wishes(world).len(), 0);
    assert!(world.trashed().is_empty());
}

#[test]
fn every_step_of_every_act_can_be_the_last_or_fail() {
    std::thread::scope(|scope| {
        for event in [
            Event::Crash,
            Event::Fails,
            Event::Refuses(by_system::DENIED),
            Event::Refuses(by_system::DISK_FULL),
            Event::Stop,
        ] {
            scope.spawn(move || {
                every_step_then(one_of_each_act, Hit::At(event), 30, is_as_wanted);
            });
        }
        for how in [StateStop::Crash, StateStop::DiskFull] {
            scope.spawn(move || {
                every_step_then(one_of_each_act, Hit::Database(how), 5, is_as_wanted);
            });
        }
    });
}

#[test]
fn every_step_of_keeping_a_version_over_an_online_one_can_be_the_last_or_fail() {
    std::thread::scope(|scope| {
        for event in [Event::Crash, Event::Stop] {
            scope.spawn(move || {
                every_step_of(mine_is_kept_over_an_online_one, Hit::At(event), 10);
            });
        }
        // A version that could not be read gives the order up, which the user is told: both stay then.
        scope.spawn(|| {
            let scene = || Scene {
                there: Vec::new(),
                names: None,
                ..mine_is_kept_over_an_online_one()
            };
            every_step_of(scene, Hit::At(Event::Fails), 10);
        });
        for how in [StateStop::Crash, StateStop::DiskFull] {
            scope.spawn(move || {
                every_step_of(mine_is_kept_over_an_online_one, Hit::Database(how), 2);
            });
        }
    });
}

/// A crash in the middle of a fetch leaves a part of the content: that is only space (§7, rule 18).
#[test]
fn a_part_of_a_content_is_never_taken_for_one() {
    let (mut world, ids, worker, plain) = with_online(both_ways(352), 5, 1);
    drop(worker);
    let wanted = number(&world, "f00");
    fs::write(world.path("f00"), b"<9").unwrap();
    let mut worker = world.worker();
    world.sync_with(&mut worker);
    assert_eq!(number(&world, "f00"), wanted);
    assert!(plain.at(&world.path("f00")).is_some());
    assert_eq!(world.fake.cloud().uploads, 0);
    let bytes = plain.read(&world.path("f00")).unwrap();
    assert_eq!(number_of(&bytes), wanted);
    world.sync_with(&mut worker);
    assert_eq!(known(&world, &ids[0]).unwrap().online, None);
    world.agree().unwrap();
}

/// What there is of a download into a file with a temporary name is of no use once the file is online only: its content
/// then goes into the file itself. It goes even while that fails.
#[test]
fn a_part_of_a_download_goes_once_its_file_is_online_only() {
    let mut world = both_ways(356);
    let (id, _) = world.put(ROOT, "a");
    world.put(ROOT, "keep");
    world.sync();
    world.user.borrow_mut().contents = 13;
    world.edit_there(&id);
    world.fake.cloud().moods = vec![Mood::Breaks];
    world.feed();
    let mut worker = world.worker();
    worker.cycle().unwrap();
    assert_eq!(parts(&world, &worker), 1);
    drop(worker);
    turn_on(&world);
    let plain = world.with_plain();
    free(&world, &plain, "a", &id);
    wish(&world, &id, Wish::Fetch);
    world.fake.cloud().moods = vec![Mood::Fails; 20];
    *world.now.lock().unwrap() += 61;
    let mut worker = world.worker();
    for _ in 0..3 {
        // Whether the drive answers makes no difference.
        let _ = worker.cycle();
    }
    assert!(plain.at(&world.path("a")).is_some(), "it did not come");
    assert_eq!(parts(&world, &worker), 0);
}

/// A new file where something of the user's has the name by then.
#[test]
fn a_new_file_never_takes_the_place_of_the_users() {
    let mut world = both_ways(353).on_demand();
    world.put(ROOT, "keep");
    let mut worker = world.sync();
    world.put(ROOT, "a");
    let written = world.path("a");
    let mine = {
        let mut user = world.user.borrow_mut();
        let mine = user.new_content();
        user.own.insert(mine);
        mine
    };
    at_step("make an online-only file", move || {
        fs::write(&written, content(mine)).unwrap();
    });
    world.feed();
    worker.cycle().unwrap();
    unhook();
    assert_eq!(world.read("a"), Some(mine));
    world.sync_with(&mut worker);
    assert!(World::numbers_in(&world.path("")).contains(&mine));
    assert_eq!(world.names().len(), 3, "both are kept");
    world.check().unwrap();
}

/// A drive with more files than one group takes, none of them here yet.
fn with_new_files(seed: u64, count: usize) -> (World, Vec<String>) {
    let mut world = both_ways(seed).on_demand();
    world.put(ROOT, "keep");
    drop(world.sync());
    let ids = (0..count).map(|n| world.put(ROOT, &format!("n{n:03}")).0);
    let ids = ids.collect();
    (world, ids)
}

/// Adding a drive makes one for every file in it: they are written to the disk in groups.
#[test]
fn many_new_files_are_written_to_the_disk_together() {
    let (mut world, ids) = with_new_files(354, 120);
    let count = Rc::new(std::cell::RefCell::new(std::collections::BTreeMap::new()));
    let (here, there) = (Rc::clone(&count), Rc::clone(&count));
    asya_drive_local::on_step(move |what| {
        *here.borrow_mut().entry(what).or_insert(0) += 1;
        Ok(())
    });
    crate::STEPS.set(Some(Box::new(move |what| {
        *there.borrow_mut().entry(what).or_insert(0) += 1;
        Ok(())
    })));
    world.feed();
    let mut worker = world.worker();
    worker.cycle().unwrap();
    unhook();
    asya_drive_local::no_hook();
    let count = count.borrow();
    let of = |what| count.get(what).copied().unwrap_or(0);
    // 120 files in groups of 50.
    assert_eq!(of("write new files to the disk together"), 3, "{count:?}");
    assert_eq!(of("place a new file"), 120, "{count:?}");
    assert_eq!(of("make an online-only file"), 3, "{count:?}");
    assert_eq!(of("write a finished file to the disk"), 0, "{count:?}");
    for n in 0..ids.len() {
        assert!(is_online(&world, &format!("n{n:03}")), "{n}");
    }
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// The program ends at any moment of a group: every file is there once and online only in the end, and nothing is sent.
#[test]
fn a_group_goes_on_after_a_crash_at_any_moment() {
    let moments = [
        ("write the journal", 1),
        ("make an online-only file", 1),
        ("mark a temporary file", 1),
        ("mark a temporary file", 5),
        ("close a line of the journal", 1),
        ("record a step", 1),
    ];
    for (at, nth) in moments {
        let (mut world, ids) = with_new_files(355, 7);
        let has_crashed = crash_at(&mut world, at, nth);
        assert!(has_crashed || at == "mark a temporary file", "{at}");
        let mut worker = world.sync();
        world.sync_with(&mut worker);
        assert_eq!(parts(&world, &worker), 0, "{at}");
        assert_eq!(world.names().len(), 8, "{at}: {:?}", world.names());
        for n in 0..ids.len() {
            assert!(is_online(&world, &format!("n{n:03}")), "{at} {n}");
        }
        assert_eq!(world.fake.cloud().uploads, 0, "{at}");
        world.agree().unwrap();
    }
    // The same in the steps of the folder itself.
    for nth in 1..=7 {
        for at in [
            "write new files to the disk together",
            "place a new file",
            "sync a folder",
        ] {
            let (mut world, ids) = with_new_files(356, 7);
            let mut met = 0;
            asya_drive_local::on_step(move |what| {
                met += usize::from(what == at);
                if what == at && met == nth {
                    return Err(std::io::Error::from_raw_os_error(by_system::DENIED));
                }
                Ok(())
            });
            world.feed();
            let mut worker = world.worker();
            // Whether it says so or goes on makes no difference.
            let _ = worker.cycle();
            asya_drive_local::no_hook();
            *world.now.lock().unwrap() += 3600;
            world.sync_with(&mut worker);
            assert_eq!(parts(&world, &worker), 0, "{at} {nth}");
            assert_eq!(world.names().len(), 8, "{at} {nth}: {:?}", world.names());
            for n in 0..ids.len() {
                assert!(is_online(&world, &format!("n{n:03}")), "{at} {nth} {n}");
            }
            assert_eq!(world.fake.cloud().uploads, 0, "{at} {nth}");
        }
    }
}

/// One file of a group that finds something of the user's in its place does not hold up the others.
#[test]
fn one_of_a_group_that_cannot_be_made_costs_the_others_nothing() {
    let (mut world, _) = with_new_files(357, 9);
    let mine = {
        let mut user = world.user.borrow_mut();
        let mine = user.new_content();
        user.own.insert(mine);
        mine
    };
    let written = world.path("n004");
    at_step("make an online-only file", move || {
        fs::write(&written, content(mine)).unwrap();
    });
    world.feed();
    let mut worker = world.worker();
    worker.cycle().unwrap();
    unhook();
    assert_eq!(world.read("n004"), Some(mine));
    for n in (0..9).filter(|n| *n != 4) {
        assert!(is_online(&world, &format!("n{n:03}")), "{n}");
    }
    world.sync_with(&mut worker);
    assert!(World::numbers_in(&world.path("")).contains(&mine));
    world.check().unwrap();
}
