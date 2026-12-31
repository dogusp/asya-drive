//! The cycle: from what both sides are to nothing left to do. Everything here runs on the root's
//! one thread.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use asya_drive_local::{Error as DiskError, Identity, RelPath, RootId, SyncRoot};
use asya_drive_state::{
    Answer, DeltaItem, DriveKey, Fate, ItemId, Question as Asked, Relisting, RootKey,
};
use asya_drive_sync::{
    Action, Choice, Decision, Existence, LocalHash, LocalRef, Mode, NameRules, Options, Plan,
    Question, Reason, RemoteId, RemoteRef, Resync, Side, Step, StopReason as Why,
};
use futures_util::{StreamExt as _, stream};
use tokio::{runtime::Handle, sync::watch};

use crate::{
    Settings,
    absence::Absences,
    conflicts::Conflict,
    convert::{self, Rules},
    database::Database,
    drive::{ContentHash, Drive, DriveError, QUESTIONS_AT_A_TIME},
    engine::{Message, Shared},
    execute::End,
    issues::{Group, Issues, Read, Retry, key},
    journal::{Entry, Journal, JournalError},
    missing::Missing,
    on_demand::Marked,
    online::NotFreed,
    pins::Looked,
    scan::{self, Found, Hashes, Here, OpenFiles, Pages},
    send::{INTO, Refused, content_key},
    supply::Supply,
    system::{Pin, Placeholders},
    there::{self, NotNow, There},
    trash::CameBack,
    view::{
        Activity, Done, FolderProblem, Phase, State, Stop, StopFile, StopReason, View, Waiting,
        Whose,
    },
    wait::{NEWS_EVERY, NEWS_SOON, Wait},
    writes::{Trying, Writes},
};

/// After how many answers of a library that something is not there it is asked whether the library itself is.
const ODD_AT_A_TIME: usize = 100;
/// How often one cycle plans again after its questions were answered.
const ROUNDS: usize = 16;
/// How many things done are remembered to be shown.
const ACTIVITY: usize = 500;
/// The view is sent at most this often while files are on their way.
pub(crate) const SHOW_EVERY: Duration = Duration::from_millis(250);

/// How long a plan runs before it is cut short for a change on this computer, at first and at the
/// longest. What is on its way is given up then and goes on in the next plan, after its part was read
/// back: that must not happen all the time.
pub(crate) const CUT_AFTER: Duration = Duration::from_secs(10);
pub(crate) const LONGEST_CUT_AFTER: Duration = Duration::from_secs(2 * 60);
/// The same for a change on the drive. The feed also tells of what the engine itself does there.
const CUT_FOR_THE_DRIVE_AFTER: Duration = Duration::from_secs(5 * 60);

/// What changed while a plan ran.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct News {
    /// Somebody else than the engine changed something here, or the user asked for a look.
    pub(crate) here: bool,
    /// The drive's tree changed.
    pub(crate) there: bool,
}

impl News {
    /// Whether a plan that has run for `ran` ends for them.
    pub(crate) fn cut(self, ran: Duration, cut_after: Duration) -> bool {
        self.here && ran >= cut_after || self.there && ran >= CUT_FOR_THE_DRIVE_AFTER
    }
}

/// Why a cycle ends before its plan does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Halt {
    /// The engine is to stop.
    Stop,
    /// The change feed has to go on first.
    Feed,
    /// Something changed while a long plan ran: it is planned anew, with what is left of the old one.
    News,
    Drive(DriveError),
    DiskFull,
    Folder(FolderProblem),
    Database(String),
}

impl From<JournalError> for Halt {
    fn from(error: JournalError) -> Self {
        Self::Database(error.to_string())
    }
}

impl From<asya_drive_state::Error> for Halt {
    fn from(error: asya_drive_state::Error) -> Self {
        Self::Database(error.to_string())
    }
}

impl From<NotNow> for Halt {
    fn from(error: NotNow) -> Self {
        match error {
            NotNow::Feed => Self::Feed,
            // Only the drive can end this, so it is asked again, and the user can see why.
            NotNow::NoTop(service) => Self::Drive(DriveError::Failed(format!(
                "{service} does not say which folder is its top folder."
            ))),
            NotNow::Database(what) => Self::Database(what),
        }
    }
}

/// When the next cycle begins, if nothing asks for one before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Next {
    /// At once: something was done, so there may be more.
    Now,
    /// Something was in the way that is likely to pass.
    Soon,
    /// Something is left to do that waits for news: from the drive, that a file is not written to any
    /// more, or that large files go on. The user is not told that everything is done.
    Waits,
    /// Nothing is left to do, but for what there is an issue of.
    Rest,
}

/// What of the sync folder the next cycle has to look at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum LookAt {
    Everything,
    /// These places alone, if they are simple changes; else everything.
    Places(Vec<asya_drive_watch::Place>),
}

/// How long a program may write to a file before the user is told that it waits, in seconds.
const WRITTEN: i64 = 5 * 60;
/// How long the change feed has to tell what became of a file, in seconds.
const TOLD_WITHIN: i64 = 5 * 60;
/// How often the drive is listed in full, in seconds, for what its change feed never told of: a week. Hundreds
/// of requests on a large drive, so not more often; nothing is lost meanwhile.
pub(crate) const LISTED_EVERY: i64 = 7 * 24 * 3600;

/// A listed version the drive no longer had when it was asked for.
#[derive(Debug)]
pub(crate) struct Stale {
    /// What was asked for.
    pub(crate) version: String,
    /// The tree it was listed in.
    revision: u64,
    /// When the drive said so first.
    since: i64,
    /// It is not asked for again before, unless the feed tells something.
    until: i64,
    /// When the feed was asked for because of it.
    asked: i64,
    /// The drive was to be listed in full for it.
    listed: bool,
}

/// What the drive could not say whether it was made.
#[derive(Debug)]
pub(crate) struct Unanswered {
    /// What its record is called.
    pub(crate) record: String,
    /// What the drive said instead; `None` when its changes only came too fast.
    pub(crate) what: Option<String>,
}

/// One root's engine, without its thread.
#[allow(
    clippy::struct_excessive_bools,
    reason = "each says one thing about the next cycle"
)]
pub(crate) struct Worker<D> {
    pub(crate) database: Arc<Database>,
    pub(crate) drive: Arc<D>,
    pub(crate) runtime: Handle,
    /// The drive and the root in the database.
    pub(crate) key: (DriveKey, RootKey),
    pub(crate) root: RootKey,
    pub(crate) settings: Settings,
    pub(crate) journal: Journal,
    pub(crate) shared: Arc<Shared>,
    pub(crate) sender: mpsc::Sender<Message>,
    pub(crate) receiver: mpsc::Receiver<Message>,
    /// Set once, by [`Engine::stop`](crate::Engine::stop).
    pub(crate) stopping: watch::Receiver<bool>,
    pub(crate) view: View,
    pub(crate) shown: Instant,
    pub(crate) issues: Issues,
    pub(crate) issues_of: Option<RootId>,
    pub(crate) hashes: Hashes,
    unreadable: HashSet<Identity>,
    /// Which files are pages of the drive's documents.
    pub(crate) pages: Pages,
    /// Reads which files are online only. `None` while nothing here can: then no root with such files is
    /// synced ([`needs_marks`](Self::needs_marks)).
    pub(crate) system: Option<Arc<dyn Placeholders>>,
    /// Brings their contents.
    pub(crate) supply: Option<Arc<Supply>>,
    /// The supply knows the base.
    pub(crate) is_serving: bool,
    /// What the user always keeps here, when the last plan was made.
    pub(crate) keep: HashSet<RemoteId>,
    /// The files whose space cannot be given back.
    pub(crate) not_freed: HashMap<RemoteId, NotFreed>,
    /// The number of the last plan that was begun.
    pub(crate) plan_number: u64,
    /// Those of the last look, with what each stands for.
    pub(crate) marked: Marked,
    /// What the same look told beside the marks.
    pub(crate) looks: Vec<Looked>,
    /// The documents the user is asked about since their page was deleted here, each with when it was last changed on
    /// the drive as that was when they were asked ([`only_as_asked`](Self::only_as_asked)). As the journal has it.
    pub(crate) asked_links: HashMap<RemoteId, Option<i64>>,
    /// The wishes that the system's file manager did not show when it was told to, by the file's number.
    pub(crate) not_shown: HashSet<(u64, Pin)>,
    /// The files, as they were, of which the system did not take that they are as on the drive.
    pub(crate) not_settled: HashMap<Identity, asya_drive_local::FileState>,
    /// The system stopped showing the folder in this cycle, so its round does not end.
    pub(crate) is_lost: bool,
    /// The online-only files that are gone here, where that alone does not say that the user deleted them.
    pub(crate) missing: Missing,
    /// When the first step can be done that only waits for time to go by.
    pub(crate) wakes: Option<i64>,
    /// When the user last said something of a file or folder that stays always kept.
    pub(crate) still_kept: Option<i64>,
    /// The base has nothing that is online only, and nothing here makes it so.
    pub(crate) all_is_here: bool,
    /// What was wanted once of files on demand when the last plan was made.
    pub(crate) wishes: Vec<(ItemId, asya_drive_state::Wish)>,
    /// Since when each file waits that is still being written.
    writing: HashMap<asya_drive_sync::Identity, i64>,
    /// What the last look at the sync folder found, while only what is reported can differ from it.
    last: Option<Found>,
    /// What has to be looked at.
    pub(crate) look_at: LookAt,
    /// Every folder is watched, so what differs is reported.
    pub(crate) is_watched: bool,
    /// What the drive said of base items its tree has never had.
    asked: HashMap<String, Existence>,
    /// What a site's library said of what its feed calls gone.
    pub(crate) absences: Absences,
    /// Whether the drive takes changes is to be found out again.
    pub(crate) tries_again: bool,
    /// What is known of the uploads that show it.
    pub(crate) trying: Trying,
    /// What each folder of a library refused that was new in it.
    pub(crate) refused_in: HashMap<ItemId, Refused>,
    /// Whoever started the engine knew that the drive takes none.
    pub(crate) is_known_to_refuse: bool,
    /// Files whose listed version the drive no longer has, by id.
    pub(crate) stale: HashMap<String, Stale>,
    /// The feed had its time and did not tell what became of one of them: the drive is to be listed in
    /// full.
    wants_listing: bool,
    /// What is here and may be on the drive already, under the name it had then.
    pub(crate) unanswered: HashMap<Identity, Unanswered>,
    /// The user has read what the issues of a group say that began until then.
    pub(crate) dismissed: Read,
    pub(crate) revision: u64,
    pub(crate) open: OpenFiles,
    /// Temporary files that hold a part of a download, or all of it, by the remote file.
    pub(crate) partials: HashMap<String, Entry>,
    /// The conflicts of which one version was kept here, while the other's uploaded copy has still to go
    /// from the drive.
    pub(crate) kept_here: Vec<asya_drive_state::ConflictRecord>,
    /// What there was to show of each conflict after the last cycle.
    pub(crate) conflicts: Option<Vec<(asya_drive_state::ConflictKey, Option<Conflict>)>>,
    /// How long what the user wants of a conflict has waited, while that is all it does. Not begun, while it
    /// waits for what became of an upload.
    pub(crate) orders: HashMap<asya_drive_state::ConflictKey, Wait>,
    /// The revision of the drive's tree that was looked at last, but for cycles that did not reach the drive.
    looked_at: u64,
    /// The drive was asked for its changes since the last cycle that counted, or said something else: only
    /// then a cycle counts for what waits for it, so that being offline ends no wait.
    pub(crate) has_heard: bool,
    /// The files that are to leave and have no hash on the drive, and how long they have waited since the
    /// last of them joined: the files of a second folder are waited for as long as those of the first.
    hashless: (HashSet<RemoteId>, Option<Wait>),
    /// When the change feed was asked for the last time because something waits for news.
    news_asked: Option<i64>,
    /// How many cycles in a row made no plan, for want of a whole look at a page that came back.
    pub(crate) waited: u32,
    pub(crate) began: bool,
    pub(crate) cycle: u64,
    /// Something came while a plan ran that the next cycle has to look at.
    pub(crate) again: bool,
    /// The cycle after one that did not finish looked for everything the base has.
    looked: bool,
    /// What changed since the cycle began.
    pub(crate) news: News,
    /// How long a plan runs before news of this computer cut it short; longer after every cut, until a
    /// plan comes to its end.
    pub(crate) cut_after: Duration,
    /// The last plan was cut short. Until the next one runs, the user is shown that syncing goes on.
    pub(crate) was_cut: bool,
    /// A file counts as open only because it is recent.
    pub(crate) look_again: bool,
    /// The watcher whose messages count, and whether it ended.
    pub(crate) watching: u64,
    pub(crate) watch_ended: bool,
    /// Downloads run on this thread, one after the other: for tests that count steps.
    pub(crate) one_by_one: bool,
}

impl<D> std::fmt::Debug for Worker<D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Worker")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

/// What a worker is made of.
pub(crate) struct Parts<D> {
    pub(crate) database: Arc<Database>,
    pub(crate) drive: Arc<D>,
    pub(crate) runtime: Handle,
    pub(crate) key: (DriveKey, RootKey),
    pub(crate) settings: Settings,
    pub(crate) journal: Journal,
    pub(crate) shared: Arc<Shared>,
    pub(crate) sender: mpsc::Sender<Message>,
    pub(crate) receiver: mpsc::Receiver<Message>,
    pub(crate) stopping: watch::Receiver<bool>,
}

impl<D: Drive> Worker<D> {
    pub(crate) fn new(parts: Parts<D>) -> Self {
        let recent = Some(parts.settings.open_quiet);
        let on_demand = parts.settings.on_demand.clone();
        let mut settings = parts.settings;
        if settings.writes == Writes::Untried && !parts.drive.is_library() {
            // Nobody would ever answer.
            settings.writes = Writes::Allowed;
        }
        let is_known_to_refuse = settings.writes == Writes::Never;
        let tries_again = settings.tries_writing_again && parts.drive.is_library();
        parts.shared.desk().is_of_a_library = parts.drive.is_library();
        let view = View {
            writes: settings.writes,
            ..View::new()
        };
        Self {
            database: parts.database,
            drive: parts.drive,
            runtime: parts.runtime,
            key: parts.key,
            root: parts.key.1,
            settings,
            journal: parts.journal,
            shared: parts.shared,
            sender: parts.sender,
            receiver: parts.receiver,
            stopping: parts.stopping,
            view,
            shown: Instant::now(),
            issues: Issues::default(),
            issues_of: None,
            hashes: Hashes::new(),
            unreadable: HashSet::new(),
            pages: Pages::new(),
            system: on_demand.as_ref().map(|parts| Arc::clone(&parts.system)),
            supply: on_demand.map(|parts| parts.supply),
            is_serving: false,
            keep: HashSet::new(),
            not_freed: HashMap::new(),
            plan_number: 0,
            marked: Marked::new(),
            all_is_here: false,
            wishes: Vec::new(),
            looks: Vec::new(),
            asked_links: HashMap::new(),
            not_shown: HashSet::new(),
            not_settled: HashMap::new(),
            is_lost: false,
            missing: Missing::default(),
            wakes: None,
            still_kept: None,
            writing: HashMap::new(),
            last: None,
            look_at: LookAt::Everything,
            is_watched: false,
            asked: HashMap::new(),
            absences: Absences::default(),
            tries_again,
            trying: Trying::default(),
            refused_in: HashMap::new(),
            is_known_to_refuse,
            stale: HashMap::new(),
            wants_listing: false,
            unanswered: HashMap::new(),
            dismissed: Read::new(),
            revision: 0,
            open: OpenFiles {
                paths: HashSet::new(),
                recent,
            },
            partials: HashMap::new(),
            kept_here: Vec::new(),
            conflicts: None,
            orders: HashMap::new(),
            looked_at: 0,
            has_heard: false,
            hashless: (HashSet::new(), None),
            news_asked: None,
            waited: 0,
            began: false,
            cycle: 0,
            again: false,
            looked: false,
            news: News::default(),
            cut_after: CUT_AFTER,
            was_cut: false,
            look_again: false,
            watching: 0,
            watch_ended: false,
            one_by_one: false,
        }
    }

    /// Shows what the program knew when it ended: the first cycle that could say it anew may take long, or
    /// wait for the drive. What cannot be read is not known, and the first cycle tells what is wrong.
    pub(crate) fn remember(&mut self) {
        let bound = match self.bound() {
            Ok(bound) => bound,
            Err(halt) => {
                tracing::warn!(?halt, "what was known of the sync folder cannot be read");
                return;
            }
        };
        let id = convert::root_record(&bound).id;
        let both_ways = bound.two_way && self.goes_both_ways();
        self.shared.desk().goes(both_ways);
        if let Err(halt) = self.load_issues(id, bound.created_at) {
            tracing::warn!(?halt, "what was told and asked before is not known");
        }
        if self.view.stop.is_some() {
            self.view.state = State::SafetyStop;
        }
        self.show();
    }

    /// Reads what the journal knows of the root `id`, when that is not known yet: the issues, the safety stop
    /// that was shown and what the user was asked about. Without the last of these no plan may be made: it
    /// could delete what nobody answered for. `bound_at` is when the folder was bound ([`Journal::runs_for`]).
    pub(crate) fn load_issues(&mut self, id: RootId, bound_at: i64) -> Result<(), Halt> {
        if self.issues_of == Some(id) {
            return Ok(());
        }
        if self.issues_of.take().is_some() {
            // Those were questions about another folder.
            self.shared.desk().questions_are_over();
        }
        self.issues = Issues::default();
        (self.view.issues, self.view.issues_known) = (Arc::default(), false);
        self.journal.runs_for(id, bound_at)?;
        self.issues = Issues::load(&self.journal, id)?;
        self.absences = Absences::begin(self.journal.not_found(id)?);
        let asked = self.journal.asked_links(id)?.into_iter();
        self.asked_links = asked
            .map(|(id, changed)| (RemoteId::new(&id), changed))
            .collect();
        (self.view.issues, self.view.issues_known) = (Arc::new(self.issues.list()), true);
        self.load_questions(id)?;
        self.issues_of = Some(id);
        Ok(())
    }

    /// Reads the safety stop of the root `id` that was shown, without the files that are done with, and
    /// everything the user was asked about. No answer to it is known. When the journal does not know that, it is
    /// every file there is: a deletion of one is a question then, until a plan has shown what is left.
    fn load_questions(&mut self, id: RootId) -> Result<(), Halt> {
        let mut asked = self.journal.asked(id)?;
        if !self.journal.are_questions_known()? {
            let mut items = self.database.store().base_items(self.root)?;
            items.retain(|item| item.kind == asya_drive_state::BaseKind::File);
            if items.is_empty() {
                self.journal.has_no_questions()?;
            }
            for item in &items {
                let id = convert::remote_id(&item.id);
                asked.extend([(Side::Local, id.clone()), (Side::Remote, id)]);
            }
        }
        let staying = self.journal.staying(id)?;
        let mut stop = self.journal.stop(id)?;
        if let Some(stop) = &mut stop {
            let side = side_of(stop.deletes);
            let files = stop.files.iter();
            asked.extend(files.map(|file| (side, convert::remote_id(&file.id))));
            let mut left = Vec::new();
            let store = self.database.store();
            for file in stop.files.iter() {
                if let Some(item) = store.base_item(self.root, &file.id)? {
                    left.push(StopFile {
                        online: Some(item.online.is_some()),
                        ..file.clone()
                    });
                }
            }
            stop.files = Arc::new(left);
        }
        let mut desk = self.shared.desk();
        // While changes only come from the drive nothing is deleted there.
        asked.retain(|(side, _)| desk.both_ways || *side == Side::Local);
        desk.asked.extend(asked);
        desk.stays_with(staying);
        let is_shown =
            |stop: &Stop| !stop.files.is_empty() && (desk.both_ways || stop.deletes == Whose::Here);
        if let Some(stop) = stop.filter(is_shown)
            && desk.stop.is_none()
        {
            desk.shows_again(stop);
        }
        self.view.stop.clone_from(&desk.stop);
        Ok(())
    }

    /// Shows how much of the trash is the engine's: before the first cycle, which may never get so far.
    pub(crate) fn look_how_much_is_trashed(&mut self) {
        match self.journal.trashed() {
            Ok(bytes) => {
                self.view.trashed_bytes = bytes;
                self.show();
            }
            Err(error) => tracing::warn!(%error, "how much is in the trash is not known"),
        }
    }

    pub(crate) fn is_stopping(&self) -> bool {
        *self.stopping.borrow()
    }

    pub(crate) fn now(&self) -> i64 {
        (self.settings.clock)()
    }

    /// Shows what is in [`view`](Self::view).
    pub(crate) fn show(&mut self) {
        self.shown = Instant::now();
        if let Some(shown) = &mut self.view.stop {
            // The user may have answered since the cycle began.
            let desk = self.shared.desk();
            let stop = desk.stop.as_ref().filter(|stop| stop.id == shown.id);
            shown.answered = stop.map_or(shown.answered, |stop| stop.answered);
        }
        self.shared.show(&self.view);
    }

    /// No plan goes on with the one that was cut short.
    fn no_longer_cut(&mut self) {
        if std::mem::take(&mut self.was_cut) {
            self.view.nothing_on_its_way();
        }
    }

    pub(crate) fn show_state(&mut self, state: State) {
        if self.was_cut && matches!(state, State::GettingReady(_)) {
            return;
        }
        if self.view.state != state {
            self.view.state = state;
            self.show();
        }
    }

    pub(crate) fn did(&mut self, what: Done, path: PathBuf) {
        let mut activity = self.view.activity.to_vec();
        if activity.len() >= ACTIVITY {
            activity.remove(0);
        }
        activity.push(Activity {
            what,
            path,
            at: self.now(),
            cycle: self.cycle,
        });
        self.view.activity = Arc::new(activity);
    }

    /// Shows how a cycle left things that goes on with `next`.
    pub(crate) fn rest(&mut self, next: Next) {
        self.no_longer_cut();
        match next {
            Next::Now | Next::Soon => {}
            Next::Waits => self.view.state = State::Syncing,
            Next::Rest => {
                self.view.state = State::UpToDate;
                self.view.last_sync = Some(self.now());
                self.view.last_sync_revision = Some(self.revision);
            }
        }
    }

    /// Shows that a cycle ended for `halt`, which lasts for `pause` by itself.
    pub(crate) fn halt(&mut self, halt: &Halt, pause: Duration) {
        self.no_longer_cut();
        self.view.state = halted(halt, pause);
        // Large files wait for this now, and nobody knows what is left of them.
        (self.view.large_files, self.view.large_bytes) = (0, 0);
    }

    fn bound(&self) -> Result<asya_drive_state::SyncRoot, Halt> {
        let roots = self.database.store().sync_roots(self.key.0)?;
        roots
            .into_iter()
            .find(|root| root.key == self.root)
            .ok_or_else(|| Halt::Database("the sync folder is not in the database".to_owned()))
    }

    /// The drive's tree went from the revision `before` to `revision` by a change of ours, which tells
    /// nothing of what the change feed is waited for.
    pub(crate) fn tree_moved_on(&mut self, before: u64, revision: u64) {
        if self.revision != before {
            return;
        }
        for stale in self.stale.values_mut() {
            if stale.revision == before {
                stale.revision = revision;
            }
        }
        self.revision = revision;
    }

    /// The next cycle looks at the whole sync folder.
    pub(crate) fn look_at_everything(&mut self) {
        self.look_at = LookAt::Everything;
    }

    /// Whether the change feed still has to tell what became of `id`.
    pub(crate) fn is_stale(&self, id: &str) -> bool {
        let now = self.now();
        self.stale.get(id).is_some_and(|stale| {
            stale.revision == self.revision && (now..=now + TOLD_WITHIN).contains(&stale.until)
        })
    }

    /// The drive no longer has `version` of `id`. Whether the feed had its time since the drive said so
    /// first, and did not tell: what it told of other items meanwhile says nothing of this one.
    pub(crate) fn became_stale(&mut self, id: &str, version: &str) -> bool {
        let now = self.now();
        let before = self.stale.get(id).filter(|stale| stale.version == version);
        // A clock that was put back begins anew.
        let since = before
            .map(|stale| stale.since)
            .filter(|since| *since <= now);
        let since = since.unwrap_or(now);
        let had_its_time = now - since >= TOLD_WITHIN;
        // Every page brings the next cycle, which comes here again: without a distance that grows, one would ask for the
        // other without a pause.
        let next = |asked: i64| asked + (asked - since).clamp(NEWS_SOON, NEWS_EVERY);
        let asked = (before.map(|stale| stale.asked))
            .filter(|asked| (since..=now).contains(asked) && now < next(*asked));
        self.view.feed_wanted += u64::from(asked.is_none());
        let asked = asked.unwrap_or(now);
        let listed = before.is_some_and(|stale| stale.listed);
        self.wants_listing |= had_its_time && !listed;
        let stale = Stale {
            version: version.to_owned(),
            revision: self.revision,
            since,
            until: if had_its_time {
                now + TOLD_WITHIN
            } else {
                next(asked).min(since + TOLD_WITHIN)
            },
            asked,
            listed: listed || had_its_time,
        };
        self.stale.insert(id.to_owned(), stale);
        had_its_time
    }

    /// When the user is to be told of a file that is still being written.
    pub(crate) fn written_until(&self) -> Option<i64> {
        let now = self.now();
        let until = self.writing.values().map(|since| since + WRITTEN);
        until.filter(|until| *until > now).min()
    }

    /// When something that a site's library did not find is to be asked for the second time. Nothing is shown of that:
    /// everything else is synced meanwhile.
    pub(crate) fn missing_until(&self) -> Option<i64> {
        self.absences.pending_until(self.now())
    }

    /// A step ends that can be done at `at`, when nothing else is in its way: nobody is told, and the engine looks again
    /// then.
    pub(crate) fn waits_until(&mut self, at: i64) -> End {
        self.wakes = Some(self.wakes.map_or(at, |before| before.min(at)));
        End::Waits
    }

    /// When the first of them may be asked for again without news.
    pub(crate) fn stale_until(&self) -> Option<i64> {
        let ids = self.stale.keys().filter(|id| self.is_stale(id));
        ids.map(|id| self.stale[id].until).min()
    }

    /// Looks at both sides once and does what follows.
    pub(crate) fn cycle(&mut self) -> Result<Next, Halt> {
        self.cycle += 1;
        self.again = false;
        self.news = News::default();
        self.looked = false;
        self.look_again = false;
        self.wakes = None;
        self.unreadable.clear();
        self.partials.clear();
        self.view.confirming = 0;
        self.recall_trial()?;
        let mut bound = self.bound()?;
        if bound.two_way && !self.goes_both_ways() {
            // When it is turned on again, both sides are merged again.
            self.database.store().set_two_way(self.root, false)?;
            bound.two_way = false;
        }
        let waits = {
            let mut desk = self.shared.desk();
            desk.goes(bound.two_way);
            self.view.stop.clone_from(&desk.stop);
            desk.waits()
        };
        if self.view.state == State::SafetyStop && !waits {
            // It waits for the user no more.
            self.show_state(State::GettingReady(Phase::Scanning));
        }
        let settled = {
            let store = self.database.store();
            let status = store.tree(bound.drive).status()?;
            if status.revision != self.revision {
                self.revision = status.revision;
            }
            status.settled()
        };
        let record = convert::root_record(&bound);
        let mut root = SyncRoot::open(&bound.local_path, record)
            .map_err(|problem| Halt::Folder(problem.into()))?;
        if self.system.is_some() {
            root = root.with_online_only();
        }
        root = self.as_it_takes_changes(root)?;
        if !settled {
            return Err(Halt::Feed);
        }
        self.cycle_in(&bound, root)
    }

    /// The cycle in the open `root`, which the database knows as `bound`.
    pub(crate) fn cycle_in(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        mut root: SyncRoot,
    ) -> Result<Next, Halt> {
        // The marker may be one ahead: the program stopped between the two.
        if root.record().round != bound.mark.round {
            self.database
                .store()
                .record_round(self.root, root.record().round)?;
        }
        self.began = false;
        self.is_lost = false;
        let id = root.record().id;
        self.load_issues(id, bound.created_at)?;
        self.issues.begin();
        self.issues
            .review(&mut self.journal, &root, &self.dismissed)?;
        self.dismissed.clear();
        self.view.trashed_bytes = self.journal.trashed()?;
        let counts = (self.looked_at, self.orders.clone(), self.hashless.clone());
        let revision = self.database.store().tree(bound.drive).status()?.revision;
        self.has_heard = self.looked_at != revision;
        self.looked_at = revision;
        let result = self.run(bound, &mut root);
        if matches!(result, Err(Halt::Drive(_))) {
            self.nothing_comes_back(true);
            let still = std::mem::take(&mut self.orders);
            (self.looked_at, self.orders, self.hashless) = counts;
            // What ended in this cycle does not begin with an old count when it is asked for again.
            self.orders.retain(|pair, _| still.contains_key(pair));
        }
        // What was done is in the base, also when the cycle was cut short; but with a database that
        // cannot be written nobody knows.
        let result = match result {
            Err(Halt::Database(what)) => Err(Halt::Database(what)),
            result => self.close(&mut root, result),
        };
        let result = match (self.tell_conflicts(&root), result) {
            (Err(halt), Ok(_)) => Err(halt),
            (_, result) => result,
        };
        if matches!(result, Ok((Next::Rest, _))) {
            self.wants_listing |= self.was_listed_long_ago(id)?;
        }
        let result = match (self.list_untold(id), result) {
            (Err(halt), Ok(_)) => Err(halt),
            // What the listing says is waited for.
            (Ok(true), Ok((Next::Rest, whole))) => Ok((Next::Waits, whole)),
            (_, result) => result,
        };
        let waits = self.view.stop.as_ref().is_some_and(|stop| !stop.answered);
        let whole = result.is_ok() && !waits;
        self.issues.end(whole, &mut self.journal, id)?;
        self.view.issues = Arc::new(self.issues.list());
        result.map(|(next, _)| next)
    }

    /// Has the drive listed in full for what the feed never told of, once for each version. A personal
    /// drive tells of a folder that was deleted and not of what was in it: when a file was moved into the
    /// folder just before, nothing else ever says that it is gone. What the listing leaves out becomes a
    /// question, never a deletion. Whether the drive is listed now.
    fn list_untold(&mut self, root: RootId) -> Result<bool, Halt> {
        if !self.wants_listing {
            return Ok(false);
        }
        crate::step("list the drive in full").map_err(Halt::Database)?;
        match self.database.store().list_in_full(self.key.0) {
            // It is telling something, or listed in full already.
            Err(asya_drive_state::Error::NotSettled) => return Ok(false),
            listing => listing.map_err(NotNow::from)?,
        };
        self.wants_listing = false;
        self.journal.set_listed_at(root, self.now())?;
        self.view.feed_wanted += 1;
        Ok(true)
    }

    /// Whether the last full listing that was asked for here is [`LISTED_EVERY`] ago. The first one, which
    /// has just ended, counts from the first cycle that has nothing left to do.
    fn was_listed_long_ago(&mut self, root: RootId) -> Result<bool, Halt> {
        let now = self.now();
        match self.journal.listed_at(root)? {
            // A clock that was put back begins anew.
            Some(at) if at <= now => Ok(now - at >= LISTED_EVERY),
            _ => {
                self.journal.set_listed_at(root, now)?;
                Ok(false)
            }
        }
    }

    /// Counts the round to its end, when it was begun and may end.
    fn close(
        &mut self,
        root: &mut SyncRoot,
        result: Result<(Next, bool), Halt>,
    ) -> Result<(Next, bool), Halt> {
        // After a cycle that did not finish, only one that looked at everything ends the round. Then a plan
        // may also be cut short: what was missing here had left the base before it began.
        let looked = match &result {
            Ok((_, looked)) => *looked,
            Err(halt) => *halt == Halt::News && self.looked,
        };
        let may_end = !self.is_lost && (!root.is_unfinished() || looked);
        if self.began && may_end {
            match root.end_cycle() {
                Ok(record) => self
                    .database
                    .store()
                    .record_round(self.root, record.round)?,
                Err(error) => {
                    let halt = folder_or(root, error);
                    return result.and(Err(halt));
                }
            }
        }
        result
    }

    /// Before the first change of a cycle: the round, in the marker and then in the database.
    pub(crate) fn begin(&mut self, root: &mut SyncRoot) -> Result<(), Halt> {
        if self.began {
            return Ok(());
        }
        crate::step("begin a round").map_err(Halt::Database)?;
        let record = root.begin_cycle().map_err(|error| folder_or(root, error))?;
        crate::step("record a round").map_err(Halt::Database)?;
        self.database
            .store()
            .record_round(self.root, record.round)?;
        self.began = true;
        Ok(())
    }

    /// Forgets when something was not found first that is there again, or that is not synced any more.
    fn forget_found(&mut self) -> Result<(), Halt> {
        let mut found = Vec::new();
        {
            let store = self.database.store();
            let tree = store.tree(self.key.0);
            for id in self.absences.missing() {
                let is_over = match ItemId::new(id) {
                    Ok(known) => {
                        let item = tree.item(&known)?;
                        let is_there = item
                            .is_some_and(|item| item.state == asya_drive_state::ItemState::Present);
                        is_there || store.base_item(self.root, &known)?.is_none()
                    }
                    Err(_) => true,
                };
                if is_over {
                    found.push(id.to_owned());
                }
            }
        }
        self.are_found(found.iter().map(String::as_str))
    }

    /// None of `ids` is missing any more: should one be missing again, its time begins anew.
    fn are_found<'i>(&mut self, ids: impl Iterator<Item = &'i str>) -> Result<(), Halt> {
        let known: Vec<(String, Option<i64>)> = ids
            .filter(|id| self.absences.is_found(id))
            .map(|id| (id.to_owned(), None))
            .collect();
        if let Some(root) = self.issues_of.filter(|_| !known.is_empty()) {
            crate::step("forget that something was not found").map_err(Halt::Database)?;
            self.journal.note_not_found(root, &known)?;
        }
        Ok(())
    }

    /// The library did not find `missing`, each with the absence that is about. What is not found the first time is written
    /// down, or a start would begin its time anew.
    fn are_not_found(&mut self, missing: Vec<(ItemId, Option<i64>)>) -> Result<(), Halt> {
        let now = self.now();
        let mut first = Vec::new();
        for (id, since) in missing {
            if let Some(at) = self.absences.not_found(&id, since, now) {
                first.push((id.as_str().to_owned(), Some(at)));
            }
        }
        if let Some(root) = self.issues_of.filter(|_| !first.is_empty()) {
            crate::step("write down that something was not found").map_err(Halt::Database)?;
            self.journal.note_not_found(root, &first)?;
        }
        Ok(())
    }

    /// Asks the drive everything that is open. An answer that a folder is gone makes questions of what was in it.
    fn ask_all(&mut self, bound: &asya_drive_state::SyncRoot) -> Result<(), Halt> {
        self.forget_found()?;
        loop {
            let mut open = self.open_questions(bound)?;
            self.drop_denied(&mut open)?;
            if open.is_empty() {
                return Ok(());
            }
            self.show_state(State::GettingReady(Phase::Comparing));
            if !self.ask(bound, open)? {
                return Ok(());
            }
        }
    }

    /// What was found out about the content of files that are not here any more is not needed.
    fn forget_gone_hashes(&mut self, found: &Found) {
        if found.is_whole() && !(self.hashes.is_empty() && self.not_settled.is_empty()) {
            let present = found.identities();
            self.not_settled
                .retain(|file, _| present.contains(&convert::identity(*file)));
            self.hashes
                .retain(|file, _| present.contains(&convert::identity(*file)));
        }
    }

    /// The cycle in the open root. Also says whether everything the base has was looked for.
    #[expect(clippy::too_many_lines, reason = "the steps of a cycle in their order")]
    fn run(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        root: &mut SyncRoot,
    ) -> Result<(Next, bool), Halt> {
        self.needs_marks(bound)?;
        self.is_still_shown(root)?;
        self.serve_programs()?;
        self.recover(root)?;
        self.resolve(root, bound)?;
        self.ask_all(bound)?;
        if self.view.state != State::UpToDate {
            self.show_state(State::GettingReady(Phase::Scanning));
        }
        let returned = self.chosen_again()?;
        let began = self.now();
        let mut found = self.look(root)?;
        if self.recover_found(root, &found)? {
            found = self.scan(root)?;
        }
        // Before anything that is missing says something.
        self.is_still_shown(root)?;
        self.note_missing(&found, began)?;
        self.read_marks(root, &found)?;
        self.follow_pins(bound, root, &mut found)?;
        self.learn(root, &found)?;
        if let Some(next) = self.settle_trial(root)? {
            self.issues.all_go_on();
            return Ok((next, false));
        }
        if self.fit_permissions(root, &found)? {
            // The files are not as they were found.
            self.look_at_everything();
            self.issues.all_go_on();
            return Ok((Next::Now, false));
        }
        self.tell_unknown(root, &found)?;
        if self.follow_conflicts(root, &found)? {
            self.issues.all_go_on();
            return Ok((Next::Now, false));
        }
        self.ask_who_was_overtaken(root)?;
        let is_trash_known = self.look_into_the_trash(root)?;
        self.find_pages(root, &found)?;
        self.forget_gone_hashes(&found);
        let mut looked = false;
        if root.is_unfinished() && found.is_whole() {
            self.forget_missing(bound, root, &found)?;
            // Also when there is nothing else to do: until the round ends nothing can be deleted
            // here by the user.
            self.begin(root)?;
            looked = true;
            self.looked = true;
        }
        if self.goes_both_ways() && !bound.two_way && found.is_whole() {
            self.begin_both_ways(bound, root, &found)?;
            self.issues.all_go_on();
            return Ok((Next::Now, looked));
        }
        let next = match self.bring_back(root, &found, bound.two_way)? {
            CameBack::Nothing => None,
            CameBack::Something => Some(Next::Now),
            CameBack::Waits => Some(Next::Soon),
            CameBack::Asks => Some(Next::Waits),
        };
        if let Some(next) = next {
            self.issues.all_go_on();
            return Ok((next, looked));
        }
        let Some((there, here, plan, unanswered)) = self.settle(bound, root, &found, returned)?
        else {
            self.issues.all_go_on();
            return Ok((Next::Now, looked));
        };
        if root.is_unfinished() || !found.is_whole() {
            // This plan does not say what is missing here, so what the user is asked about stays asked.
            self.keep_questions();
        }
        self.look_again |= here.look_again;
        self.report(bound, (&there, &here), &plan);
        self.what_is_only_here_is_the_users(root, &found, &here, &plan)?;
        self.asks_about_documents(&there, &plan)?;
        self.keep_not_freed(root);
        self.tell_standings((&there, &here), &plan);
        // What left the base cannot be deleted here any more.
        self.shared.desk().decisions.retain(|decided| {
            let items = there.base.items();
            items
                .binary_search_by(|item| item.id.cmp(&decided.id))
                .is_ok()
        });
        if let Some(next) =
            self.stopped_for_safety(root, &found, (&there, &plan), (unanswered, looked))?
        {
            let next = self.put_right(root, &found, (&there, &here, &plan), next)?;
            return Ok((next, looked));
        }
        self.end_wishes(&there, &plan)?;
        let is_written = bound.two_way && self.still_written(&there, &here);
        let next = if unanswered {
            Next::Soon
        } else if looked {
            // Nothing counted as deleted here so far: now it may.
            Next::Now
        } else if is_written {
            Next::Waits
        } else {
            Next::Rest
        };
        let next = if next == Next::Rest && (self.awaits_hashes() || !self.orders.is_empty()) {
            // An order waits for the drive's news, unless it waits for what became of an upload.
            if self.orders.values().any(|wait| wait.has_begun()) {
                self.ask_for_news();
            }
            Next::Soon
        } else {
            next
        };
        let next = self.carry_out(
            bound,
            root,
            found,
            (&there, &here, &plan),
            (unanswered, next),
        )?;
        // Nothing else brings another look: the feed may have told of all of it.
        let is_asked_again = next == Next::Rest && !is_trash_known;
        Ok((if is_asked_again { Next::Soon } else { next }, looked))
    }

    /// The questions about documents whose page was deleted here go on.
    fn keep_questions(&mut self) {
        let asked: Vec<String> = self.issues.deleted_links().map(str::to_owned).collect();
        for id in asked {
            self.issues.goes_on(&key(Some(&id), Path::new("")));
        }
    }

    /// Finds out which of the files are pages of the drive's documents. Every small file is read for that
    /// once, but for those the base knows as they are.
    fn find_pages(&mut self, root: &SyncRoot, found: &Found) -> Result<(), Halt> {
        let Some(limit) = self.drive.page_limit() else {
            return Ok(());
        };
        let known = self.known_files()?;
        let mut before = std::mem::take(&mut self.pages);
        for (path, state) in found.files() {
            if self.is_stopping() {
                return Err(Halt::Stop);
            }
            // It has no content, and is never opened.
            if self.marked.contains_key(&state.identity) {
                continue;
            }
            let page = if let Some((_, page)) = before
                .remove(&state.identity)
                .filter(|(then, _)| state.is_untouched(then))
            {
                page
            } else if let Some(page) = known.get(&convert::kept_file(&state)) {
                page.clone()
            } else if state.size > limit as u64 {
                None
            } else {
                match self.read_page(root, &path, &state) {
                    Some(page) => page,
                    // A file as any other for now, and read again before it goes anywhere.
                    None => continue,
                }
            };
            self.pages.insert(state.identity, (state, page));
        }
        Ok(())
    }

    /// Whether the file `path`, which is about to be uploaded, is known to be no page of a document: it may
    /// have come, or could not be read, when all of them were looked at.
    pub(crate) fn is_no_page(
        &mut self,
        root: &SyncRoot,
        path: &RelPath,
        state: &asya_drive_local::FileState,
    ) -> bool {
        let Some(limit) = self.drive.page_limit() else {
            return true;
        };
        if state.size > limit as u64 {
            return true;
        }
        if let Some((then, page)) = self.pages.get(&state.identity)
            && state.is_untouched(then)
        {
            return page.is_none();
        }
        let Some(page) = self.read_page(root, path, state) else {
            return false;
        };
        let is_none = page.is_none();
        self.pages.insert(state.identity, (*state, page));
        is_none
    }

    /// The files the base has as they were synced, each with its document if it is a page.
    pub(crate) fn known_files(
        &self,
    ) -> Result<HashMap<asya_drive_state::LocalState, Option<RemoteId>>, Halt> {
        let store = self.database.store();
        let tree = store.tree(self.key.0);
        let mut known = HashMap::new();
        for item in store.base_items(self.root)? {
            if item.kind != asya_drive_state::BaseKind::File {
                continue;
            }
            let listed = tree.item(&item.id)?;
            let kind = listed.and_then(|listed| listed.kind);
            // Of what the tree does not have the file itself tells.
            if let Some(kind) = kind {
                let page = kind.is_page().then(|| convert::remote_id(&item.id));
                known.insert(item.local, page);
            }
        }
        Ok(known)
    }

    /// The document that the small file `path` is the page of, and `Some(None)` for a file that is none.
    /// `None` when it cannot be read now. The hash of a page is known then.
    #[expect(
        clippy::option_option,
        reason = "not read, no page, and the page of a document"
    )]
    fn read_page(
        &mut self,
        root: &SyncRoot,
        path: &RelPath,
        state: &asya_drive_local::FileState,
    ) -> Option<Option<RemoteId>> {
        if self.is_without_content(root, path, state) {
            return None;
        }
        let read = || {
            let file = root.open_file(path, Some(state)).ok()?;
            // One byte more, to see that it ends there.
            let mut content = vec![0; usize::try_from(state.size).ok()?.saturating_add(1)];
            let read = file.read_at(&mut content, 0).ok()?;
            content.truncate(read);
            (read as u64 == state.size).then_some(content)
        };
        let content = read()?;
        let Some(page) = self.drive.page_in(&content) else {
            return Some(None);
        };
        let mut hasher = D::Hash::default();
        hasher.update(&content);
        self.hashes
            .insert(state.identity, (*state, hasher.finish()));
        Some(Some(convert::remote_id(&page)))
    }

    /// The pages here of documents that no item of the base is, or that went to the drive's trash while the base
    /// still has them: by a request of ours, or by somebody else's when it is another file than the base's, as a
    /// copy of a page that was changed.
    pub(crate) fn loose_pages(
        &self,
        found: &Found,
    ) -> Result<Vec<(RelPath, asya_drive_local::FileState, ItemId)>, Halt> {
        if self.drive.page_limit().is_none() {
            return Ok(Vec::new());
        }
        let store = self.database.store();
        let mut loose = Vec::new();
        for (path, state) in found.files() {
            let page = self.pages.get(&state.identity);
            let Some(id) = page.and_then(|(_, page)| page.as_ref()) else {
                continue;
            };
            let Ok(id) = ItemId::new(id.as_str()) else {
                continue;
            };
            let tree = store.tree(self.key.0);
            let is_loose = match store.base_item(self.root, &id)? {
                None => true,
                Some(base) => {
                    let is_its = base.local.identity == convert::kept_identity(state.identity);
                    tree.is_own_trash(&id)? || !is_its && tree.is_in_trash(&id)?
                }
            };
            if is_loose {
                loose.push((path, state, id));
            }
        }
        Ok(loose)
    }

    /// Whether a file that was changed waits because a program is still writing to it. One that waits
    /// for long the user is told of.
    fn still_written(&mut self, there: &There, here: &Here) -> bool {
        let known: HashMap<_, _> = there
            .base
            .items()
            .iter()
            .map(|item| (item.local.identity, (item.local.size, item.local.mtime)))
            .collect();
        let (now, before) = (self.now(), std::mem::take(&mut self.writing));
        let mut waits = false;
        for entry in here.places.keys() {
            let file = here.tree.get(*entry);
            let facts = (file.facts.size, file.facts.mtime);
            if file.skipped
                || file.hash != LocalHash::Open
                || known.get(&file.facts.identity) == Some(&facts)
            {
                continue;
            }
            // A clock that was put back begins anew.
            let since = before.get(&file.facts.identity).copied();
            let since = since.filter(|since| *since <= now).unwrap_or(now);
            self.writing.insert(file.facts.identity, since);
            if now - since < WRITTEN {
                waits = true;
                continue;
            }
            let path = here.path(*entry);
            self.issues.meet(
                key(None, &path),
                Group::InUse,
                &path,
                Some("A program keeps writing to it.".to_owned()),
                None,
                Retry::Seen,
                now,
            );
        }
        waits
    }

    /// While nothing may be deleted, moved or transferred, does what a withheld plan has all the same: what
    /// the base or the mark says of an online-only file is put right, or nobody can tell what would be deleted.
    /// `next` is what comes when there is nothing such.
    pub(crate) fn put_right(
        &mut self,
        root: &mut SyncRoot,
        found: &Found,
        (there, here, plan): (&There, &Here, &Plan),
        next: Next,
    ) -> Result<Next, Halt> {
        // Of the plan before an answer nothing is done, and in a base that is to be another nothing is right.
        let is_old = self.shared.desk().is_newer || plan.fresh_base || plan.old_root.is_some();
        if plan.steps.is_empty() || !plan.withheld || is_old {
            return Ok(next);
        }
        if !plan.steps.iter().all(|step| settles(&step.action)) {
            tracing::error!(
                "a plan that waits for the user does more than it may; nothing is done"
            );
            return Ok(next);
        }
        self.begin(root)?;
        let did = self.execute(root, found, (here, there), plan)?;
        Ok(match (did.done, did.failed) {
            (true, _) => Next::Now,
            (false, true) => Next::Soon,
            (false, false) => next,
        })
    }

    /// Does what the plan says, and what goes with it. `next` is what comes when there is nothing.
    fn carry_out(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        root: &mut SyncRoot,
        found: Found,
        (there, here, plan): (&There, &Here, &Plan),
        (unanswered, mut next): (bool, Next),
    ) -> Result<Next, Halt> {
        if plan.fresh_base || plan.old_root.is_some() {
            self.begin(root)?;
            let mut store = self.database.store();
            if plan.fresh_base {
                let record = root.record();
                let mark = convert::kept_mark(&record);
                let identity = convert::kept_identity(record.identity);
                store.rebind_root(self.root, &there.root, identity, &mark)?;
            } else {
                store.replace_root_id(self.root, &there.root)?;
            }
            if let Some(supply) = &self.supply {
                supply.learn_all(&store, self.root)?;
            }
            next = Next::Now;
        }
        // Of what is only withheld it says nothing.
        let says_all = !unanswered && !plan.withheld;
        if plan.withheld && next == Next::Rest {
            next = Next::Soon;
        }
        let mut is_calm = says_all
            && !plan.fresh_base
            && plan.old_root.is_none()
            && !plan.steps.iter().any(|step| changes_here(&step.action));
        let mut is_through = says_all && !plan.fresh_base && plan.old_root.is_none();
        let mut is_full = false;
        // An item that is asked about has no step, and may have one once there is an answer.
        if says_all {
            self.end_unwanted(there, plan)?;
        }
        if plan.steps.is_empty() {
            self.view.trash = None;
            (self.view.large_files, self.view.large_bytes) = (0, 0);
        } else {
            self.begin(root)?;
            self.show_state(State::Syncing);
            let not_freed = self.not_freed.len();
            let did = self.execute(root, &found, (here, there), plan)?;
            self.tell_what_waits(bound, (there, here), plan, !did.done && !did.failed);
            is_calm &= !did.failed;
            next = match (did.done, did.failed) {
                (true, _) => Next::Now,
                (false, true) => Next::Soon,
                (false, false)
                    if next == Next::Rest
                        && (did.waits_for_feed || did.held || self.wakes.is_some()) =>
                {
                    Next::Waits
                }
                (false, false) => next,
            };
            if self.not_freed.len() > not_freed {
                // What cannot be freed is known only now, and the next cycle ends the wish for it.
                next = Next::Now;
            }
            is_through &= did.is_all();
            is_full = did.disk_full && !did.done;
        }
        if is_through && plan.steps.is_empty() && found.is_whole() && !root.is_unfinished() {
            self.end_unsynced_conflicts()?;
        }
        if says_all {
            self.discard_unwanted(root, (there, here), plan)?;
        }
        // After a cycle that did not finish the plan says nothing of what is missing here.
        if is_through && !root.is_unfinished() && self.conclude(there, plan)? {
            next = Next::Now;
        }
        if is_calm && self.is_watched && !root.is_unfinished() && found.has_all(&there.base) {
            self.last = Some(found);
        }
        if is_full {
            // What needs no space here was done all the same.
            return Err(Halt::DiskFull);
        }
        Ok(next)
    }

    /// From the next cycle on changes go to the drive too. While only downloading, nobody looked at
    /// what was deleted or replaced here: none of that is a deletion.
    fn begin_both_ways(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        root: &mut SyncRoot,
        found: &Found,
    ) -> Result<(), Halt> {
        self.forget_missing(bound, root, found)?;
        self.begin(root)?;
        crate::step("begin to sync both ways").map_err(Halt::Database)?;
        self.database.store().set_two_way(self.root, true)?;
        Ok(())
    }

    /// Nothing of `plan` is left but what waits for its time, perhaps for ever: what the plans since
    /// the last answer or full listing were made with is over. Decisions stay for what is still to be
    /// done. Whether a resync ended.
    fn conclude(&mut self, there: &There, plan: &Plan) -> Result<bool, Halt> {
        let left: HashSet<&RemoteId> = plan
            .steps
            .iter()
            .flat_map(|step| step.id.iter().chain(&step.base.remove))
            .collect();
        {
            let mut desk = self.shared.desk();
            let unplanned = std::mem::take(&mut desk.unplanned);
            let asked = std::mem::take(&mut desk.asked);
            // What a safety stop asked about has its own end.
            desk.decisions.retain(|decided| {
                left.contains(&decided.id)
                    || unplanned.contains(&decided.id)
                    || asked.contains(&(decided.side, decided.id.clone()))
            });
            desk.asked = asked;
            desk.unplanned = unplanned;
            let desk = &mut *desk;
            let decided: HashSet<&str> = desk.decisions.iter().map(|one| one.id.as_str()).collect();
            desk.sent_off.retain(|id, _| decided.contains(id.as_str()));
        }
        if there.resync.is_none() {
            return Ok(false);
        }
        // Without the resync the next plan would take the older version of these to the trash. With
        // no base they are two versions, of which both are kept, whenever that can be.
        for step in &plan.steps {
            if matches!(step.action, Action::KeepBoth { .. })
                && let Some(id) = &step.id
                && let Ok(id) = ItemId::new(id.as_str())
            {
                self.forget(&id)?;
            }
        }
        if there.resync != Some(asya_drive_state::ResyncKind::ApplyDifferences) {
            // The drive may only have lost these: what is here is a new file from now on, and goes
            // there again, instead of to the trash. What is lost for the account is not among them: it
            // stays, and is told.
            let said = self.said();
            for item in there.base.items() {
                // What is online only has no content here that could go there again: forgotten, it would be an
                // empty file of the user's as soon as its mark is lost, and one they said stays would not.
                if said.get(item.id.as_str()) != Some(&Existence::NotFound) || item.online.is_some()
                {
                    continue;
                }
                let Ok(id) = ItemId::new(item.id.as_str()) else {
                    continue;
                };
                let listed = self.database.store().tree(self.key.0).item(&id)?;
                if listed.is_none() {
                    self.forget(&id)?;
                }
            }
        }
        crate::step("end a resync").map_err(Halt::Database)?;
        self.database.store().clear_resync(self.key.0)?;
        Ok(true)
    }

    /// What is in the sync folder: what was there the last time with the places the watcher told of,
    /// when that is certain to be all, or a scan of everything.
    fn look(&mut self, root: &SyncRoot) -> Result<Found, Halt> {
        let last = self.last.take();
        // What is reported from here on may be missed by what follows.
        let look_at = std::mem::replace(&mut self.look_at, LookAt::Places(Vec::new()));
        if let (Some(mut found), LookAt::Places(places)) = (last, look_at)
            && self.is_watched
            && !root.is_unfinished()
            && self.partials.is_empty()
        {
            root.still_there()
                .map_err(|problem| Halt::Folder(problem.into()))?;
            if found.refresh(root, &places, &|| self.is_stopping()) {
                return Ok(found);
            }
        }
        self.scan(root)
    }

    fn scan(&self, root: &SyncRoot) -> Result<Found, Halt> {
        root.still_there()
            .map_err(|problem| Halt::Folder(problem.into()))?;
        let found = scan::scan(root, &|| self.is_stopping()).map_err(|error| match error {
            DiskError::Stopped => Halt::Stop,
            error => folder_or(root, error),
        })?;
        root.still_there()
            .map_err(|problem| Halt::Folder(problem.into()))?;
        Ok(found)
    }

    /// After a cycle that did not finish, what the base has and the disk does not may only be
    /// missing in this copy of the disk; and when changes begin to go both ways, nobody has said yet
    /// that what is missing should be deleted there. The base forgets it, so it comes again.
    fn forget_missing(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        root: &mut SyncRoot,
        found: &Found,
    ) -> Result<(), Halt> {
        let there = self.read(bound, root)?;
        let present = found.identities();
        // The user is asked what is to become of the documents of these, and they stay away until then.
        let asked: HashSet<&str> = self.issues.deleted_links().collect();
        // And these they wanted gone with a conflict.
        let unwanted: HashSet<ItemId> = self.unwanted_copies().cloned().collect();
        let known: HashSet<asya_drive_sync::Identity> = there
            .base
            .items()
            .iter()
            .map(|item| item.local.identity)
            .collect();
        let missing: Vec<ItemId> = there
            .base
            .items()
            .iter()
            .filter(|item| !present.contains(&item.local.identity))
            .filter(|item| !asked.contains(item.id.as_str()))
            .filter(|item| {
                // A file saved by renaming is another one at the same place, and nobody else's.
                let path = convert::rel_path(&there::base_path(&there.base, &item.id));
                path.is_some_and(|path| match root.look(&path) {
                    Ok(None) => true,
                    Ok(Some(other)) => known.contains(&convert::identity(other.identity())),
                    Err(_) => false,
                })
            })
            .filter_map(|item| ItemId::new(item.id.as_str()).ok())
            .filter(|id| !unwanted.contains(id))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        tracing::info!(
            count = missing.len(),
            "what is missing here is not taken for deleted, and comes again"
        );
        self.begin(root)?;
        self.forget_as_not_deleted(missing)
    }

    /// Has the base forget `ids`, which are missing here and are not to be deleted for that. What Asya Drive had begun to
    /// delete before it was cut short counts for the safety limits all the same, on the side where it did: nothing says any
    /// more whether it came to that, and too many counted only ask the user sooner.
    fn forget_as_not_deleted(&self, ids: Vec<ItemId>) -> Result<(), Halt> {
        use asya_drive_state::Side;

        let (mut here, mut there, mut others) = (Vec::new(), Vec::new(), Vec::new());
        {
            let store = self.database.store();
            for id in ids {
                let item = store.base_item(self.root, &id)?;
                match item.and_then(|item| item.removing) {
                    Some(Side::Local) => here.push(id),
                    Some(Side::Remote) => there.push(id),
                    None => others.push(id),
                }
            }
        }
        let at = self.now();
        for (remove, side) in [
            (here, Some(Side::Local)),
            (there, Some(Side::Remote)),
            (others, None),
        ] {
            if !remove.is_empty() {
                self.record_base(&asya_drive_state::BaseUpdate {
                    remove,
                    deleted: side.map(|side| asya_drive_state::Deleted { side, at }),
                    ..asya_drive_state::BaseUpdate::default()
                })?;
            }
        }
        Ok(())
    }

    /// Changes the base. What would make its folders a loop, since the folder above was moved as
    /// well and is not recorded yet, is forgotten instead: the next plan finds both sides agreeing.
    pub(crate) fn record_base(&self, update: &asya_drive_state::BaseUpdate) -> Result<(), Halt> {
        let mut store = self.database.store();
        let end = match store.update_base(self.root, update) {
            Ok(()) => Ok(()),
            Err(error @ asya_drive_state::Error::InvalidBase(_)) => {
                self.forget_instead(&mut store, update, &error)
            }
            Err(error) => Err(error.into()),
        };
        self.supply_follows(&store, update);
        end
    }

    /// Forgets what `update`, which the base did not take for `error`, is about ([`record_base`](Self::record_base)).
    pub(crate) fn forget_instead(
        &self,
        store: &mut asya_drive_state::Store,
        update: &asya_drive_state::BaseUpdate,
        error: &asya_drive_state::Error,
    ) -> Result<(), Halt> {
        tracing::warn!(%error, "an item cannot be recorded, and is forgotten");
        let ids = [&update.forget, &update.replaces, &update.id];
        for id in ids.into_iter().flatten() {
            let forget = asya_drive_state::BaseUpdate {
                forget: Some(id.clone()),
                ..asya_drive_state::BaseUpdate::default()
            };
            store.update_base(self.root, &forget)?;
        }
        let gone = asya_drive_state::BaseUpdate {
            remove: update.remove.clone(),
            deleted: update.deleted,
            ..asya_drive_state::BaseUpdate::default()
        };
        store.update_base(self.root, &gone)?;
        Ok(())
    }

    fn read(&self, bound: &asya_drive_state::SyncRoot, root: &SyncRoot) -> Result<There, Halt> {
        let mut store = self.database.store();
        let there = there::read(
            &store,
            bound,
            there::Ways {
                service: self.drive.service(),
                rules: &self.rules(root),
                hides_lost_access: self.drive.hides_lost_access(),
                absences: self.drive.is_library().then_some(&self.absences),
            },
            &self.said(),
            self.now(),
        )?;
        if there.is_given_anew {
            crate::step("write down the names here").map_err(Halt::Database)?;
            store.set_given_names(self.root, &there.given.to_keep())?;
        }
        Ok(there)
    }

    /// What the drive said of items its tree has never had. Where it says the same of what is deleted and of
    /// what the account may not see any more, a file it does not have is lost. A page whose document it does
    /// not have is worth nothing.
    fn said(&self) -> HashMap<String, Existence> {
        let mut said = self.asked.clone();
        if self.drive.is_library() {
            let known = self.absences.never_listed(self.now());
            said.extend(known.map(|(id, existence)| (id.to_owned(), existence)));
        }
        if !said.is_empty() && self.drive.hides_lost_access() {
            let pages = self.pages.values().filter_map(|(_, page)| page.as_ref());
            let documents: HashSet<&str> = pages.map(RemoteId::as_str).collect();
            for (id, existence) in &mut said {
                if *existence == Existence::NotFound && !documents.contains(id.as_str()) {
                    *existence = Existence::Lost;
                }
            }
        }
        said
    }

    fn rules<'a>(&'a self, root: &'a SyncRoot) -> Rules<'a, D> {
        Rules {
            root,
            drive: &self.drive,
        }
    }

    /// The tree's revision in which a folder was chosen again the last time, while what was missing in it
    /// is not seen to. Only a look at everything that begins now tells what is still in it.
    fn chosen_again(&mut self) -> Result<Option<u64>, Halt> {
        let returned = self.database.store().tree(self.key.0).returned()?;
        let last = returned.iter().map(|(_, revision)| *revision).max();
        if last.is_some() {
            self.look_at_everything();
        }
        Ok(last)
    }

    /// What is missing `here` in a folder that is left out, or was until the revision `returned`, is no
    /// deletion: the user was told that nothing on the drive is deleted by what they do in there. The base
    /// forgets it, so it comes again where it is synced. Then those folders are as any other. Whether the
    /// base changed.
    fn spare_left_out(
        &mut self,
        root: &mut SyncRoot,
        (there, here): (&There, &Here),
        returned: Option<u64>,
    ) -> Result<bool, Halt> {
        if !here.tree.proves_absence() {
            return Ok(false);
        }
        let known = there.returned.iter();
        let known = known.filter(|(_, revision)| Some(*revision) <= returned);
        let missing = asya_drive_sync::not_deleted(
            &there.base,
            &there.tree,
            &here.tree,
            &known
                .map(|(id, _)| convert::remote_id(id))
                .collect::<HashSet<_>>(),
            there.resync.map(resync_of),
            &self.rules(root),
        );
        let unwanted: HashSet<ItemId> = self.unwanted_copies().cloned().collect();
        // The copy of a conflict the user resolved is still to go from the drive, when its folder is synced.
        let is_named = |id: &RemoteId| {
            let item = there.based(id);
            item.is_some_and(|item| !there.is_left_out(&item.parent))
                && ItemId::new(id.as_str()).is_ok_and(|id| unwanted.contains(&id))
        };
        let remove: Vec<ItemId> = missing
            .iter()
            .filter(|id| !is_named(id))
            .filter_map(|id| ItemId::new(id.as_str()).ok())
            .collect();
        let is_any = !remove.is_empty();
        if is_any {
            tracing::info!(
                count = remove.len(),
                "what is missing in a folder that was left out is not taken for deleted"
            );
            self.begin(root)?;
            crate::step("forget what is missing in a folder that was left out")
                .map_err(Halt::Database)?;
            self.forget_as_not_deleted(remove)?;
        }
        if let Some(returned) = returned {
            crate::step("forget that folders were left out").map_err(Halt::Database)?;
            self.database
                .store()
                .forget_returned(self.key.0, returned)?;
        }
        Ok(is_any)
    }

    /// The entries here that the drive will not take as they are, for the planner: only what is in a folder
    /// that is no longer synced is judged by it.
    fn refused_here(&self, there: &There, here: &Here) -> HashSet<LocalRef> {
        let known = self.issues.refused();
        if there.excluded.is_empty() || known.is_empty() {
            return HashSet::new();
        }
        let items: HashMap<asya_drive_sync::Identity, &RemoteId> = there
            .base
            .items()
            .iter()
            .map(|item| (item.local.identity, &item.id))
            .collect();
        let refusing = self.refusing_folders(there, here, &known);
        let is_refused = |entry: &LocalRef| {
            if is_new_in(there, here, &items, *entry)
                .is_some_and(|folder| refusing.contains(&folder))
            {
                return true;
            }
            let version = here.version(*entry);
            let is_this = |name: &str| known.get(name) == Some(&version.as_str());
            let id = items.get(&here.tree.get(*entry).facts.identity);
            is_this(&key(None, &here.path(*entry)))
                || id.is_some_and(|id| {
                    let own = key(Some(id.as_str()), Path::new(""));
                    // Of its name or its folder, whatever is in it.
                    let is_moved =
                        known.contains_key(own.as_str()) && !self.issues.is(&own, Group::OnlyHere);
                    is_moved || is_this(&own) || is_this(&content_key(id.as_str()))
                })
        };
        here.places.keys().copied().filter(is_refused).collect()
    }

    /// Those of the folders here that take nothing new on the drive, by the issues in `known`.
    fn refusing_folders(
        &self,
        there: &There,
        here: &Here,
        known: &HashMap<&str, &str>,
    ) -> HashSet<LocalRef> {
        if !self.drive.is_library() {
            return HashSet::new();
        }
        let is_told = |id: &str| {
            let mark = content_key(id);
            known.get(mark.as_str()) == Some(&INTO) && self.issues.is(&mark, Group::NoPermission)
        };
        let items = there.base.items().iter();
        let marked = items.filter(|item| is_told(item.id.as_str()));
        let marked: HashSet<_> = marked.map(|item| item.local.identity).collect();
        let folders = here.places.keys().copied();
        let mut refusing: HashSet<LocalRef> = folders
            .filter(|entry| marked.contains(&here.tree.get(*entry).facts.identity))
            .collect();
        if is_told(there.root.as_str()) {
            refusing.insert(LocalRef::ROOT);
        }
        refusing
    }

    /// Plans, answers what the plan asks, and plans again until nothing more can be answered. `None` when
    /// the user chose a folder again since what is here was looked for: that has to be done anew.
    /// `returned` is what [`chosen_again`](Self::chosen_again) said before.
    pub(crate) fn settle(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        root: &mut SyncRoot,
        found: &Found,
        returned: Option<u64>,
    ) -> Result<Option<Settled>, Halt> {
        let input = |error: asya_drive_sync::InputError| Halt::Database(error.to_string());
        let mut there = self.read(bound, root)?;
        self.wait_for_hashes(&there);
        if self.awaits_hashes() {
            self.ask_for_news();
        }
        // Known to the journal, and removed before a folder that is to go.
        let ours: HashSet<RelPath> = self
            .partials
            .values()
            .filter_map(|entry| Some(entry.folder()?.join(entry.temp_name()?.as_name())))
            .collect();
        for round in 1.. {
            let now = self.now();
            let here = found
                .tree(
                    (&self.hashes, &self.pages, &self.marked),
                    &self.unreadable,
                    &self.open,
                    &ours,
                    (now, root.is_unfinished()),
                )
                .map_err(input)?;
            if round == 1 && self.spare_left_out(root, (&there, &here), returned)? {
                there = self.read(bound, root)?;
            }
            let is_late = |(_, revision): &(ItemId, u64)| Some(*revision) > returned;
            if there.returned.iter().any(is_late) {
                return Ok(None);
            }
            let options = self.options(bound, root, (&there, &here))?;
            let plan = asya_drive_sync::plan(
                &there.base,
                &there.tree,
                &here.tree,
                &options,
                &self.rules(root) as &dyn NameRules,
            );
            if plan.questions.is_empty() {
                return Ok(Some((there, here, plan, false)));
            }
            if round > ROUNDS {
                return Ok(Some((there, here, plan, true)));
            }
            self.show_state(State::GettingReady(Phase::Comparing));
            let mut answered = self.hash_all(root, &here, &plan)?;
            let mut ids = Vec::new();
            for question in &plan.questions {
                if let Question::Exists(id) = question
                    && let Ok(id) = ItemId::new(id.as_str())
                {
                    ids.push(id);
                }
            }
            if !ids.is_empty() {
                self.view.confirming = ids.len();
                self.show();
                answered |= self.ask(bound, ids)?;
                self.view.confirming = 0;
                there = self.read(bound, root)?;
            }
            if !answered {
                return Ok(Some((there, here, plan, true)));
            }
        }
        Err(Halt::Database("no plan was made".to_owned()))
    }

    fn options(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        root: &SyncRoot,
        (there, here): (&There, &Here),
    ) -> Result<Options, Halt> {
        let on_demand = self.read_wishes(bound)?;
        self.only_as_asked()?;
        Ok(Options {
            mode: if self.takes_no_changes() {
                Mode::ReadOnly
            } else if bound.two_way {
                Mode::TwoWay
            } else {
                Mode::DownloadOnly
            },
            limits: self.settings.limits,
            doubts_deletions: self.drive.is_library(),
            device: self.settings.device.clone(),
            date: crate::local_date(self.now()),
            resync: there.resync.map(resync_of),
            decisions: {
                let mut desk = self.shared.desk();
                desk.unplanned.clear();
                desk.is_newer = false;
                // With a version of a conflict the user named its uploaded copy, and nothing else.
                let copies = self.unwanted_copies().filter(|_| bound.two_way);
                let copies = copies.map(|id| Decision {
                    side: Side::Remote,
                    id: convert::remote_id(id),
                    choice: Choice::Delete,
                });
                desk.decisions.iter().cloned().chain(copies).collect()
            },
            asked: self.shared.desk().asked.iter().cloned().collect(),
            path_limit: asya_drive_local::PATH_MAX
                .saturating_sub(root.path().as_os_str().len() + 1),
            refused: self.refused_here(there, here),
            awaits_hashes: self.awaits_hashes(),
            on_demand,
        })
    }

    /// Whether a hash the drive did not list may still come.
    fn awaits_hashes(&self) -> bool {
        self.hashless.1.is_some_and(|wait| !wait.is_over())
    }

    /// Whether something waits for news of the drive, which only time can end.
    #[cfg(test)]
    pub(crate) fn awaits_news(&self) -> bool {
        self.awaits_hashes() || self.orders.values().any(|wait| wait.has_begun())
    }

    /// Asks for the change feed because something waits for it. Every page brings the next cycle, so without
    /// a distance one would ask for the other without a pause.
    pub(crate) fn ask_for_news(&mut self) {
        let now = self.now();
        let is_early = |at: i64| (at..at.saturating_add(NEWS_EVERY)).contains(&now);
        if !self.news_asked.is_some_and(is_early) {
            self.news_asked = Some(now);
            self.view.feed_wanted += 1;
        }
    }

    /// Counts how long hashes are waited for. Each file begins the count anew once, so it ends.
    fn wait_for_hashes(&mut self, there: &There) {
        let lacking: HashSet<RemoteId> = there.lacking_hashes().cloned().collect();
        let now = self.now();
        let (known, wait) = &mut self.hashless;
        if lacking.is_empty() {
            known.clear();
            *wait = None;
        } else if !lacking.is_subset(known) {
            known.extend(lacking);
            *wait = Some(Wait::begun(now));
        } else if let Some(wait) = wait.as_mut().filter(|_| self.has_heard) {
            wait.count(now);
        }
    }

    /// Reads the files the plan asks about; whether anything new is known of one.
    fn hash_all(&mut self, root: &SyncRoot, here: &Here, plan: &Plan) -> Result<bool, Halt> {
        let mut answered = false;
        for question in &plan.questions {
            let Question::Hash(entry) = question else {
                continue;
            };
            let state = here
                .places
                .get(entry)
                .and_then(|place| place.item.as_ref()?.as_file().copied());
            let (Some(state), Some(path)) = (state, convert::rel_path(&here.path(*entry))) else {
                continue;
            };
            answered |= self.hash(root, &path, &state)?.is_some();
            answered |= self.unreadable.contains(&state.identity);
        }
        Ok(answered)
    }

    /// The hash of the file `path`, when it is still `state`.
    pub(crate) fn hash(
        &mut self,
        root: &SyncRoot,
        path: &RelPath,
        state: &asya_drive_local::FileState,
    ) -> Result<Option<String>, Halt> {
        // What it could not be read for otherwise: it changed, and the next scan sees it.
        Ok(self.try_hash(root, path, state)?.ok())
    }

    /// As [`hash`](Self::hash), and why there is none.
    pub(crate) fn try_hash(
        &mut self,
        root: &SyncRoot,
        path: &RelPath,
        state: &asya_drive_local::FileState,
    ) -> Result<Result<String, DiskError>, Halt> {
        // Also what is known of it is of a content that is not here any more.
        if self.is_without_content(root, path, state) {
            return Ok(Err(DiskError::NotRead));
        }
        if let Some((then, hash)) = self.hashes.get(&state.identity)
            && state.is_untouched(then)
        {
            return Ok(Ok(hash.clone()));
        }
        let mut hasher = Stoppable {
            hasher: D::Hash::default(),
            stopping: &self.stopping,
        };
        match root.hash_file(path, Some(state), &mut hasher) {
            Ok(synced) => {
                let hash = hasher.hasher.finish();
                self.hashes
                    .insert(state.identity, (*synced.state(), hash.clone()));
                Ok(Ok(hash))
            }
            Err(_) if self.is_stopping() => Err(Halt::Stop),
            Err(error) => {
                if matches!(error, DiskError::Denied { .. } | DiskError::Io { .. }) {
                    self.unreadable.insert(state.identity);
                }
                Ok(Err(error))
            }
        }
    }

    /// Whether the file `state` could not be read in this cycle.
    pub(crate) fn is_unreadable(&self, state: &asya_drive_local::FileState) -> bool {
        self.unreadable.contains(&state.identity)
    }

    /// What the drive has to be asked before anything that is gone can be acted on.
    fn open_questions(&self, bound: &asya_drive_state::SyncRoot) -> Result<Vec<ItemId>, Halt> {
        let store = self.database.store();
        let mut ids: Vec<ItemId> = Vec::new();
        loop {
            let page = store
                .tree(bound.drive)
                .settled(|tree| tree.questions(ids.last(), 1000))
                .map_err(NotNow::from)?;
            let is_last = page.len() < 1000;
            ids.extend(page.iter().map(|question| question.id().clone()));
            if is_last {
                return Ok(ids);
            }
        }
    }

    /// Asks the drive for each of `ids` and records what it says; whether anything new is known.
    fn ask(&mut self, bound: &asya_drive_state::SyncRoot, ids: Vec<ItemId>) -> Result<bool, Halt> {
        let database = Arc::clone(&self.database);
        let mut stopping = self.stopping.clone();
        let turn = self.runtime.block_on(async {
            tokio::select! {
                turn = database.feed_turn() => Some(turn),
                _ = stopping.wait_for(|stop| *stop) => None,
            }
        });
        let Some(_turn) = turn else {
            return Err(Halt::Stop);
        };
        // Made while no page can come between, so that the answers count.
        let mut questions: Vec<(ItemId, About)> = Vec::new();
        let is_library = self.drive.is_library();
        {
            let store = self.database.store();
            store
                .tree(bound.drive)
                .settled(|tree| {
                    for id in ids {
                        match tree.fate(&id)? {
                            Fate::Ask(question) => {
                                let since = tree.absent_since(&id)?;
                                questions.push((id, About::Open(Box::new(question), since)));
                            }
                            Fate::Unknown => questions.push((id, About::NeverListed)),
                            Fate::Gone(_) if is_library => {
                                let since = tree.absent_since(&id)?;
                                questions.push((id, About::Gone(since)));
                            }
                            _ => {}
                        }
                    }
                    Ok(())
                })
                .map_err(NotNow::from)?;
        }
        let drive = Arc::clone(&self.drive);
        let mut stopping = self.stopping.clone();
        let (answers, denied, trouble) = self.runtime.block_on(async {
            let mut answers = Vec::new();
            let mut denied = Vec::new();
            let mut trouble = None;
            // What was not simply there since the library itself was looked at last: before that it does not count.
            let mut odd = 0_usize;
            // How many of both count.
            let mut sure = (0, 0);
            let mut asking = stream::iter(questions)
                .map(|(id, about)| {
                    let drive = &drive;
                    async move {
                        let answer = drive.ask(&id).await;
                        (id, about, answer)
                    }
                })
                .buffer_unordered(QUESTIONS_AT_A_TIME);
            loop {
                let next = tokio::select! {
                    next = asking.next() => next,
                    _ = stopping.wait_for(|stop| *stop) => {
                        trouble = Some(Halt::Stop);
                        None
                    }
                };
                match next {
                    None => break,
                    Some((id, about, Ok(answer))) => {
                        odd += usize::from(is_gone(&answer));
                        answers.push((id, about, answer));
                    }
                    Some((id, about, Err(DriveError::NoAccess(_)))) => {
                        odd += 1;
                        denied.push((id, about));
                    }
                    // This one alone; the others may be answered.
                    Some((_, _, Err(DriveError::Failed(what)))) => {
                        odd += 1;
                        tracing::warn!(what, "the drive did not say whether an item exists");
                    }
                    Some((_, _, Err(error))) => {
                        trouble = Some(Halt::Drive(error));
                        break;
                    }
                }
                if is_library && odd >= ODD_AT_A_TIME {
                    if let Err(halt) = reached(&*drive, &mut stopping).await {
                        trouble = Some(halt);
                        break;
                    }
                    (odd, sure) = (0, (answers.len(), denied.len()));
                }
            }
            drop(asking);
            if is_library && odd > 0 && trouble.is_none() {
                trouble = reached(&*drive, &mut stopping).await.err();
            }
            if is_library && trouble.is_some() {
                // Nobody looked whether the library itself was still there.
                answers.truncate(sure.0);
                denied.truncate(sure.1);
            }
            (answers, denied, trouble)
        });
        let answered = self.record_said(bound, answers)? | self.record_denied(&denied)?;
        trouble.map_or(Ok(answered), Err)
    }

    /// Takes in what the drive said of items; those without a question its tree has never had.
    /// Whether anything new is known. The feed waits meanwhile.
    fn record_said(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        answers: Vec<(ItemId, About, Answer)>,
    ) -> Result<bool, Halt> {
        let mut answered = false;
        let mut never_listed = false;
        let mut kept = Vec::new();
        // What the feed calls gone and the drive has all the same.
        let mut are_back = Vec::new();
        // What the drive's tree learns now that it is gone was asked for, and is not asked for again.
        let mut went = Vec::new();
        // What a library did not find, and what it has.
        let (mut missing, mut found) = (Vec::new(), Vec::new());
        let is_library = self.drive.is_library();
        for (id, about, answer) in answers {
            let is_missing = is_gone(&answer);
            if is_library && !is_missing {
                found.push(id.clone());
            }
            if let About::Open(question, _) = about {
                if is_library && is_missing {
                    went.push(id);
                }
                kept.push((*question, answer));
            } else if let About::Gone(since) = about {
                answered = true;
                if is_missing {
                    missing.push((id, since));
                } else {
                    never_listed = true;
                    are_back.push((id, since));
                }
            } else if is_library {
                answered = true;
                if is_missing {
                    missing.push((id, None));
                } else {
                    // It is there, and was never listed: the drive's tree has to say where.
                    never_listed = true;
                    are_back.push((id, None));
                }
            } else {
                answered = true;
                let existence = if is_missing {
                    Existence::NotFound
                } else {
                    // It is there, and was never listed: the drive's tree has to say where.
                    never_listed = true;
                    Existence::Waiting
                };
                self.asked.insert(id.as_str().to_owned(), existence);
            }
        }
        if !kept.is_empty() {
            let done = self
                .database
                .store()
                .record_answers(bound.drive, &kept)
                .map_err(NotNow::from)?;
            answered |= done.deleted + done.present > 0;
            if done.relisting != Relisting::default() {
                self.view.feed_wanted += 1;
                never_listed = false;
            }
        }
        for id in went {
            let since = self.absent_since(&id)?;
            missing.push((id, since));
        }
        self.are_not_found(missing)?;
        self.are_found(found.iter().map(ItemId::as_str))?;
        if never_listed {
            // No change will tell of it, only a full listing. It is asked for once: `asked`, or `absences`, has the
            // item from here on.
            self.database
                .store()
                .list_in_full(bound.drive)
                .map_err(NotNow::from)?;
            self.view.feed_wanted += 1;
        }
        for (id, since) in are_back {
            self.absences
                .say(&id, since, Existence::Waiting, self.now());
        }
        Ok(answered)
    }

    /// Takes in what a library does not let the account see; whether that is anything.
    fn record_denied(&mut self, denied: &[(ItemId, About)]) -> Result<bool, Halt> {
        // It is there, as far as anybody can know.
        self.are_found(denied.iter().map(|(id, _)| id.as_str()))?;
        let now = self.now();
        for (id, about) in denied {
            let since = match about {
                About::Open(_, since) | About::Gone(since) => *since,
                About::NeverListed => None,
            };
            self.absences.say(id, since, Existence::Lost, now);
        }
        Ok(!denied.is_empty())
    }

    /// A library does not let the account see `id`, which seemed to be gone.
    pub(crate) fn is_denied(&mut self, id: &ItemId) -> Result<(), Halt> {
        let since = self.absent_since(id)?;
        self.record_denied(&[(id.clone(), About::Gone(since))])?;
        Ok(())
    }

    /// Whether what a library `said` directly before something goes from here proves that all of it is gone there. What it
    /// has, or does not let the account see, is known to the next plan, which leaves it here.
    pub(crate) fn are_all_gone(
        &mut self,
        said: Vec<(ItemId, Result<Answer, DriveError>)>,
    ) -> Result<bool, Halt> {
        let mut is_gone_there = !said.is_empty();
        let mut back = Vec::new();
        for (id, answer) in said {
            match answer {
                Ok(answer) if is_gone(&answer) => {}
                Ok(_) => {
                    is_gone_there = false;
                    back.push(id);
                }
                Err(DriveError::NoAccess(what)) => {
                    tracing::info!(what, "the account may not see what seemed to be deleted");
                    is_gone_there = false;
                    self.is_denied(&id)?;
                }
                Err(DriveError::Failed(what)) => {
                    tracing::warn!(what, "the drive did not confirm a deletion");
                    is_gone_there = false;
                }
                Err(error) => return Err(Halt::Drive(error)),
            }
        }
        if !back.is_empty() {
            self.are_found(back.iter().map(ItemId::as_str))?;
            for id in back {
                let since = self.absent_since(&id)?;
                self.absences
                    .say(&id, since, Existence::Waiting, self.now());
            }
            // Only a full listing says where they are.
            self.wants_listing = true;
        }
        Ok(is_gone_there)
    }

    fn absent_since(&self, id: &ItemId) -> Result<Option<i64>, Halt> {
        let store = self.database.store();
        let tree = store.tree(self.key.0);
        Ok(tree
            .settled(|tree| tree.absent_since(id))
            .map_err(NotNow::from)?)
    }

    /// The user wants everything to be tried again: also what a library does not let the account see.
    pub(crate) fn ask_denied_again(&mut self) {
        self.absences.ask_again();
    }

    /// Takes those of `ids` out that a library did not let the account see lately.
    fn drop_denied(&self, ids: &mut Vec<ItemId>) -> Result<(), Halt> {
        if !self.drive.is_library() {
            return Ok(());
        }
        let mut left = Vec::with_capacity(ids.len());
        for id in ids.drain(..) {
            let since = self.absent_since(&id)?;
            if !self.absences.is_denied(id.as_str(), since, self.now()) {
                left.push(id);
            }
        }
        *ids = left;
        Ok(())
    }

    /// What the plan cannot sync, and what the user should know of the rest.
    fn report(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        (there, here): (&There, &Here),
        plan: &Plan,
    ) {
        let now = self.now();
        for odd in &there.odd {
            self.issues.meet(
                key(Some(&odd.id), &odd.path),
                odd.group,
                &odd.path,
                odd.detail.clone(),
                None,
                Retry::Seen,
                now,
            );
        }
        self.tell(bound, (there, here), &plan.reports);
    }

    /// What `plan` could do nothing about as long as one of its steps might clear the way. When none of them did anything and
    /// the rest of them only waits (`is_stuck`), perhaps for good, the user is told. Until then it goes on where they were.
    fn tell_what_waits(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        (there, here): (&There, &Here),
        plan: &Plan,
        is_stuck: bool,
    ) {
        let mut left = Vec::new();
        for report in &plan.waiting {
            let Some((id, path)) = place_of(there, here, report) else {
                continue;
            };
            let key = key(id.as_ref().map(RemoteId::as_str), &path);
            if self.issues.is_met(&key) {
                // More is told of it already.
                continue;
            }
            if is_stuck {
                left.push(*report);
            } else if Group::of(report.reason, bound.two_way)
                .is_some_and(|group| self.issues.is(&key, group))
            {
                self.issues.goes_on(&key);
            }
        }
        self.tell(bound, (there, here), &left);
    }

    /// Tells what the planner reports.
    fn tell(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        (there, here): (&There, &Here),
        reports: &[asya_drive_sync::Report],
    ) {
        if reports.is_empty() {
            return;
        }
        let now = self.now();
        let refused = self.refused_here(there, here);
        // What a library does not show at the moment, for all that is in it too.
        let unseen: HashSet<RemoteId> = self.absences.unseen().map(RemoteId::new).collect();
        // What of a library the account may not see. A folder tells for all that is in it here too.
        let is_denied = |report: &asya_drive_sync::Report| {
            self.drive.is_library() && report.reason == Reason::Lost
        };
        let denied = || reports.iter().filter(|report| is_denied(report));
        let denied_places: HashSet<PathBuf> = denied()
            .filter_map(|report| Some(here.path(report.local?)))
            .collect();
        let denied: HashSet<RemoteId> = denied()
            .filter_map(|report| Some(there.tree.get(report.remote?).id.clone()))
            .collect();
        // What was moved out of such a folder is found by nobody who looks there.
        let is_in_one = |report: &asya_drive_sync::Report| {
            report.local.is_none_or(|local| {
                let path = here.path(local);
                path.ancestors()
                    .skip(1)
                    .any(|above| denied_places.contains(above))
            })
        };
        for report in reports {
            let Some(mut group) = Group::of(report.reason, bound.two_way) else {
                continue;
            };
            if is_denied(report) {
                let id = report.remote.map(|remote| &there.tree.get(remote).id);
                if id.is_some_and(|id| is_below(there, id, &denied)) && is_in_one(report) {
                    continue;
                }
                group = Group::NoAccess;
            }
            let Some((id, path)) = place_of(there, here, report) else {
                continue;
            };
            if report.reason == Reason::Unseen {
                // It may wait for something else, of which more is told, or which passes at once.
                let is_unseen = (id.as_ref())
                    .is_some_and(|id| unseen.contains(id) || is_below(there, id, &unseen));
                let key = key(id.as_ref().map(RemoteId::as_str), &path);
                if !is_unseen || self.issues.is_met(&key) {
                    continue;
                }
            }
            let detail = self.detail_of(report, here);
            let name = report.remote.and_then(|remote| match report.reason {
                Reason::SameName => there.name_reason(remote, true),
                Reason::RemoteName => there.name_reason(remote, false),
                _ => None,
            });
            let key = key(id.as_ref().map(asya_drive_sync::RemoteId::as_str), &path);
            // The plan knows nothing of an item that is gone. It was looked at before, and more is told of it.
            if group == Group::OnlineUnknown && self.issues.is_met_as(&key, Group::OnlineGone) {
                continue;
            }
            // So the next plan knows that the drive refused it, as long as it stays as it is.
            let version = report
                .local
                .filter(|local| group == Group::OnlyHere && refused.contains(local))
                .map(|local| here.version(local));
            self.issues.meet(
                key.clone(),
                group,
                &path,
                Some(detail).filter(|detail| !detail.is_empty()),
                version,
                Retry::Seen,
                now,
            );
            if let Some(name) = name {
                self.issues.name_is(&key, name);
            }
        }
    }

    /// What the user is to know of what the planner reports, besides its group; empty for nothing.
    fn detail_of(&self, report: &asya_drive_sync::Report, here: &Here) -> String {
        let service = self.drive.service();
        match report.reason {
            Reason::SameName => "Another item in this folder has the same name.".to_owned(),
            Reason::PathTooLong => "The path to it would be too long.".to_owned(),
            Reason::LocalName => format!("{service} does not take this name."),
            Reason::OnlyCase => "Another item in this folder differs only in capitals.".to_owned(),
            Reason::TakenThere => format!("{service} has another item with this name."),
            Reason::HoldsUnsynced => "The folder holds files that don't sync.".to_owned(),
            // The library was asked, and said so.
            Reason::Lost if self.drive.is_library() => String::new(),
            Reason::Lost => format!(
                "{service} does not show it any more: it was deleted there for good, or you have no \
                 access to it any more."
            ),
            Reason::LinkCopy => {
                let page = report
                    .local
                    .and_then(|local| here.tree.get(local).page.as_ref());
                page.map_or_else(String::new, |page| self.missing_document(page))
            }
            Reason::OnlineUnknown => {
                let mark = report
                    .local
                    .and_then(|local| here.tree.get(local).online.as_ref());
                mark.and_then(|mark| self.newer_than(mark)).unwrap_or_else(|| {
                    format!(
                        "It has no content here, and nobody can tell which file on {service} it is."
                    )
                })
            }
            Reason::OnlineGone => {
                format!("It is online only, and {service} does not have it any more.")
            }
            Reason::Unseen => {
                "The library does not show this item at the moment. What was changed here waits \
                 until it does, or until it is certain that the item was deleted there."
                    .to_owned()
            }
            _ => String::new(),
        }
    }

    /// What is told of an online-only file that stands for an older version of a file the drive still has: only the
    /// version history there has it, and no request of ours reads that (§7).
    fn newer_than(&self, mark: &asya_drive_sync::OnlineMark) -> Option<String> {
        let id = ItemId::new(mark.id.as_str()).ok()?;
        let (item, names, here) = {
            let store = self.database.store();
            let tree = store.tree(self.key.0);
            let (item, names) = (tree.item(&id).ok()??, tree.path_of(&id).ok()??);
            let there = names.last()?;
            let here = store.name_here(self.root, &id, there).ok()?;
            let here = Some(here).filter(|here| here != there);
            (item, names, here)
        };
        let now = convert::remote_item(&item, Existence::Present, false).version()?;
        if item.state != asya_drive_state::ItemState::Present || now == mark.version {
            return None;
        }
        let (service, path) = (self.drive.service(), names.join("/"));
        // The path is where to look on the drive.
        let here = here.map_or_else(String::new, |here| {
            format!(" (here \u{201c}{here}\u{201d})")
        });
        Some(format!(
            "It stands for an older version of \u{201c}{path}\u{201d}{here}, which was changed since. If {service} still has \
             that version, it is in the version history of that file there."
        ))
    }

    /// Why the page of the document `page` opens nothing, when that is known; else nothing.
    fn missing_document(&self, page: &RemoteId) -> String {
        let Ok(id) = ItemId::new(page.as_str()) else {
            return String::new();
        };
        let known = self.database.store().tree(self.key.0).item(&id);
        let is_there = known.is_ok_and(|item| {
            item.is_some_and(|item| item.state == asya_drive_state::ItemState::Present)
        });
        if is_there {
            return String::new();
        }
        format!(
            "{} does not have the document it opens, or you have no access to it.",
            self.drive.service()
        )
    }

    /// Shows the plan's stops, or that there are none. What the user is asked about is written down before
    /// anything is done, so that a start shows the same and nothing of it is deleted unasked. `Some` when
    /// nothing may be done, with what comes then.
    ///
    /// `unanswered` says that the plan has questions, `looked` that everything was looked for after a cycle
    /// that did not finish.
    fn stopped_for_safety(
        &mut self,
        root: &SyncRoot,
        found: &Found,
        (there, plan): (&There, &Plan),
        (unanswered, looked): (bool, bool),
    ) -> Result<Option<Next>, Halt> {
        if !plan.stops.is_empty() {
            crate::step("weigh a question").map_err(Halt::Database)?;
        }
        // One after the other, what disappeared here first.
        let stops = plan.stops.iter();
        let stop = stops
            .filter(|stop| stop.reason != Why::FolderMissing)
            .max_by_key(|stop| stop.side == Side::Remote);
        // Of any other look nobody can say what is missing here.
        let is_whole = found.is_whole() && !root.is_unfinished();
        let is_certain = is_whole
            && !unanswered
            && !plan.withheld
            && !plan.fresh_base
            && plan.old_root.is_none()
            && there.resync.is_none();
        let (is_blocked, is_over, stop, asked, staying) = {
            let mut desk = self.shared.desk();
            if desk.is_newer {
                // Its answer is not in this plan, which may do, or let go of, what the user just decided.
                drop(desk);
                self.issues.all_go_on();
                return Ok(Some(Next::Now));
            }
            desk.came_back(&plan.came_back);
            for stop in &plan.stops {
                let files = stop.files.iter();
                desk.asked.extend(files.map(|id| (stop.side, id.clone())));
            }
            let mut is_blocked = !plan.stops.is_empty();
            if let Some(stop) = stop {
                desk.stop_for(stop, |files| {
                    let files = files.iter().filter_map(|id| {
                        Some(StopFile {
                            id: ItemId::new(id.as_str()).ok()?,
                            path: there::base_path(&there.base, id),
                            online: None,
                        })
                    });
                    files.collect()
                });
            } else if desk.waits() && !plan.withheld {
                let mut shown = desk.stop.iter();
                if !is_whole && shown.any(|stop| stop.deletes == Whose::There) {
                    // That nothing is missing here is not known, so the question stays.
                    is_blocked = true;
                } else {
                    // None of its files would be deleted any more.
                    desk.stop = None;
                }
            }
            let has_asked = !desk.asked.is_empty() || desk.stop.is_some();
            if !plan.withheld && desk.has_nothing_left(plan) {
                // What is left of it cannot be judged now, maybe for good: there is nothing under way to show. The answer
                // holds on for as long as the question does.
                desk.stop = None;
            }
            // What stays only because the user said so is asked about for as long as it is there, and there is
            // nothing left to do or to show of that.
            let mut staying = desk.staying(|id| {
                let item = there.based(id);
                item.is_some_and(|item| item.online.is_some())
            });
            // Nor does another file that waits keep the question open.
            let is_about = |step: &Step, id: &RemoteId| {
                step.id.as_ref() == Some(id) || step.base.remove.contains(id)
            };
            let mut still = plan.still_asked.iter();
            let is_done = plan.stops.is_empty()
                && still.all(|one| {
                    let is_planned = plan.steps.iter().any(|step| is_about(step, &one.1));
                    staying.contains(one) && !is_planned
                });
            let is_over = is_certain && is_done && has_asked;
            if is_certain {
                // With the question the answer goes.
                let still: HashSet<_> = plan.still_asked.iter().collect();
                staying.retain(|one| still.contains(one));
            }
            if is_certain && !is_over {
                desk.only_asks(&plan.still_asked);
            }
            let (stop, asked) = (desk.stop.clone(), desk.asked.clone());
            (is_blocked, is_over, stop, asked, staying)
        };
        let id = root.record().id;
        self.journal.keep_staying(id, &staying)?;
        self.view.stop.clone_from(&stop);
        if is_over {
            self.end_questions(id, &plan.still_asked)?;
            self.view.stop = None;
            return Ok(None);
        }
        // What nobody knew was trimmed to what is left only by a plan that is certain.
        let is_known = is_certain || self.journal.are_questions_known()?;
        self.journal
            .keep_stop(id, stop.as_ref(), is_known.then_some(&asked))?;
        if !is_blocked {
            return Ok(None);
        }
        self.show_state(State::SafetyStop);
        Ok(Some(if looked { Next::Now } else { Next::Rest }))
    }

    /// What the user was asked about is done with, on the disk first. A crash in between leaves a question
    /// that ends by itself. Only `still` stays asked about, whose answer holds on.
    fn end_questions(&mut self, id: RootId, still: &[(Side, RemoteId)]) -> Result<(), Halt> {
        let answered = self.shared.desk().answered.clone();
        for side in answered {
            // The user knows of what was deleted there until then.
            crate::step("count the deletions anew").map_err(Halt::Database)?;
            let side = match side {
                Side::Local => asya_drive_state::Side::Local,
                Side::Remote => asya_drive_state::Side::Remote,
            };
            self.database.store().clear_deletions(self.root, side)?;
        }
        let asked = still.iter().cloned().collect();
        self.journal.keep_stop(id, None, Some(&asked))?;
        self.shared.desk().questions_are_over_but(still);
        Ok(())
    }
}

/// What `report` is about: the drive's item, and the path here, or else the one it has there.
fn place_of(
    there: &There,
    here: &Here,
    report: &asya_drive_sync::Report,
) -> Option<(Option<RemoteId>, PathBuf)> {
    let path = match (report.local, report.remote) {
        (Some(local), _) => here.path(local),
        (None, Some(remote)) => remote_path(there, remote),
        (None, None) => return None,
    };
    let id = report
        .remote
        .map(|remote| there.tree.get(remote).id.clone());
    Some((id, path))
}

/// Whether the base has `id` in one of `folders`, however deep.
fn is_below(there: &There, id: &RemoteId, folders: &HashSet<RemoteId>) -> bool {
    let mut at = there.based(id);
    // Were the folders a loop, this ends all the same.
    for _ in 0..=there.base.items().len() {
        let Some(item) = at else {
            return false;
        };
        if folders.contains(&item.parent) {
            return true;
        }
        at = there.based(&item.parent);
    }
    false
}

/// What a question to the drive is about.
#[derive(Debug)]
enum About {
    /// An item whose absence nobody vouched for, and which absence that is.
    Open(Box<Asked>, Option<i64>),
    /// One the drive's feed calls gone, and which absence that is.
    Gone(Option<i64>),
    /// One the drive's tree has never had.
    NeverListed,
}

/// The folder the drive has into which `entry` is to go as something new there: the nearest one above it that is synced,
/// when the entry is not, or was moved into it. `None` when it is there already.
fn is_new_in(
    there: &There,
    here: &Here,
    items: &HashMap<asya_drive_sync::Identity, &RemoteId>,
    entry: LocalRef,
) -> Option<LocalRef> {
    let known_as = |entry: LocalRef| items.get(&here.tree.get(entry).facts.identity).copied();
    let mut folder = here.places.get(&entry)?.folder;
    while folder != LocalRef::ROOT && known_as(folder).is_none() {
        folder = here.places.get(&folder)?.folder;
    }
    let own = known_as(entry).and_then(|id| there.based(id));
    let id = if folder == LocalRef::ROOT {
        Some(convert::remote_id(&there.root))
    } else {
        known_as(folder).cloned()
    };
    own.is_none_or(|own| Some(&own.parent) != id.as_ref())
        .then_some(folder)
}

/// Where the files of a stop are deleted, as the planner says it.
fn side_of(deletes: Whose) -> Side {
    match deletes {
        Whose::Here => Side::Local,
        Whose::There => Side::Remote,
    }
}

/// Both sides as they were planned with, the plan, and whether something it asks has no answer yet.
type Settled = (There, Here, Plan, bool);

fn resync_of(kind: asya_drive_state::ResyncKind) -> Resync {
    match kind {
        asya_drive_state::ResyncKind::ApplyDifferences => Resync::ApplyDifferences,
        // And what a later version adds: the more careful one.
        _ => Resync::UploadDifferences,
    }
}

/// Whether the step may change the sync folder, or needs a proof that something is not in it.
fn changes_here(action: &Action) -> bool {
    !matches!(
        action,
        Action::Record { .. }
            | Action::RecordLocal { .. }
            | Action::Forget
            | Action::CreateRemoteFolder { .. }
            | Action::MoveRemote { .. }
            | Action::Upload { .. }
            | Action::Update { .. }
    )
}

/// Whether the step only puts right what the base or the mark says of an online-only file.
fn settles(action: &Action) -> bool {
    matches!(
        action,
        Action::RecordLocal { .. } | Action::RenewOnline { .. }
    )
}

/// Whether the library `drive` itself can still be opened.
async fn reached<D: Drive>(drive: &D, stopping: &mut watch::Receiver<bool>) -> Result<(), Halt> {
    tokio::select! {
        reached = drive.reach() => reached.map_err(Halt::Drive),
        _ = stopping.wait_for(|stop| *stop) => Err(Halt::Stop),
    }
}

/// Whether the drive says that the item is gone.
pub(crate) fn is_gone(answer: &Answer) -> bool {
    matches!(
        answer,
        Answer::NotFound | Answer::Item(DeltaItem::Deleted(_) | DeltaItem::Trashed { .. })
    )
}

/// Where the drive has `item`, relative to the root's folder.
pub(crate) fn remote_path(there: &There, item: RemoteRef) -> PathBuf {
    let item = there.tree.get(item);
    let mut names = vec![item.name.as_str()];
    let mut at = item.parent.as_ref();
    // Were the folders a loop, the path would be longer than any.
    while let Some((above, name)) = at.and_then(|at| there.folders.get(at))
        && names.len() < asya_drive_local::PATH_MAX
    {
        names.push(name);
        at = above.as_ref();
    }
    convert::below(names)
}

impl From<Why> for StopReason {
    fn from(reason: Why) -> Self {
        match reason {
            Why::LooksEmpty | Why::FolderMissing => Self::LooksEmpty,
            Why::TooMany => Self::TooMany,
        }
    }
}

/// How a halt is shown; `pause` is how long it lasts by itself.
pub(crate) fn halted(halt: &Halt, pause: Duration) -> State {
    let waiting = |reason| State::Waiting {
        reason,
        retry_in: pause,
    };
    match halt {
        Halt::Stop => State::Stopped,
        Halt::Feed => State::GettingReady(Phase::Listing),
        Halt::News => State::Syncing,
        Halt::Drive(DriveError::Offline) => waiting(Waiting::Offline),
        Halt::Drive(DriveError::Throttled(_)) => waiting(Waiting::Throttled),
        Halt::Drive(DriveError::SignInAgain) => State::SignInAgain,
        Halt::Drive(DriveError::LibraryClosed) => waiting(Waiting::NoAccess),
        Halt::Drive(DriveError::LibraryNotFound) => waiting(Waiting::NotFound),
        Halt::Drive(
            DriveError::Closed(what) | DriveError::Failed(what) | DriveError::NoAccess(what),
        ) => waiting(Waiting::Failed(what.clone())),
        Halt::DiskFull => State::DiskFull,
        Halt::Folder(problem) => State::Folder(problem.clone()),
        Halt::Database(what) => State::Database(what.clone()),
    }
}

/// A hasher that ends the reading when the engine is to stop.
struct Stoppable<'a, H> {
    hasher: H,
    stopping: &'a watch::Receiver<bool>,
}

impl<H: ContentHash> std::io::Write for Stoppable<'_, H> {
    fn write(&mut self, piece: &[u8]) -> std::io::Result<usize> {
        if *self.stopping.borrow() {
            return Err(std::io::Error::other("stopped"));
        }
        self.hasher.update(piece);
        Ok(piece.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Why the folder cannot be written to.
pub(crate) fn folder_or(root: &SyncRoot, error: DiskError) -> Halt {
    match error {
        DiskError::NoSpace => Halt::DiskFull,
        DiskError::ReadOnly => Halt::Folder(FolderProblem::ReadOnly),
        error => Halt::Folder(match root.still_there() {
            Err(problem) => problem.into(),
            Ok(()) => FolderProblem::Unreadable(error.to_string()),
        }),
    }
}
