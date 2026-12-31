//! The steps that give an account its sync folder and change which it is (DESIGN §5.2, §7.4).
//!
//! # A folder is bound in an order that survives a crash
//!
//! 1. The folder is looked at (`CheckSyncRoot`), which changes nothing; the caller gets a token.
//! 2. With the token the user confirms it. Everything is checked again, the folder is made if it is
//!    not there, and gets its marker. A crash here leaves a folder nobody syncs, and the next setup
//!    takes it.
//! 3. The account file gets the whole of it: the folder, its marker, the folders of the drive left
//!    out ([`FolderState::Binding`]). From here on the setup counts; should the file not be written,
//!    the account is as it was.
//! 4. The host writes it into the state database, and only then into the account file that it did
//!    ([`super::host`]). Doing so twice changes nothing.
//!
//! The engine was stopped before the first change and stays so until the last. No step removes or
//! replaces anything in any folder: a folder left behind keeps its files, and a folder bound anew is
//! merged from an empty beginning, in which nothing counts as deleted.
//!
//! # A disk that does not answer holds up its own account only
//!
//! The steps take turns, as each looks at the folders of all accounts. So the folders are touched
//! before a step has its turn ([`Running::reach`]), and none that does not answer in time
//! ([`crate::Timing::engine_end`]) is touched after that. When it is the folder the step is about, the
//! step is `Busy`. When it is another sync folder, the step goes on without it if the system's mount
//! table shows that the two are on different file systems of which neither can be a view of the other
//! (`disk::is_apart`): a sync folder never reaches into another one, so they cannot overlap. Where
//! that is not shown the step is `Busy` as well, and says why; nothing is guessed.
//!
//! An engine that does not end in time is `Busy` too, but for one case: the user leaves a folder whose
//! disk does not answer for one on another file system. The engine that hangs there was told to end and
//! touches nothing of the new folder; what is written down is taken up once it ended.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use asya_drive_ipc::{
    DaemonError,
    types::{
        AccountState, AdoptResult, DriveAdoption, FolderCheck, FolderCheckResult, FolderProblem,
        FolderRefusal, SetupAnswer, SetupResult, WhenOpened, WhenOpenedResult,
    },
};
use asya_drive_local::{
    self as local, CheckError, CheckToken, Found, OtherRoot, Refusal, RootId, RootProblem,
    RootRecord, SyncRoot,
};
use asya_drive_log::chain;
use asya_drive_state::DriveId;
use tracing::{debug, info, warn};
use zbus::names::OwnedUniqueName;

use super::{
    AccountSync, Hold, disk, handles, host, journal_key,
    record::{FolderRecord, FolderState, Step, Storage, local_record},
    shelf,
};
use crate::{
    Running, ids,
    libraries::StartsWith,
    live::{Record, SignIn},
    on_demand::moves,
    provider::Identity,
    shared::{Entry, Leaving, Live, Shared, State},
    tree::{AccountTree, Figures, TreeError},
    unknown_account,
};

/// How many checks of one caller are remembered: the window makes one at each pause in typing.
const CHECKS: usize = 16;

/// How long an engine that was just started is given to say what is wrong with its folder, which it does
/// before it reads anything in there.
const LOOKED: Duration = Duration::from_secs(5);

/// The longest name of a proposed folder, in bytes: what a file system takes, less room for a number.
const NAME_BYTES: usize = 240;

/// What a check found, until the caller acts on it or leaves.
#[derive(Debug)]
struct Check {
    token: String,
    caller: OwnedUniqueName,
    account: String,
    what: What,
}

#[derive(Debug)]
enum What {
    Folder {
        token: CheckToken,
        found: Found,
        /// The id of the drive that was in the place of the account's then: the user may take this
        /// folder for it.
        drive: Option<String>,
    },
    /// The id of the drive in the place of the account's.
    Drive(String),
}

/// What the checks found, the oldest first.
#[derive(Debug, Default)]
pub(crate) struct Checks(Vec<Check>);

impl Checks {
    fn add(
        &mut self,
        caller: &OwnedUniqueName,
        account: &str,
        what: What,
    ) -> std::io::Result<String> {
        let token = ids::new_id()?;
        let of_caller = self.0.iter().filter(|check| check.caller == *caller);
        if of_caller.count() >= CHECKS
            && let Some(oldest) = self.0.iter().position(|check| check.caller == *caller)
        {
            self.0.remove(oldest);
        }
        self.0.push(Check {
            token: token.clone(),
            caller: caller.clone(),
            account: account.to_owned(),
            what,
        });
        Ok(token)
    }

    /// The check `token` names, which is used up; `None` when it is not this caller's for this
    /// account.
    fn take(&mut self, caller: &OwnedUniqueName, account: &str, token: &str) -> Option<What> {
        let at = self.0.iter().position(|check| {
            check.token == token && check.caller == *caller && check.account == account
        })?;
        Some(self.0.remove(at).what)
    }

    /// What the check `token` names found, which stays unused.
    fn find(&self, caller: &OwnedUniqueName, account: &str, token: &str) -> Option<&What> {
        let mut checks = self.0.iter();
        checks
            .find(|check| {
                check.token == token && check.caller == *caller && check.account == account
            })
            .map(|check| &check.what)
    }

    /// Forgets the checks of a caller that left the bus.
    pub(crate) fn forget(&mut self, caller: &OwnedUniqueName) {
        self.0.retain(|check| check.caller != *caller);
    }

    /// Forgets the checks for an account that was removed.
    pub(crate) fn forget_account(&mut self, account: &str) {
        self.0.retain(|check| check.account != account);
    }
}

/// The account's folder is not where it was, and the new drive is not taken for it.
fn folder_not_usable(said: &str) -> DaemonError {
    DaemonError::Failed(format!(
        "the sync folder cannot be used now: {said}. Put it back, or choose another folder to sync with \
         the new drive"
    ))
}

pub(super) fn unknown_check() -> DaemonError {
    DaemonError::UnknownCheck("this check is not known, or was used; check again".to_owned())
}

pub(super) fn still_at_work() -> DaemonError {
    DaemonError::Busy(
        "the account's files are still being worked on; try again in a moment".to_owned(),
    )
}

pub(super) fn no_answer() -> DaemonError {
    DaemonError::Busy("the folder's disk does not answer; try again once it does".to_owned())
}

/// Another sync folder does not answer, and may have files in common with the one in question.
fn may_overlap() -> DaemonError {
    DaemonError::Busy(
        "the disk of another sync folder does not answer, so nobody can tell whether the two folders \
         overlap; take a folder on another disk, or try again once it answers"
            .to_owned(),
    )
}

pub(super) fn no_folder() -> DaemonError {
    DaemonError::NoSyncRoot("the account has no sync folder".to_owned())
}

pub(super) fn failed(error: &(dyn std::error::Error + 'static)) -> DaemonError {
    DaemonError::Failed(chain(error))
}

/// On whose word a folder is written down.
enum Word {
    /// The user confirmed the folder with these folders of the drive left out; and, when they were asked, whether
    /// files download when they are opened.
    Confirmed(Vec<String>, Option<bool>),
    /// Another folder is used, or an empty one downloaded to again, and these stay left out. Not when
    /// the setup has to be confirmed again meanwhile: the record of what was left out is lost then, and
    /// this list may be empty for no other reason.
    GoesOn(Vec<String>),
    /// The very folder is at another place; for these the same holds. The only word that does not
    /// promise a merge.
    Found(Vec<String>),
    /// The user takes this drive, of which nothing is left out.
    Drive(Box<Identity>),
}

/// Why a folder was not written down.
#[derive(Debug, PartialEq, Eq)]
enum NotKept {
    /// The setup has to be confirmed again first.
    AskedAgain,
    Failed(String),
}

fn answer(result: SetupResult) -> SetupAnswer {
    SetupAnswer {
        result,
        check: None,
        details: None,
    }
}

fn not_done(details: String) -> SetupAnswer {
    warn!(error = %details, "a sync folder could not be set");
    SetupAnswer {
        details: Some(details),
        ..answer(SetupResult::Failed)
    }
}

fn kept(result: Result<(), NotKept>) -> SetupAnswer {
    match result {
        Ok(()) => answer(SetupResult::Ok),
        Err(NotKept::AskedAgain) => answer(SetupResult::NotOffered),
        Err(NotKept::Failed(details)) => not_done(details),
    }
}

/// What the drive `drive` is called outside: always the same for this account, and of no use to find it,
/// as the account's own random number is in it.
fn drive_name(account: &str, drive: &str) -> String {
    let mut name = journal_key(&format!("the drive of {account}"), drive);
    name.truncate(16);
    name
}

/// The id of `identity`'s drive, which one that took the place of another always has.
fn known_drive(identity: &Identity) -> Result<&str, DaemonError> {
    identity
        .drive_id()
        .ok_or_else(|| DaemonError::NotReplaced("the account's drive was not replaced".to_owned()))
}

/// Whether nothing is where the folder is to be downloaded again. A count that was ended early found
/// something.
fn holds_nothing(check: &FolderCheck) -> bool {
    check.files.unwrap_or(0) == 0 && check.more != Some(true)
}

/// Whether the folder with the files of `folder` is the one that was bound as `record`; else what is
/// wrong with it. For a merge from an empty beginning, so it may have lost its marker or be of
/// another time: nothing in it counts as deleted. **This blocks.**
fn is_same_folder(folder: &FolderRecord, record: RootRecord) -> Result<(), String> {
    match SyncRoot::open(folder.files(), record) {
        Ok(_) | Err(RootProblem::Unmarked | RootProblem::Older | RootProblem::Newer) => Ok(()),
        Err(problem) => Err(chain(&problem)),
    }
}

/// The sync folders beside the one of `account`, and what every sync folder is known by; `None`
/// without such an account. Its own folder counts as another's unless it is the one to be found or
/// confirmed again (`own`).
pub(crate) fn others(
    state: &State,
    account: &str,
    own: bool,
) -> Option<(Vec<OtherRoot>, Vec<RootRecord>)> {
    state.visible(account)?;
    let live = state.all().filter(Entry::visible);
    let folders = live
        .filter_map(|live| {
            let record = &live.live.record;
            Some((&record.id, &record.name, record.folder.as_ref()?))
        })
        .chain(
            state
                .leaving
                .iter()
                .map(|left| (&left.account, &left.name, &left.folder)),
        );
    let mut others = Vec::new();
    let mut marks = Vec::new();
    for (id, name, folder) in folders {
        if !(own && id == account) {
            others.push(OtherRoot {
                account: name.clone(),
                path: folder.folder().to_owned(),
            });
            // Its files are somewhere else with files on demand, and nobody may sync that either.
            others.extend(folder.storage.as_ref().map(|storage| OtherRoot {
                account: name.clone(),
                path: storage.folder().to_owned(),
            }));
            // Nor where they are to go. The account itself may still choose another place, or this one again.
            let goes_to = folder.goes_to.as_ref().filter(|_| id != account);
            others.extend(goes_to.map(|path| OtherRoot {
                account: name.clone(),
                path: PathBuf::from(path),
            }));
        }
        marks.extend(folder.root());
    }
    Some((others, marks))
}

/// Gives `folder`, which is about to be bound, what the user said about the `old` one and what is known of it, and
/// whether files download when they are opened, unless that was `chosen` now.
fn carry_over(folder: &mut FolderRecord, old: &FolderRecord, chosen: Option<bool>) {
    // Only the very folder, found at another place, has what the drive had then.
    folder.in_step = old.in_step.filter(|_| !folder.merge);
    // Promised before, and not done yet.
    folder.merge |= old.merge;
    folder.two_way |= old.two_way;
    folder.last_sync = old.last_sync;
    folder.seen.clone_from(&old.seen);
    folder.held_since = old.held_since;
    folder.when_opened = chosen.unwrap_or(old.when_opened);
    folder.free_up = old.free_up && folder.when_opened;
}

/// Whether files can download when they are opened. That a program has one of them open is a matter of a moment.
fn can_be(possible: &WhenOpened) -> bool {
    matches!(
        possible.result,
        WhenOpenedResult::Possible | WhenOpenedResult::FolderInUse
    )
}

/// The folder an account had, with its files in a storage folder.
pub(crate) struct Left {
    pub(crate) marker: String,
    /// What shows it.
    pub(crate) sync: Arc<AccountSync>,
    /// Which of its files are online only, when that is known.
    pub(crate) known: Option<moves::Known>,
}

/// The record of `folder`, whose files are in a storage folder or on their way, for where it is now; `typed` names it
/// there, or the storage folder itself. `None` when neither is there. **This blocks.**
#[cfg(not(target_os = "macos"))]
fn found_again(folder: &FolderRecord, record: RootRecord, typed: &Path) -> Option<FolderRecord> {
    let storage = folder.storage.as_ref()?;
    let real = local::real_path(typed).ok()?;
    let is_it = |path: &Path| SyncRoot::open(path, record).is_ok();
    let text = |path: &Path| path.to_str().map(str::to_owned);
    let mut now = folder.clone();
    let hidden = storage.folder().file_name()?;
    let beside = real.with_file_name(hidden);
    if beside != real && is_it(&beside) {
        now.path = text(&real)?;
        now.storage.as_mut()?.path = text(&beside)?;
        return now.is_valid().then_some(now);
    }
    if !is_it(&real) {
        return None;
    }
    // On Windows the files are at the folder's own place.
    let place = if cfg!(windows) {
        real.clone()
    } else {
        real.with_file_name(folder.folder().file_name()?)
    };
    // While nothing was moved yet, only the name tells the storage folder from the folder.
    let is_storage = storage.step != Step::Into || real.file_name() == Some(hidden);
    if is_storage && (place != real || cfg!(windows)) {
        now.path = text(&place)?;
        now.storage.as_mut()?.path = text(&real)?;
        return now.is_valid().then_some(now);
    }
    // The files are at the folder's own place, as somebody put them there or nothing was moved: they go into a new
    // storage folder, or are an ordinary folder once that is written down. What is online only in them stays so.
    now.path = text(&real)?;
    now.own_marks = !folder.has_no_marks();
    now.storage = None;
    let mut chosen = moves::choose(&now).ok()?;
    chosen.mode = storage.mode;
    chosen.step = match storage.step {
        // On the way back it is not known whether all of them are here.
        Step::There | Step::Back => Step::Into,
        step => step,
    };
    now.storage = Some(chosen);
    now.is_valid().then_some(now)
}

/// The same on macOS, where nothing is beside the folder the user sees: `typed` names the storage folder where somebody put
/// it. It goes back to its own path, as macOS knows the folder in Finder by that. An error when that is taken.
#[cfg(target_os = "macos")]
fn found_again(
    folder: &FolderRecord,
    record: RootRecord,
    typed: &Path,
) -> Result<Option<FolderRecord>, String> {
    let Some(storage) = &folder.storage else {
        return Ok(None);
    };
    let Ok(real) = local::real_path(typed) else {
        return Ok(None);
    };
    if SyncRoot::open(&real, record).is_err() {
        return Ok(None);
    }
    let mut now = folder.clone();
    if real == storage.folder() {
        // It is where it was all the time.
        return Ok(Some(now));
    }
    let Some(path) = real.to_str() else {
        return Ok(None);
    };
    path.clone_into(&mut now.path);
    now.own_marks = !folder.has_no_marks();
    if let Some(storage) = &mut now.storage
        && matches!(storage.step, Step::There | Step::Back)
    {
        // On the way back it is not known whether all of them are here.
        storage.step = Step::Into;
    }
    if !now.is_valid() {
        return Ok(None);
    }
    moves::make_way_back(storage.folder()).map_err(|error| {
        format!(
            "the files can't go back to where Asya Drive keeps them: {}",
            chain(&error)
        )
    })?;
    Ok(Some(now))
}

/// Whether `one` and `other` are on the same disk, so that a folder can be moved from one to the other.
#[cfg(unix)]
fn is_same_disk(one: &Path, other: &Path) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;

    Ok(std::fs::metadata(one)?.dev() == std::fs::metadata(other)?.dev())
}

/// No folder is moved on Windows.
#[cfg(not(unix))]
#[expect(clippy::unnecessary_wraps, reason = "elsewhere the disk is asked")]
fn is_same_disk(_: &Path, _: &Path) -> std::io::Result<bool> {
    Ok(true)
}

/// How a refusal reads on the interface.
fn refused(refusal: Refusal) -> FolderCheck {
    let of = FolderCheck::refused;
    let named = |reason, account: String| FolderCheck {
        account_name: Some(account),
        ..FolderCheck::refused(reason)
    };
    let on = |reason, file_system: String| FolderCheck {
        file_system: Some(file_system),
        ..FolderCheck::refused(reason)
    };
    match refusal {
        Refusal::NotFullPath => of(FolderRefusal::NotFullPath),
        Refusal::UnusablePath => of(FolderRefusal::UnusablePath),
        Refusal::OutsideSandbox { command } => FolderCheck {
            command,
            ..of(FolderRefusal::OutsideSandbox)
        },
        Refusal::Home => of(FolderRefusal::Home),
        Refusal::ContainsHome => of(FolderRefusal::ContainsHome),
        Refusal::OwnData => of(FolderRefusal::OwnData),
        Refusal::Keys => of(FolderRefusal::Keys),
        Refusal::Trash => of(FolderRefusal::Trash),
        Refusal::Settings => of(FolderRefusal::Settings),
        Refusal::Programs => of(FolderRefusal::Programs),
        Refusal::Hidden => of(FolderRefusal::Hidden),
        Refusal::Temporary => of(FolderRefusal::Temporary),
        Refusal::AlreadySynced { account } => named(FolderRefusal::AlreadySynced, account),
        Refusal::InsideOther { account } => named(FolderRefusal::InsideOther, account),
        Refusal::ContainsOther { account } => named(FolderRefusal::ContainsOther, account),
        Refusal::AFile => of(FolderRefusal::AFile),
        Refusal::Remote(name) => on(FolderRefusal::RemoteFileSystem, name),
        Refusal::Unsuitable(name) => on(FolderRefusal::UnsuitableFileSystem, name),
        Refusal::NotYours => of(FolderRefusal::NotYours),
        Refusal::OthersAbove => of(FolderRefusal::OthersAbove),
        Refusal::OthersWrite => of(FolderRefusal::OthersCanWrite),
        Refusal::NotWritable => of(FolderRefusal::NotWritable),
        _ => of(FolderRefusal::Unknown),
    }
}

/// How what went wrong with a folder reads on the interface.
fn not_usable(error: CheckError) -> FolderCheck {
    match error {
        CheckError::Refused(refusal) => refused(refusal),
        CheckError::Root(RootProblem::OthersWrite) => {
            FolderCheck::refused(FolderRefusal::OthersCanWrite)
        }
        CheckError::Root(RootProblem::OtherMarker) => {
            FolderCheck::refused(FolderRefusal::ForeignMarker)
        }
        CheckError::Failed(local::Error::NotFound) => FolderCheck::refused(FolderRefusal::DeadLink),
        error => FolderCheck {
            details: Some(chain(&error)),
            ..FolderCheck::new(FolderCheckResult::Failed)
        },
    }
}

/// How a folder without a usable trash reads on the interface.
fn no_trash(why: disk::NoTrash) -> FolderCheck {
    match why {
        disk::NoTrash::Missing(command) => FolderCheck {
            command,
            ..FolderCheck::refused(FolderRefusal::NoTrash)
        },
        disk::NoTrash::OutOfReach => FolderCheck::refused(FolderRefusal::TrashOutOfReach),
    }
}

/// How many names are tried for a place the files of an account can go to.
const PLACES: u32 = 99;

/// What a look at a folder needs besides its path.
struct Around {
    shared: Arc<Shared>,
    /// The other sync folders.
    others: Vec<OtherRoot>,
    /// What the sync folders are known by, the account's own too.
    marks: Vec<RootRecord>,
    /// The number in the marker of the account's own folder.
    own: Option<RootId>,
    /// Bytes the drive's kept files have.
    needed: Option<u64>,
}

/// Writes into `check` how much a folder holds, when `found` says that it holds something.
fn count(check: &mut FolderCheck, found: &Found) {
    if let Found::Holds(contents) = found {
        // Links and the like are nothing Asya Drive syncs, but the folder is not empty.
        check.files = Some(contents.files + contents.others);
        check.folders = Some(contents.folders);
        check.more = Some(contents.more);
    }
}

/// What a look at a folder found, and what acting on it needs.
type Looked = (FolderCheck, Option<(CheckToken, Found)>);

impl Around {
    /// Looks at `typed`. **This blocks.**
    fn look(&self, typed: &str) -> Looked {
        let machine = &self.shared.env.machine;
        let path = match local::full_path(OsStr::new(typed), &machine.places.home) {
            Ok(path) => path,
            Err(refusal) => return (refused(refusal), None),
        };
        let checked = local::check(&path, &machine.places, &self.others);
        self.told(&path, checked)
    }

    fn told(&self, typed: &Path, checked: Result<local::Checked, CheckError>) -> Looked {
        let text = |path: &Path| path.to_str().map(str::to_owned);
        let with_path = |check: FolderCheck, path: &Path| FolderCheck {
            path: text(path),
            ..check
        };
        let checked = match checked {
            Ok(checked) => checked,
            Err(error) => return (with_path(not_usable(error), typed), None),
        };
        let path = checked.token.path();
        let Some(shown) = text(path) else {
            return (FolderCheck::refused(FolderRefusal::UnusablePath), None);
        };
        let link_to = checked.link_to.as_deref().and_then(text);
        if let Some(why) = disk::trash(path, &self.shared.env.machine.data_home) {
            let check = FolderCheck {
                link_to,
                ..with_path(no_trash(why), path)
            };
            return (check, None);
        }
        let mut check = FolderCheck {
            path: Some(shown),
            link_to,
            needed_bytes: self.needed,
            ..FolderCheck::new(match checked.found {
                Found::New => FolderCheckResult::New,
                Found::Empty => FolderCheckResult::Empty,
                Found::Holds(_) => FolderCheckResult::Holds,
            })
        };
        count(&mut check, &checked.found);
        if let Some(room) = disk::Room::of(path) {
            check.free_bytes = Some(room.free);
            check.disk_bytes = Some(room.size);
            check.space = self.needed.map(|needed| room.fits(needed));
        }
        check.when_opened = Some(self.shared.env.machine.on_demand.possible(path));
        (check, Some((checked.token, checked.found)))
    }

    /// The first free place for the folder `proposed` in the folder `within`, to which the files in `files` can be moved.
    /// The one of its organisation may not be there yet. Nothing is made. **This blocks.**
    fn place_in(&self, within: &str, proposed: &Proposed, files: &Path) -> FolderCheck {
        let name = &proposed.name;
        let machine = &self.shared.env.machine;
        let at = |path: &Path, check: FolderCheck| FolderCheck {
            path: path.to_str().map(str::to_owned),
            ..check
        };
        let failed = |path: &Path, error: &std::io::Error| {
            let check = FolderCheck::new(FolderCheckResult::Failed);
            FolderCheck {
                details: Some(chain(error)),
                ..at(path, check)
            }
        };
        let typed = match local::full_path(OsStr::new(within), &machine.places.home) {
            Ok(typed) => typed,
            Err(refusal) => return refused(refusal),
        };
        let home = &machine.places.home;
        let organisation = proposed.within.as_ref().map(|name| home.join(name));
        let (within, existing) = match local::real_path(&typed) {
            Ok(within) if within.is_dir() => (within.clone(), within),
            Ok(file) => return at(&file, FolderCheck::refused(FolderRefusal::AFile)),
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && organisation.as_ref() == Some(&typed) =>
            {
                (typed, home.clone())
            }
            Err(error) => return failed(&typed, &error),
        };
        match is_same_disk(&existing, files) {
            Ok(true) => {}
            Ok(false) => return at(&within, FolderCheck::refused(FolderRefusal::AnotherDisk)),
            Err(error) => return failed(&within, &error),
        }
        for number in 1..=PLACES {
            let place = if number == 1 {
                within.join(name)
            } else {
                within.join(format!("{name} ({number})"))
            };
            match std::fs::symlink_metadata(&place) {
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return failed(&place, &error),
            }
            match local::check(&place, &machine.places, &self.others) {
                Ok(checked) if matches!(checked.found, Found::New) => {
                    return at(&place, FolderCheck::new(FolderCheckResult::New));
                }
                // Somebody just made it.
                Ok(_) => {}
                Err(error) => return at(&place, not_usable(error)),
            }
        }
        failed(&within, &std::io::ErrorKind::AlreadyExists.into())
    }

    /// Whether neither `folder` nor its storage folder has a file in common with a sync folder of somebody else.
    fn is_apart_from_others(&self, folder: &FolderRecord) -> bool {
        let overlaps = |one: &Path, other: &Path| one.starts_with(other) || other.starts_with(one);
        let mut others = self.others.iter();
        !others.any(|other| {
            overlaps(folder.folder(), &other.path) || overlaps(folder.files(), &other.path)
        })
    }

    /// Makes the folder `token` names a sync folder. **This blocks.**
    fn bind(&self, token: &CheckToken, found: &Found) -> Result<SyncRoot, Box<Looked>> {
        let machine = &self.shared.env.machine;
        let told = |error: CheckError| match error {
            CheckError::Changed(now) => Box::new(self.told(token.path(), Ok(*now))),
            error => Box::new(self.told(token.path(), Err(error))),
        };
        let mut root = local::bind(token, found, &machine.places, &self.others).map_err(told)?;
        // A copy of a sync folder, marker included, gets a marker of its own: also one of the account's
        // own folder, or the engine would go on in it with what it began in the other.
        let copied = root.record();
        if let Some(original) = self.marks.iter().find(|mark| mark.id == copied.id) {
            let again = local::check(token.path(), &machine.places, &self.others).map_err(told)?;
            match local::bind_copy(
                &again.token,
                &again.found,
                &machine.places,
                &self.others,
                original,
            ) {
                Ok(own) => root = own,
                // The account's own folder: what others have was refused above.
                Err(CheckError::Root(RootProblem::Original)) if self.own == Some(original.id) => {}
                Err(error) => return Err(told(error)),
            }
        }
        match root.trash_usable(&machine.trash()) {
            Ok(()) => Ok(root),
            Err(local::Error::Trash(local::TrashProblem::Subvolume)) => {
                Err(Box::new((no_trash(disk::NoTrash::OutOfReach), None)))
            }
            Err(local::Error::Trash(_)) => {
                Err(Box::new((no_trash(disk::NoTrash::Missing(None)), None)))
            }
            Err(error) => Err(Box::new(self.told(token.path(), Err(error.into())))),
        }
    }
}

/// Takes a storage folder away that was just made for an account that does not get it.
#[cfg(target_os = "macos")]
fn take_away(root: &SyncRoot) {
    if let Err(error) = moves::unmake_root(root) {
        warn!(error = %chain(&error), "a storage folder nobody needs stays");
    }
}

/// Runs work that looks at the disk.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, DaemonError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| failed(&error))
}

/// The bidirectional controls, which make a name read as another.
pub(super) fn turns_text(letter: char) -> bool {
    matches!(letter,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// What a commit changes, as it was.
struct Before {
    record: Record,
    /// What an account alone has, when its drive is taken in the same step.
    own: Option<SignIn>,
    /// What a library alone has.
    starts_with: Option<StartsWith>,
}

/// The place proposed for a sync folder in the home folder.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Proposed {
    /// The folder it lies in: an ordinary one, in which the libraries of an organisation are side by side.
    within: Option<String>,
    name: String,
}

impl Proposed {
    fn of(live: &Entry<'_>) -> Self {
        let identity = &live.account.own.identity;
        let Some(library) = live.library else {
            return Self {
                within: None,
                name: proposed_name(identity),
            };
        };
        // As Microsoft's own client names them (DESIGN §22.5).
        // Titles are other people's text: none names a hidden folder, or the one above.
        let part = |text: &str| {
            let name = cut(cleaned(text).trim_start_matches(['.', ' ']).to_owned());
            (!name.is_empty()).then_some(name)
        };
        let organisation = identity.organisation().and_then(part);
        let title = part(&library.title).unwrap_or_else(|| "Library".to_owned());
        let name = match library.site.as_deref().and_then(part) {
            Some(site) => cut(format!("{site} - {title}")),
            None => title,
        };
        Self {
            within: Some(organisation.unwrap_or_else(|| "SharePoint".to_owned())),
            name,
        }
    }

    /// The first place in the home folder `home` that is none of `taken`. **This blocks.**
    fn free(&self, home: &Path, taken: &[OtherRoot]) -> PathBuf {
        let Self { within, name } = self;
        let above = (within.as_ref()).map_or_else(|| home.to_owned(), |within| home.join(within));
        let is_free = |path: &Path| {
            let real = local::real_path(path).unwrap_or_else(|_| path.to_owned());
            !taken.iter().any(|other| other.path == real)
        };
        let first = above.join(name);
        // One more name than there are other folders: one of them is free.
        std::iter::once(first.clone())
            .chain((2..=taken.len() + 2).map(|n| above.join(format!("{name} ({n})"))))
            .find(|path| is_free(path))
            .unwrap_or(first)
    }
}

/// The name proposed for the folder of `identity`'s account: its service's, with the organisation's.
fn proposed_name(identity: &Identity) -> String {
    let service = identity.service().name();
    let organisation = cleaned(identity.organisation().unwrap_or_default());
    if organisation.is_empty() {
        return service.to_owned();
    }
    cut(format!("{service} - {organisation}"))
}

/// `text` without what some system takes in no name, and without spaces around it.
fn cleaned(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|letter| {
            // What some system takes in no name.
            let is_refused = matches!(letter, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
            !(is_refused || letter.is_control() || turns_text(*letter))
        })
        .collect();
    kept.trim().to_owned()
}

/// `name` no longer than a file system takes, and with an end that Windows keeps.
fn cut(mut name: String) -> String {
    let mut end = name.len().min(NAME_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    name.truncate(end);
    // Windows drops the dots a name ends with.
    let ends = |letter: char| letter.is_whitespace() || (cfg!(windows) && letter == '.');
    name.trim_end_matches(ends).to_owned()
}

impl Running {
    /// Everything a look at a folder for `account` needs; `own` as for [`others`].
    /// Without the folders in `silent`, which are apart from what is looked at.
    async fn around(
        &self,
        account: &str,
        own: bool,
        silent: &[PathBuf],
    ) -> Result<Around, DaemonError> {
        let (mut others, marks) = self
            .shared
            .with(|state| others(state, account, own))
            .ok_or_else(unknown_account)?;
        others.retain(|other| !silent.contains(&other.path));
        let own = self.visible(account, |live| {
            let root = live.record.folder.as_ref()?.root()?;
            Some(root.id)
        })?;
        Ok(Around {
            shared: Arc::clone(&self.shared),
            others,
            marks,
            own,
            needed: self.needed(account).await,
        })
    }

    /// The tree and the id of `account`'s drive, unless another one took its place.
    pub(super) fn drive_now(&self, account: &str) -> Option<(Arc<AccountTree>, DriveId)> {
        let (tree, drive) = self.shared.with(|state| {
            let live = state.visible(account)?;
            // Of the drive that is there now nothing is known yet.
            let drive = live.drive_id().filter(|_| !live.is_replaced())?;
            Some((Arc::clone(&live.tree), drive.to_owned()))
        })?;
        Some((tree, DriveId::new(&drive).ok()?))
    }

    /// Bytes to download for `account`, when its drive was listed.
    async fn needed(&self, account: &str) -> Option<u64> {
        let (tree, drive) = self.drive_now(account)?;
        match tree.outline(drive).await {
            Ok(Some(Figures {
                outline,
                old_selection: false,
            })) => Some(outline.summary().kept_bytes),
            _ => None,
        }
    }

    /// Remembers what a look found, so the caller can act on it.
    fn remember(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        (mut check, usable): Looked,
    ) -> Result<FolderCheck, DaemonError> {
        if let Some((token, found)) = usable {
            let token = self
                .shared
                .with(|state| {
                    let live = state.live(account);
                    let drive = live.and_then(|live| live.replaced_by());
                    let drive = drive.and_then(|drive| drive.drive_id().map(str::to_owned));
                    let what = What::Folder {
                        token,
                        found,
                        drive,
                    };
                    state.checks.add(caller, account, what)
                })
                .map_err(|error| failed(&error))?;
            check.check_token = Some(token);
        }
        Ok(check)
    }

    pub(crate) async fn proposed_sync_root(&self, account: &str) -> Result<String, DaemonError> {
        let (proposed, own) = self.visible(account, |live| {
            let own = live.record.folder.as_ref();
            let own = own.filter(|folder| folder.state == FolderState::Again);
            (Proposed::of(live), own.map(|folder| folder.path.clone()))
        })?;
        if let Some(own) = own {
            return Ok(own);
        }
        let around = self.around(account, false, &[]).await?;
        let shared = Arc::clone(&self.shared);
        blocking(move || {
            let places = &shared.env.machine.places;
            let mut taken = around.others;
            // What another program keeps in sync is refused as well.
            match local::kept_by_others(places) {
                Ok(kept) => taken.extend(kept),
                Err(error) => {
                    debug!(error = %chain(&error), "what other programs keep in sync is not known");
                }
            }
            let free = proposed.free(&places.home, &taken);
            free.to_str().map(str::to_owned)
        })
        .await?
        .ok_or_else(|| DaemonError::Failed("the home folder's path is not text".to_owned()))
    }

    /// Whether a check may be about the account's own folder. With files on demand it is one only once its files
    /// are at its own place; until then it is refused like the folder of any other account. A look at it with
    /// another drive in the place of the account's leaves it as it is, as nothing was decided yet: the user takes
    /// that drive for it with `AdoptReplacedDrive`.
    async fn has_own_to_check(&self, account: &str) -> Result<bool, DaemonError> {
        let (again, replaced, is_stored) = self.visible(account, |live| {
            let folder = live.record.folder.as_ref();
            (
                live.asks_again(),
                live.is_replaced(),
                folder.is_some_and(|folder| folder.storage.is_some()),
            )
        })?;
        if !is_stored {
            return Ok(again || replaced);
        }
        if !again {
            return Ok(false);
        }
        let _turn = self.shared.setups.lock().await;
        let sync = self.handles(account)?;
        let _still = self.hold(&sync).await?;
        // The host says why, and tries again.
        Ok(shelf::make_ordinary(&self.shared, account, &sync, None)
            .await
            .is_ok())
    }

    /// Whether [`left_out`](Self::left_out), which opened the state database, was told by somebody who knows this folder.
    async fn knows_choice(&self, account: &str) -> Result<bool, DaemonError> {
        let folder = self
            .visible(account, |live| live.record.folder.clone())?
            .ok_or_else(no_folder)?;
        if folder.excluded.is_some() {
            return Ok(true);
        }
        let Some((tree, drive)) = self.drive_now(account) else {
            return Ok(false);
        };
        let limit = self.shared.env.timing.engine_end;
        let kept = tokio::time::timeout(limit, tree.sync_root(drive)).await;
        match kept.map_err(|_| still_at_work())? {
            Ok(Some((_, kept))) => {
                Ok(format!("{:032x}", u128::from_be_bytes(kept.mark.id)) == folder.marker)
            }
            Ok(None) | Err(TreeError::NotReady) => Ok(false),
            Err(error) => Err(error.reply()),
        }
    }

    /// [`shelf::make_ordinary`] for a step that has the turn and holds the engine.
    pub(super) async fn make_ordinary(
        &self,
        account: &str,
        sync: &Arc<AccountSync>,
    ) -> Result<(), DaemonError> {
        let is_stored = self.visible(account, |live| {
            let folder = live.record.folder.as_ref();
            folder.is_some_and(|folder| folder.storage.is_some())
        })?;
        if !is_stored {
            return Ok(());
        }
        let known = (
            self.known_root(account).await?.1.round,
            self.left_out(account).await?,
        );
        // A state database that does not know the folder says of no folder that it is left out. It would all be downloaded:
        // the user confirms the folders first.
        let known = self.knows_choice(account).await?.then_some(known);
        shelf::make_ordinary(&self.shared, account, sync, known)
            .await
            .map_err(|error| {
                DaemonError::Failed(format!(
                    "the files cannot be moved back to the folder's own place yet: {}",
                    chain(&error)
                ))
            })
    }

    pub(crate) async fn check_sync_root(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        path: String,
    ) -> Result<FolderCheck, DaemonError> {
        // With another drive in the place of the account's, its own folder may be meant too.
        let own = self.has_own_to_check(account).await?;
        let home = &self.shared.env.machine.places.home;
        let typed = local::full_path(OsStr::new(&path), home).ok();
        let silent = self.reach(account, typed, own).await?;
        let around = self.around(account, own, &silent).await?;
        let looked = blocking(move || around.look(&path)).await?;
        let mut check = self.remember(caller, account, looked)?;
        if check.result == FolderCheckResult::Holds
            && let Some(folder) = &check.path
            && let Some(absent) = self.absent(account, Path::new(folder)).await
        {
            check.absent_folders = Some(absent.folders);
            check.absent_more = Some(absent.more);
        }
        Ok(check)
    }

    /// The handles of `account`'s engine.
    fn handles(&self, account: &str) -> Result<Arc<AccountSync>, DaemonError> {
        handles(&self.shared, account).ok_or_else(unknown_account)
    }

    /// Touches `path` and the sync folders, before the caller has its turn: see the module's
    /// documentation. Returns those that do not answer in time and are apart from `path`: the caller
    /// touches them no more. With `own` the account's own folder is not one that `path` must not
    /// overlap, but it is returned all the same when it is such a one.
    ///
    /// `Busy` when `path` itself does not answer, or one that may overlap it.
    async fn reach(
        &self,
        account: &str,
        path: Option<PathBuf>,
        own: bool,
    ) -> Result<Vec<PathBuf>, DaemonError> {
        // A path that is none is refused before anything is touched.
        let Some(path) = path else {
            return Ok(Vec::new());
        };
        let (others, _) = self
            .shared
            .with(|state| others(state, account, own))
            .ok_or_else(unknown_account)?;
        let left = self.own_folder(account)?.filter(|_| own);
        let paths: Vec<PathBuf> = others
            .into_iter()
            .map(|other| other.path)
            .chain(left.clone())
            .chain([path.clone()])
            .collect();
        // Whether they are there is looked at in the caller's turn.
        let limit = self.shared.env.timing.engine_end;
        let silent = self.shared.looks.silent(paths, limit).await;
        if silent.contains(&path) {
            return Err(no_answer());
        }
        if silent.is_empty() {
            return Ok(silent);
        }
        let shared = Arc::clone(&self.shared);
        let (apart, close): (Vec<_>, Vec<_>) = blocking(move || {
            let disks = &shared.env.machine.disks;
            silent
                .into_iter()
                .partition(|silent| disks.is_apart(&path, silent))
        })
        .await?;
        // Its own folder is not compared with it.
        if close.iter().any(|silent| Some(silent) != left.as_ref()) {
            return Err(may_overlap());
        }
        Ok(apart)
    }

    /// Touches the account's own folder, for a step that is about it alone; `Busy` as for
    /// [`reach`](Self::reach).
    async fn reach_own(&self, account: &str) -> Result<(), DaemonError> {
        let limit = self.shared.env.timing.engine_end;
        let path = self.own_folder(account)?;
        if self.shared.looks.silent(path, limit).await.is_empty() {
            Ok(())
        } else {
            Err(no_answer())
        }
    }

    /// The path of the account's folder, if it has one.
    fn own_folder(&self, account: &str) -> Result<Option<PathBuf>, DaemonError> {
        self.visible(account, |live| {
            let folder = live.record.folder.as_ref()?;
            Some(folder.folder().to_owned())
        })
    }

    /// The path the check `token` was about, if the caller has one.
    pub(super) fn checked_path(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        token: &str,
    ) -> Option<PathBuf> {
        self.shared
            .with(|state| match state.checks.find(caller, account, token)? {
                What::Folder { token, .. } => Some(token.path().to_owned()),
                What::Drive(_) => None,
            })
    }

    /// Stops the account's engine and keeps it from starting; `Busy` when it does not end in time.
    pub(super) async fn hold<'a>(&self, sync: &'a AccountSync) -> Result<Hold<'a>, DaemonError> {
        tokio::time::timeout(self.shared.env.timing.engine_end, sync.hold())
            .await
            .map_err(|_| still_at_work())
    }

    /// [`hold`](Self::hold), for a step that may leave the account's folder: `None` when the engine
    /// hangs on the disk of that folder, which is one of the `silent`, so apart from the new one.
    async fn hold_or_leave<'a>(
        &self,
        account: &str,
        sync: &'a AccountSync,
        silent: &[PathBuf],
    ) -> Result<Option<Hold<'a>>, DaemonError> {
        let own = self.own_folder(account)?;
        match self.hold(sync).await {
            Err(DaemonError::Busy(_)) if own.as_ref().is_some_and(|own| silent.contains(own)) => {
                info!(account = %account, "a sync folder is left whose disk does not answer");
                Ok(None)
            }
            held => held.map(Some),
        }
    }

    /// The folders of the drive the user left out, as they are to be kept with a folder bound anew.
    pub(super) async fn left_out(&self, account: &str) -> Result<Vec<String>, DaemonError> {
        let waiting = self.visible(account, |live| {
            live.record
                .folder
                .as_ref()
                .and_then(|folder| folder.excluded.clone())
        })?;
        if let Some(waiting) = waiting {
            return Ok(waiting);
        }
        // Opening the database waits for the engine too.
        let limit = self.shared.env.timing.engine_end;
        let known = tokio::time::timeout(limit, self.selection(account)).await;
        Ok(known.map_err(|_| still_at_work())??.excluded)
    }

    /// The folder `account` has, when its files are in a storage folder. It is shown no longer, as the account takes
    /// another one, `next`. When its disk does not answer it is not waited for: whoever moves the files back ends that too, and
    /// no other account waits meanwhile.
    async fn stored_before(
        &self,
        account: &str,
        next: &FolderRecord,
    ) -> Result<Option<Left>, NotKept> {
        let stored = self.shared.with(|state| {
            let live = state.live(account)?;
            let old = live.record.folder.clone()?;
            // The very folder, maybe found at another place, is not left.
            let is_next = (old.fs_id, old.inode) == (next.fs_id, next.inode);
            let old = if is_next {
                old
            } else {
                shelf::as_left(&self.shared, old)
            };
            let old = Some(old).filter(|old| old.storage.is_some())?;
            Some((old, Arc::clone(&live.sync)))
        });
        let Some((old, sync)) = stored else {
            return Ok(None);
        };
        let limit = self.shared.env.timing.engine_end;
        match tokio::time::timeout(limit, sync.shelf.put_away(false)).await {
            Ok(away) => away.map_err(|details| {
                NotKept::Failed(format!("the old folder is still shown: {details}"))
            })?,
            Err(_) => {
                info!(account = %account, "the old folder does not go out of view; it is left, and tried again");
            }
        }
        // The state database is about to forget it.
        let known = shelf::known_online(&self.shared, account, &old).await;
        Ok(Some(Left {
            marker: old.marker,
            sync,
            known,
        }))
    }

    /// Nobody may take the folder `marker` of `account` before its files are back at its own place. It is reserved
    /// before the account has another one: in no moment is it nobody's. The number of the reservation.
    pub(crate) fn reserve_left(&self, account: &str, marker: Option<&str>) -> Option<u64> {
        self.shared.with(|state| {
            let live = state.live(account)?;
            let folder = live.record.folder.clone();
            let folder = folder.filter(|folder| Some(folder.marker.as_str()) == marker)?;
            let name = live.record.name.clone();
            let folder = shelf::as_left(&self.shared, folder);
            Some(state.reserve(account.to_owned(), name, folder))
        })
    }

    /// The setup that `reserved` the folder `left` failed. Its reservation is taken back when the account still has that very
    /// folder, or somebody else has reserved it too, as a sign-out does. Else nobody has it, and its files are moved back.
    pub(crate) fn unreserve(&self, account: &str, reserved: Option<u64>, left: Option<Left>) {
        let (Some(number), Some(left)) = (reserved, left) else {
            return;
        };
        let is_needed = self.shared.with(|state| {
            let is_own = |other: &Leaving| other.reservation == number;
            let mut others = state.leaving.iter().filter(|other| !is_own(other));
            let is_of_others = others.any(|other| other.folder.marker == left.marker);
            let has = state.live(account);
            let has = has.and_then(|live| live.folder());
            if is_of_others || has.is_some_and(|folder| folder.marker == left.marker) {
                state.leaving.retain(|other| !is_own(other));
                return false;
            }
            true
        });
        if is_needed {
            shelf::leave_behind(&self.shared, left.marker, Some(left.sync), left.known);
        }
    }

    /// Whether the folder with this marker has its files in a storage folder. That one is never a folder to sync: as an
    /// ordinary one, every file that is online only in it would be an empty file of the user's.
    fn is_kept_elsewhere(&self, marker: &str) -> bool {
        self.shared.with(|state| {
            let own = state.all().filter_map(|live| live.folder());
            let left = state.leaving.iter().map(|left| &left.folder);
            own.chain(left)
                .any(|folder| folder.marker == marker && folder.storage.is_some())
        })
    }

    /// `Some(false)` when `account` takes over from its folder before that files download when they are opened, unless
    /// the user has `chosen` now, and that is not possible in `root`: then every file is kept there.
    async fn wants_what_cannot_be(
        &self,
        account: &str,
        chosen: Option<bool>,
        root: &SyncRoot,
    ) -> Option<bool> {
        let is_wanted = self.shared.with(|state| {
            let folder = state.live(account)?.folder()?;
            Some(folder.when_opened)
        });
        if chosen.is_some() || is_wanted != Some(true) {
            return None;
        }
        let (shared, path) = (Arc::clone(&self.shared), root.path().to_owned());
        let possible = blocking(move || shared.env.machine.on_demand.possible(&path)).await;
        let can = possible.is_ok_and(|possible| can_be(&possible));
        if !can {
            info!(account = %account, "files cannot download when they are opened in the new folder of an account, so all are kept there");
        }
        (!can).then_some(false)
    }

    /// Has everything as it was `before` a commit that could not be written.
    fn take_back(&self, account: &str, before: Before) {
        let Before {
            record,
            own,
            starts_with,
        } = before;
        self.shared.change(account, |state| {
            let live = state.live_mut(account)?;
            live.record.folder = record.folder;
            live.record.tree_notice = live.record.tree_notice.or(record.tree_notice);
            if let Some(library) = state.library_mut(account) {
                library.starts_with = starts_with;
            }
            let own = own.filter(|own| own.replaced_by.is_some());
            if let Some(own) = own
                && let Some(live) = state.account_mut(account)
                && live.own.replaced_by.is_none()
            {
                live.own.identity = own.identity;
                live.own.replaced_by = own.replaced_by;
                live.own.replaced_drives = own.replaced_drives;
                live.own.storage = own.storage;
                live.tree.drive_changed();
            }
            Some(())
        });
    }

    /// Writes down that `account` syncs with `root`, as `word` says. When the account file cannot be
    /// written, everything is as before. The caller holds the engine.
    async fn commit(&self, account: &str, root: &SyncRoot, word: Word) -> Result<(), NotKept> {
        let goes_on = matches!(word, Word::GoesOn(_) | Word::Found(_));
        let merge = !matches!(word, Word::Found(_));
        // Setting an account up is what says that changes go both ways; every other step leaves it as
        // the user had it.
        let agreed = matches!(word, Word::Confirmed(..));
        let chosen = match &word {
            Word::Confirmed(_, chosen) => *chosen,
            _ => None,
        };
        let (excluded, drive) = match word {
            Word::Confirmed(excluded, _) | Word::GoesOn(excluded) | Word::Found(excluded) => {
                (excluded, None)
            }
            Word::Drive(drive) => (Vec::new(), Some(*drive)),
        };
        let Some(mut folder) = FolderRecord::binding(root.path(), &root.record(), Some(excluded))
        else {
            return Err(NotKept::Failed("the folder's path is not text".to_owned()));
        };
        if self.is_kept_elsewhere(&folder.marker) {
            return Err(NotKept::Failed(
                "the files of this folder are still being moved; try again in a moment".to_owned(),
            ));
        }
        let within = self
            .shared
            .with(|state| Proposed::of(&state.live(account)?).within);
        let left = self.stored_before(account, &folder).await?;
        let reserved = self.reserve_left(account, left.as_ref().map(|left| left.marker.as_str()));
        let chosen = chosen.or(self.wants_what_cannot_be(account, chosen, root).await);
        folder.when_opened = chosen.unwrap_or_default();
        let written = self
            .shared
            .change(account, |state| {
                if !state.live(account)?.startable() {
                    return Some(Err(NotKept::Failed(
                        "the account is being signed out".to_owned(),
                    )));
                }
                let own = state.account(account).filter(|_| drive.is_some());
                let own = own.map(|live| live.own.clone());
                let live = state.live_mut(account)?;
                // Whoever finds the database lost says so in this record, at any moment until now.
                if goes_on && live.asks_again() {
                    return Some(Err(NotKept::AskedAgain));
                }
                let before = live.record.clone();
                folder.within.clone_from(&within);
                folder.two_way = agreed;
                folder.merge = merge;
                if let Some(old) = &live.record.folder {
                    carry_over(&mut folder, old, chosen);
                    if drive.is_some() {
                        // Of another drive's files none was held back yet.
                        folder.held_since = None;
                    }
                }
                live.record.folder = Some(folder.clone());
                live.record.tree_notice = None;
                // The folders are chosen now.
                let starts_with = state
                    .library_mut(account)
                    .and_then(|library| library.starts_with.take());
                if let Some(drive) = drive
                    && let Some(live) = state.account_mut(account)
                {
                    live.own.replaced_by = None;
                    live.own.storage = None;
                    live.take_drive(drive);
                }
                Some(Ok(Before {
                    record: before,
                    own,
                    starts_with,
                }))
            })
            .unwrap_or_else(|| Err(NotKept::Failed("the account was removed".to_owned())));
        let before = match written {
            Ok(before) => before,
            Err(error) => {
                self.unreserve(account, reserved, left);
                return Err(error);
            }
        };
        if let Err(error) = self.shared.persist().await {
            self.take_back(account, before);
            self.unreserve(account, reserved, left);
            // Whatever the file holds after the failure, it gets what is true.
            self.shared.persist_until_written();
            return Err(NotKept::Failed(chain(&error)));
        }
        info!(account = %account, "an account has a sync folder to set up");
        if let Some(Left {
            marker,
            sync,
            known,
        }) = left
        {
            shelf::leave_behind(&self.shared, marker, Some(sync), known);
        }
        self.shared.poke(account);
        Ok(())
    }

    /// Makes the folder a check found the account's.
    async fn bind(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        what: (CheckToken, Found),
        word: Word,
        silent: &[PathBuf],
    ) -> Result<SetupAnswer, DaemonError> {
        let around = self.around(account, true, silent).await?;
        let bound = blocking(move || around.bind(&what.0, &what.1)).await?;
        let root = match bound {
            Ok(root) => root,
            Err(looked) => {
                debug!(account = %account, "a folder is not what was checked");
                return Ok(SetupAnswer {
                    check: Some(self.remember(caller, account, *looked)?),
                    ..answer(SetupResult::Changed)
                });
            }
        };
        Ok(kept(self.commit(account, &root, word).await))
    }

    fn take_folder(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        token: &str,
    ) -> Result<(CheckToken, Found), DaemonError> {
        let what = self
            .shared
            .with(|state| state.checks.take(caller, account, token));
        match what {
            Some(What::Folder { token, found, .. }) => Ok((token, found)),
            _ => Err(unknown_check()),
        }
    }

    pub(crate) async fn finish_setup(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        token: &str,
        excluded: Vec<String>,
        when_opened: Option<bool>,
    ) -> Result<SetupAnswer, DaemonError> {
        let path = self.checked_path(caller, account, token);
        let silent = self.reach(account, path.clone(), true).await?;
        let _turn = self.shared.setups.lock().await;
        let (has_folder, again, replaced) = self.visible(account, |live| {
            (
                live.record.folder.is_some(),
                live.asks_again(),
                live.is_replaced(),
            )
        })?;
        if has_folder && !again {
            return Err(DaemonError::HasSyncRoot(
                "the account has a sync folder already".to_owned(),
            ));
        }
        for id in &excluded {
            crate::folders::item_id(id)?;
        }
        if replaced {
            return Ok(answer(SetupResult::NotOffered));
        }
        let Some(path) = path else {
            return Err(unknown_check());
        };
        if when_opened == Some(true)
            && let Some(check) = self
                .not_when_opened(caller, account, &path, &silent)
                .await?
        {
            return Ok(SetupAnswer {
                check: Some(check),
                ..answer(SetupResult::Changed)
            });
        }
        let sync = self.handles(account)?;
        let _still = self.hold_or_leave(account, &sync, &silent).await?;
        // Only now: after `Busy` the same check is good for another try.
        let what = self.take_folder(caller, account, token)?;
        self.bind(
            caller,
            account,
            what,
            Word::Confirmed(excluded, when_opened),
            &silent,
        )
        .await
    }

    /// The place the files of `account` would go to, as an ordinary folder, in `within` or else in the home folder, a
    /// library's in the folder of its organisation there: where the
    /// system chose the folder they are shown in, only the user can say it. Nothing is made or changed.
    pub(crate) async fn place_for_files(
        &self,
        account: &str,
        within: Option<&str>,
    ) -> Result<FolderCheck, DaemonError> {
        let proposed = self.visible(account, Proposed::of)?;
        let own = (proposed.within).map_or_else(|| "~".to_owned(), |name| format!("~/{name}"));
        let within = within.unwrap_or(&own);
        let silent = self.reach_place(account, within).await?;
        self.place_beside(account, within, &silent).await
    }

    /// Touches the folder `within`, before anybody has the setups' turn: see [`reach`](Self::reach).
    pub(super) async fn reach_place(
        &self,
        account: &str,
        within: &str,
    ) -> Result<Vec<PathBuf>, DaemonError> {
        let home = &self.shared.env.machine.places.home;
        let typed = local::full_path(OsStr::new(within), home).ok();
        self.reach(account, typed, false).await
    }

    /// [`place_for_files`](Self::place_for_files), once [`reach_place`](Self::reach_place) said which folders are `silent`.
    pub(super) async fn place_beside(
        &self,
        account: &str,
        within: &str,
        silent: &[PathBuf],
    ) -> Result<FolderCheck, DaemonError> {
        let (folder, proposed) = self.visible(account, |live| {
            (live.record.folder.clone(), Proposed::of(live))
        })?;
        let folder = folder.ok_or_else(no_folder)?;
        if !self.needs_a_place(&folder) {
            return Err(DaemonError::InvalidArgument(
                "the account's files go to the folder they are shown in".to_owned(),
            ));
        }
        // What is shown to the user is no place to move anything to, so its own folder counts too.
        let around = self.around(account, false, silent).await?;
        let within = within.to_owned();
        blocking(move || around.place_in(&within, &proposed, folder.files())).await
    }

    /// Whether an ordinary folder for the files of `folder` needs a place the user has to be shown: the system chose the one
    /// they see, and the files are in a storage folder or on their way out of it. On the way in they are not, unless their
    /// folder was made among the storage folders: one that had a place of its own goes back there.
    pub(super) fn needs_a_place(&self, folder: &FolderRecord) -> bool {
        let on_demand = &self.shared.env.machine.on_demand;
        let is_in = |storage: &Storage| storage.step != Step::Into;
        on_demand.chooses_folder()
            && (folder.storage.as_ref().is_some_and(is_in)
                || on_demand.lies_in_storage(folder.folder()))
    }

    /// As [`finish_setup`](Self::finish_setup) with the folder that `account` had, whose setup has to be confirmed again,
    /// where the system chooses the folder: with files in it that no drive has, maybe. They come into the storage folder
    /// with it. `None` when that folder is certainly gone, so that a new one is to be made. The caller has the setups' turn.
    #[cfg(any(target_os = "macos", all(test, target_os = "linux")))]
    pub(crate) async fn confirm_own_folder(
        &self,
        account: &str,
        excluded: Vec<String>,
    ) -> Result<Option<SetupAnswer>, DaemonError> {
        let sync = self.handles(account)?;
        let _still = self.hold(&sync).await?;
        let (folder, record) = self.known_root(account).await?;
        if folder.storage.is_some() {
            // The host is moving them back.
            return Err(still_at_work());
        }
        let around = self.around(account, true, &[]).await?;
        let of = folder.path.clone();
        let bound = blocking(move || {
            if let Err(details) = is_same_folder(&folder, record) {
                if record.is_gone_from(folder.folder()) {
                    return Ok(None);
                }
                return Err(format!(
                    "The folder this account had can't be reached, and files in it may not be in the drive yet. Connect \
                     its disk and try again. ({of}: {details})"
                ));
            }
            match moves::choose(&folder) {
                Ok(_) => {}
                Err(crate::on_demand::Trouble::NotMovable) => {
                    return Err(format!(
                        "The folder this account had is on another disk than Asya Drive's own folder, so its files can't \
                         download when they are opened. Choose to keep every file on this computer, and take that folder. \
                         ({of})"
                    ));
                }
                Err(error) => return Err(chain(&error)),
            }
            let (check, usable) = around.look(&folder.path);
            let bound = match usable {
                Some((token, found)) => around.bind(&token, &found).map_err(|looked| looked.0),
                None => Err(check),
            };
            bound.map(Some).map_err(|check| {
                let why = check.details.or(check.reason.map(|why| format!("{why:?}")));
                format!(
                    "The folder this account had can't be synced as it is. ({of}: {})",
                    why.unwrap_or_default()
                )
            })
        })
        .await?;
        let root = match bound {
            Ok(Some(root)) => root,
            Ok(None) => return Ok(None),
            Err(details) => return Ok(Some(not_done(details))),
        };
        let word = Word::Confirmed(excluded, Some(true));
        Ok(Some(kept(self.commit(account, &root, word).await)))
    }

    /// As [`finish_setup`](Self::finish_setup) where the system chooses the folder, for files that download when they are
    /// opened. Their storage folder is made here, new and empty, unless the account has a folder to be confirmed again; the
    /// folder the user sees comes when it is shown.
    #[cfg(target_os = "macos")]
    pub(crate) async fn finish_setup_by_system(
        &self,
        account: &str,
        excluded: Vec<String>,
    ) -> Result<SetupAnswer, DaemonError> {
        let _turn = self.shared.setups.lock().await;
        let (has_folder, again, replaced, proposed) = self.visible(account, |live| {
            (
                live.record.folder.is_some(),
                live.asks_again(),
                live.is_replaced(),
                Proposed::of(live),
            )
        })?;
        if has_folder && !again {
            return Err(DaemonError::HasSyncRoot(
                "the account has a sync folder already".to_owned(),
            ));
        }
        for id in &excluded {
            crate::folders::item_id(id)?;
        }
        if replaced {
            return Ok(answer(SetupResult::NotOffered));
        }
        let shared = Arc::clone(&self.shared);
        let possible = blocking(move || {
            let machine = &shared.env.machine;
            machine.on_demand.possible(&machine.places.home)
        })
        .await?;
        if !can_be(&possible) || possible.folder_by_system != Some(true) {
            let details = possible.details.unwrap_or_else(|| {
                "This copy of Asya Drive can't show files that aren't downloaded.".to_owned()
            });
            return Ok(not_done(details));
        }
        if again && let Some(answer) = self.confirm_own_folder(account, excluded.clone()).await? {
            return Ok(answer);
        }
        let sync = self.handles(account)?;
        let _still = self.hold_or_leave(account, &sync, &[]).await?;
        let shared = Arc::clone(&self.shared);
        let made = blocking(move || {
            let machine = &shared.env.machine;
            let root =
                moves::make_root(&proposed.name, &machine.places).map_err(|error| chain(&error))?;
            match root.trash_usable(&machine.trash()) {
                Ok(()) => Ok(root),
                Err(error) => {
                    take_away(&root);
                    Err(chain(&error))
                }
            }
        })
        .await?;
        let root = match made {
            Ok(root) => root,
            Err(details) => return Ok(not_done(details)),
        };
        let word = Word::Confirmed(excluded, Some(true));
        let written = self.commit(account, &root, word).await;
        if written.is_err() {
            blocking(move || take_away(&root)).await?;
        }
        Ok(kept(written))
    }

    /// The folder at `path` checked once more, when files in it cannot download when they are opened: the user is
    /// told why before anything is set up. A program that has something in it open is no reason: what it has open
    /// stays the same file.
    async fn not_when_opened(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        path: &Path,
        silent: &[PathBuf],
    ) -> Result<Option<FolderCheck>, DaemonError> {
        let (shared, at) = (Arc::clone(&self.shared), path.to_owned());
        let possible = blocking(move || shared.env.machine.on_demand.possible(&at)).await?;
        if can_be(&possible) {
            return Ok(None);
        }
        let around = self.around(account, true, silent).await?;
        let path = path.to_string_lossy().into_owned();
        let looked = blocking(move || around.look(&path)).await?;
        Ok(Some(FolderCheck {
            when_opened: Some(possible),
            ..self.remember(caller, account, looked)?
        }))
    }

    /// The folder's record as the state database has it, or as the account file does.
    pub(super) async fn known_root(
        &self,
        account: &str,
    ) -> Result<(FolderRecord, RootRecord), DaemonError> {
        let (folder, tree, drive) = self.visible(account, |live| {
            (
                live.record.folder.clone(),
                Arc::clone(&live.tree),
                live.drive_id().map(str::to_owned),
            )
        })?;
        let folder = folder.ok_or_else(no_folder)?;
        let mut root = folder.root();
        if let Some(Ok(drive)) = drive.as_deref().map(DriveId::new)
            && let Ok(Some((_, kept))) = tree.sync_root(drive).await
            && folder.is(&kept)
        {
            // It counts the rounds.
            root = local_record(&kept).or(root);
        }
        let root = root.ok_or_else(no_folder)?;
        Ok((folder, root))
    }

    pub(crate) async fn locate_sync_root(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        path: String,
    ) -> Result<FolderCheck, DaemonError> {
        let home = &self.shared.env.machine.places.home;
        let typed = local::full_path(OsStr::new(&path), home).ok();
        let silent = self.reach(account, typed.clone(), true).await?;
        let _turn = self.shared.setups.lock().await;
        let (has_folder, may_go_on) = self.visible(account, |live| {
            let bound = live
                .record
                .folder
                .as_ref()
                .is_some_and(|folder| folder.state != FolderState::Again);
            (live.record.folder.is_some(), bound && !live.is_replaced())
        })?;
        if !has_folder {
            return Err(no_folder());
        }
        let sync = self.handles(account)?;
        let _still = self.hold_or_leave(account, &sync, &silent).await?;
        let (folder, record) = self.known_root(account).await?;
        let is_stored = folder.storage.is_some();
        // When nothing can be found again, neither the folder nor its storage folder is one to take.
        let around = (self.around(account, may_go_on || !is_stored, &silent)).await?;
        if is_stored && may_go_on {
            // What was moved is the folder both are in: the files are beside the place the user names.
            let limit = self.shared.env.timing.engine_end;
            let away = tokio::time::timeout(limit, sync.shelf.put_away(false)).await;
            away.map_err(|_| no_answer())?.map_err(|details| {
                DaemonError::Busy(format!("the folder is still shown: {details}"))
            })?;
        }
        let stored = folder.clone();
        let (looked, same, found) = blocking(move || {
            // The place of a folder that is not shown is closed, and its storage folder hidden: a check would refuse
            // both. Who it is has been proved, so only the other sync folders matter.
            let found = typed.filter(|_| is_stored && may_go_on);
            #[cfg(not(target_os = "macos"))]
            let found = Ok(found.and_then(|typed| found_again(&stored, record, &typed)));
            #[cfg(target_os = "macos")]
            let found = found.map_or(Ok(None), |typed| found_again(&stored, record, &typed));
            let found: Result<Option<FolderRecord>, String> = found;
            let found = found.map(|found| found.filter(|it| around.is_apart_from_others(it)));
            let looked = around.look(&path);
            let same = looked
                .1
                .as_ref()
                .filter(|_| may_go_on && !is_stored)
                .and_then(|(token, _)| SyncRoot::open(token.path(), record).ok());
            (looked, same, found)
        })
        .await?;
        if let Some(now) = found.map_err(DaemonError::Failed)? {
            let path = now.path.clone();
            self.found_storage(account, &folder, now).await?;
            return Ok(FolderCheck {
                path: Some(path),
                ..FolderCheck::new(FolderCheckResult::Same)
            });
        }
        let Some(root) = same else {
            return self.remember(caller, account, looked);
        };
        let excluded = self.left_out(account).await?;
        match self.commit(account, &root, Word::Found(excluded)).await {
            Ok(()) => {}
            // The caller confirms it as it would another folder.
            Err(NotKept::AskedAgain) => return self.remember(caller, account, looked),
            Err(NotKept::Failed(details)) => return Err(DaemonError::Failed(details)),
        }
        let mut check = looked.0;
        check.result = FolderCheckResult::Same;
        Ok(check)
    }

    /// The folder `folder` of an account with files on demand is where `now` says. While its files are only shown, the
    /// state database is told first: the account file still names the old place then, where nothing is, so the user is
    /// only asked once more should that be the last thing that is done. Files that are still to be moved are told of
    /// once they are.
    async fn found_storage(
        &self,
        account: &str,
        folder: &FolderRecord,
        now: FolderRecord,
    ) -> Result<(), DaemonError> {
        if now.is_stored() {
            let (tree, drive) = self.drive_now(account).ok_or_else(no_folder)?;
            let (files, marker) = (now.files().to_owned(), now.marker.clone());
            let told = tree.files_are_at(drive, files, marker, now.when_opened);
            told.await.map_err(|error| failed(&error))?;
        }
        let set = |to: &FolderRecord| {
            self.shared.update(account, |live| {
                let own = live.record.folder.as_mut();
                if let Some(own) = own.filter(|own| own.marker == to.marker) {
                    own.path.clone_from(&to.path);
                    own.storage.clone_from(&to.storage);
                    own.own_marks = to.own_marks;
                }
            });
        };
        set(&now);
        if let Err(error) = self.shared.persist().await {
            set(folder);
            self.shared.persist_until_written();
            return Err(failed(&error));
        }
        info!(account = %account, "the folder of an account with files on demand was found at another place");
        self.shared.poke(account);
        Ok(())
    }

    pub(crate) async fn use_sync_root(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        token: &str,
    ) -> Result<SetupAnswer, DaemonError> {
        let path = self.checked_path(caller, account, token);
        let silent = self.reach(account, path.clone(), true).await?;
        let _turn = self.shared.setups.lock().await;
        let offered = self.visible(account, |live| {
            let folder = live.record.folder.as_ref().ok_or_else(no_folder)?;
            // The folders to leave out are to be confirmed too then.
            Ok::<_, DaemonError>(folder.state != FolderState::Again && !live.is_replaced())
        })??;
        if path.is_none() {
            return Err(unknown_check());
        }
        if !offered {
            return Ok(answer(SetupResult::NotOffered));
        }
        let excluded = self.left_out(account).await?;
        let sync = self.handles(account)?;
        let _still = self.hold_or_leave(account, &sync, &silent).await?;
        let what = self.take_folder(caller, account, token)?;
        self.bind(caller, account, what, Word::GoesOn(excluded), &silent)
            .await
    }

    /// What is wrong with the account's folder, while that is what the account shows, and whether the engine is
    /// still looking. Of one moment: read one after the other, a problem
    /// that is told in between would be none.
    fn folder_looked_at(
        &self,
        account: &str,
    ) -> Result<(Option<FolderProblem>, bool), DaemonError> {
        self.visible(account, |live| {
            if live.record.folder.is_none() {
                return Err(no_folder());
            }
            let status = live.status();
            let is_shown = status.state == AccountState::FolderProblem;
            let looks = status.state == AccountState::GettingReady;
            Ok((status.folder_problem.filter(|_| is_shown), looks))
        })?
    }

    /// What is wrong with the folder, once an engine that was just started has looked at it: a question about it, as
    /// `LocateSyncRoot`, ends the one that said so, and the user's answer can come at once.
    async fn folder_problem_soon(
        &self,
        account: &str,
    ) -> Result<Option<FolderProblem>, DaemonError> {
        let limit = tokio::time::Instant::now() + LOOKED;
        loop {
            let (problem, looks) = self.folder_looked_at(account)?;
            if problem.is_some() || !looks || tokio::time::Instant::now() >= limit {
                return Ok(problem);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub(crate) async fn download_again(&self, account: &str) -> Result<SetupAnswer, DaemonError> {
        let own = self.own_folder(account)?;
        let silent = self.reach(account, own, true).await?;
        let _turn = self.shared.setups.lock().await;
        // Before the engine is stopped, which is what says so.
        let problem = self.folder_problem_soon(account).await?;
        if !matches!(
            problem,
            Some(FolderProblem::Missing | FolderProblem::Emptied)
        ) {
            return Ok(answer(SetupResult::NotOffered));
        }
        let excluded = self.left_out(account).await?;
        let around = self.around(account, true, &silent).await?;
        let sync = self.handles(account)?;
        let _still = self.hold(&sync).await?;
        self.make_ordinary(account, &sync).await?;
        let folder = self
            .visible(account, |live| live.record.folder.clone())?
            .ok_or_else(no_folder)?;
        let bound = blocking(move || {
            let (check, usable) = around.look(&folder.path);
            match usable {
                // Only where nothing is: what came back meanwhile is for the user to look at.
                Some((token, found)) if holds_nothing(&check) => around
                    .bind(&token, &found)
                    .map_err(|looked| Box::new(looked.0)),
                _ => Err(Box::new(check)),
            }
        })
        .await?;
        let root = match bound {
            Ok(root) => root,
            Err(check) => {
                return Ok(SetupAnswer {
                    check: Some(*check),
                    ..answer(SetupResult::Changed)
                });
            }
        };
        Ok(kept(
            self.commit(account, &root, Word::GoesOn(excluded)).await,
        ))
    }

    /// Goes on with the folder that lost only its marker, when it still holds the `files` files the user was
    /// told of: what went missing meanwhile would count as deleted by them. The number is no proof that they
    /// are the same files. A count that ended early says nothing of the files after it, so `more` has to say
    /// that the user knows of them.
    pub(crate) async fn continue_with_folder(
        &self,
        account: &str,
        files: u64,
        more: bool,
    ) -> Result<SetupAnswer, DaemonError> {
        self.reach_own(account).await?;
        let _turn = self.shared.setups.lock().await;
        if self.folder_problem_soon(account).await? != Some(FolderProblem::Unmarked) {
            return Ok(answer(SetupResult::NotOffered));
        }
        let sync = self.handles(account)?;
        let _still = self.hold(&sync).await?;
        let (mut folder, record) = self.known_root(account).await?;
        if folder.storage.is_some() {
            if let Some(changed) = self.not_as_told(&folder, files, more).await? {
                return Ok(changed);
            }
            self.make_ordinary(account, &sync).await?;
            // Both sides are merged now: those that were online only are gone from it.
            folder = self
                .visible(account, |live| live.record.folder.clone())?
                .ok_or_else(no_folder)?;
            let marked = blocking(move || SyncRoot::mark_again(folder.folder(), record)).await?;
            return Ok(match marked {
                Ok(_) => {
                    self.shared.poke(account);
                    answer(SetupResult::Ok)
                }
                Err(error) => not_done(chain(&error)),
            });
        }
        let shared = Arc::clone(&self.shared);
        let marked = blocking(move || {
            // What is shown can be a minute old. Emptied since then, everything in the folder would
            // count as deleted by the user.
            let machine = &shared.env.machine;
            if host::closer(FolderProblem::Unmarked, &folder, machine) != FolderProblem::Unmarked {
                return answer(SetupResult::NotOffered);
            }
            let found = match local::check(folder.folder(), &machine.places, &[]) {
                Ok(checked) => checked.found,
                Err(error) => return not_done(chain(&error)),
            };
            let mut check = FolderCheck {
                path: folder.folder().to_str().map(str::to_owned),
                files: Some(0),
                ..FolderCheck::new(FolderCheckResult::Holds)
            };
            count(&mut check, &found);
            if check.files != Some(files) || check.more.unwrap_or(false) != more {
                return SetupAnswer {
                    check: Some(check),
                    ..answer(SetupResult::Changed)
                };
            }
            match SyncRoot::mark_again(folder.folder(), record) {
                // The state database knows it already: the engine goes on.
                Ok(_) => answer(SetupResult::Ok),
                Err(error) => not_done(chain(&error)),
            }
        })
        .await?;
        Ok(marked)
    }

    /// What to answer when the storage folder `folder` does not hold the `files` files the user was told of.
    async fn not_as_told(
        &self,
        folder: &FolderRecord,
        files: u64,
        more: bool,
    ) -> Result<Option<SetupAnswer>, DaemonError> {
        let counted = folder.clone();
        let count = blocking(move || moves::count(&counted)).await?;
        let count = match count {
            Ok(0) => return Ok(Some(answer(SetupResult::NotOffered))),
            Ok(count) => count,
            Err(error) => return Ok(Some(not_done(chain(&error)))),
        };
        if count == files && !more {
            return Ok(None);
        }
        Ok(Some(SetupAnswer {
            check: Some(FolderCheck {
                path: Some(folder.path.clone()),
                files: Some(count),
                ..FolderCheck::new(FolderCheckResult::Holds)
            }),
            ..answer(SetupResult::Changed)
        }))
    }

    pub(crate) async fn prepare_adopt_drive(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
    ) -> Result<DriveAdoption, DaemonError> {
        self.reach_own(account).await?;
        let (drive, _) = self.replaced(account)?;
        let excluded = self.left_out(account).await?.len();
        let (folder, record) = self.known_root(account).await?;
        let shared = Arc::clone(&self.shared);
        let files = blocking(move || {
            // What the user is asked about is their folder, not what has its path now.
            is_same_folder(&folder, record)?;
            if folder.storage.is_some() {
                return moves::count(&folder).map_err(|error| chain(&error));
            }
            let places = &shared.env.machine.places;
            Ok::<_, String>(
                match local::check(folder.folder(), places, &[]).map(|checked| checked.found) {
                    Ok(Found::Holds(contents)) => contents.files,
                    _ => 0,
                },
            )
        })
        .await?
        .map_err(|said| folder_not_usable(&said))?;
        let what = What::Drive(known_drive(&drive)?.to_owned());
        let drive_token = self
            .shared
            .with(|state| state.checks.add(caller, account, what))
            .map_err(|error| failed(&error))?;
        Ok(DriveAdoption {
            files,
            excluded_folders: u64::try_from(excluded).unwrap_or(u64::MAX),
            drive_token,
            drive: Some(drive_name(account, known_drive(&drive)?)),
        })
    }

    /// The identity with the drive in the place of the account's, and the folder.
    fn replaced(&self, account: &str) -> Result<(Identity, FolderRecord), DaemonError> {
        self.visible(account, |live| {
            let folder = live.record.folder.clone().ok_or_else(no_folder)?;
            let drive = live.replaced_by().cloned().ok_or_else(|| {
                DaemonError::NotReplaced("the account's drive was not replaced".to_owned())
            })?;
            Ok((drive, folder))
        })?
    }

    pub(crate) async fn adopt_replaced_drive(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        token: &str,
    ) -> Result<AdoptResult, DaemonError> {
        let own = self.own_folder(account)?;
        let silent = self.reach(account, own, true).await?;
        let _turn = self.shared.setups.lock().await;
        let (drive, _) = self.replaced(account)?;
        let told = self
            .shared
            .with(|state| match state.checks.find(caller, account, token) {
                Some(What::Drive(told)) => Some(told.clone()),
                _ => None,
            })
            .ok_or_else(unknown_check)?;
        if told != known_drive(&drive)? {
            self.shared
                .with(|state| state.checks.take(caller, account, token));
            return Ok(AdoptResult::Changed);
        }
        let around = self.around(account, true, &silent).await?;
        let sync = self.handles(account)?;
        let _still = self.hold(&sync).await?;
        self.shared
            .with(|state| state.checks.take(caller, account, token));
        let (mut folder, record) = self.known_root(account).await?;
        if folder.storage.is_some() {
            let same = folder.clone();
            let is_same = blocking(move || is_same_folder(&same, record)).await?;
            is_same.map_err(|said| folder_not_usable(&said))?;
            self.make_ordinary(account, &sync).await?;
            folder = self
                .visible(account, |live| live.record.folder.clone())?
                .ok_or_else(no_folder)?;
        }
        let root = blocking(move || {
            // While the drive is another one no engine runs, so nobody noticed what became of the
            // folder. The user meant the one they had: not another in its place, nor the empty one a
            // disk is mounted on.
            is_same_folder(&folder, record)?;
            let said = |check: FolderCheck| {
                check
                    .details
                    .or(check.reason.map(|reason| format!("{reason:?}")))
                    .unwrap_or_else(|| "it is not there".to_owned())
            };
            match around.look(&folder.path) {
                (_, Some((token, found))) if found != Found::New => {
                    around.bind(&token, &found).map_err(|looked| said(looked.0))
                }
                (check, _) => Err(said(check)),
            }
        })
        .await?
        .map_err(|said: String| folder_not_usable(&said))?;
        // The folders left out were the old drive's.
        self.commit(account, &root, Word::Drive(Box::new(drive)))
            .await
            .map_err(|error| match error {
                NotKept::Failed(details) => DaemonError::Failed(details),
                NotKept::AskedAgain => still_at_work(),
            })?;
        self.look_at_new_drive(account);
        Ok(AdoptResult::Ok)
    }

    /// Has the account's task check the drive that was just taken, and give its session to the feed.
    fn look_at_new_drive(&self, account: &str) {
        self.shared.with(|state| {
            if let Some(live) = state.account_mut(account) {
                live.wake(std::time::Instant::now(), true);
            }
        });
    }

    /// Takes the drive in the place of the account's, for the folder `token` names: the account's own
    /// one is gone, moved, or another one is wanted. It is a merge, and what is in the old folder stays.
    pub(crate) async fn adopt_drive_in_folder(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        token: &str,
    ) -> Result<SetupAnswer, DaemonError> {
        let path = self.checked_path(caller, account, token);
        let silent = self.reach(account, path.clone(), true).await?;
        let _turn = self.shared.setups.lock().await;
        let (drive, _) = self.replaced(account)?;
        let Some(path) = path else {
            return Err(unknown_check());
        };
        let sync = self.handles(account)?;
        let _still = self.hold_or_leave(account, &sync, &silent).await?;
        let checked_for =
            self.shared
                .with(|state| match state.checks.take(caller, account, token)? {
                    What::Folder {
                        token,
                        found,
                        drive,
                    } => Some(((token, found), drive)),
                    What::Drive(_) => None,
                });
        let Some((what, meant)) = checked_for else {
            return Err(unknown_check());
        };
        if meant.as_deref() != Some(known_drive(&drive)?) {
            // The user has not seen this drive: they are shown the folder once more, for it.
            let around = self.around(account, true, &silent).await?;
            let path = path.to_string_lossy().into_owned();
            let looked = blocking(move || around.look(&path)).await?;
            return Ok(SetupAnswer {
                check: Some(self.remember(caller, account, looked)?),
                ..answer(SetupResult::Changed)
            });
        }
        let done = self
            .bind(caller, account, what, Word::Drive(Box::new(drive)), &silent)
            .await?;
        if done.result == SetupResult::Ok {
            self.look_at_new_drive(account);
        }
        Ok(done)
    }
}

impl Live {
    /// The setup has to be finished again.
    fn asks_again(&self) -> bool {
        self.record
            .folder
            .as_ref()
            .is_some_and(|folder| folder.state == FolderState::Again)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_engine::{FolderProblem as Problem, State as EngineState};
    use asya_drive_onedrive::{AccountIdentity, IdentityParts};

    use super::*;
    use crate::{
        databases::tests::shared_at,
        file::tests::record,
        libraries::tests::library,
        shared::{Account, Library},
        syncing::shown::tests::view,
        testing::{Session, private_folder},
    };

    fn caller(n: u32) -> OwnedUniqueName {
        OwnedUniqueName::try_from(format!(":1.{n}")).unwrap()
    }

    fn drive(n: usize) -> What {
        What::Drive(n.to_string())
    }

    #[test]
    fn a_new_drive_has_one_name_that_says_nothing_of_it() {
        let name = drive_name("a", "b!drive1");
        assert_eq!(name, drive_name("a", "b!drive1"));
        assert_ne!(name, drive_name("a", "b!drive2"));
        assert_ne!(name, drive_name("b", "b!drive1"));
        assert_eq!(name.len(), 16);
        assert!(name.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn a_check_is_its_callers_for_its_account_and_only_once() {
        let mut checks = Checks::default();
        let token = checks.add(&caller(1), "a", drive(1)).unwrap();
        assert!(asya_drive_ipc::types::is_id(&token));
        assert!(checks.take(&caller(2), "a", &token).is_none());
        assert!(checks.take(&caller(1), "b", &token).is_none());
        assert!(checks.take(&caller(1), "a", "").is_none());
        assert!(checks.take(&caller(1), "a", &token).is_some());
        assert!(checks.take(&caller(1), "a", &token).is_none());
    }

    #[test]
    fn only_the_last_checks_of_a_caller_are_kept() {
        let mut checks = Checks::default();
        let other = checks.add(&caller(2), "a", drive(0)).unwrap();
        let tokens: Vec<String> = (0..=CHECKS)
            .map(|n| checks.add(&caller(1), "a", drive(n)).unwrap())
            .collect();
        assert!(checks.take(&caller(1), "a", &tokens[0]).is_none());
        assert!(checks.take(&caller(1), "a", &tokens[1]).is_some());
        assert!(checks.take(&caller(2), "a", &other).is_some());
        checks.forget(&caller(1));
        assert_eq!(checks.0.len(), 0);
        checks.add(&caller(1), "a", drive(1)).unwrap();
        checks.forget_account("a");
        assert_eq!(checks.0.len(), 0);
    }

    #[test]
    fn a_check_can_be_looked_up_without_using_it() {
        let mut checks = Checks::default();
        let token = checks.add(&caller(1), "a", drive(1)).unwrap();
        assert!(checks.find(&caller(2), "a", &token).is_none());
        assert!(checks.find(&caller(1), "b", &token).is_none());
        assert!(checks.find(&caller(1), "a", &token).is_some());
        assert!(checks.take(&caller(1), "a", &token).is_some());
        assert!(checks.find(&caller(1), "a", &token).is_none());
    }

    #[test]
    fn a_count_that_was_ended_early_is_not_nothing() {
        let check = |files, more| FolderCheck {
            files,
            more,
            ..FolderCheck::new(FolderCheckResult::Holds)
        };
        assert!(holds_nothing(&check(None, None)));
        assert!(holds_nothing(&check(Some(0), Some(false))));
        assert!(!holds_nothing(&check(Some(1), Some(false))));
        assert!(!holds_nothing(&check(Some(0), Some(true))));
    }

    /// How long an engine or a disk is waited for that does not answer, and for one that does.
    const SHORT: Duration = Duration::from_millis(300);
    const LONG: Duration = Duration::from_secs(60);

    /// A core without tasks, whose accounts are 1 and 2, and the home folder of its user.
    async fn core(session: &Session, outer: &Path, limit: Duration) -> (Running, PathBuf) {
        let home = outer.join("home");
        private_folder(&home);
        let mut machine = crate::Machine::new(&home);
        machine.places.temporary = Vec::new();
        machine.places.refuse_memory = false;
        // Until a test says otherwise, the system says nothing of its disks.
        machine.disks = local::Disks::pretended(&Arc::default());
        let timing = crate::Timing {
            engine_end: limit,
            ..crate::Timing::default()
        };
        let shared = shared_at(session, &outer.join("state"), machine, &timing).await;
        shared.with(|state| {
            state.accounts = vec![Account::new(record(1)), Account::new(record(2))];
        });
        (Running { shared }, home)
    }

    /// Makes `path` a sync folder.
    fn root(running: &Running, path: &Path) -> SyncRoot {
        private_folder(path);
        let places = &running.shared.env.machine.places;
        let checked = local::check(path, places, &[]).unwrap();
        local::bind(&checked.token, &checked.found, places, &[]).unwrap()
    }

    /// Gives `account` the sync folder `root`.
    fn give(running: &Running, account: &str, root: &SyncRoot, state: FolderState) {
        let mut folder =
            FolderRecord::binding(root.path(), &root.record(), Some(Vec::new())).unwrap();
        folder.state = state;
        running
            .shared
            .update(account, |live| live.record.folder = Some(folder));
    }

    fn folder_of(running: &Running, account: &str) -> Option<FolderRecord> {
        running
            .visible(account, |live| live.record.folder.clone())
            .unwrap()
    }

    fn assert_busy<T: std::fmt::Debug>(result: &Result<T, DaemonError>) {
        assert!(matches!(result, Err(DaemonError::Busy(_))), "{result:?}");
    }

    /// The end of a step that is meant to succeed, where the limit is short because others are not: a
    /// `Busy` of a slow computer changed nothing and used nothing up.
    async fn patient<T: std::fmt::Debug>(
        mut step: impl AsyncFnMut() -> Result<T, DaemonError>,
    ) -> T {
        let deadline = std::time::Instant::now() + LONG;
        loop {
            match step().await {
                Err(DaemonError::Busy(_)) if std::time::Instant::now() < deadline => {}
                done => return done.unwrap(),
            }
        }
    }

    /// No step touches a folder while an engine may be in it. One that does not end in time is
    /// `Busy`, changes nothing and uses no check up.
    #[tokio::test]
    async fn every_step_waits_for_the_engine() {
        let session = Session::start();
        let outer = crate::testing::temporary_folder();
        let (running, home) = core(&session, outer.path(), SHORT).await;
        let (one, two) = (record(1).id, record(2).id);
        let me = caller(1);
        let path = home.join("OneDrive");
        give(&running, &one, &root(&running, &path), FolderState::Bound);
        let before = folder_of(&running, &one);
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let token = async |account: &str, path: &Path| {
            let checked = patient(async || running.check_sync_root(&me, account, text(path)).await);
            checked.await.check_token.unwrap()
        };
        let first = token(&two, &home.join("First")).await;
        let other = token(&one, &home.join("Other")).await;
        let seats = [&one, &two].map(|id| running.handles(id).unwrap());
        let held = [seats[0].take_seat().await, seats[1].take_seat().await];

        assert_busy(
            &running
                .finish_setup(&me, &two, &first, Vec::new(), None)
                .await,
        );
        assert_busy(&running.locate_sync_root(&me, &one, text(&path)).await);
        assert_busy(&running.use_sync_root(&me, &one, &other).await);
        assert_busy(&running.sync_both_ways(&one).await);
        let shows = |problem| {
            running.shared.update(&one, |live| {
                live.synced.running = true;
                live.synced.view = Some(Arc::new(view(EngineState::Folder(problem))));
            });
        };
        shows(Problem::Missing);
        assert_busy(&running.download_again(&one).await);
        shows(Problem::Unmarked);
        assert_busy(&running.continue_with_folder(&one, 0, false).await);
        let new = record(2).identity;
        let what = What::Drive(new.drive_id().unwrap().to_owned());
        let taking = running
            .shared
            .with(|state| state.checks.add(&me, &one, what))
            .unwrap();
        running
            .shared
            .update_account(&one, |live| live.own.replaced_by = Some(new));
        assert_busy(&running.adopt_replaced_drive(&me, &one, &taking).await);

        assert_eq!(folder_of(&running, &one), before);
        assert_eq!(folder_of(&running, &two), None);
        assert!(!home.join("First").exists() && !home.join("Other").exists());
        for (account, token) in [(&two, &first), (&one, &other), (&one, &taking)] {
            let known = running
                .shared
                .with(|state| state.checks.find(&me, account, token).is_some());
            assert!(known);
        }
        drop(held);
        let done = patient(async || {
            running
                .finish_setup(&me, &two, &first, Vec::new(), None)
                .await
        });
        assert_eq!(done.await.result, SetupResult::Ok);
        assert!(home.join("First").exists());

        // Setting up says that changes go both ways; the other account was never asked.
        let is_two_way = |id: &str| folder_of(&running, id).unwrap().two_way;
        assert!(is_two_way(&two) && !is_two_way(&one));
        patient(async || running.sync_both_ways(&one).await).await;
        assert!(is_two_way(&one));
    }

    /// Has the system say that the folder `Disk` of the home folder is another disk.
    fn mount_a_disk(running: &Running, home: &Path) -> PathBuf {
        let disk = home.join("Disk");
        private_folder(&disk);
        let real = crate::testing::resolved(&disk);
        let top = real.ancestors().last().unwrap().to_owned();
        let tops = Some(vec![top, real.clone()]);
        running
            .shared
            .env
            .machine
            .disks
            .pretend(|says| says.tops = tops);
        real
    }

    /// The disk under one account's folder hangs: its own steps are `Busy`, and another account's only
    /// where the two folders may overlap.
    #[tokio::test]
    async fn a_disk_that_does_not_answer_holds_up_its_own_account_only() {
        let session = Session::start();
        let outer = crate::testing::temporary_folder();
        let (running, home) = core(&session, outer.path(), SHORT).await;
        let (one, two) = (record(1).id, record(2).id);
        let me = caller(1);
        let path = mount_a_disk(&running, &home).join("OneDrive");
        give(&running, &one, &root(&running, &path), FolderState::Bound);
        let text = |path: &Path| path.to_str().unwrap().to_owned();
        let beside = text(&path.with_file_name("Beside"));
        let elsewhere = text(&home.join("Elsewhere"));
        let checked = async |path: &String| {
            patient(async || running.check_sync_root(&me, &two, path.clone()).await).await
        };
        let token = checked(&beside).await.check_token.unwrap();

        let disk = running.shared.looks.hang(path);
        assert_busy(
            &running
                .finish_setup(&me, &two, &token, Vec::new(), None)
                .await,
        );
        assert_busy(&running.check_sync_root(&me, &two, beside).await);
        assert_busy(&running.continue_with_folder(&one, 0, false).await);
        assert_busy(&running.download_again(&one).await);
        // Nobody else waits for a turn meanwhile.
        assert!(running.shared.setups.try_lock().is_ok());
        let other = checked(&elsewhere).await.check_token.unwrap();
        // While the system says nothing of its disks, nothing is known.
        let disks = &running.shared.env.machine.disks;
        let mut tops = None;
        disks.pretend(|says| tops = says.tops.take());
        assert_busy(
            &running
                .finish_setup(&me, &two, &other, Vec::new(), None)
                .await,
        );
        disks.pretend(|says| says.tops = tops);
        let done = patient(async || {
            running
                .finish_setup(&me, &two, &other, Vec::new(), None)
                .await
        });
        assert_eq!(done.await.result, SetupResult::Ok);
        assert_eq!(folder_of(&running, &two).unwrap().path, elsewhere);
        drop(disk);
    }

    /// The user takes a folder on another disk while the engine hangs on the old one.
    #[tokio::test]
    async fn a_folder_whose_disk_does_not_answer_can_be_left() {
        let session = Session::start();
        let outer = crate::testing::temporary_folder();
        let (running, home) = core(&session, outer.path(), SHORT).await;
        let one = record(1).id;
        let me = caller(1);
        let path = mount_a_disk(&running, &home).join("OneDrive");
        give(&running, &one, &root(&running, &path), FolderState::Bound);
        // What is left out is known without the state database.
        running.shared.update(&one, |live| {
            let folder = live.record.folder.as_mut().unwrap();
            folder.excluded = Some(vec!["PIC".to_owned()]);
        });
        let _engine = running.handles(&one).unwrap().take_seat().await;
        let _disk = running.shared.looks.hang(path.clone());
        let locate = async |path: PathBuf| {
            let path = path.to_str().unwrap().to_owned();
            running.locate_sync_root(&me, &one, path).await
        };
        // On the same disk the engine may still be at work.
        assert_busy(&locate(path.with_file_name("Beside")).await);
        let new = home.join("New");
        let checked = patient(async || locate(new.clone()).await).await;
        assert_eq!(checked.result, FolderCheckResult::New);
        let token = checked.check_token.unwrap();
        let used = patient(async || running.use_sync_root(&me, &one, &token).await).await;
        assert_eq!(used.result, SetupResult::Ok);
        let folder = folder_of(&running, &one).unwrap();
        assert_eq!(Path::new(&folder.path), new);
        assert_eq!(folder.state, FolderState::Binding);
        assert!(folder.merge);
        assert_eq!(folder.excluded, Some(vec!["PIC".to_owned()]));
    }

    /// A folder is taken for the drive the user was asked about, and for no other that came since.
    #[tokio::test]
    async fn a_folder_is_taken_for_the_drive_that_was_meant() {
        let session = Session::start();
        let outer = crate::testing::temporary_folder();
        let (running, home) = core(&session, outer.path(), LONG).await;
        let id = record(1).id;
        let me = caller(1);
        give(
            &running,
            &id,
            &root(&running, &home.join("OneDrive")),
            FolderState::Bound,
        );
        let before = folder_of(&running, &id);
        let path = home.join("Other").to_str().unwrap().to_owned();
        let check = async || {
            let checked = running.check_sync_root(&me, &id, path.clone()).await;
            checked.unwrap().check_token.unwrap()
        };
        let replace = |n| {
            let new = Some(record(n).identity);
            running
                .shared
                .update_account(&id, |live| live.own.replaced_by = new);
        };
        // Checked before there was another drive, and before there was this one.
        let early = check().await;
        let refused = running.adopt_drive_in_folder(&me, &id, &early).await;
        assert!(
            matches!(refused, Err(DaemonError::NotReplaced(_))),
            "{refused:?}"
        );
        replace(2);
        let asked = running.adopt_drive_in_folder(&me, &id, &early).await;
        let asked = asked.unwrap();
        assert_eq!(asked.result, SetupResult::Changed);
        let second = asked.check.unwrap().check_token.unwrap();
        replace(3);
        let asked = running.adopt_drive_in_folder(&me, &id, &second).await;
        let asked = asked.unwrap();
        assert_eq!(asked.result, SetupResult::Changed);
        assert_eq!(folder_of(&running, &id), before);
        assert!(!home.join("Other").exists());

        let third = asked.check.unwrap().check_token.unwrap();
        let done = running.adopt_drive_in_folder(&me, &id, &third).await;
        assert_eq!(done.unwrap().result, SetupResult::Ok);
        let folder = folder_of(&running, &id).unwrap();
        assert_eq!(folder.path, path);
        assert_eq!(folder.state, FolderState::Binding);
        let drive = running
            .visible(&id, |live| live.drive_id().map(str::to_owned))
            .unwrap();
        assert_eq!(drive.as_deref(), record(3).identity.drive_id());
        let used = running.adopt_drive_in_folder(&me, &id, &third).await;
        assert!(matches!(used, Err(DaemonError::NotReplaced(_))), "{used:?}");
    }

    /// When both sides were in step is shown on, but another folder was not in step then: what is missing in
    /// it was not left out.
    #[tokio::test]
    async fn only_the_folder_found_again_was_in_step() {
        let session = Session::start();
        let outer = crate::testing::temporary_folder();
        let (running, home) = core(&session, outer.path(), LONG).await;
        let id = record(1).id;
        let root = root(&running, &home.join("OneDrive"));
        for (word, in_step) in [
            (Word::Found(Vec::new()), Some(5)),
            (Word::GoesOn(Vec::new()), None),
            (Word::Confirmed(Vec::new(), None), None),
        ] {
            give(&running, &id, &root, FolderState::Bound);
            running.shared.update(&id, |live| {
                let folder = live.record.folder.as_mut().unwrap();
                folder.last_sync = Some(5);
                folder.in_step = Some(5);
            });
            assert_eq!(running.commit(&id, &root, word).await, Ok(()));
            let folder = folder_of(&running, &id).unwrap();
            assert_eq!((folder.last_sync, folder.in_step), (Some(5), in_step));
        }
    }

    /// Between the look at what is left out and the writing the database can turn out to be lost:
    /// then an empty list means nothing, and only the user's own word counts.
    #[tokio::test]
    async fn what_has_to_be_confirmed_again_is_not_passed_over() {
        let session = Session::start();
        let outer = crate::testing::temporary_folder();
        let (running, home) = core(&session, outer.path(), LONG).await;
        let id = record(1).id;
        let root = root(&running, &home.join("OneDrive"));
        give(&running, &id, &root, FolderState::Again);
        let before = folder_of(&running, &id);
        let word = Word::GoesOn(Vec::new());
        let refused = running.commit(&id, &root, word).await;
        assert_eq!(refused, Err(NotKept::AskedAgain));
        assert_eq!(folder_of(&running, &id), before);
        let word = Word::Confirmed(vec!["PIC".to_owned()], None);
        assert_eq!(running.commit(&id, &root, word).await, Ok(()));
        let folder = folder_of(&running, &id).unwrap();
        assert_eq!(folder.state, FolderState::Binding);
        assert_eq!(folder.excluded, Some(vec!["PIC".to_owned()]));
    }

    /// The folder's setup ends while the database is opened for a change of what is left out.
    #[tokio::test]
    async fn the_choice_of_folders_is_not_changed_under_a_setup() {
        let session = Session::start();
        let outer = crate::testing::temporary_folder();
        let (running, home) = core(&session, outer.path(), LONG).await;
        let id = record(1).id;
        let root = root(&running, &home.join("OneDrive"));
        let tree = running.visible(&id, |live| Arc::clone(&live.tree)).unwrap();
        let turn = running.shared.setups.lock().await;
        let setup = async {
            while !tree.view().is_ready() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            give(&running, &id, &root, FolderState::Bound);
            drop(turn);
        };
        let (changed, ()) = tokio::join!(running.set_selection(&id, &[]), setup);
        assert!(
            matches!(changed, Err(DaemonError::HasSyncRoot(_))),
            "{changed:?}"
        );
        tree.close(crate::tree::Closed::Stopping).await;
    }

    #[test]
    fn a_proposed_name_is_one_a_folder_can_have() {
        let name = |organisation: Option<&str>| {
            let mut parts = IdentityParts::from(crate::file::tests::onedrive_identity(1));
            parts.organisation = organisation.map(str::to_owned);
            proposed_name(&Identity::OneDrive(AccountIdentity::new(parts).unwrap()))
        };
        assert_eq!(name(None), "OneDrive");
        let google = crate::provider::google_identity(1, None);
        assert_eq!(proposed_name(&google), "Google Drive");
        let limited = if cfg!(windows) {
            "OneDrive - Contoso Ltd"
        } else {
            "OneDrive - Contoso Ltd."
        };
        assert_eq!(name(Some("Contoso Ltd.")), limited);
        assert_eq!(name(Some("A:\\B *\"<C>|?")), "OneDrive - AB C");
        assert_eq!(name(Some("a/b")), "OneDrive - ab");
        assert_eq!(name(Some(" / ")), "OneDrive");
        assert_eq!(name(Some("a\u{202e}b")), "OneDrive - ab");
        let long = name(Some(&"ü".repeat(200)));
        assert!(long.len() <= NAME_BYTES && long.starts_with("OneDrive - üü"));
    }
    #[test]
    fn a_librarys_folder_is_proposed_in_its_organisations() {
        let account = Account::new(record(1));
        let proposed = |site: Option<&str>, title: &str| {
            let mut library = library(1, &record(1));
            library.site = site.map(str::to_owned);
            title.clone_into(&mut library.name);
            let library = Library::new(library);
            Proposed::of(&Entry {
                live: &library.live,
                account: &account,
                library: Some(&library),
            })
        };
        let plans = proposed(Some("Team"), "Plans");
        assert_eq!(plans.within.as_deref(), Some("Example"));
        assert_eq!(plans.name, "Team - Plans");
        assert_eq!(proposed(None, "Plans").name, "Plans");
        assert_eq!(proposed(Some("a/b: c"), "x\\y").name, "ab c - xy");
        // Other people chose these titles.
        assert_eq!(proposed(Some(".."), "..").name, "Library");
        assert_eq!(proposed(None, ".ssh").name, "ssh");
        let long = proposed(Some(&"ü".repeat(200)), &"ü".repeat(200)).name;
        assert!(long.len() <= NAME_BYTES);
    }

    /// Else the user is offered a folder that is refused the next moment: another account's, or one that OneDrive's own
    /// client keeps in sync.
    #[test]
    fn no_folder_is_proposed_that_is_kept_in_sync_already() {
        let dir = tempfile::tempdir().unwrap();
        let home = local::real_path(dir.path()).unwrap();
        let taken = |names: &[&str]| -> Vec<OtherRoot> {
            let other = |name: &&str| OtherRoot {
                account: "OneDrive".to_owned(),
                path: home.join("Example").join(name),
            };
            names.iter().map(other).collect()
        };
        let proposed = Proposed {
            within: Some("Example".to_owned()),
            name: "Team - Plans".to_owned(),
        };
        let above = home.join("Example");
        let free = |names: &[&str]| proposed.free(&home, &taken(names));
        assert_eq!(free(&[]), above.join("Team - Plans"));
        assert_eq!(free(&["Team - Plans"]), above.join("Team - Plans (2)"));
        let both = ["Team - Plans", "Team - Plans (2)"];
        assert_eq!(free(&both), above.join("Team - Plans (3)"));
        assert_eq!(free(&["Other"]), above.join("Team - Plans"));
    }

    /// The folder of an organisation is made with the first of its libraries' folders, and no other is.
    #[tokio::test]
    async fn a_library_goes_into_the_folder_of_an_organisation_that_is_not_there_yet() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let limit = crate::Timing::default().engine_end;
        let (running, home) = core(&session, dir.path(), limit).await;
        let one = record(1).id;
        let around = running.around(&one, false, &[]).await.unwrap();
        let files = home.join("files");
        std::fs::create_dir(&files).unwrap();
        let place = |within: &str| {
            let proposed = Proposed {
                within: Some("Example".to_owned()),
                name: "Team - Plans".to_owned(),
            };
            let of_home = home.join(within);
            around.place_in(of_home.to_str().unwrap(), &proposed, &files)
        };
        let expected = home.join("Example").join("Team - Plans");
        let new = place("Example");
        assert_eq!(new.result, FolderCheckResult::New, "{new:?}");
        assert_eq!(new.path.as_deref(), expected.to_str());
        assert!(!home.join("Example").exists());
        assert_eq!(place("Other").result, FolderCheckResult::Failed);
        std::fs::create_dir_all(&expected).unwrap();
        let next = place("Example").path.unwrap();
        let real = local::real_path(&home).unwrap();
        assert_eq!(Path::new(&next), real.join("Example/Team - Plans (2)"));
    }

    /// Neither may take the other's folder, whichever was there first.
    #[tokio::test]
    async fn a_library_and_its_account_are_others_to_each_other() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let limit = crate::Timing::default().engine_end;
        let (running, home) = core(&session, dir.path(), limit).await;
        let one = record(1).id;
        let below = library(1, &record(1));
        let id = below.id.clone();
        running
            .shared
            .with(|state| state.libraries.push(Library::new(below)));
        let (own, team) = (home.join("OneDrive"), home.join("Team"));
        give(&running, &one, &root(&running, &own), FolderState::Bound);
        give(&running, &id, &root(&running, &team), FolderState::Bound);
        for (account, theirs) in [(&one, &team), (&id, &own)] {
            let (others, marks) = running
                .shared
                .with(|state| others(state, account, true))
                .unwrap();
            let paths: Vec<_> = others.iter().map(|other| other.path.clone()).collect();
            assert_eq!(paths, [asya_drive_local::real_path(theirs).unwrap()]);
            assert_eq!(marks.len(), 2);
        }
    }
}
