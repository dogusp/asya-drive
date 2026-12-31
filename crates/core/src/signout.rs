//! Signing an account out (DESIGN §9.4, §9.7): its task stops, its sign-in is deleted from the
//! password store, then its record. Nothing at Microsoft is revoked: Microsoft offers no
//! per-app revocation for a public client, and revoking sign-in sessions would sign the user out
//! on every device.
//!
//! With `refuse`, the account is marked as signing out in the account file before the deletion
//! and removed after it, so a sign-out cut short finishes at the next start; when the store
//! cannot delete (the keyring stays locked, the store is missing or has no default keyring, the
//! user cancels), the mark is removed and the account stays as it was. A store that shows no
//! keyring at all is never taken for one that holds nothing: the keyring holding the sign-in may
//! just be closed (KeePassXC with its database closed), so the daemon asks the store to open
//! one, as for a locked keyring (DESIGN §9.4), and deletes only once it answers. Should the
//! user create a new keyring at that prompt instead, a sign-in kept in an old keyring the store
//! no longer opens cannot be reached by any program; it stays there.
//!
//! A store that is open and finds nothing proves nothing either: the sign-in may be in a keyring
//! that is closed while another one is the default, which the store does not say. The account is
//! then removed, as the user asked, and its sign-in queued like a deferred one, so it is deleted
//! should its keyring open. The user is told nothing of it: there is nothing for them to do, and
//! most often the sign-in is simply gone (decided 2026-12-22).
//!
//! A prompt the store left open for this account (a sign-in again that was cancelled, or that
//! this sign-out cancels; a rotated sign-in) can still save a sign-in after the deletion, should
//! the user accept it later. Then the sign-in is queued too, whatever the deletion found, and
//! looked for until no such prompt can be left (`crate::saving`, decided 2026-12-22).
//!
//! The record is removed while the account's secret lock is still held, so a writer of rotated
//! sign-ins waiting for the lock finds the account gone and stores nothing after the deletion.
//!
//! With `defer` (**Remove anyway**) the account is removed at once, in the same write that queues
//! its sign-in for deletion; the worker deletes it whenever the store answers
//! (`crate::deletions`). With the queue full (10,000 sign-ins a store never let go of) it is
//! refused and the account stays: giving up an older entry would leave that sign-in behind with
//! nothing that remembers it.
//!
//! The account's `SharePoint` libraries go in the same step and the same write, and come back with it when that
//! write fails. They have no sign-in; their databases are deleted, and the user's files stay. One library alone ends the
//! same way ([`stop_library`]).

use std::sync::Arc;

use asya_drive_ipc::{
    Event,
    types::{SignOutResult, SignOutStep, StatusReason, WhenStoreUnreachable},
};
use asya_drive_secrets::{AccountKey, Availability, Error as StoreError};
use asya_drive_state::DriveId;
use tracing::{debug, info, warn};
use zbus::names::OwnedUniqueName;

use crate::{
    account,
    cancel::{Cancel, either},
    errors::{self, missing_reason},
    file::{FileError, MAX_QUEUED, Pending},
    saving,
    shared::{Account, Leaving, Library, Live, Shared, State},
    syncing::{AccountSync, record::FolderRecord, shelf, writing},
    tree::AccountTree,
};

/// A sign-out's id, caller and cancel flag.
#[derive(Debug, Clone)]
pub(crate) struct Attempt {
    pub(crate) id: String,
    pub(crate) caller: OwnedUniqueName,
    pub(crate) cancel: Cancel,
}

/// How a sign-out ended.
struct Outcome {
    result: SignOutResult,
    reason: Option<StatusReason>,
    details: Option<String>,
}

impl Outcome {
    fn of(result: SignOutResult) -> Self {
        Self {
            result,
            reason: None,
            details: None,
        }
    }
}

/// Runs the sign-out of `account` and reports how it ended. The caller marked the account as
/// signing out and stopped the sign-ins running for it.
pub(crate) async fn run(
    shared: Arc<Shared>,
    attempt: Attempt,
    account: String,
    when: WhenStoreUnreachable,
) {
    let outcome = sign_out(&shared, &attempt, &account, when).await;
    shared.with(|state| state.sign_outs.remove(&attempt.id));
    if outcome.result != SignOutResult::Ok {
        // The account stays as it was.
        shared.update(&account, |live| live.signing_out = false);
        account::start(&shared, &account, None);
    }
    info!(account = %account, result = ?outcome.result, "a sign-out ended");
    shared.emit(Event::SignOutProgress {
        to: attempt.caller,
        id: attempt.id,
        step: SignOutStep::Finished {
            result: outcome.result,
            reason: outcome.reason,
            details: outcome.details,
        },
    });
}

/// An account taken out of the state, with what is needed to bring it back.
struct Removed {
    /// Its position among the accounts.
    index: usize,
    live: Account,
    /// The number under which its sync folder stays taken.
    reserved: Option<u64>,
    /// Its `SharePoint` libraries, each with the number of its folder.
    libraries: Vec<(Library, Option<u64>)>,
}

/// What is left to do for one that was taken out: its database is to be closed and deleted, and its folder is another's to
/// take after that.
struct Left {
    id: String,
    folder: Option<FolderRecord>,
    /// The id of its drive, once it was known.
    drive: Option<String>,
    tree: Arc<AccountTree>,
    sync: Arc<AccountSync>,
}

impl Left {
    fn of_account(live: &Account) -> Self {
        Self::of(&live.live, live.own.identity.drive_id())
    }

    fn of_library(library: &Library) -> Self {
        Self::of(&library.live, Some(&library.drive_id))
    }

    fn of(live: &Live, drive: Option<&str>) -> Self {
        Self {
            id: live.record.id.clone(),
            folder: live.record.folder.clone(),
            drive: drive.map(str::to_owned),
            tree: Arc::clone(&live.tree),
            sync: Arc::clone(&live.sync),
        }
    }
}

/// Queues the state database of `live`, which is taken out of the state in the same step, for deletion, and keeps its
/// folder taken until [`delete_database`] has seen its engine end: the number of that. `drive_of_library` is given for a library.
fn let_go(
    shared: &Shared,
    state: &mut State,
    live: &Live,
    drive_of_library: Option<&str>,
) -> Option<u64> {
    let id = &live.record.id;
    state.checks.forget_account(id);
    crate::file::queue_database(&mut state.pending_databases, id);
    let folder = shelf::as_left(shared, live.record.folder.clone()?);
    let (id, name) = (id.clone(), live.record.name.clone());
    Some(match drive_of_library {
        Some(drive) => state.reserve_of_library(id, name, folder, drive),
        None => state.reserve(id, name, folder),
    })
}

/// Takes that back, as `live` stays after all. Of the folders that are left only the one that was `reserved` for it is
/// taken back: a setup can have reserved the same one, and goes on.
fn keep(state: &mut State, live: &mut Live, reserved: Option<u64>) {
    // Its engine was told to stop, and may have ended while there was nobody to note that for.
    live.synced.running = false;
    let id = &live.record.id;
    state.pending_databases.retain(|queued| queued != id);
    let is_its = |left: &Leaving| Some(left.reservation) == reserved;
    state.leaving.retain(|left| !is_its(left));
}

/// Takes the account and its libraries out of the state; their state databases are queued for
/// deletion and, with `queue`, so are its sign-in and the prompts left open for it.
fn remove(shared: &Shared, account: &str, queue: bool) -> Option<Removed> {
    shared.with(|state| {
        let index = state
            .accounts
            .iter()
            .position(|live| live.record.id == account)?;
        // In the same step, so there is no moment in which another account could take a folder.
        let live = state.accounts.remove(index);
        let reserved = let_go(shared, state, &live.live, None);
        if queue {
            Shared::queue_deletion(state, account, live.own.prompts.clone());
        }
        let below = |library: &mut Library| library.account == account;
        let libraries: Vec<Library> = state.libraries.extract_if(.., below).collect();
        let libraries = libraries.into_iter().map(|library| {
            let reserved = let_go(shared, state, &library.live, Some(&library.drive_id));
            (library, reserved)
        });
        Some(Removed {
            index,
            live,
            reserved,
            libraries: libraries.collect(),
        })
    })
}

/// Brings a removed account back to its place, with its libraries: its removal could not be written.
fn put_back(shared: &Shared, removed: Removed) {
    let Removed {
        index,
        mut live,
        reserved,
        libraries,
    } = removed;
    let account = live.record.id.clone();
    shared.with(|state| {
        state
            .pending_deletions
            .retain(|queued| queued.account != account);
        keep(state, &mut live.live, reserved);
        state.accounts.insert(index.min(state.accounts.len()), live);
        for (mut library, reserved) in libraries {
            keep(state, &mut library.live, reserved);
            state.libraries.push(library);
        }
    });
}

/// [`delete_database`] for the account and for each of its libraries.
fn delete_databases(shared: &Arc<Shared>, removed: &Removed) {
    delete_database(shared, Left::of_account(&removed.live));
    for (library, _) in &removed.libraries {
        delete_database(shared, Left::of_library(library));
    }
}

/// Closes the state database of what was taken out once its engine ended, then lets the
/// worker delete it, and others have its folder. Called once nothing can bring it back.
///
/// With files on demand the folder's files are moved back first, without those that are online only (DESIGN §20):
/// they are on the drive, and nobody could download them any more.
fn delete_database(shared: &Arc<Shared>, left: Left) {
    let shared_after = Arc::clone(shared);
    let Left {
        id,
        folder,
        drive,
        tree,
        sync,
    } = left;
    // Only a folder with files on demand has anything to ask the database.
    let is_stored = (folder.as_ref()).is_some_and(|folder| folder.storage.is_some());
    let drive = drive.and_then(|drive| DriveId::new(&drive).ok());
    shared.spawn(async move {
        let _still = sync.hold().await;
        if let Some(folder) = folder {
            // Before the database goes, which alone knows which files lost their write permission.
            if !writing::give_back_left(&shared_after, &folder.marker, Some(&tree)).await {
                // Asya Drive ends. It is in the account file, and the next start goes on with it.
                return;
            }
            let known = match drive.filter(|_| is_stored) {
                Some(drive) => shelf::known_in(&shared_after, &tree, drive, &folder).await,
                None => None,
            };
            let sync = Some((&*sync, true));
            if !shelf::end_of_folder(&shared_after, &folder.marker, sync, known).await {
                // Asya Drive ends. It is in the account file, and the next start goes on with both.
                return;
            }
        }
        tree.close(crate::tree::Closed::Removed).await;
        shared_after.with(|state| state.deletable_databases.push(id));
        shared_after.databases.notify_one();
    });
}

/// Takes the library `id` out of the state, ends what runs for it and lets go of its database and its folder: with its place
/// and the number of the folder. `None` when it is not there any more.
fn take_library(
    shared: &Shared,
    state: &mut State,
    id: &str,
) -> Option<(usize, Library, Option<u64>)> {
    let is_it = |library: &Library| library.live.record.id == id;
    let index = state.libraries.iter().position(is_it)?;
    let mut library = state.libraries.remove(index);
    account::end(&mut library.live);
    let reserved = let_go(shared, state, &library.live, Some(&library.drive_id));
    Some((index, library, reserved))
}

/// Takes out the library `id`, which could not be written as it was added. Its account may have started it meanwhile, so
/// it can have tasks and a database: they end as those of one that is stopped.
pub(crate) fn drop_library(shared: &Arc<Shared>, id: &str) {
    if let Some((_, library, _)) = shared.with(|state| take_library(shared, state, id)) {
        delete_database(shared, Left::of_library(&library));
    }
}

/// Ends syncing the library `id` for good (DESIGN §22.9): its record and its state database go, and every file stays where
/// it is but those that are online only. Nothing changes on the site. It is also how a setup that is not finished is
/// given up. The caller marked it as ending ([`Live::signing_out`]).
///
/// # Errors
///
/// When the account file cannot be written: the library is there as before then, and goes on.
pub(crate) async fn stop_library(shared: &Arc<Shared>, id: &str) -> Result<(), FileError> {
    let taken = shared.with(|state| take_library(shared, state, id));
    let Some((index, mut library, reserved)) = taken else {
        // Its account was removed meanwhile, and it with that.
        return Ok(());
    };
    if let Err(error) = shared.persist().await {
        let is_back = shared.with(|state| {
            library.live.signing_out = false;
            // Without its account it ends all the same, and what was let go of stays so.
            if state.account(&library.account).is_none() {
                return Err(Box::new(library));
            }
            keep(state, &mut library.live, reserved);
            let index = index.min(state.libraries.len());
            state.libraries.insert(index, library);
            Ok(())
        });
        // Whatever the file holds after the failure, it gets what is true.
        shared.persist_until_written();
        let Err(library) = is_back else {
            account::start_library(shared, id);
            return Err(error);
        };
        delete_database(shared, Left::of_library(&library));
        return Ok(());
    }
    info!(library = %id, "a library does not sync any more; its files stay");
    delete_database(shared, Left::of_library(&library));
    shared.accounts_changed();
    Ok(())
}

fn failed(what: &str, error: &str) -> Outcome {
    Outcome {
        result: SignOutResult::Failed,
        reason: None,
        details: Some(errors::sign_out_failed(what, error)),
    }
}

fn not_written(error: &crate::file::FileError) -> Outcome {
    failed("writing the account file", &asya_drive_log::chain(error))
}

async fn sign_out(
    shared: &Arc<Shared>,
    attempt: &Attempt,
    account: &str,
    when: WhenStoreUnreachable,
) -> Outcome {
    account::stop(shared, account);
    if when == WhenStoreUnreachable::Defer {
        if shared.with(|state| state.pending_deletions.len() >= MAX_QUEUED) {
            return failed(
                "putting the sign-in on the list of those to delete later",
                "the list is full: the password store has not let Asya Drive delete thousands of \
                 sign-ins",
            );
        }
        let Some(removed) = remove(shared, account, true) else {
            return Outcome::of(SignOutResult::Ok);
        };
        if let Err(error) = shared.persist().await {
            put_back(shared, removed);
            // Whatever the file holds after the failure, it gets the account back.
            shared.persist_until_written();
            return not_written(&error);
        }
        delete_databases(shared, &removed);
        shared.deletions.notify_one();
        shared.accounts_changed();
        debug!(account = %account, "an account was removed; its sign-in is queued for deletion");
        return Outcome::of(SignOutResult::Ok);
    }

    shared.with(|state| {
        if let Some(live) = state.account_mut(account) {
            live.own.pending = Some(Pending::SigningOut);
        }
        state.checks.forget_account(account);
    });
    let unmark = || async {
        shared.with(|state| {
            if let Some(live) = state.account_mut(account) {
                live.own.pending = None;
            }
        });
        // With the mark left in the file, the next start would finish the sign-out and take the
        // account's database too.
        if let Err(error) = shared.persist().await {
            warn!(error = %asya_drive_log::chain(&error), "cannot take a sign-out back in the account file; trying again");
            shared.persist_until_written();
        }
    };
    if let Err(error) = shared.persist().await {
        unmark().await;
        return not_written(&error);
    }
    let Ok(key) = AccountKey::new(account) else {
        unmark().await;
        return Outcome::of(SignOutResult::Failed);
    };
    delete(shared, attempt, account, &key, unmark).await
}

/// Deletes the account's sign-in and, once it is gone, the account; asks the store to unlock or
/// open a keyring when it shows none. `unmark` removes the signing-out mark when it cannot.
async fn delete<F: Future<Output = ()>>(
    shared: &Arc<Shared>,
    attempt: &Attempt,
    account: &str,
    key: &AccountKey,
    unmark: impl FnOnce() -> F,
) -> Outcome {
    let store = &shared.env.store;
    let cancelled = || either(&attempt.cancel, &shared.stop);
    let _work = shared.user_work();
    let lock = shared.secret_lock(account);
    let guard = tokio::select! {
        guard = lock.lock() => guard,
        () = cancelled() => {
            unmark().await;
            return Outcome::of(SignOutResult::Cancelled);
        }
    };
    let mut outcome = Outcome::of(SignOutResult::KeyringStillLocked);
    for _ in 0..3 {
        // Before the deletion: what a service saved before it left the bus is found by it. No
        // other prompt can come up meanwhile, as storing takes the lock.
        let prompts = shared.with(|state| {
            let live = state.account(account);
            live.map(|live| live.own.prompts.clone())
        });
        let prompts = saving::left_open(shared, prompts.unwrap_or_default()).await;
        let error = match store.delete(key, cancelled()).await {
            Ok(found) => {
                debug!(account = %account, found, prompts = prompts.len(), "deleted an account's sign-in");
                shared.user_acted();
                let queue = found == 0 || !prompts.is_empty();
                shared.with(|state| {
                    if let Some(live) = state.account_mut(account) {
                        live.own.prompts = prompts;
                    }
                });
                // Removed before the lock is let go: see the module documentation.
                let removed = remove(shared, account, queue);
                drop(guard);
                drop(lock);
                // Should this write fail, the file still marks the account as signing out, and
                // the next start finishes it.
                shared.persist_or_log().await;
                shared.release_secret_lock(account);
                if let Some(removed) = removed {
                    delete_databases(shared, &removed);
                }
                if queue {
                    shared.deletions.notify_one();
                }
                shared.accounts_changed();
                return Outcome::of(SignOutResult::Ok);
            }
            Err(error) => error,
        };
        let open = match error {
            StoreError::Locked => true,
            // Nothing found and no keyring open: it may hold the sign-in.
            StoreError::NoKeyring => match store.availability().await {
                Ok(Availability::NoKeyring | Availability::Locked) => true,
                // Opened meanwhile: delete again.
                Ok(Availability::Unlocked) => continue,
                Ok(Availability::NoDefaultKeyring) => {
                    outcome = Outcome::of(SignOutResult::NoDefaultKeyring);
                    break;
                }
                Err(error) => {
                    outcome = store_outcome(&error);
                    break;
                }
            },
            error => {
                outcome = store_outcome(&error);
                break;
            }
        };
        if open {
            shared.emit(Event::SignOutProgress {
                to: attempt.caller.clone(),
                id: attempt.id.clone(),
                step: SignOutStep::WaitingForKeyring,
            });
            match store.unlock(cancelled()).await {
                Ok(_) => shared.user_acted(),
                Err(error) => {
                    outcome = store_outcome(&error);
                    break;
                }
            }
        }
    }
    drop(guard);
    unmark().await;
    outcome
}

/// What a store error means for a sign-out with `refuse`.
fn store_outcome(error: &StoreError) -> Outcome {
    match error {
        StoreError::Cancelled => Outcome::of(SignOutResult::Cancelled),
        StoreError::Dismissed | StoreError::Locked | StoreError::NoKeyring => {
            Outcome::of(SignOutResult::KeyringStillLocked)
        }
        other => Outcome {
            result: SignOutResult::NoSecretStore,
            // A deletion needs no encryption: a store that has none cannot be "not running".
            reason: Some(match missing_reason(other) {
                StatusReason::NotRunning => StatusReason::NotRunning,
                _ => StatusReason::NotAnswering,
            }),
            details: None,
        },
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::testing::Session;
    use crate::{
        databases::tests::shared,
        file::tests::record,
        libraries::{LibraryRecord, tests::library},
        syncing::{
            record::{
                Step,
                tests::{folder, stored},
            },
            setup::others,
        },
    };

    /// Accounts 1, which has a sync folder, and 2.
    fn add_accounts(shared: &Shared) -> (String, String) {
        let mut one = Account::new(record(1));
        one.record.folder = Some(folder("/home/ada/OneDrive"));
        one.synced.running = true;
        let two = Account::new(record(2));
        let ids = (one.record.id.clone(), two.record.id.clone());
        shared.with(|state| state.accounts = vec![one, two]);
        ids
    }

    /// The engine of an account that was signed out can be in a long step of the disk. Until it
    /// ended, nobody else has its folder.
    #[tokio::test]
    async fn a_folder_is_free_only_once_its_engine_ended() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let shared = shared(&session, dir.path()).await;
        let (one, two) = add_accounts(&shared);
        let taken = || {
            let (others, marks) = shared.with(|state| others(state, &two, false)).unwrap();
            assert_eq!(others.len(), marks.len());
            others.len()
        };
        assert_eq!(taken(), 1);
        let sync = shared.with(|state| Arc::clone(&state.live(&one).unwrap().sync));
        let step = sync.take_seat().await;
        let removed = remove(&shared, &one, false).unwrap();
        assert_eq!(taken(), 1);
        delete_databases(&shared, &removed);
        // The runtime of this test has one thread: whatever the other task can do, it has done.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert_eq!(taken(), 1);
        drop(step);
        let free = async {
            while taken() > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), free)
            .await
            .unwrap();
        shared.stop.cancel();
    }

    /// A sign-out that cannot be written leaves the account as it was, but for the engine, which
    /// ended.
    #[tokio::test]
    async fn an_account_that_comes_back_has_its_folder_and_no_engine() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let shared = shared(&session, &file.join("state")).await;
        let (one, two) = add_accounts(&shared);
        let attempt = Attempt {
            id: "x".to_owned(),
            caller: OwnedUniqueName::try_from(":1.1").unwrap(),
            cancel: Cancel::new(),
        };
        let outcome = sign_out(&shared, &attempt, &one, WhenStoreUnreachable::Defer).await;
        assert_eq!(outcome.result, SignOutResult::Failed);
        shared.with(|state| {
            let ids: Vec<&str> = state
                .accounts
                .iter()
                .map(|live| live.record.id.as_str())
                .collect();
            assert_eq!(ids, [one.as_str(), two.as_str()]);
            assert!(!state.accounts[0].synced.running);
            assert_eq!(state.leaving.len(), 0);
            assert_eq!(state.pending_databases.len(), 0);
            assert_eq!(state.pending_deletions.len(), 0);
        });
        shared.stop.cancel();
    }

    /// A sign-out does not wait for a setup, so both can have reserved the folder. In every order it stays reserved as
    /// long as one of them needs it, or nobody would move its files back.
    #[tokio::test]
    async fn a_setup_and_a_sign_out_take_back_only_their_own_reservation() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let shared = shared(&session, dir.path()).await;
        let (one, _) = add_accounts(&shared);
        let marker = shared.with(|state| {
            let folder = state.live(&one).unwrap().record.folder.clone();
            folder.unwrap().marker
        });
        let running = crate::Running {
            shared: Arc::clone(&shared),
        };
        let sync = shared.with(|state| Arc::clone(&state.live(&one).unwrap().sync));
        let of_setup = || {
            Some(crate::syncing::setup::Left {
                marker: marker.clone(),
                sync: Arc::clone(&sync),
                known: None,
            })
        };
        let left = || {
            shared.with(|state| {
                let left = state.leaving.iter();
                left.map(|left| left.reservation).collect::<Vec<_>>()
            })
        };

        // The account goes before the setup has given it another folder: the setup fails, the sign-out goes on.
        let setup = running.reserve_left(&one, Some(&marker));
        let removed = remove(&shared, &one, false).unwrap();
        assert_eq!(left().len(), 2);
        running.unreserve(&one, setup, of_setup());
        assert_eq!(left(), [removed.reserved.unwrap()]);
        // It could not be written: the account has its folder again, and nobody else needs it.
        put_back(&shared, removed);
        assert_eq!(left(), Vec::<u64>::new());

        // The account is back before the setup goes on, which leaves the folder after that.
        let setup = running.reserve_left(&one, Some(&marker));
        let removed = remove(&shared, &one, false).unwrap();
        put_back(&shared, removed);
        assert_eq!(left(), [setup.unwrap()]);
        running.unreserve(&one, setup, of_setup());
        assert_eq!(left(), Vec::<u64>::new());

        // Nobody else has it: it is not let go with the account gone, and the setup has its files moved back.
        let setup = running.reserve_left(&one, Some(&marker));
        let own = remove(&shared, &one, false).unwrap().reserved;
        shared.with(|state| state.leaving.retain(|left| Some(left.reservation) != own));
        running.unreserve(&one, setup, of_setup());
        assert_eq!(left(), [setup.unwrap()]);
        let moved = async {
            while !left().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), moved)
            .await
            .unwrap();
        shared.stop.cancel();
    }

    /// The records of the libraries there are.
    fn libraries(state: &State) -> Vec<LibraryRecord> {
        state.libraries.iter().map(Library::to_record).collect()
    }

    /// Waits until the databases of `ids` may be deleted.
    async fn closed(shared: &Shared, ids: &[&String]) {
        let done = async {
            while !shared.with(|state| {
                let all = &state.deletable_databases;
                ids.iter().all(|id| all.contains(id))
            }) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(20), done)
            .await
            .unwrap();
    }

    /// The libraries go with their account and come back with it; another account's stay.
    #[tokio::test]
    async fn libraries_go_and_come_back_with_their_account() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let shared = shared(&session, dir.path()).await;
        let (one, _) = add_accounts(&shared);
        let mut away = library(1, &record(1));
        away.folder = Some(stored(folder("/home/ada/Plans"), Step::There));
        let (plain, other) = (library(2, &record(1)), library(3, &record(2)));
        let all = [other.clone(), away.clone(), plain.clone()];
        shared.with(|state| state.libraries = all.iter().cloned().map(Library::new).collect());

        let removed = remove(&shared, &one, false).unwrap();
        shared.with(|state| {
            assert_eq!(libraries(state), std::slice::from_ref(&other));
            let queued = [one.clone(), away.id.clone(), plain.id.clone()];
            assert_eq!(state.pending_databases, queued);
            assert_eq!(state.deletable_databases, [] as [String; 0]);
            // Of each that has a folder: an engine may still be at work in it.
            let left: Vec<&str> = state.leaving.iter().map(|l| l.account.as_str()).collect();
            assert_eq!(left, [one.as_str(), away.id.as_str()]);
        });
        put_back(&shared, removed);
        shared.with(|state| {
            assert_eq!(libraries(state), all);
            assert!(state.pending_databases.is_empty() && state.leaving.is_empty());
            // No file is moved back in this test: its folder is not there.
            state.libraries[1].live.record.folder = None;
        });

        delete_databases(&shared, &remove(&shared, &one, false).unwrap());
        closed(&shared, &[&away.id, &plain.id]).await;
        shared.stop.cancel();
    }

    /// One library ends alone: its account and the others go on, and nothing in its folder is touched.
    #[tokio::test]
    async fn one_library_ends_and_its_files_stay() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let shared = shared(&session, &dir.path().join("state")).await;
        let (one, _) = add_accounts(&shared);
        let place = dir.path().join("Plans");
        std::fs::create_dir(&place).unwrap();
        std::fs::write(place.join("plan.txt"), "mine").unwrap();
        let mut plans = library(1, &record(1));
        plans.folder = Some(folder(place.to_str().unwrap()));
        let other = library(2, &record(1));
        shared.with(|state| {
            state.libraries = vec![Library::new(plans.clone()), Library::new(other.clone())];
        });

        stop_library(&shared, &plans.id).await.unwrap();
        shared.with(|state| {
            assert_eq!(libraries(state), std::slice::from_ref(&other));
            assert!(state.account(&one).is_some());
        });
        closed(&shared, &[&plans.id]).await;
        assert_eq!(std::fs::read(place.join("plan.txt")).unwrap(), b"mine");
        // Somebody else ended it already.
        stop_library(&shared, &plans.id).await.unwrap();
        shared.stop.cancel();
    }

    /// When that cannot be written, the library is there as before, at its place.
    #[tokio::test]
    async fn a_library_whose_end_cannot_be_written_stays() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let shared = shared(&session, &file.join("state")).await;
        add_accounts(&shared);
        let mut plans = library(1, &record(1));
        plans.folder = Some(folder("/home/ada/Plans"));
        let all = [plans.clone(), library(2, &record(1))];
        shared.with(|state| {
            state.libraries = all.iter().cloned().map(Library::new).collect();
            state.libraries[0].live.signing_out = true;
        });
        stop_library(&shared, &plans.id).await.unwrap_err();
        shared.with(|state| {
            assert_eq!(libraries(state), all);
            assert!(!state.libraries[0].live.signing_out);
            assert!(state.pending_databases.is_empty() && state.leaving.is_empty());
            assert_eq!(state.deletable_databases, [] as [String; 0]);
        });
        shared.stop.cancel();
    }

    #[test]
    fn store_errors_become_the_four_sentences() {
        assert_eq!(
            store_outcome(&StoreError::Cancelled).result,
            SignOutResult::Cancelled
        );
        assert_eq!(
            store_outcome(&StoreError::Dismissed).result,
            SignOutResult::KeyringStillLocked
        );
        // No keyring open is never "no default keyring": that is asked of the store itself.
        assert_eq!(
            store_outcome(&StoreError::NoKeyring).result,
            SignOutResult::KeyringStillLocked
        );
        let missing = store_outcome(&StoreError::TimedOut);
        assert_eq!(missing.result, SignOutResult::NoSecretStore);
        assert_eq!(missing.reason, Some(StatusReason::NotAnswering));
        let missing = store_outcome(&StoreError::Protocol("x"));
        assert_eq!(missing.reason, Some(StatusReason::NotAnswering));
    }
}
