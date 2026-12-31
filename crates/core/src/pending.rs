//! Changes that wait before they are made, so that the user can take them back (DESIGN §4.5): the time
//! each has, what its maker says of it meanwhile, and how it ends.
//!
//! A change belongs to the bus connection that made it: for any other it does not exist. It is made when
//! its time is over, or at once when its maker says so. It is **cancelled**, and nothing is changed, when
//! its maker takes it back or leaves the bus, when its account is signed out, and when the daemon stops.
//! What waits is only in memory, so a crash cancels it too.
//!
//! What a change *does* is no matter of this module: whoever starts one gives the work, and the work
//! looks for itself whether it can still be done. The time may have been long.
//!
//! Between "take it back" and "its time is over" the first to take the change out of [`Changes`] wins,
//! under the state's lock. From then on it cannot be cancelled, and its maker is told so.
//!
//! A newer change takes the place of an older one about the same. One that is made at once does so only when
//! it was made ([`instead`]): when it is refused, what was said before still holds.
//!
//! The changes of an account are made one at a time, those that waited and those that are made at once: an older
//! one that is being made is finished before a newer one writes, so the newer one has the last word. Whoever
//! waits for that longer than a disk may take is told `Busy`, and nothing of theirs was written.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};

use asya_drive_ipc::{
    BoxFuture, DaemonError, Event,
    types::{ChangeOutcome, ChangeResult, ChangeStep},
};
use tokio::{
    sync::{Mutex, OwnedMutexGuard, watch},
    time::Instant,
};
use tracing::{debug, info};
use zbus::names::OwnedUniqueName;

use crate::{Running, new_operation_id, shared::Shared, unknown_account};

/// The most changes of one connection that wait at a time. The window has one toast.
const AT_ONCE: usize = 64;

/// What a change is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Subject {
    /// The folders an account leaves out, whole: these ids. A newer one takes the place of an older one,
    /// which is never made.
    Selection(Vec<String>),
    /// What becomes of the two versions of the conflict with this key. A newer word about the same one
    /// takes the place of the older one.
    Conflict(i64),
    /// Keeping both versions of all conflicts with these keys.
    Conflicts(BTreeSet<i64>),
    /// Always keeping these items on this computer. It takes back that they are kept no longer, or freed.
    Keeps(BTreeSet<String>),
    /// Downloading these items once.
    Fetches(BTreeSet<String>),
    /// Keeping these items no longer.
    StopsKeeping(BTreeSet<String>),
    /// Freeing the space of these items; with none of everything that is not always kept.
    Frees(BTreeSet<String>),
}

impl Subject {
    /// Whether this one, of the same connection and account, takes the place of `older`. For a subject
    /// where both are to be made this is false, and the window commits the older one.
    fn replaces(&self, older: &Self) -> bool {
        match (self, older) {
            (Self::Selection(_), Self::Selection(_)) => true,
            (Self::Conflict(new), Self::Conflict(old)) => new == old,
            // One that is about fewer would let the rest go.
            (Self::Conflicts(new), Self::Conflicts(old)) => new.is_superset(old),
            (Self::Keeps(new) | Self::StopsKeeping(new), Self::StopsKeeping(old)) => {
                new.is_superset(old)
            }
            (Self::Frees(new), Self::Frees(_)) if new.is_empty() => true,
            (Self::Keeps(new) | Self::Fetches(new) | Self::Frees(new), Self::Frees(old)) => {
                !old.is_empty() && new.is_superset(old)
            }
            _ => false,
        }
    }
}

/// Whose change it is, and what about.
#[derive(Debug, Clone)]
pub(crate) struct Change {
    pub(crate) caller: OwnedUniqueName,
    pub(crate) account: String,
    pub(crate) subject: Subject,
}

/// Why a change was not made: how its maker is told that it ended, and what a commit answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NotMade {
    pub(crate) result: ChangeResult,
    pub(crate) error: DaemonError,
}

impl From<DaemonError> for NotMade {
    fn from(error: DaemonError) -> Self {
        Self {
            result: ChangeResult::Failed,
            error,
        }
    }
}

/// The work of making a change. Nothing of it runs before the change is due.
pub(crate) type Make = BoxFuture<'static, Result<(), NotMade>>;

/// What the maker last said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wish {
    /// Its time runs.
    Runs,
    /// Its time stands still.
    Held,
    /// It is to be made now.
    Now,
}

/// How a change ended that was made or tried; `None` before.
type Ended = Option<Result<(), DaemonError>>;

/// A change that waits.
#[derive(Debug)]
struct Waiting {
    change: Change,
    wish: watch::Sender<Wish>,
    /// How many that would take its place are being made just now. It is not made while there are any.
    aside: watch::Sender<usize>,
    /// Its sender goes without a word when the change is cancelled.
    ended: watch::Receiver<Ended>,
}

/// The changes that wait, by their ids.
#[derive(Debug, Default)]
pub(crate) struct Changes(HashMap<String, Waiting>);

impl Changes {
    /// Takes out what `wanted` says, and gives whom to tell of which.
    fn take_all(&mut self, wanted: impl Fn(&Change) -> bool) -> Vec<(OwnedUniqueName, String)> {
        let taken = self.0.extract_if(|_, waiting| wanted(&waiting.change));
        taken
            .map(|(id, waiting)| (waiting.change.caller, id))
            .collect()
    }

    /// The change `id`, if `caller` made it.
    fn of(&self, caller: &OwnedUniqueName, id: &str) -> Option<&Waiting> {
        self.0
            .get(id)
            .filter(|waiting| waiting.change.caller == *caller)
    }

    /// Drops the changes of a connection that left the bus. There is nobody to tell.
    pub(crate) fn forget(&mut self, caller: &OwnedUniqueName) {
        self.take_all(|change| change.caller == *caller);
    }

    /// Takes out the changes of an account that is being signed out; the caller hands them to
    /// [`cancelled`].
    #[must_use]
    pub(crate) fn of_account(&mut self, account: &str) -> Vec<(OwnedUniqueName, String)> {
        self.take_all(|change| change.account == account)
    }

    /// The choice of folders `caller` made for `account` that waits: its id, and the folders.
    pub(crate) fn selection(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
    ) -> Option<(&str, &[String])> {
        self.0.iter().find_map(|(id, waiting)| {
            let change = &waiting.change;
            let Subject::Selection(folders) = &change.subject else {
                return None;
            };
            (change.caller == *caller && change.account == account)
                .then_some((id.as_str(), folders.as_slice()))
        })
    }
}

fn unknown_change() -> DaemonError {
    DaemonError::UnknownChange(
        "no change waits under this id: it was made already, taken back, or never was".to_owned(),
    )
}

/// Tells the maker of the change `id` how it ended.
fn tell(shared: &Shared, to: OwnedUniqueName, id: String, result: ChangeResult) {
    tell_with(shared, to, id, result, None);
}

fn tell_with(
    shared: &Shared,
    to: OwnedUniqueName,
    id: String,
    result: ChangeResult,
    details: Option<String>,
) {
    debug!(change = %id, ?result, "a change that waited ended");
    shared.emit(Event::PendingChangeFinished {
        to,
        id,
        outcome: ChangeOutcome { result, details },
    });
}

/// Tells the makers of changes that were taken out that they are cancelled.
pub(crate) fn cancelled(shared: &Shared, changes: Vec<(OwnedUniqueName, String)>) {
    for (to, id) in changes {
        tell(shared, to, id, ChangeResult::Cancelled);
    }
}

/// The changes whose place one takes that is being made at once. They are not made meanwhile, however their
/// time runs. After [`done`](Self::done) they never are; without it, as when the newer one was refused,
/// they wait on as before.
#[must_use]
pub(crate) struct Instead {
    shared: Arc<Shared>,
    account: String,
    older: Vec<String>,
}

/// Has those stand aside that wait and whose place `change` takes: for one that is made at once.
pub(crate) fn instead(shared: &Arc<Shared>, change: &Change) -> Instead {
    let older = shared.with(|state| {
        let waiting = state.changes.0.iter();
        waiting
            .filter(|(_, older)| is_replaced(change, &older.change))
            .map(|(id, older)| {
                older.aside.send_modify(|by| *by += 1);
                id.clone()
            })
            .collect()
    });
    Instead {
        shared: Arc::clone(shared),
        account: change.account.clone(),
        older,
    }
}

/// Waits until no other change of the account is being made; none is while this is held.
async fn turn(
    shared: &Shared,
    making: &Arc<Mutex<()>>,
) -> Result<OwnedMutexGuard<()>, DaemonError> {
    let turn = Arc::clone(making).lock_owned();
    tokio::time::timeout(shared.env.timing.engine_end, turn)
        .await
        .map_err(|_| {
            DaemonError::Busy(
                "another change to the account is still being made; try again in a moment"
                    .to_owned(),
            )
        })
}

impl Instead {
    /// Waits until an older one that is being made already is made. To be held from before the newer one is
    /// made until after [`done`](Self::done).
    ///
    /// # Errors
    ///
    /// When the account is gone, or the other one takes too long. The newer one is not to be made then.
    pub(crate) async fn turn(&self) -> Result<OwnedMutexGuard<()>, DaemonError> {
        let sync = self.shared.with(|state| {
            let live = state.live(&self.account);
            live.map(|live| Arc::clone(&live.sync))
        });
        let sync = sync.ok_or_else(unknown_account)?;
        turn(&self.shared, &sync.making).await
    }

    /// The newer one is made: cancels the older ones.
    pub(crate) fn done(mut self) {
        let older = std::mem::take(&mut self.older);
        let taken = self.shared.with(|state| {
            let changes = &mut state.changes.0;
            let mut taken = Vec::with_capacity(older.len());
            for id in older {
                if let Some(waiting) = changes.remove(&id) {
                    taken.push((waiting.change.caller, id));
                }
            }
            taken
        });
        cancelled(&self.shared, taken);
    }
}

impl Drop for Instead {
    fn drop(&mut self) {
        self.shared.with(|state| {
            for id in &self.older {
                if let Some(older) = state.changes.0.get(id) {
                    older.aside.send_modify(|by| *by -= 1);
                }
            }
        });
    }
}

fn is_replaced(change: &Change, older: &Change) -> bool {
    older.caller == change.caller
        && older.account == change.account
        && change.subject.replaces(&older.subject)
}

/// Has `make` run after `grace`, unless `change` is taken back; returns its id. Of an older one whose
/// place it takes nothing is made.
///
/// # Errors
///
/// When the account is gone or being signed out, the daemon stops, or too many wait. The older one waits on
/// then.
pub(crate) fn start(
    shared: &Arc<Shared>,
    change: Change,
    grace: Duration,
    make: Make,
) -> Result<String, DaemonError> {
    let id = new_operation_id()?;
    let (wish, wishes) = watch::channel(Wish::Runs);
    let (aside, stands_aside) = watch::channel(0);
    let (ends, ended) = watch::channel(None);
    let (older, sync) = shared.with(|state| {
        // Under the lock: a sign-out and a stop take out what is here, and miss nothing.
        let live = state.visible(&change.account).ok_or_else(unknown_account)?;
        if live.signing_out {
            return Err(DaemonError::Busy(
                "the account is being signed out".to_owned(),
            ));
        }
        let sync = Arc::clone(&live.sync);
        let changes = &mut state.changes;
        // Before anything is taken out: a refusal leaves all as it was.
        let beside = changes.0.values().filter(|waiting| {
            waiting.change.caller == change.caller && !is_replaced(&change, &waiting.change)
        });
        if beside.count() >= AT_ONCE {
            return Err(DaemonError::Busy(
                "too many changes wait already; try again in a moment".to_owned(),
            ));
        }
        let older = changes.take_all(|older| is_replaced(&change, older));
        let waiting = Waiting {
            change,
            wish,
            aside,
            ended,
        };
        changes.0.insert(id.clone(), waiting);
        Ok((older, sync))
    })?;
    cancelled(shared, older);
    shared.spawn(run(
        Arc::clone(shared),
        id.clone(),
        grace,
        (wishes, stands_aside),
        Arc::clone(&sync.making),
        ends,
        make,
    ));
    Ok(id)
}

async fn run(
    shared: Arc<Shared>,
    id: String,
    grace: Duration,
    (mut wishes, mut aside): (watch::Receiver<Wish>, watch::Receiver<usize>),
    making: Arc<Mutex<()>>,
    ends: watch::Sender<Ended>,
    make: Make,
) {
    let limit = Instant::now() + shared.env.timing.undo_hold;
    let mut left = grace;
    let (waiting, turn) = loop {
        let turn = tokio::select! {
            // Stopping goes first when both hold.
            biased;
            () = shared.stop.cancelled() => None,
            turn = async {
                if !due(left, limit, &mut wishes).await {
                    return None;
                }
                // An error when it was taken out: it is not found then.
                let _ = aside.wait_for(|by| *by == 0).await;
                Some(turn(&shared, &making).await)
            } => turn,
        };
        // It ran out, should this begin anew.
        left = Duration::ZERO;
        let taken = shared.with(|state| {
            let changes = &mut state.changes.0;
            let waiting = changes.get(&id)?;
            // While it waited for the others: a newer one may have come, or its maker holds it.
            let is_held = *waiting.wish.borrow() == Wish::Held && Instant::now() < limit;
            if turn.is_some() && (is_held || *waiting.aside.borrow() > 0) {
                return Some(None);
            }
            Some(changes.remove(&id))
        });
        match taken {
            // Who took it out has told its maker.
            None => return,
            Some(None) => {}
            Some(Some(waiting)) => break (waiting, turn),
        }
    };
    let to = waiting.change.caller;
    let result = match turn {
        None => {
            tell(&shared, to, id, ChangeResult::Cancelled);
            return;
        }
        Some(Ok(_turn)) => make.await,
        Some(Err(error)) => Err(error.into()),
    };
    match &result {
        Ok(()) => tell(&shared, to, id, ChangeResult::Applied),
        Err(NotMade { result, error }) => {
            info!(change = %id, %error, "a change that waited could not be made");
            let details = Some(error.to_string());
            tell_with(&shared, to, id, *result, details);
        }
    }
    ends.send_replace(Some(result.map_err(|not_made| not_made.error)));
}

/// Waits until the change is to be made: when `grace` has run, without the time it stood still, at
/// `limit` at the latest. False when it was taken out meanwhile.
async fn due(grace: Duration, limit: Instant, wishes: &mut watch::Receiver<Wish>) -> bool {
    let mut left = grace;
    loop {
        let wish = *wishes.borrow_and_update();
        let since = Instant::now();
        let end = match wish {
            Wish::Now => return true,
            Wish::Runs => (since + left).min(limit),
            Wish::Held => limit,
        };
        tokio::select! {
            () = tokio::time::sleep_until(end) => return true,
            // The sender goes with the change.
            changed = wishes.changed() => if changed.is_err() {
                return false;
            },
        }
        if wish == Wish::Runs {
            left = left.saturating_sub(since.elapsed());
        }
    }
}

impl Running {
    /// What `caller` says of the change `id`. A commit waits until the change is made.
    pub(crate) async fn pending_change(
        &self,
        caller: &OwnedUniqueName,
        id: &str,
        step: ChangeStep,
    ) -> Result<(), DaemonError> {
        let wish = match step {
            ChangeStep::Hold => Wish::Held,
            ChangeStep::Release => Wish::Runs,
            ChangeStep::Commit => Wish::Now,
            ChangeStep::Cancel => {
                let is_there = self.shared.with(|state| {
                    let changes = &mut state.changes;
                    changes.of(caller, id).is_some() && changes.0.remove(id).is_some()
                });
                if !is_there {
                    return Err(unknown_change());
                }
                tell(
                    &self.shared,
                    caller.clone(),
                    id.to_owned(),
                    ChangeResult::Cancelled,
                );
                return Ok(());
            }
        };
        let mut ended = self
            .shared
            .with(|state| {
                let waiting = state.changes.of(caller, id)?;
                waiting.wish.send_if_modified(|now| {
                    // What was committed stays so.
                    let is_new = *now != Wish::Now && *now != wish;
                    if is_new {
                        *now = wish;
                    }
                    is_new
                });
                Some(waiting.ended.clone())
            })
            .ok_or_else(unknown_change)?;
        if wish != Wish::Now {
            return Ok(());
        }
        // Without a word it was cancelled after all.
        let result = match ended.wait_for(Option::is_some).await {
            Ok(result) => result.clone(),
            Err(_) => None,
        };
        result.unwrap_or_else(|| Err(unknown_change()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::{
        path::Path,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use tokio::sync::mpsc;

    use super::*;
    use crate::testing::Session;
    use crate::{Timing, file::tests::record, shared::Account};

    #[test]
    fn a_newer_word_about_the_same_files_replaces_the_older_one() {
        let of = |ids: &[&str]| {
            ids.iter()
                .map(|id| (*id).to_owned())
                .collect::<BTreeSet<_>>()
        };
        let (few, many) = (of(&["A"]), of(&["A", "B"]));
        let keeps = Subject::Keeps(many.clone());
        assert!(keeps.replaces(&Subject::StopsKeeping(few.clone())));
        assert!(keeps.replaces(&Subject::Frees(few.clone())));
        assert!(!Subject::Keeps(few.clone()).replaces(&Subject::Frees(many.clone())));
        // What is not named but is always kept is no part of "everything", and is still freed.
        let everything = Subject::Frees(BTreeSet::new());
        assert!(!keeps.replaces(&everything));
        assert!(everything.replaces(&Subject::Frees(many.clone())));
        assert!(!Subject::Frees(many.clone()).replaces(&everything));
        assert!(Subject::Fetches(many.clone()).replaces(&Subject::Frees(few.clone())));
        // Taking back that something is kept says nothing of freeing it.
        assert!(!Subject::StopsKeeping(many).replaces(&Subject::Frees(few)));
    }

    /// Long enough that no test ever sees it end.
    const LONG: Duration = Duration::from_secs(600);

    fn caller(n: u32) -> OwnedUniqueName {
        OwnedUniqueName::try_from(format!(":1.{n}")).unwrap()
    }

    /// A core with two accounts, whose changes are held for `hold` at the most.
    async fn core(session: &Session, folder: &Path, hold: Duration) -> Running {
        let timing = Timing {
            undo_hold: hold,
            ..Timing::default()
        };
        core_with(session, folder, &timing).await
    }

    async fn core_with(session: &Session, folder: &Path, timing: &Timing) -> Running {
        core_and_events(session, folder, timing).await.0
    }

    /// The same, with the events it sends.
    async fn core_and_events(
        session: &Session,
        folder: &Path,
        timing: &Timing,
    ) -> (Running, mpsc::UnboundedReceiver<Event>) {
        let machine = crate::Machine::new(folder);
        let shared = crate::databases::tests::shared_with_events(session, folder, machine, timing);
        let (shared, events) = shared.await;
        shared.with(|state| {
            state.accounts.push(Account::new(record(1)));
            state.accounts.push(Account::new(record(2)));
        });
        (Running { shared }, events)
    }

    /// How the changes ended whose maker was told of it by now, in that order.
    fn ends(events: &mut mpsc::UnboundedReceiver<Event>) -> Vec<(String, ChangeOutcome)> {
        let mut ends = Vec::new();
        while let Ok(event) = events.try_recv() {
            if let Event::PendingChangeFinished { id, outcome, .. } = event {
                ends.push((id, outcome));
            }
        }
        ends
    }

    fn selection(caller: &OwnedUniqueName, account: u8, folder: &str) -> Change {
        Change {
            caller: caller.clone(),
            account: record(account).id,
            subject: Subject::Selection(vec![folder.to_owned()]),
        }
    }

    /// Work that counts how often it was done.
    fn counting(made: &Arc<AtomicUsize>) -> Make {
        let made = Arc::clone(made);
        Box::pin(async move {
            made.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })
    }

    /// Waits until the change `id` does not wait any more.
    async fn ended(running: &Running, id: &str) {
        tokio::time::timeout(Duration::from_secs(20), async {
            while running
                .shared
                .with(|state| state.changes.0.contains_key(id))
            {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap();
    }

    fn is_unknown(result: &Result<(), DaemonError>) -> bool {
        matches!(result, Err(DaemonError::UnknownChange(_)))
    }

    #[tokio::test]
    async fn a_change_is_made_when_its_time_is_over_and_never_before() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let made = Arc::new(AtomicUsize::new(0));
        let me = caller(1);
        let began = Instant::now();
        let grace = Duration::from_millis(200);
        let id = start(
            &running.shared,
            selection(&me, 1, "A"),
            grace,
            counting(&made),
        )
        .unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 0);
        ended(&running, &id).await;
        assert!(began.elapsed() >= grace);
        running.shared.join(Duration::from_secs(20)).await;
        assert_eq!(made.load(Ordering::SeqCst), 1);
        let late = running.pending_change(&me, &id, ChangeStep::Cancel).await;
        assert!(is_unknown(&late), "{late:?}");
    }

    #[tokio::test]
    async fn what_is_taken_back_is_never_made() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let made = Arc::new(AtomicUsize::new(0));
        let me = caller(1);
        let id = start(
            &running.shared,
            selection(&me, 1, "A"),
            LONG,
            counting(&made),
        )
        .unwrap();
        // Another connection neither sees it nor can do anything with it.
        for step in [
            ChangeStep::Hold,
            ChangeStep::Release,
            ChangeStep::Commit,
            ChangeStep::Cancel,
        ] {
            let other = running.pending_change(&caller(2), &id, step).await;
            assert!(is_unknown(&other), "{step:?}: {other:?}");
        }
        running
            .pending_change(&me, &id, ChangeStep::Cancel)
            .await
            .unwrap();
        // The task of a change that was taken out ends by itself.
        running.shared.join(Duration::from_secs(20)).await;
        assert_eq!(made.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn a_held_change_waits_until_it_is_let_go_or_the_limit_is_there() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let limit = Duration::from_millis(500);
        let running = core(&session, folder.path(), limit).await;
        let made = Arc::new(AtomicUsize::new(0));
        let me = caller(1);
        let began = Instant::now();
        let id = start(
            &running.shared,
            selection(&me, 1, "A"),
            LONG,
            counting(&made),
        )
        .unwrap();
        // It may be over already on a computer that is very busy.
        let _ = running.pending_change(&me, &id, ChangeStep::Hold).await;
        ended(&running, &id).await;
        assert!(began.elapsed() >= limit);

        let running = core(&session, folder.path(), LONG).await;
        let id = start(
            &running.shared,
            selection(&me, 1, "A"),
            LONG,
            counting(&made),
        )
        .unwrap();
        for step in [ChangeStep::Hold, ChangeStep::Release] {
            running.pending_change(&me, &id, step).await.unwrap();
            let waits = running.shared.with(|state| {
                let waiting = state.changes.selection(&me, &record(1).id);
                waiting.map(|(id, folders)| (id.to_owned(), folders.to_vec()))
            });
            assert_eq!(waits, Some((id.clone(), vec!["A".to_owned()])), "{step:?}");
        }
        running
            .pending_change(&me, &id, ChangeStep::Commit)
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_commit_answers_when_the_change_is_made_or_with_why_it_is_not() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let made = Arc::new(AtomicUsize::new(0));
        let me = caller(1);
        let id = start(
            &running.shared,
            selection(&me, 1, "A"),
            LONG,
            counting(&made),
        )
        .unwrap();
        running
            .pending_change(&me, &id, ChangeStep::Commit)
            .await
            .unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 1);

        let fails: Make = Box::pin(async { Err(DaemonError::Failed("no".to_owned()).into()) });
        let id = start(&running.shared, selection(&me, 1, "A"), LONG, fails).unwrap();
        let failed = running.pending_change(&me, &id, ChangeStep::Commit).await;
        assert_eq!(failed, Err(DaemonError::Failed("no".to_owned())));
    }

    /// The window that commits, and holds before the change is made: the commit stands.
    #[tokio::test]
    async fn what_was_committed_cannot_be_held() {
        let (wish, mut wishes) = watch::channel(Wish::Now);
        let limit = Instant::now() + LONG;
        assert!(due(LONG, limit, &mut wishes).await);
        drop(wish);
        let (wish, mut wishes) = watch::channel(Wish::Runs);
        drop(wish);
        assert!(!due(LONG, limit, &mut wishes).await);
    }

    /// Only the time that runs counts. The clock is the test's own.
    #[tokio::test(start_paused = true)]
    async fn the_time_goes_on_from_where_it_stood_still() {
        let (wish, mut wishes) = watch::channel(Wish::Runs);
        let began = Instant::now();
        let grace = Duration::from_secs(8);
        let waits = tokio::spawn(async move { due(grace, began + LONG, &mut wishes).await });
        tokio::time::sleep(Duration::from_secs(3)).await;
        wish.send_replace(Wish::Held);
        tokio::time::sleep(Duration::from_secs(20)).await;
        assert!(!waits.is_finished());
        wish.send_replace(Wish::Runs);
        assert!(waits.await.unwrap());
        // The whole grace period and the time it stood still.
        let took = began.elapsed();
        assert!(took >= Duration::from_secs(28), "{took:?}");
        assert!(took < Duration::from_secs(29), "{took:?}");
        drop(wish);
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_held_longer_than_the_limit() {
        let (wish, mut wishes) = watch::channel(Wish::Held);
        let began = Instant::now();
        let limit = Duration::from_secs(60);
        assert!(due(Duration::from_secs(8), began + limit, &mut wishes).await);
        assert!(began.elapsed() >= limit);
        drop(wish);
    }

    #[tokio::test]
    async fn a_newer_choice_takes_the_place_of_the_same_callers_older_one() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let older = Arc::new(AtomicUsize::new(0));
        let me = caller(1);
        let (shared, account) = (&running.shared, record(1).id);
        let first = start(shared, selection(&me, 1, "A"), LONG, counting(&older)).unwrap();
        // Another account's, and another connection's, stay.
        let others = [
            start(shared, selection(&me, 2, "B"), LONG, counting(&older)).unwrap(),
            start(
                shared,
                selection(&caller(2), 1, "C"),
                LONG,
                counting(&older),
            )
            .unwrap(),
        ];
        let second = start(shared, selection(&me, 1, "D"), LONG, counting(&older)).unwrap();
        shared.with(|state| {
            assert!(!state.changes.0.contains_key(&first));
            assert!(others.iter().all(|id| state.changes.0.contains_key(id)));
            let now = state.changes.selection(&me, &account);
            assert_eq!(now, Some((second.as_str(), ["D".to_owned()].as_slice())));
        });
        // One made at once does the same, once it is made. When it is refused the older one stays.
        drop(instead(shared, &selection(&me, 1, "E")));
        shared.with(|state| {
            let now = state.changes.selection(&me, &account);
            assert_eq!(now, Some((second.as_str(), ["D".to_owned()].as_slice())));
        });
        instead(shared, &selection(&me, 1, "E")).done();
        shared.with(|state| {
            assert_eq!(state.changes.selection(&me, &account), None);
            assert_eq!(state.changes.0.len(), 2);
        });
        assert_eq!(older.load(Ordering::SeqCst), 0);
    }

    /// Made while the newer one is being made, the older one would have the last word.
    #[tokio::test]
    async fn an_older_change_is_not_made_while_the_newer_one_is() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let shared = &running.shared;
        let me = caller(1);
        for is_refused in [true, false] {
            let made = Arc::new(AtomicUsize::new(0));
            let older = selection(&me, 1, "A");
            let id = start(shared, older, LONG, counting(&made)).unwrap();
            let newer = instead(shared, &selection(&me, 1, "B"));
            let mut commit = std::pin::pin!(running.pending_change(&me, &id, ChangeStep::Commit));
            let early = tokio::time::timeout(Duration::from_millis(50), &mut commit).await;
            assert!(early.is_err(), "{early:?}");
            assert_eq!(made.load(Ordering::SeqCst), 0);
            if is_refused {
                drop(newer);
                commit.await.unwrap();
            } else {
                newer.done();
                assert!(is_unknown(&commit.await));
            }
            assert_eq!(made.load(Ordering::SeqCst), usize::from(is_refused));
        }
        shared.join(Duration::from_secs(20)).await;
    }

    /// Work that says when it begins, and does not end before it is let go; then it writes "older".
    fn hanging(
        written: &Arc<std::sync::Mutex<Vec<&'static str>>>,
    ) -> (
        Make,
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (begins, begun) = tokio::sync::oneshot::channel();
        let (go, wait) = tokio::sync::oneshot::channel::<()>();
        let written = Arc::clone(written);
        let make: Make = Box::pin(async move {
            begins.send(()).unwrap();
            wait.await.unwrap();
            written.lock().unwrap().push("older");
            Ok(())
        });
        (make, begun, go)
    }

    /// It is not among those that wait any more, so nothing can set it aside.
    #[tokio::test]
    async fn a_newer_change_has_the_last_word_also_after_one_that_is_being_made() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let shared = &running.shared;
        let me = caller(1);
        let written = Arc::default();
        let (older, begun, go) = hanging(&written);
        start(shared, selection(&me, 1, "A"), Duration::ZERO, older).unwrap();
        begun.await.unwrap();

        // Another account's does not wait for it.
        let beside = instead(shared, &selection(&me, 2, "B"));
        drop(beside.turn().await.unwrap());
        let newer = instead(shared, &selection(&me, 1, "B"));
        let turn = {
            let mut turn = std::pin::pin!(newer.turn());
            let early = tokio::time::timeout(Duration::from_millis(50), &mut turn).await;
            assert!(early.is_err());
            go.send(()).unwrap();
            turn.await.unwrap()
        };
        written.lock().unwrap().push("newer");
        newer.done();
        drop(turn);
        shared.join(Duration::from_secs(20)).await;
        assert_eq!(*written.lock().unwrap(), ["older", "newer"]);
    }

    #[tokio::test]
    async fn nobody_waits_without_end_for_a_change_that_hangs() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let timing = Timing {
            engine_end: Duration::from_millis(50),
            undo_hold: LONG,
            ..Timing::default()
        };
        let (running, mut events) = core_and_events(&session, folder.path(), &timing).await;
        let shared = &running.shared;
        let me = caller(1);
        let written = Arc::default();
        let (older, begun, go) = hanging(&written);
        let hangs = start(shared, selection(&me, 1, "A"), Duration::ZERO, older).unwrap();
        begun.await.unwrap();
        // One that is made at once, and one that waited.
        let turn = instead(shared, &selection(&me, 1, "B")).turn().await;
        assert!(matches!(turn, Err(DaemonError::Busy(_))), "{turn:?}");
        let made = Arc::new(AtomicUsize::new(0));
        let id = start(shared, selection(&me, 1, "C"), LONG, counting(&made)).unwrap();
        let busy = running.pending_change(&me, &id, ChangeStep::Commit).await;
        assert!(matches!(busy, Err(DaemonError::Busy(_))), "{busy:?}");
        // Its maker is told that it failed, and why, while the other one still hangs.
        let told = ends(&mut events);
        assert_eq!(told.len(), 1, "{told:?}");
        let (failed, outcome) = &told[0];
        assert_eq!((failed, outcome.result), (&id, ChangeResult::Failed));
        assert!(outcome.details.is_some(), "{outcome:?}");
        go.send(()).unwrap();
        shared.join(Duration::from_secs(20)).await;
        assert_eq!(*written.lock().unwrap(), ["older"]);
        assert_eq!(made.load(Ordering::SeqCst), 0);
        let told = ends(&mut events);
        assert_eq!(told.len(), 1, "{told:?}");
        assert_eq!(
            (&told[0].0, told[0].1.result),
            (&hangs, ChangeResult::Applied)
        );
    }

    #[tokio::test]
    async fn what_stands_aside_is_cancelled_when_the_daemon_stops() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let shared = &running.shared;
        let made = Arc::new(AtomicUsize::new(0));
        let change = selection(&caller(1), 1, "A");
        let id = start(shared, change.clone(), LONG, counting(&made)).unwrap();
        let newer = instead(shared, &change);
        let me = caller(1);
        let (committed, ()) = tokio::join!(
            running.pending_change(&me, &id, ChangeStep::Commit),
            async {
                tokio::time::sleep(Duration::from_millis(50)).await;
                shared.stop.cancel();
            }
        );
        assert!(is_unknown(&committed), "{committed:?}");
        // The newer one fails for the same reason, and the older one is not made instead.
        drop(newer);
        shared.join(Duration::from_secs(20)).await;
        assert_eq!(made.load(Ordering::SeqCst), 0);
        assert!(shared.with(|state| state.changes.0.is_empty()));
    }

    #[tokio::test]
    async fn what_is_held_while_it_stands_aside_waits_on() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let shared = &running.shared;
        let made = Arc::new(AtomicUsize::new(0));
        let me = caller(1);
        let grace = Duration::from_millis(20);
        // Nothing runs before the first wait of this test, so its time is not over yet.
        let id = start(shared, selection(&me, 1, "A"), grace, counting(&made)).unwrap();
        let newer = instead(shared, &selection(&me, 1, "B"));
        tokio::time::sleep(Duration::from_millis(100)).await;
        running
            .pending_change(&me, &id, ChangeStep::Hold)
            .await
            .unwrap();
        drop(newer);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(made.load(Ordering::SeqCst), 0);
        running
            .pending_change(&me, &id, ChangeStep::Commit)
            .await
            .unwrap();
        assert_eq!(made.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_change_that_is_one_too_many_cancels_nothing() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let shared = &running.shared;
        let made = Arc::new(AtomicUsize::new(0));
        let me = caller(1);
        let about = |conflict: usize| Change {
            caller: me.clone(),
            account: record(1).id,
            subject: Subject::Conflict(i64::try_from(conflict).unwrap()),
        };
        let waiting: Vec<String> = (0..AT_ONCE)
            .map(|one| start(shared, about(one), LONG, counting(&made)).unwrap())
            .collect();
        let refused = start(shared, about(AT_ONCE), LONG, counting(&made));
        assert!(matches!(refused, Err(DaemonError::Busy(_))), "{refused:?}");
        let is_there = |id: &String| shared.with(|state| state.changes.0.contains_key(id));
        assert!(waiting.iter().all(is_there));
        // One that takes the place of another is none more.
        start(shared, about(0), LONG, counting(&made)).unwrap();
        assert!(!is_there(&waiting[0]));
        assert!(waiting[1..].iter().all(is_there));
        assert_eq!(made.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_word_about_a_conflict_takes_the_place_of_one_about_the_same() {
        let (one, other) = (Subject::Conflict(1), Subject::Conflict(2));
        assert!(one.replaces(&one));
        assert!(!one.replaces(&other));
        let of = |keys: &[i64]| Subject::Conflicts(keys.iter().copied().collect());
        let (few, all) = (of(&[1, 5]), of(&[1, 2, 5]));
        assert!(!of(&[2, 7]).replaces(&few));
        assert!(all.replaces(&few));
        assert!(!few.replaces(&all));
        let folders = Subject::Selection(Vec::new());
        for conflict in [&one, &few] {
            assert!(!folders.replaces(conflict) && !conflict.replaces(&folders));
        }
        assert!(!all.replaces(&one) && !one.replaces(&all));
    }

    #[tokio::test]
    async fn nothing_waits_for_who_left_nor_for_an_account_that_goes() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let made = Arc::new(AtomicUsize::new(0));
        let (me, other) = (caller(1), caller(2));
        let shared = &running.shared;
        let mut last = String::new();
        for (of, account) in [(&me, 1), (&me, 2), (&other, 1), (&other, 2)] {
            last = start(shared, selection(of, account, "A"), LONG, counting(&made)).unwrap();
        }
        shared.with(|state| {
            state.changes.forget(&me);
            let gone = state.changes.of_account(&record(1).id);
            assert_eq!(gone.len(), 1);
            assert_eq!(gone[0].0, other);
            assert_eq!(state.changes.0.len(), 1);
            state.live_mut(&record(1).id).unwrap().signing_out = true;
        });
        let refused = start(shared, selection(&me, 1, "A"), LONG, counting(&made));
        assert!(matches!(refused, Err(DaemonError::Busy(_))), "{refused:?}");
        let refused = start(shared, selection(&me, 3, "A"), LONG, counting(&made));
        assert!(
            matches!(refused, Err(DaemonError::UnknownAccount(_))),
            "{refused:?}"
        );
        // The one that stayed.
        running
            .pending_change(&other, &last, ChangeStep::Commit)
            .await
            .unwrap();
        shared.join(Duration::from_secs(20)).await;
        assert_eq!(made.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_daemon_that_stops_makes_nothing_of_what_waits() {
        let session = Session::start();
        let folder = tempfile::tempdir().unwrap();
        let running = core(&session, folder.path(), LONG).await;
        let made = Arc::new(AtomicUsize::new(0));
        let change = selection(&caller(1), 1, "A");
        start(&running.shared, change, LONG, counting(&made)).unwrap();
        running.shared.stop.cancel();
        running.shared.join(Duration::from_secs(20)).await;
        assert_eq!(made.load(Ordering::SeqCst), 0);
        assert!(running.shared.with(|state| state.changes.0.is_empty()));
    }
}
