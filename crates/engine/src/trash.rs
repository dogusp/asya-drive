//! What goes to the trash of a drive that takes along what is in a folder, and says nothing of it
//! ([`Drive::trashes_each`]), and what comes out of it again.
//!
//! What the user deleted goes there item by item, the deepest first, and each answer is recorded at
//! once: so a folder is empty when its turn comes, and whatever is in it then is somebody's who does not
//! know that it goes. The state database is told of each before the request ([`Store::begin_trash`]), and
//! remembers the folders and documents put there. After a lost answer the engine only looks what became of
//! it: nothing goes there again without a new plan. When the drive tells of something that went along all the same, the folders
//! above it are taken out again; and when they cannot be, the user is told.
//!
//! A document has no content of its own, only a page here. When such a page comes back from the
//! desktop's trash, the document that Asya Drive put into the drive's comes back too, with the folders above
//! it. For as long as it does not, the user is told that the page opens a document in the trash
//! ([`Group::LinkInTrash`]).
//!
//! The same holds for what stands here for a file whose content is on the drive alone (ARCHITECTURE §7):
//! taken out of the desktop's trash it brings its item back, when the drive had said that it was our request
//! which put it into the trash ([`Tree::is_own_trash`]). It comes out with the folders of ours above it, and
//! not at all while a folder above it stays in the trash. In every other case the user is told that the drive
//! does not have it any more ([`Group::OnlineGone`]).
//!
//! [`Store::begin_trash`]: asya_drive_state::Store::begin_trash
//! [`Tree::is_own_trash`]: asya_drive_state::Tree::is_own_trash

use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use asya_drive_local::{FileState, RelPath, SyncRoot};
use asya_drive_state::{
    Answer, BaseFacts, BaseKind, BaseUpdate, DeltaItem, DriveKey, ItemId, ItemKind, ItemState,
    OwnChange, RemoteEntry, RemoteItem, Side, Tombstone, TookAlong,
};
use asya_drive_sync::{Choice, OnlineMark, Plan, Reason, RemoteId};

use crate::{
    convert,
    database::Database,
    drive::{Drive, DriveError, Recycled, Restored},
    issues::{Group, Retry, key},
    on_demand::Told,
    scan::Found,
    send::{NotSent, facts_of},
    system::Marking,
    there::{NotNow, There},
    view::{Done, State},
    worker::{Halt, Worker},
};

/// How long the change feed may take to let what went to the trash be recorded.
const FEED_WITHIN: Duration = Duration::from_secs(10);

/// What came of a deletion on the drive.
#[derive(Debug)]
pub(crate) struct Went {
    /// What became of the item itself.
    pub(crate) end: Result<Recycled, NotSent>,
    /// The revisions of the drive's tree before and after each record that was made on the way.
    pub(crate) revisions: Vec<(u64, u64)>,
    /// What was in it and is in the trash, and recorded so.
    pub(crate) inside: Vec<ItemId>,
    /// What went along though nobody meant it to, and cannot come back, as the drive describes it.
    pub(crate) along: Vec<DeltaItem>,
    /// Only a part of what is in the item was asked for so far, and all of that went.
    pub(crate) goes_on: bool,
}

impl From<Result<Recycled, DriveError>> for Went {
    fn from(end: Result<Recycled, DriveError>) -> Self {
        Self {
            end: end.map_err(NotSent::Drive),
            revisions: Vec::new(),
            inside: Vec::new(),
            along: Vec::new(),
            goes_on: false,
        }
    }
}

fn no_database(error: impl std::fmt::Display) -> NotSent {
    NotSent::Database(error.to_string())
}

/// What the drive's tree has from now on of `item`, which went as `end` says.
pub(crate) fn gone_as(item: &RemoteItem, end: &Recycled) -> OwnChange {
    let gone = Tombstone {
        id: item.id.clone(),
        parent: item.parent.clone(),
        name: item.name.clone(),
        kind: item.kind,
    };
    OwnChange {
        item: match end {
            Recycled::WasGone => DeltaItem::Deleted(gone),
            // By whom and with what nobody knows, so it belongs there.
            Recycled::WasThere => DeltaItem::Trashed {
                item: gone,
                by_itself: None,
            },
            _ => DeltaItem::Trashed {
                item: gone,
                by_itself: Some(true),
            },
        },
        seen: Some(item.clone()),
    }
}

/// Puts `contents`, the deepest first, and then the `item` they are in, into the trash one by one; without
/// an `item` its turn comes later. All but `item` itself is recorded.
pub(crate) async fn put<D: Drive>(
    drive: &D,
    (database, key): (&Database, DriveKey),
    contents: &[RemoteItem],
    item: Option<&RemoteItem>,
) -> Went {
    let mut went = Went::from(Ok(Recycled::Done));
    for one in contents {
        match put_one(drive, (database, key), one, &mut went.along).await {
            Ok(end @ (Recycled::HoldsMore | Recycled::Refused(_))) => {
                went.end = Ok(end);
                return went;
            }
            Ok(end) => match record(database, key, gone_as(one, &end)).await {
                Ok(revisions) => {
                    went.revisions.push(revisions);
                    went.inside.push(one.id.clone());
                }
                Err(error) => {
                    went.end = Err(error);
                    return went;
                }
            },
            Err(error) => {
                went.end = Err(error);
                return went;
            }
        }
    }
    match item {
        Some(item) => went.end = put_one(drive, (database, key), item, &mut went.along).await,
        None => went.goes_on = true,
    }
    went
}

async fn put_one<D: Drive>(
    drive: &D,
    (database, key): (&Database, DriveKey),
    item: &RemoteItem,
    along: &mut Vec<DeltaItem>,
) -> Result<Recycled, NotSent> {
    crate::step("write down what goes to the trash there").map_err(NotSent::Database)?;
    let in_trash = database.store().begin_trash(key, &item.id);
    let in_trash = in_trash.map_err(no_database)?;
    crate::step("put something into the trash there").map_err(NotSent::Database)?;
    let end = drive
        .recycle(&convert::known(item), &[], &in_trash)
        .await
        .map_err(NotSent::Drive)?;
    see(drive, (database, key), item, &end, along).await?;
    Ok(end)
}

/// Whether nothing of an item is in the trash after `end`: then nobody has to look for it there.
fn is_not_there(end: &Recycled) -> bool {
    matches!(
        end,
        Recycled::HoldsMore | Recycled::Refused(_) | Recycled::WasGone
    )
}

/// What follows from the `end` of a request for the trash whether it was heard at once or is asked for
/// later: what of `item` stays written down, and what went `along`.
async fn see<D: Drive>(
    drive: &D,
    (database, key): (&Database, DriveKey),
    item: &RemoteItem,
    end: &Recycled,
    along: &mut Vec<DeltaItem>,
) -> Result<(), NotSent> {
    if is_not_there(end) {
        let ended = database.store().end_trash(key, &item.id);
        ended.map_err(no_database)?;
    }
    if let Recycled::TookAlong(ids) = end {
        for id in ids {
            // Until all of them are known nothing is recorded, and the same is looked for again.
            if let Answer::Item(item) = drive.ask(id).await.map_err(NotSent::Drive)? {
                along.push(item);
            }
        }
    }
    Ok(())
}

/// What became of something that was about to go to the trash when the program last knew of it.
enum Looked {
    /// It is there, or gone altogether.
    Went(Recycled),
    /// It is not there, but on the drive in this version. Only a new plan puts it there.
    Stayed(Option<String>),
}

/// What became of `item`, which was about to go to the trash when the program last knew of it.
async fn look<D: Drive>(
    drive: &D,
    (database, key): (&Database, DriveKey),
    item: &RemoteItem,
    along: &mut Vec<DeltaItem>,
) -> Result<Looked, NotSent> {
    let in_trash = database.store().begin_trash(key, &item.id);
    let in_trash = in_trash.map_err(no_database)?;
    let end = drive
        .look_in_trash(&convert::known(item), &in_trash)
        .await
        .map_err(NotSent::Drive)?;
    let Some(end) = end else {
        // Before it is not written down any more: without an answer the next cycle looks again.
        let now = drive.ask(&item.id).await.map_err(NotSent::Drive)?;
        let version = match now {
            Answer::Item(DeltaItem::Present(entry)) => entry.etag,
            _ => None,
        };
        let ended = database.store().end_trash(key, &item.id);
        ended.map_err(no_database)?;
        return Ok(Looked::Stayed(version));
    };
    see(drive, (database, key), item, &end, along).await?;
    Ok(Looked::Went(end))
}

async fn record(
    database: &Database,
    key: DriveKey,
    change: OwnChange,
) -> Result<(u64, u64), NotSent> {
    crate::step("record what went to the trash there").map_err(NotSent::Database)?;
    // No page that was asked for before is applied after it.
    let _turn = tokio::time::timeout(FEED_WITHIN, database.feed_turn())
        .await
        .ok();
    let taken = database.store().record_written(key, &[change]);
    let taken = taken.map_err(no_database)?;
    Ok((taken.before, taken.revision))
}

/// What came of looking after what the user took out of the desktop's trash: pages of documents, and what
/// stands for online-only files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CameBack {
    /// Nothing that a plan does not know.
    Nothing,
    /// Something is out of the drive's trash, so both sides are looked at again.
    Something,
    /// Not everything here was looked at, and there is no plan before that.
    Waits,
    /// The drive did not say, and is asked again in a while ([`Worker::wakes`]), before there is a plan.
    Asks,
}

/// What this cycle did for what came back.
#[derive(Debug, Default)]
struct Back {
    /// The folders that are out of the drive's trash.
    out: HashSet<ItemId>,
    /// Those that are not, though they were asked for. No folder is asked for twice in a cycle.
    stay: HashMap<ItemId, Above>,
    /// How many online-only files are out of it.
    files: usize,
    /// Something is out of it.
    is_any: bool,
    /// A plan would do something wrong before all of the sync folder was looked at.
    looks: bool,
    /// When the drive is asked again for something without whose answer a plan would do something wrong.
    until: Option<i64>,
}

/// What stands here for a file whose content is on the drive alone, and which the base does not have.
struct Loose {
    path: RelPath,
    state: FileState,
    mark: OnlineMark,
    id: ItemId,
    /// The drive said that Asya Drive put the item into its trash.
    is_own: bool,
}

/// Whether an item can come out of the drive's trash, by the folders above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Above {
    /// None of them is in the trash, or one is gone for good: what comes of the item then the drive says.
    Open,
    /// One stays in the trash. The drive may put the item somewhere else then, or take it for one that went
    /// with that folder; so it is not asked for it.
    Shut,
    /// The drive did not say whether one comes out.
    NoAnswer,
}

/// What came of taking a folder out of the drive's trash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Folder {
    IsOut,
    Stays,
    /// It is gone for good, and that is recorded.
    IsGone,
}

/// How many cycles in a row wait for a whole look at a page that came back, and how often the drive is asked
/// for one item before a plan is made without its answer. One item that never gets an answer must not keep all
/// others from syncing.
const PATIENCE: u32 = 3;

/// How many online-only files one cycle takes out of the drive's trash, one after the other. Then both sides
/// are looked at again.
pub(crate) const AT_ONCE: usize = 50;

/// The version under which it is told that the drive did not say whether the item `id` comes out of its trash:
/// it is not asked again before its time. The user's word (`is_wanted`) is a request of its own, so it does not
/// wait for the time of another.
fn unheard(id: &ItemId, is_wanted: bool) -> String {
    let whose = if is_wanted { "wanted" } else { "came back" };
    format!("{id} unheard, {whose}")
}

/// Takes the online-only file `id` out of the trash. When the answer is lost the drive is asked once what
/// became of it: only now is it known where the file lies here, which may be somewhere else by its next news.
async fn restore_or_look<D: Drive>(drive: &D, id: &ItemId) -> Result<Restored, DriveError> {
    let end = drive.restore(id).await;
    if matches!(end, Err(DriveError::Failed(_) | DriveError::Offline))
        && let Ok(Answer::Item(DeltaItem::Present(entry))) = drive.ask(id).await
    {
        return Ok(Restored::Done(Box::new(entry)));
    }
    end
}

impl<D: Drive> Worker<D> {
    /// Waits for `work` of the drive; `None` when it failed at this alone.
    pub(crate) fn wait_for<T>(
        &self,
        work: impl Future<Output = Result<T, DriveError>>,
    ) -> Result<Option<T>, Halt> {
        let mut stopping = self.stopping.clone();
        let done = self.runtime.block_on(async {
            tokio::select! {
                done = work => Some(done),
                _ = stopping.wait_for(|stop| *stop) => None,
            }
        });
        match done {
            None => Err(Halt::Stop),
            Some(Ok(done)) => Ok(Some(done)),
            Some(Err(DriveError::Failed(what) | DriveError::NoAccess(what))) => {
                tracing::warn!(what, "the drive did not do or say something");
                Ok(None)
            }
            Some(Err(error)) => Err(Halt::Drive(error)),
        }
    }

    /// Where the drive's tree has the item `id`, which it calls `name`, in `folder`; under its name here, as that is what
    /// the user knows it by.
    pub(crate) fn path_in_tree(
        &self,
        id: &ItemId,
        folder: Option<&ItemId>,
        name: Option<&str>,
    ) -> Result<PathBuf, Halt> {
        let store = self.database.store();
        let tree = store.tree(self.key.0);
        let mut names = vec![store.name_here(self.root, id, name.unwrap_or_default())?];
        let mut met = HashSet::new();
        let mut at = folder.cloned();
        while let Some(id) = at.take()
            && let Some(folder) = tree.item(&id)?
            && folder.kind != Some(ItemKind::Root)
            && met.insert(id)
        {
            names.extend(folder.name);
            at = folder.parent;
        }
        Ok(crate::convert::below(names))
    }

    /// Tells the user of what went to the trash with a folder and cannot come back, and takes it as
    /// belonging there.
    pub(crate) fn went_along(
        &mut self,
        root: &SyncRoot,
        along: Vec<DeltaItem>,
    ) -> Result<(), Halt> {
        let now = self.now();
        let mut changes = Vec::new();
        for item in along {
            // One that is there again needs no word.
            let DeltaItem::Trashed { item: gone, .. } = &item else {
                continue;
            };
            let path = self.path_in_tree(&gone.id, gone.parent.as_ref(), gone.name.as_deref())?;
            let journal = (&mut self.journal, root.record().id);
            let id = gone.id.as_str();
            self.issues
                .happened(journal, Group::TookAlong, id, &path, now)?;
            let seen = self.database.store().tree(self.key.0).item(&gone.id)?;
            changes.push(OwnChange { item, seen });
        }
        if changes.is_empty() {
            return Ok(());
        }
        self.record_there(&changes, &BaseUpdate::default(), None)
    }

    /// Ends what the last cycles left open at the drive's trash: what was put there and nobody heard the
    /// answer of, or the feed told of first, and folders that took something along. Whether the drive
    /// answered everything.
    pub(crate) fn look_into_the_trash(&mut self, root: &SyncRoot) -> Result<bool, Halt> {
        if !self.drive.trashes_each() {
            return Ok(true);
        }
        let mut is_answered = true;
        let asked = self.database.store().tree(self.key.0).asked_trash()?;
        for item in asked {
            let (drive, database) = (Arc::clone(&self.drive), Arc::clone(&self.database));
            let key = self.key.0;
            let mut along = Vec::new();
            let end = self.wait_for(async {
                match look(&*drive, (&database, key), &item, &mut along).await {
                    Err(NotSent::Drive(error)) => Err(error),
                    said => Ok(said),
                }
            })?;
            let end = match end {
                // The next cycle asks again.
                None | Some(Err(NotSent::Drive(_) | NotSent::CalledOff)) => {
                    is_answered = false;
                    continue;
                }
                Some(Err(NotSent::Database(what))) => return Err(Halt::Database(what)),
                Some(Ok(end)) => end,
            };
            let end = match end {
                // It is where it was, and the plan says whether it still has to go. What was there and came out
                // again is asked about anew.
                Looked::Stayed(version) => {
                    let holds = self
                        .shared
                        .desk()
                        .may_still_go(&item.id, version.as_deref());
                    if !holds {
                        self.ask_again(std::slice::from_ref(&item.id));
                    }
                    continue;
                }
                Looked::Went(Recycled::HoldsMore) => continue,
                // It was in the trash and came out again. The feed may have told of the way in already, and
                // only its next news has the item as it is now.
                Looked::Went(Recycled::Refused(_)) => {
                    self.ask_for_news();
                    is_answered = false;
                    continue;
                }
                Looked::Went(end) => end,
            };
            self.went_along(root, along)?;
            self.record_there(&[gone_as(&item, &end)], &BaseUpdate::default(), None)?;
        }
        let along = self.database.store().tree(self.key.0).took_along()?;
        if !along.is_empty() {
            is_answered &= self.take_out(root, along)?;
        }
        Ok(is_answered)
    }

    /// The drive was asked for `item`, and it is gone for good. That is written down at once: the change feed may tell it
    /// later or, after a full listing, never.
    fn is_gone_for_good(&mut self, item: &RemoteItem) -> Result<(), Halt> {
        let change = gone_as(item, &Recycled::WasGone);
        self.record_there(&[change], &BaseUpdate::default(), None)
    }

    /// Takes `folder` out of the trash, the first of this cycle or not; what came of it, or `None` when the drive did not
    /// say.
    fn take_folder_out(&mut self, folder: &ItemId, is_first: bool) -> Result<Option<Folder>, Halt> {
        crate::step("take a folder out of the trash there").map_err(Halt::Database)?;
        let drive = Arc::clone(&self.drive);
        let entry = match self.wait_for(drive.restore(folder))? {
            None => return Ok(None),
            Some(Restored::Not) => return Ok(Some(Folder::Stays)),
            Some(Restored::Gone) => {
                let seen = self.database.store().tree(self.key.0).item(folder)?;
                if let Some(seen) = seen {
                    self.is_gone_for_good(&seen)?;
                }
                return Ok(Some(Folder::IsGone));
            }
            Some(Restored::Done(entry)) => *entry,
        };
        if is_first {
            // The drive tells of the folder, and not of all that came out with it. Nor while it is telling
            // something else: then this is done again.
            let listing = self.database.store().list_in_full(self.key.0);
            listing.map_err(NotNow::from)?;
            self.view.feed_wanted += 1;
        }
        let seen = self.database.store().tree(self.key.0).item(folder)?;
        let change = OwnChange {
            item: DeltaItem::Present(entry),
            seen,
        };
        self.record_there(&[change], &BaseUpdate::default(), None)?;
        Ok(Some(Folder::IsOut))
    }

    /// Takes the folders that took something `along` out of the trash. Whether the drive answered.
    fn take_out(&mut self, root: &SyncRoot, along: Vec<TookAlong>) -> Result<bool, Halt> {
        let mut out: HashSet<ItemId> = HashSet::new();
        let mut is_answered = true;
        'items: for TookAlong { item, folders } in along {
            let path = self.path_in_tree(&item.id, item.parent.as_ref(), item.name.as_deref())?;
            let mut is_out = !folders.is_empty();
            for folder in folders {
                if out.contains(&folder) {
                    continue;
                }
                match self.take_folder_out(&folder, out.is_empty())? {
                    // The next cycle tries again.
                    None => {
                        is_answered = false;
                        continue 'items;
                    }
                    Some(Folder::Stays | Folder::IsGone) => {
                        is_out = false;
                        break;
                    }
                    Some(Folder::IsOut) => out.insert(folder),
                };
            }
            if is_out {
                self.did(Done::Kept, path);
                continue;
            }
            let (now, id) = (self.now(), item.id.as_str());
            let journal = (&mut self.journal, root.record().id);
            self.issues
                .happened(journal, Group::TookAlong, id, &path, now)?;
            crate::step("leave something in the trash there").map_err(Halt::Database)?;
            self.database.store().accept_trash(self.key.0, &[item.id])?;
        }
        Ok(is_answered)
    }

    /// Takes out of the drive's trash what came back here, with the folders above it: documents for their
    /// pages, and files for what stands here for them.
    ///
    /// Before the plan, which would make a new folder on the drive for one that came back here. So there is
    /// none either while something that came back has no answer, for some requests ([`PATIENCE`]).
    pub(crate) fn bring_back(
        &mut self,
        root: &mut SyncRoot,
        found: &Found,
        two_way: bool,
    ) -> Result<CameBack, Halt> {
        // The drive answers again.
        self.nothing_comes_back(false);
        let mut back = Back::default();
        self.bring_documents_back(root, found, two_way, &mut back)?;
        self.bring_online_back(root, found, two_way, &mut back)?;
        self.waited = if back.looks && !back.is_any {
            self.waited.saturating_add(1)
        } else {
            0
        };
        Ok(match (self.waited, back.until) {
            _ if back.is_any => CameBack::Something,
            (1..=PATIENCE, _) => CameBack::Waits,
            (_, Some(at)) => {
                self.wakes = Some(at);
                CameBack::Asks
            }
            _ => CameBack::Nothing,
        })
    }

    /// There is no plan before the drive was asked again about `name`, which this cycle met: a plan would do
    /// something wrong. But not for ever.
    fn hold_the_plan(&self, name: &str, back: &mut Back) {
        if let Some((tries, at)) = self.issues.tried(name)
            && tries <= PATIENCE
        {
            back.until = Some(back.until.map_or(at, |before| before.min(at)));
        }
    }

    /// The pages here whose document is in the drive's trash. One that came back here after Asya Drive had
    /// put its document there brings it back, and so does the user's word (`Engine::restore_documents`):
    /// it is what it was. Of every other, and while the drive does not give the document back, the user is
    /// told.
    fn bring_documents_back(
        &mut self,
        root: &mut SyncRoot,
        found: &Found,
        two_way: bool,
        back: &mut Back,
    ) -> Result<(), Halt> {
        let pages = self.loose_pages(found)?;
        self.review_wanted(&pages, found.is_whole(), two_way);
        for (path, state, id) in pages {
            let gone = {
                let store = self.database.store();
                let tree = store.tree(self.key.0);
                if tree.is_in_trash(&id)? {
                    Some((tree.is_own_trash(&id)?, tree.item(&id)?))
                } else {
                    None
                }
            };
            let Some((is_own, seen)) = gone else {
                // It is there, perhaps since another page of it came back a moment ago, or gone for good.
                self.shared.desk().wanted.remove(&id);
                continue;
            };
            let name = key(None, path.as_path());
            let is_wanted = self.shared.desk().wanted.contains(&id);
            // A copy that was here before the document went says nothing.
            let came_back = is_own && !self.issues.is_copy(&name, id.as_str());
            if !(is_wanted || came_back) || !two_way {
                self.tell_in_trash(&path, &id, (None, None), Retry::Seen);
                continue;
            }
            if !found.is_whole() {
                // Whether it is a page of its own the next look tells.
                back.looks |= came_back;
                self.tell_in_trash(&path, &id, (None, None), Retry::Soon);
                continue;
            }
            let no_answer = unheard(&id, is_wanted);
            if !is_wanted && self.issues.defers(&name, id.as_str(), self.now()) {
                continue;
            }
            if self.issues.defers(&name, &no_answer, self.now()) {
                if came_back {
                    self.hold_the_plan(&name, back);
                }
                continue;
            }
            match self.open_the_way(&id, is_wanted, back)? {
                Above::Open => {}
                Above::Shut => {
                    self.shared.desk().wanted.remove(&id);
                    let again = if came_back { Retry::Later } else { Retry::Seen };
                    let service = self.drive.service();
                    // After the user's word only: with a detail the window doesn't offer to restore it, and
                    // that word also brings out a folder that somebody else put there.
                    let detail = is_wanted
                        .then(|| format!("The folder it was in stays in the trash of {service}."));
                    let version = Some(id.as_str().to_owned());
                    self.tell_in_trash(&path, &id, (detail, version), again);
                    continue;
                }
                Above::NoAnswer => {
                    self.tell_in_trash(&path, &id, (None, Some(no_answer)), Retry::Soon);
                    if came_back {
                        self.hold_the_plan(&name, back);
                    }
                    continue;
                }
            }
            let Some(hash) = self.hash(root, &path, &state)? else {
                self.tell_in_trash(&path, &id, (None, None), Retry::Soon);
                continue;
            };
            self.show_state(State::Syncing);
            crate::step("take a document out of the trash there").map_err(Halt::Database)?;
            let drive = Arc::clone(&self.drive);
            let entry = match self.wait_for(drive.restore(&id))? {
                None => {
                    self.tell_in_trash(&path, &id, (None, Some(no_answer)), Retry::Soon);
                    if came_back {
                        self.hold_the_plan(&name, back);
                    }
                    continue;
                }
                Some(Restored::Gone) => {
                    if let Some(seen) = &seen {
                        self.is_gone_for_good(seen)?;
                    }
                    self.shared.desk().wanted.remove(&id);
                    // The next look finds a page whose document is gone for good, and tells that.
                    back.is_any = true;
                    continue;
                }
                Some(Restored::Not) => {
                    self.shared.desk().wanted.remove(&id);
                    let again = if came_back { Retry::Later } else { Retry::Seen };
                    let version = Some(id.as_str().to_owned());
                    let service = self.drive.service();
                    let detail = format!("{service} did not restore this document.");
                    self.tell_in_trash(&path, &id, (Some(detail), version), again);
                    continue;
                }
                Some(Restored::Done(entry)) => *entry,
            };
            self.shared.desk().wanted.remove(&id);
            self.is_back(root, (entry, seen), (&state, hash), came_back)?;
            back.is_any = true;
        }
        Ok(())
    }

    /// What stands here for a file that the drive has in its trash. When it was Asya Drive that put the file
    /// there, because this went away here, the file comes out again: it is what it was, wherever this lies
    /// now, and the plan does the rest. Of every other, and while the drive does not give the file back, the
    /// user is told.
    ///
    /// None of these is a copy that was here all the time: when a file goes and a copy that has its mark is
    /// here, the planner takes that one for the file, moved, and nothing goes to the trash.
    fn bring_online_back(
        &mut self,
        root: &mut SyncRoot,
        found: &Found,
        two_way: bool,
        back: &mut Back,
    ) -> Result<(), Halt> {
        for one in self.loose_online(found)? {
            let Loose { path, id, .. } = &one;
            let known = self.database.store().tree(self.key.0).item(id)?;
            // Another that stands for it may have brought it back a moment ago.
            let Some(seen) = known.filter(|item| item.state == ItemState::Deleted) else {
                continue;
            };
            let name = key(None, path.as_path());
            if !one.is_own || !two_way {
                self.tell_gone(path, id, (None, None), Retry::Seen);
                continue;
            }
            if back.files == AT_ONCE {
                // The next cycle goes on from here; what is told of the others stays as it is.
                break;
            }
            if self.issues.defers(&name, id.as_str(), self.now()) {
                self.stays_gone(id, true);
                continue;
            }
            // Of the file itself, and of a folder above it: only the folder would be made anew by a plan.
            let (no_answer, no_way) = (unheard(id, false), format!("{id} folder unheard"));
            if self.issues.defers(&name, &no_answer, self.now()) {
                self.stays_gone(id, true);
                continue;
            }
            if self.issues.defers(&name, &no_way, self.now()) {
                self.stays_gone(id, true);
                self.hold_the_plan(&name, back);
                continue;
            }
            self.stays_gone(id, false);
            match self.open_the_way(id, false, back)? {
                Above::Open => {}
                Above::Shut => {
                    let service = self.drive.service();
                    let detail = format!(
                        "It is online only, and the folder it was in stays in the trash of {service}."
                    );
                    let version = Some(id.as_str().to_owned());
                    self.tell_gone(path, id, (Some(detail), version), Retry::Later);
                    continue;
                }
                Above::NoAnswer => {
                    self.tell_gone(path, id, (None, Some(no_way)), Retry::Soon);
                    self.hold_the_plan(&name, back);
                    continue;
                }
            }
            // Only in a folder that the base has can the file be told from a strange one of its name, and
            // follow to where this lies now. A folder that is out has its turn first: the plan brings it
            // here, and the next cycle comes back to this. One that never gets here is not synced.
            if let Some(folder) = &seen.parent
                && self.is_there(folder)?
                && !self.has_folder(folder)?
            {
                self.tell_gone(path, id, (None, None), Retry::Seen);
                continue;
            }
            self.show_state(State::Syncing);
            crate::step("take an online-only file out of the trash there")
                .map_err(Halt::Database)?;
            let drive = Arc::clone(&self.drive);
            match self.wait_for(restore_or_look(&*drive, id))? {
                None => self.tell_gone(path, id, (None, Some(no_answer)), Retry::Soon),
                Some(Restored::Gone) => {
                    self.is_gone_for_good(&seen)?;
                    // From now on it is told as what the drive does not have any more.
                    back.is_any = true;
                }
                Some(Restored::Not) => {
                    let service = self.drive.service();
                    let detail = format!("{service} did not restore this file.");
                    let version = Some(id.as_str().to_owned());
                    self.tell_gone(path, id, (Some(detail), version), Retry::Later);
                }
                Some(Restored::Done(entry)) => {
                    self.is_back_online(root, *entry, seen, &one)?;
                    back.is_any = true;
                    back.files += 1;
                }
            }
        }
        Ok(())
    }

    /// What stands here for files that are gone from the drive, and for which the base has nothing.
    ///
    /// The base may still have one that came back while its folder was on its way to the trash: it was gone
    /// here when the drive was asked. Such a one is still written down as about to be deleted there
    /// ([`Store::removing`](asya_drive_state::Store::removing)). It is forgotten, or the plan would take this
    /// for something that somebody deleted there, and remove it.
    fn loose_online(&mut self, found: &Found) -> Result<Vec<Loose>, Halt> {
        let is_online = |told: &Told| matches!(told, Told::Mark(Marking::OnlineOnly(_)));
        if !self.marked.values().any(is_online) {
            return Ok(Vec::new());
        }
        let going: HashSet<ItemId> = if self.drive.trashes_each() {
            let going = self.database.store().removing(self.root, Side::Remote)?;
            going.into_iter().collect()
        } else {
            HashSet::new()
        };
        let mut loose = Vec::new();
        for (path, state) in found.files() {
            let Some(Told::Mark(Marking::OnlineOnly(mark))) = self.marked.get(&state.identity)
            else {
                continue;
            };
            let mark = mark.clone();
            let Ok(id) = ItemId::new(mark.id.as_str()) else {
                continue;
            };
            let supply = self.supply.as_ref();
            // Nearly all of them end here, and the database is not asked about each.
            if supply.is_some_and(|supply| supply.knows(state.identity.into(), &mark))
                && !going.contains(&id)
            {
                continue;
            }
            let (is_known, is_gone, is_own) = {
                let store = self.database.store();
                let tree = store.tree(self.key.0);
                let item = tree.item(&id)?;
                (
                    store.base_item(self.root, &id)?.is_some(),
                    item.is_some_and(|item| item.state == ItemState::Deleted),
                    self.drive.trashes_each() && tree.is_own_trash(&id)?,
                )
            };
            if !is_gone || is_known && !is_own {
                continue;
            }
            if is_known {
                self.forget(&id)?;
            }
            loose.push(Loose {
                path,
                state,
                mark,
                id,
                is_own,
            });
        }
        Ok(loose)
    }

    /// Whether the drive has the item `id`, as far as its tree says.
    fn is_there(&self, id: &ItemId) -> Result<bool, Halt> {
        let item = self.database.store().tree(self.key.0).item(id)?;
        Ok(item.is_some_and(|item| item.state == ItemState::Present))
    }

    /// Whether `folder` is the top folder, or one the base has.
    fn has_folder(&self, folder: &ItemId) -> Result<bool, Halt> {
        let store = self.database.store();
        let top = store.tree(self.key.0).root()?;
        Ok(top.is_some_and(|top| top.id == *folder)
            || store.base_item(self.root, folder)?.is_some())
    }

    /// Records the file `entry`, which came out of the trash for `one`; the tree had `seen` of it. The base
    /// gets what was synced before it went. So whatever is another now, there or here, is a change like any
    /// other: its version, its name, and where this lies.
    fn is_back_online(
        &mut self,
        root: &mut SyncRoot,
        entry: RemoteEntry,
        seen: RemoteItem,
        one: &Loose,
    ) -> Result<(), Halt> {
        let name = (self.database.store()).name_here(self.root, &entry.id, &entry.name)?;
        let place = match &entry.parent {
            Some(folder) if self.has_folder(folder)? => Some((folder.clone(), name)),
            // The two are strangers then, and nothing is done with this.
            _ => None,
        };
        let update = if place.is_some() {
            let local = convert::kept_file(&one.state);
            BaseUpdate {
                id: Some(entry.id.clone()),
                place,
                facts: Some(BaseFacts {
                    online: Some(one.mark.version.as_str().to_owned()),
                    ..facts_of(&seen, BaseKind::File, local, None)
                }),
                ..BaseUpdate::default()
            }
        } else {
            BaseUpdate::default()
        };
        let change = OwnChange {
            item: DeltaItem::Present(entry),
            seen: Some(seen),
        };
        self.begin(root)?;
        self.record_there(&[change], &update, None)
    }

    /// Whether the drive gives no answers now, so that no program is to wait for what would come out of its trash.
    pub(crate) fn nothing_comes_back(&self, is_so: bool) {
        if let Some(supply) = &self.supply {
            supply.nothing_comes_back(is_so);
        }
    }

    /// Whether programs that open what stands for the item `id` are to wait for it ([`Supply::when_known`]).
    ///
    /// [`Supply::when_known`]: crate::Supply::when_known
    fn stays_gone(&self, id: &ItemId, stays: bool) {
        if let Some(supply) = &self.supply {
            supply.stays_gone(id.as_str(), stays);
        }
    }

    /// Tells that the drive does not have the item `id`, for which `path` stands; with a detail when more is
    /// known. Under a version it is not asked for again before its time ([`Issues::defers`]).
    ///
    /// [`Issues::defers`]: crate::issues::Issues::defers
    fn tell_gone(
        &mut self,
        path: &RelPath,
        id: &ItemId,
        (detail, version): (Option<String>, Option<String>),
        again: Retry,
    ) {
        self.stays_gone(id, true);
        let (name, now) = (key(None, path.as_path()), self.now());
        let service = self.drive.service();
        let detail = detail.unwrap_or_else(|| {
            format!("It is online only, and {service} does not have it any more.")
        });
        self.issues.meet(
            name.clone(),
            Group::OnlineGone,
            path.as_path(),
            Some(detail),
            version,
            again,
            now,
        );
        self.issues.is_about(&name, id.as_str());
    }

    /// The user's word for a document holds while one of the `pages` that no item stands for opens it, and
    /// only where the drive may be changed: later it would come as a surprise.
    fn review_wanted(&self, pages: &[(RelPath, FileState, ItemId)], is_whole: bool, two_way: bool) {
        let mut desk = self.shared.desk();
        if !two_way {
            desk.wanted.clear();
        } else if is_whole && !desk.wanted.is_empty() {
            let here: HashSet<&ItemId> = pages.iter().map(|(_, _, id)| id).collect();
            desk.wanted.retain(|id| here.contains(id));
        }
    }

    /// Records the document `entry`, which came out of the trash; the tree had `seen` of it. Its page is the
    /// file `state` here with this hash, when that `came_back` and is no copy: a copy may have any name, and
    /// the document does not get it.
    fn is_back(
        &mut self,
        root: &mut SyncRoot,
        (entry, seen): (RemoteEntry, Option<RemoteItem>),
        (state, hash): (&FileState, String),
        came_back: bool,
    ) -> Result<(), Halt> {
        // In a folder the base does not have the two are strangers, and the plan brings them together when
        // it has done so with the folders.
        let is_known = match &entry.parent {
            Some(folder) if came_back => self.has_folder(folder)?,
            _ => false,
        };
        let update = if is_known {
            let mut facts = facts_of(
                &convert::listed(&entry),
                BaseKind::File,
                convert::kept_file(state),
                Some(hash.clone()),
            );
            // The page is as it was made; should the document be called otherwise by now, it is
            // made again.
            (facts.size, facts.hash) = (Some(state.size), Some(hash));
            let name = (self.database.store()).name_here(self.root, &entry.id, &entry.name)?;
            BaseUpdate {
                id: Some(entry.id.clone()),
                place: entry.parent.clone().map(|folder| (folder, name)),
                facts: Some(facts),
                ..BaseUpdate::default()
            }
        } else {
            // What the base has of it is of the time before it went.
            BaseUpdate {
                forget: Some(entry.id.clone()),
                ..BaseUpdate::default()
            }
        };
        let change = OwnChange {
            item: DeltaItem::Present(entry),
            seen,
        };
        self.begin(root)?;
        self.record_there(&[change], &update, None)
    }

    /// Tells that the page `path` opens the document `id`, which is in the drive's trash; with a detail
    /// when the drive did not take it out of there when it was asked, which stays true until it does.
    fn tell_in_trash(
        &mut self,
        path: &RelPath,
        id: &ItemId,
        (detail, version): (Option<String>, Option<String>),
        again: Retry,
    ) {
        let (name, now) = (key(None, path.as_path()), self.now());
        let group = Group::LinkInTrash;
        let detail = detail.or_else(|| self.issues.not_restored(&name, id.as_str()));
        self.issues.meet(
            name.clone(),
            group,
            path.as_path(),
            detail,
            version,
            again,
            now,
        );
        self.issues.is_about(&name, id.as_str());
    }

    /// Takes the folders above the item `id` out of the trash, the topmost first, since nothing comes
    /// out of a folder that is in it; those that Asya Drive put there, and when the user asked for the
    /// document (`is_wanted`) the others as well. Where one is to stay, none is taken out.
    fn open_the_way(
        &mut self,
        id: &ItemId,
        is_wanted: bool,
        back: &mut Back,
    ) -> Result<Above, Halt> {
        let mut folders = Vec::new();
        {
            let store = self.database.store();
            let tree = store.tree(self.key.0);
            let mut met = HashSet::new();
            let mut at = tree.item(id)?.and_then(|item| item.parent);
            while let Some(one) = at.take()
                && met.insert(one.clone())
                && let Some(folder) = tree.item(&one)?
            {
                if folder.state != ItemState::Present {
                    if !tree.is_in_trash(&one)? {
                        break;
                    }
                    if !is_wanted && !tree.is_own_trash(&one)? {
                        return Ok(Above::Shut);
                    }
                    folders.push(one);
                }
                at = folder.parent;
            }
        }
        for folder in folders.into_iter().rev() {
            if back.out.contains(&folder) {
                continue;
            }
            if let Some(why) = back.stay.get(&folder) {
                return Ok(*why);
            }
            self.show_state(State::Syncing);
            let why = match self.take_folder_out(&folder, back.out.is_empty())? {
                Some(Folder::IsOut) => {
                    back.is_any = true;
                    back.out.insert(folder);
                    continue;
                }
                // As one of which that was known before: what comes of the item the drive says.
                Some(Folder::IsGone) => {
                    back.is_any = true;
                    continue;
                }
                Some(Folder::Stays) => Above::Shut,
                None => Above::NoAnswer,
            };
            back.stay.insert(folder, why);
            return Ok(why);
        }
        Ok(Above::Open)
    }

    /// Writes down which documents the user is asked about by `plan`, whose page was deleted here, and when each was last
    /// changed: in the journal, as the answer may come after a start. One they have answered for already keeps what they saw
    /// then, and so does one whose question only goes on because not everything could be looked at.
    pub(crate) fn asks_about_documents(&mut self, there: &There, plan: &Plan) -> Result<(), Halt> {
        let asked = plan.reports.iter();
        let asked = asked.filter(|report| report.reason == Reason::LinkDeleted);
        let asked: HashSet<RemoteId> = asked
            .filter_map(|report| report.remote)
            .map(|remote| there.tree.get(remote).id.clone())
            .collect();
        let answered: HashSet<RemoteId> = {
            let desk = self.shared.desk();
            let there = desk
                .decisions
                .iter()
                .filter(|decided| decided.side == asya_drive_sync::Side::Remote);
            there.map(|decided| decided.id.clone()).collect()
        };
        let mut links = self.asked_links.clone();
        links.retain(|id, _| {
            let is_kept = || {
                let key = key(Some(id.as_str()), Path::new(""));
                self.issues.is_met_as(&key, Group::LinkDeleted)
            };
            asked.contains(id) || answered.contains(id) || is_kept()
        });
        for id in asked {
            if !(answered.contains(&id) && links.contains_key(&id)) {
                let changed = self.last_changed(&id)?;
                links.insert(id, changed);
            }
        }
        if links == self.asked_links {
            return Ok(());
        }
        let known = &self.asked_links;
        let changed = links.iter().filter(|(id, at)| known.get(*id) != Some(*at));
        let changed: Vec<_> = changed.map(|(id, at)| (id.as_str(), *at)).collect();
        let over = known.keys().filter(|id| !links.contains_key(*id));
        let over: Vec<_> = over.map(RemoteId::as_str).collect();
        if let Some(root) = self.issues_of {
            crate::step("write down what a document was when it was asked about")
                .map_err(Halt::Database)?;
            self.journal.note_asked_links(root, &changed, &over)?;
        }
        self.asked_links = links;
        Ok(())
    }

    /// The user's word that a document may go to the drive's trash is about what it was when they were asked. One that
    /// somebody has edited since is asked about once more, and so is one of which nobody knows any more what it was then.
    pub(crate) fn only_as_asked(&mut self) -> Result<(), Halt> {
        let may_go: Vec<RemoteId> = {
            let desk = self.shared.desk();
            let may_go = desk.decisions.iter().filter(|decided| {
                (decided.side, decided.choice) == (asya_drive_sync::Side::Remote, Choice::Delete)
            });
            may_go.map(|decided| decided.id.clone()).collect()
        };
        let mut edited = Vec::new();
        for id in may_go {
            let is_as_it_was = match self.asked_links.get(&id) {
                Some(then) => {
                    let now = self.last_changed(&id)?;
                    now.is_none() || *then == now
                }
                // Of a file there is no such question: what is decided about it was asked by a safety stop.
                None => !self.is_document(&id)?,
            };
            if !is_as_it_was && let Ok(id) = ItemId::new(id.as_str()) {
                edited.push(id);
            }
        }
        if !edited.is_empty() {
            tracing::info!(
                count = edited.len(),
                "documents were edited after the user was asked about them, and are asked about again"
            );
            self.ask_again(&edited);
        }
        Ok(())
    }

    /// Whether the item `id` is a document, whose page is all that is here of it.
    fn is_document(&self, id: &RemoteId) -> Result<bool, Halt> {
        let Ok(id) = ItemId::new(id.as_str()) else {
            return Ok(false);
        };
        let item = self.database.store().tree(self.key.0).item(&id)?;
        Ok(item
            .and_then(|item| item.kind)
            .is_some_and(ItemKind::is_page))
    }

    /// When the item `id` was last changed on the drive, as far as its tree says; `None` when it says nothing.
    fn last_changed(&self, id: &RemoteId) -> Result<Option<i64>, Halt> {
        let Ok(id) = ItemId::new(id.as_str()) else {
            return Ok(None);
        };
        let item = self.database.store().tree(self.key.0).item(&id)?;
        Ok(item.and_then(|item| item.modified_ms))
    }

    /// What is deleted there is not to be, for now: an answer of the user's to whether a document goes
    /// was about what it was then.
    pub(crate) fn ask_again(&mut self, ids: &[ItemId]) {
        self.shared.desk().decisions.retain(|decided| {
            decided.side != asya_drive_sync::Side::Remote
                || !ids.iter().any(|id| id.as_str() == decided.id.as_str())
        });
    }
}
