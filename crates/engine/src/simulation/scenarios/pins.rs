//! Files on demand on a system like Windows ([`Plain::like_explorer`]): online-only files that show their whole size, and
//! a file manager that shows what is wanted of them, hears the user, and is told what is as on the drive
//! (ARCHITECTURE §7).

use std::sync::atomic::Ordering;

use super::{
    acts::{is_online, number, unseen},
    both_ways::{both_ways, read_there},
    googles::at_step,
    online::{forget, not_available, size, wish, wishes},
    questions::{cycle, delete_there, name, with_files},
    *,
};
use crate::StillKept;

/// `count` files that are synced on such a system, of which the first `online` are online only.
fn explorer(
    seed: u64,
    count: usize,
    online: usize,
) -> (World, Vec<String>, Worker<Fake>, Arc<Plain>) {
    let (world, ids, worker) = with_files(both_ways(seed), count);
    drop(worker);
    let mut world = world.like_explorer();
    let plain = world.plain().unwrap();
    for id in ids.iter().take(online) {
        wish(&world, id, Wish::Free);
    }
    let mut worker = world.sync();
    world.sync_with(&mut worker);
    for n in 0..count {
        assert_eq!(is_online(&world, &name(n)), n < online);
    }
    assert_eq!(wishes(&world), []);
    (world, ids, worker, plain)
}

fn pin(world: &World, path: &str) -> Pin {
    let plain = world.plain().unwrap();
    plain
        .pin_at(&world.path(path))
        .expect("something that shows a pin")
}

fn say(world: &World, path: &str, pin: Pin) {
    let changed = world.plain().unwrap().say(&world.path(path), pin);
    assert!(!changed.is_empty(), "{path} has that already");
}

fn keep(id: &str) -> (ItemId, Wish) {
    (item_id(id), Wish::Keep)
}

#[test]
fn an_online_only_file_shows_its_size_and_is_fetched_as_any_other() {
    let (mut world, ids, mut worker, plain) = explorer(400, 4, 2);
    let wanted = number(&world, "f00").unwrap();
    assert_eq!(size(&world, "f00"), content(wanted).len() as u64);
    assert_eq!(world.read("f00"), None, "nothing of it is in it");
    let bytes = plain.read(&world.path("f00")).unwrap();
    assert_eq!(number_of(&bytes), Some(wanted));
    world.sync_with(&mut worker);
    assert!(!is_online(&world, "f00") && is_online(&world, "f01"));
    // A newer version of one that is not here, and a deletion.
    let newer = world.edit_there(&ids[1]);
    delete_there(&world, &ids[2..3]);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f01"));
    assert_eq!(number(&world, "f01"), Some(newer));
    assert_eq!(size(&world, "f01"), content(newer).len() as u64);
    assert!(!world.path("f02").exists());
    assert_eq!(world.fake.cloud().uploads, 0);
    world.check().unwrap();
    world.agree().unwrap();
}

/// The program ended between making the file and writing it down. That it shows a size says nothing of a content: it is
/// recorded as it is, and neither emptied nor marked anew.
#[test]
fn a_marked_file_the_base_lost_is_only_recorded() {
    let (mut world, ids, mut worker, _) = explorer(401, 4, 1);
    let before = known(&world, &ids[0]).unwrap();
    forget(&world, &ids[0]);
    crate::STEPS.set(Some(Box::new(|what| {
        assert_ne!(what, "mark an online-only file anew");
        assert_ne!(what, "put another mark on a held file");
        Ok(())
    })));
    world.sync_with(&mut worker);
    unhook();
    let now = known(&world, &ids[0]).unwrap();
    assert_eq!((&now.online, &now.local), (&before.online, &before.local));
    assert!(is_online(&world, "f00"));
    assert!(worker.view.issues.is_empty());
    assert_eq!(world.fake.cloud().uploads, 0);
    assert_eq!(world.names().len(), 4);
}

/// The program ends while the last step of a fetch gives the content to the file.
#[test]
fn a_part_that_a_crash_left_is_no_content() {
    let (mut world, ids, worker, plain) = explorer(402, 4, 1);
    let wanted = number(&world, "f00");
    quiet_crashes();
    let path = world.path("f00");
    at_step("let a content be there", || {
        resume_unwind(Box::new(Crashed("in the middle of the last step")))
    });
    let result = catch_unwind(AssertUnwindSafe(|| plain.read(&path)));
    unhook();
    assert!(!matches!(result, Ok(Ok(_))));
    assert!(plain.at(&path).is_some());
    drop(worker);
    world.restart();
    // It goes before the file stands for another version.
    let newer = world.edit_there(&ids[0]);
    let mut worker = world.sync();
    assert!(is_online(&world, "f00"));
    assert_ne!(Some(newer), wanted);
    assert_eq!(number(&world, "f00"), Some(newer));
    let bytes = plain.read(&path).unwrap();
    assert_eq!(number_of(&bytes), Some(newer));
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 0);
    world.agree().unwrap();
}

/// The program ends inside of freeing a file: it has its mark, and still its content.
#[test]
fn a_crash_inside_of_freeing_leaves_the_content_and_the_wish() {
    let (mut world, ids, mut worker, plain) = explorer(403, 4, 0);
    let wanted = number(&world, "f00");
    quiet_crashes();
    wish(&world, &ids[0], Wish::Free);
    at_step("empty a file that has its mark", || {
        resume_unwind(Box::new(Crashed("between the mark and the emptying")))
    });
    world.feed();
    let result = catch_unwind(AssertUnwindSafe(|| worker.cycle()));
    unhook();
    crash_name(&*result.unwrap_err()).unwrap();
    assert_eq!(world.read("f00"), wanted, "nothing is gone");
    assert!(plain.at(&world.path("f00")).is_none());
    drop(worker);
    world.restart();
    assert_eq!(wishes(&world), [(item_id(&ids[0]), Wish::Free)]);
    world.sync();
    assert!(is_online(&world, "f00"));
    assert_eq!(number(&world, "f00"), wanted);
    assert_eq!(wishes(&world), []);
    assert_eq!(world.fake.cloud().uploads, 0);
    world.check().unwrap();
    world.agree().unwrap();
}

/// The same while the drive has a newer version already: what comes next is that one, and only shown.
#[test]
fn a_crash_inside_of_freeing_an_older_version_leaves_the_wish() {
    let (mut world, ids, worker, _) = explorer(427, 4, 0);
    wish(&world, &ids[0], Wish::Free);
    let newer = world.edit_there(&ids[0]);
    crash_at("empty a file that has its mark", &mut world, worker);
    assert_eq!(wishes(&world), [(item_id(&ids[0]), Wish::Free)]);
    world.sync();
    assert!(is_online(&world, "f00"));
    assert_eq!(number(&world, "f00"), Some(newer));
    assert_eq!(wishes(&world), []);
    assert_eq!(world.fake.cloud().uploads, 0);
    world.check().unwrap();
    world.agree().unwrap();
}

/// The program ends in the middle of `step`, while the engine does what the drive or the user wants of `f00`: what is left is
/// a file that no program can open, and a mark that says so.
fn crash_at(step: &'static str, world: &mut World, mut worker: Worker<Fake>) {
    quiet_crashes();
    at_step(step, || {
        resume_unwind(Box::new(Crashed("in the middle of a file's change")))
    });
    world.feed();
    let result = catch_unwind(AssertUnwindSafe(|| worker.cycle()));
    unhook();
    crash_name(&*result.unwrap_err()).unwrap();
    drop(worker);
    world.restart();
}

/// The file has its size and zeros in it, and its mark is not whole: it is made to stand for the version again, and opens.
#[test]
fn a_crash_inside_of_a_new_mark_leaves_no_file_that_cannot_be_opened() {
    let (mut world, ids, worker, plain) = explorer(418, 4, 1);
    let newer = world.edit_there(&ids[0]);
    crash_at("take out what a held file grew by", &mut world, worker);
    let path = world.path("f00");
    assert!(plain.at(&path).is_some());
    assert!(plain.read(&path).is_err());
    let mut worker = world.sync();
    assert!(is_online(&world, "f00"));
    assert!(worker.view.issues.is_empty());
    let bytes = plain.read(&path).unwrap();
    assert_eq!(number_of(&bytes), Some(newer));
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 0);
    world.check().unwrap();
    world.agree().unwrap();
}

/// Half of the content is gone when the program ends. The other half is of nobody: the drive has all of it.
#[test]
fn a_crash_while_a_content_goes_leaves_no_file_that_cannot_be_opened() {
    let (mut world, ids, worker, plain) = explorer(419, 4, 0);
    let wanted = number(&world, "f00");
    wish(&world, &ids[0], Wish::Free);
    crash_at("drop the other half of a content", &mut world, worker);
    let path = world.path("f00");
    assert!(plain.at(&path).is_some());
    assert_eq!(world.read("f00"), None, "it is not whole");
    let mut worker = world.sync();
    assert!(is_online(&world, "f00"));
    assert_eq!(wishes(&world), []);
    assert!(worker.view.issues.is_empty());
    let bytes = plain.read(&path).unwrap();
    assert_eq!(number_of(&bytes), wanted);
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().uploads, 0);
    world.check().unwrap();
    world.agree().unwrap();
}

#[test]
fn what_the_user_says_in_the_file_manager_is_their_wish() {
    let (mut world, ids, mut worker, _) = explorer(404, 4, 2);
    say(&world, "f00", Pin::Keep);
    world.sync_with(&mut worker);
    assert_eq!(wishes(&world), [keep(&ids[0])]);
    assert!(!is_online(&world, "f00") && is_online(&world, "f01"));
    assert_eq!(pin(&world, "f00"), Pin::Keep);
    let mut done = worker.view.activity.iter();
    assert!(done.any(|done| done.what == Done::AlwaysKept && done.path == Path::new("f00")));
    // No more: it stays here, as after the same word in our window.
    say(&world, "f00", Pin::None);
    world.sync_with(&mut worker);
    assert_eq!(wishes(&world), []);
    assert!(!is_online(&world, "f00"));
    // A freeing is over once it is done, and shows as that.
    say(&world, "f00", Pin::Free);
    say(&world, "f02", Pin::Free);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00") && is_online(&world, "f02"));
    assert_eq!(wishes(&world), []);
    assert_eq!(
        (pin(&world, "f00"), pin(&world, "f02")),
        (Pin::None, Pin::None)
    );
    // So what is opened after it stays.
    world.plain().unwrap().read(&world.path("f00")).unwrap();
    world.sync_with(&mut worker);
    assert!(!is_online(&world, "f00"));
    world.agree().unwrap();
}

#[test]
fn what_is_wanted_in_our_window_shows_in_the_file_manager() {
    let (mut world, ids, mut worker, _) = explorer(405, 4, 1);
    wish(&world, &ids[0], Wish::Keep);
    wish(&world, &ids[1], Wish::Keep);
    world.sync_with(&mut worker);
    for path in ["f00", "f01"] {
        assert_eq!(pin(&world, path), Pin::Keep);
        assert!(!is_online(&world, path));
    }
    let mut store = world.database.store();
    store.end_wishes(world.root, &[keep(&ids[0])]).unwrap();
    drop(store);
    world.sync_with(&mut worker);
    assert_eq!(pin(&world, "f00"), Pin::None);
    assert_eq!(wishes(&world), [keep(&ids[1])], "and nothing came back");
}

/// Nothing of ours ran when they said it.
#[test]
fn a_word_from_before_the_start_counts_at_the_next_look() {
    let (mut world, ids, worker, _) = explorer(406, 4, 1);
    drop(worker);
    world.restart();
    say(&world, "f00", Pin::Keep);
    say(&world, "f01", Pin::Free);
    let worker = world.sync();
    assert_eq!(wishes(&world), [keep(&ids[0])]);
    assert!(!is_online(&world, "f00") && is_online(&world, "f01"));
    drop(worker);
    world.restart();
    say(&world, "f00", Pin::None);
    world.sync();
    assert_eq!(wishes(&world), []);
}

/// A folder with a file and a folder with another in it, and one file beside them.
fn folders(seed: u64) -> (World, [String; 2], Worker<Fake>) {
    let mut world = both_ways(seed).like_explorer();
    let outer = world.fake.cloud().add(ROOT, "outer", None);
    let inner = world.fake.cloud().add(&outer, "inner", None);
    world.put(&outer, "a");
    world.put(&inner, "b");
    world.put(ROOT, "c");
    let mut worker = world.sync();
    world.sync_with(&mut worker);
    for path in ["outer", "outer/inner", "outer/a", "outer/inner/b", "c"] {
        assert_eq!(pin(&world, path), Pin::None);
    }
    (world, [outer, inner], worker)
}

#[test]
fn a_word_for_a_folder_holds_for_what_is_in_it_and_what_comes() {
    let (mut world, [outer, _], mut worker) = folders(407);
    say(&world, "outer", Pin::Keep);
    world.sync_with(&mut worker);
    assert_eq!(wishes(&world), [keep(&outer)], "one wish, and not five");
    assert!(!is_online(&world, "outer/inner/b") && is_online(&world, "c"));
    // What comes is kept too, and what is moved out no more.
    world.put(&outer, "new");
    fs::rename(world.path("outer/a"), world.path("a")).unwrap();
    world.sync_with(&mut worker);
    assert!(!is_online(&world, "outer/new"));
    assert_eq!(pin(&world, "outer/new"), Pin::Keep);
    assert_eq!(pin(&world, "a"), Pin::None);
    assert_eq!(wishes(&world), [keep(&outer)]);
    say(&world, "outer", Pin::None);
    world.sync_with(&mut worker);
    assert_eq!(wishes(&world), []);
    for path in ["outer", "outer/inner", "outer/inner/b", "outer/new"] {
        assert_eq!(pin(&world, path), Pin::None);
    }
}

/// The limits of our own window hold there too, and the file manager shows at once what still holds.
#[test]
fn what_is_kept_is_neither_freed_nor_let_go_alone() {
    let (mut world, [outer, inner], mut worker) = folders(408);
    wish(&world, &outer, Wish::Keep);
    world.sync_with(&mut worker);
    for word in [Pin::Free, Pin::None] {
        for path in ["outer/inner", "outer/a"] {
            say(&world, path, word);
            world.sync_with(&mut worker);
            assert_eq!(wishes(&world), [keep(&outer)], "{path}: {word:?}");
            for path in ["outer/inner", "outer/inner/b", "outer/a"] {
                assert_eq!(pin(&world, path), Pin::Keep, "{path}: {word:?}");
                let is_file = world.path(path).is_file();
                assert!(!is_file || !is_online(&world, path), "{path}: {word:?}");
            }
        }
    }
    say(&world, "outer", Pin::Free);
    world.sync_with(&mut worker);
    assert_eq!(wishes(&world), [keep(&outer)]);
    // What is kept in a folder stays when the folder's space is wanted back.
    let mut store = world.database.store();
    store.end_wishes(world.root, &[keep(&outer)]).unwrap();
    store
        .wish(world.root, &[item_id(&inner)], Wish::Keep)
        .unwrap();
    drop(store);
    world.sync_with(&mut worker);
    say(&world, "outer", Pin::Free);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "outer/a") && !is_online(&world, "outer/inner/b"));
    assert_eq!(wishes(&world), [keep(&inner)]);
    assert_eq!(pin(&world, "outer/inner/b"), Pin::Keep);
}

/// A word that is not carried out is told once, with what is in its way.
#[test]
fn a_word_against_what_is_kept_is_told_once() {
    let (mut world, [outer, _], mut worker) = folders(420);
    let told: Arc<Mutex<Vec<StillKept>>> = Arc::default();
    let to = Arc::clone(&told);
    let supply = world.plain().unwrap().supply();
    supply.tell_still_kept(move |kept| to.lock().unwrap().push(kept));
    wish(&world, &outer, Wish::Keep);
    world.sync_with(&mut worker);
    assert!(told.lock().unwrap().is_empty());
    say(&world, "outer/a", Pin::Free);
    for _ in 0..3 {
        world.sync_with(&mut worker);
    }
    let kept = |path: &str, by: Option<&str>| StillKept {
        path: path.into(),
        by: by.map(PathBuf::from),
    };
    let first = kept("outer/a", Some("outer"));
    assert_eq!(*told.lock().unwrap(), std::slice::from_ref(&first));
    // For a folder once, and not for each file in it.
    *world.now.lock().unwrap() += 60;
    say(&world, "outer", Pin::Free);
    world.sync_with(&mut worker);
    let both = [first, kept("outer", None)];
    assert_eq!(*told.lock().unwrap(), both);
    // The file manager goes through a folder, and the engine looks in between: that is one word, however long it takes.
    for path in ["outer/a", "outer/inner", "outer/inner/b", "outer/a"] {
        *world.now.lock().unwrap() += 40;
        say(&world, path, Pin::Free);
        world.sync_with(&mut worker);
        assert_eq!(pin(&world, path), Pin::Keep, "{path}");
    }
    assert_eq!(*told.lock().unwrap(), both);
    *world.now.lock().unwrap() += 60;
    say(&world, "outer/a", Pin::Free);
    world.sync_with(&mut worker);
    assert_eq!(told.lock().unwrap().len(), 3);
    assert_eq!(wishes(&world), [keep(&outer)]);
}

/// What we show is never heard as a word, so nothing goes in a circle.
#[test]
fn once_it_is_shown_nothing_is_written_any_more() {
    for watched in [false, true] {
        let (mut world, [outer, _], worker) = folders(409);
        drop(worker);
        world.watched = watched;
        let plain = world.plain().unwrap();
        let mut worker = world.worker();
        wish(&world, &outer, Wish::Keep);
        world.sync_with(&mut worker);
        let shown = plain.shown.load(Ordering::Relaxed);
        assert_eq!(shown, 4, "each once");
        let pins = world.database.store().pins(world.root).unwrap();
        for _ in 0..4 {
            cycle(&mut world, &mut worker);
        }
        assert_eq!(plain.shown.load(Ordering::Relaxed), shown);
        assert_eq!(world.database.store().pins(world.root).unwrap(), pins);
        assert!(pins.iter().all(|pinned| pinned.next.is_none()));
        assert_eq!(wishes(&world), [keep(&outer)]);
    }
}

/// The file manager shows nothing for a while: nobody takes that for a word, everything else goes on, and it follows
/// later.
#[test]
fn a_pin_that_cannot_be_written_changes_no_wish() {
    let (mut world, ids, mut worker, plain) = explorer(410, 4, 1);
    plain.shows_none.store(true, Ordering::SeqCst);
    wish(&world, &ids[0], Wish::Keep);
    say(&world, "f01", Pin::Free);
    world.sync_with(&mut worker);
    for _ in 0..3 {
        cycle(&mut world, &mut worker);
    }
    assert_eq!(wishes(&world), [keep(&ids[0])]);
    assert!(!is_online(&world, "f00") && is_online(&world, "f01"));
    // It was heard once: a file that is opened again is not freed for the same word.
    plain.read(&world.path("f01")).unwrap();
    world.sync_with(&mut worker);
    assert!(!is_online(&world, "f01"));
    assert_eq!(pin(&world, "f01"), Pin::Free);
    plain.shows_none.store(false, Ordering::SeqCst);
    world.sync_with(&mut worker);
    assert_eq!(
        (pin(&world, "f00"), pin(&world, "f01")),
        (Pin::Keep, Pin::None)
    );
    assert!(!is_online(&world, "f01"));
}

/// To mark a file anew its pin goes for a moment. The program ends in it: the pin comes back, as the wish still stands.
#[test]
fn a_pin_that_went_with_a_crash_comes_back() {
    let (mut world, ids, mut worker, _) = explorer(411, 4, 1);
    quiet_crashes();
    // While large files wait it is kept, and online only.
    worker.settings.large_files_wait = Some(0);
    say(&world, "f00", Pin::Keep);
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00"));
    assert_eq!(pin(&world, "f00"), Pin::Keep);
    worker.settings.large_files_wait = None;
    let newer = world.edit_there(&ids[0]);
    at_step("put another mark on a held file", || {
        resume_unwind(Box::new(Crashed("in the middle of a new mark")))
    });
    world.feed();
    let result = catch_unwind(AssertUnwindSafe(|| worker.cycle()));
    unhook();
    crash_name(&*result.unwrap_err()).unwrap();
    assert_eq!(pin(&world, "f00"), Pin::None, "it went");
    let pinned = world.database.store().pin_of(world.root, &item_id(&ids[0]));
    assert_eq!(pinned.unwrap().unwrap().next, Some(Pin::None));
    drop(worker);
    world.restart();
    world.sync();
    assert_eq!(wishes(&world), [keep(&ids[0])]);
    assert_eq!(pin(&world, "f00"), Pin::Keep);
    assert_eq!(world.read("f00"), Some(newer));
}

/// An editor saves by renaming: the new file has no pin, and that is no word of the user's.
#[test]
fn a_file_that_was_saved_by_renaming_is_kept_as_before() {
    let (mut world, ids, mut worker, _) = explorer(412, 4, 0);
    wish(&world, &ids[0], Wish::Keep);
    world.sync_with(&mut worker);
    assert_eq!(pin(&world, "f00"), Pin::Keep);
    let mine = {
        let path = world.path("f00");
        let mut user = world.user.borrow_mut();
        let before = user.number_at(&path);
        let mine = user.new_content();
        user.own.insert(mine);
        user.edited(before, mine);
        mine
    };
    fs::write(world.path("saving"), content(mine)).unwrap();
    fs::rename(world.path("saving"), world.path("f00")).unwrap();
    world.sync_with(&mut worker);
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "f00"), Some(mine));
    assert_eq!(wishes(&world), [keep(&ids[0])]);
    assert_eq!(pin(&world, "f00"), Pin::Keep);
}

#[test]
fn a_synced_file_is_told_as_on_the_drive_and_an_edited_one_is_not() {
    let (mut world, _, mut worker, plain) = explorer(413, 4, 1);
    let is_told = |world: &World, path: &str| plain.is_told(&world.path(path));
    assert!((1..4).all(|n| is_told(&world, &name(n))));
    let mine = world.write("f01");
    world.fake.cloud().space = 0;
    for _ in 0..3 {
        world.feed();
        let _full = worker.cycle();
        assert!(!is_told(&world, "f01"), "the drive has something else");
    }
    world.fake.cloud().space = u64::MAX;
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "f01"), Some(mine));
    assert!(is_told(&world, "f01"));
    // Nothing of that made it look edited.
    let (_, _, state) = look(&world, "f01");
    let uploads = world.fake.cloud().uploads;
    world.sync_with(&mut worker);
    assert_eq!(look(&world, "f01").2, state);
    assert_eq!(world.fake.cloud().uploads, uploads);
    plain.problem().unwrap();
}

/// A program writes between the proof and the word to the system, and puts size and time back: only the time that no
/// program sets tells of it.
#[test]
fn what_is_written_after_the_proof_is_not_told_as_on_the_drive() {
    let (world, _, worker) = with_files(both_ways(414), 1);
    drop(worker);
    let mut world = world.like_explorer();
    let plain = world.plain().unwrap();
    let (mine, edit) = unseen(&world, "f00");
    let is_met = Rc::new(Cell::new(false));
    let met = Rc::clone(&is_met);
    at_step(
        "tell the system that a file is as on the drive",
        move || {
            met.set(true);
            edit();
        },
    );
    let mut worker = world.worker();
    cycle(&mut world, &mut worker);
    unhook();
    assert!(is_met.get());
    assert!(!plain.is_told(&world.path("f00")));
    plain.problem().unwrap();
    // Nor is it lost.
    world.sync_with(&mut worker);
    world.sync_with(&mut worker);
    assert_eq!(world.read("f00"), Some(mine));
    assert_eq!(read_there(&world, "f00"), Some(mine));
    assert!(plain.is_told(&world.path("f00")));
    plain.problem().unwrap();
    world.check().unwrap();
}

/// Somebody else took the folder's registration away, and Windows the online-only files with it. Whoever registers it
/// again says that first ([`asya_drive_local::SyncRoot::leave_unfinished`]): nothing is deleted on the drive, they are
/// shown again, and what is always kept still is.
#[test]
fn a_lost_registration_deletes_nothing_and_everything_comes_again() {
    let (mut world, ids, mut worker, plain) = explorer(415, 6, 4);
    wish(&world, &ids[5], Wish::Keep);
    world.sync_with(&mut worker);
    drop(worker);
    let before = world.fake.cloud().map();
    for n in 0..4 {
        fs::remove_file(world.path(&name(n))).unwrap();
    }
    plain.forget_gone();
    // Nothing is known of the others any more either.
    plain.is_registered_anew();
    asya_drive_local::SyncRoot::leave_unfinished(&world.path("")).unwrap();
    world.restart();
    let mut worker = world.sync();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().map(), before);
    assert!(worker.view.stop.is_none());
    for n in 0..6 {
        assert_eq!(is_online(&world, &name(n)), n < 4, "{n}");
    }
    assert_eq!(wishes(&world), [keep(&ids[5])]);
    assert_eq!(pin(&world, "f05"), Pin::Keep);
    assert!(world.trashed().is_empty());
    world.agree().unwrap();
}

/// Another program takes the registration back in the middle of a cycle, after each of the engine's looks at it: before the
/// scan, before the plan is made, before a deletion, and once all is done. What Windows takes away with it is never deleted on
/// the drive.
#[test]
fn a_registration_lost_in_the_middle_of_a_cycle_deletes_nothing() {
    for after in 1..=8 {
        let (mut world, _, worker, plain) = explorer(421, 6, 4);
        drop(worker);
        world.limits = Limits::new(90, 10_000).unwrap();
        let mut worker = world.worker();
        let before = world.fake.cloud().map();
        // So that there is something to delete on the drive.
        world.delete("f04");
        *plain.lost_after.lock().unwrap() = Some(after);
        let halt = (0..20).find_map(|_| {
            *world.now.lock().unwrap() += 60;
            world.feed();
            worker.cycle().err()
        });
        assert_eq!(halt, Some(not_available()), "{after}");
        assert!(plain.is_lost());
        let stays = |world: &World| {
            let mut there = world.fake.cloud().map();
            if after > 2 {
                // It may have been deleted before anything was lost: only that one was the user's to delete.
                there
                    .entry("f04".into())
                    .or_insert(before[Path::new("f04")]);
            }
            assert_eq!(there, before, "{after}");
            assert!(world.trashed().is_empty(), "{after}");
        };
        stays(&world);
        // As long as nobody shows the folder nothing goes on.
        world.feed();
        assert_eq!(worker.cycle(), Err(not_available()), "{after}");
        drop(worker);
        plain.is_shown_again();
        world.restart();
        let mut worker = world.sync();
        world.sync_with(&mut worker);
        stays(&world);
        assert!(worker.view.stop.is_none(), "{after}");
        for n in 0..4 {
            assert!(is_online(&world, &name(n)), "{after}: {n}");
        }
        assert!(!is_online(&world, "f05"));
        world.agree().unwrap();
    }
}

/// The user deletes one file that is online only and one that is here. The second goes on the drive at once, and the first when
/// nothing else went for a minute; after a start that begins anew.
#[test]
fn an_online_only_file_goes_on_the_drive_a_minute_after_the_user_deleted_it() {
    let (mut world, _, worker, plain) = explorer(423, 6, 3);
    drop(worker);
    world.limits = Limits::new(90, 10_000).unwrap();
    let mut worker = world.worker();
    let is_there = |world: &World, path: &str| {
        let there = world.fake.cloud().map();
        there.contains_key(Path::new(path))
    };
    let looks = |world: &mut World, worker: &mut Worker<Fake>| {
        let mut next = Next::Now;
        for _ in 0..6 {
            world.feed();
            next = worker.cycle().unwrap();
        }
        next
    };
    world.delete("f00");
    world.delete("f04");
    plain.forget_gone();
    assert_eq!(looks(&mut world, &mut worker), Next::Waits);
    assert!(is_there(&world, "f00") && !is_there(&world, "f04"));
    let now = *world.now.lock().unwrap();
    assert_eq!(worker.wakes, Some(now + 60));
    assert!(worker.view.issues.is_empty(), "nobody has to do anything");
    // Another one begins the minute again.
    *world.now.lock().unwrap() += 59;
    world.delete("f01");
    plain.forget_gone();
    assert_eq!(looks(&mut world, &mut worker), Next::Waits);
    *world.now.lock().unwrap() += 59;
    assert_eq!(looks(&mut world, &mut worker), Next::Waits);
    drop(worker);
    world.restart();
    let mut worker = world.worker();
    *world.now.lock().unwrap() += 1;
    assert_eq!(looks(&mut world, &mut worker), Next::Waits);
    assert!(is_there(&world, "f00") && is_there(&world, "f01"));
    *world.now.lock().unwrap() += 60;
    assert_eq!(looks(&mut world, &mut worker), Next::Rest);
    assert!(!is_there(&world, "f00") && !is_there(&world, "f01"));
    assert_eq!(worker.wakes, None);
    assert_eq!(world.fake.cloud().recycled.len(), 3, "all in the bin");
    world.check().unwrap();
    world.agree().unwrap();
}

/// A folder goes as a whole, so it waits for what is online only in it.
#[test]
fn a_folder_with_online_only_files_waits_for_them() {
    let (mut world, [outer, inner], worker) = folders(424);
    drop(worker);
    world.limits = Limits::new(90, 10_000).unwrap();
    let mut worker = world.worker();
    assert!(is_online(&world, "outer/inner/b"));
    world.delete("outer");
    world.plain().unwrap().forget_gone();
    for _ in 0..4 {
        cycle(&mut world, &mut worker);
    }
    let is_there = |world: &World, id: &String| world.fake.cloud().nodes.contains_key(id);
    assert!(is_there(&world, &outer) && is_there(&world, &inner));
    world.sync_with(&mut worker);
    assert!(!is_there(&world, &outer) && !is_there(&world, &inner));
    world.check().unwrap();
    world.agree().unwrap();
}

/// Windows takes the online-only files away one by one, and says until the last is gone that the folder is registered.
#[test]
fn files_that_go_before_the_registration_does_are_deleted_nowhere() {
    let (mut world, _, worker, plain) = explorer(425, 6, 4);
    drop(worker);
    world.limits = Limits::new(90, 10_000).unwrap();
    let mut worker = world.worker();
    let before = world.fake.cloud().map();
    for n in 0..4 {
        plain.takes_with_it(&world.path(&name(n)));
        for _ in 0..3 {
            *world.now.lock().unwrap() += 19;
            cycle(&mut world, &mut worker);
            assert_eq!(world.fake.cloud().map(), before, "{n}");
        }
    }
    plain.is_taken_back();
    *world.now.lock().unwrap() += 3600;
    world.feed();
    assert_eq!(worker.cycle(), Err(not_available()));
    assert_eq!(world.fake.cloud().map(), before);
    drop(worker);
    plain.is_shown_again();
    world.restart();
    let mut worker = world.sync();
    world.sync_with(&mut worker);
    assert_eq!(world.fake.cloud().map(), before);
    for n in 0..6 {
        assert_eq!(is_online(&world, &name(n)), n < 4, "{n}");
    }
    assert!(world.trashed().is_empty());
    world.agree().unwrap();
}

/// A program wrote to the file a moment ago, and may go on without anybody seeing it. It is not even read until it was quiet
/// for long enough, and nobody is told of a program that has it open.
#[test]
fn a_file_that_was_just_written_is_freed_later_and_not_read_until_then() {
    let (mut world, ids, mut worker, plain) = explorer(426, 4, 0);
    *plain.quiet.lock().unwrap() = Duration::from_secs(120);
    let (_, _, state) = look(&world, "f00");
    let written = state.mtime.sec();
    *world.now.lock().unwrap() = written + 10;
    wish(&world, &ids[0], Wish::Free);
    let before = plain.reads.load(Ordering::Relaxed);
    for _ in 0..4 {
        world.feed();
        assert_eq!(worker.cycle(), Ok(Next::Waits));
        assert_eq!(worker.wakes, Some(written + 121));
        *world.now.lock().unwrap() += 20;
    }
    assert_eq!(plain.reads.load(Ordering::Relaxed), before);
    assert!(worker.view.issues.is_empty());
    assert_eq!(wishes(&world), [(item_id(&ids[0]), Wish::Free)]);
    assert!(!is_online(&world, "f00"));
    world.sync_with(&mut worker);
    assert!(is_online(&world, "f00"));
    assert_eq!(wishes(&world), []);
    world.agree().unwrap();
}

/// A kept file is edited after the registration was lost, and cannot be sent for a while: until it is as on the drive Windows
/// knows nothing of it, and it has no pin. That is no word of the user's, neither then nor later.
#[test]
fn a_kept_file_that_was_edited_after_a_lost_registration_is_still_kept() {
    let (mut world, ids, mut worker, plain) = explorer(422, 6, 3);
    for id in &ids[4..6] {
        wish(&world, id, Wish::Keep);
    }
    world.sync_with(&mut worker);
    drop(worker);
    plain.is_taken_back();
    plain.is_shown_again();
    asya_drive_local::SyncRoot::leave_unfinished(&world.path("")).unwrap();
    let mine = world.write("f04");
    world.restart();
    world.fake.cloud().space = 0;
    let mut worker = world.worker();
    for _ in 0..6 {
        world.feed();
        let _full = worker.cycle();
    }
    assert_eq!(plain.pin_at(&world.path("f04")), None);
    assert_eq!(pin(&world, "f05"), Pin::Keep);
    let pinned = world.database.store().pin_of(world.root, &item_id(&ids[4]));
    assert_eq!(pinned.unwrap().unwrap().next, Some(Pin::None));
    world.fake.cloud().space = u64::MAX;
    *world.now.lock().unwrap() += 25 * 3600;
    world.sync_with(&mut worker);
    world.sync_with(&mut worker);
    assert_eq!(read_there(&world, "f04"), Some(mine));
    let kept = wishes(&world);
    assert_eq!(kept.len(), 2, "{kept:?}");
    assert!(ids[4..6].iter().all(|id| kept.contains(&keep(id))));
    for path in ["f04", "f05"] {
        assert_eq!(pin(&world, path), Pin::Keep, "{path}");
    }
    world.agree().unwrap();
}

/// One of each act, and of each word.
fn one_of_each() -> Scene {
    let (mut world, ids, worker, _) = explorer(416, 8, 4);
    drop(worker);
    world.limits = Limits::new(90, 10_000).unwrap();
    let (_, new) = world.put(ROOT, "new");
    let renewed = world.edit_there(&ids[0]);
    say(&world, "f01", Pin::Keep);
    let kept = world.edit_there(&ids[1]);
    delete_there(&world, &ids[2..3]);
    wish(&world, &ids[3], Wish::Keep);
    let shown = number(&world, "f03").unwrap();
    say(&world, "f04", Pin::Free);
    let freed = number(&world, "f04").unwrap();
    wish(&world, &ids[5], Wish::Free);
    let newer = world.edit_there(&ids[5]);
    let stays = number(&world, "f06").unwrap();
    let mine = world.write("f07");
    Scene {
        world,
        there: vec![
            ("new", new),
            ("f00", renewed),
            ("f01", kept),
            ("f03", shown),
            ("f04", freed),
            ("f05", newer),
            ("f06", stays),
            ("f07", mine),
        ],
        gone: vec!["f02"],
        here: vec![kept, shown, stays, mine],
        kept: vec![stays, mine],
        names: Some(8),
        gone_if_ended: Vec::new(),
    }
}

fn is_as_wanted(world: &World) {
    for path in ["new", "f00", "f04", "f05"] {
        let log = &world.user.borrow().log;
        assert!(is_online(world, path), "{path}: {log:#?}");
        assert_eq!(pin(world, path), Pin::None, "{path}");
    }
    for path in ["f01", "f03"] {
        assert!(!is_online(world, path), "{path}");
        assert_eq!(pin(world, path), Pin::Keep, "{path}");
    }
    let kept = wishes(world);
    assert_eq!(kept.len(), 2);
    assert!(kept.iter().all(|(_, wish)| *wish == Wish::Keep));
    let pins = world.database.store().pins(world.root).unwrap();
    assert!(pins.iter().all(|pinned| pinned.next.is_none()), "{pins:?}");
    assert!(world.trashed().is_empty());
    world.plain().unwrap().problem().unwrap();
}

#[test]
fn every_step_of_every_act_and_word_can_be_the_last_or_fail() {
    std::thread::scope(|scope| {
        for event in [
            Event::Crash,
            Event::Fails,
            Event::Refuses(by_system::DENIED),
            Event::Refuses(by_system::DISK_FULL),
            Event::Stop,
        ] {
            scope.spawn(move || {
                every_step_then(one_of_each, Hit::At(event), 40, is_as_wanted);
            });
        }
        for how in [StateStop::Crash, StateStop::DiskFull] {
            scope.spawn(move || {
                every_step_then(one_of_each, Hit::Database(how), 8, is_as_wanted);
            });
        }
    });
}
