//! Making this computer ready for Asya Drive's programs to be removed (ARCHITECTURE §9): every folder with files on
//! demand becomes an ordinary one. Without the programs its files would stay in a folder that nobody finds, or be
//! placeholders that nothing fills any more.
//!
//! What is online only leaves the folder and stays on the drive, so the user has to have read how many files that are:
//! nothing is done for more than they were told of. Accounts and sign-ins stay, and each folder is written down as one
//! that is to be merged with its drive, in the same way as before: installed again, it goes on by itself.
//!
//! Everything that can be found out before is found out while nothing has changed. Should a later folder fail all the
//! same, the ones before it are put back by the accounts' own tasks, as after any merge.

use std::sync::{Arc, atomic::Ordering};

use asya_drive_ipc::{
    DaemonError,
    types::{Removal, RemovalFolder},
};
use asya_drive_log::chain;
use futures_util::future::join_all;
use tracing::{info, warn};

use super::{
    AccountSync,
    record::{FolderRecord, FolderState},
    setup::blocking,
    shelf, writing,
};
use crate::{
    Running,
    on_demand::{Leaves, moves, online_only},
    shared::{Leaving, Shared},
};

/// An account's folder that is to be an ordinary one.
struct Stored {
    account: String,
    name: String,
    folder: FolderRecord,
    sync: Arc<AccountSync>,
}

/// Keeps every account's task from starting anything, until it is dropped without [`ends`](Self::ends).
struct Still<'a> {
    shared: &'a Shared,
    is_over: bool,
}

impl<'a> Still<'a> {
    fn begin(shared: &'a Shared) -> Self {
        shared.is_removed.store(true, Ordering::SeqCst);
        Self {
            shared,
            is_over: false,
        }
    }

    /// The daemon ends: nothing starts any more.
    fn ends(mut self) {
        self.is_over = true;
    }
}

impl Drop for Still<'_> {
    fn drop(&mut self) {
        if self.is_over {
            return;
        }
        self.shared.is_removed.store(false, Ordering::SeqCst);
        let all: Vec<Arc<AccountSync>> = self
            .shared
            .with(|state| state.all().map(|live| Arc::clone(&live.sync)).collect());
        for sync in all {
            sync.poke();
        }
    }
}

/// The folder of an account that is gone is still being moved, or cannot be: its disk may be away for good.
fn moves_already(left: &Leaving) -> DaemonError {
    let kept = left.folder.storage.as_ref();
    let kept = kept.map_or(left.folder.path.as_str(), |storage| storage.path.as_str());
    DaemonError::Busy(format!(
        "the account {} was signed out, and its files are still being moved from {kept} back to {}. Try again in a \
         moment. If it stays so, connect the disk that folder is on; if there is no such disk any more, Asya Drive can be \
         removed without this step",
        left.name, left.folder.path
    ))
}

/// Where the files of a folder were kept that are not there any more.
struct Counted {
    leaves: Leaves,
    gone_from: Option<String>,
}

impl Running {
    /// The folders whose files are not at their own place.
    fn stored(&self) -> Result<Vec<Stored>, DaemonError> {
        self.shared.with(|state| {
            let mut leaving = state.leaving.iter();
            // Their accounts are gone, and a task moves them back already.
            if let Some(left) = leaving.find(|left| left.folder.storage.is_some()) {
                return Err(moves_already(left));
            }
            let all = state.all().filter_map(|live| {
                let folder = live.record.folder.clone();
                Some(Stored {
                    account: live.record.id.clone(),
                    name: live.record.name.clone(),
                    folder: folder.filter(|folder| folder.storage.is_some())?,
                    sync: Arc::clone(&live.sync),
                })
            });
            Ok(all.collect())
        })
    }

    async fn count(&self, all: &[Stored]) -> Result<Removal, DaemonError> {
        let mut folders = Vec::with_capacity(all.len());
        for one in all {
            let Counted { leaves, gone_from } = self.online_only(one).await?;
            folders.push(RemovalFolder {
                account: one.account.clone(),
                name: one.name.clone(),
                path: one.folder.path.clone(),
                online_only_files: leaves.files,
                online_only_bytes: leaves.bytes,
                unreadable_folders: leaves.unreadable,
                gone_from,
            });
        }
        Ok(Removal {
            done: false,
            folders,
        })
    }

    /// The files that leave the folder, and their size: what [`moves::leave`] finds. It is asked in the same way, so
    /// the user is told of exactly those.
    async fn online_only(&self, one: &Stored) -> Result<Counted, DaemonError> {
        let (folder, limit) = (one.folder.clone(), self.shared.env.timing.engine_end);
        let path = folder.path.clone();
        let failed = |why: &str| {
            DaemonError::Failed(format!(
                "it can't be told how many files of {path} are online only: {why}"
            ))
        };
        let silent = self.shared.looks.silent([folder.files().to_owned()], limit);
        if !silent.await.is_empty() {
            return Err(failed("its disk doesn't answer"));
        }
        let known = if folder.has_no_marks() {
            Some(moves::Known::new())
        } else if folder.state == FolderState::Again {
            None
        } else {
            shelf::known_online(&self.shared, &one.account, &folder).await
        };
        let looked = move || match online_only(&folder, known.as_ref()) {
            // Certainly gone from both places: there is nothing to bring back.
            Err(_) if is_gone(&folder) => Ok(Counted {
                leaves: Leaves::default(),
                gone_from: folder.storage.map(|storage| storage.path),
            }),
            looked => looked.map(|leaves| Counted {
                leaves,
                gone_from: None,
            }),
        };
        let looked = blocking(looked).await?;
        looked.map_err(|error| failed(&chain(&error)))
    }

    /// Which folders become ordinary ones, and how many files are online only in each. Nothing changes.
    pub(crate) async fn before_removal(&self) -> Result<Removal, DaemonError> {
        let _turn = self.shared.setups.lock().await;
        self.count(&self.stored()?).await
    }

    /// Makes all of them ordinary folders and ends the daemon, unless more than `told` files are online only.
    pub(crate) async fn make_ready_for_removal(&self, told: u64) -> Result<Removal, DaemonError> {
        // Held to the end: no folder is set up or moved meanwhile.
        let _turn = self.shared.setups.lock().await;
        let still = Still::begin(&self.shared);
        let syncs: Vec<Arc<AccountSync>> = self
            .shared
            .with(|state| state.all().map(|live| Arc::clone(&live.sync)).collect());
        let holds = join_all(syncs.iter().map(|sync| self.hold(sync))).await;
        let _holds: Vec<_> = holds.into_iter().collect::<Result<_, _>>()?;
        // Only now nothing comes and goes any more.
        let all = self.stored()?;
        let mut answer = self.count(&all).await?;
        let online = answer.folders.iter().map(|folder| folder.online_only_files);
        if online.fold(0_u64, u64::saturating_add) > told {
            return Ok(answer);
        }
        // Of all of them before the first goes out of view.
        for one in &all {
            self.is_unused(one).await?;
        }
        for one in &all {
            self.can_go_back(one).await?;
        }
        // A program may have opened something until then. From here on none can.
        for one in &all {
            self.is_unused(one).await?;
        }
        self.give_writing_back().await;
        for one in &all {
            // Only of a folder that syncs the state database knows more than the account file.
            let done = if one.folder.state == FolderState::Bound {
                self.make_ordinary(&one.account, &one.sync).await
            } else {
                let done = shelf::make_ordinary(&self.shared, &one.account, &one.sync, None).await;
                done.map_err(|error| DaemonError::Failed(chain(&error)))
            };
            if let Err(error) = done {
                warn!(account = %one.account, %error, "a folder could not be made an ordinary one; those before it are put back");
                return Err(error);
            }
        }
        // A sign-out does not wait for this. Its folder may be on the way by now, and needs Asya Drive for that.
        if let Some(left) = self.stored()?.first() {
            return Err(DaemonError::Busy(format!(
                "{} changed meanwhile; try again in a moment",
                left.folder.path
            )));
        }
        answer.done = true;
        info!(
            folders = all.len(),
            "every folder is an ordinary one; Asya Drive ends, to be removed"
        );
        still.ends();
        self.quit();
        Ok(answer)
    }

    /// Gives the files of every library with a folder their write permission back, wherever they are: they are the user's
    /// own from now on. Should Asya Drive stay after all, or be installed again, its engines take it away as before.
    async fn give_writing_back(&self) {
        let all: Vec<_> = self.shared.with(|state| {
            let with_folder = state.libraries.iter().filter_map(|library| {
                let live = &library.live;
                let folder = live.record.folder.clone()?;
                let tree = Arc::clone(&live.tree);
                Some((
                    live.record.id.clone(),
                    library.drive_id.clone(),
                    tree,
                    folder,
                ))
            });
            with_folder.collect()
        });
        for (id, drive, tree, folder) in &all {
            writing::give_back_for_removal(&self.shared, (id, drive), tree, folder).await;
        }
    }

    /// Fails when a program uses a file in the folder: Asya Drive stands between the two, and could write nothing for it
    /// once it has ended. Taking the folder out of view would not wait for it.
    async fn is_unused(&self, one: &Stored) -> Result<(), DaemonError> {
        let Some(means) = self.shared.env.machine.on_demand.means().cloned() else {
            return Ok(());
        };
        let place = one.folder.folder().to_owned();
        let programs = blocking(move || means.programs_in(&place)).await?;
        if programs.is_empty() {
            return Ok(());
        }
        Err(DaemonError::Failed(format!(
            "{} is in use. Close these programs, or the files they have open there, and try again: {}",
            one.folder.path,
            programs.join(", ")
        )))
    }

    /// Takes the folder out of view, before the files of any folder are moved. A folder that stays is shown again by its account's own task.
    async fn can_go_back(&self, one: &Stored) -> Result<(), DaemonError> {
        let path = one.folder.path.clone();
        let failed = |why: String| DaemonError::Failed(format!("{path} can't be put back: {why}"));
        let limit = self.shared.env.timing.engine_end;
        shelf::alone(&self.shared, &one.folder.marker)
            .await
            .map_err(|error| failed(chain(&error)))?;
        let away = tokio::time::timeout(limit, one.sync.shelf.put_away(false)).await;
        away.map_err(|_| failed("it doesn't go out of view".to_owned()))?
            .map_err(failed)?;
        // What the state database is asked for once the first folder has changed.
        if one.folder.state == FolderState::Bound {
            self.known_root(&one.account).await?;
            self.left_out(&one.account).await?;
        }
        Ok(())
    }
}

/// Whether the folder is neither in view nor in its storage folder, and certainly not only out of reach.
fn is_gone(folder: &FolderRecord) -> bool {
    let storage = folder.storage.as_ref();
    folder.root().is_some_and(|root| {
        storage.is_none_or(|storage| root.is_gone_from(storage.folder()))
            && root.is_gone_from(folder.folder())
    })
}
