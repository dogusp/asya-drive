//! Moving the user's items to the system's trash: the rules, the same everywhere. How one gets there
//! is each system's own (`trash` in its folder).

use std::{
    collections::HashMap,
    ffi::OsString,
    ops::ControlFlow,
    path::{Path, PathBuf},
};

use crate::{
    error::{During as _, Error, Unexpected},
    item::{Expected, FileState, Identity, Item},
    name::{Name, RelPath},
    root::SyncRoot,
    scan::{Place, Reading, ScanEvent, ScanOptions, scan},
    stat::Stat,
    sys::{self, Beneath, readable},
    system::Asked,
    write::{AsExpected, Displaced},
};

/// The user's trash.
#[derive(Debug, Clone)]
pub struct Trash {
    pub(crate) data_home: PathBuf,
    /// Whether the one at the top of a disk is none.
    pub(crate) is_home_only: bool,
}

/// An item in the trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    /// The trash it is in.
    pub trash: PathBuf,
    /// Its name there.
    pub name: OsString,
    /// Where it is now: on Linux in the `files` of the trash, elsewhere in the trash itself.
    pub path: PathBuf,
    /// What it is.
    pub item: Item,
    /// How many bytes its files hold. Asya Drive puts every replaced version in the trash and never
    /// empties it, so the sum of these is what the window shows as "in the trash by Asya Drive".
    pub bytes: u64,
    /// Whether it is as the caller expected. If not, it was changed at the last moment and could
    /// not be put back, because something else had its name by then.
    pub as_expected: bool,
}

impl Trash {
    /// The trash of the user whose `$XDG_DATA_HOME` is `data_home` (`~/.local/share`).
    #[must_use]
    pub fn new(data_home: &Path) -> Self {
        Self {
            data_home: data_home.to_owned(),
            is_home_only: false,
        }
    }

    /// Without the trash at the top of the disk, as on one whose top folder is not the user's to write
    /// to. Tests are on disks of every kind, `/tmp` among them, where everybody can make one.
    #[must_use]
    pub fn home_only(self) -> Self {
        Self {
            is_home_only: true,
            ..self
        }
    }
}

/// What an item must be right before and after it is moved.
pub(crate) enum Goal<'a> {
    /// This file, untouched.
    File(&'a FileState),
    /// This file with this content; its other times may have moved.
    Content(&'a FileState),
    /// This item, whatever is in it.
    Item(Identity),
}

impl Goal<'_> {
    pub(crate) fn before(&self, item: Option<Item>) -> Result<(), Error> {
        if let Self::File(state) = self {
            return Expected::File(**state).before(item);
        }
        let item = item.ok_or(Error::Changed(Unexpected::Gone))?;
        if item.identity() != self.identity() {
            Err(Error::Changed(Unexpected::Other))
        } else if self.after(&item) {
            Ok(())
        } else {
            Err(Error::Changed(Unexpected::Edited))
        }
    }

    pub(crate) fn after(&self, item: &Item) -> bool {
        match self {
            Self::File(state) | Self::Content(state) => Expected::File(**state).after(item),
            Self::Item(identity) => item.identity() == *identity,
        }
    }

    pub(crate) fn identity(&self) -> Identity {
        match self {
            Self::File(state) | Self::Content(state) => state.identity,
            Self::Item(identity) => *identity,
        }
    }
}

impl SyncRoot {
    /// Whether the trash can take items of this root. Asked when a root is bound and before a
    /// cycle that replaces or removes anything, so the user is told at once and not file by file.
    ///
    /// # Errors
    ///
    /// [`Error::Trash`], [`Error::Denied`], [`Error::ReadOnly`], [`Error::Io`].
    pub fn trash_usable(&self, trash: &Trash) -> Result<(), Error> {
        self.can(trash).map(drop)
    }

    /// Moves the file `path` to the trash, when it is still `expected`, untouched, and no program
    /// has it open for writing: what that one saves next would land in the trash unnoticed (where
    /// the system gives no lease on the file, this is not known). A change made in the last moment
    /// is noticed after the move, and the file is put back.
    ///
    /// # Errors
    ///
    /// [`Error::Changed`] when it is not `expected`, [`Error::InUse`], [`Error::Trash`], [`Error::Denied`],
    /// [`Error::ReadOnly`], [`Error::NoSpace`]: then the file is where it was. After
    /// [`Error::Io`], [`look`](Self::look): it is there or in the trash.
    pub fn trash_file(
        &self,
        trash: &Trash,
        path: &RelPath,
        expected: &FileState,
    ) -> Result<Trashed, Error> {
        let can = self.can(trash)?;
        let size = expected.size;
        self.discard_item(&can, path, path, &Goal::File(expected), &mut || Ok(size))
    }

    /// Moves the folder `path` with all in it to the trash as one item, which the user can restore
    /// as one, when `accept` accepts everything in it.
    ///
    /// The folder is read before the move and once more after it, so **`accept` runs twice over
    /// everything**: it must answer the same for the same item and count nothing up. It is told each item (but
    /// for the folder's own [`ScanEvent::Folder`]; paths are relative to the folder) and answers
    /// whether it may go: a file only when it is as it was at the last sync, for instance. When it
    /// refuses one, or something cannot be read or changes meanwhile, the folder stays or is put
    /// back.
    ///
    /// # Errors
    ///
    /// As for [`trash_file`](Self::trash_file), with [`Unexpected::Contents`] when something in it
    /// was not accepted, and [`Error::InUse`] when a program writes to a file in it.
    pub fn trash_folder(
        &self,
        trash: &Trash,
        path: &RelPath,
        identity: &Identity,
        accept: &mut dyn FnMut(ScanEvent<'_>) -> bool,
    ) -> Result<Trashed, Error> {
        let can = self.can(trash)?;
        let folder = match self.folder(path) {
            Err(Error::NotFound) => return Err(Error::Changed(Unexpected::Gone)),
            folder => folder?,
        };
        if path.is_root() {
            return Err(Error::Name);
        }
        if Stat::of(&folder)
            .during("read a folder")?
            .identity(self.fs_id())
            != *identity
        {
            return Err(Error::Changed(Unexpected::Other));
        }
        let folder =
            Beneath::new(readable(&folder).during("read a folder")?).during("read a folder")?;
        // What its files were before the move, where the move itself changes them.
        let mut before: Option<HashMap<PathBuf, FileState>> = None;
        // The descriptor stays on the folder wherever it is moved.
        let mut accepted = || {
            let mut bytes = 0_u64;
            let mut refused = None;
            let mut files = HashMap::new();
            let mut judge = |mut event: ScanEvent<'_>| {
                if sys::A_MOVE_TOUCHES_WHAT_IS_INSIDE
                    && let ScanEvent::File {
                        folder,
                        name,
                        state,
                    } = &mut event
                {
                    let path = folder.join(name).as_path().to_owned();
                    match before.as_ref().and_then(|before| before.get(&path)) {
                        // As for a file that is moved by itself.
                        Some(then) if state.same_content(then) => *state = *then,
                        _ => {}
                    }
                    files.insert(path, *state);
                }
                let ok = match event {
                    ScanEvent::Folder { path, .. } if path.is_root() => true,
                    ScanEvent::Unreadable { .. } => false,
                    ScanEvent::FolderEnd { reading, .. } => reading == Reading::Complete,
                    event => accept(event),
                };
                if !ok {
                    return Err(Error::Changed(Unexpected::Contents));
                }
                if let ScanEvent::File {
                    folder: inside,
                    name,
                    state,
                } = event
                {
                    bytes = bytes.saturating_add(state.size);
                    let dir = folder.folder(inside).during("open a folder")?;
                    match self.lease(dir, name, &state.identity)? {
                        // One for each file would be too many to hold: from here on the second
                        // reading finds what a program does.
                        Asked::Held(lease) => lease.release(),
                        Asked::InUse => return Err(Error::InUse),
                        Asked::Impossible => {}
                    }
                }
                Ok(())
            };
            let result = scan(
                &Place {
                    tree: &folder,
                    fs_id: self.fs_id(),
                    outer_len: self.full_len(path) + 1,
                    is_root: false,
                },
                &RelPath::root(),
                ScanOptions::default(),
                &mut |event| match judge(event) {
                    Ok(()) => ControlFlow::Continue(()),
                    Err(error) => {
                        refused = Some(error);
                        ControlFlow::Break(())
                    }
                },
            );
            match (refused, result) {
                (Some(error), _) => Err(error),
                (None, Ok(scanned)) if scanned.is_settled() => {
                    before = Some(files);
                    Ok(bytes)
                }
                (None, _) => Err(Error::Changed(Unexpected::Contents)),
            }
        };
        accepted()?;
        self.discard_item(&can, path, path, &Goal::Item(*identity), &mut accepted)
    }

    /// Moves what a replacement displaced to the trash, as an item deleted from `original`, the
    /// path it had: that is where the user can restore it to.
    ///
    /// # Errors
    ///
    /// As for [`trash_file`](Self::trash_file). [`Unexpected::Edited`] when it is not certain to be
    /// what was expected ([`Displaced::as_expected`] is not [`AsExpected::Yes`]) or a program has
    /// written to it since it was displaced, [`Error::InUse`] when one has it open for writing or is
    /// about to, and [`Error::Trash`] when the trash does not take it: it is still under its
    /// temporary name, and becomes a copy beside the new file
    /// ([`keep_displaced`](Self::keep_displaced)). That is also the answer to [`Error::InUse`]: a
    /// file under a hidden name must not wait there for a program that may run for days, and what
    /// it saves lands where the user sees it. [`Unexpected::Gone`] when its folder was moved:
    /// a scan finds it ([`found_temp`](Self::found_temp)).
    pub fn trash_displaced(
        &self,
        trash: &Trash,
        displaced: &Displaced,
        original: &Name,
    ) -> Result<Trashed, Error> {
        self.same_folder(&displaced.folder, &displaced.folder_identity)?;
        // An edit nobody has seen would lie in the trash without a word.
        if displaced.as_expected != AsExpected::Yes {
            return Err(Error::Changed(Unexpected::Edited));
        }
        let can = self.can(trash)?;
        let (goal, bytes) = match &displaced.item {
            Item::File(state) => (Goal::Content(state), state.size),
            item => (Goal::Item(item.identity()), 0),
        };
        self.discard_item(
            &can,
            &displaced.folder.join(displaced.name.as_name()),
            &displaced.folder.join(original),
            &goal,
            &mut || Ok(bytes),
        )
    }

    /// Whether the item `identity`, an old version of `path`, stopped on its way to the trash: a crash can leave it
    /// beside `path` under the name it was to have there. [`recover`](Self::recover) takes it back. Only where
    /// the trash shows no other name than the item's own.
    ///
    /// # Errors
    ///
    /// As for [`look`](Self::look).
    pub fn is_on_its_way(&self, path: &RelPath, identity: Identity) -> Result<bool, Error> {
        #[cfg(any(target_os = "macos", windows))]
        return self.has_a_note(path, identity);
        #[cfg(target_os = "linux")]
        {
            let _ = (path, identity);
            Ok(false)
        }
    }
}
