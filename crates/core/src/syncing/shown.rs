//! What the interface shows of an account that syncs, from what its engine, its change feed and its
//! own task say. Of several states that hold, the first in the order of DESIGN §5.6 is shown.

use std::{collections::BTreeMap, path::Path, sync::Arc, time::Instant};

use asya_drive_engine::{
    DOUBTED_FILES, FolderProblem as Problem, Phase as EnginePhase, State, Stop,
    StopReason as Reason, View, Waiting, Whose,
};
use asya_drive_ipc::types::{
    AccountKind, AccountState, AccountStatus, Direction, FilesUnavailable, FolderProblem,
    LeavingWait, Phase, SafetyStop, StatusReason, StopChoice, StopReason, StopSide, StorageError,
    SyncProgress, TRANSFERS_MAX, Transfer, TrashProblem, TreeNotice, TreeProblem,
};
use asya_drive_state::ConflictCount;

use super::{
    activity::{Log, parts},
    files::News,
    issues::{self, Filed, Held},
    opening::Opening,
    record::{FolderState, Step},
    setup::turns_text,
    shelf::Away,
};
use crate::{
    live::OutOfReach,
    on_demand::Fetch,
    provider::{Identity, Service},
    shared::{Entry, Live},
    status,
    tree::choice::Left,
};

/// The safety limits (ARCHITECTURE §6), given to the engine and shown with a stop.
pub(crate) const LIMIT_PERCENT: u8 = 30;
pub(crate) const LIMIT_FILES: u32 = 500;

/// How many days the recycle bin of a personal OneDrive and the trash of a Google Drive keep things.
const BIN_DAYS: u32 = 30;

/// How many days a site's recycle bin keeps things, both of its stages together.
const SITE_BIN_DAYS: u32 = 93;

/// How many days what is deleted on the drive of `identity` is kept there, when that is known: an
/// organisation at Microsoft sets its own number, which the account may not read.
fn retention_days(identity: &Identity) -> Option<u32> {
    match (identity.service(), identity.kind()) {
        (Service::Google, _) | (Service::OneDrive, AccountKind::Personal) => Some(BIN_DAYS),
        (Service::OneDrive, _) => None,
    }
}

/// What of an account decides whether and how its engine runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Wish {
    /// The folder: its path, its marker and that one's round when it was bound.
    pub(crate) folder: Option<(String, String, u64, FolderState)>,
    /// The user wants files to download when they are opened, and where they are.
    pub(crate) on_demand: (bool, Option<(String, Step)>),
    /// What is changed in it reaches the drive.
    pub(crate) two_way: bool,
    pub(crate) drive: String,
    /// Nothing of the account's own keeps it from syncing.
    pub(crate) may_run: bool,
    /// Nothing does but the user's pause, in which programs still get what they open.
    pub(crate) only_paused: bool,
}

/// What the engine last said, and what was found out about it.
#[derive(Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about what the engine said"
)]
pub(crate) struct Synced {
    /// An engine runs, so its state is the account's.
    pub(crate) running: bool,
    /// Its last view; kept when it ends, for what does not sync.
    pub(crate) view: Option<Arc<View>>,
    /// The number of the safety stop this engine has the user's answer to: a view that was shown while the
    /// answer was being given says that there is none.
    pub(crate) answered: Option<u64>,
    /// How often since the daemon started an answer was lost with its engine, so that the same stop waits for
    /// the user again.
    pub(crate) lost_answers: u32,
    /// Before it began to wait for the drive.
    pub(crate) working: Option<State>,
    /// It waits for the drive, for this, and long enough to say so.
    pub(crate) waiting: Option<TreeProblem>,
    /// When it tries again, seconds since 1970.
    pub(crate) retry_at: Option<i64>,
    /// What is wrong with the folder, as a closer look told it.
    pub(crate) folder: Option<FolderProblem>,
    /// Why the trash takes nothing, and the command that helps.
    pub(crate) trash: Option<(TrashProblem, Option<String>)>,
    /// What does not sync, sorted.
    pub(crate) filed: Arc<Vec<Filed>>,
    /// Of these: how many can't sync before the user does something, how many only ask for an answer or
    /// tell something, how many wait.
    pub(crate) to_fix: u64,
    pub(crate) to_review: u64,
    pub(crate) files_waiting: u64,
    /// What does not sync is known, and so are the three. False before the first engine since the start of the
    /// daemon has told of it, and while one cannot read its journal; [`filed`](Self::filed) has only what the
    /// drive's tree tells then.
    pub(crate) issues_known: bool,
    /// Those of the three that keep no file from this computer.
    pub(crate) none_missing: u64,
    /// What the drive's tree holds back.
    pub(crate) held: Arc<Vec<Held>>,
    /// Files there are to sync.
    pub(crate) total_files: Option<u64>,
    /// What was done.
    pub(crate) log: Log,
    /// The folders left out that are still on this computer.
    pub(crate) leaving: Vec<Left>,
    /// These are all, as far as anybody can know. False before the first look, after one that failed, and
    /// after an engine ended, whose last steps nobody looked at.
    pub(crate) leaving_known: bool,
    /// The drive is full, and something in one of those that are to leave has to be uploaded first.
    pub(crate) leaving_is_full: bool,
    /// Files that changed in two places and of which both versions are here.
    pub(crate) conflicts: ConflictCount,
    /// That is their number, with the same exceptions as for `leaving_known`.
    pub(crate) conflicts_known: bool,
    /// Since when it waits.
    pub(crate) waits_since: Option<Instant>,
    /// What kept the engine from starting, or stopped it: the state database or its journal.
    pub(crate) failed: Option<String>,
    /// The revision of the drive's tree a round of the engine has to have seen for the folder to be in step: the
    /// one with the last choice by which folders came back. An older round knows nothing of these.
    pub(crate) in_step_from: u64,
    /// How the last call from a file manager ended that could not be done whole.
    pub(crate) news: Option<News>,
    /// Why the files are not where their user looks for them, with files on demand.
    pub(crate) away: Option<Away>,
    /// What became of the online-only files that programs opened.
    pub(crate) opening: Opening,
}

fn problem(problem: &Problem) -> FolderProblem {
    match problem {
        Problem::Missing => FolderProblem::Missing,
        Problem::Unmarked => FolderProblem::Unmarked,
        Problem::Older | Problem::Newer => FolderProblem::OtherTime,
        Problem::OthersWrite => FolderProblem::OthersCanWrite,
        Problem::ReadOnly => FolderProblem::ReadOnly,
        // What is online only there cannot be told from an empty file.
        Problem::Unreadable(_) | Problem::OnDemand(_) => FolderProblem::Unreadable,
        // Another folder, a file, another root's folder, a file system that cannot be used.
        _ => FolderProblem::Replaced,
    }
}

fn phase(phase: EnginePhase) -> Phase {
    match phase {
        EnginePhase::Listing => Phase::Listing,
        EnginePhase::Scanning => Phase::Scanning,
        EnginePhase::Comparing => Phase::Comparing,
    }
}

/// What the engine waits for.
pub(crate) fn waits_for(state: &State) -> Option<TreeProblem> {
    match state {
        State::Waiting { reason, .. } => Some(match reason {
            Waiting::Offline => TreeProblem::Offline,
            Waiting::Throttled => TreeProblem::Throttled,
            Waiting::NoAccess | Waiting::NotFound => TreeProblem::DriveNotFound,
            _ => TreeProblem::Provider,
        }),
        _ => None,
    }
}

impl Synced {
    fn state(&self) -> Option<&State> {
        self.view
            .as_ref()
            .filter(|_| self.running)
            .map(|view| &view.state)
    }

    /// Why the engine cannot reach the library, as it found out before the change feed did.
    pub(crate) fn out_of_reach(&self) -> Option<OutOfReach> {
        match self.state()? {
            State::Waiting { reason, .. } => match reason {
                Waiting::NoAccess => Some(OutOfReach::NoAccess),
                Waiting::NotFound => Some(OutOfReach::NotFound),
                _ => None,
            },
            _ => None,
        }
    }

    /// The numbers beside the view that the progress is worked out from.
    pub(super) fn counts(&self) -> (Option<u64>, [u64; 4]) {
        let of_issues = [
            self.to_fix,
            self.to_review,
            self.files_waiting,
            self.none_missing,
        ];
        (self.total_files, of_issues)
    }

    /// The safety stop that waits for the user: from the engine's first view on, and whatever else it says,
    /// as while the drive cannot be reached. One with an answer is none any more.
    pub(crate) fn stop(&self) -> Option<&Stop> {
        let (stop, answered) = self.last_stop()?;
        (!answered).then_some(stop)
    }

    /// The safety stop there is, and whether the user has answered it: then it is there until the answer is
    /// carried out, which can take as long as the drive cannot be reached.
    pub(crate) fn last_stop(&self) -> Option<(&Stop, bool)> {
        let stop = self.view.as_ref().filter(|_| self.running)?.stop.as_ref()?;
        Some((stop, stop.answered || self.answered == Some(stop.id)))
    }

    /// The user's answer to a safety stop is not carried out yet.
    pub(crate) fn has_answer(&self) -> bool {
        self.last_stop().is_some_and(|(_, answered)| answered)
    }

    /// The engine found something wrong with the sync folder.
    pub(super) fn has_folder_problem(&self) -> bool {
        matches!(self.state(), Some(State::Folder(_)))
    }

    /// Nothing is on its way but large files, which wait for a network that is not metered.
    fn only_large_files_wait(&self) -> bool {
        let view = self.view.as_ref().filter(|_| self.running);
        view.is_some_and(|view| {
            view.large_files > 0
                && view.transfers.is_empty()
                && view.queued == 0
                && matches!(view.state, State::Syncing | State::Waiting { .. })
        })
    }

    /// Everything that could go has gone: what the user let go on a metered network is done.
    pub(crate) fn has_nothing_on_its_way(&self) -> bool {
        let view = self.view.as_ref().filter(|_| self.running);
        view.is_some_and(|view| view.state == State::UpToDate)
    }

    /// The database cannot be used, with what was said.
    fn database(&self) -> Option<&str> {
        match self.state() {
            Some(State::Database(said)) => Some(said),
            _ => self.failed.as_deref(),
        }
    }
}

/// What is worked out from the account's sign-in too.
impl Entry<'_> {
    /// How many days what is deleted on its drive is kept there, when that is known.
    pub(crate) fn retention_days(&self) -> Option<u32> {
        if self.library.is_some() {
            return Some(SITE_BIN_DAYS);
        }
        retention_days(&self.account.own.identity)
    }

    pub(crate) fn wish(&self) -> Wish {
        let record = &self.live.record;
        let could_run = self.startable()
            && self.drive_id().is_some()
            && !self.is_replaced()
            && self.out_of_reach().is_none()
            && self.account.own.signed_out.is_none();
        Wish {
            folder: record.folder.as_ref().map(|folder| {
                (
                    folder.path.clone(),
                    folder.marker.clone(),
                    folder.round,
                    folder.state,
                )
            }),
            on_demand: record.folder.as_ref().map_or((false, None), |folder| {
                let storage = folder.storage.as_ref();
                let at = storage.map(|storage| (storage.path.clone(), storage.step));
                (folder.when_opened, at)
            }),
            two_way: self.is_two_way(),
            drive: self.drive_id().unwrap_or_default().to_owned(),
            may_run: could_run && !self.is_paused(),
            only_paused: could_run && self.is_paused(),
        }
    }

    /// The account's state, and all that belongs to it.
    pub(crate) fn status(&self) -> AccountStatus {
        let email = self.account.own.identity.email().to_owned();
        let mut status = AccountStatus::new(AccountState::SetupNotFinished, email);
        let (own, reason) = status::state(self.facts());
        self.of_the_sign_in(&mut status, reason);
        status.out_of_reach = self.shown_out_of_reach().map(Into::into);
        status.waits_for_account = self.waits_for_account().then_some(true);
        status.paused_with_account = self.is_paused_with_account().then_some(true);
        let Some(folder) = &self.record.folder else {
            status.state = own;
            status.reason = reason;
            status.problem = self.in_the_way().filter(|why| match own {
                AccountState::SetupNotFinished => true,
                AccountState::SignedOut => *why == TreeProblem::ProviderNotOffered,
                _ => false,
            });
            return status;
        };
        let synced = &self.synced;
        status.last_sync = folder.last_sync;
        let known = |count: u64| synced.issues_known.then_some(count);
        status.files_to_fix = known(synced.to_fix);
        status.files_to_review = known(synced.to_review);
        status.files_waiting = known(synced.files_waiting);
        if synced.stop().is_some() && !self.answers_wait_for_the_folder() {
            status.state = AccountState::SafetyStop;
        } else if own != AccountState::SetupNotFinished {
            status.state = own;
            status.reason = reason;
            if own == AccountState::SignedOut {
                // Signing in would not help, whatever ended the sign-in.
                let why = self.in_the_way();
                status.problem = why.filter(|why| *why == TreeProblem::ProviderNotOffered);
            }
        } else if self.is_replaced() {
            status.state = AccountState::DriveReplaced;
        } else {
            self.of_the_folder(&mut status, folder.state);
        }
        if !synced.leaving.is_empty() {
            status.folders_leaving = u64::try_from(synced.leaving.len()).ok();
            status.leaving_waits_for = self.leaving_waits_for();
        }
        let ConflictCount { all, unreviewed } = synced.conflicts;
        let some = |count: u64| Some(count).filter(|&count| count > 0);
        status.conflicts = some(unreviewed);
        status.conflicts_reviewed = some(all.saturating_sub(unreviewed));
        status
    }

    /// The folder or the state database cannot be used, so nobody could carry out an answer to a safety stop:
    /// that is shown first, and the stop once it is over.
    pub(super) fn answers_wait_for_the_folder(&self) -> bool {
        let lasting = self.tree.view().lasting;
        self.synced.has_folder_problem()
            || self.synced.database().is_some()
            || matches!(
                lasting,
                Some(TreeProblem::Database | TreeProblem::DatabaseNewer)
            )
    }

    /// The account's provider cannot be reached.
    fn is_offline(&self) -> bool {
        self.synced.waiting == Some(TreeProblem::Offline)
            || self.tree.view().lasting == Some(TreeProblem::Offline)
            || self.account.last_error == Some(StorageError::Offline)
    }

    /// What keeps the account from syncing, when it is something that can last and that the user knows.
    pub(crate) fn syncing_waits_for(&self) -> Option<LeavingWait> {
        if self.account.own.signed_out.is_some() {
            Some(LeavingWait::SignedOut)
        } else if self.is_paused() {
            Some(LeavingWait::Paused)
        } else if self.is_offline() {
            Some(LeavingWait::Offline)
        } else {
            self.synced.has_answer().then_some(LeavingWait::StopAnswer)
        }
    }

    /// What keeps the folders that are to leave, when it is something they can be waiting for long.
    fn leaving_waits_for(&self) -> Option<LeavingWait> {
        let view = self.synced.view.as_ref().filter(|_| self.synced.running);
        let waits_for = self.syncing_waits_for();
        let waits_for_answer = waits_for == Some(LeavingWait::StopAnswer);
        if waits_for.is_some() && !waits_for_answer {
            waits_for
        } else if view.is_some_and(|view| view.trash.is_some()) {
            // The answer may wait for it too, and the user can do something about it.
            Some(LeavingWait::Trash)
        } else if waits_for_answer {
            waits_for
        } else {
            // As of the trash: what an engine said that does not run any more is no reason now.
            (view.is_some() && self.synced.leaving_is_full).then_some(LeavingWait::Quota)
        }
    }

    /// What keeps the account from its drive though its sign-in is or would be good, until somebody changes
    /// it.
    fn in_the_way(&self) -> Option<TreeProblem> {
        if self.account.last_error == Some(StorageError::ProviderNotOffered) {
            return Some(TreeProblem::ProviderNotOffered);
        }
        self.account.api_off.then_some(TreeProblem::ApiNotEnabled)
    }

    /// Until when the sign-in is good, or why it is not any more.
    fn of_the_sign_in(&self, status: &mut AccountStatus, reason: Option<StatusReason>) {
        if let Some(signed_out) = &self.account.own.signed_out {
            // Of several states that hold, another one may be shown.
            if reason == Some(StatusReason::Expired) {
                status.expiry = signed_out.expiry;
            } else if reason == Some(StatusReason::ClientRefused) {
                status.client_problem.clone_from(&signed_out.client_problem);
            }
        } else if let Some(signed_in) = self.account.own.signed_in {
            status.sign_in_ends = signed_in.ends;
            status.expiry = signed_in.will_end();
        }
    }

    /// The states of an account that is signed in and whose drive is the folder's.
    fn of_the_folder(&self, status: &mut AccountStatus, folder: FolderState) {
        let synced = &self.synced;
        let (lasting, retry_at, listed) = {
            let view = self.tree.view();
            let listed = view.status.is_some_and(|status| status.complete());
            (view.lasting, view.retry_at, listed)
        };
        let wait = |status: &mut AccountStatus, problem, at| {
            status.state = AccountState::Waiting;
            status.problem = Some(problem);
            status.retry_at = at;
        };
        let state = synced.state();
        if lasting == Some(TreeProblem::DatabaseNewer) {
            status.state = AccountState::DatabaseNewer;
        } else if lasting == Some(TreeProblem::Database) || synced.database().is_some() {
            status.state = AccountState::Database;
        } else if let Some(away) = &synced.away {
            match away {
                Away::Unavailable(not_shown) => {
                    status.state = AccountState::FilesUnavailable;
                    status.files_unavailable = Some(not_shown.why);
                    status.files_command.clone_from(&not_shown.command);
                }
                Away::Folder(problem) => {
                    status.state = AccountState::FolderProblem;
                    status.folder_problem = Some(*problem);
                }
            }
        } else if self.is_moving() {
            status.state = AccountState::MovingFiles;
        } else if folder == FolderState::Again {
            status.state = AccountState::SetupAgain;
            let notice = self.record.tree_notice;
            status.notice = Some(notice.map_or(TreeNotice::Lost, |notice| notice.what.notice()));
        } else if let Some(State::Folder(Problem::OnDemand(_))) = state {
            // The database has files that are online only, and nothing here shows them.
            status.state = AccountState::FilesUnavailable;
            status.files_unavailable = Some(FilesUnavailable::System);
        } else if let Some(State::Folder(told)) = state {
            status.state = AccountState::FolderProblem;
            status.folder_problem = Some(synced.folder.unwrap_or_else(|| problem(told)));
        } else if state == Some(&State::DiskFull) {
            status.state = AccountState::DiskFull;
        } else if self.shown_out_of_reach().is_some() || lasting == Some(TreeProblem::DriveNotFound)
        {
            wait(status, TreeProblem::DriveNotFound, retry_at);
        } else if let Some(problem) = self.in_the_way() {
            wait(status, problem, None);
        } else if self.is_paused() {
            status.state = AccountState::Paused;
        } else if synced.waiting == Some(TreeProblem::Offline)
            || lasting == Some(TreeProblem::Offline)
            || self.account.last_error == Some(StorageError::Offline)
        {
            status.state = AccountState::Offline;
        } else if let Some(problem) = lasting.filter(|problem| *problem != TreeProblem::Provider) {
            wait(status, problem, retry_at);
        } else if synced.waiting == Some(TreeProblem::Throttled) {
            wait(status, TreeProblem::Throttled, synced.retry_at);
        } else if synced.only_large_files_wait() {
            status.state = AccountState::Metered;
        } else if let Some(problem) = lasting {
            wait(status, problem, retry_at);
        } else if let Some(problem) = synced.waiting {
            wait(status, problem, synced.retry_at);
        } else {
            // A wait too short to speak of changes nothing.
            let state = state
                .filter(|state| waits_for(state).is_none() && **state != State::SignInAgain)
                .or(synced.working.as_ref().filter(|_| synced.running));
            match state {
                Some(State::Syncing) => status.state = AccountState::Syncing,
                Some(State::UpToDate) => status.state = AccountState::UpToDate,
                other => {
                    status.state = AccountState::GettingReady;
                    status.phase = Some(match other {
                        Some(State::GettingReady(now)) => phase(*now),
                        _ if listed => Phase::Scanning,
                        _ => Phase::Listing,
                    });
                }
            }
        }
    }
}

impl Live {
    /// The files are on their way into the storage folder or back.
    pub(crate) fn is_moving(&self) -> bool {
        let folder = self.record.folder.as_ref();
        folder.is_some_and(super::record::FolderRecord::is_moving)
    }

    /// The user agreed that what they change in the folder reaches the drive.
    pub(crate) fn is_two_way(&self) -> bool {
        let folder = self.record.folder.as_ref();
        folder.is_some_and(|folder| folder.two_way)
    }

    /// Counts anew what does not sync, by what the user has seen of it.
    pub(crate) fn count_issues(&mut self) {
        let nothing = BTreeMap::new();
        let folder = self.record.folder.as_ref();
        let seen = folder.map_or(&nothing, |folder| &folder.seen);
        let synced = &mut self.synced;
        let totals = issues::totals(&synced.filed, seen, crate::unix_now());
        synced.to_fix = totals.to_fix;
        synced.to_review = totals.to_review;
        synced.files_waiting = totals.waiting;
        synced.none_missing = issues::none_missing(&synced.filed, seen);
    }

    /// The safety stop that waits for the user, as a notification tells it: its number, its side, why, and how
    /// many files.
    pub(crate) fn stop_in_short(&self) -> Option<(u64, StopSide, StopReason, u64)> {
        let stop = self.synced.stop()?;
        let count = u64::try_from(stop.files.len()).unwrap_or(u64::MAX);
        Some((stop.id, side(stop), reason(stop), count))
    }

    /// What stands behind a state of syncing, as plain text.
    pub(crate) fn sync_details(&self) -> Option<String> {
        self.record.folder.as_ref()?;
        let synced = &self.synced;
        if let Some(said) = synced.database() {
            return Some(said.to_owned());
        }
        if let Some(Away::Unavailable(not_shown)) = &synced.away {
            return Some(not_shown.details.clone());
        }
        let view = synced.view.as_ref().filter(|_| synced.running)?;
        match &view.state {
            State::Folder(Problem::Unreadable(said))
            | State::Waiting {
                reason: Waiting::Failed(said),
                ..
            } => Some(said.clone()),
            State::Folder(Problem::FileSystem(name)) => Some((*name).to_owned()),
            State::Folder(Problem::OnDemand(error)) => Some(error.to_string()),
            _ => view.trash.as_ref().map(|trash| trash.reason.clone()),
        }
    }

    /// What `SyncProgress` answers.
    pub(crate) fn progress(&self) -> SyncProgress {
        let synced = &self.synced;
        let mut progress = SyncProgress {
            total_files: synced.total_files,
            ..SyncProgress::default()
        };
        let folder = self.record.folder.as_ref();
        let fetches = folder.map_or_else(Vec::new, |folder| self.sync.shelf.fetches(folder));
        let view = synced.view.as_ref().filter(|_| synced.running);
        let known = view.map_or(&[][..], |view| &view.transfers);
        // What a program opened. What the engine wants itself is among its own transfers too.
        let opened: Vec<_> = (fetches.iter())
            .filter(|(_, fetch)| known.iter().all(|transfer| !is_of(transfer, fetch)))
            .map(|(number, fetch)| opened_file(*number, fetch))
            .collect();
        let count = |count: usize| u64::try_from(count).unwrap_or(u64::MAX);
        let Some(view) = view else {
            progress.downloading = count(opened.len());
            progress.transfers = opened;
            progress.transfers.truncate(TRANSFERS_MAX);
            progress.more_transfers =
                (progress.downloading).saturating_sub(count(progress.transfers.len()));
            return progress;
        };
        let up = view.transfers.iter().filter(|one| one.is_upload).count();
        progress.downloading =
            count(view.transfers.len() - up + view.queued.saturating_sub(view.queued_up));
        progress.uploading = count(up + view.queued_up);
        progress.applying = count(view.changes);
        // 0 says as much as "not known", also to a window of an older version: it then names no amount.
        let left = view.bytes_left.and_then(|left| {
            (opened.iter()).try_fold(left, |left, one| {
                Some(left.saturating_add(one.size?.saturating_sub(one.done)))
            })
        });
        progress.bytes_left = left.unwrap_or(0);
        progress.confirming = count(view.confirming);
        progress.metered_files = count(view.large_files);
        progress.metered_bytes = view.large_bytes;
        let beside = count(opened.len());
        // What a program waits for comes first.
        let others = view.transfers.iter();
        progress.transfers = opened
            .into_iter()
            .chain(others.map(|transfer| {
                let (folder, name) = parts(&transfer.path);
                let mut waited_for = fetches.iter().filter(|(_, fetch)| fetch.program.is_some());
                let waited_for = waited_for.find(|(_, fetch)| is_of(transfer, fetch));
                Transfer {
                    name,
                    folder,
                    direction: if transfer.is_upload {
                        Direction::Upload
                    } else {
                        Direction::Download
                    },
                    done: transfer.received,
                    size: transfer.total,
                    queued: false,
                    fetch: waited_for.map(|(number, _)| *number),
                    opened_by: waited_for
                        .and_then(|(_, fetch)| fetch.program.as_deref())
                        .map(plain),
                }
            }))
            .take(TRANSFERS_MAX)
            .collect();
        progress.more_transfers = (progress.downloading + progress.uploading + beside)
            .saturating_sub(count(progress.transfers.len()));
        // Only when every file was looked at is one that is not on its way known to be here.
        if matches!(view.state, State::Syncing | State::UpToDate) {
            progress.synced_files = synced.total_files.map(|total| {
                total
                    .saturating_sub(progress.downloading)
                    // Some of these may be here and wait to be sent: too few is no false promise.
                    .saturating_sub(progress.metered_files)
                    // Changes on both sides that are still to be made: which of them are about files is not told.
                    .saturating_sub(progress.applying)
                    .saturating_sub(
                        (synced.to_fix + synced.to_review + synced.files_waiting)
                            .saturating_sub(synced.none_missing),
                    )
            });
        }
        // Those are synced all the same: only their content comes.
        progress.downloading += beside;
        progress
    }
}

/// Whether the engine's `transfer` is what brings `fetch`.
fn is_of(transfer: &asya_drive_engine::Transfer, fetch: &Fetch) -> bool {
    !transfer.is_upload && fetch.path.as_deref() == Some(&transfer.path)
}

/// A file that is being downloaded because a program opened it.
fn opened_file(number: u64, fetch: &Fetch) -> Transfer {
    let (folder, name) = parts(fetch.path.as_deref().unwrap_or(Path::new("")));
    Transfer {
        name,
        folder,
        direction: Direction::Download,
        done: fetch.written,
        size: Some(fetch.size),
        queued: false,
        fetch: Some(number),
        opened_by: fetch.program.as_deref().map(plain),
    }
}

/// A program's name as text that shows nothing else: a program calls itself as it likes.
pub(crate) fn plain(name: &str) -> String {
    let letters = name
        .chars()
        .filter(|letter| !letter.is_control() && !turns_text(*letter));
    letters.take(64).collect()
}

/// The name a stop has on the interface.
pub(crate) fn stop_id(stop: &Stop) -> String {
    format!("{:032x}", stop.id)
}

/// The folder more than half of the stop's files are in, as deep as that goes.
fn main_folder(stop: &Stop) -> Option<String> {
    let mut within: Vec<String> = stop.files.iter().map(|file| parts(&file.path).0).collect();
    // Part by part, so what is in a folder stands together: `a-b` sorts between `a` and `a/c`.
    within.sort_unstable_by(|one, other| one.split('/').cmp(other.split('/')));
    // Sorted, the files of any folder with more than half of them include the middle one.
    let middle = within.get(within.len() / 2)?;
    let mut folder = middle.as_str();
    while !folder.is_empty() {
        let inside = within
            .iter()
            .filter(|path| {
                path.strip_prefix(folder)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
            .count();
        if inside * 2 > within.len() {
            return Some(folder.to_owned());
        }
        folder = folder.rsplit_once('/').map_or("", |(above, _)| above);
    }
    None
}

/// The answers a stop takes, the recommended one first. The engine refuses the others too.
pub(crate) fn stop_choices(reason: Reason, two_way: TwoWay) -> Vec<StopChoice> {
    match reason {
        // Kept here before the engine sends anything, they are merged as soon as it does: they come back
        // either way.
        Reason::TooMany if two_way.agreed => {
            vec![StopChoice::BringBack, StopChoice::ApplyDeletions]
        }
        Reason::TooMany => vec![StopChoice::KeepHere, StopChoice::ApplyDeletions],
        Reason::LooksEmpty if two_way.agreed && two_way.begun => vec![StopChoice::BringBack],
        Reason::LooksEmpty => Vec::new(),
    }
}

/// How far an account is with sending what is changed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TwoWay {
    /// The user agreed.
    pub(crate) agreed: bool,
    /// The engine does it: it has merged both sides since.
    pub(crate) begun: bool,
}

/// Where the files disappeared: what would be deleted on one side is gone from the other.
fn side(stop: &Stop) -> StopSide {
    match stop.deletes {
        Whose::Here => StopSide::Remote,
        Whose::There => StopSide::Local,
    }
}

fn reason(stop: &Stop) -> StopReason {
    match stop.reason {
        Reason::TooMany => StopReason::Limit,
        Reason::LooksEmpty => StopReason::LooksEmpty,
    }
}

/// The stop as the interface gives it while it waits for the user; the account's drive keeps what is deleted there for `kept_days`
/// ([`retention_days`]).
pub(crate) fn safety_stop(stop: &Stop, two_way: TwoWay, kept_days: Option<u32>) -> SafetyStop {
    let count = u64::try_from(stop.files.len()).unwrap_or(u64::MAX);
    let synced = u64::try_from(stop.synced).unwrap_or(u64::MAX).max(1);
    let percent = u128::from(count) * 100 / u128::from(synced);
    let side = side(stop);
    let online = stop.files.iter().map(|file| file.online.map(u64::from));
    SafetyStop {
        id: stop_id(stop),
        side,
        reason: reason(stop),
        count,
        percent: u32::try_from(percent.min(100)).unwrap_or(100),
        online_only: online.sum(),
        main_folder: main_folder(stop),
        limit_percent: LIMIT_PERCENT.into(),
        limit_files: if stop.may_be_hidden {
            u64::try_from(DOUBTED_FILES).unwrap_or(u64::MAX)
        } else {
            LIMIT_FILES.into()
        },
        retention_days: kept_days.filter(|_| side == StopSide::Local),
        choices: stop_choices(stop.reason, two_way),
        answered: false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
pub(crate) mod tests {
    use std::time::Duration;

    use asya_drive_engine::{StopFile, Writes};
    use asya_drive_state::ItemId;

    use super::*;
    use crate::{
        file::{
            DatabaseEvent, SignedOut, SignedOutRecord, TreeNoticeRecord,
            tests::{google_record, personal_identity, record},
        },
        provider::google_identity,
        shared::Account,
        syncing::record::tests::folder,
    };

    const BOTH_WAYS: TwoWay = TwoWay {
        agreed: true,
        begun: true,
    };
    const ONLY_DOWN: TwoWay = TwoWay {
        agreed: false,
        begun: false,
    };

    /// What an engine in `state` shows.
    pub(crate) fn view(state: State) -> View {
        View {
            state,
            transfers: Vec::new(),
            queued: 0,
            bytes_left: Some(0),
            queued_up: 0,
            changes: 0,
            large_files: 0,
            large_bytes: 0,
            trashed_bytes: 0,
            issues: Arc::default(),
            issues_known: true,
            stop: None,
            confirming: 0,
            trash: None,
            last_sync: None,
            last_sync_revision: None,
            activity: Arc::default(),
            feed_wanted: 0,
            writes: Writes::Allowed,
        }
    }

    /// A safety stop about `paths`, of `synced` files.
    pub(crate) fn stop(paths: &[&str], synced: usize) -> Stop {
        let files = paths.iter().enumerate().map(|(n, path)| StopFile {
            id: ItemId::new(&format!("F{n}")).unwrap(),
            path: path.into(),
            online: Some(n % 2 == 1),
        });
        Stop {
            id: 7,
            deletes: Whose::Here,
            reason: Reason::TooMany,
            files: Arc::new(files.collect()),
            synced,
            answered: false,
            may_be_hidden: false,
        }
    }

    fn live(state: State) -> Account {
        let mut live = Account::new(record(1));
        live.record.folder = Some(folder("/home/ada/OneDrive"));
        live.synced.running = true;
        live.synced.view = Some(Arc::new(view(state)));
        live
    }

    fn shown(live: &Account) -> AccountState {
        live.entry().status().state
    }

    #[test]
    fn the_first_state_that_holds_is_shown() {
        let mut live = live(State::UpToDate);
        assert_eq!(shown(&live), AccountState::UpToDate);
        // From the last in the order to the first.
        live.tree.view().lasting = Some(TreeProblem::Throttled);
        assert_eq!(shown(&live), AccountState::Waiting);
        assert_eq!(live.entry().status().problem, Some(TreeProblem::Throttled));
        live.last_error = Some(StorageError::Offline);
        assert_eq!(shown(&live), AccountState::Offline);
        live.record.paused = true;
        assert_eq!(shown(&live), AccountState::Paused);
        live.tree.view().lasting = Some(TreeProblem::DriveNotFound);
        assert_eq!(shown(&live), AccountState::Waiting);
        live.synced.view = Some(Arc::new(view(State::DiskFull)));
        assert_eq!(shown(&live), AccountState::DiskFull);
        live.synced.view = Some(Arc::new(view(State::Folder(Problem::Newer))));
        assert_eq!(shown(&live), AccountState::FolderProblem);
        assert_eq!(
            live.entry().status().folder_problem,
            Some(FolderProblem::OtherTime)
        );
        let error = asya_drive_engine::OnDemandError::NotAvailable;
        let state = State::Folder(Problem::OnDemand(error));
        let before = live.synced.view.replace(Arc::new(view(state)));
        assert_eq!(shown(&live), AccountState::FilesUnavailable);
        assert_eq!(
            live.entry().status().files_unavailable,
            Some(FilesUnavailable::System)
        );
        live.synced.view = before;
        live.synced.folder = Some(FolderProblem::DiskNotConnected);
        assert_eq!(
            live.entry().status().folder_problem,
            Some(FolderProblem::DiskNotConnected)
        );
        live.record.folder.as_mut().unwrap().state = FolderState::Again;
        live.record.tree_notice = Some(TreeNoticeRecord {
            what: DatabaseEvent::Replaced,
            at: 1,
        });
        assert_eq!(shown(&live), AccountState::SetupAgain);
        assert_eq!(live.entry().status().notice, Some(TreeNotice::Replaced));
        live.synced.failed = Some("the journal".to_owned());
        assert_eq!(shown(&live), AccountState::Database);
        assert_eq!(
            live.entry().problem().details.as_deref(),
            Some("the journal")
        );
        live.tree.view().lasting = Some(TreeProblem::DatabaseNewer);
        assert_eq!(shown(&live), AccountState::DatabaseNewer);
        live.own.replaced_by = Some(record(1).identity);
        assert_eq!(shown(&live), AccountState::DriveReplaced);
        live.own.signed_out = Some(SignedOutRecord::new(SignedOut::Ended, "x"));
        assert_eq!(shown(&live), AccountState::SignedOut);
        let mut stopped = view(State::SafetyStop);
        stopped.stop = Some(stop(&["a"], 1));
        live.synced.view = Some(Arc::new(stopped));
        // Nobody could carry out an answer while the database cannot be used.
        assert_eq!(shown(&live), AccountState::SignedOut);
        live.tree.view().lasting = None;
        assert_eq!(shown(&live), AccountState::SignedOut);
        live.synced.failed = None;
        assert_eq!(shown(&live), AccountState::SafetyStop);
        // An engine that ended has no stop, and no state of its own.
        live.synced.running = false;
        assert_eq!(shown(&live), AccountState::SignedOut);
    }

    /// A stop from before a restart is asked about while the drive cannot be reached, and while the engine
    /// has not looked at anything yet.
    #[test]
    fn a_safety_stop_goes_before_what_the_engine_waits_for() {
        let offline = State::Waiting {
            reason: Waiting::Offline,
            retry_in: Duration::from_secs(5),
        };
        for state in [offline, State::GettingReady(EnginePhase::Listing)] {
            let mut live = live(state.clone());
            live.synced.waiting = waits_for(&state);
            live.last_error = Some(StorageError::Offline);
            assert_eq!(shown(&live), AccountState::Offline);
            let mut now = view(state);
            now.stop = Some(stop(&["a", "b"], 10));
            live.synced.view = Some(Arc::new(now));
            assert_eq!(shown(&live), AccountState::SafetyStop);
            let told = live.stop_in_short().map(|(id, _, _, count)| (id, count));
            assert_eq!(told, Some((7, 2)));
            // With an answer there is nothing left to tell, unless it is another stop.
            live.synced.answered = Some(7);
            assert!(live.stop_in_short().is_none());
            assert_eq!(shown(&live), AccountState::Offline);
            live.synced.answered = Some(6);
            assert!(live.stop_in_short().is_some());
        }
    }

    /// The disk is not connected, say, or the database is damaged: an answer would do nothing now. The
    /// question stands, and is shown again once that is over.
    #[test]
    fn what_keeps_an_answer_from_being_carried_out_goes_before_the_safety_stop() {
        let mut live = live(State::SafetyStop);
        let mut show = |state| {
            let mut now = view(state);
            now.stop = Some(stop(&["a", "b"], 10));
            live.synced.view = Some(Arc::new(now));
            assert!(live.synced.stop().is_some());
            shown(&live)
        };
        let missing = State::Folder(Problem::Missing);
        assert_eq!(show(missing), AccountState::FolderProblem);
        let database = State::Database("the journal".to_owned());
        assert_eq!(show(database), AccountState::Database);
        assert_eq!(show(State::DiskFull), AccountState::SafetyStop);
        assert_eq!(show(State::SafetyStop), AccountState::SafetyStop);
        for (problem, state) in [
            (TreeProblem::Database, AccountState::Database),
            (TreeProblem::DatabaseNewer, AccountState::DatabaseNewer),
            (TreeProblem::Throttled, AccountState::SafetyStop),
        ] {
            live.tree.view().lasting = Some(problem);
            assert_eq!(shown(&live), state);
        }
    }

    /// With an answer nothing waits for the user, and what they choose meanwhile says what it waits for.
    #[test]
    fn an_answered_safety_stop_is_what_choices_wait_for() {
        let mut now = view(State::Syncing);
        now.stop = Some(Stop {
            answered: true,
            ..stop(&["a", "b"], 10)
        });
        let mut live = live(State::Syncing);
        assert_eq!(live.entry().syncing_waits_for(), None);
        live.synced.view = Some(Arc::new(now.clone()));
        assert_eq!(shown(&live), AccountState::Syncing);
        assert!(live.synced.stop().is_none() && live.stop_in_short().is_none());
        assert!(
            live.synced
                .last_stop()
                .is_some_and(|(_, answered)| answered)
        );
        let waits = |live: &Account| {
            (
                live.entry().syncing_waits_for(),
                live.entry().leaving_waits_for(),
            )
        };
        let answer = Some(LeavingWait::StopAnswer);
        assert_eq!(waits(&live), (answer, answer));
        // What the user can do something about, or knows already, goes before it.
        now.trash = Some(asya_drive_engine::TrashTrouble {
            reason: "full".to_owned(),
            waiting: 1,
        });
        live.synced.view = Some(Arc::new(now));
        assert_eq!(waits(&live), (answer, Some(LeavingWait::Trash)));
        live.last_error = Some(StorageError::Offline);
        let offline = Some(LeavingWait::Offline);
        assert_eq!(waits(&live), (offline, offline));
        // The engine ended, and the answer with it.
        live.last_error = None;
        live.synced.running = false;
        assert_eq!(waits(&live), (None, None));
    }

    /// A number that nobody knows yet is not 0.
    #[test]
    fn what_does_not_sync_is_counted_only_once_it_is_known() {
        let mut live = live(State::GettingReady(EnginePhase::Listing));
        let counts = |live: &Account| {
            let status = live.entry().status();
            [
                status.files_to_fix,
                status.files_to_review,
                status.files_waiting,
            ]
        };
        assert_eq!(counts(&live), [None; 3]);
        live.synced.issues_known = true;
        assert_eq!(counts(&live), [Some(0); 3]);
        live.synced.to_fix = 2;
        // The engine ended: what it told of is still so.
        live.synced.running = false;
        assert_eq!(counts(&live), [Some(2), Some(0), Some(0)]);
    }

    /// Nothing moves but large files, which wait for another network.
    #[test]
    fn a_metered_network_is_what_large_files_wait_for() {
        let mut now = view(State::Syncing);
        now.large_files = 2;
        now.large_bytes = 1 << 30;
        let mut live = live(State::Syncing);
        live.synced.view = Some(Arc::new(now.clone()));
        live.synced.total_files = Some(10);
        assert_eq!(shown(&live), AccountState::Metered);
        let progress = live.progress();
        assert_eq!(
            (progress.metered_files, progress.metered_bytes),
            (2, 1 << 30)
        );
        assert_eq!(progress.synced_files, Some(8));
        assert!(!live.synced.has_nothing_on_its_way());
        // The provider's trouble comes after it in the order, its wish to wait before it.
        live.synced.waiting = Some(TreeProblem::Provider);
        assert_eq!(shown(&live), AccountState::Metered);
        live.synced.waiting = Some(TreeProblem::Throttled);
        assert_eq!(shown(&live), AccountState::Waiting);
        live.synced.waiting = None;
        // Small ones still go.
        now.queued = 1;
        live.synced.view = Some(Arc::new(now.clone()));
        assert_eq!(shown(&live), AccountState::Syncing);
        // It does not look yet.
        now.queued = 0;
        now.state = State::GettingReady(EnginePhase::Scanning);
        live.synced.view = Some(Arc::new(now));
        assert_eq!(shown(&live), AccountState::GettingReady);
    }

    #[test]
    fn an_account_without_a_folder_is_as_it_was() {
        let mut live = live(State::Syncing);
        live.record.folder = None;
        live.record.paused = true;
        live.tree.view().lasting = Some(TreeProblem::Offline);
        assert_eq!(shown(&live), AccountState::SetupNotFinished);
        assert!(!live.entry().summary().setup_finished);
        assert_eq!(live.sync_details(), None);
    }

    #[test]
    fn a_short_wait_is_not_shown() {
        let wait = State::Waiting {
            reason: Waiting::Throttled,
            retry_in: Duration::from_secs(5),
        };
        let mut live = live(wait);
        live.synced.working = Some(State::Syncing);
        assert_eq!(shown(&live), AccountState::Syncing);
        live.synced.waiting = Some(TreeProblem::Throttled);
        live.synced.retry_at = Some(99);
        let status = live.entry().status();
        assert_eq!(status.state, AccountState::Waiting);
        assert_eq!(status.retry_at, Some(99));
        live.synced = Synced::default();
        assert_eq!(live.entry().status().phase, Some(Phase::Listing));
    }

    #[test]
    fn progress_counts_what_is_left() {
        let mut live = live(State::Syncing);
        let mut now = view(State::Syncing);
        now.transfers = (0..=TRANSFERS_MAX)
            .map(|n| asya_drive_engine::Transfer {
                path: format!("a/{n}").into(),
                is_upload: n == 1,
                received: 1,
                total: Some(2),
            })
            .collect();
        now.queued = 9;
        now.queued_up = 4;
        now.changes = 2;
        now.bytes_left = Some(77);
        live.synced.view = Some(Arc::new(now));
        live.synced.total_files = Some(100);
        live.synced.to_fix = 3;
        let progress = live.progress();
        assert_eq!((progress.downloading, progress.uploading), (55, 5));
        assert_eq!(progress.applying, 2);
        assert_eq!(progress.transfers.len(), TRANSFERS_MAX);
        assert_eq!(progress.more_transfers, 10);
        // What is to be uploaded is on this computer; the changes still to be made may be about any of the others.
        assert_eq!(progress.synced_files, Some(40));
        assert_eq!(progress.bytes_left, 77);
        assert_eq!(progress.transfers[0].folder, "a");
        assert_eq!(progress.transfers[0].direction, Direction::Download);
        assert_eq!(progress.transfers[1].direction, Direction::Upload);
        // And so is what only does not reach the drive.
        live.synced.none_missing = 1;
        assert_eq!(live.progress().synced_files, Some(41));
        // Nor is one missing for what only asks or tells.
        let before = live.synced.counts();
        live.synced.to_review = 4;
        assert_ne!(live.synced.counts(), before, "whoever shows it is told");
        live.synced.none_missing = 5;
        assert_eq!(live.progress().synced_files, Some(41));
        // Without the size of each file no amount is named.
        let mut unsized_file = View::clone(live.synced.view.as_ref().unwrap());
        unsized_file.bytes_left = None;
        live.synced.view = Some(Arc::new(unsized_file));
        assert_eq!(live.progress().bytes_left, 0);
        live.synced.running = false;
        let ended = live.progress();
        assert_eq!((ended.downloading, ended.synced_files), (0, None));
        assert_eq!(ended.total_files, Some(100));
    }

    #[test]
    fn a_stop_names_the_folder_most_files_are_in() {
        let of = |paths: &[&str]| main_folder(&stop(paths, 10));
        assert_eq!(of(&["p/a/1", "p/a/2", "p/b/3", "x"]).as_deref(), Some("p"));
        assert_eq!(of(&["p/a/1", "p/a/2", "p/3"]).as_deref(), Some("p/a"));
        assert_eq!(of(&["p/1", "pq/2"]), None);
        assert_eq!(of(&["1", "2", "p/3"]), None);
        assert_eq!(
            of(&["p/1", "p-x/1", "p-x/2", "p/a/1", "p/2"]).as_deref(),
            Some("p")
        );
        let shown = safety_stop(&stop(&["a", "b"], 7), ONLY_DOWN, Some(30));
        assert_eq!((shown.count, shown.percent), (2, 28));
        assert_eq!(shown.online_only, Some(1));
        // After a start nobody knows yet.
        let mut before = stop(&["a", "b"], 7);
        Arc::make_mut(&mut before.files)[0].online = None;
        let shown_then = safety_stop(&before, ONLY_DOWN, None);
        assert_eq!(shown_then.online_only, None);
        // Where the files may only be hidden from the account, fewer are asked about.
        assert_eq!(shown.limit_files, u64::from(LIMIT_FILES));
        before.may_be_hidden = true;
        assert_eq!(safety_stop(&before, ONLY_DOWN, None).limit_files, 20);
        assert_eq!(shown.id, format!("{:032x}", 7));
    }

    /// Which side, and what is offered, depends on where the files are still there and on whether
    /// they can be uploaded.
    #[test]
    fn a_stop_offers_what_can_be_done() {
        use StopChoice::{ApplyDeletions, BringBack, KeepHere};
        let empty = Stop {
            reason: Reason::LooksEmpty,
            ..stop(&["a"], 1)
        };
        let many = stop(&["a"], 1);
        let begins = TwoWay {
            begun: false,
            ..BOTH_WAYS
        };
        let of = |stop: &Stop, two_way| {
            let shown = safety_stop(stop, two_way, Some(30));
            assert_eq!((shown.side, shown.retention_days), (StopSide::Remote, None));
            shown.choices
        };
        assert_eq!(of(&many, BOTH_WAYS), [BringBack, ApplyDeletions]);
        assert_eq!(of(&many, begins), [BringBack, ApplyDeletions]);
        assert_eq!(of(&many, ONLY_DOWN), [KeepHere, ApplyDeletions]);
        assert_eq!(of(&empty, BOTH_WAYS), [BringBack]);
        // The engine would refuse it.
        assert_eq!(of(&empty, begins), Vec::new());
        assert_eq!(of(&empty, ONLY_DOWN), Vec::new());
        let here = Stop {
            deletes: Whose::There,
            ..many
        };
        for (identity, days) in [
            (record(1).identity, None),
            (google_identity(1, Some("ROOT1")), Some(30)),
            (personal_identity(), Some(30)),
        ] {
            let shown = safety_stop(&here, BOTH_WAYS, retention_days(&identity));
            assert_eq!((shown.side, shown.retention_days), (StopSide::Local, days));
            assert_eq!(shown.choices, [BringBack, ApplyDeletions]);
        }
    }

    #[test]
    fn a_google_account_says_what_its_sign_in_and_its_project_need() {
        use asya_drive_ipc::types::{Expiry, codes};

        let mut live = Account::new(google_record(1, None));
        let status = live.entry().status();
        assert_eq!(status.state, AccountState::SetupNotFinished);
        assert_eq!(status.sign_in_ends, Some(1_700_604_800));
        assert_eq!(status.expiry, Some(Expiry::TestingOrTimeLimit));
        assert_eq!(status.problem, None);
        live.api_off = true;
        assert_eq!(
            live.entry().status().problem,
            Some(TreeProblem::ApiNotEnabled)
        );

        // With a folder it waits for the API too.
        live.record.folder = Some(folder("/home/ada/Google Drive"));
        assert_eq!(shown(&live), AccountState::Waiting);
        assert_eq!(
            live.entry().status().problem,
            Some(TreeProblem::ApiNotEnabled)
        );
        assert!(!live.entry().wish().may_run);

        // A daemon that does not work with Google says so, with a folder and without.
        live.api_off = false;
        live.last_error = Some(StorageError::ProviderNotOffered);
        let not_offered = Some(TreeProblem::ProviderNotOffered);
        assert_eq!(shown(&live), AccountState::Waiting);
        assert_eq!(live.entry().status().problem, not_offered);
        let folder = live.record.folder.take();
        assert_eq!(shown(&live), AccountState::SetupNotFinished);
        assert_eq!(live.entry().status().problem, not_offered);
        live.record.folder = folder;

        let mut signed_out = SignedOutRecord::new(SignedOut::Expired, "x");
        signed_out.expiry = Some(Expiry::TimeLimit);
        live.own.signed_out = Some(signed_out);
        let status = live.entry().status();
        assert_eq!(status.state, AccountState::SignedOut);
        assert_eq!(status.reason, Some(StatusReason::Expired));
        assert_eq!(status.expiry, Some(Expiry::TimeLimit));
        assert_eq!(status.sign_in_ends, None);
        // The daemon does not work with Google still, with a folder and without.
        assert_eq!(status.problem, not_offered);
        let folder = live.record.folder.take();
        assert_eq!(shown(&live), AccountState::SignedOut);
        assert_eq!(live.entry().status().problem, not_offered);
        live.record.folder = folder;
        // Where it does, being signed out is all there is to say.
        live.last_error = None;
        live.api_off = true;
        assert_eq!(live.entry().status().problem, None);

        let mut refused = SignedOutRecord::new(SignedOut::ClientRefused, "x");
        refused.client_problem = Some(codes::CLIENT_DELETED.to_owned());
        live.own.signed_out = Some(refused);
        let status = live.entry().status();
        assert_eq!(
            status.client_problem.as_deref(),
            Some(codes::CLIENT_DELETED)
        );
        assert_eq!(status.expiry, None);
        // Another state is shown first: what is wrong with the client waits.
        live.store_refused(Some(crate::status::StoreBlock::Locked), "x".to_owned());
        assert_eq!(live.entry().status().state, AccountState::KeyringLocked);
        assert_eq!(live.entry().status().client_problem, None);
    }

    /// An engine never runs on once the user's word is another.
    #[test]
    fn the_engine_begins_anew_when_changes_go_both_ways() {
        let mut live = live(State::UpToDate);
        let before = live.entry().wish();
        assert!(!before.two_way);
        live.record.folder.as_mut().unwrap().two_way = true;
        assert_ne!(live.entry().wish(), before);
        live.record.folder = None;
        assert!(!live.entry().wish().two_way);
    }
}
