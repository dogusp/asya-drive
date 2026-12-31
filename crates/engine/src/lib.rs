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
//! - A folder with files on demand needs [`Settings::on_demand`]: a [`Supply`], made before whatever shows the
//!   folder, and the system's [`Placeholders`]. Programs get their contents from [`Supply::fetch`] while the engine
//!   runs, or a [`Serving`] while nothing is to be synced, and errors while there is neither.
//!   What became of each file a program opened is told to [`Supply::tell_opened`].

mod absence;
mod conflicts;
mod convert;
mod database;
mod drive;
mod engine;
mod execute;
mod fetch;
mod given;
mod google_drive;
mod issues;
mod journal;
mod missing;
mod on_demand;
mod one_drive;
mod online;
mod opened;
mod overtaken;
mod pins;
mod recover;
mod scan;
mod send;
mod serving;
mod standing;
mod supply;
mod system;
mod there;
mod trash;
mod under_way;
mod view;
mod wait;
mod worker;
mod writes;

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
pub use asya_drive_sync::{DOUBTED_FILES, Limits};
pub use conflicts::{
    Conflict, ConflictError, ConflictPage, ConflictVersion, KeepAnswer, conflict, conflicts,
    keep_version,
};
pub use convert::{kept_identity, kept_mark};
pub use database::{Database, FeedTurn};
pub use drive::{
    CheckIn, ContentHash, Drive, DriveError, FetchError, Fetched, Known, Overtaken,
    PartialDownload, Place, Recycled, Refusal, Relocation, Restored, Source, Upload, UploadProblem,
    UploadTo, Wanted, Wrote,
};
pub use engine::{Engine, StartError};
pub use google_drive::GoogleDrive;
pub use issues::{Group, Issue, NameReason, Way};
pub use journal::{JournalError, carry_over, remove_journal, trashed_bytes};
pub use on_demand::OnDemandError;
pub use one_drive::OneDrive;
pub use opened::{NoRoom, NotOpened, Opened, StillKept};
pub use serving::Serving;
pub use supply::{FileKey, IsWanted, Kept, Needed, Standing, Supply, WhenKnown, Where};
pub use system::{
    Extras, HeldFile, HeldFor, Marking, NewOnline, NoContent, NotDone, NotHeld, OnlineMark, Pin,
    Placeholders, RemoteId, Shows, Sink, Version, WhenFetched,
};
pub use view::{
    Activity, Answered, Done, FolderProblem, LinkAnswer, Phase, State, Stop, StopFile, StopReason,
    Transfer, TrashTrouble, Verdict, View, Waiting, Whose,
};
pub use writes::{Writes, give_writing_back, note_writing_lost};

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
    /// Whether the drive takes changes: what [`View::writes`] said last, which whoever starts the engine keeps. With
    /// [`Writes::Never`] nothing goes there whatever [`two_way`](Self::two_way) says, and what the drive has is always
    /// here, also after it was deleted here.
    pub writes: Writes,
    /// The user wants to know again whether the drive takes changes, and no engine has begun with that yet: as
    /// [`Engine::try_writing_again`], but for an engine that starts. Whoever starts it writes the wish down when
    /// the user says it, so that it outlives a restart, and forgets it when [`View::writes`] is anything but
    /// [`Writes::Untried`] afterwards. Without it, an engine that found out that the drive takes none, and
    /// ended before that was kept, says so again whatever [`writes`](Self::writes) is.
    pub tries_writing_again: bool,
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
    /// What shows files without their content in this folder, for a root with files on demand
    /// ([`asya_drive_state::SyncRoot::on_demand`]). While it is `None` such a root is not synced
    /// ([`OnDemandError::NotAvailable`]). A root without them needs none.
    pub on_demand: Option<FilesOnDemand>,
    /// Seconds since 1970, now.
    pub clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

/// Files on demand in one sync folder.
#[derive(Clone)]
pub struct FilesOnDemand {
    /// The system's part.
    pub system: Arc<dyn Placeholders>,
    /// What brings the contents. The system's part has the same.
    pub supply: Arc<Supply>,
}

impl std::fmt::Debug for FilesOnDemand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FilesOnDemand")
            .field("supply", &self.supply)
            .finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Settings")
            .field("two_way", &self.two_way)
            .field("writes", &self.writes)
            .field("tries_writing_again", &self.tries_writing_again)
            .field("limits", &self.limits)
            .field("watch", &self.watch)
            .field("large_files_wait", &self.large_files_wait)
            .field("on_demand", &self.on_demand)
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
            writes: Writes::default(),
            tries_writing_again: false,
            device,
            limits: Limits::default(),
            watch: true,
            large_files_wait: None,
            open_quiet: Duration::from_secs(10),
            on_demand: None,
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
