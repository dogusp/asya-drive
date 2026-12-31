//! Files that changed in two places and of which both versions are here (DESIGN §10): the list of them, how
//! many there are, and what the user wants of them.
//!
//! The engine finds them, writes them into the state database and does what the user wants
//! (ARCHITECTURE §6, "Conflicts"). What this module does is to write that down: so it works while the account is
//! paused or signed out as well, and is done once it syncs again, also after a restart.
//!
//! **Nothing is done for a state the user did not see.** Keeping one version names the generation that was
//! shown. It is compared when the user says so, once more when the seconds in which they can take it back
//! are over, and by the engine right before it touches a file. Keeping both touches no file, so there
//! only the conflict itself is looked for; of many at once the caller names each it has shown. A conflict
//! whose files are not found is counted and not shown, so it is not marked with the others either. A conflict's key is good for one folder in one state database: a
//! decision that waited while either was exchanged is not made.

use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use asya_drive_engine::{
    self as engine, Conflict as Pair, ConflictError, ConflictPage as Pairs, Database, KeepAnswer,
};
use asya_drive_ipc::{
    DaemonError, Event,
    types::{
        ChangeResult, Conflict, ConflictAnswer, ConflictPage, ConflictResult, ConflictTrouble,
        ConflictVersion, KeptVersion, SelectionResult,
    },
};
use asya_drive_log::chain;
use asya_drive_state::{
    ConflictCount, ConflictKey, ConflictNote, ConflictRecord, Decided, DriveId, DriveKey,
    Error as StateError, Keep, Reader, RootKey, SyncRoot,
};
use tokio::task::JoinError;
use tracing::{debug, info};
use zbus::names::OwnedUniqueName;

use super::{
    activity::parts,
    reach::Looks,
    record::{FolderRecord, FolderState},
    selection,
    setup::{blocking, failed, no_answer, no_folder},
};
use crate::{
    Running,
    pending::{self, Change, NotMade, Subject},
    shared::{Entry, Live, Shared},
    tree::TreeError,
};

/// How many pages of the engine's are read for one of ours, when the user has reviewed most of them.
const ROUNDS: usize = 20;

/// How many conflicts are read from the database at a time.
const PAGE: usize = 500;

/// What the user wants.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Wanted {
    /// Only this version of a conflict that was shown as `generation`.
    Keep {
        conflict: ConflictKey,
        generation: String,
        keep: Keep,
    },
    /// Both versions of this one.
    Review(ConflictKey),
    /// Both, of all of these.
    ReviewAll(BTreeSet<ConflictKey>),
}

impl Wanted {
    fn subject(&self) -> Subject {
        match self {
            Self::Keep { conflict, .. } | Self::Review(conflict) => {
                Subject::Conflict(conflict.get())
            }
            Self::ReviewAll(all) => {
                Subject::Conflicts(all.iter().map(|conflict| conflict.get()).collect())
            }
        }
    }
}

/// What a decision was made about, besides the conflict's key, which means something else in another one.
#[derive(Debug, Clone)]
struct Binding {
    drive: DriveId,
    folder: FolderRecord,
    database_id: Option<String>,
}

/// Why nothing was done.
#[derive(Debug, PartialEq, Eq)]
enum NotDone {
    /// The answer says it.
    Refused(ConflictResult),
    Failed(DaemonError),
}

impl From<DaemonError> for NotDone {
    fn from(error: DaemonError) -> Self {
        Self::Failed(error)
    }
}

impl From<NotDone> for NotMade {
    fn from(why: NotDone) -> Self {
        let result = match why {
            NotDone::Failed(error) => return error.into(),
            NotDone::Refused(result) => result,
        };
        let (end, text) = match result {
            ConflictResult::Changed => (
                ChangeResult::Changed,
                "the file changed since it was listed",
            ),
            ConflictResult::NotOffered => (
                ChangeResult::NotOffered,
                "the account only downloads now, so nothing may change on the drive",
            ),
            ConflictResult::UnderWay => (
                ChangeResult::UnderWay,
                "the version that was chosen before is being kept already",
            ),
            ConflictResult::FolderProblem => {
                (ChangeResult::Failed, "the sync folder has a problem")
            }
            ConflictResult::SafetyStop => {
                (ChangeResult::Failed, "a safety stop waits for its answer")
            }
            ConflictResult::SettingUp => (
                ChangeResult::Failed,
                "the sync folder has to be set up first",
            ),
            ConflictResult::DriveReplaced => (
                ChangeResult::Failed,
                "another drive is in the place of the account's",
            ),
            ConflictResult::Applied | ConflictResult::Waiting | ConflictResult::Unknown => (
                ChangeResult::Failed,
                "nothing can be decided about conflicts now",
            ),
        };
        Self {
            result: end,
            error: DaemonError::Failed(text.to_owned()),
        }
    }
}

/// An error of the state database while it was read.
fn unread(error: StateError) -> DaemonError {
    let error = match error {
        // The engine may be writing, which holds up a reader on some disks.
        StateError::Unavailable { .. } => TreeError::Busy,
        error => TreeError::State(error),
    };
    error.reply()
}

fn unwritten(error: StateError) -> DaemonError {
    TreeError::State(error).reply()
}

/// What the engine could not do.
fn trouble(error: ConflictError) -> NotDone {
    match error {
        ConflictError::Folder(problem) => {
            debug!(?problem, "cannot look at conflicts in the sync folder");
            NotDone::Refused(ConflictResult::FolderProblem)
        }
        ConflictError::State(error) => NotDone::Failed(unread(error)),
        error => NotDone::Failed(failed(&error)),
    }
}

fn wire_key(key: ConflictKey) -> u64 {
    // The database counts from 1.
    u64::try_from(key.get()).unwrap_or_default()
}

/// The key of the conflict a call names. The interface lets only those through that can be one; any other
/// is the greatest there is, which no conflict has.
fn key(id: u64) -> ConflictKey {
    ConflictKey::new(i64::try_from(id).unwrap_or(i64::MAX))
}

const fn kept(keep: Keep) -> KeptVersion {
    match keep {
        Keep::Drive => KeptVersion::Remote,
        Keep::Here => KeptVersion::Local,
    }
}

/// `pair` as the interface shows it, of a folder that syncs both ways or only downloads.
fn shown(pair: Pair, two_way: bool) -> Conflict {
    let version = |version: engine::ConflictVersion| {
        let (folder, name) = parts(&version.path);
        ConflictVersion {
            folder,
            name,
            size: version.size,
            modified_at: version.modified,
        }
    };
    // As the engine has it: what is on the drive changes only when changes go there.
    let mut offers = Vec::new();
    if two_way || !pair.uploaded {
        offers.push(KeptVersion::Remote);
    }
    if two_way {
        offers.push(KeptVersion::Local);
    }
    Conflict {
        id: wire_key(pair.key),
        generation: pair.generation,
        remote: version(pair.remote),
        local: version(pair.local),
        uploaded: pair.uploaded,
        happened_at: pair.happened,
        offers,
        under_way: pair.under_way.map(kept),
        trouble: pair.note.map(|note| match note {
            ConflictNote::Changed => ConflictTrouble::Changed,
            ConflictNote::TrashRefused => ConflictTrouble::TrashRefused,
        }),
    }
}

/// Up to `limit` conflicts that are not reviewed, before the one `before`, from pages as `read` gives them.
fn unreviewed(
    mut before: Option<ConflictKey>,
    limit: usize,
    mut read: impl FnMut(Option<ConflictKey>, usize) -> Result<Pairs, ConflictError>,
) -> Result<Pairs, ConflictError> {
    let mut found = Vec::new();
    for _ in 0..ROUNDS {
        let page = read(before, limit.saturating_sub(found.len()))?;
        found.extend(page.conflicts.into_iter().filter(|pair| !pair.reviewed));
        before = page.next;
        if before.is_none() || found.len() >= limit {
            break;
        }
    }
    Ok(Pairs {
        conflicts: found,
        next: before,
    })
}

/// How many conflicts are not reviewed among those before `before`, down to `next` and with it: what a page
/// between the two is about, also those whose files were not found.
fn unreviewed_between(
    mut before: Option<ConflictKey>,
    next: Option<ConflictKey>,
    read: impl Fn(Option<ConflictKey>) -> Result<Vec<ConflictRecord>, StateError>,
) -> Result<usize, StateError> {
    let mut count = 0;
    loop {
        let records = read(before)?;
        let is_last = records.len() < PAGE;
        for record in records {
            if next.is_some_and(|next| record.key < next) {
                return Ok(count);
            }
            before = Some(record.key);
            count += usize::from(!record.reviewed);
        }
        if is_last {
            return Ok(count);
        }
    }
}

/// Whether a review of many is about `record`: not when it is reviewed, nor when a single version is on its
/// way to be kept. What the user said of that stands.
const fn is_open(record: &ConflictRecord) -> bool {
    record.order.is_none() && !record.reviewed
}

/// Those of `named` that a review of them is about, the newest first, and whether they are all that wait for
/// the user up to the newest that is named.
fn open_among(
    named: &BTreeSet<ConflictKey>,
    read: impl Fn(Option<ConflictKey>) -> Result<Vec<ConflictRecord>, StateError>,
) -> Result<(Vec<ConflictKey>, bool), StateError> {
    let (mut open, mut is_all) = (Vec::new(), true);
    let Some(newest) = named.last() else {
        return Ok((open, false));
    };
    let mut before = newest.get().checked_add(1).map(ConflictKey::new);
    loop {
        let records = read(before)?;
        let is_last = records.len() < PAGE;
        for record in records {
            before = Some(record.key);
            if is_open(&record) && named.contains(&record.key) {
                open.push(record.key);
            } else if !record.reviewed {
                is_all = false;
            }
        }
        if is_last {
            return Ok((open, is_all));
        }
    }
}

/// Whether changes go to the drive: the account file and the database have to say so both, as an engine
/// that has not run yet did not write it into the latter.
const fn is_two_way(root: &SyncRoot, folder: &FolderRecord) -> bool {
    root.two_way && folder.two_way
}

/// The account's folder in the database, when `roots` has the one that is `folder`.
fn of_folder(roots: Vec<SyncRoot>, folder: &FolderRecord) -> Option<SyncRoot> {
    roots.into_iter().find(|root| folder.is(root))
}

fn read_root(
    reader: &Reader,
    binding: &Binding,
) -> Result<Option<(DriveKey, SyncRoot)>, StateError> {
    let Some(drive) = reader.drive(&binding.drive)? else {
        return Ok(None);
    };
    let root = of_folder(reader.sync_roots(drive)?, &binding.folder);
    Ok(root.map(|root| (drive, root)))
}

/// Writes down that both versions stay: how many conflicts are marked so, or why none can be. **This blocks.**
fn review(
    database: &Database,
    root: RootKey,
    wanted: &Wanted,
) -> Result<Result<u64, ConflictResult>, StateError> {
    let mut store = database.store();
    match wanted {
        Wanted::Keep { .. } => Ok(Err(ConflictResult::Unknown)),
        Wanted::Review(conflict) => {
            // If one of them was to go: not any more, unless that was begun.
            let decided = match store.withdraw_conflict(root, *conflict)? {
                Decided::Done => store.review_conflict(root, *conflict)?,
                other => other,
            };
            Ok(match decided {
                Decided::Done => Ok(1),
                Decided::UnderWay => Err(ConflictResult::UnderWay),
                Decided::NotThere => Err(ConflictResult::Changed),
            })
        }
        Wanted::ReviewAll(named) => {
            let (open, is_all) = open_among(named, |before| store.conflicts(root, before, PAGE))?;
            let mut count = 0;
            if let (true, Some(newest)) = (is_all, open.first()) {
                count = store.review_conflicts(root, *newest)?;
            } else {
                // Each is a write of its own, and there may be thousands: others have their turn in between.
                drop(store);
                for conflict in open {
                    let mut store = database.store();
                    let record = store.conflict(root, conflict)?;
                    if record.as_ref().is_some_and(is_open) {
                        let decided = store.review_conflict(root, conflict)?;
                        count += usize::from(decided == Decided::Done);
                    }
                }
            }
            Ok(Ok(u64::try_from(count).unwrap_or(u64::MAX)))
        }
    }
}

/// Compares `conflict` with what the user saw, and writes down that `keep` of it stays, unless `may_write`
/// says that nobody waits for it any more. It is asked right before the writing, with the database held, and
/// the disk is not touched after it. **This blocks**, on the disk as well.
fn order(
    database: &Database,
    binding: &Binding,
    (conflict, generation, keep): (ConflictKey, &str, Keep),
    may_write: impl FnOnce() -> bool,
) -> Result<KeepAnswer, ConflictError> {
    let reader = database.store().reader()?;
    let Some((drive, root)) = read_root(&reader, binding)? else {
        return Ok(KeepAnswer::Changed);
    };
    // The engine goes by the database, which may not say yet that the account only downloads. An upload that
    // is found after this makes it another generation.
    if !is_two_way(&root, &binding.folder) {
        let Some(record) = reader.conflict(root.key, conflict)? else {
            return Ok(KeepAnswer::Changed);
        };
        if record.has_begun() {
            return Ok(KeepAnswer::UnderWay);
        }
        if keep == Keep::Here || record.twin.is_some() {
            return Ok(KeepAnswer::NotOffered);
        }
    }
    drop(reader);
    let of = (drive, root.key);
    engine::keep_version(database, of, conflict, generation, keep, may_write)
}

/// Runs `work` in `folder` until `limit` ends; `None` when that was first, and then `work` writes nothing any
/// more: whoever is told that nothing was done can rely on it. For that `work` asks, right before it writes,
/// whether it may. Once it was told yes it is waited for: only the writing is left then, and no disk that
/// may hang.
async fn unless_late<T: Send + 'static>(
    looks: &Looks,
    folder: PathBuf,
    limit: impl Future<Output = ()>,
    work: impl FnOnce(&dyn Fn() -> bool) -> T + Send + 'static,
) -> Option<Result<T, JoinError>> {
    // Set by the first of the two: the work that writes, or the time that is over.
    let is_decided = Arc::new(AtomicBool::new(false));
    let of_work = Arc::clone(&is_decided);
    let may_write = move || !of_work.swap(true, Ordering::SeqCst);
    let mut looking = std::pin::pin!(looks.run(folder, move || work(&may_write)));
    tokio::select! {
        biased;
        looked = &mut looking => return Some(looked),
        () = limit => {}
    }
    if is_decided.swap(true, Ordering::SeqCst) {
        Some(looking.await)
    } else {
        None
    }
}

/// Counts the account's conflicts. False when that cannot be done now; what was known stays then, and the
/// account's host looks again.
pub(super) async fn look(shared: &Shared, id: &str) -> bool {
    let Some(sync) = super::handles(shared, id) else {
        return true;
    };
    let _turn = sync.conflicts.lock().await;
    let of_account = shared.with(|state| {
        let live = state.live(id)?;
        let binding = binding(&live)?;
        Some((binding, Arc::clone(&live.tree)))
    });
    let (binding, count) = match of_account {
        // Without a folder there is none; a setup that is not finished begins anew.
        None => (None, ConflictCount::default()),
        Some((binding, tree)) => match tree.conflict_count(binding.drive.clone()).await {
            Ok(count) => (Some(binding), count),
            Err(error) => {
                debug!(account = %id, error = %chain(&error), "cannot count an account's conflicts");
                shared.update(id, |live| live.synced.conflicts_known = false);
                return false;
            }
        },
    };
    let told = shared.update(id, |live| {
        // Else a setup or another folder came in between: this is not about it.
        let then = binding.as_ref().map(|then| &then.folder.marker);
        if bound(live).map(|now| &now.marker) != then {
            return (live.synced.conflicts_known, false);
        }
        let synced = &mut live.synced;
        let is_other = synced.conflicts != count;
        synced.conflicts = count;
        synced.conflicts_known = true;
        (true, is_other)
    });
    let (is_known, is_other) = told.unwrap_or((true, false));
    if is_other {
        shared.emit(Event::ConflictsChanged(id.to_owned()));
    }
    is_known
}

/// The folder of `live`, once it is set up.
fn bound(live: &Live) -> Option<&FolderRecord> {
    let folder = live.record.folder.as_ref();
    folder.filter(|folder| folder.state == FolderState::Bound)
}

/// What a decision for the account is about now; `None` without a folder that is set up.
fn binding(live: &Entry<'_>) -> Option<Binding> {
    let folder = bound(live)?;
    Some(Binding {
        drive: DriveId::new(live.drive_id()?).ok()?,
        folder: folder.clone(),
        database_id: live.record.database_id.clone(),
    })
}

/// Why nothing can be decided about the account's conflicts now, if that is so.
fn not_now(live: &Entry<'_>, wanted: &Wanted) -> Option<ConflictResult> {
    let why = selection::not_now(live)?;
    match (why, wanted) {
        (SelectionResult::SettingUp, _) => Some(ConflictResult::SettingUp),
        // Keeping both touches nothing.
        (_, Wanted::Review(_) | Wanted::ReviewAll(_)) => None,
        (SelectionResult::DriveReplaced, _) => Some(ConflictResult::DriveReplaced),
        (SelectionResult::SafetyStop, _) => Some(ConflictResult::SafetyStop),
        (SelectionResult::FolderProblem, _) => Some(ConflictResult::FolderProblem),
        (SelectionResult::Applied | SelectionResult::Waiting | SelectionResult::Unknown, _) => {
            Some(ConflictResult::Unknown)
        }
    }
}

impl Running {
    /// What a decision for the account would be about, or why there can be none now.
    fn may_decide(&self, account: &str, wanted: &Wanted) -> Result<Binding, NotDone> {
        self.visible(account, |live| {
            if live.signing_out {
                return Err(DaemonError::Busy("the account is being signed out".to_owned()).into());
            }
            if live.record.folder.is_none() {
                return Err(no_folder().into());
            }
            if let Some(result) = not_now(live, wanted) {
                return Err(NotDone::Refused(result));
            }
            binding(live).ok_or(NotDone::Refused(ConflictResult::SettingUp))
        })?
    }

    /// The account's state database.
    async fn conflict_database(&self, account: &str) -> Result<Arc<Database>, DaemonError> {
        let opened = self.opened(account).await?;
        opened.tree.database().await.map_err(TreeError::reply)
    }

    /// Up to `limit` conflicts that are not reviewed, the newest first, before the one with the id `before`.
    pub(crate) async fn conflicts(
        &self,
        account: &str,
        before: Option<u64>,
        limit: u32,
    ) -> Result<ConflictPage, DaemonError> {
        let (binding, waits_for) = self.visible(account, |live| {
            if live.record.folder.is_none() {
                return Err(no_folder());
            }
            let binding = binding(live).ok_or_else(|| {
                DaemonError::Failed("the sync folder has to be set up first".to_owned())
            })?;
            Ok((binding, live.syncing_waits_for()))
        })??;
        let database = self.conflict_database(account).await?;
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let folder = binding.folder.files().to_owned();
        let look = move || -> Result<(Vec<Conflict>, Option<u64>, u64), ConflictError> {
            let reader = database.store().reader()?;
            // The disk may take long: whoever closes the database does not wait for that.
            drop(database);
            let Some((drive, root)) = read_root(&reader, &binding)? else {
                return Ok((Vec::new(), None, 0));
            };
            let before = before.map(key);
            let page = unreviewed(before, limit, |before, limit| {
                engine::conflicts(&reader, drive, root.key, before, limit)
            })?;
            let all = unreviewed_between(before, page.next, |before| {
                reader.conflicts(root.key, before, PAGE)
            })?;
            let not_found = all.saturating_sub(page.conflicts.len());
            let conflicts = page.conflicts.into_iter();
            let conflicts = conflicts
                .map(|pair| shown(pair, is_two_way(&root, &binding.folder)))
                .collect();
            let not_found = u64::try_from(not_found).unwrap_or(u64::MAX);
            Ok((conflicts, page.next.map(wire_key), not_found))
        };
        let looked = self.in_folder(folder, look).await?;
        let (conflicts, next, not_found) = looked.map_err(|error| match trouble(error) {
            NotDone::Failed(error) => error,
            NotDone::Refused(_) => {
                DaemonError::Failed("the sync folder cannot be used now".to_owned())
            }
        })?;
        Ok(ConflictPage {
            conflicts,
            next,
            not_found,
            waits_for,
        })
    }

    /// Keeps only `keep` of the conflict that was shown as `generation`, after `grace` seconds in which the
    /// caller can take it back.
    pub(crate) async fn keep_conflict_version(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        (conflict, generation): (u64, String),
        keep: KeptVersion,
        grace: u32,
    ) -> Result<ConflictAnswer, DaemonError> {
        let keep = match keep {
            KeptVersion::Remote => Keep::Drive,
            KeptVersion::Local => Keep::Here,
            KeptVersion::Unknown => {
                return Err(DaemonError::InvalidArgument("unknown version".to_owned()));
            }
        };
        let wanted = Wanted::Keep {
            conflict: key(conflict),
            generation,
            keep,
        };
        self.decide(caller, account, wanted, grace).await
    }

    /// Keeps both versions of a conflict, in the same way.
    pub(crate) async fn review_conflict(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        conflict: u64,
        grace: u32,
    ) -> Result<ConflictAnswer, DaemonError> {
        let wanted = Wanted::Review(key(conflict));
        self.decide(caller, account, wanted, grace).await
    }

    /// The same for all of `conflicts`. One that is gone is passed over.
    pub(crate) async fn review_conflicts(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        conflicts: &[u64],
        grace: u32,
    ) -> Result<ConflictAnswer, DaemonError> {
        let wanted = Wanted::ReviewAll(conflicts.iter().map(|&id| key(id)).collect());
        self.decide(caller, account, wanted, grace).await
    }

    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the path to a method of an entry is not general enough over its lifetime"
    )]
    async fn decide(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        wanted: Wanted,
        grace: u32,
    ) -> Result<ConflictAnswer, DaemonError> {
        let is_kept = matches!(wanted, Wanted::Keep { .. });
        let decided = self.start_or_do(caller, account, wanted, grace).await;
        let (result, change, count) = match decided {
            Ok((None, count)) => (ConflictResult::Applied, None, count),
            Ok((change, count)) => (ConflictResult::Waiting, change, count),
            Err(NotDone::Refused(result)) => (result, None, 0),
            Err(NotDone::Failed(error)) => return Err(error),
        };
        let is_taken = matches!(result, ConflictResult::Applied | ConflictResult::Waiting);
        let waits_for = self.visible(account, |live| live.syncing_waits_for())?;
        Ok(ConflictAnswer {
            result,
            change,
            count,
            waits_for: waits_for.filter(|_| is_kept && is_taken),
        })
    }

    /// Does what is wanted, or has it wait for `grace` seconds and gives the change's id; and how many
    /// conflicts it is about.
    async fn start_or_do(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        wanted: Wanted,
        grace: u32,
    ) -> Result<(Option<String>, u64), NotDone> {
        let binding = self.may_decide(account, &wanted)?;
        let change = Change {
            caller: caller.clone(),
            account: account.to_owned(),
            subject: wanted.subject(),
        };
        if grace == 0 {
            let older = pending::instead(&self.shared, &change);
            let _turn = older.turn().await?;
            let count = self.make(account, &binding, wanted).await?;
            older.done();
            return Ok((None, count));
        }
        let count = self.about(account, &binding, &wanted).await?;
        if count == 0 {
            // Nothing is left to be marked, and so nothing to take back.
            return Ok((None, 0));
        }
        let running = Self {
            shared: Arc::clone(&self.shared),
        };
        let of = account.to_owned();
        let make = Box::pin(async move {
            let made = running.make(&of, &binding, wanted).await;
            made.map(|_| ()).map_err(NotMade::from)
        });
        let grace = Duration::from_secs(grace.into());
        let id = pending::start(&self.shared, change, grace, make)?;
        Ok((Some(id), count))
    }

    /// How many conflicts `wanted` is about, when it could be done now.
    async fn about(
        &self,
        account: &str,
        binding: &Binding,
        wanted: &Wanted,
    ) -> Result<u64, NotDone> {
        let database = self.conflict_database(account).await?;
        let touches_folder = matches!(wanted, Wanted::Keep { .. });
        let (of, wanted) = (binding.clone(), wanted.clone());
        let look = move || -> Result<Result<u64, ConflictResult>, ConflictError> {
            let reader = database.store().reader()?;
            drop(database);
            let Some((drive, root)) = read_root(&reader, &of)? else {
                return Ok(Err(ConflictResult::Changed));
            };
            let changed = Ok(Err(ConflictResult::Changed));
            match wanted {
                Wanted::Keep {
                    conflict,
                    generation,
                    keep,
                } => {
                    let has_begun = || -> Result<bool, StateError> {
                        let record = reader.conflict(root.key, conflict)?;
                        Ok(record.is_some_and(|record| record.has_begun()))
                    };
                    if has_begun()? {
                        return Ok(Err(ConflictResult::UnderWay));
                    }
                    let now = engine::conflict(&reader, drive, root.key, conflict)?;
                    let Some(now) = now.filter(|now| now.generation == generation) else {
                        // The engine may have begun during the look, and made it another one.
                        return if has_begun()? {
                            Ok(Err(ConflictResult::UnderWay))
                        } else {
                            changed
                        };
                    };
                    let is_offered = shown(now, is_two_way(&root, &of.folder))
                        .offers
                        .contains(&kept(keep));
                    Ok(is_offered.then_some(1).ok_or(ConflictResult::NotOffered))
                }
                Wanted::Review(conflict) => match reader.conflict(root.key, conflict)? {
                    Some(record) if record.has_begun() => Ok(Err(ConflictResult::UnderWay)),
                    Some(_) => Ok(Ok(1)),
                    None => changed,
                },
                Wanted::ReviewAll(named) => {
                    let read = |before| reader.conflicts(root.key, before, PAGE);
                    let (open, _) = open_among(&named, read)?;
                    Ok(Ok(u64::try_from(open.len()).unwrap_or(u64::MAX)))
                }
            }
        };
        let looked = if touches_folder {
            let folder = binding.folder.files().to_owned();
            self.in_folder(folder, look).await?
        } else {
            blocking(look).await?
        };
        looked.map_err(trouble)?.map_err(NotDone::Refused)
    }

    /// Writes down what is wanted of what `then` was, and has the engine do it. How many conflicts it is
    /// about.
    async fn make(&self, account: &str, then: &Binding, wanted: Wanted) -> Result<u64, NotDone> {
        // The time may have been long: everything that speaks against it is asked again.
        let now = self.may_decide(account, &wanted)?;
        if (&now.drive, &now.folder.marker, &now.database_id)
            != (&then.drive, &then.folder.marker, &then.database_id)
        {
            return Err(NotDone::Refused(ConflictResult::Changed));
        }
        let database = self.conflict_database(account).await?;
        let count = if let Wanted::Keep {
            conflict,
            generation,
            keep,
        } = wanted
        {
            self.order_kept(database, now, (conflict, generation, keep))
                .await?;
            info!(account = %account, ?keep, "one version of a conflict is to be kept");
            1
        } else {
            let write = move || -> Result<Result<u64, ConflictResult>, StateError> {
                let changed = Ok(Err(ConflictResult::Changed));
                let store = database.store();
                let Some(drive) = store.drive(&now.drive)? else {
                    return changed;
                };
                let Some(root) = of_folder(store.sync_roots(drive)?, &now.folder) else {
                    return changed;
                };
                drop(store);
                review(&database, root.key, &wanted)
            };
            let count = blocking(write).await?.map_err(unwritten)?;
            let count = count.map_err(NotDone::Refused)?;
            info!(account = %account, count, "conflicts are marked as reviewed");
            count
        };
        let sync = self.visible(account, |live| Arc::clone(&live.sync))?;
        if !look(&self.shared, account).await {
            // Its host counts again, also while no engine runs.
            sync.poke();
        }
        sync.look();
        self.shared
            .emit(Event::ConflictsChanged(account.to_owned()));
        Ok(count)
    }

    /// Writes down that one version stays, when both are still what the user saw.
    async fn order_kept(
        &self,
        database: Arc<Database>,
        binding: Binding,
        (conflict, generation, keep): (ConflictKey, String, Keep),
    ) -> Result<(), NotDone> {
        let folder = binding.folder.files().to_owned();
        let limit = tokio::time::sleep(self.shared.env.timing.engine_end);
        let looked = unless_late(&self.shared.looks, folder, limit, move |may_write| {
            let wanted = (conflict, generation.as_str(), keep);
            order(&database, &binding, wanted, may_write)
        })
        .await
        .ok_or_else(no_answer)?;
        match looked.map_err(|error| failed(&error))?.map_err(trouble)? {
            KeepAnswer::Accepted => Ok(()),
            KeepAnswer::Changed => Err(NotDone::Refused(ConflictResult::Changed)),
            KeepAnswer::NotOffered => Err(NotDone::Refused(ConflictResult::NotOffered)),
            KeepAnswer::UnderWay => Err(NotDone::Refused(ConflictResult::UnderWay)),
            KeepAnswer::TooLate => Err(no_answer().into()),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::path::Path;

    use asya_drive_engine::ConflictVersion as PairVersion;
    use asya_drive_ipc::types::ChangeStep;
    use asya_drive_local::{self as local, Item, Name, RelPath};
    use asya_drive_state::{ConflictFile, ItemId, LocalIdentity, NewConflict, Store};

    use super::*;
    use crate::syncing::leaving::tests::Staged;

    fn pair(key: i64, reviewed: bool) -> Pair {
        let version = |path: &str| PairVersion {
            path: path.into(),
            size: 5,
            modified: 7,
        };
        Pair {
            key: ConflictKey::new(key),
            generation: format!("g{key}"),
            remote: version("Work/a.txt"),
            local: version("Work/a (conflict).txt"),
            uploaded: true,
            happened: 9,
            reviewed,
            under_way: None,
            note: None,
        }
    }

    #[test]
    fn what_would_change_the_drive_is_offered_only_when_changes_go_there() {
        let offers = |uploaded, two_way| {
            let pair = Pair {
                uploaded,
                ..pair(1, false)
            };
            shown(pair, two_way).offers
        };
        let both = [KeptVersion::Remote, KeptVersion::Local];
        assert_eq!(offers(true, true), both);
        assert_eq!(offers(false, true), both);
        assert_eq!(offers(false, false), [KeptVersion::Remote]);
        assert_eq!(offers(true, false), []);
    }

    #[test]
    fn a_conflict_is_shown_with_both_places_and_what_became_of_it() {
        let shown = shown(
            Pair {
                under_way: Some(Keep::Here),
                note: Some(ConflictNote::TrashRefused),
                ..pair(3, false)
            },
            true,
        );
        assert_eq!((shown.id, shown.generation.as_str()), (3, "g3"));
        assert_eq!(shown.remote.folder, "Work");
        assert_eq!(shown.remote.name, "a.txt");
        assert_eq!(shown.local.name, "a (conflict).txt");
        assert_eq!((shown.local.size, shown.local.modified_at), (5, 7));
        assert_eq!(shown.under_way, Some(KeptVersion::Local));
        assert_eq!(shown.trouble, Some(ConflictTrouble::TrashRefused));
    }

    #[test]
    fn a_page_is_filled_with_those_that_are_not_reviewed() {
        // 9, 8, … 1, of which the odd ones are reviewed.
        let read = |before: Option<ConflictKey>, limit: usize| {
            let from = before.map_or(10, ConflictKey::get);
            let conflicts: Vec<_> = (1..from)
                .rev()
                .take(limit)
                .map(|key| pair(key, key % 2 == 1))
                .collect();
            let next = conflicts.last().map(|pair| pair.key);
            let next = next.filter(|key| key.get() > 1);
            Ok(Pairs { conflicts, next })
        };
        let keys = |page: &Pairs| -> Vec<i64> {
            page.conflicts.iter().map(|pair| pair.key.get()).collect()
        };
        let first = unreviewed(None, 3, read).unwrap();
        assert_eq!(keys(&first), [8, 6, 4]);
        let second = unreviewed(first.next, 3, read).unwrap();
        assert_eq!(keys(&second), [2]);
        assert_eq!(second.next, None);
    }

    /// An account whose folder is the one in its database, with `count` conflicts there.
    async fn staged(count: u64) -> (Staged, Running) {
        let staged = Staged::new(&[]).await;
        staged.shared.update(&staged.id, |live| {
            let folder = live.record.folder.as_mut().unwrap();
            (folder.fs_id, folder.inode, folder.two_way) = (1, 1, true);
        });
        let write = move |store: &mut Store, drive| {
            let root = store.sync_roots(drive)?.remove(0).key;
            store.set_two_way(root, true)?;
            for n in 1..=count {
                let file = |name: String, inode| ConflictFile {
                    path: name.into(),
                    identity: LocalIdentity {
                        fs_id: 1,
                        inode,
                        birth: None,
                    },
                };
                let conflict = NewConflict {
                    item: ItemId::new(&format!("F{n}")).unwrap(),
                    original: file(format!("{n}.txt"), 100 + n),
                    copy: file(format!("{n} (conflict).txt"), 200 + n),
                    happened: 5,
                };
                store.record_conflict(root, &conflict)?;
            }
            Ok(())
        };
        staged.tree.stage(staged.drive.clone(), write).await;
        let running = Running {
            shared: Arc::clone(&staged.shared),
        };
        (staged, running)
    }

    /// Does `work` with the database of `staged`.
    async fn in_database(staged: &Staged, work: impl FnOnce(&mut Store, RootKey) + Send + 'static) {
        let write = move |store: &mut Store, drive| {
            let root = store.sync_roots(drive)?.remove(0).key;
            work(store, root);
            Ok(())
        };
        staged.tree.stage(staged.drive.clone(), write).await;
    }

    fn caller() -> OwnedUniqueName {
        OwnedUniqueName::try_from(":1.1").unwrap()
    }

    fn counts(staged: &Staged) -> (Option<u64>, Option<u64>) {
        staged.shared.with(|state| {
            let status = state.live(&staged.id).unwrap().status();
            (status.conflicts, status.conflicts_reviewed)
        })
    }

    #[tokio::test]
    async fn they_are_counted_and_a_look_that_failed_is_not_none() {
        let (staged, _) = staged(2).await;
        assert!(look(&staged.shared, &staged.id).await);
        assert_eq!(counts(&staged), (Some(2), None));
        staged.tree.fail_looks(1);
        assert!(!look(&staged.shared, &staged.id).await);
        assert_eq!(counts(&staged), (Some(2), None));
        assert!(look(&staged.shared, &staged.id).await);
        staged.end().await;
    }

    #[tokio::test]
    async fn marking_all_leaves_out_what_was_not_named_and_what_is_to_be_kept() {
        let (staged, running) = staged(4).await;
        in_database(&staged, |store, root| {
            let ordered = store.order_conflict(root, ConflictKey::new(2), Keep::Drive, "g");
            assert!(ordered.unwrap());
        })
        .await;
        let me = caller();
        let review = running.review_conflicts(&me, &staged.id, &[3, 2, 1, u64::MAX], 0);
        let answer = review.await.unwrap();
        assert_eq!((answer.result, answer.count), (ConflictResult::Applied, 2));
        // Nothing waits for the drive when no file is touched.
        assert_eq!(answer.waits_for, None);
        assert_eq!(counts(&staged), (Some(2), Some(2)));
        in_database(&staged, |store, root| {
            let record = |key| {
                store
                    .conflict(root, ConflictKey::new(key))
                    .unwrap()
                    .unwrap()
            };
            let is_reviewed = [1, 2, 3, 4].map(|key| record(key).reviewed);
            assert_eq!(is_reviewed, [true, false, true, false]);
            assert!(record(2).order.is_some());
        })
        .await;
        // Again: there is nothing to do, and so nothing to take back.
        let again = running.review_conflicts(&me, &staged.id, &[1, 2, 3], 5);
        let again = again.await.unwrap();
        assert_eq!(
            (again.result, again.change, again.count),
            (ConflictResult::Applied, None, 0)
        );
        staged.end().await;
    }

    /// Whoever shows a list without some of them marks what it has shown, and nothing else.
    #[tokio::test]
    async fn an_older_one_that_was_not_shown_is_not_marked() {
        let (staged, running) = staged(4).await;
        let marked = async |named: &[u64], count: u64| {
            let me = caller();
            let review = running.review_conflicts(&me, &staged.id, named, 0);
            let answer = review.await.unwrap();
            assert_eq!(
                (answer.result, answer.count),
                (ConflictResult::Applied, count)
            );
        };
        marked(&[3, 1], 2).await;
        assert_eq!(counts(&staged), (Some(2), Some(2)));
        in_database(&staged, |store, root| {
            let records = store.conflicts(root, None, PAGE).unwrap();
            let open = records.iter().filter(|record| is_open(record));
            assert_eq!(open.map(|one| one.key.get()).collect::<Vec<_>>(), [4, 2]);
        })
        .await;
        // The rest, which is all there is.
        marked(&[4, 3, 2, 1], 2).await;
        assert_eq!(counts(&staged), (None, Some(4)));
        staged.end().await;
    }

    #[tokio::test]
    async fn what_a_page_is_about_is_counted_between_its_ends() {
        let (staged, _) = staged(6).await;
        in_database(&staged, |store, root| {
            let reviewed = store.review_conflict(root, ConflictKey::new(4));
            assert_eq!(reviewed.unwrap(), Decided::Done);
            let count = |before: Option<i64>, next: Option<i64>| {
                let (before, next) = (before.map(ConflictKey::new), next.map(ConflictKey::new));
                let read = |before| store.conflicts(root, before, PAGE);
                unreviewed_between(before, next, read).unwrap()
            };
            assert_eq!(count(None, None), 5);
            assert_eq!(count(None, Some(3)), 3);
            assert_eq!(count(Some(3), None), 2);
            assert_eq!(count(Some(6), Some(5)), 1);
            assert_eq!(count(Some(1), None), 0);
        })
        .await;
        staged.end().await;
    }

    #[tokio::test]
    async fn both_are_kept_unless_one_is_already_going() {
        let (staged, running) = staged(2).await;
        in_database(&staged, |store, root| {
            for key in [1, 2] {
                let ordered = store.order_conflict(root, ConflictKey::new(key), Keep::Here, "g");
                assert!(ordered.unwrap());
            }
            let begun = store.begin_conflict(root, ConflictKey::new(2), Keep::Here, "g");
            assert!(begun.unwrap());
        })
        .await;
        let review = async |id| {
            let answer = running.review_conflict(&caller(), &staged.id, id, 0).await;
            answer.unwrap().result
        };
        assert_eq!(review(1).await, ConflictResult::Applied);
        // What is being done cannot be taken back, and that is told apart from another version.
        assert_eq!(review(2).await, ConflictResult::UnderWay);
        let late = running.review_conflict(&caller(), &staged.id, 2, 5).await;
        assert_eq!(late.unwrap().result, ConflictResult::UnderWay);
        let seen = (2, "g".to_owned());
        let me = caller();
        let keep = running.keep_conflict_version(&me, &staged.id, seen, KeptVersion::Remote, 5);
        assert_eq!(keep.await.unwrap().result, ConflictResult::UnderWay);
        assert_eq!(review(3).await, ConflictResult::Changed);
        assert_eq!(review(u64::MAX).await, ConflictResult::Changed);
        in_database(&staged, |store, root| {
            let record = |key| {
                store
                    .conflict(root, ConflictKey::new(key))
                    .unwrap()
                    .unwrap()
            };
            assert!(record(1).order.is_none() && record(1).reviewed);
            assert!(record(2).order.is_some() && !record(2).reviewed);
        })
        .await;
        staged.end().await;
    }

    #[tokio::test]
    async fn no_version_is_kept_in_a_folder_that_is_not_there() {
        let (staged, running) = staged(1).await;
        for grace in [0, 5] {
            let seen = (1, "g".to_owned());
            let me = caller();
            let keep =
                running.keep_conflict_version(&me, &staged.id, seen, KeptVersion::Remote, grace);
            assert_eq!(keep.await.unwrap().result, ConflictResult::FolderProblem);
        }
        staged.end().await;
    }

    /// Keys begin anew in another database: the same one is another conflict there.
    #[tokio::test]
    async fn a_decision_is_not_made_in_another_database_or_folder() {
        let (staged, running) = staged(1).await;
        let wanted = Wanted::Review(ConflictKey::new(1));
        let binding = running.may_decide(&staged.id, &wanted).unwrap();
        let mut other_database = binding.clone();
        other_database.database_id = Some("another".to_owned());
        let mut other_folder = binding.clone();
        other_folder.folder.marker = "09".repeat(16);
        for other in [other_database, other_folder] {
            assert_eq!(
                running.make(&staged.id, &other, wanted.clone()).await,
                Err(NotDone::Refused(ConflictResult::Changed))
            );
        }
        assert_eq!(running.make(&staged.id, &binding, wanted).await, Ok(1));
        staged.end().await;
    }

    /// Has `staged` sync a real folder in `outer`, with one conflict of which both files are there; the state
    /// they are in.
    async fn with_files(staged: &Staged, running: &Running, outer: &Path) -> (Binding, String) {
        let mut places = crate::Machine::new(outer).places;
        places.temporary = Vec::new();
        places.refuse_memory = false;
        let path = outer.join("Files");
        crate::testing::private_folder(&path);
        let checked = local::check(&path, &places, &[]).unwrap();
        let folder = local::bind(&checked.token, &checked.found, &places, &[]).unwrap();
        let file = |name: &str| {
            std::fs::write(path.join(name), name).unwrap();
            let place = RelPath::root().join(&Name::from_disk(name).unwrap());
            let Some(Item::File(state)) = folder.look(&place).unwrap() else {
                panic!("{name} is no file");
            };
            ConflictFile {
                path: name.into(),
                identity: engine::kept_identity(state.identity),
            }
        };
        let conflict = NewConflict {
            // Any item that the drive has does.
            item: ItemId::new("DOC").unwrap(),
            original: file("a.txt"),
            copy: file("a (conflict).txt"),
            happened: 5,
        };
        let mut record = FolderRecord::binding(folder.path(), &folder.record(), None).unwrap();
        (record.state, record.two_way) = (FolderState::Bound, true);
        let of_folder = record.clone();
        staged
            .shared
            .update(&staged.id, |live| live.record.folder = Some(record));
        let identity = engine::kept_identity(folder.record().identity);
        let mark = engine::kept_mark(&folder.record());
        let write = move |store: &mut Store, drive| {
            let before = store.sync_roots(drive)?.remove(0);
            let (root, top) = (before.key, ItemId::new("ROOT").unwrap());
            store.move_root(root, of_folder.folder(), &before.identity)?;
            store.rebind_root(root, &top, identity, &mark)?;
            store.set_two_way(root, true)?;
            store.record_conflict(root, &conflict).map(|_| ())
        };
        staged.tree.stage(staged.drive.clone(), write).await;
        let wanted = Wanted::Review(ConflictKey::new(1));
        let binding = running.may_decide(&staged.id, &wanted).unwrap();
        let database = running.conflict_database(&staged.id).await.unwrap();
        let reader = database.store().reader().unwrap();
        let (drive, root) = read_root(&reader, &binding).unwrap().unwrap();
        let now = engine::conflict(&reader, drive, root.key, ConflictKey::new(1));
        (binding, now.unwrap().unwrap().generation)
    }

    async fn is_ordered(staged: &Staged) -> bool {
        let (tell, told) = tokio::sync::oneshot::channel();
        in_database(staged, |store, root| {
            let record = store.conflict(root, ConflictKey::new(1)).unwrap().unwrap();
            tell.send(record.order.is_some()).unwrap();
        })
        .await;
        told.await.unwrap()
    }

    #[tokio::test]
    async fn only_what_was_seen_is_written_down_and_only_while_somebody_waits() {
        let outer = tempfile::tempdir().unwrap();
        let staged = Staged::new(&[]).await;
        let running = Running {
            shared: Arc::clone(&staged.shared),
        };
        let (binding, seen) = with_files(&staged, &running, outer.path()).await;
        let database = running.conflict_database(&staged.id).await.unwrap();
        let ordered = |binding: &Binding, generation: &str, is_late: bool| {
            let wanted = (ConflictKey::new(1), generation, Keep::Drive);
            let mut is_asked = false;
            let may_write = || {
                is_asked = true;
                !is_late
            };
            let answer = order(&database, binding, wanted, may_write).unwrap();
            (answer, is_asked)
        };
        assert_eq!(
            ordered(&binding, "another", false),
            (KeepAnswer::Changed, false)
        );
        assert_eq!(ordered(&binding, &seen, true), (KeepAnswer::TooLate, true));
        assert!(!is_ordered(&staged).await);
        // The account file says that it only downloads. This version was never uploaded, so the drive's may
        // stay alone all the same.
        let mut down = binding.clone();
        down.folder.two_way = false;
        let wanted = (ConflictKey::new(1), seen.as_str(), Keep::Here);
        let refused = order(&database, &down, wanted, || true);
        assert_eq!(refused.unwrap(), KeepAnswer::NotOffered);
        assert!(!is_ordered(&staged).await);
        assert_eq!(ordered(&down, &seen, false), (KeepAnswer::Accepted, true));
        assert!(is_ordered(&staged).await);
        let of = seen.clone();
        in_database(&staged, move |store, root| {
            let begun = store.begin_conflict(root, ConflictKey::new(1), Keep::Drive, &of);
            assert!(begun.unwrap());
        })
        .await;
        for binding in [&binding, &down] {
            assert_eq!(ordered(binding, &seen, false).0, KeepAnswer::UnderWay);
        }
        drop(database);
        staged.end().await;
    }

    /// Whoever was told that nothing was done can rely on it, however late the disk answers.
    #[tokio::test]
    async fn an_answer_that_comes_too_late_does_nothing() {
        let outer = tempfile::tempdir().unwrap();
        let staged = Staged::with_limit(&[], Duration::from_millis(50)).await;
        let running = Running {
            shared: Arc::clone(&staged.shared),
        };
        let (binding, seen) = with_files(&staged, &running, outer.path()).await;
        // Another look at the folder does not come back.
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (begins, begun) = tokio::sync::oneshot::channel();
        let shared = Arc::clone(&staged.shared);
        let folder = binding.folder.folder().to_owned();
        let hangs = tokio::spawn(async move {
            let look = move || {
                begins.send(()).unwrap();
                wait.recv().unwrap();
            };
            shared.looks.run(folder, look).await.unwrap();
        });
        begun.await.unwrap();
        for grace in [0, 5] {
            let me = caller();
            let keep = running.keep_conflict_version(
                &me,
                &staged.id,
                (1, seen.clone()),
                KeptVersion::Remote,
                grace,
            );
            assert!(matches!(keep.await, Err(DaemonError::Busy(_))));
        }
        go.send(()).unwrap();
        hangs.await.unwrap();
        assert!(!is_ordered(&staged).await);

        // It has begun, and hangs before it knows whether all is as it was seen.
        let database = running.conflict_database(&staged.id).await.unwrap();
        let held = Arc::clone(&database);
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (begins, begun) = tokio::sync::oneshot::channel();
        let hangs = tokio::task::spawn_blocking(move || {
            let _held = held.store();
            begins.send(()).unwrap();
            wait.recv().unwrap();
        });
        begun.await.unwrap();
        let wanted = (ConflictKey::new(1), seen, Keep::Drive);
        let folder = binding.folder.folder().to_owned();
        let kept = running.order_kept(database, binding, wanted).await;
        assert!(matches!(kept, Err(NotDone::Failed(DaemonError::Busy(_)))));
        go.send(()).unwrap();
        hangs.await.unwrap();
        // One look at a time: this one comes after it.
        staged.shared.looks.run(folder, || ()).await.unwrap();
        assert!(!is_ordered(&staged).await);
        staged.end().await;
    }

    /// "Keep both" needs no disk, and one version would go all the same once the older choice has its answer.
    #[tokio::test]
    async fn both_stay_when_that_was_said_while_the_older_choice_hangs() {
        let outer = tempfile::tempdir().unwrap();
        let staged = Staged::new(&[]).await;
        let running = Running {
            shared: Arc::clone(&staged.shared),
        };
        let (binding, seen) = with_files(&staged, &running, outer.path()).await;
        let me = caller();
        let older =
            running.keep_conflict_version(&me, &staged.id, (1, seen), KeptVersion::Remote, 600);
        let older = older.await.unwrap().change.unwrap();
        let disk = staged.shared.looks.hang(binding.folder.folder().to_owned());
        let (committed, newer) = tokio::join!(
            running.pending_change(&me, &older, ChangeStep::Commit),
            async {
                // Until it is being made: it is not among those that wait then.
                while running
                    .pending_change(&me, &older, ChangeStep::Hold)
                    .await
                    .is_ok()
                {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
                let mut newer = std::pin::pin!(running.review_conflict(&me, &staged.id, 1, 0));
                let early = tokio::time::timeout(Duration::from_millis(50), &mut newer).await;
                assert!(early.is_err());
                drop(disk);
                newer.await
            }
        );
        committed.unwrap();
        assert_eq!(newer.unwrap().result, ConflictResult::Applied);
        in_database(&staged, |store, root| {
            let record = store.conflict(root, ConflictKey::new(1)).unwrap().unwrap();
            assert!(record.order.is_none() && record.reviewed);
        })
        .await;
        staged.end().await;
    }

    #[tokio::test]
    async fn work_that_hangs_before_it_writes_may_not_write_any_more() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (begins, begun) = tokio::sync::oneshot::channel();
        let (tell, told) = tokio::sync::oneshot::channel();
        let limit = async move { begun.await.unwrap() };
        let looks = Looks::default();
        let late = unless_late(&looks, "/files".into(), limit, move |may_write| {
            begins.send(()).unwrap();
            wait.recv().unwrap();
            tell.send(may_write()).unwrap();
        });
        assert!(late.await.is_none());
        go.send(()).unwrap();
        assert!(!told.await.unwrap());
    }

    /// Told that nothing was done, the user would find it done.
    #[tokio::test]
    async fn work_that_writes_when_the_time_is_over_is_waited_for() {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (begins, begun) = tokio::sync::oneshot::channel();
        let limit = async move {
            begun.await.unwrap();
            go.send(()).unwrap();
        };
        let looks = Looks::default();
        let written = unless_late(&looks, "/files".into(), limit, move |may_write| {
            let is_yes = may_write();
            begins.send(()).unwrap();
            wait.recv().unwrap();
            is_yes
        });
        assert!(written.await.unwrap().unwrap());
    }

    #[test]
    fn why_nothing_was_done_reaches_who_waited() {
        let end = |result| NotMade::from(NotDone::Refused(result)).result;
        assert_eq!(end(ConflictResult::Changed), ChangeResult::Changed);
        assert_eq!(end(ConflictResult::NotOffered), ChangeResult::NotOffered);
        assert_eq!(end(ConflictResult::UnderWay), ChangeResult::UnderWay);
        assert_eq!(end(ConflictResult::SafetyStop), ChangeResult::Failed);
        let error = DaemonError::Busy("later".to_owned());
        let why = NotMade::from(NotDone::Failed(error.clone()));
        assert_eq!((why.result, why.error), (ChangeResult::Failed, error));
    }
}
