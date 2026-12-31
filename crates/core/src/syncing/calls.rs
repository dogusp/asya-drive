//! The interface's calls about an account that syncs: what is shown, pausing, the safety stop, and
//! the file manager. The steps that change the folder are in [`super::setup`].

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_engine::{Answered, LinkAnswer as Wanted, Verdict};
use asya_drive_gdrive as google;
use asya_drive_ipc::{
    DaemonError, Event,
    types::{
        ActivityPage, IssueGroup, IssuePage, IssueSection, LinkAnswer, SafetyStop, ShowResult,
        StopAnswer, StopChoice, StopFilePage, StopSort, SyncIssues, SyncProgress, SyncRootStatus,
        TrashProblem,
    },
};
use asya_drive_log::chain;
use asya_drive_state::{DriveId, ItemId};
use tracing::{debug, info};

use super::{
    AccountSync, disk, issues,
    setup::{blocking, failed, no_answer, no_folder},
    shown::{TwoWay, safety_stop, stop_choices, stop_id},
    stops,
};
use crate::{
    Running,
    provider::Service,
    shared::{Entry, Live},
    sites::Permission,
    tree::TreeError,
    unknown_account,
};

/// Where the trash of a Google Drive is seen in a browser.
const GOOGLES_TRASH: &str = "https://drive.google.com/drive/trash";

/// The documents a call names, as the state database has them.
fn documents(items: &[String]) -> Result<Vec<ItemId>, DaemonError> {
    let ids = items.iter().map(|id| ItemId::new(id));
    ids.collect::<Result<_, _>>().map_err(|_| no_such_item())
}

fn no_such_item() -> DaemonError {
    DaemonError::InvalidArgument("no file that does not sync has this id".to_owned())
}

/// Without an engine, or before it knows, nobody can say whether a document waits, or try something again:
/// that is no answer of none.
fn not_syncing() -> DaemonError {
    DaemonError::NotSyncing(
        "the account doesn't sync at the moment, or only begins to, so nothing was done".to_owned(),
    )
}

/// Notes that the engine tries again `now`; false when it did less than `gap` ago.
fn may_retry(last: &mut Option<Instant>, now: Instant, gap: Duration) -> bool {
    let may = last.is_none_or(|at| now.saturating_duration_since(at) >= gap);
    if may {
        *last = Some(now);
    }
    may
}

fn size(limit: u32) -> usize {
    usize::try_from(limit).unwrap_or(usize::MAX)
}

impl Running {
    /// Reads something of an account that has a sync folder.
    fn syncing<T>(
        &self,
        account: &str,
        pick: impl FnOnce(&Entry<'_>) -> T,
    ) -> Result<T, DaemonError> {
        self.visible(account, |live| {
            live.record.folder.is_some().then(|| pick(live))
        })?
        .ok_or_else(no_folder)
    }

    /// Asks the account's engine for something it does with the folder: `NotSyncing` without one, before it
    /// knows what does not sync (for a moment at its start, and while its journal cannot be read), and while
    /// the folder cannot be used, when it does nothing and does not know how things are there. One that is
    /// about to end, as after a pause, would forget what it was asked.
    fn at_the_engine<T>(
        &self,
        account: &str,
        ask: impl FnOnce(&AccountSync) -> Option<T>,
    ) -> Result<T, DaemonError> {
        self.syncing(account, |live| {
            let is_at_work = live.wish().may_run && !live.synced.has_folder_problem();
            is_at_work.then(|| ask(&live.sync)).flatten()
        })?
        .ok_or_else(not_syncing)
    }

    /// The path of the account's sync folder.
    fn folder_path(&self, account: &str) -> Result<PathBuf, DaemonError> {
        self.visible(account, |live| {
            let folder = live.record.folder.as_ref();
            folder.map(|folder| folder.folder().to_owned())
        })?
        .ok_or_else(no_folder)
    }

    /// Where the account's files are on the disk: with files on demand not where the user sees them.
    fn files_path(&self, account: &str) -> Result<PathBuf, DaemonError> {
        self.visible(account, |live| {
            let folder = live.record.folder.as_ref();
            folder.map(|folder| folder.files().to_owned())
        })?
        .ok_or_else(no_folder)
    }

    /// Runs `work`, which touches the account's folder `root`; `Busy` when its disk does not answer in
    /// time. However often it is called, such a disk keeps one thread.
    pub(super) async fn in_folder<T: Send + 'static>(
        &self,
        root: PathBuf,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, DaemonError> {
        let limit = self.shared.env.timing.engine_end;
        self.in_folder_within(limit, root, work).await
    }

    /// As [`in_folder`](Self::in_folder), with a time of the caller's.
    pub(super) async fn in_folder_within<T: Send + 'static>(
        &self,
        limit: Duration,
        root: PathBuf,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, DaemonError> {
        tokio::time::timeout(limit, self.shared.looks.run(root, work))
            .await
            .map_err(|_| no_answer())?
            .map_err(|error| failed(&error))
    }

    /// Where the journal of the engine is that syncs the account's folder, or did.
    fn journal_of(&self, account: &str, live: &Entry<'_>) -> Option<PathBuf> {
        let folder = live.record.folder.as_ref()?;
        let key = super::journal_key(&folder.marker, live.drive_id()?);
        Some(super::journal(&self.shared, account, &key))
    }

    /// The disk and the trash of the account's folder. While no engine runs, also before the first one of
    /// this run, what is in the trash is read from the last one's journal.
    pub(crate) async fn sync_root_status(
        &self,
        account: &str,
    ) -> Result<SyncRootStatus, DaemonError> {
        let path = self.files_path(account)?;
        let (known, waiting, last_trashed, journal, two_way) = self.syncing(account, |live| {
            let view = live.synced.view.as_ref().filter(|_| live.synced.running);
            let trouble = view.and_then(|view| view.trash.as_ref());
            (
                live.synced.trash.clone().filter(|_| trouble.is_some()),
                trouble.map_or(0, |trouble| trouble.waiting),
                // The last figure there was, while no engine runs.
                live.synced.view.as_ref().map(|view| view.trashed_bytes),
                (!live.synced.running)
                    .then(|| self.journal_of(account, live))
                    .flatten(),
                live.is_two_way(),
            )
        })?;
        let shared = Arc::clone(&self.shared);
        let looked = self.in_folder(path.clone(), move || {
            // The disk of the folder itself: what is above it may be on another.
            let room = path.is_dir().then(|| disk::Room::of(&path)).flatten();
            let trash = disk::trash(&path, &shared.env.machine.data_home);
            let trashed = journal.and_then(|journal| {
                asya_drive_engine::trashed_bytes(&journal)
                    .inspect_err(|error| {
                        debug!(error = %chain(error), "cannot read what is in the trash from a journal");
                    })
                    .ok()
            });
            (room, trash.filter(|_| room.is_some()), trashed)
        });
        let (room, trash, trashed) = match looked.await {
            // The rest is known all the same.
            Err(DaemonError::Busy(_)) => (None, None, None),
            looked => looked?,
        };
        let found = trash.map(|why| match why {
            disk::NoTrash::Missing(command) => (TrashProblem::NoTrash, command),
            disk::NoTrash::OutOfReach => (TrashProblem::OutOfReach, None),
        });
        let (problem, command) = known.or(found).unzip();
        Ok(SyncRootStatus {
            free_bytes: room.map(|room| room.free),
            disk_bytes: room.map(|room| room.size),
            low_space: room.is_some_and(disk::Room::is_low),
            trashed_bytes: trashed.or(last_trashed),
            trash_problem: problem,
            trash_waiting: u64::try_from(waiting).unwrap_or(u64::MAX),
            trash_command: command.flatten(),
            two_way,
        })
    }

    /// What is changed in the account's folder reaches the drive from now on: the user agreed. An
    /// account that syncs both ways already is left alone. `Busy` when its engine does not end in time.
    pub(crate) async fn sync_both_ways(&self, account: &str) -> Result<(), DaemonError> {
        // No setup exchanges the folder's record meanwhile.
        let _turn = self.shared.setups.lock().await;
        if self.syncing(account, |live| live.is_two_way())? {
            return Ok(());
        }
        // Nothing is uploaded on a word that is not written down.
        let sync = self.syncing(account, |live| Arc::clone(&live.sync))?;
        let _still = self.hold(&sync).await?;
        let set = |two_way| {
            self.shared.update(account, |live| {
                if let Some(folder) = &mut live.record.folder {
                    folder.two_way = two_way;
                }
            })
        };
        set(true);
        if let Err(error) = self.shared.persist().await {
            // A disk can say that a write failed which reached it, as one of another computer whose answer was lost. After a
            // crash the file would count, so it counts now.
            let (file, id) = (self.shared.file(), account.to_owned());
            let is_written = blocking(move || file.syncs_both_ways(&id))
                .await
                .unwrap_or(false);
            if !is_written {
                set(false);
            }
            // Whatever the file holds after the failure, it gets what is true.
            self.shared.persist_until_written();
            if !is_written {
                return Err(DaemonError::Failed(format!(
                    "cannot write the account file: {}",
                    chain(&error)
                )));
            }
        }
        info!(account = %account, "an account that only downloaded syncs both ways");
        self.shared.emit(Event::AccountChanged(account.to_owned()));
        Ok(())
    }

    pub(crate) fn sync_progress(&self, account: &str) -> Result<SyncProgress, DaemonError> {
        self.syncing(account, |live| live.progress())
    }

    pub(crate) fn activity(
        &self,
        account: &str,
        before: Option<u64>,
        limit: u32,
    ) -> Result<ActivityPage, DaemonError> {
        self.syncing(account, |live| live.synced.log.page(before, size(limit)))
    }

    pub(crate) fn sync_issues(&self, account: &str) -> Result<SyncIssues, DaemonError> {
        self.syncing(account, |live| {
            let folder = live.record.folder.as_ref();
            let seen = folder.map(|folder| folder.seen.clone()).unwrap_or_default();
            SyncIssues {
                known: live.synced.issues_known,
                groups: issues::count(&live.synced.filed, &seen, crate::unix_now()),
            }
        })
    }

    pub(crate) async fn sync_issue_items(
        &self,
        account: &str,
        group: IssueGroup,
        section: IssueSection,
        after: Option<String>,
        limit: u32,
    ) -> Result<IssuePage, DaemonError> {
        let root = self.files_path(account)?;
        let filed = self.syncing(account, |live| Arc::clone(&live.synced.filed))?;
        self.in_folder(root.clone(), move || {
            issues::page(
                &filed,
                (group, section),
                after.as_deref(),
                size(limit),
                &root,
                crate::unix_now(),
            )
        })
        .await
    }

    /// Tries again what failed. The engine has one list of what to try again, so the other groups are
    /// tried with it; none sooner than Microsoft allows. Each time it looks at the whole folder, so,
    /// as any program may ask, it does so no more often than for `CheckNow`. `NotSyncing` without an engine:
    /// the wish is not kept for the next one, which may be days away.
    pub(crate) fn retry_sync_issues(&self, account: &str) -> Result<(), DaemonError> {
        self.syncing(account, |_| ())?;
        let (now, gap) = (Instant::now(), self.shared.env.timing.check_now_gap);
        self.shared.with(|state| {
            let may_run = state.live(account).map(|live| live.wish().may_run);
            let live = state.live_mut(account).ok_or_else(unknown_account)?;
            // Before the gap: the last try may have been an engine's that has ended.
            if may_run != Some(true) || !live.sync.has_engine() {
                return Err(not_syncing());
            }
            let mut last = live.last_retry;
            if !may_retry(&mut last, now, gap) {
                debug!(account = %account, "RetrySyncIssues ignored: the engine was just told to try again");
                return Ok(());
            }
            if !live.sync.retry() {
                return Err(not_syncing());
            }
            live.last_retry = last;
            // What an administrator had to agree to may be agreed to by now, or be left to the users.
            if let Some(account) = state.account_mut(account) {
                account.approvals.forget(Permission::Uploads);
            }
            Ok(())
        })
    }

    pub(crate) async fn dismiss_sync_issues(
        &self,
        account: &str,
        group: IssueGroup,
    ) -> Result<(), DaemonError> {
        self.syncing(account, |_| ())?;
        let key = issues::key(group)
            .ok_or_else(|| DaemonError::InvalidArgument("unknown group".to_owned()))?;
        let now = crate::unix_now();
        self.shared.update(account, |live| {
            if let Some(folder) = &mut live.record.folder {
                folder.seen.insert(key.to_owned(), now);
            }
            live.count_issues();
        });
        self.shared
            .emit(Event::SyncIssuesChanged(account.to_owned()));
        self.shared
            .emit(Event::SyncProgressChanged(account.to_owned()));
        // Should it not be written, the news are shown once more after the next start.
        self.shared.persist_or_log().await;
        Ok(())
    }

    /// The user has read what is said of the files of `group`, a notice, up to those since `until`. No
    /// more is taken than there is to read now, whatever the caller says.
    pub(crate) fn dismiss_notices(
        &self,
        account: &str,
        group: IssueGroup,
        until: i64,
    ) -> Result<(), DaemonError> {
        if !group.is_notice() {
            return Err(DaemonError::InvalidArgument(
                "this group stays until its cause is gone".to_owned(),
            ));
        }
        let newest = self.syncing(account, |live| issues::newest_of(&live.synced.filed, group))?;
        let Some(newest) = newest else {
            return Ok(());
        };
        let until = until.min(newest);
        self.shared.update(account, |live| {
            live.sync.dismiss(group, until);
            // At once, also while no engine runs, as when the account is paused.
            let read = BTreeMap::from([(group, until)]);
            issues::drop_read(Arc::make_mut(&mut live.synced.filed), &read);
            live.count_issues();
        });
        self.shared
            .emit(Event::SyncIssuesChanged(account.to_owned()));
        self.shared
            .emit(Event::SyncProgressChanged(account.to_owned()));
        Ok(())
    }

    /// The user's answer for the documents `items`, whose links they deleted here. The engine takes it for
    /// those it asks about now, and no others: how many these are. `NotSyncing` when nobody can take it.
    pub(crate) fn answer_deleted_links(
        &self,
        account: &str,
        items: &[String],
        answer: LinkAnswer,
    ) -> Result<u32, DaemonError> {
        let answer = match answer {
            LinkAnswer::BringBack => Wanted::BringBack,
            LinkAnswer::Trash => Wanted::Trash,
            LinkAnswer::Unknown => {
                return Err(DaemonError::InvalidArgument("unknown answer".to_owned()));
            }
        };
        let ids = documents(items)?;
        let count = self.at_the_engine(account, |sync| sync.answer_links(&ids, answer))?;
        info!(account = %account, documents = count, ?answer, "the user answered for documents whose links were deleted");
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// Takes the documents `items` out of the drive's trash: those the engine tells of as there now, and
    /// no others. How many these are; `NotSyncing` when nobody can, and `OnlyDownloads` for an account that
    /// changes nothing on its drive: they wait there all the same.
    pub(crate) fn restore_documents(
        &self,
        account: &str,
        items: &[String],
    ) -> Result<u32, DaemonError> {
        let ids = documents(items)?;
        if !self.syncing(account, |live| live.is_two_way())? {
            return Err(DaemonError::OnlyDownloads(
                "the account only downloads, and this would change its drive".to_owned(),
            ));
        }
        let count = self.at_the_engine(account, |sync| sync.restore_documents(&ids))?;
        info!(account = %account, documents = count, "the user wants documents out of the drive's trash");
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// Where `item`, one of the files that do not sync, is seen in a browser: its folder where its name is
    /// the matter, which is shown there with everything beside it. `None`: the drive's trash.
    pub(crate) async fn web_page(
        &self,
        account: &str,
        item: Option<&str>,
    ) -> Result<String, DaemonError> {
        let (service, wrong_name, tree, drive) = self.syncing(account, |live| {
            let filed = &live.synced.filed;
            (
                live.service(),
                item.and_then(|id| issues::has_wrong_name(filed, id)),
                Arc::clone(&live.tree),
                live.drive_id().map(str::to_owned),
            )
        })?;
        if service != Service::Google {
            return Err(DaemonError::InvalidArgument(
                "only an account at Google has these addresses".to_owned(),
            ));
        }
        let Some(item) = item else {
            return Ok(GOOGLES_TRASH.to_owned());
        };
        let wrong_name = wrong_name.ok_or_else(no_such_item)?;
        let mut shown = ItemId::new(item).map_err(|_| no_such_item())?;
        if wrong_name && let Some(drive) = drive.and_then(|drive| DriveId::new(&drive).ok()) {
            let id = shown.clone();
            let folder = tree.read(drive, move |tree| {
                Ok(tree.item(&id)?.and_then(|item| item.parent))
            });
            // Without its folder the item itself is still better than nothing.
            if let Ok(Some(folder)) = folder.await {
                shown = folder;
            }
        }
        let shown = google::ItemId::new(shown.as_str()).map_err(|_| no_such_item())?;
        Ok(google::web_address(google::NativeKind::Other, &shown))
    }

    /// The safety stop there is, also one that is answered until the answer is carried out, so that a window
    /// that shows it can say so.
    pub(crate) async fn safety_stops(&self, account: &str) -> Result<Vec<SafetyStop>, DaemonError> {
        // The files stay where they are: only what counts them is cloned.
        let shown = self.syncing(account, |live| {
            let (stop, answered) = live.synced.last_stop()?;
            let stop = stop.clone();
            let drive = live.drive_id()?.to_owned();
            let handles = (Arc::clone(&live.sync), Arc::clone(&live.tree), drive);
            let two_way = live.is_two_way();
            Some(((stop, answered), handles, two_way, live.retention_days()))
        })?;
        let Some(((stop, answered), (sync, tree, drive), agreed, kept_days)) = shown else {
            return Ok(Vec::new());
        };
        // The engine syncs both ways only once it has looked through the whole folder, which it notes
        // there.
        let drive = DriveId::new(&drive).map_err(|error| failed(&error))?;
        let root = tree.sync_root(drive).await.ok().flatten();
        let two_way = TwoWay {
            agreed,
            begun: root.is_some_and(|(_, root)| root.two_way),
        };
        // Held while it is worked out: whoever else asks waits for the same.
        let mut listed = sync.listed.lock().await;
        let known = listed.of(stop.id);
        // What can be done may be more by now, or nothing any more.
        let choices = if answered {
            Vec::new()
        } else {
            stop_choices(stop.reason, two_way)
        };
        let summary = if let Some(summary) = &known.summary {
            summary.clone()
        } else {
            let summary = blocking(move || safety_stop(&stop, two_way, kept_days)).await?;
            known.summary = Some(summary.clone());
            summary
        };
        Ok(vec![SafetyStop {
            choices,
            answered,
            ..summary
        }])
    }

    pub(crate) async fn safety_stop_files(
        &self,
        account: &str,
        stop: &str,
        offset: u32,
        limit: u32,
        sort: StopSort,
    ) -> Result<StopFilePage, DaemonError> {
        let (stop, sync, tree, drive) = self
            .syncing(account, |live| {
                let (shown, _) = live.synced.last_stop()?;
                if stop_id(shown) != stop {
                    return None;
                }
                Some((
                    shown.clone(),
                    Arc::clone(&live.sync),
                    Arc::clone(&live.tree),
                    live.drive_id()?.to_owned(),
                ))
            })?
            .ok_or_else(|| {
                DaemonError::UnknownStop("no safety stop has this id any more".to_owned())
            })?;
        let mut listed = sync.listed.lock().await;
        let known = listed.of(stop.id);
        let files = match &known.files {
            Some((by, files)) if *by == sort => Arc::clone(files),
            others => {
                let others = others.as_ref().map(|(_, files)| Arc::clone(files));
                let files = if let Some(files) = others {
                    blocking(move || {
                        let mut files = files.to_vec();
                        stops::sort(&mut files, sort);
                        files
                    })
                    .await?
                } else {
                    let drive = DriveId::new(&drive).map_err(|error| failed(&error))?;
                    let files = Arc::clone(&stop.files);
                    let ids: Vec<ItemId> = files.iter().map(|file| file.id.clone()).collect();
                    let sizes = tree
                        .synced_sizes(drive, ids)
                        .await
                        .map_err(TreeError::reply)?;
                    blocking(move || {
                        let mut files = stops::listed(&files, &sizes);
                        stops::sort(&mut files, sort);
                        files
                    })
                    .await?
                };
                let files = Arc::new(files);
                known.files = Some((sort, Arc::clone(&files)));
                files
            }
        };
        drop(listed);
        Ok(stops::page(&files, size(offset), size(limit)))
    }

    /// The user's answer to the safety stop `stop`. The engine has it only in memory, so what is remembered of
    /// telling the user goes: a stop that is still there after a restart asks them anew. The first answer
    /// holds.
    pub(crate) async fn resolve_safety_stop(
        &self,
        account: &str,
        stop: &str,
        choice: StopChoice,
    ) -> Result<StopAnswer, DaemonError> {
        self.syncing(account, |_| ())?;
        let answer = |live: &mut Live| {
            let Some(shown) = live.synced.stop().filter(|shown| stop_id(shown) == stop) else {
                return StopAnswer::Changed;
            };
            // Only what can be offered: the two that keep the files mean the same to the engine, but not
            // to the user. Whether the engine is ready for it, it says itself.
            let two_way = TwoWay {
                agreed: live.is_two_way(),
                begun: true,
            };
            if !stop_choices(shown.reason, two_way).contains(&choice) {
                return StopAnswer::NotOffered;
            }
            let verdict = match choice {
                StopChoice::BringBack | StopChoice::KeepHere => Verdict::Restore,
                StopChoice::ApplyDeletions => Verdict::Delete,
                StopChoice::Unknown => return StopAnswer::NotOffered,
            };
            info!(account = %account, files = shown.files.len(), ?choice, "a safety stop is answered");
            // The engine compares the number with the stop it has now.
            let id = shown.id;
            match live.sync.answer(id, verdict) {
                Some(Answered::Accepted) => {
                    live.synced.answered = Some(id);
                    StopAnswer::Ok
                }
                Some(Answered::NotOffered) => StopAnswer::NotOffered,
                Some(Answered::Changed) | None => StopAnswer::Changed,
            }
        };
        let answered = self.shared.update(account, answer);
        let answered = answered.ok_or_else(unknown_account)?;
        if answered == StopAnswer::Ok {
            self.shared.life.stop_is_answered(account).await;
        }
        Ok(answered)
    }

    /// Pauses the account, or goes on; kept over restarts.
    pub(crate) async fn set_paused(&self, account: &str, paused: bool) -> Result<(), DaemonError> {
        // One at a time, so a write that fails takes back only its own change. For this account alone:
        // whatever becomes of a setup, any account can be paused.
        let sync = self.syncing(account, |live| Arc::clone(&live.sync))?;
        let _turn = sync.pauses.lock().await;
        let was = self.syncing(account, |live| live.record.paused)?;
        if was == paused {
            return Ok(());
        }
        self.shared
            .update(account, |live| live.record.paused = paused);
        if let Err(error) = self.shared.persist().await {
            self.shared.update(account, |live| live.record.paused = was);
            return Err(DaemonError::Failed(format!(
                "cannot write the account file: {}",
                chain(&error)
            )));
        }
        info!(account = %account, paused, "an account was paused or goes on");
        Ok(())
    }

    pub(crate) async fn open_sync_root(
        &self,
        account: &str,
        token: Option<String>,
    ) -> Result<ShowResult, DaemonError> {
        let root = self.folder_path(account)?;
        let opened = self.in_folder(root.clone(), move || disk::open_folder(&root));
        Ok(match opened.await? {
            Ok(folder) => {
                let files = &self.shared.env.machine.files;
                files.open_folder(folder, token).await
            }
            Err(result) => result,
        })
    }

    pub(crate) async fn show_in_folder(
        &self,
        account: &str,
        path: String,
        token: Option<String>,
    ) -> Result<ShowResult, DaemonError> {
        let root = self.folder_path(account)?;
        let opened = self.in_folder(root.clone(), move || disk::open_inside(&root, &path));
        Ok(match opened.await? {
            Ok((item, folder)) => {
                let files = &self.shared.env.machine.files;
                files.show_in_folder(item, folder, token).await
            }
            Err(result) => result,
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::shared::Account;
    use crate::testing::Session;
    use crate::{databases::tests::shared_at, file::tests::record, syncing::record::tests::folder};

    async fn core(session: &Session, dir: &std::path::Path) -> (Running, String) {
        let timing = crate::Timing::default();
        let shared = shared_at(session, dir, crate::Machine::new(dir), &timing).await;
        let mut account = record(1);
        account.folder = Some(folder("/home/ada/OneDrive"));
        let id = account.id.clone();
        shared.with(|state| state.accounts.push(Account::new(account)));
        (Running { shared }, id)
    }

    #[test]
    fn trying_again_has_the_gap_of_a_look_now() {
        let (gap, begin) = (Duration::from_secs(30), Instant::now());
        let mut last = None;
        assert!(may_retry(&mut last, begin, gap));
        // However often it is asked meanwhile.
        for after in [0, 1, 29] {
            assert!(!may_retry(
                &mut last,
                begin + Duration::from_secs(after),
                gap
            ));
            assert_eq!(last, Some(begin));
        }
        assert!(may_retry(&mut last, begin + gap, gap));
        assert_eq!(last, Some(begin + gap));
    }

    /// While the account is paused, say, no answer can be taken: that is not the same as none that waits.
    #[tokio::test]
    async fn without_an_engine_nothing_is_said_to_be_done() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let (running, id) = core(&session, dir.path()).await;
        let one = ["DOC".to_owned()];
        for answer in [LinkAnswer::BringBack, LinkAnswer::Trash] {
            let answered = running.answer_deleted_links(&id, &one, answer);
            assert!(matches!(answered, Err(DaemonError::NotSyncing(_))));
        }
        // It only downloads, whether something syncs it or not.
        let restored = running.restore_documents(&id, &one);
        assert!(matches!(restored, Err(DaemonError::OnlyDownloads(_))));
        running.shared.update(&id, |live| {
            live.record.folder.as_mut().unwrap().two_way = true;
        });
        let restored = running.restore_documents(&id, &one);
        assert!(matches!(restored, Err(DaemonError::NotSyncing(_))));
        let again = running.retry_sync_issues(&id);
        assert!(matches!(again, Err(DaemonError::NotSyncing(_))));
        // It counts for no try: the first one after the account goes on is taken.
        let last = running.visible(&id, |live| live.last_retry).unwrap();
        assert_eq!(last, None);
        // Nor does the last engine's try, a moment ago, make it a yes.
        running
            .shared
            .with(|state| state.live_mut(&id).unwrap().last_retry = Some(Instant::now()));
        let again = running.retry_sync_issues(&id);
        assert!(matches!(again, Err(DaemonError::NotSyncing(_))));
        // What is wrong with the call itself is said first.
        let wrong = running.restore_documents(&id, &["a b".to_owned()]);
        assert!(matches!(wrong, Err(DaemonError::InvalidArgument(_))));
        let nobody = running.restore_documents(&"0".repeat(32), &one);
        assert!(matches!(nobody, Err(DaemonError::UnknownAccount(_))));
    }

    /// Another account's setup may hang for as long as it likes.
    #[tokio::test]
    async fn an_account_can_be_paused_during_any_setup() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let (running, id) = core(&session, dir.path()).await;
        let _setup = running.shared.setups.lock().await;
        for paused in [true, false] {
            let done = running.set_paused(&id, paused);
            let done = tokio::time::timeout(Duration::from_secs(20), done).await;
            done.unwrap().unwrap();
            let now = running.visible(&id, |live| live.record.paused).unwrap();
            assert_eq!(now, paused);
        }
    }
}
