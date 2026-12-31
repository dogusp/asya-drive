//! Files on demand on Linux: the sync engine on one side, the mount of `asya-drive-vfs` on the other (ARCHITECTURE §7).
//!
//! The two crates know nothing of each other. The engine asks a [`Placeholders`] for what a system does in its own way;
//! the mount asks a [`Contents`] for what only the database and the drive know. This is both, and it decides nothing.
//!
//! It is here and not in the engine, which is the same on every system and needs neither FUSE nor the bus for its tests;
//! and here a folder's mount and its engine are started and stopped.
//!
//! [`FromTheDrive`] is made first, for the mount, with the [`Supply`] that the engine gets later. [`Mounted`] is made of
//! the mount that came of it.

use std::{fs::File, io, os::unix::fs::FileExt as _, path::Path, sync::Arc};

use asya_drive_engine::{
    FileKey, HeldFile, HeldFor, Kept, Marking, Needed, NewOnline, NoContent, NotDone, NotHeld,
    OnlineMark, Opened as OpenedFile, Placeholders, RemoteId, Shows, Sink, Standing, Supply,
    Version, WhenFetched, Where,
};
use asya_drive_local::{
    Error as DiskError, FileState, Name, RelPath, SyncRoot, TempName, Timestamp, open_item_to_show,
};
use asya_drive_vfs::{
    Contents, FetchFailed, FileId, Filling, Held, Keep, Mark, Marked, Moment,
    NotDone as NotDoneHere, NotHeld as NotHeldHere, Place, Purpose, Seen, Served, State, Told,
    Wanted, read, set, set_unwritten, strip,
};

/// What the mount gets: the contents, and what the database knows of each file.
#[derive(Debug)]
pub(crate) struct FromTheDrive(pub(crate) Arc<Supply>);

impl Contents for FromTheDrive {
    fn knows(&self, file: FileId, mark: &Mark) -> bool {
        key(file).is_some_and(|file| self.0.knows(file, &version_of(mark)))
    }

    fn when_known(
        &self,
        file: FileId,
        mark: &Mark,
        is_wanted: Box<dyn Fn() -> bool + Send + Sync>,
        then: Box<dyn FnOnce(bool) + Send>,
    ) {
        match key(file) {
            Some(file) => (self.0).when_known(file, &version_of(mark), is_wanted, then),
            None => then(false),
        }
    }

    fn cutting(&self, file: FileId, mark: &Mark) -> Result<(), FetchFailed> {
        let file = key(file).ok_or(FetchFailed::Failed)?;
        self.0
            .cutting(file, &version_of(mark))
            .map_err(fetch_failed)
    }

    fn was_cut(&self, file: FileId, _: &Mark, done: bool) {
        if let Some(file) = key(file) {
            self.0.was_cut(file, done);
        }
    }

    fn fetch(&self, wanted: Wanted, to: Filling) {
        let mark = version_of(&wanted.mark);
        // It was known a moment ago: whoever opens it again finds what is there now.
        let Some(file) = self.0.file_of(&mark) else {
            return to.fail(FetchFailed::Changed);
        };
        let Some(modified) = timestamp(wanted.mark.modified()) else {
            return to.fail(FetchFailed::Failed);
        };
        let shows = Shows {
            mark,
            size: wanted.mark.size(),
            modified,
        };
        self.0.fetch(Needed { file, shows }, Box::new(Opened(to)));
    }

    fn state(&self, path: &Path) -> Option<State> {
        self.0.state(path).map(state)
    }

    fn opened(&self, told: &Told<'_>) {
        // Nobody could be told which file it is, and "a file" would only worry them.
        let Some(path) = told.path else { return };
        let file = OpenedFile {
            item: told.mark.map(|mark| mark.item().to_owned()),
            path: path.to_owned(),
            program: told.program.map(str::to_owned),
            size: told.mark.map(Mark::size),
        };
        let came = told.came.map_err(|why| match why {
            // The user reads that it did not answer, which says more than that they are offline: they may not be.
            FetchFailed::Silent => NoContent::Failed,
            why => no_content(why),
        });
        self.0.opened(file, came);
    }
}

/// Where a content goes: into the file the mount has open.
#[derive(Debug)]
struct Opened(Filling);

impl Sink for Opened {
    fn started(&self) {
        self.0.started();
    }

    fn write(&mut self, piece: &[u8]) -> Result<(), NoContent> {
        self.0.write(piece).map_err(no_content)
    }

    fn restart(&mut self) -> Result<(), NoContent> {
        self.0.restart().map_err(no_content)
    }

    fn is_stopped(&self) -> bool {
        self.0.is_stopped()
    }

    fn on_stop(&self, call: Box<dyn FnOnce() + Send>) {
        self.0.on_stop(call);
    }

    fn done(self: Box<Self>) -> Result<(), NoContent> {
        self.0.done().map_err(no_content)
    }

    fn fail(self: Box<Self>, why: NoContent) {
        self.0.fail(fetch_failed(why));
    }
}

/// What the engine gets: the files below the mount. Every program comes through it, so a file can be held.
#[derive(Debug)]
pub(crate) struct Mounted(pub(crate) Arc<Served>);

impl Placeholders for Mounted {
    fn mark(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> Result<Marking, DiskError> {
        let (file, _) = open_item_to_show(root.path(), path)?;
        if !is_the_file(&file, state).map_err(|error| on_disk("look at a file's mark", error))? {
            return Err(DiskError::NotFound);
        }
        Ok(match read(&file) {
            Ok(Marked::No) => Marking::No,
            Ok(Marked::OnlineOnly(mark)) => Marking::OnlineOnly(version_of(&mark)),
            Ok(Marked::Damaged) => Marking::Unknown,
            Err(error) => {
                tracing::warn!(%error, "whether a file is online only cannot be read");
                Marking::Unknown
            }
        })
    }

    fn create(
        &self,
        root: &SyncRoot,
        (folder, name): (&RelPath, &Name),
        temp: TempName,
        shows: &Shows,
    ) -> Result<(), DiskError> {
        let new = NewOnline {
            folder: folder.clone(),
            name: name.clone(),
            temp,
            shows: shows.clone(),
        };
        let mut made = self.create_together(root, vec![new]);
        made.pop().unwrap_or(Err(DiskError::NotFound))
    }

    fn create_together(
        &self,
        root: &SyncRoot,
        files: Vec<NewOnline>,
    ) -> Vec<Result<(), DiskError>> {
        let marked = |new: NewOnline| {
            let mark = mark_for(&new.shows)?;
            let temp = root.create_temp(&new.folder, new.temp, None)?;
            // It goes to the disk with the others, before any of them gets its name.
            temp.mark(|file| set_unwritten(file, &mark))?;
            Ok((temp, new.name, new.shows.modified))
        };
        root.place_together(files.into_iter().map(marked).collect())
    }

    fn hold<'a>(
        &'a self,
        _: &'a SyncRoot,
        path: &RelPath,
        purpose: HeldFor,
    ) -> Result<Box<dyn HeldFile + 'a>, NotHeld> {
        let purpose = match purpose {
            HeldFor::Freeing => Purpose::Free,
            HeldFor::Renewing => Purpose::Renew,
            HeldFor::Removing => Purpose::Remove,
        };
        let held = self
            .0
            .hold(path.as_path(), purpose)
            .map_err(|why| match why {
                NotHeldHere::InUse => NotHeld::InUse,
                NotHeldHere::NotThere => NotHeld::NotThere,
                NotHeldHere::Disk(error) => NotHeld::Disk(on_disk("hold a file", error)),
                why => NotHeld::Disk(on_disk("hold a file", io::Error::other(why))),
            })?;
        let first = held
            .seen()
            .map_err(|error| on_disk("look at a held file", error))?;
        Ok(Box::new(HeldHere { held, first }))
    }

    fn fetch(&self, _: &SyncRoot, path: &RelPath, then: WhenFetched) {
        self.0
            .fetch(path.as_path(), move |came| then(came.map_err(no_content)));
    }

    fn stop_item(&self, id: &str) {
        self.0.stop_item(id);
    }
}

/// A file nobody else gets at.
struct HeldHere {
    held: Held,
    /// What it was right after it was held.
    first: Seen,
}

impl HeldHere {
    fn seen(&self) -> Result<Seen, DiskError> {
        self.held
            .seen()
            .map_err(|error| on_disk("look at a held file", error))
    }

    fn marked(&self) -> Result<Marked, DiskError> {
        self.held
            .mark()
            .map_err(|error| on_disk("read a held file's mark", error))
    }

    /// Its whole mark, if that is `old`.
    fn mark_that_is(&self, old: &OnlineMark) -> Result<Mark, NotDone> {
        match self.marked()? {
            Marked::OnlineOnly(now) if version_of(&now) == *old => Ok(now),
            _ => Err(NotDone::Changed),
        }
    }

    /// Marks an empty file that has lost its mark.
    fn mark_bare(&self, mark: &Mark) -> Result<(), NotDone> {
        let what = "mark a held file";
        if self.marked()? != Marked::No || self.seen()?.size != 0 {
            return Err(NotDone::Changed);
        }
        let file = self.held.file();
        set(file, mark).map_err(|error| on_disk(what, error))?;
        // Only a program that goes round the mount could have written to it, and then those bytes are its user's.
        if self.seen()?.size != 0 {
            strip(file).map_err(|error| on_disk(what, error))?;
            return Err(NotDone::Changed);
        }
        Ok(())
    }
}

impl HeldFile for HeldHere {
    fn is_as(&self, state: &FileState) -> Result<bool, DiskError> {
        let now = self.seen()?;
        // To hold a file its user made read-only it is opened up for a moment, which moves this time.
        let is_read_only = state.mode & 0o600 != 0o600;
        let is_untouched = moment(state.ctime) == self.first.changed || is_read_only;
        Ok(is_same(&now, state) && now.changed == self.first.changed && is_untouched)
    }

    fn marking(&self) -> Result<Marking, DiskError> {
        Ok(match self.marked()? {
            Marked::No => Marking::No,
            Marked::OnlineOnly(mark) => Marking::OnlineOnly(version_of(&mark)),
            Marked::Damaged => Marking::Unknown,
        })
    }

    fn is_empty(&self) -> Result<bool, DiskError> {
        Ok(self.seen()?.size == 0)
    }

    fn read_at(&self, buffer: &mut [u8], at: u64) -> Result<usize, DiskError> {
        let read = self.held.file().read_at(buffer, at);
        read.map_err(|error| on_disk("read a held file", error))
    }

    fn stand_for(&self, old: Option<&OnlineMark>, shows: &Shows) -> Result<(), NotDone> {
        let new = mark_for(shows)?;
        let Some(old) = old else {
            return self.mark_bare(&new);
        };
        let now = self.mark_that_is(old)?;
        (self.held.renew(&now, &new)).map_err(|why| not_done("mark a held file anew", why))
    }

    fn free(&self, state: &FileState, shows: &Shows) -> Result<(), NotDone> {
        if !is_same(&self.first, state) {
            return Err(NotDone::Changed);
        }
        let mark = mark_for(shows)?;
        (self.held.free(&mark, &self.first))
            .map_err(|why| not_done("give the space of a file back", why))
    }

    fn remove(&self, old: &OnlineMark) -> Result<(), NotDone> {
        let now = self.mark_that_is(old)?;
        (self.held.remove(&now)).map_err(|why| not_done("remove an online-only file", why))
    }
}

/// Whether the open `file` is the one that was seen as `state`, and nothing of it has changed.
fn is_the_file(file: &File, state: &FileState) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt as _;

    let now = file.metadata()?;
    let changed = (now.ctime(), now.ctime_nsec());
    // No program can set that time.
    Ok(now.is_file()
        && now.ino() == state.identity.inode
        && now.len() == state.size
        && changed == (state.ctime.sec(), i64::from(state.ctime.nsec())))
}

/// Whether a held file is the one that was seen as `state`, with the same size and time.
fn is_same(now: &Seen, state: &FileState) -> bool {
    key(now.file) == Some(state.identity.into())
        && now.size == state.size
        && now.modified == moment(state.mtime)
}

fn moment(time: Timestamp) -> Moment {
    Moment {
        seconds: time.sec(),
        nanos: time.nsec(),
    }
}

fn timestamp(moment: Moment) -> Option<Timestamp> {
    Timestamp::new(moment.seconds, moment.nanos)
}

/// `None` for a time no file system gives.
fn key(file: FileId) -> Option<FileKey> {
    let born = match file.born {
        Some(born) => Some(timestamp(born)?),
        None => None,
    };
    Some(FileKey {
        inode: file.inode,
        born,
    })
}

fn version_of(mark: &Mark) -> OnlineMark {
    OnlineMark {
        id: RemoteId::new(mark.item()),
        version: Version::new(mark.version()),
    }
}

fn mark_for(shows: &Shows) -> Result<Mark, DiskError> {
    let Shows {
        mark,
        size,
        modified,
    } = shows;
    let (id, version) = (mark.id.as_str(), mark.version.as_str());
    Mark::new(id, version, *size, moment(*modified))
        .map_err(|problem| on_disk("mark a file as online only", io::Error::other(problem)))
}

fn state(standing: Standing) -> State {
    State {
        place: match standing.place {
            Where::Online => Place::Online,
            Where::Partly => Place::Partly,
            Where::Here => Place::Here,
            Where::Downloading => Place::Downloading,
            Where::NotSynced => Place::NotSynced,
        },
        keep: match standing.kept {
            Kept::No => Keep::No,
            Kept::Chosen => Keep::Kept,
            Kept::ByFolder => Keep::KeptByFolder,
        },
    }
}

fn fetch_failed(why: NoContent) -> FetchFailed {
    match why {
        NoContent::Offline => FetchFailed::Offline,
        NoContent::NoRoom => FetchFailed::NoRoom,
        NoContent::NotAllowed => FetchFailed::NotAllowed,
        NoContent::Changed => FetchFailed::Changed,
        NoContent::NotTheFile => FetchFailed::Incomplete,
        NoContent::Disk => FetchFailed::Disk,
        NoContent::Stopped => FetchFailed::Stopped,
        _ => FetchFailed::Failed,
    }
}

fn no_content(why: FetchFailed) -> NoContent {
    match why {
        // A drive that says nothing is as good as none.
        FetchFailed::Offline | FetchFailed::Silent => NoContent::Offline,
        FetchFailed::NoRoom => NoContent::NoRoom,
        FetchFailed::NotAllowed => NoContent::NotAllowed,
        FetchFailed::Changed => NoContent::Changed,
        FetchFailed::Incomplete => NoContent::NotTheFile,
        FetchFailed::Disk => NoContent::Disk,
        FetchFailed::Stopped | FetchFailed::Interrupted => NoContent::Stopped,
        _ => NoContent::Failed,
    }
}

fn not_done(what: &'static str, why: NotDoneHere) -> NotDone {
    match why {
        NotDoneHere::Changed => NotDone::Changed,
        NotDoneHere::InUse => NotDone::InUse,
        NotDoneHere::SeveralNames => NotDone::SeveralNames,
        NotDoneHere::Disk(error) => NotDone::Disk(on_disk(what, error)),
        why => NotDone::Disk(on_disk(what, io::Error::other(why))),
    }
}

/// What the system said while doing `what`, as the engine tells a full disk from a forbidden file.
fn on_disk(what: &'static str, source: io::Error) -> DiskError {
    match source.kind() {
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => DiskError::NoSpace,
        io::ErrorKind::PermissionDenied => DiskError::Denied { what },
        io::ErrorKind::ReadOnlyFilesystem => DiskError::ReadOnly,
        io::ErrorKind::NotFound => DiskError::NotFound,
        _ => DiskError::Io { what, source },
    }
}

#[cfg(test)]
mod tests;
