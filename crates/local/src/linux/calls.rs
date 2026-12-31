//! The calls on open files and folders, and on what is directly in one.

use std::{
    ffi::OsStr,
    fs::File,
    mem::MaybeUninit,
    os::{
        fd::{AsFd, OwnedFd},
        unix::ffi::OsStrExt as _,
    },
};

use rustix::{
    fs::{FileType, IFlags, Mode, OFlags, RawDir, RawDirEntry, Timespec, Timestamps},
    io::Errno,
};

use super::{beneath::readable, filesystem::is_written_whole, people::Groups, stat::proc_path};
use crate::{
    item::Timestamp,
    name::{Name, SameNames},
    stat::Stat,
    system::What,
};

/// The folder `name` in `dir`, as a place to work from.
pub(crate) fn folder_at(dir: impl AsFd, name: &Name) -> Result<OwnedFd, Errno> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name.as_os_str(), flags, Mode::empty())
}

/// The folder at `path`, only to say which one is meant.
pub(crate) fn folder_to_show(path: &std::path::Path) -> Result<OwnedFd, Errno> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::open(path, flags, Mode::empty())
}

/// The item `name` in `dir`, a link itself, only to say which one is meant.
pub(crate) fn item_to_show(dir: impl AsFd, name: &Name) -> Result<OwnedFd, Errno> {
    let flags = OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name.as_os_str(), flags, Mode::empty())
}

/// Creates the empty file `name`, which nothing has, for the user alone.
pub(crate) fn create_new(dir: impl AsFd, name: &Name) -> Result<File, Errno> {
    let flags = OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name.as_os_str(), flags, Mode::RUSR | Mode::WUSR).map(File::from)
}

/// The same file, open for reading only.
pub(crate) fn only_for_reading(file: &File) -> Result<File, Errno> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC;
    rustix::fs::open(proc_path(file), flags, Mode::empty()).map(File::from)
}

/// Writes a file to the disk.
pub(crate) fn sync_file(file: impl AsFd) -> Result<(), Errno> {
    rustix::fs::fsync(file)
}

/// From how many files on the whole file system is written instead of each by itself. Below that somebody else's large copy
/// would hold up a few small files.
const TOGETHER: usize = 8;

/// Writes several files of one file system to the disk, with their attributes.
pub(crate) fn sync_files(files: &[&File]) -> Result<(), Errno> {
    if let Some(one) = files.first()
        && files.len() >= TOGETHER
        && is_written_whole(one)?
    {
        // One write of the disk's own log instead of one for each. It fails when any of them could not be written.
        rustix::fs::syncfs(one)?;
        // But ext4 and F2FS say that all went well when they shut down for an error before. This tells it.
        return rustix::fs::fsync(one);
    }
    files.iter().try_for_each(|file| rustix::fs::fsync(*file))
}

/// Whether nobody can be changing `file` without its times showing it: a write moves them at once here.
#[allow(clippy::unnecessary_wraps, reason = "the other systems are asked")]
pub(crate) fn nobody_writes(_file: &File) -> Result<bool, Errno> {
    Ok(true)
}

/// Writes to the disk what programs changed through memory maps: from then on the next write to any page
/// moves the file's times.
pub(crate) fn write_back(file: impl AsFd) -> Result<(), Errno> {
    rustix::fs::fsync(file)
}

/// Writes a file's content to the disk, and what is needed to read it.
pub(crate) fn sync_content(file: impl AsFd) -> Result<(), Errno> {
    rustix::fs::fdatasync(file)
}

/// Writes a folder's names to the disk. A folder that may be changed but not read cannot be opened
/// for that, so then the whole file system, that of `root`, is written.
pub(crate) fn sync_names(folder: impl AsFd, root: impl AsFd) -> Result<(), Errno> {
    match readable(folder) {
        Ok(folder) => rustix::fs::fsync(folder),
        Err(Errno::ACCESS) => rustix::fs::syncfs(root),
        Err(errno) => Err(errno),
    }
}

/// Tells the system that a file came from the internet. Linux has no such mark that programs heed.
#[allow(clippy::unnecessary_wraps, reason = "it can fail on the other systems")]
pub(crate) fn mark_as_downloaded(_file: &File) -> Result<(), Errno> {
    Ok(())
}

/// Gives a file its modification time, and leaves the others.
pub(crate) fn set_modified(file: &File, modified: Timestamp) -> Result<(), Errno> {
    let times = Timestamps {
        last_access: Timespec {
            tv_sec: 0,
            tv_nsec: rustix::fs::UTIME_OMIT,
        },
        last_modification: Timespec {
            tv_sec: modified.sec(),
            tv_nsec: modified.nsec().into(),
        },
    };
    rustix::fs::futimens(file, &times)
}

/// The longest name the file system takes, in bytes.
pub(crate) fn name_max(folder: impl AsFd) -> Result<usize, Errno> {
    let most = rustix::fs::fstatvfs(folder)?.f_namemax;
    Ok(usize::try_from(most).unwrap_or(usize::MAX))
}

/// `linux/fs.h`, `FS_CASEFOLD_FL`: the folder takes names for one that differ in upper and lower case or in how a
/// letter is composed.
const FOLDS_NAMES: IFlags = IFlags::from_bits_retain(0x4000_0000);

/// Whether the folder was made to fold names (`chattr +F`, on ext4, F2FS and tmpfs), which those made in it are too.
pub(crate) fn folds_names(folder: impl AsFd) -> bool {
    // A file system without such flags has no such folders.
    readable(folder)
        .and_then(rustix::fs::ioctl_getflags)
        .is_ok_and(|flags| flags.contains(FOLDS_NAMES))
}

/// What the file system takes for one name: only what is the same byte for byte. A folder that folds names is no
/// sync folder (`FileSystem::of`), but tests use one for what a Mac's disk does.
#[allow(clippy::unnecessary_wraps, reason = "macOS asks the disk")]
pub(crate) fn same_names(folder: impl AsFd) -> Result<SameNames, Errno> {
    Ok(if folds_names(folder) {
        SameNames::LettersAndCase
    } else {
        SameNames::Bytes
    })
}

/// Renames `old` in `from` to `new` in `to`, replacing nothing.
#[cfg(not(any(test, feature = "testing")))]
pub(crate) use crate::unix::rename_new;

/// Renames `old` in `from` to `new` in `to`, replacing nothing. In a folder that folds names a name gets another
/// spelling too, as on a Mac: Linux itself cannot do that, so it takes two steps, which is why no program of ours uses
/// such a folder.
#[cfg(any(test, feature = "testing"))]
pub(crate) fn rename_new(
    from: impl AsFd,
    old: &Name,
    to: impl AsFd,
    new: &OsStr,
) -> Result<(), Errno> {
    use rustix::fs::{AtFlags, fstat, renameat, statat};

    let (from, to) = (from.as_fd(), to.as_fd());
    let result = crate::unix::rename_new(from, old, to, new);
    if result != Err(Errno::EXIST) || !folds_names(from) || old.as_os_str() == new {
        return result;
    }
    let who = |stat: rustix::fs::Stat| (stat.st_dev, stat.st_ino);
    let one = statat(from, old.as_os_str(), AtFlags::SYMLINK_NOFOLLOW)?;
    let two = statat(to, new, AtFlags::SYMLINK_NOFOLLOW)?;
    let is_folder = FileType::from_raw_mode(one.st_mode) == FileType::Directory;
    let is_one_place = who(fstat(from)?) == who(fstat(to)?)
        && who(one) == who(two)
        && Name::from_disk(new).ok().and_then(|new| new.clash_key()) == old.clash_key();
    if !is_one_place || !is_folder && one.st_nlink > 1 {
        return result;
    }
    renameat(from, old.as_os_str(), to, c".asya-drive-between")?;
    renameat(to, c".asya-drive-between", to, new)
}

/// Whether somebody other than the user and `root` can write to the open `item`.
pub(crate) fn others_can_write(item: impl AsFd, stat: &Stat) -> Result<bool, Errno> {
    Groups::read().others_can_write(stat, &proc_path(item))
}

/// Where the names are read into.
#[derive(Default)]
pub(crate) struct NamesBuffer(Vec<MaybeUninit<u8>>);

impl NamesBuffer {
    pub(crate) fn new() -> Self {
        Self(vec![MaybeUninit::uninit(); 64 * 1024])
    }
}

/// Reads the names in an open folder, one after the other; `.` and `..` are among them.
pub(crate) struct Names<'a>(RawDir<'a, &'a OwnedFd>);

impl<'a> Names<'a> {
    pub(crate) fn new(folder: &'a OwnedFd, buffer: &'a mut NamesBuffer) -> Self {
        Self(RawDir::new(folder, &mut buffer.0))
    }

    pub(crate) fn next(&mut self) -> Option<Result<Entry<'_>, Errno>> {
        self.0.next().map(|entry| entry.map(Entry))
    }
}

/// One name of a folder.
pub(crate) struct Entry<'a>(RawDirEntry<'a>);

impl Entry<'_> {
    pub(crate) fn name(&self) -> &OsStr {
        OsStr::from_bytes(self.0.file_name().to_bytes())
    }

    pub(crate) fn what(&self) -> What {
        match self.0.file_type() {
            FileType::Directory => What::Folder,
            FileType::Unknown => What::Unknown,
            _ => What::Other,
        }
    }
}
