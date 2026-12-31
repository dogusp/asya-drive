//! Whether the library of a site takes changes (ARCHITECTURE §5, "Read-only libraries"): what the account file has of it,
//! given to the engine, and what the engine or a look at the library's columns found out, written down.

use std::{sync::Arc, time::Duration};

use asya_drive_engine::{
    ConflictError, Database, FolderProblem, Writes, give_writing_back, note_writing_lost,
};
use asya_drive_log::chain;
use asya_drive_onedrive::{DriveId, Graph, RequiredColumns};
use asya_drive_state as state;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::{
    record::{FolderRecord, local_record},
    shelf,
};
use crate::{
    libraries::Writing,
    shared::{Leaving, Shared},
    tree::{self, AccountTree, TreeError},
    waiting::backoff,
};

/// How long the look at the columns may hold up the start of an engine.
const ASK_FOR: Duration = Duration::from_secs(20);

/// What the engine is told at its start.
pub(super) fn for_engine(writing: Writing) -> Writes {
    match writing {
        Writing::NotKnown => Writes::Untried,
        Writing::Possible => Writes::Allowed,
        Writing::CheckOut
        | Writing::RequiredColumns
        | Writing::Approval
        | Writing::Protected
        | Writing::Refused => Writes::Never,
    }
}

/// What is written down once the engine says `writes`, where `before` was. It finds out one thing: that what it uploaded
/// stayed checked out.
fn as_said(before: Writing, writes: Writes) -> Writing {
    match writes {
        Writes::Untried => Writing::NotKnown,
        Writes::Allowed => Writing::Possible,
        Writes::Never if before.is_read_only() => before,
        Writes::Never => Writing::CheckOut,
    }
}

/// The engine of the library `id` says something else than before.
pub(super) fn note(shared: &Arc<Shared>, id: &str, writes: Writes) {
    write_down(shared, id, |before| as_said(before, writes));
}

fn write_down(shared: &Arc<Shared>, id: &str, found: impl FnOnce(Writing) -> Writing) {
    let changed = shared.update_library(id, |library| {
        let before = library.writing;
        library.writing = found(before);
        // An answer is what the user waited for.
        library.tries_again &= library.writing == Writing::NotKnown;
        if !library.writing.is_read_only() {
            library.read_only_since = None;
        } else if !before.is_read_only() {
            library.read_only_since = Some(crate::unix_now());
        }
        (library.writing != before).then_some(library.writing)
    });
    if let Some(writing) = changed.flatten() {
        info!(library = %id, ?writing, "whether a library takes changes is known better");
        shared.persist_until_written();
        shared.accounts_changed();
    }
}

/// Whether the library `id` wants details filled in for every file, which no upload of ours can: then it is read-only from
/// now on, and nothing is tried. `None` when nobody could say.
async fn wants_details(
    shared: &Arc<Shared>,
    id: &str,
    (graph, drive): &(Graph, DriveId),
) -> Option<bool> {
    let asked = tokio::time::timeout(ASK_FOR, graph.required_columns(drive)).await;
    match asked {
        Ok(Ok(RequiredColumns::Required(_))) => {
            write_down(shared, id, |before| match before {
                Writing::NotKnown => Writing::RequiredColumns,
                known => known,
            });
            Some(true)
        }
        // Without the permission the first upload shows it.
        Ok(Ok(_)) => Some(false),
        Ok(Err(error)) => {
            debug!(library = %id, error = %chain(&error), "what a library wants filled in is not known");
            None
        }
        Err(_) => None,
    }
}

/// What is still to be asked of a library that nobody has tried to write to.
#[derive(Default)]
pub(super) struct Question(Option<(Graph, DriveId)>);

impl Question {
    /// Asks before the engine starts. What nobody could say then is asked again beside it: see [`later`](Self::later).
    pub(super) async fn first(
        shared: &Arc<Shared>,
        id: &str,
        of: Option<(Graph, DriveId)>,
    ) -> Self {
        let is_open = match &of {
            Some(of) => wants_details(shared, id, of).await.is_none(),
            None => false,
        };
        Self(of.filter(|_| is_open))
    }

    /// Asks until there is an answer; ends when the library is read-only by it, so that the engine starts anew, and never
    /// otherwise.
    pub(super) async fn later(self, shared: &Arc<Shared>, id: &str) {
        let Some(of) = self.0 else {
            return std::future::pending().await;
        };
        let mut looks = 0;
        loop {
            tokio::time::sleep(backoff(shared, looks)).await;
            looks += 1;
            match wants_details(shared, id, &of).await {
                Some(true) => return,
                Some(false) => return std::future::pending().await,
                None => {}
            }
        }
    }
}

/// How often it is tried to give files their write permission back that somebody could be asked for, and are not given it.
const TRIES: u32 = 5;

/// What came of giving the files of a folder their write permission back.
#[derive(Debug)]
enum Given {
    /// All that lost it have it, or the folder is certainly gone.
    All,
    /// The folder cannot be looked at now: its disk may be back later.
    Later(String),
    /// Some do not, or nobody knows which.
    NotAll(String),
}

/// The folder that `database` has for `drive`.
fn root_in(
    database: &Database,
    drive: &state::DriveId,
) -> Result<Option<(state::DriveKey, state::SyncRoot)>, state::Error> {
    let store = database.store();
    let Some(key) = store.drive(drive)? else {
        return Ok(None);
    };
    Ok(store.sync_roots(key)?.pop().map(|root| (key, root)))
}

/// Gives them back what `database` knows they lost, in the folder it has for `drive`, unless that is `stays` and goes on
/// without a merge, for which the database keeps what it knows. No engine runs for it. **This blocks.**
fn give_in(database: &Database, drive: &state::DriveId, stays: Option<&FolderRecord>) -> Given {
    let (key, root) = match root_in(database, drive) {
        Ok(Some((_, root))) if stays.is_some_and(|stays| !stays.merge && stays.is(&root)) => {
            return Given::All;
        }
        Ok(Some(found)) => found,
        Ok(None) => return Given::All,
        Err(error) => return Given::NotAll(chain(&error)),
    };
    let is_gone = || {
        let record = local_record(&root);
        record.is_some_and(|record| record.is_gone_from(&root.local_path))
    };
    match give_writing_back(database, (key, root.key)) {
        Ok(true) => Given::All,
        Ok(false) => Given::NotAll("some files can still only be read".to_owned()),
        Err(ConflictError::Folder(
            FolderProblem::Missing | FolderProblem::Replaced | FolderProblem::NotAFolder,
        )) if is_gone() => {
            info!(
                "the folder of a library that is no longer synced is gone; nothing is to be done in it"
            );
            Given::All
        }
        Err(ConflictError::Folder(
            problem @ (FolderProblem::Missing
            | FolderProblem::Replaced
            | FolderProblem::NotAFolder
            | FolderProblem::ReadOnly
            | FolderProblem::Unreadable(_)),
        )) => Given::Later(format!("{problem:?}")),
        Err(error) => Given::NotAll(chain(&error)),
    }
}

/// [`give_in`] with the database that `tree` has open.
async fn give_with(
    tree: &AccountTree,
    drive: &state::DriveId,
    stays: Option<FolderRecord>,
) -> Given {
    let database = match tree.database().await {
        Ok(database) => database,
        Err(error) => return Given::NotAll(chain(&error)),
    };
    let drive = drive.clone();
    let give = move || give_in(&database, &drive, stays.as_ref());
    tokio::task::spawn_blocking(give)
        .await
        .unwrap_or_else(|error| Given::NotAll(error.to_string()))
}

/// [`give_in`] with the database of the library `id`, which nobody has open any more.
async fn give_from_file(shared: &Shared, id: &str, drive: &state::DriveId) -> Given {
    let (folder, id, drive) = (tree::folder(shared), id.to_owned(), drive.clone());
    let give = move || {
        let opened = state::AccountKey::new(&id)
            .map_err(|error| Given::NotAll(error.to_string()))
            .and_then(|key| {
                state::Store::open(&folder, &key, None).map_err(|error| match error {
                    state::Error::InUse { .. } => Given::Later(chain(&error)),
                    _ => Given::NotAll(chain(&error)),
                })
            });
        let database = match opened {
            Ok(opened) => Database::new(opened.store),
            Err(given) => return given,
        };
        let given = give_in(&database, &drive, None);
        if let Err(error) = database.into_store().close() {
            debug!(error = %chain(&error), "a state database was not closed cleanly");
        }
        given
    };
    tokio::task::spawn_blocking(give)
        .await
        .unwrap_or_else(|error| Given::NotAll(error.to_string()))
}

/// Files that are given their write permission back beside the host, which waits for it only so long.
pub(super) struct GivingBack {
    /// The folder the library gets.
    next: FolderRecord,
    work: JoinHandle<Given>,
}

/// Gives the files of the library `id` their write permission back, which they lose where nothing can be changed, before the
/// database forgets which: it is about to have the library's folder as `next`. No engine runs for it. Whether they have it;
/// `None` when that takes longer than `limit`: it goes on `under_way`, for which the next call waits.
pub(super) async fn give_back(
    tree: &Arc<AccountTree>,
    (id, drive): (&str, &state::DriveId),
    next: &FolderRecord,
    limit: Duration,
    under_way: &mut Option<GivingBack>,
) -> Option<bool> {
    let until = tokio::time::Instant::now() + limit;
    loop {
        let mut now = under_way.take().unwrap_or_else(|| {
            let (tree, drive, next) = (Arc::clone(tree), drive.clone(), next.clone());
            let stays = Some(next.clone());
            GivingBack {
                next,
                work: tokio::spawn(async move { give_with(&tree, &drive, stays).await }),
            }
        });
        let Ok(given) = tokio::time::timeout_at(until, &mut now.work).await else {
            info!(library = %id, "the disk of the folder a library had does not answer; it is waited for");
            *under_way = Some(now);
            return None;
        };
        if now.next != *next {
            // The user chose another one since.
            continue;
        }
        return Some(match given {
            Ok(Given::All) => true,
            Ok(Given::Later(why) | Given::NotAll(why)) => {
                warn!(library = %id, %why, "files in the folder a library had before may only be readable");
                false
            }
            Err(error) => {
                warn!(library = %id, %error, "files in the folder a library had before may only be readable");
                false
            }
        });
    }
}

/// Has the database know that files in the folder it has for `drive` may have lost their write permission.
pub(super) async fn note_lost(tree: &AccountTree, drive: state::DriveId) -> Result<(), TreeError> {
    let Some((_, root)) = tree.sync_root(drive).await? else {
        return Ok(());
    };
    let database = tree.database().await?;
    tokio::task::spawn_blocking(move || note_writing_lost(&database, root.key))
        .await
        .map_err(|error| TreeError::Local(error.to_string()))??;
    Ok(())
}

/// Gives the files of the library `id` their write permission back as Asya Drive is about to be removed: nobody could do it
/// later. Nothing runs for the library. A disk that does not answer within the usual time is left alone.
pub(super) async fn give_back_for_removal(
    shared: &Shared,
    (id, drive): (&str, &str),
    tree: &AccountTree,
    folder: &FolderRecord,
) {
    let limit = shared.env.timing.engine_end;
    let silent = shared.looks.silent([folder.files().to_owned()], limit);
    let given = if silent.await.is_empty() {
        let Ok(drive) = state::DriveId::new(drive) else {
            return;
        };
        let is_open = tree.view().is_ready();
        if is_open {
            give_with(tree, &drive, None).await
        } else {
            give_from_file(shared, id, &drive).await
        }
    } else {
        Given::Later("its disk does not answer".to_owned())
    };
    if let Given::Later(why) | Given::NotAll(why) = given {
        warn!(library = %id, %why, "files of a library may only be readable after Asya Drive is removed");
    }
}

/// The same for the folder with the marker `marker`, whose library is gone, however long its disk is not there. `tree` is what
/// the library had, whose engine has ended. False when Asya Drive ends before that is done: it is in the account file, and
/// the next start goes on ([`go_on`]).
pub(crate) async fn give_back_left(
    shared: &Arc<Shared>,
    marker: &str,
    tree: Option<&AccountTree>,
) -> bool {
    let left = shared.with(|state| {
        let of_folder = |left: &&Leaving| left.folder.marker == marker;
        let mut leaving = state.leaving.iter().filter(of_folder);
        leaving.find_map(|left| Some((left.account.clone(), left.gives_back.clone()?)))
    });
    let Some((id, drive)) = left else {
        return true;
    };
    let Ok(drive) = state::DriveId::new(&drive) else {
        return true;
    };
    let (mut failures, mut refusals) = (0_u32, 0_u32);
    loop {
        let open = tree.filter(|tree| tree.view().is_ready());
        let given = match open {
            Some(tree) => give_with(tree, &drive, None).await,
            None => give_from_file(shared, &id, &drive).await,
        };
        match given {
            Given::All => return true,
            Given::Later(why) => {
                debug!(library = %id, %why, "the folder of a library that is gone cannot be looked at; its files are given their write permission later");
            }
            Given::NotAll(why) => {
                refusals += 1;
                if refusals >= TRIES {
                    warn!(library = %id, %why, "some files of a library that is gone may only be readable");
                    return true;
                }
            }
        }
        tokio::select! {
            () = tokio::time::sleep(backoff(shared, failures)) => {}
            () = shared.stop.cancelled() => return false,
        }
        failures = failures.saturating_add(1);
    }
}

/// Goes on with a library that was gone when the daemon started: its files get their write permission back, and then its state
/// database and its folder are free.
pub(super) async fn go_on(shared: Arc<Shared>, marker: String) {
    if !give_back_left(&shared, &marker, None).await {
        return;
    }
    let id = shared.with(|state| {
        let is_it = |left: &&Leaving| left.folder.marker == marker && left.gives_back.is_some();
        state
            .leaving
            .iter()
            .find(is_it)
            .map(|left| left.account.clone())
    });
    if !shelf::end_of_folder(&shared, &marker, None, None).await {
        return;
    }
    if let Some(id) = id {
        shared.with(|state| {
            // The file may have been changed by hand.
            crate::file::queue_database(&mut state.pending_databases, &id);
            state.deletable_databases.push(id);
        });
        shared.databases.notify_one();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;
    use crate::syncing::leaving::tests::Staged;

    const READ_ONLY: [Writing; 5] = [
        Writing::CheckOut,
        Writing::RequiredColumns,
        Writing::Approval,
        Writing::Protected,
        Writing::Refused,
    ];

    /// Nothing is written to a library that is known to refuse it, and nothing goes there in bulk before one upload showed
    /// that it may.
    #[test]
    fn the_engine_is_told_what_is_known() {
        assert_eq!(for_engine(Writing::NotKnown), Writes::Untried);
        assert_eq!(for_engine(Writing::Possible), Writes::Allowed);
        for writing in READ_ONLY {
            assert!(writing.is_read_only());
            assert_eq!(for_engine(writing), Writes::Never, "{writing:?}");
        }
    }

    #[test]
    fn what_the_engine_says_keeps_a_reason_that_is_known() {
        for before in READ_ONLY {
            assert_eq!(as_said(before, Writes::Never), before);
            assert_eq!(as_said(before, Writes::Untried), Writing::NotKnown);
        }
        for before in [Writing::NotKnown, Writing::Possible] {
            assert_eq!(as_said(before, Writes::Never), Writing::CheckOut);
            assert_eq!(as_said(before, Writes::Allowed), Writing::Possible);
        }
        // The next start says the same as the engine did.
        for writes in [Writes::Untried, Writes::Allowed, Writes::Never] {
            assert_eq!(for_engine(as_said(Writing::NotKnown, writes)), writes);
        }
    }

    /// A disk that does not answer holds nobody up for longer than the limit, and is not asked twice at the same time.
    #[tokio::test]
    async fn a_disk_that_does_not_answer_is_waited_for_in_parts() {
        let staged = Staged::new(&[]).await;
        let next = crate::syncing::record::tests::folder("/home/ada/Plans");
        let mut other = next.clone();
        other.marker = "4".repeat(32);
        let (ends, waits) = tokio::sync::oneshot::channel::<()>();
        let mut under_way = Some(GivingBack {
            next: next.clone(),
            work: tokio::spawn(async move {
                let _ = waits.await;
                Given::NotAll("made up".to_owned())
            }),
        });
        let of = (staged.id.as_str(), &staged.drive);
        let short = Duration::from_millis(20);
        for _ in 0..2 {
            let given = give_back(&staged.tree, of, &next, short, &mut under_way).await;
            assert_eq!(given, None);
            assert!(under_way.is_some());
        }
        ends.send(()).unwrap();
        let long = Duration::from_secs(60);
        let given = give_back(&staged.tree, of, &next, long, &mut under_way).await;
        assert_eq!(given, Some(false));
        assert!(under_way.is_none());

        // What was found out as the library was to get another folder is no answer for this one.
        under_way = Some(GivingBack {
            next: other,
            work: tokio::spawn(async { Given::NotAll("made up".to_owned()) }),
        });
        let given = give_back(&staged.tree, of, &next, long, &mut under_way).await;
        assert_eq!(given, Some(true), "no file of this one ever lost it");
        staged.end().await;
    }
}
