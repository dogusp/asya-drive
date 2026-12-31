//! Who uses a file at the moment, and the fetches that are under way.
//!
//! Everything that changes a mark goes through the file's [`Slot`], so that no two of them meet:
//!
//! - **Programs** enter with a [`Pass`] before they open a file, cut it or change its time, and keep it as long as they have
//!   the file open.
//! - **A fetch** is there once for a file, with everybody who waits for it. The content goes straight into the
//!   marked file. `Course::over` is set under the lock that every write takes, before anybody else touches the file,
//!   so no byte of an ended fetch can follow.
//! - **A cut** to nothing ends the fetch first, and none begins before it is done.
//! - **The engine** holds a file ([`Fetches::hold`]) only while no program has a pass. Who comes meanwhile waits at the
//!   door, without a thread.
//!
//! The table's lock is never held while the disk works, so a slow file holds nobody else up; a course's lock is. Neither is
//! taken while the other is held, and nobody is called while one is.

use std::{
    collections::HashMap,
    fmt,
    fs::File,
    io,
    os::unix::fs::FileExt as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use rustix::{
    fs::{FallocateFlags, Mode, OFlags},
    io::Errno,
};

use crate::{
    Contents, FetchFailed, FileId, Mark, Marked, State, Told, Wanted, mark,
    pool::Pool,
    sys::{Stat, although_read_only, held, itself},
};

/// How long a drive may say nothing before a fetch is given up (DESIGN §20.7).
pub(crate) const SILENCE: Duration = Duration::from_secs(60);

/// How long a fetch goes on that nobody waits for any more. A program that a signal took out of its `open` mostly asks
/// again at once, and would otherwise begin from nothing each time.
pub(crate) const UNWANTED: Duration = Duration::from_secs(5);

/// What is called when the content is there, or will not come.
pub(crate) type Then = Box<dyn FnOnce(Result<(), FetchFailed>) + Send>;

/// What is called when a program may go on with a file.
pub(crate) type Enter = Box<dyn FnOnce(Result<Pass, FetchFailed>) + Send>;

/// Who asks for a file's content.
#[derive(Debug, Default)]
pub(crate) struct Asker {
    /// The kernel's number of the question, by which it is taken back.
    pub(crate) request: Option<u64>,
    pub(crate) path: Option<PathBuf>,
    pub(crate) program: Option<String>,
}

/// How far a fetch is.
#[derive(Debug, Clone)]
pub struct Progress {
    /// What is fetched.
    pub wanted: Wanted,
    /// How many of its bytes are here.
    pub written: u64,
    /// When it began.
    pub since: Instant,
}

struct Waiter {
    /// `None` when it is the engine and no program.
    request: Option<u64>,
    path: Option<PathBuf>,
    program: Option<String>,
    then: Then,
}

/// Where a fetch is.
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own, not a step of one state"
)]
struct Course {
    /// Nothing more is written to the file for it.
    over: bool,
    /// Everything came and goes to the disk, which may take longer than a drive may be silent.
    whole: bool,
    /// The marked file as somebody opened it, until there is room in it.
    marked: Option<File>,
    /// The same file for the content.
    file: Option<Arc<File>>,
    /// There is room for the whole content.
    roomy: bool,
    /// When something was heard of the drive last. Not before the fetch had its turn.
    heard: Option<Instant>,
    watched: bool,
    on_stop: Option<Box<dyn FnOnce() + Send>>,
}

impl Course {
    /// What the marked file is now.
    fn look(&self) -> Result<(Marked, Stat), FetchFailed> {
        let disk = |problem: io::Error| {
            tracing::warn!(error = %problem, "an online-only file can't be read or filled");
            FetchFailed::Disk
        };
        if self.over {
            return Err(FetchFailed::Changed);
        }
        let marked = self.marked.as_ref().ok_or(FetchFailed::Failed)?;
        let stat = Stat::of(marked).map_err(|problem| disk(problem.into()))?;
        Ok((mark::read(marked).map_err(disk)?, stat))
    }
}

struct Fetch {
    inode: u64,
    path: Option<PathBuf>,
    program: Option<String>,
    since: Instant,
    /// Known once the mark was read.
    wanted: OnceLock<Wanted>,
    written: AtomicU64,
    course: Mutex<Course>,
}

struct AtDoor {
    request: Option<u64>,
    then: Enter,
}

/// What happens with one file.
#[derive(Default)]
struct Slot {
    /// How many have a pass.
    inside: usize,
    /// The engine has it for itself.
    held: bool,
    door: Vec<AtDoor>,
    /// It is being cut to nothing.
    cutting: bool,
    fetch: Option<Arc<Fetch>>,
    /// Those who wait for the fetch.
    waiting: Vec<Waiter>,
}

#[derive(Default)]
struct Table {
    slots: HashMap<u64, Slot>,
    /// None begins until [`Fetches::resume`]: the mount is being taken away.
    stopped: bool,
    /// The mount is over, and nothing changes that.
    finished: bool,
}

impl Table {
    /// Whether nothing may be fetched, or cut that is online only.
    fn is_closed(&self) -> bool {
        self.stopped || self.finished
    }

    /// Forgets a file with which nothing happens.
    fn tidy(&mut self, inode: u64) {
        let unused = self.slots.get(&inode).is_some_and(|slot| {
            slot.inside == 0
                && !slot.held
                && !slot.cutting
                && slot.door.is_empty()
                && slot.fetch.is_none()
        });
        if unused {
            self.slots.remove(&inode);
        }
    }

    fn has(&self, fetch: &Arc<Fetch>) -> bool {
        let slot = self.slots.get(&fetch.inode);
        let found = slot.and_then(|slot| slot.fetch.as_ref());
        found.is_some_and(|found| Arc::ptr_eq(found, fetch))
    }
}

pub(crate) struct Fetches {
    contents: Arc<dyn Contents>,
    pub(crate) pool: Arc<Pool>,
    table: Mutex<Table>,
    /// Told when a cut or a fetch is done.
    news: Condvar,
    silence: Duration,
    unwanted: Duration,
}

/// Says that a program uses a file. The engine cannot hold it before this is dropped.
pub(crate) struct Pass {
    fetches: Arc<Fetches>,
    inode: u64,
}

impl Drop for Pass {
    fn drop(&mut self) {
        let mut table = held(&self.fetches.table);
        if let Some(slot) = table.slots.get_mut(&self.inode) {
            slot.inside = slot.inside.saturating_sub(1);
        }
        table.tidy(self.inode);
    }
}

impl Fetches {
    pub(crate) fn new(
        contents: Arc<dyn Contents>,
        pool: Arc<Pool>,
        silence: Duration,
        unwanted: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            contents,
            pool,
            table: Mutex::default(),
            news: Condvar::new(),
            silence,
            unwanted,
        })
    }

    /// Calls `then` with a pass for the file, at once unless the engine holds it.
    pub(crate) fn enter(self: &Arc<Self>, inode: u64, request: Option<u64>, then: Enter) {
        let mut table = held(&self.table);
        let slot = table.slots.entry(inode).or_default();
        if slot.held {
            slot.door.push(AtDoor { request, then });
            return;
        }
        slot.inside += 1;
        drop(table);
        then(Ok(self.pass(inode)));
    }

    /// For one who was counted already.
    fn pass(self: &Arc<Self>, inode: u64) -> Pass {
        Pass {
            fetches: Arc::clone(self),
            inode,
        }
    }

    /// Keeps every program away from the file until [`release`](Self::release). `false` when one uses it. A fetch that
    /// is under way is ended for it, or is a use too.
    pub(crate) fn hold(self: &Arc<Self>, inode: u64, ends_fetch: bool) -> bool {
        let mut table = held(&self.table);
        let slot = table.slots.entry(inode).or_default();
        let used = match &slot.fetch {
            Some(_) => !ends_fetch,
            None => slot.inside > 0,
        };
        if slot.held || slot.cutting || used {
            table.tidy(inode);
            return false;
        }
        slot.held = true;
        let fetch = slot.fetch.clone();
        drop(table);
        let Some(fetch) = fetch else {
            return true;
        };
        self.give_up(&fetch, FetchFailed::Changed);
        self.wait_until_gone(&fetch);
        // Those who waited for it have dropped their passes, unless one came to use the file otherwise.
        let table = held(&self.table);
        let used = (table.slots.get(&inode)).is_some_and(|slot| slot.inside > 0);
        drop(table);
        if used {
            self.release(inode);
        }
        !used
    }

    /// Whether the engine has the file for itself. A fetch that ends with [`FetchFailed::Changed`] meanwhile was ended for
    /// that, and who waited for it comes in again.
    pub(crate) fn is_held(&self, inode: u64) -> bool {
        (held(&self.table).slots.get(&inode)).is_some_and(|slot| slot.held)
    }

    /// Ends the hold and lets in who waits.
    pub(crate) fn release(self: &Arc<Self>, inode: u64) {
        let mut table = held(&self.table);
        let mut door = Vec::new();
        if let Some(slot) = table.slots.get_mut(&inode) {
            slot.held = false;
            door = std::mem::take(&mut slot.door);
            slot.inside += door.len();
        }
        table.tidy(inode);
        drop(table);
        for AtDoor { then, .. } in door {
            let pass = self.pass(inode);
            // Not on the engine's own thread.
            self.pool.run(move || then(Ok(pass)));
        }
    }

    /// Calls `then` once `file` has its content. The caller has a pass for the file, which `then` keeps.
    pub(crate) fn ensure(self: &Arc<Self>, inode: u64, file: &File, asker: Asker, then: Then) {
        let marked = match file.try_clone() {
            Ok(marked) => marked,
            Err(problem) => {
                tracing::warn!(error = %problem, "a file can't be fetched");
                return then(Err(FetchFailed::Disk));
            }
        };
        let waiter = Waiter {
            request: asker.request,
            path: asker.path.clone(),
            program: asker.program.clone(),
            then,
        };
        let mut table = held(&self.table);
        if table.is_closed() {
            drop(table);
            return (waiter.then)(Err(FetchFailed::Stopped));
        }
        let slot = table.slots.entry(inode).or_default();
        // Also for a fetch that has just ended: who is in here when it leaves the slot is told.
        slot.waiting.push(waiter);
        if slot.fetch.is_some() {
            return;
        }
        let fetch = Arc::new(Fetch {
            inode,
            path: asker.path,
            program: asker.program,
            since: Instant::now(),
            wanted: OnceLock::new(),
            written: AtomicU64::new(0),
            course: Mutex::new(Course {
                over: false,
                whole: false,
                marked: Some(marked),
                file: None,
                roomy: false,
                heard: None,
                watched: false,
                on_stop: None,
            }),
        });
        slot.fetch = Some(Arc::clone(&fetch));
        drop(table);
        let begins = Beginning {
            fetches: Arc::clone(self),
            fetch: Some(fetch),
        };
        self.pool.run(move || begins.begin());
    }

    /// Looks at the mark. `None` for a file that has its content.
    fn look_at(&self, fetch: &Arc<Fetch>) -> Result<Option<(FileId, Mark)>, FetchFailed> {
        let mut table = held(&self.table);
        while table.has(fetch)
            && table
                .slots
                .get(&fetch.inode)
                .is_some_and(|slot| slot.cutting)
        {
            table = self.wait(table);
        }
        drop(table);
        let mut course = held(&fetch.course);
        match course.look()? {
            (Marked::OnlineOnly(mark), stat) => Ok(Some((stat.id(), mark))),
            (Marked::Damaged, _) => Err(FetchFailed::Failed),
            (Marked::No, _) => {
                course.over = true;
                course.marked = None;
                Ok(None)
            }
        }
    }

    /// Opens the file for its content, of which it was asked whether the database knows this `mark` of it.
    fn prepare(fetch: &Fetch, mark: Mark, is_known: bool) -> Result<Wanted, FetchFailed> {
        let mut course = held(&fetch.course);
        // It may have waited for that answer.
        if course.over {
            return Err(FetchFailed::Changed);
        }
        if !is_known {
            tracing::warn!("a file has a mark that is not known; it is left as it is");
            return Err(FetchFailed::Failed);
        }
        if course.look()?.0 != Marked::OnlineOnly(mark.clone()) {
            return Err(FetchFailed::Changed);
        }
        if let Some(marked) = course.marked.take() {
            course.file = Some(Arc::new(Self::to_fill(&marked)?));
        }
        let wanted = Wanted {
            mark,
            path: fetch.path.clone(),
            program: fetch.program.clone(),
        };
        // Only this sets it, once.
        let _ = fetch.wanted.set(wanted.clone());
        Ok(wanted)
    }

    fn to_fill(marked: &File) -> Result<File, FetchFailed> {
        let open = || -> rustix::io::Result<File> {
            let way = itself(marked);
            // Never waiting: another program may hold the file at this moment.
            let how = OFlags::RDWR | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
            let file = although_read_only(marked, || {
                rustix::fs::open(way.as_str(), how, Mode::empty())
            })?;
            // What an earlier fetch left when the power went.
            rustix::fs::ftruncate(&file, 0)?;
            Ok(File::from(file))
        };
        open().map_err(no_content)
    }

    /// Takes the room for the whole content, once. Not before the fetch has its turn: a hundred files that wait would
    /// hold the disk full for the ones that are being fetched.
    fn make_room(fetch: &Fetch, course: &mut Course) -> Result<(), FetchFailed> {
        let (false, Some(file), Some(wanted)) = (course.roomy, &course.file, fetch.wanted.get())
        else {
            return Ok(());
        };
        let size = wanted.mark.size();
        if size > 0 {
            let disk = rustix::fs::fstatvfs(file).map_err(no_content)?;
            let bytes = |blocks: u64| blocks.saturating_mul(disk.f_frsize);
            if !fits(bytes(disk.f_blocks), bytes(disk.f_bavail), size) {
                return Err(no_content(Errno::NOSPC));
            }
            let given = rustix::fs::fallocate(file, FallocateFlags::KEEP_SIZE, 0, size);
            // Any other error: not every file system can do it, and the writes will tell.
            if let Err(problem @ (Errno::NOSPC | Errno::DQUOT | Errno::FBIG)) = given {
                // Some file systems keep what they had already given.
                rustix::fs::ftruncate(file, 0).map_err(no_content)?;
                return Err(no_content(problem));
            }
        }
        course.roomy = true;
        Ok(())
    }

    fn wait<'a>(&self, table: MutexGuard<'a, Table>) -> MutexGuard<'a, Table> {
        self.news
            .wait(table)
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_until_gone(&self, fetch: &Arc<Fetch>) {
        let mut table = held(&self.table);
        while table.has(fetch) {
            table = self.wait(table);
        }
    }

    fn give_up(&self, fetch: &Arc<Fetch>, why: FetchFailed) {
        self.give_up_if(fetch, why, |_| true);
    }

    fn give_up_if(
        &self,
        fetch: &Arc<Fetch>,
        why: FetchFailed,
        really: impl FnOnce(&Course) -> bool,
    ) {
        let mut course = held(&fetch.course);
        if course.over || !really(&course) {
            return;
        }
        course.over = true;
        let marked = course.marked.take();
        // Only what this fetch has written, or cleared before it.
        if let Some(file) = course.file.take()
            && let Err(problem) = mark::clear(&file)
        {
            // It still has its mark, so it is only space.
            tracing::warn!(error = %problem, "what an ended fetch left can't be taken away");
        }
        let on_stop = course.on_stop.take();
        drop(course);
        drop(marked);
        if let Some(on_stop) = on_stop {
            on_stop();
        }
        self.leave(fetch, Err(why));
    }

    /// Takes a fetch that is over from its file, and tells everybody who waits.
    fn leave(&self, fetch: &Arc<Fetch>, came: Result<(), FetchFailed>) {
        let mut table = held(&self.table);
        let mut waiting = Vec::new();
        if table.has(fetch)
            && let Some(slot) = table.slots.get_mut(&fetch.inode)
        {
            slot.fetch = None;
            waiting = std::mem::take(&mut slot.waiting);
        }
        table.tidy(fetch.inode);
        drop(table);
        self.news.notify_all();
        let mut program = None;
        for waiter in waiting {
            if waiter.request.is_some() && program.is_none() {
                program = Some((waiter.path, waiter.program));
            }
            (waiter.then)(came);
        }
        let mark = fetch.wanted.get().map(|wanted| &wanted.mark);
        // A file that had its content already was not fetched.
        if let Some((path, program)) = program
            && (mark.is_some() || came.is_err())
        {
            self.contents.opened(&Told {
                path: path.as_deref(),
                program: program.as_deref(),
                mark,
                came,
            });
        }
    }

    /// Cuts a file to nothing, for one who has a pass and waits here for the disk.
    pub(crate) fn cut(&self, inode: u64, file: &File) -> io::Result<()> {
        let mut table = held(&self.table);
        while table.slots.get(&inode).is_some_and(|slot| slot.cutting) {
            table = self.wait(table);
        }
        let slot = table.slots.entry(inode).or_default();
        slot.cutting = true;
        // One that comes after this waits for the end of the cut, and finds a file without a mark.
        let fetch = slot.fetch.clone();
        drop(table);
        let _cutting = Cutting {
            fetches: self,
            inode,
        };
        if let Some(fetch) = fetch {
            self.give_up(&fetch, FetchFailed::Changed);
            self.wait_until_gone(&fetch);
        }
        let marked = mark::read(file)?;
        // Of a mount that is over, which a program is still in: the next mount may fetch this very file, and to cut it
        // here would leave the end of its content and call that the file.
        if marked != Marked::No && held(&self.table).is_closed() {
            return Err(io::Error::from_raw_os_error(
                FetchFailed::Stopped.errno().code(),
            ));
        }
        let Marked::OnlineOnly(mark) = marked else {
            return mark::cut(file);
        };
        let id = Stat::of(file)?.id();
        (self.contents.cutting(id, &mark))
            .map_err(|why| io::Error::from_raw_os_error(why.errno().code()))?;
        let done = mark::cut(file);
        self.contents.was_cut(id, &mark, done.is_ok());
        done
    }

    /// Ends the fetches of an item.
    pub(crate) fn end_item(&self, item: &str) {
        for fetch in self.all() {
            if (fetch.wanted.get()).is_some_and(|wanted| wanted.mark.item() == item) {
                self.give_up(&fetch, FetchFailed::Stopped);
            }
        }
    }

    /// Ends all fetches, and with `closes` lets none begin before [`resume`](Self::resume).
    pub(crate) fn stop(&self, closes: bool) {
        if closes {
            held(&self.table).stopped = true;
        }
        for fetch in self.all() {
            self.give_up(&fetch, FetchFailed::Stopped);
        }
    }

    /// Lets fetches begin again: the mount is still there, as it could not be taken away. Not for one that is over, whose
    /// files the next mount may be fetching.
    pub(crate) fn resume(&self) {
        held(&self.table).stopped = false;
    }

    /// Ends all fetches for good.
    pub(crate) fn finish(&self) {
        held(&self.table).finished = true;
        self.stop(true);
    }

    /// Takes one question back. A fetch that nobody else waits for ends a little later, unless somebody asks again.
    /// `false` when nothing is known of the question.
    pub(crate) fn interrupt(self: &Arc<Self>, request: u64) -> bool {
        let mut table = held(&self.table);
        for slot in table.slots.values_mut() {
            let found = (slot.door.iter()).position(|waits| waits.request == Some(request));
            if let Some(found) = found {
                let waits = slot.door.swap_remove(found);
                drop(table);
                (waits.then)(Err(FetchFailed::Interrupted));
                return true;
            }
        }
        for slot in table.slots.values_mut() {
            let found = (slot.waiting.iter()).position(|waits| waits.request == Some(request));
            let Some(found) = found else {
                continue;
            };
            let waiter = slot.waiting.swap_remove(found);
            let unwanted = slot.fetch.clone().filter(|_| slot.waiting.is_empty());
            drop(table);
            (waiter.then)(Err(FetchFailed::Interrupted));
            if let Some(fetch) = unwanted {
                let this = Arc::clone(self);
                self.pool.later(Instant::now() + self.unwanted, move || {
                    if this.is_unwanted(&fetch) {
                        // Who asks in this very moment is told `Changed`, and the kernel asks again.
                        this.give_up(&fetch, FetchFailed::Changed);
                    }
                });
            }
            return true;
        }
        false
    }

    fn is_unwanted(&self, fetch: &Arc<Fetch>) -> bool {
        let table = held(&self.table);
        table.has(fetch)
            && (table.slots.get(&fetch.inode)).is_some_and(|slot| slot.waiting.is_empty())
    }

    /// Something was heard of the drive.
    fn heard(self: &Arc<Self>, fetch: &Arc<Fetch>, course: &mut Course) {
        let now = Instant::now();
        course.heard = Some(now);
        if !course.watched {
            course.watched = true;
            self.watch(Arc::clone(fetch), now + self.silence);
        }
    }

    /// Looks at `time` whether the drive is silent for too long.
    fn watch(self: &Arc<Self>, fetch: Arc<Fetch>, time: Instant) {
        let this = Arc::clone(self);
        self.pool.later(time, move || {
            let course = held(&fetch.course);
            if course.over || course.whole {
                return;
            }
            let due = course.heard.map_or(time, |heard| heard + this.silence);
            drop(course);
            if due > Instant::now() {
                this.watch(fetch, due);
            } else {
                this.give_up_if(&fetch, FetchFailed::Silent, |course| !course.whole);
            }
        });
    }

    pub(crate) fn progress(&self) -> Vec<Progress> {
        let mut all: Vec<_> = (self.all().iter())
            .filter_map(|fetch| {
                Some(Progress {
                    wanted: fetch.wanted.get()?.clone(),
                    written: fetch.written.load(Ordering::Relaxed),
                    since: fetch.since,
                })
            })
            .collect();
        all.sort_by_key(|progress| progress.since);
        all
    }

    /// Whether the file is being fetched.
    pub(crate) fn is_running(&self, inode: u64) -> bool {
        let table = held(&self.table);
        (table.slots.get(&inode)).is_some_and(|slot| slot.fetch.is_some())
    }

    /// What the engine knows of the file or folder at `path`.
    pub(crate) fn state(&self, path: &Path) -> Option<State> {
        self.contents.state(path)
    }

    fn all(&self) -> Vec<Arc<Fetch>> {
        let table = held(&self.table);
        (table.slots.values())
            .filter_map(|slot| slot.fetch.clone())
            .collect()
    }
}

/// Free space that is left to other programs: a hundredth of the disk, at most this much. The same as for the engine's own
/// downloads (`crates/local/src/write.rs`).
const RESERVE: u64 = 1 << 30;

/// Whether a disk of `all` bytes with `free` ones takes `size` more and keeps its reserve.
fn fits(all: u64, free: u64, size: u64) -> bool {
    free >= size.saturating_add((all / 100).min(RESERVE))
}

fn no_content(problem: Errno) -> FetchFailed {
    tracing::warn!(error = %problem, "no content can be put into an online-only file");
    match problem {
        Errno::NOSPC | Errno::DQUOT => FetchFailed::NoRoom,
        _ => FetchFailed::Disk,
    }
}

/// Lets fetches begin again when a cut is over, however it went.
struct Cutting<'a> {
    fetches: &'a Fetches,
    inode: u64,
}

impl Drop for Cutting<'_> {
    fn drop(&mut self) {
        let mut table = held(&self.fetches.table);
        if let Some(slot) = table.slots.get_mut(&self.inode) {
            slot.cutting = false;
        }
        table.tidy(self.inode);
        drop(table);
        self.fetches.news.notify_all();
    }
}

/// A fetch before the drive is asked. When its work is dropped, those who wait are told.
struct Beginning {
    fetches: Arc<Fetches>,
    fetch: Option<Arc<Fetch>>,
}

impl Beginning {
    fn begin(mut self) {
        let Some(fetch) = &self.fetch else {
            return;
        };
        match self.fetches.look_at(fetch) {
            Err(why) => self.fetches.give_up(fetch, why),
            Ok(None) => self.fetches.leave(fetch, Ok(())),
            Ok(Some((file, mark))) => {
                let (contents, asked) = (Arc::clone(&self.fetches.contents), Arc::clone(fetch));
                let is_wanted = Box::new(move || !held(&asked.course).over);
                let asked_of = mark.clone();
                let then = Box::new(move |is_known| self.go_on(mark, is_known));
                return contents.when_known(file, &asked_of, is_wanted, then);
            }
        }
        self.fetch = None;
    }

    /// The database's answer came.
    fn go_on(mut self, mark: Mark, is_known: bool) {
        let Some(fetch) = &self.fetch else {
            return;
        };
        match Fetches::prepare(fetch, mark, is_known) {
            Err(why) => self.fetches.give_up(fetch, why),
            Ok(wanted) => {
                let filling = Filling {
                    fetches: Arc::clone(&self.fetches),
                    fetch: Arc::clone(fetch),
                    ended: false,
                };
                self.fetches.contents.fetch(wanted, filling);
            }
        }
        self.fetch = None;
    }
}

impl Drop for Beginning {
    fn drop(&mut self) {
        if let Some(fetch) = self.fetch.take() {
            self.fetches.give_up(&fetch, FetchFailed::Failed);
        }
    }
}

/// Takes the content of one file, from its first byte to its last.
///
/// Dropping it without [`done`](Self::done) is a failure: nobody waits for ever.
pub struct Filling {
    fetches: Arc<Fetches>,
    fetch: Arc<Fetch>,
    ended: bool,
}

impl fmt::Debug for Filling {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        (formatter.debug_struct("Filling"))
            .field("wanted", &self.fetch.wanted.get())
            .finish_non_exhaustive()
    }
}

impl Filling {
    /// Says that this file has its turn and the drive was asked: from now on it may not be silent for too long. Said
    /// again whenever the drive answers without a content yet.
    ///
    /// The room for the content is taken at the first time. If there is none the fetch ends with
    /// [`FetchFailed::NoRoom`] for those who wait, and is [stopped](Self::is_stopped).
    pub fn started(&self) {
        let mut course = held(&self.fetch.course);
        if course.over {
            return;
        }
        match Fetches::make_room(&self.fetch, &mut course) {
            Ok(()) => self.fetches.heard(&self.fetch, &mut course),
            Err(why) => {
                drop(course);
                self.fetches.give_up(&self.fetch, why);
            }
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
        let mut course = held(&self.fetch.course);
        let (false, Some(file), Some(wanted)) =
            (course.over, course.file.clone(), self.fetch.wanted.get())
        else {
            return Err(FetchFailed::Stopped);
        };
        let written = self.fetch.written.load(Ordering::Relaxed);
        let end = u64::try_from(piece.len())
            .ok()
            .and_then(|length| written.checked_add(length))
            .filter(|end| *end <= wanted.mark.size())
            .ok_or(FetchFailed::Incomplete)?;
        Fetches::make_room(&self.fetch, &mut course)?;
        file.write_all_at(piece, written)
            .map_err(|problem| match problem.kind() {
                io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => FetchFailed::NoRoom,
                _ => FetchFailed::Disk,
            })?;
        self.fetch.written.store(end, Ordering::Relaxed);
        self.fetches.heard(&self.fetch, &mut course);
        Ok(())
    }

    /// Begins with the first byte again, when a download has to be repeated.
    ///
    /// # Errors
    ///
    /// As [`write`](Self::write).
    pub fn restart(&mut self) -> Result<(), FetchFailed> {
        let mut course = held(&self.fetch.course);
        let (false, Some(file)) = (course.over, &course.file) else {
            return Err(FetchFailed::Stopped);
        };
        file.set_len(0).map_err(|_| FetchFailed::Disk)?;
        // That gave the room back as well.
        course.roomy = false;
        self.fetch.written.store(0, Ordering::Relaxed);
        Ok(())
    }

    /// Whether the content is no longer wanted: everybody who waited has gone, the file has changed, or the daemon
    /// stops.
    #[must_use]
    pub fn is_stopped(&self) -> bool {
        held(&self.fetch.course).over
    }

    /// Has `call` called when the content is no longer wanted, at once if that is so already. It takes the place of an
    /// earlier one, is not called after an ordinary end, and must not wait.
    pub fn on_stop(&self, call: impl FnOnce() + Send + 'static) {
        let mut course = held(&self.fetch.course);
        if course.over {
            drop(course);
            call();
        } else {
            let earlier = course.on_stop.replace(Box::new(call));
            drop(course);
            drop(earlier);
        }
    }

    /// The whole content was written and is the right one. The file becomes an ordinary one, with the time of the
    /// mark, and everybody who waited gets it. It waits for the disk.
    ///
    /// # Errors
    ///
    /// [`FetchFailed::Incomplete`] when bytes are missing, [`FetchFailed::Changed`] when the file has another mark by
    /// now, [`FetchFailed::Stopped`], [`FetchFailed::Disk`]. The file is then online only as before.
    pub fn done(mut self) -> Result<(), FetchFailed> {
        self.ended = true;
        self.finish()
            .inspect_err(|why| self.fetches.give_up(&self.fetch, *why))
    }

    fn finish(&self) -> Result<(), FetchFailed> {
        let Some(Wanted { mark, .. }) = self.fetch.wanted.get() else {
            return Err(FetchFailed::Failed);
        };
        let file = {
            let mut course = held(&self.fetch.course);
            let (false, Some(file)) = (course.over, course.file.clone()) else {
                return Err(FetchFailed::Stopped);
            };
            if self.fetch.written.load(Ordering::Relaxed) != mark.size() {
                return Err(FetchFailed::Incomplete);
            }
            course.whole = true;
            // While nobody can cut the file: a file the user wrote must never get the drive's time.
            mark.date(&file).map_err(|_| FetchFailed::Disk)?;
            file
        };
        file.sync_all().map_err(|_| FetchFailed::Disk)?;
        let mut course = held(&self.fetch.course);
        if course.over {
            return Err(FetchFailed::Stopped);
        }
        // Something wrote past us, or cut it: another mount of this storage, or a program in there.
        if Stat::of(&file).map_err(|_| FetchFailed::Disk)?.size != mark.size() {
            return Err(FetchFailed::Changed);
        }
        match mark::complete(&file, mark) {
            Ok(true) => {}
            Ok(false) => return Err(FetchFailed::Changed),
            Err(_) => return Err(FetchFailed::Disk),
        }
        course.over = true;
        let on_stop = course.on_stop.take();
        course.file = None;
        drop(course);
        drop((file, on_stop));
        self.fetches.leave(&self.fetch, Ok(()));
        Ok(())
    }

    /// The content will not come.
    pub fn fail(mut self, why: FetchFailed) {
        self.ended = true;
        self.fetches.give_up(&self.fetch, why);
    }
}

impl Drop for Filling {
    fn drop(&mut self) {
        if !self.ended {
            self.fetches.give_up(&self.fetch, FetchFailed::Failed);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::{
        sync::{
            atomic::AtomicBool,
            mpsc::{Receiver, Sender, channel},
        },
        thread,
    };

    use super::*;
    use crate::Moment;

    const LONG: Duration = Duration::from_secs(20);

    fn until(what: impl Fn() -> bool) {
        let begun = Instant::now();
        while !what() {
            assert!(begun.elapsed() < LONG, "it did not happen");
            thread::yield_now();
        }
    }

    /// Hands every fetch to the test.
    struct Handed {
        to: Mutex<Sender<(Wanted, Filling)>>,
        /// Whether the database knows the marks.
        knows: AtomicBool,
        /// What was said of cuts; a word that is there already is the answer to the first question.
        cuts: Mutex<Vec<&'static str>>,
        /// The answers to whether a file is known wait in here for the test, instead of being given at once.
        later: Mutex<Option<Vec<Later>>>,
        /// What was said of programs that waited: path, program, version, and what they got.
        opened: Mutex<Vec<Opened>>,
    }

    type Later = (
        Box<dyn Fn() -> bool + Send + Sync>,
        Box<dyn FnOnce(bool) + Send>,
    );

    type Opened = (
        Option<PathBuf>,
        Option<String>,
        Option<String>,
        Result<(), FetchFailed>,
    );

    impl Contents for Handed {
        fn knows(&self, _: FileId, _: &Mark) -> bool {
            self.knows.load(Ordering::SeqCst)
        }

        fn when_known(
            &self,
            file: FileId,
            mark: &Mark,
            is_wanted: Box<dyn Fn() -> bool + Send + Sync>,
            then: Box<dyn FnOnce(bool) + Send>,
        ) {
            let mut later = held(&self.later);
            if let Some(later) = later.as_mut() {
                later.push((is_wanted, then));
                return;
            }
            drop(later);
            then(self.knows(file, mark));
        }

        fn cutting(&self, _: FileId, _: &Mark) -> Result<(), FetchFailed> {
            let mut cuts = held(&self.cuts);
            if cuts.pop() == Some("refuse") {
                return Err(FetchFailed::Disk);
            }
            cuts.push("before");
            Ok(())
        }

        fn was_cut(&self, _: FileId, _: &Mark, done: bool) {
            held(&self.cuts).push(if done { "done" } else { "failed" });
        }

        fn fetch(&self, wanted: Wanted, to: Filling) {
            let _ = held(&self.to).send((wanted, to));
        }

        fn state(&self, _: &Path) -> Option<State> {
            None
        }

        fn opened(&self, told: &Told<'_>) {
            held(&self.opened).push((
                told.path.map(Path::to_owned),
                told.program.map(str::to_owned),
                told.mark.map(|mark| mark.version().to_owned()),
                told.came,
            ));
        }
    }

    struct Bench {
        fetches: Arc<Fetches>,
        drive: Arc<Handed>,
        begun: Mutex<Receiver<(Wanted, Filling)>>,
        file: File,
        inode: u64,
    }

    fn mark(version: &str, size: u64) -> Mark {
        let modified = Moment {
            seconds: 1_000_000,
            nanos: 0,
        };
        Mark::new("item", version, size, modified).unwrap()
    }

    fn bench(silence: Duration) -> Bench {
        bench_with(silence, Duration::ZERO)
    }

    fn bench_with(silence: Duration, unwanted: Duration) -> Bench {
        let (send, begun) = channel();
        let drive = Arc::new(Handed {
            to: Mutex::new(send),
            knows: AtomicBool::new(true),
            later: Mutex::default(),
            cuts: Mutex::default(),
            opened: Mutex::default(),
        });
        let fetches = Fetches::new(drive.clone(), Pool::new(4), silence, unwanted);
        let file = tempfile::tempfile().unwrap();
        mark::set(&file, &mark("a", 6)).unwrap();
        let inode = Stat::of(&file).unwrap().inode;
        Bench {
            fetches,
            drive,
            begun: Mutex::new(begun),
            file,
            inode,
        }
    }

    impl Bench {
        fn ask(&self, request: u64) -> Receiver<Result<(), FetchFailed>> {
            let (send, answer) = channel();
            let asker = Asker {
                request: Some(request),
                ..Asker::default()
            };
            let then = Box::new(move |result| {
                let _ = send.send(result);
            });
            self.fetches.ensure(self.inode, &self.file, asker, then);
            answer
        }

        fn begun(&self) -> (Wanted, Filling) {
            held(&self.begun).recv_timeout(LONG).unwrap()
        }

        /// A pass, or that it has to wait for one.
        fn enter(&self, request: u64) -> Receiver<Result<Pass, FetchFailed>> {
            let (send, came) = channel();
            let then = Box::new(move |pass| drop(send.send(pass)));
            self.fetches.enter(self.inode, Some(request), then);
            came
        }

        fn mark(&self) -> Marked {
            mark::read(&self.file).unwrap()
        }

        /// Until something was said of a program that waited: that comes after its answer.
        fn until_said(&self) {
            until(|| !held(&self.drive.opened).is_empty());
        }

        /// Until a fetch that found nothing to do has left.
        fn until_idle(&self) {
            until(|| !self.fetches.is_running(self.inode));
        }

        fn content(&self) -> Vec<u8> {
            let mut content = vec![0; 100];
            let length = self.file.read_at(&mut content, 0).unwrap();
            content.truncate(length);
            content
        }
    }

    impl Drop for Bench {
        fn drop(&mut self) {
            self.fetches.stop(true);
            self.fetches.pool.end();
        }
    }

    #[test]
    fn everybody_waits_for_one_fetch_and_gets_the_whole_file() {
        let bench = bench(LONG);
        let (one, two) = (bench.ask(1), bench.ask(2));
        let (wanted, mut to) = bench.begun();
        assert_eq!(wanted.mark, mark("a", 6));
        to.write(b"con").unwrap();
        assert_eq!(bench.fetches.progress()[0].written, 3);
        assert!(one.try_recv().is_err());
        assert_ne!(mark::read(&bench.file).unwrap(), Marked::No);
        to.write(b"tent").unwrap_err();
        to.write(b"ent").unwrap();
        to.done().unwrap();
        for answer in [one, two, bench.ask(3)] {
            assert_eq!(answer.recv_timeout(LONG).unwrap(), Ok(()));
        }
        assert_eq!(bench.content(), b"conent");
        assert_eq!(mark::read(&bench.file).unwrap(), Marked::No);
        assert_eq!(Stat::of(&bench.file).unwrap().modified, (1_000_000, 0));
        assert!(held(&bench.begun).try_recv().is_err());
        assert!(bench.fetches.progress().is_empty());
    }

    #[test]
    fn a_program_that_waited_is_told_of_once_and_the_engine_never() {
        let bench = bench(LONG);
        let ask = |request: Option<u64>, program: Option<&str>| {
            let (send, answer) = channel();
            let asker = Asker {
                request,
                path: Some("Work/a.txt".into()),
                program: program.map(str::to_owned),
            };
            let then = Box::new(move |result| {
                let _ = send.send(result);
            });
            (bench.fetches).ensure(bench.inode, &bench.file, asker, then);
            answer
        };
        let said = || std::mem::take(&mut *held(&bench.drive.opened));
        let path = || Some(PathBuf::from("Work/a.txt"));
        let own = |text: &str| Some(text.to_owned());

        // Only the engine.
        let answer = ask(None, None);
        bench.begun().1.fail(FetchFailed::Offline);
        assert!(answer.recv_timeout(LONG).unwrap().is_err());
        assert_eq!(said(), []);
        // Two programs join a fetch of the engine's.
        let all = [
            ask(None, None),
            ask(Some(1), Some("one")),
            ask(Some(2), Some("two")),
        ];
        bench.begun().1.fail(FetchFailed::Offline);
        for answer in all {
            assert!(answer.recv_timeout(LONG).unwrap().is_err());
        }
        let expected = (path(), own("one"), own("a"), Err(FetchFailed::Offline));
        assert_eq!(said(), [expected]);
        // Nobody waited to the end.
        let gone = ask(Some(3), Some("one"));
        let (_, to) = bench.begun();
        assert!(bench.fetches.interrupt(3));
        assert!(gone.recv_timeout(LONG).unwrap().is_err());
        drop(to);
        bench.until_idle();
        assert_eq!(said(), []);
        // The mark is not known, as when nobody is signed in.
        bench.drive.knows.store(false, Ordering::SeqCst);
        assert!(ask(Some(4), None).recv_timeout(LONG).unwrap().is_err());
        bench.until_said();
        assert_eq!(said(), [(path(), None, None, Err(FetchFailed::Failed))]);
        bench.drive.knows.store(true, Ordering::SeqCst);
        // It comes; and who opens it afterwards waits for nothing.
        let came = ask(Some(5), Some("one"));
        let (_, mut to) = bench.begun();
        to.write(b"conent").unwrap();
        to.done().unwrap();
        assert_eq!(came.recv_timeout(LONG).unwrap(), Ok(()));
        assert_eq!(said(), [(path(), own("one"), own("a"), Ok(()))]);
        assert_eq!(ask(Some(6), None).recv_timeout(LONG).unwrap(), Ok(()));
        bench.until_idle();
        assert_eq!(said(), []);
    }

    #[test]
    fn a_file_that_was_cut_past_us_is_not_completed() {
        let bench = bench(LONG);
        let answer = bench.ask(1);
        let (_, mut to) = bench.begun();
        to.write(b"conent").unwrap();
        // As a mount that is over would do it.
        bench.file.set_len(3).unwrap();
        assert_eq!(to.done(), Err(FetchFailed::Changed));
        assert_eq!(
            answer.recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Changed)
        );
        assert_eq!(bench.content(), b"");
        assert_eq!(bench.mark(), Marked::OnlineOnly(mark("a", 6)));
    }

    #[test]
    fn a_mount_that_is_over_cuts_no_online_only_file() {
        let bench = bench(LONG);
        // The next mount of the same storage.
        let (send, begun) = channel();
        let drive = Arc::new(Handed {
            to: Mutex::new(send),
            knows: AtomicBool::new(true),
            later: Mutex::default(),
            cuts: Mutex::default(),
            opened: Mutex::default(),
        });
        let next = Fetches::new(drive, Pool::new(2), LONG, LONG);
        bench.fetches.stop(true);
        let asker = Asker::default();
        next.ensure(bench.inode, &bench.file, asker, Box::new(|_| ()));
        let (_, mut to) = begun.recv_timeout(LONG).unwrap();
        to.write(b"con").unwrap();
        let refused = bench.fetches.cut(bench.inode, &bench.file).unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(Errno::CANCELED.raw_os_error()));
        to.write(b"ent").unwrap();
        to.done().unwrap();
        assert_eq!(bench.content(), b"conent");
        // An ordinary file is cut as ever.
        bench.fetches.cut(bench.inode, &bench.file).unwrap();
        assert_eq!(bench.content(), b"");
        assert!(held(&bench.drive.cuts).is_empty());
        next.pool.end();
    }

    #[test]
    fn room_is_taken_only_when_the_fetch_has_its_turn() {
        let bench = bench(LONG);
        let blocks = || Stat::of(&bench.file).unwrap().blocks;
        let before = blocks();
        // Not every file system can keep room: then this says nothing.
        let probe = tempfile::tempfile().unwrap();
        let can = rustix::fs::fallocate(&probe, FallocateFlags::KEEP_SIZE, 0, 6).is_ok();
        let answer = bench.ask(1);
        let (_, to) = bench.begun();
        assert_eq!(blocks(), before);
        to.started();
        assert_eq!(blocks() > before, can);
        drop(to);
        assert!(answer.recv_timeout(LONG).unwrap().is_err());
    }

    #[test]
    fn a_file_that_does_not_fit_ends_at_its_turn() {
        for first in ["started", "write"] {
            let bench = bench(LONG);
            mark::write(&bench.file, &mark("big", 1 << 60)).unwrap();
            let answer = bench.ask(1);
            let (_, mut to) = bench.begun();
            if first == "started" {
                to.started();
                assert!(to.is_stopped());
            } else {
                assert_eq!(to.write(b"x"), Err(FetchFailed::NoRoom));
                to.fail(FetchFailed::NoRoom);
            }
            assert_eq!(answer.recv_timeout(LONG).unwrap(), Err(FetchFailed::NoRoom));
            assert_eq!(bench.content(), b"");
        }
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
    fn a_part_is_never_the_file() {
        let bench = bench(LONG);
        let answer = bench.ask(1);
        let (_, mut to) = bench.begun();
        to.write(b"part").unwrap();
        assert_eq!(to.done(), Err(FetchFailed::Incomplete));
        assert_eq!(
            answer.recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Incomplete)
        );
        assert_eq!(
            mark::read(&bench.file).unwrap(),
            Marked::OnlineOnly(mark("a", 6))
        );
        assert_eq!(bench.content(), b"");
    }

    #[test]
    fn a_dropped_filling_has_failed_and_the_next_begins_anew() {
        let bench = bench(LONG);
        let answer = bench.ask(1);
        drop(bench.begun());
        assert_eq!(answer.recv_timeout(LONG).unwrap(), Err(FetchFailed::Failed));
        let answer = bench.ask(2);
        let (_, mut to) = bench.begun();
        to.write(b"wrong!").unwrap();
        to.restart().unwrap();
        to.write(b"right!").unwrap();
        to.done().unwrap();
        assert_eq!(answer.recv_timeout(LONG).unwrap(), Ok(()));
        assert_eq!(bench.content(), b"right!");
    }

    #[test]
    fn a_version_is_changed_only_after_the_fetch_of_the_old_one_has_ended() {
        let bench = bench(LONG);
        let old = bench.ask(1);
        let (_, mut late) = bench.begun();
        late.write(b"oldold").unwrap();
        // To give the space back, a fetch is a use of the file. For another version it is ended.
        assert!(!bench.fetches.hold(bench.inode, false));
        assert!(bench.fetches.hold(bench.inode, true));
        assert_eq!(old.recv_timeout(LONG).unwrap(), Err(FetchFailed::Changed));
        mark::write(&bench.file, &mark("b", 3)).unwrap();
        bench.fetches.release(bench.inode);

        let new = bench.ask(2);
        let (wanted, mut to) = bench.begun();
        assert_eq!(wanted.mark.version(), "b");
        to.write(b"new").unwrap();
        assert_eq!(late.write(b"old"), Err(FetchFailed::Stopped));
        assert!(late.is_stopped());
        assert_eq!(late.done(), Err(FetchFailed::Stopped));
        to.done().unwrap();
        assert_eq!(new.recv_timeout(LONG).unwrap(), Ok(()));
        assert_eq!(bench.content(), b"new");
    }

    #[test]
    fn a_version_that_changed_unseen_is_not_completed() {
        let bench = bench(LONG);
        let answer = bench.ask(1);
        let (_, mut to) = bench.begun();
        to.write(b"oldold").unwrap();
        mark::write(&bench.file, &mark("b", 3)).unwrap();
        assert_eq!(to.done(), Err(FetchFailed::Changed));
        assert_eq!(
            answer.recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Changed)
        );
        assert_eq!(bench.content(), b"");
        assert_eq!(bench.mark(), Marked::OnlineOnly(mark("b", 3)));
    }

    #[test]
    fn a_fetch_ends_when_the_last_who_waits_has_gone() {
        let bench = bench(LONG);
        let (one, two) = (bench.ask(1), bench.ask(2));
        let (_, to) = bench.begun();
        let (send, stopped) = channel();
        to.on_stop(move || send.send(()).unwrap());
        assert!(!bench.fetches.interrupt(7));
        for (request, answer) in [(1, one), (2, two)] {
            assert!(!to.is_stopped());
            assert!(bench.fetches.interrupt(request));
            assert_eq!(
                answer.recv_timeout(LONG).unwrap(),
                Err(FetchFailed::Interrupted)
            );
        }
        stopped.recv_timeout(LONG).unwrap();
        assert!(to.is_stopped());
    }

    #[test]
    fn who_asks_again_soon_goes_on_with_the_same_fetch() {
        let bench = bench_with(LONG, Duration::from_millis(100));
        let first = bench.ask(1);
        let (_, mut to) = bench.begun();
        to.write(b"con").unwrap();
        assert!(bench.fetches.interrupt(1));
        assert_eq!(
            first.recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Interrupted)
        );
        let again = bench.ask(2);
        thread::sleep(Duration::from_millis(250));
        to.write(b"ent").unwrap();
        to.done().unwrap();
        assert_eq!(again.recv_timeout(LONG).unwrap(), Ok(()));
        assert!(held(&bench.begun).try_recv().is_err());
        assert_eq!(bench.content(), b"conent");
    }

    #[test]
    fn a_silent_drive_is_given_up_but_not_one_whose_turn_has_not_come() {
        let bench = bench(Duration::from_millis(80));
        let answer = bench.ask(1);
        let (_, to) = bench.begun();
        thread::sleep(Duration::from_millis(250));
        assert!(!to.is_stopped());
        assert!(answer.try_recv().is_err());
        to.started();
        assert_eq!(answer.recv_timeout(LONG).unwrap(), Err(FetchFailed::Silent));
        assert!(to.is_stopped());
    }

    #[test]
    fn a_mark_that_is_not_known_costs_no_content() {
        let bench = bench(LONG);
        bench.file.write_all_at(b"mine", 0).unwrap();
        bench.drive.knows.store(false, Ordering::SeqCst);
        assert_eq!(
            bench.ask(1).recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Failed)
        );
        assert_eq!(bench.content(), b"mine");
        assert_eq!(bench.mark(), Marked::OnlineOnly(mark("a", 6)));
        assert!(held(&bench.begun).try_recv().is_err());
    }

    /// The item is on its way out of the drive's trash: nothing of the file is touched before the answer, everybody waits
    /// for the one answer, and who gives up is let go at once.
    #[test]
    fn a_file_that_is_about_to_be_known_is_waited_for() {
        let bench = bench(LONG);
        bench.file.write_all_at(b"mine", 0).unwrap();
        *held(&bench.drive.later) = Some(Vec::new());
        let next = || {
            until(|| (held(&bench.drive.later).as_ref()).is_some_and(|later| !later.is_empty()));
            held(&bench.drive.later).as_mut().unwrap().remove(0)
        };
        let (one, two) = (bench.ask(1), bench.ask(2));
        let (is_wanted, then) = next();
        assert!(is_wanted() && one.try_recv().is_err());
        assert_eq!(bench.content(), b"mine");
        then(true);
        let (_, mut to) = bench.begun();
        to.write(b"conent").unwrap();
        to.done().unwrap();
        for answer in [one, two] {
            assert_eq!(answer.recv_timeout(LONG).unwrap(), Ok(()));
        }
        assert!(held(&bench.drive.later).as_ref().unwrap().is_empty());

        // It was not known in the end; it is given up; and the answer never comes.
        for (gives_up, answer) in [(false, Some(false)), (true, Some(true)), (false, None)] {
            mark::write(&bench.file, &mark("a", 6)).unwrap();
            bench.file.write_all_at(b"mine", 0).unwrap();
            let asked = bench.ask(3);
            let (is_wanted, then) = next();
            if gives_up {
                bench.fetches.stop(false);
                assert!(!is_wanted());
            }
            match answer {
                Some(answer) => then(answer),
                None => drop(then),
            }
            let why = if gives_up {
                FetchFailed::Stopped
            } else {
                FetchFailed::Failed
            };
            assert_eq!(asked.recv_timeout(LONG).unwrap(), Err(why));
            bench.until_idle();
            assert_eq!(&bench.content()[..4], b"mine");
            assert!(held(&bench.begun).try_recv().is_err());
        }
    }

    #[test]
    fn who_comes_while_a_file_is_held_waits_at_the_door() {
        let bench = bench(LONG);
        let pass = bench.enter(1).recv_timeout(LONG).unwrap().unwrap();
        assert!(!bench.fetches.hold(bench.inode, true));
        drop(pass);
        assert!(bench.fetches.hold(bench.inode, true));
        assert!(!bench.fetches.hold(bench.inode, true));
        let (waits, goes) = (bench.enter(2), bench.enter(3));
        assert!(bench.fetches.interrupt(3));
        assert!(matches!(
            goes.recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Interrupted)
        ));
        assert!(waits.try_recv().is_err());
        bench.fetches.release(bench.inode);
        let pass = waits.recv_timeout(LONG).unwrap().unwrap();
        assert!(!bench.fetches.hold(bench.inode, true));
        drop(pass);
        // Nothing is remembered of a file with which nothing happens.
        assert!(held(&bench.fetches.table).slots.is_empty());
    }

    #[test]
    fn after_the_stop_nothing_begins() {
        let bench = bench(LONG);
        let answer = bench.ask(1);
        let (_, to) = bench.begun();
        bench.fetches.stop(true);
        assert_eq!(
            answer.recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Stopped)
        );
        assert_eq!(
            bench.ask(2).recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Stopped)
        );
        assert!(to.done().is_err());
        assert_ne!(mark::read(&bench.file).unwrap(), Marked::No);
    }

    #[test]
    fn a_mount_that_stays_fetches_again_and_one_that_is_over_never() {
        let bench = bench(LONG);
        let is_refused = |request| {
            let answer = bench.ask(request).recv_timeout(LONG).unwrap();
            answer == Err(FetchFailed::Stopped)
        };
        bench.fetches.stop(true);
        assert!(is_refused(1));
        bench.fetches.resume();
        let answer = bench.ask(2);
        bench.begun().1.fail(FetchFailed::Offline);
        assert_eq!(
            answer.recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Offline)
        );
        bench.fetches.finish();
        bench.fetches.resume();
        assert!(is_refused(3));
        assert!(bench.fetches.cut(bench.inode, &bench.file).is_err());
    }

    #[test]
    fn a_finished_fetch_does_not_touch_what_the_user_wrote_since() {
        let bench = bench(LONG);
        let answer = bench.ask(1);
        let (_, mut to) = bench.begun();
        // Every byte is here; only the end is missing.
        to.write(b"oldold").unwrap();
        bench.fetches.cut(bench.inode, &bench.file).unwrap();
        assert_eq!(
            answer.recv_timeout(LONG).unwrap(),
            Err(FetchFailed::Changed)
        );
        // Of the same length: only the time tells it from the drive's version.
        bench.file.write_all_at(b"mine!!", 0).unwrap();
        let written = Stat::of(&bench.file).unwrap().modified;
        assert_eq!(to.done(), Err(FetchFailed::Stopped));
        assert_eq!(bench.content(), b"mine!!");
        assert_eq!(Stat::of(&bench.file).unwrap().modified, written);
        assert_eq!(bench.mark(), Marked::No);
    }

    /// Programs that open and programs that cut, at the same time and in every order the threads find.
    #[test]
    fn a_fetch_never_begins_in_the_middle_of_a_cut() {
        for _ in 0..50 {
            let bench = bench(LONG);
            thread::scope(|scope| {
                scope.spawn(|| {
                    bench.fetches.cut(bench.inode, &bench.file).unwrap();
                    bench.file.write_all_at(b"mine!!", 0).unwrap();
                });
                scope.spawn(|| drop(bench.ask(1)));
                scope.spawn(|| {
                    while let Ok((_, mut to)) =
                        held(&bench.begun).recv_timeout(Duration::from_millis(20))
                    {
                        let _ = to.write(b"oldold");
                        let _ = to.done();
                    }
                });
            });
            while bench.fetches.is_running(bench.inode) {
                thread::yield_now();
            }
            assert_eq!(bench.content(), b"mine!!");
            assert_eq!(bench.mark(), Marked::No);
            assert_ne!(Stat::of(&bench.file).unwrap().modified, (1_000_000, 0));
        }
    }

    #[test]
    fn the_database_is_told_of_a_cut_before_and_after_and_may_refuse() {
        let bench = bench(LONG);
        let cut = || bench.fetches.cut(bench.inode, &bench.file);
        held(&bench.drive.cuts).push("refuse");
        assert!(cut().is_err());
        assert_eq!(bench.mark(), Marked::OnlineOnly(mark("a", 6)));
        cut().unwrap();
        assert_eq!(*held(&bench.drive.cuts), ["before", "done"]);
        assert_eq!(bench.mark(), Marked::No);
        // An ordinary file is nothing it has to know of now.
        cut().unwrap();
        assert_eq!(held(&bench.drive.cuts).len(), 2);
        assert!(held(&bench.fetches.table).slots.is_empty());
    }

    #[test]
    fn an_empty_file_needs_no_content() {
        let bench = bench(LONG);
        mark::write(&bench.file, &mark("b", 0)).unwrap();
        let answer = bench.ask(1);
        let (_, to) = bench.begun();
        to.done().unwrap();
        assert_eq!(answer.recv_timeout(LONG).unwrap(), Ok(()));
        assert_eq!(mark::read(&bench.file).unwrap(), Marked::No);
    }
}
