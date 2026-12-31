//! The interface's calls about an account's folder tree: one level at a time, totals, the
//! excluded folders and what cannot be synced (ARCHITECTURE §4, "The folder tree in M2").

use std::{collections::HashSet, sync::Arc, time::Duration};

use asya_drive_ipc::{
    DaemonError, Event,
    types::{
        FindResult, FolderContents, FolderTreeStatus, FolderTreeSummary, FoundFolder,
        RemoteFolderPage, RemoteOtherPage, RemoteSubfolder, Selection, UnusableItem,
        UnusableItemPage, UnusableReason,
    },
};
use asya_drive_state::{
    Contents, DriveId, HeldReason, ItemId, ItemKind, Lookup, Subfolder,
    UnusableReason as StateReason,
};

use tokio::task::{JoinError, JoinHandle};
use tracing::debug;

use crate::{
    Running,
    provider::Service,
    syncing::record::FolderState,
    tree::{AccountTree, Figures, LevelPage, TreeError},
};

/// The most bytes of names one page of unusable items gives: their paths can be thousands of
/// levels deep. At least one item is always given.
const PAGE_BYTES: usize = 4 * 1024 * 1024;

/// An account's tree, open.
pub(crate) struct Opened {
    pub(crate) tree: Arc<AccountTree>,
    pub(crate) drive: DriveId,
}

/// What `work` gives within `limit`. When it takes longer it goes on, and is given back to be waited for
/// elsewhere.
async fn within<T>(
    limit: Duration,
    mut work: JoinHandle<T>,
) -> Result<Result<T, JoinError>, JoinHandle<T>> {
    match tokio::time::timeout(limit, &mut work).await {
        Ok(done) => Ok(done),
        Err(_) => Err(work),
    }
}

fn contents(contents: Contents) -> FolderContents {
    FolderContents {
        folders: contents.folders,
        files: contents.files,
        bytes: contents.bytes,
    }
}

pub(crate) fn item_id(id: &str) -> Result<ItemId, DaemonError> {
    ItemId::new(id)
        .map_err(|_| DaemonError::UnknownFolder("the drive has no folder with this id".to_owned()))
}

fn size(limit: u32) -> usize {
    usize::try_from(limit).unwrap_or(usize::MAX)
}

fn reason(reason: HeldReason) -> UnusableReason {
    match reason {
        HeldReason::Unusable(StateReason::Name) => UnusableReason::Name,
        HeldReason::Unusable(StateReason::OtherDrive | StateReason::Outside) => {
            UnusableReason::OtherDrive
        }
        HeldReason::Unusable(StateReason::Hidden) => UnusableReason::Hidden,
        HeldReason::Unusable(StateReason::NotOffered) => UnusableReason::NotOffered,
        HeldReason::Unusable(_) => UnusableReason::Folder,
        HeldReason::FolderGone | HeldReason::FolderUnknown => UnusableReason::FolderMissing,
        HeldReason::Loop => UnusableReason::Loop,
        HeldReason::TooDeep => UnusableReason::TooDeep,
        _ => UnusableReason::Unknown,
    }
}

impl Running {
    /// The account's tree, its database open.
    pub(crate) async fn opened(&self, account: &str) -> Result<Opened, DaemonError> {
        let tree = self.visible(account, |live| Arc::clone(&live.tree))?;
        tree.open(&self.shared, account)
            .await
            .map_err(TreeError::reply)?;
        let drive = self
            .visible(account, |live| live.drive_id().map(str::to_owned))?
            .ok_or_else(|| TreeError::NotReady.reply())?;
        let drive =
            DriveId::new(&drive).map_err(|error| TreeError::Local(error.to_string()).reply())?;
        Ok(Opened { tree, drive })
    }

    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the path to a method of an entry is not general enough over its lifetime"
    )]
    pub(crate) fn folder_tree_status(
        &self,
        account: &str,
    ) -> Result<FolderTreeStatus, DaemonError> {
        self.visible(account, |live| live.tree_status())
    }

    pub(crate) async fn folder_tree_summary(
        &self,
        account: &str,
    ) -> Result<FolderTreeSummary, DaemonError> {
        let opened = self.opened(account).await?;
        let Some(figures) = opened.outline().await? else {
            return Ok(FolderTreeSummary::default());
        };
        // Until the tree is settled again, which can take hours, nobody knows what is kept now.
        let kept = |figure: u64| (!figures.old_selection).then_some(figure);
        let outline = figures.outline;
        let summary = outline.summary();
        Ok(FolderTreeSummary {
            folders: Some(summary.folders),
            kept_folders: kept(summary.kept_folders),
            files: Some(summary.files),
            kept_files: kept(summary.kept_files),
            bytes: Some(summary.bytes),
            kept_bytes: kept(summary.kept_bytes),
            unusable: Some(outline.held_back().len().try_into().unwrap_or(u64::MAX)),
            revision: Some(outline.revision()),
        })
    }

    pub(crate) async fn list_remote_folders(
        &self,
        account: &str,
        folder: Option<&str>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> Result<RemoteFolderPage, DaemonError> {
        let folder = folder.map(item_id).transpose()?;
        let opened = self.opened(account).await?;
        let level = opened
            .tree
            .level(opened.drive.clone(), folder, after, size(limit))
            .await
            .map_err(TreeError::reply)?
            .ok_or_else(|| TreeError::NotReady.reply())?;
        let listing = &level.listing;
        let shown = &listing.subfolders[level.range.clone()];
        let is_excluded = |id: &ItemId| level.excluded || level.exclusions.contains(id);
        let partly = opened.partly(shown, &is_excluded, &level).await?;
        let leaving = opened.leaving(shown, &is_excluded).await?;
        let mut page = RemoteFolderPage {
            id: level.folder.as_str().to_owned(),
            path: listing.path.clone(),
            excluded: level.excluded,
            files: listing.files,
            file_bytes: listing.file_bytes,
            contents: None,
            subfolders: shown
                .iter()
                .map(|subfolder| RemoteSubfolder {
                    excluded: is_excluded(&subfolder.id),
                    partly: partly.contains(&subfolder.id),
                    leaving: leaving.contains(&subfolder.id),
                    id: subfolder.id.as_str().to_owned(),
                    name: subfolder.name.clone(),
                    has_subfolders: subfolder.has_subfolders,
                    contents: None,
                })
                .collect(),
            more: level.range.end < listing.subfolders.len(),
        };
        // What a folder holds does not depend on the choice of folders.
        if let Some(Figures { outline, .. }) = self.figures_soon(account, &opened).await? {
            let below = |id: &str| {
                ItemId::new(id)
                    .ok()
                    .and_then(|id| outline.contents(&id))
                    .map(contents)
            };
            page.contents = below(&page.id);
            for subfolder in &mut page.subfolders {
                subfolder.contents = below(&subfolder.id);
            }
        }
        Ok(page)
    }

    /// The totals, when they are there soon ([`crate::Timing::totals_wait`]). After a change of a large
    /// drive they have to be worked out again: the names are not kept waiting for them, and
    /// `FolderTreeChanged` says when they are there: once, however many folders were asked for meanwhile.
    async fn figures_soon(
        &self,
        account: &str,
        opened: &Opened,
    ) -> Result<Option<Figures>, DaemonError> {
        let (tree, drive) = (Arc::clone(&opened.tree), opened.drive.clone());
        let work = tokio::spawn(async move { tree.outline(drive).await });
        let late = match within(self.shared.env.timing.totals_wait, work).await {
            Ok(Ok(figures)) => return figures.map_err(TreeError::reply),
            Ok(Err(error)) => return Err(TreeError::Local(error.to_string()).reply()),
            Err(late) => late,
        };
        let Some(awaits) = opened.tree.await_totals() else {
            return Ok(None);
        };
        let (shared, id) = (Arc::clone(&self.shared), account.to_owned());
        self.shared.spawn(async move {
            let done = tokio::select! {
                done = late => done,
                () = shared.stop.cancelled() => return,
            };
            // Before the signal: whoever still saw somebody waiting gets it after that.
            drop(awaits);
            match done {
                Ok(Ok(Some(_))) => shared.emit(Event::FolderTreeChanged(id)),
                Ok(Ok(None)) => {}
                // Whoever asks again is told; a signal would only have them ask for ever.
                Ok(Err(error)) => debug!(account = %id, %error, "no totals of the folder tree"),
                Err(error) => debug!(account = %id, %error, "no totals of the folder tree"),
            }
        });
        Ok(None)
    }

    /// What `folder` holds that cannot be chosen, or cannot come down as it is.
    pub(crate) async fn list_remote_others(
        &self,
        account: &str,
        folder: Option<&str>,
        after: Option<(String, String)>,
        limit: u32,
    ) -> Result<RemoteOtherPage, DaemonError> {
        let folder = folder.map(item_id).transpose()?;
        let (root, on_onedrive) = self.visible(account, |live| {
            let root = live.record.folder.as_ref();
            (
                root.map_or(0, |root| root.path.len()),
                live.service() == Service::OneDrive,
            )
        })?;
        let opened = self.opened(account).await?;
        let mut others = opened
            .tree
            .others(opened.drive, folder, root, on_onedrive)
            .await
            .map_err(TreeError::reply)?
            .ok_or_else(|| TreeError::NotReady.reply())?;
        if let Some((name, id)) = after {
            let from = others.partition_point(|other| {
                (other.name.as_str(), other.id.as_str()) <= (name.as_str(), id.as_str())
            });
            others.drain(..from);
        }
        let more = others.len() > size(limit);
        others.truncate(size(limit));
        Ok(RemoteOtherPage { others, more })
    }

    pub(crate) async fn find_remote_folder(
        &self,
        account: &str,
        path: Vec<String>,
    ) -> Result<FoundFolder, DaemonError> {
        let opened = self.opened(account).await?;
        let found = opened
            .tree
            .read(opened.drive, move |tree| {
                if tree.root()?.is_none() {
                    return Ok(None);
                }
                tree.lookup_any_case(&path).map(Some)
            })
            .await
            .map_err(TreeError::reply)?
            .ok_or_else(|| TreeError::NotReady.reply())?;
        let (result, id) = match found {
            Lookup::Found(item) if matches!(item.kind, Some(ItemKind::Folder | ItemKind::Root)) => {
                (FindResult::Found, Some(item.id.as_str().to_owned()))
            }
            Lookup::Found(_) => (FindResult::NotAFolder, None),
            Lookup::NotFound => (FindResult::NotFound, None),
            Lookup::Ambiguous(_) => (FindResult::Ambiguous, None),
        };
        Ok(FoundFolder { result, id })
    }

    pub(crate) async fn list_unusable_items(
        &self,
        account: &str,
        after: Option<&str>,
        limit: u32,
    ) -> Result<UnusableItemPage, DaemonError> {
        let after = after.map(item_id).transpose()?;
        let opened = self.opened(account).await?;
        let Some(Figures { outline, .. }) = opened.outline().await? else {
            return Err(TreeError::NotReady.reply());
        };
        let held = outline.held_back();
        let from = after.map_or(0, |after| held.partition_point(|entry| entry.id <= after));
        let entries: Vec<_> = held[from..].iter().take(size(limit)).cloned().collect();
        let left = held.len() - from;
        let items = opened
            .tree
            .read(opened.drive, move |tree| {
                let mut items = Vec::with_capacity(entries.len());
                let mut bytes = 0_usize;
                for entry in entries {
                    let described = tree.describe(&entry)?;
                    let name = described.item.and_then(|item| item.name);
                    bytes += name.as_ref().map_or(0, String::len);
                    bytes += described
                        .parent_path
                        .iter()
                        .flatten()
                        .map(String::len)
                        .sum::<usize>();
                    if bytes > PAGE_BYTES && !items.is_empty() {
                        break;
                    }
                    items.push(UnusableItem {
                        id: entry.id.as_str().to_owned(),
                        name,
                        parent_path: described.parent_path,
                        reason: reason(entry.reason),
                        below: entry.below,
                    });
                }
                Ok(items)
            })
            .await
            .map_err(TreeError::reply)?;
        Ok(UnusableItemPage {
            more: items.len() < left,
            items,
        })
    }

    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the method's path is for one lifetime of the tree, the closure for any: only it compiles"
    )]
    pub(crate) async fn selection(&self, account: &str) -> Result<Selection, DaemonError> {
        let opened = self.opened(account).await?;
        let excluded = opened
            .tree
            .read(opened.drive, |tree| tree.exclusions())
            .await;
        match excluded {
            Ok(excluded) => Ok(Selection {
                excluded: excluded.iter().map(|id| id.as_str().to_owned()).collect(),
            }),
            // Nothing of the drive is known, so nothing of it is excluded.
            Err(TreeError::NotReady) => Ok(Selection::default()),
            Err(error) => Err(error.reply()),
        }
    }

    pub(crate) async fn set_selection(
        &self,
        account: &str,
        excluded: &[String],
    ) -> Result<(), DaemonError> {
        let folders = excluded
            .iter()
            .map(|id| item_id(id))
            .collect::<Result<Vec<_>, _>>()?;
        // This call answers before anybody could take it back, and says nothing of what would go from
        // this computer: with a folder that syncs, `apply_selection` is the one.
        let has_none = || {
            if self.visible(account, |live| live.record.folder.is_some())? {
                return Err(DaemonError::HasSyncRoot(
                    "the folders to leave out cannot be changed while the account syncs".to_owned(),
                ));
            }
            Ok(())
        };
        has_none()?;
        let opened = self.opened(account).await?;
        // Opening can take a while, and a setup may have ended in it; from here on none does.
        let _turn = self.shared.setups.lock().await;
        has_none()?;
        opened
            .tree
            .exclude(&self.shared, account, opened.drive, folders)
            .await
            .map(|_| ())
            .map_err(TreeError::reply)
    }

    pub(crate) async fn dismiss_tree_notice(&self, account: &str) -> Result<(), DaemonError> {
        let notice = self.visible(account, |live| {
            // Finishing the setup again is what answers this one.
            let folder = live.record.folder.as_ref();
            let asks_again = folder.is_some_and(|folder| folder.state == FolderState::Again);
            live.record.tree_notice.filter(|_| !asks_again)
        })?;
        if notice.is_none() {
            return Ok(());
        }
        self.shared.update(account, |live| {
            // Not one that came up since: nobody has seen it.
            live.record.tree_notice.take_if(|now| Some(*now) == notice);
        });
        if let Err(error) = self.shared.persist().await {
            self.shared.update(account, |live| {
                // Unless something new happened meanwhile.
                live.record.tree_notice = live.record.tree_notice.or(notice);
            });
            return Err(DaemonError::Failed(format!(
                "cannot write the account file: {}",
                asya_drive_log::chain(&error)
            )));
        }
        Ok(())
    }
}

impl Opened {
    /// Those of `shown` that are synced, but not with all that is below them.
    async fn partly(
        &self,
        shown: &[Subfolder],
        is_excluded: &impl Fn(&ItemId) -> bool,
        level: &LevelPage,
    ) -> Result<HashSet<ItemId>, DaemonError> {
        if level.exclusions.is_empty() || level.excluded {
            return Ok(HashSet::new());
        }
        let above = self.tree.above_excluded(self.drive.clone()).await;
        let mut above = above.map_err(TreeError::reply)?;
        let ids = shown.iter().map(|subfolder| &subfolder.id);
        Ok(ids
            .filter(|id| !is_excluded(id))
            .filter_map(|id| above.take(id))
            .collect())
    }

    /// Those of `shown` that are left out and still on this computer.
    async fn leaving(
        &self,
        shown: &[Subfolder],
        is_excluded: &impl Fn(&ItemId) -> bool,
    ) -> Result<HashSet<ItemId>, DaemonError> {
        let ids = shown.iter().map(|subfolder| &subfolder.id);
        let left_out: Vec<ItemId> = ids.filter(|id| is_excluded(id)).cloned().collect();
        if left_out.is_empty() {
            return Ok(HashSet::new());
        }
        let here = self.tree.synced_among(self.drive.clone(), left_out).await;
        here.map_err(TreeError::reply)
    }

    async fn outline(&self) -> Result<Option<Figures>, DaemonError> {
        self.tree
            .outline(self.drive.clone())
            .await
            .map_err(TreeError::reply)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    /// What takes too long is not waited for, and is not given up either.
    #[tokio::test]
    async fn work_that_is_late_goes_on() {
        let quick = tokio::spawn(std::future::ready(1));
        let done = within(Duration::from_secs(60), quick).await;
        assert_eq!(done.unwrap().unwrap(), 1);

        let (send, receive) = tokio::sync::oneshot::channel::<i32>();
        let slow = tokio::spawn(receive);
        let late = within(Duration::from_millis(5), slow).await.unwrap_err();
        send.send(2).unwrap();
        assert_eq!(late.await.unwrap().unwrap(), 2);
    }
}
