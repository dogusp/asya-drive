//! Moving the user's items to the Trash, by the call the Finder's own programs use (`trashItemAtURL`), so
//! that "Put Back" knows where they were.
//!
//! It takes a path and not what we have open, so what went is looked at afterwards, and put back when it is
//! not the one that was to go. The Trash itself is closed to programs without the user's consent for the
//! whole disk: what is in it is therefore asked through what was opened before, where the way by its path is
//! refused.

use std::{
    ffi::OsStr,
    io,
    os::{
        fd::OwnedFd,
        unix::{ffi::OsStrExt as _, fs::DirBuilderExt as _},
    },
    path::{Path, PathBuf},
};

use objc2::rc::autoreleasepool;
use objc2_foundation::{
    NSCocoaErrorDomain, NSError, NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask,
    NSURL,
};
use rustix::{
    fs::{Mode, OFlags, RenameFlags},
    io::Errno,
};

use crate::{
    error::{During as _, Error, TrashProblem, Unexpected},
    item::Item,
    name::{NAME_MAX, Name, RelPath, random_hex},
    root::SyncRoot,
    stat::Stat,
    steps::step,
    trash::{Goal, Trash, Trashed},
    unix::rename_new,
};

/// How many numbered names are tried before a random one.
const NUMBERED: u32 = 100;

/// Where the items go.
#[derive(Debug)]
pub(crate) enum Can {
    /// The system's Trash of the root's disk.
    Systems,
    /// A folder of its own, for [`Trash::home_only`].
    Folder(PathBuf),
}

impl Can {
    /// Moves what is at `path` into it; where it is then.
    fn take(&self, path: &Path) -> Result<PathBuf, Error> {
        match self {
            Self::Systems => autoreleasepool(|_| {
                let url = NSURL::from_file_path(path).ok_or(Error::Name)?;
                let mut now = None;
                NSFileManager::defaultManager()
                    .trashItemAtURL_resultingItemURL_error(&url, Some(&mut now))
                    .map_err(|error| refusal(&error))?;
                // It went, and nobody says where: that is no "nothing was changed".
                now.and_then(|now| now.to_file_path())
                    .ok_or_else(|| Error::Trash(TrashProblem::NoneHere).late())
            }),
            Self::Folder(folder) => {
                let name = path.file_name().ok_or(Error::Name)?;
                for attempt in 0..NUMBERED * 2 {
                    let to = folder.join(numbered(name, "", attempt)?.as_os_str());
                    match rename(path, &to) {
                        Ok(()) => return Ok(to),
                        Err(Errno::EXIST) => {}
                        Err(Errno::NOENT) => return Err(Error::Changed(Unexpected::Gone)),
                        Err(errno) => return Err(Error::os("move to the trash", errno)),
                    }
                }
                Err(Error::Trash(TrashProblem::Full))
            }
        }
    }
}

/// Renames by whole paths, replacing nothing.
fn rename(from: &Path, to: &Path) -> Result<(), Errno> {
    let here = rustix::fs::CWD;
    rustix::fs::renameat_with(here, from, here, to, RenameFlags::NOREPLACE)
}

/// Why the system did not take an item. Its text may hold the item's name, so only the number is kept.
fn refusal(error: &NSError) -> Error {
    // `Foundation/FoundationErrors.h`.
    const NO_SUCH_FILE: isize = 4;
    const NO_SUCH_FILE_TO_READ: isize = 260;
    const NO_PERMISSION: isize = 513;
    const OUT_OF_SPACE: isize = 640;
    const READ_ONLY: isize = 642;
    const UNSUPPORTED: isize = 3328;
    let what = "move to the trash";
    // SAFETY: a constant of the framework's, there since before it can be asked for.
    #[allow(unsafe_code, reason = "a constant of the framework's")]
    let is_cocoas = &*error.domain() == unsafe { NSCocoaErrorDomain };
    match error.code() {
        NO_SUCH_FILE | NO_SUCH_FILE_TO_READ if is_cocoas => Error::Changed(Unexpected::Gone),
        NO_PERMISSION if is_cocoas => Error::Denied { what },
        OUT_OF_SPACE if is_cocoas => Error::NoSpace,
        READ_ONLY if is_cocoas => Error::ReadOnly,
        UNSUPPORTED if is_cocoas => Error::Trash(TrashProblem::NoneHere),
        code => Error::Io {
            what,
            source: io::Error::other(format!("macOS answered with error {code}")),
        },
    }
}

/// The name `name` with `note` and a number before its extension; the first attempt has no number.
fn numbered(name: &OsStr, note: &str, attempt: u32) -> Result<Name, Error> {
    let bytes = name.as_bytes();
    let dot = bytes
        .iter()
        .rposition(|byte| *byte == b'.')
        .filter(|dot| *dot > 0 && bytes.len() - dot <= 16)
        .unwrap_or(bytes.len());
    let (stem, extension) = bytes.split_at(dot);
    let number = match attempt {
        0 => String::new(),
        1..NUMBERED => format!(" {}", attempt + 1),
        _ => format!(" {}", random_hex()?),
    };
    let room = NAME_MAX - note.len() - number.len() - extension.len();
    let mut cut = stem.len().min(room);
    // Not in the middle of a letter: APFS takes only text.
    while cut < stem.len() && stem[cut] & 0xc0 == 0x80 {
        cut -= 1;
    }
    let whole = [&stem[..cut], note.as_bytes(), number.as_bytes(), extension].concat();
    Name::from_disk(OsStr::from_bytes(&whole)).map_err(|_| Error::Name)
}

/// An item on its way to the trash.
struct Leaving<'a> {
    dir: &'a OwnedFd,
    /// The name it has, and is to have again if it does not go.
    name: &'a Name,
    /// The one it goes with.
    shown: Name,
    /// Open on it, wherever it is moved. `None` for what cannot be opened (a socket).
    held: Option<OwnedFd>,
}

impl Leaving<'_> {
    /// Gives it its own name again.
    fn back(&self) -> Result<(), Error> {
        if self.shown == *self.name {
            return Ok(());
        }
        rename_new(self.dir, &self.shown, self.dir, self.name.as_os_str())
            .map_err(|errno| Error::os("put an item back", errno).late())
    }
}

impl SyncRoot {
    /// The trash that can take this root's items.
    pub(crate) fn can(&self, trash: &Trash) -> Result<Can, Error> {
        if trash.is_home_only {
            let folder = trash.data_home.join("Trash/files");
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&folder)
                .during("create the trash")?;
            let stat = Stat::at_path(&folder).during("read the trash")?;
            return if stat.volume == self.tree.volume() {
                Ok(Can::Folder(folder))
            } else {
                Err(Error::Trash(TrashProblem::NoneHere))
            };
        }
        autoreleasepool(|_| {
            let root = NSURL::from_directory_path(self.path()).ok_or(Error::Name)?;
            NSFileManager::defaultManager()
                .URLForDirectory_inDomain_appropriateForURL_create_error(
                    NSSearchPathDirectory::TrashDirectory,
                    NSSearchPathDomainMask::UserDomainMask,
                    Some(&root),
                    false,
                )
                .map(|_| Can::Systems)
                .map_err(|error| match refusal(&error) {
                    // A disk without one: a server's, or one that cannot be written to.
                    Error::Changed(_) | Error::Io { .. } => Error::Trash(TrashProblem::NoneHere),
                    error => error,
                })
        })
    }

    /// Moves the item `path` into `can`, deleted from `original`. `accept` says once more that it may go,
    /// and how many bytes it holds.
    ///
    /// An old version has a name of ours when it goes. In the Trash nobody would find it by that, so it gets
    /// its own with a note first. A crash between the two leaves a copy the user sees, and loses nothing.
    pub(crate) fn discard_item(
        &self,
        can: &Can,
        path: &RelPath,
        original: &RelPath,
        goal: &Goal<'_>,
        accept: &mut dyn FnMut() -> Result<u64, Error>,
    ) -> Result<Trashed, Error> {
        let (folder, name) = path.split().ok_or(Error::Name)?;
        let (_, wanted) = original.split().ok_or(Error::Name)?;
        let dir = match self.folder(&folder) {
            Err(Error::NotFound) => return Err(Error::Changed(Unexpected::Gone)),
            dir => dir?,
        };
        goal.before(self.item_at(&dir, &name)?)?;
        let held = hold(&dir, &name);
        step("check the item to trash")?;
        goal.before(self.item_at(&dir, &name)?)?;
        if let Some(held) = &held {
            let held = Stat::of(held).during("read an item")?;
            if held.identity(self.fs_id()) != goal.identity() {
                return Err(Error::Changed(Unexpected::Other));
            }
        }
        let leaving = Leaving {
            shown: if name == wanted {
                name.clone()
            } else {
                rename_to_show(&dir, &name, &wanted)?
            },
            dir: &dir,
            name: &name,
            held,
        };
        let from = self.path().join(folder.join(&leaving.shown).as_path());
        let gone = step("move to the trash")
            // The path has to lead to it still: the root or a folder in it may have been moved.
            .and_then(|()| match Stat::at_path(&from) {
                Ok(there) if there.identity(self.fs_id()) == goal.identity() => Ok(()),
                Ok(_) | Err(Errno::NOENT) => Err(Error::Changed(Unexpected::Gone)),
                Err(errno) => Err(Error::os("look at the item to trash", errno)),
            })
            .and_then(|()| can.take(&from));
        let now = match gone {
            Ok(now) => now,
            // Whether it is there or in the trash is not known.
            Err(error @ Error::Io { .. }) if leaving.back().is_err() => return Err(error),
            Err(error) => {
                leaving.back()?;
                return Err(error);
            }
        };
        self.look_after(&leaving, &from, &now, goal, accept)
    }

    /// Looks whether what is in the trash now, at `now`, is what was to go there; if not, puts it back.
    fn look_after(
        &self,
        leaving: &Leaving<'_>,
        from: &Path,
        now: &Path,
        goal: &Goal<'_>,
        accept: &mut dyn FnMut() -> Result<u64, Error>,
    ) -> Result<Trashed, Error> {
        let (stat, is_open) = step("look at the trashed item")
            .and_then(|()| look(leaving.held.as_ref(), now))
            .map_err(Error::late)?;
        let item = stat.item(self.fs_id());
        let is_ours = item.identity() == goal.identity();
        let found = if !is_ours {
            Err(Error::Changed(Unexpected::Other))
        } else if !goal.after(&item) {
            Err(Error::Changed(Unexpected::Edited))
        } else if is_open || !matches!(item, Item::Folder(_)) {
            accept()
        } else {
            // A folder in the Trash of a Mac that does not let us read there. It was read whole right
            // before; what a program did in it in between is in the Trash with it.
            Ok(0)
        };
        let (bytes, as_expected) = match found {
            Ok(bytes) => (bytes, true),
            Err(why) => {
                let back = if is_ours {
                    let here = rustix::fs::CWD;
                    let name = leaving.name.as_os_str();
                    rustix::fs::renameat_with(here, now, leaving.dir, name, RenameFlags::NOREPLACE)
                } else {
                    rename(now, from)
                };
                if back.is_ok() {
                    self.sync_folder(leaving.dir)?;
                    return Err(why);
                }
                (item.as_file().map_or(0, |state| state.size), false)
            }
        };
        // The Trash is on the same disk, so this writes its names too.
        self.sync_folder(leaving.dir)?;
        Ok(Trashed {
            trash: now.parent().unwrap_or(now).to_owned(),
            name: now.file_name().unwrap_or_default().to_owned(),
            item,
            bytes,
            as_expected,
        })
    }
}

/// Opens the item only to follow it: that asks for no permission to read, fetches nothing, and does not keep
/// a disk from being ejected.
fn hold(dir: &OwnedFd, name: &Name) -> Option<OwnedFd> {
    let flags = OFlags::from_bits_retain((libc::O_EVTONLY | libc::O_SYMLINK).cast_unsigned())
        | OFlags::NONBLOCK
        | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name.as_os_str(), flags, Mode::empty()).ok()
}

/// Gives the item `name` a name the user knows it by: the one it had, `wanted`, with a note.
fn rename_to_show(dir: &OwnedFd, name: &Name, wanted: &Name) -> Result<Name, Error> {
    step("give an old version its name")?;
    for attempt in 0..NUMBERED * 2 {
        let shown = numbered(wanted.as_os_str(), " (older version)", attempt)?;
        match rename_new(dir, name, dir, shown.as_os_str()) {
            Ok(()) => return Ok(shown),
            Err(Errno::EXIST) => {}
            Err(Errno::NOENT) => return Err(Error::Changed(Unexpected::Gone)),
            Err(errno) => return Err(Error::os("rename an item", errno)),
        }
    }
    Err(Error::Trash(TrashProblem::Full))
}

/// What is at `now` in the trash, and whether the trash can be read.
fn look(held: Option<&OwnedFd>, now: &Path) -> Result<(Stat, bool), Error> {
    match Stat::at_path(now) {
        Ok(stat) => {
            let is_open = !stat.is_dir() || crate::unix::open_through_links(now).is_ok();
            Ok((stat, is_open))
        }
        Err(errno @ (Errno::PERM | Errno::ACCESS)) => {
            let refused = || Error::os("look at a trashed item", errno);
            let held = held.ok_or_else(refused)?;
            let path = rustix::fs::getpath(held).during("look at a trashed item")?;
            // By the end of the path: the beginning can be written in two ways.
            let is_there =
                Path::new(OsStr::from_bytes(path.to_bytes())).file_name() == now.file_name();
            if is_there {
                let stat = Stat::of(held).during("look at a trashed item")?;
                Ok((stat, false))
            } else {
                Err(refused())
            }
        }
        Err(errno) => Err(Error::os("look at a trashed item", errno)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_version_keeps_its_name_and_its_extension() {
        let name = |name: &str, note, attempt| numbered(OsStr::new(name), note, attempt).unwrap();
        let old = " (older version)";
        assert_eq!(name("a.txt", old, 0).as_os_str(), "a (older version).txt");
        assert_eq!(name("a.txt", old, 1).as_os_str(), "a (older version) 2.txt");
        assert_eq!(name(".hidden", "", 1).as_os_str(), ".hidden 2");
        let long = name(&format!("{}.txt", "é".repeat(200)), old, NUMBERED);
        assert!(long.as_os_str().len() <= NAME_MAX);
        assert!(long.as_text().unwrap().strip_suffix(".txt").is_some());
    }

    #[test]
    fn the_systems_trash_takes_a_file_and_says_where_it_is() {
        // On the disk of the home folder, whose Trash is there.
        let home = std::env::var_os("HOME").unwrap();
        let folder = tempfile::tempdir_in(home).unwrap();
        let path = folder.path().join("asya drive test.txt");
        std::fs::write(&path, "x").unwrap();
        let before = Stat::at_path(&path).unwrap();
        let now = Can::Systems.take(&path).unwrap();
        assert!(!path.exists());
        let after = Stat::at_path(&now).unwrap();
        assert_eq!(after.identity(0), before.identity(0));
        std::fs::remove_file(now).unwrap();
        assert!(matches!(
            Can::Systems.take(&path),
            Err(Error::Changed(Unexpected::Gone))
        ));
    }
}
