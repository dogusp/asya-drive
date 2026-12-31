#![allow(clippy::unwrap_used, reason = "tests")]
#![allow(clippy::cast_possible_truncation, reason = "a pattern of bytes")]

use std::{
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use super::*;
use crate::{Moment, pieces::PIECE};

type Opened = (u64, Option<String>, Result<(), FetchFailed>);

/// Hands out what is to be fetched, and knows every file whose number is below 100.
struct Given {
    to: Mutex<Sender<Filling>>,
    opened: Arc<Mutex<Vec<Opened>>>,
    later: Arc<Mutex<Vec<Later>>>,
}

/// Whether somebody waits for the answer, and where it goes.
type Later = (
    Box<dyn Fn() -> bool + Send + Sync>,
    Box<dyn FnOnce(bool) + Send>,
);

/// The files from this number on are about to be known.
const LATER: u64 = 1000;

impl Contents for Given {
    fn knows(&self, file: u64, _: &Mark) -> bool {
        file < 100
    }

    fn when_known(
        &self,
        file: u64,
        mark: &Mark,
        is_wanted: Box<dyn Fn() -> bool + Send + Sync>,
        then: Box<dyn FnOnce(bool) + Send>,
    ) {
        if file < LATER {
            then(self.knows(file, mark));
        } else {
            held(&self.later).push((is_wanted, then));
        }
    }

    fn fetch(&self, _: Wanted, to: Filling) {
        held(&self.to).send(to).unwrap();
    }

    fn opened(&self, wanted: &Wanted, came: Result<(), FetchFailed>) {
        held(&self.opened).push((wanted.file, wanted.program.clone(), came));
    }
}

/// What became of somebody who waited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    Came,
    Refused(FetchFailed),
}

/// Runs with where the piece begins.
type Before = Box<dyn FnMut(u64) + Send>;

/// One who waits, and the file he waits for.
#[derive(Default)]
struct Waits {
    file: Mutex<Vec<u8>>,
    told: Mutex<Vec<Told>>,
    beats: Mutex<Vec<u64>>,
    /// He has gone, and Windows takes nothing for him.
    is_gone: AtomicBool,
    /// It is the engine.
    is_the_engine: bool,
    /// Runs before a piece is taken.
    before: Mutex<Option<Before>>,
}

impl Door for Waits {
    fn give(&self, at: u64, piece: &[u8]) -> Result<(), FetchFailed> {
        if let Some(before) = held(&self.before).as_mut() {
            before(at);
        }
        if self.is_gone.load(Ordering::Relaxed) {
            return Err(FetchFailed::Stopped);
        }
        let mut file = held(&self.file);
        assert_eq!(file.len() as u64, at, "a piece out of order");
        file.extend_from_slice(piece);
        Ok(())
    }

    fn came(&self) {
        held(&self.told).push(Told::Came);
    }

    fn refuse(&self, why: FetchFailed) {
        held(&self.told).push(Told::Refused(why));
    }

    fn goes_on(&self, written: u64) {
        held(&self.beats).push(written);
    }

    fn is_a_program(&self) -> bool {
        !self.is_the_engine
    }
}

impl Waits {
    fn told(&self) -> Vec<Told> {
        held(&self.told).clone()
    }
}

struct Fixture {
    fetches: Arc<Fetches>,
    given: Receiver<Filling>,
    opened: Arc<Mutex<Vec<Opened>>>,
    later: Arc<Mutex<Vec<Later>>>,
    /// The most bytes there is room for, where contents wait and in their files.
    room: Arc<AtomicU64>,
    _spool: tempfile::TempDir,
}

fn fixture() -> Fixture {
    let (sender, given) = channel();
    let spool = tempfile::tempdir().unwrap();
    let (opened, room) = (Arc::default(), Arc::new(AtomicU64::new(u64::MAX)));
    let later: Arc<Mutex<Vec<Later>>> = Arc::default();
    let given_out = Given {
        to: Mutex::new(sender),
        opened: Arc::clone(&opened),
        later: Arc::clone(&later),
    };
    let most = Arc::clone(&room);
    let has_room = Box::new(move |needs: Needs| {
        needs.waiting.max(needs.staying) <= most.load(Ordering::Relaxed)
    });
    Fixture {
        fetches: Fetches::new(Arc::new(given_out), spool.path().to_owned(), has_room),
        given,
        opened,
        later,
        room,
        _spool: spool,
    }
}

fn wanted(file: u64, version: &str, size: usize) -> Wanted {
    let modified = Moment {
        seconds: 1,
        nanos: 0,
    };
    Wanted {
        file,
        mark: Mark::new(format!("item {file}"), version, size as u64, modified).unwrap(),
        path: None,
        program: None,
    }
}

impl Fixture {
    fn ask(&self, wanted: Wanted, question: i64) -> Arc<Waits> {
        let door = Arc::new(Waits::default());
        let asked = Arc::clone(&door) as Arc<dyn Door>;
        self.fetches.ask(wanted, (question, question), asked);
        door
    }

    fn ask_for_the_engine(&self, wanted: Wanted, question: i64) -> Arc<Waits> {
        let door = Arc::new(Waits {
            is_the_engine: true,
            ..Waits::default()
        });
        let asked = Arc::clone(&door) as Arc<dyn Door>;
        self.fetches.ask(wanted, (question, question), asked);
        door
    }

    fn opened(&self) -> Vec<Opened> {
        std::mem::take(&mut *held(&self.opened))
    }

    fn is_idle(&self) -> bool {
        self.fetches.all().is_empty()
    }
}

/// A content of which no two pages are the same.
fn content(size: usize) -> Vec<u8> {
    (0..size).map(|at| (at / 4096 + at) as u8).collect()
}

#[test]
fn nothing_goes_to_the_file_before_all_of_it_is_proven() {
    let fixture = fixture();
    let whole = content(2 * PIECE + 5);
    let door = fixture.ask(wanted(1, "one", whole.len()), 1);
    let mut filling = fixture.given.try_recv().unwrap();
    for piece in whole.chunks(100_000) {
        filling.write(piece).unwrap();
        assert!(held(&door.file).is_empty());
    }
    assert_eq!(door.told(), []);
    filling.done().unwrap();
    assert_eq!(*held(&door.file), whole);
    assert_eq!(door.told(), [Told::Came]);
    assert!(fixture.is_idle());
}

/// The item is on its way out of the drive's trash. Who gives up meanwhile begins no download, and nobody waits for ever.
#[test]
fn a_file_that_is_about_to_be_known_is_waited_for() {
    let fixture = fixture();
    let next = || held(&fixture.later).remove(0);
    let door = fixture.ask(wanted(LATER, "one", 3), 1);
    let (is_wanted, then) = next();
    assert!(is_wanted() && fixture.is_idle());
    assert_eq!(door.told(), []);
    then(true);
    let mut filling = fixture.given.try_recv().unwrap();
    filling.write(&[1; 3]).unwrap();
    filling.done().unwrap();
    assert_eq!(door.told(), [Told::Came]);

    let door = fixture.ask(wanted(LATER, "one", 3), 2);
    let (_, then) = next();
    then(false);
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Changed)]);

    let door = fixture.ask(wanted(LATER, "one", 3), 3);
    let other = fixture.ask(wanted(LATER, "one", 3), 4);
    let (is_wanted, then) = next();
    let (is_other_wanted, unanswered) = next();
    fixture.fetches.take_back(LATER, (3, 3));
    assert!(!is_wanted() && is_other_wanted());
    then(true);
    assert!(fixture.given.try_recv().is_err() && fixture.is_idle());
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Interrupted)]);
    drop(unanswered);
    assert_eq!(other.told(), [Told::Refused(FetchFailed::Stopped)]);

    // He goes in the very moment in which the answer is taken in: nothing is fetched for nobody.
    let door = Arc::new(Waits::default());
    let as_door: Arc<dyn Door> = door.clone();
    (fixture.fetches).join(wanted(LATER, "one", 3), (9, 9), as_door);
    assert!(fixture.given.try_recv().is_err() && fixture.is_idle());
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Interrupted)]);

    let door = fixture.ask(wanted(LATER, "one", 3), 5);
    let (is_wanted, then) = next();
    fixture.fetches.end();
    assert!(!is_wanted());
    then(true);
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Stopped)]);
}

#[test]
fn a_content_that_is_wrong_or_short_or_too_long_leaves_the_file_as_it_was() {
    let fixture = fixture();
    let door = fixture.ask(wanted(1, "one", 10), 1);
    let mut filling = fixture.given.try_recv().unwrap();
    filling.write(&[1; 9]).unwrap();
    assert_eq!(filling.done(), Err(FetchFailed::Incomplete));
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Incomplete)]);

    let door = fixture.ask(wanted(1, "one", 10), 2);
    let mut filling = fixture.given.try_recv().unwrap();
    assert_eq!(filling.write(&[1; 11]), Err(FetchFailed::Incomplete));
    // The hash is wrong.
    filling.fail(FetchFailed::Failed);
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Failed)]);
    assert_eq!(fixture.fetches.why_failed(1), Some(FetchFailed::Failed));
    assert_eq!(fixture.fetches.why_failed(1), None);

    let door = fixture.ask(wanted(1, "one", 10), 3);
    drop(fixture.given.try_recv().unwrap());
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Failed)]);
    assert!(held(&door.file).is_empty());
    assert!(fixture.is_idle());
}

#[test]
fn some_of_the_disk_is_left_to_others() {
    let (small, large) = (100 << 20, 10 << 40);
    assert!(fits(small, 2 << 20, 1 << 20));
    assert!(!fits(small, 2 << 20, (1 << 20) + 1));
    assert!(fits(large, (1 << 30) + 5, 5));
    assert!(!fits(large, (1 << 30) + 5, 6));
    assert!(!fits(large, large, u64::MAX));
}

#[test]
fn what_has_no_room_is_not_begun() {
    let fixture = fixture();
    fixture.room.store(9, Ordering::Relaxed);
    for says_so in [true, false] {
        let door = fixture.ask(wanted(1, "one", 10), 1);
        let mut filling = fixture.given.try_recv().unwrap();
        if says_so {
            filling.started();
            assert!(filling.is_stopped());
        }
        assert_eq!(filling.write(b"x"), Err(FetchFailed::Stopped));
        filling.fail(FetchFailed::Stopped);
        assert_eq!(door.told(), [Told::Refused(FetchFailed::NoRoom)]);
        assert_eq!(fixture.opened(), [(1, None, Err(FetchFailed::NoRoom))]);
        assert!(fixture.is_idle());
    }
    // One that has its room keeps it: what it takes itself is not asked for again.
    let door = fixture.ask(wanted(1, "one", 9), 1);
    let mut filling = fixture.given.try_recv().unwrap();
    filling.started();
    fixture.room.store(0, Ordering::Relaxed);
    filling.write(&[1; 9]).unwrap();
    filling.done().unwrap();
    assert_eq!(door.told(), [Told::Came]);
}

/// What is free is not free for each of them.
#[test]
fn what_the_others_still_need_is_no_room() {
    let fixture = fixture();
    fixture.room.store(20, Ordering::Relaxed);
    let begin = |file, size| {
        let door = fixture.ask(wanted(file, "one", size), 1);
        (door, fixture.given.try_recv().unwrap())
    };
    let (first, mut filling) = begin(1, 10);
    // One that waits for its turn needs nothing yet.
    let (_waits, later) = begin(2, 1000);
    filling.started();
    filling.write(&[1; 4]).unwrap();
    // Where they wait there would be room for it: the first has come in part. In the files there is none.
    let (door, large) = begin(3, 11);
    large.started();
    assert!(large.is_stopped());
    assert_eq!(door.told(), [Told::Refused(FetchFailed::NoRoom)]);
    let (_door, fits) = begin(4, 10);
    fits.started();
    assert!(!fits.is_stopped());
    // One that ended, either way, needs nothing any more.
    fits.fail(FetchFailed::Failed);
    filling.write(&[1; 6]).unwrap();
    filling.done().unwrap();
    assert_eq!(first.told(), [Told::Came]);
    let (_door, all) = begin(5, 20);
    all.started();
    assert!(!all.is_stopped());
    later.started();
    assert!(later.is_stopped());
}

#[test]
fn the_user_hears_of_what_a_program_waited_for_and_of_nothing_else() {
    let fixture = fixture();
    let by_a_program = |file, size| Wanted {
        program: Some("Word.exe".to_owned()),
        ..wanted(file, "one", size)
    };
    let name = || Some("Word.exe".to_owned());
    let _first = fixture.ask(by_a_program(1, 0), 1);
    let _second = fixture.ask(wanted(1, "one", 0), 2);
    fixture.given.try_recv().unwrap().done().unwrap();
    assert_eq!(fixture.opened(), [(1, name(), Ok(()))], "once");
    let _door = fixture.ask(by_a_program(1, 4), 1);
    (fixture.given.try_recv().unwrap()).fail(FetchFailed::Offline);
    let failed = |why| [(1, name(), Err(why))];
    assert_eq!(fixture.opened(), failed(FetchFailed::Offline));
    // It went by itself.
    let _door = fixture.ask(by_a_program(1, 4), 1);
    fixture.fetches.take_back(1, (1, 1));
    drop(fixture.given.try_recv().unwrap());
    assert_eq!(fixture.opened(), []);
    // One nobody knows.
    let _door = fixture.ask(by_a_program(200, 4), 1);
    let unknown = (200, name(), Err(FetchFailed::Changed));
    assert_eq!(fixture.opened(), [unknown]);
    // What only the engine wanted, and what a program joined.
    let _engine = fixture.ask_for_the_engine(wanted(1, "one", 4), 1);
    (fixture.given.try_recv().unwrap()).fail(FetchFailed::Offline);
    assert_eq!(fixture.opened(), []);
    let _engine = fixture.ask_for_the_engine(wanted(1, "one", 4), 1);
    let _door = fixture.ask(by_a_program(1, 4), 2);
    (fixture.given.try_recv().unwrap()).fail(FetchFailed::Offline);
    assert_eq!(fixture.opened().len(), 1);
}

#[test]
fn a_download_that_begins_again_gives_only_what_came_last() {
    let fixture = fixture();
    let door = fixture.ask(wanted(1, "one", 4), 1);
    let mut filling = fixture.given.try_recv().unwrap();
    filling.write(b"old").unwrap();
    filling.restart().unwrap();
    filling.write(b"new!").unwrap();
    filling.done().unwrap();
    assert_eq!(*held(&door.file), b"new!");
}

#[test]
fn an_empty_content_is_told_as_well() {
    let fixture = fixture();
    let door = fixture.ask(wanted(1, "one", 0), 1);
    let gives = Arc::new(AtomicU64::new(0));
    let seen = Arc::clone(&gives);
    *held(&door.before) = Some(Box::new(move |_| {
        seen.fetch_add(1, Ordering::Relaxed);
    }));
    fixture.given.try_recv().unwrap().done().unwrap();
    assert_eq!(gives.load(Ordering::Relaxed), 1);
    assert_eq!(door.told(), [Told::Came]);
}

#[test]
fn two_programs_wait_for_one_download_and_one_may_go() {
    let fixture = fixture();
    let first = fixture.ask(wanted(1, "one", 4), 1);
    let second = fixture.ask(wanted(1, "one", 4), 2);
    let mut filling = fixture.given.try_recv().unwrap();
    assert!(fixture.given.try_recv().is_err(), "it was asked for twice");
    fixture.fetches.take_back(1, (1, 1));
    assert!(!filling.is_stopped());
    filling.write(b"here").unwrap();
    filling.done().unwrap();
    assert_eq!(*held(&second.file), b"here");
    assert_eq!(second.told(), [Told::Came]);
    assert!(first.told().is_empty() && held(&first.file).is_empty());
}

#[test]
fn a_program_that_goes_in_the_last_moment_takes_nothing_from_the_other() {
    let fixture = fixture();
    let whole = content(3 * PIECE);
    let first = fixture.ask(wanted(1, "one", whole.len()), 1);
    let second = fixture.ask(wanted(1, "one", whole.len()), 2);
    let mut filling = fixture.given.try_recv().unwrap();
    filling.write(&whole).unwrap();
    // The file is one: what was given through the first door is in it.
    let (gone, other) = (Arc::clone(&first), Arc::clone(&second));
    *held(&first.before) = Some(Box::new(move |at| {
        if at == PIECE as u64 {
            *held(&other.file) = held(&gone.file).clone();
            gone.is_gone.store(true, Ordering::Relaxed);
        }
    }));
    filling.done().unwrap();
    assert_eq!(*held(&second.file), whole);
    // The test's doors know each other.
    *held(&first.before) = None;
}

#[test]
fn when_nobody_waits_the_drive_is_left_alone() {
    let fixture = fixture();
    let door = fixture.ask(wanted(1, "one", 4), 1);
    let mut filling = fixture.given.try_recv().unwrap();
    let (sender, stopped) = channel();
    filling.on_stop(move || sender.send(()).unwrap());
    // Another file's question, and one nobody asked.
    fixture.fetches.take_back(2, (1, 1));
    fixture.fetches.take_back(1, (9, 9));
    assert!(!filling.is_stopped());
    fixture.fetches.take_back(1, (1, 1));
    stopped.try_recv().unwrap();
    assert!(filling.is_stopped());
    assert_eq!(filling.write(b"here"), Err(FetchFailed::Stopped));
    assert_eq!(filling.restart(), Err(FetchFailed::Stopped));
    let (sender, stopped) = channel();
    filling.on_stop(move || sender.send(()).unwrap());
    stopped.try_recv().unwrap();
    assert_eq!(filling.done(), Err(FetchFailed::Stopped));
    assert!(door.told().is_empty(), "nobody is there");
    // Who comes now begins a new one.
    let door = fixture.ask(wanted(1, "one", 4), 2);
    let mut filling = fixture.given.try_recv().unwrap();
    filling.write(b"here").unwrap();
    filling.done().unwrap();
    assert_eq!(door.told(), [Told::Came]);
}

#[test]
fn a_mark_the_database_does_not_know_brings_nothing() {
    let fixture = fixture();
    let door = fixture.ask(wanted(100, "one", 4), 1);
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Changed)]);
    assert!(fixture.given.try_recv().is_err());
}

#[test]
fn another_version_ends_the_download_of_the_older() {
    let fixture = fixture();
    let old = fixture.ask(wanted(1, "one", 4), 1);
    let mut stale = fixture.given.try_recv().unwrap();
    stale.write(b"old!").unwrap();
    let new = fixture.ask(wanted(1, "two", 4), 2);
    let mut filling = fixture.given.try_recv().unwrap();
    assert_eq!(old.told(), [Told::Refused(FetchFailed::Changed)]);
    assert_eq!(stale.done(), Err(FetchFailed::Stopped));
    // The older one's end leaves the newer one alone.
    assert!(fixture.fetches.is_under_way(1));
    filling.write(b"new!").unwrap();
    filling.done().unwrap();
    assert_eq!(*held(&new.file), b"new!");
    assert!(held(&old.file).is_empty());
}

#[test]
fn a_held_file_gets_no_content_and_no_piece_follows() {
    let fixture = fixture();
    let whole = content(3 * PIECE);
    let door = fixture.ask(wanted(1, "one", whole.len()), 1);
    let mut filling = fixture.given.try_recv().unwrap();
    filling.write(&whole).unwrap();
    let (sender, reached) = channel();
    let (go, wait) = channel::<()>();
    *held(&door.before) = Some(Box::new(move |at| {
        if at == PIECE as u64 {
            sender.send(()).unwrap();
            // The holder comes in the middle of this piece.
            wait.recv().unwrap();
        }
    }));
    let done = thread::spawn(move || filling.done());
    reached.recv().unwrap();
    let fetches = Arc::clone(&fixture.fetches);
    let holds = thread::spawn(move || fetches.hold(1));
    go.send(()).unwrap();
    assert!(holds.join().unwrap());
    let then = held(&door.file).len();
    let ended = done.join().unwrap();
    // The holder may have come after the last piece; then all of it is there.
    assert_eq!(held(&door.file).len(), then, "a piece followed");
    assert_eq!(ended.is_ok(), then == whole.len());

    assert!(!fixture.fetches.hold(1), "it was held twice");
    let refused = fixture.ask(wanted(1, "one", 4), 2);
    assert_eq!(refused.told(), [Told::Refused(FetchFailed::Changed)]);
    fixture.fetches.let_go(1);
    fixture.ask(wanted(1, "one", 4), 3);
    assert!(fixture.given.try_recv().is_ok());
}

#[test]
fn a_drive_that_says_nothing_is_given_up_and_a_queue_is_not() {
    let fixture = fixture();
    let door = fixture.ask(wanted(1, "one", 4), 1);
    let filling = fixture.given.try_recv().unwrap();
    let later = Instant::now() + SILENCE * 3;
    fixture.fetches.beat(later);
    assert!(!filling.is_stopped(), "it only waits for its turn");
    assert_eq!(*held(&door.beats), [0]);
    filling.started();
    fixture.fetches.beat(Instant::now());
    assert!(!filling.is_stopped());
    fixture.fetches.beat(later);
    assert_eq!(door.told(), [Told::Refused(FetchFailed::Silent)]);
    assert_eq!(fixture.fetches.why_failed(1), Some(FetchFailed::Silent));
}

#[test]
fn what_is_under_way_is_told_and_can_be_stopped() {
    let fixture = fixture();
    let one = fixture.ask(wanted(1, "one", 4), 1);
    let two = fixture.ask(wanted(2, "one", 4), 2);
    let mut filling = fixture.given.try_recv().unwrap();
    let _other = fixture.given.try_recv().unwrap();
    filling.write(b"abc").unwrap();
    let told = fixture.fetches.progress();
    let first = told.iter().find(|told| told.wanted.file == 1).unwrap();
    assert_eq!((told.len(), first.written), (2, 3));
    fixture.fetches.stop_item("item 1");
    assert_eq!(one.told(), [Told::Refused(FetchFailed::Stopped)]);
    assert_eq!(two.told(), []);
    fixture.fetches.stop_all();
    assert_eq!(two.told(), [Told::Refused(FetchFailed::Stopped)]);
    // New ones may begin, but not after the end.
    let three = fixture.ask(wanted(3, "one", 4), 3);
    assert_eq!(three.told(), []);
    let beating = {
        let fetches = Arc::clone(&fixture.fetches);
        thread::spawn(move || fetches.keep_beating())
    };
    fixture.fetches.end();
    beating.join().unwrap();
    assert_eq!(three.told(), [Told::Refused(FetchFailed::Stopped)]);
    let four = fixture.ask(wanted(4, "one", 4), 4);
    assert_eq!(four.told(), [Told::Refused(FetchFailed::Stopped)]);
}
