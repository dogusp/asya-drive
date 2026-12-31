//! Conflicts whose two versions are both here: which they are, and keeping one of them (ARCHITECTURE §6,
//! "Conflicts").
//!
//! A pair is written down before the second file gets its name, follows both files wherever they go, and
//! ends once one of them is gone. What the user wants of it holds for the two files as they saw them,
//! which its [generation](Conflict::generation) says: it is compared when they ask, and right before
//! anything is done to a file. Then the file that goes is put into the trash here, and only after that has
//! worked anything goes to the drive, by the ordinary plan.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use asya_drive_local::{
    Error as DiskError, Expected, FileState, Identity, Item, RelPath, SyncRoot,
};
use asya_drive_portable::join_below;
use asya_drive_state::{
    ConflictFile, ConflictKey, ConflictNote, ConflictOrder, ConflictRecord, ConflictStage, Decided,
    DriveKey, ItemId, ItemState, Keep, LocalIdentity, NewConflict, Reader, RemoteItem, RootKey,
    Tree,
};
use sha2::{Digest as _, Sha256};

use crate::{
    convert,
    database::Database,
    drive::Drive,
    issues::{Group, Left, Retry, key},
    online::OnlineWent,
    recover::left_as,
    scan::Found,
    system::{Marking, OnlineMark},
    view::{Done, FolderProblem},
    wait::Wait,
    worker::{Halt, Worker},
};

/// How many pairs are read at a time.
const PAGE: usize = 200;
/// How often the folder is opened while an engine counts its marker on at the same time.
const TRIES: usize = 5;

/// One of the two versions, as it is on this computer now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictVersion {
    /// Where it is, relative to the sync folder.
    pub path: PathBuf,
    /// Its size in bytes.
    pub size: u64,
    /// When it was changed, seconds since 1970.
    pub modified: i64,
}

/// A conflict whose two versions are both here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// Its key: a later conflict has a greater one.
    pub key: ConflictKey,
    /// What both versions are, here and on the drive, in one word: it is another one as soon as anything
    /// of either differs. An answer names the one that was shown ([`keep_version`]).
    pub generation: String,
    /// The drive's version, under the name of the file.
    pub remote: ConflictVersion,
    /// This computer's, under the name of the copy.
    pub local: ConflictVersion,
    /// Whether this computer's version is on the drive too. If it is not, it is in this file only.
    pub uploaded: bool,
    /// When it happened, seconds since 1970.
    pub happened: i64,
    /// The user has marked it as reviewed.
    pub reviewed: bool,
    /// The version the user wants to keep, while that is not done.
    pub under_way: Option<Keep>,
    /// Why what they wanted before was not done.
    pub note: Option<ConflictNote>,
}

/// Some conflicts, the newest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictPage {
    /// Those of this page. There can be fewer than asked for, also none, and more after them.
    pub conflicts: Vec<Conflict>,
    /// What to ask for the next page with; `None` when there is none.
    pub next: Option<ConflictKey>,
}

/// What became of the user's word for one of two versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepAnswer {
    /// It is written down, and the engine does it.
    Accepted,
    /// The two versions are not those the user saw, or there is no such pair any more. Nothing was done.
    Changed,
    /// The root only downloads, so nothing may change on the drive, and this would need it.
    NotOffered,
    /// What the user wanted of it before has begun, and goes on: it is too late for another choice. Nothing
    /// was written.
    UnderWay,
    /// The caller does not want it any more, by its own word right before the writing. Nothing was done.
    TooLate,
}

/// Why conflicts cannot be looked at.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConflictError {
    /// The state database.
    #[error(transparent)]
    State(#[from] asya_drive_state::Error),
    /// The sync folder.
    #[error("the sync folder cannot be used")]
    Folder(FolderProblem),
}

/// Up to `limit` conflicts of the root `key`, the newest first, that are older than `before`. Pairs of
/// which a file is not where it was are left out until the engine has found it again. **This blocks.** It
/// works without an engine too.
///
/// # Errors
///
/// [`ConflictError`].
pub fn conflicts(
    reader: &Reader,
    drive: DriveKey,
    key: RootKey,
    before: Option<ConflictKey>,
    limit: usize,
) -> Result<ConflictPage, ConflictError> {
    let mut page = ConflictPage {
        conflicts: Vec::new(),
        next: before,
    };
    if reader.count_conflicts(key)?.all == 0 {
        page.next = None;
        return Ok(page);
    }
    let (_, root) = open(|| reader.sync_roots(drive), key)?;
    let limit = limit.max(1);
    loop {
        let records = reader.conflicts(key, page.next, PAGE)?;
        let is_last = records.len() < PAGE;
        for record in records {
            if page.conflicts.len() == limit {
                return Ok(page);
            }
            page.next = Some(record.key);
            page.conflicts
                .extend(shown(&root, reader.tree(drive), record)?);
        }
        if is_last {
            page.next = None;
            return Ok(page);
        }
    }
}

/// The conflict `conflict` of the root `key` as it is now, if there is one and both files are there. For
/// the look when a time to undo ends. **This blocks.**
///
/// # Errors
///
/// [`ConflictError`].
pub fn conflict(
    reader: &Reader,
    drive: DriveKey,
    key: RootKey,
    conflict: ConflictKey,
) -> Result<Option<Conflict>, ConflictError> {
    let Some(record) = reader.conflict(key, conflict)? else {
        return Ok(None);
    };
    let (_, root) = open(|| reader.sync_roots(drive), key)?;
    shown(&root, reader.tree(drive), record)
}

/// The user wants `keep` of the pair `conflict`, which they saw as the generation `seen`. The other version goes to
/// the trash, and to the drive's where it is there. It is written down, and done by the engine of the root,
/// also after a restart: tell it with [`Engine::look`](crate::Engine::look). The engine compares once more
/// before it does anything, and what then differs is left as it is, with a [`Conflict::note`].
///
/// **This blocks**, and a disk can hang while the two files are looked at; the database is free for
/// everybody else then. `may_write` is asked once, right before the writing, and only when all is as the user
/// saw it; from a yes on the answer comes soon. The database is held while it is asked, so it must not use
/// that, nor wait for anything.
///
/// # Errors
///
/// [`ConflictError`]; nothing is written down then.
pub fn keep_version(
    database: &Database,
    (drive, key): (DriveKey, RootKey),
    conflict: ConflictKey,
    seen: &str,
    keep: Keep,
    may_write: impl FnOnce() -> bool,
) -> Result<KeepAnswer, ConflictError> {
    let reader = database.store().reader()?;
    let Some(record) = reader.conflict(key, conflict)? else {
        return Ok(KeepAnswer::Changed);
    };
    if record.has_begun() {
        return Ok(KeepAnswer::UnderWay);
    }
    let (bound, root) = open(|| reader.sync_roots(drive), key)?;
    if !is_offered(&record, keep, bound.two_way) {
        return Ok(KeepAnswer::NotOffered);
    }
    // Where a test lets the disk hang.
    #[cfg(test)]
    let _ = crate::step("look at both versions");
    let files = (see(&root, &record.original), see(&root, &record.copy));
    // The engine may have begun during the look, and then it is its doing that something is another.
    let is_other = || -> Result<KeepAnswer, ConflictError> {
        let now = reader.conflict(key, conflict)?;
        Ok(if now.is_some_and(|now| now.has_begun()) {
            KeepAnswer::UnderWay
        } else {
            KeepAnswer::Changed
        })
    };
    let (Some((_, original)), Some((_, copy))) = files else {
        return is_other();
    };
    let files = (&original, &copy);
    if generation(reader.tree(drive), &record, files)?.as_deref() != Some(seen) {
        return is_other();
    }
    #[cfg(test)]
    let _ = crate::step("looked at both versions");
    let mut store = database.store();
    if !may_write() {
        return Ok(KeepAnswer::TooLate);
    }
    // The engine and the change feed went on during the look.
    let decided =
        store.order_conflict_if((drive, key), conflict, (keep, seen), |root, now, tree| {
            let is_same_root = root.local_path == bound.local_path
                && root.identity == bound.identity
                && root.mark.id == bound.mark.id
                && root.remote_folder == bound.remote_folder;
            let is_same_pair = now.original.identity == record.original.identity
                && now.copy.identity == record.copy.identity;
            Ok(is_same_root
                && is_same_pair
                && is_offered(now, keep, root.two_way)
                && generation(tree, now, files)?.as_deref() == Some(seen))
        })?;
    Ok(match decided {
        Decided::Done => KeepAnswer::Accepted,
        Decided::UnderWay => KeepAnswer::UnderWay,
        Decided::NotThere => KeepAnswer::Changed,
    })
}

/// Whether `keep` can be done: what is on the drive changes only when changes go there.
fn is_offered(record: &ConflictRecord, keep: Keep, two_way: bool) -> bool {
    two_way || keep == Keep::Drive && record.twin.is_none()
}

/// The root `key` in the database, and its folder.
pub(crate) fn open(
    roots: impl Fn() -> Result<Vec<asya_drive_state::SyncRoot>, asya_drive_state::Error>,
    key: RootKey,
) -> Result<(asya_drive_state::SyncRoot, SyncRoot), ConflictError> {
    let mut tries = 0;
    loop {
        let bound = roots()?
            .into_iter()
            .find(|root| root.key == key)
            .ok_or(asya_drive_state::Error::UnknownRoot)?;
        match SyncRoot::open(&bound.local_path, convert::root_record(&bound)) {
            // Each file is compared with the one that is on record, so another cloud's is never taken for one of a pair.
            Ok(root) => return Ok((bound, root.with_online_only())),
            // An engine may have counted on since the database was read.
            Err(asya_drive_local::RootProblem::Newer) if tries < TRIES => tries += 1,
            Err(problem) => return Err(ConflictError::Folder(problem.into())),
        }
    }
}

/// The file of a pair, where it is said to be and as itself.
fn see(root: &SyncRoot, file: &ConflictFile) -> Option<(RelPath, FileState)> {
    let path = convert::rel_path(&file.path)?;
    match root.look(&path) {
        Ok(Some(Item::File(state))) if convert::kept_identity(state.identity) == file.identity => {
            Some((path, state))
        }
        _ => None,
    }
}

/// What there is to show of `record`; `None` when a side of it is not there.
fn shown(
    root: &SyncRoot,
    tree: Tree<'_>,
    record: ConflictRecord,
) -> Result<Option<Conflict>, ConflictError> {
    let files = (see(root, &record.original), see(root, &record.copy));
    let (Some((_, original)), Some((_, copy))) = files else {
        return Ok(None);
    };
    let Some(generation) = generation(tree, &record, (&original, &copy))? else {
        return Ok(None);
    };
    let version = |file: ConflictFile, state: &FileState| ConflictVersion {
        path: file.path,
        size: state.size,
        modified: state.mtime.sec(),
    };
    Ok(Some(Conflict {
        key: record.key,
        generation,
        remote: version(record.original, &original),
        local: version(record.copy, &copy),
        uploaded: record.twin.is_some(),
        happened: record.happened,
        reviewed: record.reviewed,
        under_way: record.order.map(|order| order.keep),
        note: record.note,
    }))
}

/// Both versions of `record` in one word; `None` when the drive does not have the item, or the uploaded
/// copy, any more.
///
/// Of a file here it has the identity, the size and the time. Of an item there it has the version of the
/// content (`cTag`, at Google the revision), its hash, size and time, the name and the folder. The `eTag`,
/// at Google the counter of changes, moves with things nobody was shown, such as a share, and by itself:
/// it stands in only where nothing else tells one content from another. A copy that is not uploaded is
/// another one than the same copy once it is: the user's word for a file that is nowhere else covers just
/// that.
fn generation(
    tree: Tree<'_>,
    record: &ConflictRecord,
    (original, copy): (&FileState, &FileState),
) -> Result<Option<String>, asya_drive_state::Error> {
    let mut items = Vec::with_capacity(2);
    for id in std::iter::once(&record.item).chain(&record.twin) {
        let item = tree.item(id)?;
        let Some(item) = item.filter(|item| item.state == ItemState::Present) else {
            return Ok(None);
        };
        items.push(item);
    }
    Ok(Some(word_of(record.key, &items, (original, copy))))
}

/// The conflict `key` of `items`, the drive's version and the uploaded copy if there is one, and the two
/// files here.
fn word_of(
    key: ConflictKey,
    items: &[RemoteItem],
    (original, copy): (&FileState, &FileState),
) -> String {
    let mut word = Word(Sha256::new());
    word.number(key.get());
    for item in items {
        word.item(item);
    }
    word.text(None);
    word.file(original);
    word.file(copy);
    word.end()
}

/// Several values in one, so that no two lists of values give the same.
struct Word(Sha256);

impl Word {
    fn number(&mut self, number: i64) {
        self.0.update([1]);
        self.0.update(number.to_be_bytes());
    }

    fn size(&mut self, size: u64) {
        self.0.update([2]);
        self.0.update(size.to_be_bytes());
    }

    fn text(&mut self, text: Option<&str>) {
        match text {
            None => self.0.update([0]),
            Some(text) => {
                self.0.update([3]);
                self.0.update((text.len() as u64).to_be_bytes());
                self.0.update(text.as_bytes());
            }
        }
    }

    fn item(&mut self, item: &RemoteItem) {
        // An id is the same in any letter case.
        self.text(Some(&item.id.as_str().to_ascii_lowercase()));
        let parent = item.parent.as_ref();
        let parent = parent.map(|parent| parent.as_str().to_ascii_lowercase());
        let has_content = item.ctag.is_some() || item.hash.is_some();
        let etag = item.etag.as_ref().filter(|_| !has_content);
        let texts = [
            parent.as_ref(),
            item.name.as_ref(),
            etag,
            item.ctag.as_ref(),
            item.hash.as_ref(),
        ];
        for text in texts {
            self.text(text.map(String::as_str));
        }
        match item.size {
            Some(size) => self.size(size),
            None => self.text(None),
        }
        match item.modified_ms {
            Some(modified) => self.number(modified),
            None => self.text(None),
        }
    }

    fn file(&mut self, file: &FileState) {
        let kept = convert::kept_file(file);
        self.size(kept.identity.fs_id);
        self.size(kept.identity.inode);
        match kept.identity.birth {
            Some(birth) => {
                self.number(birth.sec);
                self.number(i64::from(birth.nsec));
            }
            None => self.text(None),
        }
        self.size(kept.size);
        self.number(kept.mtime.sec);
        self.number(i64::from(kept.mtime.nsec));
    }

    fn end(self) -> String {
        use std::fmt::Write as _;
        let mut word = String::with_capacity(64);
        for byte in self.0.finalize().as_slice() {
            // Writing to a string cannot fail.
            let _ = write!(word, "{byte:02x}");
        }
        word
    }
}

/// What became of a file that was to go to the trash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Went {
    /// It is not here any more.
    Away,
    /// It is where it was.
    Refused,
    /// It is where it was, and a program has it open.
    InUse,
    /// Something else is, or nobody knows.
    Changed,
}

/// Where the files of the scan are.
struct Places {
    of: HashMap<LocalIdentity, Vec<PathBuf>>,
    at: HashMap<PathBuf, LocalIdentity>,
}

impl Places {
    fn of(found: &Found) -> Self {
        let mut places = Self {
            of: HashMap::new(),
            at: HashMap::new(),
        };
        for (path, state) in found.files() {
            let (path, identity) = (
                path.as_path().to_owned(),
                convert::kept_identity(state.identity),
            );
            places.of.entry(identity).or_default().push(path.clone());
            places.at.insert(path, identity);
        }
        places
    }
}

impl<D: Drive> Worker<D> {
    /// All pairs of the root, the newest first.
    fn pairs(&self) -> Result<Vec<ConflictRecord>, Halt> {
        Ok(self
            .database
            .store()
            .conflicts(self.root, None, usize::MAX)?)
    }

    /// Writes down that the file `previous`, which had the place `path` until now, is about to be kept
    /// beside the drive's version of `item`, as `copy`. Before it gets that name: after a crash nobody could
    /// say any more that the two belong together. `new` is the drive's version, which the user may have moved
    /// away from `path` after a crash.
    pub(crate) fn note_conflict(
        &self,
        root: &SyncRoot,
        (item, new): (&str, Option<Identity>),
        (path, copy): (&RelPath, &RelPath),
        previous: &Item,
    ) -> Result<(), Halt> {
        let (Item::File(previous), Ok(item)) = (previous, ItemId::new(item)) else {
            return Ok(());
        };
        let original = match (root.look(path), new) {
            (Ok(Some(Item::File(original))), _) => original.identity,
            // The scan finds it where it is now. When it is gone there is no pair, and this one is ended.
            (Ok(None), Some(new)) => new,
            _ => return Ok(()),
        };
        let listed = self.database.store().tree(self.key.0).item(&item)?;
        let is_page = listed
            .is_some_and(|listed| listed.kind.is_some_and(asya_drive_state::ItemKind::is_page));
        // What the user made of a page is no version of the document, and the page of another document none of a file.
        let is_of_another = self
            .pages
            .get(&previous.identity)
            .is_some_and(|(then, page)| page.is_some() && previous.is_untouched(then));
        if is_page || is_of_another {
            return Ok(());
        }
        let file = |path: &RelPath, identity| ConflictFile {
            path: path.as_path().to_owned(),
            identity: convert::kept_identity(identity),
        };
        crate::step("write down a conflict").map_err(Halt::Database)?;
        let conflict = NewConflict {
            item,
            original: file(path, original),
            copy: file(copy, previous.identity),
            happened: self.now(),
        };
        self.database
            .store()
            .record_conflict(self.root, &conflict)?;
        Ok(())
    }

    /// Does what the user wants of pairs, as far as it is done here. Before anything is looked for: what a
    /// crash cut short is finished before a plan could take it for the user's doing.
    pub(crate) fn resolve(
        &mut self,
        root: &mut SyncRoot,
        bound: &asya_drive_state::SyncRoot,
    ) -> Result<(), Halt> {
        self.kept_here.clear();
        // Both sides are merged again first.
        if self.goes_both_ways() != bound.two_way {
            return Ok(());
        }
        // The base is of another folder: binding it anew ends what was wanted there, and the user is told.
        if convert::kept_identity(root.record().identity) != bound.identity {
            return Ok(());
        }
        for record in self.pairs()? {
            let Some(order) = &record.order else {
                continue;
            };
            let (keep, stage, word) = (order.keep, order.stage, order.word());
            if stage == ConflictStage::Here {
                continue;
            }
            if self.is_stopping() {
                return Err(Halt::Stop);
            }
            let result = if is_offered(&record, keep, bound.two_way) {
                self.resolve_one(root, &record, keep)?
            } else {
                Resolved::Not(ConflictNote::Changed)
            };
            match result {
                Resolved::Here => {
                    crate::step("write down that a version was kept").map_err(Halt::Database)?;
                    self.database
                        .store()
                        .conflict_is_here(self.root, record.key)?;
                    // The base has the files of the two exchanged.
                    let ids = std::iter::once(&record.item).chain(&record.twin);
                    self.supply_learns(&self.database.store(), ids);
                    if record.twin.is_none() {
                        self.is_kept(&record, keep)?;
                    }
                }
                Resolved::Not(note) => {
                    crate::step("give up keeping a version").map_err(Halt::Database)?;
                    self.database
                        .store()
                        .give_up_conflict(self.root, record.key, word, note)?;
                }
                Resolved::Waits => {}
            }
        }
        Ok(())
    }

    /// The pair is over, as the user wanted it.
    fn is_kept(&mut self, record: &ConflictRecord, keep: Keep) -> Result<(), Halt> {
        self.end(record)?;
        self.did(Done::VersionKept(keep), record.original.path.clone());
        Ok(())
    }

    /// The pair is over. Not when the user wants something else of it since it was read: then it is looked
    /// at once more, for they saw both files.
    fn end(&self, record: &ConflictRecord) -> Result<bool, Halt> {
        crate::step("end a conflict").map_err(Halt::Database)?;
        let word = record.order.as_ref().map(ConflictOrder::word);
        Ok(self
            .database
            .store()
            .end_conflict(self.root, record.key, word)?)
    }

    /// What the user wants of `record` is not done. Not when they want something else since it was read.
    fn give_up(&self, record: &ConflictRecord) -> Result<(), Halt> {
        crate::step("give up keeping a version").map_err(Halt::Database)?;
        if let Some(order) = &record.order {
            self.database.store().give_up_conflict(
                self.root,
                record.key,
                order.word(),
                ConflictNote::Changed,
            )?;
        }
        Ok(())
    }

    fn resolve_one(
        &mut self,
        root: &mut SyncRoot,
        record: &ConflictRecord,
        keep: Keep,
    ) -> Result<Resolved, Halt> {
        let (Some(original), Some(copy)) = (
            convert::rel_path(&record.original.path),
            convert::rel_path(&record.copy.path),
        ) else {
            return Ok(Resolved::Not(ConflictNote::Changed));
        };
        let is_begun = record
            .order
            .as_ref()
            .is_some_and(|order| order.stage == ConflictStage::Begun);
        if is_begun {
            // It changes the folder, or did.
            self.look_at_everything();
            self.begin(root)?;
            match keep {
                // It went to the trash, or the user took it away: either is what they want.
                Keep::Drive if matches!(root.look(&copy), Ok(None)) => return Ok(Resolved::Here),
                Keep::Drive => {}
                Keep::Here if see(root, &record.original).is_some() => {}
                Keep::Here => return self.give_place(root, record, (&original, &copy)),
            }
        }
        let files = (see(root, &record.original), see(root, &record.copy));
        let (Some((_, original_file)), Some((_, copy_file))) = files else {
            // After a move the next look finds them; what is begun is not left open.
            return Ok(if is_begun {
                Resolved::Not(ConflictNote::Changed)
            } else {
                Resolved::Waits
            });
        };
        let now = generation(
            self.database.store().tree(self.key.0),
            record,
            (&original_file, &copy_file),
        )?;
        if now.is_none() || now != record.order.as_ref().map(|order| order.generation.clone()) {
            return Ok(Resolved::Not(ConflictNote::Changed));
        }
        if self.has_unheard(record)? {
            // It may have made what the user did not see: the drive is asked in this cycle.
            return Ok(Resolved::Waits);
        }
        if self.is_behind(record)? {
            // The drive's newer version comes first, and then this is not what the user saw.
            return Ok(if is_begun || self.has_lost_twin(record)? {
                Resolved::Not(ConflictNote::Changed)
            } else {
                Resolved::Waits
            });
        }
        let ids = [Some(&record.item), record.twin.as_ref()];
        let files = [(&original, &original_file), (&copy, &copy_file)];
        let (goes, state) = files[usize::from(keep == Keep::Drive)];
        let stays = files[usize::from(keep == Keep::Here)];
        let mark_of = |(path, state)| match &self.system {
            Some(system) => system.mark(root, path, state),
            None => Ok(Marking::No),
        };
        let online = match (mark_of((goes, state)), mark_of(stays)) {
            // As with a version that cannot be read: it is told, and wanted anew if it still is.
            (Err(_) | Ok(Marking::Unknown), _) | (_, Err(_)) => {
                return Ok(Resolved::Not(ConflictNote::Changed));
            }
            // A kept version that is not here can't take the other's place on the drive.
            (_, Ok(kept)) if keep == Keep::Here && kept != Marking::No => {
                return Ok(Resolved::Not(ConflictNote::Changed));
            }
            (Ok(Marking::No), _) => None,
            (Ok(Marking::OnlineOnly(mark)), _) => Some(mark),
        };
        let mut open = None;
        for (id, (path, state)) in ids.into_iter().zip(files) {
            let Some(id) = id else { continue };
            match self.is_secretly_other(root, id, path, state)? {
                Some(false) => {}
                Some(true) => return Ok(Resolved::Not(ConflictNote::Changed)),
                None => open = Some(path),
            }
        }
        self.look_at_everything();
        self.begin(root)?;
        if !self.is_begun_now(record)? {
            // The user changed or withdrew it during the look: the next try is for what they want now.
            return Ok(Resolved::Waits);
        }
        if let Some(path) = open {
            // It has begun, so it waits for as long as the program takes, and is then looked at again.
            self.is_in_use(path);
            return Ok(Resolved::Waits);
        }
        let went = match &online {
            // In the trash there would be an empty file: this version is on the drive alone.
            Some(mark) => self.take_online(root, goes, state, mark)?,
            None => self.take_away(root, goes, state)?,
        };
        match (went, keep) {
            (Went::Refused, _) => Ok(Resolved::Not(ConflictNote::TrashRefused)),
            (Went::InUse, _) => {
                self.is_in_use(goes);
                Ok(Resolved::Waits)
            }
            (Went::Away, Keep::Drive) => Ok(Resolved::Here),
            (Went::Changed, Keep::Drive) => Ok(Resolved::Not(ConflictNote::Changed)),
            (Went::Away | Went::Changed, Keep::Here) => {
                self.give_place(root, record, (&original, &copy))
            }
        }
    }

    /// Tells that a program has the version at `path` open: it is tried again.
    fn is_in_use(&mut self, path: &RelPath) {
        let (now, path) = (self.now(), path.as_path());
        self.issues.meet(
            key(None, path),
            Group::InUse,
            path,
            None,
            None,
            Retry::Soon,
            now,
        );
    }

    /// Writes down that what the user wants of `record` begins; whether they still want just that.
    fn is_begun_now(&self, record: &ConflictRecord) -> Result<bool, Halt> {
        crate::step("begin to keep a version").map_err(Halt::Database)?;
        let Some((keep, seen)) = record.order.as_ref().map(ConflictOrder::word) else {
            return Ok(false);
        };
        let mut store = self.database.store();
        Ok(store.begin_conflict(self.root, record.key, keep, seen)?)
    }

    /// Whether the base has forgotten the uploaded copy: it comes again as something new.
    fn has_lost_twin(&self, record: &ConflictRecord) -> Result<bool, Halt> {
        let Some(twin) = &record.twin else {
            return Ok(false);
        };
        let base = self.database.store().base_item(self.root, twin)?;
        Ok(base.is_none())
    }

    /// Whether the drive has something newer of the pair than what is here.
    fn is_behind(&self, record: &ConflictRecord) -> Result<bool, Halt> {
        let store = self.database.store();
        for id in std::iter::once(&record.item).chain(&record.twin) {
            let base = store.base_item(self.root, id)?;
            let item = store.tree(self.key.0).item(id)?;
            let (Some(base), Some(item)) = (base, item) else {
                return Ok(true);
            };
            let name = (item.name.as_deref())
                .map(|name| store.name_here(self.root, id, name))
                .transpose()?;
            if convert::is_other_content(&base, &item)
                || item.parent.as_ref() != Some(&base.parent)
                || name.as_ref() != Some(&base.name)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the file `state` looks like the one that was synced as `id`, and is not: a program can change
    /// a file and leave its time as it was. The user was not shown that. `None` while a program has it open and
    /// it cannot be told, as on Windows.
    fn is_secretly_other(
        &mut self,
        root: &SyncRoot,
        id: &ItemId,
        path: &RelPath,
        state: &FileState,
    ) -> Result<Option<bool>, Halt> {
        let base = self.database.store().base_item(self.root, id)?;
        let Some(synced) = base
            .filter(|base| base.local == convert::kept_file(state))
            .and_then(|base| base.local_hash)
        else {
            return Ok(Some(false));
        };
        Ok(match self.try_hash(root, path, state)? {
            Ok(hash) => Some(hash != synced),
            Err(DiskError::InUse) => None,
            Err(_) => Some(true),
        })
    }

    /// Takes the online-only file `state` at `path` away.
    fn take_online(
        &mut self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
        mark: &OnlineMark,
    ) -> Result<Went, Halt> {
        let Some(system) = self.system.clone() else {
            return Ok(Went::Refused);
        };
        // The base keeps the item: the other version is to be its next one, or it is deleted there.
        let went = self.take_online_away(&*system, root, (path, state, mark), &[])?;
        Ok(match went {
            OnlineWent::Away => Went::Away,
            OnlineWent::Changed => Went::Changed,
            OnlineWent::InUse => Went::InUse,
            OnlineWent::Refused(error) => {
                tracing::info!(%error, "a version that was not to be kept stays");
                Went::Refused
            }
        })
    }

    /// Puts the file `state` at `path` into the trash.
    fn take_away(
        &mut self,
        root: &SyncRoot,
        path: &RelPath,
        state: &FileState,
    ) -> Result<Went, Halt> {
        let notice = self.leaves(root, path.as_path(), path, state.identity)?;
        let trash = self.settings.trash.clone();
        let (went, end) = match root.trash_file(&trash, path, state) {
            Ok(trashed) => {
                self.note_trashed(&trashed)?;
                (Went::Away, left_as(&trashed))
            }
            Err(DiskError::Io { .. }) => match root.look(path) {
                Ok(None) => (Went::Away, Left::Unseen),
                Ok(Some(there)) if there.identity() == state.identity => {
                    (Went::Refused, Left::Well)
                }
                _ => (Went::Changed, Left::Unseen),
            },
            Err(DiskError::Stopped) => {
                self.left(root, &notice, Left::Well)?;
                return Err(Halt::Stop);
            }
            Err(DiskError::Changed(_) | DiskError::NotFound) => (Went::Changed, Left::Well),
            Err(DiskError::InUse) => (Went::InUse, Left::Well),
            Err(error) => {
                tracing::info!(%error, "a version that was not to be kept stays");
                (Went::Refused, Left::Well)
            }
        };
        self.left(root, &notice, end)?;
        Ok(went)
    }

    /// Gives the copy the original's place, once the original is in the trash. When that cannot be, the
    /// base forgets the original: it comes again from the drive, and is not taken for deleted.
    fn give_place(
        &mut self,
        root: &SyncRoot,
        record: &ConflictRecord,
        (original, copy): (&RelPath, &RelPath),
    ) -> Result<Resolved, Halt> {
        let has_place = |root: &SyncRoot| {
            let there = root.look(original).ok().flatten();
            there.is_some_and(|there| {
                convert::kept_identity(there.identity()) == record.copy.identity
            })
        };
        if has_place(root) {
            return Ok(Resolved::Here);
        }
        if let (Some((_, state)), Some((folder, name))) =
            (see(root, &record.copy), original.split())
        {
            match root.rename(copy, &Expected::File(state), &folder, &name) {
                Ok(_) => return Ok(Resolved::Here),
                Err(error) => {
                    tracing::warn!(%error, "a version that is to be kept did not get its name");
                    if has_place(root) {
                        return Ok(Resolved::Here);
                    }
                }
            }
        }
        if see(root, &record.original).is_none() {
            self.forget(&record.item)?;
        }
        Ok(Resolved::Not(ConflictNote::Changed))
    }

    /// Finds the files of the pairs again in what the whole folder holds, ends the pairs of which one is
    /// gone, and those that were resolved. Whether something the user wants can be done only now, from the
    /// beginning.
    pub(crate) fn follow_conflicts(
        &mut self,
        root: &SyncRoot,
        found: &Found,
    ) -> Result<bool, Halt> {
        let pairs = self.pairs()?;
        let orders = std::mem::take(&mut self.orders);
        if pairs.is_empty() {
            return Ok(false);
        }
        let mut is_again = false;
        let places = found.is_whole().then(|| Places::of(found));
        // The newest come first. An older one of the same copy was resolved, and then the item changed there
        // before the kept version was on the drive.
        let mut copies = HashSet::new();
        for record in &pairs {
            let is_superseded = !copies.insert((record.item.clone(), record.copy.identity));
            let order = record.order.as_ref();
            let is_here = order.is_some_and(|order| order.stage == ConflictStage::Here);
            if let Some(order) = order.filter(|_| is_here) {
                match self.deletion(root, record, order.keep, places.as_ref())? {
                    // Also while changes only come from the drive: it goes when they go both ways again.
                    Deletion::Open => self.kept_here.push(record.clone()),
                    Deletion::Over => {}
                    Deletion::GivenUp => is_again = true,
                }
                continue;
            }
            if order.is_some_and(|order| order.stage == ConflictStage::Begun) {
                continue;
            }
            if is_superseded {
                is_again |= !self.end(record)?;
                continue;
            }
            if order.is_some() {
                let waited = orders.get(&record.key).copied();
                if self.order_waits(record, waited)? {
                    is_again = true;
                }
            }
            let Some(places) = &places else {
                continue;
            };
            let original =
                self.find(places, (&record.original, &record.copy), Some(&record.item))?;
            let copy = self.find(
                places,
                (&record.copy, &record.original),
                record.twin.as_ref(),
            )?;
            match (original, copy) {
                (Some(original), Some(copy)) => {
                    if original != record.original || copy != record.copy {
                        crate::step("follow a conflict").map_err(Halt::Database)?;
                        self.database
                            .store()
                            .follow_conflict(self.root, record.key, &original, &copy)?;
                        // What the user wants of it can be done now.
                        is_again |= order.is_some();
                    }
                }
                _ if root.is_unfinished() => {}
                _ => is_again |= !self.end(record)?,
            }
        }
        Ok(is_again)
    }

    /// Counts how long what the user wants of the pair `record` has waited, `waited` cycles before this one,
    /// and gives it up after some. Whether it can be tried again at once: the drive has just said what became
    /// of an upload.
    fn order_waits(&mut self, record: &ConflictRecord, waited: Option<Wait>) -> Result<bool, Halt> {
        if self.has_unheard(record)? {
            self.orders.insert(record.key, Wait::default());
            return Ok(false);
        }
        if waited.is_some_and(Wait::is_over) {
            self.give_up(record)?;
            return Ok(false);
        }
        let began = waited.filter(|waited| waited.has_begun());
        let mut wait = began.unwrap_or_else(|| Wait::begun(self.now()));
        if began.is_some() && self.has_heard {
            wait.count(self.now());
        }
        self.orders.insert(record.key, wait);
        Ok(began.is_none())
    }

    /// Whether the kept file of `record` met a change of the item there before the drive had it, and is one
    /// of two versions again.
    fn is_superseded(&self, record: &ConflictRecord) -> Result<bool, Halt> {
        Ok(self.pairs()?.iter().any(|other| {
            other.key > record.key
                && other.item == record.item
                && other.copy.identity == record.copy.identity
        }))
    }

    /// Whether the uploaded copy of a pair that is resolved here has still to go from the drive. When it is
    /// gone the pair is over; when it came back, because somebody changed it there, both files stay.
    fn deletion(
        &mut self,
        root: &SyncRoot,
        record: &ConflictRecord,
        keep: Keep,
        places: Option<&Places>,
    ) -> Result<Deletion, Halt> {
        let twin = match &record.twin {
            Some(twin) => self.database.store().base_item(self.root, twin)?,
            None => None,
        };
        let Some(twin) = twin else {
            if self.is_superseded(record)? {
                // Its version was not kept in the end: the newer conflict says what is here.
                self.end(record)?;
            } else {
                self.is_kept(record, keep)?;
            }
            return Ok(Deletion::Over);
        };
        let Some(places) = places else {
            return Ok(Deletion::Open);
        };
        let is_back = places.of.contains_key(&twin.local.identity);
        // The kept version is gone before the drive had it: then the one there is all there is.
        let is_lost = keep == Keep::Here
            && !places.of.contains_key(&record.copy.identity)
            && !places.at.contains_key(&record.original.path)
            && !root.is_unfinished()
            && !self.has_kept_version(root, record, false)?;
        if is_lost {
            self.forget(&twin.id)?;
        } else if let Some(copy) = places
            .of
            .get(&twin.local.identity)
            .and_then(|paths| paths.first())
        {
            // The pair is the kept version and what came back from now on.
            let copy = ConflictFile {
                path: copy.clone(),
                identity: twin.local.identity,
            };
            let original = self.find(places, (&record.original, &copy), Some(&record.item))?;
            if let Some(original) = original {
                crate::step("follow a conflict").map_err(Halt::Database)?;
                self.database
                    .store()
                    .follow_conflict(self.root, record.key, &original, &copy)?;
            }
        }
        if is_back || is_lost {
            self.give_up(record)?;
            return Ok(Deletion::GivenUp);
        }
        Ok(Deletion::Open)
    }

    /// Whether the drive has the version of this computer that was kept, as it is here now. Until then the
    /// uploaded copy is not deleted there. `is_here` says that the kept file itself is still here, at
    /// whatever place.
    fn has_kept_version(
        &self,
        root: &SyncRoot,
        record: &ConflictRecord,
        is_here: bool,
    ) -> Result<bool, Halt> {
        let is_superseded = self.is_superseded(record)?;
        let store = self.database.store();
        let is_other = |id: &ItemId| record.twin.as_ref() != Some(id);
        for item in store.base_by_identity(self.root, &record.copy.identity)? {
            if !is_other(&item.id) {
                continue;
            }
            // An item may have been given the file before any upload (`Store::conflict_is_here`), also
            // another one than the original: only the content of the copy, or the file just as it is here,
            // says that the drive has it.
            let twin = match &record.twin {
                Some(twin) => store.base_item(self.root, twin)?,
                None => None,
            };
            let is_same = twin.is_some_and(|twin| {
                item.local_hash.is_some()
                    && (&item.local_hash, item.local.size) == (&twin.local_hash, twin.local.size)
            });
            if is_same {
                return Ok(true);
            }
            let mut path = PathBuf::from(&item.name);
            let mut above = store.base_item(self.root, &item.parent)?;
            while let Some(folder) = above {
                path = join_below(Path::new(&folder.name), path.as_os_str());
                above = store.base_item(self.root, &folder.parent)?;
            }
            if let Some(path) = convert::rel_path(&path)
                && let Ok(Some(Item::File(state))) = root.look(&path)
                && item.local == convert::kept_file(&state)
            {
                return Ok(true);
            }
        }
        if is_superseded || is_here {
            // What is at the original's place is the drive's version, or this very file, not synced yet.
            return Ok(false);
        }
        // A program may have saved it anew since.
        let Some(path) = convert::rel_path(&record.original.path) else {
            return Ok(false);
        };
        let Ok(Some(Item::File(state))) = root.look(&path) else {
            return Ok(false);
        };
        let now = convert::kept_file(&state);
        let synced = store.base_by_identity(self.root, &now.identity)?;
        Ok(synced
            .iter()
            .any(|item| is_other(&item.id) && item.local == now))
    }

    /// Whether the deletion of the item `id` there has to wait for the version that was kept instead.
    pub(crate) fn waits_for_kept(
        &self,
        root: &SyncRoot,
        found: &Found,
        id: &str,
    ) -> Result<bool, Halt> {
        let record = self.kept_here.iter().find(|record| {
            let twin = record.twin.as_ref();
            twin.is_some_and(|twin| twin.as_str().eq_ignore_ascii_case(id))
        });
        match record {
            Some(record)
                if record
                    .order
                    .as_ref()
                    .is_some_and(|order| order.keep == Keep::Here) =>
            {
                let is_here = found.has_file(&record.copy.identity);
                Ok(!self.has_kept_version(root, record, is_here)?)
            }
            _ => Ok(false),
        }
    }

    /// The uploaded copies whose deletion there the user has asked for with a pair, and which are not here.
    pub(crate) fn unwanted_copies(&self) -> impl Iterator<Item = &ItemId> {
        self.kept_here
            .iter()
            .filter_map(|record| record.twin.as_ref())
    }

    /// Where a file of a pair is now: the one that is synced as `id`, or the same file, or what a program
    /// saved in its place. Never the `other` one of the pair, which the base has for the original until the
    /// drive's version is recorded.
    fn find(
        &self,
        places: &Places,
        (file, other): (&ConflictFile, &ConflictFile),
        id: Option<&ItemId>,
    ) -> Result<Option<ConflictFile>, Halt> {
        let store = self.database.store();
        let base = match id {
            Some(id) => store.base_item(self.root, id)?,
            None => None,
        };
        let synced = base.map(|base| base.local.identity);
        let candidates = synced.into_iter().chain([file.identity]);
        for identity in candidates.filter(|identity| *identity != other.identity) {
            if let Some(paths) = places.of.get(&identity) {
                let path = paths
                    .iter()
                    .find(|path| **path == file.path)
                    .or_else(|| paths.first());
                return Ok(path.map(|path| ConflictFile {
                    path: path.clone(),
                    identity,
                }));
            }
        }
        let there = places.at.get(&file.path).copied();
        let Some(identity) = there.filter(|identity| *identity != other.identity) else {
            return Ok(None);
        };
        // Another item's file that was moved there is not this one.
        let owners = store.base_by_identity(self.root, &identity)?;
        Ok(owners
            .iter()
            .all(|owner| Some(&owner.id) == id)
            .then(|| ConflictFile {
                path: file.path.clone(),
                identity,
            }))
    }

    /// Nothing is left to do: a pair whose item is not synced any more, such as one of a folder the user
    /// left out, is over. What is still here of it is a file as any other.
    pub(crate) fn end_unsynced_conflicts(&mut self) -> Result<(), Halt> {
        for record in self.pairs()? {
            let base = self.database.store().base_item(self.root, &record.item)?;
            if !record.has_begun() && base.is_none() {
                self.end(&record)?;
            }
        }
        Ok(())
    }

    /// Says so when anything that is shown of a pair is other than after the cycle before.
    pub(crate) fn tell_conflicts(&mut self, root: &SyncRoot) -> Result<(), Halt> {
        let pairs = self.pairs()?;
        let mut now = Vec::with_capacity(pairs.len());
        for record in pairs {
            let tree = self.database.store();
            let shown = shown(root, tree.tree(self.key.0), record.clone());
            let shown = shown.map_err(|error| Halt::Database(error.to_string()))?;
            now.push((record.key, shown));
        }
        if self.conflicts.as_ref() != Some(&now) {
            self.conflicts = Some(now);
            self.shared.conflicts_changed();
        }
        Ok(())
    }
}

/// How it stands with the uploaded copy of a pair that is resolved here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Deletion {
    /// It has still to go from the drive.
    Open,
    /// It is gone, and with it the pair.
    Over,
    /// It stays, and so does the pair.
    GivenUp,
}

/// How far keeping a version came.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resolved {
    /// All that is to be done here is.
    Here,
    /// Nothing, and it will not be: both files stay.
    Not(ConflictNote),
    /// Nothing yet.
    Waits,
}

#[cfg(test)]
mod tests {
    use asya_drive_local::{Identity, Timestamp};
    use asya_drive_state::ItemKind;

    use super::*;

    fn time(sec: i64, nsec: u32) -> Timestamp {
        Timestamp::new(sec, nsec).unwrap()
    }

    fn file(inode: u64) -> FileState {
        FileState {
            identity: Identity {
                fs_id: 7,
                inode,
                birth: Some(time(5, 6)),
            },
            size: 10,
            mtime: time(1_700_000_000, 1),
            ctime: time(1_700_000_001, 2),
            mode: 0o644,
            links: 1,
        }
    }

    fn item(id: &str, has_etag: bool) -> RemoteItem {
        RemoteItem {
            id: ItemId::new(id).unwrap(),
            parent: Some(ItemId::new("Folder").unwrap()),
            also_in: Vec::new(),
            name: Some("a.txt".to_owned()),
            kind: Some(ItemKind::File),
            size: Some(10),
            hash: Some("hash".to_owned()),
            etag: has_etag.then(|| "etag".to_owned()),
            ctag: Some("ctag".to_owned()),
            modified_ms: Some(1_700_000_000_000),
            state: ItemState::Present,
            held: false,
        }
    }

    /// What a generation is made of.
    #[derive(Clone)]
    struct Pair {
        key: ConflictKey,
        items: Vec<RemoteItem>,
        original: FileState,
        copy: FileState,
    }

    impl Pair {
        fn new(has_etag: bool) -> Self {
            Self {
                key: ConflictKey::new(3),
                items: vec![item("Item", has_etag), item("Twin", has_etag)],
                original: file(1),
                copy: file(2),
            }
        }

        fn word(&self) -> String {
            word_of(self.key, &self.items, (&self.original, &self.copy))
        }

        fn with(&self, change: fn(&mut Self)) -> String {
            let mut other = self.clone();
            change(&mut other);
            other.word()
        }
    }

    /// With an eTag, or a counter in its place, and without.
    const KINDS: [bool; 2] = [true, false];

    #[test]
    fn whatever_the_user_was_shown_of_a_pair_is_in_its_generation() {
        let of_items: [fn(&mut RemoteItem); 10] = [
            |item| item.id = ItemId::new("Other").unwrap(),
            |item| item.parent = Some(ItemId::new("Elsewhere").unwrap()),
            |item| item.name = Some("A.txt".to_owned()),
            |item| item.ctag = Some("ctag 2".to_owned()),
            |item| item.hash = Some("Hash".to_owned()),
            |item| item.hash = None,
            |item| item.size = Some(11),
            |item| item.modified_ms = Some(1_700_000_000_001),
            // One value in the place of another.
            |item| (item.ctag, item.hash) = (item.hash.take(), item.ctag.take()),
            |item| item.ctag = None,
        ];
        let of_files: [fn(&mut FileState); 7] = [
            |file| file.identity.fs_id = 8,
            |file| file.identity.inode = 9,
            |file| file.identity.birth = Some(time(5, 7)),
            |file| file.identity.birth = None,
            |file| file.size = 11,
            |file| file.mtime = time(1_700_000_001, 1),
            |file| file.mtime = time(1_700_000_000, 2),
        ];
        let of_all: [fn(&mut Pair); 4] = [
            |pair| pair.key = ConflictKey::new(4),
            // The copy is nowhere but here.
            |pair| pair.items.truncate(1),
            |pair| pair.items.swap(0, 1),
            |pair| std::mem::swap(&mut pair.original, &mut pair.copy),
        ];
        for has_etag in KINDS {
            let pair = Pair::new(has_etag);
            let mut words = vec![pair.word()];
            for change in of_items {
                for at in 0..2 {
                    let mut other = pair.clone();
                    change(&mut other.items[at]);
                    words.push(other.word());
                }
            }
            for change in of_files {
                let (mut one, mut other) = (pair.clone(), pair.clone());
                change(&mut one.original);
                change(&mut other.copy);
                words.extend([one.word(), other.word()]);
            }
            words.extend(of_all.map(|change| pair.with(change)));
            let all = words.len();
            assert_eq!(all, 1 + 2 * 10 + 2 * 7 + 4);
            assert!(words.iter().all(|word| word.len() == 64));
            // Each differs from the first, and from every other.
            words.sort();
            words.dedup();
            assert_eq!(words.len(), all, "has an eTag: {has_etag}");
        }
    }

    #[test]
    fn an_etag_counts_only_where_nothing_else_tells_of_the_content() {
        let after = |ctag: Option<&str>, hash: Option<&str>| {
            let mut pair = Pair::new(true);
            for item in &mut pair.items {
                (item.ctag, item.hash) = (ctag.map(str::to_owned), hash.map(str::to_owned));
            }
            let changed = pair.with(|pair| pair.items[1].etag = Some("etag 2".to_owned()));
            changed != pair.word()
        };
        assert!(!after(Some("ctag"), Some("hash")));
        assert!(!after(Some("ctag"), None));
        assert!(!after(None, Some("hash")));
        assert!(after(None, None));
    }

    #[test]
    fn what_is_no_change_of_a_version_leaves_the_generation() {
        let changes: [fn(&mut Pair); 7] = [
            // Every second look.
            |_| {},
            |pair| pair.items[0].id = ItemId::new("ITEM").unwrap(),
            |pair| pair.items[1].parent = Some(ItemId::new("FOLDER").unwrap()),
            // A share, a comment, or something of the provider's own.
            |pair| pair.items[0].etag = Some("etag 2".to_owned()),
            // A file of Google's that is put into one more folder.
            |pair| pair.items[0].also_in = vec![ItemId::new("Another").unwrap()],
            |pair| (pair.copy.mode, pair.copy.links) = (0o600, 2),
            // A rename here, which the copy's place tells.
            |pair| pair.original.ctime = time(1_800_000_000, 0),
        ];
        for has_etag in KINDS {
            let pair = Pair::new(has_etag);
            for (at, change) in changes.into_iter().enumerate() {
                assert_eq!(
                    pair.with(change),
                    pair.word(),
                    "{at}, has an eTag: {has_etag}"
                );
            }
        }
    }
}
