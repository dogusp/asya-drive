//! What [`moves`](super) is on Linux, on macOS: the files go into a storage folder of ours, and out of it again.
//!
//! The folder a person sees is the system's own, below `~/Library/CloudStorage`, so nothing of ours can be beside it. The
//! storage folders are together in `Files` in Asya Drive's own folder, each with what `provided.rs` keeps beside it. A
//! folder that was synced before is renamed into it, as on Linux, with all that is in it; a new one is made there
//! ([`make_root`]) and never moves.
//!
//! When that ends the files go where the folder had been. If the system chose that place it is gone with its folder, and
//! they go into the home folder, those of a site's library into the folder of its organisation there.
//!
//! Every function first looks where the folder is, by what it was known by when it was bound, and can be called again
//! after a crash at any point. Nothing is ever put over anything. A mark counts only where the state database knows it.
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

use asya_drive_file_provider::{Mark, damage, mark_of, open_content, take_mark_away};
use asya_drive_local::{
    self as local, Name, Places, RelPath, RootProblem, RootRecord, SyncRoot, Trash,
};
use rustix::{
    fs::{
        AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, fstat, openat, renameat_with,
        statat, unlinkat,
    },
    io::Errno,
};
use tracing::{debug, info, warn};

use super::{Leaves, Trouble};
use crate::syncing::record::{FolderRecord, Step, Storage};

/// The files that are online only, as the state database knows them: the number of each on the disk, and the version it
/// stands for.
pub(crate) type Known = HashMap<u64, String>;

/// How many names are tried before a place is given up.
const NAMES: u32 = 99;

/// The longest name of a storage folder, in bytes: what is beside it has a longer one.
const NAME_BYTES: usize = 240;

/// What `provided.rs` puts beside a storage folder.
const BESIDE: [&str; 3] = ["-incoming", "-index", "-going"];

/// The storage folder is the user's alone: what is online only looks empty in it.
const PRIVATE: Mode = Mode::RWXU;

/// What a file is called while it is looked at for the last time before it is taken away. The next run finds it like any
/// other.
const ASIDE: &str = ".asya-drive-aside-";

fn disk(what: &'static str) -> impl FnOnce(Errno) -> Trouble {
    move |errno| Trouble::Disk {
        what,
        source: errno.into(),
    }
}

fn system(what: &'static str, source: io::Error) -> Trouble {
    Trouble::Disk { what, source }
}

/// Where the storage folders are, and where files go that have no other place.
struct Around {
    base: PathBuf,
    home: PathBuf,
}

impl Around {
    fn of_this_user() -> Result<Self, Trouble> {
        let own = crate::env::state_folder();
        // `~/Library/Application Support/Asya Drive`
        let home = own.as_deref().and_then(|own| own.ancestors().nth(3));
        match (&own, home) {
            (Some(own), Some(home)) => Ok(Self {
                base: own.join("Files"),
                home: home.to_owned(),
            }),
            _ => Err(Trouble::Missing),
        }
    }

    fn make_base(&self) -> Result<(), Trouble> {
        use std::os::unix::fs::DirBuilderExt as _;

        let mut how = std::fs::DirBuilder::new();
        let made = how.recursive(true).mode(0o700).create(&self.base);
        made.map_err(|error| system("make the folder for the files", error))
    }

    /// The first free path for a storage folder called `name`.
    fn free(&self, name: &OsStr) -> Result<PathBuf, Trouble> {
        for number in 1..=NAMES {
            let mut own = name.to_owned();
            if number > 1 {
                own.push(format!(" ({number})"));
            }
            if own.len() > NAME_BYTES {
                break;
            }
            let ends = std::iter::once("").chain(BESIDE);
            let mut is_free = true;
            for end in ends {
                let mut path = own.clone();
                path.push(end);
                is_free &= is_absent(&self.base.join(path))?;
            }
            if is_free {
                return Ok(self.base.join(own));
            }
        }
        Err(Trouble::Taken(self.base.join(name)))
    }

    /// Whether the folder at `path` is a storage folder already.
    fn has(&self, path: &Path) -> bool {
        path.parent() == Some(self.base.as_path())
    }

    /// Where the files of a folder can go, the best place first; `within` is the folder in the home folder it belongs in.
    fn ways_back<'a>(
        &'a self,
        place: &'a Path,
        storage: &'a Path,
        within: Option<&'a str>,
    ) -> impl Iterator<Item = PathBuf> + 'a {
        // What is in `Library` is the system's or a program's.
        let is_usable = !place.starts_with(self.home.join("Library")) && !self.has(place);
        let own = is_usable.then(|| place.to_owned());
        let name = storage.file_name().unwrap_or(OsStr::new("Asya Drive"));
        let has_own = own.is_some();
        let first = own.unwrap_or_else(|| self.home.join(name));
        let in_it = within.filter(|_| !has_own);
        let in_it = in_it.map(|within| self.home.join(within).join(name));
        in_it.into_iter().chain([first]).flat_map(|first| {
            (1..=NAMES).map(move |number| {
                if number == 1 {
                    return first.clone();
                }
                let mut name = first.file_name().unwrap_or_default().to_owned();
                name.push(format!(" ({number})"));
                first.with_file_name(name)
            })
        })
    }

    /// Makes the folder `within` the home folder when `to` lies in it. False when something else has its name, so that
    /// nothing can go there.
    fn makes_room(&self, to: &Path, within: Option<&str>) -> bool {
        let above = within.map(|within| self.home.join(within));
        let Some(above) = above.filter(|above| to.parent() == Some(above.as_path())) else {
            return true;
        };
        if let Err(error) = std::fs::create_dir(&above)
            && error.kind() != io::ErrorKind::AlreadyExists
        {
            debug!(%error, "the folder of an organisation cannot be made");
        }
        // Not through a link, which may lead to another disk.
        std::fs::symlink_metadata(&above).is_ok_and(|found| found.is_dir())
    }
}

fn is_absent(path: &Path) -> Result<bool, Trouble> {
    match rustix::fs::lstat(path) {
        Err(Errno::NOENT) => Ok(true),
        Ok(_) => Ok(false),
        Err(errno) => Err(disk("look for a place for the files")(errno)),
    }
}

/// Makes a new, empty sync folder called `name` among the storage folders, for an account whose folder the system
/// chooses.
pub(crate) fn make_root(name: &str, places: &Places) -> Result<SyncRoot, Trouble> {
    make_root_in(&Around::of_this_user()?, name, places)
}

fn make_root_in(around: &Around, name: &str, places: &Places) -> Result<SyncRoot, Trouble> {
    around.make_base()?;
    let disk_of = |path: &Path| rustix::fs::stat(path).map(|stat| stat.st_dev);
    let failed = || disk("look at the folder's disk");
    // Else the files could never go back: nothing is copied from one disk to another.
    if disk_of(&around.base).map_err(failed())? != disk_of(&around.home).map_err(failed())? {
        let why = "Asya Drive's own folder in Library is on another disk than your home folder, and files are only ever \
                   moved within one disk";
        return Err(system(
            "make the folder for the files",
            io::Error::other(why),
        ));
    }
    let path = around.free(OsStr::new(name))?;
    // Here, and only here, a sync folder is among our own data.
    let places = Places {
        own: Vec::new(),
        settings: Vec::new(),
        ..places.clone()
    };
    let not_made =
        |error: local::CheckError| system("make the folder for the files", io::Error::other(error));
    let checked = local::check(&path, &places, &[]).map_err(not_made)?;
    local::bind(&checked.token, &checked.found, &places, &[]).map_err(not_made)
}

/// Takes a folder away that [`make_root`] made and that no account got. Only with nothing in it but its own marker.
pub(crate) fn unmake_root(root: &SyncRoot) -> Result<(), Trouble> {
    let path = root.path();
    if !is_there(path, &root.record())? {
        return Err(Trouble::Missing);
    }
    let folder = open_folder(path)?;
    let mut own = Vec::new();
    // Another number for the open folder: to open it anew is refused where its names can be read and no more.
    let again = folder
        .try_clone()
        .map_err(|error| system("read a folder", error))?;
    for entry in Dir::new(again).map_err(disk("read a folder"))? {
        let entry = entry.map_err(disk("read a folder"))?;
        let name = entry.file_name();
        if name.to_bytes().starts_with(b".asya-drive-root") {
            own.push(name.to_owned());
        } else if name != c"." && name != c".." {
            return Err(Trouble::Taken(path.to_owned()));
        }
    }
    for name in own {
        unlinkat(&folder, &name, AtFlags::empty()).map_err(disk("take an empty folder away"))?;
    }
    rustix::fs::rmdir(path).map_err(disk("take an empty folder away"))
}

/// Has `path`, where a storage folder was, free for it to come back: under the same path macOS knows it as the same
/// folder.
pub(crate) fn make_way_back(path: &Path) -> Result<(), Trouble> {
    use std::os::unix::fs::DirBuilderExt as _;

    if !is_absent(path)? {
        return Err(Trouble::Taken(path.to_owned()));
    }
    let above = path.parent().ok_or(Trouble::NotMovable)?;
    let mut how = std::fs::DirBuilder::new();
    let made = how.recursive(true).mode(0o700).create(above);
    made.map_err(|error| system("make the folder for the files", error))
}

/// A free place for the files of `folder`. One that was made among the storage folders stays where it is.
pub(crate) fn choose(folder: &FolderRecord) -> Result<Storage, Trouble> {
    choose_in(&Around::of_this_user()?, folder)
}

fn choose_in(around: &Around, folder: &FolderRecord) -> Result<Storage, Trouble> {
    let place = folder.folder();
    if !is_there(place, &folder.root().ok_or(Trouble::Missing)?)? {
        return Err(Trouble::Missing);
    }
    let stat = fstat(open_folder(place)?).map_err(disk("read the folder's permissions"))?;
    let path = if around.has(place) {
        place.to_owned()
    } else {
        around.make_base()?;
        let base = fstat(open_folder(&around.base)?).map_err(disk("look at the folder's disk"))?;
        let parent = place.parent().ok_or(Trouble::NotMovable)?;
        let above = rustix::fs::stat(parent).map_err(disk("look at the folder's disk"))?;
        // The top of a disk cannot be renamed, and nothing is copied from one disk to another.
        if stat.st_dev != base.st_dev || stat.st_dev != above.st_dev {
            return Err(Trouble::NotMovable);
        }
        around.free(place.file_name().ok_or(Trouble::NotMovable)?)?
    };
    let storage = Storage {
        path: path.to_str().ok_or(Trouble::NotMovable)?.to_owned(),
        step: Step::Into,
        mode: u32::from(stat.st_mode) & 0o7777,
    };
    let mut with = folder.clone();
    with.storage = Some(storage.clone());
    if with.is_valid() {
        Ok(storage)
    } else {
        Err(Trouble::NotMovable)
    }
}

/// Whether the folder at `path` was made among the storage folders.
pub(crate) fn lies_in_storage(path: &Path) -> bool {
    Around::of_this_user().is_ok_and(|around| around.has(path))
}

/// Whether nothing was moved yet: the folder is at its own place. One that was made among the storage folders has none.
pub(crate) fn is_in_place(folder: &FolderRecord) -> Result<bool, Trouble> {
    is_in_place_of(&Around::of_this_user()?, folder)
}

fn is_in_place_of(around: &Around, folder: &FolderRecord) -> Result<bool, Trouble> {
    let place = folder.folder();
    Ok(!around.has(place) && is_there(place, &folder.root().ok_or(Trouble::Missing)?)?)
}

/// Moves the files into the storage folder, and takes every mark from them that did not come from us. What a program wrote
/// into an online-only file while the folder lay in the open ([`own_marks`](FolderRecord::own_marks)) is kept beside it, as
/// the next download would write over it.
pub(crate) fn into_storage(folder: &FolderRecord, known: &Known) -> Result<(), Trouble> {
    let (storage, record) = parts(folder)?;
    let (from, to) = (folder.folder(), storage.folder());
    if is_there(to, &record)? {
        debug!("the files are in the storage folder already");
        sync_above(to)?;
    } else if is_there(from, &record)? {
        rename(from, to)?;
    } else {
        return Err(Trouble::Missing);
    }
    let opened = open_folder(to)?;
    rustix::fs::fchmod(&opened, PRIVATE).map_err(disk("close the storage folder to others"))?;
    let mut stripped = 0_u64;
    walk(opened, &mut |found: &Found<'_>| {
        let Some(file) = found.open()? else {
            return Ok(false);
        };
        let is_ours = match file.mark {
            Mark::None => return Ok(false),
            Mark::OnlineOnly { ref version, .. } => {
                // One without content is ours whatever the version: it is not the user's empty file.
                let of = known.get(&file.inode);
                let is_ours = of.is_some_and(|of| file.size == 0 || of == version);
                if is_ours && file.size > 0 && folder.own_marks {
                    keep_content(found, &file)?;
                }
                is_ours
            }
            Mark::Damaged => false,
        };
        if !is_ours {
            file.strip()?;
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
    sync(&open_folder(to)?)
}

/// Moves the files back, all of which have to be on this computer, and says where they are now. The folder is not shown
/// any more. A mark that is not `known` is no reason to stay: it is taken away.
pub(crate) fn back(folder: &FolderRecord, known: &Known) -> Result<PathBuf, Trouble> {
    back_to(&Around::of_this_user()?, folder, known)
}

fn back_to(around: &Around, folder: &FolderRecord, known: &Known) -> Result<PathBuf, Trouble> {
    let (storage, record) = parts(folder)?;
    let from = storage.folder();
    if is_there(from, &record)? {
        let mut online = false;
        walk(open_folder(from)?, &mut |found: &Found<'_>| {
            let Some(file) = found.open()? else {
                // Whoever cannot be asked may be online only.
                online |= found.kind == FileType::RegularFile
                    && found
                        .inode()?
                        .is_some_and(|inode| known.contains_key(&inode));
                return Ok(false);
            };
            match file.mark {
                Mark::None => {}
                // Also with another version than the one that is known: its content is not here.
                Mark::OnlineOnly { .. } if known.contains_key(&file.inode) => online = true,
                Mark::OnlineOnly { .. } | Mark::Damaged => file.strip()?,
            }
            Ok(false)
        })?;
        if online {
            return Err(Trouble::StillOnline);
        }
    }
    out_of_storage(around, folder, storage, &record)
}

/// Moves the files back without those that are online only, which nobody could download any more, and says where they are
/// now. What had come of a file that was being downloaded goes to `trash`, or stays under a name that says so. See
/// [`moves::leave`](super) on Linux: what is known, and what is not, is decided in the same way.
pub(crate) fn leave(
    folder: &FolderRecord,
    known: Option<&Known>,
    trash: &Trash,
) -> Result<PathBuf, Trouble> {
    leave_to(&Around::of_this_user()?, folder, known, trash)
}

fn leave_to(
    around: &Around,
    folder: &FolderRecord,
    known: Option<&Known>,
    trash: &Trash,
) -> Result<PathBuf, Trouble> {
    let (storage, record) = parts(folder)?;
    if is_there(storage.folder(), &record)? {
        clean(storage.folder(), folder, known, trash)?;
    } else if folder.own_marks {
        // Somebody put them there, and they never came into the new storage folder.
        clean(&find(around, folder)?, folder, known, trash)?;
    }
    out_of_storage(around, folder, storage, &record)
}

/// Gives the folder with the files a place of its own, and the permissions it had.
fn out_of_storage(
    around: &Around,
    folder: &FolderRecord,
    storage: &Storage,
    record: &RootRecord,
) -> Result<PathBuf, Trouble> {
    let from = storage.folder();
    let within = folder.within.as_deref();
    let mut result = Err(Trouble::Missing);
    // Where the user wants it first, and then where it goes by itself.
    let places = [
        folder.goes_to.as_deref().map(Path::new),
        Some(folder.folder()),
    ];
    if is_there(from, record)? {
        sync(&open_folder(from)?)?;
        for place in places.into_iter().flatten() {
            for to in around.ways_back(place, from, within) {
                if !around.makes_room(&to, within) {
                    continue;
                }
                result = rename(from, &to).map(|()| to);
                // Something of the user's is there. Their files must not stay hidden for that.
                if !matches!(result, Err(Trouble::Taken(_))) {
                    break;
                }
            }
            match &result {
                Ok(_) => break,
                Err(error) => {
                    debug!(error = %asya_drive_log::chain(error), "a folder cannot go to a place");
                }
            }
        }
    } else {
        // A run before this one did it, and ended before that was written down. Or somebody put them there.
        let own = std::iter::once(folder.folder().to_owned());
        let ways = places.into_iter().flatten();
        for place in own.chain(ways.flat_map(|place| around.ways_back(place, from, within))) {
            if is_there(&place, record)? {
                sync(&open_folder(&place)?)?;
                sync_above(&place)?;
                result = Ok(place);
                break;
            }
        }
    }
    let to = result?;
    let mode = Mode::from_raw_mode(u16::try_from(storage.mode & 0o7777).unwrap_or(0o700));
    rustix::fs::fchmod(open_folder(&to)?, mode)
        .map_err(disk("give the folder its permissions back"))?;
    Ok(to)
}

/// Where the files are now, whatever was written down last.
fn find(around: &Around, folder: &FolderRecord) -> Result<PathBuf, Trouble> {
    let (storage, record) = parts(folder)?;
    let from = storage.folder();
    let within = folder.within.as_deref();
    let own = [from, folder.folder()].map(Path::to_owned);
    let ways = [
        folder.goes_to.as_deref().map(Path::new),
        Some(folder.folder()),
    ];
    let ways = ways.into_iter().flatten();
    let ways = ways.flat_map(|place| around.ways_back(place, from, within));
    for place in own.into_iter().chain(ways) {
        if is_there(&place, &record)? {
            return Ok(place);
        }
    }
    Err(Trouble::Missing)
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
    unrecorded_in(&find(&Around::of_this_user()?, folder)?, known)
}

fn unrecorded_in(files: &Path, known: &Known) -> Result<Vec<Unrecorded>, Trouble> {
    let mut all = Vec::new();
    walk(open_folder(files)?, &mut |found: &Found<'_>| {
        if let Some(file) = found.open()?
            && let Mark::OnlineOnly {
                item,
                version,
                size,
            } = file.mark
            && file.size == 0
            && size > 0
            && !known.contains_key(&file.inode)
        {
            all.push(Unrecorded {
                inode: file.inode,
                item,
                version,
            });
        }
        Ok(false)
    })?;
    Ok(all)
}

/// Takes the online-only files `those` out of the folder, which is not shown.
pub(crate) fn take_out(folder: &FolderRecord, those: &Known) -> Result<(), Trouble> {
    take_out_of(&find(&Around::of_this_user()?, folder)?, those)
}

fn take_out_of(files: &Path, those: &Known) -> Result<(), Trouble> {
    walk(open_folder(files)?, &mut |found: &Found<'_>| {
        let Some(file) = found.open()? else {
            return Ok(false);
        };
        let is_empty = matches!(file.mark, Mark::OnlineOnly { .. }) && file.size == 0;
        if is_empty && those.contains_key(&file.inode) {
            return take_away(found);
        }
        Ok(false)
    })?;
    sync(&open_folder(files)?)
}

/// What [`leave`] would take out of the folder, as online only. Nothing changes.
pub(crate) fn online_only(folder: &FolderRecord, known: Option<&Known>) -> Result<Leaves, Trouble> {
    online_only_in(&find(&Around::of_this_user()?, folder)?, known)
}

fn online_only_in(files: &Path, known: Option<&Known>) -> Result<Leaves, Trouble> {
    let (mut count, mut bytes) = (0_u64, 0_u64);
    let unreadable = walk(open_folder(files)?, &mut |found: &Found<'_>| {
        if let Some(file) = found.open()?
            && let Mark::OnlineOnly { version, size, .. } = &file.mark
            && fate(known, (file.inode, file.size), (version.as_str(), *size)) != Fate::Stays
        {
            count += 1;
            bytes = bytes.saturating_add(*size);
        }
        Ok(false)
    })?;
    Ok(Leaves {
        files: count,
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

/// The place the folder was shown at was the system's, and went with its folder.
#[expect(
    clippy::unnecessary_wraps,
    reason = "on Linux something can be in the way"
)]
pub(crate) fn free(_: &Path) -> Result<(), Trouble> {
    Ok(())
}

fn parts(folder: &FolderRecord) -> Result<(&Storage, RootRecord), Trouble> {
    let storage = folder.storage.as_ref().ok_or(Trouble::Missing)?;
    Ok((storage, folder.root().ok_or(Trouble::Missing)?))
}

/// Whether the folder that was bound as `record` is at `path`, whatever became of its marker. One that has another
/// marker by now, or none that can be read, is still the folder with the user's files.
fn is_there(path: &Path, record: &RootRecord) -> Result<bool, Trouble> {
    match SyncRoot::open(path, *record) {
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

fn open_folder(path: &Path) -> Result<OwnedFd, Trouble> {
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::open(path, how, Mode::empty()).map_err(disk("open the folder"))
}

/// Renames a folder, over nothing. It is on the disk when this returns.
fn rename(from: &Path, to: &Path) -> Result<(), Trouble> {
    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        Ok(()) => {}
        Err(Errno::EXIST | Errno::NOTEMPTY) => return Err(Trouble::Taken(to.to_owned())),
        // A file system that cannot promise to replace nothing says so with the third.
        Err(Errno::XDEV | Errno::BUSY | Errno::INVAL | Errno::NOTSUP) => {
            return Err(Trouble::NotMovable);
        }
        Err(errno) => return Err(disk("move the folder")(errno)),
    }
    sync_above(from)?;
    sync_above(to)
}

/// Has the name of the folder at `path` on the disk.
fn sync_above(path: &Path) -> Result<(), Trouble> {
    let parent = path.parent().ok_or(Trouble::NotMovable)?;
    // The way to it can hold links.
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let parent = rustix::fs::open(parent, how, Mode::empty()).map_err(disk("open the folder"))?;
    sync(&parent)
}

/// Writes a folder to the disk, and what the disk still has in its own memory. The files in it were when they came.
fn sync(folder: &OwnedFd) -> Result<(), Trouble> {
    rustix::fs::fcntl_fullfsync(folder)
        .or_else(|_| rustix::fs::fsync(folder))
        .map_err(disk("write the move to the disk"))
}

/// A file with what its mark says.
struct Opened {
    file: File,
    mark: Mark,
    inode: u64,
    size: u64,
}

impl Opened {
    fn strip(&self) -> Result<(), Trouble> {
        take_mark_away(&self.file).map_err(|error| system("take a mark away", error))
    }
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
    /// Opens it if it is a file. `None` for anything else, and for a file that its user let nobody read: such a one has
    /// no mark of ours.
    fn open(&self) -> Result<Option<Opened>, Trouble> {
        if self.kind != FileType::RegularFile {
            return Ok(None);
        }
        open_file(self.folder, self.name)
    }

    fn inode(&self) -> Result<Option<u64>, Trouble> {
        match statat(self.folder, self.name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => Ok(Some(stat.st_ino)),
            Err(Errno::NOENT) => Ok(None),
            Err(errno) => Err(disk("look at a file")(errno)),
        }
    }
}

fn open_file(folder: BorrowedFd<'_>, name: &CStr) -> Result<Option<Opened>, Trouble> {
    let how = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match openat(folder, name, how, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::ACCESS | Errno::PERM | Errno::NOENT) => return Ok(None),
        Err(errno) => return Err(disk("open a file")(errno)),
    };
    let stat = fstat(&file).map_err(disk("look at a file"))?;
    let mark = mark_of(&file).map_err(|error| system("read a file's mark", error))?;
    Ok(Some(Opened {
        mark,
        inode: stat.st_ino,
        size: u64::try_from(stat.st_size).unwrap_or_default(),
        file,
    }))
}

/// A folder that is walked through.
struct Level {
    folder: OwnedFd,
    left: std::vec::IntoIter<CString>,
    count: usize,
    /// How much of it was taken away.
    gone: usize,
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
                entries.push(name.to_owned());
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

/// Shows `visit` everything below `folder` but the folders, and nothing of another disk. It says whether it took the
/// thing away; a folder with nothing else in it goes too. A folder that cannot be read is left out: the engine cannot
/// read it either, and tells the user. How many of those there are.
fn walk(
    folder: OwnedFd,
    visit: &mut dyn FnMut(&Found<'_>) -> Result<bool, Trouble>,
) -> Result<u64, Trouble> {
    let mut unreadable = 0_u64;
    let disk_of = fstat(&folder).map_err(disk("look at a folder"))?.st_dev;
    let mut above: Vec<CString> = Vec::new();
    let mut levels = vec![Level::read(folder)?];
    while let Some(level) = levels.last_mut() {
        let Some(name) = level.left.next() else {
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
            // Whatever came into it meanwhile keeps it.
            let is_gone = is_empty && unlinkat(&level.folder, &name, AtFlags::REMOVEDIR).is_ok();
            level.gone += usize::from(is_gone);
            continue;
        };
        let stat = match statat(&level.folder, &name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => continue,
            // The names in that folder can be read, and nothing in it be looked at.
            Err(Errno::ACCESS) => {
                unreadable += u64::from(!level.is_closed);
                level.is_closed = true;
                continue;
            }
            stat => stat.map_err(disk("look at a file"))?,
        };
        if stat.st_dev != disk_of {
            continue;
        }
        let kind = FileType::from_raw_mode(stat.st_mode);
        if kind == FileType::Directory {
            let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            match openat(&level.folder, &name, how, Mode::empty()) {
                Ok(inner) => {
                    levels.push(Level::read(inner)?);
                    above.push(name);
                }
                Err(Errno::NOENT) => {}
                Err(Errno::ACCESS | Errno::PERM) => unreadable += 1,
                Err(errno) => return Err(disk("open a folder")(errno)),
            }
            continue;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
    /// It is online only, and nothing of it is here.
    Goes,
    /// A part of it came, and nobody can fetch the rest.
    Part,
    /// It is the user's as it is; only the mark goes.
    Stays,
}

/// What becomes of the file with the number `inode` on the disk and `size` bytes in it, whose mark stands for `version`
/// with `whole` bytes.
fn fate(known: Option<&Known>, (inode, size): (u64, u64), (version, whole): (&str, u64)) -> Fate {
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
        let Some(file) = found.open()? else {
            return Ok(false);
        };
        let fate = match &file.mark {
            Mark::None => return Ok(false),
            // Nobody can say what it stands for, so it is the user's.
            Mark::Damaged => Fate::Stays,
            Mark::OnlineOnly { version, size, .. } => {
                fate(known, (file.inode, file.size), (version.as_str(), *size))
            }
        };
        match fate {
            Fate::Goes => return take_away(found),
            Fate::Stays => {}
            Fate::Part => {
                let name = set_apart(found)?;
                // Without the state database its mark may have come with it, and in the open a program may have written
                // it, so it is not thrown away.
                if known.is_some() && !folder.own_marks {
                    incomplete.push(found.above.iter().cloned().chain([name]).collect());
                }
            }
        }
        file.strip()?;
        Ok(false)
    })?;
    if incomplete.is_empty() {
        return Ok(());
    }
    // What cannot go to the trash stays: its name says what it is.
    let root = folder.root().map(|record| SyncRoot::open(from, record));
    let Some(Ok(root)) = root else {
        warn!("what had come of files that were being downloaded stays in the folder");
        return Ok(());
    };
    for names in incomplete {
        let path = names.iter().try_fold(RelPath::root(), |path, name| {
            Name::from_disk(OsStr::from_bytes(name.to_bytes())).map(|name| path.join(&name))
        });
        let Ok(path) = path else {
            continue;
        };
        let item = root.look(&path).ok().flatten();
        if let Some(state) = item.as_ref().and_then(|item| item.as_file())
            && let Err(error) = root.trash_file(trash, &path, state)
        {
            warn!(error = %asya_drive_log::chain(&error), "a part of a file cannot go to the trash and stays");
        }
    }
    Ok(())
}

/// Takes an online-only file away. It is put aside first and looked at again there: what was put in its place in the last
/// moment stays.
fn take_away(found: &Found<'_>) -> Result<bool, Trouble> {
    let aside = rename_beside(found, (0..).map(|number| format!("{ASIDE}{number}").into()))?;
    let Some(aside) = aside else {
        return Ok(true);
    };
    let file = open_file(found.folder, &aside)?;
    if let Some(file) = &file
        && matches!(file.mark, Mark::OnlineOnly { .. })
        && file.size == 0
    {
        unlinkat(found.folder, &aside, AtFlags::empty())
            .map_err(disk("take an online-only file away"))?;
        return Ok(true);
    }
    // What was written is no part of a download. Should this be cut off after its name is back, the next run knows that.
    if let Some(file) = &file
        && matches!(file.mark, Mark::OnlineOnly { .. })
    {
        damage(&file.file).map_err(|error| system("change a file's mark", error))?;
    }
    // Its own name first: without a mark, nobody would look for it under the other one.
    let own = OsStr::from_bytes(found.name.to_bytes());
    let others = (2..=NAMES).map(|number| with_word(own, &format!(" ({number})")));
    let from = Found {
        name: &aside,
        ..*found
    };
    rename_beside(&from, std::iter::once(own.to_owned()).chain(others))?;
    if let Some(file) = file {
        file.strip()?;
    }
    Ok(false)
}

/// Gives a file the first of `names` that is free, in its folder; which one. `None` when the file is gone.
fn rename_beside(
    found: &Found<'_>,
    names: impl Iterator<Item = OsString>,
) -> Result<Option<CString>, Trouble> {
    for name in names {
        let Ok(name) = CString::new(name.as_bytes()) else {
            continue;
        };
        let (folder, how) = (found.folder, RenameFlags::NOREPLACE);
        match renameat_with(folder, found.name, folder, &name, how) {
            Ok(()) => return Ok(Some(name)),
            Err(Errno::EXIST) => {}
            Err(Errno::NOENT) => return Ok(None),
            Err(errno) => return Err(disk("give a file another name")(errno)),
        }
    }
    Err(Trouble::Taken(PathBuf::from(OsStr::from_bytes(
        found.name.to_bytes(),
    ))))
}

/// Gives what came of a file a name that says that it is not the whole, and returns that.
fn set_apart(found: &Found<'_>) -> Result<CString, Trouble> {
    let own = OsStr::from_bytes(found.name.to_bytes());
    let stem = Path::new(own).file_stem().unwrap_or(own).as_bytes();
    if stem.ends_with(b" (incomplete)") {
        return Ok(found.name.to_owned());
    }
    let name = rename_beside(found, incomplete(own))?;
    Ok(name.unwrap_or_else(|| found.name.to_owned()))
}

/// The names that say that a file called `name` is not the whole, the first one first.
fn incomplete(name: &OsStr) -> impl Iterator<Item = OsString> + '_ {
    (1..=NAMES).map(move |number| {
        let word = match number {
            1 => " (incomplete)".to_owned(),
            number => format!(" (incomplete {number})"),
        };
        with_word(name, &word)
    })
}

/// Keeps what is in the online-only `file` as an ordinary file beside it, and empties it. It stays the file it is, with
/// its mark: under its name the engine looks for that. The copy is on the disk before anything is taken away; a crash in
/// between leaves both, and then the next run makes one more.
fn keep_content(found: &Found<'_>, file: &Opened) -> Result<(), Trouble> {
    let failed = |error| system("keep what was written into an online-only file", error);
    let mut from = open_content(found.folder, found.name, &file.file).map_err(failed)?;
    let before = from.metadata().map_err(failed)?;
    let (name, mut to) = new_beside(found)?;
    let forget = || {
        // Everything in it is still in the file itself.
        let _ = unlinkat(found.folder, &name, AtFlags::empty());
    };
    let mut copy = || -> io::Result<()> {
        io::copy(&mut from, &mut to)?;
        to.set_modified(before.modified()?)?;
        let mode = u16::try_from(before.mode() & 0o777).unwrap_or(0o600);
        rustix::fs::fchmod(&to, Mode::from_raw_mode(mode))?;
        // On macOS this has the disk write what it still has in its own memory too.
        to.sync_all()?;
        Ok(rustix::fs::fsync(found.folder)?)
    };
    if let Err(error) = copy() {
        forget();
        return Err(failed(error));
    }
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
        let Ok(name) = CString::new(name.as_bytes()) else {
            continue;
        };
        match openat(found.folder, &name, how, Mode::RUSR | Mode::WUSR) {
            Ok(file) => return Ok((name, File::from(file))),
            Err(Errno::EXIST) => {}
            Err(errno) => return Err(disk("make a file")(errno)),
        }
    }
    Err(Trouble::Taken(PathBuf::from(own)))
}

/// `name` with `word` before its ending, and no longer than a name can be.
fn with_word(name: &OsStr, word: &str) -> OsString {
    let path = Path::new(name);
    let stem = path.file_stem().unwrap_or(name).to_string_lossy();
    let ending = path.extension().map(|ending| {
        let ending = ending.to_string_lossy();
        format!(".{ending}")
    });
    let ending = ending
        .filter(|ending| ending.len() < 64)
        .unwrap_or_default();
    // Names have at most 255 UTF-16 units here, and never more of those than bytes.
    let mut end = stem.len().min(255 - ending.len() - word.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = stem.get(..end).unwrap_or_default();
    format!("{stem}{word}{ending}").into()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::{fs, os::unix::fs::PermissionsExt as _};

    use super::*;

    /// A home folder of the test's own, with the places in it.
    struct Home {
        _dir: tempfile::TempDir,
        around: Around,
        places: Places,
    }

    impl Home {
        fn new() -> Self {
            let dir = crate::testing::temporary_folder();
            let home = local::real_path(dir.path()).unwrap().join("home");
            crate::testing::private_folder(&home);
            let mut places = Places::new(&home, |_| None, OsStr::new(""));
            places.temporary = Vec::new();
            places.refuse_memory = false;
            Self {
                _dir: dir,
                around: Around {
                    base: home.join("Library/Application Support/Asya Drive/Files"),
                    home,
                },
                places,
            }
        }

        /// A folder of the user's that syncs, with a file in it.
        fn synced(&self, name: &str) -> FolderRecord {
            let path = self.around.home.join(name);
            let checked = local::check(&path, &self.places, &[]).unwrap();
            let root = local::bind(&checked.token, &checked.found, &self.places, &[]).unwrap();
            fs::write(path.join("a.txt"), "alpha").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o750)).unwrap();
            FolderRecord::binding(&path, &root.record(), None).unwrap()
        }

        fn trash(&self) -> Trash {
            crate::env::Machine::new(&self.around.home).trash()
        }
    }

    fn begun(home: &Home, mut folder: FolderRecord) -> FolderRecord {
        folder.storage = Some(choose_in(&home.around, &folder).unwrap());
        into_storage(&folder, &Known::new()).unwrap();
        folder.storage.as_mut().unwrap().step = Step::There;
        folder
    }

    /// What macOS does when it shows the folder: the user knows it by another path.
    fn shown(home: &Home, folder: &mut FolderRecord) {
        let place = home.around.home.join("Library/CloudStorage/AsyaDrive-Work");
        folder.path = place.to_str().unwrap().to_owned();
        assert!(folder.is_valid());
    }

    /// An online-only file as the engine makes it; its number.
    fn online(path: &Path, content: &str) -> u64 {
        use rustix::fs::{XattrFlags, setxattr};

        fs::write(path, content).unwrap();
        let mark = b"1\n5\n0\n0\nitem\nv1";
        setxattr(
            path,
            asya_drive_file_provider::ATTRIBUTE,
            mark,
            XattrFlags::empty(),
        )
        .unwrap();
        fs::metadata(path).unwrap().ino()
    }

    #[test]
    fn a_folder_goes_into_the_storage_and_comes_back_to_the_home_folder() {
        let home = Home::new();
        let folder = home.synced("Work");
        assert!(is_in_place_of(&home.around, &folder).unwrap());
        let mut folder = begun(&home, folder);
        assert_eq!(folder.files(), home.around.base.join("Work"));
        assert!(!home.around.home.join("Work").exists());
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode(folder.files()), 0o700);
        // Done again after a crash it changes nothing.
        into_storage(&folder, &Known::new()).unwrap();
        shown(&home, &mut folder);
        // Something of the user's has the name meanwhile.
        fs::write(home.around.home.join("Work"), "mine").unwrap();
        let to = back_to(&home.around, &folder, &Known::new()).unwrap();
        assert_eq!(to, home.around.home.join("Work (2)"));
        assert_eq!(mode(&to), 0o750);
        assert_eq!(fs::read(to.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(fs::read(home.around.home.join("Work")).unwrap(), b"mine");
        // The run ended before that was written down.
        assert_eq!(back_to(&home.around, &folder, &Known::new()).unwrap(), to);
        assert_eq!(
            count(&FolderRecord {
                path: to.to_str().unwrap().to_owned(),
                storage: None,
                ..folder
            })
            .unwrap(),
            1
        );
    }

    #[test]
    fn a_folder_that_was_never_shown_goes_back_to_its_own_place() {
        let home = Home::new();
        let folder = begun(&home, home.synced("Documents of work"));
        let to = leave_to(&home.around, &folder, Some(&Known::new()), &home.trash()).unwrap();
        assert_eq!(to, folder.folder());
        assert_eq!(fs::read(to.join("a.txt")).unwrap(), b"alpha");
    }

    #[test]
    fn a_folder_made_for_the_system_is_its_own_storage() {
        let home = Home::new();
        let root = make_root_in(&home.around, "OneDrive", &home.places).unwrap();
        let folder = FolderRecord::binding(root.path(), &root.record(), None).unwrap();
        assert!(!is_in_place_of(&home.around, &folder).unwrap());
        let mut folder = begun(&home, folder);
        assert_eq!(folder.files(), home.around.base.join("OneDrive"));
        // The next one gets another name, also when only something beside the first is left.
        let other = make_root_in(&home.around, "OneDrive", &home.places).unwrap();
        assert_eq!(other.path(), home.around.base.join("OneDrive (2)"));
        fs::write(home.around.base.join("Google Drive-index"), "").unwrap();
        let third = make_root_in(&home.around, "Google Drive", &home.places).unwrap();
        assert_eq!(third.path(), home.around.base.join("Google Drive (2)"));
        shown(&home, &mut folder);
        let to = back_to(&home.around, &folder, &Known::new()).unwrap();
        assert_eq!(to, home.around.home.join("OneDrive"));
    }

    #[test]
    fn only_what_is_known_to_be_online_is_taken_away_or_keeps_the_folder() {
        let home = Home::new();
        let mut folder = begun(&home, home.synced("Work"));
        shown(&home, &mut folder);
        let at = |name: &str| folder.files().join(name);
        fs::create_dir_all(at("only/online")).unwrap();
        let known = Known::from([
            (online(&at("only/online/x"), ""), "v1".to_owned()),
            (online(&at("part.bin"), "abc"), "v1".to_owned()),
        ]);
        online(&at("foreign"), "");
        let refused = back_to(&home.around, &folder, &known);
        assert!(matches!(refused, Err(Trouble::StillOnline)), "{refused:?}");
        let leaves = online_only_in(folder.files(), Some(&known)).unwrap();
        assert_eq!((leaves.files, leaves.bytes), (2, Some(10)));
        assert_eq!(leaves.unreadable, 0);
        // That took the mark of the one nobody knows away. With it, it is only taken out when it is meant.
        online(&at("foreign"), "");
        let unrecorded = unrecorded_in(folder.files(), &known).unwrap();
        let [one] = unrecorded.as_slice() else {
            panic!("{}", unrecorded.len());
        };
        assert_eq!((one.item.as_str(), one.version.as_str()), ("item", "v1"));
        online(&at("other"), "");
        take_out_of(folder.files(), &Known::from([(one.inode, String::new())])).unwrap();
        assert!(!at("foreign").exists() && at("other").exists());
        online(&at("foreign"), "");
        let to = leave_to(&home.around, &folder, Some(&known), &home.trash()).unwrap();
        assert!(!to.join("only").exists());
        assert!(!to.join("part.bin").exists());
        // It came with a mark from elsewhere: an empty file of the user's.
        let foreign = File::open(to.join("foreign")).unwrap();
        assert_eq!(mark_of(&foreign).unwrap(), Mark::None);
        assert_eq!(fs::read(to.join("a.txt")).unwrap(), b"alpha");
    }

    #[test]
    fn a_folder_that_was_found_again_with_its_marks_is_cleaned_where_it_is() {
        let home = Home::new();
        let mut folder = home.synced("Work");
        folder.storage = Some(choose_in(&home.around, &folder).unwrap());
        folder.own_marks = true;
        let place = home.around.home.join("Work");
        let known = Known::from([(online(&place.join("x"), ""), "v1".to_owned())]);
        assert_eq!(find(&home.around, &folder).unwrap(), place);
        let leaves = online_only_in(&place, Some(&known)).unwrap();
        assert_eq!(leaves.files, 1);
        let to = leave_to(&home.around, &folder, Some(&known), &home.trash()).unwrap();
        assert_eq!(to, place);
        assert!(!place.join("x").exists());
        assert_eq!(fs::read(place.join("a.txt")).unwrap(), b"alpha");
    }

    #[test]
    fn what_was_written_in_the_open_is_kept_beside_its_file() {
        let home = Home::new();
        let mut folder = home.synced("Work");
        folder.storage = Some(choose_in(&home.around, &folder).unwrap());
        folder.own_marks = true;
        let place = home.around.home.join("Work");
        let known = Known::from([(online(&place.join("x.txt"), "typed"), "v1".to_owned())]);
        let read_only = fs::Permissions::from_mode(0o400);
        fs::set_permissions(place.join("x.txt"), read_only).unwrap();
        // Twice, as after a crash: there is nothing left to keep then.
        for _ in 0..2 {
            into_storage(&folder, &known).unwrap();
            let at = |name: &str| folder.storage.as_ref().unwrap().folder().join(name);
            assert_eq!(fs::read(at("x (incomplete).txt")).unwrap(), b"typed");
            assert_eq!(fs::read(at("x.txt")).unwrap(), b"");
            let file = File::open(at("x.txt")).unwrap();
            assert!(matches!(mark_of(&file).unwrap(), Mark::OnlineOnly { .. }));
            assert!(!at("x (incomplete 2).txt").exists());
        }
    }

    #[test]
    fn what_was_written_in_the_open_never_goes_to_the_trash() {
        let home = Home::new();
        let mut folder = home.synced("Work");
        folder.storage = Some(choose_in(&home.around, &folder).unwrap());
        folder.own_marks = true;
        let place = home.around.home.join("Work");
        let known = Known::from([
            (online(&place.join("part.txt"), "abc"), "v1".to_owned()),
            (online(&place.join("more.txt"), "abcdefgh"), "v1".to_owned()),
        ]);
        leave_to(&home.around, &folder, Some(&known), &home.trash()).unwrap();
        let read = |name: &str| fs::read(place.join(name)).unwrap();
        assert_eq!(read("part (incomplete).txt"), b"abc");
        assert_eq!(read("more.txt"), b"abcdefgh");
    }

    #[test]
    fn a_folder_goes_where_the_user_wants_it_or_else_home() {
        let home = Home::new();
        let mut folder = begun(&home, home.synced("Work"));
        shown(&home, &mut folder);
        let to = home.around.home.join("Documents/Mine");
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        folder.goes_to = Some(to.to_str().unwrap().to_owned());
        assert_eq!(back_to(&home.around, &folder, &Known::new()).unwrap(), to);
        // The run ended before that was written down.
        assert_eq!(find(&home.around, &folder).unwrap(), to);
        assert_eq!(back_to(&home.around, &folder, &Known::new()).unwrap(), to);
        assert_eq!(fs::read(to.join("a.txt")).unwrap(), b"alpha");

        // The folder that was chosen is not there any more.
        let mut folder = begun(&home, home.synced("Other"));
        shown(&home, &mut folder);
        let gone = home.around.home.join("Gone/Other");
        folder.goes_to = Some(gone.to_str().unwrap().to_owned());
        let to = back_to(&home.around, &folder, &Known::new()).unwrap();
        assert_eq!(to, home.around.home.join("Other"));
    }

    /// The folder of a site's library goes into the one of its organisation, also when that is not there yet, and into
    /// the home folder when something else has that name.
    #[test]
    fn a_library_goes_back_into_the_folder_of_its_organisation() {
        let home = Home::new();
        let library = || {
            let name = "Team - Plans";
            let root = make_root_in(&home.around, name, &home.places).unwrap();
            fs::write(root.path().join("a.txt"), "alpha").unwrap();
            let folder = FolderRecord::binding(root.path(), &root.record(), None).unwrap();
            let mut folder = begun(&home, folder);
            folder.within = Some("Example".to_owned());
            folder
        };
        let organisation = home.around.home.join("Example");
        for expected in ["Team - Plans", "Team - Plans (2)"] {
            let folder = library();
            let place = back_to(&home.around, &folder, &Known::new()).unwrap();
            assert_eq!(place, organisation.join(expected));
            assert_eq!(fs::read(place.join("a.txt")).unwrap(), b"alpha");
            // The run ended before that was written down.
            assert_eq!(find(&home.around, &folder).unwrap(), place);
        }
        fs::remove_dir_all(&organisation).unwrap();
        fs::write(&organisation, "a file of the user's").unwrap();
        let place = back_to(&home.around, &library(), &Known::new()).unwrap();
        assert_eq!(place, home.around.home.join("Team - Plans"));
        assert_eq!(fs::read(&organisation).unwrap(), b"a file of the user's");
    }

    /// The user thought better of it before the folder was ever shown.
    #[test]
    fn a_folder_made_among_the_storage_folders_does_not_stay_there() {
        let home = Home::new();
        let to = home.around.home.join("Mine");
        for goes_to in [None, Some(&to)] {
            let root = make_root_in(&home.around, "OneDrive", &home.places).unwrap();
            fs::write(root.path().join("a.txt"), "alpha").unwrap();
            let folder = FolderRecord::binding(root.path(), &root.record(), None).unwrap();
            assert!(home.around.has(folder.folder()));
            assert!(!is_in_place_of(&home.around, &folder).unwrap());
            let mut folder = begun(&home, folder);
            assert_eq!(folder.files(), root.path());
            folder.goes_to = goes_to.map(|to| to.to_str().unwrap().to_owned());
            let expected = (goes_to.cloned()).unwrap_or_else(|| home.around.home.join("OneDrive"));
            let place = back_to(&home.around, &folder, &Known::new()).unwrap();
            assert_eq!(place, expected);
            assert!(!home.around.has(&place) && !root.path().exists());
            assert_eq!(fs::read(place.join("a.txt")).unwrap(), b"alpha");
        }
    }

    #[test]
    fn a_folder_no_account_got_goes_only_while_it_is_empty() {
        let home = Home::new();
        let root = make_root_in(&home.around, "OneDrive", &home.places).unwrap();
        fs::write(root.path().join("a.txt"), "alpha").unwrap();
        assert!(matches!(unmake_root(&root), Err(Trouble::Taken(_))));
        assert!(root.path().join("a.txt").exists());
        assert!(is_there(root.path(), &root.record()).unwrap());
        fs::remove_file(root.path().join("a.txt")).unwrap();
        unmake_root(&root).unwrap();
        assert!(!root.path().exists());
        assert!(matches!(unmake_root(&root), Err(Trouble::Missing)));
    }

    #[test]
    fn a_storage_folder_that_was_moved_goes_back_to_its_own_path() {
        let home = Home::new();
        let mut folder = begun(&home, home.synced("Work"));
        shown(&home, &mut folder);
        let own = folder.files().to_owned();
        assert!(matches!(make_way_back(&own), Err(Trouble::Taken(_))));
        let moved = home.around.home.join("Moved");
        fs::rename(&own, &moved).unwrap();
        fs::remove_dir(&home.around.base).unwrap();
        make_way_back(&own).unwrap();
        folder.path = moved.to_str().unwrap().to_owned();
        folder.storage.as_mut().unwrap().step = Step::Into;
        into_storage(&folder, &Known::new()).unwrap();
        assert_eq!(fs::read(own.join("a.txt")).unwrap(), b"alpha");
        assert!(!moved.exists());
    }

    #[test]
    fn a_word_goes_before_the_ending_and_a_name_never_gets_too_long() {
        assert_eq!(with_word(OsStr::new("a.txt"), " (2)"), "a (2).txt");
        assert_eq!(with_word(OsStr::new("a"), " (2)"), "a (2)");
        let long = with_word(OsStr::new(&"ü".repeat(200)), " (incomplete)");
        assert!(long.len() <= 255);
        assert!(long.to_str().unwrap().ends_with("ü (incomplete)"));
    }
}
