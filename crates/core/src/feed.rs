//! An account's change feed: reads the drive's changes from its provider and applies them to
//! the account's state database, page by page, for as long as the account exists. It runs beside
//! the account's task (`account`) and is started and stopped with it.
//!
//! # When it runs
//!
//! It opens the state database at once, so what is known can be shown while offline or signed
//! out, and asks the provider nothing before the account's task hands it a session whose identity
//! check passed. Then it reads the changes every [`crate::Timing::changes`], and at once when the
//! user asks (`CheckNow`). A stop, a sign-out and the daemon's own end interrupt it anywhere: a
//! page is applied whole or not at all, and the next run goes on from the last one.
//!
//! # Questions
//!
//! What the drive merely left out proves no deletion (ARCHITECTURE §6, "Silence is not a
//! deletion"). So once the changes are read to their end, the drive is asked for each such item by
//! its id, a few at a time, and what it says is recorded in one call; then the changes are read
//! again, and the questions the answers brought are asked, until there are none. It is all one
//! loop: no page is applied while questions are under way, which would make the answers too old.
//! An item the drive gives no answer about rests by itself, longer each time. One of a library that the
//! account may not see is no trouble of the drive's: it stays a question and is asked for again after
//! [`crate::Timing::rest`], or when the user asks. Being offline,
//! throttled or signed out ends the round, with the answers there are recorded.
//!
//! # The engine beside it
//!
//! The sync engine asks the drive about items too, and an answer older than a page applied since
//! would not be used. So from before a page is asked for until it is applied, and from the questions
//! to their answers, the feed has the database's turn ([`asya_drive_engine::Database::feed_turn`]);
//! after each it tells the engine. When the engine meets something newer than the feed brought, it
//! asks for a look ([`crate::shared::Runtime::feed_soon`]): that ends the wait between two rounds,
//! but neither the provider's wait nor a rest.
//!
//! # What fails
//!
//! - Offline, throttled, the provider's own errors: nothing is wrong with the link, so it is asked
//!   again after a wait that doubles, never before the time the provider gave, whoever
//!   asks.
//! - A refused link, a request to list everything again, a page that cannot be used, a sequence
//!   without an end: the state database says where to go on ([`asya_drive_state::Store::recover`]).
//!   When that failed too often, or every sequence asks for the whole drive again
//!   ([`Relisting::Later`]), the feed rests for [`crate::Timing::rest`]: each try may list the
//!   whole drive, which costs the user's traffic and the provider's patience. `CheckNow` ends the
//!   rest, at most once per [`crate::Timing::rest_gap`].
//! - An answer that ends the sign-in, or a Google Drive API that was switched off: the account's own task is woken, whose check decides what it
//!   means and tells the user.
//! - The database: tried again after a wait that doubles.

use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use asya_drive_ipc::types::TreeProblem;
use asya_drive_log::chain;
use asya_drive_state::{
    Answer, Answered, DeltaItem, DeltaPage, DriveId, Error as StateError, ItemId, ItemKind,
    Question, Recovery, Relisting, TreePhase, TreeStatus,
};
use futures_util::{StreamExt as _, stream};
use tracing::{debug, info, warn};

use crate::{
    cancel::either,
    live::OutOfReach,
    provider::{Drive, Error as ProviderError, Session, Trouble},
    shared::{Library, Runtime, Shared},
    tree::{AccountTree, Step, TreeError, View, unix_at},
    waiting::backoff,
};

/// How often in a row a page may turn out to be of an old cursor before the feed waits: only
/// another writer of the drive makes one, and there is none.
const MAX_STALE: u32 = 3;

/// How many items are asked about before their answers are recorded: at a few requests each, a
/// few minutes in which the drive's changes wait.
const QUESTIONS: usize = 2000;

/// How many requests about items are under way at once.
const AT_A_TIME: usize = 4;

/// How often one round asks before it leaves the rest to the next.
const MAX_ASKED: u32 = 50;

/// How many items in a row may get no answer before it is the drive's trouble, not theirs.
const MAX_UNANSWERED: usize = 8;

/// Numbers the feeds, so one ends only the "reading" it began.
static FEEDS: AtomicU64 = AtomicU64::new(1);

/// How a round that did not reach the end of the changes ended.
enum Ended {
    /// The account's task took the session back.
    NoSession,
    /// The account is gone.
    Gone,
    /// The provider's answer, or none; `whole` when it was to the request for the whole drive.
    Provider { error: ProviderError, whole: bool },
    /// The library cannot be reached, though its account can.
    OutOfReach(OutOfReach),
    /// The state database.
    Database(TreeError),
    /// The feed rests, for this reason.
    Rest(TreeProblem),
}

/// What the feed waits for.
enum Next {
    /// A session.
    Session,
    /// This long.
    Wait(Duration),
    /// Nothing: the feed ends.
    Stop,
}

struct Feed {
    shared: Arc<Shared>,
    id: String,
    runtime: Runtime,
    session: tokio::sync::watch::Receiver<Option<Session>>,
    tree: Arc<AccountTree>,
    number: u64,
    /// Rounds in a row that failed.
    failures: u32,
    /// `CheckNow` came, and may end a rest.
    asked: bool,
    /// The items the drive gave no answer about: how often in a row, and when to ask again.
    unanswered: HashMap<ItemId, (u32, Instant)>,
    /// The items of a library the account may not see, and when to ask again.
    denied: HashMap<ItemId, Instant>,
    told: Told,
}

/// What the account's engine was told of the tree. Each time it is told it looks at the whole
/// folder and the whole tree, so it is told only what it does not know: most rounds bring nothing.
/// The tree's revision does not say so, as every page raises it.
#[derive(Debug, Default)]
struct Told {
    /// How much the tree could be trusted then.
    phase: Option<TreePhase>,
    /// Something changed since.
    news: bool,
    /// The engine asked for a look at the drive, and waits for the end of a round.
    wanted: bool,
}

impl Told {
    /// Whether the engine is to be told now that the tree is as `status` says; `ended` at the end of
    /// a round. It is then taken as told.
    fn is_due(&mut self, status: Option<TreeStatus>, ended: bool) -> bool {
        let Some(status) = status else {
            return false;
        };
        let is_other = self.phase != Some(status.phase);
        // Nothing is planned before the tree is settled, so until then the news wait.
        let is_due = is_other || (status.settled() && self.news) || (ended && self.wanted);
        if is_due {
            self.phase = Some(status.phase);
            self.news &= !status.settled();
            self.wanted &= !ended;
        }
        is_due
    }
}

/// Whether `page` says anything of the drive's items. The provider may list the top folder again with every
/// answer, which is no change.
fn has_news(page: &DeltaPage) -> bool {
    page.items
        .iter()
        .any(|item| !matches!(item, DeltaItem::Present(entry) if entry.kind == ItemKind::Root))
}

/// What the drive said about the items it was asked for.
#[derive(Default)]
struct Answers {
    given: Vec<(Question, Answer)>,
    /// No answer about these alone.
    none: Vec<ItemId>,
    /// The account may not see these.
    denied: Vec<ItemId>,
    /// Why the others were not asked.
    ended: Option<Ended>,
}

/// Runs account `id`'s feed until `runtime` or the daemon is stopped.
pub(crate) async fn run(shared: Arc<Shared>, id: String, runtime: Runtime, tree: Arc<AccountTree>) {
    let number = FEEDS.fetch_add(1, Ordering::Relaxed);
    let stop = runtime.stop.clone();
    let mut feed = Feed {
        shared: Arc::clone(&shared),
        id: id.clone(),
        session: runtime.session.subscribe(),
        runtime,
        tree: Arc::clone(&tree),
        number,
        failures: 0,
        asked: false,
        unanswered: HashMap::new(),
        denied: HashMap::new(),
        told: Told::default(),
    };
    tokio::select! {
        () = feed.rounds() => {}
        () = either(&stop, &shared.stop) => {}
    }
    tree.set(&shared, &id, |view| {
        view.reading.take_if(|reading| *reading == number);
    });
}

impl Feed {
    async fn rounds(&mut self) {
        loop {
            match self.round().await {
                Next::Session => self.wait(None).await,
                Next::Wait(delay) => self.wait(Some(delay)).await,
                Next::Stop => return,
            }
        }
    }

    /// Waits for `delay` (`None`: no limit), a session, or `CheckNow` once it may be followed.
    /// Whether anything may be asked of the provider then is [`Self::held_back`]'s to say.
    async fn wait(&mut self, delay: Option<Duration>) {
        let until = delay.map(|delay| Instant::now() + delay);
        loop {
            let sleep = async {
                match until {
                    Some(until) => tokio::time::sleep_until(until.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = sleep => return,
                () = self.runtime.feed_soon.notified() => {
                    // Also when it has to wait: the round that comes then is its answer.
                    self.told.wanted = true;
                    if self.held_back().is_none() && self.failures == 0 {
                        return;
                    }
                }
                () = self.runtime.feed_wake.notified() => {
                    let not_before = self.tree.view().not_before;
                    if not_before.is_none_or(|at| Instant::now() >= at) {
                        self.asked = true;
                        return;
                    }
                    debug!(account = %self.id, "the changes are not read yet: the provider asked to wait, or the feed just gave up");
                }
                // `runtime` holds the sender: there is no error.
                _ = self.session.changed() => {
                    // Taken back: whatever is waited for, there is nothing to do without one.
                    if self.session.borrow_and_update().is_some() {
                        return;
                    }
                }
            }
        }
    }

    /// How long nothing may be asked yet: the time the provider gave, or what is left of a rest,
    /// which only `CheckNow` ends. The wait may have begun before this feed did (a sign-in again,
    /// a sign-out that failed).
    fn held_back(&self) -> Option<Duration> {
        let view = self.tree.view();
        let rest = view.rest_until.filter(|_| !self.asked);
        view.not_before
            .max(rest)
            .and_then(|at| at.checked_duration_since(Instant::now()))
            .filter(|left| !left.is_zero())
    }

    /// One look at the drive's changes.
    async fn round(&mut self) -> Next {
        match self.drive_id() {
            // The Google Drive API is off: the account's task looks again, and hands over a session
            // once it knows the drive.
            Ok(None) => {
                self.session.borrow_and_update();
                return Next::Session;
            }
            Ok(Some(_)) => {}
            Err(ended) => return self.failed(ended),
        }
        if let Err(error) = self.tree.open(&self.shared, &self.id).await {
            return self.failed(Ended::Database(error));
        }
        self.tree.forget_replaced(&self.shared, &self.id).await;
        let Some(session) = self.session.borrow_and_update().clone() else {
            // Else a trouble the database had once would hide why there is no session.
            self.tree
                .set_for_all(&self.shared, &self.id, View::database_works);
            return Next::Session;
        };
        if let Some(left) = self.held_back() {
            self.tree.set_for_all(&self.shared, &self.id, |view| {
                // What it waits for, should the database have been the trouble since.
                if view.problem != view.held_for {
                    view.problem = view.held_for;
                    view.retry_at = Some(unix_at(left));
                }
            });
            return Next::Wait(left);
        }
        if std::mem::take(&mut self.asked) {
            self.denied.clear();
        }
        let number = self.number;
        self.tree.set_for_all(&self.shared, &self.id, |view| {
            view.reading = Some(number);
            view.let_go();
        });
        let tree = Arc::clone(&self.tree);
        let result = tokio::select! {
            result = self.read(&session) => result,
            () = tree.is_wanted(true) => {
                debug!(account = %self.id, "the changes are read again once the state database is there again");
                // A page may have been applied that the engine was not told of.
                self.told.news = true;
                tree.set_for_all(&self.shared, &self.id, |view| view.reading = None);
                tree.is_wanted(false).await;
                return Next::Wait(Duration::ZERO);
            }
        };
        match result {
            Ok(()) => {
                self.failures = 0;
                self.tree.set_for_all(&self.shared, &self.id, |view| {
                    view.reading = None;
                    view.checked_at = Some(crate::unix_now());
                    view.problem = None;
                    view.retry_at = None;
                    view.lasting = None;
                    view.failing_since = None;
                });
                self.tell_engine(true);
                Next::Wait(self.shared.env.timing.changes)
            }
            Err(ended) => self.failed(ended),
        }
    }

    /// What a failed round shows and waits for.
    fn failed(&mut self, ended: Ended) -> Next {
        let timing = self.shared.env.timing;
        let delay = backoff(&self.shared, self.failures);
        self.failures = self.failures.saturating_add(1);
        let mut not_before = None;
        let mut rest = false;
        // The database's trouble ends no wait for the provider.
        let keep = matches!(ended, Ended::Database(_));
        let (problem, delay) = match ended {
            Ended::NoSession => {
                self.failures = 0;
                self.tree
                    .set_for_all(&self.shared, &self.id, |view| view.reading = None);
                return Next::Session;
            }
            Ended::Gone | Ended::Database(TreeError::Gone | TreeError::Stopping) => {
                return Next::Stop;
            }
            Ended::Database(error) => {
                warn!(account = %self.id, error = %chain(&error), "an account's state database cannot be used; trying again");
                (Some(error.problem()), delay)
            }
            Ended::Rest(problem) => {
                warn!(account = %self.id, ?problem, "the drive's changes cannot be followed; resting before the next try");
                rest = true;
                not_before = Some(timing.rest_gap);
                (Some(problem), timing.rest)
            }
            Ended::OutOfReach(why) => {
                let is_new = self.shared.update_library(&self.id, |library| {
                    library.out_of_reach.replace(why) != Some(why)
                });
                if is_new == Some(true) {
                    info!(library = %self.id, ?why, "a library cannot be reached any more; it stops and nothing is deleted");
                }
                (Some(TreeProblem::DriveNotFound), delay)
            }
            Ended::Provider { error, whole } => {
                debug!(account = %self.id, error = %chain(&error), "the drive's changes could not be read");
                match error.trouble() {
                    Trouble::Offline => (Some(TreeProblem::Offline), delay),
                    Trouble::Throttled(retry_after) => {
                        let delay = retry_after.unwrap_or(timing.throttled).max(delay);
                        not_before = Some(delay);
                        (Some(TreeProblem::Throttled), delay)
                    }
                    Trouble::NotThere if whole => {
                        info!(account = %self.id, "the provider says the drive is not there; the account is checked");
                        self.runtime.wake.notify_one();
                        (Some(TreeProblem::DriveNotFound), delay)
                    }
                    Trouble::NotThere | Trouble::Provider => (Some(TreeProblem::Provider), delay),
                    // The account's task finds out what, and shows it.
                    Trouble::ApiOff => {
                        self.runtime.wake.notify_one();
                        (Some(TreeProblem::ApiNotEnabled), delay)
                    }
                    Trouble::Account => {
                        self.runtime.wake.notify_one();
                        (Some(TreeProblem::Provider), delay)
                    }
                }
            }
        };
        let now = Instant::now();
        self.tree.set_for_all(&self.shared, &self.id, |view| {
            view.reading = None;
            view.problem = problem;
            view.retry_at = Some(unix_at(delay));
            view.failing_since =
                (problem == Some(TreeProblem::Provider)).then(|| view.failing_since.unwrap_or(now));
            // Said now when it will have lasted by the next try: nothing looks at it before.
            view.lasting = problem.filter(|problem| match problem {
                TreeProblem::Throttled => delay >= timing.throttled_shown,
                TreeProblem::Provider => view
                    .failing_since
                    .is_some_and(|since| now + delay >= since + timing.provider_shown),
                _ => true,
            });
            if !keep {
                view.not_before = not_before.map(|gap| now + gap);
                view.rest_until = rest.then(|| now + delay);
                view.held_for = problem.filter(|_| not_before.is_some());
            }
        });
        Next::Wait(delay)
    }

    /// Tells the account's engine that the drive's tree changed, if it did; `ended` at the end of a
    /// round.
    fn tell_engine(&mut self, ended: bool) {
        let status = self.tree.view().status;
        if !self.told.is_due(status, ended) {
            return;
        }
        let sync = self
            .shared
            .with(|state| state.live(&self.id).map(|live| Arc::clone(&live.sync)));
        if let Some(sync) = sync {
            sync.tree_changed();
        }
    }

    /// The id of the drive now, when it is known.
    fn drive_id(&self) -> Result<Option<String>, Ended> {
        self.shared
            .with(|state| Some(state.live(&self.id)?.drive_id().map(str::to_owned)))
            .ok_or(Ended::Gone)
    }

    /// The account's drive now: the account's check may have found another one.
    fn drive(&self) -> Result<DriveId, Ended> {
        drive_of(self.drive_id()?)
    }

    /// The same, and as `session` reaches it.
    fn reached(&self, session: &Session) -> Result<(Drive, DriveId), Ended> {
        let (reached, id) = self
            .shared
            .with(|state| {
                let live = state.live(&self.id)?;
                Some((live.reached(session), live.drive_id().map(str::to_owned)))
            })
            .ok_or(Ended::Gone)?;
        Ok((reached.ok_or_else(no_drive)?, drive_of(id)?))
    }

    /// Makes sure that a library can be reached, before its changes are read: what they say of a library that was taken
    /// away from the user is not known, and could look like a deletion of everything in it (ARCHITECTURE §5).
    async fn look_at_library(&mut self, session: &Session) -> Result<(), Ended> {
        if self.shared.with(|state| state.library(&self.id).is_none()) {
            return Ok(());
        }
        let (reached, _) = self.reached(session)?;
        let answer = tokio::select! {
            answer = reached.out_of_reach() => answer,
            () = taken_back(&mut self.session) => return Err(Ended::NoSession),
        };
        match answer {
            Ok(None) => {
                let is_back = |library: &mut Library| library.out_of_reach.take().is_some();
                if self.shared.update_library(&self.id, is_back) == Some(true) {
                    info!(library = %self.id, "a library can be reached again");
                }
                Ok(())
            }
            Ok(Some(why)) => Err(Ended::OutOfReach(why)),
            Err(error) => Err(Ended::Provider {
                error,
                whole: false,
            }),
        }
    }

    /// Reads the changes until there are no more.
    async fn read(&mut self, session: &Session) -> Result<(), Ended> {
        let mut stale = 0;
        let mut asked = 0;
        self.look_at_library(session).await?;
        loop {
            let (reached, drive) = self.reached(session)?;
            let database = self.tree.database().await.map_err(Ended::Database)?;
            let turn = tokio::select! {
                turn = database.feed_turn() => turn,
                () = taken_back(&mut self.session) => return Err(Ended::NoSession),
            };
            let (cursor, status) = self
                .tree
                .cursor(drive.clone())
                .await
                .map_err(Ended::Database)?;
            self.tree
                .set_for_all(&self.shared, &self.id, |view| view.status = Some(status));
            let page = tokio::select! {
                page = reached.page(&cursor) => page,
                () = taken_back(&mut self.session) => return Err(Ended::NoSession),
            };
            let page = match page {
                Ok(page) => page,
                Err(error) => {
                    // A library can be taken away while its changes are read.
                    if error.is_not_let_in() || error.trouble() == Trouble::NotThere {
                        self.look_at_library(session).await?;
                    }
                    let whole = cursor.link().is_none();
                    return Err(Ended::Provider { error, whole });
                }
            };
            let news = page.as_ref().is_ok_and(has_news);
            let (step, status) = match self.tree.apply(drive.clone(), cursor, page).await {
                Ok(done) => done,
                Err(TreeError::State(StateError::StaleCursor)) if stale < MAX_STALE => {
                    stale += 1;
                    continue;
                }
                Err(error) => return Err(Ended::Database(error)),
            };
            stale = 0;
            drop(turn);
            drop(database);
            self.tree
                .set_for_all(&self.shared, &self.id, |view| view.status = Some(status));
            self.told.news |= news;
            if let Step::Applied(applied) = &step {
                self.told.news |= applied.went_with_folder + applied.missing > 0;
            }
            self.tell_engine(false);
            if self.drive()? != drive {
                // The account's check found another drive meanwhile: on with that one, whose status
                // the next step shows.
                continue;
            }
            match step {
                Step::Recovered(Recovery::Retry(_)) => {}
                Step::Recovered(Recovery::GiveUp(_)) => {
                    return Err(Ended::Rest(TreeProblem::ChangesUnreadable));
                }
                Step::Applied(applied) => {
                    debug!(
                        account = %self.id,
                        present = applied.present,
                        deleted = applied.deleted,
                        unusable = applied.unusable,
                        completed = applied.completed,
                        "applied a page of the drive's changes"
                    );
                    match applied.relisting {
                        Relisting::Later => return Err(Ended::Rest(TreeProblem::ListedTooOften)),
                        Relisting::No if applied.completed => {
                            if asked == MAX_ASKED {
                                debug!(account = %self.id, "more questions about the drive's items are left for the next round");
                                return Ok(());
                            }
                            asked += 1;
                            match self.ask(session, &reached, &drive).await? {
                                None => return Ok(()),
                                Some(Relisting::Later) => {
                                    return Err(Ended::Rest(TreeProblem::ListedTooOften));
                                }
                                // On with the changes made meanwhile, or with the whole drive.
                                Some(Relisting::No | Relisting::Now) => {}
                            }
                        }
                        Relisting::No | Relisting::Now => {}
                    }
                }
            }
        }
    }
}

impl Feed {
    /// Asks the drive about the items it left out and records what it says; `None` when there was
    /// nothing to ask.
    async fn ask(
        &mut self,
        session: &Session,
        reached: &Drive,
        drive: &DriveId,
    ) -> Result<Option<Relisting>, Ended> {
        let now = Instant::now();
        let rest = self.shared.env.timing.rest;
        // Kept a while after it is due, so an item without an answer again waits longer.
        self.unanswered.retain(|_, (_, due)| *due + rest > now);
        self.denied.retain(|_, due| *due > now);
        let resting: HashSet<ItemId> = self
            .unanswered
            .iter()
            .filter(|(_, (_, due))| *due > now)
            .map(|(id, _)| id)
            .chain(self.denied.keys())
            .cloned()
            .collect();
        let database = self.tree.database().await.map_err(Ended::Database)?;
        let _turn = tokio::select! {
            turn = database.feed_turn() => turn,
            () = taken_back(&mut self.session) => return Err(Ended::NoSession),
        };
        let questions = self
            .tree
            .questions(drive.clone(), resting, QUESTIONS)
            .await
            .map_err(Ended::Database)?;
        if questions.is_empty() {
            return Ok(None);
        }
        let count = questions.len();
        let is_library = self.shared.with(|state| state.library(&self.id).is_some());
        let mut answers = answers(reached, questions, is_library, &mut self.session).await;
        let mut result = Ok(Some(Relisting::No));
        if !answers.given.is_empty() {
            for (question, _) in &answers.given {
                self.unanswered.remove(question.id());
            }
            match self.tree.answered(drive.clone(), answers.given).await {
                Ok((answered, status)) => {
                    self.tree
                        .set_for_all(&self.shared, &self.id, |view| view.status = Some(status));
                    self.told.news |= answered.deleted + answered.present > 0;
                    self.tell_engine(false);
                    self.tell(count, &answered);
                    answers.none.extend(answered.refused);
                    result = Ok(Some(answered.relisting));
                }
                // The tree went on meanwhile: asked again when it is settled.
                Err(TreeError::State(StateError::NotSettled)) => {}
                Err(error) => return Err(Ended::Database(error)),
            }
        }
        for id in answers.none {
            let failures = self
                .unanswered
                .get(&id)
                .map_or(0, |(failures, _)| *failures);
            let due = Instant::now() + backoff(&self.shared, failures);
            self.unanswered
                .insert(id, (failures.saturating_add(1), due));
        }
        if !answers.denied.is_empty() {
            debug!(library = %self.id, count = answers.denied.len(), "a library has items the account may not see");
            let due = Instant::now() + rest;
            let denied = answers.denied.into_iter().map(|id| (id, due));
            self.denied.extend(denied);
            // When it is the library itself, these say nothing of the items.
            if let Err(ended) = self.look_at_library(session).await {
                self.denied.clear();
                return Err(ended);
            }
        }
        answers.ended.map_or(result, Err)
    }

    fn tell(&self, count: usize, answered: &Answered) {
        debug!(
            account = %self.id,
            asked = count,
            gone = answered.deleted,
            present = answered.present,
            outdated = answered.outdated,
            refused = answered.refused.len(),
            questions = answered.questions,
            "asked the drive about items it left out"
        );
    }
}

/// Asks the drive about each of `questions`, a few at a time. In a library (`is_library`) that the account may not see
/// an item is an answer of its own.
async fn answers(
    drive: &Drive,
    questions: Vec<Question>,
    is_library: bool,
    session: &mut tokio::sync::watch::Receiver<Option<Session>>,
) -> Answers {
    let mut answers = Answers::default();
    let mut in_a_row = 0;
    let mut asking = stream::iter(questions)
        .map(|question| async move {
            let said = drive.item(question.id()).await;
            (question, said)
        })
        .buffer_unordered(AT_A_TIME);
    loop {
        let next = tokio::select! {
            next = asking.next() => next,
            () = taken_back(session) => {
                answers.ended = Some(Ended::NoSession);
                return answers;
            }
        };
        let Some((question, said)) = next else {
            return answers;
        };
        match said {
            Ok(answer) => {
                in_a_row = 0;
                answers.given.push((question, answer));
            }
            Err(error) if is_library && error.is_not_let_in() => {
                in_a_row = 0;
                answers.denied.push(question.id().clone());
            }
            Err(error) if matches!(error.trouble(), Trouble::NotThere | Trouble::Provider) => {
                debug!(error = %chain(&error), "the drive did not say whether an item is there");
                answers.none.push(question.id().clone());
                in_a_row += 1;
                if in_a_row == MAX_UNANSWERED {
                    answers.ended = Some(Ended::Provider {
                        error,
                        whole: false,
                    });
                    return answers;
                }
            }
            Err(error) => {
                answers.ended = Some(Ended::Provider {
                    error,
                    whole: false,
                });
                return answers;
            }
        }
    }
}

/// Ends when the account's task takes the session back.
async fn taken_back(session: &mut tokio::sync::watch::Receiver<Option<Session>>) {
    if session.wait_for(Option::is_none).await.is_err() {
        // The sender lives as long as the feed's runtime.
        std::future::pending::<()>().await;
    }
}

/// The id of a drive in the state database. It is checked when the account file is read, and a
/// drive that is known stays so.
fn drive_of(id: Option<String>) -> Result<DriveId, Ended> {
    let id = id.and_then(|id| DriveId::new(&id).ok());
    id.ok_or_else(no_drive)
}

fn no_drive() -> Ended {
    Ended::Database(TreeError::Local(
        "the account's drive has no valid id".to_owned(),
    ))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    struct NoBrowser;

    impl crate::OpenBrowser for NoBrowser {
        fn open<'a>(&'a self, _: &'a str) -> asya_drive_ipc::BoxFuture<'a, bool> {
            Box::pin(std::future::ready(false))
        }
    }

    fn status(phase: TreePhase, revision: u64) -> TreeStatus {
        TreeStatus {
            phase,
            revision,
            resync: None,
        }
    }

    #[test]
    fn the_engine_is_told_only_what_it_does_not_know() {
        let mut told = Told::default();
        assert!(!told.is_due(None, true));
        // A long listing: once that it goes on, and once that it ended.
        told.news = true;
        assert!(told.is_due(Some(status(TreePhase::First, 1)), false));
        told.news = true;
        assert!(!told.is_due(Some(status(TreePhase::First, 2)), false));
        assert!(told.is_due(Some(status(TreePhase::Settled, 3)), false));
        // Rounds that bring nothing raise the revision all the same.
        assert!(!told.is_due(Some(status(TreePhase::Settled, 3)), true));
        assert!(!told.is_due(Some(status(TreePhase::Settled, 4)), false));
        assert!(!told.is_due(Some(status(TreePhase::Settled, 4)), true));
        // One that brings something, in one page and in two.
        told.news = true;
        assert!(told.is_due(Some(status(TreePhase::Settled, 5)), false));
        assert!(!told.is_due(Some(status(TreePhase::Settled, 5)), true));
        told.news = true;
        assert!(told.is_due(Some(status(TreePhase::Changing, 6)), false));
        assert!(told.is_due(Some(status(TreePhase::Settled, 7)), false));
        assert!(!told.is_due(Some(status(TreePhase::Settled, 7)), true));
        // What the engine asked for is answered at the end of the round, and once.
        told.wanted = true;
        assert!(!told.is_due(Some(status(TreePhase::Settled, 8)), false));
        assert!(told.is_due(Some(status(TreePhase::Settled, 8)), true));
        assert!(!told.is_due(Some(status(TreePhase::Settled, 9)), true));
    }

    #[test]
    fn the_top_folder_listed_again_is_no_news() {
        let entry = |id: &str, kind| {
            DeltaItem::Present(asya_drive_state::RemoteEntry {
                id: ItemId::new(id).unwrap(),
                parent: (kind != ItemKind::Root).then(|| ItemId::new("ROOT").unwrap()),
                name: id.to_owned(),
                also_in: Vec::new(),
                kind,
                size: None,
                hash: None,
                etag: None,
                ctag: None,
                modified_ms: None,
            })
        };
        let page = |items| DeltaPage {
            items,
            link: asya_drive_state::PageLink::Final(
                asya_drive_state::DeltaLink::new("https://graph.example/delta").unwrap(),
            ),
        };
        let root = || entry("ROOT", ItemKind::Root);
        assert!(!has_news(&page(Vec::new())));
        assert!(!has_news(&page(vec![root()])));
        assert!(has_news(&page(vec![root(), entry("A", ItemKind::Folder)])));
    }

    /// The database was to be opened again by someone else's call, which failed: the feed shows
    /// the trouble, tries again and does not stop; nor does it forget what the provider asked for.
    #[tokio::test]
    async fn a_database_left_closed_is_shown_and_opened_again() {
        let session = crate::testing::Session::start();
        let folder = tempfile::tempdir().unwrap();
        let env = crate::Environment {
            store: session.store().await,
            browser: Arc::new(NoBrowser),
            microsoft: Arc::new(crate::MicrosoftOnline),
            state_folder: folder.path().to_owned(),
            machine: crate::Machine::new(folder.path()),
            timing: crate::Timing::default(),
        };
        let record = crate::file::tests::record(1);
        let id = record.id.clone();
        let (events, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let shared = Arc::new(Shared::new(
            env,
            crate::file::AccountFile::new(folder.path().to_owned()),
            crate::file::Stored {
                accounts: vec![record],
                ..crate::file::Stored::default()
            },
            None,
            events,
        ));
        let tree = shared.with(|state| Arc::clone(&state.live(&id).unwrap().tree));
        let runtime = Runtime::new();
        let mut feed = Feed {
            shared: Arc::clone(&shared),
            id: id.clone(),
            session: runtime.session.subscribe(),
            runtime,
            tree: Arc::clone(&tree),
            number: 1,
            failures: 0,
            asked: false,
            unanswered: HashMap::new(),
            denied: HashMap::new(),
            told: Told::default(),
        };
        assert!(matches!(feed.round().await, Next::Session));
        let drive = feed.drive().unwrap_or_else(|_| panic!("no drive"));
        tree.cursor(drive.clone()).await.unwrap();
        let throttled = Ended::Provider {
            error: ProviderError::OneDrive(asya_drive_onedrive::Error::Throttled {
                retry_after: Some(Duration::from_secs(3600)),
            }),
            whole: true,
        };
        assert!(matches!(feed.failed(throttled), Next::Wait(_)));

        tree.leave_closed().await;
        let error = tree.cursor(drive.clone()).await.unwrap_err();
        assert!(matches!(error, TreeError::NotOpen));
        assert!(matches!(feed.failed(Ended::Database(error)), Next::Wait(_)));
        assert_eq!(tree.view().problem, Some(TreeProblem::Database));
        assert!(feed.held_back().unwrap() > Duration::from_secs(3000));
        assert!(matches!(feed.round().await, Next::Session));
        tree.cursor(drive).await.unwrap();
        // Open again: the wait is what is shown again.
        assert_eq!(tree.view().problem, Some(TreeProblem::Throttled));
        assert!(tree.view().retry_at.unwrap() > crate::unix_now() + 3000);

        // Without a session and with nothing to wait for, no trouble of the database is left to
        // hide that the account is signed out; also when the database had stayed open.
        tree.view().let_go();
        let full = TreeError::Local("the disk is full".to_owned());
        feed.failed(Ended::Database(full));
        assert_eq!(tree.view().problem, Some(TreeProblem::Database));
        assert!(matches!(feed.round().await, Next::Session));
        assert_eq!(tree.view().problem, None);
        assert_eq!(tree.view().retry_at, None);
        shared.stop.cancel();
        tree.close(crate::tree::Closed::Stopping).await;
    }
}
