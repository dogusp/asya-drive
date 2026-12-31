//! What an interrupted download left, and the end every download comes to: its file under its
//! name, what was there put away, the base told, the journal's line closed. A crash anywhere in
//! that is taken up here in the next cycle, by the same code.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use asya_drive_local::{
    AsExpected, Displaced, Error as DiskError, Identity, Name, Recovered, RelPath, SyncRoot,
    Synced, TempName, Trashed, Unexpected,
};
use asya_drive_state::{BaseFacts, BaseKind, BaseUpdate, ItemId};

use crate::{
    convert,
    drive::Drive,
    issues::{Group, Left, Retry, key},
    journal::{Coming, Entry, Purpose},
    scan::Found,
    view::Done,
    worker::{Halt, Worker},
};

/// How many numbered names are tried for a copy.
const COPIES: u32 = 1000;

/// Where a download stands.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Stands {
    /// Everything about it is done.
    Done,
    /// The temporary file is there and has no name yet.
    NotPlaced,
    /// It is nowhere to be found, or its folder is not: a scan has to look for it.
    Lost,
}

fn kept(id: &str) -> Result<ItemId, Halt> {
    ItemId::new(id).map_err(|error| Halt::Database(error.to_string()))
}

/// What the base gets of `coming`, for the file `here`.
pub(crate) fn update_of(coming: &Coming, here: &Synced) -> Result<BaseUpdate, Halt> {
    Ok(BaseUpdate {
        id: Some(kept(&coming.id)?),
        forget: coming.forget.as_deref().map(kept).transpose()?,
        replaces: coming.replaces.as_deref().map(kept).transpose()?,
        place: coming
            .place
            .as_ref()
            .map(|(parent, name)| Ok::<_, Halt>((kept(parent)?, name.clone())))
            .transpose()?,
        facts: Some(BaseFacts {
            kind: BaseKind::File,
            size: coming.size,
            hash: coming.hash.clone(),
            etag: coming.etag.clone(),
            ctag: coming.ctag.clone(),
            modified_ms: coming.modified_ms,
            local: convert::kept_file(here.state()),
            local_hash: Some(coming.local_hash.clone()),
            online: None,
            altered: false,
        }),
        remove: Vec::new(),
        // The item is not gone: it has a newer version.
        deleted: None,
    })
}

impl<D: Drive> Worker<D> {
    /// Finishes, or keeps for going on with, every download the journal has.
    pub(crate) fn recover(&mut self, root: &mut SyncRoot) -> Result<(), Halt> {
        let entries = self.journal.temp_files(root.record().id)?;
        if entries.is_empty() {
            return Ok(());
        }
        // It changes the sync folder, so what was found there before says nothing any more.
        self.look_at_everything();
        self.begin(root)?;
        for entry in entries {
            self.recover_one(root, entry)?;
        }
        Ok(())
    }

    fn recover_one(&mut self, root: &SyncRoot, entry: Entry) -> Result<Stands, Halt> {
        let Some(record) = entry.record() else {
            // Only the name was written down: the file is empty, or was never made.
            let (Some(folder), Some(name)) = (entry.folder(), entry.temp_name()) else {
                self.journal.close(&entry)?;
                return Ok(Stands::Done);
            };
            return match root.discard_empty_temp(&folder, &name) {
                Ok(_) => {
                    self.journal.close(&entry)?;
                    Ok(Stands::Done)
                }
                Err(_) => Ok(Stands::Lost),
            };
        };
        let Some(target) = entry.target() else {
            self.journal.close(&entry)?;
            return Ok(Stands::Done);
        };
        let expected = entry.purpose.expected();
        match root.recover(&record, &target, expected.as_ref()) {
            Ok(Recovered::NotPlaced(_)) => {
                let item = entry.item.clone();
                if let Some(other) = self.partials.insert(item, entry) {
                    self.discard(root, &other)?;
                }
                Ok(Stands::NotPlaced)
            }
            Ok(stand) => self.finish(root, &entry, stand),
            Err(error) => {
                tracing::warn!(%error, "an interrupted download cannot be looked at now");
                Ok(Stands::Lost)
            }
        }
    }

    /// Goes on from where a rename or an exchange, done or cut short, left the file.
    pub(crate) fn finish(
        &mut self,
        root: &SyncRoot,
        entry: &Entry,
        stand: Recovered,
    ) -> Result<Stands, Halt> {
        let (new, previous) = match stand {
            Recovered::NotPlaced(_) => return Ok(Stands::NotPlaced),
            Recovered::NotFound => return Ok(Stands::Lost),
            Recovered::Placed(synced) => (Some(synced), None),
            Recovered::PlacedThenEdited(synced) => (synced, None),
            Recovered::Exchanged { new, previous } => {
                (new.map(|placed| placed.synced), Some(previous))
            }
        };
        let mut copy = None;
        if let Some(previous) = previous {
            match self.put_away(root, entry, &previous)? {
                Away::Trashed => {}
                Away::Kept(path) => copy = Some(path),
                // The line stays, and with it the way to the user's file.
                Away::Elsewhere => return Ok(Stands::Lost),
                Away::Unnamed => {
                    let place = previous.folder.join(previous.name.as_name());
                    self.tell_unnamed(&place, entry);
                    return Ok(Stands::Lost);
                }
            }
        }
        if let (Some(synced), Some(coming)) = (new, &entry.coming) {
            crate::step("record a download").map_err(Halt::Database)?;
            let update = update_of(coming, &synced)?;
            self.record_base(&update)?;
            self.hashes.insert(
                synced.state().identity,
                (*synced.state(), coming.local_hash.clone()),
            );
        }
        self.journal.close(entry)?;
        let what = match (&entry.purpose, copy) {
            (Purpose::New, _) => Done::Downloaded,
            (_, Some(copy)) => Done::KeptBoth(copy),
            (_, None) => Done::Updated,
        };
        if let (Some(folder), Some(target)) = (entry.folder(), entry.target()) {
            self.did(what, folder.join(&target).as_path().to_owned());
        }
        Ok(Stands::Done)
    }

    /// A file of the user's has a temporary name still, though it could not be helped: they are told
    /// where it is, and every cycle tries again.
    fn tell_unnamed(&mut self, place: &RelPath, entry: &Entry) {
        let name = entry.target();
        let name = name.as_ref().map(|name| name.as_os_str().to_string_lossy());
        let name = name.as_deref().unwrap_or("a file");
        let detail = match &entry.purpose {
            Purpose::KeepBoth { .. } => format!(
                "This is your version of \u{201c}{name}\u{201d}. It could not be given a name of its own yet."
            ),
            _ => format!(
                "This is the older version of \u{201c}{name}\u{201d}. It could not be moved to the trash yet."
            ),
        };
        self.tell_temporary(place, detail);
    }

    fn tell_temporary(&mut self, place: &RelPath, detail: String) {
        let (path, now) = (place.as_path(), self.now());
        self.issues.meet(
            key(None, path),
            Group::StillHere,
            path,
            Some(detail),
            None,
            Retry::Seen,
            now,
        );
    }

    /// Tells of every file with a temporary name that no line of the journal knows, as after the
    /// journal was lost. It is not removed: it can be a version of the user's that a download was
    /// about to replace.
    pub(crate) fn tell_unknown(&mut self, root: &SyncRoot, found: &Found) -> Result<(), Halt> {
        let there: Vec<_> = found.temporary_files().collect();
        if there.is_empty() {
            return Ok(());
        }
        let entries = self.journal.temp_files(root.record().id)?;
        let known: HashSet<TempName> = entries.iter().filter_map(Entry::temp_name).collect();
        for (name, place) in there {
            // It may be gone since the scan, by the engine's own doing.
            if !known.contains(&name) && !matches!(root.look(&place), Ok(None)) {
                let detail = "An interrupted download left this file. It may hold an older \
                              version of one of your files, so it was not removed.";
                self.tell_temporary(&place, detail.to_owned());
            }
        }
        Ok(())
    }

    /// Writes down that the item `identity` is about to go to the trash from `from`; `path` is where
    /// the user knows it. [`left`](Self::left) follows, whatever comes of it.
    pub(crate) fn leaves(
        &mut self,
        root: &SyncRoot,
        path: &Path,
        from: &RelPath,
        identity: Identity,
    ) -> Result<String, Halt> {
        crate::step("write down what goes to the trash").map_err(Halt::Database)?;
        let now = self.now();
        let journal = (&mut self.journal, root.record().id);
        let from = from.as_path();
        Ok(self.issues.leaves(journal, path, from, identity, now)?)
    }

    pub(crate) fn left(&mut self, root: &SyncRoot, notice: &str, end: Left) -> Result<(), Halt> {
        if end != Left::Well {
            tracing::warn!(
                ?end,
                "what went to the trash may hold a change nobody has seen"
            );
        }
        crate::step("write down what is in the trash").map_err(Halt::Database)?;
        let journal = (&mut self.journal, root.record().id);
        Ok(self.issues.left(journal, notice, end)?)
    }

    /// Counts what went to the trash.
    pub(crate) fn note_trashed(&mut self, trashed: &Trashed) -> Result<(), Halt> {
        self.journal.note_trashed(&trashed.path, trashed.bytes)?;
        self.view.trashed_bytes = self.view.trashed_bytes.saturating_add(trashed.bytes);
        Ok(())
    }

    /// The file that had the name: to the trash, or beside the new one.
    fn put_away(
        &mut self,
        root: &SyncRoot,
        entry: &Entry,
        previous: &Displaced,
    ) -> Result<Away, Halt> {
        let Some(target) = entry.target() else {
            return Ok(Away::Unnamed);
        };
        let copy = match &entry.purpose {
            // Nothing had the name when the file was placed, so nothing was exchanged.
            Purpose::New => return Ok(Away::Unnamed),
            Purpose::KeepBoth { copy, .. } => copy,
            Purpose::Replace { copy, .. } => {
                if previous.as_expected == AsExpected::Yes
                    && let Some(away) = self.trash_previous(root, previous, &target)?
                {
                    return Ok(away);
                }
                copy
            }
        };
        let new = entry.record().map(|record| record.identity);
        if let Some(file) = previous.item.as_file() {
            let place = previous.folder.join(previous.name.as_name());
            self.is_the_users_own(root, &place, file)?;
        }
        for number in 1..=COPIES {
            let name = if number == 1 {
                copy.clone()
            } else {
                convert::numbered(copy, number)
            };
            let Ok(name) = Name::from_disk(&name) else {
                return Ok(Away::Unnamed);
            };
            let place = previous.folder.join(&target);
            let copy = previous.folder.join(&name);
            let versions = (entry.item.as_str(), new);
            self.note_conflict(root, versions, (&place, &copy), &previous.item)?;
            match root.keep_displaced(previous, &name) {
                Ok(_) => {
                    return Ok(Away::Kept(copy.as_path().to_owned()));
                }
                Err(DiskError::Occupied) => {}
                Err(DiskError::NoSpace) => return Err(Halt::DiskFull),
                Err(DiskError::Changed(Unexpected::Gone)) => return Ok(Away::Elsewhere),
                Err(error) => {
                    tracing::warn!(%error, "a replaced file still has its temporary name");
                    return Ok(Away::Unnamed);
                }
            }
        }
        Ok(Away::Unnamed)
    }

    /// The older version to the trash; `None` when it is not there and is to be kept beside the new
    /// one.
    fn trash_previous(
        &mut self,
        root: &SyncRoot,
        previous: &Displaced,
        target: &Name,
    ) -> Result<Option<Away>, Halt> {
        let temp = previous.folder.join(previous.name.as_name());
        let path = previous.folder.join(target);
        let identity = previous.item.identity();
        let notice = self.leaves(root, path.as_path(), &temp, identity)?;
        let trash = self.settings.trash.clone();
        let (end, away) = match root.trash_displaced(&trash, previous, target) {
            Ok(trashed) => {
                self.note_trashed(&trashed)?;
                (left_as(&trashed), Some(Away::Trashed))
            }
            Err(DiskError::Changed(Unexpected::Gone)) => (Left::Well, Some(Away::Elsewhere)),
            Err(error @ DiskError::Io { .. }) => {
                tracing::warn!(%error, "a replaced file may not be in the trash");
                match root.look(&temp) {
                    Ok(None) => (Left::Unseen, Some(Away::Trashed)),
                    Ok(Some(_)) => (Left::Well, None),
                    // Nobody knows where it is now: the next cycle looks again.
                    Err(_) => (Left::Unseen, Some(Away::Elsewhere)),
                }
            }
            Err(error) => {
                tracing::info!(%error, "a replaced file is kept beside the new one");
                (Left::Well, None)
            }
        };
        self.left(root, &notice, end)?;
        Ok(away)
    }

    /// What a scan tells of the downloads that were lost; whether something was moved, so that the
    /// scan is out of date.
    pub(crate) fn recover_found(&mut self, root: &SyncRoot, found: &Found) -> Result<bool, Halt> {
        let entries = self.journal.temp_files(root.record().id)?;
        let lost: Vec<Entry> = entries
            .into_iter()
            .filter(|entry| {
                self.partials
                    .get(&entry.item)
                    .is_none_or(|partial| partial.temp_name() != entry.temp_name())
            })
            .collect();
        if lost.is_empty() {
            return Ok(false);
        }
        let there = found.temporaries();
        let mut moved = false;
        for mut entry in lost {
            let Some(name) = entry.temp_name() else {
                self.journal.close(&entry)?;
                continue;
            };
            match (there.get(&name), entry.record()) {
                (Some(folder), Some(record)) => {
                    // The user moved the folder it is in.
                    if let Ok(record) = root.found_temp(&record, folder) {
                        entry.take(&record);
                        self.journal.write(root.record().id, &entry)?;
                        moved |= self.recover_one(root, entry)? == Stands::Done;
                    }
                }
                (Some(folder), None) => {
                    entry.move_to(folder);
                    self.journal.write(root.record().id, &entry)?;
                    moved |= self.recover_one(root, entry)? == Stands::Done;
                }
                (None, Some(record))
                    if found
                        .scanned
                        .as_ref()
                        .is_some_and(|scanned| scanned.closes(&record)) =>
                {
                    self.journal.close(&entry)?;
                }
                (None, None) if found.is_whole() => self.journal.close(&entry)?,
                (None, _) => {}
            }
        }
        Ok(moved)
    }

    /// Removes the temporary file of `entry` and its line. What cannot be removed keeps its line.
    pub(crate) fn discard(&mut self, root: &SyncRoot, entry: &Entry) -> Result<(), Halt> {
        self.discard_all(root, std::slice::from_ref(entry))
    }

    /// The same for several, whose lines are closed together.
    pub(crate) fn discard_all(&mut self, root: &SyncRoot, entries: &[Entry]) -> Result<(), Halt> {
        let is_away = |entry: &&Entry| {
            let removed = match (entry.record(), entry.folder(), entry.temp_name()) {
                (Some(record), _, _) => root.discard_temp(&record),
                (None, Some(folder), Some(name)) => root.discard_empty_temp(&folder, &name),
                _ => Ok(false),
            };
            if let Err(error) = &removed {
                tracing::debug!(%error, "a temporary file is left for later");
            }
            removed.is_ok()
        };
        let away: Vec<&Entry> = entries.iter().filter(is_away).collect();
        if !away.is_empty() {
            self.journal.close_all(away)?;
        }
        Ok(())
    }
}

/// What is to be told of something that is in the trash.
pub(crate) fn left_as(trashed: &Trashed) -> Left {
    if trashed.as_expected {
        Left::Well
    } else {
        Left::Changed(trashed.path.clone())
    }
}

/// Where what had the name went.
enum Away {
    Trashed,
    Kept(PathBuf),
    /// It has the temporary name still.
    Unnamed,
    /// It is not where it was: a scan has to look for it.
    Elsewhere,
}
