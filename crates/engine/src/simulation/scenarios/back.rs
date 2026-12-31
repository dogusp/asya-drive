//! What the user takes out of the desktop's trash again though nothing of it was ever here: files that are online
//! only (ARCHITECTURE §7). On a drive of Google's kind their items come out of its trash with them.

use super::{
    acts::is_online,
    both_ways::both_ways,
    googles::{at_step, crash_at, googles, is_there, take_away},
    online::shows,
    questions::{accept, asked, begin_again, cycle, delete_there, name, with_files},
    *,
};
use crate::{State, trash::AT_ONCE};
use std::sync::atomic::Ordering;

/// More than a day: long enough for whatever is asked again later.
const A_DAY: i64 = 25 * 3600;

/// A drive of Google's kind with files on demand, and the files "keep" and "a", which are online only; the id and the
/// content of "a".
fn with_a(seed: u64) -> (World, String, usize, Worker<Fake>) {
    let mut world = googles(seed).on_demand();
    world.put(ROOT, "keep");
    let (id, number) = world.put(ROOT, "a");
    let worker = world.sync();
    assert!(is_online(&world, "a"));
    (world, id, number, worker)
}

/// The same after the user put "a" into the trash here, and the engine into the drive's; where it is here now.
fn with_a_in_the_trash(seed: u64) -> (World, String, usize, Worker<Fake>, PathBuf) {
    let (mut world, id, number, mut worker) = with_a(seed);
    let away = take_away(&world, "a");
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &id));
    assert!(world.fake.cloud().trash.contains_key(&id));
    assert_eq!(known(&world, &id), None);
    (world, id, number, worker, away)
}

fn a_day_goes_by(world: &World) {
    *world.now.lock().unwrap() += A_DAY;
}

/// What the user is told of online-only files that are gone from the drive: each with its path, its item and why.
fn told_gone(worker: &Worker<Fake>) -> Vec<(String, String, String)> {
    let issues = worker.view.issues.iter();
    let gone = issues.filter(|issue| issue.group == Group::OnlineGone);
    gone.map(|issue| {
        let id = issue.id.clone().unwrap_or_default();
        let detail = issue.detail.clone().unwrap_or_default();
        (issue.path.display().to_string(), id, detail)
    })
    .collect()
}

/// `path` stands for the item `id`, which is there on the drive too, and a program gets its content.
fn is_whole(world: &World, worker: &Worker<Fake>, path: &str, (id, number): (&str, usize)) {
    assert!(
        worker.view.issues.is_empty(),
        "{path}: {:?}",
        worker.view.issues
    );
    assert!(is_online(world, path), "{path}");
    assert_eq!(world.fake.cloud().path(id), Path::new(path));
    assert_eq!(world.fake.cloud().uploads, 0, "{path}");
    let bytes = world.plain().unwrap().read(&world.path(path)).unwrap();
    assert_eq!(number_of(&bytes), Some(number), "{path}");
}

/// `path` stands for the item `id`, which stays away, and the user is told; nothing was sent.
fn stays_gone(world: &World, worker: &Worker<Fake>, path: &str, id: &str) {
    let detail = "It is online only, and The drive does not have it any more.";
    let expected = (path.to_owned(), id.to_owned(), detail.to_owned());
    assert_eq!(told_gone(worker), [expected]);
    let mut issues = worker.view.issues.iter();
    assert!(!issues.any(|one| one.group == Group::OnlineUnknown));
    assert!(!is_there(world, id));
    assert!(world.path(path).exists());
    assert_eq!(world.fake.cloud().uploads, 0);
}

#[test]
fn an_online_only_file_taken_out_of_the_trash_brings_its_item_back() {
    let (mut world, id, number, mut worker, away) = with_a_in_the_trash(701);
    fs::rename(&away, world.path("a")).unwrap();
    world.sync_with(&mut worker);
    world.agree().unwrap();
    assert!(is_there(&world, &id));
    // And it goes the same way again.
    let away = take_away(&world, "a");
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &id));
    fs::rename(&away, world.path("a")).unwrap();
    world.sync_with(&mut worker);
    world.agree().unwrap();
    world.check().unwrap();
    is_whole(&world, &worker, "a", (&id, number));
}

#[test]
fn an_online_only_file_brings_its_item_back_a_day_and_a_start_later() {
    let (mut world, id, number, worker, away) = with_a_in_the_trash(702);
    let mut worker = begin_again(&mut world, worker);
    a_day_goes_by(&world);
    world.sync_with(&mut worker);
    drop(worker);
    // While the program does not run.
    fs::rename(&away, world.path("a")).unwrap();
    world.restart();
    let worker = world.sync();
    world.agree().unwrap();
    is_whole(&world, &worker, "a", (&id, number));
}

/// Asks whether the file `path` is known, as whoever shows the folder does before it fills it; and where the answer comes.
fn asks_for(world: &World, path: &str) -> mpsc::Receiver<bool> {
    let plain = world.plain().unwrap();
    let marked = plain.at(&world.path(path)).unwrap();
    let (sender, receiver) = mpsc::channel();
    let then = Box::new(move |is_known| {
        let _ = sender.send(is_known);
    });
    let supply = plain.supply();
    supply.when_known(marked.file, &marked.shows.mark, Box::new(|| true), then);
    receiver
}

/// Whoever opens the file before its item is out of the drive's trash waits for that, and for nothing that stays there.
#[test]
fn a_file_that_came_back_is_waited_for_until_its_item_is_out_of_the_trash() {
    let soon = Duration::from_millis(600);
    // Well below the time after which it is given up.
    let at_once = Duration::from_secs(10);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    for (seed, is_refused) in [(740, false), (741, true)] {
        let (mut world, id, number, mut worker, away) = with_a_in_the_trash(seed);
        let supply = world.plain().unwrap().supply();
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
        fs::rename(&away, world.path("a")).unwrap();
        let answer = asks_for(&world, "a");
        assert!(answer.recv_timeout(soon).is_err(), "it waits");
        // The engine is asked to look, once.
        assert!(matches!(receiver.try_recv(), Ok(Message::Supplied(false))));
        assert!(receiver.try_recv().is_err());
        assert_eq!(supply.waiting(), 0, "it holds nobody up");
        if is_refused {
            world.fake.cloud().purge(&id);
        }
        supply.one_by_one.store(true, Ordering::Relaxed);
        world.sync_with(&mut worker);
        assert_eq!(answer.recv_timeout(at_once), Ok(!is_refused));
        if is_refused {
            supply.one_by_one.store(false, Ordering::Relaxed);
            assert_eq!(asks_for(&world, "a").recv_timeout(at_once), Ok(false));
        } else {
            is_whole(&world, &worker, "a", (&id, number));
        }
    }
}

/// While the drive cannot be reached nothing comes out of its trash, so whoever opens the file is told so at once.
#[test]
fn nobody_waits_for_a_file_that_came_back_while_the_drive_is_not_reached() {
    let at_once = Duration::from_secs(10);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let (mut world, id, number, mut worker, away) = with_a_in_the_trash(745);
    let supply = world.plain().unwrap().supply();
    let (sender, _receiver) = mpsc::channel();
    let (_stopper, stopping) = watch::channel(false);
    let drive = Arc::new(world.fake.clone());
    supply.connect(
        (&world.database, &drive),
        (world.drive, world.root),
        runtime.handle(),
        &sender,
        &stopping,
    );
    fs::rename(&away, world.path("a")).unwrap();
    world.feed();
    world.fake.cloud().moods = vec![Mood::Offline];
    let ended = worker.cycle();
    assert!(matches!(ended, Err(Halt::Drive(_))), "{ended:?}");
    supply.one_by_one.store(false, Ordering::Relaxed);
    assert_eq!(asks_for(&world, "a").recv_timeout(at_once), Ok(false));
    supply.one_by_one.store(true, Ordering::Relaxed);
    a_day_goes_by(&world);
    world.sync_with(&mut worker);
    is_whole(&world, &worker, "a", (&id, number));
}

/// Also after a full listing, which says nothing of what is in the trash.
#[test]
fn a_full_listing_does_not_forget_who_put_it_into_the_trash() {
    let (mut world, id, number, mut worker, away) = with_a_in_the_trash(703);
    world.resync(ResyncKind::ApplyDifferences);
    world.sync_with(&mut worker);
    fs::rename(&away, world.path("a")).unwrap();
    world.sync_with(&mut worker);
    world.agree().unwrap();
    is_whole(&world, &worker, "a", (&id, number));
}

/// The item follows to where the user put the file.
#[test]
fn an_online_only_file_put_back_somewhere_else_moves_its_item_there() {
    for to in ["b", "other/a", "other/b"] {
        let (mut world, id, number, mut worker, away) = with_a_in_the_trash(704);
        world.fake.cloud().add(ROOT, "other", None);
        world.sync_with(&mut worker);
        fs::rename(&away, world.path(to)).unwrap();
        world.sync_with(&mut worker);
        assert_eq!(world.names().len(), 3, "{to}: {:?}", world.names());
        world.agree().unwrap();
        is_whole(&world, &worker, to, (&id, number));
    }
}

/// A folder with online-only files at two depths and one file that is here, as "d", which is in both trashes now.
fn with_a_folder(seed: u64) -> (World, [(String, usize); 2], usize, Worker<Fake>, PathBuf) {
    let mut world = googles(seed).on_demand();
    for name in ["keep", "and", "these"] {
        world.put(ROOT, name);
    }
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let deep = world.fake.cloud().add(&folder, "deep", None);
    let (one, two) = (world.put(&folder, "one"), world.put(&deep, "two"));
    let mut worker = world.sync();
    let mine = world.write("d/mine");
    world.sync_with(&mut worker);
    assert!(is_online(&world, "d/one") && is_online(&world, "d/deep/two"));
    assert!(!is_online(&world, "d/mine"));
    let away = take_away(&world, "d");
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes.len(), 3);
    // That of `mine`; what comes back is never one.
    assert_eq!(std::mem::take(&mut world.fake.cloud().uploads), 1);
    (world, [one, two], mine, worker, away)
}

#[test]
fn a_folder_taken_out_of_the_trash_brings_its_online_only_files_back() {
    for restarts in [false, true] {
        let (mut world, [one, two], mine, mut worker, away) = with_a_folder(705);
        if restarts {
            worker = begin_again(&mut world, worker);
        }
        fs::rename(&away, world.path("d")).unwrap();
        world.sync_with(&mut worker);
        assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
        for ((id, _), path) in [(&one, "d/one"), (&two, "d/deep/two")] {
            assert!(is_online(&world, path));
            assert_eq!(world.fake.cloud().path(id), Path::new(path));
        }
        assert_eq!(world.read("d/mine"), Some(mine));
        assert_eq!(
            world.names(),
            [
                "and",
                "d",
                "d/deep",
                "d/deep/two",
                "d/mine",
                "d/one",
                "keep",
                "these"
            ]
        );
        world.agree().unwrap();
        world.check().unwrap();
        for ((_, number), path) in [(&one, "d/one"), (&two, "d/deep/two")] {
            let bytes = world.plain().unwrap().read(&world.path(path)).unwrap();
            assert_eq!(number_of(&bytes), Some(*number));
        }
    }
}

/// One file of a trashed folder comes back alone, into another folder. Its own folder has to be there first.
#[test]
fn one_file_of_a_trashed_folder_comes_back_alone() {
    let (mut world, [one, two], _, mut worker, away) = with_a_folder(706);
    fs::rename(away.join("one"), world.path("alone")).unwrap();
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    assert!(is_online(&world, "alone"));
    assert_eq!(world.fake.cloud().path(&one.0), Path::new("alone"));
    assert!(!is_there(&world, &two.0));
    world.agree().unwrap();
}

/// The folder comes back while its files go to the trash there one by one.
#[test]
fn a_folder_put_back_during_its_deletion_keeps_its_online_only_files() {
    let mut world = googles(707).on_demand();
    let folder = world.fake.cloud().add(ROOT, "d", None);
    for name in 0..30 {
        world.put(&folder, &format!("{name:02}"));
    }
    for name in 0..10 {
        world.put(ROOT, &format!("stays {name}"));
    }
    let mut worker = world.sync();
    let whole = world.map();
    let away = take_away(&world, "d");
    let back = world.path("d");
    at_step("look here once more", move || {
        fs::rename(&away, &back).unwrap();
    });
    world.sync_with(&mut worker);
    unhook();
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    assert_eq!(world.map(), whole);
    for name in 0..30 {
        assert!(is_online(&world, &format!("d/{name:02}")));
    }
    world.agree().unwrap();
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// Somebody else put it into the drive's trash. What stands here for it does not undo that, wherever it comes from.
#[test]
fn what_somebody_else_deleted_stays_gone() {
    // At the same time as the user here did.
    let (mut world, id, _, mut worker) = with_a(708);
    let away = take_away(&world, "a");
    delete_there(&world, std::slice::from_ref(&id));
    world.sync_with(&mut worker);
    fs::rename(&away, world.path("a")).unwrap();
    for _ in 0..2 {
        world.sync_with(&mut worker);
        stays_gone(&world, &worker, "a", &id);
        a_day_goes_by(&world);
    }
    let mut worker = begin_again(&mut world, worker);
    world.sync_with(&mut worker);
    stays_gone(&world, &worker, "a", &id);

    // After somebody had taken out again what the engine put there.
    let (mut world, id, _, mut worker, away) = with_a_in_the_trash(709);
    assert!(world.fake.cloud().bring_back(&id));
    world.sync_with(&mut worker);
    assert!(is_online(&world, "a"));
    delete_there(&world, std::slice::from_ref(&id));
    world.sync_with(&mut worker);
    assert!(!world.path("a").exists());
    fs::rename(&away, world.path("a")).unwrap();
    world.sync_with(&mut worker);
    stays_gone(&world, &worker, "a", &id);
    // Once the drive has it again it is whole.
    assert!(world.fake.cloud().bring_back(&id));
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    assert!(is_online(&world, "a"));
    world.agree().unwrap();
}

/// The drive never said that it was our request that put it there: it may have been somebody else.
#[test]
fn without_an_answer_nobody_knows_who_deleted_it() {
    let (mut world, id, _, worker) = with_a(710);
    drop(worker);
    let away = take_away(&world, "a");
    assert!(crash_at(&mut world, "the drive did it", 1));
    let mut worker = world.sync();
    assert!(!is_there(&world, &id));
    fs::rename(&away, world.path("a")).unwrap();
    world.sync_with(&mut worker);
    stays_gone(&world, &worker, "a", &id);
}

/// It is not asked again and again, but once in a while.
#[test]
fn an_item_the_drive_does_not_give_back_is_told_and_asked_for_later() {
    let (mut world, id, number, mut worker, away) = with_a_in_the_trash(711);
    fs::rename(&away, world.path("a")).unwrap();
    world.fake.cloud().moods = vec![Mood::Forbids];
    world.sync_with(&mut worker);
    let refused = [(
        "a".to_owned(),
        id.clone(),
        "The drive did not restore this file.".to_owned(),
    )];
    assert_eq!(told_gone(&worker), refused);
    // It would give it back now, if it were asked.
    for _ in 0..3 {
        world.sync_with(&mut worker);
        assert_eq!(told_gone(&worker), refused);
        assert!(!is_there(&world, &id));
    }
    let mut worker = begin_again(&mut world, worker);
    world.sync_with(&mut worker);
    assert_eq!(told_gone(&worker), refused);
    assert_eq!(world.fake.cloud().uploads, 0);
    a_day_goes_by(&world);
    world.sync_with(&mut worker);
    world.agree().unwrap();
    is_whole(&world, &worker, "a", (&id, number));
}

/// A folder above it that somebody else trashed is not taken out for it.
#[test]
fn an_item_in_somebody_elses_trashed_folder_stays_there() {
    let mut world = googles(712).on_demand();
    world.put(ROOT, "keep");
    let folder = world.fake.cloud().add(ROOT, "d", None);
    world.put(&folder, "stays");
    let (id, _) = world.put(&folder, "a");
    let mut worker = world.sync();
    let away = take_away(&world, "d/a");
    world.sync_with(&mut worker);
    delete_there(&world, std::slice::from_ref(&folder));
    world.sync_with(&mut worker);
    fs::rename(&away, world.path("a")).unwrap();
    for _ in 0..2 {
        world.sync_with(&mut worker);
        assert!(!is_there(&world, &id) && !is_there(&world, &folder));
        stays_with_its_folder(&world, &worker, "a", &id);
        a_day_goes_by(&world);
    }
}

/// `path` stands for the item `id`, which stays in the trash with the folder it was in, and nothing else is told.
fn stays_with_its_folder(world: &World, worker: &Worker<Fake>, path: &str, id: &str) {
    let detail =
        "It is online only, and the folder it was in stays in the trash of The drive.".to_owned();
    assert_eq!(
        told_gone(worker),
        [(path.to_owned(), id.to_owned(), detail)]
    );
    assert_eq!(worker.view.issues.len(), 1, "{:?}", worker.view.issues);
    assert!(!is_there(world, id));
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// The folder in between is somebody else's doing, the one above it is ours. If the item were asked for, it would look
/// as if our folder had taken it along, and that one would come out.
#[test]
fn a_folder_of_ours_stays_when_one_in_it_is_somebody_elses_doing() {
    for comes_out_alone in [false, true] {
        let mut world = googles(719).on_demand();
        world.fake.cloud().comes_out_alone = comes_out_alone;
        for name in ["keep", "and", "these"] {
            world.put(ROOT, name);
        }
        let top = world.fake.cloud().add(ROOT, "top", None);
        world.put(&top, "beside");
        let folder = world.fake.cloud().add(&top, "d", None);
        let (id, _) = world.put(&folder, "a");
        world.put(&folder, "stays");
        let mut worker = world.sync();
        let away = take_away(&world, "top/d/a");
        let kept = away.with_file_name("kept");
        fs::rename(away, &kept).unwrap();
        world.sync_with(&mut worker);
        delete_there(&world, std::slice::from_ref(&folder));
        world.sync_with(&mut worker);
        take_away(&world, "top");
        world.sync_with(&mut worker);
        assert_eq!(world.fake.cloud().nodes.len(), 3);

        fs::rename(kept, world.path("a")).unwrap();
        let ended = world.fake.cloud().ended;
        for _ in 0..2 {
            world.sync_with(&mut worker);
            stays_with_its_folder(&world, &worker, "a", &id);
            assert_eq!(world.fake.cloud().nodes.len(), 3);
            assert_eq!(world.fake.cloud().ended, ended, "nothing was asked for");
            a_day_goes_by(&world);
        }
    }
}

/// The drive does not give our own folder back.
#[test]
fn an_item_whose_folder_the_drive_does_not_give_back_stays_with_it() {
    for comes_out_alone in [false, true] {
        let (mut world, [one, two], _, mut worker, away) = with_a_folder(720);
        world.fake.cloud().comes_out_alone = comes_out_alone;
        fs::rename(away.join("one"), world.path("alone")).unwrap();
        let ended = world.fake.cloud().ended;
        world.fake.cloud().moods = vec![Mood::Forbids];
        for _ in 0..2 {
            world.sync_with(&mut worker);
            stays_with_its_folder(&world, &worker, "alone", &one.0);
            assert_eq!(world.fake.cloud().ended, ended);
        }
        a_day_goes_by(&world);
        world.sync_with(&mut worker);
        assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
        assert_eq!(world.fake.cloud().path(&one.0), Path::new("alone"));
        assert!(!is_there(&world, &two.0));
        world.agree().unwrap();
    }
}

/// Without an answer it is asked for again after a minute, and not in every cycle.
#[test]
fn without_an_answer_an_item_is_not_asked_for_in_every_cycle() {
    let (mut world, id, number, mut worker, away) = with_a_in_the_trash(721);
    fs::rename(&away, world.path("a")).unwrap();
    for left in 0..2 {
        world.fake.cloud().moods = vec![Mood::Fails];
        cycle(&mut world, &mut worker);
        assert_eq!(world.fake.cloud().moods.len(), left, "one request");
        stays_gone(&world, &worker, "a", &id);
    }
    world.fake.cloud().moods.clear();
    *world.now.lock().unwrap() += 60;
    world.sync_with(&mut worker);
    world.agree().unwrap();
    is_whole(&world, &worker, "a", (&id, number));
}

/// Nor is the folder it is in, and until the drive says something of it no other of its name is made there.
#[test]
fn without_an_answer_the_folder_is_not_made_anew() {
    let (mut world, [one, two], _, mut worker, away) = with_a_folder(722);
    fs::rename(&away, world.path("d")).unwrap();
    for left in 0..2 {
        world.fake.cloud().moods = vec![Mood::Fails];
        world.feed();
        // Both files are in the folder, and it is asked for once.
        assert_eq!(worker.cycle(), Ok(Next::Waits));
        assert_eq!(world.fake.cloud().moods.len(), left, "one request");
        assert_eq!(world.fake.cloud().nodes.len(), 3);
    }
    world.fake.cloud().moods.clear();
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    for ((id, _), path) in [(&one, "d/one"), (&two, "d/deep/two")] {
        assert!(is_online(&world, path));
        assert_eq!(world.fake.cloud().path(id), Path::new(path));
    }
    world.agree().unwrap();
}

/// A copy that has the mark too was here all the time, and the user deletes the file itself: nothing goes to the trash there,
/// so nothing has to come out of it either.
#[test]
fn a_copy_that_was_here_all_the_time_stands_for_the_file_after_it() {
    let (mut world, id, number, mut worker) = with_a(723);
    let item = known(&world, &id).unwrap();
    fs::write(world.path("copy"), "").unwrap();
    let (_, _, state) = look(&world, "copy");
    let version = item.online.as_ref().unwrap();
    let plain = world.plain().unwrap();
    plain.set(state.identity, shows(&item, version));
    world.sync_with(&mut worker);
    let groups: Vec<Group> = worker.view.issues.iter().map(|issue| issue.group).collect();
    assert_eq!(groups, [Group::OnlineUnknown]);

    // The other one is the item from now on, as if the user had moved it there.
    let away = take_away(&world, "a");
    world.sync_with(&mut worker);
    assert!(!world.fake.cloud().trash.contains_key(&id));
    world.agree().unwrap();
    is_whole(&world, &worker, "copy", (&id, number));
    // So the first is only a copy of it when it comes out of the trash here.
    fs::rename(&away, world.path("a")).unwrap();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().path(&id), Path::new("copy"));
    assert_eq!(world.fake.cloud().nodes.len(), 2);
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// What stands for a version that was replaced since can't be opened: the user is told where that version may be.
#[test]
fn of_an_older_version_it_is_told_where_it_may_be() {
    let (mut world, id, _, mut worker) = with_a(744);
    let item = known(&world, &id).unwrap();
    fs::write(world.path("old"), "").unwrap();
    let (_, _, state) = look(&world, "old");
    let plain = world.plain().unwrap();
    plain.set(state.identity, shows(&item, item.online.as_ref().unwrap()));
    let newer = world.user.borrow_mut().new_content();
    world.fake.cloud().edit(&id, newer);
    world.sync_with(&mut worker);
    let issue = (worker.view.issues.iter())
        .find(|issue| issue.path == Path::new("old"))
        .unwrap();
    assert_eq!(issue.group, Group::OnlineUnknown);
    let detail = issue.detail.as_deref().unwrap();
    assert!(
        detail.contains("\u{201c}a\u{201d}") && detail.contains("version history"),
        "{detail}"
    );
    // Nothing is done with either of them.
    assert!(world.path("old").exists());
    assert_eq!(world.fake.cloud().nodes[&id].content, Some(newer));
    assert_eq!(world.fake.cloud().uploads, 0);
}

/// The user puts an online-only file into the trash unread; it comes again from the drive under another name, the user
/// edits it there, and takes the first out of the trash before the edit went up.
#[test]
fn what_comes_out_of_the_trash_after_its_file_was_edited_is_told_as_an_older_version() {
    for mut world in [
        googles(747).on_demand(),
        both_ways(748).on_demand(),
        both_ways(749).like_explorer(),
    ] {
        world.put(ROOT, "keep");
        let (id, older) = world.put(ROOT, "a");
        let mut worker = world.sync();
        let away = take_away(&world, "a");
        world.fake.cloud().relocate(&id, ROOT, "b");
        world.sync_with(&mut worker);
        assert!(is_online(&world, "b"));
        assert!(!world.path("a").exists());

        world.plain().unwrap().read(&world.path("b")).unwrap();
        let newer = world.write("b");
        fs::rename(&away, world.path("a")).unwrap();
        world.sync_with(&mut worker);

        // The edit went up as the next version of the file, which keeps the older one.
        assert_eq!(world.fake.cloud().nodes[&id].content, Some(newer));
        assert!(world.fake.cloud().has_version(older));
        assert_eq!(world.fake.cloud().nodes.len(), 2);
        assert_eq!(world.read("b"), Some(newer));
        // What stands for that one stays, and says where to look.
        assert!(world.plain().unwrap().at(&world.path("a")).is_some());
        let mut issues = worker.view.issues.iter();
        let issue = issues.find(|issue| issue.path == Path::new("a")).unwrap();
        assert_eq!(issue.group, Group::OnlineUnknown);
        let detail = issue.detail.as_deref().unwrap();
        assert!(
            detail.contains("\u{201c}b\u{201d}") && detail.contains("version history"),
            "{detail}"
        );
    }
}

/// The path is that on the drive, where the user has to look, and the name here is told beside it.
#[test]
fn of_an_older_version_of_a_numbered_file_both_names_are_told() {
    let mut world = googles(746).on_demand();
    world.put(ROOT, "a.txt");
    let (id, _) = world.put(ROOT, "a.txt");
    let mut worker = world.sync();
    let item = known(&world, &id).unwrap();
    assert_eq!(item.name, "a (2).txt");
    fs::write(world.path("old"), "").unwrap();
    let (_, _, state) = look(&world, "old");
    let plain = world.plain().unwrap();
    plain.set(state.identity, shows(&item, item.online.as_ref().unwrap()));
    let newer = world.user.borrow_mut().new_content();
    world.fake.cloud().edit(&id, newer);
    world.sync_with(&mut worker);
    let mut issues = worker.view.issues.iter();
    let issue = issues.find(|issue| issue.path == Path::new("old")).unwrap();
    let detail = issue.detail.as_deref().unwrap();
    let both = "\u{201c}a.txt\u{201d} (here \u{201c}a (2).txt\u{201d})";
    assert!(detail.contains(both), "{detail}");
}

/// Many come back in several cycles, and the user sees that something goes on.
#[test]
fn many_files_come_back_a_part_at_a_time() {
    let mut world = googles(724).on_demand();
    for n in 0..20 {
        world.put(ROOT, &format!("keep {n}"));
    }
    let folder = world.fake.cloud().add(ROOT, "d", None);
    let count = AT_ONCE + 10;
    for n in 0..count {
        world.put(&folder, &name(n));
    }
    let mut worker = world.sync();
    let whole = world.map();
    let away = take_away(&world, "d");
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes.len(), 20);
    fs::rename(&away, world.path("d")).unwrap();

    let shared = Arc::clone(&world.shared);
    let asked = Rc::new(Cell::new(0));
    let met = Rc::clone(&asked);
    crate::STEPS.set(Some(Box::new(move |what| {
        if what == "take an online-only file out of the trash there" {
            assert_eq!(shared.shown().state, State::Syncing);
            met.set(met.get() + 1);
        }
        Ok(())
    })));
    let mut parts = Vec::new();
    for _ in 0..10 {
        let before = asked.get();
        cycle(&mut world, &mut worker);
        parts.push(asked.get() - before);
    }
    unhook();
    parts.retain(|part| *part > 0);
    assert_eq!(parts, [AT_ONCE, 10]);
    world.sync_with(&mut worker);
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    assert_eq!(world.map(), whole);
    assert_eq!(world.fake.cloud().uploads, 0);
    world.agree().unwrap();
}

/// The user is asked about many other files they deleted, and has not answered yet.
#[test]
fn an_item_comes_back_while_a_safety_stop_is_open() {
    let (mut world, ids, mut worker) = with_files(googles(725).on_demand(), 100);
    let away = take_away(&world, "f00");
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &ids[0]));
    for n in 1..=40 {
        world.delete(&name(n));
    }
    cycle(&mut world, &mut worker);
    let stop = asked(&worker);
    assert_eq!(stop.files.len(), 40);

    fs::rename(&away, world.path("f00")).unwrap();
    for _ in 0..3 {
        cycle(&mut world, &mut worker);
    }
    assert!(is_there(&world, &ids[0]) && is_online(&world, "f00"));
    assert_eq!(world.fake.cloud().nodes.len(), 100, "nothing went unasked");
    let stop = asked(&worker);
    assert_eq!(stop.files.len(), 40);
    accept(&world, &stop, Verdict::Delete);
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().nodes.len(), 60);
    assert!(is_there(&world, &ids[0]) && is_online(&world, "f00"));
    assert!(worker.view.issues.is_empty(), "{:?}", worker.view.issues);
    world.agree().unwrap();
}

#[test]
fn a_drive_that_cannot_be_reached_is_asked_again() {
    for mood in [Mood::Offline, Mood::Throttled, Mood::Fails, Mood::Unheard] {
        // Also somewhere else: then a lost answer must not leave a second one at the old place.
        for to in ["a", "b"] {
            let (mut world, id, number, mut worker, away) = with_a_in_the_trash(713);
            fs::rename(&away, world.path(to)).unwrap();
            world.fake.cloud().moods = vec![mood];
            world.sync_with(&mut worker);
            a_day_goes_by(&world);
            world.sync_with(&mut worker);
            assert!(world.path(to).exists(), "{mood:?} {to}");
            world.agree().unwrap();
            is_whole(&world, &worker, to, (&id, number));
        }
    }
}

#[test]
fn an_item_comes_back_after_a_crash_too() {
    for at in [
        "take an online-only file out of the trash there",
        "take a folder out of the trash there",
        "the drive did it",
        "record what was changed there",
        "record a step",
    ] {
        for nth in 1..=3 {
            let (mut world, [one, two], _, worker, away) = with_a_folder(714);
            drop(worker);
            fs::rename(&away, world.path("d")).unwrap();
            let has_crashed = crash_at(&mut world, at, nth);
            assert!(has_crashed || nth > 1, "{at} {nth}");
            let worker = world.sync();
            assert!(
                worker.view.issues.is_empty(),
                "{at} {nth}: {:?}",
                worker.view.issues
            );
            for ((id, _), path) in [(&one, "d/one"), (&two, "d/deep/two")] {
                assert!(is_online(&world, path), "{at} {nth}");
                assert_eq!(world.fake.cloud().path(id), Path::new(path), "{at} {nth}");
            }
            world.agree().unwrap();
        }
    }
}

/// The same where the file lies somewhere else by then. When the program ended before it wrote down that the item is out,
/// nobody knows any more where the item was when it went, and the drive has the last word: the file goes back to the old
/// place. Nothing is lost by that, and nothing is sent.
#[test]
fn an_item_whose_file_lies_somewhere_else_comes_back_after_a_crash_too() {
    for (at, place) in [
        ("take an online-only file out of the trash there", "b"),
        ("the drive did it", "a"),
        ("record what was changed there", "a"),
        ("record a step", "b"),
    ] {
        let (mut world, id, number, worker, away) = with_a_in_the_trash(726);
        drop(worker);
        fs::rename(&away, world.path("b")).unwrap();
        // The move there is recorded in one step with the answer, so the last one may never come.
        let has_crashed = crash_at(&mut world, at, 1);
        assert!(has_crashed || at == "record a step", "{at}");
        let worker = world.sync();
        world.agree().unwrap();
        is_whole(&world, &worker, place, (&id, number));
    }
}

/// While only downloading nothing is changed there, not even for that.
#[test]
fn nothing_is_taken_out_of_the_trash_while_only_downloading() {
    let (mut world, id, _, worker, away) = with_a_in_the_trash(715);
    drop(worker);
    world.two_way = false;
    world.restart();
    fs::rename(&away, world.path("a")).unwrap();
    let ended = world.fake.cloud().ended;
    let worker = world.sync();
    stays_gone(&world, &worker, "a", &id);
    assert_eq!(world.fake.cloud().ended, ended);
}

/// OneDrive takes nothing out of its recycle bin for a program: the user is told where it is.
#[test]
fn on_a_drive_that_restores_nothing_the_user_is_told() {
    let mut world = both_ways(716).on_demand();
    world.put(ROOT, "keep");
    let (id, _) = world.put(ROOT, "a");
    let mut worker = world.sync();
    let away = take_away(&world, "a");
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &id));
    fs::rename(&away, world.path("a")).unwrap();
    for _ in 0..2 {
        world.sync_with(&mut worker);
        stays_gone(&world, &worker, "a", &id);
        a_day_goes_by(&world);
    }
}
