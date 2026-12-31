//! The queue of state databases to delete: those of accounts that were removed (`file`, "The
//! queue of state databases to delete"). They hold the names of the user's files, so none is left
//! behind: an entry leaves the queue only once everything of the account's is deleted, and the
//! queue is in the account file, so a crash or a full disk only delays it. The one exception is a
//! file that proves to be another account's or another program's: it is left alone for good.
//!
//! One queued by a sign-out is deleted only once the account file says that the account is gone: until
//! then a failed write may bring the account back, and it needs its database.
//!
//! # What no account is known for
//!
//! The account file may have been set aside as unreadable, be missing, or be an older one from a backup,
//! and the right one be put back by hand; its accounts need their databases and journals then. So what
//! belongs to no account and to no entry of the queues goes only when all of this holds
//! ([`remove_unknown`]):
//!
//! - No account file set aside is kept.
//! - It was found without an account on a first day and on [`KEPT_DAYS`] different days after it. A note
//!   beside the account file ([`UNKNOWN_FILE`]) has these days. Days are counted by looks and not by the
//!   clock's difference: a clock that jumps ahead is one day more, and a computer that was off adds none.
//!   The note forgets an account that is known again, and everything while a file set aside is
//!   kept, so the days begin after that one went. One that cannot be read counts as none: the days begin again.
//!   A note from a backup brings its days with it; at worst an account that the backup didn't know yet is
//!   set up again as a merge.
//! - None of it was written for [`KEPT_ASIDE_FOR`]: otherwise somebody uses it, perhaps a daemon of
//!   another session.
//!
//! After that nothing says whose it was, and it would keep the names of the user's files for good. The
//! database goes first, as its lock and its owner are looked at then; one that is in use or not the
//! account's stays, with its journals.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    sync::Arc,
    time::SystemTime,
};

use asya_drive_ipc::types::is_id;
use asya_drive_log::chain;
use asya_drive_state::{AccountKey, Error as StateError, Store};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::{
    file::{AccountFile, KEPT_ASIDE_FOR},
    shared::Shared,
    syncing::remove_journals,
    tree,
    waiting::backoff,
};

/// The name of the note of accounts nobody knows, in the state folder.
const UNKNOWN_FILE: &str = "unknown-databases.json";

/// The format of the note.
const NOTE_VERSION: u32 = 1;

/// On how many days after the first one an account has to be looked at and be unknown before its files go.
const KEPT_DAYS: usize = 30;

/// A day, in seconds.
const DAY: i64 = 24 * 60 * 60;

/// Works through the queue until the daemon stops.
pub(crate) async fn run(shared: Arc<Shared>) {
    let mut failures = 0_u32;
    loop {
        let failed = pass(&shared).await;
        let wait = async {
            if failed {
                tokio::time::sleep(backoff(&shared, failures)).await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = shared.databases.notified() => {}
            () = wait => {}
            () = shared.stop.cancelled() => return,
        }
        failures = if failed {
            failures.saturating_add(1)
        } else {
            0
        };
    }
}

/// Deletes everything of `account`, which was removed, in `folder`; whether its database was its own. The
/// error says whether it is only still in use.
fn delete(folder: &Path, account: &str) -> Result<bool, (bool, String)> {
    let Ok(key) = AccountKey::new(account) else {
        // The queue holds only account ids, which are keys.
        return Ok(false);
    };
    // The engine's journals first: with the database gone nothing would look for them.
    remove_journals(folder, account, None).map_err(|error| (false, chain(&error)))?;
    delete_database(folder, &key)
}

/// The same for an account nobody knows. The journals go only after a database that was free and the
/// account's; should they not go, the next look finds them by their names.
fn delete_unknown(folder: &Path, account: &str) -> Result<bool, (bool, String)> {
    let Ok(key) = AccountKey::new(account) else {
        return Ok(false);
    };
    let is_own = delete_database(folder, &key)?;
    if is_own {
        remove_journals(folder, account, None).map_err(|error| (false, chain(&error)))?;
    }
    Ok(is_own)
}

/// Deletes the database of `key` and what belongs to it, once it is known to be free and the account's.
fn delete_database(folder: &Path, key: &AccountKey) -> Result<bool, (bool, String)> {
    match Store::delete(folder, key) {
        // Not the account's file at all, whatever its name: it stays, and will not be another one
        // later, so trying again would never end.
        Err(error @ (StateError::OtherAccount { .. } | StateError::Foreign { .. })) => {
            warn!(account = key.as_str(), error = %chain(&error), "what has the name of an account's state database is not its own; it is left alone");
            Ok(false)
        }
        deleted => deleted.map(|()| true).map_err(|error| {
            let busy = matches!(error, StateError::InUse { .. });
            (busy, chain(&error))
        }),
    }
}

/// On which days accounts nobody knows were found, by their ids; days since 1970.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Note {
    version: u32,
    accounts: BTreeMap<String, BTreeSet<i64>>,
}

impl Note {
    /// The note as it is; an empty one when there is none that can be read. **This blocks.**
    fn read(file: &AccountFile) -> Self {
        let read = match file.read_beside(UNKNOWN_FILE) {
            Ok(None) => return Self::default(),
            Ok(Some(bytes)) => {
                serde_json::from_slice::<Self>(&bytes).map_err(|error| chain(&error))
            }
            Err(error) => Err(chain(&error)),
        };
        match read {
            Ok(note) if note.version == NOTE_VERSION => note,
            Ok(note) => {
                debug!(
                    version = note.version,
                    "the note of accounts nobody knows is of another format; it begins again"
                );
                Self::default()
            }
            Err(error) => {
                warn!(%error, "cannot read the note of accounts nobody knows; it begins again");
                Self::default()
            }
        }
    }

    /// Writes the note when it is another than `before`. Should that fail, no day is counted. **This
    /// blocks.**
    fn save(mut self, file: &AccountFile, before: &Self) {
        if self.accounts == before.accounts {
            return;
        }
        self.version = NOTE_VERSION;
        let saved = serde_json::to_string(&self)
            .map_err(|error| chain(&error))
            .and_then(|text| {
                let saved = file.save_beside(UNKNOWN_FILE, &text);
                saved.map_err(|error| chain(&error))
            });
        if let Err(error) = saved {
            warn!(%error, "cannot write the note of accounts nobody knows");
        }
    }
}

/// Notes that the accounts `found`, which nobody knows, were looked at on the day of `now`, and gives those
/// whose time is over; with each it says whether its files are old enough. **This blocks.**
fn note(file: &AccountFile, found: &BTreeMap<String, bool>, now: i64) -> Vec<String> {
    let before = Note::read(file);
    let mut note = before.clone();
    note.accounts.retain(|id, _| found.contains_key(id));
    let mut due = Vec::new();
    for (id, is_old) in found {
        let days = note.accounts.entry(id.clone()).or_default();
        // The first day is the one it was first seen on.
        if days.len() <= KEPT_DAYS {
            days.insert(now.div_euclid(DAY));
        }
        if *is_old && days.len() > KEPT_DAYS {
            due.push(id.clone());
        }
    }
    note.save(file, &before);
    due
}

/// Deletes what is left of accounts nobody knows, once its time is over (see the module documentation).
/// What fails is logged, and the next look tries again.
pub(crate) async fn remove_unknown(shared: &Shared) {
    look(shared, crate::unix_now()).await;
}

/// The look of [`remove_unknown`] at the time `now`.
async fn look(shared: &Shared, now: i64) {
    let file = shared.file();
    let folder = tree::folder(shared);
    let found = tokio::task::spawn_blocking(move || {
        if file.keeps_copies().map_err(|error| chain(&error))? {
            Note::default().save(&file, &Note::read(&file));
            return Ok(None);
        }
        let found = left_alone(&folder, now).map_err(|error| chain(&error))?;
        Ok(Some(found))
    })
    .await
    .unwrap_or_else(|error| Err(error.to_string()));
    let mut found = match found {
        Ok(Some(found)) => found,
        Ok(None) => return,
        Err(error) => {
            warn!(%error, "cannot look for the state databases of accounts nobody knows");
            return;
        }
    };
    found.retain(|id, _| !is_known(shared, id));
    let file = shared.file();
    let due = match tokio::task::spawn_blocking(move || note(&file, &found, now)).await {
        Ok(due) => due,
        Err(error) => {
            warn!(%error, "cannot note the state databases of accounts nobody knows");
            return;
        }
    };
    for id in due {
        // Looked at last, so an account that came meanwhile is known. A new one has a new id.
        if is_known(shared, &id) || shared.stop.is_cancelled() {
            continue;
        }
        let folder = tree::folder(shared);
        let account = id.clone();
        let deleted = tokio::task::spawn_blocking(move || delete_unknown(&folder, &account))
            .await
            .unwrap_or_else(|error| Err((false, error.to_string())));
        match deleted {
            Ok(true) => {
                debug!(account = %id, "deleted the state database of an account nobody knows");
            }
            Ok(false) => {}
            Err((true, _)) => {
                debug!(account = %id, "the state database of an account nobody knows is in use");
            }
            Err((false, error)) => {
                warn!(account = %id, %error, "cannot delete the state database of an account nobody knows");
            }
        }
    }
}

/// Whether `id` is an account's or a library's, or in one of the queues.
fn is_known(shared: &Shared, id: &str) -> bool {
    shared.with(|state| {
        state.live(id).is_some()
            || state.library(id).is_some()
            || state.leaving.iter().any(|leaving| leaving.account == id)
            || state.pending_databases.iter().any(|queued| queued == id)
    })
}

/// The accounts that have files in `folder`, each with whether none of them was written in the
/// [`KEPT_ASIDE_FOR`] before `now`. **This blocks.**
fn left_alone(folder: &Path, now: i64) -> io::Result<BTreeMap<String, bool>> {
    let entries = match std::fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        entries => entries?,
    };
    let mut accounts: BTreeMap<String, bool> = BTreeMap::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some((id, _)) = name.to_str().and_then(|name| name.split_once('.')) else {
            continue;
        };
        if !is_id(id) {
            continue;
        }
        let written = match entry.metadata() {
            // SQLite removes its files beside a database that is closed.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            metadata => metadata?.modified()?,
        };
        // A time from the future, or before 1970, says nothing.
        let is_old = written
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()
            .and_then(|at| i64::try_from(at.as_secs()).ok())
            .is_some_and(|at| now.saturating_sub(at) > KEPT_ASIDE_FOR);
        *accounts.entry(id.to_owned()).or_insert(true) &= is_old;
    }
    Ok(accounts)
}

/// Tries every entry once; whether one is left.
async fn pass(shared: &Shared) -> bool {
    let queue = shared.with(|state| state.deletable_databases.clone());
    let mut failed = false;
    let mut done = Vec::new();
    for id in queue {
        if shared.stop.is_cancelled() {
            return false;
        }
        let folder = tree::folder(shared);
        let account = id.clone();
        let deleted = tokio::task::spawn_blocking(move || delete(&folder, &account))
            .await
            .unwrap_or_else(|error| Err((false, error.to_string())));
        match deleted {
            Ok(deleted) => {
                if deleted {
                    debug!(account = %id, "deleted the state database of a removed account");
                }
                done.push(id);
            }
            Err((busy, error)) => {
                if busy {
                    debug!(account = %id, "a removed account's state database is still in use");
                } else {
                    warn!(account = %id, %error, "cannot delete the state database of a removed account yet; trying again later");
                }
                failed = true;
            }
        }
    }
    if !done.is_empty() {
        shared.with(|state| {
            state.pending_databases.retain(|id| !done.contains(id));
            state.deletable_databases.retain(|id| !done.contains(id));
        });
        // Should this fail, the next start deletes what is not there, which succeeds.
        shared.persist_or_log().await;
    }
    failed
}

#[cfg(test)]
#[allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a panic is how a test fails"
)]
pub(crate) mod tests {
    use super::*;

    struct NoBrowser;

    impl crate::OpenBrowser for NoBrowser {
        fn open<'a>(&'a self, _: &'a str) -> asya_drive_ipc::BoxFuture<'a, bool> {
            Box::pin(std::future::ready(false))
        }
    }

    /// A daemon's shared state over an empty folder.
    pub(crate) async fn shared(
        session: &crate::testing::Session,
        folder: &std::path::Path,
    ) -> Arc<Shared> {
        shared_at(
            session,
            folder,
            crate::Machine::new(folder),
            &crate::Timing::default(),
        )
        .await
    }

    /// The same on `machine`.
    pub(crate) async fn shared_at(
        session: &crate::testing::Session,
        folder: &std::path::Path,
        machine: crate::Machine,
        timing: &crate::Timing,
    ) -> Arc<Shared> {
        shared_with_events(session, folder, machine, timing).await.0
    }

    /// The same, with the events it sends.
    pub(crate) async fn shared_with_events(
        session: &crate::testing::Session,
        folder: &std::path::Path,
        machine: crate::Machine,
        timing: &crate::Timing,
    ) -> (
        Arc<Shared>,
        tokio::sync::mpsc::UnboundedReceiver<asya_drive_ipc::Event>,
    ) {
        let env = crate::Environment {
            store: session.store().await,
            browser: Arc::new(NoBrowser),
            microsoft: Arc::new(crate::MicrosoftOnline),
            state_folder: folder.to_owned(),
            timing: *timing,
            machine,
        };
        let (events, receiver) = tokio::sync::mpsc::unbounded_channel();
        let shared = Arc::new(Shared::new(
            env,
            crate::file::AccountFile::new(folder.to_owned()),
            crate::file::Stored::default(),
            None,
            events,
        ));
        (shared, receiver)
    }

    /// A sign-out whose write is still under way, and may fail, keeps its account's database,
    /// even when the worker comes by for another entry.
    #[tokio::test]
    async fn a_database_is_deleted_only_once_it_is_let_go() {
        let session = crate::testing::Session::start();
        let folder = tempfile::tempdir().unwrap();
        let shared = shared(&session, folder.path()).await;
        let id = crate::file::tests::record(1).id;
        let key = AccountKey::new(&id).unwrap();
        let databases = tree::folder(&shared);
        let store = Store::open(&databases, &key, None).unwrap().store;
        store.close().unwrap();
        let database = databases.join(format!("{id}.sqlite3"));
        assert!(database.exists());
        let journal = databases.join(format!("{id}.{id}.journal"));
        std::fs::write(&journal, "").unwrap();

        shared.with(|state| crate::file::queue_database(&mut state.pending_databases, &id));
        assert!(!pass(&shared).await);
        assert!(database.exists());
        assert_eq!(shared.with(|state| state.pending_databases.len()), 1);

        shared.with(|state| state.deletable_databases.push(id.clone()));
        assert!(!pass(&shared).await);
        assert!(!database.exists() && !journal.exists());
        assert!(shared.with(|state| {
            state.pending_databases.is_empty() && state.deletable_databases.is_empty()
        }));
    }

    /// Dates everything of account `id` in `folder` `seconds` back.
    fn age(folder: &Path, id: &str, seconds: u64) {
        let then = SystemTime::now() - std::time::Duration::from_secs(seconds);
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.file_name().unwrap().to_str().unwrap().starts_with(id) {
                let file = std::fs::File::options().append(true).open(path).unwrap();
                file.set_modified(then).unwrap();
            }
        }
    }

    /// Databases and journals in a daemon's state folder, all of them older than a month.
    struct Left {
        _session: crate::testing::Session,
        folder: tempfile::TempDir,
        shared: Arc<Shared>,
        /// The time of the first look.
        start: i64,
    }

    impl Left {
        async fn of(ids: &[&str]) -> Self {
            let session = crate::testing::Session::start();
            let folder = tempfile::tempdir().unwrap();
            let shared = shared(&session, folder.path()).await;
            let left = Self {
                _session: session,
                folder,
                shared,
                start: crate::unix_now(),
            };
            for id in ids {
                left.open(id).close().unwrap();
                std::fs::write(left.journal(id), "").unwrap();
                left.age(id);
            }
            left
        }

        fn databases(&self) -> std::path::PathBuf {
            tree::folder(&self.shared)
        }

        fn database(&self, id: &str) -> std::path::PathBuf {
            self.databases().join(format!("{id}.sqlite3"))
        }

        fn journal(&self, id: &str) -> std::path::PathBuf {
            self.databases().join(format!("{id}.{id}.journal"))
        }

        fn note(&self) -> std::path::PathBuf {
            self.folder.path().join(UNKNOWN_FILE)
        }

        fn open(&self, id: &str) -> Store {
            let key = AccountKey::new(id).unwrap();
            Store::open(&self.databases(), &key, None).unwrap().store
        }

        fn age(&self, id: &str) {
            let month = u64::try_from(KEPT_ASIDE_FOR).unwrap();
            age(&self.databases(), id, month + 3600);
        }

        /// Whether everything of `id` is there; it is never half of it.
        fn has(&self, id: &str) -> bool {
            let (database, journal) = (self.database(id).exists(), self.journal(id).exists());
            assert_eq!(database, journal, "{id}");
            database
        }

        /// A look on each of `days`, counted from the start.
        async fn look_on(&self, days: impl IntoIterator<Item = i64>) {
            for day in days {
                look(&self.shared, self.start + day * DAY).await;
            }
        }

        fn knows(&self, n: u8) {
            let live = crate::shared::Account::new(crate::file::tests::record(n));
            self.shared.with(|state| state.accounts.push(live));
        }
    }

    /// What no account is known for goes after a month of looks, when nobody writes to it, has it open or
    /// knows it, and it is Asya Drive's; the rest stays whole.
    #[tokio::test]
    async fn what_belongs_to_no_account_goes_when_its_time_is_over() {
        let ids = [1, 2, 3, 4, 5, 6].map(|n| crate::file::tests::record(n).id);
        let [known, queued, unknown, young, foreign, busy] = ids.each_ref().map(String::as_str);
        let left = Left::of(&[known, queued, unknown, young, foreign, busy]).await;
        let mut theirs = std::fs::read(left.database(foreign)).unwrap();
        theirs[68..72].copy_from_slice(&42_u32.to_be_bytes());
        std::fs::write(left.database(foreign), &theirs).unwrap();
        left.age(foreign);
        let notes = left.databases().join("notes.txt");
        std::fs::write(&notes, "mine").unwrap();
        // The database is old, and an engine wrote its journal a while later. Not nothing: Windows would leave the
        // time of an empty file.
        std::fs::write(left.journal(young), "new").unwrap();
        let open = left.open(busy);
        left.age(busy);
        left.knows(1);
        let queue = |state: &mut crate::shared::State| state.pending_databases.push(queued.into());
        left.shared.with(queue);

        // However old the files are, the first look deletes nothing, nor does the thirtieth.
        left.look_on(0..30).await;
        for id in &ids {
            assert!(left.has(id), "{id}");
        }
        left.look_on([30]).await;
        assert!(!left.has(unknown));
        for id in [known, queued, young, foreign, busy] {
            assert!(left.has(id), "{id}");
        }
        assert_eq!(std::fs::read(left.database(foreign)).unwrap(), theirs);

        // Their time comes too.
        open.close().unwrap();
        left.look_on([32]).await;
        assert!(!left.has(young) && !left.has(busy));
        assert!(left.has(known) && left.has(queued) && left.has(foreign));
        assert!(notes.exists());
    }

    /// A library's files have its own id, which no account has.
    #[tokio::test]
    async fn what_belongs_to_a_library_stays_as_long_as_the_library() {
        let account = crate::file::tests::record(1);
        let library = crate::libraries::tests::library(1, &account);
        let id = library.id.clone();
        let left = Left::of(&[&id]).await;
        left.shared
            .with(|state| state.libraries.push(crate::live::Library::new(library)));
        left.look_on(0..40).await;
        assert!(left.has(&id));
        left.shared.with(|state| state.libraries.clear());
        left.look_on(40..70).await;
        assert!(left.has(&id));
        left.look_on([70]).await;
        assert!(!left.has(&id));
    }

    /// An account file set aside may still be put back, and what it names is given a whole month after it.
    #[tokio::test]
    async fn the_days_begin_when_no_account_file_set_aside_is_kept_any_more() {
        let id = crate::file::tests::record(1).id;
        let left = Left::of(&[&id]).await;
        left.look_on(0..20).await;
        let copy = left
            .folder
            .path()
            .join("accounts.json.set-aside-1700000000");
        std::fs::write(&copy, "").unwrap();
        left.look_on(20..60).await;
        assert!(left.has(&id));
        std::fs::remove_file(&copy).unwrap();
        left.look_on(60..90).await;
        assert!(left.has(&id));
        left.look_on([90]).await;
        assert!(!left.has(&id));
    }

    /// Neither a clock that jumps nor a daemon that starts again and again shortens the time.
    #[tokio::test]
    async fn a_clock_that_jumps_is_one_day_and_no_more() {
        let id = crate::file::tests::record(1).id;
        let left = Left::of(&[&id]).await;
        left.look_on([0, 4000, 4000, 0, 4000, 0, 0]).await;
        assert!(left.has(&id));
        // With the first day and the wrong one these are thirty.
        left.look_on(1..=28).await;
        assert!(left.has(&id));
        left.look_on([29]).await;
        assert!(!left.has(&id));
    }

    /// The right account file is put back: its accounts are known, and unknown anew if it is lost again.
    #[tokio::test]
    async fn an_account_that_is_known_again_is_forgotten_in_the_note() {
        let id = crate::file::tests::record(1).id;
        let left = Left::of(&[&id]).await;
        left.look_on(0..30).await;
        left.knows(1);
        left.look_on(30..40).await;
        assert!(!std::fs::read_to_string(left.note()).unwrap().contains(&id));
        left.shared.with(|state| state.accounts.clear());
        left.look_on(40..70).await;
        assert!(left.has(&id));
        left.look_on([70]).await;
        assert!(!left.has(&id));
    }

    #[tokio::test]
    async fn a_note_that_cannot_be_read_counts_as_none() {
        let id = crate::file::tests::record(1).id;
        let days: Vec<i64> = (0..100).collect();
        let newer = serde_json::json!({"version": 2, "accounts": {id.as_str(): days}});
        for broken in [String::new(), "[]".to_owned(), newer.to_string()] {
            let left = Left::of(&[&id]).await;
            left.look_on(0..30).await;
            std::fs::write(left.note(), &broken).unwrap();
            left.look_on(30..60).await;
            assert!(left.has(&id), "{broken}");
            left.look_on([60]).await;
            assert!(!left.has(&id), "{broken}");
        }
    }

    /// A file that is not the account's never becomes it: it stays, and the queue goes on
    /// without it.
    #[tokio::test]
    async fn a_file_that_is_not_the_accounts_is_let_go() {
        let session = crate::testing::Session::start();
        let folder = tempfile::tempdir().unwrap();
        let shared = shared(&session, folder.path()).await;
        let databases = tree::folder(&shared);
        let [other, renamed, foreign] = [1, 2, 3].map(|n| crate::file::tests::record(n).id);
        let file = |id: &str| databases.join(format!("{id}.sqlite3"));
        let key = AccountKey::new(&other).unwrap();
        let store = Store::open(&databases, &key, None).unwrap().store;
        store.close().unwrap();
        let whole = std::fs::read(file(&other)).unwrap();
        std::fs::write(file(&renamed), &whole).unwrap();
        // The application id, at its place in SQLite's header.
        let mut theirs = whole;
        theirs[68..72].copy_from_slice(&42_u32.to_be_bytes());
        std::fs::write(file(&foreign), &theirs).unwrap();

        shared.with(|state| {
            state.deletable_databases = vec![renamed.clone(), foreign.clone(), other.clone()];
            state
                .pending_databases
                .clone_from(&state.deletable_databases);
        });
        assert!(!pass(&shared).await, "nothing is tried again");
        assert!(file(&renamed).exists() && file(&foreign).exists());
        assert!(!file(&other).exists());
        assert!(shared.with(|state| {
            state.pending_databases.is_empty() && state.deletable_databases.is_empty()
        }));
    }
}
