//! What a safety stop asked is open until its answer was carried out, whatever time, a smaller number or a
//! crash do in between.

use super::{
    both_ways::{both_ways, leave_out},
    googles::at_step,
    *,
};
use crate::{
    State,
    view::{Stop, Whose},
};

/// `count` files that are synced, "f00" and so on, and their ids.
pub(super) fn with_files(mut world: World, count: usize) -> (World, Vec<String>, Worker<Fake>) {
    world.limits = Limits::new(30, 500).unwrap();
    let ids = (0..count).map(|n| world.put(ROOT, &name(n)).0).collect();
    let worker = world.sync();
    (world, ids, worker)
}

pub(super) fn name(n: usize) -> String {
    format!("f{n:02}")
}

pub(super) fn delete_there(world: &World, ids: &[String]) {
    for id in ids {
        world.fake.cloud().remove(id);
    }
}

pub(super) fn cycle(world: &mut World, worker: &mut Worker<Fake>) {
    world.feed();
    worker.cycle().unwrap();
}

/// The stop that `worker` shows, which waits for an answer.
pub(super) fn asked(worker: &Worker<Fake>) -> Stop {
    let stop = worker.view.stop.clone().expect("a stop");
    assert!(!stop.answered);
    stop
}

fn ids_of(stop: &Stop) -> Vec<&str> {
    stop.files.iter().map(|file| file.id.as_str()).collect()
}

pub(super) fn accept(world: &World, stop: &Stop, verdict: Verdict) {
    let answered = world.shared.desk().answer(stop.id, verdict);
    assert_eq!(answered, Answered::Accepted);
}

pub(super) fn begin_again(world: &mut World, worker: Worker<Fake>) -> Worker<Fake> {
    drop(worker);
    world.restart();
    world.worker()
}

fn a_day_goes_by(world: &World) {
    *world.now.lock().unwrap() += 25 * 3600;
}

fn deleted_lately(world: &World, side: asya_drive_state::Side) -> u64 {
    let store = world.database.store();
    store.recent_deletions(world.root, side, 0).unwrap()
}

/// Nothing is asked about any more, neither now nor after a start.
fn nothing_is_open(world: &World, worker: &Worker<Fake>) {
    assert_eq!(worker.view.stop, None);
    assert!(world.shared.desk().asked.is_empty());
    assert_eq!(worker.journal.stop(world.bound_id()).unwrap(), None);
    assert!(worker.journal.asked(world.bound_id()).unwrap().is_empty());
}

/// Most went before, below the limit; the stop is about the few after them. The program ends before it does
/// what the user said.
#[test]
fn an_answer_that_was_lost_is_asked_for_again() {
    for verdict in [Verdict::Delete, Verdict::Restore] {
        let (mut world, ids, mut worker) = with_files(World::new(168), 100);
        delete_there(&world, &ids[..28]);
        world.sync_with(&mut worker);
        assert_eq!(world.names().len(), 72);
        delete_there(&world, &ids[28..31]);
        cycle(&mut world, &mut worker);
        let stop = asked(&worker);
        assert_eq!(stop.files.len(), 3);
        accept(&world, &stop, verdict);

        for _ in 0..2 {
            worker = begin_again(&mut world, worker);
            assert_eq!(world.shared.shown().state, State::SafetyStop);
            let shown = asked(&worker);
            assert_eq!((shown.id, shown.deletes), (stop.id, stop.deletes));
            assert_eq!(ids_of(&shown), ids_of(&stop));
            assert_eq!(
                shown.files, stop.files,
                "with what is here of each, as far as is known"
            );
            for _ in 0..2 {
                cycle(&mut world, &mut worker);
                assert_eq!(asked(&worker), stop);
                assert_eq!(world.names().len(), 72, "{verdict:?}");
            }
            assert_eq!(deleted_lately(&world, asya_drive_state::Side::Local), 28);
            // By then those from before count no more.
            a_day_goes_by(&world);
        }
        accept(&world, &stop, verdict);
        world.sync_with(&mut worker);
        let left = if verdict == Verdict::Delete { 69 } else { 72 };
        assert_eq!(world.names().len(), left);
        assert_eq!(deleted_lately(&world, asya_drive_state::Side::Local), 0);
        nothing_is_open(&world, &worker);
        world.check().unwrap();
    }
}

/// The answer was for the files that were shown, and begins no new count for those that go after them.
#[test]
fn what_goes_after_an_answer_is_another_question() {
    let (mut world, ids, mut worker) = with_files(World::new(169), 100);
    delete_there(&world, &ids[..28]);
    world.sync_with(&mut worker);
    delete_there(&world, &ids[28..31]);
    cycle(&mut world, &mut worker);
    let first = asked(&worker);
    accept(&world, &first, Verdict::Delete);
    delete_there(&world, &ids[31..56]);
    cycle(&mut world, &mut worker);
    let second = asked(&worker);
    assert_ne!(first.id, second.id);
    assert_eq!(second.files.len(), 25);
    assert_eq!(
        world.names().len(),
        72,
        "nothing is done before the last answer"
    );
    accept(&world, &second, Verdict::Restore);
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 69);
    nothing_is_open(&world, &worker);
}

#[test]
fn neither_a_day_nor_a_smaller_number_ends_a_question() {
    let (mut world, _, mut worker) = with_files(both_ways(170), 10);
    let away = world.dir.path().join("home/away");
    fs::create_dir(&away).unwrap();
    for n in 0..4 {
        fs::rename(world.path(&name(n)), away.join(name(n))).unwrap();
    }
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    assert_eq!((stop.deletes, stop.files.len()), (Whose::There, 4));
    a_day_goes_by(&world);
    cycle(&mut world, &mut worker);
    assert_eq!(asked(&worker), stop);
    // Three are back, and one alone is far below the limit.
    for n in 0..3 {
        fs::rename(away.join(name(n)), world.path(&name(n))).unwrap();
    }
    for _ in 0..2 {
        for _ in 0..2 {
            cycle(&mut world, &mut worker);
            assert_eq!(asked(&worker).files.len(), 1);
            assert_eq!(world.fake.cloud().nodes.len(), 10);
        }
        a_day_goes_by(&world);
        worker = begin_again(&mut world, worker);
    }
    // All of them are, so there is nothing left to ask.
    fs::rename(away.join(name(3)), world.path(&name(3))).unwrap();
    world.sync_with(&mut worker);
    nothing_is_open(&world, &worker);
    assert_eq!(world.fake.cloud().nodes.len(), 10);
    // What the user deletes from now on is something new.
    world.delete(&name(3));
    world.sync_with(&mut worker);
    assert_eq!(worker.view.stop, None);
    assert_eq!(world.fake.cloud().nodes.len(), 9);
    world.agree().unwrap();
}

/// Some are let go of already, so that they go up again, when the program ends: the others are not a small
/// deletion now.
#[test]
fn a_crash_in_the_middle_of_an_answer_leaves_the_rest_a_question() {
    let (mut world, ids, mut worker) = with_files(both_ways(171), 10);
    delete_there(&world, &ids[..4]);
    cycle(&mut world, &mut worker);
    accept(&world, &asked(&worker), Verdict::Restore);
    let mut left = 2;
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == "record a step" {
            if left == 0 {
                resume_unwind(Box::new(Crashed(what)));
            }
            left -= 1;
        }
        Ok(())
    })));
    let crashed = (0..5).any(|_| {
        world.feed();
        catch_unwind(AssertUnwindSafe(|| worker.cycle())).is_err()
    });
    unhook();
    assert!(crashed);
    worker = begin_again(&mut world, worker);
    a_day_goes_by(&world);
    world.sync_with(&mut worker);
    let still = ids[..4].iter().filter(|id| known(&world, id).is_some());
    let still: BTreeSet<&str> = still.map(String::as_str).collect();
    assert!(!still.is_empty() && still.len() < 4);
    let stop = asked(&worker);
    let shown: BTreeSet<&str> = stop.files.iter().map(|file| file.id.as_str()).collect();
    assert_eq!(shown, still);
    assert_eq!(world.names().len(), 10);
    assert!(world.trashed().is_empty());
    accept(&world, &stop, Verdict::Restore);
    world.sync_with(&mut worker);
    nothing_is_open(&world, &worker);
    world.agree().unwrap();
    assert_eq!(world.names().len(), 10);
    assert!(world.trashed().is_empty());
}

#[test]
fn of_two_questions_the_answered_one_is_open_too() {
    let (mut world, ids, mut worker) = with_files(both_ways(172), 10);
    for n in 0..4 {
        world.delete(&name(n));
    }
    delete_there(&world, &ids[4..8]);
    cycle(&mut world, &mut worker);
    let first = asked(&worker);
    assert_eq!(first.deletes, Whose::There);
    accept(&world, &first, Verdict::Delete);
    cycle(&mut world, &mut worker);
    let second = asked(&worker);
    assert_eq!(second.deletes, Whose::Here);

    worker = begin_again(&mut world, worker);
    a_day_goes_by(&world);
    assert_eq!(asked(&worker), second);
    accept(&world, &second, Verdict::Restore);
    cycle(&mut world, &mut worker);
    let again = asked(&worker);
    assert_eq!((again.deletes, again.files.len()), (Whose::There, 4));
    assert_eq!(world.fake.cloud().nodes.len(), 6);
    assert_eq!(world.names().len(), 6);
    accept(&world, &again, Verdict::Delete);
    world.sync_with(&mut worker);
    nothing_is_open(&world, &worker);
    world.agree().unwrap();
    assert_eq!(world.names(), ["f04", "f05", "f06", "f07", "f08", "f09"]);
}

/// The trash does not take one of them. What the user said is asked again after a restart, about that one.
#[test]
fn an_answer_that_is_carried_out_in_part_stays_open() {
    let (mut world, ids, mut worker) = with_files(World::new(173), 10);
    delete_there(&world, &ids[..4]);
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    accept(&world, &stop, Verdict::Delete);
    let mut is_first = true;
    asya_drive_local::on_step(move |what| {
        if what == "move to the trash" && std::mem::take(&mut is_first) {
            return Err(std::io::Error::from_raw_os_error(crate::by_system::DENIED));
        }
        Ok(())
    });
    world.sync_with(&mut worker);
    unhook();
    assert_eq!(world.names().len(), 7);
    let shown = worker.view.stop.clone().unwrap();
    assert_eq!((shown.id, shown.answered), (stop.id, true));
    assert_ne!(worker.view.state, State::SafetyStop);
    // The user was asked about them, so they are not among those that went unasked.
    assert_eq!(deleted_lately(&world, asya_drive_state::Side::Local), 0);

    worker = begin_again(&mut world, worker);
    a_day_goes_by(&world);
    let left = asked(&worker);
    assert_eq!(left.files.len(), 1, "from the first view on");
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 7);
    accept(&world, &asked(&worker), Verdict::Delete);
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 6);
    assert_eq!(deleted_lately(&world, asya_drive_state::Side::Local), 0);
    nothing_is_open(&world, &worker);
}

/// While the drive cannot be reached the view says that the user has answered. A late click changes nothing.
#[test]
fn an_answered_stop_waits_for_the_drive_and_not_for_the_user() {
    for (verdict, late) in [
        (Verdict::Restore, Verdict::Delete),
        (Verdict::Delete, Verdict::Restore),
    ] {
        let (mut world, ids, mut worker) = with_files(both_ways(174), 12);
        delete_there(&world, &ids[..4]);
        cycle(&mut world, &mut worker);
        let stop = asked(&worker);
        assert_eq!(worker.view.state, State::SafetyStop);
        accept(&world, &stop, verdict);
        // The drive has to be asked about this one before there is a plan.
        delete_there(&world, &ids[4..5]);
        world.feed();
        world.fake.cloud().moods = vec![Mood::Offline];
        let halt = worker.cycle().unwrap_err();
        assert_ne!(worker.view.state, State::SafetyStop);
        worker.halt(&halt, Duration::ZERO);
        worker.show();
        let shown = world.shared.shown();
        assert!(matches!(shown.state, State::Waiting { .. }));
        let shown = shown.stop.clone().unwrap();
        assert_eq!((shown.id, shown.answered), (stop.id, true));
        for verdict in [late, verdict] {
            let answered = world.shared.desk().answer(stop.id, verdict);
            assert_eq!(answered, Answered::Changed);
        }
        world.sync_with(&mut worker);
        nothing_is_open(&world, &worker);
        world.agree().unwrap();
        let left = if verdict == Verdict::Delete { 7 } else { 11 };
        assert_eq!(world.names().len(), left);
    }
}

/// The plan that is being made does not know of it, and would drop it, or ask again.
#[test]
fn an_answer_while_a_plan_is_made_is_in_the_next_plan() {
    for verdict in [Verdict::Restore, Verdict::Delete] {
        let (mut world, ids, mut worker) = with_files(both_ways(175), 10);
        delete_there(&world, &ids[..4]);
        cycle(&mut world, &mut worker);
        let stop = asked(&worker);
        let shared = Arc::clone(&world.shared);
        let id = stop.id;
        at_step("weigh a question", move || {
            assert_eq!(shared.desk().answer(id, verdict), Answered::Accepted);
        });
        world.feed();
        assert_eq!(worker.cycle(), Ok(Next::Now));
        unhook();
        assert_eq!(world.names().len(), 10);
        assert_eq!(world.shared.desk().decisions.len(), 4);
        // The next one asks nothing more.
        cycle(&mut world, &mut worker);
        assert!(worker.view.stop.as_ref().is_none_or(|stop| stop.answered));
        world.sync_with(&mut worker);
        nothing_is_open(&world, &worker);
        world.agree().unwrap();
        let left = if verdict == Verdict::Delete { 6 } else { 10 };
        assert_eq!(world.names().len(), left);
    }
}

/// The last three of many are asked about, and the journal is damaged as a whole, or in one line, or somebody
/// deleted it. By then those three are far below the limit.
#[test]
fn a_question_that_the_journal_lost_is_asked_again() {
    type Damage = fn(&Path);
    let damages: [Damage; 3] = [
        |journal| fs::write(journal, "no database at all").unwrap(),
        |journal| {
            let journal = rusqlite::Connection::open(journal).unwrap();
            let sql = "PRAGMA ignore_check_constraints = ON; \
                       UPDATE asked SET side = 'elsewhere' WHERE id = (SELECT min(id) FROM asked)";
            journal.execute_batch(sql).unwrap();
        },
        |journal| fs::remove_file(journal).unwrap(),
    ];
    for damage in damages {
        let (mut world, ids, mut worker) = with_files(World::new(176), 100);
        delete_there(&world, &ids[..28]);
        world.sync_with(&mut worker);
        delete_there(&world, &ids[28..31]);
        cycle(&mut world, &mut worker);
        assert_eq!(asked(&worker).files.len(), 3);
        drop(worker);
        damage(&world.settings().journal);
        world.restart();
        a_day_goes_by(&world);
        let mut worker = world.worker();
        assert_eq!(worker.view.stop, None);
        for _ in 0..2 {
            for _ in 0..2 {
                cycle(&mut world, &mut worker);
                assert_eq!(asked(&worker).files.len(), 3);
                assert_eq!(world.names().len(), 72);
            }
            // Until there is a plan that is certain it stays so.
            assert!(!worker.journal.are_questions_known().unwrap());
            worker = begin_again(&mut world, worker);
            a_day_goes_by(&world);
        }
        accept(&world, &asked(&worker), Verdict::Delete);
        world.sync_with(&mut worker);
        assert_eq!(world.names().len(), 69);
        nothing_is_open(&world, &worker);
        assert!(worker.journal.are_questions_known().unwrap());
        // From then on few are few again.
        delete_there(&world, &ids[31..32]);
        world.sync_with(&mut worker);
        assert_eq!(world.names().len(), 68);
        world.check().unwrap();
    }
}

/// There is no journal either when a folder is synced for the first time, and that asks nothing.
#[test]
fn a_first_start_is_no_damaged_journal() {
    let mut world = World::new(180);
    world.limits = Limits::new(30, 500).unwrap();
    let ids: Vec<String> = (0..10).map(|n| world.put(ROOT, &name(n)).0).collect();
    let mut worker = world.worker();
    assert!(worker.journal.are_questions_known().unwrap());
    world.sync_with(&mut worker);
    delete_there(&world, &ids[..1]);
    world.sync_with(&mut worker);
    assert_eq!(world.names().len(), 9);
    nothing_is_open(&world, &worker);
}

/// Nothing is deleted there any more, so a question about that holds no other one open.
#[test]
fn a_question_about_the_drive_ends_when_changes_only_come_from_it() {
    let (mut world, ids, mut worker) = with_files(both_ways(181), 10);
    for n in 0..4 {
        world.delete(&name(n));
    }
    cycle(&mut world, &mut worker);
    assert_eq!(asked(&worker).deletes, Whose::There);
    world.two_way = false;
    worker = begin_again(&mut world, worker);
    assert_eq!(worker.view.stop, None);
    delete_there(&world, &ids[4..8]);
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    assert_eq!((stop.deletes, stop.files.len()), (Whose::Here, 4));
    accept(&world, &stop, Verdict::Delete);
    world.sync_with(&mut worker);
    nothing_is_open(&world, &worker);
    assert_eq!(world.names(), ["f08", "f09"]);
    assert_eq!(world.fake.cloud().nodes.len(), 6);
    // Both ways again: what is missing here was never let go of, so it comes back.
    world.two_way = true;
    worker = begin_again(&mut world, worker);
    world.sync_with(&mut worker);
    nothing_is_open(&world, &worker);
    assert_eq!(world.names().len(), 6);
    assert_eq!(world.fake.cloud().nodes.len(), 6);
}

/// The user let four go; the trash takes none, and a folder that cannot be read lets no plan be certain. One
/// comes back on the drive and is deleted there again: nobody answered for that.
#[test]
fn an_answer_ends_with_a_file_that_came_back() {
    let mut world = World::google(182);
    world.two_way = true;
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "a");
    let (mut world, ids, mut worker) = with_files(world, 9);
    delete_there(&world, &ids[..4]);
    cycle(&mut world, &mut worker);
    accept(&world, &asked(&worker), Verdict::Delete);
    asya_drive_local::on_step(|what| match what {
        "open a subfolder" | "move to the trash" => {
            Err(std::io::Error::from_raw_os_error(crate::by_system::DENIED))
        }
        _ => Ok(()),
    });
    world.sync_with(&mut worker);
    assert_eq!(world.shared.desk().decisions.len(), 4);
    assert!(world.fake.cloud().bring_back(&ids[0]));
    world.sync_with(&mut worker);
    assert_eq!(world.shared.desk().decisions.len(), 3);
    delete_there(&world, &ids[..1]);
    world.sync_with(&mut worker);
    unhook();
    let stop = asked(&worker);
    let shown: Vec<&str> = stop.files.iter().map(|file| file.id.as_str()).collect();
    assert_eq!(shown, [ids[0].as_str()]);
    a_day_goes_by(&world);
    world.sync_with(&mut worker);
    assert_eq!(asked(&worker).files.len(), 1);
    assert!((0..4).all(|n| world.read(&name(n)).is_some()));
    accept(&world, &asked(&worker), Verdict::Restore);
    world.sync_with(&mut worker);
    nothing_is_open(&world, &worker);
    let left = (0..4).map(|n| world.read(&name(n)).is_some());
    assert_eq!(left.collect::<Vec<_>>(), [true, false, false, false]);
    world.agree().unwrap();
}

/// While a folder here cannot be read nobody can say what is missing, nor that nothing is.
#[test]
fn a_question_stays_while_nobody_can_tell_what_is_missing_here() {
    let world = both_ways(177);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let (inside, before) = world.put(&folder, "a");
    let (mut world, _, mut worker) = with_files(world, 9);
    for n in 0..4 {
        world.delete(&name(n));
    }
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    let new = world.put(ROOT, "new").1;
    asya_drive_local::on_step(|what| {
        if what == "open a subfolder" {
            return Err(std::io::Error::from_raw_os_error(crate::by_system::DENIED));
        }
        Ok(())
    });
    for _ in 0..2 {
        cycle(&mut world, &mut worker);
        assert_eq!(asked(&worker), stop);
        assert_eq!(worker.view.state, State::SafetyStop);
        assert_eq!(world.read("new"), None);
    }
    // With an answer the rest goes on, and what is missing waits until that can be told.
    accept(&world, &stop, Verdict::Delete);
    world.sync_with(&mut worker);
    assert_eq!(world.read("new"), Some(new));
    assert_eq!(world.fake.cloud().nodes.len(), 12);
    // The folder itself is left alone, whatever becomes of it there.
    let edit = world.edit_there(&inside);
    let beside = world.put(&folder, "beside").1;
    let names = world.names();
    world.sync_with(&mut worker);
    assert_eq!(world.names(), names);
    assert_eq!(world.read("d/a"), Some(before));
    let told = |path: &str| {
        let mut issues = worker.view.issues.iter();
        issues.any(|issue| issue.group == Group::Unreadable && issue.path == Path::new(path))
    };
    assert!(told("d") && !told(""), "{:?}", worker.view.issues);
    // Nothing of what was answered is under way, maybe for good, so it is not shown; the question is open all the same.
    assert_eq!(worker.view.stop, None);
    assert_eq!(world.shared.desk().asked.len(), 4);
    assert_eq!(world.shared.desk().decisions.len(), 4);
    unhook();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes.len(), 9);
    assert_eq!(
        (world.read("d/a"), world.read("d/beside")),
        (Some(edit), Some(beside))
    );
    nothing_is_open(&world, &worker);
    world.agree().unwrap();
}

/// Nobody can say what is in a folder that cannot be read, so the one it is in does not go while that lasts.
#[test]
fn a_folder_stays_while_one_in_it_cannot_be_read() {
    let world = both_ways(183);
    let above = world.fake.cloud().add(ROOT, "p", None);
    world.put(&above, "a");
    let folder = world.fake.cloud().add(&above, "d", None);
    let (_, number) = world.put(&folder, "b");
    let (mut world, _, mut worker) = with_files(world, 12);
    asya_drive_local::on_step({
        let mut met = 0;
        move |what| {
            met += usize::from(what == "open a subfolder");
            // The first one is "p", which can be read, and the second one "p/d".
            if what == "open a subfolder" && met % 2 == 0 {
                return Err(std::io::Error::from_raw_os_error(crate::by_system::DENIED));
            }
            Ok(())
        }
    });
    world.fake.cloud().remove(&above);
    world.sync_with(&mut worker);
    assert_eq!(world.read("p/d/b"), Some(number));
    assert!(!world.fake.cloud().map().contains_key(Path::new("p")));
    assert!(!world.trashed().contains(&number));
    unhook();
    world.sync_with(&mut worker);
    assert!(!world.path("p").exists());
    world.check().unwrap();
    world.agree().unwrap();
}

/// "d" with "f00" to "f05" in it, and four more files beside it; the ids of "d" and of what is in it.
fn with_a_full_folder(seed: u64) -> (World, String, Vec<String>, Worker<Fake>) {
    let world = both_ways(seed);
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let ids = (0..6).map(|n| world.put(&folder, &name(n)).0).collect();
    let (world, _, worker) = with_files(world, 4);
    (world, folder, ids, worker)
}

/// The user wants the files back on the drive, and their folder no longer here: they go up first.
#[test]
fn a_folder_left_out_after_an_answer_keeps_its_files_on_the_drive() {
    for is_lost in [false, true] {
        let (mut world, folder, ids, mut worker) = with_a_full_folder(178);
        let numbers = World::numbers_in(&world.path("d"));
        assert_eq!(numbers.len(), 6);
        delete_there(&world, &ids);
        cycle(&mut world, &mut worker);
        let stop = asked(&worker);
        assert_eq!((stop.deletes, stop.files.len()), (Whose::Here, 6));
        accept(&world, &stop, Verdict::Restore);
        leave_out(&world, &[&folder]);
        if is_lost {
            // Without the answer they only go when the user says so again.
            worker = begin_again(&mut world, worker);
            a_day_goes_by(&world);
            world.sync_with(&mut worker);
            assert_eq!(World::numbers_in(&world.path("d")), numbers);
            accept(&world, &asked(&worker), Verdict::Restore);
        }
        world.sync_with(&mut worker);
        world.check().unwrap();
        nothing_is_open(&world, &worker);
        let cloud = world.fake.cloud();
        let there: BTreeSet<usize> = cloud
            .nodes
            .values()
            .filter_map(|node| node.content)
            .collect();
        assert!(numbers.is_subset(&there), "{is_lost}: {there:?}");
        assert_eq!(there.len(), 10);
    }
}

/// They were let go of there; then the user was told that nothing on the drive goes with a folder they leave
/// out.
#[test]
fn a_folder_left_out_before_its_deletion_is_done_stays_on_the_drive() {
    let (mut world, folder, ids, mut worker) = with_a_full_folder(179);
    for n in 0..6 {
        world.delete(&format!("d/{}", name(n)));
    }
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    assert_eq!((stop.deletes, stop.files.len()), (Whose::There, 6));
    accept(&world, &stop, Verdict::Delete);
    leave_out(&world, &[&folder]);
    world.sync_with(&mut worker);
    nothing_is_open(&world, &worker);
    let cloud = world.fake.cloud();
    assert!(ids.iter().all(|id| cloud.nodes.contains_key(id)));
}
