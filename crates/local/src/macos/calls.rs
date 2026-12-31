//! The calls on open files and folders that macOS has in its own way.

use std::{
    ffi::OsStr,
    fs::File,
    os::{
        fd::{AsFd, AsRawFd as _, OwnedFd},
        unix::ffi::OsStrExt as _,
    },
};

use rustix::{
    fs::{Dir, DirEntry, FileType, Mode, OFlags, XattrFlags},
    io::Errno,
};

use super::{
    beneath::{FOLDER, readable},
    lists,
};
use crate::{
    item::{Identity, Timestamp},
    name::{Name, SameNames},
    stat::Stat,
    system::{Asked, What},
};

/// The mark of what came from the internet: macOS looks closely at a program before it is run the first
/// time, and tells the user where it is from.
pub(super) const QUARANTINE: &str = "com.apple.quarantine";

/// What would keep other programs from writing to a file. macOS has nothing of the kind.
#[derive(Debug)]
pub(crate) enum Lease {}

impl Lease {
    /// macOS cannot say whether a program has `file` open for writing.
    pub(crate) fn ask(_file: OwnedFd) -> Asked {
        Asked::Impossible
    }

    pub(crate) fn is_whole(&self) -> bool {
        match *self {}
    }

    pub(crate) fn release(self) {
        match self {}
    }
}

/// The folder `name` in `dir`, as a place to work from.
pub(crate) fn folder_at(dir: impl AsFd, name: &Name) -> Result<OwnedFd, Errno> {
    rustix::fs::openat(dir, name.as_os_str(), FOLDER, Mode::empty())
}

/// The folder at `path`, only to say which one is meant.
pub(crate) fn folder_to_show(path: &std::path::Path) -> Result<OwnedFd, Errno> {
    rustix::fs::open(path, FOLDER, Mode::empty())
}

/// The item `name` in `dir`, a link itself, only to say which one is meant: that asks for no permission to
/// read, fetches nothing, and does not keep a disk from being ejected.
pub(crate) fn item_to_show(dir: impl AsFd, name: &Name) -> Result<OwnedFd, Errno> {
    let flags = OFlags::from_bits_retain((libc::O_EVTONLY | libc::O_SYMLINK).cast_unsigned())
        | OFlags::NONBLOCK
        | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name.as_os_str(), flags, Mode::empty())
}

/// Creates the empty file `name`, which nothing has, for the user alone: also what the folder's access list
/// would hand down to it is taken away, before anything is in it.
pub(crate) fn create_new(dir: impl AsFd, name: &Name) -> Result<File, Errno> {
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mode = Mode::RUSR | Mode::WUSR;
    let file = rustix::fs::openat(&dir, name.as_os_str(), flags, mode).map(File::from)?;
    let alone = lists::of_open(&file).and_then(|list| match list {
        Some(_) => lists::set(&file, None),
        None => Ok(()),
    });
    if let Err(errno) = alone {
        // Ours, empty, and made a moment ago.
        let _ = super::remove(dir, name);
        return Err(errno);
    }
    Ok(file)
}

/// The same file once more. It can still write: that it is closed for writing matters only where a program
/// can be told that writes, which is not so here.
pub(crate) fn only_for_reading(file: &File) -> Result<File, Errno> {
    file.as_fd()
        .try_clone_to_owned()
        .map(File::from)
        .map_err(|error| Errno::from_io_error(&error).unwrap_or(Errno::IO))
}

/// Writes to the disk what programs changed through memory maps. Only that moves the file's times here, not the
/// change itself, so it is done before a file is read and once more after it ([`nobody_writes`]).
pub(crate) fn write_back(file: impl AsFd) -> Result<(), Errno> {
    super::pages::write_pages(&file)?;
    rustix::fs::fsync(file)
}

/// Whether what was changed in `file` until now shows in its times: what came through a memory map does once it is
/// on the disk.
pub(crate) fn nobody_writes(file: &File) -> Result<bool, Errno> {
    write_back(file).map(|()| true)
}

/// Writes a file to the disk. `fsync` alone leaves it in the disk's own memory, which a power cut empties.
pub(crate) fn sync_file(file: impl AsFd) -> Result<(), Errno> {
    let file = file.as_fd();
    match rustix::fs::fcntl_fullfsync(file) {
        // Not every disk can be told to.
        Err(Errno::NOTSUP | Errno::OPNOTSUPP | Errno::INVAL | Errno::NOTTY) => {
            rustix::fs::fsync(file)
        }
        result => result,
    }
}

/// Writes several files to the disk. There is no call for many at once here.
pub(crate) fn sync_files(files: &[&File]) -> Result<(), Errno> {
    files.iter().try_for_each(|file| sync_file(*file))
}

/// Writes a file's content to the disk, and what is needed to read it.
pub(crate) fn sync_content(file: impl AsFd) -> Result<(), Errno> {
    sync_file(file)
}

/// Writes a folder's names to the disk. A folder that may be changed but not read cannot be opened
/// for that; to do it for any other of the same disk, `root`, writes them too.
pub(crate) fn sync_names(folder: impl AsFd, root: impl AsFd) -> Result<(), Errno> {
    match readable(folder) {
        Ok(folder) => sync_file(folder),
        Err(Errno::ACCESS) => sync_file(root),
        Err(errno) => Err(errno),
    }
}

/// Tells the system that a file came from the internet.
pub(crate) fn mark_as_downloaded(file: &File) -> Result<(), Errno> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |now| now.as_secs());
    // What browsers write: "ask before the first run", when, by whom, and no number of a download.
    let mark = format!("0081;{now:08x};Asya Drive;");
    rustix::fs::fsetxattr(file, QUARANTINE, mark.as_bytes(), XattrFlags::empty())
}

/// Two times as `fsetattrlist` takes them.
#[repr(C)]
struct Times {
    created: libc::timespec,
    modified: libc::timespec,
}

/// Gives a file its modification time, and leaves the others. The time it was made has to be said along
/// with it: macOS moves that back when it is given an earlier modification time alone, and a file is known
/// by the time it was made.
#[allow(
    unsafe_code,
    reason = "the call has no safe interface; the block says why it is sound"
)]
pub(crate) fn set_modified(file: &File, modified: Timestamp) -> Result<(), Errno> {
    let made = Stat::of(file)?.birth.ok_or(Errno::NOTSUP)?;
    let time = |time: Timestamp| libc::timespec {
        tv_sec: time.sec(),
        tv_nsec: time.nsec().into(),
    };
    let mut times = Times {
        created: time(made),
        modified: time(modified),
    };
    let mut which = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_CRTIME | libc::ATTR_CMN_MODTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // SAFETY: the file is open for as long as it is borrowed. `which` asks for two times, which are read in
    // the order of their bits, each a `timespec`: that is `Times`, whose size is given. Both live until the
    // call is over, and it writes to neither.
    let answer = unsafe {
        libc::fsetattrlist(
            file.as_raw_fd(),
            (&raw mut which).cast(),
            (&raw mut times).cast(),
            size_of::<Times>(),
            0,
        )
    };
    if answer == 0 {
        Ok(())
    } else {
        Err(last_error())
    }
}

/// What the last call of libc's failed with.
pub(super) fn last_error() -> Errno {
    Errno::from_io_error(&std::io::Error::last_os_error()).unwrap_or(Errno::IO)
}

/// Renames `old` in `from` to `new` in `to`, replacing nothing.
///
/// Where the disk takes upper and lower case, or the two ways to write `é`, for one name, a name that differs
/// only in that is taken: by the very item that is to get it.
pub(crate) fn rename_new(
    from: impl AsFd,
    old: &Name,
    to: impl AsFd,
    new: &OsStr,
) -> Result<(), Errno> {
    let (from, to) = (from.as_fd(), to.as_fd());
    match crate::unix::rename_new(from, old, to, new) {
        Err(Errno::EXIST) if is_the_same_name(from, old, to, new) => {
            rustix::fs::renameat(from, old.as_os_str(), to, new)
        }
        Err(Errno::NOTSUP) => Err(Errno::OPNOTSUPP),
        result => result,
    }
}

/// Whether both names are one entry of one folder, so that giving it the other spelling replaces nothing.
/// An item with a second entry (a hard link) is never taken for that.
fn is_the_same_name(from: impl AsFd, old: &Name, to: impl AsFd, new: &OsStr) -> bool {
    let key = |name: &Name| name.clash_key();
    let place = |folder: &dyn Fn() -> Result<Stat, Errno>| {
        folder().map(|stat| (stat.volume, who(&stat), stat.links, stat.is_dir()))
    };
    old.as_os_str() != new
        && key(old)
            .is_some_and(|old| Name::from_disk(new).ok().and_then(|new| key(&new)) == Some(old))
        && matches!((Stat::of(&from), Stat::of(&to)), (Ok(one), Ok(two))
            if one.volume == two.volume && one.inode == two.inode)
        && matches!(
            (place(&|| Stat::at(&from, old.as_os_str())), place(&|| Stat::at(&to, new))),
            (Ok(one), Ok(two)) if one == two && (one.2 == 1 || one.3)
        )
}

fn who(stat: &Stat) -> Identity {
    stat.identity(0)
}

/// Exchanges two names of one folder.
pub(crate) fn exchange(folder: impl AsFd, one: &Name, two: &Name) -> Result<(), Errno> {
    crate::unix::exchange(folder, one, two).map_err(|errno| match errno {
        Errno::NOTSUP => Errno::OPNOTSUPP,
        errno => errno,
    })
}

/// The longest name the file system takes, in bytes. It counts letters, not bytes (see [`super::names`]),
/// and says itself when one is too long.
#[allow(clippy::unnecessary_wraps, reason = "Linux asks the file system")]
pub(crate) fn name_max(_folder: impl AsFd) -> Result<usize, Errno> {
    Ok(usize::MAX)
}

/// What the disk takes for one name. APFS never tells apart how a letter is composed; whether it tells apart
/// upper and lower case was chosen when the disk was made.
#[allow(
    unsafe_code,
    reason = "the call has no safe interface; the block says why it is sound"
)]
pub(crate) fn same_names(folder: impl AsFd) -> Result<SameNames, Errno> {
    // SAFETY: the folder is open for as long as it is borrowed, and the call only reads.
    match unsafe { libc::fpathconf(folder.as_fd().as_raw_fd(), libc::_PC_CASE_SENSITIVE) } {
        0 => Ok(SameNames::LettersAndCase),
        1 => Ok(SameNames::Letters),
        _ => Err(last_error()),
    }
}

/// Where the names are read into: `readdir` has its own.
#[derive(Default)]
pub(crate) struct NamesBuffer;

impl NamesBuffer {
    pub(crate) fn new() -> Self {
        Self
    }
}

/// Reads the names in an open folder, one after the other; `.` and `..` are among them.
pub(crate) struct Names(Result<Dir, Option<Errno>>);

impl Names {
    pub(crate) fn new(folder: &OwnedFd, _buffer: &mut NamesBuffer) -> Self {
        Self(Dir::read_from(folder).map_err(Some))
    }

    pub(crate) fn next(&mut self) -> Option<Result<Entry, Errno>> {
        match &mut self.0 {
            Ok(names) => names.read().map(|entry| entry.map(Entry)),
            // Said once.
            Err(errno) => errno.take().map(Err),
        }
    }
}

/// One name of a folder.
pub(crate) struct Entry(DirEntry);

impl Entry {
    pub(crate) fn name(&self) -> &OsStr {
        OsStr::from_bytes(self.0.file_name().to_bytes())
    }

    pub(crate) fn what(&self) -> What {
        match self.0.file_type() {
            // A folder may be one whose content is elsewhere: that is looked at first.
            FileType::Directory | FileType::Unknown => What::Unknown,
            _ => What::Other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_early_time_leaves_the_time_a_file_was_made() {
        let file = tempfile::tempfile().unwrap();
        let before = Stat::of(&file).unwrap();
        let early = Timestamp {
            sec: 1_000_000_000,
            nsec: 123_456_789,
        };
        set_modified(&file, early).unwrap();
        let after = Stat::of(&file).unwrap();
        assert_eq!((after.mtime, after.birth), (early, before.birth));
    }

    #[test]
    fn a_name_gets_another_case_and_nothing_else_is_replaced() {
        let folder = tempfile::tempdir().unwrap();
        let at = std::fs::File::open(folder.path()).unwrap();
        let name = |name: &str| Name::from_disk(name).unwrap();
        std::fs::write(folder.path().join("report"), "one").unwrap();
        std::fs::write(folder.path().join("other"), "two").unwrap();
        rename_new(&at, &name("report"), &at, OsStr::new("Report")).unwrap();
        assert_eq!(
            rename_new(&at, &name("Report"), &at, OsStr::new("other")),
            Err(Errno::EXIST)
        );
        // Two names of one file stay two.
        std::fs::hard_link(folder.path().join("other"), folder.path().join("third")).unwrap();
        assert_eq!(
            rename_new(&at, &name("other"), &at, OsStr::new("third")),
            Err(Errno::EXIST)
        );
        let mut names: Vec<_> = std::fs::read_dir(folder.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["Report", "other", "third"]);
    }

    #[test]
    fn a_download_is_marked() {
        let file = tempfile::tempfile().unwrap();
        mark_as_downloaded(&file).unwrap();
        let mut mark = [0; 64];
        let read = rustix::fs::fgetxattr(&file, QUARANTINE, &mut mark[..]).unwrap();
        assert!(mark[..read].starts_with(b"0081;"));
    }
}
