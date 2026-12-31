//! The folders the user left out that are still on this computer: how many there are, and what they wait
//! for.
//!
//! The engine does the work (ARCHITECTURE §6, "Excluding a folder"): it uploads what is new or was changed,
//! moves what the drive has to the trash, leaves the rest, and tells of each folder's end itself. A folder
//! is leaving for as long as the state database knows it as synced; the engine takes it out there with the
//! last step. So nothing about this is kept anywhere else, and after a crash or a restart the same folders
//! are leaving.
//!
//! One that comes back meanwhile, because the user chose it again, is not leaving any more, and nothing is
//! said of it.

use std::{path::Path, sync::Arc};

use asya_drive_engine::{Group, View};
use asya_drive_local::{Name, RelPath, SkipReason};
use asya_drive_log::chain;
use asya_drive_state::DriveId;
use tracing::debug;

use super::record::FolderState;
use crate::{shared::Shared, tree::choice::Left};

/// Where something is in the sync folder, from its path as it is known to be synced; `None` for a name no
/// synced item has.
pub(super) fn place(path: &Path) -> Option<RelPath> {
    let mut place = RelPath::root();
    for part in path {
        place = place.join(&Name::from_remote(part.to_str()?).ok()?);
    }
    Some(place)
}

/// Whether something with this reason is a file of the user's, or could be one: not what Asya Drive or
/// the system itself put there.
pub(super) fn is_the_users(reason: SkipReason) -> bool {
    !matches!(
        reason,
        SkipReason::Temporary | SkipReason::Marker | SkipReason::System
    )
}

/// Whether the drive is full for something in one of `folders`.
fn is_full(view: Option<&Arc<View>>, folders: &[Left]) -> bool {
    view.is_some_and(|view| {
        let mut full = view
            .issues
            .iter()
            .filter(|issue| issue.group == Group::Quota);
        full.any(|issue| {
            folders
                .iter()
                .any(|left| issue.path.starts_with(&left.path))
        })
    })
}

/// Finds out which folders are still to leave. False when that is not known; what was known stays then, and
/// the account's host looks again.
pub(super) async fn look(shared: &Shared, id: &str) -> bool {
    let Some(sync) = super::handles(shared, id) else {
        return true;
    };
    let _turn = sync.leaving.lock().await;
    let of_account = shared.with(|state| {
        let live = state.live(id)?;
        let folder = live.record.folder.as_ref();
        let folder = folder.filter(|folder| folder.state == FolderState::Bound)?;
        let drive = DriveId::new(live.drive_id()?).ok()?;
        Some((folder.marker.clone(), drive, Arc::clone(&live.tree)))
    });
    let Some((marker, drive, tree)) = of_account else {
        // Without a folder nothing leaves; a setup that is not finished decides anew.
        shared.update(id, |live| {
            live.synced.leaving.clear();
            live.synced.leaving_known = true;
        });
        return true;
    };
    let here = match tree.leaving(drive).await {
        Ok(here) => here,
        Err(error) => {
            debug!(account = %id, error = %chain(&error), "cannot look for the folders that are to leave this computer");
            shared.update(id, |live| live.synced.leaving_known = false);
            return false;
        }
    };
    let known = shared.update(id, |live| {
        let synced = &mut live.synced;
        // Else a setup or another folder came in between: this is not about it.
        if live.record.folder.as_ref().map(|now| &now.marker) == Some(&marker) {
            synced.leaving_is_full = is_full(synced.view.as_ref(), &here);
            synced.leaving = here;
            synced.leaving_known = true;
        }
        synced.leaving_known
    });
    known.unwrap_or(true)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
pub(crate) mod tests {
    use std::time::Duration;

    use asya_drive_engine::State;
    use asya_drive_ipc::types::{LeavingWait, StorageError};
    use asya_drive_state::{
        BaseItem, BaseKind, DeltaItem, DeltaLink, DeltaPage, ItemId, ItemKind, LocalIdentity,
        LocalState, PageLink, RemoteEntry, RootMark, Timestamp,
    };

    use super::*;
    use crate::testing::Session;
    use crate::{
        databases::tests::{shared, shared_at},
        file::tests::record,
        shared::Account,
        syncing::{AccountSync, record::tests::folder, shown::tests::view},
        tree::AccountTree,
    };

    /// A paused account with an open database, in which the folder Documents (`DOC`) of its drive is synced.
    /// No task of it runs.
    pub(crate) struct Staged {
        pub(crate) shared: Arc<Shared>,
        pub(crate) id: String,
        pub(crate) drive: DriveId,
        pub(crate) tree: Arc<AccountTree>,
        pub(crate) sync: Arc<AccountSync>,
        _session: Session,
        _dir: tempfile::TempDir,
    }

    impl Staged {
        /// With `excluded` left out.
        pub(crate) async fn new(excluded: &[&str]) -> Self {
            Self::with_limit(excluded, crate::Timing::default().engine_end).await
        }

        /// The same, where a disk is waited for no longer than `limit`.
        pub(crate) async fn with_limit(excluded: &[&str], limit: Duration) -> Self {
            let session = Session::start();
            let dir = tempfile::tempdir().unwrap();
            let timing = crate::Timing {
                retry_min: Duration::from_millis(5),
                retry_max: Duration::from_millis(20),
                engine_end: limit,
                ..crate::Timing::default()
            };
            let machine = crate::Machine::new(dir.path());
            let shared = shared_at(&session, dir.path(), machine, &timing).await;
            let mut live = Account::new(record(1));
            live.record.folder = Some(folder("/home/ada/OneDrive"));
            live.record.paused = true;
            let id = live.record.id.clone();
            let drive = DriveId::new(live.own.identity.drive_id().unwrap()).unwrap();
            let (tree, sync) = (Arc::clone(&live.tree), Arc::clone(&live.sync));
            shared.with(|state| state.accounts.push(live));
            tree.open(&shared, &id).await.unwrap();
            let excluded: Vec<_> = excluded.iter().map(|id| ItemId::new(id).unwrap()).collect();
            let write = move |store: &mut asya_drive_state::Store, key| {
                let cursor = store.cursor(key)?;
                store.apply_delta_page(key, &cursor, &page())?;
                let (path, mark) = (
                    Path::new(&crate::testing::place("/home/ada/OneDrive")).to_owned(),
                    mark(),
                );
                let top = ItemId::new("ROOT").unwrap();
                let root = store.add_sync_root(key, &top, &path, local(1).identity, &mark)?;
                store.record_base(root, &documents())?;
                store.set_exclusions(key, &excluded)?;
                Ok(())
            };
            tree.stage(drive.clone(), write).await;
            Self {
                shared,
                id,
                drive,
                tree,
                sync,
                _session: session,
                _dir: dir,
            }
        }

        pub(crate) async fn end(self) {
            self.shared.stop.cancel();
            self.shared.join(Duration::from_secs(20)).await;
        }
    }

    /// The drive: its top folder, and Documents in it.
    pub(crate) fn page() -> DeltaPage {
        let entry = |id: &str, parent: Option<&str>, name: &str, kind| {
            DeltaItem::Present(RemoteEntry {
                id: ItemId::new(id).unwrap(),
                parent: parent.map(|parent| ItemId::new(parent).unwrap()),
                also_in: Vec::new(),
                name: name.to_owned(),
                kind,
                size: None,
                hash: None,
                etag: None,
                ctag: None,
                modified_ms: None,
            })
        };
        let link = DeltaLink::new("https://graph.example/delta").unwrap();
        DeltaPage {
            items: vec![
                entry("ROOT", None, "root", ItemKind::Root),
                entry("DOC", Some("ROOT"), "Documents", ItemKind::Folder),
            ],
            link: PageLink::Final(link),
        }
    }

    fn mark() -> RootMark {
        RootMark {
            id: [7; 16],
            disk: None,
            round: 0,
        }
    }

    fn local(inode: u64) -> LocalState {
        LocalState {
            identity: LocalIdentity {
                fs_id: 1,
                inode,
                birth: None,
            },
            size: 0,
            mtime: Timestamp { sec: 1, nsec: 0 },
        }
    }

    fn documents() -> BaseItem {
        BaseItem {
            id: ItemId::new("DOC").unwrap(),
            parent: ItemId::new("ROOT").unwrap(),
            name: "Documents".to_owned(),
            kind: BaseKind::Folder,
            size: None,
            hash: None,
            etag: None,
            ctag: None,
            modified_ms: None,
            local: local(2),
            local_hash: None,
            online: None,
            altered: false,
            interim: None,
            removing: None,
        }
    }

    /// However long a preview reads, the account's display and a choice go on beside it.
    #[tokio::test]
    async fn a_long_preview_holds_up_neither_the_look_nor_a_choice() {
        let staged = Staged::new(&["DOC"]).await;
        let long = staged.tree.take_preview().await;
        let limit = Duration::from_secs(60);
        let looked = tokio::time::timeout(limit, look(&staged.shared, &staged.id)).await;
        assert!(looked.unwrap());
        let leaving = |staged: &Staged| {
            staged
                .shared
                .with(|state| state.live(&staged.id).unwrap().synced.leaving.clone())
        };
        assert_eq!(leaving(&staged), [left("DOC", "Documents")]);
        let running = crate::Running {
            shared: Arc::clone(&staged.shared),
        };
        let caller = zbus::names::OwnedUniqueName::try_from(":1.1").unwrap();
        let chosen = running.apply_selection(&caller, &staged.id, &[], &[], 0);
        tokio::time::timeout(limit, chosen).await.unwrap().unwrap();
        assert_eq!(leaving(&staged), []);
        drop(long);
        staged.end().await;
    }

    fn left(id: &str, path: &str) -> Left {
        Left {
            id: ItemId::new(id).unwrap(),
            path: path.into(),
        }
    }

    #[test]
    fn only_names_a_synced_item_can_have_are_a_place() {
        let of = |path: &str| place(Path::new(path)).map(|place| place.as_path().to_owned());
        assert_eq!(of("Work/2026"), Some("Work/2026".into()));
        for path in ["../Work", "/etc", "Work/.asya-drive-root"] {
            assert_eq!(of(path), None, "{path}");
        }
    }

    #[test]
    fn what_a_folder_waits_for_is_what_keeps_the_account() {
        let mut live = Account::new(record(1));
        live.record.folder = Some(folder("/home/ada/OneDrive"));
        assert_eq!(live.entry().status().folders_leaving, None);
        live.synced.leaving = vec![left("A!1", "Work"), left("A!2", "Old")];
        let shown = |live: &Account| {
            let status = live.entry().status();
            (status.folders_leaving, status.leaving_waits_for)
        };
        assert_eq!(shown(&live), (Some(2), None));
        live.synced.leaving_is_full = true;
        live.synced.view = Some(Arc::new(view(State::UpToDate)));
        // Of an engine that ended by itself.
        assert_eq!(shown(&live), (Some(2), None));
        live.synced.running = true;
        assert_eq!(shown(&live), (Some(2), Some(LeavingWait::Quota)));
        live.last_error = Some(StorageError::Offline);
        assert_eq!(shown(&live), (Some(2), Some(LeavingWait::Offline)));
        live.record.paused = true;
        assert_eq!(shown(&live), (Some(2), Some(LeavingWait::Paused)));
    }

    #[test]
    fn a_trash_that_takes_nothing_is_what_they_wait_for() {
        let mut live = Account::new(record(1));
        live.record.folder = Some(folder("/home/ada/OneDrive"));
        live.synced.leaving = vec![left("A!1", "Work")];
        let mut now = view(State::UpToDate);
        now.trash = Some(asya_drive_engine::TrashTrouble {
            reason: "full".to_owned(),
            waiting: 1,
        });
        live.synced.view = Some(Arc::new(now));
        // What an engine said that does not run any more is not what it is waiting for.
        assert_eq!(live.entry().status().leaving_waits_for, None);
        live.synced.running = true;
        assert_eq!(
            live.entry().status().leaving_waits_for,
            Some(LeavingWait::Trash)
        );
    }

    #[tokio::test]
    async fn what_leaves_is_known_until_the_folder_is_set_up_anew() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let shared = shared(&session, dir.path()).await;
        let id = record(1).id;
        shared.with(|state| {
            let mut live = Account::new(record(1));
            live.record.folder = Some(folder("/home/ada/OneDrive"));
            live.synced.leaving = vec![left("A!1", "Work"), left("A!2", "Old")];
            state.accounts.push(live);
        });
        let count =
            |shared: &Shared| shared.with(|state| state.live(&id).unwrap().synced.leaving.len());
        // Its database is not open: what is known stays.
        assert!(!look(&shared, &id).await);
        assert_eq!(count(&shared), 2);
        // A setup that has to be confirmed again decides anew.
        shared.update(&id, |live| {
            live.record.folder.as_mut().unwrap().state = FolderState::Again;
        });
        assert!(look(&shared, &id).await);
        assert_eq!(count(&shared), 0);
        shared.stop.cancel();
        shared.join(Duration::from_secs(20)).await;
    }
}
