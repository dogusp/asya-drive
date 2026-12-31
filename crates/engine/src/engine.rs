//! The engine of one root as the daemon has it: a thread that runs cycles, what it shows, and what
//! it is told.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        mpsc::{self, RecvTimeoutError},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use asya_drive_state::{DriveKey, ItemId, RemoteItem, RootKey};
use asya_drive_sync::{Choice, Decision, Plan, RemoteId, Side};
use asya_drive_watch::{Kind, Mode, Options, Scan, Update, Watcher};
use tokio::{runtime::Handle, sync::watch};

use crate::{
    Settings,
    database::Database,
    drive::{Drive, DriveError},
    execute::Brought,
    issues::Group,
    journal::{Asked, Journal, JournalError},
    system::NoContent,
    view::{Answered, LinkAnswer, State, Stop, StopFile, StopReason, Verdict, View, Whose},
    worker::{Halt, LookAt, Next, Parts, Worker},
};

/// The first pause after something was in the way, and the longest.
const SOON: Duration = Duration::from_secs(1);
const LONGEST_SOON: Duration = Duration::from_secs(60);
/// The same while the drive cannot be asked.
const RETRY: Duration = Duration::from_secs(5);
const LONGEST_RETRY: Duration = Duration::from_secs(5 * 60);
/// How often a full disk, a folder that cannot be used and a database that fails are looked at.
const TROUBLE: Duration = Duration::from_secs(60);
const FOLDER: Duration = Duration::from_secs(10);
/// How long it takes to look again whatever the watcher says: some changes reach nobody.
const REST: Duration = Duration::from_secs(60 * 60);
/// With more places than this to look at, a scan of everything is as quick.
const PLACES: usize = 1000;
/// A watcher that ended is not started again before this.
const WATCH_AGAIN: Duration = Duration::from_secs(60);

/// What the engine's thread is told.
#[derive(Debug)]
pub(crate) enum Message {
    /// Look at both sides now.
    Look,
    /// The change feed brought something.
    TreeChanged,
    /// Try again what failed.
    Retry,
    /// [`Settings::large_files_wait`] is this from now on.
    LargeFilesWait(Option<u64>),
    /// Whether the drive takes changes is to be found out again.
    TryWritingAgain,
    /// The user has read what the issues of the group say that began until then.
    Dismiss(Group, i64),
    /// The watcher, by its number.
    Watch(u64, Update),
    /// What the step with this index waited for.
    Brought(usize, Box<Brought>),
    /// What became of the content that the step `index` of the plan with this number wanted for the item `id`.
    Filled {
        plan: u64,
        index: usize,
        id: String,
        /// What the supply knows this request by.
        request: Option<u64>,
        came: Result<(), NoContent>,
    },
    /// A program opened or cut an online-only file. Whether the drive no longer had the version it lists.
    Supplied(bool),
    Stop,
}

/// The safety stop that is shown and the user's answers.
#[derive(Debug)]
pub(crate) struct Desk {
    next: u64,
    pub(crate) stop: Option<Stop>,
    /// Everything the user was asked about, in this stop or in others, that is not done with: none of it is
    /// deleted without an answer, whatever the limits say by now.
    pub(crate) asked: Asked,
    pub(crate) decisions: Vec<Decision>,
    /// What was asked for the drive's trash after the user said that it may go, with the version it had then
    /// ([`Desk::may_still_go`]).
    pub(crate) sent_off: HashMap<ItemId, Option<String>>,
    /// The documents that were answered for since the last plan was made: it knows nothing of that.
    pub(crate) unplanned: Vec<RemoteId>,
    /// The documents the user wants out of the drive's trash.
    pub(crate) wanted: HashSet<ItemId>,
    /// Where the files are deleted that the user answered for. The limits count anew there when the question
    /// is over.
    pub(crate) answered: HashSet<Side>,
    /// An answer came since the last plan was made. Whatever that plan says is out of date.
    pub(crate) is_newer: bool,
    /// Changes go to the drive too.
    pub(crate) both_ways: bool,
    /// The drive is the library of a site: what is missing there may only be hidden from the account.
    pub(crate) is_of_a_library: bool,
}

impl Desk {
    /// Whether a stop waits for the user's answer.
    pub(crate) fn waits(&self) -> bool {
        self.stop.as_ref().is_some_and(|stop| !stop.answered)
    }

    /// Whether the stop that is shown was answered, and no step of `plan` is about any of its files.
    pub(crate) fn has_nothing_left(&self, plan: &Plan) -> bool {
        let Some(stop) = self.stop.as_ref().filter(|stop| stop.answered) else {
            return false;
        };
        let steps = plan.steps.iter();
        let planned: HashSet<&str> = steps
            .flat_map(|step| step.id.iter().chain(&step.base.remove))
            .map(RemoteId::as_str)
            .collect();
        plan.stops.is_empty()
            && !stop
                .files
                .iter()
                .any(|file| planned.contains(file.id.as_str()))
    }

    /// `items` are about to be asked for the drive's trash.
    pub(crate) fn sends_off<'a>(&mut self, items: impl Iterator<Item = &'a RemoteItem>) {
        for item in items {
            let is_it = |decided: &Decision| {
                (decided.side, decided.choice) == (Side::Remote, Choice::Delete)
                    && decided.id.as_str() == item.id.as_str()
            };
            if self.decisions.iter().any(is_it) {
                self.sent_off.insert(item.id.clone(), item.etag.clone());
            }
        }
    }

    /// Whether the user's word that the item `id` may go to the drive's trash still holds, now that it is on
    /// the drive in the version `now` after a request for the trash that nobody heard the answer of. In the same version it
    /// never went. In another it was there, and somebody took it out again, or it was changed: the word was
    /// about what it was before.
    pub(crate) fn may_still_go(&mut self, id: &ItemId, now: Option<&str>) -> bool {
        let sent = self.sent_off.remove(id);
        sent.is_none_or(|sent| sent.is_some() && sent.as_deref() == now)
    }

    /// Whether changes go to the drive too from now on. While they only come from it nothing is deleted
    /// there, so nobody is asked about that.
    pub(crate) fn goes(&mut self, both_ways: bool) {
        self.both_ways = both_ways;
        if !both_ways {
            self.stop.take_if(|stop| stop.deletes == Whose::There);
            // None of it can be deleted there now. When changes go there again, what is missing here by then
            // comes back.
            if self.asked.iter().any(|(side, _)| *side == Side::Remote) {
                let here = self.asked.iter().filter(|(side, _)| *side == Side::Local);
                let here: Vec<_> = here.cloned().collect();
                self.only_asks(&here);
            }
            self.answered.remove(&Side::Remote);
        }
    }

    /// `files` are on both sides again: what the user decided about them is over. They were asked about all
    /// the same, so they are asked about anew if they go once more before the question ends.
    pub(crate) fn came_back(&mut self, files: &[(Side, RemoteId)]) {
        self.decisions
            .retain(|decided| !files.contains(&(decided.side, decided.id.clone())));
    }

    /// What is shown of `stop`. While every file of the one shown before would still be deleted, and nobody
    /// answered it, that one stays as it is.
    pub(crate) fn stop_for(
        &mut self,
        stop: &asya_drive_sync::Stop,
        files: impl FnOnce(&[RemoteId]) -> Vec<StopFile>,
    ) {
        let reason = StopReason::from(stop.reason);
        let deletes = match stop.side {
            Side::Local => Whose::Here,
            Side::Remote => Whose::There,
        };
        let stays = self.stop.as_ref().is_some_and(|shown| {
            let now: HashSet<&str> = stop.files.iter().map(RemoteId::as_str).collect();
            !shown.answered
                && (shown.deletes, shown.reason) == (deletes, reason)
                && shown
                    .files
                    .iter()
                    .all(|file| now.contains(file.id.as_str()))
        });
        if !stays {
            self.stop = Some(Stop {
                id: self.next,
                deletes,
                reason,
                files: Arc::new(files(&stop.files)),
                synced: stop.synced,
                answered: false,
                may_be_hidden: self.is_of_a_library && deletes == Whose::Here,
            });
            self.next += 1;
        }
        // What is here of a file may have changed while the same question waits.
        let online: HashSet<&str> = stop.online.iter().map(RemoteId::as_str).collect();
        let is_online = |file: &StopFile| Some(online.contains(file.id.as_str()));
        if let Some(shown) = &mut self.stop
            && shown
                .files
                .iter()
                .any(|file| file.online != is_online(file))
        {
            for file in Arc::make_mut(&mut shown.files) {
                file.online = is_online(file);
            }
        }
    }

    /// Of what the user was asked about only `still` is left to do. With the rest its answer is over: who
    /// deletes it later does something new, which nobody answered for.
    pub(crate) fn only_asks(&mut self, still: &[(Side, RemoteId)]) {
        let still = still.iter().filter(|one| self.asked.contains(*one));
        let still: Asked = still.cloned().collect();
        let asked = std::mem::replace(&mut self.asked, still);
        self.decisions.retain(|decided| {
            let one = (decided.side, decided.id.clone());
            !asked.contains(&one) || self.asked.contains(&one)
        });
    }

    /// Nothing of what the user was asked about is left to do, however that came.
    pub(crate) fn questions_are_over(&mut self) {
        self.questions_are_over_but(&[]);
    }

    /// The online-only files that stay here because the user said so, of those that `is_online` is true of:
    /// asked about again, they would be asked about for ever.
    pub(crate) fn staying(&self, is_online: impl Fn(&RemoteId) -> bool) -> Asked {
        let stay = self.decisions.iter().filter(|decided| {
            (decided.side, decided.choice) == (Side::Local, Choice::BringBack)
                && is_online(&decided.id)
        });
        stay.map(|decided| (decided.side, decided.id.clone()))
            .filter(|one| self.asked.contains(one))
            .collect()
    }

    /// Before the program ended the user said of `files` that they stay. An answer since then holds.
    pub(crate) fn stays_with(&mut self, files: Asked) {
        for (side, id) in files {
            let is_it = |decided: &Decision| (decided.side, &decided.id) == (side, &id);
            if !self.decisions.iter().any(is_it) {
                self.decisions.push(Decision {
                    side,
                    id: id.clone(),
                    choice: Choice::BringBack,
                });
            }
            self.asked.insert((side, id));
        }
    }

    /// The same, but for `still`, whose answer has to be known for as long as the files are there.
    pub(crate) fn questions_are_over_but(&mut self, still: &[(Side, RemoteId)]) {
        self.only_asks(still);
        self.answered.clear();
        self.stop = None;
    }

    /// The stop that was shown when the program ended is shown again, under its number.
    pub(crate) fn shows_again(&mut self, stop: Stop) {
        // The clock may have been put back since.
        self.next = self.next.max(stop.id.saturating_add(1));
        let may_be_hidden = self.is_of_a_library && stop.deletes == Whose::Here;
        self.stop = Some(Stop {
            may_be_hidden,
            ..stop
        });
    }

    /// The last answer for a document counts.
    pub(crate) fn answer_links(&mut self, ids: &[RemoteId], answer: LinkAnswer) {
        self.is_newer = true;
        let is_new = |decided: &Decision| decided.side == Side::Remote && ids.contains(&decided.id);
        self.decisions.retain(|decided| !is_new(decided));
        self.unplanned.extend_from_slice(ids);
        self.decisions.extend(ids.iter().map(|id| Decision {
            side: Side::Remote,
            id: id.clone(),
            choice: match answer {
                LinkAnswer::BringBack => Choice::BringBack,
                LinkAnswer::Trash => Choice::Delete,
            },
        }));
    }

    /// The user wants the documents `ids` out of the drive's trash; how many that holds for. None while
    /// nothing here may change the drive.
    pub(crate) fn want(&mut self, ids: Vec<ItemId>) -> usize {
        if !self.both_ways {
            return 0;
        }
        let count = ids.len();
        self.wanted.extend(ids);
        count
    }

    /// The first answer to a stop holds: a late click makes of files that are to be kept none that are
    /// deleted, nor the other way round of what is being deleted already.
    pub(crate) fn answer(&mut self, id: u64, verdict: Verdict) -> Answered {
        let shown = self.stop.as_mut();
        let Some(stop) = shown.filter(|stop| stop.id == id && !stop.answered) else {
            return Answered::Changed;
        };
        let restores = verdict == Verdict::Restore && self.both_ways;
        if stop.reason == StopReason::LooksEmpty && !restores {
            return Answered::NotOffered;
        }
        let choice = match verdict {
            Verdict::Delete => Choice::Delete,
            Verdict::Restore => Choice::BringBack,
        };
        let side = match stop.deletes {
            Whose::Here => Side::Local,
            Whose::There => Side::Remote,
        };
        stop.answered = true;
        let files = Arc::clone(&stop.files);
        // The last answer for a file counts, also in the next plan.
        let ids: HashSet<&str> = files.iter().map(|file| file.id.as_str()).collect();
        self.decisions
            .retain(|decided| decided.side != side || !ids.contains(decided.id.as_str()));
        self.decisions.extend(files.iter().map(|file| Decision {
            side,
            id: RemoteId::new(file.id.as_str()),
            choice,
        }));
        self.answered.insert(side);
        self.is_newer = true;
        Answered::Accepted
    }
}

/// What the engine's thread and its handle share.
#[derive(Debug)]
pub(crate) struct Shared {
    desk: Mutex<Desk>,
    view: watch::Sender<Arc<View>>,
    /// Counts how often what is shown of the conflicts became another.
    conflicts: watch::Sender<u64>,
}

impl Shared {
    pub(crate) fn new() -> (Self, watch::Receiver<Arc<View>>) {
        let (view, seen) = watch::channel(Arc::new(View::new()));
        let desk = Desk {
            // Not the number of a stop of an earlier run.
            next: crate::now_nanos(),
            stop: None,
            decisions: Vec::new(),
            sent_off: HashMap::new(),
            unplanned: Vec::new(),
            wanted: HashSet::new(),
            asked: Asked::new(),
            answered: HashSet::new(),
            is_newer: false,
            both_ways: false,
            is_of_a_library: false,
        };
        let shared = Self {
            desk: Mutex::new(desk),
            view,
            conflicts: watch::Sender::new(0),
        };
        (shared, seen)
    }

    pub(crate) fn desk(&self) -> MutexGuard<'_, Desk> {
        self.desk.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn conflicts_changed(&self) {
        self.conflicts.send_modify(|count| *count += 1);
    }

    #[cfg(test)]
    pub(crate) fn conflicts_seen(&self) -> u64 {
        *self.conflicts.borrow()
    }

    #[cfg(test)]
    pub(crate) fn shown(&self) -> Arc<View> {
        Arc::clone(&self.view.borrow())
    }

    pub(crate) fn show(&self, view: &View) {
        self.view.send_if_modified(|shown| {
            let is_new = **shown != *view;
            if is_new {
                *shown = Arc::new(view.clone());
            }
            is_new
        });
    }
}

/// Why an engine cannot start.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StartError {
    /// Its journal cannot be opened.
    #[error(transparent)]
    Journal(#[from] JournalError),
    /// The system gives no thread.
    #[error("the engine's thread cannot be started")]
    Thread(#[source] std::io::Error),
}

/// The engine of one root, running. Dropping it tells it to stop; [`stop`](Self::stop) waits for
/// that.
#[derive(Debug)]
pub struct Engine {
    sender: mpsc::Sender<Message>,
    stopping: watch::Sender<bool>,
    shared: Arc<Shared>,
    view: watch::Receiver<Arc<View>>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    /// Starts syncing `root`, a root of `drive_key` in `database`, with `drive`. Requests run on
    /// `runtime`, which has to outlive the engine and needs its I/O and time drivers. Nothing else
    /// may write to the root's base, nor open its journal. What the journal knows is in the first
    /// [`view`](Self::view) already. **This blocks**, on the disk.
    ///
    /// # Errors
    ///
    /// [`StartError`].
    pub fn start<D: Drive>(
        database: Arc<Database>,
        drive: D,
        (drive_key, root): (DriveKey, RootKey),
        settings: Settings,
        runtime: Handle,
    ) -> Result<Self, StartError> {
        let journal = Journal::open(&settings.journal)?;
        let (shared, view) = Shared::new();
        let shared = Arc::new(shared);
        let (sender, receiver) = mpsc::channel();
        let (stopping, stop) = watch::channel(false);
        let mut worker = Worker::new(Parts {
            database,
            drive: Arc::new(drive),
            runtime,
            key: (drive_key, root),
            settings,
            journal,
            shared: Arc::clone(&shared),
            sender: sender.clone(),
            receiver,
            stopping: stop,
        });
        // Before anybody sees the first view.
        worker.remember();
        // So that a program finds its files at once. What fails here is told by the first cycle.
        if let Err(halt) = worker.serve_programs() {
            tracing::warn!(?halt, "what is online only is not known yet");
        }
        let thread = std::thread::Builder::new()
            .name("engine".to_owned())
            .spawn(move || Running::new(worker).run())
            .map_err(StartError::Thread)?;
        Ok(Self {
            sender,
            stopping,
            shared,
            view,
            thread: Some(thread),
        })
    }

    /// What there is to show, now and each time it changes.
    #[must_use]
    pub fn view(&self) -> watch::Receiver<Arc<View>> {
        self.view.clone()
    }

    /// Changes its number whenever anything of what [`conflicts`](crate::conflicts) gives became another
    /// by the engine's doing or by what it saw, a generation included.
    #[must_use]
    pub fn conflicts_changed(&self) -> watch::Receiver<u64> {
        self.shared.conflicts.subscribe()
    }

    fn tell(&self, message: Message) {
        // The thread is only gone when it ended, and then nothing is left to tell.
        let _ = self.sender.send(message);
    }

    /// Looks at both sides now: the user asks for it, the network is back, the account signed in
    /// again, the disk was mounted.
    pub fn look(&self) {
        self.tell(Message::Look);
    }

    /// The change feed applied something, or came to its end.
    pub fn tree_changed(&self) {
        self.tell(Message::TreeChanged);
    }

    /// Tries again now what failed and waits for its time.
    pub fn retry(&self) {
        self.tell(Message::Retry);
    }

    /// Changes [`Settings::large_files_wait`]: the network became a metered one, or is one no more, or
    /// the user lets large files go on all the same. A transfer under way that has to wait now stops at
    /// once and goes on from there later.
    pub fn large_files_wait(&self, from: Option<u64>) {
        self.tell(Message::LargeFilesWait(from));
    }

    /// Somebody may have given the account the right to change the library, or have ended that files are checked out in it:
    /// it counts as one nobody has tried yet ([`Writes::Untried`](crate::Writes::Untried)), and the next upload shows
    /// whether it takes changes. Both sides are merged first, and nothing is deleted on either. Of a drive that is
    /// no [library](Drive::is_library) it counts as one that takes them.
    pub fn try_writing_again(&self) {
        self.tell(Message::TryWritingAgain);
    }

    /// The user has read what the issues of
    /// [`Group::ChangedInTrash`](crate::Group::ChangedInTrash) say that began `until` then, in seconds
    /// since 1970: they are told no more. Every other issue stays until its cause is gone.
    pub fn dismiss(&self, until: i64) {
        self.dismiss_group(Group::ChangedInTrash, until);
    }

    /// The same for the issues of `group`: those of a group that [is a notice](Group::is_notice) are over,
    /// and those of [`Group::LeftDrive`] are told no more while nothing changes. Of another group nobody
    /// can say that it is over but its cause. Nothing that begins later is read by that, however late
    /// `until` is.
    pub fn dismiss_group(&self, group: Group, until: i64) {
        self.tell(Message::Dismiss(group, until));
    }

    /// The user's answer for the documents `ids`, whose pages were deleted here. It holds for those that
    /// [`Group::LinkDeleted`] shows at this moment, and no others; how many these are.
    ///
    /// It is not kept over a restart: what was not carried out until then is asked again.
    pub fn answer_links(&self, ids: &[ItemId], answer: LinkAnswer) -> usize {
        let accepted: Vec<RemoteId> = {
            let view = self.view.borrow();
            let shown: HashSet<&str> = view
                .issues
                .iter()
                .filter(|issue| issue.group == Group::LinkDeleted)
                .filter_map(|issue| issue.id.as_deref())
                .collect();
            let wanted: HashSet<&str> = ids.iter().map(ItemId::as_str).collect();
            wanted
                .intersection(&shown)
                .map(|id| RemoteId::new(id))
                .collect()
        };
        if !accepted.is_empty() {
            self.shared.desk().answer_links(&accepted, answer);
            self.tell(Message::Look);
        }
        accepted.len()
    }

    /// Takes the documents `ids` out of the drive's trash, with the folders above them that are in it. It
    /// holds for those that [`Group::LinkInTrash`] shows at this moment, and no others; how many these are.
    /// One that cannot be taken out goes on being told. While the root only downloads it holds for none.
    ///
    /// It is not kept over a restart, nor once no page of the document is here; what the user is told is.
    #[must_use]
    pub fn restore_documents(&self, ids: &[ItemId]) -> usize {
        let accepted: Vec<ItemId> = {
            let view = self.view.borrow();
            let shown = view.issues.iter();
            let shown: HashSet<&str> = shown
                .filter(|issue| issue.group == Group::LinkInTrash)
                .filter_map(|issue| issue.id.as_deref())
                .collect();
            let ids: HashSet<&ItemId> = ids.iter().collect();
            ids.into_iter()
                .filter(|id| shown.contains(id.as_str()))
                .cloned()
                .collect()
        };
        let count = self.shared.desk().want(accepted);
        if count > 0 {
            self.tell(Message::Look);
        }
        count
    }

    /// The user's answer to the safety stop `id`. It holds for the files that stop shows, and no
    /// others. The first answer holds: to a second one the stop has [`Changed`](Answered::Changed), as
    /// [`Stop::answered`] says from the next view on.
    ///
    /// It is not kept over a restart: about what was not carried out until then the user is asked again, and
    /// nothing of it is deleted before.
    #[must_use]
    pub fn answer(&self, id: u64, verdict: Verdict) -> Answered {
        let answered = self.shared.desk().answer(id, verdict);
        if answered == Answered::Accepted {
            self.tell(Message::Look);
        }
        answered
    }

    /// Stops, and waits until what was begun is recorded or left for the next start: a moment, or as
    /// long as one step of the disk takes. **This blocks.**
    pub fn stop(mut self) {
        self.tell_to_stop();
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::error!("the engine's thread had panicked");
        }
    }

    fn tell_to_stop(&self) {
        self.stopping.send_replace(true);
        self.tell(Message::Stop);
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.tell_to_stop();
    }
}

/// How long until the next cycle, growing while it stays the same.
#[derive(Debug, Default)]
struct Pause {
    times: u32,
}

impl Pause {
    fn next(&mut self, first: Duration, longest: Duration) -> Duration {
        let pause = first
            .saturating_mul(1_u32.checked_shl(self.times).unwrap_or(u32::MAX))
            .min(longest);
        self.times = self.times.saturating_add(1);
        pause
    }
}

/// The engine's thread.
struct Running<D: Drive> {
    worker: Worker<D>,
    watcher: Option<Watcher>,
    /// The number of the watcher that counts; the messages of an earlier one do not.
    watching: u64,
    watch_after: Instant,
    soon: Pause,
    retry: Pause,
}

impl<D: Drive> Drop for Running<D> {
    fn drop(&mut self) {
        // Also after a panic, so that nobody waits for a thread that is gone.
        self.worker.serves_no_more();
        self.worker.view.state = State::Stopped;
        self.worker.show();
    }
}

impl<D: Drive> Running<D> {
    fn new(worker: Worker<D>) -> Self {
        Self {
            worker,
            watcher: None,
            watching: 0,
            watch_after: Instant::now(),
            soon: Pause::default(),
            retry: Pause::default(),
        }
    }

    fn run(mut self) {
        self.worker.look_how_much_is_trashed();
        while !self.worker.is_stopping() {
            self.watch();
            let result = self.worker.cycle();
            let wait = match result {
                Ok(next) => self.after(next),
                Err(Halt::Stop) => break,
                Err(Halt::News) => Duration::ZERO,
                Err(halt) => self.halted(&halt),
            };
            self.worker.show();
            if !self.wait(wait) {
                break;
            }
        }
        if let Some(watcher) = self.watcher.take() {
            watcher.stop();
        }
    }

    fn after(&mut self, next: Next) -> Duration {
        self.retry = Pause::default();
        // One from before the start says nothing of a cycle that ended before it had a plan, and an answered
        // one nothing at all.
        let stop = self.worker.view.stop.as_ref();
        if stop.is_some_and(|stop| !stop.answered) && next == Next::Rest {
            // Whether the drive is still empty is asked by its change feed.
            return REST;
        }
        let pause = match next {
            Next::Now => {
                self.soon = Pause::default();
                return Duration::ZERO;
            }
            Next::Soon => self.soon.next(SOON, LONGEST_SOON),
            Next::Waits | Next::Rest => {
                self.soon = Pause::default();
                REST
            }
        };
        self.worker.rest(next);
        let mut pause = pause;
        if self.worker.look_again {
            pause = pause.min(self.worker.settings.open_quiet + Duration::from_secs(1));
        }
        let retry = self.worker.issues.next_retry(self.worker.now());
        let times = retry.into_iter().chain(self.worker.stale_until());
        let times = times.chain(self.worker.written_until());
        let times = times.chain(self.worker.missing_until());
        let times = times.chain(self.worker.trial_until());
        if let Some(at) = times.chain(self.worker.wakes).min() {
            let left = u64::try_from(at.saturating_sub(self.worker.now())).unwrap_or(0);
            pause = pause.min(Duration::from_secs(left.max(1)));
        }
        pause
    }

    fn halted(&mut self, halt: &Halt) -> Duration {
        let pause = match halt {
            Halt::Drive(DriveError::Throttled(Some(asked))) => *asked,
            Halt::Drive(_) => self.retry.next(RETRY, LONGEST_RETRY),
            Halt::Folder(_) => {
                // It holds the folder's watches, or watches another one.
                self.watcher = None;
                FOLDER
            }
            Halt::DiskFull | Halt::Database(_) => TROUBLE,
            // Only the change feed, or the user, ends these.
            Halt::Feed | Halt::Stop => REST,
            Halt::News => Duration::ZERO,
        };
        tracing::info!(?halt, ?pause, "syncing waits");
        self.worker.halt(halt, pause);
        if matches!(halt, Halt::Drive(DriveError::SignInAgain)) {
            return REST;
        }
        pause
    }

    /// Waits for `pause`, or until something is to be looked at; whether to go on.
    fn wait(&mut self, pause: Duration) -> bool {
        let until = Instant::now() + pause;
        let mut look = std::mem::take(&mut self.worker.again);
        loop {
            // Everything that is there already belongs to one look.
            let left = if look {
                Duration::ZERO
            } else {
                until.saturating_duration_since(Instant::now())
            };
            match self.worker.receiver.recv_timeout(left) {
                Ok(Message::Stop) | Err(RecvTimeoutError::Disconnected) => return false,
                Ok(message) => {
                    self.worker.note(message);
                    look |= std::mem::take(&mut self.worker.again);
                }
                Err(RecvTimeoutError::Timeout) => {
                    if !look && !pause.is_zero() {
                        // Its time has come without news: some changes reach nobody.
                        self.worker.look_at_everything();
                    }
                    return true;
                }
            }
        }
    }

    /// Starts watching the folder when nobody does.
    fn watch(&mut self) {
        if self.worker.watch_ended {
            self.worker.watch_ended = false;
            self.watcher = None;
        }
        if self.watcher.is_none() {
            self.worker.is_watched = false;
            self.worker.look_at_everything();
        }
        if self.watcher.is_some()
            || !self.worker.settings.watch
            || Instant::now() < self.watch_after
        {
            return;
        }
        self.watch_after = Instant::now() + WATCH_AGAIN;
        let Some(path) = self.worker.local_path() else {
            return;
        };
        let mut options = Options::new(path.clone());
        options.skip = Arc::new(|name, kind| {
            kind == Kind::Other
                && asya_drive_local::Name::from_disk(name).is_ok_and(|name| name.is_ours())
        });
        let started = asya_drive_portable::open_folder(&path)
            .map_err(asya_drive_watch::StartError::from)
            .and_then(|folder| Watcher::start(options, &folder));
        match started {
            Ok((watcher, mut updates)) => {
                self.watching += 1;
                self.worker.watching = self.watching;
                let (number, sender) = (self.watching, self.worker.sender.clone());
                self.worker.runtime.spawn(async move {
                    while let Some(update) = updates.next().await {
                        if sender.send(Message::Watch(number, update)).is_err() {
                            break;
                        }
                    }
                });
                self.watcher = Some(watcher);
            }
            Err(error) => {
                tracing::info!(%error, "the sync folder is not watched");
            }
        }
    }
}

impl<D: Drive> Worker<D> {
    /// Takes in what a message says, for the next cycle.
    pub(crate) fn note(&mut self, message: Message) {
        match message {
            Message::TreeChanged => {
                self.news.there = true;
                self.again = true;
            }
            Message::Stop => self.again = true,
            Message::Look => {
                self.news.here = true;
                self.look_at_everything();
                self.again = true;
            }
            Message::Retry => {
                self.news.here = true;
                self.look_at_everything();
                self.issues.retry_now();
                self.ask_denied_again();
                self.again = true;
            }
            Message::LargeFilesWait(from) => {
                self.settings.large_files_wait = from;
                self.again = true;
            }
            Message::TryWritingAgain => {
                self.news.here = true;
                self.tries_again = true;
                self.look_at_everything();
                self.issues.retry_now();
                self.again = true;
            }
            Message::Dismiss(group, until) => {
                // What came since the user was shown the last list is not read, whatever time they say.
                let shown = self.view.issues.iter().map(|issue| issue.since).max();
                let until = shown.map_or(until, |shown| shown.min(until));
                let read = self.dismissed.entry(group).or_insert(until);
                *read = until.max(*read);
                self.again = true;
            }
            Message::Watch(number, update) => {
                if number != self.watching {
                    return;
                }
                match update {
                    Update::Look(report) => {
                        self.news.here |= match &report.scan {
                            Scan::Everything => true,
                            Scan::Places(places) => places.iter().any(|place| !place.own),
                        };
                        self.look_at_more(report.scan);
                        self.open.paths = report
                            .open
                            .into_iter()
                            .filter(|file| !file.settled)
                            .map(|file| file.path)
                            .collect();
                        self.open.recent = report.more_open.then_some(self.settings.open_quiet);
                        self.issues.maybe_closed();
                        self.again = true;
                    }
                    Update::Mode(mode) => {
                        tracing::info!(?mode, "watching the sync folder");
                        self.is_watched = matches!(mode, Mode::Watching { .. });
                        // What came before that was not reported.
                        self.look_at_everything();
                    }
                    Update::Stopped(reason) => {
                        tracing::info!(%reason, "the sync folder is not watched any more");
                        self.watch_ended = true;
                        self.is_watched = false;
                        self.look_at_everything();
                        self.open.recent = Some(self.settings.open_quiet);
                        self.again = true;
                    }
                }
            }
            // A step's answer that comes after its plan: the plan waits for all of them.
            Message::Brought(..) => tracing::error!("an answer nobody waits for"),
            // That plan was cut short. The content is recorded, or the next plan wants it again.
            Message::Filled { id, request, .. } => {
                if let (Some(supply), Some(request)) = (&self.supply, request) {
                    supply.why_not(&id, request);
                }
                self.again = true;
            }
            Message::Supplied(is_stale) => {
                self.view.feed_wanted += u64::from(is_stale);
                self.again = true;
            }
        }
    }

    pub(crate) fn look_at_more(&mut self, scan: Scan) {
        let Scan::Places(more) = scan else {
            self.look_at_everything();
            return;
        };
        if let LookAt::Places(places) = &mut self.look_at {
            places.extend(more);
            if places.len() > PLACES {
                self.look_at_everything();
            }
        }
    }

    fn local_path(&self) -> Option<std::path::PathBuf> {
        let roots = self.database.store().sync_roots(self.key.0).ok()?;
        roots
            .into_iter()
            .find(|root| root.key == self.root)
            .map(|root| root.local_path)
    }
}

#[cfg(test)]
mod tests {
    use asya_drive_sync::StopReason as Why;

    use super::*;

    fn stop(files: &[&str], reason: Why) -> asya_drive_sync::Stop {
        asya_drive_sync::Stop {
            side: Side::Local,
            reason,
            files: files.iter().map(|id| RemoteId::new(id)).collect(),
            online: Vec::new(),
            synced: 10,
        }
    }

    fn files(ids: &[RemoteId]) -> Vec<StopFile> {
        ids.iter()
            .map(|id| StopFile {
                id: asya_drive_state::ItemId::new(id.as_str()).unwrap(),
                path: id.as_str().into(),
                online: None,
            })
            .collect()
    }

    fn shown(desk: &mut Desk, stop: &asya_drive_sync::Stop) -> Stop {
        desk.stop_for(stop, files);
        desk.stop.clone().unwrap()
    }

    #[test]
    fn a_stop_says_what_is_online_only_at_the_moment() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        let mut asked = stop(&["a", "b"], Why::TooMany);
        asked.online = vec![RemoteId::new("a")];
        let online =
            |stop: &Stop| -> Vec<_> { stop.files.iter().map(|file| file.online).collect() };
        let first = shown(&mut desk, &asked);
        assert_eq!(online(&first), [Some(true), Some(false)]);
        // One was opened, and the space of the other was given back.
        asked.online = vec![RemoteId::new("b")];
        let next = shown(&mut desk, &asked);
        assert_eq!(next.id, first.id);
        assert_eq!(online(&next), [Some(false), Some(true)]);
    }

    #[test]
    fn a_stop_keeps_its_number_and_an_answer_is_for_the_files_it_shows() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        let first = shown(&mut desk, &stop(&["a", "b"], Why::TooMany));
        let more = shown(&mut desk, &stop(&["a", "b", "c"], Why::TooMany));
        assert_eq!(first, more, "what came later is not in it");
        assert!(desk.waits());
        assert_eq!(desk.answer(first.id, Verdict::Delete), Answered::Accepted);
        let decided: Vec<&str> = desk.decisions.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(decided, ["a", "b"]);

        // One of them is asked about again, for whatever reason: not with the number that was answered.
        let next = shown(&mut desk, &stop(&["a", "b", "c"], Why::TooMany));
        assert!(desk.waits() && !next.answered);
        let other = shown(&mut desk, &stop(&["c"], Why::TooMany));
        assert!(first.id < next.id && next.id < other.id);
        assert_eq!(desk.answer(next.id, Verdict::Restore), Answered::Changed);
        desk.questions_are_over();
        assert!(desk.stop.is_none());
        assert_eq!(desk.answer(other.id, Verdict::Restore), Answered::Changed);
    }

    #[test]
    fn the_first_answer_holds_until_the_question_is_over() {
        for (first, late) in [
            (Verdict::Restore, Verdict::Delete),
            (Verdict::Delete, Verdict::Restore),
        ] {
            let (shared, _) = Shared::new();
            let mut desk = shared.desk();
            desk.goes(true);
            desk.asked.insert((Side::Local, RemoteId::new("a")));
            let stop = shown(&mut desk, &stop(&["a"], Why::TooMany));
            assert_eq!(desk.answer(stop.id, first), Answered::Accepted);
            let decisions = desk.decisions.clone();
            for verdict in [late, first] {
                assert_eq!(desk.answer(stop.id, verdict), Answered::Changed);
            }
            assert_eq!(desk.decisions, decisions);
            assert!(!desk.waits() && desk.is_newer);
            let answered = Stop {
                answered: true,
                ..stop
            };
            assert_eq!(desk.stop, Some(answered));
            desk.questions_are_over();
            assert!(desk.stop.is_none() && desk.asked.is_empty());
            assert!(desk.decisions.is_empty() && desk.answered.is_empty());
        }
    }

    /// Two were asked about, and one of them came back while the other waits for the drive.
    #[test]
    fn an_answer_is_over_for_each_file_by_itself() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        let one = |id: &str| (Side::Local, RemoteId::new(id));
        desk.asked.extend([one("a"), one("b")]);
        let stop = shown(&mut desk, &stop(&["a", "b"], Why::TooMany));
        assert_eq!(desk.answer(stop.id, Verdict::Delete), Answered::Accepted);
        desk.only_asks(&[one("b")]);
        assert_eq!(desk.asked, Asked::from([one("b")]));
        let left: Vec<&str> = desk.decisions.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(left, ["b"]);
        assert!(desk.stop.is_some() && desk.answered.contains(&Side::Local));
    }

    #[test]
    fn what_is_only_downloaded_has_no_question_about_the_drive() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        desk.goes(true);
        let one = |side| (side, RemoteId::new("a"));
        desk.asked.extend([one(Side::Local), one(Side::Remote)]);
        desk.answered.extend([Side::Local, Side::Remote]);
        for side in [Side::Local, Side::Remote] {
            desk.decisions.push(Decision {
                side,
                id: RemoteId::new("a"),
                choice: Choice::Delete,
            });
        }
        // The answer for a document has nothing to do with it.
        desk.answer_links(&[RemoteId::new("page")], LinkAnswer::BringBack);
        desk.goes(false);
        assert_eq!(desk.asked, Asked::from([one(Side::Local)]));
        assert_eq!(desk.answered, HashSet::from([Side::Local]));
        let left = desk.decisions.iter().map(|one| (one.side, one.id.as_str()));
        let left: Vec<_> = left.collect();
        assert_eq!(left, [(Side::Local, "a"), (Side::Remote, "page")]);
    }

    #[test]
    fn what_came_back_is_asked_about_and_not_decided() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        let one = |id: &str| (Side::Local, RemoteId::new(id));
        desk.asked.extend([one("a"), one("b")]);
        let stop = shown(&mut desk, &stop(&["a", "b"], Why::TooMany));
        assert_eq!(desk.answer(stop.id, Verdict::Delete), Answered::Accepted);
        desk.came_back(&[one("a")]);
        let left: Vec<&str> = desk.decisions.iter().map(|one| one.id.as_str()).collect();
        assert_eq!(left, ["b"]);
        assert_eq!(desk.asked.len(), 2);
    }

    /// It would be asked about again without its answer, and with one for what is not online only nothing
    /// would ever be asked again.
    #[test]
    fn the_answer_for_what_stays_online_only_outlives_its_question() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        desk.goes(true);
        let one = |id: &str| (Side::Local, RemoteId::new(id));
        desk.asked.extend([one("a"), one("b"), one("c")]);
        let first = shown(&mut desk, &stop(&["a", "b"], Why::TooMany));
        assert_eq!(desk.answer(first.id, Verdict::Restore), Answered::Accepted);
        // Nobody answered for "c", and "b" has its content here.
        let staying = desk.staying(|id| id.as_str() != "b");
        assert_eq!(staying, Asked::from([one("a")]));
        desk.questions_are_over_but(&[one("a")]);
        assert_eq!(desk.asked, staying);
        assert!(desk.stop.is_none() && desk.answered.is_empty());
        let answers = |desk: &Desk| {
            let decided = desk.decisions.iter();
            let decided = decided.map(|one| (one.id.as_str().to_owned(), one.choice));
            decided.collect::<Vec<_>>()
        };
        assert_eq!(answers(&desk), [("a".to_owned(), Choice::BringBack)]);

        // The next start knows it, but not better than what the user said since.
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        desk.decisions.push(Decision {
            side: Side::Local,
            id: RemoteId::new("d"),
            choice: Choice::Delete,
        });
        desk.stays_with(Asked::from([one("a")]));
        desk.stays_with(Asked::from([one("d")]));
        assert_eq!(
            answers(&desk),
            [
                ("d".to_owned(), Choice::Delete),
                ("a".to_owned(), Choice::BringBack),
            ]
        );
        assert_eq!(desk.asked, Asked::from([one("a"), one("d")]));
    }

    /// The answer for a document is no part of any stop.
    #[test]
    fn a_question_that_is_over_takes_no_other_answer_with_it() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        desk.asked.insert((Side::Local, RemoteId::new("a")));
        let stop = shown(&mut desk, &stop(&["a"], Why::TooMany));
        assert_eq!(desk.answer(stop.id, Verdict::Delete), Answered::Accepted);
        desk.answer_links(&[RemoteId::new("a")], LinkAnswer::BringBack);
        desk.questions_are_over();
        let left: Vec<_> = desk.decisions.iter().map(|one| one.side).collect();
        assert_eq!(left, [Side::Remote]);
    }

    #[test]
    fn a_stop_from_before_a_restart_keeps_its_number_and_no_other_gets_it() {
        let (before, _) = Shared::new();
        let mut last = shown(&mut before.desk(), &stop(&["a"], Why::TooMany));
        // The clock was put back since.
        last.id += 1_000_000_000_000_000;
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        desk.shows_again(last.clone());
        let still = shown(&mut desk, &stop(&["a", "b"], Why::TooMany));
        assert_eq!(still, last);
        let other = shown(&mut desk, &stop(&["b"], Why::TooMany));
        assert!(other.id > last.id);
        assert_eq!(desk.answer(last.id, Verdict::Delete), Answered::Changed);
    }

    #[test]
    fn an_empty_drive_offers_no_deleting() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        let shown = shown(&mut desk, &stop(&["a"], Why::LooksEmpty));
        assert_eq!(desk.answer(shown.id, Verdict::Delete), Answered::NotOffered);
        assert_eq!(
            desk.answer(shown.id, Verdict::Restore),
            Answered::NotOffered
        );
        assert_eq!(desk.decisions, Vec::new());
        assert!(desk.waits() && !desk.is_newer);
        // What is here can only be uploaded again when anything is.
        desk.goes(true);
        assert_eq!(desk.answer(shown.id, Verdict::Delete), Answered::NotOffered);
        assert_eq!(desk.answer(shown.id, Verdict::Restore), Answered::Accepted);
        assert_eq!(desk.decisions.len(), 1);
    }

    #[test]
    fn an_answer_is_for_the_side_the_stop_is_about() {
        let (shared, _) = Shared::new();
        let mut desk = shared.desk();
        let here = stop(&["a"], Why::TooMany);
        let there = asya_drive_sync::Stop {
            side: Side::Remote,
            ..here.clone()
        };
        let first = shown(&mut desk, &here);
        let second = shown(&mut desk, &there);
        assert_eq!((first.deletes, second.deletes), (Whose::Here, Whose::There));
        assert_eq!(desk.answer(first.id, Verdict::Delete), Answered::Changed);
        assert_eq!(desk.answer(second.id, Verdict::Delete), Answered::Accepted);
        assert_eq!(desk.decisions[0].side, Side::Remote);
        assert_eq!(desk.answered, HashSet::from([Side::Remote]));
        // While only downloading nothing is deleted there.
        let third = shown(&mut desk, &there);
        assert_ne!(third.id, second.id);
        desk.goes(false);
        assert!(desk.stop.is_none());
        let here = shown(&mut desk, &here);
        desk.goes(false);
        assert_eq!(desk.stop, Some(here));
    }

    #[test]
    fn pauses_grow_to_the_longest() {
        let mut pause = Pause::default();
        let waited: Vec<u64> = (0..8)
            .map(|_| pause.next(SOON, LONGEST_SOON).as_secs())
            .collect();
        assert_eq!(waited, [1, 2, 4, 8, 16, 32, 60, 60]);
        pause.times = 40;
        assert_eq!(pause.next(RETRY, LONGEST_RETRY), LONGEST_RETRY);
    }
}
