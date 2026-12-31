//! The steps that change the drive. Each is made only from the version of the item the plan saw, and
//! ends in the drive's tree and in the base together ([`Store::record_own_step`]).
//!
//! # When the answer is lost
//!
//! Before anything is sent, the state database has what tells the change later: what is adopted or
//! forgotten, a name given for a moment, what is about to be deleted, and of whatever makes something
//! new a record of its own ([`under_way`](crate::under_way)). An answer that never came, because of
//! the network, a crash or a stop, leaves the change made or not made. Nothing is assumed: before the
//! next plan the change feed has told, or the drive is asked for what the record says; and where the
//! plan has the same step again, the drive looks whether it holds the result already before it makes
//! anything ([`Drive`]). So there is one item afterwards, never two.
//!
//! [`Store::record_own_step`]: asya_drive_state::Store::record_own_step

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use asya_drive_local::{
    Absent, FileState, Identity, Item, LocalFile, Missing, NoAbsence, SyncRoot,
};
use asya_drive_portable::join_below;
use asya_drive_state::{
    BaseFacts, BaseKind, BaseUpdate, DeltaItem, Error as StateError, GivenName, Interim, ItemId,
    ItemKind, OwnChange, RemoteEntry, RemoteItem, Side, Tombstone,
};
use asya_drive_sync::{
    Action, Choice, LocalPath, LocalRef, RemoteFolder, RemoteId, RemoteRef, Step,
};
use tokio::{
    runtime::Handle,
    sync::{Notify, watch},
};

use crate::{
    convert,
    drive::{
        Drive, DriveError, Known, Place, Recycled, Refusal, Relocation, Source, Upload, UploadTo,
        Wrote, holds_only,
    },
    execute::{Brought, End, Off, Report, Run, cut_off, update_for},
    issues::{Group, Retry, Way, key},
    scan::{Found, version_of},
    trash::{self, Went, gone_as},
    under_way::{Keeper, folder_name, new_name},
    view::{Done, Transfer},
    worker::{Halt, Worker},
    writes,
};

/// What the issue of a folder that takes nothing has for a version.
pub(crate) const INTO: &str = "into";
/// How many different new things a folder refuses before it counts as refusing all of them.
const REFUSALS: usize = 2;

/// How long the change feed may take to let a change of ours be recorded. After that it is recorded
/// all the same: a page that is older than the change costs a needless step at worst, and the next
/// one is newer.
const FEED_WITHIN: Duration = Duration::from_secs(10);

/// What a change is about: for the user, and for trying it again.
#[derive(Debug, Clone)]
struct About {
    /// The issue's name.
    key: String,
    /// The name under which the change feed is waited for: the item's id, when it has one.
    waits: String,
    /// The same while the feed has to tell who has the name that the item is to get; `None` when it
    /// gets none. That says nothing of the item itself, whose content goes on.
    waits_for_name: Option<String>,
    path: PathBuf,
    /// Another one is tried at once.
    version: String,
    /// The folder and the name it is to have on the drive, when it is to get one.
    to: Option<(RemoteId, String)>,
    /// What the file is called here that has that name there, when that is another one.
    numbered: Option<String>,
    /// The folder of a site's library that it is put into, or is deleted from: it waits while that takes nothing.
    folder: Option<ItemId>,
    /// It is new in it.
    is_new: bool,
}

impl About {
    fn new(id: Option<&str>, path: PathBuf, version: String) -> Self {
        let key = key(id, &path);
        let waits = id.map_or_else(|| key.clone(), str::to_owned);
        Self {
            waits_for_name: Some(format!("{waits} name")),
            waits,
            key,
            path,
            version,
            to: None,
            numbered: None,
            folder: None,
            is_new: false,
        }
    }

    /// The same for something in `folder` of a library, `is_new` there.
    fn in_folder(self, folder: Option<ItemId>, is_new: bool) -> Self {
        Self {
            folder,
            is_new,
            ..self
        }
    }

    /// The same for a change that gives no name.
    fn of_no_name(self) -> Self {
        Self {
            waits_for_name: None,
            ..self
        }
    }
}

/// Why a name that the drive's folder has already is refused, for the user: also when nothing here is called so.
fn name_taken(service: &str, about: &About) -> String {
    let own = about.to.as_ref().map(|(_, name)| name.as_str());
    let is_called = |name: &str| about.path.file_name() == Some(name.as_ref());
    match (&about.numbered, own) {
        (Some(other), _) => format!(
            "{service} has another item with this name. On this computer that one is called \u{201c}{other}\u{201d}."
        ),
        (None, Some(own)) if !is_called(own) => format!(
            "It is called \u{201c}{own}\u{201d} on {service}, and another item there has this name."
        ),
        _ => format!("{service} has another item with this name."),
    }
}

/// The issue's name of what is wrong with the content of the item `id`, apart from its name's.
pub(crate) fn content_key(id: &str) -> String {
    format!("{}+", key(Some(id), Path::new("")))
}

/// A change whose answer is awaited.
#[derive(Debug)]
pub(crate) struct Sent {
    about: About,
    change: Change,
}

#[derive(Debug)]
enum Change {
    Folder {
        identity: Identity,
        /// What its record is called ([`Keeper`]).
        record: String,
    },
    File {
        /// The item it is a new version of.
        seen: Option<RemoteItem>,
        file: FileState,
        hash: String,
        /// What its record is called.
        record: String,
        progress: Arc<AtomicU64>,
    },
    Move {
        seen: RemoteItem,
        from: PathBuf,
        interim: bool,
        /// What it is called here from now on, when it gets another name on the drive.
        here: Option<String>,
    },
    Delete(Box<Deletion>),
}

/// A deletion on the drive: all of it as the plan saw it.
#[derive(Debug)]
struct Deletion {
    seen: RemoteItem,
    /// The deepest first.
    contents: Vec<RemoteItem>,
    absent: Vec<Absent>,
    /// Which of `absent` each of `contents` is.
    proofs: Vec<usize>,
    update: BaseUpdate,
    /// How many of `contents` were asked for so far, where each goes by itself.
    asked: usize,
    /// Those that are in the trash.
    inside: Vec<ItemId>,
    /// What went along, unseen ([`Went::along`]).
    along: Vec<DeltaItem>,
}

/// How many of a folder's contents go to the trash one after the other before it is looked again whether
/// the folder is still gone here.
const TOGETHER: usize = 8;

impl Deletion {
    /// The item and what is in it, as the drive is asked to delete them.
    fn known(&self) -> (Known, Vec<Known>) {
        let contents = self.contents.iter().map(convert::known).collect();
        (convert::known(&self.seen), contents)
    }

    /// Up to where `contents` go next, and what has to be gone here for that: of a large folder all of it
    /// at first and at last, and in between the folder itself and what goes now.
    fn next(&self, goes_each: bool) -> (usize, Vec<&Absent>) {
        let all = self.contents.len();
        if !goes_each {
            return (all, self.absent.iter().collect());
        }
        let to = all.min(self.asked + TOGETHER);
        if self.asked == 0 || to == all {
            return (to, self.absent.iter().collect());
        }
        let now = self.proofs[self.asked..to].iter();
        let top = self.absent.first().into_iter();
        let now = now.filter_map(|at| self.absent.get(*at));
        (to, top.chain(now).collect())
    }
}

impl Sent {
    /// What its record is called, when it makes something new.
    fn record(&self) -> Option<&str> {
        match &self.change {
            Change::Folder { record, .. } | Change::File { record, .. } => Some(record),
            Change::Move { .. } | Change::Delete(_) => None,
        }
    }

    /// How the upload stands, when it is one.
    pub(crate) fn transfer(&self) -> Option<Transfer> {
        let Change::File { file, progress, .. } = &self.change else {
            return None;
        };
        Some(Transfer {
            path: self.about.path.clone(),
            is_upload: true,
            received: progress.load(Ordering::Relaxed).min(file.size),
            total: Some(file.size),
        })
    }
}

/// What a folder of a library refused that was new in it, by the issues' names.
#[derive(Debug, Default)]
pub(crate) struct Refused {
    /// Since it took something the last time; the one refused last at the end.
    since: Vec<String>,
    /// Before that. It takes others, so these are refused for a reason of their own and say nothing of the folder.
    alone: HashSet<String>,
}

impl Refused {
    /// Leaves out what `is_new` says is not to go there any more. Whether anything is left.
    fn keep(&mut self, is_new: impl Fn(&String) -> bool) -> bool {
        self.since.retain(&is_new);
        self.alone.retain(&is_new);
        !self.since.is_empty() || !self.alone.is_empty()
    }

    /// `name` was refused. Whether that, with what was refused before, says it of the folder.
    fn note(&mut self, name: &str) -> bool {
        if self.alone.contains(name) {
            return false;
        }
        self.since.retain(|one| one != name);
        self.since.push(name.to_owned());
        self.since.len() >= REFUSALS
    }

    /// The folder took something.
    fn took(&mut self) {
        self.alone.extend(self.since.drain(..));
    }

    /// When it is the turn of `name` to show whether the folder takes anything: first what it has not refused yet, then
    /// what it refused the longest ago.
    fn turn(&self, name: &str) -> usize {
        if self.alone.contains(name) {
            return self.since.len() + 1;
        }
        let at = self.since.iter().position(|one| one == name);
        at.map_or(0, |at| at + 1)
    }
}

/// Why an upload has no answer.
#[derive(Debug)]
pub(crate) enum NotSent {
    /// It was called off.
    CalledOff,
    /// What it needs after a restart cannot be kept.
    Database(String),
    Drive(DriveError),
}

/// Whether the step changes the drive.
pub(crate) fn is_for_the_drive(action: &Action) -> bool {
    matches!(
        action,
        Action::CreateRemoteFolder { .. }
            | Action::MoveRemote { .. }
            | Action::Upload { .. }
            | Action::Update { .. }
            | Action::DeleteRemote { .. }
    )
}

/// The file of an upload.
struct Content(LocalFile);

impl Source for Content {
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()> {
        let read = self
            .0
            .read_at(buffer, offset)
            .map_err(|error| io::Error::other(error.to_string()))?;
        if read == buffer.len() {
            Ok(())
        } else {
            Err(io::ErrorKind::UnexpectedEof.into())
        }
    }
}

/// An upload to do, on a thread of its own.
struct Sending {
    upload: Upload,
    /// What is known of it from before.
    session: Option<String>,
    content: Arc<Content>,
    progress: Arc<AtomicU64>,
    keeper: Keeper,
}

/// Sends a file, once it is written down that it is about to be. **This blocks.** It ends soon after
/// `off` says so.
fn run<D: Drive>(
    drive: &D,
    runtime: &Handle,
    sending: Sending,
    mut off: watch::Receiver<Off>,
) -> Result<Wrote, NotSent> {
    let Sending {
        mut upload,
        session,
        content,
        progress,
        mut keeper,
    } = sending;
    let (size, session) = (upload.size, session.as_deref());
    let failed: Mutex<Option<String>> = Mutex::new(None);
    let has_failed = Notify::new();
    let done = runtime.block_on(async {
        let ready = tokio::select! {
            biased;
            _ = off.wait_for(|off| off.stops(size)) => None,
            ready = keeper.ready(drive, session, "send a file") => Some(ready),
        };
        let Some(ready) = ready else {
            return Err(NotSent::CalledOff);
        };
        let own = ready?;
        if let UploadTo::New { id, .. } = &mut upload.to {
            *id = own;
        }
        let keep = |session: Option<&str>| {
            if let Err(what) = keeper.keep(session) {
                *failed.lock().unwrap_or_else(PoisonError::into_inner) = Some(what);
                has_failed.notify_one();
            }
        };
        let sent = |bytes| progress.store(bytes, Ordering::Relaxed);
        tokio::select! {
            biased;
            () = has_failed.notified() => Err(NotSent::CalledOff),
            _ = off.wait_for(|off| off.stops(size)) => Err(NotSent::CalledOff),
            done = drive.upload(&upload, session, &content, &keep, &sent) => {
                done.map_err(NotSent::Drive)
            }
        }
    });
    let failed = failed.lock().unwrap_or_else(PoisonError::into_inner).take();
    failed.map_or(done, |what| Err(NotSent::Database(what)))
}

/// `items`, what is in a folder before the folder.
fn deepest_first(items: Vec<RemoteItem>) -> Vec<RemoteItem> {
    let parents: HashMap<ItemId, Option<ItemId>> = items
        .iter()
        .map(|item| (item.id.clone(), item.parent.clone()))
        .collect();
    let depth = |item: &RemoteItem| {
        let (mut depth, mut at) = (0, item.parent.as_ref());
        // Were they in a circle, it would end here.
        while let Some(above) = at.and_then(|at| parents.get(at))
            && depth <= parents.len()
        {
            depth += 1;
            at = above.as_ref();
        }
        depth
    };
    let mut items: Vec<(usize, RemoteItem)> =
        items.into_iter().map(|item| (depth(&item), item)).collect();
    items.sort_by_key(|(depth, _)| std::cmp::Reverse(*depth));
    items.into_iter().map(|(_, item)| item).collect()
}

fn gone(seen: &RemoteItem) -> OwnChange {
    OwnChange {
        item: DeltaItem::Deleted(Tombstone {
            id: seen.id.clone(),
            parent: seen.parent.clone(),
            name: seen.name.clone(),
            kind: seen.kind,
        }),
        seen: Some(seen.clone()),
    }
}

/// Where the drive has what is called `name` in `folder`, relative to the sync folder.
fn path_there(run: &Run<'_>, folder: &RemoteFolder, name: &str) -> PathBuf {
    let mut names = Vec::new();
    let mut top = PathBuf::new();
    match folder {
        RemoteFolder::Id(id) => {
            let mut at = Some(id);
            while let Some((above, name)) = at.and_then(|at| run.there.folders.get(at))
                && names.len() < asya_drive_local::PATH_MAX
            {
                names.push(name.as_str());
                at = above.as_ref();
            }
        }
        RemoteFolder::MadeBy(step) => {
            let made = run.plan.steps.get(step.0 as usize);
            if let Some(Action::CreateRemoteFolder { from, .. }) = made.map(|step| &step.action) {
                top = from.path();
            }
        }
    }
    let names = names.iter().rev().chain([&name]);
    names.fold(top, |path, name| join_below(&path, name.as_ref()))
}

impl<D: Drive> Worker<D> {
    /// Begins a step that changes the drive.
    pub(crate) fn start_there(
        &mut self,
        root: &SyncRoot,
        found: &Found,
        run: &mut Run<'_>,
        index: usize,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let plan = run.plan;
        let step = &plan.steps[index];
        match &step.action {
            Action::CreateRemoteFolder {
                local,
                from,
                parent,
                name,
            } => {
                let to = (parent, name.as_str());
                self.make_folder_there(root, run, index, (*local, from), to, brought)
            }
            Action::MoveRemote { remote, .. } => self.move_there(run, index, *remote, brought),
            Action::Upload {
                local,
                from,
                parent,
                name,
            } => {
                let Some(folder) = run.folder_id(parent) else {
                    return Ok(End::Not);
                };
                let place = Place {
                    folder,
                    name: name.clone(),
                };
                self.send(root, run, index, (*local, from), Ok(place), brought)
            }
            Action::Update {
                remote,
                local,
                from,
            } => {
                let id = run.there.tree.get(*remote).id.as_str();
                if self.is_stale(id) {
                    return Ok(self.waits_for_feed(&content_key(id)));
                }
                let Some(seen) = self.as_seen(run, *remote)? else {
                    return Ok(End::Not);
                };
                self.send(root, run, index, (*local, from), Err(seen), brought)
            }
            Action::DeleteRemote { remote, .. } => {
                self.delete_there(root, found, run, index, *remote, brought)
            }
            _ => Ok(End::Not),
        }
    }

    /// Whether `about` failed before and waits: for its time, or for the change feed.
    fn has_to_wait(&mut self, run: &Run<'_>, about: &About) -> Option<End> {
        let mut waits = [Some(&about.waits), about.waits_for_name.as_ref()].into_iter();
        if waits.any(|name| name.is_some_and(|name| self.is_stale(name))) {
            return Some(self.waits_for_feed(&about.key));
        }
        if self.is_refusing(run, about) {
            return Some(End::Waits);
        }
        let now = self.now();
        self.issues
            .defers(&about.key, &about.version, now)
            .then_some(End::Waits)
    }

    /// Whether the folder of `about` takes nothing new, and is not tried with this one. It is told once, and not each
    /// thing that waits for it.
    fn is_refusing(&mut self, run: &Run<'_>, about: &About) -> bool {
        let Some(folder) = &about.folder else {
            return false;
        };
        let probe = run.probes.get(folder);
        if probe == Some(&about.key) {
            return false;
        }
        let mark = content_key(folder.as_str());
        if self.issues.is_met_as(&mark, Group::NoPermission) {
            return true;
        }
        if !self.issues.is(&mark, Group::NoPermission) {
            return false;
        }
        let now = self.now();
        // Its time has come: one thing shows it for the others.
        self.issues.defers(&mark, INTO, now) || probe.is_some() && self.issues.goes_on(&mark)
    }

    /// For each folder of a library that is said to take nothing, the new thing in `run` that shows whether that is still
    /// so: one that it has not refused yet, else the one whose refusal is the longest ago.
    pub(crate) fn choose_probes(&mut self, run: &Run<'_>) -> HashMap<ItemId, String> {
        if !self.drive.is_library() {
            return HashMap::new();
        }
        let mut new: HashMap<ItemId, Vec<String>> = HashMap::new();
        for step in &run.plan.steps {
            if let Action::Upload { from, parent, .. }
            | Action::CreateRemoteFolder { from, parent, .. } = &step.action
                && let Some(folder) = run.folder_id(parent)
            {
                let name = key(None, &from.path());
                new.entry(folder).or_default().push(name);
            }
        }
        // What is not to go there any more says nothing of the folder.
        self.refused_in.retain(|folder, refused| {
            let new = new.get(folder);
            refused.keep(|name| new.is_some_and(|new| new.contains(name)))
        });
        let now = self.now();
        let mut probes = HashMap::new();
        for (folder, new) in new {
            let mark = content_key(folder.as_str());
            // Until its time has come nothing more is sent there: it would be refused as the last one was.
            if !self.issues.is(&mark, Group::NoPermission) || self.issues.is_waiting(&mark, now) {
                continue;
            }
            let refused = self.refused_in.get(&folder);
            let turn = |name: &String| refused.map_or(0, |refused| refused.turn(name));
            // What waits for a reason of its own shows nothing.
            let free = new.iter().filter(|name| !self.issues.is_waiting(name, now));
            if let Some(probe) = free.min_by_key(|name| turn(name)) {
                probes.insert(folder, probe.clone());
            }
        }
        probes
    }

    /// The plan is through: what was to show something and was not even begun leaves its turn to another.
    pub(crate) fn end_trying(&mut self, run: &Run<'_>) {
        if let Some(index) = run.trial.filter(|_| !run.has_tried)
            && let Action::Upload { local, .. } | Action::Update { local, .. } =
                &run.plan.steps[index].action
            && let Some(file) = run.file_now(*local)
        {
            self.pass_over(file.identity);
        }
        let now = self.now();
        for folder in run.probes.keys() {
            let mark = content_key(folder.as_str());
            // Else it would be due again at once.
            if !run.sent_into.contains(folder)
                && self.issues.is_met_as(&mark, Group::NoPermission)
                && !self.issues.is_waiting(&mark, now)
            {
                self.issues.is_put_off(&mark, now, writes::LONGEST_PAUSE);
            }
        }
    }

    /// The drive did not take something, for `what`. Of something new in a folder of a library that may be so for all of the
    /// folder, or for this alone: a name, a kind of file. Only the second one says it of the folder, which is told
    /// then, once for all, and tried again later.
    fn refuses(&mut self, about: &About, what: String) -> End {
        let Some(folder) = about.folder.as_ref().filter(|_| about.is_new) else {
            return self.refused(about, Refusal::NoPermission(what));
        };
        let mark = content_key(folder.as_str());
        let is_marked = self.issues.is(&mark, Group::NoPermission)
            || self.issues.is_met_as(&mark, Group::NoPermission);
        let refused = self.refused_in.entry(folder.clone()).or_default();
        if !refused.note(&about.key) && !is_marked {
            return self.refused(about, Refusal::NoPermission(what));
        }
        for name in &refused.since {
            self.issues.is_over(name);
        }
        let now = self.now();
        self.issues.meet(
            mark,
            Group::NoPermission,
            writes::folder_of(&about.path),
            Some(what),
            Some(INTO.to_owned()),
            Retry::Later,
            now,
        );
        End::Waits
    }

    /// Something new is in the folder of `about`: it takes what comes.
    fn took(&mut self, about: &About) {
        if let Some(folder) = about.folder.as_ref().filter(|_| about.is_new) {
            if let Some(refused) = self.refused_in.get_mut(folder) {
                refused.took();
            }
            let mark = content_key(folder.as_str());
            if self.issues.is(&mark, Group::NoPermission)
                || self.issues.is_met_as(&mark, Group::NoPermission)
            {
                self.issues.is_over(&mark);
            }
        }
    }

    /// The folder of a library, for [`About::in_folder`]; of any other drive each item is told by itself.
    fn of_library(&self, folder: Option<ItemId>) -> Option<ItemId> {
        folder.filter(|_| self.drive.is_library())
    }

    /// Whether the file or folder `who`, about to be made on the drive with the record `record`, may be
    /// there already under another name: it was asked for under that, and the drive could not say yet
    /// what became of it. It waits then, or the drive would have it twice.
    fn may_be_there(&mut self, about: &About, who: Identity, record: &str) -> Option<End> {
        let unanswered = self.unanswered.get(&who)?;
        if unanswered.record == record {
            // The same request again finds it.
            return None;
        }
        let Some(what) = unanswered.what.clone() else {
            return Some(End::Not);
        };
        Some(self.told(about, Group::TryLater, Some(what), Retry::Soon))
    }

    /// The change feed has to tell something first. What the user was told of already goes on.
    pub(crate) fn waits_for_feed(&mut self, key: &str) -> End {
        if self.issues.goes_on(key) {
            End::Waits
        } else {
            End::WaitsForFeed
        }
    }

    /// Runs `work`, whose answer [`take_there`](Self::take_there) gets.
    fn request(
        &mut self,
        run: &Run<'_>,
        index: usize,
        otherwise: fn() -> Brought,
        work: impl Future<Output = Brought> + Send + 'static,
        brought: &mut Vec<(usize, Brought)>,
    ) {
        if self.one_by_one {
            brought.push((index, self.runtime.block_on(work)));
            return;
        }
        let report = Report::new(&self.sender, index, otherwise);
        let mut off = run.off.subscribe();
        self.runtime.spawn(async move {
            let what = tokio::select! {
                what = work => what,
                _ = off.wait_for(|off| off.all) => otherwise(),
            };
            report.done(what);
        });
    }

    fn make_folder_there(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        (local, from): (LocalRef, &LocalPath),
        (parent, name): (&RemoteFolder, &str),
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let into = self.of_library(run.folder_id(parent));
        let mut about = About::new(None, from.path(), String::new()).in_folder(into, true);
        if let Some(end) = self.has_to_wait(run, &about) {
            return Ok(end);
        }
        let (Some(Item::Folder(expected)), Some(path), Some(folder)) = (
            run.item_now(local),
            convert::rel_path(&from.path()),
            run.folder_id(parent),
        ) else {
            return Ok(End::Not);
        };
        let record = folder_name(folder.as_str(), name);
        if let Some(end) = self.may_be_there(&about, expected.identity, &record) {
            return Ok(end);
        }
        match root.look(&path) {
            Ok(Some(Item::Folder(now))) if now.identity == expected.identity => {}
            Ok(_) => return Ok(End::Not),
            Err(error) => {
                return self.failed(root, &error, "", &about.path, "", Group::Unreadable);
            }
        }
        if let Some(forget) = &run.plan.steps[index].base.forget
            && let Ok(forget) = ItemId::new(forget.as_str())
        {
            self.forget(&forget)?;
        }
        let to = Place {
            folder,
            name: name.to_owned(),
        };
        about.to = Some((convert::remote_id(&to.folder), to.name.clone()));
        let place = (&self.database, self.root);
        let mut keeper = Keeper::of_folder(place, &to, expected.identity, self.now());
        let change = Change::Folder {
            identity: expected.identity,
            record,
        };
        run.sent_into.extend(about.folder.clone());
        run.sent.insert(index, Sent { about, change });
        let drive = Arc::clone(&self.drive);
        let work = async move {
            match keeper.ready(&*drive, None, "make a folder there").await {
                Ok(id) => Brought::Wrote(drive.create_folder(&to, id.as_ref()).await),
                Err(why) => Brought::Sent(Err(why)),
            }
        };
        self.request(run, index, || Brought::Wrote(Err(cut_off())), work, brought);
        Ok(End::Running)
    }

    fn move_there(
        &mut self,
        run: &mut Run<'_>,
        index: usize,
        remote: RemoteRef,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let step = &run.plan.steps[index];
        let Action::MoveRemote {
            parent,
            name,
            interim,
            ..
        } = &step.action
        else {
            return Ok(End::Not);
        };
        let from = crate::worker::remote_path(run.there, remote);
        let path = match (parent, &run.there.tree.get(remote).parent) {
            (Some(parent), _) => path_there(run, parent, name),
            (None, Some(own)) => path_there(run, &RemoteFolder::Id(own.clone()), name),
            (None, None) => return Ok(End::Not),
        };
        let id = run.there.tree.get(remote).id.as_str();
        let into = parent.as_ref().and_then(|parent| run.folder_id(parent));
        let into = self.of_library(into);
        let mut about =
            About::new(Some(id), path, format!("{parent:?} {name}")).in_folder(into, true);
        if let Some(end) = self.has_to_wait(run, &about) {
            return Ok(end);
        }
        let folder = match parent {
            Some(parent) => match run.folder_id(parent) {
                Some(folder) => Some(folder),
                None => return Ok(End::Not),
            },
            None => None,
        };
        let Some(seen) = self.as_seen(run, remote)? else {
            return Ok(End::Not);
        };
        let item = run.there.tree.get(remote);
        let place = folder.as_ref().map(convert::remote_id);
        let place = place.or_else(|| item.parent.clone());
        // The name it was given here is none of the drive's.
        let own = match &place {
            Some(place) => run.there.name_to_send(item, name, place),
            None => run.there.given.name_there(&item.id, name).to_owned(),
        };
        // A conflict name made from the drive's: only once the drive has it, it is worth something.
        let here = (own != *name && run.there.given.name_there(&item.id, name) != own)
            .then_some(name.clone());
        about.to = place.map(|place| (place, own.clone()));
        let to = Relocation {
            folder: folder.filter(|folder| seen.parent.as_ref() != Some(folder)),
            name: Some(own).filter(|name| seen.name.as_ref() != Some(name)),
        };
        let known_as = step
            .id
            .as_ref()
            .and_then(|id| ItemId::new(id.as_str()).ok());
        if *interim && let Some(id) = &known_as {
            crate::step("mark a name for a moment").map_err(Halt::Database)?;
            let interim = Interim {
                side: Side::Remote,
                name: name.clone(),
                identity: None,
            };
            self.database
                .store()
                .mark_interim(self.root, id, &interim)?;
        }
        if let Some(forget) = &step.base.forget
            && let Ok(forget) = ItemId::new(forget.as_str())
        {
            self.forget(&forget)?;
        }
        crate::step("move something there").map_err(Halt::Database)?;
        let known = convert::known(&seen);
        let is_there = to.folder.is_none() && to.name.is_none();
        let done = is_there.then(|| entry_of(&seen)).flatten();
        let change = Change::Move {
            seen,
            from,
            interim: *interim,
            here,
        };
        run.sent.insert(index, Sent { about, change });
        if let Some(entry) = done {
            // An earlier step, or somebody else, put it there.
            brought.push((index, Brought::Wrote(Ok(Wrote::Done(Box::new(entry))))));
            return Ok(End::Running);
        }
        let drive = Arc::clone(&self.drive);
        let work = async move { Brought::Wrote(drive.relocate(&known, &to).await) };
        self.request(run, index, || Brought::Wrote(Err(cut_off())), work, brought);
        Ok(End::Running)
    }

    /// Begins, or goes on with, the upload of the file `local`: as a new file at a place, or as the
    /// next version of an item.
    fn send(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        (local, from): (LocalRef, &LocalPath),
        to: Result<Place, RemoteItem>,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let step = &run.plan.steps[index];
        let (Some(state), Some(path)) = (run.file_now(local), convert::rel_path(&from.path()))
        else {
            return Ok(End::Not);
        };
        let version = version_of(&state);
        let id = to.as_ref().err().map(|seen| seen.id.as_str());
        let mut about = About::new(id, from.path(), version);
        if let Some(id) = id {
            // Its name can have a problem of its own.
            about.key = content_key(id);
            about = about.of_no_name();
        }
        if let Ok(place) = &to {
            // A new version of a file is taken, or not, by the rights on that file.
            about = about.in_folder(self.of_library(Some(place.folder.clone())), true);
        }
        if let Some(end) = self.has_to_wait(run, &about) {
            return Ok(end);
        }
        if self.is_untried() && run.trial != Some(index) {
            return Ok(self.waits_for_trial(run, &about.key));
        }
        if let Ok(place) = &to {
            about.to = Some((convert::remote_id(&place.folder), place.name.clone()));
            let record = new_name(place.folder.as_str(), &place.name);
            if let Some(end) = self.may_be_there(&about, state.identity, &record) {
                return Ok(end);
            }
        }
        if run.full.is_some_and(|full| state.size >= full) {
            return Ok(self.refused(&about, Refusal::QuotaFull));
        }
        let Some(hash) = self.hash(root, &path, &state)? else {
            // It changed, and the next scan sees it, or it cannot be read.
            return Ok(if self.is_unreadable(&state) {
                self.refused(&about, Refusal::Unreadable(String::new()))
            } else {
                End::Not
            });
        };
        // What was read, which may be newer than what the scan saw.
        let Some(file) = self.hashes.get(&state.identity).map(|(read, _)| *read) else {
            return Ok(End::Not);
        };
        // A page of a document is never uploaded; the next plan knows what it is.
        if !self.is_no_page(root, &path, &file) {
            return Ok(End::Not);
        }
        if let Err(seen) = &to
            && seen.hash.as_ref() == Some(&hash)
        {
            return self.agree(run, index, seen, &file, hash);
        }
        if self.is_held(file.size) {
            return Ok(run.hold(file.size));
        }
        let content = match root.open_file(&path, Some(&file)) {
            Ok(content) => Arc::new(Content(content)),
            Err(error) => {
                let id = id.unwrap_or_default().to_owned();
                let (path, version) = (&about.path, &about.version);
                return self.failed(root, &error, &id, path, version, Group::Unreadable);
            }
        };
        if !self.adopt(step)? {
            return Ok(End::Not);
        }
        if let Some(forget) = &step.base.forget
            && let Ok(forget) = ItemId::new(forget.as_str())
        {
            self.forget(&forget)?;
        }
        self.begin_sending(run, index, about, (to, file, hash), content, brought)
    }

    /// Hands an upload over to a thread that waits for the drive.
    fn begin_sending(
        &mut self,
        run: &mut Run<'_>,
        index: usize,
        about: About,
        (to, file, hash): (Result<Place, RemoteItem>, FileState, String),
        content: Arc<Content>,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let (to, seen) = match to {
            Ok(place) => (UploadTo::New { place, id: None }, None),
            Err(seen) => (UploadTo::Replace(convert::known(&seen)), Some(seen)),
        };
        let upload = Upload {
            to,
            size: file.size,
            hash: hash.clone(),
            modified_ms: convert::modified_ms(&file),
        };
        let place = (&self.database, self.root);
        let keeper = Keeper::of_upload(place, &upload, &file, self.now());
        let session = keeper.session()?;
        let record = keeper.name().to_owned();
        let progress = Arc::new(AtomicU64::new(0));
        let sending = Sending {
            upload,
            session,
            content,
            progress: Arc::clone(&progress),
            keeper,
        };
        let change = Change::File {
            seen,
            file,
            hash,
            record,
            progress,
        };
        run.sent_into.extend(about.folder.clone());
        run.sent.insert(index, Sent { about, change });
        run.has_tried |= run.trial == Some(index);
        let (drive, runtime) = (Arc::clone(&self.drive), self.runtime.clone());
        let off = run.off.subscribe();
        if self.one_by_one {
            let done = self::run(&*drive, &runtime, sending, off);
            brought.push((index, Brought::Sent(done)));
        } else {
            let report = Report::new(&self.sender, index, || {
                Brought::Sent(Err(NotSent::Drive(cut_off())))
            });
            self.runtime.spawn_blocking(move || {
                report.done(Brought::Sent(self::run(&*drive, &runtime, sending, off)));
            });
        }
        Ok(End::Running)
    }

    /// The drive has the content of the file already: only the base has to know.
    fn agree(
        &mut self,
        run: &Run<'_>,
        index: usize,
        seen: &RemoteItem,
        file: &FileState,
        hash: String,
    ) -> Result<End, Halt> {
        let facts = facts_of(seen, BaseKind::File, convert::kept_file(file), Some(hash));
        let id = convert::remote_id(&seen.id);
        match run.update(index, Some(&id), Some(facts), self.now()) {
            Some(update) => self.write(&update),
            None => Ok(End::Not),
        }
    }

    fn delete_there(
        &mut self,
        root: &SyncRoot,
        found: &Found,
        run: &mut Run<'_>,
        index: usize,
        remote: RemoteRef,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let step = &run.plan.steps[index];
        let Action::DeleteRemote {
            contents, absent, ..
        } = &step.action
        else {
            return Ok(End::Not);
        };
        let path = absent.first().map_or_else(
            || crate::worker::remote_path(run.there, remote),
            |(path, _)| path.path(),
        );
        let item = run.there.tree.get(remote);
        let id = item.id.as_str();
        // Without the right to change what is in a folder nothing can be deleted from it either.
        let folder = item.parent.as_ref();
        let folder = folder.and_then(|folder| ItemId::new(folder.as_str()).ok());
        let about = About::new(Some(id), path, "deleted".to_owned())
            .of_no_name()
            .in_folder(self.of_library(folder), false);
        if let Some(end) = self.has_to_wait(run, &about) {
            return Ok(end);
        }
        let Some(seen) = self.as_seen(run, remote)? else {
            return Ok(End::Not);
        };
        let mut below = Vec::with_capacity(contents.len());
        for item in contents {
            match self.as_seen(run, *item)? {
                Some(item) => below.push(item),
                None => return Ok(End::Not),
            }
        }
        if self.waits_for_kept(root, found, id)? {
            return Ok(End::Waits);
        }
        let Some(absent) = self.gone_here(root, found, absent)? else {
            return Ok(End::Not);
        };
        let ids = below.iter().chain([&seen]).map(|item| &item.id);
        if let Some(at) = self.may_be_deleted_from(run.there, ids) {
            return Ok(self.waits_until(at));
        }
        let Some(update) = update_for(step, None, None, self.now(), &run.made) else {
            return Ok(End::Not);
        };
        // What is gone is told in the order of the plan, the folder first.
        let places = below.iter().zip(1..);
        let places: HashMap<ItemId, usize> =
            places.map(|(item, at)| (item.id.clone(), at)).collect();
        let contents = deepest_first(below);
        let proofs = contents.iter().map(|item| places[&item.id]).collect();
        let deletion = Deletion {
            seen,
            contents,
            absent,
            proofs,
            update,
            asked: 0,
            inside: Vec::new(),
            along: Vec::new(),
        };
        let (item, contents) = deletion.known();
        let change = Change::Delete(Box::new(deletion));
        run.sent.insert(index, Sent { about, change });
        if item.kind != Some(ItemKind::Folder) {
            return self.recycle(root, run, index, brought);
        }
        // Looked into before anything is written down, and by the drive again directly before it goes
        // ([`Drive::recycle`]).
        let drive = Arc::clone(&self.drive);
        let work = async move { Brought::Listed(holds_only(&*drive, &item, &contents).await) };
        self.request(
            run,
            index,
            || Brought::Listed(Err(cut_off())),
            work,
            brought,
        );
        Ok(End::Running)
    }

    /// The proof that all of `items` are gone from the sync folder; `None` when they are not.
    fn gone_here(
        &self,
        root: &SyncRoot,
        found: &Found,
        items: &[(LocalPath, asya_drive_sync::Identity)],
    ) -> Result<Option<Vec<Absent>>, Halt> {
        let Some(scanned) = &found.scanned else {
            return Ok(None);
        };
        let mut missing = Vec::with_capacity(items.len());
        for (path, identity) in items {
            let (Some(path), Some(identity)) = (
                convert::rel_path(&path.path()),
                convert::disk_identity(identity),
            ) else {
                return Ok(None);
            };
            let same = self
                .database
                .store()
                .base_by_identity(self.root, &convert::kept_identity(identity))?;
            missing.push(Missing {
                path,
                identity,
                links_left: same.len().saturating_sub(1),
            });
        }
        let wanted = missing.len();
        match root.absent(scanned, missing) {
            Ok(absent) => Ok(Some(absent).filter(|absent| absent.len() == wanted)),
            Err(NoAbsence::Root(problem)) => Err(Halt::Folder(problem.into())),
            Err(error) => {
                tracing::debug!(%error, "nothing counts as deleted here");
                Ok(None)
            }
        }
    }

    /// Looks once more that what is to be deleted there is gone here, writes down that it is about
    /// to be, and asks for it; where each item goes by itself, for the next few.
    fn recycle(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let Some(Sent {
            change: Change::Delete(deletion),
            ..
        }) = run.sent.get(&index)
        else {
            return Ok(End::Not);
        };
        let goes_each = self.drive.trashes_each();
        let from = deletion.asked;
        let (to, absent) = deletion.next(goes_each);
        let mut is_gone_here = true;
        for absent in absent {
            is_gone_here &= root
                .still_absent(absent)
                .map_err(|problem| Halt::Folder(problem.into()))?;
        }
        // Asked after it was looked for: what the system took away with the folder's files on demand is gone too.
        if let Err(halt) = self.is_still_shown(root) {
            if from > 0 {
                // What is not in the trash there yet is not marked any more.
                self.stop_recycling(root, run, index)?;
            }
            return Err(halt);
        }
        if !is_gone_here || self.is_wanted_back(&deletion.update.remove) {
            return self.stop_recycling(root, run, index);
        }
        if from == 0 {
            crate::step("mark what is about to be deleted").map_err(Halt::Database)?;
            self.database.store().mark_removing(
                self.root,
                &deletion.update.remove,
                Some(Side::Remote),
            )?;
        }
        crate::step("delete something there").map_err(Halt::Database)?;
        let drive = Arc::clone(&self.drive);
        let otherwise = || Brought::Recycled(Box::new(Went::from(Err(cut_off()))));
        if goes_each {
            let contents = deletion.contents[from..to].to_vec();
            let item = (to == deletion.contents.len()).then(|| deletion.seen.clone());
            if let Some(Sent {
                change: Change::Delete(deletion),
                ..
            }) = run.sent.get_mut(&index)
            {
                deletion.asked = to;
            }
            self.shared.desk().sends_off(contents.iter().chain(&item));
            let (database, key) = (Arc::clone(&self.database), self.key.0);
            let work = async move {
                let went = trash::put(&*drive, (&database, key), &contents, item.as_ref()).await;
                Brought::Recycled(Box::new(went))
            };
            self.request(run, index, otherwise, work, brought);
        } else {
            let (item, contents) = deletion.known();
            let work = async move {
                let end = drive.recycle(&item, &contents, &[]).await;
                Brought::Recycled(Box::new(Went::from(end)))
            };
            self.request(run, index, otherwise, work, brought);
        }
        Ok(End::Running)
    }

    /// Whether the user decided since the plan was made that something of `ids` is to stay on the drive.
    fn is_wanted_back(&self, ids: &[ItemId]) -> bool {
        let desk = self.shared.desk();
        let ids = || ids.iter().map(ItemId::as_str);
        desk.is_newer
            && desk.decisions.iter().any(|decided| {
                (decided.side, decided.choice) == (asya_drive_sync::Side::Remote, Choice::BringBack)
                    && ids().any(|id| id == decided.id.as_str())
            })
    }

    /// A folder is here again, or everything ends, while what was in it went to the trash there one by one:
    /// the rest stays. What is in the trash already stays marked: what of it came back here is new.
    fn stop_recycling(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
    ) -> Result<End, Halt> {
        let Some(Sent {
            change: Change::Delete(deletion),
            ..
        }) = run.sent.remove(&index)
        else {
            return Ok(End::Not);
        };
        if deletion.asked == 0 {
            return Ok(End::Not);
        }
        self.went_along(root, deletion.along)?;
        self.unmark(deletion.update.remove, &deletion.inside)?;
        Ok(End::Not)
    }

    /// None of `ids` is about to be deleted there any more, but for those that are gone.
    fn unmark(&mut self, mut ids: Vec<ItemId>, gone: &[ItemId]) -> Result<(), Halt> {
        let gone: HashSet<&ItemId> = gone.iter().collect();
        ids.retain(|id| !gone.contains(id));
        crate::step("take a mark back").map_err(Halt::Database)?;
        self.database.store().mark_removing(self.root, &ids, None)?;
        Ok(())
    }

    /// Ends the step whose answer came, or goes on with it. What was done is recorded whatever
    /// else ends the plan, but for a database that failed.
    pub(crate) fn take_there(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        what: Brought,
        halt: Option<&Halt>,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        if matches!(halt, Some(Halt::Database(_))) {
            run.sent.remove(&index);
            return Ok(End::Not);
        }
        let wrote = match what {
            Brought::Listed(Ok(true)) if halt.is_none() => {
                crate::step("look here once more").map_err(Halt::Database)?;
                return self.recycle(root, run, index, brought);
            }
            Brought::Listed(Ok(as_known)) => {
                let sent = run.sent.remove(&index);
                return Ok(match sent {
                    Some(sent) if !as_known => self.holds_more(&sent.about),
                    _ => End::Not,
                });
            }
            Brought::Recycled(went) => {
                return self.recycled(root, run, (index, *went), halt, brought);
            }
            Brought::Wrote(Ok(wrote)) | Brought::Sent(Ok(wrote)) => wrote,
            Brought::Sent(Err(NotSent::Database(what))) => return Err(Halt::Database(what)),
            Brought::Listed(Err(error))
            | Brought::Wrote(Err(error))
            | Brought::Sent(Err(NotSent::Drive(error))) => {
                return self.no_answer(run, index, error, halt);
            }
            Brought::Sent(Err(NotSent::CalledOff)) if halt.is_none() => {
                let sent = run.sent.remove(&index);
                return Ok(match sent.map(|sent| sent.change) {
                    // It goes on from here when large files do.
                    Some(Change::File { file, .. }) if self.is_held(file.size) => {
                        run.hold(file.size)
                    }
                    _ => End::Not,
                });
            }
            Brought::Sent(Err(NotSent::CalledOff))
            | Brought::File(_)
            | Brought::Answer(_)
            | Brought::Answers(_)
            | Brought::Filled(_) => {
                run.sent.remove(&index);
                return Ok(End::Not);
            }
        };
        let Some(mut sent) = run.sent.remove(&index) else {
            return Ok(End::Not);
        };
        let (entry, is_altered, is_out) = match wrote {
            Wrote::Done(entry) => (*entry, false, false),
            Wrote::Altered(entry) => (*entry, true, false),
            Wrote::CheckedOut { entry, is_altered } => (*entry, is_altered, true),
            Wrote::Refused(why) => {
                if let Change::File { file, .. } = &sent.change {
                    self.pass_over(file.identity);
                }
                match sent.record() {
                    Some(record) if why == Refusal::IdUsed => {
                        // With the record goes the id.
                        crate::step("end what is kept of a change").map_err(Halt::Database)?;
                        self.database.store().forget_upload(self.root, record)?;
                    }
                    Some(record) => self.was_not_made(record)?,
                    None => {}
                }
                if let (Refusal::QuotaFull, Change::File { file, .. }) = (&why, &sent.change) {
                    run.full = Some(run.full.map_or(file.size, |full| full.min(file.size)));
                }
                if let (Refusal::NameTaken, Some((folder, name))) = (&why, &sent.about.to) {
                    let numbered = run.there.numbered(folder, name).map(str::to_owned);
                    sent.about.numbered = numbered;
                }
                if let Refusal::NoPermission(what) = &why
                    && !matches!(sent.change, Change::Move { .. })
                {
                    return Ok(self.refuses(&sent.about, what.clone()));
                }
                return Ok(self.refused(&sent.about, why));
            }
        };
        self.changed(run, index, sent, entry, (is_altered, is_out))
    }

    /// Nobody knows whether it was done.
    fn no_answer(
        &mut self,
        run: &mut Run<'_>,
        index: usize,
        error: DriveError,
        halt: Option<&Halt>,
    ) -> Result<End, Halt> {
        let sent = run.sent.remove(&index);
        if halt.is_some() {
            return Ok(End::Not);
        }
        match (error, sent) {
            (DriveError::Failed(what), Some(sent)) => {
                if let Change::File { file, .. } = &sent.change {
                    self.pass_over(file.identity);
                }
                Ok(self.told(&sent.about, Group::TryLater, Some(what), Retry::Soon))
            }
            (error, _) => Err(Halt::Drive(error)),
        }
    }

    /// Records a change the drive confirmed. `is_altered` when the content there is not what is here, `is_out` when the file
    /// is checked out there.
    fn changed(
        &mut self,
        run: &mut Run<'_>,
        index: usize,
        sent: Sent,
        entry: RemoteEntry,
        (is_altered, is_out): (bool, bool),
    ) -> Result<End, Halt> {
        let step = &run.plan.steps[index];
        let Sent { about, change } = sent;
        let now = convert::listed(&entry);
        // Of a move, what is there now may be somebody's newer version: no later step may count on it.
        let is_new_version = matches!(change, Change::File { .. });
        let is_ours = !is_altered || is_new_version;
        let mut kept = None;
        let (seen, facts, done) = match change {
            Change::Folder { identity, record } => {
                kept = Some(record);
                run.made.insert(index, now.id.clone());
                let local = convert::kept_folder(identity);
                let facts = facts_of(&now, BaseKind::Folder, local, None);
                (None, Some(facts), Some(Done::FolderMadeThere))
            }
            Change::File {
                seen,
                file,
                hash,
                record,
                ..
            } => {
                kept = Some(record);
                let local = convert::kept_file(&file);
                let mut facts = facts_of(&now, BaseKind::File, local, Some(hash));
                facts.altered = is_altered;
                let done = if seen.is_some() {
                    Done::UpdatedThere
                } else {
                    Done::Uploaded
                };
                (seen, Some(facts), Some(done))
            }
            Change::Move {
                seen,
                from,
                interim,
                here,
            } => {
                if let (Some(here), Some(there)) = (here, &now.name)
                    && here != *there
                {
                    // Without this the next plan takes the drive's name for a new one, and gives it to the file here.
                    crate::step("write down a name here").map_err(Halt::Database)?;
                    let name = GivenName {
                        id: now.id.clone(),
                        here,
                        there: there.clone(),
                    };
                    self.database.store().set_given_name(self.root, &name)?;
                }
                let facts = self.moved_facts(step, &seen, &now, is_altered)?;
                let done = (!interim).then_some(Done::MovedThere(from));
                (Some(seen), facts, done)
            }
            Change::Delete(_) => return Ok(End::Not),
        };
        let id = convert::remote_id(&now.id);
        let Some(mut update) = run.update(index, Some(&id), None, self.now()) else {
            return Ok(End::Not);
        };
        update.facts = facts;
        if is_new_version && let Some(seen) = &seen {
            self.may_have_overtaken(&now.id, seen.ctag.as_ref(), now.ctag.as_ref())?;
        }
        if is_new_version {
            self.was_uploaded(&now.id, seen.is_none(), is_out)?;
        }
        let changes = [OwnChange {
            item: DeltaItem::Present(entry),
            seen,
        }];
        self.record_there(&changes, &update, kept.as_deref())?;
        if is_ours {
            run.wrote.insert(id, now);
        }
        self.took(&about);
        self.stale.remove(&about.waits);
        if let Some(name) = &about.waits_for_name {
            self.stale.remove(name);
        }
        if let Some(done) = done {
            self.did(done, about.path);
        }
        Ok(End::Done)
    }

    /// The item's facts in the base with the version it has since it was moved, unless its content
    /// may be another: the next plan has to see that as a change. Nor of one that is online only: a program may
    /// fetch it before this is written, and its place is all that a move changes.
    fn moved_facts(
        &self,
        step: &Step,
        seen: &RemoteItem,
        now: &RemoteItem,
        is_altered: bool,
    ) -> Result<Option<BaseFacts>, Halt> {
        let Some(Ok(id)) = step.id.as_ref().map(|id| ItemId::new(id.as_str())) else {
            return Ok(None);
        };
        let Some(base) = self.database.store().base_item(self.root, &id)? else {
            return Ok(None);
        };
        let was_known = (&base.etag, &base.ctag) == (&seen.etag, &seen.ctag);
        if is_altered || !was_known || base.online.is_some() {
            return Ok(None);
        }
        Ok(Some(BaseFacts {
            kind: base.kind,
            size: base.size,
            hash: base.hash,
            etag: now.etag.clone(),
            ctag: now.ctag.clone(),
            modified_ms: base.modified_ms,
            local: base.local,
            local_hash: base.local_hash,
            online: None,
            altered: base.altered,
        }))
    }

    /// Records a deletion on the drive, as far as it went, or goes on with it.
    fn recycled(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        (index, went): (usize, Went),
        halt: Option<&Halt>,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        for (before, revision) in went.revisions {
            self.tree_moved_on(before, revision);
        }
        if let Some(Sent {
            change: Change::Delete(deletion),
            ..
        }) = run.sent.get_mut(&index)
        {
            deletion.inside.extend(went.inside);
            deletion.along.extend(went.along);
        }
        if went.goes_on {
            if halt.is_some() {
                return self.stop_recycling(root, run, index);
            }
            crate::step("look here once more").map_err(Halt::Database)?;
            return self.recycle(root, run, index, brought);
        }
        let end = match went.end {
            Ok(end) => end,
            Err(NotSent::Drive(error)) => return self.no_answer(run, index, error, halt),
            Err(NotSent::Database(what)) => return Err(Halt::Database(what)),
            Err(NotSent::CalledOff) => {
                run.sent.remove(&index);
                return Ok(End::Not);
            }
        };
        let Some(Sent {
            about,
            change: Change::Delete(deletion),
        }) = run.sent.remove(&index)
        else {
            return Ok(End::Not);
        };
        self.went_along(root, deletion.along)?;
        if matches!(end, Recycled::HoldsMore | Recycled::Refused(_)) {
            // What is in the trash already stays marked: should it come back here, it is new.
            self.unmark(deletion.update.remove.clone(), &deletion.inside)?;
        }
        let changes: Vec<OwnChange> = match end {
            Recycled::HoldsMore => return Ok(self.holds_more(&about)),
            Recycled::Refused(why) => {
                self.ask_again(&deletion.update.remove);
                return Ok(self.refused(&about, why));
            }
            end if self.drive.trashes_each() => vec![gone_as(&deletion.seen, &end)],
            _ => [&deletion.seen]
                .into_iter()
                .chain(&deletion.contents)
                .map(gone)
                .collect(),
        };
        self.record_there(&changes, &deletion.update, None)?;
        self.stale.remove(&about.waits);
        self.did(Done::Recycled, about.path);
        Ok(End::Done)
    }

    /// The folder to delete there holds something this computer has not heard of. The change feed has
    /// its time to tell; some things it never tells, and then the user has to know why the folder stays.
    fn holds_more(&mut self, about: &About) -> End {
        if !self.became_stale(&about.waits, &about.version) {
            return End::WaitsForFeed;
        }
        let service = self.drive.service();
        let detail = format!(
            "The folder on {service} holds something that {service} does not list as a change, so it \
             was not deleted there."
        );
        self.told(about, Group::StillHere, Some(detail), Retry::Soon)
    }

    /// Records what was changed on the drive, in its tree and in the base, and the end of its `record`.
    pub(crate) fn record_there(
        &mut self,
        changes: &[OwnChange],
        update: &BaseUpdate,
        record: Option<&str>,
    ) -> Result<(), Halt> {
        crate::step("record what was changed there").map_err(Halt::Database)?;
        let database = Arc::clone(&self.database);
        let mut stopping = self.stopping.clone();
        // No page that was asked for before the change is applied after it.
        let _turn = self.runtime.block_on(async {
            tokio::select! {
                turn = database.feed_turn() => Some(turn),
                () = tokio::time::sleep(FEED_WITHIN) => None,
                _ = stopping.wait_for(|stop| *stop) => None,
            }
        });
        let result = {
            let mut store = database.store();
            let result = store.record_own_step(self.key, changes, update, record);
            self.supply_follows(&store, update);
            result
        };
        let taken = match result {
            Ok(taken) => taken,
            // The base cannot have it as it is ([`record_base`](Self::record_base)), or the tree
            // cannot: each gets what it can.
            Err(error @ (StateError::InvalidBase(_) | StateError::InvalidPage(_))) => {
                tracing::warn!(%error, "a change of the drive cannot be recorded whole");
                self.record_base(update)?;
                if let Some(record) = record {
                    database.store().forget_upload(self.root, record)?;
                }
                let taken = database.store().record_written(self.key.0, changes);
                match taken {
                    Ok(taken) => taken,
                    Err(StateError::InvalidPage(_)) => {
                        self.view.feed_wanted += 1;
                        return Ok(());
                    }
                    Err(error) => return Err(error.into()),
                }
            }
            Err(error) => return Err(error.into()),
        };
        self.tree_moved_on(taken.before, taken.revision);
        Ok(())
    }

    /// Tells of a problem with a change of the drive.
    fn told(&mut self, about: &About, group: Group, detail: Option<String>, retry: Retry) -> End {
        let now = self.now();
        self.issues.meet(
            about.key.clone(),
            group,
            &about.path,
            detail,
            Some(about.version.clone()),
            retry,
            now,
        );
        End::Waits
    }

    /// The drive did not take a change.
    fn refused(&mut self, about: &About, why: Refusal) -> End {
        let service = self.drive.service();
        let (group, detail, retry) = match why {
            Refusal::LocalChanged | Refusal::IdUsed => return End::Not,
            Refusal::Changed | Refusal::NameTaken => {
                let name = about.waits_for_name.as_ref();
                let name = name.filter(|_| why == Refusal::NameTaken);
                if !self.became_stale(name.unwrap_or(&about.waits), &about.version) {
                    return End::WaitsForFeed;
                }
                if why == Refusal::NameTaken {
                    let detail = name_taken(service, about);
                    (Group::RenameHere, Some(detail), Retry::Soon)
                } else {
                    let detail =
                        format!("It changed on {service}, but {service} does not list the change.");
                    (Group::TryLater, Some(detail), Retry::Soon)
                }
            }
            Refusal::NameNotAllowed(what) => (
                Group::RenameHere,
                what.map(|what| crate::sentence(&what)),
                Retry::WhenChanged,
            ),
            Refusal::Misplaced(name) => {
                let detail = name.map(|name| {
                    format!("{service} gave it the name \u{201c}{name}\u{201d} instead.")
                });
                (Group::RenameHere, detail, Retry::WhenChanged)
            }
            Refusal::PathTooLong => {
                let detail = format!("The path to it is too long for {service}.");
                (Group::RenameHere, Some(detail), Retry::WhenChanged)
            }
            Refusal::TooLarge => (Group::TooLarge, None, Retry::WhenChanged),
            Refusal::TooManyItems => {
                let detail = format!("{service} takes no more items in this folder.");
                (Group::Refused, Some(detail), Retry::Later)
            }
            Refusal::QuotaFull => (Group::Quota, None, Retry::Soon),
            Refusal::NoPermission(what) => (Group::NoPermission, Some(what), Retry::Later),
            Refusal::UploadPermission { problem, text } => {
                let end = self.told(about, Group::UploadPermission, Some(text), Retry::Hourly);
                self.issues.uploads_need(&about.key, problem);
                return end;
            }
            Refusal::Locked => (Group::Locked, None, Retry::Soon),
            Refusal::Malware => {
                let detail = format!("{service} says that this file holds malware.");
                let end = self.told(about, Group::Malware, Some(detail), Retry::WhenChanged);
                self.issues.was_going(&about.key, Way::Up);
                return end;
            }
            Refusal::Unreadable(what) => {
                let detail = Some(what).filter(|what| !what.is_empty());
                (Group::Unreadable, detail, Retry::Soon)
            }
            Refusal::NoSession => {
                let detail = format!("Large files do not get through to {service} at the moment.");
                (Group::TryLater, Some(detail), Retry::Later)
            }
            Refusal::KeepsEnding => {
                let detail =
                    format!("{service} ended each upload of this file after all of it was sent.");
                (Group::TryLater, Some(detail), Retry::Later)
            }
            Refusal::Rejected(what) => (Group::Refused, Some(what), Retry::Later),
        };
        self.told(about, group, detail, retry)
    }
}

/// `item` as an answer of the drive; `None` when it is none that could be one.
fn entry_of(item: &RemoteItem) -> Option<RemoteEntry> {
    Some(RemoteEntry {
        id: item.id.clone(),
        parent: item.parent.clone(),
        also_in: item.also_in.clone(),
        name: item.name.clone()?,
        kind: item.kind?,
        size: item.size,
        hash: item.hash.clone(),
        etag: item.etag.clone(),
        ctag: item.ctag.clone(),
        modified_ms: item.modified_ms,
    })
}

/// What the base has of an item both sides have.
pub(crate) fn facts_of(
    item: &RemoteItem,
    kind: BaseKind,
    local: asya_drive_state::LocalState,
    local_hash: Option<String>,
) -> BaseFacts {
    let is_file = kind == BaseKind::File;
    BaseFacts {
        kind,
        size: item.size.filter(|_| is_file),
        hash: item.hash.clone().filter(|_| is_file),
        etag: item.etag.clone(),
        ctag: item.ctag.clone(),
        modified_ms: item.modified_ms,
        local,
        local_hash,
        online: None,
        altered: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_marked_after_two_different_things_that_it_has_not_refused_before_it_took_one() {
        let mut refused = Refused::default();
        assert!(!refused.note("a"));
        assert!(!refused.note("a"), "the same one again");
        refused.took();
        assert!(!refused.note("a"), "refused for a reason of its own");
        assert!(!refused.note("b"));
        assert!(refused.note("c"));
        let turns = ["new", "b", "c", "a"].map(|name| refused.turn(name));
        assert_eq!(turns, [0, 1, 2, 3]);
        assert!(refused.note("b"));
        let turns = ["c", "b"].map(|name| refused.turn(name));
        assert_eq!(turns, [1, 2], "the one that was refused the longest ago");
        assert!(refused.keep(|name| name == "a"));
        assert!(!refused.note("b"), "what is gone does not count");
        assert!(!refused.keep(|_| false));
    }
}
