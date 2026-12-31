//! What is done with an online-only file (ARCHITECTURE §7): it is made, marked anew, filled, emptied and removed,
//! each through the system's own part ([`Placeholders`](crate::Placeholders)).
//!
//! The order is always the same. The checks of the step come first. Then the file is held, so that no program
//! changes it, and looked at once more. Then the system acts, the base is told in one transaction, and only then the
//! file is let go. A crash between the two leaves a mark the base does not know yet, or an item it still has: both are
//! put right by the next plan, and neither costs a content.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_local::{FileState, Item, RelPath, SyncRoot, TempName, Timestamp};
use asya_drive_state::{BaseFacts, BaseKind, BaseUpdate, ItemId, RemoteItem, Side, Store};
use asya_drive_sync::{
    Action, Existence, Hash, LocalPath, LocalRef, OnlineMark, RemoteId, RemoteRef, Step, Version,
    Why,
};

use crate::{
    convert,
    drive::{ContentHash, Drive, DriveError, FetchError},
    engine::Message,
    execute::{Brought, End, Run, update_for},
    fetch,
    issues::{Group, Retry, key},
    journal::{Entry, Purpose, version_key},
    on_demand::not_available,
    supply::Trouble,
    system::{
        HeldFile, HeldFor, Marking, NewOnline, NoContent, NotDone, NotHeld, Placeholders, Shows,
    },
    view::Done,
    worker::{Halt, Worker},
};

/// How much of a held file is read at a time.
const CHUNK: usize = 128 * 1024;

/// The file here a step is about, and what the drive has of it.
struct Target {
    item: RemoteItem,
    path: RelPath,
    /// As the user knows it.
    shown: PathBuf,
    /// It as it was scanned.
    state: FileState,
    /// Its mark then.
    mark: Option<OnlineMark>,
    shows: Shows,
}

/// How many files are made together at most. Each keeps two descriptors until all of them are on the disk, and nothing else
/// is done meanwhile.
pub(crate) const GROUP: usize = 50;

/// A file that is about to stand for an item of the drive.
struct New {
    /// The step's.
    index: usize,
    item: RemoteItem,
    path: RelPath,
    /// As the user knows it.
    shown: PathBuf,
    version: String,
    entry: Entry,
    shows: Shows,
}

/// When nobody has written to the file `state` for `quiet`; `None` when that is so `now`. A time that is still to come says
/// nothing.
fn quiet_from(state: &FileState, quiet: Duration, now: i64) -> Option<i64> {
    let written = state.mtime.sec();
    if quiet.is_zero() || written > now {
        return None;
    }
    // One more for the part of a second that is left out here.
    let quiet = i64::try_from(quiet.as_secs()).unwrap_or(i64::MAX);
    let from = written.saturating_add(quiet).saturating_add(1);
    Some(from).filter(|from| *from > now)
}

/// What stands for `item` here; `None` when the drive does not say how large it is or which version it has.
fn shows_of(item: &RemoteItem, now: i64) -> Option<Shows> {
    let version = convert::remote_item(item, Existence::Present, false).version()?;
    Some(Shows {
        mark: OnlineMark {
            id: convert::remote_id(&item.id),
            version,
        },
        size: item.size?,
        modified: convert::modified(item).or_else(|| Timestamp::new(now, 0))?,
    })
}

impl<D: Drive> Worker<D> {
    /// Does what only the system can do with an online-only file.
    ///
    /// # Errors
    ///
    /// [`OnDemandError::NotAvailable`](crate::OnDemandError::NotAvailable), before anything is changed, where nothing
    /// can do it.
    pub(crate) fn act_on_online(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let Some(system) = self.system.clone() else {
            return Err(not_available());
        };
        let plan = run.plan;
        let step = &plan.steps[index];
        if !self.holds(root, run, step)? {
            return Ok(End::Not);
        }
        match &step.action {
            Action::CreateOnline { .. } => {
                let ends = self.show_online(root, run, &[index]);
                let end = ends.into_iter().next();
                end.map_or(Ok(End::Not), |(_, end)| end)
            }
            Action::RenewOnline { remote, local, at } => {
                match self.target(run, (*remote, *local, at))? {
                    Ok(target) => self.renew(&*system, root, (&*run, step), *local, &target),
                    Err(end) => Ok(end),
                }
            }
            Action::Fetch {
                remote,
                local,
                at,
                copy,
            } => self.fill(
                &system,
                root,
                (run, index),
                (*remote, *local, at, copy),
                brought,
            ),
            Action::FreeSpace {
                remote,
                local,
                at,
                synced,
            } => match self.target(run, (*remote, *local, at))? {
                Ok(target) => {
                    let there = target.item.hash.as_deref();
                    let content = synced.as_ref().map(Hash::as_str).or(there);
                    let content = content.map(str::to_owned);
                    self.free_space(&*system, root, (&*run, step), &target, content)
                }
                Err(end) => Ok(end),
            },
            Action::RemoveOnline { local, at, .. } => {
                self.remove_online(&*system, root, (&*run, step), *local, at)
            }
            _ => Ok(End::Not),
        }
    }

    /// What stands for `item` here, with the size the drive really gives it in when that is known.
    pub(crate) fn shows(&self, item: &RemoteItem, now: i64) -> Option<Shows> {
        let mut shows = shows_of(item, now)?;
        let supply = self.supply.as_ref();
        if let Some(size) = supply.and_then(|supply| supply.served_size(&shows.mark)) {
            shows.size = size;
        }
        Some(shows)
    }

    /// What a step on a file that is here is about, or how it ends before it begins.
    fn target(
        &mut self,
        run: &Run<'_>,
        (remote, local, at): (RemoteRef, LocalRef, &LocalPath),
    ) -> Result<Result<Target, End>, Halt> {
        let Some(item) = self.as_seen(run, remote)? else {
            return Ok(Err(End::Not));
        };
        let (shown, now) = (at.path(), self.now());
        let id = item.id.as_str().to_owned();
        if (self.issues).defers(&key(Some(&id), &shown), &version_key(&item), now) {
            return Ok(Err(End::Waits));
        }
        let (Some(path), Some(state)) = (convert::rel_path(&shown), run.file_now(local)) else {
            return Ok(Err(End::Not));
        };
        let Some(stands_for) = self.shows(&item, now) else {
            return Ok(Err(self.cannot_stand(&item, &shown)));
        };
        Ok(Ok(Target {
            mark: run.here.tree.get(local).online.clone(),
            item,
            path,
            shown,
            state,
            shows: stands_for,
        }))
    }

    /// Tells that nothing here can stand for `item`.
    fn cannot_stand(&mut self, item: &RemoteItem, path: &Path) -> End {
        let service = self.drive.service();
        let detail = format!("{service} does not say how large this file is.");
        let now = self.now();
        self.issues.meet(
            key(Some(item.id.as_str()), path),
            Group::TryLater,
            path,
            Some(detail),
            Some(version_key(item)),
            Retry::WhenChanged,
            now,
        );
        End::Waits
    }

    fn is_waiting_for_a_program(&mut self, item: &RemoteItem, path: &Path) -> End {
        let now = self.now();
        self.issues.meet(
            key(Some(item.id.as_str()), path),
            Group::InUse,
            path,
            None,
            Some(version_key(item)),
            Retry::Soon,
            now,
        );
        End::Waits
    }

    /// Why a file is not held, for the user and the next plan.
    fn not_held(
        &mut self,
        root: &SyncRoot,
        why: NotHeld,
        item: &RemoteItem,
        path: &Path,
    ) -> Result<End, Halt> {
        match why {
            NotHeld::InUse => Ok(self.is_waiting_for_a_program(item, path)),
            NotHeld::NotThere => Ok(End::Not),
            NotHeld::Disk(error) => {
                let version = version_key(item);
                self.failed(
                    root,
                    &error,
                    item.id.as_str(),
                    path,
                    &version,
                    Group::StillHere,
                )
            }
        }
    }

    /// Why nothing was done with a held one.
    fn not_done(
        &mut self,
        root: &SyncRoot,
        why: NotDone,
        item: &RemoteItem,
        path: &Path,
    ) -> Result<End, Halt> {
        match why {
            NotDone::Changed => Ok(End::Not),
            NotDone::InUse => Ok(self.is_waiting_for_a_program(item, path)),
            NotDone::SeveralNames => Ok(self.has_several_names(item, path)),
            NotDone::Disk(error) => self.not_held(root, NotHeld::Disk(error), item, path),
        }
    }

    fn has_several_names(&mut self, item: &RemoteItem, path: &Path) -> End {
        let detail = "This file has several names on this disk (hard links), and its space can't be given back \
                      without emptying them all.";
        self.is_not_freed(item, path, None, detail.to_owned())
    }

    /// Tells that the space of a file cannot be given back, and has the wish for it end: `differs` is the file as it was
    /// when that is so because of what is in it, else it has several names.
    fn is_not_freed(
        &mut self,
        item: &RemoteItem,
        path: &Path,
        differs: Option<FileState>,
        detail: String,
    ) -> End {
        let now = self.now();
        let not_freed = NotFreed {
            path: path.to_owned(),
            differs,
        };
        self.not_freed
            .insert(convert::remote_id(&item.id), not_freed);
        self.issues.meet(
            key(Some(item.id.as_str()), path),
            Group::StillHere,
            path,
            Some(detail),
            Some(version_key(item)),
            Retry::WhenChanged,
            now,
        );
        End::Waits
    }

    /// The `held` file, which has the size and the time of what was synced, holds something else, of which `here` is the
    /// hash: a program changed it and put its time back. What to do with it the next plan says, which is told of
    /// it now. Where the base has no hash of what was synced nobody can say whether that is an edit; then it stays.
    fn holds_something_else(
        &mut self,
        root: &SyncRoot,
        held: &dyn HeldFile,
        target: &Target,
        here: String,
    ) -> Result<End, Halt> {
        // As the next scan finds it: to hold it may have moved the time that no program can set.
        let now = match root.look(&target.path) {
            Ok(now) => now.and_then(|now| now.as_file().copied()),
            Err(error) => {
                return self.not_held(root, error.into(), &target.item, &target.shown);
            }
        };
        let Some(now) = now else {
            return Ok(End::Not);
        };
        let is_same = Self::is_as_scanned(held, &target.state, None)
            .and_then(|is_same| Ok(is_same && held.is_as(&now)?));
        match is_same {
            Ok(true) => {}
            Ok(false) => return Ok(End::Not),
            Err(error) => {
                return self.not_held(root, error.into(), &target.item, &target.shown);
            }
        }
        let known = (self.database.store()).base_item(self.root, &target.item.id)?;
        let Some(known) = known else {
            return Ok(End::Not);
        };
        if known.local_hash.is_some() {
            self.hashes.insert(now.identity, (now, here));
            return Ok(End::Not);
        }
        let service = self.drive.service();
        let detail = format!(
            "What is in this file is not what {service} has, and nobody can tell which of the two is newer. It stays \
             on this computer as it is."
        );
        Ok(self.is_not_freed(&target.item, &target.shown, Some(now), detail))
    }

    /// Whether the held file is still the one that was scanned, with the mark it had.
    pub(crate) fn is_as_scanned(
        held: &dyn HeldFile,
        state: &FileState,
        mark: Option<&OnlineMark>,
    ) -> Result<bool, asya_drive_local::Error> {
        Ok(held.is_as(state)?
            && match held.marking()? {
                Marking::No => mark.is_none(),
                Marking::OnlineOnly(now) => mark == Some(&now),
                Marking::Unknown => false,
            })
    }

    /// The hash of what is in the held file.
    fn hash_held(&self, held: &dyn HeldFile) -> Result<String, HashProblem> {
        let mut hasher = D::Hash::default();
        let mut buffer = vec![0; CHUNK];
        let mut at = 0;
        loop {
            if self.is_stopping() {
                return Err(HashProblem::Stopped);
            }
            let read = held.read_at(&mut buffer, at).map_err(HashProblem::Disk)?;
            if read == 0 {
                return Ok(hasher.finish());
            }
            hasher.update(&buffer[..read]);
            at += read as u64;
        }
    }

    /// Makes what stands for files of the drive that are not here, those of the steps `indices`; how each step ended.
    ///
    /// Adding a drive makes one of these for every file in it, and nearly all of the time goes into waiting for the disk. So
    /// each of the four things that have to be on the disk before the next one is written for the whole group: the lines
    /// of the journal, the marked files, their names, and what the base has of them. The order is that of one file, so a
    /// crash or a power cut in between leaves of each file what it leaves of one.
    pub(crate) fn show_online(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        indices: &[usize],
    ) -> Vec<(usize, Result<End, Halt>)> {
        let mut ends = Vec::with_capacity(indices.len());
        let halt = self.show_group(root, run, indices, &mut ends).err();
        if let Some(halt) = halt {
            let open = indices.iter().copied();
            let open = open.filter(|index| ends.iter().all(|(ended, _)| ended != index));
            let mut open: Vec<_> = open.map(|index| (index, Ok(End::Waits))).collect();
            // A full disk ends no plan, so none of the others may be forgotten.
            match open.first_mut() {
                Some(first) => first.1 = Err(halt),
                // Each step ends once. All have, so the halt is told in the place of the last; what that one did is in the
                // base.
                None => {
                    if let Some(last) = ends.last_mut() {
                        last.1 = Err(halt);
                    }
                }
            }
            ends.append(&mut open);
        }
        ends
    }

    fn show_group(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        indices: &[usize],
        ends: &mut Vec<(usize, Result<End, Halt>)>,
    ) -> Result<(), Halt> {
        let Some(system) = self.system.clone() else {
            return Err(not_available());
        };
        let (mut group, mut files) = (Vec::new(), Vec::new());
        for index in indices {
            match self.new_online(root, run, *index)? {
                Ok((one, file)) => {
                    group.push(one);
                    files.push(file);
                }
                Err(end) => ends.push((*index, Ok(end))),
            }
        }
        if group.is_empty() {
            return Ok(());
        }
        let (count, began) = (group.len(), Instant::now());
        let entries: Vec<Entry> = group.iter().map(|one| one.entry.clone()).collect();
        self.journal.write_all(root.record().id, &entries)?;
        crate::step("make an online-only file").map_err(Halt::Database)?;
        let made = system.create_together(root, files);
        let made_after = began.elapsed();
        // Whatever is still called that is empty.
        self.discard_all(root, &entries)?;
        let mut there = Vec::with_capacity(group.len());
        for (one, made) in group.into_iter().zip(made) {
            match made {
                Ok(()) => there.push(one),
                Err(error) => {
                    let (id, denied) = (one.item.id.as_str(), Group::Unreadable);
                    let end = self.failed(root, &error, id, &one.shown, &one.version, denied);
                    // What the others are is written down whatever this one met.
                    ends.push((one.index, end));
                }
            }
        }
        self.record_group(root, run, there, ends)?;
        // Where the time of a first listing goes: into the files, or into the two databases.
        tracing::debug!(count, ?made_after, recorded_after = ?began.elapsed(), "online-only files were made");
        Ok(())
    }

    /// What has to be known of a new online-only file before it is made, and what the system gets of it.
    fn new_online(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        index: usize,
    ) -> Result<Result<(New, NewOnline), End>, Halt> {
        let plan = run.plan;
        let step = &plan.steps[index];
        let Action::CreateOnline { remote, to } = &step.action else {
            return Ok(Err(End::Not));
        };
        if !self.are_marked_as_scanned(root, run, &step.action) || !self.holds(root, run, step)? {
            return Ok(Err(End::Not));
        }
        let Some(item) = self.as_seen(run, *remote)? else {
            return Ok(Err(End::Not));
        };
        let (shown, now) = (to.path(), self.now());
        let (id, version) = (item.id.as_str().to_owned(), version_key(&item));
        if self.issues.defers(&key(Some(&id), &shown), &version, now) {
            return Ok(Err(End::Waits));
        }
        let Some((folder, name)) = self.name_here(root, &id, to) else {
            return Ok(Err(End::Waits));
        };
        let Some(as_marked) = self.shows(&item, now) else {
            return Ok(Err(self.cannot_stand(&item, &shown)));
        };
        // What there is of an earlier download is not gone on with.
        if let Some(entry) = self.partials.remove(&id) {
            self.discard(root, &entry)?;
        }
        let temp = match TempName::new() {
            Ok(temp) => temp,
            Err(error) => {
                let end = self.failed(root, &error, &id, &shown, &version, Group::Unreadable);
                return end.map(Err);
            }
        };
        let one = New {
            index,
            entry: Entry::new(&temp, &folder, &name, Purpose::New, &item),
            path: folder.join(&name),
            shows: as_marked.clone(),
            item,
            shown,
            version,
        };
        let file = NewOnline {
            folder,
            name,
            temp,
            shows: as_marked,
        };
        Ok(Ok((one, file)))
    }

    /// Writes into the base what the files of `group` stand for, in one transaction.
    fn record_group(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        group: Vec<New>,
        ends: &mut Vec<(usize, Result<End, Halt>)>,
    ) -> Result<(), Halt> {
        use asya_drive_state::Error as StateError;
        use asya_drive_sync::Before;

        let mut changes = Vec::with_capacity(group.len());
        let mut recorded = Vec::with_capacity(group.len());
        let mut alone = Vec::new();
        for one in group {
            let step = &run.plan.steps[one.index];
            if step.base.before == Before::Any {
                // Another step of the plan changes what the base has of it.
                alone.push(one);
                continue;
            }
            // As the base knows it so far.
            let id = (step.id.as_ref()).and_then(|id| ItemId::new(id.as_str()).ok());
            let standing = self.standing_of(root, (run, step), &one.path, &one.item, &one.shows);
            if let (Some(id), Some((state, update))) = (id, standing) {
                changes.push((id, convert::content_before(&step.base.before), update));
                recorded.push((one, state));
            } else {
                ends.push((one.index, Ok(End::Not)));
            }
        }
        if !changes.is_empty() {
            crate::step("record a step").map_err(Halt::Database)?;
            let system = self.system.clone();
            let is_still_so = |at: usize| {
                let (one, state) = &recorded[at];
                let now = (system.as_ref()).map(|system| system.mark(root, &one.path, state));
                matches!(now, Some(Ok(Marking::OnlineOnly(now))) if now == one.shows.mark)
            };
            let database = Arc::clone(&self.database);
            let mut store = database.store();
            match store.update_bases_if(self.root, &changes, is_still_so) {
                Ok(done) => {
                    for ((one, _), is_done) in recorded.iter().zip(done) {
                        ends.push((one.index, Ok(if is_done { End::Done } else { End::Not })));
                    }
                    for (_, _, update) in &changes {
                        self.supply_follows(&store, update);
                    }
                }
                // The base cannot have one of them as it is, and the others are not to wait for that.
                Err(StateError::InvalidBase(_)) => {
                    alone.extend(recorded.into_iter().map(|(one, _)| one));
                }
                Err(error) => return Err(error.into()),
            }
        }
        for one in alone {
            let step = &run.plan.steps[one.index];
            let end = self.record_standing(root, (run, step), &one.path, &one.item, &one.shows)?;
            ends.push((one.index, Ok(end)));
        }
        Ok(())
    }

    /// The file `path` as it is now, and what the base is to have when it stands for `item`.
    fn standing_of(
        &mut self,
        root: &SyncRoot,
        (run, step): (&Run<'_>, &Step),
        path: &RelPath,
        item: &RemoteItem,
        shows: &Shows,
    ) -> Option<(FileState, BaseUpdate)> {
        let Ok(Some(Item::File(state))) = root.look(path) else {
            return None;
        };
        self.hashes.remove(&state.identity);
        let facts = BaseFacts {
            kind: BaseKind::File,
            size: item.size,
            hash: item.hash.clone(),
            etag: item.etag.clone(),
            ctag: item.ctag.clone(),
            modified_ms: item.modified_ms,
            local: convert::kept_file(&state),
            local_hash: None,
            online: Some(shows.mark.version.as_str().to_owned()),
            altered: false,
        };
        let id = RemoteId::new(item.id.as_str());
        let update = update_for(step, Some(&id), Some(facts), self.now(), &run.made)?;
        Some((state, update))
    }

    /// Writes into the base that `path` stands for `item`, if it does.
    fn record_standing(
        &mut self,
        root: &SyncRoot,
        (run, step): (&Run<'_>, &Step),
        path: &RelPath,
        item: &RemoteItem,
        shows: &Shows,
    ) -> Result<End, Halt> {
        let standing = self.standing_of(root, (run, step), path, item, shows);
        let Some((state, update)) = standing else {
            return Ok(End::Not);
        };
        let system = self.system.clone();
        self.record_if(step, &update, || {
            let now = system.map(|system| system.mark(root, path, &state));
            matches!(now, Some(Ok(Marking::OnlineOnly(now))) if now == shows.mark)
        })
    }

    /// Lets a file without content stand for the version the drive has now.
    fn renew(
        &mut self,
        system: &dyn Placeholders,
        root: &SyncRoot,
        (run, step): (&Run<'_>, &Step),
        local: LocalRef,
        target: &Target,
    ) -> Result<End, Halt> {
        let held = match system.hold(root, &target.path, HeldFor::Renewing) {
            Ok(held) => held,
            Err(why) => return self.not_held(root, why, &target.item, &target.shown),
        };
        let mark = target.mark.as_ref();
        let is_free = match Self::is_as_scanned(&*held, &target.state, mark) {
            Ok(false) => return Ok(End::Not),
            Ok(true) => self.may_be_marked(run, local, target, &*held)?,
            Err(error) => {
                return self.not_held(root, error.into(), &target.item, &target.shown);
            }
        };
        if !is_free || !self.is_base_as_planned(step)? {
            if !is_free {
                self.has_foreign_content(&target.item, &target.shown);
            }
            return Ok(if is_free { End::Not } else { End::Waits });
        }
        crate::step("mark an online-only file anew").map_err(Halt::Database)?;
        let about = (&target.item.id, &target.state);
        if let Err(why) = self.stands_for(&*held, about, mark, &target.shows)? {
            return self.not_done(root, why, &target.item, &target.shown);
        }
        // Until here no program gets in.
        let end =
            self.record_standing(root, (run, step), &target.path, &target.item, &target.shows);
        drop(held);
        end
    }

    /// Whether what is in the held file is nobody's content (§7, rule 17): the base knows the file as online only as
    /// its mark says, or there is not one byte in it, or the system knows that what a crash left in it is of nobody
    /// ([`HeldFile::is_nobodys`]), or it is what the drive has or had, as after a crash in the middle of freeing it.
    fn may_be_marked(
        &mut self,
        run: &Run<'_>,
        local: LocalRef,
        target: &Target,
        held: &dyn HeldFile,
    ) -> Result<bool, Halt> {
        let is_marked = target.mark.is_some();
        if held.is_empty().unwrap_or(false)
            || is_marked && (held.is_nobodys().unwrap_or(false) || self.knows(run, local)?)
        {
            return Ok(true);
        }
        let about = (&target.state, target.mark.as_ref());
        self.holds_no_edit(held, about, &target.item)
    }

    /// Tells of a file whose mark says that it has no content, while it has one that is nowhere else.
    fn has_foreign_content(&mut self, item: &RemoteItem, path: &Path) {
        let detail = "It is marked as being only on the drive, and holds something else. Its mark may have come from \
                      a backup or another program. Nothing is done with it.";
        let now = self.now();
        self.issues.meet(
            key(Some(item.id.as_str()), path),
            Group::OnlineUnknown,
            path,
            Some(detail.to_owned()),
            Some(version_key(item)),
            Retry::Soon,
            now,
        );
    }

    /// Has the content of a file fetched into what stands for it, or, where nobody can tell what is there, beside it.
    fn fill(
        &mut self,
        system: &Arc<dyn Placeholders>,
        root: &SyncRoot,
        (run, index): (&mut Run<'_>, usize),
        (remote, local, at, copy): (RemoteRef, LocalRef, &LocalPath, &String),
        brought: &mut Vec<(usize, Brought)>,
    ) -> Result<End, Halt> {
        let plan = run.plan;
        let step = &plan.steps[index];
        let id = run.there.tree.get(remote).id.clone();
        if self.is_stale(id.as_str()) {
            return Ok(self.waits_for_feed(&key(Some(id.as_str()), &at.path())));
        }
        let Some(state) = run.file_now(local) else {
            return Ok(End::Not);
        };
        let mark = run.here.tree.get(local).online.clone();
        let is_untouched = {
            let known = ItemId::new(step.id.as_ref().unwrap_or(&id).as_str()).ok();
            let store = self.database.store();
            let known = known
                .map(|id| store.base_item(self.root, &id))
                .transpose()?;
            let known = known.flatten();
            known.is_some_and(|known| known.local == convert::kept_file(&state))
        };
        if mark.is_none() && !(state.size == 0 && is_untouched) {
            // It may be the user's: what comes is compared with it, and it is kept if it is anything else.
            let purpose = Purpose::KeepBoth {
                expected: (&state).into(),
                copy: copy.clone(),
            };
            return self.fetch(root, run, index, remote, at, purpose, brought);
        }
        let target = match self.target(run, (remote, local, at))? {
            Ok(target) => target,
            Err(end) => return Ok(end),
        };
        if self.is_held(target.shows.size) {
            return Ok(run.hold(target.shows.size));
        }
        let shows_another_size = target.item.size != Some(target.shows.size);
        if mark.as_ref() != Some(&target.shows.mark)
            || shows_another_size
            || !self.knows(run, local)?
        {
            // A program would get the version it stands for, or none at all.
            let end = self.renew(&**system, root, (&*run, step), local, &target)?;
            if end != End::Done {
                return Ok(end);
            }
        }
        let number = self.plan_number;
        let (sender, path) = (self.sender.clone(), target.path.clone());
        let item = id.as_str().to_owned();
        let supply = self.supply.as_ref();
        let request = supply.map(|supply| supply.is_wanted_by_us(id.as_str()));
        run.filling.insert(
            index,
            Filling {
                item: target.item,
                path: target.shown,
                request,
            },
        );
        crate::step("have an online-only file fetched").map_err(Halt::Database)?;
        system.fetch(
            root,
            &path,
            Box::new(move |came| {
                // The engine may have ended.
                let _ = sender.send(Message::Filled {
                    plan: number,
                    index,
                    id: item,
                    request,
                    came,
                });
            }),
        );
        Ok(End::Running)
    }

    /// Ends the step whose content came, or did not.
    pub(crate) fn filled(
        &mut self,
        root: &SyncRoot,
        run: &mut Run<'_>,
        index: usize,
        came: Result<(), NoContent>,
    ) -> Result<End, Halt> {
        let Some(Filling {
            item,
            path,
            request,
        }) = run.filling.remove(&index)
        else {
            return Ok(End::Not);
        };
        let supply = self.supply.clone();
        if let Some(supply) = supply.as_ref().filter(|_| came.is_ok()) {
            supply.until_recorded(item.id.as_str());
        }
        let trouble = supply
            .zip(request)
            .and_then(|(supply, request)| supply.why_not(item.id.as_str(), request));
        let why = match came {
            Ok(()) => {
                self.stale.remove(item.id.as_str());
                self.did(Done::Downloaded, path);
                return Ok(End::Done);
            }
            Err(why) => why,
        };
        let trouble = match trouble {
            Some(Trouble::Drive(error)) => fetch::Trouble::Drive(error),
            // That was told to be another version already.
            Some(Trouble::OtherSize(_) | Trouble::Gone) => return Ok(End::Not),
            Some(Trouble::Here(why)) => match of_the_disk(why) {
                Ok(trouble) => trouble,
                Err(end) => return Ok(end),
            },
            None => match of_the_disk(why) {
                Ok(trouble) => trouble,
                Err(end) => return Ok(end),
            },
        };
        self.not_fetched(root, (&item, &path, &version_key(&item)), trouble)
    }

    /// Gives the space of a file back that holds what `content` is the hash of, which the drive has or had.
    fn free_space(
        &mut self,
        system: &dyn Placeholders,
        root: &SyncRoot,
        (run, step): (&Run<'_>, &Step),
        target: &Target,
        content: Option<String>,
    ) -> Result<End, Halt> {
        let Some(content) = content else {
            return Ok(End::Not);
        };
        if target.state.links > 1 {
            return Ok(self.has_several_names(&target.item, &target.shown));
        }
        // Before all of it is read for nothing, again and again.
        if let Some(at) = quiet_from(&target.state, system.quiet_before_freeing(), self.now()) {
            return Ok(self.waits_until(at));
        }
        let held = match system.hold(root, &target.path, HeldFor::Freeing) {
            Ok(held) => held,
            Err(why) => return self.not_held(root, why, &target.item, &target.shown),
        };
        let is_same = || Self::is_as_scanned(&*held, &target.state, None);
        // Before and after it is read: what was read has to be all of it.
        for is_read in [false, true] {
            match is_same() {
                Ok(true) => {}
                Ok(false) => return Ok(End::Not),
                Err(error) => {
                    return self.not_held(root, error.into(), &target.item, &target.shown);
                }
            }
            if is_read {
                break;
            }
            match self.hash_held(&*held) {
                Ok(here) if here == content => {}
                Ok(here) => return self.holds_something_else(root, &*held, target, here),
                Err(HashProblem::Stopped) => return Err(Halt::Stop),
                Err(HashProblem::Disk(error)) => {
                    return self.not_held(root, error.into(), &target.item, &target.shown);
                }
            }
        }
        if !self.is_base_as_planned(step)? {
            return Ok(End::Not);
        }
        // First it stands for exactly what was in it, and then for the version the drive has by now.
        let is_current = target.item.hash.as_ref() == Some(&content);
        let first = Shows {
            mark: OnlineMark {
                id: target.shows.mark.id.clone(),
                version: if is_current {
                    target.shows.mark.version.clone()
                } else {
                    Version::new(&format!("hash:{content}"))
                },
            },
            size: target.state.size,
            // An older version keeps its own time until it is gone: with that of the newer one it would look edited here,
            // should this program end in between, and be kept beside it.
            modified: if is_current {
                target.shows.modified
            } else {
                target.state.mtime
            },
        };
        crate::step("give the space of a file back").map_err(Halt::Database)?;
        if let Err(why) = held.free(&target.state, &first) {
            return self.not_done(root, why, &target.item, &target.shown);
        }
        self.hashes.remove(&target.state.identity);
        if first != target.shows {
            crate::step("mark an online-only file anew").map_err(Halt::Database)?;
            if let Err(why) = held.stand_for(Some(&first.mark), &target.shows) {
                return self.not_done(root, why, &target.item, &target.shown);
            }
        }
        let end =
            self.record_standing(root, (run, step), &target.path, &target.item, &target.shows);
        drop(held);
        end
    }

    /// Takes what stands for a file away.
    fn remove_online(
        &mut self,
        system: &dyn Placeholders,
        root: &SyncRoot,
        (run, step): (&Run<'_>, &Step),
        local: LocalRef,
        at: &LocalPath,
    ) -> Result<End, Halt> {
        let shown = at.path();
        let id = step.id.as_ref().map_or("", RemoteId::as_str).to_owned();
        let now = self.now();
        if self.issues.defers(&key(Some(&id), &shown), "", now) {
            return Ok(End::Waits);
        }
        let mark = run.here.tree.get(local).online.clone();
        let (Some(path), Some(state), Some(mark)) =
            (convert::rel_path(&shown), run.file_now(local), mark)
        else {
            return Ok(End::Not);
        };
        let Some(update) = update_for(step, None, None, now, &run.made) else {
            return Ok(End::Not);
        };
        let about = (&path, &state, &mark);
        let went = self.take_online_away(system, root, about, &update.remove)?;
        match went {
            OnlineWent::Away => {
                if let Action::RemoveOnline { why, .. } = &step.action {
                    match why {
                        Why::Deleted => self.did(Done::OnlineOnlyRemoved, shown),
                        // Of a folder that is no longer synced only the end is told.
                        Why::Excluded if run.there.leaves_with(step).is_some() => {
                            self.did(Done::RemovedHere { stayed: 0 }, shown);
                        }
                        Why::Excluded => {}
                    }
                }
                self.write(&update)
            }
            OnlineWent::Changed => Ok(End::Not),
            OnlineWent::InUse => {
                self.issues.meet(
                    key(Some(&id), &shown),
                    Group::InUse,
                    &shown,
                    None,
                    Some(String::new()),
                    Retry::Soon,
                    now,
                );
                Ok(End::Waits)
            }
            OnlineWent::Refused(error) => {
                self.failed(root, &error, &id, &shown, "", Group::StillHere)
            }
        }
    }

    /// Takes the online-only file `path` away, which the base has with this mark, into no trash. That the items
    /// `removing` go with it is written down before, so that their absence is not the user's doing after a crash.
    pub(crate) fn take_online_away(
        &mut self,
        system: &dyn Placeholders,
        root: &SyncRoot,
        (path, state, mark): (&RelPath, &FileState, &OnlineMark),
        removing: &[ItemId],
    ) -> Result<OnlineWent, Halt> {
        let held = match system.hold(root, path, HeldFor::Removing) {
            Ok(held) => held,
            Err(NotHeld::InUse) => return Ok(OnlineWent::InUse),
            Err(NotHeld::NotThere) => return Ok(OnlineWent::Changed),
            Err(NotHeld::Disk(error)) => return Ok(OnlineWent::Refused(error)),
        };
        match Self::is_as_scanned(&*held, state, Some(mark)) {
            Ok(true) => {}
            Ok(false) => return Ok(OnlineWent::Changed),
            Err(error) => return Ok(OnlineWent::Refused(error)),
        }
        // Held as it is now, nobody writes to the base about it either.
        let known = match ItemId::new(mark.id.as_str()) {
            Ok(id) => self.database.store().base_item(self.root, &id)?,
            Err(_) => None,
        };
        let is_known = known.is_some_and(|known| {
            known.online.as_deref() == Some(mark.version.as_str())
                && known.local.identity == convert::kept_identity(state.identity)
        });
        if !is_known {
            return Ok(OnlineWent::Changed);
        }
        crate::step("mark what is about to be deleted").map_err(Halt::Database)?;
        let going = Some(Side::Local);
        self.database
            .store()
            .mark_removing(self.root, removing, going)?;
        crate::step("remove an online-only file").map_err(Halt::Database)?;
        let went = match held.remove(mark) {
            Ok(()) => OnlineWent::Away,
            Err(NotDone::Changed | NotDone::SeveralNames) => OnlineWent::Changed,
            Err(NotDone::InUse) => OnlineWent::InUse,
            // It is there, or not: the disk says.
            Err(NotDone::Disk(error)) => match root.look(path) {
                Ok(None) => OnlineWent::Away,
                Ok(Some(_)) => OnlineWent::Refused(error),
                Err(unseen) => {
                    // It may be gone. The mark stays, or its absence would be the user's doing.
                    tracing::warn!(%unseen, "whether an online-only file was removed cannot be seen");
                    return Ok(OnlineWent::Refused(error));
                }
            },
        };
        if !matches!(went, OnlineWent::Away) {
            crate::step("take a mark back").map_err(Halt::Database)?;
            self.database
                .store()
                .mark_removing(self.root, removing, None)?;
        }
        Ok(went)
    }

    /// Before the file `local` is recorded as standing for `remote`: how the step ends when that cannot be done yet. Only a
    /// file with something in it, whose mark the base does not know, needs a look: the mark may have come with a backup.
    /// What a crash left in the middle of freeing the file goes now, and the next plan records it.
    pub(crate) fn clears_nobodys_content(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        local: LocalRef,
        remote: RemoteRef,
    ) -> Result<Option<End>, Halt> {
        let (Some(mark), Some(system)) = (&run.here.tree.get(local).online, self.system.clone())
        else {
            return Ok(None);
        };
        let (Some(state), Some(path)) = (run.file_now(local), run.path_now(local)) else {
            // The step finds that out itself.
            return Ok(None);
        };
        if state.size == 0 || self.knows(run, local)? {
            return Ok(None);
        }
        let Some(item) = self.as_seen(run, remote)? else {
            return Ok(Some(End::Not));
        };
        let held = match system.hold(root, &path, HeldFor::Renewing) {
            Ok(held) => held,
            Err(why) => return self.not_held(root, why, &item, path.as_path()).map(Some),
        };
        match Self::is_as_scanned(&*held, &state, Some(mark)) {
            Ok(true) => {}
            Ok(false) => return Ok(Some(End::Not)),
            Err(error) => {
                let end = self.not_held(root, error.into(), &item, path.as_path());
                return end.map(Some);
            }
        }
        // On Windows such a file shows its whole size, with nothing in it: then there is nothing to clear.
        if held.is_empty().unwrap_or(false) {
            return Ok(None);
        }
        // A part of a content cannot be read, so there nothing but the system tells whose it is.
        if !held.is_nobodys().unwrap_or(false)
            && !self.holds_no_edit(&*held, (&state, Some(mark)), &item)?
        {
            self.has_foreign_content(&item, path.as_path());
            return Ok(Some(End::Waits));
        }
        let now = self.now();
        let Some(shows) = self.shows(&item, now).filter(|shows| shows.mark == *mark) else {
            return Ok(Some(End::Not));
        };
        crate::step("mark an online-only file anew").map_err(Halt::Database)?;
        match self.stands_for(&*held, (&item.id, &state), Some(mark), &shows)? {
            Ok(()) => Ok(Some(End::Not)),
            Err(why) => self.not_done(root, why, &item, path.as_path()).map(Some),
        }
    }

    /// Whether `here` is the hash of what the base has as the synced content of this very file, which is `id`: then the
    /// drive had it, and a crash in the middle of freeing it left the mark.
    fn is_synced_content(
        &self,
        state: &FileState,
        id: &RemoteId,
        here: &str,
    ) -> Result<bool, Halt> {
        let Ok(id) = ItemId::new(id.as_str()) else {
            return Ok(false);
        };
        let known = self.database.store().base_item(self.root, &id)?;
        Ok(known.is_some_and(|known| {
            known.local == convert::kept_file(state) && known.local_hash.as_deref() == Some(here)
        }))
    }

    /// Whether the held file, marked as `mark` and unknown to the base as that, holds what `item` has or what was synced.
    fn holds_no_edit(
        &self,
        held: &dyn HeldFile,
        (state, mark): (&FileState, Option<&OnlineMark>),
        item: &RemoteItem,
    ) -> Result<bool, Halt> {
        match self.hash_held(held) {
            Ok(here) if item.hash.as_ref() == Some(&here) => Ok(true),
            Ok(here) => match mark {
                Some(mark) => self.is_synced_content(state, &mark.id, &here),
                None => Ok(false),
            },
            Err(HashProblem::Stopped) => Err(Halt::Stop),
            Err(HashProblem::Disk(error)) => {
                tracing::warn!(%error, "what is in a marked file cannot be read");
                Ok(false)
            }
        }
    }

    /// Has the supply know the base, and bring contents from now on.
    pub(crate) fn serve_programs(&mut self) -> Result<(), Halt> {
        let Some(supply) = self.supply.clone().filter(|_| !self.is_serving) else {
            return Ok(());
        };
        supply.learn_all(&self.database.store(), self.root)?;
        supply.connect(
            (&self.database, &self.drive),
            self.key,
            &self.runtime,
            &self.sender,
            &self.stopping,
        );
        self.is_serving = true;
        Ok(())
    }

    /// The engine ends: programs that open an online-only file get an error from now on.
    pub(crate) fn serves_no_more(&mut self) {
        if let Some(supply) = self.supply.as_ref().filter(|_| self.is_serving) {
            supply.disconnect();
        }
        self.is_serving = false;
    }

    /// Tells the supply that the base was changed for `ids`, while `store` is still held.
    pub(crate) fn supply_learns<'a>(
        &self,
        store: &Store,
        ids: impl IntoIterator<Item = &'a ItemId>,
    ) {
        if let Some(supply) = &self.supply {
            supply.learn(store, self.root, ids);
        }
    }

    /// The same for everything `update` is about.
    pub(crate) fn supply_follows(&self, store: &Store, update: &BaseUpdate) {
        let ids = [&update.id, &update.forget, &update.replaces];
        self.supply_learns(store, ids.into_iter().flatten().chain(&update.remove));
    }

    /// Files whose space was wanted back and cannot be given back go on being told as long as that is so, though the wish
    /// is over.
    pub(crate) fn keep_not_freed(&mut self, root: &SyncRoot) {
        let issues = &mut self.issues;
        self.not_freed.retain(|id, kept| {
            let path = convert::rel_path(&kept.path);
            let there = path.and_then(|path| root.look(&path).ok()?);
            let is_so = there
                .and_then(|there| there.as_file().copied())
                .is_some_and(|file| match &kept.differs {
                    Some(then) => file.same_content(then),
                    None => file.links > 1,
                });
            if is_so {
                issues.goes_on(&key(Some(id.as_str()), &kept.path));
            }
            is_so
        });
    }

    /// Writes the `update` of `step` when the base still says what it did when the plan was made, and `is_still_so`:
    /// all in one transaction.
    pub(crate) fn record_if(
        &self,
        step: &Step,
        update: &BaseUpdate,
        is_still_so: impl FnOnce() -> bool,
    ) -> Result<End, Halt> {
        use asya_drive_state::Error as StateError;
        use asya_drive_sync::Before;

        if step.base.before == Before::Any {
            // Another step of the plan changes what the base has of it.
            return if is_still_so() {
                self.write(update)
            } else {
                Ok(End::Not)
            };
        }
        let id = step
            .id
            .as_ref()
            .and_then(|id| ItemId::new(id.as_str()).ok());
        let Some(id) = id else {
            return Ok(End::Not);
        };
        crate::step("record a step").map_err(Halt::Database)?;
        let before = convert::content_before(&step.base.before);
        let mut store = self.database.store();
        let end = match store.update_base_if(self.root, &id, before.as_ref(), is_still_so, update) {
            Ok(true) => End::Done,
            Ok(false) => End::Not,
            Err(error @ StateError::InvalidBase(_)) => {
                self.forget_instead(&mut store, update, &error)?;
                End::Done
            }
            Err(error) => return Err(error.into()),
        };
        self.supply_follows(&store, update);
        Ok(end)
    }
}

/// What became of an online-only file that was to go.
#[derive(Debug)]
pub(crate) enum OnlineWent {
    Away,
    /// It is something else by now, and stays.
    Changed,
    InUse,
    Refused(asya_drive_local::Error),
}

/// A content that is on its way into a file here.
#[derive(Debug)]
pub(crate) struct Filling {
    pub(crate) item: RemoteItem,
    pub(crate) path: PathBuf,
    /// What the supply knows this request by.
    request: Option<u64>,
}

/// A file whose space was wanted back and cannot be given back.
#[derive(Debug)]
pub(crate) struct NotFreed {
    path: PathBuf,
    /// It as it was when something was in it that is not on the drive; `None` when it has several names.
    differs: Option<FileState>,
}

/// Why a held file has no hash.
enum HashProblem {
    Stopped,
    Disk(asya_drive_local::Error),
}

/// What the system said of a content that did not come, as for any other download; how the step ends when that is no
/// failure.
fn of_the_disk(why: NoContent) -> Result<fetch::Trouble, End> {
    let failed = |what: &str| FetchError::Drive(DriveError::Failed(what.to_owned()));
    Ok(match why {
        NoContent::Offline => fetch::Trouble::Drive(FetchError::Interrupted),
        NoContent::NoRoom => fetch::Trouble::Disk(asya_drive_local::Error::NoSpace),
        NoContent::NotTheFile => fetch::Trouble::Drive(FetchError::Differs { try_later: true }),
        NoContent::NotAllowed => fetch::Trouble::Drive(FetchError::Refused),
        NoContent::Disk => fetch::Trouble::Drive(failed("The file could not be written.")),
        NoContent::Failed => fetch::Trouble::Drive(failed("The file could not be downloaded.")),
        // The next plan sees what is there now.
        NoContent::Changed | NoContent::Stopped => return Err(End::Not),
    })
}
