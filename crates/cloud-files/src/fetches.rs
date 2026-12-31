//! The downloads that are under way: one for a file, however many wait for it.
//!
//! This part calls no Windows. Who waits is a [`Door`], and what Windows does there is in `windows/connection.rs`; the tests
//! have doors of their own.
//!
//! The locks, in the order in which they are taken: the one for what begins, the table's, a file's list of doors, its course. Nobody is called while
//! the table's is held, and no door while its list is. The course's is held while a piece is given to Windows, so that
//! **no piece of a download that was ended follows**: whoever ends one waits for the piece under way.

use std::{
    collections::{HashMap, HashSet},
    fmt, io,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{FetchFailed, Mark, pieces::pieces, spool::Spool};

/// How long a drive may say nothing before a download is given up (DESIGN §20.7).
pub(crate) const SILENCE: Duration = Duration::from_secs(60);

/// How often Windows is told that a download goes on. It gives up after a minute without.
pub(crate) const BEAT: Duration = Duration::from_secs(10);

/// Where the content of online-only files comes from, and what the database knows of them.
pub trait Contents: Send + Sync + 'static {
    /// Whether the database has this very file, and with this very mark, as online only. A mark that came from elsewhere
    /// must not put a content into a file.
    ///
    /// It answers from memory and waits for nothing.
    fn knows(&self, file: u64, mark: &Mark) -> bool;

    /// Calls `then` with what [`knows`](Self::knows) says, before a file is filled. It may do so later, from another thread,
    /// when the file is about to be known: its item is on its way out of the drive's trash. That has a limit well below the
    /// minute after which Windows gives up, and ends when it is not `is_wanted` any more. It returns at once; a `then` that is
    /// dropped is a `false`.
    fn when_known(
        &self,
        file: u64,
        mark: &Mark,
        is_wanted: Box<dyn Fn() -> bool + Send + Sync>,
        then: Box<dyn FnOnce(bool) + Send>,
    ) {
        let _ = is_wanted;
        then(self.knows(file, mark));
    }

    /// Brings what `wanted` names into `to`.
    ///
    /// It hands both to a task and returns: it is called on a thread of Windows'. The content's hash is checked here, before
    /// [`Filling::done`]. A `to` that is dropped has failed.
    ///
    /// A fetch may wait for its turn as long as it has to. The limit for a drive that says nothing counts from
    /// [`Filling::started`] or the first piece on.
    fn fetch(&self, wanted: Wanted, to: Filling);

    /// A program waited for a file, and that is over. Said once for each fetch, however many programs waited, after they
    /// were told and with no lock of this crate held. It is not said when nobody waited to the end, when only the engine
    /// did, or for programs that were refused because they only look.
    ///
    /// It is called where the fetch ended, which can be inside [`Filling::done`] or [`Filling::fail`], and may wait for
    /// the disk, but not for the network.
    fn opened(&self, wanted: &Wanted, came: Result<(), FetchFailed>) {
        let _ = (wanted, came);
    }
}

/// Free space that is left to other programs: a hundredth of the disk, at most this much. The same as for the engine's own
/// downloads (`crates/local/src/write.rs`).
const RESERVE: u64 = 1 << 30;

/// Whether a disk of `all` bytes with `free` ones takes `size` more and keeps its reserve.
pub(crate) fn fits(all: u64, free: u64, size: u64) -> bool {
    free >= size.saturating_add((all / 100).min(RESERVE))
}

/// How many bytes contents still take.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Needs {
    /// Where they wait until all of one is here.
    pub(crate) waiting: u64,
    /// In their files.
    pub(crate) staying: u64,
}

impl Needs {
    fn and(self, other: Self) -> Self {
        Self {
            waiting: self.waiting.saturating_add(other.waiting),
            staying: self.staying.saturating_add(other.staying),
        }
    }
}

/// Says whether there is room for so much.
pub(crate) type Room = Box<dyn Fn(Needs) -> bool + Send + Sync>;

/// Which content is wanted, and who wants it.
#[derive(Debug, Clone)]
pub struct Wanted {
    /// The file's number on its disk.
    pub file: u64,
    /// The item and its version.
    pub mark: Mark,
    /// Where the file is, from the top of its disk on, for a message to the user. Not to be opened.
    pub path: Option<PathBuf>,
    /// The name of the program that opened it first, when it could be told.
    pub program: Option<String>,
}

/// How far a download is.
#[derive(Debug, Clone)]
pub struct Progress {
    /// What is fetched.
    pub wanted: Wanted,
    /// How many of its bytes are here.
    pub written: u64,
    /// When it began.
    pub since: Instant,
}

/// Somebody who waits for a content.
pub(crate) trait Door: Send + Sync {
    /// Puts `piece` into the file from `at` on. All who wait for the file have it then.
    fn give(&self, at: u64, piece: &[u8]) -> Result<(), FetchFailed>;
    /// All of it is there.
    fn came(&self);
    /// It will not come.
    fn refuse(&self, why: FetchFailed);
    /// `written` bytes have come so far. It goes on also when that is what it was before.
    fn goes_on(&self, written: u64);
    /// It is a program that waits, not the engine.
    fn is_a_program(&self) -> bool;
}

/// What tells one question of Windows' from another.
pub(crate) type Question = (i64, i64);

struct Course {
    /// Nothing more is given to Windows for it.
    is_over: bool,
    /// When something was heard of the drive last. Not before the download had its turn.
    heard: Option<Instant>,
    on_stop: Option<Box<dyn FnOnce() + Send>>,
}

struct Fetch {
    wanted: Wanted,
    since: Instant,
    written: AtomicU64,
    /// How many of its bytes are in the file already.
    given: AtomicU64,
    /// There was room for it, and what it still needs of that is kept for it.
    has_room: AtomicBool,
    /// All of it is here and goes to Windows: the drive may be silent now.
    is_whole: AtomicBool,
    doors: Mutex<Vec<(Question, Arc<dyn Door>)>>,
    course: Mutex<Course>,
}

impl Fetch {
    fn doors(&self) -> Vec<Arc<dyn Door>> {
        let doors = held(&self.doors);
        doors.iter().map(|(_, door)| Arc::clone(door)).collect()
    }

    fn needs(&self) -> Needs {
        let size = self.wanted.mark.size();
        let left = |done: &AtomicU64| size.saturating_sub(done.load(Ordering::Relaxed));
        Needs {
            waiting: left(&self.written),
            staying: left(&self.given),
        }
    }
}

#[derive(Default)]
struct Table {
    under_way: HashMap<u64, Arc<Fetch>>,
    /// Questions of which it is not known yet whether there is a content for them.
    asked: HashSet<(u64, Question)>,
    /// Files that the engine has for itself.
    held: HashSet<u64>,
    /// Why the last download of a file failed, for whoever only gets a number from Windows.
    failed: HashMap<u64, FetchFailed>,
    is_ended: bool,
}

/// Somebody at a door before it is known whether the database knows the file. When this is dropped, he is told that nothing
/// comes.
struct Asking {
    fetches: Arc<Fetches>,
    wanted: Wanted,
    question: Question,
    door: Option<Arc<dyn Door>>,
}

impl Asking {
    /// The answer came.
    fn go_on(mut self, is_known: bool) {
        let Some(door) = self.door.take() else {
            return;
        };
        if is_known {
            (self.fetches).join(self.wanted.clone(), self.question, door);
        } else if self.takes_question() {
            // It was a moment ago, or never.
            self.fetches
                .refuses(&self.wanted, &*door, FetchFailed::Changed);
        } else {
            door.refuse(FetchFailed::Interrupted);
        }
    }

    /// Takes the question out of those that wait; whether it was still one.
    fn takes_question(&self) -> bool {
        let mut table = held(&self.fetches.table);
        table.asked.remove(&(self.wanted.file, self.question))
    }
}

impl Drop for Asking {
    fn drop(&mut self) {
        if let Some(door) = self.door.take() {
            self.takes_question();
            self.fetches
                .refuses(&self.wanted, &*door, FetchFailed::Stopped);
        }
    }
}

/// The downloads of one folder.
pub(crate) struct Fetches {
    contents: Arc<dyn Contents>,
    /// Where contents wait.
    spool: PathBuf,
    room: Room,
    /// Held while it is asked whether there is room for one: two that begin at once would each count on the same.
    beginning: Mutex<()>,
    table: Mutex<Table>,
    /// Rings when the end has come.
    bell: Condvar,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    // Nothing in here is left half changed by a panic.
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Fetches {
    pub(crate) fn new(contents: Arc<dyn Contents>, spool: PathBuf, room: Room) -> Arc<Self> {
        Arc::new(Self {
            contents,
            spool,
            room,
            beginning: Mutex::default(),
            table: Mutex::default(),
            bell: Condvar::new(),
        })
    }

    /// Somebody waits at `door` for a content. It joins the download of the same content, if there is one.
    pub(crate) fn ask(self: &Arc<Self>, wanted: Wanted, question: Question, door: Arc<dyn Door>) {
        let (file, mark) = (wanted.file, wanted.mark.clone());
        held(&self.table).asked.insert((file, question));
        let is_wanted = {
            let this = Arc::clone(self);
            Box::new(move || {
                let table = held(&this.table);
                !table.is_ended && table.asked.contains(&(file, question))
            })
        };
        let asking = Asking {
            fetches: Arc::clone(self),
            wanted,
            question,
            door: Some(door),
        };
        let then = Box::new(move |is_known| asking.go_on(is_known));
        self.contents.when_known(file, &mark, is_wanted, then);
    }

    /// The same, for a file that the database knows. The question becomes a door of a download at one stroke: whoever takes
    /// it back meanwhile finds one or the other.
    fn join(self: &Arc<Self>, wanted: Wanted, question: Question, door: Arc<dyn Door>) {
        let file = wanted.file;
        let mut table = held(&self.table);
        if !table.asked.remove(&(file, question)) {
            drop(table);
            // Windows takes nothing for him any more, and he hears of it all the same.
            door.refuse(FetchFailed::Interrupted);
            return;
        }
        if table.is_ended || table.held.contains(&file) {
            let why = if table.is_ended {
                FetchFailed::Stopped
            } else {
                FetchFailed::Changed
            };
            drop(table);
            self.refuses(&wanted, &*door, why);
            return;
        }
        let under_way = table.under_way.get(&file).cloned();
        if let Some(fetch) = &under_way
            && fetch.wanted.mark == wanted.mark
        {
            // It is in the table, so it has not ended, and who ends it looks at its doors after it took it out.
            held(&fetch.doors).push((question, door));
            return;
        }
        let fetch = Arc::new(Fetch {
            wanted: wanted.clone(),
            since: Instant::now(),
            written: AtomicU64::new(0),
            given: AtomicU64::new(0),
            has_room: AtomicBool::new(false),
            is_whole: AtomicBool::new(false),
            doors: Mutex::new(vec![(question, door)]),
            course: Mutex::new(Course {
                is_over: false,
                heard: None,
                on_stop: None,
            }),
        });
        table.failed.remove(&file);
        table.under_way.insert(file, Arc::clone(&fetch));
        drop(table);
        if let Some(earlier) = under_way {
            self.give_up(&earlier, FetchFailed::Changed);
        }
        let filling = Filling {
            spool: Spool::new(&self.spool),
            fetches: Arc::clone(self),
            fetch,
            is_ended: false,
        };
        self.contents.fetch(wanted, filling);
    }

    /// Tells somebody at once that nothing will come, and whoever tells the user.
    fn refuses(&self, wanted: &Wanted, door: &dyn Door, why: FetchFailed) {
        door.refuse(why);
        if door.is_a_program() {
            self.contents.opened(wanted, Err(why));
        }
    }

    /// Whoever asked `question` waits no more. When nobody does, the download ends.
    pub(crate) fn take_back(&self, file: u64, question: Question) {
        let mut table = held(&self.table);
        if table.asked.remove(&(file, question)) {
            return;
        }
        let Some(fetch) = table.under_way.get(&file).cloned() else {
            return;
        };
        let mut doors = held(&fetch.doors);
        doors.retain(|(asked, _)| *asked != question);
        // What is all here is given to Windows all the same: the user wanted it, and it is only a moment.
        if !doors.is_empty() || fetch.is_whole.load(Ordering::Relaxed) {
            return;
        }
        // Whoever comes from now on begins a new one, and is not told that nobody waits.
        table.under_way.remove(&file);
        drop(doors);
        drop(table);
        self.give_up(&fetch, FetchFailed::Interrupted);
    }

    /// Ends a download, if it has not ended. From when this returns nothing of it goes to Windows.
    fn give_up(&self, fetch: &Arc<Fetch>, why: FetchFailed) {
        let on_stop = {
            let mut course = held(&fetch.course);
            if course.is_over {
                return;
            }
            course.is_over = true;
            course.on_stop.take()
        };
        self.forget(fetch, Some(why));
        let doors = fetch.doors();
        for door in &doors {
            door.refuse(why);
        }
        if let Some(call) = on_stop {
            call();
        }
        if doors.iter().any(|door| door.is_a_program()) {
            self.contents.opened(&fetch.wanted, Err(why));
        }
    }

    /// Takes a download that is over out of the table: nobody joins it any more.
    fn forget(&self, fetch: &Arc<Fetch>, why: Option<FetchFailed>) {
        let mut table = held(&self.table);
        let file = fetch.wanted.file;
        let is_last = (table.under_way.get(&file)).is_some_and(|now| Arc::ptr_eq(now, fetch));
        if is_last {
            table.under_way.remove(&file);
            if let Some(why) = why {
                table.failed.insert(file, why);
            }
        }
    }

    /// Why the last download of `file` failed, asked once.
    pub(crate) fn why_failed(&self, file: u64) -> Option<FetchFailed> {
        held(&self.table).failed.remove(&file)
    }

    /// Whether `file` is being fetched.
    pub(crate) fn is_under_way(&self, file: u64) -> bool {
        held(&self.table).under_way.contains_key(&file)
    }

    /// From now on nobody gets the content of `file`, until [`let_go`](Self::let_go). `false` when somebody has it for himself
    /// already. A download under way ends.
    pub(crate) fn hold(&self, file: u64) -> bool {
        let mut table = held(&self.table);
        if !table.held.insert(file) {
            return false;
        }
        let under_way = table.under_way.get(&file).cloned();
        drop(table);
        if let Some(fetch) = under_way {
            self.give_up(&fetch, FetchFailed::Changed);
        }
        true
    }

    pub(crate) fn let_go(&self, file: u64) {
        held(&self.table).held.remove(&file);
    }

    fn all(&self) -> Vec<Arc<Fetch>> {
        held(&self.table).under_way.values().cloned().collect()
    }

    /// Whether there is room for `fetch` beside all that the others under way still need. Then it is kept for it.
    fn finds_room(&self, fetch: &Arc<Fetch>) -> bool {
        let _one_by_one = held(&self.beginning);
        let others = self.all().into_iter();
        let others = others
            .filter(|other| !Arc::ptr_eq(other, fetch) && other.has_room.load(Ordering::Relaxed));
        let needs = others.fold(fetch.needs(), |all, other| all.and(other.needs()));
        let has_room = (self.room)(needs);
        fetch.has_room.store(has_room, Ordering::Relaxed);
        has_room
    }

    pub(crate) fn progress(&self) -> Vec<Progress> {
        let all = self.all().into_iter();
        all.map(|fetch| Progress {
            wanted: fetch.wanted.clone(),
            written: fetch.written.load(Ordering::Relaxed),
            since: fetch.since,
        })
        .collect()
    }

    pub(crate) fn stop_item(&self, item: &str) {
        for fetch in self.all() {
            if fetch.wanted.mark.item() == item {
                self.give_up(&fetch, FetchFailed::Stopped);
            }
        }
    }

    pub(crate) fn stop_all(&self) {
        for fetch in self.all() {
            self.give_up(&fetch, FetchFailed::Stopped);
        }
    }

    /// Ends all of it, for good.
    pub(crate) fn end(&self) {
        held(&self.table).is_ended = true;
        self.bell.notify_all();
        self.stop_all();
    }

    /// Tells every door that its download goes on, and ends those of which nothing was heard for too long at `now`.
    pub(crate) fn beat(&self, now: Instant) {
        for fetch in self.all() {
            let heard = held(&fetch.course).heard;
            let is_silent = heard.is_some_and(|heard| now.duration_since(heard) >= SILENCE);
            if is_silent && !fetch.is_whole.load(Ordering::Relaxed) {
                self.give_up(&fetch, FetchFailed::Silent);
                continue;
            }
            let written = fetch.written.load(Ordering::Relaxed);
            for door in fetch.doors() {
                door.goes_on(written);
            }
        }
    }

    /// Beats until the end, on a thread of its own.
    pub(crate) fn keep_beating(&self) {
        let mut table = held(&self.table);
        while !table.is_ended {
            let (locked, waited) = self
                .bell
                .wait_timeout(table, BEAT)
                .unwrap_or_else(PoisonError::into_inner);
            drop(locked);
            if waited.timed_out() {
                self.beat(Instant::now());
            }
            table = held(&self.table);
        }
    }
}

/// Takes the content of one file, from its first byte to its last.
///
/// Dropping it without [`done`](Self::done) is a failure: nobody waits for ever.
pub struct Filling {
    spool: Spool,
    fetches: Arc<Fetches>,
    fetch: Arc<Fetch>,
    is_ended: bool,
}

impl fmt::Debug for Filling {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        (formatter.debug_struct("Filling"))
            .field("wanted", &self.fetch.wanted)
            .finish_non_exhaustive()
    }
}

/// What a full disk is, and any other trouble with it.
fn of_the_disk(error: &io::Error) -> FetchFailed {
    match error.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => FetchFailed::NoRoom,
        _ => FetchFailed::Disk,
    }
}

impl Filling {
    /// Says that this file has its turn and the drive was asked: from now on it may not be silent for too long. Said
    /// again whenever the drive answers without a content yet.
    ///
    /// At the first time it is asked whether there is room for the content, beside what the other fetches still need. If
    /// there is none the fetch ends with [`FetchFailed::NoRoom`] for those who wait, and is [stopped](Self::is_stopped).
    pub fn started(&self) {
        if self.is_stopped() {
            return;
        }
        // Asked without a lock of this fetch: the others are looked at for it.
        if !self.fetch.has_room.load(Ordering::Relaxed) && !self.fetches.finds_room(&self.fetch) {
            self.fetches.give_up(&self.fetch, FetchFailed::NoRoom);
            return;
        }
        let mut course = held(&self.fetch.course);
        if !course.is_over {
            course.heard = Some(Instant::now());
        }
    }

    /// Adds the next piece of the content.
    ///
    /// # Errors
    ///
    /// [`FetchFailed::Stopped`] when the content is no longer wanted; [`FetchFailed::Incomplete`] when it would become
    /// longer than the mark says; [`FetchFailed::NoRoom`] and [`FetchFailed::Disk`]. After an error the fetch should
    /// be ended, with [`fail`](Self::fail).
    pub fn write(&mut self, piece: &[u8]) -> Result<(), FetchFailed> {
        self.started();
        if self.is_stopped() {
            return Err(FetchFailed::Stopped);
        }
        let end = self.spool.written().saturating_add(piece.len() as u64);
        if end > self.fetch.wanted.mark.size() {
            return Err(FetchFailed::Incomplete);
        }
        self.spool
            .write(piece)
            .map_err(|error| of_the_disk(&error))?;
        self.fetch.written.store(end, Ordering::Relaxed);
        Ok(())
    }

    /// Begins with the first byte again, when a download has to be repeated.
    ///
    /// # Errors
    ///
    /// As [`write`](Self::write).
    pub fn restart(&mut self) -> Result<(), FetchFailed> {
        if self.is_stopped() {
            return Err(FetchFailed::Stopped);
        }
        self.spool.restart().map_err(|error| of_the_disk(&error))?;
        self.fetch.written.store(0, Ordering::Relaxed);
        Ok(())
    }

    /// Whether the content is no longer wanted: everybody who waited has gone, the file has changed, or the daemon
    /// stops.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        held(&self.fetch.course).is_over
    }

    /// Has `call` called when the content is no longer wanted, at once if that is so already. It takes the place of an
    /// earlier one, is not called after an ordinary end, and must not wait.
    pub fn on_stop(&self, call: impl FnOnce() + Send + 'static) {
        let mut course = held(&self.fetch.course);
        if course.is_over {
            drop(course);
            call();
        } else {
            let earlier = course.on_stop.replace(Box::new(call));
            drop(course);
            drop(earlier);
        }
    }

    /// The whole content was written and is the right one: only now Windows gets it, and with the last byte everybody who
    /// waited goes on. It waits for the disk.
    ///
    /// # Errors
    ///
    /// [`FetchFailed::Incomplete`] when bytes are missing, [`FetchFailed::Changed`] when the file stands for something
    /// else by now, [`FetchFailed::Stopped`], [`FetchFailed::NoRoom`], [`FetchFailed::Disk`]. The file is then online only
    /// as before.
    pub fn done(mut self) -> Result<(), FetchFailed> {
        self.is_ended = true;
        self.finish()
            .inspect_err(|why| self.fetches.give_up(&self.fetch, *why))
    }

    fn finish(&mut self) -> Result<(), FetchFailed> {
        let size = self.fetch.wanted.mark.size();
        if self.is_stopped() {
            return Err(FetchFailed::Stopped);
        }
        if self.spool.written() != size {
            return Err(FetchFailed::Incomplete);
        }
        self.fetch.is_whole.store(true, Ordering::Relaxed);
        // A program that goes meanwhile takes its question along, and Windows takes the rest with another's.
        let doors = self.fetch.doors();
        let mut doors = doors.iter();
        let mut door = doors.next().ok_or(FetchFailed::Interrupted)?;
        let mut buffer = Vec::new();
        // An empty content is told once as well.
        let empty = (size == 0).then_some((0, 0));
        for (at, length) in empty.into_iter().chain(pieces(size)) {
            buffer.resize(length, 0);
            self.spool
                .read(at, &mut buffer)
                .map_err(|error| of_the_disk(&error))?;
            loop {
                let course = held(&self.fetch.course);
                if course.is_over {
                    return Err(FetchFailed::Stopped);
                }
                let given = door.give(at, &buffer);
                drop(course);
                match given {
                    Ok(()) => {
                        let given = at.saturating_add(length as u64);
                        self.fetch.given.store(given, Ordering::Relaxed);
                        break;
                    }
                    Err(why) => door = doors.next().ok_or(why)?,
                }
            }
        }
        let on_stop = {
            let mut course = held(&self.fetch.course);
            // The last byte is there: whoever ended it in this moment ended nothing.
            course.is_over = true;
            course.on_stop.take()
        };
        drop(on_stop);
        self.fetches.forget(&self.fetch, None);
        let doors = self.fetch.doors();
        for door in &doors {
            door.came();
        }
        if doors.iter().any(|door| door.is_a_program()) {
            self.fetches.contents.opened(&self.fetch.wanted, Ok(()));
        }
        Ok(())
    }

    /// The content will not come.
    pub fn fail(mut self, why: FetchFailed) {
        self.is_ended = true;
        self.fetches.give_up(&self.fetch, why);
    }
}

impl Drop for Filling {
    fn drop(&mut self) {
        if !self.is_ended {
            self.fetches.give_up(&self.fetch, FetchFailed::Failed);
        }
    }
}

#[cfg(test)]
#[path = "fetches_tests.rs"]
mod tests;
