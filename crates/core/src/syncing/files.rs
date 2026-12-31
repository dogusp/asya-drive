//! The calls about files on demand (DESIGN §20): how an account's files are kept, what of them is here, what is
//! always kept, and freeing space.
//!
//! A call writes down what the user wants, in the account file (how all files are kept) or in the state database (a
//! [`Wish`] about some of them), and nothing else. The account's host and its engine carry it out, so what was wanted
//! outlives a restart, and every file is changed by the one that knows the rules for it (ARCHITECTURE §7).
//!
//! Paths come from outside and are only ever compared name by name with what was synced. None is opened. A path that is
//! not in a sync folder is refused, also one of a folder above it: nothing means "everything below it" but the sync
//! folder itself, or the slash alone for the whole drive.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, UNIX_EPOCH},
};

use asya_drive_engine::State;
use asya_drive_ipc::{
    DaemonError, Event, NamedFiles,
    types::{
        ActivityKind, AlwaysKept, AlwaysKeptPage, ChangeFilesAnswer, ChangeFilesResult,
        FilesAnswer, FilesHere, FilesMode, FilesResult, FilesWait, FolderCheckResult, FreedUp,
        FreedUpResult, LeavingWait, PathRefusal, PathsAre, RefusedPath, StayedFile, StayedReason,
        TOLD_MAX, TellBy, WhenOpened, WhenOpenedResult,
    },
};
use asya_drive_log::chain;
use asya_drive_state::{DriveId, ItemId, LocalState, Timestamp, Wish};
use tokio::sync::watch;
use tracing::{debug, info, warn};
use zbus::names::OwnedUniqueName;

use super::{
    AccountSync, activity, disk,
    record::{FolderRecord, Step},
    setup::{blocking, no_folder, still_at_work},
    shelf,
};
use crate::{
    Running, new_operation_id,
    pending::{self, Change, NotMade, Subject},
    shared::{Entry, Shared},
    tree::{
        AccountTree, TreeError,
        stored::{Contents, FileHere, Named, Synced},
    },
    unknown_account,
};

/// How often it is looked at how far a freeing is.
const LOOK: Duration = Duration::from_millis(300);

/// How often in a row the state database may not answer before a freeing is given up.
const TRIES: u32 = 100;

/// How many freeings of an account are remembered, for the question how they ended.
const REMEMBERED: usize = 32;

/// How a call from a file manager ended, when not all of it could be done (DESIGN §20.12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct News {
    /// Another number is another call.
    pub(crate) number: u64,
    /// When, seconds since 1970.
    pub(crate) at: i64,
    pub(crate) what: Told,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Told {
    /// This many bytes were freed, and this many files stayed.
    Stayed { bytes: u64, files: u64 },
    /// The drive could not be asked whether it has the files, so nothing was freed, and what keeps it from that.
    Unreachable(Option<FilesWait>),
    /// The disk has no room for what was to be downloaded.
    NoRoom {
        needed: Option<u64>,
        free: Option<u64>,
    },
    /// The download begins once this is over.
    Later(Option<FilesWait>),
    /// It could not be done.
    Failed(String),
}

/// The freeings of an account that wait, are under way, or ended.
#[derive(Debug, Default)]
pub(crate) struct Freeings(Mutex<VecDeque<Remembered>>);

#[derive(Debug)]
struct Remembered {
    id: String,
    caller: OwnedUniqueName,
    is: watch::Receiver<FreedUp>,
}

impl Freeings {
    fn remember(&self, id: String, caller: OwnedUniqueName, is: watch::Receiver<FreedUp>) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.push_back(Remembered { id, caller, is });
        while all.len() > REMEMBERED {
            // One that has ended goes first.
            let ended = |one: &Remembered| {
                let is = one.is.borrow().result;
                !matches!(is, FreedUpResult::Waiting | FreedUpResult::UnderWay)
            };
            let oldest = all.iter().position(ended).unwrap_or(0);
            all.remove(oldest);
        }
    }

    fn of(&self, id: &str, caller: &OwnedUniqueName) -> Option<FreedUp> {
        let all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let one = all
            .iter()
            .find(|one| one.id == id && one.caller == *caller)?;
        Some(one.is.borrow().clone())
    }
}

/// A freeing, for whoever does it. Dropped before it begins it was taken back.
#[derive(Debug)]
struct Freeing(watch::Sender<FreedUp>);

impl Freeing {
    fn new() -> (Self, watch::Receiver<FreedUp>) {
        let (sender, receiver) = watch::channel(FreedUp::new(FreedUpResult::Waiting));
        (Self(sender), receiver)
    }

    fn is(&self, freed: FreedUp) {
        self.0.send_replace(freed);
    }
}

impl Drop for Freeing {
    fn drop(&mut self) {
        self.0.send_if_modified(|freed| {
            let end = match freed.result {
                FreedUpResult::Waiting => FreedUpResult::Cancelled,
                // The daemon ends in the middle of it. The wish is written down, and it goes on at the next start.
                FreedUpResult::UnderWay => FreedUpResult::Unreachable,
                _ => return false,
            };
            freed.result = end;
            true
        });
    }
}

/// The paths of a call that are in one account's folder.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct InAccount {
    /// Each with its place in the call and its names from the sync folder on.
    paths: Vec<(u32, Vec<OsString>)>,
}

/// The paths of a call, by account.
#[derive(Debug, Default, PartialEq, Eq)]
struct Sorted {
    of: BTreeMap<String, InAccount>,
    outside: Vec<RefusedPath>,
}

/// The names of `path` from the folder `root` on; `None` when it is not in it. Compared name by name, never as text.
fn below(root: &Path, path: &Path) -> Option<Vec<OsString>> {
    let rest = path.strip_prefix(root).ok()?;
    let names = rest.components().map(|part| match part {
        Component::Normal(name) => Some(name.to_owned()),
        // A path that goes up was refused already, and leads nowhere here.
        _ => None,
    });
    names.collect()
}

/// A path as it came over the bus. `None` when it is no path of this system.
#[cfg_attr(
    unix,
    expect(
        clippy::unnecessary_wraps,
        reason = "elsewhere not everything is a path"
    )
)]
fn local_path(path: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;

        Some(PathBuf::from(std::ffi::OsStr::from_bytes(path)))
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(path).ok().map(PathBuf::from)
    }
}

/// `path` with the links above it followed, but not itself: another name of a sync folder leads into it. **This
/// blocks.** `known` has the folders that were looked at already.
fn resolved(path: &Path, known: &mut HashMap<PathBuf, Option<PathBuf>>) -> Option<PathBuf> {
    let (parent, name) = (path.parent()?, path.file_name()?);
    let parent = known
        .entry(parent.to_owned())
        .or_insert_with(|| asya_drive_local::real_path(parent).ok());
    parent.as_ref().map(|parent| parent.join(name))
}

fn refusal(index: u32, reason: PathRefusal) -> RefusedPath {
    RefusedPath {
        index,
        reason,
        covered_by: None,
    }
}

/// Finds the folder among `roots` each of the full paths `paths` is in. **This blocks.**
fn sort(roots: &[(String, PathBuf)], paths: &[Vec<u8>]) -> Sorted {
    let mut sorted = Sorted::default();
    let mut known = HashMap::new();
    let find = |path: &Path| {
        let mut roots = roots.iter();
        roots.find_map(|(account, root)| Some((account.clone(), below(root, path)?)))
    };
    for (index, path) in (0_u32..).zip(paths) {
        let path = local_path(path);
        let found = path
            .as_deref()
            .and_then(|path| find(path).or_else(|| find(&resolved(path, &mut known)?)));
        match found {
            Some((account, names)) => {
                sorted
                    .of
                    .entry(account)
                    .or_default()
                    .paths
                    .push((index, names));
            }
            None => sorted.outside.push(refusal(index, PathRefusal::Outside)),
        }
    }
    sorted
}

/// The names of the drive's path `path`, which begins with a slash; none for the slash alone.
fn on_the_drive(path: &[u8]) -> Vec<OsString> {
    let text = String::from_utf8_lossy(path);
    let names = text.split('/').filter(|name| !name.is_empty());
    names.map(OsString::from).collect()
}

/// What a call names in one account's folder.
#[derive(Debug, Default)]
struct Chosen {
    /// Each with its place in the call and its path in the sync folder.
    taken: Vec<(u32, String, Synced)>,
    refused: Vec<RefusedPath>,
}

impl Chosen {
    fn ids(&self) -> Vec<ItemId> {
        let ids: BTreeSet<&ItemId> = self.taken.iter().map(|(_, _, synced)| &synced.id).collect();
        ids.into_iter().cloned().collect()
    }

    /// Bytes that would be downloaded for it; what is named twice, as with a folder above it, counts once. `None`
    /// when a size is not known. It goes by what was written down: see [`still_missing`].
    fn missing_bytes(&self) -> Option<u64> {
        let mut paths: Vec<_> = (self.taken.iter())
            .map(|(_, path, synced)| (Path::new(path), &synced.amount))
            .collect();
        paths.sort_unstable_by_key(|(path, _)| *path);
        let mut last: Option<&Path> = None;
        let mut bytes = 0_u64;
        for (path, amount) in paths {
            if last.is_some_and(|last| path.starts_with(last)) {
                continue;
            }
            last = Some(path);
            bytes = bytes.saturating_add(amount.online_bytes()?);
        }
        Some(bytes)
    }

    /// Takes out what `refuse` gives a reason for.
    fn refuse(&mut self, refuse: impl Fn(&Synced) -> Option<(PathRefusal, Option<&Path>)>) {
        let taken = std::mem::take(&mut self.taken);
        for (index, path, synced) in taken {
            match refuse(&synced) {
                Some((reason, by)) => self.refused.push(RefusedPath {
                    index,
                    reason,
                    covered_by: by.map(|by| by.to_string_lossy().into_owned()),
                }),
                None => self.taken.push((index, path, synced)),
            }
        }
    }
}

/// The answer of the paths `refused`, with `result` for the others.
fn answer(result: FilesResult, mut refused: Vec<RefusedPath>) -> FilesAnswer {
    refused.sort_unstable_by_key(|path| path.index);
    let count = u64::try_from(refused.len()).unwrap_or(u64::MAX);
    refused.truncate(TOLD_MAX);
    FilesAnswer {
        refused,
        refused_count: count,
        ..FilesAnswer::new(result)
    }
}

/// One answer for the accounts of a call: what could not be done is said rather than what could.
fn joined(answers: Vec<FilesAnswer>, outside: Vec<RefusedPath>) -> FilesAnswer {
    let rank = |result: FilesResult| match result {
        FilesResult::NoSpace => 4,
        FilesResult::Later => 3,
        FilesResult::Waiting | FilesResult::Taken => 2,
        FilesResult::Ok => 1,
        FilesResult::EverythingHere | FilesResult::Refused | FilesResult::Unknown => 0,
    };
    let mut refused = outside;
    let mut best: Option<FilesAnswer> = None;
    let mut count = 0_u64;
    for mut one in answers {
        // More than are named.
        count += one
            .refused_count
            .saturating_sub(u64::try_from(one.refused.len()).unwrap_or(0));
        refused.append(&mut one.refused);
        best = Some(match best {
            Some(best) if rank(best.result) >= rank(one.result) => best,
            _ => one,
        });
    }
    let best = best.unwrap_or_else(|| FilesAnswer::new(FilesResult::Refused));
    let all = answer(best.result, refused);
    FilesAnswer {
        refused_count: all.refused_count + count,
        refused: all.refused,
        ..best
    }
}

/// What keeps files that are to come from coming.
fn waits_for(live: &Entry<'_>) -> Option<FilesWait> {
    let view = live.synced.view.as_ref().filter(|_| live.synced.running);
    match live.syncing_waits_for() {
        Some(LeavingWait::SignedOut) => Some(FilesWait::SignedOut),
        Some(LeavingWait::Paused) => Some(FilesWait::Paused),
        Some(LeavingWait::Offline) => Some(FilesWait::Offline),
        _ => view
            .is_some_and(|view| view.state == State::DiskFull)
            .then_some(FilesWait::Space),
    }
}

/// Why the drive cannot be asked now whether it has a file, or nobody would do anything with the answer; `Err` when
/// it is the user who has to do something first.
fn stands_still(live: &Entry<'_>) -> Result<bool, String> {
    if live.synced.stop().is_some() {
        return Err(
            "syncing stopped to keep your files safe, and waits for your answer".to_owned(),
        );
    }
    if live.synced.has_folder_problem() || live.synced.away.is_some() {
        return Err("the folder cannot be used now".to_owned());
    }
    let folder = live.record.folder.as_ref();
    let is_stored = folder.is_some_and(FolderRecord::is_stored);
    let may_run = live.wish().may_run && is_stored;
    Ok(!may_run || waits_for(live).is_some() || live.synced.waiting.is_some())
}

/// What the calls need of an account.
#[derive(Clone)]
struct Of {
    tree: Arc<AccountTree>,
    sync: Arc<AccountSync>,
    drive: DriveId,
    /// Files download when they are opened, or will.
    when_opened: bool,
    files: PathBuf,
    /// The name of the sync folder.
    name: String,
}

/// The files with a content here that `ids` name, themselves or by a folder; with none all there are.
///
/// One that a program opened a moment ago is among them, though the engine did not write that down yet: else its space
/// would be said to be free, and nothing would be done.
async fn files_now(of: &Of, ids: Vec<ItemId>) -> Result<Vec<FileHere>, DaemonError> {
    let files = of.tree.files_here(of.drive.clone(), ids).await;
    let (mut files, root) = (files.map_err(TreeError::reply)?, of.files.clone());
    if files.iter().any(|file| file.is_online) {
        files = blocking(move || {
            let here = files.into_iter().filter_map(|file| {
                if file.is_online {
                    came_down(&root, file)
                } else {
                    Some(file)
                }
            });
            here.collect()
        })
        .await?;
    }
    Ok(files)
}

/// Bytes that are to be downloaded for what `ids` name; `None` when a size is not known.
///
/// The database has a file that just came, for a program or for its own sake, as online only until the engine writes that
/// down in its next cycle, and an account that is paused has no engine: such a file would be said to come once more.
async fn still_missing(of: &Of, ids: Vec<ItemId>) -> Result<Option<u64>, DaemonError> {
    let files = of.tree.files_here(of.drive.clone(), ids).await;
    let (files, root) = (files.map_err(TreeError::reply)?, of.files.clone());
    blocking(move || missing_of(&root, files)).await
}

/// The bytes on the drive of those of `files` whose content is not in `root`. **This blocks.**
fn missing_of(root: &Path, files: Vec<FileHere>) -> Option<u64> {
    let mut online = files.into_iter().filter(|file| file.is_online);
    online.try_fold(0_u64, |bytes, file| {
        let size = file.size;
        if came_down(root, file).is_some() {
            return Some(bytes);
        }
        Some(bytes.saturating_add(size?))
    })
}

/// `file`, which the database has as online only, as the disk has it when its content is here. **This blocks.**
fn came_down(root: &Path, mut file: FileHere) -> Option<FileHere> {
    let found = fs::symlink_metadata(root.join(&file.path)).ok()?;
    #[cfg(windows)]
    // It shows its size.
    let is_here = !asya_drive_cloud_files::is_recalled(&found);
    // Where Asya Drive keeps the files, one without its content is empty.
    #[cfg(not(windows))]
    let is_here = true;
    if !found.is_file() || found.len() == 0 || !is_here {
        return None;
    }
    let (sec, nsec) = modified(&found)?;
    file.bytes = found.len();
    file.was.size = found.len();
    file.was.mtime = Timestamp { sec, nsec };
    // It just came from there.
    file.is_same = Some(true);
    Some(file)
}

/// When a file was changed: seconds since 1970, and nanoseconds.
fn modified(found: &fs::Metadata) -> Option<(i64, u32)> {
    let time = found.modified().ok()?;
    Some(match time.duration_since(UNIX_EPOCH) {
        Ok(after) => (i64::try_from(after.as_secs()).ok()?, after.subsec_nanos()),
        Err(before) => {
            let before = before.duration();
            let seconds = -i64::try_from(before.as_secs()).ok()?;
            match before.subsec_nanos() {
                0 => (seconds, 0),
                nanos => (seconds - 1, 1_000_000_000 - nanos),
            }
        }
    })
}

/// Whether the file at `path` is as it was when it was synced. **This blocks.**
fn is_as_synced(path: &Path, was: &LocalState) -> bool {
    fs::symlink_metadata(path).is_ok_and(|found| {
        found.is_file()
            && found.len() == was.size
            && modified(&found) == Some((was.mtime.sec, was.mtime.nsec))
    })
}

/// What became of the files `files` in the folder `root`: `now` says which are online only. **This blocks.**
fn freed(
    root: &Path,
    files: &[FileHere],
    now: &HashMap<ItemId, bool>,
    result: FreedUpResult,
) -> FreedUp {
    let mut freed = FreedUp::new(result);
    for file in files {
        let is_online = now.get(&file.id).copied();
        if is_online == Some(true) {
            freed.freed_bytes = freed.freed_bytes.saturating_add(file.bytes);
            continue;
        }
        freed.stayed += 1;
        if freed.files.len() == TOLD_MAX {
            continue;
        }
        let reason = if file.is_kept {
            StayedReason::AlwaysKept
        } else if is_online.is_none() {
            StayedReason::NotSynced
        } else if !is_as_synced(&root.join(&file.path), &file.was) {
            StayedReason::NotUploaded
        } else if file.is_same.is_none() || result != FreedUpResult::Done {
            StayedReason::NotProven
        } else if file.is_same == Some(false) {
            StayedReason::Different
        } else {
            StayedReason::Open
        };
        freed.files.push(StayedFile {
            path: file.path.to_string_lossy().into_owned(),
            reason,
        });
    }
    freed
}

impl Running {
    fn of(&self, account: &str) -> Result<Of, DaemonError> {
        let found = self.visible(account, |live| {
            let folder = live.record.folder.as_ref()?;
            Some((
                Arc::clone(&live.tree),
                Arc::clone(&live.sync),
                live.drive_id().map(str::to_owned),
                folder.when_opened,
                folder.files().to_owned(),
                activity::parts(folder.folder()).1,
            ))
        })?;
        let (tree, sync, drive, when_opened, files, name) = found.ok_or_else(no_folder)?;
        let drive = drive.and_then(|drive| DriveId::new(&drive).ok());
        Ok(Of {
            tree,
            sync,
            drive: drive.ok_or_else(|| TreeError::NotReady.reply())?,
            when_opened,
            files,
            name,
        })
    }

    pub(crate) async fn files_here(&self, account: &str) -> Result<FilesHere, DaemonError> {
        let of = self.of(account)?;
        let found = self.visible(account, |live| {
            let folder = live.record.folder.as_ref()?;
            let is_done = live.synced.view.as_ref().filter(|_| live.synced.running);
            Some((
                folder.clone(),
                waits_for(live),
                is_done.is_some_and(|view| view.state == State::UpToDate),
            ))
        })?;
        let (folder, waits, is_done) = found.ok_or_else(no_folder)?;
        let has_means = self.shared.env.machine.on_demand.means().is_some();
        let step = folder.storage.as_ref().map(|storage| storage.step);
        let (files, changing_to) = match (step, folder.when_opened) {
            (Some(Step::There | Step::Back), true) => (FilesMode::WhenOpened, None),
            (Some(Step::There | Step::Back), false) => {
                (FilesMode::WhenOpened, Some(FilesMode::Everything))
            }
            (None | Some(Step::Into | Step::Leave), true) if has_means => {
                (FilesMode::Everything, Some(FilesMode::WhenOpened))
            }
            _ => (FilesMode::Everything, None),
        };
        let possible = if files == FilesMode::WhenOpened {
            WhenOpened::new(WhenOpenedResult::Possible)
        } else {
            self.possible(Arc::clone(&of.sync), folder.folder().to_owned())
                .await?
        };
        let mut here = FilesHere::new(files, possible);
        if self.needs_a_place(&folder) {
            // An ordinary folder needs a place of its own then, which the user has to be shown.
            here.when_opened.folder_by_system = Some(true);
        }
        here.changing_to = changing_to;
        // Without the database nobody knows; the rest is told all the same.
        let contents = match of.tree.contents(of.drive).await {
            Ok(contents) => contents,
            Err(error) => {
                debug!(account = %account, error = %chain(&error), "what of an account's files is here is not known now");
                None
            }
        };
        if let Some(Contents { all, .. }) = contents {
            here.here_bytes = Some(all.here);
            here.online_bytes = all.online_bytes();
            here.online_files = Some(all.online_files);
            here.freeable_bytes = (files == FilesMode::WhenOpened).then_some(all.freeable);
            if changing_to == Some(FilesMode::Everything) {
                here.left_bytes = all.online_bytes();
                here.waits_for = waits.filter(|_| all.online_files > 0);
                here.remaining_files = Some(all.online_files).filter(|left| is_done && *left > 0);
            }
        }
        here.free_bytes = self.free_bytes(of.files).await;
        Ok(here)
    }

    /// Whether files in `folder` can download when they are opened. A program that has something in it open is no
    /// reason yet: it is asked for once the user wants it.
    async fn possible(
        &self,
        sync: Arc<AccountSync>,
        folder: PathBuf,
    ) -> Result<WhenOpened, DaemonError> {
        let shared = Arc::clone(&self.shared);
        let look = move || sync.shelf.possible(&folder, &shared.env.machine.on_demand);
        let possible = blocking(look).await?;
        Ok(match possible.result {
            WhenOpenedResult::FolderInUse => WhenOpened::new(WhenOpenedResult::Possible),
            _ => possible,
        })
    }

    async fn free_bytes(&self, files: PathBuf) -> Option<u64> {
        let of = files.clone();
        let room = self.in_folder(files, move || disk::Room::of(&of)).await;
        room.ok().flatten().map(|room| room.free)
    }

    pub(crate) async fn change_files(
        &self,
        account: &str,
        files: FilesMode,
        free_up: bool,
    ) -> Result<ChangeFilesAnswer, DaemonError> {
        // No setup exchanges the folder's record meanwhile.
        let _turn = self.shared.setups.lock().await;
        self.change_files_to(account, files, free_up, None).await
    }

    /// Has every file of `account` kept on this computer, in an ordinary folder at `path`, the place that
    /// [`place_for_files`](Self::place_for_files) said. If it is not free any more, nothing changes, and the answer has the
    /// one that is now. `Busy` once the files are on their way to another place.
    pub(crate) async fn keep_everything_in(
        &self,
        account: &str,
        path: String,
    ) -> Result<ChangeFilesAnswer, DaemonError> {
        let Some(within) = Path::new(&path).parent().and_then(Path::to_str) else {
            return Err(DaemonError::InvalidArgument(
                "that is no place for a folder".to_owned(),
            ));
        };
        let silent = self.reach_place(account, within).await?;
        // From here on nobody else gets the place that is found to be free.
        let _turn = self.shared.setups.lock().await;
        let folder = self.visible(account, |live| live.record.folder.clone())?;
        let folder = folder.ok_or_else(no_folder)?;
        // Said twice, or done by now.
        let is_there = folder.storage.is_none() && folder.path == path;
        if !folder.when_opened && (is_there || folder.goes_to.as_ref() == Some(&path)) {
            return Ok(ChangeFilesAnswer::new(ChangeFilesResult::Ok));
        }
        if folder.is_going_out() {
            return Err(still_at_work());
        }
        let place = self.place_beside(account, within, &silent).await?;
        if place.result != FolderCheckResult::New || place.path.as_ref() != Some(&path) {
            return Ok(ChangeFilesAnswer {
                place: Some(place),
                ..ChangeFilesAnswer::new(ChangeFilesResult::PlaceRefused)
            });
        }
        self.change_files_to(account, FilesMode::Everything, false, Some(path))
            .await
    }

    /// [`change_files`](Self::change_files), with the place an ordinary folder is to have. The caller has the setups' turn.
    async fn change_files_to(
        &self,
        account: &str,
        files: FilesMode,
        free_up: bool,
        goes_to: Option<String>,
    ) -> Result<ChangeFilesAnswer, DaemonError> {
        let folder = self.visible(account, |live| live.record.folder.clone())?;
        let folder = folder.ok_or_else(no_folder)?;
        let when_opened = match files {
            FilesMode::WhenOpened => true,
            FilesMode::Everything => false,
            FilesMode::Unknown => {
                return Err(DaemonError::InvalidArgument(
                    "not known how the files are to be kept".to_owned(),
                ));
            }
        };
        let is_so = folder.when_opened == when_opened;
        if is_so && !free_up && goes_to.is_none() {
            return Ok(ChangeFilesAnswer::new(ChangeFilesResult::Ok));
        }
        let of = self.of(account)?;
        if is_so && goes_to.is_none() && folder.is_stored() {
            // Nothing but the space is to be freed, and the engine may be running.
            let wished = of.tree.wish(of.drive.clone(), Vec::new(), Wish::Free).await;
            wished.map_err(TreeError::reply)?;
            of.sync.look();
            shelf::changed(&self.shared, account, &of.sync);
            return Ok(ChangeFilesAnswer::new(ChangeFilesResult::Ok));
        }
        // Stopping the other way, whose files are in the storage folder already, needs nothing.
        let refused = if when_opened && folder.storage.is_none() {
            self.not_when_opened_now(folder.folder().to_owned()).await?
        } else if when_opened {
            None
        } else {
            self.no_room_for_all(&of).await?
        };
        if let Some(refused) = refused {
            return Ok(refused);
        }
        // Looked at in one go with the change: the account's host may have begun to move them since.
        let before = self.shared.update(account, |live| {
            let folder = live.record.folder.as_mut()?;
            let is_going_out = folder.is_going_out();
            if is_going_out && goes_to.is_some() && goes_to != folder.goes_to {
                // They may be at the first place already, and only the record says where that is.
                return None;
            }
            let before = (folder.when_opened, folder.free_up, folder.goes_to.clone());
            (folder.when_opened, folder.free_up) = (when_opened, free_up);
            if when_opened && !is_going_out {
                // Whoever has them stay does not want them anywhere else.
                folder.goes_to = None;
            } else if goes_to.is_some() {
                folder.goes_to = goes_to;
            }
            Some(before)
        });
        let before = before
            .ok_or_else(unknown_account)?
            .ok_or_else(still_at_work)?;
        if let Err(error) = self.shared.persist().await {
            self.shared.update(account, |live| {
                if let Some(folder) = &mut live.record.folder {
                    let (when_opened, free_up, goes_to) = before;
                    (folder.when_opened, folder.free_up) = (when_opened, free_up);
                    if !folder.is_going_out() {
                        folder.goes_to = goes_to;
                    }
                }
            });
            self.shared.persist_until_written();
            return Ok(ChangeFilesAnswer {
                details: Some(chain(&error)),
                ..ChangeFilesAnswer::new(ChangeFilesResult::Failed)
            });
        }
        info!(account = %account, when_opened, "how the files of an account are kept changes");
        of.sync.poke();
        shelf::changed(&self.shared, account, &of.sync);
        Ok(ChangeFilesAnswer::new(ChangeFilesResult::Ok))
    }

    /// Why the files in `folder` cannot be made to download when they are opened now, if that is so.
    async fn not_when_opened_now(
        &self,
        folder: PathBuf,
    ) -> Result<Option<ChangeFilesAnswer>, DaemonError> {
        let shared = Arc::clone(&self.shared);
        let possible = blocking(move || shared.env.machine.on_demand.possible(&folder)).await?;
        Ok(match possible.result {
            WhenOpenedResult::Possible => None,
            WhenOpenedResult::FolderInUse => Some(ChangeFilesAnswer {
                programs: possible.programs,
                ..ChangeFilesAnswer::new(ChangeFilesResult::InUse)
            }),
            _ => Some(ChangeFilesAnswer {
                when_opened: Some(possible),
                ..ChangeFilesAnswer::new(ChangeFilesResult::NotPossible)
            }),
        })
    }

    /// The answer when the disk has no room for all files that are online only. What is not known is no reason: the
    /// engine leaves room on the disk in any case.
    async fn no_room_for_all(&self, of: &Of) -> Result<Option<ChangeFilesAnswer>, DaemonError> {
        let contents = of.tree.contents(of.drive.clone()).await;
        let needed = contents
            .ok()
            .flatten()
            .and_then(|contents| contents.all.online_bytes());
        let free = self.free_bytes(of.files.clone()).await;
        Ok(match (needed, free) {
            (Some(needed), Some(free)) if needed > free => Some(ChangeFilesAnswer {
                needed_bytes: Some(needed),
                free_bytes: Some(free),
                ..ChangeFilesAnswer::new(ChangeFilesResult::NoSpace)
            }),
            _ => None,
        })
    }

    pub(crate) async fn list_always_kept(
        &self,
        account: &str,
        after: Option<&str>,
        limit: u32,
    ) -> Result<AlwaysKeptPage, DaemonError> {
        let of = self.of(account)?;
        let waits = self.visible(account, waits_for)?;
        let contents = of.tree.contents(of.drive).await.map_err(TreeError::reply)?;
        let mut kept: Vec<AlwaysKept> = (contents.unwrap_or_default().kept.into_iter())
            .map(|one| {
                let left = one.amount.online_bytes();
                AlwaysKept {
                    path: one.path.to_string_lossy().into_owned(),
                    folder: one.is_folder,
                    bytes: left.map(|left| left.saturating_add(one.amount.here)),
                    left_bytes: left,
                    waits_for: waits.filter(|_| one.amount.online_files > 0),
                    // Nothing on this system frees a file that is always kept.
                    online_only_files: None,
                }
            })
            .filter(|one| after.is_none_or(|after| one.path.as_str() > after))
            .collect();
        kept.sort_unstable_by(|one, other| one.path.cmp(&other.path));
        let limit = usize::try_from(limit).unwrap_or(usize::MAX);
        let more = kept.len() > limit;
        kept.truncate(limit);
        Ok(AlwaysKeptPage { kept, more })
    }

    /// The paths of a call by account, and those that are in none.
    async fn sorted(&self, files: NamedFiles) -> Result<Sorted, DaemonError> {
        let NamedFiles {
            account,
            are,
            paths,
        } = files;
        match (are, account) {
            (PathsAre::Drive, Some(account)) => {
                self.of(&account)?;
                let names = (0_u32..).zip(paths.iter().map(|path| on_the_drive(path)));
                let paths = names.collect();
                Ok(Sorted {
                    of: BTreeMap::from([(account, InAccount { paths })]),
                    outside: Vec::new(),
                })
            }
            (PathsAre::Local, account) => {
                if let Some(account) = &account {
                    self.of(account)?;
                }
                let roots = self.shared.with(|state| {
                    let accounts = state.all().filter(Entry::visible);
                    let wanted = accounts.filter(|live| {
                        account
                            .as_ref()
                            .is_none_or(|account| live.record.id == *account)
                    });
                    let of = |live: Entry<'_>| {
                        let folder = live.folder()?;
                        Some((live.record.id.clone(), folder.folder().to_owned()))
                    };
                    wanted.filter_map(of).collect::<Vec<_>>()
                });
                blocking(move || sort(&roots, &paths)).await
            }
            _ => Err(DaemonError::InvalidArgument(
                "not known what the paths are".to_owned(),
            )),
        }
    }

    /// What the paths `of_account` are.
    async fn chosen(&self, of: &Of, of_account: InAccount) -> Result<Chosen, DaemonError> {
        let mut chosen = Chosen::default();
        let mut wanted = Vec::with_capacity(of_account.paths.len());
        let mut absent = Vec::new();
        for (index, names) in of_account.paths {
            let texts: Option<Vec<String>> = (names.iter())
                .map(|name| name.to_str().map(str::to_owned))
                .collect();
            match texts {
                Some(texts) => wanted.push((index, texts)),
                // The drive takes no such name.
                None => absent.push((index, names.iter().collect::<PathBuf>())),
            }
        }
        let paths = wanted.iter().map(|(_, names)| names.clone()).collect();
        let named = of.tree.named(of.drive.clone(), paths).await;
        for ((index, names), named) in wanted.into_iter().zip(named.map_err(TreeError::reply)?) {
            match named {
                Named::Synced(synced) => chosen.taken.push((index, names.join("/"), *synced)),
                Named::NotSynced => chosen.refused.push(refusal(index, PathRefusal::NotSynced)),
                Named::Nothing => absent.push((index, names.iter().collect())),
            }
        }
        let root = of.files.clone();
        let look = move || {
            let refused = absent.into_iter().map(|(index, path)| {
                // It is in the folder, and does not sync, or not yet.
                let is_there = fs::symlink_metadata(root.join(path)).is_ok();
                let reason = if is_there {
                    PathRefusal::NotSynced
                } else {
                    PathRefusal::NotFound
                };
                refusal(index, reason)
            });
            refused.collect::<Vec<_>>()
        };
        chosen
            .refused
            .extend(self.in_folder(of.files.clone(), look).await?);
        Ok(chosen)
    }

    /// Does `work` with the paths of a call for each account they are in; for only one when the answer names a change
    /// its caller goes on with (`is_followed`). For a call from a file manager the answer
    /// comes first, and what could not be done is told in a notification.
    async fn for_each_account<W, F>(
        &self,
        files: NamedFiles,
        (tell, is_followed): (TellBy, bool),
        work: W,
    ) -> Result<FilesAnswer, DaemonError>
    where
        W: Fn(Running, String, InAccount) -> F + Send + Sync + 'static,
        F: Future<Output = Result<FilesAnswer, DaemonError>> + Send + 'static,
    {
        let Sorted { of, outside } = self.sorted(files).await?;
        if tell == TellBy::Answer {
            if is_followed && of.len() > 1 {
                // The answer has one change to take back or to follow, and another one would go its way unseen.
                return Err(DaemonError::InvalidArgument(
                    "the files are of several accounts or libraries; ask for those of each alone"
                        .to_owned(),
                ));
            }
            let mut answers = Vec::with_capacity(of.len());
            for (account, paths) in of {
                answers.push(work(self.again(), account, paths).await?);
            }
            return Ok(joined(answers, outside));
        }
        if of.is_empty() {
            // There is no account to tell it of: whoever asked has to.
            return Ok(answer(FilesResult::Refused, outside));
        }
        let running = self.again();
        self.shared.spawn(async move {
            for (account, paths) in of {
                let done = work(running.again(), account.clone(), paths).await;
                running.tell_of(&account, done);
            }
        });
        Ok(FilesAnswer::new(FilesResult::Taken))
    }

    fn again(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Tells the user in a notification what of a file manager's call was not done.
    fn tell_of(&self, account: &str, done: Result<FilesAnswer, DaemonError>) {
        let refused = |answer: &FilesAnswer| {
            // What holds already, or comes with its folder, is no failure.
            let first = answer.refused.iter().find(|path| {
                !matches!(
                    path.reason,
                    PathRefusal::CoveredBy | PathRefusal::AlwaysKept
                )
            });
            first.map(|path| match path.reason {
                PathRefusal::NotFound => "It isn't there any more.".to_owned(),
                _ => "It doesn't sync, so it is always on this computer.".to_owned(),
            })
        };
        let waits = self.visible(account, waits_for).ok().flatten();
        let what = match done {
            Ok(answer) => match answer.result {
                FilesResult::NoSpace => Some(Told::NoRoom {
                    needed: answer.bytes,
                    free: answer.free_bytes,
                }),
                FilesResult::Later => Some(Told::Later(waits)),
                FilesResult::EverythingHere => Some(Told::Failed(
                    "Every file in this folder is kept on this computer.".to_owned(),
                )),
                _ => refused(&answer).map(Told::Failed),
            },
            Err(error) => {
                warn!(account = %account, %error, "what a file manager asked for could not be done");
                Some(Told::Failed("Asya Drive's log says why.".to_owned()))
            }
        };
        if let Some(what) = what {
            news(&self.shared, account, what);
        }
    }

    pub(crate) async fn set_always_kept(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        kept: bool,
        grace: u32,
        tell: TellBy,
    ) -> Result<FilesAnswer, DaemonError> {
        self.for_each_account(files, (tell, grace > 0), move |running, account, paths| {
            let caller = caller.clone();
            async move {
                if kept {
                    running.bring(caller, &account, paths, Wish::Keep).await
                } else {
                    running.stop_keeping(caller, &account, paths, grace).await
                }
            }
        })
        .await
    }

    pub(crate) async fn download_now(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        tell: TellBy,
    ) -> Result<FilesAnswer, DaemonError> {
        self.for_each_account(files, (tell, false), move |running, account, paths| {
            let caller = caller.clone();
            async move { running.bring(caller, &account, paths, Wish::Fetch).await }
        })
        .await
    }

    /// Has the files named by `paths` come, to be always here ([`Wish::Keep`]) or once ([`Wish::Fetch`]).
    async fn bring(
        &self,
        caller: OwnedUniqueName,
        account: &str,
        paths: InAccount,
        wish: Wish,
    ) -> Result<FilesAnswer, DaemonError> {
        let of = self.of(account)?;
        if !of.when_opened {
            return Ok(FilesAnswer::new(FilesResult::EverythingHere));
        }
        let mut chosen = self.chosen(&of, paths).await?;
        if wish == Wish::Keep {
            chosen.refuse(|synced| {
                let by = synced.covered_by.as_deref()?;
                Some((PathRefusal::CoveredBy, Some(by)))
            });
        }
        if chosen.taken.is_empty() {
            return Ok(answer(FilesResult::Refused, chosen.refused));
        }
        let bytes = match chosen.missing_bytes() {
            Some(0) => Some(0),
            _ => still_missing(&of, chosen.ids()).await?,
        };
        let free = self.free_bytes(of.files.clone()).await;
        if let (Some(needed), Some(free)) = (bytes, free)
            && needed > free
        {
            return Ok(FilesAnswer {
                bytes,
                free_bytes: Some(free),
                ..answer(FilesResult::NoSpace, chosen.refused)
            });
        }
        let ids = chosen.ids();
        let change = Change {
            caller,
            account: account.to_owned(),
            subject: match wish {
                Wish::Keep => Subject::Keeps(texts(&ids)),
                _ => Subject::Fetches(texts(&ids)),
            },
        };
        // A stop of keeping the same that still waits is taken back with it, and a freeing is over.
        let older = pending::instead(&self.shared, &change);
        let _turn = older.turn().await?;
        let written = of.tree.wish(of.drive.clone(), ids, wish).await;
        written.map_err(TreeError::reply)?;
        older.done();
        of.sync.look();
        if wish == Wish::Keep {
            let kept = chosen.taken.iter().filter(|(_, _, synced)| !synced.is_kept);
            let kept: Vec<&str> = kept
                .map(|(_, path, _)| {
                    if path.is_empty() {
                        &*of.name
                    } else {
                        path.as_str()
                    }
                })
                .collect();
            note_activity(&self.shared, account, ActivityKind::AlwaysKept, &kept);
        }
        shelf::changed(&self.shared, account, &of.sync);
        let waits = self.visible(account, waits_for)?;
        let is_later = waits.is_some() && bytes != Some(0);
        let result = if is_later {
            FilesResult::Later
        } else {
            FilesResult::Ok
        };
        Ok(FilesAnswer {
            bytes,
            ..answer(result, chosen.refused)
        })
    }

    async fn stop_keeping(
        &self,
        caller: OwnedUniqueName,
        account: &str,
        paths: InAccount,
        grace: u32,
    ) -> Result<FilesAnswer, DaemonError> {
        let of = self.of(account)?;
        if !of.when_opened {
            return Ok(FilesAnswer::new(FilesResult::EverythingHere));
        }
        let mut chosen = self.chosen(&of, paths).await?;
        chosen.refuse(|synced| {
            let by = synced.covered_by.as_deref().filter(|_| !synced.is_kept)?;
            Some((PathRefusal::CoveredBy, Some(by)))
        });
        if chosen.taken.is_empty() {
            return Ok(answer(FilesResult::Refused, chosen.refused));
        }
        let ids = chosen.ids();
        let change = Change {
            caller,
            account: account.to_owned(),
            subject: Subject::StopsKeeping(texts(&ids)),
        };
        if grace == 0 {
            let older = pending::instead(&self.shared, &change);
            let _turn = older.turn().await?;
            keep_no_longer(&self.shared, account, &of, ids).await?;
            older.done();
            return Ok(answer(FilesResult::Ok, chosen.refused));
        }
        let (shared, id) = (Arc::clone(&self.shared), account.to_owned());
        let make = Box::pin(async move {
            let done = keep_no_longer(&shared, &id, &of, ids).await;
            done.map_err(NotMade::from)
        });
        let grace = Duration::from_secs(grace.into());
        let change = pending::start(&self.shared, change, grace, make)?;
        Ok(FilesAnswer {
            change: Some(change),
            ..answer(FilesResult::Waiting, chosen.refused)
        })
    }

    pub(crate) async fn free_up_space(
        &self,
        caller: OwnedUniqueName,
        files: NamedFiles,
        grace: u32,
        tell: TellBy,
    ) -> Result<FilesAnswer, DaemonError> {
        if files.paths.is_empty() {
            let account = files.account.ok_or_else(|| {
                DaemonError::InvalidArgument("say the account, or name files".to_owned())
            })?;
            return self
                .free(caller, &account, None, grace)
                .await
                .map(|(answer, _)| answer);
        }
        self.for_each_account(files, (tell, true), move |running, account, paths| {
            let caller = caller.clone();
            async move {
                let (answer, end) = running.free(caller, &account, Some(paths), grace).await?;
                if tell == TellBy::Notification
                    && let Some(end) = end
                {
                    running.tell_when_freed(account, end);
                }
                Ok(answer)
            }
        })
        .await
    }

    /// Tells the user in a notification what stayed of a freeing.
    fn tell_when_freed(&self, account: String, mut end: watch::Receiver<FreedUp>) {
        let shared = Arc::clone(&self.shared);
        self.shared.spawn(async move {
            let is_over = |freed: &FreedUp| {
                !matches!(
                    freed.result,
                    FreedUpResult::Waiting | FreedUpResult::UnderWay
                )
            };
            let over = async { end.wait_for(is_over).await.map(|freed| freed.clone()) };
            let freed = tokio::select! {
                freed = over => freed,
                () = shared.stop.cancelled() => return,
            };
            let Ok(freed) = freed else {
                return;
            };
            let what = match freed.result {
                FreedUpResult::Unreachable if freed.freed_bytes == 0 => {
                    let waits =
                        shared.with(|state| state.live(&account).as_ref().and_then(waits_for));
                    Told::Unreachable(waits)
                }
                FreedUpResult::Done | FreedUpResult::Unreachable if freed.stayed > 0 => {
                    Told::Stayed {
                        bytes: freed.freed_bytes,
                        files: freed.stayed,
                    }
                }
                FreedUpResult::Failed => {
                    Told::Failed("Syncing has stopped. Open Asya Drive to see why.".to_owned())
                }
                _ => return,
            };
            news(&shared, &account, what);
        });
    }

    /// Frees what `paths` name, or with none everything that is not always kept, once `grace` is over. With what says
    /// how it ends.
    async fn free(
        &self,
        caller: OwnedUniqueName,
        account: &str,
        paths: Option<InAccount>,
        grace: u32,
    ) -> Result<(FilesAnswer, Option<watch::Receiver<FreedUp>>), DaemonError> {
        let of = self.of(account)?;
        if !of.when_opened {
            return Ok((FilesAnswer::new(FilesResult::EverythingHere), None));
        }
        let mut chosen = Chosen::default();
        if let Some(paths) = paths {
            chosen = self.chosen(&of, paths).await?;
            chosen.refuse(|synced| {
                if synced.is_kept {
                    return Some((PathRefusal::AlwaysKept, None));
                }
                let by = synced.covered_by.as_deref()?;
                Some((PathRefusal::CoveredBy, Some(by)))
            });
            if chosen.taken.is_empty() {
                return Ok((answer(FilesResult::Refused, chosen.refused), None));
            }
        }
        // None: everything.
        let ids = chosen.ids();
        let files = files_now(&of, ids.clone()).await?.into_iter();
        let bytes = files
            .filter(|file| !file.is_kept && file.is_same == Some(true))
            .fold(0_u64, |sum, file| sum.saturating_add(file.bytes));
        let change = Change {
            caller: caller.clone(),
            account: account.to_owned(),
            subject: Subject::Frees(texts(&ids)),
        };
        let (freeing, end) = Freeing::new();
        let sync = Arc::clone(&of.sync);
        let (id, result) = if grace == 0 {
            let id = new_operation_id()?;
            let older = pending::instead(&self.shared, &change);
            let _turn = older.turn().await?;
            begin_freeing(&self.shared, account, of, ids, freeing).await?;
            older.done();
            (id, FilesResult::Ok)
        } else {
            let (shared, account) = (Arc::clone(&self.shared), account.to_owned());
            let make = Box::pin(async move {
                let begun = begin_freeing(&shared, &account, of, ids, freeing).await;
                begun.map_err(NotMade::from)
            });
            let grace = Duration::from_secs(grace.into());
            let id = pending::start(&self.shared, change, grace, make)?;
            (id, FilesResult::Waiting)
        };
        sync.freeings.remember(id.clone(), caller, end.clone());
        let answer = FilesAnswer {
            change: Some(id),
            bytes: Some(bytes),
            ..answer(result, chosen.refused)
        };
        Ok((answer, Some(end)))
    }

    pub(crate) fn freed_up(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        change: &str,
    ) -> Result<FreedUp, DaemonError> {
        let freed = self.visible(account, |live| live.sync.freeings.of(change, caller))?;
        freed
            .ok_or_else(|| DaemonError::UnknownChange("no freeing of space has this id".to_owned()))
    }

    pub(crate) fn stop_fetch(&self, account: &str, fetch: u64) -> Result<(), DaemonError> {
        let sync = self.visible(account, |live| Arc::clone(&live.sync))?;
        sync.shelf.stop_fetch(fetch);
        self.shared
            .emit(Event::SyncProgressChanged(account.to_owned()));
        Ok(())
    }
}

fn texts(ids: &[ItemId]) -> BTreeSet<String> {
    ids.iter().map(|id| id.as_str().to_owned()).collect()
}

/// Shows a notification for `account`.
pub(super) fn news(shared: &Shared, account: &str, what: Told) {
    shared.update(account, |live| {
        let number = live.synced.news.as_ref().map_or(0, |news| news.number) + 1;
        live.synced.news = Some(News {
            number,
            at: crate::unix_now(),
            what,
        });
    });
    shared.life.changed();
}

/// Writes what was done with the files at `paths` into the account's activity.
fn note_activity(shared: &Shared, account: &str, kind: ActivityKind, paths: &[&str]) {
    if paths.is_empty() {
        return;
    }
    shared.update(account, |live| {
        live.synced.log.note(kind, paths, crate::unix_now());
    });
    shared.emit(Event::ActivityChanged(account.to_owned()));
}

/// Gives back the space of the files at `paths` in the folder of `account`: the user said so in the system's own file
/// manager, which has given up its copies already. What is always kept stays, and what cannot be freed now is freed once
/// the drive has it.
#[cfg(target_os = "macos")]
pub(super) async fn freed_by_the_system(shared: &Arc<Shared>, account: &str, paths: Vec<PathBuf>) {
    let of = shared.with(|state| {
        let live = state.live(account)?;
        let drive = live.drive_id()?;
        Some((
            Arc::clone(&live.tree),
            Arc::clone(&live.sync),
            DriveId::new(drive).ok()?,
        ))
    });
    let Some((tree, sync, drive)) = of else {
        return;
    };
    let names = paths.iter().filter_map(|path| {
        let parts = path.iter().map(|part| part.to_str().map(str::to_owned));
        parts.collect::<Option<Vec<_>>>()
    });
    let freed = async {
        let found = tree.named(drive.clone(), names.collect()).await?;
        let ids = freeable(found);
        // None would be everything.
        if ids.is_empty() {
            return Ok(false);
        }
        tree.wish(drive, ids, Wish::Free).await?;
        Ok::<_, TreeError>(true)
    };
    match freed.await {
        Ok(true) => {
            sync.look();
            shelf::changed(shared, account, &sync);
        }
        Ok(false) => {}
        Err(error) => {
            warn!(account = %account, error = %chain(&error), "files that the user removed the download of keep their space");
        }
    }
}

/// What of `named` is freed by a word about it: not what is always kept.
#[cfg(any(target_os = "macos", test))]
fn freeable(named: Vec<Named>) -> Vec<ItemId> {
    let synced = named.into_iter().filter_map(|named| match named {
        Named::Synced(synced) if !synced.is_kept && synced.covered_by.is_none() => Some(synced.id),
        _ => None,
    });
    synced.collect()
}

async fn keep_no_longer(
    shared: &Arc<Shared>,
    account: &str,
    of: &Of,
    ids: Vec<ItemId>,
) -> Result<(), DaemonError> {
    let ended = of.tree.end_wish(of.drive.clone(), ids, Wish::Keep).await;
    ended.map_err(TreeError::reply)?;
    of.sync.look();
    shelf::changed(shared, account, &of.sync);
    Ok(())
}

/// Has the engine free `ids`, or everything for none, and follows it in a task of its own. The caller has the turn of
/// the account's changes.
async fn begin_freeing(
    shared: &Arc<Shared>,
    account: &str,
    of: Of,
    ids: Vec<ItemId>,
    freeing: Freeing,
) -> Result<(), DaemonError> {
    let still = shared.with(|state| state.live(account).as_ref().map(stands_still));
    match still {
        None => return Err(crate::unknown_account()),
        Some(Err(details)) => {
            freeing.is(FreedUp {
                details: Some(details),
                ..FreedUp::new(FreedUpResult::Failed)
            });
            return Ok(());
        }
        Some(Ok(true)) => {
            // Nothing is written down: it would free space at a time nobody expects it.
            freeing.is(FreedUp::new(FreedUpResult::Unreachable));
            return Ok(());
        }
        Some(Ok(false)) => {}
    }
    let mut files = files_now(&of, ids.clone()).await?;
    if ids.is_empty() {
        // It was said that these stay.
        files.retain(|file| !file.is_kept);
    }
    if files.iter().all(|file| file.is_kept) {
        let count = u64::try_from(files.len()).unwrap_or(u64::MAX);
        let mut done = FreedUp::new(FreedUpResult::Done);
        done.stayed = count;
        done.files = (files.iter().take(TOLD_MAX))
            .map(|file| StayedFile {
                path: file.path.to_string_lossy().into_owned(),
                reason: StayedReason::AlwaysKept,
            })
            .collect();
        freeing.is(done);
        return Ok(());
    }
    let wished = of.tree.wish(of.drive.clone(), ids, Wish::Free).await;
    let ids = wished.map_err(TreeError::reply)?;
    freeing.is(FreedUp::new(FreedUpResult::UnderWay));
    of.sync.look();
    let (shared, account) = (Arc::clone(shared), account.to_owned());
    let task = Arc::clone(&shared);
    task.spawn(async move { follow_freeing(&shared, &account, &of, ids, &files, &freeing).await });
    Ok(())
}

/// Waits until the engine has done what it can for the wish to free `ids`, or cannot go on, and says how it ended.
async fn follow_freeing(
    shared: &Arc<Shared>,
    account: &str,
    of: &Of,
    ids: Vec<ItemId>,
    files: &[FileHere],
    freeing: &Freeing,
) {
    let mut failures = 0;
    let (result, details) = loop {
        tokio::select! {
            () = tokio::time::sleep(LOOK) => {}
            () = shared.stop.cancelled() => return,
        }
        let wished = of
            .tree
            .is_wished(of.drive.clone(), ids.clone(), Wish::Free)
            .await;
        match wished {
            Ok(false) => break (FreedUpResult::Done, None),
            Ok(true) => failures = 0,
            Err(error) => {
                failures += 1;
                if failures >= TRIES {
                    break (FreedUpResult::Failed, Some(chain(&error)));
                }
                continue;
            }
        }
        match shared.with(|state| state.live(account).as_ref().map(stands_still)) {
            None => {
                break (
                    FreedUpResult::Failed,
                    Some("the account was removed".to_owned()),
                );
            }
            Some(Err(details)) => break (FreedUpResult::Failed, Some(details)),
            Some(Ok(true)) => break (FreedUpResult::Unreachable, None),
            Some(Ok(false)) => {}
        }
    };
    if result != FreedUpResult::Done
        && let Err(error) = of.tree.end_wish(of.drive.clone(), ids, Wish::Free).await
    {
        warn!(account = %account, error = %chain(&error), "a freeing of space that was given up cannot be taken back; it goes on later");
    }
    let all = files.iter().map(|file| file.id.clone()).collect();
    let now = of.tree.are_online(of.drive.clone(), all).await;
    let now = now.unwrap_or_else(|error| {
        warn!(account = %account, error = %chain(&error), "cannot tell what was freed");
        HashMap::new()
    });
    let (root, list) = (of.files.clone(), files.to_vec());
    let online = now.clone();
    let counted = blocking(move || freed(&root, &list, &online, result)).await;
    let mut end = counted.unwrap_or_else(|_| FreedUp::new(result));
    end.details = details;
    info!(account = %account, bytes = end.freed_bytes, stayed = end.stayed, "space was freed");
    let gone = files.iter().filter(|file| now.get(&file.id) == Some(&true));
    let gone: Vec<String> = gone
        .map(|file| file.path.to_string_lossy().into_owned())
        .collect();
    let gone: Vec<&str> = gone.iter().map(String::as_str).collect();
    note_activity(shared, account, ActivityKind::FreedUp, &gone);
    if end.freed_bytes > 0 {
        shared.update(account, |live| live.synced.opening.has_room());
    }
    freeing.is(end);
    shelf::changed(shared, account, &of.sync);
}

#[cfg(test)]
mod tests;
