//! Moving the files of a sync folder into its storage folder, beside it on the same disk, and back.
//!
//! The folder itself is renamed, so nothing in it is copied and nothing can be left half done: its files are at
//! one place or at the other. What is to be done is in the account file before anything here is called
//! ([`Step`](crate::syncing::record::Step)), and every function here first looks where the folder is, by what it
//! was known by when it was bound. So each can be called again after a crash at any point, and then finishes.
//!
//! - Nothing is ever put over anything: a name that is taken is an error, or for the user's own files another name
//!   is taken.
//! - Nothing of the user's is deleted. What is taken away is an online-only file without one byte in it, and the
//!   empty place of the mount, which holds only what Asya Drive put there.
//! - A folder on another file system than the place beside it is not moved.
//! - What is mounted inside the folder, also another folder of the same disk, is not the folder's: nothing in it is
//!   touched.
//! - A mark counts only where the state database knows it. One that came with a file, from an archive or a backup, is
//!   taken away, and the file stays as it is.
//!
//! Everything here **blocks**.

use std::{
    collections::HashMap,
    ffi::{CStr, CString, OsStr, OsString},
    fs::File,
    io,
    os::{
        fd::{AsFd as _, BorrowedFd, OwnedFd},
        unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    },
    path::{Path, PathBuf},
};

use asya_drive_local::{Name, RelPath, RootProblem, SyncRoot, Trash};
use asya_drive_vfs::{
    Marked, NOTE, PlaceProblem, damage, is_mounted, open_content, prepare, read, strip,
};
use rustix::{
    fs::{
        AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, Statx, StatxFlags, fstat, openat,
        renameat_with, statx, syncfs, unlinkat,
    },
    io::Errno,
};
use tracing::{debug, info, warn};

use super::{Leaves, Trouble};
use crate::syncing::record::{FolderRecord, Step, Storage};

/// How many names are tried beside a folder before it is given up.
const NAMES: u32 = 99;

/// The files that are online only, as the state database knows them: the number of each on the disk, and the version it
/// stands for.
pub(crate) type Known = HashMap<u64, String>;

/// The longest name of a folder, in bytes.
const NAME_BYTES: usize = 255;

/// The storage folder is the user's alone: what is online only looks empty in it.
const PRIVATE: Mode = Mode::RWXU;

/// What a file is called while it is looked at for the last time before it is taken away. Should that be the last
/// thing done before a crash, the next run finds it like any other.
const ASIDE: &str = ".asya-drive-aside-";

fn disk(what: &'static str) -> impl FnOnce(Errno) -> Trouble {
    move |errno| Trouble::Disk {
        what,
        source: errno.into(),
    }
}

/// A point at which a test ends the work as a crash would.
#[cfg(test)]
fn step(name: &'static str) -> Result<(), Trouble> {
    super::tests::crash::at(name)
}

/// A point at which a test ends the work as a crash would. Outside tests it does nothing.
#[cfg(not(test))]
#[expect(clippy::unnecessary_wraps, reason = "in tests it can end the work")]
fn step(_: &'static str) -> Result<(), Trouble> {
    Ok(())
}

/// A free place for the files of `folder`: a hidden folder beside it. Nothing is made or moved yet.
pub(crate) fn choose(folder: &FolderRecord) -> Result<Storage, Trouble> {
    let place = folder.folder();
    let record = folder.root().ok_or(Trouble::Missing)?;
    if !is_there(place, &record)? {
        return Err(Trouble::Missing);
    }
    let (Some(name), Some(parent)) = (place.file_name(), place.parent()) else {
        return Err(Trouble::NotMovable);
    };
    if !is_beneath(place, parent)? {
        return Err(Trouble::NotMovable);
    }
    let opened = open_folder(place)?;
    let mode = fstat(&opened).map_err(disk("read the folder's permissions"))?;
    let mut names = Vec::new();
    for number in 1..=NAMES {
        let mut hidden = OsString::from(".");
        hidden.push(name);
        hidden.push(if number == 1 {
            " (Asya Drive)".to_owned()
        } else {
            format!(" (Asya Drive {number})")
        });
        names.push(hidden);
    }
    // Where the folder's own name leaves no room for more.
    names.push(format!(".asya-drive-{}", folder.marker).into());
    for name in names {
        if name.len() > NAME_BYTES {
            continue;
        }
        let path = parent.join(name);
        let is_free = match rustix::fs::lstat(&path) {
            Err(Errno::NOENT) => true,
            Ok(_) => false,
            Err(errno) => return Err(disk("look for a place for the files")(errno)),
        };
        // The record is text, and as long as the interface can carry.
        let text = path.to_str().filter(|_| is_free).map(str::to_owned);
        if let Some(path) = text {
            let storage = Storage {
                path,
                step: Step::Into,
                mode: mode.st_mode & 0o7777,
            };
            let mut with = folder.clone();
            with.storage = Some(storage.clone());
            if with.is_valid() {
                return Ok(storage);
            }
        }
    }
    Err(Trouble::Taken(place.to_owned()))
}

/// Whether `folder` is an ordinary folder of the mount its parent is on: the top of a disk cannot be renamed.
pub(super) fn is_beneath(folder: &Path, parent: &Path) -> Result<bool, Trouble> {
    let of = |path: &Path| {
        statx(CWD, path, AtFlags::SYMLINK_NOFOLLOW, StatxFlags::MNT_ID)
            .map_err(disk("look at the folder's disk"))
    };
    let (folder, parent) = (of(folder)?, of(parent)?);
    Ok(is_same_mount(&folder, &parent).unwrap_or_else(|| is_same_device(&folder, &parent)))
}

/// Whether two are of one mount; `None` when the kernel does not say.
fn is_same_mount(one: &Statx, other: &Statx) -> Option<bool> {
    let knows = |stat: &Statx| stat.stx_mask & StatxFlags::MNT_ID.bits() != 0;
    (knows(one) && knows(other)).then_some(one.stx_mnt_id == other.stx_mnt_id)
}

fn is_same_device(one: &Statx, other: &Statx) -> bool {
    (one.stx_dev_major, one.stx_dev_minor) == (other.stx_dev_major, other.stx_dev_minor)
}

/// Whether nothing was moved yet: the folder is at its own place.
pub(crate) fn is_in_place(folder: &FolderRecord) -> Result<bool, Trouble> {
    is_there(folder.folder(), &folder.root().ok_or(Trouble::Missing)?)
}

/// Moves the files into the storage folder and takes every mark from them that did not come from us: a file with one
/// counts as one without content. There are no `known` ones before this was done once. Everything is on the disk when
/// this returns.
///
/// Files with [`own_marks`](FolderRecord::own_marks) lay in the open, where nothing kept a program from writing into an
/// online-only one. What is in such a file is kept under a name of its own, as the next download would write over it.
pub(crate) fn into_storage(folder: &FolderRecord, known: &Known) -> Result<(), Trouble> {
    let (storage, record) = parts(folder)?;
    let (from, to) = (folder.folder(), storage.folder());
    if is_there(to, &record)? {
        debug!("the files are in the storage folder already");
        // Moved right before a crash, maybe, and not on the disk yet.
        sync_above(to)?;
    } else if is_there(from, &record)? {
        step("before the rename")?;
        rename(from, to)?;
    } else {
        return Err(Trouble::Missing);
    }
    step("after the rename")?;
    let opened = open_folder(to)?;
    rustix::fs::fchmod(&opened, PRIVATE).map_err(disk("close the storage folder to others"))?;
    step("before the marks")?;
    let mut stripped = 0_u64;
    walk(opened, &mut |found: &Found<'_>| {
        if !matches!(found.kind, FileType::RegularFile | FileType::Directory) {
            return Ok(false);
        }
        let Some(file) = found.open()? else {
            return Ok(false);
        };
        let is_ours = match read(&file).map_err(|error| system("read a file's mark", error))? {
            Marked::OnlineOnly(mark) => {
                let stat = fstat(&file).map_err(disk("look at a file"))?;
                // One without content is ours whatever the version: it is not the user's empty file.
                let version = known.get(&stat.st_ino);
                let is_ours =
                    version.is_some_and(|version| stat.st_size == 0 || version == mark.version());
                let is_file = found.kind == FileType::RegularFile;
                if is_ours && is_file && stat.st_size > 0 && folder.own_marks {
                    keep_content(found, &file)?;
                }
                is_ours
            }
            Marked::No | Marked::Damaged => false,
        };
        if !is_ours && strip(&file).map_err(|error| system("take a foreign mark away", error))? {
            stripped += 1;
        }
        Ok(false)
    })?;
    if stripped > 0 {
        info!(
            stripped,
            "files came into a storage folder with marks of another one, which were taken away"
        );
    }
    // Before the caller writes down that they are there.
    sync_all(to)?;
    step("after the marks")
}

/// Moves the files back to the folder's own place. Every one of them has to be on this computer, and the folder is
/// not shown any more. A mark that is not `known` is no reason to stay: it is taken away. Where they are then.
pub(crate) fn back(folder: &FolderRecord, known: &Known) -> Result<PathBuf, Trouble> {
    let (storage, record) = parts(folder)?;
    let (place, from) = (folder.folder(), storage.folder());
    if is_there(from, &record)? {
        let mut online = false;
        walk(open_folder(from)?, &mut |found: &Found<'_>| {
            if found.kind == FileType::RegularFile
                && let Some(file) = found.open()?
            {
                let marked = read(&file).map_err(|error| system("read a file's mark", error))?;
                let stat = fstat(&file).map_err(disk("look at a file"))?;
                match marked {
                    Marked::No => {}
                    // Also with another version than the one that is known: its content is not here.
                    Marked::OnlineOnly(_) if known.contains_key(&stat.st_ino) => online = true,
                    Marked::OnlineOnly(_) | Marked::Damaged => {
                        strip(&file).map_err(|error| system("take a foreign mark away", error))?;
                    }
                }
            }
            Ok(false)
        })?;
        if online {
            return Err(Trouble::StillOnline);
        }
        // The last writes are on the disk before anybody finds the files at their place.
        sync_all(from)?;
        clear(place)?;
        step("the place is free")?;
        rename(from, place)?;
        step("after the way back")?;
    } else if is_there(place, &record)? {
        sync_above(place)?;
    } else {
        return Err(Trouble::Missing);
    }
    open_up(place, storage)?;
    step("the permissions are back")?;
    Ok(place.to_owned())
}

/// Moves the files back without those that are online only, which nobody could download any more, and says where
/// they are now: at the folder's own place, or beside it when something else is there. What had come of a file that
/// was being downloaded goes to `trash`, or stays under a name that says so.
///
/// Only a mark that is `known` says that a file is online only; one that is not came with the file, and is taken away.
/// Without the state database (`None`) nobody can tell the two apart. Then an empty file with a mark is taken for one
/// of ours, and whatever has a byte in it stays in the folder.
pub(crate) fn leave(
    folder: &FolderRecord,
    known: Option<&Known>,
    trash: &Trash,
) -> Result<PathBuf, Trouble> {
    let (storage, record) = parts(folder)?;
    let (place, from) = (folder.folder(), storage.folder());
    if !is_there(from, &record)? {
        let found = outside(place, &record)?.ok_or(Trouble::Missing)?;
        if folder.own_marks {
            // Somebody put them there, and they never came into the new storage folder.
            clean(&found, folder, known, trash)?;
            sync_all(&found)?;
        }
        sync_above(&found)?;
        open_up(&found, storage)?;
        return Ok(found);
    }
    clean(from, folder, known, trash)?;
    sync_all(from)?;
    step("cleaned")?;
    let to = match clear(place) {
        Ok(()) => {
            step("the place is free")?;
            rename(from, place).map(|()| place.to_owned())
        }
        Err(trouble) => Err(trouble),
    };
    let to = match to {
        // Something of the user's is in the way. Their files must not stay hidden for that.
        Err(Trouble::Taken(_)) => {
            let mut result = Err(Trouble::Taken(place.to_owned()));
            for other in beside(place) {
                result = rename(from, &other).map(|()| other);
                if !matches!(result, Err(Trouble::Taken(_))) {
                    break;
                }
            }
            result?
        }
        to => to?,
    };
    step("after the way back")?;
    open_up(&to, storage)?;
    step("the permissions are back")?;
    Ok(to)
}

/// Where the folder that was bound as `record` is when it is not in its storage folder: at its own `place`, or beside
/// that.
fn outside(
    place: &Path,
    record: &asya_drive_local::RootRecord,
) -> Result<Option<PathBuf>, Trouble> {
    let mut places = std::iter::once(place.to_owned()).chain(beside(place));
    let found = places.find_map(|place| match is_there(&place, record) {
        Ok(true) => Some(Ok(place)),
        Ok(false) => None,
        Err(trouble) => Some(Err(trouble)),
    });
    found.transpose()
}

/// Where the files are now, whatever was written down last.
fn find(folder: &FolderRecord) -> Result<PathBuf, Trouble> {
    let (storage, record) = parts(folder)?;
    if is_there(storage.folder(), &record)? {
        return Ok(storage.folder().to_owned());
    }
    outside(folder.folder(), &record)?.ok_or(Trouble::Missing)
}

/// A file with a mark and without content that is not among the `known` ones: the last thing a run did before it was cut
/// off can have been to make it, or it came with its mark from elsewhere.
pub(crate) struct Unrecorded {
    /// Its number on the disk.
    pub(crate) inode: u64,
    /// The item it stands for, and the version of that.
    pub(crate) item: String,
    pub(crate) version: String,
}

/// Every [`Unrecorded`] file of the folder. One that stands for an empty file is whole, and not among them.
pub(crate) fn unrecorded(folder: &FolderRecord, known: &Known) -> Result<Vec<Unrecorded>, Trouble> {
    let mut all = Vec::new();
    walk(open_folder(&find(folder)?)?, &mut |found: &Found<'_>| {
        if found.kind != FileType::RegularFile {
            return Ok(false);
        }
        let Some(file) = found.open()? else {
            return Ok(false);
        };
        if let Marked::OnlineOnly(mark) =
            read(&file).map_err(|error| system("read a file's mark", error))?
        {
            let stat = fstat(&file).map_err(disk("look at a file"))?;
            if stat.st_size == 0 && mark.size() > 0 && !known.contains_key(&stat.st_ino) {
                all.push(Unrecorded {
                    inode: stat.st_ino,
                    item: mark.item().to_owned(),
                    version: mark.version().to_owned(),
                });
            }
        }
        Ok(false)
    })?;
    Ok(all)
}

/// Takes the online-only files `those` out of the folder, which is not shown.
pub(crate) fn take_out(folder: &FolderRecord, those: &Known) -> Result<(), Trouble> {
    let from = find(folder)?;
    walk(open_folder(&from)?, &mut |found: &Found<'_>| {
        if found.kind != FileType::RegularFile {
            return Ok(false);
        }
        let Some(file) = found.open()? else {
            return Ok(false);
        };
        let marked = read(&file).map_err(|error| system("read a file's mark", error))?;
        let stat = fstat(&file).map_err(disk("look at a file"))?;
        let is_empty = matches!(marked, Marked::OnlineOnly(_)) && stat.st_size == 0;
        if is_empty && those.contains_key(&stat.st_ino) {
            return take_away(found);
        }
        Ok(false)
    })?;
    sync_all(&from)
}

/// What [`leave`] would take out of the folder, as online only. Nothing changes.
pub(crate) fn online_only(folder: &FolderRecord, known: Option<&Known>) -> Result<Leaves, Trouble> {
    let (mut files, mut bytes) = (0_u64, 0_u64);
    let unreadable = walk(open_folder(&find(folder)?)?, &mut |found: &Found<'_>| {
        if found.kind != FileType::RegularFile {
            return Ok(false);
        }
        let Some(file) = found.open()? else {
            return Ok(false);
        };
        if let Marked::OnlineOnly(mark) =
            read(&file).map_err(|error| system("read a file's mark", error))?
        {
            let stat = fstat(&file).map_err(disk("look at a file"))?;
            let size = u64::try_from(stat.st_size).unwrap_or_default();
            let fate = fate(known, stat.st_ino, size, (mark.version(), mark.size()));
            if !matches!(fate, Fate::Stays) {
                files += 1;
                bytes = bytes.saturating_add(mark.size());
            }
        }
        Ok(false)
    })?;
    Ok(Leaves {
        files,
        bytes: Some(bytes),
        unreadable,
    })
}

/// How many files the folder has, online-only ones included: the user sees them all.
pub(crate) fn count(folder: &FolderRecord) -> Result<u64, Trouble> {
    let mut files = 0;
    walk(open_folder(folder.files())?, &mut |found: &Found<'_>| {
        let is_ours = found.name.to_bytes().starts_with(b".asya-drive-");
        files += u64::from(found.kind == FileType::RegularFile && !is_ours);
        Ok(false)
    })?;
    Ok(files)
}

fn parts(folder: &FolderRecord) -> Result<(&Storage, asya_drive_local::RootRecord), Trouble> {
    let storage = folder.storage.as_ref().ok_or(Trouble::Missing)?;
    Ok((storage, folder.root().ok_or(Trouble::Missing)?))
}

/// Whether the folder that was bound as `record` is at `path`, whatever became of its marker. One that has another
/// marker by now, or none that can be read, is still the folder with the user's files.
fn is_there(path: &Path, record: &asya_drive_local::RootRecord) -> Result<bool, Trouble> {
    match SyncRoot::open(path, *record) {
        // Who it is was looked at before these: they are of the very folder.
        Ok(_)
        | Err(
            RootProblem::Unmarked
            | RootProblem::Older
            | RootProblem::Newer
            | RootProblem::OtherMarker
            | RootProblem::OthersWrite,
        ) => Ok(true),
        Err(RootProblem::Unreadable(error)) => {
            Err(system("look at the sync folder", io::Error::other(error)))
        }
        Err(_) => Ok(false),
    }
}

fn system(what: &'static str, source: io::Error) -> Trouble {
    Trouble::Disk { what, source }
}

fn open_folder(path: &Path) -> Result<OwnedFd, Trouble> {
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::open(path, how, Mode::empty()).map_err(disk("open the folder"))
}

/// Makes what was the storage folder, at `path` now, an ordinary folder with the permissions it had.
fn open_up(path: &Path, storage: &Storage) -> Result<(), Trouble> {
    let folder = open_folder(path)?;
    strip(&folder).map_err(|error| system("make the folder an ordinary one", error))?;
    rustix::fs::fchmod(&folder, Mode::from_raw_mode(storage.mode))
        .map_err(disk("give the folder its permissions back"))
}

/// Renames a folder within its parent, over nothing. It is on the disk when this returns.
fn rename(from: &Path, to: &Path) -> Result<(), Trouble> {
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => {}
        Err(Errno::EXIST | Errno::NOTEMPTY) => return Err(Trouble::Taken(to.to_owned())),
        // A file system that cannot promise to replace nothing says so with the third.
        Err(Errno::XDEV | Errno::BUSY | Errno::INVAL) => return Err(Trouble::NotMovable),
        Err(errno) => return Err(disk("move the folder")(errno)),
    }
    sync_above(to)
}

/// Has the name of the folder at `path` on the disk.
fn sync_above(path: &Path) -> Result<(), Trouble> {
    let parent = path.parent().ok_or(Trouble::NotMovable)?;
    // The way to it can hold links.
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let parent = rustix::fs::open(parent, how, Mode::empty()).map_err(disk("open the folder"))?;
    rustix::fs::fsync(parent).map_err(disk("write the move to the disk"))
}

/// Has everything in the folder at `path` on the disk, and with it all else on that.
fn sync_all(path: &Path) -> Result<(), Trouble> {
    syncfs(open_folder(path)?).map_err(disk("write the files to the disk"))?;
    step("all is on the disk")
}

/// Takes away the empty place a folder was shown at whose files are nowhere any more.
pub(crate) fn free(place: &Path) -> Result<(), Trouble> {
    clear(place)
}

/// Takes away the empty place the folder was shown at. It has to be proved ours first, and what anybody else put
/// there keeps it.
fn clear(place: &Path) -> Result<(), Trouble> {
    match rustix::fs::lstat(place) {
        Err(Errno::NOENT) => return Ok(()),
        // While something is mounted there, also a mount that is dead.
        Err(Errno::NOTCONN) => return Err(Trouble::Shown),
        Err(errno) => return Err(disk("look at the folder's place")(errno)),
        Ok(_) => {}
    }
    if is_mounted(place).map_err(|error| system("read which folders are mounted", error))? {
        return Err(Trouble::Shown);
    }
    let taken = || Trouble::Taken(place.to_owned());
    match prepare(place, "") {
        Ok(()) => {}
        Err(PlaceProblem::Prepare(error)) => {
            return Err(system("free the folder's place", error));
        }
        Err(_) => return Err(taken()),
    }
    step("the place is proved")?;
    let opened = open_folder(place)?;
    rustix::fs::fchmod(&opened, PRIVATE).map_err(disk("free the folder's place"))?;
    match unlinkat(&opened, NOTE, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(errno) => return Err(disk("free the folder's place")(errno)),
    }
    step("the note is gone")?;
    match rustix::fs::rmdir(place) {
        Ok(()) | Err(Errno::NOENT) => Ok(()),
        Err(Errno::NOTEMPTY | Errno::EXIST | Errno::NOTDIR) => Err(taken()),
        Err(errno) => Err(disk("free the folder's place")(errno)),
    }
}

/// The names beside `place` that stand for it when it is taken.
fn beside(place: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    (2..=NAMES).filter_map(move |number| {
        let mut name = place.file_name()?.to_owned();
        name.push(format!(" ({number})"));
        (name.len() <= NAME_BYTES).then(|| place.with_file_name(name))
    })
}

/// Something in a folder that is walked through.
struct Found<'a> {
    folder: BorrowedFd<'a>,
    name: &'a CStr,
    kind: FileType,
    /// The names of the folders above it, from the storage folder on.
    above: &'a [CString],
}

impl Found<'_> {
    /// Itself, only to be looked at: a link is not followed, and no program notices. `None` when it is gone since its
    /// folder was read.
    fn open(&self) -> Result<Option<OwnedFd>, Trouble> {
        let how = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        match openat(self.folder, self.name, how, Mode::empty()) {
            Ok(file) => Ok(Some(file)),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(disk("open a file")(errno)),
        }
    }
}

/// A folder that is walked through.
struct Level {
    folder: OwnedFd,
    left: std::vec::IntoIter<(CString, FileType)>,
    count: usize,
    /// How much of it was taken away.
    gone: usize,
    /// Its names can be read, and nothing in it be looked at.
    is_closed: bool,
}

impl Level {
    /// Reads the folder to its end first: what is taken away meanwhile must not make it skip something.
    fn read(folder: OwnedFd) -> Result<Self, Trouble> {
        let mut entries = Vec::new();
        // Another number for the open folder: to open it anew is refused where its names can be read and no more.
        let again = folder
            .try_clone()
            .map_err(|error| system("read a folder", error))?;
        for entry in Dir::new(again).map_err(disk("read a folder"))? {
            let entry = entry.map_err(disk("read a folder"))?;
            let name = entry.file_name();
            if name != c"." && name != c".." {
                entries.push((name.to_owned(), entry.file_type()));
            }
        }
        Ok(Self {
            folder,
            count: entries.len(),
            left: entries.into_iter(),
            gone: 0,
            is_closed: false,
        })
    }
}

/// Shows `visit` everything below `folder`, the folders after what is in them, and nothing of another file system or
/// mount. It says whether it took the thing away; a folder with nothing else in it goes too. A folder that cannot be
/// read is left out: the engine cannot read it either, and tells the user. How many of those there are.
///
/// However deep the folders are, only the open files of this program are a limit.
fn walk(
    folder: OwnedFd,
    visit: &mut dyn FnMut(&Found<'_>) -> Result<bool, Trouble>,
) -> Result<u64, Trouble> {
    let mut unreadable = 0_u64;
    let what = StatxFlags::TYPE | StatxFlags::MNT_ID;
    let top = statx(&folder, c"", AtFlags::EMPTY_PATH, what).map_err(disk("look at a folder"))?;
    let mut above: Vec<CString> = Vec::new();
    let mut levels = vec![Level::read(folder)?];
    while let Some(level) = levels.last_mut() {
        let Some((name, kind)) = level.left.next() else {
            let is_empty = level.gone > 0 && level.gone == level.count;
            levels.pop();
            let (Some(level), Some(name)) = (levels.last_mut(), above.pop()) else {
                if unreadable > 0 {
                    warn!(
                        unreadable,
                        "folders cannot be read and were left as they are"
                    );
                }
                return Ok(unreadable);
            };
            let is_gone = if is_empty {
                // Whatever came into it meanwhile keeps it.
                unlinkat(&level.folder, &name, AtFlags::REMOVEDIR).is_ok()
            } else {
                visit(&Found {
                    folder: level.folder.as_fd(),
                    name: &name,
                    kind: FileType::Directory,
                    above: &above,
                })?
            };
            level.gone += usize::from(is_gone);
            continue;
        };
        let how = AtFlags::SYMLINK_NOFOLLOW | AtFlags::NO_AUTOMOUNT;
        let stat = match statx(&level.folder, &name, how, what) {
            Err(Errno::NOENT) => continue,
            Err(Errno::ACCESS) => {
                unreadable += u64::from(!level.is_closed);
                level.is_closed = true;
                continue;
            }
            stat => stat.map_err(disk("look at a file"))?,
        };
        // A folder can be mounted in another one of the same disk.
        if !is_same_device(&top, &stat) || is_same_mount(&top, &stat) == Some(false) {
            continue;
        }
        let kind = match kind {
            FileType::Unknown => FileType::from_raw_mode(u32::from(stat.stx_mode)),
            kind => kind,
        };
        if kind == FileType::Directory {
            let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            match openat(&level.folder, &name, how, Mode::empty()) {
                Ok(inner) => {
                    levels.push(Level::read(inner)?);
                    above.push(name);
                    continue;
                }
                Err(Errno::NOENT) => continue,
                Err(Errno::ACCESS) => unreadable += 1,
                Err(errno) => return Err(disk("open a folder")(errno)),
            }
        }
        let is_gone = visit(&Found {
            folder: level.folder.as_fd(),
            name: &name,
            kind,
            above: &above,
        })?;
        level.gone += usize::from(is_gone);
    }
    Ok(unreadable)
}

/// What becomes of a file with a mark when the files are moved back for good.
enum Fate {
    /// It is online only, and nothing of it is here.
    Goes,
    /// A part of it came, and nobody can fetch the rest.
    Part,
    /// It is the user's as it is; only the mark goes.
    Stays,
}

/// What becomes of the file with the number `inode` on the disk and `size` bytes in it, whose mark stands for
/// `version` with `whole` bytes. See [`leave`].
fn fate(known: Option<&Known>, inode: u64, size: u64, (version, whole): (&str, u64)) -> Fate {
    match known {
        Some(known) => match known.get(&inode) {
            Some(_) if size == 0 => Fate::Goes,
            // More than the whole is no part of it: a program wrote that.
            Some(of) if of == version && size <= whole => Fate::Part,
            _ => Fate::Stays,
        },
        None if size == 0 => Fate::Goes,
        None if size == whole => Fate::Stays,
        None => Fate::Part,
    }
}

/// Takes the online-only files out of the storage folder `from`, and the folders that had nothing else.
fn clean(
    from: &Path,
    folder: &FolderRecord,
    known: Option<&Known>,
    trash: &Trash,
) -> Result<(), Trouble> {
    let mut incomplete: Vec<Vec<CString>> = Vec::new();
    walk(open_folder(from)?, &mut |found: &Found<'_>| {
        if found.kind != FileType::RegularFile {
            return Ok(false);
        }
        let Some(file) = found.open()? else {
            return Ok(false);
        };
        match read(&file).map_err(|error| system("read a file's mark", error))? {
            Marked::No => Ok(false),
            // Nobody can say what it stands for, so it is the user's.
            Marked::Damaged => {
                strip(&file).map_err(|error| system("take a damaged mark away", error))?;
                Ok(false)
            }
            Marked::OnlineOnly(mark) => {
                let stat = fstat(&file).map_err(disk("look at a file"))?;
                let size = u64::try_from(stat.st_size).unwrap_or_default();
                match fate(known, stat.st_ino, size, (mark.version(), mark.size())) {
                    Fate::Goes => return take_away(found),
                    Fate::Stays => {}
                    Fate::Part => {
                        let name = set_apart(found)?;
                        // Without the state database its mark may have come with it, and in the open a program may have
                        // written it, so it is not thrown away.
                        if known.is_some() && !folder.own_marks {
                            incomplete.push(found.above.iter().cloned().chain([name]).collect());
                        }
                    }
                }
                strip(&file).map_err(|error| system("take a mark away", error))?;
                Ok(false)
            }
        }
    })?;
    if incomplete.is_empty() {
        return Ok(());
    }
    step("before the trash")?;
    // What cannot go to the trash stays: its name says what it is.
    let root = folder.root().map(|record| SyncRoot::open(from, record));
    let Some(Ok(root)) = root else {
        warn!("what had come of files that were being downloaded stays in the folder");
        return Ok(());
    };
    for names in incomplete {
        let names = names
            .iter()
            .map(|name| Name::from_disk(OsStr::from_bytes(name.to_bytes())));
        let path = names.into_iter().try_fold(RelPath::root(), |path, name| {
            name.map(|name| path.join(&name))
        });
        let item = path
            .as_ref()
            .ok()
            .and_then(|path| root.look(path).ok().flatten());
        let state = item.as_ref().and_then(|item| item.as_file());
        if let (Ok(path), Some(state)) = (&path, state)
            && let Err(error) = root.trash_file(trash, path, state)
        {
            warn!(error = %asya_drive_log::chain(&error), "a part of a file cannot go to the trash and stays");
        }
    }
    Ok(())
}

/// Takes an online-only file away. It is put aside first and looked at again there: what a program wrote into it, or
/// put in its place, in the last moment stays.
fn take_away(found: &Found<'_>) -> Result<bool, Trouble> {
    let mut number = 0_u32;
    let aside = loop {
        let aside = format!("{ASIDE}{number}");
        match renameat_with(
            found.folder,
            found.name,
            found.folder,
            aside.as_str(),
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => break aside,
            Err(Errno::EXIST) => number = number.saturating_add(1),
            Err(Errno::NOENT) => return Ok(true),
            Err(errno) => return Err(disk("take an online-only file away")(errno)),
        }
    };
    step("put aside")?;
    let how = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let file = match openat(found.folder, aside.as_str(), how, Mode::empty()) {
        // Somebody deleted it meanwhile.
        Err(Errno::NOENT) => return Ok(true),
        file => file.map_err(disk("look at a file again"))?,
    };
    let marked = read(&file).map_err(|error| system("read a file's mark", error))?;
    let stat = fstat(&file).map_err(disk("look at a file again"))?;
    if matches!(marked, Marked::OnlineOnly(_)) && stat.st_size == 0 {
        unlinkat(found.folder, aside.as_str(), AtFlags::empty())
            .map_err(disk("take an online-only file away"))?;
        return Ok(true);
    }
    // What was written is no part of a download. Should this be cut off after its name is back, the next run knows that.
    if matches!(marked, Marked::OnlineOnly(_)) {
        damage(&file).map_err(|error| system("change a file's mark", error))?;
    }
    // Its own name first: without a mark, nobody would look for it under the other one.
    put_back(found, &aside)?;
    step("its name is back")?;
    strip(&file).map_err(|error| system("take a mark away", error))?;
    Ok(false)
}

/// Gives the file `aside` its name again, or the next one that is free when somebody took that meanwhile.
fn put_back(found: &Found<'_>, aside: &str) -> Result<(), Trouble> {
    let own = OsStr::from_bytes(found.name.to_bytes());
    let others = (2..=NAMES).map(|number| with_word(own, &format!(" ({number})")));
    for name in std::iter::once(found.name.to_owned()).chain(others) {
        let (from, how) = (found.folder, RenameFlags::NOREPLACE);
        match renameat_with(from, aside, from, name.as_c_str(), how) {
            Ok(()) => return Ok(()),
            Err(Errno::EXIST) => {}
            Err(errno) => return Err(disk("put a file back")(errno)),
        }
    }
    Err(Trouble::Taken(PathBuf::from(own)))
}

/// The names that say that a file called `name` is not the whole, the first one first.
fn incomplete(name: &OsStr) -> impl Iterator<Item = CString> + '_ {
    (1..=NAMES).map(move |number| {
        let word = if number == 1 {
            " (incomplete)".to_owned()
        } else {
            format!(" (incomplete {number})")
        };
        with_word(name, &word)
    })
}

/// Keeps what is in the online-only `file` as an ordinary file beside it, and empties it. It stays the file it is, with
/// its mark: under its name the engine looks for that. The copy is on the disk before anything is taken away; a crash in
/// between leaves both, and then the next run makes one more.
fn keep_content(found: &Found<'_>, file: &OwnedFd) -> Result<(), Trouble> {
    let failed = |error| system("keep what was written into an online-only file", error);
    let mut from = open_content(file).map_err(failed)?;
    let before = from.metadata().map_err(failed)?;
    let (name, mut to) = new_beside(found)?;
    let forget = || {
        // Everything in it is still in the file itself.
        let _ = unlinkat(found.folder, &name, AtFlags::empty());
    };
    let mut copy = || -> io::Result<()> {
        io::copy(&mut from, &mut to)?;
        to.set_modified(before.modified()?)?;
        rustix::fs::fchmod(&to, Mode::from_raw_mode(before.mode() & 0o777))?;
        to.sync_all()?;
        Ok(rustix::fs::fsync(found.folder)?)
    };
    if let Err(error) = copy() {
        forget();
        return Err(failed(error));
    }
    step("the content is kept")?;
    // A program that had it open before the folder was moved writes on.
    let after = from.metadata().map_err(failed)?;
    let of = |file: &std::fs::Metadata| (file.size(), file.mtime(), file.mtime_nsec());
    if of(&before) != of(&after) {
        forget();
        return Err(failed(io::Error::other("a program is writing into it")));
    }
    from.set_len(0).map_err(failed)?;
    info!("what was written into an online-only file is kept beside it");
    Ok(())
}

/// Makes a new file beside `found`, which only the user can read, with a name that says that it may not be the whole.
fn new_beside(found: &Found<'_>) -> Result<(CString, File), Trouble> {
    let own = OsStr::from_bytes(found.name.to_bytes());
    let how = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    for name in incomplete(own) {
        match openat(found.folder, name.as_c_str(), how, Mode::RUSR | Mode::WUSR) {
            Ok(file) => return Ok((name, File::from(file))),
            Err(Errno::EXIST) => {}
            Err(errno) => return Err(disk("make a file")(errno)),
        }
    }
    Err(Trouble::Taken(PathBuf::from(own)))
}

/// Gives what came of a file a name that says that it is not the whole, and returns that.
fn set_apart(found: &Found<'_>) -> Result<CString, Trouble> {
    let name = OsStr::from_bytes(found.name.to_bytes());
    if is_set_apart(name) {
        return Ok(found.name.to_owned());
    }
    for new in incomplete(name) {
        match renameat_with(
            found.folder,
            found.name,
            found.folder,
            new.as_c_str(),
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) => return Ok(new),
            Err(Errno::EXIST) => {}
            Err(errno) => return Err(disk("rename a part of a file")(errno)),
        }
    }
    Err(Trouble::Taken(PathBuf::from(name)))
}

fn is_set_apart(name: &OsStr) -> bool {
    let stem = Path::new(name).file_stem().unwrap_or(name).as_bytes();
    stem.ends_with(b" (incomplete)")
}

/// `name` with `word` before its ending, cut where it would be too long.
pub(super) fn with_word(name: &OsStr, word: &str) -> CString {
    let path = Path::new(name);
    let ending = path.extension().filter(|ending| ending.len() < 32);
    let stem = if ending.is_some() {
        path.file_stem().unwrap_or(name)
    } else {
        name
    };
    let ending: Vec<u8> = ending.map_or_else(Vec::new, |ending| [b".", ending.as_bytes()].concat());
    let room = NAME_BYTES.saturating_sub(word.len() + ending.len());
    let mut end = stem.len().min(room);
    // Not in the middle of a letter.
    while end > 0 && end < stem.len() && stem.as_bytes()[end] & 0xc0 == 0x80 {
        end -= 1;
    }
    let mut new = stem.as_bytes()[..end].to_vec();
    new.extend_from_slice(word.as_bytes());
    new.extend_from_slice(&ending);
    // A name read from a disk holds no zero byte, and neither does what was added.
    CString::new(new).unwrap_or_default()
}
