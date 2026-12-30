//! What programs get that open, write to and cut online-only files (ARCHITECTURE §7), and what the file managers are told.

use std::sync::atomic::Ordering;

use super::{
    acts::{is_online, number},
    both_ways::{both_ways, read_there},
    googles::at_step,
    online::{free, wish, wishes, with_online},
    questions::{cycle, delete_there, name},
    *,
};
use crate::{
    NotOpened, Opened, Serving,
    supply::{FileKey, Kept, Needed, Standing, Supply, Trouble, Where},
    system::{NoContent, Placeholders as _, Sink},
};

/// A program opens `path` and reads it all: the content's number.
fn open(world: &World, path: &str) -> Result<Option<usize>, NoContent> {
    let plain = world.plain().unwrap();
    let bytes = plain.read(&world.path(path))?;
    Ok(number_of(&bytes))
}

/// The user's next content, in the place of the one `path` has or stands for.
fn mine_for(world: &World, path: &str) -> usize {
    let path = world.path(path);
    let mut user = world.user.borrow_mut();
    let before = user.number_at(&path);
    let mine = user.new_content();
    user.own.insert(mine);
    user.edited(before, mine);
    mine
}

#[test]
fn a_file_is_there_when_it_is_opened_and_is_not_fetched_again() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(360), 5, 2);
    let wanted = number(&world, "f00");
    let fetches = world.fake.cloud().fetches;
    assert_eq!(open(&world, "f00"), Ok(wanted));
    assert_eq!(open(&world, "f00"), Ok(wanted));
    assert_eq!(world.fake.cloud().fetches, fetches + 1);
    // It was written down at once: no plan had to find it out.
    let (_, _, state) = look(&world, "f00");
    let now = known(&world, &ids[0]).unwrap();
    assert_eq!((&now.online, &now.local_hash), (&None, &now.hash));
    assert_eq!(now.local, convert::kept_file(&state));
    world.sync_with(&mut worker);
    assert!(!is_online(&world, "f00") && is_online(&world, "f01"));
    assert_eq!(world.fake.cloud().fetches, fetches + 1);
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// §7, rules 4 and 11: what a program writes into a file that has just come is an edit, however quick it is.
#[test]
fn what_is_written_into_a_fetched_file_goes_to_the_drive() {
    for is_known_first in [false, true] {
        let (mut world, _, mut worker, _) = with_online(both_ways(361), 5, 1);
        open(&world, "f00").unwrap();
        if is_known_first {
            cycle(&mut world, &mut worker);
        }
        let mine = mine_for(&world, "f00");
        fs::write(world.path("f00"), content(mine)).unwrap();
        world.sync_with(&mut worker);
        assert_eq!(read_there(&world, "f00"), Some(mine));
        assert_eq!(world.names().len(), 5);
        world.check().unwrap();
        world.agree().unwrap();
    }
}

/// §7, rule 15: the base is told of a cut before it is done, and what the program left goes to the drive.
#[test]
fn a_cut_is_written_down_before_and_fetches_nothing() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(362), 5, 1);
    let fetches = world.fake.cloud().fetches;
    let mine = mine_for(&world, "f00");
    let (database, root, id) = (Arc::clone(&world.database), world.root, item_id(&ids[0]));
    let is_told = Rc::new(Cell::new(false));
    let (told, path) = (Rc::clone(&is_told), world.path("f00"));
    let marks = Arc::clone(&plain);
    at_step("cut an online-only file", move || {
        let item = database.store().base_item(root, &id).unwrap().unwrap();
        told.set(item.online.is_none() && marks.at(&path).is_some());
    });
    plain.cut(&world.path("f00")).unwrap();
    unhook();
    assert!(is_told.get());
    fs::write(world.path("f00"), content(mine)).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), Some(mine));
    assert_eq!(read_there(&world, "f00"), Some(mine));
    assert_eq!(world.fake.cloud().fetches, fetches);
    assert_eq!(world.names().len(), 5);
    world.agree().unwrap();
}

/// The program ends between the word to the base and the cut, or the cut fails: nothing was cut, and nothing is lost.
#[test]
fn a_cut_that_was_only_announced_changes_nothing() {
    for ends in [false, true] {
        let (mut world, _, worker, plain) = with_online(both_ways(363), 5, 1);
        let wanted = number(&world, "f00");
        let marked = plain.at(&world.path("f00")).unwrap();
        let supply = plain.supply();
        supply.cutting(marked.file, &marked.shows.mark).unwrap();
        assert!(!supply.knows(marked.file, &marked.shows.mark));
        drop(worker);
        if ends {
            world.restart();
        } else {
            let mut worker = world.worker();
            supply.was_cut(marked.file, false);
            assert!(supply.knows(marked.file, &marked.shows.mark));
            world.sync_with(&mut worker);
        }
        world.sync();
        assert!(is_online(&world, "f00"), "{ends}");
        assert_eq!(number(&world, "f00"), wanted);
        assert_eq!(world.fake.cloud().uploads, 0);
        world.agree().unwrap();
    }
}

/// A plan was made with the file as online only, and a program cuts and writes it before its step comes.
#[test]
fn an_older_plan_does_not_bring_back_what_a_program_cut() {
    let all = [("renew", None), ("fetch", Some(Wish::Fetch))];
    for (what, wanted) in all {
        let (mut world, ids, mut worker, plain) = with_online(both_ways(364), 5, 1);
        match wanted {
            Some(wanted) => wish(&world, &ids[0], wanted),
            None => {
                world.edit_there(&ids[0]);
            }
        }
        let mine = mine_for(&world, "f00");
        let path = world.path("f00");
        at_step("begin a round", move || {
            plain.cut(&path).unwrap();
            fs::write(&path, content(mine)).unwrap();
        });
        world.feed();
        worker.cycle().unwrap();
        unhook();
        world.sync_with(&mut worker);
        world.check().unwrap();
        world.agree().unwrap();
        let there = world.fake.cloud().map();
        assert!(there.values().any(|one| *one == Some(mine)), "{what}");
    }
}

/// While the content comes, a program cuts the file and writes its own: nothing of the drive's gets into that.
#[test]
fn a_cut_ends_the_fetch_and_keeps_what_was_written() {
    let (mut world, _, mut worker, plain) = with_online(both_ways(365), 5, 1);
    let mine = mine_for(&world, "f00");
    let path = world.path("f00");
    let cuts = Arc::clone(&plain);
    at_step("write a piece of a content", move || {
        cuts.cut(&path).unwrap();
        fs::write(&path, content(mine)).unwrap();
    });
    let came = plain.read(&world.path("f00"));
    unhook();
    assert!(
        matches!(came, Err(NoContent::Changed | NoContent::Stopped)),
        "{came:?}"
    );
    assert_eq!(world.read("f00"), Some(mine));
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "f00"), Some(mine));
    world.agree().unwrap();
}

#[test]
fn a_file_that_is_renamed_while_it_comes_has_its_content() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(366), 5, 1);
    let wanted = number(&world, "f00");
    wish(&world, &ids[0], Wish::Fetch);
    let (from, to) = (world.path("f00"), world.path("moved"));
    at_step("write a piece of a content", move || {
        fs::rename(&from, &to).unwrap();
    });
    world.feed();
    worker.cycle().unwrap();
    unhook();
    world.sync_with(&mut worker);
    assert_eq!(world.read("moved"), wanted);
    assert_eq!(world.fake.cloud().path(&ids[0]), Path::new("moved"));
    world.agree().unwrap();
}

/// Every reason is told as what it is, the file stays online only, and the next time it can be had.
#[test]
fn what_does_not_come_leaves_the_file_as_it_was() {
    let all = [
        (Mood::Offline, NoContent::Offline),
        (Mood::Throttled, NoContent::Offline),
        (Mood::Differs, NoContent::NotTheFile),
        (Mood::Later, NoContent::NotTheFile),
        (Mood::Malware, NoContent::NotAllowed),
        (Mood::Fails, NoContent::Failed),
    ];
    for (mood, why) in all {
        let (mut world, _, mut worker, _) = with_online(both_ways(367), 5, 1);
        let wanted = number(&world, "f00");
        world.fake.cloud().moods = vec![mood];
        assert_eq!(open(&world, "f00"), Err(why));
        world.fake.cloud().moods.clear();
        assert_eq!(number(&world, "f00"), wanted, "{mood:?}");
        world.sync_with(&mut worker);
        assert_eq!(number(&world, "f00"), wanted, "{mood:?}");
        assert_eq!(world.fake.cloud().uploads, 0);
        assert_eq!(open(&world, "f00"), Ok(wanted), "{mood:?}");
    }
}

#[test]
fn a_full_disk_is_told_to_the_program() {
    let (world, _, _worker, plain) = with_online(both_ways(368), 5, 1);
    let wanted = number(&world, "f00");
    plain.is_full.store(true, Ordering::SeqCst);
    assert_eq!(open(&world, "f00"), Err(NoContent::NoRoom));
    plain.is_full.store(false, Ordering::SeqCst);
    assert_eq!(open(&world, "f00"), Ok(wanted));
}

/// A connection that breaks is gone on with where it broke, and what begins anew begins with nothing.
#[test]
fn a_fetch_that_breaks_off_goes_on() {
    for (mood, goes_on) in [(Mood::Breaks, true), (Mood::StartAgain, false)] {
        let mut world = both_ways(369).on_demand();
        // A long one.
        world.user.borrow_mut().contents = 13;
        let (_, wanted) = world.put(ROOT, "long");
        let _worker = world.sync();
        world.fake.cloud().moods = vec![mood];
        assert_eq!(open(&world, "long"), Ok(Some(wanted)));
        let began_at = world.fake.cloud().began_at.clone();
        assert_eq!(
            began_at.last().is_some_and(|began| *began > 0),
            goes_on,
            "{mood:?}"
        );
        world.agree().unwrap();
    }
}

/// The drive has another version by now, of which the change feed has not told yet: no program gets a mixture, or an old
/// version for the new one.
#[test]
fn a_version_the_drive_has_no_more_is_not_given() {
    let (mut world, ids, mut worker, _) = with_online(both_ways(370), 5, 1);
    let newer = world.edit_there(&ids[0]);
    assert_eq!(open(&world, "f00"), Err(NoContent::Changed));
    world.sync_with(&mut worker);
    assert_eq!(open(&world, "f00"), Ok(Some(newer)));
}

/// While no engine runs, and before the first plan, a file can't be had, and is not harmed by the try.
#[test]
fn without_an_engine_nothing_is_known_and_nothing_is_changed() {
    let (mut world, _, mut worker, plain) = with_online(both_ways(371), 5, 1);
    let wanted = number(&world, "f00");
    let marked = plain.at(&world.path("f00")).unwrap();
    worker.serves_no_more();
    let supply = plain.supply();
    assert!(!supply.knows(marked.file, &marked.shows.mark));
    assert_eq!(open(&world, "f00"), Err(NoContent::Failed));
    assert!(plain.cut(&world.path("f00")).is_err());
    assert!(supply.cutting(marked.file, &marked.shows.mark).is_err());
    assert_eq!(number(&world, "f00"), wanted);
    drop(worker);
    let mut worker = world.worker();
    assert_eq!(open(&world, "f00"), Ok(wanted));
    world.sync_with(&mut worker);
    world.agree().unwrap();
}

/// Another file with the same number, or another version, is not the one the base has.
#[test]
fn only_this_very_file_with_this_very_mark_is_known() {
    let (world, _, _worker, plain) = with_online(both_ways(372), 5, 1);
    let marked = plain.at(&world.path("f00")).unwrap();
    let supply = plain.supply();
    let mark = &marked.shows.mark;
    assert!(supply.knows(marked.file, mark));
    let later = FileKey {
        born: asya_drive_local::Timestamp::new(1, 0),
        ..marked.file
    };
    assert!(!supply.knows(later, mark));
    let mut other = mark.clone();
    other.version = asya_drive_sync::Version::new("hash:other");
    assert!(!supply.knows(marked.file, &other));
    other = mark.clone();
    other.id = asya_drive_sync::RemoteId::new("other");
    assert!(!supply.knows(marked.file, &other));
}

#[test]
fn the_state_of_every_path_is_known_without_a_look() {
    let mut world = both_ways(373).on_demand();
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let inner = world.fake.cloud().add(&folder, "e", None);
    let (a, _) = world.put(&folder, "a");
    world.put(&folder, "b");
    world.put(&inner, "c");
    world.put(ROOT, "top");
    let mut worker = world.sync();
    let supply = world.plain().unwrap().supply();
    let is = |supply: &Supply, path: &str, place: Where, kept: Kept| {
        let expected = Some(Standing { place, kept });
        assert_eq!(supply.state(Path::new(path)), expected, "{path}");
    };
    for path in ["", "d", "d/a", "d/e", "d/e/c", "top"] {
        is(&supply, path, Where::Online, Kept::No);
    }
    wish(&world, &a, Wish::Fetch);
    world.sync_with(&mut worker);
    is(&supply, "d/a", Where::Here, Kept::No);
    is(&supply, "d", Where::Partly, Kept::No);
    is(&supply, "", Where::Partly, Kept::No);
    is(&supply, "d/e", Where::Online, Kept::No);
    wish(&world, &folder, Wish::Keep);
    world.sync_with(&mut worker);
    is(&supply, "d", Where::Here, Kept::Chosen);
    for path in ["d/a", "d/b", "d/e", "d/e/c"] {
        is(&supply, path, Where::Here, Kept::ByFolder);
    }
    is(&supply, "top", Where::Online, Kept::No);
    by_system::broken_link(&world.path("d/link")).unwrap();
    world.sync_with(&mut worker);
    let link = supply.state(Path::new("d/link")).unwrap();
    assert_eq!(link.place, Where::NotSynced);
    assert_eq!(supply.state(Path::new("nowhere/at all")), None);
}

/// Many programs at once, on threads of their own, and one of them is stopped.
#[test]
fn programs_get_their_files_side_by_side_and_can_be_stopped() {
    let (world, ids, worker, plain) = with_online(both_ways(374), 8, 8);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let supply = plain.supply();
    supply.one_by_one.store(false, Ordering::Relaxed);
    let (sender, receiver) = mpsc::channel();
    let (_stopper, stopping) = watch::channel(false);
    let drive = Arc::new(world.fake.clone());
    supply.connect(
        (&world.database, &drive),
        (world.drive, world.root),
        runtime.handle(),
        &sender,
        &stopping,
    );
    let wanted: Vec<_> = (0..8).map(|n| number(&world, &name(n))).collect();
    let paths: Vec<_> = (0..8).map(|n| world.path(&name(n))).collect();
    std::thread::scope(|scope| {
        for (path, wanted) in paths.iter().zip(&wanted).skip(1) {
            // Two for each file: they wait for the same fetch.
            for _ in 0..2 {
                let plain = Arc::clone(&plain);
                scope.spawn(move || {
                    let bytes = plain.read(path).unwrap();
                    assert_eq!(number_of(&bytes), *wanted);
                });
            }
        }
    });
    let told = receiver.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(matches!(told, Message::Supplied(false)));

    world.fake.cloud().moods = vec![Mood::Hangs];
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| plain.read(&paths[0]));
        // The others are done with a moment after they got their files.
        let begun = std::time::Instant::now();
        while world.fake.cloud().hanging == 0 || supply.waiting() != 1 {
            assert!(begun.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        plain.stop_item(&ids[0]);
        assert!(matches!(waits.join().unwrap(), Err(NoContent::Stopped)));
    });
    assert_eq!(number(&world, "f00"), wanted[0]);
    assert!(plain.at(&paths[0]).is_some());
    drop(worker);
}

/// The engine ends while a program waits: it gets an error, and the file is as before.
#[test]
fn an_engine_that_ends_lets_nobody_wait() {
    let (mut world, _, worker, plain) = with_online(both_ways(375), 5, 1);
    let wanted = number(&world, "f00");
    world.stoppers.borrow().last().unwrap().send_replace(true);
    world.fake.cloud().moods = vec![Mood::Hangs];
    assert_eq!(open(&world, "f00"), Err(NoContent::Stopped));
    drop(worker);
    assert_eq!(number(&world, "f00"), wanted);
    let mut worker = world.worker();
    world.sync_with(&mut worker);
    assert!(plain.at(&world.path("f00")).is_some());
    world.agree().unwrap();
}

/// The drive gives another size than it says: the first program gets an error, and the engine brings the file.
#[test]
fn a_file_of_another_size_comes_after_the_first_try() {
    let mut world = both_ways(376).on_demand();
    let (id, wanted) = world.put(ROOT, "a");
    world.fake.cloud().nodes.get_mut(&id).unwrap().altered = true;
    let mut worker = world.sync();
    assert_eq!(open(&world, "a"), Err(NoContent::NotTheFile));
    world.sync_with(&mut worker);
    assert_eq!(world.read("a"), Some(wanted));
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// A crash at every step of a fetch for a program, and of the cycle after it.
#[test]
fn every_step_of_a_program_opening_a_file_can_be_the_last() {
    quiet_crashes();
    for after in 1.. {
        let (mut world, _, worker, _) = with_online(both_ways(377), 5, 1);
        let wanted = number(&world, "f00");
        world.hook(after, Event::Crash);
        let result = catch_unwind(AssertUnwindSafe(|| open(&world, "f00")));
        unhook();
        drop(worker);
        match result {
            Ok(came) => {
                assert_eq!(came, Ok(wanted));
                assert!(after > 3, "only {after} steps were met");
                break;
            }
            Err(crash) => {
                crash_name(&*crash).unwrap();
            }
        }
        world.restart();
        world.sync();
        assert_eq!(number(&world, "f00"), wanted, "after {after} steps");
        assert_eq!(world.fake.cloud().uploads, 0, "after {after} steps");
        assert_eq!(world.names().len(), 5, "after {after} steps");
        world.check().unwrap();
        world.agree().unwrap();
        assert_eq!(open_again(&mut world), Ok(wanted));
    }
}

fn open_again(world: &mut World) -> Result<Option<usize>, NoContent> {
    let _worker = world.worker();
    open(world, "f00")
}

/// Freed again after it was fetched, and fetched again after that.
#[test]
fn a_file_goes_back_and_forth() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(378), 5, 0);
    free(&world, &plain, "f00", &ids[0]);
    let wanted = number(&world, "f00");
    for _ in 0..3 {
        assert_eq!(open(&world, "f00"), Ok(wanted));
        wish(&world, &ids[0], Wish::Free);
        world.sync_with(&mut worker);
        assert!(is_online(&world, "f00"));
        world.check().unwrap();
    }
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// The engine ends right before the base would be told of a cut: from then on nothing is written, and nothing is cut.
#[test]
fn an_engine_that_has_ended_is_told_of_no_cut() {
    let (mut world, ids, worker, plain) = with_online(both_ways(379), 5, 1);
    let (before, wanted) = (known(&world, &ids[0]), number(&world, "f00"));
    let supply = plain.supply();
    at_step("write down that a file is cut", move || supply.disconnect());
    let cut = plain.cut(&world.path("f00"));
    unhook();
    assert_eq!(cut, Err(NoContent::Failed));
    assert_eq!(known(&world, &ids[0]), before);
    drop(worker);
    let mut worker = world.worker();
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00"));
    assert_eq!(number(&world, "f00"), wanted);
    world.agree().unwrap();
}

/// Takes a content, and says so before its end, which waits for a word.
struct Slow {
    is_stopped: bool,
    ends: mpsc::Sender<()>,
    goes_on: mpsc::Receiver<()>,
}

impl Slow {
    fn new(is_stopped: bool) -> (Box<Self>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let ((ends, is_ending), (go, goes_on)) = (mpsc::channel(), mpsc::channel());
        let slow = Self {
            is_stopped,
            ends,
            goes_on,
        };
        (Box::new(slow), is_ending, go)
    }

    fn waits(&self) {
        self.ends.send(()).unwrap();
        self.goes_on.recv_timeout(Duration::from_secs(20)).unwrap();
    }
}

impl Sink for Slow {
    fn started(&self) {}

    fn write(&mut self, _: &[u8]) -> Result<(), NoContent> {
        Ok(())
    }

    fn restart(&mut self) -> Result<(), NoContent> {
        Ok(())
    }

    fn is_stopped(&self) -> bool {
        self.is_stopped
    }

    fn on_stop(&self, _: Box<dyn FnOnce() + Send>) {}

    fn done(self: Box<Self>) -> Result<(), NoContent> {
        self.waits();
        Err(NoContent::Disk)
    }

    fn fail(self: Box<Self>, _: NoContent) {
        self.waits();
    }
}

/// The engine gave a fetch up and asked for the same item again. The end of the first says nothing of the second.
#[test]
fn a_fetch_that_was_given_up_does_not_end_the_next_one() {
    let (world, ids, worker, plain) = with_online(both_ways(380), 5, 1);
    let marked = plain.at(&world.path("f00")).unwrap();
    let (supply, id) = (plain.supply(), ids[0].as_str());
    let needed = || Needed {
        file: marked.file,
        shows: marked.shows.clone(),
    };
    let long = Duration::from_secs(20);
    let (first, first_ends, let_first) = Slow::new(true);
    let (second, second_ends, let_second) = Slow::new(false);
    let old = supply.is_wanted_by_us(id);
    let new = std::thread::scope(|scope| {
        let given_up = scope.spawn(|| supply.fetch(needed(), first));
        first_ends.recv_timeout(long).unwrap();
        let new = supply.is_wanted_by_us(id);
        let goes_on = scope.spawn(|| supply.fetch(needed(), second));
        second_ends.recv_timeout(long).unwrap();
        let_first.send(()).unwrap();
        given_up.join().unwrap();
        assert!(supply.received(id) > 0);
        assert!(supply.why_not(id, old).is_none());
        let_second.send(()).unwrap();
        goes_on.join().unwrap();
        new
    });
    assert_eq!(supply.received(id), 0);
    let why = supply.why_not(id, new);
    assert!(
        matches!(why, Some(Trouble::Here(NoContent::Disk))),
        "{why:?}"
    );
    drop(worker);
}

/// Brings contents while nothing is synced, as for an account that is paused.
fn serving(world: &World, plain: &Arc<Plain>) -> Serving {
    let keys = (world.drive, world.root);
    let (drive, runtime) = (world.fake.clone(), world.runtime.handle());
    Serving::start(&world.database, drive, keys, plain.supply(), runtime).unwrap()
}

/// Every kind of work waits on both sides, and a program opens one file: that one comes, and nothing else moves.
#[test]
fn while_nothing_is_synced_a_file_comes_and_nothing_else_moves() {
    let (mut world, ids, mut worker, plain) = with_online(both_ways(382), 6, 3);
    world.sync_with(&mut worker);
    worker.serves_no_more();
    drop(worker);
    world.put(ROOT, "new there");
    world.write("new here");
    world.edit_there(&ids[2]);
    world.edit_there(&ids[3]);
    delete_there(&world, &ids[4..5]);
    wish(&world, &ids[1], Wish::Fetch);
    // The change feed goes on meanwhile.
    world.feed();
    let base = |world: &World| -> Vec<_> { ids[1..].iter().map(|id| known(world, id)).collect() };
    let (names, before) = (world.names(), base(&world));
    let here: Vec<_> = (3..6).map(|n| world.read(&name(n))).collect();
    let (fetches, uploads) = {
        let cloud = world.fake.cloud();
        (cloud.fetches, cloud.uploads)
    };
    let there = world.fake.cloud().map();
    let wanted = number(&world, "f00");

    let serves = serving(&world, &plain);
    assert_eq!(open(&world, "f00"), Ok(wanted));
    assert_eq!(open(&world, "f00"), Ok(wanted));
    let (_, _, state) = look(&world, "f00");
    let now = known(&world, &ids[0]).unwrap();
    assert_eq!((&now.online, &now.local_hash), (&None, &now.hash));
    assert_eq!(now.local, convert::kept_file(&state));

    assert_eq!(world.names(), names);
    assert_eq!(base(&world), before);
    assert!(is_online(&world, "f01") && is_online(&world, "f02"));
    let still: Vec<_> = (3..6).map(|n| world.read(&name(n))).collect();
    assert_eq!(still, here);
    assert_eq!(wishes(&world), [(item_id(&ids[1]), Wish::Fetch)]);
    assert!(world.trashed().is_empty());
    {
        let cloud = world.fake.cloud();
        assert_eq!((cloud.fetches, cloud.uploads), (fetches + 1, uploads));
        assert_eq!(cloud.map(), there);
    }
    // It is the old version that is shown, which the drive has no more: no program gets the new one for it.
    assert_eq!(open(&world, "f02"), Err(NoContent::Changed));

    serves.stop();
    assert_eq!(open(&world, "f01"), Err(NoContent::Failed));
    world.sync();
    world.check().unwrap();
    world.agree().unwrap();
    assert!(!is_online(&world, "f01"), "its wish was not forgotten");
}

/// What a program writes while nothing is synced goes to the drive once something is.
#[test]
fn a_file_cut_or_edited_while_nothing_is_synced_is_the_users() {
    let (mut world, _, worker, plain) = with_online(both_ways(383), 5, 2);
    drop(worker);
    plain.supply().disconnect();
    let serves = serving(&world, &plain);
    open(&world, "f00").unwrap();
    let edited = mine_for(&world, "f00");
    fs::write(world.path("f00"), content(edited)).unwrap();
    let cut = mine_for(&world, "f01");
    plain.cut(&world.path("f01")).unwrap();
    fs::write(world.path("f01"), content(cut)).unwrap();
    assert_eq!(world.fake.cloud().uploads, 0);
    serves.stop();
    world.sync();
    assert_eq!(read_there(&world, "f00"), Some(edited));
    assert_eq!(read_there(&world, "f01"), Some(cut));
    world.check().unwrap();
    world.agree().unwrap();
}

/// It ends while a program waits, which gets an error; the file stays as it was, and can be had again.
#[test]
fn what_serves_ends_and_lets_nobody_wait() {
    let (world, _, worker, plain) = with_online(both_ways(384), 5, 1);
    drop(worker);
    plain.supply().disconnect();
    let (wanted, path) = (number(&world, "f00"), world.path("f00"));
    let serves = serving(&world, &plain);
    world.fake.cloud().moods = vec![Mood::Hangs];
    std::thread::scope(|scope| {
        let waits = scope.spawn(|| plain.read(&path));
        let begun = std::time::Instant::now();
        while world.fake.cloud().hanging == 0 {
            assert!(begun.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        serves.stop();
        assert!(matches!(waits.join().unwrap(), Err(NoContent::Stopped)));
    });
    assert_eq!(number(&world, "f00"), wanted);
    let serves = serving(&world, &plain);
    assert_eq!(open(&world, "f00"), Ok(wanted));
    // One that ends late takes nothing from an engine that came after it.
    let _worker = world.worker();
    serves.stop();
    let marked = plain.at(&world.path("f00"));
    assert!(marked.is_none());
    assert!(plain.supply().source().is_some());
}

/// The few errors a system knows are not all that the user is told.
#[test]
fn why_a_file_could_not_be_opened_is_told_in_full() {
    let all = [
        (Mood::Offline, NotOpened::Offline),
        (Mood::Differs, NotOpened::Incomplete),
        (Mood::Malware, NotOpened::Malware),
        (Mood::Fails, NotOpened::Failed),
    ];
    let (world, ids, _worker, plain) = with_online(both_ways(385), 5, 1);
    let supply = plain.supply();
    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let to = Arc::clone(&told);
    supply.tell_opened(move |_, came| to.lock().unwrap().push(came));
    let ends = |came: Result<Option<usize>, NoContent>| {
        let file = Opened {
            item: Some(ids[0].clone()),
            path: "f00".into(),
            program: None,
            size: None,
        };
        supply.opened(file, came.map(|_| ()));
        told.lock().unwrap().pop().unwrap()
    };
    for (mood, why) in all {
        world.fake.cloud().moods = vec![mood];
        assert_eq!(ends(open(&world, "f00")), Err(why), "{mood:?}");
    }
    world.fake.cloud().moods = vec![Mood::Throttled];
    let waits = ends(open(&world, "f00"));
    assert!(matches!(waits, Err(NotOpened::Throttled(_))), "{waits:?}");
    world.fake.cloud().moods.clear();
    assert_eq!(ends(open(&world, "f00")), Ok(()));
}
