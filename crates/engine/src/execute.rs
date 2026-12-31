//! Runs a plan: each step when those it waits for are done, its checks made right before it acts,
//! what the base must know before written before, and the rest after (`crates/sync`, `Step`).

use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Instant,
};

use asya_drive_local::{
    Error as DiskError, Expected, FileState, Item, Name, NameProblem, ReadyFile, Recovered,
    RelPath, ScanEvent, SyncRoot, TempName,
};
use asya_drive_state::{
    Answer, BaseFacts, BaseKind, BaseUpdate, Deleted, Interim, ItemId, ItemState, RemoteItem, Side,
};
use asya_drive_sync::{
    Action, Identity, LocalHash, LocalPath, LocalRef, Plan, RemoteFolder, RemoteId, RemoteRef,
    Step, Why,
};
use futures_util::{StreamExt as _, stream};
use tokio::sync::watch;

use crate::{
    convert,
    drive::{Drive, DriveError, FetchError, Fetched, QUESTIONS_AT_A_TIME, Wanted, Wrote},
    engine::Message,
    fetch::{self, Failed, Fetch, Trouble},
    issues::{Group, Left, Retry, Way, key},
    journal::{Coming, Entry, Purpose, version_key},
    online::{Filling, GROUP},
    recover::{Stands, left_as},
    scan::{Found, Here},
    send::{NotSent, Sent, is_for_the_drive},
    system::NoContent,
    there::{There, base_path},
    trash::Went,
    view::{Done, Transfer, TrashTrouble},
    worker::{CUT_AFTER, Halt, LONGEST_CUT_AFTER, SHOW_EVERY, Worker, is_gone, remote_path},
};

/// How many steps wait for the drive at a time. A drive that takes less lets the others wait.
const REQUESTS_AT_A_TIME: usize = 4;
/// The same while a program waits for a file it has opened: that one goes before the plan's (§7, rule 9).
const WHILE_A_PROGRAM_WAITS: usize = 1;

/// What `step` changes in the base, with `facts`; `None` when it counts on a folder that was not
/// `made`.
///
/// `now` is the id the item has from here on. The step has the one the base knows it by, and says
/// with `replaces` when the drive has the item under another. `at` is the time.
pub(crate) fn update_for(
    step: &Step,
    now: Option<&RemoteId>,
    facts: Option<BaseFacts>,
    at: i64,
    made: &HashMap<usize, ItemId>,
) -> Option<BaseUpdate> {
    let id = |id: &RemoteId| ItemId::new(id.as_str()).ok();
    let some = |of: &Option<RemoteId>| match of {
        Some(of) => id(of).map(Some),
        None => Some(None),
    };
    Some(BaseUpdate {
        id: some(&now.or(step.id.as_ref()).cloned())?,
        forget: some(&step.base.forget)?,
        replaces: some(&step.base.replaces)?,
        place: match &step.base.place {
            Some((RemoteFolder::Id(folder), name)) => Some((id(folder)?, name.clone())),
            Some((RemoteFolder::MadeBy(step), name)) => {
                Some((made.get(&(step.0 as usize))?.clone(), name.clone()))
            }
            None => None,
        },
        facts: facts.filter(|_| step.base.facts),
        remove: step
            .base
            .remove
            .iter()
            .map(id)
            .collect::<Option<Vec<_>>>()?,
        deleted: step.base.deleted.map(|side| Deleted {
            side: match side {
                asya_drive_sync::Side::Local => Side::Local,
                asya_drive_sync::Side::Remote => Side::Remote,
            },
            at,
        }),
    })
}

/// What came of a plan's steps.
#[derive(Debug, Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools, reason = "each may be true of a plan")]
pub(crate) struct Did {
    /// One of them was done.
    pub(crate) done: bool,
    /// One found something else than was planned for; those that only wait for their time do not
    /// count.
    pub(crate) failed: bool,
    /// One waits for the change feed, which has to tell what became of its file.
    pub(crate) waits_for_feed: bool,
    /// One found no space here. What needs none was done all the same.
    pub(crate) disk_full: bool,
    /// One is the transfer of a large file, and those wait.
    pub(crate) held: bool,
}

impl Did {
    /// Whether all that is left only waits for its time, or for what does: the plan is through.
    pub(crate) fn is_all(self) -> bool {
        !self.done && !self.failed && !self.waits_for_feed && !self.disk_full
    }
}

/// How a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum End {
    Done,
    /// It did nothing: what it was planned for is not so any more.
    Not,
    /// It did nothing, and is not to be tried before its time.
    Waits,
    /// It did nothing, and the change feed has to tell something first.
    WaitsForFeed,
    /// It did nothing: large files wait ([`Settings::large_files_wait`](crate::Settings)).
    Held,
    /// It goes on elsewhere, and a message will tell.
    Running,
}

/// What the drive says of one item.
type Answered = (ItemId, Result<Answer, DriveError>);

/// What a request, or a download, brought.
#[derive(Debug)]
pub(crate) enum Brought {
    File(Result<(ReadyFile, Fetched), Failed>),
    Answer(Result<Answer, DriveError>),
    /// Of everything that is to go from here because a site's library does not have it any more, after which the library
    /// itself was reached.
    Answers(Result<Vec<Answered>, DriveError>),
    /// Of a folder made there, or a move.
    Wrote(Result<Wrote, DriveError>),
    /// Of an upload.
    Sent(Result<Wrote, NotSent>),
    /// Whether the folder to delete there holds only what is known.
    Listed(Result<bool, DriveError>),
    /// Of a deletion there.
    Recycled(Box<Went>),
    /// Whether an online-only file has its content now.
    Filled(Result<(), NoContent>),
}

/// Tells the engine what came of a request when it is dropped, so also of one that panicked or that
/// the runtime threw away: the engine waits for every one of them.
pub(crate) struct Report {
    sender: mpsc::Sender<Message>,
    index: usize,
    what: Option<Brought>,
    otherwise: fn() -> Brought,
}

impl Report {
    pub(crate) fn new(
        sender: &mpsc::Sender<Message>,
        index: usize,
        otherwise: fn() -> Brought,
    ) -> Self {
        Self {
            sender: sender.clone(),
            index,
            what: None,
            otherwise,
        }
    }

    pub(crate) fn done(mut self, what: Brought) {
        self.what = Some(what);
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        let what = self.what.take().unwrap_or_else(self.otherwise);
        // Nobody listens any more only when the engine is gone.
        let _ = self
            .sender
            .send(Message::Brought(self.index, Box::new(what)));
    }
}

pub(crate) fn cut_off() -> DriveError {
    DriveError::Failed("the request was cut off in this program".to_owned())
}

/// A download under way.
struct Job {
    entry: Entry,
    item: RemoteItem,
    path: PathBuf,
    progress: Arc<AtomicU64>,
}

/// Where a local item is once a step moved it.
struct Moved {
    path: RelPath,
    /// `None` when it is not what was expected any more.
    item: Option<Item>,
}

/// Which jobs are called off.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Off {
    /// Every one.
    pub(crate) all: bool,
    /// Transfers of files of this size, or larger.
    from: Option<u64>,
}

impl Off {
    /// Whether the transfer of a file of `size` bytes is.
    pub(crate) fn stops(self, size: u64) -> bool {
        self.all || self.from.is_some_and(|from| size >= from)
    }
}

/// A plan being run.
pub(crate) struct Run<'a> {
    pub(crate) plan: &'a Plan,
    pub(crate) here: &'a Here,
    pub(crate) there: &'a There,
    moved: HashMap<LocalRef, Moved>,
    jobs: HashMap<usize, Job>,
    /// The online-only files whose content is on its way, by step.
    pub(crate) filling: HashMap<usize, Filling>,
    /// The changes of the drive under way, by step.
    pub(crate) sent: HashMap<usize, Sent>,
    /// The folders made there, by the step that made each.
    pub(crate) made: HashMap<usize, ItemId>,
    /// What this plan changed on the drive, as it is since then.
    pub(crate) wrote: HashMap<RemoteId, RemoteItem>,
    /// The drive had no space for a file of this size: none for larger ones either.
    pub(crate) full: Option<u64>,
    /// The upload that shows whether the drive takes any ([`Writes::Untried`](crate::Writes::Untried)), and whether it
    /// was begun.
    pub(crate) trial: Option<usize>,
    pub(crate) has_tried: bool,
    /// Of each folder that is tried again after it refused everything: the issue's name of the one new thing that shows
    /// whether it takes any.
    pub(crate) probes: HashMap<ItemId, String>,
    /// The folders into which something was sent.
    pub(crate) sent_into: HashSet<ItemId>,
    /// How many steps are left that are no transfers.
    changes: usize,
    /// Uploads that go on though the item did not get its new name or folder there.
    loose: HashSet<usize>,
    /// There is no space here for more.
    disk_full: bool,
    /// The large files that wait, and their bytes.
    held: (usize, u64),
    /// Calls jobs off.
    pub(crate) off: watch::Sender<Off>,
    /// The trash takes nothing.
    no_trash: bool,
    waiting_for_trash: usize,
    /// Who and what is where here, read once it is asked for.
    entries: OnceCell<Entries>,
}

/// The entries of the sync folder by who they are, and by their path, as they were found.
#[derive(Debug, Default)]
struct Entries {
    who: HashMap<Identity, Vec<LocalRef>>,
    places: HashMap<PathBuf, LocalRef>,
}

impl Entries {
    fn of(here: &Here) -> Self {
        let mut entries = Self::default();
        for entry in here.places.keys() {
            let identity = here.tree.get(*entry).facts.identity;
            entries.who.entry(identity).or_default().push(*entry);
            entries.places.insert(here.path(*entry), *entry);
        }
        entries
    }
}

impl<'a> Run<'a> {
    /// The run of `plan` before its first step.
    fn new(plan: &'a Plan, (here, there): (&'a Here, &'a There), off: watch::Sender<Off>) -> Self {
        Self {
            plan,
            here,
            there,
            moved: HashMap::new(),
            jobs: HashMap::new(),
            filling: HashMap::new(),
            sent: HashMap::new(),
            made: HashMap::new(),
            wrote: HashMap::new(),
            full: None,
            trial: None,
            has_tried: false,
            probes: HashMap::new(),
            sent_into: HashSet::new(),
            changes: plan.steps.iter().filter(|step| is_change(step)).count(),
            loose: HashSet::new(),
            disk_full: false,
            held: (0, 0),
            off,
            no_trash: false,
            waiting_for_trash: 0,
            entries: OnceCell::new(),
        }
    }

    /// What step `index` changes in the base ([`update_for`]), without the place the item did not get.
    pub(crate) fn update(
        &self,
        index: usize,
        now: Option<&RemoteId>,
        facts: Option<BaseFacts>,
        at: i64,
    ) -> Option<BaseUpdate> {
        let step = &self.plan.steps[index];
        if !self.loose.contains(&index) {
            return update_for(step, now, facts, at, &self.made);
        }
        let mut step = step.clone();
        step.base.place = None;
        update_for(&step, now, facts, at, &self.made)
    }

    /// A file of `size` bytes waits because it is large.
    pub(crate) fn hold(&mut self, size: u64) -> End {
        self.held.0 += 1;
        self.held.1 = self.held.1.saturating_add(size);
        End::Held
    }

    /// Where `entry` is now, after the steps so far.
    pub(crate) fn path_now(&self, entry: LocalRef) -> Option<RelPath> {
        if entry == LocalRef::ROOT {
            return Some(RelPath::root());
        }
        if let Some(moved) = self.moved.get(&entry) {
            return Some(moved.path.clone());
        }
        let place = self.here.places.get(&entry)?;
        Some(self.path_now(place.folder)?.join(&place.name))
    }

    /// The id of `folder`, once it is there.
    pub(crate) fn folder_id(&self, folder: &RemoteFolder) -> Option<ItemId> {
        match folder {
            RemoteFolder::Id(id) => ItemId::new(id.as_str()).ok(),
            RemoteFolder::MadeBy(step) => self.made.get(&(step.0 as usize)).cloned(),
        }
    }

    pub(crate) fn item_now(&self, entry: LocalRef) -> Option<Item> {
        match self.moved.get(&entry) {
            Some(moved) => moved.item,
            None => self.here.places.get(&entry)?.item,
        }
    }

    pub(crate) fn file_now(&self, entry: LocalRef) -> Option<FileState> {
        self.item_now(entry)?.as_file().copied()
    }
}

fn place_of(path: &LocalPath) -> Option<(RelPath, Name)> {
    Some((
        convert::rel_path(&path.folder)?,
        Name::from_disk(&*path.name).ok()?,
    ))
}

/// The steps that can be begun now. Transfers from the drive are apart from everything else, so that
/// thousands of them do not keep a new file from going up, nor the other way round.
struct Ready<'a> {
    steps: &'a [Step],
    fetches: BTreeSet<usize>,
    others: BTreeSet<usize>,
}

impl<'a> Ready<'a> {
    fn of(plan: &'a Plan, order: &Order) -> Self {
        let mut ready = Self {
            steps: &plan.steps,
            fetches: BTreeSet::new(),
            others: BTreeSet::new(),
        };
        for index in (0..plan.steps.len()).filter(|index| order.waits_for[*index] == 0) {
            ready.insert(index);
        }
        ready
    }

    fn insert(&mut self, index: usize) {
        if is_fetched(&self.steps[index].action) {
            self.fetches.insert(index);
        } else {
            self.others.insert(index);
        }
    }

    fn remove(&mut self, index: usize) {
        self.fetches.remove(&index);
        self.others.remove(&index);
    }

    fn iter(&self) -> impl Iterator<Item = usize> {
        self.others.iter().chain(&self.fetches).copied()
    }

    fn is_empty(&self) -> bool {
        self.fetches.is_empty() && self.others.is_empty()
    }

    /// One that needs no request.
    fn here(&self) -> Option<usize> {
        let mut others = self.others.iter().copied();
        others.find(|index| !goes_out(&self.steps[*index]))
    }

    /// The steps that make an online-only file and can be done together with `index`, which is the first of them; none when
    /// that does something else.
    fn new_online(&self, index: usize) -> Vec<usize> {
        let is_new =
            |index: &usize| matches!(self.steps[*index].action, Action::CreateOnline { .. });
        if !is_new(&index) {
            return Vec::new();
        }
        let others = self.others.iter().copied();
        let others = others.filter(|other| *other != index && is_new(other));
        std::iter::once(index).chain(others).take(GROUP).collect()
    }

    /// The one to begin next, while `fetching` transfers from the drive and `asked` other requests are
    /// under way, of `limit` at most.
    fn next(&self, fetching: usize, asked: usize, limit: usize) -> Option<usize> {
        if fetching + asked >= limit {
            return self.here();
        }
        let (fetch, other) = (self.fetches.first(), self.others.first());
        let next = if asked > fetching {
            fetch.or(other)
        } else {
            other.or(fetch)
        };
        next.copied()
    }
}

/// What the steps after each step are, and for how many others each waits.
struct Order {
    after: Vec<Vec<usize>>,
    waits_for: Vec<usize>,
    /// Steps that were not done, or never will be in this plan.
    given_up: Vec<bool>,
    /// Those that wait for their time, and those that are not begun because of them.
    waiting: Vec<usize>,
    behind: Vec<usize>,
}

/// Whether `step` goes on when `earlier` was not done: new content goes to its item, which is known by
/// its id, wherever it is and whatever it is called.
fn needs_not(run: &Run<'_>, step: &Step, earlier: &Step) -> bool {
    let is_place = matches!(
        earlier.action,
        Action::MoveRemote { .. } | Action::CreateRemoteFolder { .. }
    );
    let base = &earlier.base;
    // What is forgotten or removed first may be this file's older self.
    let is_apart = base.forget.is_none() && base.replaces.is_none() && base.remove.is_empty();
    // One the base does not have yet needs its place there.
    let items = run.there.base.items();
    let is_known = step
        .id
        .as_ref()
        .is_some_and(|id| items.binary_search_by(|item| item.id.cmp(id)).is_ok());
    matches!(step.action, Action::Update { .. }) && is_place && is_apart && is_known
}

impl Order {
    fn of(plan: &Plan) -> Self {
        let mut after = vec![Vec::new(); plan.steps.len()];
        let mut waits_for = vec![0; plan.steps.len()];
        for (index, step) in plan.steps.iter().enumerate() {
            let earlier: BTreeSet<usize> = step.after.iter().map(|id| id.0 as usize).collect();
            for earlier in earlier {
                if let Some(after) = after.get_mut(earlier) {
                    after.push(index);
                    waits_for[index] += 1;
                }
            }
        }
        Self {
            after,
            waits_for,
            given_up: vec![false; plan.steps.len()],
            waiting: Vec::new(),
            behind: Vec::new(),
        }
    }

    /// The step `index` was not done, for `end`: what needs it is not begun.
    fn give_up(&mut self, run: &mut Run<'_>, (index, end): (usize, End), ready: &mut Ready<'_>) {
        let plan = run.plan;
        let steps = &plan.steps;
        let mut left = vec![index];
        while let Some(earlier) = left.pop() {
            if std::mem::replace(&mut self.given_up[earlier], true) {
                continue;
            }
            // For every other end the engine does not say that all is done.
            if earlier != index && end == End::Waits {
                self.behind.push(earlier);
            }
            for after in std::mem::take(&mut self.after[earlier]) {
                if !needs_not(run, &steps[after], &steps[earlier]) {
                    left.push(after);
                    continue;
                }
                run.loose.insert(after);
                self.waits_for[after] -= 1;
                if self.waits_for[after] == 0 {
                    ready.insert(after);
                }
            }
        }
    }

    /// Takes in how steps ended: those that waited for nothing else are ready.
    fn note(
        &mut self,
        run: &mut Run<'_>,
        ended: Vec<(usize, End)>,
        ready: &mut Ready<'_>,
        did: &mut Did,
    ) {
        for (index, end) in ended {
            if !matches!(end, End::Done | End::Running) {
                self.give_up(run, (index, end), ready);
            }
            match end {
                End::Done => {
                    did.done = true;
                    for after in std::mem::take(&mut self.after[index]) {
                        self.waits_for[after] -= 1;
                        if self.waits_for[after] == 0 {
                            ready.insert(after);
                        }
                    }
                }
                End::Not => did.failed = true,
                End::WaitsForFeed => did.waits_for_feed = true,
                End::Held => did.held = true,
                End::Waits => self.waiting.push(index),
                End::Running => {}
            }
        }
    }
}

/// Takes in how a step went that was begun, or whose answer came.
fn went(
    run: &mut Run<'_>,
    index: usize,
    end: Result<End, Halt>,
    asked: &mut HashSet<usize>,
    ended: &mut Vec<(usize, End)>,
    halt: &mut Option<Halt>,
) {
    match end {
        // A download is among the jobs, or fills a file; of anything else an answer is awaited, perhaps
        // another one.
        Ok(End::Running) => {
            if !run.jobs.contains_key(&index) && !run.filling.contains_key(&index) {
                asked.insert(index);
            }
        }
        Ok(end) => ended.push((index, end)),
        // What goes to the drive needs no space here, and may be what the user wants to delete then.
        Err(Halt::DiskFull) => {
            run.disk_full = true;
            ended.push((index, End::Waits));
        }
        Err(why) => halt_for(halt, why),
    }
}

/// Ends a plan for `why`, unless a stronger reason has ended it already. When the database cannot be
/// written nothing more may be done, whatever else happens; and when the engine is to stop nothing
/// more is finished.
fn halt_for(halt: &mut Option<Halt>, why: Halt) {
    let weight = |halt: &Halt| match halt {
        Halt::Database(_) => 2,
        Halt::Stop => 1,
        _ => 0,
    };
    if halt
        .as_ref()
        .is_none_or(|before| weight(&why) > weight(before))
    {
        *halt = Some(why);
    }
}

/// Whether there is nothing to do until a message comes, when `out` requests of `limit` are under way.
/// `ready_here` when a step is ready that needs no request, `ready_to_ask` when one is that does.
/// With nothing under way no message comes.
fn has_to_wait(
    (out, limit): (usize, usize),
    is_halted: bool,
    ready_here: bool,
    ready_to_ask: bool,
) -> bool {
    let is_full = out >= limit;
    out > 0 && (is_halted || !ready_here && (is_full || !ready_to_ask))
}

fn is_fetched(action: &Action) -> bool {
    matches!(
        action,
        Action::Download { .. }
            | Action::Replace { .. }
            | Action::KeepBoth { .. }
            | Action::Fetch { .. }
    )
}

/// Whether the step begins with a request to the drive.
fn goes_out(step: &Step) -> bool {
    is_fetched(&step.action)
        || is_for_the_drive(&step.action)
        || matches!(
            &step.action,
            Action::TrashLocal {
                why: Why::Deleted,
                ..
            } | Action::RemoveOnline {
                why: Why::Deleted,
                ..
            }
        )
}

/// `left` and what a file of `size` bytes still has to come or go, `done` of which are over. `None` once a size is not
/// known: a sum without it would promise an end that comes too early.
fn and_left(left: Option<u64>, size: Option<u64>, done: u64) -> Option<u64> {
    Some(left?.saturating_add(size?.saturating_sub(done)))
}

fn is_upload(action: &Action) -> bool {
    matches!(action, Action::Upload { .. } | Action::Update { .. })
}

/// Whether the step makes, moves or removes something, which the window counts apart from the files
/// on their way.
fn is_change(step: &Step) -> bool {
    !is_fetched(&step.action)
        && !is_upload(&step.action)
        && !matches!(
            step.action,
            Action::Record { .. } | Action::RecordLocal { .. } | Action::Forget
        )
}

/// Where what a step does is known to the user, for what is on its way to the drive.
fn path_of(run: &Run<'_>, action: &Action) -> Option<PathBuf> {
    match action {
        Action::CreateRemoteFolder { from, .. }
        | Action::Upload { from, .. }
        | Action::Update { from, .. } => Some(from.path()),
        Action::MoveRemote { remote, .. } => Some(remote_path(run.there, *remote)),
        Action::DeleteRemote { remote, absent, .. } => Some(
            absent
                .first()
                .map_or_else(|| remote_path(run.there, *remote), |(path, _)| path.path()),
        ),
        _ => None,
    }
}

/// Where the folder is that `step` lets go of because it is no longer synced, and how many files stay in
/// it; `None` when it is about nothing such, or the folder is not here any more.
fn what_stays(run: &Run<'_>, step: &Step) -> Option<(PathBuf, usize)> {
    let folder = run.there.leaves_with(step)?;
    let is_folder = |entry: &LocalRef| {
        let known = run.here.tree.get(*entry);
        known.kind == asya_drive_sync::LocalKind::Folder
            && known.facts.identity == folder.local.identity
    };
    let here = run.here.places.keys().copied().find(is_folder)?;
    let is_in = |entry: LocalRef| {
        let mut above = entry;
        while above != here {
            match run.here.places.get(&above) {
                Some(place) => above = place.folder,
                None => return false,
            }
        }
        true
    };
    let stayed = run.here.places.keys().filter(|entry| {
        let known = run.here.tree.get(**entry);
        known.kind != asya_drive_sync::LocalKind::Folder && !known.skipped && is_in(**entry)
    });
    Some((run.here.path(here), stayed.count()))
}

fn needs_trash(action: &Action) -> bool {
    matches!(action, Action::Replace { .. } | Action::TrashLocal { .. })
}

/// What the library `drive` says of each of `ids`, as long as it can be asked, and then whether it can still be opened
/// itself: when it cannot, nothing that it did not find says anything.
async fn ask_each<D: Drive>(
    drive: &D,
    ids: Vec<ItemId>,
) -> Result<Vec<(ItemId, Result<Answer, DriveError>)>, DriveError> {
    let mut said = Vec::with_capacity(ids.len());
    let mut asking = stream::iter(ids)
        .map(|id| async move {
            let answer = drive.ask(&id).await;
            (id, answer)
        })
        .buffer_unordered(QUESTIONS_AT_A_TIME);
    while let Some((id, answer)) = asking.next().await {
        match answer {
            Ok(_) | Err(DriveError::NoAccess(_) | DriveError::Failed(_)) => said.push((id, answer)),
            Err(error) => return Err(error),
        }
    }
    drive.reach().await?;
    Ok(said)
}

impl<D: Drive> Worker<D> {
    /// Runs the steps of `plan`. The round was begun.
    pub(crate) fn execute(
        &mut self,
        root: &SyncRoot,
        found: &Found,
        (here, there): (&Here, &There),
        plan: &Plan,
    ) -> Result<Did, Halt> {
        self.plan_number += 1;
        let (off, _) = watch::channel(Off::default());
        let mut run = Run::new(plan, (here, there), off);
        let trash_error = self.trash_trouble(root, plan);
        run.no_trash = trash_error.is_some();
        run.trial = self.choose_trial(&run);
        run.probes = self.choose_probes(&run);
        let mut order = Order::of(plan);
        let mut ready = Ready::of(plan, &order);
        let began = Instant::now();
        let mut did = Did::default();
        let mut halt: Option<Halt> = None;
        let mut asked: HashSet<usize> = HashSet::new();
        let mut brought: Vec<(usize, Brought)> = Vec::new();
        self.queue(&run, &ready);
        loop {
            let from = self.settings.large_files_wait;
            run.off
                .send_if_modified(|off| std::mem::replace(&mut off.from, from) != from);
            // First what came, then what can be done here, then new requests.
            let mut ended = Vec::new();
            for (index, what) in std::mem::take(&mut brought) {
                asked.remove(&index);
                let end = self.take(root, &mut run, index, what, halt.as_ref(), &mut brought);
                went(&mut run, index, end, &mut asked, &mut ended, &mut halt);
            }
            let limit = self.requests_at_a_time();
            if halt.is_none() {
                let fetching = run.jobs.len() + run.filling.len();
                let next = ready.next(fetching, asked.len(), limit);
                if let Some(index) = next {
                    let group = ready.new_online(index);
                    if group.len() > 1 {
                        for index in &group {
                            ready.remove(*index);
                        }
                        for (index, end) in self.show_online(root, &run, &group) {
                            went(&mut run, index, end, &mut asked, &mut ended, &mut halt);
                        }
                    } else {
                        ready.remove(index);
                        let end = self.start(root, found, &mut run, index, &mut brought);
                        went(&mut run, index, end, &mut asked, &mut ended, &mut halt);
                    }
                }
                // `None` and nothing under way: the plan is through.
                if next.is_none()
                    && ended.is_empty()
                    && brought.is_empty()
                    && fetching + asked.len() == 0
                {
                    break;
                }
            }
            let changed = ended.iter().filter(|(at, _)| is_change(&plan.steps[*at]));
            run.changes = run.changes.saturating_sub(changed.count());
            order.note(&mut run, ended, &mut ready, &mut did);
            if halt.is_some() {
                run.off.send_modify(|off| off.all = true);
                // What fills a file is not waited for: it goes on, since a program may wait for the same, and
                // the supply records it.
                if run.jobs.is_empty() && asked.is_empty() && brought.is_empty() {
                    break;
                }
            }
            let ready_here = ready.here().is_some();
            let is_waiting = has_to_wait(
                (run.jobs.len() + run.filling.len() + asked.len(), limit),
                halt.is_some(),
                ready_here,
                !ready_here && !ready.is_empty(),
            );
            if brought.is_empty() {
                self.listen(is_waiting, &mut brought, &mut halt);
            }
            if halt.is_none() && self.news.cut(began.elapsed(), self.cut_after) {
                tracing::debug!(news = ?self.news, "a plan is cut short for what is new");
                self.queue(&run, &ready);
                halt = Some(Halt::News);
            }
            if self.shown.elapsed() >= SHOW_EVERY {
                self.queue(&run, &ready);
                self.show();
            }
        }
        self.was_cut = halt == Some(Halt::News);
        if self.was_cut {
            // What is shown stays until the next plan runs, which goes on with it.
            self.cut_after = self.cut_after.saturating_mul(2).min(LONGEST_CUT_AFTER);
        } else {
            self.cut_after = CUT_AFTER;
            self.view.nothing_on_its_way();
        }
        self.view.trash = trash_error.map(|reason| TrashTrouble {
            reason,
            waiting: run.waiting_for_trash,
        });
        did.disk_full = run.disk_full;
        if halt.is_none() {
            (self.view.large_files, self.view.large_bytes) = run.held;
            self.end_trying(&run);
            self.tell_behind(&run, &order);
        }
        halt.map_or(Ok(did), Err)
    }

    /// How many steps may wait for the drive now.
    fn requests_at_a_time(&self) -> usize {
        let is_waited_for = self
            .supply
            .as_ref()
            .is_some_and(|supply| supply.waiting() > 0);
        if is_waited_for {
            WHILE_A_PROGRAM_WAITS
        } else {
            REQUESTS_AT_A_TIME
        }
    }

    /// Tells of the changes of the drive that were not begun because another one waits for its time:
    /// nobody else says that they are not there yet.
    fn tell_behind(&mut self, run: &Run<'_>, order: &Order) {
        let path = |index: usize| path_of(run, &run.plan.steps[index].action);
        let mut told: HashSet<PathBuf> = order
            .waiting
            .iter()
            .filter_map(|index| path(*index))
            .collect();
        let now = self.now();
        for index in &order.behind {
            let step = &run.plan.steps[*index];
            let Some(path) = path(*index).filter(|_| is_for_the_drive(&step.action)) else {
                continue;
            };
            // Of a folder that waits, what is in it need not be told.
            if path.ancestors().any(|above| told.contains(above)) {
                continue;
            }
            self.issues.meet(
                key(step.id.as_ref().map(RemoteId::as_str), &path),
                Group::TryLater,
                &path,
                Some("Another change has to be made first.".to_owned()),
                None,
                Retry::Seen,
                now,
            );
            told.insert(path);
        }
    }

    /// Why the trash takes nothing, when `plan` needs it.
    fn trash_trouble(&self, root: &SyncRoot, plan: &Plan) -> Option<String> {
        if !plan.steps.iter().any(|step| needs_trash(&step.action)) {
            return None;
        }
        let error = root.trash_usable(&self.settings.trash).err()?;
        tracing::warn!(%error, "the trash cannot be used");
        Some(error.to_string())
    }

    /// Takes the messages that are there; when `wait`, waits for one, for a moment.
    fn listen(&mut self, wait: bool, brought: &mut Vec<(usize, Brought)>, halt: &mut Option<Halt>) {
        let first = if wait {
            self.receiver.recv_timeout(SHOW_EVERY).ok()
        } else {
            self.receiver.try_recv().ok()
        };
        let mut next = first;
        while let Some(message) = next {
            match message {
                Message::Brought(index, what) => brought.push((index, *what)),
                Message::Filled {
                    plan, index, came, ..
                } if plan == self.plan_number => brought.push((index, Brought::Filled(came))),
                Message::Stop => halt_for(halt, Halt::Stop),
                other => self.note(other),
            }
            next = self.receiver.try_recv().ok();
        }
        if self.is_stopping() {
            halt_for(halt, Halt::Stop);
        }
    }

    /// Counts what is on its way and what is still to come.
    fn queue(&mut self, run: &Run<'_>, ready: &Ready<'_>) {
        let mut left = Some(0);
        let mut transfers = Vec::with_capacity(run.jobs.len());
        for index in run.jobs.keys().copied().collect::<BTreeSet<_>>() {
            let job = &run.jobs[&index];
            let received = job.progress.load(Ordering::Relaxed);
            left = and_left(left, job.item.size, received);
            transfers.push(Transfer {
                path: job.path.clone(),
                is_upload: false,
                received,
                total: job.item.size,
            });
        }
        for index in run.filling.keys().copied().collect::<BTreeSet<_>>() {
            let filling = &run.filling[&index];
            let supply = self.supply.as_ref();
            let received = supply.map_or(0, |supply| supply.received(filling.item.id.as_str()));
            left = and_left(left, filling.item.size, received);
            transfers.push(Transfer {
                path: filling.path.clone(),
                is_upload: false,
                received,
                total: filling.item.size,
            });
        }
        for index in run.sent.keys().copied().collect::<BTreeSet<_>>() {
            if let Some(transfer) = run.sent[&index].transfer() {
                left = and_left(left, transfer.total, transfer.received);
                transfers.push(transfer);
            }
        }
        let (mut queued, mut queued_up) = (0, 0);
        for index in ready.iter() {
            if let Action::Upload { local, .. } | Action::Update { local, .. } =
                &run.plan.steps[index].action
            {
                queued += 1;
                queued_up += 1;
                // One that is not there any more is not sent.
                let size = run.file_now(*local).map_or(0, |file| file.size);
                left = and_left(left, Some(size), 0);
            }
            if let Action::Download { remote, .. }
            | Action::Replace { remote, .. }
            | Action::KeepBoth { remote, .. }
            | Action::Fetch { remote, .. } = &run.plan.steps[index].action
            {
                queued += 1;
                left = and_left(left, run.there.tree.get(*remote).size, 0);
            }
        }
        self.view.transfers = transfers;
        self.view.queued = queued;
        self.view.queued_up = queued_up;
        self.view.changes = run.changes;
        self.view.bytes_left = left;
    }

    /// Whether a file of `size` bytes is one of the large ones that wait.
    pub(crate) fn is_held(&self, size: u64) -> bool {
        let from = self.settings.large_files_wait;
        from.is_some_and(|from| size >= from)
    }

    /// The remote item of a step, when the drive's tree still has it as the plan saw it, or as an
    /// earlier step of the plan left it.
    pub(crate) fn as_seen(
        &mut self,
        run: &Run<'_>,
        remote: RemoteRef,
    ) -> Result<Option<RemoteItem>, Halt> {
        let seen = run.there.tree.get(remote);
        if self.is_stale(seen.id.as_str()) {
            return Ok(None);
        }
        let Ok(id) = ItemId::new(seen.id.as_str()) else {
            return Ok(None);
        };
        let now = self.database.store().tree(self.key.0).item(&id)?;
        Ok(now.filter(|now| {
            let as_left = run.wrote.get(&seen.id).is_some_and(|left| {
                // Whether it is waited for says nothing of the item.
                RemoteItem {
                    held: left.held,
                    ..now.clone()
                } == *left
            });
            let as_planned = || {
                let now = convert::remote_item(now, seen.existence, seen.excluded);
                run.there.given.as_shown(now) == *seen
            };
            now.state == ItemState::Present && (as_left || as_planned())
        }))
    }

    /// Begins a step, and ends it unless a request comes first.
    fn start(
        &mut self,
        root: &SyncRoot,
        found: &Found,
        run: &mut Run<'_>,
        index: usize,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let plan = run.plan;
        let step = &plan.steps[index];
        if run.disk_full && is_fetched(&step.action) {
            return Ok(End::Waits);
        }
        if run.no_trash && needs_trash(&step.action) {
            run.waiting_for_trash += 1;
            return Ok(End::Waits);
        }
        if !self.are_marked_as_scanned(root, run, &step.action) {
            return Ok(End::Not);
        }
        match &step.action {
            Action::Record { local, remote } => self.record(root, run, step, *local, *remote),
            Action::RecordLocal { local } => self.record_local((root, run), step, *local),
            Action::CreateOnline { .. }
            | Action::RenewOnline { .. }
            | Action::Fetch { .. }
            | Action::FreeSpace { .. } => self.act_on_online(root, run, index, brought),
            Action::RemoveOnline { why, .. } => match why {
                Why::Deleted => Ok(self.ask_if_gone(step, index, brought)),
                // The user may have chosen its folder again.
                Why::Excluded if !self.is_choice_kept(run)? => Ok(End::Not),
                Why::Excluded => self.act_on_online(root, run, index, brought),
            },
            Action::Forget => self.forget_step(root, run, step),
            Action::CreateLocalFolder { remote, to } => {
                self.create_folder(root, run, step, *remote, to)
            }
            Action::MoveLocal { .. } => self.move_local(root, run, step),
            Action::Download { remote, to } => {
                self.fetch(root, run, index, *remote, to, Purpose::New, brought)
            }
            Action::Replace {
                remote,
                local,
                at,
                copy,
            }
            | Action::KeepBoth {
                remote,
                local,
                at,
                copy,
            } => {
                let Some(file) = run.file_now(*local) else {
                    return Ok(End::Not);
                };
                let (expected, copy) = ((&file).into(), copy.clone());
                let purpose = if matches!(step.action, Action::Replace { .. }) {
                    Purpose::Replace { expected, copy }
                } else {
                    Purpose::KeepBoth { expected, copy }
                };
                self.fetch(root, run, index, *remote, at, purpose, brought)
            }
            Action::TrashLocal { .. } => self.start_trash(root, run, index, brought),
            Action::CreateRemoteFolder { .. }
            | Action::MoveRemote { .. }
            | Action::Upload { .. }
            | Action::Update { .. }
            | Action::DeleteRemote { .. } => self.start_there(root, found, run, index, brought),
        }
    }

    /// Whether the user still syncs, and does not sync, the folders the plan was made with.
    fn is_choice_kept(&self, run: &Run<'_>) -> Result<bool, Halt> {
        let excluded = self.database.store().tree(self.key.0).exclusions()?;
        Ok(excluded == run.there.excluded)
    }

    /// Takes something out of the base, and tells when that is the end of a folder that is no longer
    /// synced.
    fn forget_step(&mut self, root: &SyncRoot, run: &Run<'_>, step: &Step) -> Result<End, Halt> {
        let left = what_stays(run, step);
        if left.is_some() && !self.is_choice_kept(run)? {
            return Ok(End::Not);
        }
        let Some(update) = update_for(step, None, None, self.now(), &run.made) else {
            return Ok(End::Not);
        };
        self.stays_the_users(root, run, &update)?;
        let end = self.write(&update)?;
        if let Some((path, stayed)) = left {
            self.did(Done::RemovedHere { stayed }, path);
        }
        Ok(end)
    }

    /// What `update` takes out of the base, and stays here, is the user's own from now on.
    fn stays_the_users(
        &self,
        root: &SyncRoot,
        run: &Run<'_>,
        update: &BaseUpdate,
    ) -> Result<(), Halt> {
        if !self.has_taken_writing()? {
            return Ok(());
        }
        let ids = update.remove.iter().chain(&update.forget);
        let left = ids.filter_map(|id| run.there.based(&convert::remote_id(id)));
        let entries = run.entries.get_or_init(|| Entries::of(run.here));
        let mut own: BTreeSet<LocalRef> = BTreeSet::new();
        for item in left {
            own.extend(entries.who.get(&item.local.identity).into_iter().flatten());
            // A program that saved over it made another file in its place, with the same permissions.
            own.extend(entries.places.get(&base_path(&run.there.base, &item.id)));
        }
        for entry in own {
            if let (Some(file), Some(path)) = (run.file_now(entry), run.path_now(entry)) {
                self.is_the_users_own(root, &path, &file)?;
            }
        }
        Ok(())
    }

    /// Begins to move something to the trash: what was deleted there is asked for first.
    fn start_trash(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        index: usize,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let step = &run.plan.steps[index];
        let Action::TrashLocal { local, at, why, .. } = &step.action else {
            return Ok(End::Not);
        };
        let id = step.id.as_ref().map(RemoteId::as_str);
        let now = self.now();
        if self.issues.defers(&key(id, &at.path()), "", now) {
            return Ok(End::Waits);
        }
        if run.item_now(*local).is_none() {
            return Ok(End::Not);
        }
        match why {
            Why::Deleted => Ok(self.ask_if_gone(step, index, brought)),
            Why::Excluded => {
                if !self.is_choice_kept(run)? {
                    // The user may have chosen it again.
                    return Ok(End::Not);
                }
                self.trash(root, run, step)
            }
        }
    }

    pub(crate) fn write(&self, update: &BaseUpdate) -> Result<End, Halt> {
        crate::step("record a step").map_err(Halt::Database)?;
        self.record_base(update)?;
        Ok(End::Done)
    }

    fn record(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        step: &Step,
        local: LocalRef,
        remote: RemoteRef,
    ) -> Result<End, Halt> {
        if let Some(end) = self.clears_nobodys_content(root, run, local, remote)? {
            return Ok(end);
        }
        // Exactly what was compared, whatever is there by now: the next scan compares again.
        let here = run.here.tree.get(local);
        let there = run.there.tree.get(remote);
        let is_file = here.kind == asya_drive_sync::LocalKind::File;
        let modified_ms = ItemId::new(there.id.as_str())
            .ok()
            .and_then(|id| self.database.store().tree(self.key.0).item(&id).transpose())
            .transpose()?
            .and_then(|item| item.modified_ms);
        let hash = there.hash.as_ref().map(|hash| hash.as_str().to_owned());
        // What the drive made of the file it was sent is that still, while it is the same.
        let known = match step.id.as_ref().map(|id| ItemId::new(id.as_str())) {
            Some(Ok(id)) => self.database.store().base_item(self.root, &id)?,
            _ => None,
        };
        let altered = known.is_some_and(|known| known.altered && known.hash == hash);
        let online = here.online.as_ref().filter(|_| is_file);
        let facts = BaseFacts {
            kind: if is_file {
                BaseKind::File
            } else {
                BaseKind::Folder
            },
            size: there.size,
            hash,
            etag: there.etag.as_deref().map(str::to_owned),
            ctag: there.ctag.as_deref().map(str::to_owned),
            modified_ms,
            local: convert::kept_facts(&here.facts),
            local_hash: match &here.hash {
                LocalHash::Known(hash) if is_file && online.is_none() => {
                    Some(hash.as_str().to_owned())
                }
                _ => None,
            },
            online: online.map(|mark| mark.version.as_str().to_owned()),
            altered,
        };
        match update_for(step, Some(&there.id), Some(facts), self.now(), &run.made) {
            Some(update) => self.record_as_planned((root, run), step, local, &update),
            None => Ok(End::Not),
        }
    }

    /// The name of something the drive has, for making it here; reported when it cannot be.
    pub(crate) fn name_here(
        &mut self,
        root: &SyncRoot,
        id: &str,
        to: &LocalPath,
    ) -> Option<(RelPath, Name)> {
        let (folder, _) = place_of(to)?;
        let problem = match root.new_name(&folder, to.name.to_str()?) {
            Ok(name) => return Some((folder, name)),
            Err(NameProblem::PathTooLong) => "The path to it would be too long.",
            Err(_) => "This name cannot be used on this computer.",
        };
        let (path, now) = (to.path(), self.now());
        self.issues.meet(
            key(Some(id), &path),
            Group::RenameThere,
            &path,
            Some(problem.to_owned()),
            None,
            Retry::Seen,
            now,
        );
        None
    }

    /// A local failure: what stops the cycle is returned, what concerns one file is noted. `id` is
    /// empty for a file the drive does not have.
    pub(crate) fn failed(
        &mut self,
        root: &SyncRoot,
        error: &DiskError,
        id: &str,
        path: &std::path::Path,
        version: &str,
        denied: Group,
    ) -> Result<End, Halt> {
        let (group, detail) = match error {
            DiskError::NoSpace => return Err(Halt::DiskFull),
            DiskError::ReadOnly => {
                return Err(Halt::Folder(crate::view::FolderProblem::ReadOnly));
            }
            DiskError::Stopped => return Err(Halt::Stop),
            // Somebody was here since the scan: the next one sees it.
            DiskError::Changed(_)
            | DiskError::Occupied
            | DiskError::NotFound
            | DiskError::NotAFolder
            | DiskError::NotAFile
            | DiskError::NotRead
            | DiskError::IntoItself => return Ok(End::Not),
            DiskError::InUse => (Group::InUse, None),
            DiskError::Trash(_) => (Group::StillHere, Some(error.to_string())),
            DiskError::Io { .. } => {
                // The disk may be gone altogether.
                root.still_there()
                    .map_err(|problem| Halt::Folder(problem.into()))?;
                (denied, Some(error.to_string()))
            }
            _ => (denied, Some(error.to_string())),
        };
        let now = self.now();
        self.issues.meet(
            key(Some(id).filter(|id| !id.is_empty()), path),
            group,
            path,
            detail,
            Some(version.to_owned()),
            Retry::Soon,
            now,
        );
        Ok(End::Waits)
    }

    fn create_folder(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        step: &Step,
        remote: RemoteRef,
        to: &LocalPath,
    ) -> Result<End, Halt> {
        let Some(item) = self.as_seen(run, remote)? else {
            return Ok(End::Not);
        };
        let (id, now) = (item.id.as_str().to_owned(), self.now());
        if self.issues.defers(&key(Some(&id), &to.path()), "", now) {
            return Ok(End::Waits);
        }
        let Some((folder, name)) = self.name_here(root, &id, to) else {
            return Ok(End::Waits);
        };
        let made = match root.create_folder(&folder, &name) {
            Ok(made) => made,
            Err(error) => {
                return self.failed(root, &error, &id, &to.path(), "", Group::Unreadable);
            }
        };
        let facts = BaseFacts {
            kind: BaseKind::Folder,
            size: None,
            hash: None,
            etag: item.etag,
            ctag: item.ctag,
            modified_ms: item.modified_ms,
            local: convert::kept_folder(made.identity),
            local_hash: None,
            online: None,
            altered: false,
        };
        let Some(update) = update_for(
            step,
            Some(&run.there.tree.get(remote).id),
            Some(facts),
            self.now(),
            &run.made,
        ) else {
            return Ok(End::Not);
        };
        self.did(Done::FolderMade, to.path());
        self.write(&update)
    }

    fn move_local(&mut self, root: &SyncRoot, run: &mut Run<'_>, step: &Step) -> Result<End, Halt> {
        let Action::MoveLocal {
            local,
            remote,
            from,
            to,
            interim,
        } = &step.action
        else {
            return Ok(End::Not);
        };
        if let Some(remote) = remote
            && self.as_seen(run, *remote)?.is_none()
        {
            return Ok(End::Not);
        }
        let id = step.id.as_ref().map_or("", RemoteId::as_str).to_owned();
        let now = self.now();
        if self.issues.defers(&key(Some(&id), &from.path()), "", now) {
            return Ok(End::Waits);
        }
        let (Some(item), Some((old_folder, old_name)), Some((folder, name))) =
            (run.item_now(*local), place_of(from), place_of(to))
        else {
            return Ok(End::Not);
        };
        let now_id = remote.map(|remote| run.there.tree.get(remote).id.clone());
        let Some(update) = update_for(step, now_id.as_ref(), None, self.now(), &run.made) else {
            return Ok(End::Not);
        };
        let old = old_folder.join(&old_name);
        let new = folder.join(&name);
        let expected = match item {
            Item::File(state) => Expected::File(state),
            item => Expected::Folder(item.identity()),
        };
        if *interim
            && let Some(id) = step
                .id
                .as_ref()
                .and_then(|id| ItemId::new(id.as_str()).ok())
            && let Some(text) = name.as_text()
        {
            crate::step("mark a name for a moment").map_err(Halt::Database)?;
            let interim = Interim {
                side: Side::Local,
                name: text.to_owned(),
                identity: Some(convert::kept_identity(item.identity())),
            };
            self.database
                .store()
                .mark_interim(self.root, &id, &interim)?;
        }
        if let Some(forget) = &update.forget {
            self.forget(forget)?;
        }
        let moved = match root.rename(&old, &expected, &folder, &name) {
            Ok(moved) => moved.as_expected.then_some(moved.item),
            Err(error @ DiskError::Io { .. }) => {
                // It may be at either place.
                match root.look(&new) {
                    Ok(Some(found)) if found.identity() == item.identity() => None,
                    _ => {
                        return self.failed(root, &error, &id, &from.path(), "", Group::StillHere);
                    }
                }
            }
            Err(error) => {
                return self.failed(root, &error, &id, &from.path(), "", Group::StillHere);
            }
        };
        run.moved.insert(
            *local,
            Moved {
                path: new,
                item: moved,
            },
        );
        if !interim {
            self.did(Done::Moved(from.path()), to.path());
        }
        self.write(&update)
    }

    /// Writes down, before the step acts, which file here is the item now; whether that could be.
    pub(crate) fn adopt(&mut self, step: &Step) -> Result<bool, Halt> {
        let Some(adopt) = &step.base.adopt else {
            return Ok(true);
        };
        let id = step.id.as_ref();
        let Some(id) = id.and_then(|id| ItemId::new(id.as_str()).ok()) else {
            return Ok(false);
        };
        crate::step("adopt a file").map_err(Halt::Database)?;
        // Nobody else writes between the two.
        let mut store = self.database.store();
        let Some(known) = store.base_item(self.root, &id)? else {
            return Ok(false);
        };
        let asya_drive_state::BaseContent {
            local,
            local_hash,
            online,
        } = convert::kept_content(adopt);
        // The whole item: a hash that is not to count any more has to go.
        let item = asya_drive_state::BaseItem {
            local,
            local_hash,
            online,
            ..known
        };
        store.record_base(self.root, &item)?;
        self.supply_learns(&store, [&id]);
        Ok(true)
    }

    pub(crate) fn forget(&mut self, id: &ItemId) -> Result<(), Halt> {
        crate::step("forget an item").map_err(Halt::Database)?;
        let update = BaseUpdate {
            forget: Some(id.clone()),
            ..BaseUpdate::default()
        };
        let mut store = self.database.store();
        store.update_base(self.root, &update)?;
        self.supply_learns(&store, [id]);
        Ok(())
    }

    /// What there is of `item` already, now for the name `name` in `folder`, and how often this
    /// version was started again. What cannot be gone on with is removed.
    fn resume(
        &mut self,
        root: &SyncRoot,
        item: &RemoteItem,
        folder: &RelPath,
        name: &Name,
        purpose: &Purpose,
    ) -> Result<(Option<Begun>, u32), Halt> {
        let Some(mut entry) = self.partials.remove(item.id.as_str()) else {
            return Ok((None, 0));
        };
        if entry.version != version_key(item) {
            self.discard(root, &entry)?;
            return Ok((None, 0));
        }
        let restarts = entry.restarts;
        if entry.is_in(folder)
            && let Some((temp, written)) = open_again(root, &entry)
        {
            entry.is_now_for(name, purpose.clone());
            entry.take(temp.record());
            self.journal.write(root.record().id, &entry)?;
            return Ok((Some((entry, temp, written)), restarts));
        }
        self.discard(root, &entry)?;
        Ok((None, restarts))
    }

    /// Begins, or goes on with, the download of a step.
    #[allow(clippy::too_many_arguments, reason = "a step's parts")]
    pub(crate) fn fetch(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        remote: RemoteRef,
        to: &LocalPath,
        purpose: Purpose,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let seen = run.there.tree.get(remote).id.as_str();
        if self.is_stale(seen) {
            return Ok(self.waits_for_feed(&key(Some(seen), &to.path())));
        }
        let Some(item) = self.as_seen(run, remote)? else {
            return Ok(End::Not);
        };
        let id = item.id.as_str().to_owned();
        let version = version_key(&item);
        let (path, now) = (to.path(), self.now());
        if self.issues.defers(&key(Some(&id), &path), &version, now) {
            return Ok(End::Waits);
        }
        let Some((folder, name)) = self.name_here(root, &id, to) else {
            return Ok(End::Waits);
        };
        // What there is of it already stays.
        if let Some(size) = item.size.filter(|size| self.is_held(*size)) {
            return Ok(run.hold(size));
        }
        let marker = root.record().id;
        let (opened, restarts) = self.resume(root, &item, &folder, &name, &purpose)?;
        let (entry, temp, written) = if let Some(opened) = opened {
            opened
        } else {
            let temp_name = match TempName::new() {
                Ok(name) => name,
                Err(error) => {
                    return self.failed(root, &error, &id, &path, &version, Group::Unreadable);
                }
            };
            let mut entry = Entry::new(&temp_name, &folder, &name, purpose, &item);
            entry.restarts = restarts;
            self.journal.write(marker, &entry)?;
            let temp = match root.create_temp(&folder, temp_name, item.size) {
                Ok(temp) => temp,
                Err(error) => {
                    self.discard(root, &entry)?;
                    return self.failed(root, &error, &id, &path, &version, Group::Unreadable);
                }
            };
            entry.take(temp.record());
            self.journal.write(marker, &entry)?;
            (entry, temp, None)
        };
        let base = self.database.store().base_item(self.root, &item.id)?;
        let held = base
            .filter(|base| convert::is_other_content(base, &item))
            .and_then(|base| base.local_hash);
        let progress = Arc::new(AtomicU64::new(0));
        let fetch = Fetch {
            temp,
            written,
            wanted: Wanted {
                file: convert::known(&item),
                held,
            },
            modified: convert::modified(&item),
            progress: Arc::clone(&progress),
            restarts,
        };
        run.jobs.insert(
            index,
            Job {
                entry,
                item,
                path,
                progress,
            },
        );
        let (drive, runtime) = (Arc::clone(&self.drive), self.runtime.clone());
        let off = run.off.subscribe();
        if self.one_by_one {
            let result = fetch::run(&*drive, &runtime, fetch, off);
            brought.push((index, Brought::File(result)));
        } else {
            let report = Report::new(&self.sender, index, || {
                Brought::File(Err(Failed {
                    trouble: Trouble::Drive(FetchError::Drive(cut_off())),
                    keep: true,
                    restarts: None,
                }))
            });
            self.runtime.spawn_blocking(move || {
                report.done(Brought::File(fetch::run(&*drive, &runtime, fetch, off)));
            });
        }
        Ok(End::Running)
    }

    fn ask_if_gone(
        &mut self,
        step: &Step,
        index: usize,
        brought: &mut Vec<(usize, Brought)>,
    ) -> End {
        let Some(id) = step
            .id
            .as_ref()
            .and_then(|id| ItemId::new(id.as_str()).ok())
        else {
            return End::Not;
        };
        let drive = Arc::clone(&self.drive);
        if drive.is_library() {
            return self.ask_if_all_gone(step, id, index, brought);
        }
        if self.one_by_one {
            let answer = self.runtime.block_on(drive.ask(&id));
            brought.push((index, Brought::Answer(answer)));
        } else {
            let report = Report::new(&self.sender, index, || Brought::Answer(Err(cut_off())));
            let mut stopping = self.stopping.clone();
            self.runtime.spawn(async move {
                let answer = tokio::select! {
                    answer = drive.ask(&id) => answer,
                    _ = stopping.wait_for(|stop| *stop) => Err(DriveError::Offline),
                };
                report.done(Brought::Answer(answer));
            });
        }
        End::Running
    }

    /// The same in the library of a site, where an item may only be hidden from the account, or be out of the folder that is
    /// gone: everything that goes is asked for, the item `id` and all that is in it.
    fn ask_if_all_gone(
        &mut self,
        step: &Step,
        id: ItemId,
        index: usize,
        brought: &mut Vec<(usize, Brought)>,
    ) -> End {
        let mut ids = vec![id];
        for one in &step.base.remove {
            match ItemId::new(one.as_str()) {
                Ok(one) if one == ids[0] => {}
                Ok(one) => ids.push(one),
                Err(_) => return End::Not,
            }
        }
        let drive = Arc::clone(&self.drive);
        let mut stopping = self.stopping.clone();
        let work = async move {
            tokio::select! {
                said = ask_each(&*drive, ids) => said,
                _ = stopping.wait_for(|stop| *stop) => Err(DriveError::Offline),
            }
        };
        if self.one_by_one {
            let said = self.runtime.block_on(work);
            brought.push((index, Brought::Answers(said)));
        } else {
            let report = Report::new(&self.sender, index, || Brought::Answers(Err(cut_off())));
            self.runtime
                .spawn(async move { report.done(Brought::Answers(work.await)) });
        }
        End::Running
    }

    /// The drive does not have any more what the step is about: it goes from here.
    fn goes_here(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let step = &run.plan.steps[index];
        match &step.action {
            Action::RemoveOnline { .. } => self.act_on_online(root, run, index, brought),
            _ => self.trash(root, run, step),
        }
    }

    /// Ends the step whose download or answer came, or goes on with it.
    fn take(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        what: Brought,
        halt: Option<&Halt>,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let plan = run.plan;
        let step = &plan.steps[index];
        match what {
            Brought::Wrote(_) | Brought::Sent(_) | Brought::Listed(_) | Brought::Recycled(_) => {
                self.take_there(root, run, index, what, halt, brought)
            }
            Brought::Answer(answer) => {
                if halt.is_some() {
                    return Ok(End::Not);
                }
                match answer {
                    Ok(answer) if is_gone(&answer) => self.goes_here(root, run, index, brought),
                    Ok(_) => {
                        // It is there again.
                        self.view.feed_wanted += 1;
                        Ok(End::Not)
                    }
                    Err(DriveError::Failed(what)) => {
                        tracing::warn!(what, "the drive did not confirm a deletion");
                        Ok(End::Not)
                    }
                    Err(error) => Err(Halt::Drive(error)),
                }
            }
            Brought::Answers(said) => {
                if halt.is_some() {
                    return Ok(End::Not);
                }
                let said = said.map_err(Halt::Drive)?;
                if self.are_all_gone(said)? {
                    self.goes_here(root, run, index, brought)
                } else {
                    Ok(End::Not)
                }
            }
            Brought::Filled(came) => {
                if matches!(halt, Some(Halt::Database(_) | Halt::Stop)) {
                    run.filling.remove(&index);
                    return Ok(End::Not);
                }
                self.filled(root, run, index, came)
            }
            Brought::File(result) => {
                let Some(mut job) = run.jobs.remove(&index) else {
                    return Ok(End::Not);
                };
                // With a database that failed nothing more is done; the file waits in the journal.
                if matches!(halt, Some(Halt::Database(_))) {
                    return Ok(End::Not);
                }
                if let Err(failed) = &result {
                    self.leave(root, &mut job.entry, failed)?;
                }
                if matches!(halt, Some(Halt::Stop)) {
                    return Ok(End::Not);
                }
                match result {
                    Ok((ready, fetched)) => self.put(root, run, step, job, &ready, &fetched),
                    Err(Failed {
                        trouble: Trouble::Drive(FetchError::Cancelled),
                        ..
                    }) if job.item.size.is_some_and(|size| self.is_held(size)) => {
                        Ok(run.hold(job.item.size.unwrap_or(0)))
                    }
                    Err(failed) => {
                        let about = (&job.item, &*job.path, &*job.entry.version);
                        self.not_fetched(root, about, failed.trouble)
                    }
                }
            }
        }
    }

    /// What a download that failed leaves: nothing, or its part of the file with how often that was
    /// begun, so that no restart of the program makes the drive send one version without end.
    fn leave(&mut self, root: &SyncRoot, entry: &mut Entry, failed: &Failed) -> Result<(), Halt> {
        if !failed.keep {
            return self.discard(root, entry);
        }
        if let Some(restarts) = failed.restarts
            && restarts != entry.restarts
        {
            entry.restarts = restarts;
            self.journal.write(root.record().id, entry)?;
        }
        Ok(())
    }

    /// Tells why the content of `item`, in this `version`, did not come.
    pub(crate) fn not_fetched(
        &mut self,
        root: &SyncRoot,
        (item, path, version): (&RemoteItem, &Path, &str),
        trouble: Trouble,
    ) -> Result<End, Halt> {
        let id = item.id.as_str();
        let service = self.drive.service();
        let (group, detail, retry) = match trouble {
            Trouble::Disk(error) => {
                return self.failed(root, &error, id, path, version, Group::Unreadable);
            }
            Trouble::Drive(FetchError::Cancelled) => return Ok(End::Not),
            Trouble::Drive(FetchError::Changed) => {
                if !self.became_stale(id, version) {
                    return Ok(End::WaitsForFeed);
                }
                let detail =
                    format!("{service} lists this version, but does not have it any more.");
                (Group::TryLater, Some(detail), Retry::Soon)
            }
            Trouble::Drive(FetchError::Drive(DriveError::Failed(what))) => {
                (Group::TryLater, Some(what), Retry::Soon)
            }
            Trouble::Drive(FetchError::Drive(error)) => return Err(Halt::Drive(error)),
            Trouble::Drive(FetchError::Interrupted) => (Group::TryLater, None, Retry::Soon),
            Trouble::Drive(FetchError::Differs { try_later: true }) => {
                (Group::TryLater, None, Retry::Later)
            }
            Trouble::Drive(FetchError::Refused) => (
                Group::NotAsListed,
                Some(format!("{service} refuses to send this file.")),
                Retry::WhenChanged,
            ),
            Trouble::Drive(FetchError::Malware) => (
                Group::Malware,
                Some(format!("{service} says this file holds malware or spam.")),
                Retry::WhenChanged,
            ),
            Trouble::Drive(FetchError::NotOffered) => (Group::NotOffered, None, Retry::WhenChanged),
            Trouble::Drive(FetchError::TooOften) => (
                Group::TryLater,
                Some(
                    "Too many people downloaded it lately. Asya Drive tries again in some hours."
                        .to_owned(),
                ),
                Retry::Later,
            ),
            // The rest is what is sent and is not the file.
            Trouble::Drive(_) => (Group::NotAsListed, None, Retry::WhenChanged),
        };
        let now = self.now();
        self.issues.meet(
            key(Some(id), path),
            group,
            path,
            detail,
            Some(version.to_owned()),
            retry,
            now,
        );
        if group == Group::Malware {
            self.issues.was_going(&key(Some(id), path), Way::Down);
        }
        Ok(End::Waits)
    }

    /// Gives a finished download its name.
    fn put(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        step: &Step,
        job: Job,
        ready: &ReadyFile,
        fetched: &Fetched,
    ) -> Result<End, Halt> {
        let Job {
            mut entry,
            item,
            path,
            ..
        } = job;
        let Some(update) = update_for(
            step,
            Some(&RemoteId::new(item.id.as_str())),
            None,
            self.now(),
            &run.made,
        ) else {
            return Ok(End::Not);
        };
        entry.take(ready.record());
        entry.coming = Some(coming(&item, &update, fetched));
        self.journal.write(root.record().id, &entry)?;
        let Some(target) = entry.target() else {
            return Ok(End::Not);
        };
        // It took its time.
        if !self.are_marked_as_scanned(root, run, &step.action) {
            self.partials.insert(entry.item.clone(), entry);
            return Ok(End::Not);
        }
        let expected = match &step.action {
            // A file of which nobody can tell whether its content is here is treated as the user's.
            Action::Replace { local, .. }
            | Action::KeepBoth { local, .. }
            | Action::Fetch { local, .. } => {
                let Some(state) = run.file_now(*local) else {
                    return Ok(End::Not);
                };
                Some(state)
            }
            _ => None,
        };
        if let (Action::KeepBoth { at, .. } | Action::Fetch { at, .. }, Some(expected)) =
            (&step.action, &expected)
            && expected.size == fetched.size
            && let Some(end) = self.same_twice(root, (run, step), &item, at, expected, fetched)?
        {
            if end == End::Done {
                self.discard(root, &entry)?;
            }
            return Ok(end);
        }
        if !self.adopt(step)? {
            return Ok(End::Not);
        }
        if let Some(forget) = &update.forget {
            self.forget(forget)?;
        }
        crate::step("give a download its name").map_err(Halt::Database)?;
        let done = match &expected {
            None => root.place(ready, &target).map(|placed| {
                if placed.touched {
                    Recovered::PlacedThenEdited(Some(placed.synced))
                } else {
                    Recovered::Placed(placed.synced)
                }
            }),
            Some(expected) => {
                root.replace(ready, &target, expected)
                    .map(|replaced| Recovered::Exchanged {
                        new: Some(replaced.new),
                        previous: replaced.previous,
                    })
            }
        };
        let version = entry.version.clone();
        let id = item.id.as_str();
        // From here a step cut short and one that was not come to their end by the same way.
        match done {
            Ok(stand) => match self.finish(root, &entry, stand)? {
                Stands::Done => {
                    self.stale.remove(id);
                    Ok(End::Done)
                }
                Stands::NotPlaced | Stands::Lost => Ok(End::Not),
            },
            // It may have got the name or not: the disk says.
            Err(error @ DiskError::Io { .. }) => {
                let stand = match root.recover(ready.record(), &target, expected.as_ref()) {
                    Ok(stand) => stand,
                    Err(error) => {
                        return self.failed(root, &error, id, &path, &version, Group::Unreadable);
                    }
                };
                match self.finish(root, &entry, stand)? {
                    Stands::Done => Ok(End::Done),
                    Stands::NotPlaced => {
                        // The disk may have failed to take the content.
                        self.discard(root, &entry)?;
                        self.failed(root, &error, id, &path, &version, Group::Unreadable)
                    }
                    Stands::Lost => Ok(End::Not),
                }
            }
            // Nothing got the name. The file is good still, for the next plan.
            Err(error) => {
                self.partials.insert(entry.item.clone(), entry);
                self.failed(root, &error, id, &path, &version, Group::StillHere)
            }
        }
    }

    /// Records a file that was changed on both sides and is the same on both; `None` when it is not
    /// the same.
    fn same_twice(
        &mut self,
        root: &SyncRoot,
        (run, step): (&Run<'_>, &Step),
        item: &RemoteItem,
        at: &LocalPath,
        expected: &FileState,
        fetched: &Fetched,
    ) -> Result<Option<End>, Halt> {
        let Some(at) = convert::rel_path(&at.path()) else {
            return Ok(Some(End::Not));
        };
        let Some(hash) = self.hash(root, &at, expected)? else {
            return Ok(Some(End::Not));
        };
        if hash != fetched.hash {
            return Ok(None);
        }
        // What was read, which may be newer than what the scan saw.
        let Some((read, _)) = self.hashes.get(&expected.identity) else {
            return Ok(Some(End::Not));
        };
        let facts = BaseFacts {
            kind: BaseKind::File,
            size: item.size,
            hash: item.hash.clone(),
            etag: item.etag.clone(),
            ctag: item.ctag.clone(),
            modified_ms: item.modified_ms,
            local: convert::kept_file(read),
            local_hash: Some(hash),
            online: None,
            altered: false,
        };
        match update_for(
            step,
            Some(&RemoteId::new(item.id.as_str())),
            Some(facts),
            self.now(),
            &run.made,
        ) {
            Some(update) => self.write(&update).map(Some),
            None => Ok(Some(End::Not)),
        }
    }

    /// Moves what a step names to the trash: all of it as the plan saw it, or nothing.
    fn trash(&mut self, root: &SyncRoot, run: &Run<'_>, step: &Step) -> Result<End, Halt> {
        let Action::TrashLocal {
            local,
            at,
            contents,
            copies,
            why,
        } = &step.action
        else {
            return Ok(End::Not);
        };
        // The drive was asked meanwhile. And what has no content never goes to the trash: whoever restored it
        // would have an empty file.
        let mut goes = std::iter::once(local).chain(contents);
        if goes.any(|entry| run.here.tree.get(*entry).online.is_some())
            || !self.are_marked_as_scanned(root, run, &step.action)
        {
            return Ok(End::Not);
        }
        for (local, remote) in copies {
            let (Some(state), Some(path)) = (run.file_now(*local), run.path_now(*local)) else {
                return Ok(End::Not);
            };
            let there = run.there.tree.get(*remote).hash.clone();
            let here = self.hash(root, &path, &state)?;
            let is_copy = here.is_some()
                && here.as_deref() == there.as_ref().map(asya_drive_sync::Hash::as_str);
            if !is_copy || self.as_seen(run, *remote)?.is_none() {
                return Ok(End::Not);
            }
        }
        let (Some(item), Some(path)) = (run.item_now(*local), convert::rel_path(&at.path())) else {
            return Ok(End::Not);
        };
        let Some(inside) = inside(root, run, &path, contents) else {
            return Ok(End::Not);
        };
        let Some(mut update) = update_for(step, None, None, self.now(), &run.made) else {
            return Ok(End::Not);
        };
        crate::step("mark what is about to be deleted").map_err(Halt::Database)?;
        self.database
            .store()
            .mark_removing(self.root, &update.remove, Some(Side::Local))?;
        if let Some(forget) = update.forget.take() {
            self.forget(&forget)?;
        }
        // Nothing of a download that is not to be gone on with here keeps the folder.
        self.discard_below(root, &path)?;
        let notice = self.leaves(root, &at.path(), &path, item.identity())?;
        let trash = self.settings.trash.clone();
        let result = match &item {
            Item::File(state) => root.trash_file(&trash, &path, state),
            item => root.trash_folder(&trash, &path, &item.identity(), &mut |event| {
                accepts(&inside, &event)
            }),
        };
        // The error, and what is known of the item.
        let (error, end) = match result {
            Ok(trashed) => {
                self.note_trashed(&trashed)?;
                (None, left_as(&trashed))
            }
            // It is there, or in the trash.
            Err(error @ DiskError::Io { .. }) => match root.look(&path) {
                Ok(None) => (None, Left::Unseen),
                Ok(Some(found)) if found.identity() == item.identity() => (Some(error), Left::Well),
                _ => (Some(error), Left::Unseen),
            },
            Err(error) => (Some(error), Left::Well),
        };
        let is_there = end == Left::Well;
        self.left(root, &notice, end)?;
        if let Some(error) = error {
            // Else the mark stays: should it be in the trash, its absence is not the user's doing.
            if is_there {
                crate::step("take a mark back").map_err(Halt::Database)?;
                self.database
                    .store()
                    .mark_removing(self.root, &update.remove, None)?;
            }
            let id = step.id.as_ref().map_or("", RemoteId::as_str);
            return self.failed(root, &error, id, &at.path(), "", Group::StillHere);
        }
        // Of a folder that is no longer synced only the end is told.
        let is_part = |id: &RemoteId| {
            let item = run.there.based(id);
            item.is_some_and(|item| run.there.is_left_out(&item.parent))
        };
        if *why == Why::Excluded && run.there.leaves_with(step).is_some() {
            self.did(Done::RemovedHere { stayed: 0 }, at.path());
        } else if *why != Why::Excluded || !step.id.as_ref().is_some_and(is_part) {
            self.did(Done::Trashed, at.path());
        }
        self.write(&update)
    }

    /// Removes what is left of downloads into `folder` or a folder in it.
    fn discard_below(&mut self, root: &SyncRoot, folder: &RelPath) -> Result<(), Halt> {
        let below: Vec<Entry> = self
            .partials
            .extract_if(|_, entry| {
                let place = entry.folder();
                place.is_some_and(|place| place.as_path().starts_with(folder.as_path()))
            })
            .map(|(_, entry)| entry)
            .collect();
        for entry in below {
            self.discard(root, &entry)?;
        }
        Ok(())
    }

    /// Removes what is left of downloads no step of `plan` wants.
    pub(crate) fn discard_unwanted(
        &mut self,
        root: &SyncRoot,
        (there, here): (&There, &Here),
        plan: &Plan,
    ) -> Result<(), Halt> {
        if self.partials.is_empty() {
            return Ok(());
        }
        let wanted: BTreeMap<&str, PathBuf> = plan
            .steps
            .iter()
            .filter_map(|step| match &step.action {
                // Its content goes into the file itself, not into one with a temporary name.
                Action::Fetch { local, .. } if here.tree.get(*local).online.is_some() => None,
                Action::Download { remote, .. }
                | Action::Replace { remote, .. }
                | Action::KeepBoth { remote, .. }
                | Action::Fetch { remote, .. } => Some((
                    there.tree.get(*remote).id.as_str(),
                    remote_path(there, *remote),
                )),
                _ => None,
            })
            .collect();
        for (id, entry) in std::mem::take(&mut self.partials) {
            if !wanted.contains_key(id.as_str()) {
                self.discard(root, &entry)?;
            }
        }
        Ok(())
    }
}

/// What the base is to know of a download once it has its name.
fn coming(item: &RemoteItem, update: &BaseUpdate, fetched: &Fetched) -> Coming {
    let text = |id: &Option<ItemId>| id.as_ref().map(|id| id.as_str().to_owned());
    Coming {
        id: item.id.as_str().to_owned(),
        forget: text(&update.forget),
        replaces: text(&update.replaces),
        place: update
            .place
            .as_ref()
            .map(|(folder, name)| (folder.as_str().to_owned(), name.clone())),
        size: item.size,
        hash: item.hash.clone(),
        etag: item.etag.clone(),
        ctag: item.ctag.clone(),
        modified_ms: item.modified_ms,
        local_hash: fetched.hash.clone(),
    }
}

/// A download gone on with: its line, and its [`Files`].
type Begun = (
    Entry,
    asya_drive_local::TempFile,
    Option<asya_drive_local::LocalFile>,
);

type Files = (
    asya_drive_local::TempFile,
    Option<asya_drive_local::LocalFile>,
);

/// The temporary file of `entry`, for writing and, when it holds something, for reading.
fn open_again(root: &SyncRoot, entry: &Entry) -> Option<Files> {
    let record = entry.record()?;
    let path = record.folder.join(record.name.as_name());
    // To read it first: on Windows what is open for writing, also by us, counts as being written to.
    let file = root.open_file(&path, None).ok()?;
    let temp = root.resume_temp(&record).ok()?;
    if temp.size().ok()? == 0 {
        return Some((temp, None));
    }
    (file.state().identity == record.identity).then_some((temp, Some(file)))
}

/// What a folder is to hold, by the path in it; `None` when something of it is not there.
fn inside(
    root: &SyncRoot,
    run: &Run<'_>,
    folder: &RelPath,
    contents: &[LocalRef],
) -> Option<HashMap<PathBuf, Item>> {
    let mut inside = HashMap::with_capacity(contents.len());
    for entry in contents {
        let (path, item) = (run.path_now(*entry)?, run.item_now(*entry)?);
        if root.look(&path).ok()??.identity() != item.identity() {
            return None;
        }
        let relative = path.as_path().strip_prefix(folder.as_path()).ok()?;
        inside.insert(relative.to_owned(), item);
    }
    Some(inside)
}

/// Whether what is in a folder may go with it: only what the plan saw, unchanged.
fn accepts(inside: &HashMap<PathBuf, Item>, event: &ScanEvent<'_>) -> bool {
    match event {
        ScanEvent::Folder { path, state } => inside
            .get(path.as_path())
            .is_some_and(|item| item.identity() == state.identity),
        ScanEvent::File {
            folder,
            name,
            state,
        } => inside
            .get(folder.join(name).as_path())
            .and_then(Item::as_file)
            .is_some_and(|then| state.is_untouched(then)),
        ScanEvent::FolderEnd { .. } => true,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_left_is_known_only_with_every_size() {
        assert_eq!(and_left(Some(5), Some(10), 4), Some(11));
        assert_eq!(and_left(Some(5), Some(1), 4), Some(5), "it grew meanwhile");
        assert_eq!(and_left(Some(5), None, 4), None);
        assert_eq!(and_left(None, Some(10), 0), None);
        assert_eq!(and_left(Some(1), Some(u64::MAX), 0), Some(u64::MAX));
    }

    #[test]
    fn nobody_waits_for_a_message_that_cannot_come() {
        let full = REQUESTS_AT_A_TIME;
        for (out, is_halted, ready_here, ready_to_ask, waits) in [
            (0, false, false, false, false),
            (0, false, false, true, false),
            (0, true, false, false, false),
            (1, false, false, false, true),
            (1, false, false, true, false),
            (1, false, true, false, false),
            (1, true, true, true, true),
            (full, false, false, true, true),
            (full, false, true, true, false),
        ] {
            assert_eq!(
                has_to_wait((out, full), is_halted, ready_here, ready_to_ask),
                waits,
                "{out} under way, {is_halted}, {ready_here}, {ready_to_ask}"
            );
        }
    }

    #[test]
    fn neither_direction_keeps_the_other_waiting() {
        let mut ready = Ready {
            steps: &[],
            fetches: BTreeSet::from([1, 2]),
            others: BTreeSet::from([5, 6]),
        };
        assert_eq!(ready.next(0, 0, 4), Some(5));
        assert_eq!(ready.next(0, 1, 4), Some(1));
        assert_eq!(ready.next(1, 1, 4), Some(5));
        assert_eq!(ready.next(3, 0, 4), Some(5));
        ready.others.clear();
        assert_eq!(ready.next(3, 0, 4), Some(1));
        assert_eq!(ready.next(4, 0, 4), None);
    }

    /// Rule 9 of §7: what a program waits for has the line nearly for itself, and the plan does not stand still.
    #[test]
    fn one_transfer_at_a_time_while_a_program_waits() {
        let ready = Ready {
            steps: &[],
            fetches: BTreeSet::from([1, 2]),
            others: BTreeSet::new(),
        };
        assert_eq!(ready.next(0, 0, WHILE_A_PROGRAM_WAITS), Some(1));
        assert_eq!(ready.next(1, 0, WHILE_A_PROGRAM_WAITS), None);
        assert!(has_to_wait((1, WHILE_A_PROGRAM_WAITS), false, false, true));
        assert!(!has_to_wait((0, WHILE_A_PROGRAM_WAITS), false, false, true));
    }

    #[test]
    fn a_database_that_failed_outweighs_everything_and_a_stop_all_the_rest() {
        let database = || Halt::Database("full".to_owned());
        let mut halt = None;
        for (why, then) in [
            (Halt::DiskFull, Halt::DiskFull),
            (Halt::Drive(DriveError::Offline), Halt::DiskFull),
            (Halt::Stop, Halt::Stop),
            (Halt::DiskFull, Halt::Stop),
            (database(), database()),
            (Halt::Stop, database()),
        ] {
            halt_for(&mut halt, why);
            assert_eq!(halt, Some(then));
        }
    }
}
