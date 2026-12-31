//! The sync root: opening it, knowing it again, and noticing that it is not there.

use std::{
    ffi::OsStr,
    fs::File,
    io::{Read as _, Write as _},
    path::{Path, PathBuf},
};

use crate::{
    error::{During as _, Error, Unexpected},
    item::{Identity, Item},
    name::{
        MARKER, MARKER_NEW, MARKER_TRY, Name, NameProblem, PATH_MAX, RelPath, SameNames, random_hex,
    },
    stat::Stat,
    steps::step,
    sys::{self, AsOpen, Beneath, Errno, Open, rename_new},
    system::{FileSystem, Kind},
};

const MARKER_HEAD: &str = "asya-drive sync root 1\n";
const MARKER_TAIL: &str =
    "\nasya-drive keeps this folder in sync and knows it by this file. Please leave it here.\n";

/// A sync root's own random number, kept in the state database and in the root's marker file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RootId(u128);

impl RootId {
    /// From the 16 bytes [`to_bytes`](Self::to_bytes) gave.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(u128::from_be_bytes(bytes))
    }

    /// As 16 bytes, for the database.
    #[must_use]
    pub fn to_bytes(self) -> [u8; 16] {
        self.0.to_be_bytes()
    }

    fn new() -> Result<Self, Error> {
        let hex = random_hex()?;
        Ok(Self(u128::from_str_radix(&hex, 16).unwrap_or_default()))
    }

    fn marker(self, round: u64) -> String {
        format!("{MARKER_HEAD}{:032x} {round:016x}{MARKER_TAIL}", self.0)
    }
}

/// The UUID of the file system a sync root is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DiskId([u8; 16]);

impl DiskId {
    /// From the 16 bytes [`to_bytes`](Self::to_bytes) gave.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// As 16 bytes, for the database.
    #[must_use]
    pub fn to_bytes(self) -> [u8; 16] {
        self.0
    }

    /// The disk that `path` is on, or would be: that of its deepest folder that is there. `None` where
    /// the kernel does not say.
    #[must_use]
    pub fn at(path: &Path) -> Option<Self> {
        let folder = (path.ancestors()).find_map(|folder| sys::open_through_links(folder).ok())?;
        let file_system = FileSystem::of(&folder).ok()?;
        disk_of(&folder, &file_system)
    }
}

/// A round from here on was not counted by Asya Drive: one a second would take millions of years. A
/// marker with such a number was written by somebody else, and could soon be counted no further.
const IMPLAUSIBLE: u64 = 1 << 48;

/// What the state database keeps of a sync root to know it again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RootRecord {
    /// The folder's identity when it was bound. Its `fs_id` is in every identity of the root's
    /// items, whatever number the file system gives after a restart.
    pub identity: Identity,
    /// The number in its marker.
    pub id: RootId,
    /// The UUID of its file system, where the kernel told it: a copied disk usually gets another.
    pub disk: Option<DiskId>,
    /// How often [`SyncRoot::begin_cycle`] and [`SyncRoot::end_cycle`] have counted, in the marker too: a clone of the disk made
    /// earlier, UUID and all, is behind. Odd while a cycle of work is under way.
    pub round: u64,
}

impl RootRecord {
    /// Whether the root is certainly not at `path` any more: the folder above is there, on the disk the root was on,
    /// and has something else under that name, or nothing. A disk that is not connected, or a path that leads
    /// nowhere, proves nothing: the root can be back in a moment. **This blocks.**
    #[must_use]
    pub fn is_gone_from(&self, path: &Path) -> bool {
        let above = path.parent().map(sys::open_through_links);
        let Some(Ok(above)) = above else {
            return false;
        };
        let Ok(file_system) = FileSystem::of(&above) else {
            return false;
        };
        let is_its_disk = match (disk_of(&above, &file_system), self.disk) {
            (Some(now), Some(bound)) => now == bound,
            // The same number is the same file system, unless it is one that can get another's after a restart.
            _ => {
                file_system.kind != (Kind::Good { stable_id: false })
                    && file_system.id == self.identity.fs_id
            }
        };
        is_its_disk
            && matches!(
                open_as(path, self),
                Err(RootProblem::Missing | RootProblem::Replaced | RootProblem::NotAFolder)
            )
    }
}

/// Why the folder at a sync root's path is not the sync root. In each case nothing in it may be
/// taken for deleted.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RootProblem {
    /// Nothing is there: it was moved or deleted, or its disk is not mounted.
    #[error("the sync folder is not there")]
    Missing,
    /// Another folder is there: the empty folder a disk is mounted on, a restored backup, a folder
    /// of the same name.
    #[error("another folder is where the sync folder was")]
    Replaced,
    /// A link or a file is there.
    #[error("what is there is not a folder")]
    NotAFolder,
    /// It is the same folder without its marker: it was emptied, or the marker was deleted.
    #[error("the sync folder has lost its marker")]
    Unmarked,
    /// Its marker is of another sync root, or not readable as one.
    #[error("the sync folder has another marker")]
    OtherMarker,
    /// It is the folder as it was earlier: a clone or a snapshot of its disk. What was synced since
    /// is missing in it, and would look deleted: it needs a fresh base, like
    /// [`Replaced`](Self::Replaced).
    #[error("the sync folder is an older copy")]
    Older,
    /// The folder has gone on without this database, which is an older copy itself: it needs a
    /// fresh base too.
    #[error("the sync folder is newer than what is known of it")]
    Newer,
    /// It was to be bound as a copy of a sync root, and it is that root itself, maybe at another
    /// path: a new marker would part it from what is known of it.
    #[error("this is the sync folder itself, not a copy of it")]
    Original,
    /// Other users can write to it, so they could put anything into the account, or a link in the
    /// place of any folder.
    #[error("other users can write to the sync folder")]
    OthersWrite,
    /// It is on a file system Asya Drive cannot use.
    #[error("the sync folder is on {0}")]
    FileSystem(&'static str),
    /// It cannot be looked at.
    #[error(transparent)]
    Unreadable(#[from] Error),
}

#[derive(Debug, PartialEq, Eq)]
enum Marker {
    Absent,
    Of(RootId, u64),
    Foreign,
}

/// An open sync root: every operation on the user's files goes through it.
///
/// It holds the folder open, which keeps its disk from being unmounted: the engine opens it for a
/// cycle of work and drops it after.
///
/// XFS and F2FS give the device number as their file system id, which can change when the computer
/// restarts. Since nothing on another file system is ever entered, the id only matters for the root
/// itself: there the marker's random number stands in for it, and every identity carries the id
/// recorded when the root was bound.
#[derive(Debug)]
pub struct SyncRoot {
    pub(crate) tree: Beneath,
    path: PathBuf,
    record: RootRecord,
    name_max: usize,
    same_names: SameNames,
    /// Opened in the middle of a cycle that did not finish.
    is_unfinished: bool,
    /// Files get their names without write permission.
    pub(crate) is_without_writing: bool,
}

impl SyncRoot {
    /// Makes the folder `folder` (opened, checked by [`check`](crate::check())) at `path` a sync
    /// root: tries the renames Asya Drive needs, and marks it.
    ///
    /// A marker already there, from an Asya Drive whose database is gone, is kept; but when the folder
    /// is a copy of `original`, or the marker's round is not one Asya Drive can have counted, it gets
    /// a new one.
    pub(crate) fn bind(
        path: PathBuf,
        folder: Open,
        original: Option<&RootRecord>,
    ) -> Result<Self, RootProblem> {
        let file_system = usable(&folder)?;
        let stat = Stat::of(&folder).during("read the sync folder")?;
        try_renames(&folder)?;
        let disk = disk_of(&folder, &file_system);
        let (id, round) = match read_marker(&folder)? {
            Marker::Of(old, round) if original.is_some_and(|original| original.id == old) => {
                let here = RootRecord {
                    identity: stat.identity(file_system.id),
                    id: old,
                    disk,
                    round,
                };
                let stable_id = file_system.kind == (Kind::Good { stable_id: true });
                if original.is_some_and(|original| is_original(original, &here, stable_id)) {
                    return Err(RootProblem::Original);
                }
                new_marker(&folder, Some(old))?
            }
            Marker::Of(id, round) if round < IMPLAUSIBLE => (id, round),
            Marker::Of(old, _) => new_marker(&folder, Some(old))?,
            Marker::Foreign => return Err(RootProblem::OtherMarker),
            Marker::Absent => new_marker(&folder, None)?,
        };
        let record = RootRecord {
            identity: stat.identity(file_system.id),
            id,
            disk,
            round,
        };
        // Nothing is known of it yet, so nothing can look deleted.
        Self::over(path, folder, record, false)
    }

    fn over(
        path: PathBuf,
        folder: Open,
        record: RootRecord,
        is_unfinished: bool,
    ) -> Result<Self, RootProblem> {
        let name_max = sys::name_max(&folder).during("read the file system")?;
        let same_names = sys::same_names(&folder).during("read the file system")?;
        Ok(Self {
            tree: Beneath::new(folder).during("open the sync folder")?,
            path,
            record,
            name_max,
            same_names,
            is_unfinished,
            is_without_writing: false,
        })
    }

    /// Opens the sync root bound at `path`, if it is the one `record` tells of. Its
    /// [`record`](Self::record) may then be one round ahead of the given one, when the program
    /// stopped while it counted ([`begin_cycle`](Self::begin_cycle), [`end_cycle`](Self::end_cycle))
    /// or before what that gave was stored. When it stopped in the middle of a cycle, the root
    /// [is unfinished](Self::is_unfinished).
    ///
    /// # Errors
    ///
    /// A [`RootProblem`]: the root stops, and nothing counts as deleted.
    pub fn open(path: &Path, record: RootRecord) -> Result<Self, RootProblem> {
        let (path, folder) = open_as(path, &record)?;
        match read_marker(&folder)? {
            Marker::Of(id, round) if id == record.id => {
                Self::found(path, folder, in_round(record, round)?)
            }
            Marker::Absent => Err(RootProblem::Unmarked),
            Marker::Of(..) | Marker::Foreign => Err(RootProblem::OtherMarker),
        }
    }

    /// Writes the marker again after [`RootProblem::Unmarked`], once the user has said the folder
    /// is as it should be.
    ///
    /// # Errors
    ///
    /// A [`RootProblem`]; a marker of something else is left alone.
    pub fn mark_again(path: &Path, record: RootRecord) -> Result<Self, RootProblem> {
        let (path, folder) = open_as(path, &record)?;
        let record = match read_marker(&folder)? {
            Marker::Of(id, round) if id == record.id => in_round(record, round)?,
            Marker::Absent => {
                write_marker(&folder, record.id, record.round, None)?;
                record
            }
            Marker::Of(..) | Marker::Foreign => return Err(RootProblem::OtherMarker),
        };
        Self::found(path, folder, record)
    }

    fn found(path: PathBuf, folder: Open, record: RootRecord) -> Result<Self, RootProblem> {
        Self::over(path, folder, record, !record.round.is_multiple_of(2))
    }

    /// Whether the last cycle of work here did not finish. A clone of the disk made in the middle
    /// of that cycle has the same round as the database, and lacks what was synced after it was
    /// made: nothing tells it from the root. So in the whole next cycle nothing counts as absent
    /// ([`NoAbsence::Unfinished`](crate::NoAbsence::Unfinished)): what the base has and the disk
    /// does not is brought back. A file the user deleted between the crash and that cycle comes
    /// back too, and can be deleted again.
    #[must_use]
    pub fn is_unfinished(&self) -> bool {
        self.is_unfinished
    }

    /// Counts one round further in the marker, and gives the record with it: before the first
    /// change of a cycle, to the files, to the base or at the provider. The record goes into the
    /// database before anything else is done. In a cycle that is under way already, or that follows
    /// one that [did not finish](Self::is_unfinished), nothing is counted.
    ///
    /// # Errors
    ///
    /// [`Error::Changed`] when the marker is not this root's any more: it was not touched, and
    /// [`still_there`](Self::still_there) says what is wrong. [`Error::Occupied`] when a file of
    /// the user's has the name the new marker is written under. [`Error::NoSpace`],
    /// [`Error::Denied`], [`Error::ReadOnly`], [`Error::Io`]. After an error the root is opened
    /// again before it is used.
    pub fn begin_cycle(&mut self) -> Result<RootRecord, Error> {
        if self.record.round.is_multiple_of(2) {
            self.count()?;
        }
        Ok(self.record)
    }

    /// Counts once more, after the base's last change of a cycle, and gives the record, which goes
    /// into the database at once. Then a clone of the disk made at any earlier moment is behind the
    /// database ([`RootProblem::Older`]).
    ///
    /// Also for a cycle that was stopped early: what counts is that the base holds what was done.
    /// After an [unfinished](Self::is_unfinished) one, only when each file the base has and the disk
    /// did not is back, or out of the base: from here on what is missing counts as deleted again.
    ///
    /// # Errors
    ///
    /// As for [`begin_cycle`](Self::begin_cycle).
    pub fn end_cycle(&mut self) -> Result<RootRecord, Error> {
        if !self.record.round.is_multiple_of(2) {
            self.count()?;
        }
        self.is_unfinished = false;
        Ok(self.record)
    }

    /// Says of the root at `path`, which nobody has open, that its last cycle did not finish: so in the next one
    /// [nothing there counts as absent](Self::is_unfinished). For whoever is about to do, or finds, something that
    /// takes files away which the user did not delete. It is on the disk when this returns. A folder without a marker
    /// is left alone: nothing is known of it, so nothing in it can look deleted.
    ///
    /// When a crash had kept the end of the last cycle from being stored as well, the root is
    /// [`Newer`](RootProblem::Newer) after this: it stops and gets a fresh base, and nothing is deleted then either.
    ///
    /// # Errors
    ///
    /// A [`RootProblem`]. What was to be done may not be done then.
    pub fn leave_unfinished(path: &Path) -> Result<(), RootProblem> {
        let folder = match sys::open_folder(path) {
            Ok(folder) => folder,
            Err(Errno::NOENT) => return Err(RootProblem::Missing),
            Err(Errno::NOTDIR | Errno::LOOP) => return Err(RootProblem::NotAFolder),
            Err(errno) => return Err(Error::os("open the sync folder", errno).into()),
        };
        match read_marker(&folder)? {
            Marker::Of(id, round) if round.is_multiple_of(2) && round < IMPLAUSIBLE => {
                Ok(write_marker(&folder, id, round + 1, Some(id))?)
            }
            Marker::Of(..) | Marker::Absent => Ok(()),
            Marker::Foreign => Err(RootProblem::OtherMarker),
        }
    }

    fn count(&mut self) -> Result<(), Error> {
        let round = self.record.round.checked_add(1).ok_or(Error::Io {
            what: "count a round",
            source: std::io::ErrorKind::InvalidData.into(),
        })?;
        write_marker(self.tree.fd(), self.record.id, round, Some(self.record.id))?;
        self.record.round = round;
        Ok(())
    }

    /// Looks whether the folder this root was opened from is still at its path, marked. Asked
    /// before a scan and after it: what a scan did not find counts as absent only when both say so.
    ///
    /// # Errors
    ///
    /// A [`RootProblem`].
    pub fn still_there(&self) -> Result<(), RootProblem> {
        let now = Self::open(&self.path, self.record)?;
        if now.tree.volume() == self.tree.volume() {
            Ok(())
        } else {
            Err(RootProblem::Replaced)
        }
    }

    /// The root's path, free of links.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What to keep to know it again.
    #[must_use]
    pub fn record(&self) -> RootRecord {
        self.record
    }

    /// The name the provider gives an item of `folder`, if it can be used there.
    ///
    /// # Errors
    ///
    /// A [`NameProblem`]: the item is reported and not synced.
    pub fn new_name(&self, folder: &RelPath, name: &str) -> Result<Name, NameProblem> {
        let name = Name::from_remote(name)?;
        if name.as_os_str().len() > self.name_max {
            return Err(NameProblem::TooLong);
        }
        if folder.is_root() && name.is_system_at_top() {
            return Err(NameProblem::System);
        }
        // Leaves room for our temporary names, which are made beside the file.
        let longest = name.as_os_str().len().max(TEMP_NAME_LEN);
        if self.full_len(folder) + 1 + longest > PATH_MAX {
            return Err(NameProblem::PathTooLong);
        }
        Ok(name)
    }

    /// The key two names share when the disk takes them for one, so that a folder here can hold only one of
    /// them: Windows' disks where they differ only in upper and lower case, a Mac's there too, unless it
    /// was made otherwise, and where they differ in how a letter is composed. `None` where a name is only
    /// ever itself, as on Linux.
    ///
    /// Names with one key may still be two to the disk, which has older tables of letters than this
    /// program; never the other way round for a letter in use. (A folder that was set apart from
    /// the sync folder it is in, as Linux and Windows can, is taken for what that one is. Nothing is
    /// overwritten there either: a rename onto something else is refused.)
    #[must_use]
    pub fn same_name_key(&self, name: &str) -> Option<String> {
        (self.same_names != SameNames::Bytes).then(|| self.same_names.key(name))
    }

    /// The length of the full path of `path`.
    pub(crate) fn full_len(&self, path: &RelPath) -> usize {
        self.path.as_os_str().len() + 1 + path.len()
    }

    /// What `path` is now; `None` when nothing is there.
    ///
    /// # Errors
    ///
    /// [`Error::NotAFolder`] when a part of the way is a link, [`Error::OtherFileSystem`],
    /// [`Error::Denied`], [`Error::Io`].
    pub fn look(&self, path: &RelPath) -> Result<Option<Item>, Error> {
        let found = match path.split() {
            None => Stat::of(self.tree.fd()),
            Some((folder, name)) => match self.folder(&folder) {
                Ok(folder) => return self.item_at(&folder, &name),
                Err(Error::NotFound) => return Ok(None),
                Err(error) => return Err(error),
            },
        };
        found
            .map(|stat| Some(stat.item(self.fs_id())))
            .during("look at an item")
    }

    pub(crate) fn fs_id(&self) -> u64 {
        self.record.identity.fs_id
    }

    /// The folder `path`, as a place to work from.
    pub(crate) fn folder(&self, path: &RelPath) -> Result<Open, Error> {
        self.tree.folder(path).during("open a folder")
    }

    /// The item called `name` in the opened `folder`.
    pub(crate) fn item_at(&self, folder: impl AsOpen, name: &Name) -> Result<Option<Item>, Error> {
        match self.tree.stat_at(folder, name.as_os_str()) {
            Ok(None) => Err(Error::OtherFileSystem),
            Ok(Some(stat)) => Ok(Some(stat.item(self.fs_id()))),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(Error::os("look at an item", errno)),
        }
    }

    /// The item called `name` in the opened `folder`, when it is the file `expected`, untouched.
    pub(crate) fn expect_file(
        &self,
        folder: impl AsOpen,
        name: &Name,
        expected: &crate::FileState,
    ) -> Result<(), Error> {
        match self.item_at(folder, name)? {
            None => Err(Error::Changed(Unexpected::Gone)),
            Some(Item::File(found)) if found.is_untouched(expected) => Ok(()),
            Some(item) if item.identity() == expected.identity => {
                Err(Error::Changed(Unexpected::Edited))
            }
            Some(_) => Err(Error::Changed(Unexpected::Other)),
        }
    }

    /// Writes a folder's names to the disk. A folder that may be changed but not read cannot be
    /// opened for that, so then the whole file system is written. Asked after a rename or a
    /// creation, so it fails with [`Error::Io`] only.
    pub(crate) fn sync_folder(&self, folder: impl AsOpen) -> Result<(), Error> {
        step("sync a folder").map_err(Error::late)?;
        sys::sync_names(folder, self.tree.fd())
            .during("write a folder to the disk")
            .map_err(Error::late)
    }

    /// The same root, one that has files on demand: a file whose content is not on this computer is told as the
    /// file it is, with the size and time it shows, and [`rename`](Self::rename) moves it. Without this it is
    /// [`Item::Special`], like another cloud's.
    ///
    /// Whoever asks for this has to ask the system of each file whether its content is here before anything else is
    /// done with it. It is never read or hashed here: [`open_file`](Self::open_file) says that it is no file. Only
    /// Windows says such a thing at all; elsewhere this changes nothing.
    #[must_use]
    #[cfg_attr(not(windows), allow(unused_mut, reason = "Windows' own changes it"))]
    pub fn with_online_only(mut self) -> Self {
        #[cfg(windows)]
        self.tree.take_elsewhere_for_files();
        self
    }

    /// The same root, where every file that [`place`](Self::place) and [`replace`](Self::replace) give a name has no write
    /// permission: what it is synced with takes no changes. Windows' read-only files cannot be renamed or replaced by
    /// the programs that expect to, so there this changes nothing.
    #[must_use]
    pub fn without_writing(self) -> Self {
        Self {
            is_without_writing: true,
            ..self
        }
    }

    /// The same root, never using `openat2`: as under our systemd unit's filter.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn without_openat2(mut self) -> Self {
        self.tree.forbid_openat2();
        self
    }
}

/// The length of a [`TempName`].
const TEMP_NAME_LEN: usize = crate::name::TEMP_PREFIX.len() + 32;

/// `record` with the marker's round, when the two belong together.
fn in_round(record: RootRecord, round: u64) -> Result<RootRecord, RootProblem> {
    if round < record.round {
        Err(RootProblem::Older)
    } else if round - record.round > 1 {
        Err(RootProblem::Newer)
    } else {
        Ok(RootRecord { round, ..record })
    }
}

/// A marker of its own for `folder`, in the place of `old`.
fn new_marker(folder: &Open, old: Option<RootId>) -> Result<(RootId, u64), Error> {
    let id = RootId::new()?;
    write_marker(folder, id, 0, old)?;
    Ok((id, 0))
}

/// Whether the folder `here` is the root `original` itself, and not a copy with the same marker. A
/// clone of the whole disk has the same inodes, birth times and UUID, but is behind. A snapshot of
/// a Btrfs subvolume has them too, and may be as far: the id of its file system is another
/// (`stable_id`: where that id stays the same after a restart).
fn is_original(original: &RootRecord, here: &RootRecord, stable_id: bool) -> bool {
    let (now, bound) = (here.identity, original.identity);
    (now.inode, now.birth) == (bound.inode, bound.birth)
        && (!stable_id || now.fs_id == bound.fs_id)
        && here
            .disk
            .zip(original.disk)
            .is_none_or(|(one, two)| one == two)
        && here.round >= original.round
}

fn disk_of(folder: &Open, file_system: &FileSystem) -> Option<DiskId> {
    sys::disk_uuid(folder, file_system).map(DiskId)
}

fn usable(folder: &Open) -> Result<FileSystem, RootProblem> {
    let file_system = FileSystem::of(folder).during("read the file system")?;
    match file_system.kind {
        Kind::Good { .. } | Kind::Volatile => Ok(file_system),
        Kind::Remote | Kind::Unsuitable => Err(RootProblem::FileSystem(file_system.name)),
    }
}

/// The folder at `path`, when it is the one of `record`.
fn open_as(path: &Path, record: &RootRecord) -> Result<(PathBuf, Open), RootProblem> {
    // The way to the root may hold links (`/home` can be one); the root itself may not.
    let problem = |errno: Errno| match errno {
        Errno::NOENT => RootProblem::Missing,
        Errno::NOTDIR | Errno::LOOP => RootProblem::NotAFolder,
        errno => Error::os("open the sync folder", errno).into(),
    };
    let folder = sys::open_folder(path).map_err(problem)?;
    let resolved = sys::resolved(path)
        .map_err(|error| problem(Errno::from_io_error(&error).unwrap_or(Errno::IO)))?;
    let stat = Stat::of(&folder).during("read the sync folder")?;
    let bound = record.identity;
    if (stat.inode, stat.birth) != (bound.inode, bound.birth) {
        return Err(RootProblem::Replaced);
    }
    let file_system = usable(&folder)?;
    if file_system.kind == (Kind::Good { stable_id: true }) && file_system.id != bound.fs_id {
        return Err(RootProblem::Replaced);
    }
    // Unknown on one side (another kernel) proves nothing; the marker's round still does.
    if let (Some(now), Some(bound)) = (disk_of(&folder, &file_system), record.disk)
        && now != bound
    {
        return Err(RootProblem::Replaced);
    }
    if sys::others_can_write(&folder, &stat).during("read the sync folder's permissions")? {
        return Err(RootProblem::OthersWrite);
    }
    // The resolved path has to lead to the folder that was opened.
    let again = sys::open_folder(&resolved).map_err(problem)?;
    let again = Stat::of(&again).during("read the sync folder")?;
    if (again.volume, again.inode) != (stat.volume, stat.inode) {
        return Err(RootProblem::Replaced);
    }
    Ok((resolved, folder))
}

fn read_marker(folder: impl AsOpen) -> Result<Marker, Error> {
    Ok(match read_ours(folder, MARKER)? {
        None => Marker::Absent,
        Some((_, text)) => {
            parse_marker(&text).map_or(Marker::Foreign, |(id, round)| Marker::Of(id, round))
        }
    })
}

/// What is under one of our names in the root: its state and the beginning of its content, enough
/// to know a marker. What is no regular file has no content that could be one.
fn read_ours(folder: impl AsOpen, name: &str) -> Result<Option<(Stat, Vec<u8>)>, Error> {
    let no_marker = b"no file".to_vec();
    let folder = sys::borrow(&folder);
    let found = match Stat::at(folder, OsStr::new(name)) {
        Ok(found) if found.is_file() => found,
        Ok(found) => return Ok(Some((found, no_marker))),
        Err(Errno::NOENT) => return Ok(None),
        Err(errno) => return Err(Error::os("look at the marker", errno)),
    };
    let file = match sys::open_regular(folder, OsStr::new(name)) {
        Ok(file) => file,
        Err(Errno::NOENT) => return Ok(None),
        Err(Errno::LOOP | Errno::NXIO) => return Ok(Some((found, no_marker))),
        Err(errno) => return Err(Error::os("open the marker", errno)),
    };
    let stat = Stat::of(&file).during("read the marker")?;
    if !stat.is_file() {
        return Ok(Some((stat, no_marker)));
    }
    let mut text = Vec::new();
    File::from(file)
        .take(1024)
        .read_to_end(&mut text)
        .during("read the marker")?;
    Ok(Some((stat, text)))
}

/// Only a whole marker is one: it gets its name when it is written and on the disk.
fn parse_marker(text: &[u8]) -> Option<(RootId, u64)> {
    let numbers = std::str::from_utf8(text)
        .ok()?
        .strip_prefix(MARKER_HEAD)?
        .strip_suffix(MARKER_TAIL)?;
    let (id, round) = numbers.split_once(' ')?;
    let id = RootId(u128::from_str_radix(id, 16).ok()?);
    let round = u64::from_str_radix(round, 16).ok()?;
    // The parser takes other ways to write a number too.
    (id.marker(round).as_bytes() == text).then_some((id, round))
}

/// Whether a file under the name of a marker being written is one a crash left: a marker, or the
/// beginning of one (or as many zeros, which some file systems show of what was not written in
/// time) that has no other name.
fn is_left_over(stat: &Stat, text: &[u8]) -> bool {
    let whole = RootId(0).marker(0);
    let begins = |(at, byte): (usize, &u8)| {
        let digit = |at: usize| {
            let at = at.wrapping_sub(MARKER_HEAD.len());
            at < 32 || (33..49).contains(&at)
        };
        *byte == 0
            || whole.as_bytes().get(at) == Some(byte)
            || (digit(at) && matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    };
    parse_marker(text).is_some()
        || (stat.is_file()
            && stat.links == 1
            && text.len() <= whole.len()
            && stat.size == text.len() as u64
            && text.iter().enumerate().all(begins))
}

fn our_name(name: &str) -> Result<Name, Error> {
    Name::from_disk(name).map_err(|_| Error::Name)
}

fn remove_ours(folder: impl AsOpen, name: &str) -> Result<(), Error> {
    sys::remove(folder, &our_name(name)?).during("remove a file of ours")
}

/// Removes what a crash left under `name`; [`Error::Occupied`] when it is something else.
fn clear(folder: impl AsOpen, name: &str) -> Result<(), Error> {
    let folder = sys::borrow(&folder);
    match read_ours(folder, name)? {
        None => Ok(()),
        Some((stat, text)) if is_left_over(&stat, &text) => remove_ours(folder, name),
        Some(_) => Err(Error::Occupied),
    }
}

/// Creates the empty file `name`, which nothing has.
fn create_ours(folder: impl AsOpen, name: &str) -> Result<File, Error> {
    sys::create_new(folder, &our_name(name)?).during("create a file in the sync folder")
}

/// Writes the marker: whole and on the disk under another name first, then renamed. With
/// `replacing` it takes the place of the marker with that number; anything else that has the
/// name stays.
fn write_marker(
    folder: impl AsOpen,
    id: RootId,
    round: u64,
    replacing: Option<RootId>,
) -> Result<(), Error> {
    let folder = sys::borrow(&folder);
    let (new, marker) = (our_name(MARKER_NEW)?, our_name(MARKER)?);
    clear(folder, MARKER_NEW)?;
    step("create the marker")?;
    let mut file = create_ours(folder, MARKER_NEW)?;
    step("write the marker")?;
    file.write_all(id.marker(round).as_bytes())
        .and_then(|()| sys::sync_file(&file).map_err(Into::into))
        .during("write the marker")?;
    step("place the marker")?;
    if let Some(replaced) = replacing {
        take_the_markers_place(folder, &new, &marker, replaced)?;
    } else {
        rename_new(folder, &new, folder, marker.as_os_str()).map_err(|errno| match errno {
            Errno::EXIST => Error::Changed(Unexpected::Other),
            errno => Error::os("place the marker", errno),
        })?;
    }
    step("write the marker's name to the disk")?;
    sys::sync_names(folder, folder).during("write a folder to the disk")
}

/// Puts the new marker in the place of the one with the number `replaced`; anything else that has the name stays.
#[cfg(unix)]
fn take_the_markers_place(
    folder: sys::Borrowed<'_>,
    new: &Name,
    marker: &Name,
    replaced: RootId,
) -> Result<(), Error> {
    let swap = || {
        sys::exchange(folder, new, marker).map_err(|errno| match errno {
            Errno::NOENT => Error::Changed(Unexpected::Gone),
            errno => Error::os("place the marker", errno),
        })
    };
    swap()?;
    step("look at the old marker")?;
    let old = read_ours(folder, MARKER_NEW)?.and_then(|(_, text)| parse_marker(&text));
    if old.is_none_or(|(old, _)| old != replaced) {
        // Something else had taken the name.
        swap()?;
        clear(folder, MARKER_NEW)?;
        return Err(Error::Changed(Unexpected::Other));
    }
    remove_ours(folder, MARKER_NEW)?;
    Ok(())
}

/// The same where two names cannot be exchanged at once: a crash between the steps would leave the root without a
/// marker, and it would stop. So the old marker is replaced in one step, right after it was seen to be ours. A file
/// that gets this name of ours in the moment between the two is lost.
#[cfg(windows)]
fn take_the_markers_place(
    folder: sys::Borrowed<'_>,
    new: &Name,
    marker: &Name,
    replaced: RootId,
) -> Result<(), Error> {
    let is_ours = match read_ours(folder, MARKER)? {
        None => Err(Unexpected::Gone),
        Some((_, text)) => match parse_marker(&text) {
            Some((old, _)) if old == replaced => Ok(()),
            _ => Err(Unexpected::Other),
        },
    };
    if let Err(why) = is_ours {
        clear(folder, MARKER_NEW)?;
        return Err(Error::Changed(why));
    }
    sys::replace_ours(folder, new, marker).during("place the marker")
}

/// Tries, on two empty files of our own, the renames every later operation relies on.
fn try_renames(folder: &Open) -> Result<(), Error> {
    clear(folder, MARKER_NEW)?;
    clear(folder, MARKER_TRY)?;
    step("create a file to try")?;
    create_ours(folder, MARKER_NEW)?;
    step("create another file to try")?;
    let tried = create_ours(folder, MARKER_TRY).and_then(|_| {
        let result = renames_work(folder, &our_name(MARKER_NEW)?, &our_name(MARKER_TRY)?);
        step("remove the files that were tried")?;
        remove_ours(folder, MARKER_TRY).and(result)
    });
    remove_ours(folder, MARKER_NEW).and(tried)
}

fn renames_work(folder: &Open, one: &Name, two: &Name) -> Result<(), Error> {
    let unsupported = |errno| match errno {
        Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP => Error::Unsupported,
        errno => Error::os("rename a file", errno),
    };
    // Windows has none, and makes one of renames that replace nothing.
    #[cfg(unix)]
    sys::exchange(folder, one, two).map_err(unsupported)?;
    match rename_new(folder, one, folder, two.as_os_str()) {
        Err(Errno::EXIST) => Ok(()),
        // It would have replaced a file.
        Ok(()) => Err(Error::Unsupported),
        Err(errno) => Err(unsupported(errno)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_marker_is_read_back_and_nothing_else_is() {
        let id = RootId::new().unwrap();
        let text = id.marker(7);
        assert_eq!(parse_marker(text.as_bytes()), Some((id, 7)));
        assert_eq!(RootId::from_bytes(id.to_bytes()), id);
        let not = |text: &[u8]| assert_eq!(parse_marker(text), None);
        for end in 0..text.len() {
            not(&text.as_bytes()[..end]);
        }
        not(&[0; 60]);
        not(b"my notes");
        not(format!("{text}x").as_bytes());
        not(text.to_uppercase().as_bytes());
        not(text.replace(" 0", " +").as_bytes());
    }

    #[test]
    fn only_what_a_crash_left_is_taken_for_it() {
        let mut stat = Stat::of(tempfile::tempfile().unwrap()).unwrap();
        stat.links = 1;
        let text = RootId::new().unwrap().marker(u64::MAX);
        let mut left = |text: &[u8], links| {
            stat.size = text.len() as u64;
            stat.links = links;
            is_left_over(&stat, text)
        };
        for end in 0..=text.len() {
            assert!(left(&text.as_bytes()[..end], 1), "cut at {end}");
        }
        assert!(left(&[0; 60], 1));
        // It has another name, which may be the user's.
        assert!(!left(b"", 2));
        assert!(!left(&text.as_bytes()[..60], 2));
        // Only a name of a whole marker is lost.
        assert!(left(text.as_bytes(), 2));
        assert!(!left(b"my notes", 1));
        assert!(!left(&[0; 1000], 1));
        assert!(!left(format!("{text}and my notes").as_bytes(), 1));
    }

    #[test]
    fn the_root_itself_is_told_from_its_copies() {
        let original = RootRecord {
            identity: Identity {
                fs_id: 1,
                inode: 2,
                birth: crate::Timestamp::new(3, 4),
            },
            id: RootId(5),
            disk: Some(DiskId([6; 16])),
            round: 8,
        };
        assert!(is_original(&original, &original, true));
        let ahead = RootRecord {
            round: 9,
            ..original
        };
        assert!(is_original(&original, &ahead, true));
        assert!(!is_original(&ahead, &original, true), "a clone");
        let elsewhere = |fs_id, inode| RootRecord {
            identity: Identity {
                fs_id,
                inode,
                ..original.identity
            },
            ..original
        };
        assert!(!is_original(&original, &elsewhere(1, 7), true), "a copy");
        let snapshot = elsewhere(7, 2);
        assert!(!is_original(&original, &snapshot, true), "a snapshot");
        // XFS after a restart.
        assert!(is_original(&original, &snapshot, false));
        let disk = |disk| RootRecord { disk, ..original };
        assert!(!is_original(&original, &disk(Some(DiskId([7; 16]))), true));
        assert!(is_original(&original, &disk(None), true));
    }

    #[test]
    fn a_temporary_name_has_the_length_paths_leave_room_for() {
        let name = crate::TempName::new().unwrap();
        assert_eq!(name.as_name().as_os_str().len(), TEMP_NAME_LEN);
    }
}
