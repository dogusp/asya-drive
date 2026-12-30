//! Online-only files (ARCHITECTURE §7): what the engine does with them itself. What it does with the system's help is
//! in [`acts`](super::acts), what programs get in [`programs`](super::programs).

use asya_drive_local::{Error as DiskError, Timestamp};
use asya_drive_state::{BaseItem, BaseUpdate};
use asya_drive_sync::{OnlineMark, RemoteId, Version};

use super::{
    both_ways::{both_ways, leave_out, read_there},
    googles::at_step,
    questions::{accept, asked, begin_again, cycle, delete_there, name, with_files},
    *,
};
use crate::{FolderProblem, KeepAnswer, OnDemandError, system::Shows};

pub(super) fn not_available() -> Halt {
    Halt::Folder(FolderProblem::OnDemand(OnDemandError::NotAvailable))
}

/// The root has files on demand from now on, as far as the database says.
pub(super) fn turn_on(world: &World) {
    let mut store = world.database.store();
    store.set_on_demand(world.root, true).unwrap();
}

/// What a file shows that stands for `version` of the synced `item`.
pub(super) fn shows(item: &BaseItem, version: &str) -> Shows {
    let ms = item.modified_ms.unwrap();
    let nanos = (ms.rem_euclid(1000) * 1_000_000) as u32;
    Shows {
        mark: OnlineMark {
            id: RemoteId::new(item.id.as_str()),
            version: Version::new(version),
        },
        size: item.size.unwrap(),
        modified: Timestamp::new(ms.div_euclid(1000), nanos).unwrap(),
    }
}

/// The synced file `path`, the item `id`, is online only from now on: what the base has of it.
pub(super) fn free(world: &World, plain: &Plain, path: &str, id: &str) -> BaseItem {
    let before = known(world, id).unwrap();
    let version = format!("hash:{}", before.hash.as_ref().unwrap());
    let (_, _, state) = look(world, path);
    plain.set(state.identity, shows(&before, &version));
    fs::write(world.path(path), "").unwrap();
    let (_, _, state) = look(world, path);
    let item = BaseItem {
        local: convert::kept_file(&state),
        local_hash: None,
        online: Some(version),
        ..before
    };
    let mut store = world.database.store();
    store.record_base(world.root, &item).unwrap();
    plain.supply().learn(&store, world.root, [&item.id]);
    item
}

/// `count` files that are synced, of which the first `online` are online only.
pub(super) fn with_online(
    world: World,
    count: usize,
    online: usize,
) -> (World, Vec<String>, Worker<Fake>, Arc<Plain>) {
    let (world, ids, worker) = with_files(world, count);
    drop(worker);
    turn_on(&world);
    let plain = world.with_plain();
    for (n, id) in ids.iter().take(online).enumerate() {
        free(&world, &plain, &name(n), id);
    }
    let worker = world.worker();
    (world, ids, worker, plain)
}

/// What `path` holds, in bytes.
pub(super) fn size(world: &World, path: &str) -> u64 {
    fs::symlink_metadata(world.path(path)).unwrap().len()
}

pub(super) fn wishes(world: &World) -> Vec<(ItemId, Wish)> {
    world.database.store().wishes(world.root).unwrap()
}

pub(super) fn wish(world: &World, id: &str, wish: Wish) {
    let mut store = world.database.store();
    store.wish(world.root, &[item_id(id)], wish).unwrap();
}

pub(super) fn forget(world: &World, id: &str) {
    let update = BaseUpdate {
        forget: Some(item_id(id)),
        ..BaseUpdate::default()
    };
    world
        .database
        .store()
        .update_base(world.root, &update)
        .unwrap();
}

#[test]
fn a_folder_with_files_on_demand_is_not_synced_without_the_marks() {
    let (mut world, _, worker) = with_files(both_ways(301), 3);
    drop(worker);
    turn_on(&world);
    world.put(ROOT, "new there");
    world.write("new here");
    let before = world.names();
    let mut worker = world.worker();
    for _ in 0..2 {
        world.feed();
        assert_eq!(worker.cycle(), Err(not_available()));
    }
    assert_eq!(world.names(), before);
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// Turned off, or never known of: one such file is enough.
#[test]
fn one_file_that_is_online_only_is_neither_sent_nor_taken_for_deleted_without_the_marks() {
    for is_gone in [false, true] {
        let (mut world, ids, worker) = with_files(both_ways(302), 5);
        drop(worker);
        // Nobody else knows of this mark.
        let marks = Plain::new(world.fake.clone(), world.dir.path());
        let item = free(&world, &marks, "f00", &ids[0]);
        let there = read_there(&world, "f00");
        if is_gone {
            fs::remove_file(world.path("f00")).unwrap();
        }
        let mut worker = world.worker();
        for _ in 0..2 {
            world.feed();
            assert_eq!(worker.cycle(), Err(not_available()));
        }
        assert_eq!(read_there(&world, "f00"), there);
        assert_eq!(world.fake.cloud().nodes.len(), 5);
        assert_eq!(world.fake.cloud().uploads, 0);
        assert_eq!(known(&world, &ids[0]), Some(item));
    }
}

#[test]
fn an_online_only_file_is_at_rest_and_never_read() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(303), 5, 2);
    let before = known(&world, &ids[0]);
    let there = read_there(&world, "f00");
    let fetches = world.fake.cloud().fetches;
    world.sync_with(&mut worker);
    assert!(world.halts.is_empty(), "{:?}", world.halts);
    assert_eq!(known(&world, &ids[0]), before);
    assert_eq!(size(&world, "f00"), 0);
    assert_eq!(read_there(&world, "f00"), there);
    let (_, _, state) = look(&world, "f00");
    assert!(!worker.hashes.contains_key(&state.identity));
    assert_eq!(world.fake.cloud().uploads, 0);
    assert_eq!(world.fake.cloud().fetches, fetches);
    assert!(worker.view.issues.is_empty());
}

#[test]
fn an_online_only_file_is_renamed_there_and_stays_online_only() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(304), 5, 1);
    let before = known(&world, &ids[0]).unwrap();
    fs::rename(world.path("f00"), world.path("moved")).unwrap();
    world.sync_with(&mut worker);
    assert!(world.halts.is_empty(), "{:?}", world.halts);
    assert_eq!(world.fake.cloud().path(&ids[0]), Path::new("moved"));
    let now = known(&world, &ids[0]).unwrap();
    assert_eq!((now.name.as_str(), &now.online), ("moved", &before.online));
    assert_eq!(now.local_hash, None);
    assert_eq!(world.fake.cloud().uploads, 0);
}

#[test]
fn a_copy_of_an_online_only_file_is_told_and_not_uploaded() {
    let (mut world, ids, mut worker, table) = with_online(both_ways(305), 5, 1);
    fs::write(world.path("copy"), "").unwrap();
    let (_, _, state) = look(&world, "copy");
    let item = known(&world, &ids[0]).unwrap();
    table.set(state.identity, shows(&item, item.online.as_ref().unwrap()));
    for _ in 0..3 {
        cycle(&mut world, &mut worker);
    }
    let groups: Vec<Group> = worker.view.issues.iter().map(|issue| issue.group).collect();
    assert_eq!(groups, [Group::OnlineUnknown]);
    assert!(world.path("copy").exists() && world.path("f00").exists());
    assert_eq!(world.fake.cloud().uploads, 0);
    assert_eq!(world.fake.cloud().nodes.len(), 5);
}

/// The program ended between making the file and writing it down.
#[test]
fn a_marked_file_the_base_lost_is_recorded_as_online_only() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(308), 5, 1);
    let before = known(&world, &ids[0]).unwrap();
    forget(&world, &ids[0]);
    // The write fails once, and nothing is lost by that.
    crate::STEPS.set(Some(Box::new(|what| match what {
        "record a step" => Err("refused".to_owned()),
        _ => Ok(()),
    })));
    world.feed();
    assert!(matches!(worker.cycle(), Err(Halt::Database(_))));
    unhook();
    assert_eq!(known(&world, &ids[0]), None);
    world.sync_with(&mut worker);
    let now = known(&world, &ids[0]).unwrap();
    assert_eq!((&now.online, &now.local_hash), (&before.online, &None));
    assert_eq!(size(&world, "f00"), 0);
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// A program opens the file while the plan runs: what was read before that must not be written over it.
#[test]
fn a_record_does_not_undo_what_a_program_did_meanwhile() {
    for writes_base in [false, true] {
        let (mut world, ids, mut worker, table) = with_online(both_ways(309), 5, 1);
        let before = known(&world, &ids[0]).unwrap();
        forget(&world, &ids[0]);
        let path = world.path("f00");
        let is_met = Rc::new(Cell::new(false));
        let theirs = BaseItem {
            online: None,
            local_hash: before.hash.clone(),
            ..before
        };
        let (met, database, root) = (Rc::clone(&is_met), Arc::clone(&world.database), world.root);
        let written = theirs.clone();
        at_step("record a step", move || {
            met.set(true);
            if writes_base {
                database.store().record_base(root, &written).unwrap();
            } else {
                table.lose(&path);
            }
        });
        world.feed();
        worker.cycle().unwrap();
        unhook();
        assert!(is_met.get());
        let expected = writes_base.then_some(theirs);
        assert_eq!(known(&world, &ids[0]), expected);
    }
}

/// "f00" has its content again, of which the base does not know, and the drive has a newer version.
fn arrived(world: &World, id: &str, plain: &Plain, number: usize) -> usize {
    fs::write(world.path("f00"), content(number)).unwrap();
    plain.lose(&world.path("f00"));
    world.edit_there(id)
}

#[test]
fn the_base_says_what_came_before_a_newer_version_takes_its_place() {
    let (mut world, ids, worker) = with_files(both_ways(310), 5);
    drop(worker);
    let number = world.read("f00").unwrap();
    turn_on(&world);
    let table = world.with_plain();
    let online = free(&world, &table, "f00", &ids[0]);
    let newer = arrived(&world, &ids[0], &table, number);
    let mut worker = world.worker();

    // A program is quicker, and what it wrote stands.
    let theirs = BaseItem {
        online: Some("hash:another".to_owned()),
        ..online
    };
    let is_met = Rc::new(Cell::new(false));
    let (met, database, root) = (Rc::clone(&is_met), Arc::clone(&world.database), world.root);
    let written = theirs.clone();
    at_step("record what is here", move || {
        met.set(true);
        database.store().record_base(root, &written).unwrap();
    });
    world.feed();
    worker.cycle().unwrap();
    unhook();
    assert!(is_met.get());
    assert_eq!(known(&world, &ids[0]), Some(theirs));

    worker.cycle().unwrap();
    let now = known(&world, &ids[0]).unwrap();
    assert_eq!((&now.online, &now.local_hash), (&None, &now.hash));
    assert_eq!(world.read("f00"), Some(number));
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), Some(newer));
    assert_eq!(world.names().len(), 5, "no copy beside it");
}

#[test]
fn what_is_here_is_put_right_also_while_a_safety_stop_waits() {
    let (mut world, ids, worker) = with_files(both_ways(311), 10);
    drop(worker);
    let number = world.read("f00").unwrap();
    turn_on(&world);
    let table = world.with_plain();
    free(&world, &table, "f00", &ids[0]);
    let newer = arrived(&world, &ids[0], &table, number);
    delete_there(&world, &ids[1..5]);
    let mut worker = world.worker();
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    for _ in 0..2 {
        let now = known(&world, &ids[0]).unwrap();
        assert_eq!((&now.online, &now.local_hash), (&None, &now.hash));
        assert_eq!(asked(&worker), stop);
        assert_eq!(world.names().len(), 10);
        assert_eq!(world.read("f00"), Some(number), "nothing is transferred");
        cycle(&mut world, &mut worker);
    }
    accept(&world, &stop, Verdict::Delete);
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 6);
    assert_eq!(world.read("f00"), Some(newer));
}

#[test]
fn what_the_user_keeps_online_only_is_not_asked_about_again() {
    let (mut world, ids, mut worker, _) = with_online(World::new(312), 10, 4);
    delete_there(&world, &ids[..4]);
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    assert_eq!(stop.files.len(), 4);
    accept(&world, &stop, Verdict::Restore);
    for _ in 0..2 {
        for _ in 0..4 {
            cycle(&mut world, &mut worker);
        }
        assert_eq!(worker.view.stop, None);
        assert_eq!(world.names().len(), 10);
        let gone = worker.view.issues.iter();
        let gone = gone.filter(|issue| issue.group == Group::OnlineGone);
        assert_eq!(gone.count(), 4);
        assert_eq!(worker.journal.stop(world.bound_id()).unwrap(), None);
        assert_eq!(worker.journal.staying(world.bound_id()).unwrap().len(), 4);
        worker = begin_again(&mut world, worker);
    }
    assert!(world.trashed().is_empty());
}

#[test]
fn a_file_that_became_online_only_after_the_look_is_not_replaced() {
    let (mut world, ids, mut worker, table) = with_online(both_ways(313), 5, 0);
    let before = world.read("f00");
    world.edit_there(&ids[0]);
    let (_, _, state) = look(&world, "f00");
    let mark = shows(&known(&world, &ids[0]).unwrap(), "hash:any");
    let is_met = Rc::new(Cell::new(false));
    let met = Rc::clone(&is_met);
    at_step("begin a round", move || {
        met.set(true);
        table.set(state.identity, mark);
    });
    world.feed();
    worker.cycle().unwrap();
    unhook();
    assert!(is_met.get());
    assert_eq!(world.read("f00"), before);
    assert!(world.trashed().is_empty());
}

#[test]
fn a_wish_ends_when_it_is_done_and_a_later_one_stays() {
    for changes_mind in [false, true] {
        let (mut world, ids, mut worker, _) = with_online(both_ways(314), 5, 0);
        // It is here already.
        wish(&world, &ids[0], Wish::Fetch);
        wish(&world, &ids[1], Wish::Keep);
        let kept = (item_id(&ids[1]), Wish::Keep);
        let (database, root, id) = (Arc::clone(&world.database), world.root, item_id(&ids[0]));
        if changes_mind {
            let id = id.clone();
            at_step("end what was wanted once", move || {
                database.store().wish(root, &[id], Wish::Free).unwrap();
            });
        }
        world.feed();
        worker.cycle().unwrap();
        unhook();
        let expected = if changes_mind {
            vec![(id, Wish::Free), kept]
        } else {
            vec![kept]
        };
        assert_eq!(wishes(&world), expected);
    }
}

#[test]
fn while_no_mark_can_be_read_nothing_is_done() {
    let (mut world, ids, mut worker, table) = with_online(both_ways(315), 5, 1);
    let before = known(&world, &ids[0]);
    world.write("new here");
    // As if every file changed between the scan and the look at its mark: they are looked at again soon.
    *table.fails.lock().unwrap() = Some(|| DiskError::NotFound);
    world.feed();
    worker.cycle().unwrap();
    assert!(worker.look_again);
    assert_eq!(world.fake.cloud().uploads, 0);
    assert_eq!(known(&world, &ids[0]), before);
    *table.fails.lock().unwrap() = Some(|| DiskError::ReadOnly);
    let refused = Halt::Folder(FolderProblem::ReadOnly);
    assert_eq!(worker.cycle(), Err(refused));
    assert_eq!(world.fake.cloud().uploads, 0);
    assert_eq!(known(&world, &ids[0]), before);
    *table.fails.lock().unwrap() = None;
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 1);
}

/// Some files are written to whenever somebody looks at them. They wait, and nobody else does: nothing is said of them
/// that is not so, and what the user wants of them is not forgotten.
#[test]
fn files_that_keep_changing_wait_alone() {
    let (mut world, ids, mut worker, table) = with_online(both_ways(357), 5, 1);
    let wanted = world.user.borrow().number_here(&world.path("f00"));
    let there = read_there(&world, "f01");
    let (edited, busy) = (world.write("f01"), world.write("busy"));
    for path in ["f00", "f01", "busy"] {
        let (_, _, state) = look(&world, path);
        let mut written = table.written.lock().unwrap();
        written.insert(state.identity.inode);
    }
    let before = [known(&world, &ids[0]), known(&world, &ids[1])];
    let new = world.write("new here");
    let newer = world.edit_there(&ids[2]);
    wish(&world, &ids[0], Wish::Fetch);
    wish(&world, &ids[3], Wish::Free);
    for _ in 0..5 {
        cycle(&mut world, &mut worker);
        assert!(worker.look_again);
    }
    assert_eq!(read_there(&world, "new here"), Some(new));
    assert_eq!(world.read("f02"), Some(newer));
    assert!(table.at(&world.path("f03")).is_some());

    assert_eq!(read_there(&world, "f01"), there);
    assert_eq!(read_there(&world, "busy"), None);
    assert!(table.at(&world.path("f00")).is_some());
    let now = [known(&world, &ids[0]), known(&world, &ids[1])];
    assert_eq!(now, before);
    assert_eq!(wishes(&world), [(item_id(&ids[0]), Wish::Fetch)]);
    let mut issues = worker.view.issues.iter();
    assert!(!issues.any(|issue| matches!(issue.group, Group::Unreadable | Group::OnlineUnknown)));

    table.written.lock().unwrap().clear();
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), wanted);
    assert_eq!(read_there(&world, "f01"), Some(edited));
    assert_eq!(read_there(&world, "busy"), Some(busy));
    assert_eq!(wishes(&world).len(), 0);
    world.check().unwrap();
    world.agree().unwrap();
}

/// A mark that says nothing: whether the file holds an edit of the user's nobody can tell, so nothing is done
/// with it, whatever the drive has by now. Everything else goes on.
#[test]
fn a_file_whose_mark_says_nothing_is_left_alone_and_the_rest_goes_on() {
    for is_edited in [false, true] {
        for is_newer_there in [false, true] {
            let (mut world, ids, mut worker, table) = with_online(both_ways(317), 5, 0);
            let before = if is_edited {
                Some(world.write("f00"))
            } else {
                world.read("f00")
            };
            let (_, _, state) = look(&world, "f00");
            table.damaged.lock().unwrap().insert(state.identity.inode);
            let base = known(&world, &ids[0]);
            if is_newer_there {
                world.edit_there(&ids[0]);
            }
            let there = read_there(&world, "f00");
            let new = world.write("new here");
            let newer = world.edit_there(&ids[1]);
            for _ in 0..4 {
                cycle(&mut world, &mut worker);
            }
            assert_eq!(world.read("f00"), before);
            assert_eq!(known(&world, &ids[0]), base);
            assert_eq!(read_there(&world, "f00"), there);
            assert!(!worker.hashes.contains_key(&state.identity));
            assert_eq!(read_there(&world, "new here"), Some(new));
            assert_eq!(world.read("f01"), Some(newer));
            assert_eq!(world.names().len(), 6, "no copy beside it");
            if is_edited {
                let issues = worker.view.issues.iter();
                let mut told = issues.filter(|issue| issue.group == Group::Unreadable);
                assert!(told.any(|issue| issue.path == Path::new("f00")));
            }
            // As soon as the mark can be read, or is gone, it is a file as any other.
            table.damaged.lock().unwrap().clear();
            world.sync_with(&mut worker);
            world.check().unwrap();
        }
    }
}

/// The base says online only, and the mark of the file says nothing: there may be anything in it.
#[test]
fn an_online_only_file_whose_mark_is_damaged_is_not_marked_anew_or_removed() {
    for is_gone in [false, true] {
        let (mut world, ids, mut worker, table) = with_online(both_ways(318), 5, 1);
        let base = known(&world, &ids[0]);
        let (_, _, state) = look(&world, "f00");
        table.damaged.lock().unwrap().insert(state.identity.inode);
        if is_gone {
            delete_there(&world, &ids[..1]);
        } else {
            world.edit_there(&ids[0]);
        }
        for _ in 0..3 {
            cycle(&mut world, &mut worker);
        }
        assert_eq!(known(&world, &ids[0]), base);
        assert_eq!(size(&world, "f00"), 0);
        assert_eq!(world.fake.cloud().uploads, 0);
        assert!(world.trashed().is_empty());
    }
}

#[test]
fn a_mark_that_is_in_use_keeps_only_its_own_file_waiting() {
    let (mut world, ids, mut worker, table) = with_online(both_ways(319), 5, 1);
    let before = known(&world, &ids[0]);
    let new = world.write("new here");
    let (_, _, state) = look(&world, "f00");
    table.busy.lock().unwrap().insert(state.identity.inode);
    for _ in 0..3 {
        cycle(&mut world, &mut worker);
    }
    assert_eq!(read_there(&world, "new here"), Some(new));
    assert_eq!(known(&world, &ids[0]), before);
    assert_eq!(world.fake.cloud().uploads, 1);
}

/// The drive lists everything anew and has lost a file. One that is online only has nothing here to go there
/// again: it goes, and with its mark lost too it stays and is told. It is never sent as an empty file.
#[test]
fn the_end_of_a_resync_does_not_forget_what_is_online_only() {
    for has_mark in [false, true] {
        let (mut world, ids, mut worker, plain) = with_online(both_ways(320), 10, 1);
        if !has_mark {
            plain.lose(&world.path("f00"));
        }
        delete_there(&world, &ids[..1]);
        world.resync(ResyncKind::UploadDifferences);
        for _ in 0..6 {
            cycle(&mut world, &mut worker);
        }
        assert_eq!(known(&world, &ids[0]).is_some(), !has_mark);
        assert_eq!(world.path("f00").exists(), !has_mark);
        if !has_mark {
            assert_eq!(size(&world, "f00"), 0);
            let mut told = worker.view.issues.iter();
            assert!(told.any(|issue| issue.group == Group::OnlineUnknown));
        }
        assert_eq!(world.fake.cloud().uploads, 0, "{has_mark}");
        assert_eq!(world.fake.cloud().nodes.len(), 9);
        assert!(world.trashed().is_empty());
    }
}

/// What the user keeps online only stays so also over a resync.
#[test]
fn what_the_user_keeps_online_only_stays_over_a_resync() {
    let (mut world, ids, mut worker, _) = with_online(World::new(321), 10, 4);
    delete_there(&world, &ids[..4]);
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    accept(&world, &stop, Verdict::Restore);
    for _ in 0..3 {
        cycle(&mut world, &mut worker);
    }
    world.resync(ResyncKind::UploadDifferences);
    for _ in 0..6 {
        cycle(&mut world, &mut worker);
    }
    assert_eq!(worker.view.stop, None);
    assert_eq!(world.names().len(), 10);
    for id in &ids[..4] {
        assert!(known(&world, id).is_some());
    }
    assert_eq!(worker.journal.staying(world.bound_id()).unwrap().len(), 4);
}

/// Another file that cannot come is no reason to go on showing a stop the user has answered.
#[test]
fn an_answered_stop_ends_while_another_file_waits() {
    let (mut world, ids, mut worker, _) = with_online(World::new(322), 10, 4);
    delete_there(&world, &ids[..4]);
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    // It never arrives whole.
    let waits = world.edit_there(&ids[9]);
    accept(&world, &stop, Verdict::Restore);
    for _ in 0..4 {
        world.fake.cloud().moods = vec![Mood::Differs];
        cycle(&mut world, &mut worker);
    }
    world.fake.cloud().moods.clear();
    assert_ne!(world.read("f09"), Some(waits));
    assert_eq!(worker.view.stop, None);
    assert_eq!(worker.journal.stop(world.bound_id()).unwrap(), None);
    assert_eq!(worker.journal.staying(world.bound_id()).unwrap().len(), 4);
}

/// The copy that is to take the other's place is itself online only: there is nothing here to keep.
#[test]
fn a_kept_version_that_is_online_only_does_not_take_the_others_place() {
    let mut world = both_ways(323);
    let (id, _) = world.put(ROOT, "a");
    let mut worker = world.sync();
    world.write("a");
    let theirs = world.edit_there(&id);
    world.sync_with(&mut worker);
    drop(worker);
    turn_on(&world);
    let table = world.with_plain();
    let key = (world.drive, world.root);
    let page = {
        let reader = world.database.store().reader().unwrap();
        conflicts(&reader, world.drive, world.root, None, 10).unwrap()
    };
    let shown = &page.conflicts[0];
    let copy = shown.local.path.display().to_string();
    let twin = {
        let (_, _, state) = look(&world, &copy);
        let identity = convert::kept_identity(state.identity);
        let store = world.database.store();
        let items = store.base_by_identity(world.root, &identity).unwrap();
        items[0].id.as_str().to_owned()
    };
    free(&world, &table, &copy, &twin);
    let mut worker = world.worker();
    let page = {
        let reader = world.database.store().reader().unwrap();
        conflicts(&reader, world.drive, world.root, None, 10).unwrap()
    };
    let shown = &page.conflicts[0];
    let answer = keep_version(
        &world.database,
        key,
        shown.key,
        &shown.generation,
        Keep::Here,
        || true,
    );
    assert_eq!(answer.unwrap(), KeepAnswer::Accepted);
    for _ in 0..3 {
        cycle(&mut world, &mut worker);
    }
    assert_eq!(world.read("a"), Some(theirs));
    assert_eq!(size(&world, &copy), 0);
    assert!(!world.trashed().contains(&theirs));
    assert_eq!(world.fake.cloud().nodes.len(), 2);
}

/// The file `path` has the mark of the item `id` as soon as `count` of the drive is another number than now.
fn marked_when(
    world: &World,
    table: &Plain,
    (path, id): (&str, &str),
    count: fn(&Cloud) -> usize,
) -> impl Fn() -> bool + use<> {
    let (_, _, state) = look(world, path);
    let mark = OnlineMark {
        id: RemoteId::new(id),
        version: Version::new("hash:any"),
    };
    let (fake, before) = (world.fake.clone(), count(&world.fake.cloud()));
    let is_met = Arc::new(Mutex::new(false));
    let met = Arc::clone(&is_met);
    *table.later.lock().unwrap() = Some(Box::new(move |file| {
        let is_it = file == state.identity && count(&fake.cloud()) != before;
        *met.lock().unwrap() |= is_it;
        is_it.then(|| mark.clone())
    }));
    move || *is_met.lock().unwrap()
}

/// A download took its time, and the file it was for became online only meanwhile.
#[test]
fn a_file_that_became_online_only_while_its_newer_version_came_is_not_replaced() {
    let (mut world, ids, mut worker, table) = with_online(both_ways(324), 5, 0);
    let before = world.read("f00");
    world.edit_there(&ids[0]);
    world.feed();
    let is_met = marked_when(&world, &table, ("f00", &ids[0]), |cloud| cloud.fetches);
    worker.cycle().unwrap();
    assert!(is_met());
    assert_eq!(world.read("f00"), before);
    assert!(world.trashed().is_empty());
}

#[test]
fn a_file_that_became_online_only_while_the_drive_was_asked_is_not_trashed() {
    let (mut world, ids, mut worker, table) = with_online(both_ways(325), 5, 0);
    let before = world.read("f00");
    delete_there(&world, &ids[..1]);
    world.feed();
    let is_met = marked_when(&world, &table, ("f00", &ids[0]), |cloud| cloud.asked);
    let asked = world.fake.cloud().asked;
    worker.cycle().unwrap();
    assert!(is_met());
    assert_eq!(world.fake.cloud().asked, asked + 1, "only before it goes");
    assert_eq!(world.read("f00"), before);
    assert!(world.trashed().is_empty());
}

/// While a stop waits only what settles is done. A plan that says otherwise is a mistake, and nothing of it is
/// done.
#[test]
fn a_withheld_plan_that_does_more_than_settle_is_not_carried_out() {
    use asya_drive_sync::{Action, BaseUpdate as Change, Plan, Step};

    let (mut world, ids, mut worker, _) = with_online(both_ways(326), 5, 1);
    world.sync_with(&mut worker);
    let base: Vec<_> = ids.iter().map(|id| known(&world, id)).collect();
    let plan = Plan {
        withheld: true,
        steps: vec![Step {
            action: Action::Forget,
            id: Some(RemoteId::new(&ids[1])),
            after: Vec::new(),
            base: Change {
                forget: Some(RemoteId::new(&ids[1])),
                ..Change::default()
            },
        }],
        ..Plan::default()
    };
    let bound = {
        let store = world.database.store();
        store.sync_roots(world.drive).unwrap().remove(0)
    };
    let record = convert::root_record(&bound);
    let mut root = asya_drive_local::SyncRoot::open(&bound.local_path, record).unwrap();
    let found = crate::scan::scan(&root, &|| false).unwrap();
    let settled = worker.settle(&bound, &mut root, &found, None).unwrap();
    let (there, here, _, _) = settled.unwrap();
    let end = worker.put_right(&mut root, &found, (&there, &here, &plan), Next::Soon);
    assert_eq!(end, Ok(Next::Soon));
    let now: Vec<_> = ids.iter().map(|id| known(&world, id)).collect();
    assert_eq!(now, base);
}

/// The base changes between the plan and the act: the act was planned for something else.
#[test]
fn what_only_the_system_can_do_is_not_begun_when_the_base_says_something_else_by_now() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(327), 5, 1);
    let before = known(&world, &ids[0]).unwrap();
    wish(&world, &ids[0], Wish::Fetch);
    let theirs = BaseItem {
        online: None,
        local_hash: before.hash.clone(),
        ..before
    };
    let (database, root, written) = (Arc::clone(&world.database), world.root, theirs.clone());
    at_step("begin a round", move || {
        database.store().record_base(root, &written).unwrap();
    });
    world.feed();
    let end = worker.cycle();
    unhook();
    assert_eq!(end, Ok(Next::Soon), "no act was tried");
    assert_eq!(known(&world, &ids[0]), Some(theirs));
}

/// It was deleted there when the plan was made, and is back when the drive is asked.
#[test]
fn an_online_only_file_the_drive_has_again_is_not_removed() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(328), 5, 1);
    let node = world.fake.cloud().nodes[&ids[0]].clone();
    delete_there(&world, &ids[..1]);
    let is_met = Rc::new(Cell::new(false));
    let (met, fake, id) = (Rc::clone(&is_met), world.fake.clone(), ids[0].clone());
    at_step("begin a round", move || {
        met.set(true);
        fake.cloud().nodes.insert(id, node);
    });
    let before = known(&world, &ids[0]);
    world.feed();
    let end = worker.cycle();
    unhook();
    assert!(is_met.get());
    assert_eq!(end, Ok(Next::Soon));
    assert_eq!(size(&world, "f00"), 0);
    let now = known(&world, &ids[0]).unwrap();
    assert_eq!(now.online, before.unwrap().online);
}

/// What was done with each file that went, in its order.
fn went(worker: &Worker<Fake>) -> Vec<(Done, PathBuf)> {
    let all = worker.view.activity.iter();
    all.filter(|one| {
        matches!(
            one.what,
            Done::OnlineOnlyRemoved | Done::Trashed | Done::RemovedHere { .. }
        )
    })
    .map(|one| (one.what.clone(), one.path.clone()))
    .collect()
}

#[test]
fn an_online_only_file_that_was_deleted_on_the_drive_is_told_as_that() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(386), 12, 1);
    // One is online only, and one is here.
    delete_there(&world, &ids[..2]);
    world.sync_with(&mut worker);
    let mut told = went(&worker);
    told.sort_by(|(_, one), (_, other)| one.cmp(other));
    assert_eq!(
        told,
        [
            (Done::OnlineOnlyRemoved, PathBuf::from("f00")),
            (Done::Trashed, PathBuf::from("f01")),
        ]
    );
    assert_eq!(world.trashed().len(), 1);
    world.agree().unwrap();
}

/// Nothing was deleted: the user chose another folder, and only that is told.
#[test]
fn online_only_files_of_a_folder_that_was_left_out_are_not_told_as_deleted() {
    let mut world = both_ways(387).on_demand();
    world.put(ROOT, "keep");
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "a");
    world.put(&folder, "b");
    let mut worker = world.sync();
    assert_eq!(went(&worker), []);
    leave_out(&world, &[&folder]);
    world.sync_with(&mut worker);
    assert_eq!(world.names(), ["keep"]);
    assert_eq!(
        went(&worker),
        [(Done::RemovedHere { stayed: 0 }, PathBuf::from("d"))]
    );
    assert!(world.trashed().is_empty());
}
