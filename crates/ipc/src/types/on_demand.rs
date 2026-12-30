//! What the interface carries about files on demand (DESIGN §20): how an account's files are kept, what is
//! on this computer, what is always kept, freeing space, and files that could not be opened.
//!
//! Paths that a caller names are bytes, as a name on Linux need not be UTF-8. Each list of them goes through
//! [`check_paths`] on both sides of the interface.

use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use zbus::{DeserializeDict, SerializeDict, Type};

use super::{FOLDER_PATH_MAX, FolderCheck, PATH_BYTES_MAX, PATH_LEVELS_MAX};

/// The most paths one call names.
pub const PATHS_MAX: usize = 100_000;

/// The most bytes the paths of one call have together.
pub const PATHS_BYTES_MAX: usize = 16 * 1024 * 1024;

/// The most entries a list in an answer of this module has: refused paths, and files that stayed.
pub const TOLD_MAX: usize = 500;

/// How an account's files are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum FilesMode {
    /// Files download when they are opened.
    WhenOpened,
    /// Every file is on this computer.
    Everything,
    /// A way this version does not know (sent by a newer daemon). A daemon refuses it as an argument.
    #[serde(other)]
    Unknown,
}

/// Whether files can download when they are opened, and what would help where they can't (DESIGN §20.2).
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct WhenOpened {
    /// Whether they can, or why not.
    pub result: WhenOpenedResult,
    /// With `no_fuse`: the command that installs what is missing, where one is known.
    pub command: Option<String>,
    /// With `folder_in_use`: the names of the programs, where they are known. Show them as plain text.
    pub programs: Option<Vec<String>>,
    /// With `file_system` and `not_ntfs`: the file system of the disk, such as `vfat`.
    pub file_system: Option<String>,
    /// The system chooses the folder (macOS): none has to be named for this way.
    pub folder_by_system: Option<bool>,
    /// Plain text for a details section.
    pub details: Option<String>,
}

impl WhenOpened {
    /// An answer with `result`, and nothing more to say.
    #[must_use]
    pub fn new(result: WhenOpenedResult) -> Self {
        Self {
            result,
            command: None,
            programs: None,
            file_system: None,
            folder_by_system: None,
            details: None,
        }
    }
}

/// Whether files can download when they are opened, or why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum WhenOpenedResult {
    /// They can.
    Possible,
    /// This is the Flatpak, whose sandbox allows no such folder.
    Flatpak,
    /// The package fuse3 is missing.
    NoFuse,
    /// This computer does not let the user show such files.
    NotAllowed,
    /// The disk's file system cannot hold them.
    FileSystem,
    /// The disk's file system is not NTFS (Windows).
    NotNtfs,
    /// This Windows is too old.
    WindowsTooOld,
    /// This build for the Mac has no part for it.
    MacBuild,
    /// Programs have files of the folder open.
    FolderInUse,
    /// Another reason, or one this version does not know (sent by a newer daemon): it cannot be used, and
    /// [`WhenOpened::details`] may say more.
    #[serde(other)]
    Unknown,
}

/// Why the files of an account cannot be shown: the reason of the state `files_unavailable` (DESIGN §20.7).
/// Nothing was deleted in any of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum FilesUnavailable {
    /// The package fuse3 is missing.
    NoFuse,
    /// This computer does not allow it.
    NotAllowed,
    /// Something that Asya Drive did not put there is in the place of the folder.
    PlaceTaken,
    /// It is turned off in the system's settings (macOS).
    TurnedOff,
    /// The system reported an error; also a reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    System,
}

/// What an account's files are waiting for before they can come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum FilesWait {
    /// The provider cannot be reached.
    Offline,
    /// The account is paused.
    Paused,
    /// The account is signed out.
    SignedOut,
    /// The disk has no room.
    Space,
    /// A reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// How an account's files are kept and what of them is here: `FilesHere`'s answer. A figure that is not known
/// is absent, never 0.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct FilesHere {
    /// How they are kept. While it changes over, the way it was before.
    pub files: FilesMode,
    /// The way it is changing to, while it does.
    pub changing_to: Option<FilesMode>,
    /// While it changes to `everything`: the bytes that have still to come.
    pub left_bytes: Option<u64>,
    /// While it changes to `everything`: what it waits for.
    pub waits_for: Option<FilesWait>,
    /// While it changes to `everything`: how many files could not come, so that it is not finished.
    pub remaining_files: Option<u64>,
    /// Whether files can download when they are opened here.
    pub when_opened: WhenOpened,
    /// The bytes of the files that are on this computer.
    pub here_bytes: Option<u64>,
    /// The bytes of the files that are online only.
    pub online_bytes: Option<u64>,
    /// How many files are online only.
    pub online_files: Option<u64>,
    /// The bytes that freeing up everything that isn't always kept would bring.
    pub freeable_bytes: Option<u64>,
    /// The bytes that are free on the disk.
    pub free_bytes: Option<u64>,
}

impl FilesHere {
    /// An account whose files are kept as `files`, of which nothing else is known.
    #[must_use]
    pub fn new(files: FilesMode, when_opened: WhenOpened) -> Self {
        Self {
            files,
            changing_to: None,
            left_bytes: None,
            waits_for: None,
            remaining_files: None,
            when_opened,
            here_bytes: None,
            online_bytes: None,
            online_files: None,
            freeable_bytes: None,
            free_bytes: None,
        }
    }
}

/// What came of changing how files are kept: the answer of `ChangeFiles` and `KeepEverythingIn`.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct ChangeFilesAnswer {
    /// What came of it.
    pub result: ChangeFilesResult,
    /// With `in_use`: the names of the programs, where they are known. Show them as plain text.
    pub programs: Option<Vec<String>>,
    /// With `not_possible`: why.
    pub when_opened: Option<WhenOpened>,
    /// With `no_space`: the bytes to download.
    pub needed_bytes: Option<u64>,
    /// With `no_space`: the bytes that are free on the disk.
    pub free_bytes: Option<u64>,
    /// With `uploads_waiting`: how many changes have to go up first.
    pub uploads_waiting: Option<u64>,
    /// With `place_refused`: what is wrong with the place, as `PlaceForFiles` says it.
    pub place: Option<FolderCheck>,
    /// With `failed`: plain text for a details section.
    pub details: Option<String>,
}

impl ChangeFilesAnswer {
    /// One with `result`, and nothing more to say.
    #[must_use]
    pub fn new(result: ChangeFilesResult) -> Self {
        Self {
            result,
            programs: None,
            when_opened: None,
            needed_bytes: None,
            free_bytes: None,
            uploads_waiting: None,
            place: None,
            details: None,
        }
    }
}

/// What came of changing how files are kept. With all but `ok` nothing was changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum ChangeFilesResult {
    /// It is changing over, or has: [`FilesHere`] says how far it is.
    Ok,
    /// Programs have files of the folder open.
    InUse,
    /// Files cannot download when they are opened here.
    NotPossible,
    /// The disk has no room for everything.
    NoSpace,
    /// Changes have to be uploaded first (macOS).
    UploadsWaiting,
    /// The files cannot go to the place the user chose (`KeepEverythingIn`).
    PlaceRefused,
    /// It did not work.
    Failed,
    /// An answer this version does not know (sent by a newer daemon): nothing may be said to have worked.
    #[serde(other)]
    Unknown,
}

/// What is always kept on this computer: `ListAlwaysKept`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct AlwaysKeptPage {
    /// The choices, ordered by path (byte order). What is in a folder that is kept is not listed.
    pub kept: Vec<AlwaysKept>,
    /// Whether more follow: ask again with the last one's path.
    pub more: bool,
}

/// One file or folder that is always kept.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct AlwaysKept {
    /// Its path in the account's folder, without a slash at its start. Show it as plain text.
    pub path: String,
    /// Whether it is a folder.
    pub folder: bool,
    /// Its size, or of everything in it.
    pub bytes: Option<u64>,
    /// The bytes that have still to come; 0 when it is all here.
    pub left_bytes: Option<u64>,
    /// What those wait for.
    pub waits_for: Option<FilesWait>,
    /// How many files in it are online only although it is kept, as the system's own menu freed them.
    pub online_only_files: Option<u64>,
}

/// What the paths of a call are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum PathsAre {
    /// Absolute paths on this computer. On Linux and macOS any bytes but NUL, on Windows UTF-8.
    Local,
    /// Paths on the drive: UTF-8, starting with a slash, a slash between the names.
    Drive,
    /// Something this version does not know. [`check_paths`] refuses it.
    #[serde(other)]
    Unknown,
}

/// Where the result of a call about files goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum TellBy {
    /// Into the answer.
    Answer,
    /// The answer comes as soon as the request was taken, and the daemon shows a notification of what could not
    /// be done (DESIGN §20.12): the call comes from a file manager.
    Notification,
    /// Something this version does not know. A daemon refuses it.
    #[serde(other)]
    Unknown,
}

/// Why a list of paths is not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PathsError {
    /// More than [`PATHS_MAX`] of them.
    #[error("more than {max} paths", max = PATHS_MAX)]
    TooMany,
    /// More than [`PATHS_BYTES_MAX`] bytes together.
    #[error("the paths are longer than {max} bytes together", max = PATHS_BYTES_MAX)]
    TooLong,
    /// The path with this index, from 0, cannot be one.
    #[error("path {0} is not a full path, or too long")]
    Path(usize),
    /// The caller did not say what the paths are.
    #[error("not known what the paths are")]
    Kind,
}

/// Whether `paths` can be what the caller says they are. It looks at their shape alone and touches no disk:
/// whether one is in a sync folder is for the daemon to find out. An empty list is fine here.
///
/// # Errors
///
/// [`PathsError`] for the first thing that is wrong. It holds no path, so it can be logged.
pub fn check_paths(are: PathsAre, paths: &[Vec<u8>]) -> Result<(), PathsError> {
    let fits: fn(&[u8]) -> bool = match are {
        PathsAre::Local => is_local_path,
        PathsAre::Drive => is_drive_path,
        PathsAre::Unknown => return Err(PathsError::Kind),
    };
    if paths.len() > PATHS_MAX {
        return Err(PathsError::TooMany);
    }
    // No overflow: the lengths of things that are in memory at once.
    if paths.iter().map(Vec::len).sum::<usize>() > PATHS_BYTES_MAX {
        return Err(PathsError::TooLong);
    }
    match paths.iter().position(|path| !fits(path)) {
        Some(index) => Err(PathsError::Path(index)),
        None => Ok(()),
    }
}

/// Whether `path` has the shape of a full path on this computer that goes nowhere up.
fn is_local_path(path: &[u8]) -> bool {
    if path.len() > FOLDER_PATH_MAX || path.contains(&0) {
        return false;
    }
    #[cfg(unix)]
    let path = Path::new(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(path));
    #[cfg(not(unix))]
    let path = match std::str::from_utf8(path) {
        Ok(path) => Path::new(path),
        Err(_) => return false,
    };
    path.is_absolute()
        && !path
            .components()
            .any(|component| component == Component::ParentDir)
}

/// Whether `path` has the shape of a path on the drive. The slash alone is the whole drive.
fn is_drive_path(path: &[u8]) -> bool {
    if path.len() > PATH_BYTES_MAX || path.contains(&0) {
        return false;
    }
    let Some(names) = std::str::from_utf8(path)
        .ok()
        .and_then(|path| path.strip_prefix('/'))
    else {
        return false;
    };
    names.is_empty()
        || (names.split('/').count() <= PATH_LEVELS_MAX
            && names
                .split('/')
                .all(|name| !matches!(name, "" | "." | "..")))
}

/// What came of `SetAlwaysKept`, `DownloadNow` and `FreeUpSpace`.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct FilesAnswer {
    /// What came of it as a whole.
    pub result: FilesResult,
    /// With `waiting`: the change that can still be taken back. Of `FreeUpSpace` also with `ok`: what `FreedUp`
    /// takes to say how it ends.
    pub change: Option<String>,
    /// The bytes to download, or to free, as far as they are known.
    pub bytes: Option<u64>,
    /// With `no_space`: the bytes that are free on the disk.
    pub free_bytes: Option<u64>,
    /// The paths that were not taken, by their place in the call, at most [`TOLD_MAX`]. The others were.
    pub refused: Vec<RefusedPath>,
    /// How many were not taken, those above that limit too.
    pub refused_count: u64,
}

impl FilesAnswer {
    /// One with `result`, no path refused, and nothing more to say.
    #[must_use]
    pub fn new(result: FilesResult) -> Self {
        Self {
            result,
            change: None,
            bytes: None,
            free_bytes: None,
            refused: Vec::new(),
            refused_count: 0,
        }
    }
}

/// What came of a call about files, as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum FilesResult {
    /// It holds now for every path that was not refused. What has to be downloaded for it comes by itself, and
    /// how freeing space ends is what `FreedUp` says.
    Ok,
    /// As `ok`, but the download starts only when the provider can be reached again.
    Later,
    /// It is made when its time is over, unless it is taken back ([`FilesAnswer::change`]).
    Waiting,
    /// The request was taken, and a notification says what could not be done ([`TellBy::Notification`]).
    Taken,
    /// Every path was refused: nothing was changed.
    Refused,
    /// The disk has no room for it: nothing was changed.
    NoSpace,
    /// The account keeps everything on this computer, so there is nothing to choose: nothing was changed.
    EverythingHere,
    /// An answer this version does not know (sent by a newer daemon): nothing may be said to have worked.
    #[serde(other)]
    Unknown,
}

/// A path that was not taken.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct RefusedPath {
    /// Which of the call's paths, from 0.
    pub index: u32,
    /// Why.
    pub reason: PathRefusal,
    /// With `covered_by`: the folder above it that is always kept, as in [`AlwaysKept::path`].
    pub covered_by: Option<String>,
}

/// Why a path was not taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum PathRefusal {
    /// It is in no folder of the account, or of any.
    Outside,
    /// It does not sync, so it is always on this computer.
    NotSynced,
    /// A folder above it is always kept.
    CoveredBy,
    /// It is always kept itself, so its space is not freed.
    AlwaysKept,
    /// There is nothing there.
    NotFound,
    /// A reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// How freeing space ended: `FreedUp`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct FreedUp {
    /// How, or that it hasn't yet.
    pub result: FreedUpResult,
    /// The bytes that were freed so far.
    pub freed_bytes: u64,
    /// How many files stayed on this computer.
    pub stayed: u64,
    /// The first [`TOLD_MAX`] of them.
    pub files: Vec<StayedFile>,
    /// With `failed`: plain text for a details section.
    pub details: Option<String>,
}

impl FreedUp {
    /// One with `result`, nothing freed and nothing that stayed.
    #[must_use]
    pub fn new(result: FreedUpResult) -> Self {
        Self {
            result,
            freed_bytes: 0,
            stayed: 0,
            files: Vec::new(),
            details: None,
        }
    }
}

/// How freeing space ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum FreedUpResult {
    /// It can still be taken back.
    Waiting,
    /// It is being done.
    UnderWay,
    /// It is done; files may have stayed.
    Done,
    /// It was taken back: nothing was freed.
    Cancelled,
    /// The provider could not be asked whether it has the files, so the rest of them stayed.
    Unreachable,
    /// It did not work.
    Failed,
    /// An end this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// A file whose space was not freed.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct StayedFile {
    /// Its path, as in [`AlwaysKept::path`].
    pub path: String,
    /// Why it stayed.
    pub reason: StayedReason,
}

/// Why a file stayed on this computer (DESIGN §20.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum StayedReason {
    /// A program has it open.
    Open,
    /// It was changed, and that is not uploaded yet.
    NotUploaded,
    /// It is always kept.
    AlwaysKept,
    /// It is different from the one on the drive.
    Different,
    /// It does not sync.
    NotSynced,
    /// The provider does not say whether it is the same.
    NotProven,
    /// A reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// What becomes of the folders whose files download when they are opened before Asya Drive's programs are removed:
/// `BeforeRemoval`'s and `MakeReadyForRemoval`'s answer (ARCHITECTURE §9).
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct Removal {
    /// They are ordinary folders now, and the daemon ends. False: nothing has changed, as it was only asked for, or as
    /// more files are online only than the caller knew of.
    pub done: bool,
    /// Each of these folders. All others are ordinary ones already.
    pub folders: Vec<RemovalFolder>,
}

/// A folder of a [`Removal`].
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct RemovalFolder {
    /// The account's id.
    pub account: String,
    /// The account's name. Show it as plain text.
    pub name: String,
    /// Where the folder is. Show it as plain text.
    pub path: String,
    /// How many files in it are online only: they leave it and stay on the drive.
    pub online_only_files: u64,
    /// Their size, when the drive said it of all of them.
    pub online_only_bytes: Option<u64>,
    /// How many folders in it could not be looked into. An online-only file in one stays there, as an empty file.
    pub unreadable_folders: u64,
    /// Where its files were kept, when they are not there any more: nothing of them can be brought back.
    pub gone_from: Option<String>,
}

/// The files that could not be opened, for the banner: `FilesNotOpened`'s answer (DESIGN §20.7).
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct FilesNotOpened {
    /// How many; 0 when there is nothing to tell, and then the rest is absent.
    pub count: u64,
    /// The name of the last one. Show it as plain text.
    pub name: Option<String>,
    /// Why the last one could not be opened.
    pub reason: Option<NotOpenedReason>,
    /// With `no_space`: its size.
    pub size_bytes: Option<u64>,
    /// With `no_space`: the bytes that are free on the disk.
    pub free_bytes: Option<u64>,
    /// With `throttled`: when to try again, in seconds since 1970, where the provider said it.
    pub retry_at: Option<i64>,
}

/// Why a file could not be opened (DESIGN §20.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum NotOpenedReason {
    /// The provider cannot be reached.
    Offline,
    /// The disk has no room for it.
    NoSpace,
    /// The account is signed out.
    SignedOut,
    /// The password store cannot be reached.
    PasswordStore,
    /// The provider asked to wait.
    Throttled,
    /// It is no longer on the drive.
    Gone,
    /// It was just changed on the drive.
    Changed,
    /// Its owner does not allow it to be downloaded.
    NoPermission,
    /// The provider says that it holds malware.
    Malware,
    /// What came was not the whole file.
    Incomplete,
    /// This disk could not be written to.
    Disk,
    /// The provider did not answer; also a reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    Failed,
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;

    use proptest::prelude::*;
    use zbus::wire::{LE, serialized::Context, to_bytes};

    use super::*;
    use crate::types::FolderRefusal;

    fn over_the_bus<T, U>(value: &T) -> U
    where
        T: Serialize + Type,
        U: for<'de> Deserialize<'de> + Type,
    {
        let encoded = to_bytes(Context::new(LE, 0), value).unwrap();
        encoded.deserialize().unwrap().0
    }

    fn survives<T>(value: &T)
    where
        T: Serialize + for<'de> Deserialize<'de> + Type + PartialEq + Debug,
    {
        assert_eq!(&over_the_bus::<_, T>(value), value);
    }

    /// Each value has its name on the bus, and a name nobody knows reads as `unknown`.
    fn has_names<T>(names: &[(T, &str)], unknown: &T)
    where
        T: Serialize + for<'de> Deserialize<'de> + Type + PartialEq + Debug,
    {
        for (value, name) in names {
            assert_eq!(over_the_bus::<_, String>(value), *name);
            assert_eq!(&over_the_bus::<_, T>(name), value);
        }
        assert_eq!(over_the_bus::<_, T>(&"from_a_newer_daemon"), *unknown);
    }

    #[test]
    fn choices_have_the_names_of_the_design() {
        has_names(
            &[
                (FilesMode::WhenOpened, "when_opened"),
                (FilesMode::Everything, "everything"),
            ],
            &FilesMode::Unknown,
        );
        has_names(
            &[
                (WhenOpenedResult::Possible, "possible"),
                (WhenOpenedResult::Flatpak, "flatpak"),
                (WhenOpenedResult::NoFuse, "no_fuse"),
                (WhenOpenedResult::NotAllowed, "not_allowed"),
                (WhenOpenedResult::FileSystem, "file_system"),
                (WhenOpenedResult::NotNtfs, "not_ntfs"),
                (WhenOpenedResult::WindowsTooOld, "windows_too_old"),
                (WhenOpenedResult::MacBuild, "mac_build"),
                (WhenOpenedResult::FolderInUse, "folder_in_use"),
            ],
            &WhenOpenedResult::Unknown,
        );
        has_names(
            &[
                (FilesUnavailable::NoFuse, "no_fuse"),
                (FilesUnavailable::NotAllowed, "not_allowed"),
                (FilesUnavailable::PlaceTaken, "place_taken"),
                (FilesUnavailable::TurnedOff, "turned_off"),
                (FilesUnavailable::System, "system"),
            ],
            &FilesUnavailable::System,
        );
        has_names(
            &[
                (FilesWait::Offline, "offline"),
                (FilesWait::Paused, "paused"),
                (FilesWait::SignedOut, "signed_out"),
                (FilesWait::Space, "space"),
            ],
            &FilesWait::Unknown,
        );
        has_names(
            &[(PathsAre::Local, "local"), (PathsAre::Drive, "drive")],
            &PathsAre::Unknown,
        );
        has_names(
            &[
                (TellBy::Answer, "answer"),
                (TellBy::Notification, "notification"),
            ],
            &TellBy::Unknown,
        );
    }

    #[test]
    fn results_have_the_names_of_the_design() {
        has_names(
            &[
                (ChangeFilesResult::Ok, "ok"),
                (ChangeFilesResult::InUse, "in_use"),
                (ChangeFilesResult::NotPossible, "not_possible"),
                (ChangeFilesResult::NoSpace, "no_space"),
                (ChangeFilesResult::UploadsWaiting, "uploads_waiting"),
                (ChangeFilesResult::PlaceRefused, "place_refused"),
                (ChangeFilesResult::Failed, "failed"),
            ],
            &ChangeFilesResult::Unknown,
        );
        has_names(
            &[
                (FilesResult::Ok, "ok"),
                (FilesResult::Later, "later"),
                (FilesResult::Waiting, "waiting"),
                (FilesResult::Taken, "taken"),
                (FilesResult::Refused, "refused"),
                (FilesResult::NoSpace, "no_space"),
                (FilesResult::EverythingHere, "everything_here"),
            ],
            &FilesResult::Unknown,
        );
        has_names(
            &[
                (PathRefusal::Outside, "outside"),
                (PathRefusal::NotSynced, "not_synced"),
                (PathRefusal::CoveredBy, "covered_by"),
                (PathRefusal::AlwaysKept, "always_kept"),
                (PathRefusal::NotFound, "not_found"),
            ],
            &PathRefusal::Unknown,
        );
        has_names(
            &[
                (FreedUpResult::Waiting, "waiting"),
                (FreedUpResult::UnderWay, "under_way"),
                (FreedUpResult::Done, "done"),
                (FreedUpResult::Cancelled, "cancelled"),
                (FreedUpResult::Unreachable, "unreachable"),
                (FreedUpResult::Failed, "failed"),
            ],
            &FreedUpResult::Unknown,
        );
        has_names(
            &[
                (StayedReason::Open, "open"),
                (StayedReason::NotUploaded, "not_uploaded"),
                (StayedReason::AlwaysKept, "always_kept"),
                (StayedReason::Different, "different"),
                (StayedReason::NotSynced, "not_synced"),
                (StayedReason::NotProven, "not_proven"),
            ],
            &StayedReason::Unknown,
        );
        has_names(
            &[
                (NotOpenedReason::Offline, "offline"),
                (NotOpenedReason::NoSpace, "no_space"),
                (NotOpenedReason::SignedOut, "signed_out"),
                (NotOpenedReason::PasswordStore, "password_store"),
                (NotOpenedReason::Throttled, "throttled"),
                (NotOpenedReason::Gone, "gone"),
                (NotOpenedReason::Changed, "changed"),
                (NotOpenedReason::NoPermission, "no_permission"),
                (NotOpenedReason::Malware, "malware"),
                (NotOpenedReason::Incomplete, "incomplete"),
                (NotOpenedReason::Disk, "disk"),
                (NotOpenedReason::Failed, "failed"),
            ],
            &NotOpenedReason::Failed,
        );
    }

    #[test]
    fn what_is_here_survives_the_bus_and_what_is_not_known_stays_unknown() {
        assert_eq!(*FilesHere::SIGNATURE, "a{sv}");
        survives(&FilesHere::new(
            FilesMode::Everything,
            WhenOpened::new(WhenOpenedResult::Flatpak),
        ));
        survives(&FilesHere {
            files: FilesMode::WhenOpened,
            changing_to: Some(FilesMode::Everything),
            // 0 is not the same as not known.
            left_bytes: Some(0),
            waits_for: Some(FilesWait::Space),
            remaining_files: Some(2),
            when_opened: WhenOpened {
                result: WhenOpenedResult::FolderInUse,
                command: Some("sudo dnf install fuse3".to_owned()),
                programs: Some(vec!["Text Editor".to_owned()]),
                file_system: Some("vfat".to_owned()),
                folder_by_system: Some(true),
                details: Some("said".to_owned()),
            },
            here_bytes: Some(3),
            online_bytes: Some(4),
            online_files: Some(5),
            freeable_bytes: Some(6),
            free_bytes: Some(u64::MAX),
        });
    }

    #[test]
    fn the_answers_survive_the_bus() {
        survives(&ChangeFilesAnswer::new(ChangeFilesResult::Ok));
        survives(&ChangeFilesAnswer {
            result: ChangeFilesResult::NotPossible,
            programs: Some(Vec::new()),
            when_opened: Some(WhenOpened::new(WhenOpenedResult::NoFuse)),
            needed_bytes: Some(1),
            free_bytes: Some(2),
            uploads_waiting: Some(3),
            place: None,
            details: Some("said".to_owned()),
        });
        survives(&ChangeFilesAnswer {
            place: Some(FolderCheck::refused(FolderRefusal::AnotherDisk)),
            ..ChangeFilesAnswer::new(ChangeFilesResult::PlaceRefused)
        });
        survives(&AlwaysKeptPage::default());
        survives(&AlwaysKeptPage {
            kept: vec![
                AlwaysKept {
                    path: "Work/a\nb".to_owned(),
                    folder: true,
                    bytes: Some(1),
                    left_bytes: Some(0),
                    waits_for: Some(FilesWait::Offline),
                    online_only_files: Some(2),
                },
                AlwaysKept {
                    path: "--stop".to_owned(),
                    folder: false,
                    bytes: None,
                    left_bytes: None,
                    waits_for: None,
                    online_only_files: None,
                },
            ],
            more: true,
        });
        survives(&FilesAnswer::new(FilesResult::Taken));
        survives(&FilesAnswer {
            result: FilesResult::Waiting,
            change: Some("1".repeat(32)),
            bytes: Some(1),
            free_bytes: Some(2),
            refused: vec![RefusedPath {
                index: 7,
                reason: PathRefusal::CoveredBy,
                covered_by: Some("Work".to_owned()),
            }],
            refused_count: 501,
        });
        survives(&FreedUp::new(FreedUpResult::Waiting));
        survives(&FreedUp {
            result: FreedUpResult::Failed,
            freed_bytes: 1,
            stayed: 2,
            files: vec![StayedFile {
                path: "Work/a.txt".to_owned(),
                reason: StayedReason::Open,
            }],
            details: Some("said".to_owned()),
        });
        survives(&FilesNotOpened::default());
        survives(&FilesNotOpened {
            count: 2,
            name: Some("a.txt".to_owned()),
            reason: Some(NotOpenedReason::NoSpace),
            size_bytes: Some(1),
            free_bytes: Some(0),
            retry_at: Some(1_802_600_000),
        });
    }

    #[test]
    fn paths_that_are_not_utf8_survive_the_bus() {
        let paths = vec![b"/home/a/\xff\n--stop".to_vec(), Vec::new()];
        assert_eq!(*<Vec<Vec<u8>>>::SIGNATURE, "aay");
        assert_eq!(over_the_bus::<_, Vec<Vec<u8>>>(&paths), paths);
    }

    #[cfg(unix)]
    #[test]
    fn local_paths_are_full_paths_of_any_bytes() {
        let check = |path: &[u8]| check_paths(PathsAre::Local, &[path.to_vec()]);
        for good in [
            &b"/"[..],
            b"/home/a/b",
            b"/home/a/--stop",
            b"/home/a/two\nlines",
            b"/home/a/\xff",
            b"/home/a/..b",
        ] {
            assert_eq!(check(good), Ok(()), "{good:?}");
        }
        for bad in [
            &b""[..],
            b"a",
            b"./a",
            b"~/a",
            b"--stop",
            b"/a/../b",
            b"/a/..",
            b"/a\0b",
        ] {
            assert_eq!(check(bad), Err(PathsError::Path(0)), "{bad:?}");
        }
        let longest = format!("/{}", "a".repeat(FOLDER_PATH_MAX - 1));
        assert_eq!(check(longest.as_bytes()), Ok(()));
        assert_eq!(
            check(format!("{longest}a").as_bytes()),
            Err(PathsError::Path(0))
        );
    }

    #[test]
    fn drive_paths_start_with_a_slash_and_are_text() {
        let check = |path: &[u8]| check_paths(PathsAre::Drive, &[path.to_vec()]);
        for good in [
            &b"/"[..],
            b"/Work",
            b"/Work/a b",
            b"/--stop",
            b"/a\nb",
            b"/..a",
        ] {
            assert_eq!(check(good), Ok(()), "{good:?}");
        }
        for bad in [
            &b""[..],
            b"Work",
            b"//Work",
            b"/Work/",
            b"/Work//a",
            b"/./a",
            b"/a/..",
            b"/\xff",
            b"/a\0b",
        ] {
            assert_eq!(check(bad), Err(PathsError::Path(0)), "{bad:?}");
        }
        assert_eq!(check("/a".repeat(PATH_LEVELS_MAX).as_bytes()), Ok(()));
        assert_eq!(
            check("/a".repeat(PATH_LEVELS_MAX + 1).as_bytes()),
            Err(PathsError::Path(0))
        );
        let longest = format!("/{}", "a".repeat(PATH_BYTES_MAX - 1));
        assert_eq!(check(longest.as_bytes()), Ok(()));
        assert_eq!(
            check(format!("{longest}a").as_bytes()),
            Err(PathsError::Path(0))
        );
    }

    #[test]
    fn a_list_of_paths_is_bounded_and_the_wrong_one_is_named() {
        let drive = |paths: &[Vec<u8>]| check_paths(PathsAre::Drive, paths);
        assert_eq!(drive(&[]), Ok(()));
        assert_eq!(check_paths(PathsAre::Unknown, &[]), Err(PathsError::Kind));
        assert_eq!(
            drive(&[b"/a".to_vec(), b"b".to_vec(), b"c".to_vec()]),
            Err(PathsError::Path(1))
        );
        assert_eq!(drive(&vec![b"/a".to_vec(); PATHS_MAX]), Ok(()));
        assert_eq!(
            drive(&vec![b"/a".to_vec(); PATHS_MAX + 1]),
            Err(PathsError::TooMany)
        );
        // 3 MB, a large selection in a file manager.
        let long = |length: usize| format!("/{}", "a".repeat(length - 1)).into_bytes();
        assert_eq!(drive(&vec![long(300); 10_000]), Ok(()));
        let mut full = vec![long(PATH_BYTES_MAX); PATHS_BYTES_MAX / PATH_BYTES_MAX];
        assert_eq!(drive(&full), Ok(()));
        full.push(b"/".to_vec());
        assert_eq!(drive(&full), Err(PathsError::TooLong));
    }

    proptest! {
        #[test]
        fn no_path_that_is_taken_goes_up_or_has_a_nul(path in proptest::collection::vec(
            prop_oneof![Just(b'/'), Just(b'.'), Just(0), any::<u8>()], 0..40
        )) {
            for are in [PathsAre::Local, PathsAre::Drive] {
                if check_paths(are, std::slice::from_ref(&path)).is_ok() {
                    prop_assert!(!path.contains(&0));
                    prop_assert!(path.split(|byte| *byte == b'/').all(|name| name != b".."));
                }
            }
        }
    }
}
