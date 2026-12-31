//! Syncing an account's folder (ARCHITECTURE §4, "The interface in M3"): the host of the sync
//! engine, the steps that give an account its folder, and what the interface shows of both.
//!
//! - `record`: what the account file keeps of a folder, and how far the user's consent goes.
//! - `setup`: the calls that check a folder, bind it, find it again, or take another drive.
//! - `absent`: which folders of the drive are not in a folder that is set up again.
//! - `host`: one task per account, which binds the folder in the state database and runs the engine.
//! - `files`: the calls about files on demand: how files are kept, what is always kept, freeing space.
//! - `shelf`: where the files are with files on demand, moving them there and back, and showing them.
//! - `opening`: what the user is told of the online-only files that programs open.
//! - `removal`: ordinary folders again, before the programs are removed.
//! - `shown`: the account's state, its progress and its safety stop, from what the engine says.
//! - `issues`, `activity`, `disk`: what does not sync, what was done, and the folder's disk.
//! - `stops`: what is worked out of a safety stop, kept while it waits.
//! - `reach`: touching folders on disks that may not answer.
//! - `selection`: choosing the folders to sync once there is a folder, and what a choice would do.
//! - `leaving`: the folders that were left out and are still on this computer.
//! - `conflicts`: files that changed in two places, and what the user wants of them.
//! - `calls`: the interface's other calls.
//!
//! # When an engine runs
//!
//! For an account whose folder the user confirmed and the state database knows
//! ([`record::FolderState::Bound`]), that is not paused, signed in with its identity checked, and
//! whose drive is the one the folder was synced with. As soon as one of these ends, the engine is
//! stopped. Whatever changes the folder, the drive or the database stops it first and keeps it from
//! starting ([`AccountSync::hold`]).

mod absent;
pub(crate) mod activity;
mod calls;
mod conflicts;
pub(crate) mod disk;
pub(crate) mod files;
pub(crate) mod host;
pub(crate) mod issues;
mod leaving;
pub(crate) mod opening;
pub(crate) mod reach;
pub(crate) mod record;
mod removal;
pub(crate) mod selection;
pub(crate) mod setup;
pub(crate) mod shelf;
pub(crate) mod shown;
mod stops;
pub(crate) mod writing;

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use asya_drive_engine::{Answered, Engine, LinkAnswer, Verdict, carry_over, remove_journal};
use asya_drive_ipc::types::{IssueGroup, is_id};
use asya_drive_state::ItemId;
use sha2::{Digest as _, Sha256};
use tokio::sync::watch;
use zbus::names::OwnedUniqueName;

use crate::shared::Shared;
pub(crate) use shown::Synced;

/// The handles of an account's engine, for as long as the account exists.
#[derive(Debug)]
pub(crate) struct AccountSync {
    /// How many want no engine to run now.
    holds: watch::Sender<usize>,
    /// Counts what the host has to look at.
    pokes: watch::Sender<u64>,
    /// Taken for as long as an engine exists.
    seat: Arc<tokio::sync::Mutex<()>>,
    engine: Mutex<Option<Engine>>,
    /// An engine was to look again while there was none: the one that is just starting may have read
    /// what was there before.
    missed: AtomicBool,
    /// Up to when the user has read the notices of each group. An engine that starts later is told as well.
    read: Mutex<BTreeMap<IssueGroup, i64>>,
    /// From which size on files wait, as the network is now. An engine that starts later is told as well.
    large_wait: Mutex<Option<u64>>,
    /// Pausing and going on, one at a time.
    pauses: tokio::sync::Mutex<()>,
    /// What was worked out of the safety stop there is, for the next call about it.
    listed: tokio::sync::Mutex<stops::Listed>,
    /// Looking for the folders that are still to leave, one at a time.
    leaving: tokio::sync::Mutex<()>,
    /// Making a change the user could take back, or one like it at once, one at a time ([`crate::pending`]).
    /// Taken before `setups` of [`Shared`], never while that is held.
    pub(crate) making: Arc<tokio::sync::Mutex<()>>,
    /// Counting the conflicts, one at a time.
    conflicts: tokio::sync::Mutex<()>,
    /// The folders left out by the last choice since the daemon started, and who made it.
    chosen: Mutex<Option<(OwnedUniqueName, HashSet<ItemId>)>>,
    /// The freeings of space there were lately.
    freeings: files::Freeings,
    /// What shows the folder, with files on demand.
    pub(crate) shelf: shelf::Shelf,
}

impl Default for AccountSync {
    fn default() -> Self {
        Self {
            holds: watch::Sender::new(0),
            pokes: watch::Sender::new(0),
            seat: Arc::default(),
            engine: Mutex::new(None),
            missed: AtomicBool::new(false),
            read: Mutex::default(),
            large_wait: Mutex::new(None),
            pauses: tokio::sync::Mutex::default(),
            listed: tokio::sync::Mutex::default(),
            leaving: tokio::sync::Mutex::default(),
            making: Arc::default(),
            conflicts: tokio::sync::Mutex::default(),
            chosen: Mutex::new(None),
            freeings: files::Freeings::default(),
            shelf: shelf::Shelf::default(),
        }
    }
}

/// While this exists no engine of the account runs, and none starts.
#[must_use]
#[derive(Debug)]
pub(crate) struct Hold<'a>(&'a AccountSync);

impl Drop for Hold<'_> {
    fn drop(&mut self) {
        self.0
            .holds
            .send_modify(|holds| *holds = holds.saturating_sub(1));
    }
}

impl AccountSync {
    /// Stops the account's engine and keeps it from starting. Several may hold at the same time.
    pub(crate) async fn hold(&self) -> Hold<'_> {
        self.holds.send_modify(|holds| *holds += 1);
        let hold = Hold(self);
        // The host leaves the seat once its engine ended.
        drop(self.seat.lock().await);
        hold
    }

    /// Takes the seat, as an engine that is in the middle of a step.
    #[cfg(test)]
    pub(crate) async fn take_seat(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.seat).lock_owned().await
    }

    /// Whether something keeps the engine from running.
    #[cfg(test)]
    pub(crate) fn is_held(&self) -> bool {
        *self.holds.borrow() > 0
    }

    /// Has the host look at the account again.
    pub(crate) fn poke(&self) {
        self.pokes
            .send_modify(|pokes| *pokes = pokes.wrapping_add(1));
    }

    fn engine(&self) -> MutexGuard<'_, Option<Engine>> {
        self.engine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tell(&self, tell: impl FnOnce(&Engine)) {
        if let Some(engine) = &*self.engine() {
            tell(engine);
        }
    }

    /// Tells the engine there is to look again, or the one that is starting once it is there.
    fn tell_or_keep(&self, tell: impl FnOnce(&Engine)) {
        // Under the lock: `place` asks for what was missed only after it has put the engine there.
        match &*self.engine() {
            Some(engine) => tell(engine),
            None => self.missed.store(true, Ordering::Relaxed),
        }
    }

    /// Has the engine look at both sides now.
    pub(crate) fn look(&self) {
        self.tell_or_keep(Engine::look);
    }

    /// The drive's tree changed.
    pub(crate) fn tree_changed(&self) {
        self.tell_or_keep(Engine::tree_changed);
    }

    /// An engine starts: it reads everything there is from here on.
    fn starts(&self) {
        self.missed.store(false, Ordering::Relaxed);
    }

    /// Whether something came since [`starts`](Self::starts), which the engine is then told.
    fn take_missed(&self) -> bool {
        self.missed.swap(false, Ordering::Relaxed)
    }

    /// Has the engine start anew, as the account file says something else of it than it was told at its start.
    pub(crate) fn begins_anew(self: &Arc<Self>, shared: &Shared) {
        let sync = Arc::clone(self);
        shared.spawn(async move {
            drop(sync.hold().await);
            sync.poke();
        });
    }

    /// Whether there is an engine to be asked.
    fn has_engine(&self) -> bool {
        self.engine().is_some()
    }

    /// Has the engine try again what failed; false without one.
    fn retry(&self) -> bool {
        let engine = self.engine();
        engine.as_ref().inspect(|engine| engine.retry()).is_some()
    }

    /// The user has read the notices of `group` that began `until` then. Kept in memory only: after a
    /// restart that came before an engine knew it, they are told once more, never too seldom.
    fn dismiss(&self, group: IssueGroup, until: i64) {
        let Some(of_engine) = issues::notice(group) else {
            return;
        };
        // Before the engine is asked for: the host does the two the other way round.
        {
            let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
            let of_group = read.entry(group).or_insert(until);
            *of_group = (*of_group).max(until);
        }
        self.tell(|engine| engine.dismiss_group(of_engine, until));
    }

    /// The user's answer for the documents `ids`, whose links they deleted; how many of them the engine
    /// asks about; `None` without an engine, which alone knows, and before it does.
    fn answer_links(&self, ids: &[ItemId], answer: LinkAnswer) -> Option<usize> {
        self.of_the_documents(|engine| engine.answer_links(ids, answer))
    }

    /// Does `ask`, which gives how many documents the engine took. That it took none counts only when it
    /// knew which there are, which it does unless its journal cannot be read.
    fn of_the_documents(&self, ask: impl FnOnce(&Engine) -> usize) -> Option<usize> {
        let engine = self.engine();
        let engine = engine.as_ref()?;
        // Looked at first: the engine may come to know them in between.
        let knows = engine.view().borrow().issues_known;
        let count = ask(engine);
        (count > 0 || knows).then_some(count)
    }

    /// Takes the documents `ids` out of the drive's trash; how many of them the engine tells of as there;
    /// `None` as for [`answer_links`](Self::answer_links).
    fn restore_documents(&self, ids: &[ItemId]) -> Option<usize> {
        self.of_the_documents(|engine| engine.restore_documents(ids))
    }

    /// Files from this size on wait from now on, or none does.
    pub(crate) fn large_files_wait(&self, from: Option<u64>) {
        // Before the engine is asked for, as in `dismiss`.
        let before = {
            let mut wait = self
                .large_wait
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *wait, from)
        };
        if before != from {
            self.tell(|engine| engine.large_files_wait(from));
        }
    }

    /// From which size on files wait now.
    fn large_wait(&self) -> Option<u64> {
        *self
            .large_wait
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn choice(&self) -> MutexGuard<'_, Option<(OwnedUniqueName, HashSet<ItemId>)>> {
        self.chosen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `caller`'s choice, which leaves out `folders`, is written down.
    fn chose(&self, caller: OwnedUniqueName, folders: HashSet<ItemId>) {
        *self.choice() = Some((caller, folders));
    }

    /// Whether the last choice was `caller`'s and left out just `folders`.
    fn was_chosen_by(&self, caller: &OwnedUniqueName, folders: &HashSet<ItemId>) -> bool {
        let choice = self.choice();
        choice
            .as_ref()
            .is_some_and(|(by, left_out)| by == caller && left_out == folders)
    }

    /// There is no safety stop: nothing of one is kept.
    fn forget_stop(&self) {
        // A call that works on one has it: then the next look does this.
        if let Ok(mut listed) = self.listed.try_lock() {
            listed.clear();
        }
    }

    /// Takes out of `filed`, what the engine tells of now, the notices the user has read. A group none of
    /// whose notices is left counts as unread again: what they were read until came from the clock, and one
    /// that was ahead would silence every notice until it is that late.
    fn drop_read(&self, filed: &mut Vec<issues::Filed>) {
        let mut read = self.read.lock().unwrap_or_else(PoisonError::into_inner);
        read.retain(|group, until| {
            filed
                .iter()
                .any(|one| one.group == *group && one.since <= *until)
        });
        issues::drop_read(filed, &read);
    }

    /// Until when the notices of each group are read.
    fn read_until(&self) -> BTreeMap<IssueGroup, i64> {
        self.read
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Runs `engine` as the account's, which is told what the user has read and what came while it
    /// started.
    fn place(&self, engine: Engine) {
        *self.engine() = Some(engine);
        if self.take_missed() {
            self.tell(Engine::tree_changed);
        }
        for (group, until) in self.read_until() {
            if let Some(group) = issues::notice(group) {
                self.tell(|engine| engine.dismiss_group(group, until));
            }
        }
        // It may have changed since the engine was given its settings.
        let from = self.large_wait();
        self.tell(|engine| engine.large_files_wait(from));
    }

    /// The user's answer to a safety stop; `None` without an engine.
    fn answer(&self, stop: u64, verdict: Verdict) -> Option<Answered> {
        self.engine()
            .as_ref()
            .map(|engine| engine.answer(stop, verdict))
    }
}

/// What the engine's journal for the folder with the marker `marker`, synced with `drive`, is named by.
///
/// Each folder has a journal of its own: what an engine began in one is never finished in another. And
/// each drive has, also in the same folder: a file the last engine had just placed for the old drive
/// would else be recorded as the new one's, and go to the trash because that does not have it. Both are
/// in the account file, in one write, so a crash never leaves a folder with the journal of another drive.
/// A new marker would do the same, but it is on the disk before the account file knows of it.
fn journal_key(marker: &str, drive: &str) -> String {
    let mut hash = Sha256::new();
    hash.update(marker.as_bytes());
    hash.update([0]);
    hash.update(drive.as_bytes());
    let hash = hash.finalize();
    hash.iter().take(16).fold(String::new(), |mut key, byte| {
        key.push(char::from(b"0123456789abcdef"[usize::from(byte >> 4)]));
        key.push(char::from(b"0123456789abcdef"[usize::from(byte & 15)]));
        key
    })
}

/// Where the engine's journal of account `id` with the key `key` ([`journal_key`]) is, beside the
/// account's state database.
fn journal(shared: &Shared, id: &str, key: &str) -> PathBuf {
    crate::tree::folder(shared).join(journal_name(id, key))
}

fn journal_name(id: &str, key: &str) -> String {
    format!("{id}.{key}.journal")
}

/// Deletes the journals in `folder` of account `id`, but the one with the key `keep`, which first takes
/// over what the user has still to be told. A journal that cannot be taken over stays, and does not keep
/// the others. No engine of theirs runs. **This blocks.**
pub(crate) fn remove_journals(folder: &Path, id: &str, keep: Option<&str>) -> io::Result<()> {
    let entries = match std::fs::read_dir(folder) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    let mut keys = BTreeSet::new();
    for entry in entries {
        let name = entry?.file_name();
        // What belongs to a journal begins with its name.
        let key = name
            .to_str()
            .and_then(|name| name.strip_prefix(id)?.strip_prefix('.')?.split_once('.'))
            .filter(|(key, rest)| is_id(key) && rest.starts_with("journal"));
        if let Some((key, _)) = key
            && keep != Some(key)
        {
            keys.insert(key.to_owned());
        }
    }
    let mut result = Ok(());
    for key in &keys {
        let old = folder.join(journal_name(id, key));
        let taken_over = keep.map_or(Ok(()), |keep| {
            carry_over(&old, &folder.join(journal_name(id, keep)))
                .map(drop)
                .map_err(io::Error::other)
        });
        result = result.and(taken_over.and_then(|()| remove_journal(&old)));
    }
    result
}

/// The handles of account `id`.
fn handles(shared: &Shared, id: &str) -> Option<Arc<AccountSync>> {
    shared.with(|state| state.live(id).map(|live| Arc::clone(&live.sync)))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::time::Duration;

    use super::*;

    /// A hold waits for the engine there is, keeps out the next, and several can hold.
    #[tokio::test]
    async fn a_hold_waits_until_the_seat_is_free() {
        let sync = Arc::new(AccountSync::default());
        let seat = sync.seat.lock().await;
        let other = Arc::clone(&sync);
        let holding = tokio::spawn(async move {
            let _hold = other.hold().await;
            let _twice = other.hold().await;
            assert_eq!(*other.holds.borrow(), 2);
        });
        let mut holds = sync.holds.subscribe();
        holds.wait_for(|holds| *holds == 1).await.unwrap();
        // The runtime of this test has one thread: whatever the other task can do, it has done.
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(!holding.is_finished());
        drop(seat);
        holding.await.unwrap();
        assert_eq!(*sync.holds.borrow(), 0);
    }

    /// Between the start of an engine and its being there it cannot be told anything.
    #[test]
    fn what_comes_while_an_engine_starts_is_kept_for_it() {
        let sync = AccountSync::default();
        sync.tree_changed();
        // What came before is read by it anyway.
        sync.starts();
        assert!(!sync.take_missed());
        sync.tree_changed();
        assert!(sync.take_missed());
        assert!(!sync.take_missed(), "it is told once");
        sync.look();
        assert!(sync.take_missed());
    }

    #[test]
    fn each_folder_and_each_drive_has_a_journal_of_its_own() {
        let key = journal_key("aa", "drive");
        assert!(is_id(&key), "{key}");
        assert_eq!(journal_key("aa", "drive"), key);
        for (marker, drive) in [("aa", "other"), ("bb", "drive"), ("aad", "rive")] {
            assert_ne!(journal_key(marker, drive), key);
        }
    }

    #[test]
    fn what_was_read_is_kept_for_the_next_engine() {
        let sync = AccountSync::default();
        assert_eq!(sync.read_until(), BTreeMap::new());
        sync.dismiss(IssueGroup::Overtaken, 7);
        sync.dismiss(IssueGroup::Overtaken, 3);
        sync.dismiss(IssueGroup::TookAlong, 2);
        // Nothing that can be read.
        sync.dismiss(IssueGroup::Refused, 9);
        let read = [(IssueGroup::Overtaken, 7), (IssueGroup::TookAlong, 2)];
        assert_eq!(sync.read_until(), BTreeMap::from(read));
    }

    /// Read while the clock was ahead, a group is told of again once those notices are gone.
    #[test]
    fn a_clock_that_was_ahead_silences_no_later_notice() {
        let sync = AccountSync::default();
        let left = |since: &[i64]| {
            let issue = |at: &i64| issues::tests::issue("overtaken", &format!("a{at}"), *at, None);
            let told: Vec<_> = since.iter().map(issue).collect();
            let mut filed = issues::file(&told, &[], 0);
            sync.drop_read(&mut filed);
            filed.iter().map(|one| one.since).collect::<Vec<_>>()
        };
        sync.dismiss(IssueGroup::Overtaken, 10_000);
        // The engine still tells of what was read; a later one is not that.
        assert_eq!(left(&[10_000]), [0_i64; 0]);
        assert_eq!(left(&[10_000, 10_001]), [10_001]);
        // It ended them, and the clock was set right.
        assert_eq!(left(&[]), [0_i64; 0]);
        assert_eq!(left(&[400]), [400]);
    }

    #[test]
    fn the_last_choice_is_known_by_who_made_it() {
        let sync = AccountSync::default();
        let caller = |n: u32| OwnedUniqueName::try_from(format!(":1.{n}")).unwrap();
        let folders = HashSet::from([ItemId::new("A!1").unwrap()]);
        assert!(!sync.was_chosen_by(&caller(1), &folders));
        sync.chose(caller(1), folders.clone());
        assert!(sync.was_chosen_by(&caller(1), &folders));
        assert!(!sync.was_chosen_by(&caller(2), &folders));
        assert!(!sync.was_chosen_by(&caller(1), &HashSet::new()));
    }

    #[test]
    fn how_large_files_wait_is_kept_for_the_next_engine() {
        let sync = AccountSync::default();
        assert_eq!(sync.large_wait(), None);
        sync.large_files_wait(Some(9));
        assert_eq!(sync.large_wait(), Some(9));
        sync.large_files_wait(None);
        assert_eq!(sync.large_wait(), None);
    }

    #[test]
    fn only_the_accounts_other_journals_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let [id, other, old, new] = [1, 2, 3, 4].map(|n| format!("{n:032x}"));
        let kept = [
            journal_name(&id, &new),
            journal_name(&other, &old),
            format!("{id}.sqlite3"),
            format!("{id}.notes.journal"),
        ];
        let gone = journal_name(&id, &old);
        for name in kept.iter().chain([&gone]) {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        remove_journals(dir.path(), &id, Some(&new)).unwrap();
        assert!(!dir.path().join(&gone).exists());
        for name in &kept {
            assert!(dir.path().join(name).exists(), "{name}");
        }
        remove_journals(dir.path(), &id, None).unwrap();
        assert!(!dir.path().join(&kept[0]).exists());
        assert!(dir.path().join(&kept[1]).exists());
        remove_journals(&dir.path().join("none"), &id, None).unwrap();
    }

    /// What the user has not been told yet is in the old journal: it goes only once the new one has it.
    #[test]
    fn a_journal_that_cannot_be_taken_over_stays() {
        let dir = tempfile::tempdir().unwrap();
        let [id, old, other, new] = [1, 2, 3, 4].map(|n| format!("{n:032x}"));
        let path = |key: &str| dir.path().join(journal_name(&id, key));
        let (old, other, next) = (path(&old), path(&other), path(&new));
        // Begins the journals.
        for path in [&old, &other] {
            std::fs::write(path, "").unwrap();
            assert_eq!(carry_over(path, &next).unwrap(), 0);
        }
        assert!(!next.exists());
        let journal = rusqlite::Connection::open(&old).unwrap();
        let line = "INSERT INTO trashed (path, bytes) VALUES (x'2f78', 7)";
        assert_eq!(journal.execute(line, []).unwrap(), 1);
        drop(journal);
        // Where the new one is to be, there can be none.
        std::fs::create_dir(&next).unwrap();
        assert!(remove_journals(dir.path(), &id, Some(&new)).is_err());
        assert!(old.exists());
        assert!(!other.exists(), "it had nothing to tell");

        std::fs::remove_dir(&next).unwrap();
        remove_journals(dir.path(), &id, Some(&new)).unwrap();
        assert!(!old.exists());
        let journal = rusqlite::Connection::open(&next).unwrap();
        let bytes = journal.query_row("SELECT bytes FROM trashed", [], |row| row.get::<_, i64>(0));
        assert_eq!(bytes.unwrap(), 7);
    }

    /// A caller that gives up while it waits leaves nothing behind.
    #[tokio::test]
    async fn a_hold_given_up_ends() {
        let sync = AccountSync::default();
        let seat = sync.seat.lock().await;
        let waited = tokio::time::timeout(Duration::from_millis(10), sync.hold()).await;
        assert!(waited.is_err());
        assert_eq!(*sync.holds.borrow(), 0);
        drop(seat);
    }
}
