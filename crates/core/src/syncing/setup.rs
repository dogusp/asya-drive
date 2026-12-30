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
        FolderRefusal, SetupAnswer, SetupResult,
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
    record::{FolderRecord, FolderState, local_record},
};
use crate::{
    Running, ids,
    provider::Identity,
    shared::{Live, Shared, State},
    tree::{AccountTree, Figures},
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

fn still_at_work() -> DaemonError {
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
    /// The user confirmed the folder with these folders of the drive left out.
    Confirmed(Vec<String>),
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

/// Whether the folder at the path of `folder` is the one that was bound as `record`; else what is
/// wrong with it. For a merge from an empty beginning, so it may have lost its marker or be of
/// another time: nothing in it counts as deleted. **This blocks.**
fn is_same_folder(folder: &FolderRecord, record: RootRecord) -> Result<(), String> {
    match SyncRoot::open(folder.folder(), record) {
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
    let live = state.accounts.iter().filter(|live| live.visible());
    let folders = live
        .filter_map(|live| {
            let record = &live.record;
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
        }
        marks.extend(folder.root());
    }
    Some((others, marks))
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
        (check, Some((checked.token, checked.found)))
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

/// Runs work that looks at the disk.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, DaemonError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| failed(&error))
}

/// The bidirectional controls, which make a name read as another.
fn turns_text(letter: char) -> bool {
    matches!(letter,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The name proposed for the folder of `identity`'s account: its service's, with the organisation's.
fn proposed_name(identity: &Identity) -> String {
    let service = identity.service().name();
    let organisation: String = identity
        .organisation()
        .unwrap_or_default()
        .chars()
        .filter(|letter| {
            // What some system takes in no name.
            let is_refused = matches!(letter, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|');
            !(is_refused || letter.is_control() || turns_text(*letter))
        })
        .collect();
    let organisation = organisation.trim();
    if organisation.is_empty() {
        return service.to_owned();
    }
    let mut name = format!("{service} - {organisation}");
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
            let drive = live
                .record
                .identity
                .drive_id()
                .filter(|_| live.record.replaced_by.is_none())?;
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
                    let drive = live.and_then(|live| live.record.replaced_by.as_ref());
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
        let (identity, own) = self.visible(account, |live| {
            let own = live.record.folder.as_ref();
            let own = own.filter(|folder| folder.state == FolderState::Again);
            (
                live.record.identity.clone(),
                own.map(|folder| folder.path.clone()),
            )
        })?;
        if let Some(own) = own {
            return Ok(own);
        }
        let around = self.around(account, false, &[]).await?;
        let home = self.shared.env.machine.places.home.clone();
        blocking(move || {
            let name = proposed_name(&identity);
            let is_free = |path: &Path| {
                let real = asya_drive_local::real_path(path).unwrap_or_else(|_| path.to_owned());
                !around.others.iter().any(|other| other.path == real)
            };
            let first = home.join(&name);
            // One more name than there are other folders: one of them is free.
            let free = std::iter::once(first.clone())
                .chain((2..=around.others.len() + 2).map(|n| home.join(format!("{name} ({n})"))))
                .find(|path| is_free(path))
                .unwrap_or(first);
            free.to_str().map(str::to_owned)
        })
        .await?
        .ok_or_else(|| DaemonError::Failed("the home folder's path is not text".to_owned()))
    }

    pub(crate) async fn check_sync_root(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        path: String,
    ) -> Result<FolderCheck, DaemonError> {
        // With another drive in the place of the account's, its own folder may be meant too.
        let own = self.visible(account, |live| {
            live.asks_again() || live.record.replaced_by.is_some()
        })?;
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
    async fn left_out(&self, account: &str) -> Result<Vec<String>, DaemonError> {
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

    /// Writes down that `account` syncs with `root`, as `word` says. When the account file cannot be
    /// written, everything is as before. The caller holds the engine.
    async fn commit(&self, account: &str, root: &SyncRoot, word: Word) -> Result<(), NotKept> {
        let goes_on = matches!(word, Word::GoesOn(_) | Word::Found(_));
        let merge = !matches!(word, Word::Found(_));
        // Setting an account up is what says that changes go both ways; every other step leaves it as
        // the user had it.
        let agreed = matches!(word, Word::Confirmed(_));
        let (excluded, drive) = match word {
            Word::Confirmed(excluded) | Word::GoesOn(excluded) | Word::Found(excluded) => {
                (excluded, None)
            }
            Word::Drive(drive) => (Vec::new(), Some(*drive)),
        };
        let Some(mut folder) = FolderRecord::binding(root.path(), &root.record(), Some(excluded))
        else {
            return Err(NotKept::Failed("the folder's path is not text".to_owned()));
        };
        let before = self
            .shared
            .update(account, |live| {
                if !live.startable() {
                    return Err(NotKept::Failed(
                        "the account is being signed out".to_owned(),
                    ));
                }
                // Whoever finds the database lost says so in this record, at any moment until now.
                if goes_on && live.asks_again() {
                    return Err(NotKept::AskedAgain);
                }
                let before = live.record.clone();
                folder.two_way = agreed;
                folder.merge = merge;
                if let Some(old) = &live.record.folder {
                    // Promised before, and not done yet.
                    folder.merge |= old.merge;
                    folder.two_way |= old.two_way;
                    folder.last_sync = old.last_sync;
                    // Only the very folder, found at another place, has what the drive had then.
                    folder.in_step = old.in_step.filter(|_| !merge);
                    folder.seen.clone_from(&old.seen);
                    // Of another drive's files none was held back yet.
                    folder.held_since = old.held_since.filter(|_| drive.is_none());
                }
                live.record.folder = Some(folder.clone());
                live.record.tree_notice = None;
                if let Some(drive) = drive {
                    live.record.replaced_by = None;
                    live.record.storage = None;
                    live.take_drive(drive);
                }
                Ok(before)
            })
            .unwrap_or_else(|| Err(NotKept::Failed("the account was removed".to_owned())))?;
        if let Err(error) = self.shared.persist().await {
            self.shared.update(account, |live| {
                live.record.folder.clone_from(&before.folder);
                live.record.tree_notice = live.record.tree_notice.or(before.tree_notice);
                if live.record.replaced_by.is_none() && before.replaced_by.is_some() {
                    live.record.identity = before.identity.clone();
                    live.record.replaced_by.clone_from(&before.replaced_by);
                    live.record
                        .replaced_drives
                        .clone_from(&before.replaced_drives);
                    live.record.storage.clone_from(&before.storage);
                    live.tree.drive_changed();
                }
            });
            // Whatever the file holds after the failure, it gets what is true.
            self.shared.persist_until_written();
            return Err(NotKept::Failed(chain(&error)));
        }
        info!(account = %account, "an account has a sync folder to set up");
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
    ) -> Result<SetupAnswer, DaemonError> {
        let path = self.checked_path(caller, account, token);
        let silent = self.reach(account, path.clone(), true).await?;
        let _turn = self.shared.setups.lock().await;
        let (has_folder, again, replaced) = self.visible(account, |live| {
            (
                live.record.folder.is_some(),
                live.asks_again(),
                live.record.replaced_by.is_some(),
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
        if path.is_none() {
            return Err(unknown_check());
        }
        let sync = self.handles(account)?;
        let _still = self.hold_or_leave(account, &sync, &silent).await?;
        // Only now: after `Busy` the same check is good for another try.
        let what = self.take_folder(caller, account, token)?;
        self.bind(caller, account, what, Word::Confirmed(excluded), &silent)
            .await
    }

    /// The folder's record as the state database has it, or as the account file does.
    async fn known_root(&self, account: &str) -> Result<(FolderRecord, RootRecord), DaemonError> {
        let (folder, tree, drive) = self.visible(account, |live| {
            (
                live.record.folder.clone(),
                Arc::clone(&live.tree),
                live.record.identity.drive_id().map(str::to_owned),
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
        let silent = self.reach(account, typed, true).await?;
        let _turn = self.shared.setups.lock().await;
        let (has_folder, may_go_on) = self.visible(account, |live| {
            let bound = live
                .record
                .folder
                .as_ref()
                .is_some_and(|folder| folder.state != FolderState::Again);
            (
                live.record.folder.is_some(),
                bound && live.record.replaced_by.is_none(),
            )
        })?;
        if !has_folder {
            return Err(no_folder());
        }
        let around = self.around(account, true, &silent).await?;
        let sync = self.handles(account)?;
        let _still = self.hold_or_leave(account, &sync, &silent).await?;
        let (_, record) = self.known_root(account).await?;
        let (looked, same) = blocking(move || {
            let looked = around.look(&path);
            let same = looked
                .1
                .as_ref()
                .filter(|_| may_go_on)
                .and_then(|(token, _)| SyncRoot::open(token.path(), record).ok());
            (looked, same)
        })
        .await?;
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
            Ok::<_, DaemonError>(
                folder.state != FolderState::Again && live.record.replaced_by.is_none(),
            )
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
        let (folder, record) = self.known_root(account).await?;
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
            let drive = live.record.replaced_by.clone().ok_or_else(|| {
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
        let (folder, record) = self.known_root(account).await?;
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
            if let Some(live) = state.live_mut(account) {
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
            state.accounts = vec![Live::new(record(1)), Live::new(record(2))];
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

        assert_busy(&running.finish_setup(&me, &two, &first, Vec::new()).await);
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
            .update(&one, |live| live.record.replaced_by = Some(new));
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
        let done = patient(async || running.finish_setup(&me, &two, &first, Vec::new()).await);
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
        assert_busy(&running.finish_setup(&me, &two, &token, Vec::new()).await);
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
        assert_busy(&running.finish_setup(&me, &two, &other, Vec::new()).await);
        disks.pretend(|says| says.tops = tops);
        let done = patient(async || running.finish_setup(&me, &two, &other, Vec::new()).await);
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
                .update(&id, |live| live.record.replaced_by = new);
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
            .visible(&id, |live| {
                live.record.identity.drive_id().map(str::to_owned)
            })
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
            (Word::Confirmed(Vec::new()), None),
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
        let word = Word::Confirmed(vec!["PIC".to_owned()]);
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
}
