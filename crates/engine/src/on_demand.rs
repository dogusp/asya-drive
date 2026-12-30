//! Files on demand (ARCHITECTURE §7), as far as they are the engine's: which files here are online only, that
//! none of them is taken for a content, and that no older plan writes over what a program did to one.
//!
//! What only the system can do with such a file is in [`online`](crate::online). Without the system's part a folder that
//! needs it is not synced at all ([`OnDemandError::NotAvailable`]): without the marks an online-only file looks like
//! an empty one of the user's.

use std::collections::{HashMap, HashSet};

use asya_drive_local::{Error as DiskError, FileState, Identity, RelPath, SyncRoot};
use asya_drive_state::{BaseUpdate, ItemId, Wish};
use asya_drive_sync::{Action, Before, Check, LocalPath, LocalRef, OnDemand, Plan, RemoteId, Step};
use asya_drive_watch::{Depth, Place, Scan};

use crate::{
    convert,
    drive::Drive,
    execute::{End, Run},
    missing::Missing,
    pins::Looked,
    scan::Found,
    system::Marking,
    there::There,
    view::FolderProblem,
    worker::{Halt, Worker, folder_or},
};

/// Why files on demand cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum OnDemandError {
    /// Nothing here can show a file whose content is not here. No file was changed.
    #[error("files on demand is not available here")]
    NotAvailable,
}

/// What a look at the marks told of a file that is no ordinary one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Told {
    /// This is its mark, or nobody can tell what its mark says.
    Mark(Marking),
    /// It was changed between the scan and the look. It waits, as one that a program is writing to.
    Changing,
}

/// What each file of a scan is that is no ordinary one.
pub(crate) type Marked = HashMap<Identity, Told>;

pub(crate) fn not_available() -> Halt {
    Halt::Folder(FolderProblem::OnDemand(OnDemandError::NotAvailable))
}

/// Whether the file only changed since it was looked for, so that another look tells.
fn passes(error: &DiskError) -> bool {
    matches!(
        error,
        DiskError::Changed(_) | DiskError::NotFound | DiskError::NotAFile | DiskError::NotAFolder
    )
}

/// The files here that `action` moves, reads, replaces or removes.
fn files_of(action: &Action) -> Vec<LocalRef> {
    match action {
        Action::MoveLocal { local, .. }
        | Action::Upload { local, .. }
        | Action::Update { local, .. }
        | Action::Replace { local, .. }
        | Action::KeepBoth { local, .. }
        | Action::RenewOnline { local, .. }
        | Action::Fetch { local, .. }
        | Action::FreeSpace { local, .. }
        | Action::RemoveOnline { local, .. } => vec![*local],
        Action::TrashLocal {
            local, contents, ..
        } => std::iter::once(local).chain(contents).copied().collect(),
        // These look at the base alone, or again when they write, or are about no file here.
        Action::Record { .. }
        | Action::RecordLocal { .. }
        | Action::Forget
        | Action::CreateLocalFolder { .. }
        | Action::CreateRemoteFolder { .. }
        | Action::MoveRemote { .. }
        | Action::Download { .. }
        | Action::CreateOnline { .. }
        | Action::DeleteRemote { .. } => Vec::new(),
    }
}

/// Whether the file `local` is at `at`, as it was scanned.
fn is_there(root: &SyncRoot, run: &Run<'_>, local: LocalRef, at: &LocalPath) -> bool {
    let (Some(then), Some(path)) = (run.file_now(local), convert::rel_path(&at.path())) else {
        return false;
    };
    let now = root.look(&path).ok().flatten();
    now.is_some_and(|now| now.as_file().is_some_and(|now| now.is_untouched(&then)))
}

/// The item `id` and every folder it is in, as far as the base knows them.
fn with_all_above(there: &There, id: &RemoteId) -> Vec<RemoteId> {
    let mut all = vec![id.clone()];
    let mut at = id;
    for _ in there.base.items() {
        let Some(item) = there.based(at) else { break };
        at = &item.parent;
        all.push(at.clone());
    }
    all
}

fn item_of(step: &Step) -> Option<ItemId> {
    ItemId::new(step.id.as_ref()?.as_str()).ok()
}

impl<D: Drive> Worker<D> {
    /// Before anything is done in the root `bound`: that what is online only in it can be told from a file
    /// with a content.
    ///
    /// # Errors
    ///
    /// [`OnDemandError::NotAvailable`] when the root has such files, or may get some, and nothing here
    /// reads the marks.
    pub(crate) fn needs_marks(&mut self, bound: &asya_drive_state::SyncRoot) -> Result<(), Halt> {
        if self.system.is_some() {
            return Ok(());
        }
        if bound.on_demand {
            return Err(not_available());
        }
        // Without the marks nothing in this program makes one online only, so that is asked once.
        if !self.all_is_here {
            let items = self.database.store().base_items(self.root)?;
            if items.iter().any(|item| item.online.is_some()) {
                return Err(not_available());
            }
            self.all_is_here = true;
        }
        Ok(())
    }

    /// Asks whether the system still shows the files on demand of `root` ([`Placeholders::is_up`]). When it does not,
    /// online-only files are gone that nobody deleted: that is written into the folder's marker before anything else,
    /// so that nothing missing counts as deleted until all of it was looked for again, and the cycle ends here.
    ///
    /// # Errors
    ///
    /// [`OnDemandError::NotAvailable`] then, until somebody shows the folder again.
    ///
    /// [`Placeholders::is_up`]: crate::Placeholders::is_up
    pub(crate) fn is_still_shown(&mut self, root: &SyncRoot) -> Result<(), Halt> {
        let Some(system) = &self.system else {
            return Ok(());
        };
        if system.is_up(root).map_err(|error| folder_or(root, error))? {
            return Ok(());
        }
        tracing::warn!("the system does not know a folder with files on demand any more");
        // A round that has begun stays open: at the next start that says the same.
        self.is_lost = true;
        self.missing = Missing::default();
        crate::step("write down that nobody deleted what is missing").map_err(Halt::Database)?;
        SyncRoot::leave_unfinished(root.path()).map_err(|problem| Halt::Folder(problem.into()))?;
        Err(not_available())
    }

    /// Finds out which of the files `found` are online only. One that changed meanwhile waits for another look, and it
    /// alone: a file that is written to all the time keeps nothing else from syncing.
    pub(crate) fn read_marks(&mut self, root: &SyncRoot, found: &Found) -> Result<(), Halt> {
        self.marked.clear();
        self.looks.clear();
        let Some(marks) = self.system.clone() else {
            return Ok(());
        };
        let mut again = Vec::new();
        for (path, state) in found.files() {
            if self.is_stopping() {
                return Err(Halt::Stop);
            }
            let looked = marks.look(root, &path, &state).map(|(marking, extras)| {
                let is_told = extras.pin.is_some() || !extras.is_settled;
                if is_told && marking != Marking::Unknown {
                    self.looks.push(Looked {
                        path: path.clone(),
                        state,
                        extras,
                        is_here: marking == Marking::No,
                    });
                }
                marking
            });
            match looked {
                Ok(Marking::No) => {}
                Ok(marking) => {
                    // What it held before says nothing any more, though its size and time may be the same.
                    self.hashes.remove(&state.identity);
                    // Under another of its names it may have changed meanwhile.
                    let told = self.marked.entry(state.identity);
                    told.or_insert(Told::Mark(marking));
                }
                // Whether that one has a mark is not known; of the others it is.
                Err(DiskError::InUse) => {
                    self.hashes.remove(&state.identity);
                    let told = self.marked.entry(state.identity);
                    told.or_insert(Told::Mark(Marking::Unknown));
                }
                Err(error) if passes(&error) => {
                    self.hashes.remove(&state.identity);
                    self.marked.insert(state.identity, Told::Changing);
                    again.push(Place {
                        path: path.as_path().to_owned(),
                        depth: Depth::Entry,
                        own: false,
                    });
                }
                Err(error) => return Err(folder_or(root, error)),
            }
        }
        if !again.is_empty() {
            self.look_again = true;
            // Also when nothing reports what happened to them.
            self.look_at_more(Scan::Places(again));
        }
        Ok(())
    }

    /// Whether the file `path` is online only, or nobody can tell: it is not read then.
    pub(crate) fn is_without_content(
        &self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> bool {
        let marks = self.system.as_ref();
        marks.is_some_and(|marks| !matches!(marks.mark(root, path, state), Ok(Marking::No)))
    }

    /// Whether the file `entry` has the mark it was scanned with, or none as then. Of one whose mark cannot be
    /// read nobody can say that.
    fn is_marked_as_scanned(&self, root: &SyncRoot, run: &Run<'_>, entry: LocalRef) -> bool {
        let then = &run.here.tree.get(entry).online;
        let (Some(marks), Some(state), Some(path)) =
            (&self.system, run.file_now(entry), run.path_now(entry))
        else {
            return then.is_none();
        };
        match marks.mark(root, &path, &state) {
            Ok(Marking::No) => then.is_none(),
            Ok(Marking::OnlineOnly(now)) => then.as_ref() == Some(&now),
            Ok(Marking::Unknown) | Err(_) => false,
        }
    }

    /// Whether every file here that `action` is about has the mark it was scanned with, or none as then
    /// ([`Check::LocalAsScanned`]).
    pub(crate) fn are_marked_as_scanned(
        &self,
        root: &SyncRoot,
        run: &Run<'_>,
        action: &Action,
    ) -> bool {
        self.system.is_none()
            || files_of(action)
                .into_iter()
                .all(|entry| self.is_marked_as_scanned(root, run, entry))
    }

    /// Whether a file that only is to be recorded still has the mark it was scanned with. One that had none
    /// has nothing to lose.
    fn has_its_mark(&self, root: &SyncRoot, run: &Run<'_>, entry: LocalRef) -> bool {
        run.here.tree.get(entry).online.is_none() || self.is_marked_as_scanned(root, run, entry)
    }

    /// Whether the base says of the item of `step` what it said when the plan was made
    /// ([`Check::BaseAsPlanned`]).
    pub(crate) fn is_base_as_planned(&self, step: &Step) -> Result<bool, Halt> {
        if step.base.before == Before::Any {
            return Ok(true);
        }
        let Some(id) = item_of(step) else {
            return Ok(false);
        };
        let known = self.database.store().base_item(self.root, &id)?;
        Ok(known.map(|known| known.content()) == convert::content_before(&step.base.before))
    }

    /// Writes the `update` of `step`, which records the file `local`, when the base still says what it did
    /// and the file has its mark still: all in one transaction.
    pub(crate) fn record_as_planned(
        &mut self,
        (root, run): (&SyncRoot, &Run<'_>),
        step: &Step,
        local: LocalRef,
        update: &BaseUpdate,
    ) -> Result<End, Halt> {
        // Nothing of the look itself is written.
        self.record_if(step, update, || self.has_its_mark(root, run, local))
    }

    /// Writes into the base what is here of a file ([`Action::RecordLocal`]), under the same conditions.
    pub(crate) fn record_local(
        &mut self,
        (root, run): (&SyncRoot, &Run<'_>),
        step: &Step,
        local: LocalRef,
    ) -> Result<End, Halt> {
        let (Some(adopt), Some(id)) = (&step.base.adopt, item_of(step)) else {
            return Ok(End::Not);
        };
        crate::step("record what is here").map_err(Halt::Database)?;
        let mut store = self.database.store();
        let before = match &step.base.before {
            Before::Any => {
                let known = store.base_item(self.root, &id)?;
                known.map(|known| known.content())
            }
            before => convert::content_before(before),
        };
        let Some(before) = before else {
            return Ok(End::Not);
        };
        let is_still_so = || self.has_its_mark(root, run, local);
        let now = convert::kept_content(adopt);
        let is_recorded = store.record_content_if(self.root, &id, &before, is_still_so, &now)?;
        self.supply_learns(&store, [&id]);
        Ok(if is_recorded { End::Done } else { End::Not })
    }

    /// Whether the base has this very file `local` as online only in the version its mark says, or, where only the
    /// mark is lost, has it just as it is (§7, rule 17). Of any other marked file nobody knows whose bytes are in
    /// it.
    pub(crate) fn knows(&self, run: &Run<'_>, local: LocalRef) -> Result<bool, Halt> {
        let entry = run.here.tree.get(local);
        let Some(state) = run.file_now(local) else {
            return Ok(false);
        };
        let store = self.database.store();
        let known = if let Some(mark) = &entry.online {
            match ItemId::new(mark.id.as_str()) {
                Ok(id) => store.base_item(self.root, &id)?,
                Err(_) => None,
            }
        } else {
            let identity = convert::kept_identity(state.identity);
            let items = store.base_by_identity(self.root, &identity)?;
            items.into_iter().find(|item| item.online.is_some())
        };
        Ok(known.is_some_and(|known| {
            let then = known.online.as_deref();
            known.local.identity == convert::kept_identity(state.identity)
                && match &entry.online {
                    Some(mark) => then == Some(mark.version.as_str()),
                    None => then.is_some(),
                }
        }))
    }

    /// Whether what `step`, one that only the system can do, was planned for is so still. That the drive does
    /// not have the item any more was asked right before. Whose content is in a file that is to be marked is looked at
    /// once it is held, and so is that of one whose space is to be given back.
    pub(crate) fn holds(
        &mut self,
        root: &SyncRoot,
        run: &Run<'_>,
        step: &Step,
    ) -> Result<bool, Halt> {
        if let Action::RemoveOnline { local, .. } = &step.action
            && !self.knows(run, *local)?
        {
            return Ok(false);
        }
        for check in step.checks() {
            let holds = match check {
                Check::RemoteAsSeen(remote) => self.as_seen(run, remote)?.is_some(),
                Check::LocalAsScanned(local, at) => {
                    is_there(root, run, local, &at) && self.is_marked_as_scanned(root, run, local)
                }
                Check::LocalFree(at) => {
                    let path = convert::rel_path(&at.path());
                    path.is_some_and(|path| matches!(root.look(&path), Ok(None)))
                }
                Check::ContentMatches(..) | Check::ContentIs(..) | Check::RemoteGone(_) => true,
                Check::BaseAsPlanned(..) => self.is_base_as_planned(step)?,
                // No such step has one of these.
                Check::LocalHoldsOnly(..)
                | Check::RemoteHoldsOnly(..)
                | Check::RemoteNameFree
                | Check::LocalStillAbsent(..) => false,
            };
            if !holds {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// What the planner is told of files on demand. What is wanted once is remembered as it was then, for
    /// [`end_wishes`](Self::end_wishes).
    pub(crate) fn read_wishes(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
    ) -> Result<OnDemand, Halt> {
        let wishes = self.database.store().wishes(self.root)?;
        let of = |wanted: Wish| {
            let ids = wishes.iter().filter(move |(_, wish)| *wish == wanted);
            ids.map(|(id, _)| convert::remote_id(id)).collect()
        };
        let on_demand = OnDemand {
            on: bound.on_demand,
            keep: of(Wish::Keep),
            fetch: of(Wish::Fetch),
            free: of(Wish::Free),
        };
        self.keep.clone_from(&on_demand.keep);
        self.wishes = wishes;
        self.wishes.retain(|(_, wish)| *wish != Wish::Keep);
        Ok(on_demand)
    }

    /// The wishes to free space of which nothing is left but files that cannot be freed (§7, rule 16).
    fn wishes_in_vain(&self, there: &There, plan: &Plan) -> HashSet<RemoteId> {
        let (mut vain, mut open) = (HashSet::new(), HashSet::new());
        if self.not_freed.is_empty() {
            return vain;
        }
        for step in &plan.steps {
            let Action::FreeSpace { remote, .. } = &step.action else {
                continue;
            };
            let id = &there.tree.get(*remote).id;
            let wishes = if self.not_freed.contains_key(id) {
                &mut vain
            } else {
                &mut open
            };
            wishes.extend(with_all_above(there, id));
        }
        vain.retain(|id| !open.contains(id));
        vain
    }

    /// The wishes that go on because the plan was made without knowing what is in a file they are about: it changed
    /// before its mark was read. A folder whose space is wanted back is not among them, as with any other file that is
    /// being written: what is opened in it later would go again as long as one file in it does not come to rest.
    fn undecided(&self, there: &There) -> HashSet<(RemoteId, Wish)> {
        let changing = self
            .marked
            .iter()
            .filter(|(_, told)| **told == Told::Changing);
        let changing: HashSet<_> = changing.map(|(who, _)| convert::identity(*who)).collect();
        let mut undecided = HashSet::new();
        if changing.is_empty() {
            return undecided;
        }
        for item in there.base.items() {
            if changing.contains(&item.local.identity) {
                undecided.insert((item.id.clone(), Wish::Free));
                let all = with_all_above(there, &item.id).into_iter();
                undecided.extend(all.map(|id| (id, Wish::Fetch)));
            }
        }
        undecided
    }

    /// Ends what was wanted once and is done, or cannot be. A later wish for the same item stays.
    pub(crate) fn end_wishes(&mut self, there: &There, plan: &Plan) -> Result<(), Halt> {
        let vain = self.wishes_in_vain(there, plan);
        if plan.wishes_done.is_empty() && vain.is_empty() {
            return Ok(());
        }
        let done = plan.wishes_done.iter().chain(&vain);
        let done: HashSet<&str> = done.map(RemoteId::as_str).collect();
        let undecided = self.undecided(there);
        let is_done = |(id, wish): &&(ItemId, Wish)| {
            done.contains(id.as_str()) && !undecided.contains(&(convert::remote_id(id), *wish))
        };
        let done: Vec<_> = self.wishes.iter().filter(is_done).cloned().collect();
        if done.is_empty() {
            return Ok(());
        }
        crate::step("end what was wanted once").map_err(Halt::Database)?;
        self.database.store().end_wishes(self.root, &done)?;
        Ok(())
    }
}
