//! Asya Drive's sync engine (ARCHITECTURE §6, "The engine"): keeps one local folder in step with one
//! drive, both ways or, without [`Settings::two_way`], downloading only.
//!
//! [`Engine::start`] runs it on a thread of its own. It reads the drive's tree and the base from
//! the state database (`asya-drive-state`), the folder through `asya-drive-local`, lets
//! `asya-drive-sync` plan, and runs the plan step by step, so that a crash at any point leaves each
//! file in its old or its new state.
//!
//! # For the daemon
//!
//! - One [`Database`] for each account, shared by the change feed and the engine. The feed takes
//!   [`Database::feed_turn`] before it asks for a page, until that page is applied, and calls
//!   [`Engine::tree_changed`] afterwards. It reads the feed at once when [`View::feed_wanted`]
//!   goes up.
//! - A folder that was bound goes into the database with [`kept_identity`] and [`kept_mark`].
//! - One [`Engine`] for each root that was bound and whose setup is finished. It is stopped
//!   ([`Engine::stop`]) before the root is bound again, marked again or removed, and before the
//!   program ends.
//! - [`Engine::view`] is everything there is to show, and says when it changed.
//! - [`Engine::large_files_wait`] when the network became a metered one, or is one no more. While
//!   [`View::large_files`] is above zero and nothing is in [`View::transfers`], that is what syncing waits
//!   for.
//! - Before the journal of a folder that is synced no more is deleted, [`carry_over`] takes what the
//!   user has still to be told into the next one.
//! - What is shown of conflicts comes from [`conflicts`], page by page, and is asked for again when
//!   [`Engine::conflicts_changed`] says so. [`keep_version`] takes the user's word for one version, and
//!   [`Engine::look`] has it done. Marking as reviewed is the state database's alone
//!   (`Store::review_conflict`, `Store::review_conflicts`).
//! - [`Engine::look`] when the network is back, the account signed in again, or the user asks.

mod conflicts;
mod convert;
mod database;
mod drive;
mod engine;
mod execute;
mod fetch;
mod google_drive;
mod issues;
mod journal;
mod one_drive;
mod overtaken;
mod recover;
mod scan;
mod send;
mod there;
mod trash;
mod under_way;
mod view;
mod wait;
mod worker;

#[cfg(test)]
mod simulation;

#[cfg(test)]
#[path = "../tests/by_system/mod.rs"]
mod by_system;

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub use asya_drive_local::Trash;
pub use asya_drive_sync::Limits;
pub use conflicts::{
    Conflict, ConflictError, ConflictPage, ConflictVersion, KeepAnswer, conflict, conflicts,
    keep_version,
};
pub use convert::{kept_identity, kept_mark};
pub use database::{Database, FeedTurn};
pub use drive::{
    ContentHash, Drive, DriveError, FetchError, Fetched, Known, Overtaken, PartialDownload, Place,
    Recycled, Refusal, Relocation, Restored, Source, Upload, UploadTo, Wanted, Wrote,
};
pub use engine::{Engine, StartError};
pub use google_drive::GoogleDrive;
pub use issues::{Group, Issue, NameReason, Way};
pub use journal::{JournalError, carry_over, remove_journal, trashed_bytes};
pub use one_drive::OneDrive;
pub use view::{
    Activity, Answered, Done, FolderProblem, LinkAnswer, Phase, State, Stop, StopFile, StopReason,
    Transfer, TrashTrouble, Verdict, View, Waiting, Whose,
};

/// How a root is synced.
#[derive(Clone)]
#[non_exhaustive]
pub struct Settings {
    /// Where the engine's journal is: a file of this root alone, beside the account's state
    /// database. [`remove_journal`] deletes it when the root is removed.
    pub journal: PathBuf,
    /// The user's trash.
    pub trash: Trash,
    /// Whether changes made here go to the drive. When this is turned on for a folder that was only
    /// downloaded to, both sides are merged first, and nothing is deleted on either.
    pub two_way: bool,
    /// This computer's name in the names of conflict copies.
    pub device: String,
    /// More deletions than this need the user's word.
    pub limits: Limits,
    /// Whether the folder is watched; without that it is only looked at now and then.
    pub watch: bool,
    /// Files of this size in bytes, or larger, wait, in both directions: the network is a metered one.
    /// Everything else goes on. `None` when all go at once. It can change at any time
    /// ([`Engine::large_files_wait`]); what waits is in [`View::large_files`].
    pub large_files_wait: Option<u64>,
    /// How long a file has to be left alone before it counts as closed, where nobody can tell.
    pub open_quiet: Duration,
    /// Seconds since 1970, now.
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("two_way", &self.two_way)
            .field("limits", &self.limits)
            .field("watch", &self.watch)
            .field("large_files_wait", &self.large_files_wait)
            .finish_non_exhaustive()
    }
}

impl Settings {
    /// The usual settings.
    #[must_use]
    pub fn new(journal: PathBuf, trash: Trash, device: String) -> Self {
        Self {
            journal,
            trash,
            two_way: false,
            device,
            limits: Limits::default(),
            watch: true,
            large_files_wait: None,
            open_quiet: Duration::from_secs(10),
            clock: Arc::new(|| since_1970(Duration::as_secs)),
        }
    }
}

fn since_1970<T: TryInto<R>, R: Default>(unit: impl Fn(&Duration) -> T) -> R {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| unit(&since).try_into().ok())
        .unwrap_or_default()
}

/// A number no earlier run had.
fn now_nanos() -> u64 {
    since_1970(Duration::as_nanos)
}

/// `text`, said by a library, as a sentence.
fn sentence(text: &str) -> String {
    let text = text.trim().trim_end_matches('.');
    let mut letters = text.chars();
    let first = letters.next().map(char::to_uppercase);
    first
        .into_iter()
        .flatten()
        .chain(letters)
        .chain(['.'])
        .collect()
}

/// The day `now` is in, here: `YYYY-MM-DD`.
fn local_date(now: i64) -> String {
    jiff::Timestamp::from_second(now)
        .unwrap_or_default()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("%Y-%m-%d")
        .to_string()
}

#[cfg(test)]
type StepHook = Box<dyn FnMut(&'static str) -> Result<(), String>>;

#[cfg(test)]
thread_local! {
    static STEPS: std::cell::RefCell<Option<StepHook>> =
        const { std::cell::RefCell::new(None) };
}

/// About to do `what`: where a test stops the engine, or lets the write fail.
#[cfg(test)]
fn step(what: &'static str) -> Result<(), String> {
    let Some(mut hook) = STEPS.take() else {
        return Ok(());
    };
    let result = hook(what);
    STEPS.set(Some(hook));
    result
}

#[cfg(not(test))]
#[inline]
#[allow(
    clippy::unnecessary_wraps,
    reason = "the same shape as the one tests use"
)]
fn step(_: &'static str) -> Result<(), String> {
    Ok(())
}
