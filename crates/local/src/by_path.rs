//! Moving the user's items to the system's trash where that takes a path and not what we have open: on macOS and
//! Windows. So what went is looked at afterwards, and put back when it is not the one that was to go.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use crate::{
    error::{During as _, Error, TrashProblem, Unexpected},
    item::{FileState, Identity, Item},
    name::{NAME_MAX, Name, RelPath, random_hex},
    root::SyncRoot,
    stat::Stat,
    steps::step,
    sys::{self, Errno, Open, rename_new},
    trash::{Goal, Trash, Trashed},
};

/// How many numbered names are tried before a random one.
const NUMBERED: u32 = 100;
/// What the name of an old version gets in the trash.
const OLDER: &str = " (older version)";

/// Where the items go.
#[derive(Debug)]
pub(crate) enum Can {
    /// The system's trash of the root's disk.
    Systems,
    /// A folder of its own, for [`Trash::home_only`].
    Folder(PathBuf),
}

impl Can {
    /// Moves what is at `path`, which `held` is open on, into it; where it is then.
    fn take(&self, path: &Path, held: Option<&Open>) -> Result<PathBuf, Error> {
        let Self::Folder(folder) = self else {
            return sys::take_to_the_trash(path, held);
        };
        let name = path.file_name().ok_or(Error::Name)?;
        for attempt in 0..NUMBERED * 2 {
            let to = folder.join(numbered(name, "", attempt)?.as_os_str());
            match sys::rename_paths(path, &to) {
                Ok(()) => return Ok(to),
                Err(Errno::EXIST) => {}
                Err(Errno::NOENT) => return Err(Error::Changed(Unexpected::Gone)),
                Err(errno) => return Err(Error::os("move to the trash", errno)),
            }
        }
        Err(Error::Trash(TrashProblem::Full))
    }
}

/// The name `name` with `note` and a number before its extension; the first attempt has no number.
fn numbered(name: &OsStr, note: &str, attempt: u32) -> Result<Name, Error> {
    let bytes = name.as_encoded_bytes();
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
    // Not in the middle of a letter: a disk takes only text.
    while cut < stem.len() && stem[cut] & 0xc0 == 0x80 {
        cut -= 1;
    }
    let whole = [&stem[..cut], note.as_bytes(), number.as_bytes(), extension].concat();
    Name::from_disk(sys::os_str(&whole)).map_err(|_| Error::Name)
}

/// An item on its way to the trash.
struct Leaving<'a> {
    dir: &'a Open,
    /// The name it has, and is to have again if it does not go.
    name: &'a Name,
    /// The one it goes with.
    shown: Name,
    /// Open on it, wherever it is moved. `None` for what cannot be opened (a socket).
    held: Option<Open>,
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
        if !trash.is_home_only {
            return sys::trash_is_there(self.path()).map(|()| Can::Systems);
        }
        let folder = trash.data_home.join("Trash/files");
        sys::make_trash_folder(&folder).during("create the trash")?;
        let stat = Stat::at_path(&folder).during("read the trash")?;
        if stat.volume == self.tree.volume() {
            Ok(Can::Folder(folder))
        } else {
            Err(Error::Trash(TrashProblem::NoneHere))
        }
    }

    /// Moves the item `path` into `can`, deleted from `original`. `accept` says once more that it may go,
    /// and how many bytes it holds.
    ///
    /// An old version has a name of ours when it goes. In the Trash nobody would find it by that, so it gets
    /// its own with a note first. A crash between the two leaves a copy the user sees, and loses nothing;
    /// [`take_back`](Self::take_back) finds it.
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
        let held = sys::hold(&dir, &name)?;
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
            .and_then(|()| can.take(&from, leaving.held.as_ref()));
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

    /// Gives the old version `expected` of `wanted` its temporary name `temp` again, which nothing has, when a crash
    /// stopped it on its way to the trash.
    pub(crate) fn take_back(
        &self,
        dir: &Open,
        temp: &Name,
        wanted: &Name,
        expected: &FileState,
    ) -> Result<(), Error> {
        let Some(shown) = self.with_a_note(dir, wanted, expected.identity)? else {
            return Ok(());
        };
        step("take an old version back")?;
        rename_new(dir, &shown, dir, temp.as_os_str()).during("take an old version back")
    }

    /// The name the item `identity` has in `dir` when it is an old version of `wanted` that has its note already and
    /// is not in the trash yet.
    fn with_a_note(
        &self,
        dir: &Open,
        wanted: &Name,
        identity: Identity,
    ) -> Result<Option<Name>, Error> {
        // It took the first name that was free.
        for attempt in 0..NUMBERED {
            let shown = numbered(wanted.as_os_str(), OLDER, attempt)?;
            match self.item_at(dir, &shown)? {
                None => break,
                Some(item) if item.identity() == identity => return Ok(Some(shown)),
                Some(_) => {}
            }
        }
        Ok(None)
    }

    pub(crate) fn has_a_note(&self, path: &RelPath, identity: Identity) -> Result<bool, Error> {
        let (folder, wanted) = path.split().ok_or(Error::Name)?;
        let dir = self.folder(&folder)?;
        Ok(self.with_a_note(&dir, &wanted, identity)?.is_some())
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
            .and_then(|()| sys::look_at_trashed(leaving.held.as_ref(), now))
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
                    sys::rename_from_path(now, leaving.dir, leaving.name.as_os_str())
                } else {
                    sys::rename_paths(now, from)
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
            path: now.to_owned(),
            item,
            bytes,
            as_expected,
        })
    }
}

/// Gives the item `name` a name the user knows it by: the one it had, `wanted`, with a note.
fn rename_to_show(dir: &Open, name: &Name, wanted: &Name) -> Result<Name, Error> {
    step("give an old version its name")?;
    for attempt in 0..NUMBERED * 2 {
        let shown = numbered(wanted.as_os_str(), OLDER, attempt)?;
        match rename_new(dir, name, dir, shown.as_os_str()) {
            Ok(()) => return Ok(shown),
            Err(Errno::EXIST) => {}
            Err(Errno::NOENT) => return Err(Error::Changed(Unexpected::Gone)),
            Err(errno) => return Err(Error::os("rename an item", errno)),
        }
    }
    Err(Error::Trash(TrashProblem::Full))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_version_keeps_its_name_and_its_extension() {
        let name = |name: &str, note, attempt| numbered(OsStr::new(name), note, attempt).unwrap();
        let old = OLDER;
        assert_eq!(name("a.txt", old, 0).as_os_str(), "a (older version).txt");
        assert_eq!(name("a.txt", old, 1).as_os_str(), "a (older version) 2.txt");
        assert_eq!(name(".hidden", "", 1).as_os_str(), ".hidden 2");
        let long = name(&format!("{}.txt", "é".repeat(200)), old, NUMBERED);
        assert!(long.as_os_str().len() <= NAME_MAX);
        assert!(long.as_text().unwrap().strip_suffix(".txt").is_some());
    }
}
