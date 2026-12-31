//! A simulation of both sides with a reference executor, for the property tests and the fuzz
//! target: a small disk, a small drive with a change feed that leaves things out, users who change
//! both at any moment, scans that cannot read everything, steps that fail, and crashes at every
//! point of a step.
//!
//! [`run`] reads its whole course from bytes, and checks after everything the engine does that no
//! content is lost, and at the end that both sides agree and nothing is left to do.

#![allow(
    clippy::expect_used,
    reason = "fuzzing and tests only: a failure is a finding"
)]
//!
//! Contents are numbers. One is *let go* once a user edits, overwrites or deletes a copy of it;
//! every other one must be on the disk or in the drive at any moment, not merely in a trash. What stands
//! for an online-only file holds no content, so it saves none.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    fmt::Write as _,
};

use crate::{
    Action, Base, BaseItem, Before, Binding, Check, Choice, Decision, Existence, Hash, Identity,
    Interim, Kind, Lately, Limits, LocalFacts, LocalHash, LocalItem, LocalKind, LocalPath,
    LocalRef, LocalTree, Mode, NameRules, OnDemand, OnlineMark, Options, Plan, Question, Reason,
    RemoteFolder, RemoteId, RemoteItem, RemoteKind, RemoteRef, RemoteTree, Resync, Side, Step,
    StopReason, Timestamp, Version, Why, plan_with,
};

/// A fault put into the engine on purpose, to show that the simulation notices it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bug {
    /// None: the engine as it is.
    None,
    /// Steps do not look again right before they act.
    NoChecks,
    /// What an enumeration left out counts as deleted, and the drive is not asked for it.
    TrustOmissions,
    /// A folder that could not be listed counts as listed.
    TrustPartialScans,
    /// A folder is removed without looking at what is in it.
    FoldersUnseen,
    /// A conflict is taken for a newer remote version.
    OverwriteConflicts,
    /// A missing remote hash counts as the local file's.
    MissingHashIsEqual,
    /// What a step records before it acts is only recorded after it.
    ForgetsLate,
    /// What the engine itself deletes is not marked before.
    DeletesUnmarked,
    /// The safety limits are far too high.
    NoStops,
    /// The safety limits see one plan only.
    DeletionsForgotten,
    /// What the user was asked about, and did not answer, is a plan like any other the next time.
    QuestionsForgotten,
    /// A folder that is no longer synced leaves the base without a look at what was moved out of it,
    /// and what has no folder there any more counts as still in it.
    MovedOutForgotten,
    /// What went missing here while its folder was left out counts as deleted.
    LeftOutIsDeleted,
    /// That the disk takes names for one that differ only in capitals is not known.
    CapitalsUnknown,
    /// Online-only files are taken for the empty files they are ([`run_online`]).
    MarksUnseen,
    /// Space is freed without looking again at what is freed ([`run_online`]).
    FreesUnchecked,
    /// A file is marked anew without holding it: what a program wrote since the checks is lost
    /// ([`run_online`]).
    RenewsUnchecked,
    /// What stands for a file is removed without holding it ([`run_online`]).
    RemovesUnchecked,
    /// What an older plan knew of a mark is recorded whatever the base says by now ([`run_online`]).
    RecordsStale,
}

/// What a run did, to see that the runs reach everything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(missing_docs)] // The names say it.
pub struct Seen {
    pub plans: usize,
    pub steps: usize,
    pub refused: usize,
    pub crashes: usize,
    pub stops: usize,
    pub asked: usize,
    pub conflicts: usize,
    pub trashed: usize,
    pub recycled: usize,
    pub interim: usize,
    /// Files deleted here in a folder that was left out then.
    pub spared: usize,
    /// Items that were missing, and came again because nobody had deleted them.
    pub forgotten: usize,
    /// Files shown as online only.
    pub shown: usize,
    pub renewed: usize,
    pub fetched: usize,
    pub freed: usize,
    /// Online-only files that went because their item did.
    pub unshown: usize,
    /// How often the base was told what is here, because it said something else.
    pub settled: usize,
    /// Files a user opened that were online only.
    pub opened: usize,
    /// Those a program cut to nothing.
    pub emptied: usize,
    /// How often one was told that has another content than it should, and nobody knows why.
    pub broken: usize,
    /// How often one was told that stays though the drive does not have it any more.
    pub stayed: usize,
    /// Files with another content than the one that came, which were kept beside it.
    pub kept_aside: usize,
}

/// The bytes a run is read from; zeros after their end.
struct Script<'b> {
    bytes: &'b [u8],
}

impl Script<'_> {
    fn next(&mut self) -> usize {
        match self.bytes.split_first() {
            Some((first, rest)) => {
                self.bytes = rest;
                usize::from(*first)
            }
            None => 0,
        }
    }

    fn below(&mut self, count: usize) -> usize {
        self.next() % count.max(1)
    }

    /// True for about one byte in `count`, never once the script has ended.
    fn one_in(&mut self, count: usize) -> bool {
        self.next() % count == count - 1
    }
}

/// Rules for names as simple as the names here.
#[derive(Debug, Clone, Copy, Default)]
pub struct Names {
    /// The disk takes `a` and `A` for one name, as Windows' and macOS' do.
    pub folds_here: bool,
}

impl NameRules for Names {
    fn fits_there(&self, name: &[u8], _folder: bool, at_top: bool) -> bool {
        std::str::from_utf8(name)
            .is_ok_and(|name| !name.contains(':') && name != "con" && !(at_top && name == "s~"))
    }

    fn fits_here(&self, name: &str, at_top: bool) -> bool {
        name != "nul" && !(at_top && name == "E.txt")
    }

    fn clash_key(&self, name: &str) -> String {
        name.to_uppercase()
    }

    fn here_key(&self, name: &str) -> Option<String> {
        self.folds_here.then(|| self.clash_key(name))
    }
}

fn fold(name: &str) -> String {
    Names::default().clash_key(name)
}

type Content = u32;

/// The contents of a course with files on demand come after this one, and some of them are empty.
const ONLINE: Content = 1_000_000;

/// Small, so that different contents often have one size.
fn size(content: Content) -> u64 {
    if content > ONLINE && content.is_multiple_of(5) {
        0
    } else {
        u64::from(content % 2) + 1
    }
}

fn hash(content: Content) -> Hash {
    Hash::new(&format!("h{content}"))
}

/// What an online-only file stands for.
#[derive(Debug, Clone)]
struct Mark {
    id: String,
    version: Version,
    /// What that version's content is.
    content: Content,
    /// The size it shows.
    size: u64,
}

#[derive(Debug, Clone)]
struct Entry {
    /// The same for the hard links of one file.
    inode: usize,
    parent: usize,
    name: String,
    /// `None` for a folder, and for what is online only.
    content: Option<Content>,
    online: Option<Mark>,
    /// The mark is lost.
    bare: bool,
    /// Its content is not the one that it stood for, which is this, and neither its size nor its time says so.
    strange: Option<Content>,
    link: bool,
    mtime: i64,
    birth: i64,
}

/// The sync folder. Entry 0 is the folder itself.
#[derive(Debug, Clone, Default)]
struct Disk {
    entries: BTreeMap<usize, Entry>,
    /// The file system gives no birth times, and uses the lowest free inode again.
    old: bool,
    /// It takes `a` and `A` for one name.
    folds: bool,
    /// What is online only shows its size and gets its content in place, as on Windows; elsewhere an empty
    /// file is exchanged for the whole one.
    full: bool,
}

#[derive(Debug, Clone)]
struct Item {
    parent: String,
    name: String,
    kind: RemoteKind,
    content: Content,
    etag: u64,
    ctag: u64,
    changed: u64,
    hashed: bool,
    /// Described with another size and hash than it is served with.
    altered: bool,
}

/// The drive.
#[derive(Debug, Clone, Default)]
struct Drive {
    root: String,
    items: BTreeMap<String, Item>,
    /// Deleted items a delta names: the id, its last item, and when.
    deleted: BTreeMap<String, (Item, u64)>,
    clock: u64,
}

/// What the engine keeps.
struct Engine {
    base: BTreeMap<RemoteId, BaseItem>,
    binding: Binding,
    seen: BTreeMap<String, RemoteItem>,
    cursor: Option<u64>,
    resync: Option<Resync>,
    hashes: BTreeMap<usize, (LocalFacts, Content)>,
    decisions: Vec<Decision>,
    /// What the user was asked about since nothing was left to do.
    asked: Vec<(Side, RemoteId)>,
    /// An answer was given since then.
    answered: bool,
    /// What it deleted lately: in which cycle, where, how many files.
    lately: Vec<(usize, Side, usize)>,
    excluded: BTreeSet<String>,
    /// The folders that were excluded and are not any more, and when that was, until the engine has
    /// seen to them.
    returned: BTreeMap<String, u64>,
    skip: bool,
    on_demand: OnDemand,
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "independent switches of a course"
)]
struct World<'b> {
    script: Script<'b>,
    bug: Bug,
    disk: Disk,
    drive: Drive,
    engine: Engine,
    contents: Content,
    let_go: BTreeSet<Content>,
    /// Those a user deleted here only in a folder that was left out: the drive has to keep them.
    spared: BTreeSet<Content>,
    /// The engine has looked at the disk, and is not done with what it planned then.
    busy: bool,
    mode: Mode,
    odd: bool,
    /// Personal drives name only the folder that was deleted.
    personal: bool,
    /// Tags are missing, as on some drives.
    bare: bool,
    /// The drive describes some files otherwise than it serves them, and changes some of those it
    /// is sent.
    meddling: bool,
    /// Folders below others that are below others are too deep to be read.
    shallow: bool,
    quiet: bool,
    /// Quiet, and the whole drive was listed since.
    settled: bool,
    /// The excluded folders the last plan was made with.
    planned: BTreeSet<String>,
    /// And what it knew of the drive.
    planned_with: BTreeMap<String, RemoteItem>,
    planned_disk: Disk,
    planned_base: BTreeMap<RemoteId, BaseItem>,
    cycles: usize,
    /// Which of the steps that may run now runs next.
    order: u64,
    /// What was deleted without asking, counted without the engine.
    deleted: Vec<(usize, Side, BTreeSet<RemoteId>)>,
    done: Seen,
    fault: Option<&'static str>,
    /// The remote items the last empty plan reported.
    reported: BTreeSet<String>,
    /// The entries here it reported.
    reported_here: BTreeSet<usize>,
    /// Those of them that stand for no item.
    unknown: BTreeSet<usize>,
    /// There are files on demand, and users who use them.
    online: bool,
    log: String,
}

/// For how many cycles a deletion counts towards the limits.
const WINDOW: usize = 5;

const NAMES: &[&str] = &["a", "b", "c", "d.txt", "e.txt"];
const ODD: &[&str] = &["A", "x:y", "con", "B", "s~", "E.txt", "nul"];

impl Disk {
    fn child(&self, parent: usize, name: &str) -> Option<usize> {
        self.entries
            .iter()
            .find(|(id, entry)| {
                **id != 0
                    && entry.parent == parent
                    && (entry.name == name || self.folds && fold(&entry.name) == fold(name))
            })
            .map(|(id, _)| *id)
    }

    fn children(&self, parent: usize) -> Vec<usize> {
        self.entries
            .iter()
            .filter(|(id, entry)| **id != 0 && entry.parent == parent)
            .map(|(id, _)| *id)
            .collect()
    }

    fn below(&self, parent: usize) -> Vec<usize> {
        let mut found = Vec::new();
        let mut open = vec![parent];
        while let Some(folder) = open.pop() {
            let children = self.children(folder);
            found.extend(&children);
            open.extend(children);
        }
        found
    }

    fn is_folder(&self, id: usize) -> bool {
        let entry = &self.entries[&id];
        entry.content.is_none() && entry.online.is_none() && !entry.link
    }

    /// The content a file has, or stands for.
    fn version(&self, id: usize) -> Option<Content> {
        let entry = &self.entries[&id];
        entry
            .content
            .or_else(|| entry.online.as_ref().map(|mark| mark.content))
    }

    /// What a user lets go of who writes over a file or deletes it: what it has, and what it had before
    /// something damaged it.
    fn had(&self, id: usize) -> impl Iterator<Item = Content> + use<> {
        let strange = self.entries[&id].strange;
        self.version(id).into_iter().chain(strange)
    }

    /// The mark a scan finds.
    fn mark(&self, id: usize) -> Option<OnlineMark> {
        let entry = &self.entries[&id];
        let mark = entry.online.as_ref().filter(|_| !entry.bare)?;
        Some(OnlineMark {
            id: RemoteId::new(&mark.id),
            version: mark.version.clone(),
        })
    }

    /// Whether this or anything below it is online only.
    fn holds_online(&self, id: usize) -> bool {
        let mut all = self.below(id).into_iter().chain([id]);
        all.any(|id| {
            self.entries
                .get(&id)
                .is_some_and(|entry| entry.online.is_some())
        })
    }

    fn folders(&self) -> Vec<usize> {
        self.entries
            .keys()
            .copied()
            .filter(|id| self.is_folder(*id))
            .collect()
    }

    fn inside(&self, mut id: usize, folder: usize) -> bool {
        loop {
            if id == folder {
                return true;
            }
            if id == 0 {
                return false;
            }
            id = self.entries[&id].parent;
        }
    }

    fn add(&mut self, parent: usize, name: &str, content: Option<Content>, now: i64) -> usize {
        let id = if self.old {
            let used = |id: &usize| {
                self.entries.contains_key(id)
                    || self.entries.values().any(|entry| entry.inode == *id)
            };
            let most = 2 * self.entries.len() + 1;
            (1..=most).find(|id| !used(id)).unwrap_or(most)
        } else {
            1 + usize::try_from(now).unwrap_or(0)
        };
        self.entries.insert(
            id,
            Entry {
                inode: id,
                parent,
                name: name.to_owned(),
                content,
                online: None,
                bare: false,
                strange: None,
                link: false,
                mtime: now,
                birth: now,
            },
        );
        id
    }

    /// Writes to a file, or only touches it, through any of its names.
    fn write(&mut self, id: usize, content: Option<Content>, now: i64) {
        let inode = self.entries[&id].inode;
        for entry in self
            .entries
            .values_mut()
            .filter(|entry| entry.inode == inode)
        {
            entry.content = content.or(entry.content);
            if content.is_some() {
                entry.online = None;
                entry.strange = None;
            }
            entry.mtime = now;
        }
    }

    fn depth(&self, id: usize) -> usize {
        self.path(id).matches('/').count()
    }

    fn remove(&mut self, id: usize) -> Vec<Content> {
        let mut gone = self.below(id);
        gone.push(id);
        gone.iter()
            .filter_map(|id| self.entries.remove(id))
            .filter_map(|entry| entry.content)
            .collect()
    }

    fn facts(&self, id: usize) -> LocalFacts {
        let entry = &self.entries[&id];
        LocalFacts {
            identity: Identity {
                fs_id: 7,
                inode: entry.inode as u64,
                birth: (!self.old).then_some(Timestamp {
                    sec: entry.birth,
                    nsec: 0,
                }),
            },
            size: entry
                .content
                .map(size)
                .or_else(|| entry.online.as_ref().map(|mark| mark.size))
                .unwrap_or(0),
            mtime: Timestamp {
                sec: entry.mtime,
                nsec: 0,
            },
        }
    }

    fn find(&self, path: &std::path::Path) -> Option<usize> {
        // As text: Windows would read a name such as `x:y` as a disk.
        let names = path.to_str().unwrap_or_default().split('/');
        names
            .filter(|name| !name.is_empty())
            .try_fold(0, |folder, name| self.child(folder, name))
    }

    fn tree(&self) -> BTreeMap<String, Option<Content>> {
        self.entries
            .keys()
            .filter(|id| **id != 0)
            .map(|id| (self.path(*id), self.version(*id)))
            .collect()
    }

    fn path(&self, mut id: usize) -> String {
        let mut names = Vec::new();
        while id != 0 {
            names.push(self.entries[&id].name.as_str());
            id = self.entries[&id].parent;
        }
        names.reverse();
        names.join("/")
    }
}

impl Drive {
    fn children(&self, parent: &str) -> Vec<String> {
        self.items
            .iter()
            .filter(|(_, item)| item.parent == parent)
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn below(&self, parent: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut open = vec![parent.to_owned()];
        while let Some(folder) = open.pop() {
            let children = self.children(&folder);
            found.extend(children.iter().cloned());
            open.extend(children);
        }
        found
    }

    fn taken(&self, parent: &str, name: &str, but: Option<&str>) -> bool {
        self.items.iter().any(|(id, item)| {
            item.parent == parent && fold(&item.name) == fold(name) && Some(id.as_str()) != but
        })
    }

    fn folders(&self) -> Vec<String> {
        std::iter::once(self.root.clone())
            .chain(
                self.items
                    .iter()
                    .filter(|(_, item)| item.kind == RemoteKind::Folder)
                    .map(|(id, _)| id.clone()),
            )
            .collect()
    }

    fn is_folder(&self, id: &str) -> bool {
        id == self.root
            || self
                .items
                .get(id)
                .is_some_and(|item| item.kind == RemoteKind::Folder)
    }

    fn inside(&self, id: &str, folder: &str) -> bool {
        let mut id = id.to_owned();
        while id != folder {
            match self.items.get(&id) {
                Some(item) => id.clone_from(&item.parent),
                None => return false,
            }
        }
        true
    }

    fn tick(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn add(&mut self, parent: &str, name: &str, content: Option<Content>, hashed: bool) -> String {
        let now = self.tick();
        let id = format!("i{now}");
        self.items.insert(
            id.clone(),
            Item {
                parent: parent.to_owned(),
                name: name.to_owned(),
                kind: if content.is_some() {
                    RemoteKind::File
                } else {
                    RemoteKind::Folder
                },
                content: content.unwrap_or(0),
                etag: now,
                ctag: now,
                changed: now,
                hashed,
                altered: false,
            },
        );
        id
    }

    fn change(&mut self, id: &str, content: bool, with: impl FnOnce(&mut Item)) {
        let now = self.tick();
        if let Some(item) = self.items.get_mut(id) {
            with(item);
            item.etag = now;
            item.changed = now;
            if content {
                item.ctag = now;
            }
        }
    }

    /// Moves an item to the recycle bin; returns the contents that went.
    fn remove(&mut self, id: &str, personal: bool) -> Vec<Content> {
        let now = self.tick();
        let mut gone = Vec::new();
        for (place, id) in std::iter::once(id.to_owned())
            .chain(self.below(id))
            .enumerate()
        {
            if let Some(item) = self.items.remove(&id) {
                if item.kind == RemoteKind::File {
                    gone.push(item.content);
                }
                if place == 0 || !personal {
                    self.deleted.insert(id, (item, now));
                }
            }
        }
        gone
    }

    fn tree(&self) -> BTreeMap<String, Option<Content>> {
        self.items
            .keys()
            .map(|id| {
                let item = &self.items[id];
                (
                    self.path(id),
                    (item.kind == RemoteKind::File).then_some(item.content),
                )
            })
            .collect()
    }

    fn path(&self, id: &str) -> String {
        let mut names = Vec::new();
        let mut id = id;
        while let Some(item) = self.items.get(id) {
            names.push(item.name.as_str());
            id = &item.parent;
        }
        names.reverse();
        names.join("/")
    }
}

/// How a step ended.
enum End {
    Done,
    /// A check did not hold, or the call failed.
    Refused,
    Crashed,
}

impl World<'_> {
    fn note(&mut self, line: &str) {
        let _ = writeln!(self.log, "{line}");
    }

    fn names(&self) -> Names {
        Names {
            folds_here: self.disk.folds && self.bug != Bug::CapitalsUnknown,
        }
    }

    fn new_content(&mut self) -> Content {
        self.contents += 1;
        self.contents
    }

    fn user_name(&mut self, local: bool) -> String {
        if self.odd && self.script.one_in(4) {
            let name = ODD[self.script.below(ODD.len())];
            if local || Names::default().fits_there(name.as_bytes(), false, false) {
                return name.to_owned();
            }
        }
        NAMES[self.script.below(NAMES.len())].to_owned()
    }

    /// One change by the user here.
    #[allow(clippy::too_many_lines, reason = "one arm for each change")]
    fn use_disk(&mut self) {
        let now = i64::try_from(self.drive.tick()).unwrap_or(0);
        let folders = self.disk.folders();
        let folder = folders[self.script.below(folders.len())];
        let ids: Vec<usize> = self
            .disk
            .entries
            .keys()
            .copied()
            .filter(|id| *id != 0)
            .collect();
        let action = self.script.below(11);
        let picked = (!ids.is_empty()).then(|| ids[self.script.below(ids.len())]);
        let name = self.user_name(true);
        let free = self.disk.child(folder, &name).is_none();
        let line = match (action, picked) {
            (0 | 1, _) | (_, None) if free => {
                let content = self.new_content();
                self.disk.add(folder, &name, Some(content), now);
                format!("disk: new {name} = {content} in {folder}")
            }
            (2, _) if free => {
                self.disk.add(folder, &name, None, now);
                format!("disk: new folder {name} in {folder}")
            }
            (3 | 4, Some(id)) if self.disk.version(id).is_some() => {
                if action == 3 && !self.open_to_write(id) {
                    return;
                }
                let content = self.new_content();
                let old = self.disk.entries[&id].clone();
                self.let_go.extend(self.disk.had(id));
                let path = self.disk.path(id);
                if action == 3 {
                    self.disk.write(id, Some(content), now);
                } else {
                    // An editor's save by renaming.
                    self.disk.entries.remove(&id);
                    self.disk.add(old.parent, &old.name, Some(content), now);
                }
                format!("disk: edit {path} = {content}")
            }
            (5, Some(id)) => {
                let path = self.disk.path(id);
                let gone = self.delete_here(id);
                format!("disk: delete {path} with {gone:?}")
            }
            (6 | 7, Some(id)) if !self.disk.inside(folder, id) => {
                let path = self.disk.path(id);
                if let Some(other) = self.disk.child(folder, &name)
                    && other != id
                {
                    if self.disk.is_folder(other) || self.disk.is_folder(id) {
                        return;
                    }
                    self.delete_here(other);
                }
                if let Some(entry) = self.disk.entries.get_mut(&id) {
                    entry.parent = folder;
                    entry.name.clone_from(&name);
                }
                format!("disk: move {path} to {}", self.disk.path(id))
            }
            (8, Some(id)) => {
                let other = ids[self.script.below(ids.len())];
                if self.disk.inside(id, other) || self.disk.inside(other, id) {
                    return;
                }
                let line = format!(
                    "disk: swap {} {}",
                    self.disk.path(id),
                    self.disk.path(other)
                );
                let (a, b) = (
                    self.disk.entries[&id].clone(),
                    self.disk.entries[&other].clone(),
                );
                for (id, place) in [(id, b), (other, a)] {
                    if let Some(entry) = self.disk.entries.get_mut(&id) {
                        (entry.parent, entry.name) = (place.parent, place.name);
                    }
                }
                line
            }
            // To touch a damaged file would make it look like the user's.
            (9, Some(id)) if self.disk.entries[&id].strange.is_none() => {
                if self.odd && self.disk.entries[&id].content.is_some() && self.script.one_in(4) {
                    // Moved elsewhere, with a link in its place.
                    self.let_go.extend(self.disk.had(id));
                    let old = self.disk.entries.remove(&id);
                    if let Some(old) = old {
                        let made = self.disk.add(old.parent, &old.name, None, now);
                        if let Some(entry) = self.disk.entries.get_mut(&made) {
                            entry.link = true;
                        }
                    }
                    return self.note("disk: a link in place of a file");
                }
                self.disk.write(id, None, now);
                format!("disk: touch {}", self.disk.path(id))
            }
            (10, Some(id)) if free && self.disk.entries[&id].content.is_some() => {
                let mut entry = self.disk.entries[&id].clone();
                let line = format!("disk: link {} as {name} in {folder}", self.disk.path(id));
                (entry.parent, entry.name) = (folder, name);
                let new = self.disk.add(folder, &entry.name, None, now);
                self.disk.entries.insert(new, entry);
                line
            }
            _ => return,
        };
        self.note(&line);
    }

    /// The user deletes something here. What the drive has of it is let go too, unless this happens in a
    /// folder that is left out: there nobody means the drive by it.
    fn delete_here(&mut self, id: usize) -> Vec<Content> {
        for entry in self.disk.below(id).into_iter().chain([id]) {
            let Some(content) = self.disk.version(entry) else {
                continue;
            };
            self.let_go.extend(self.disk.entries[&entry].strange);
            if self.is_spared(entry, content) {
                self.spared.insert(content);
                self.done.spared += 1;
            } else {
                self.let_go.insert(content);
            }
        }
        self.disk.remove(id)
    }

    /// A program opens an online-only file: its content comes, when the mark and the base agree on what it is
    /// and the drive still has that. Whether there is a content now.
    fn open(&mut self, id: usize) -> bool {
        let entry = &self.disk.entries[&id];
        let Some(mark) = entry.online.clone() else {
            return true;
        };
        let item = RemoteId::new(&mark.id);
        // A copy of what stands for a file is not that file.
        let identity = self.disk.facts(id).identity;
        let is_known = self.engine.base.get(&item).is_some_and(|base| {
            base.online.as_ref() == Some(&mark.version) && base.local.identity == identity
        });
        let is_there = self
            .drive
            .items
            .get(&mark.id)
            .is_some_and(|item| item.content == mark.content);
        if entry.bare || !is_known || !is_there {
            return false;
        }
        self.done.opened += 1;
        if let Some(entry) = self.disk.entries.get_mut(&id) {
            // It keeps the time it showed. With the time of its coming, a program that writes in that very
            // moment would leave size and time as the base knows them, and nobody would see the edit.
            entry.content = Some(mark.content);
            entry.online = None;
        }
        // Without this it was cut short after the content came.
        if !self.script.one_in(4) {
            let facts = self.disk.facts(id);
            if let Some(base) = self.engine.base.get_mut(&item) {
                (base.local, base.local_hash) = (facts, Some(hash(mark.content)));
                base.online = None;
            }
        }
        true
    }

    /// The same to write to it: all of it comes first, unless it is cut to nothing. Then the base says
    /// before that it is an ordinary file.
    fn open_to_write(&mut self, id: usize) -> bool {
        let entry = &self.disk.entries[&id];
        if entry.online.is_none() {
            return true;
        }
        if self.script.one_in(2) {
            return self.open(id);
        }
        self.may_cut(id)
    }

    /// The base is told that an online-only file is an ordinary one from now on, whose content nobody knows:
    /// before a program may cut it to nothing. Whether it may.
    fn may_cut(&mut self, id: usize) -> bool {
        let Some(mark) = self.disk.mark(id) else {
            return false;
        };
        let identity = self.disk.facts(id).identity;
        let Some(base) = self.engine.base.get_mut(&mark.id) else {
            return false;
        };
        if base.online.as_ref() != Some(&mark.version) || base.local.identity != identity {
            return false;
        }
        base.local.size = base.size.unwrap_or(base.local.size);
        base.local.mtime = Timestamp::NEVER;
        base.online = None;
        true
    }

    /// A content of this size; those before it never were.
    fn content_of(&mut self, wanted: u64) -> Content {
        loop {
            let content = self.new_content();
            if size(content) == wanted {
                return content;
            }
            self.let_go.insert(content);
        }
    }

    /// A program writes to a file in place, whatever is there.
    fn write_in_place(&mut self, id: usize) {
        if !self.open_to_write(id) {
            return;
        }
        let now = i64::try_from(self.drive.tick()).unwrap_or(0);
        let content = self.new_content();
        self.let_go.extend(self.disk.had(id));
        self.disk.write(id, Some(content), now);
        self.note(&format!("disk: written in between = {content}"));
    }

    /// What happens to a file that is online only besides opening it.
    fn use_mark(&mut self, action: usize) {
        let now = i64::try_from(self.drive.tick()).unwrap_or(0);
        let ids: Vec<usize> = self
            .disk
            .entries
            .iter()
            .filter(|(_, entry)| entry.online.is_some())
            .map(|(id, _)| *id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let id = ids[self.script.below(ids.len())];
        let path = self.disk.path(id);
        let line = match action {
            0 => {
                if !self.may_cut(id) {
                    return;
                }
                let content = self.content_of(0);
                self.let_go.extend(self.disk.version(id));
                self.disk.write(id, Some(content), now);
                self.done.emptied += 1;
                format!("disk: cut {path} to nothing = {content}")
            }
            1 => {
                // By something that copies what is in the storage, mark and all. Without its mark it would copy an
                // empty file.
                if self.disk.entries[&id].bare {
                    return;
                }
                let folders = self.disk.folders();
                let folder = folders[self.script.below(folders.len())];
                let name = self.user_name(true);
                if self.disk.child(folder, &name).is_some() {
                    return;
                }
                let mark = self.disk.entries[&id].online.clone();
                let made = self.disk.add(folder, &name, None, now);
                if let Some(entry) = self.disk.entries.get_mut(&made) {
                    entry.online = mark;
                }
                format!("disk: copy the mark {path} to {}", self.disk.path(made))
            }
            _ => {
                // Something damages it, as a tool does that takes such files for ordinary ones.
                let facts = self.disk.facts(id);
                let mark = self.disk.mark(id);
                // Of any other file nobody could tell that this is not the user's doing.
                let is_known = mark.is_some_and(|mark| {
                    let base = self.engine.base.get(&mark.id);
                    base.is_some_and(|base| {
                        base.local == facts && base.online.as_ref() == Some(&mark.version)
                    })
                });
                // The drive may tell a size that no content here has.
                if self.disk.old || !(1..=2).contains(&facts.size) || !is_known {
                    return;
                }
                let stood_for = self.disk.version(id);
                let content = self.content_of(facts.size);
                self.let_go.insert(content);
                let inode = self.disk.entries[&id].inode;
                let entries = self.disk.entries.values_mut();
                for entry in entries.filter(|entry| entry.inode == inode) {
                    (entry.content, entry.online) = (Some(content), None);
                    entry.strange = stood_for;
                }
                format!("disk: {path} is {content} without anybody's doing")
            }
        };
        self.note(&line);
    }

    /// The user opens a file, or says what of the drive is to be here.
    fn use_on_demand(&mut self) {
        let action = self.script.below(12);
        if let Some(other) = action.checked_sub(8) {
            return self.use_mark(other);
        }
        let line = if action < 3 {
            let ids: Vec<usize> = self
                .disk
                .entries
                .iter()
                .filter(|(_, entry)| entry.online.is_some())
                .map(|(id, _)| *id)
                .collect();
            if ids.is_empty() {
                return;
            }
            let id = ids[self.script.below(ids.len())];
            let path = self.disk.path(id);
            format!("disk: open {path}: {}", self.open(id))
        } else if action == 7 {
            if self.script.one_in(4) {
                self.engine.on_demand.on = !self.engine.on_demand.on;
            }
            format!("files on demand: {}", self.engine.on_demand.on)
        } else {
            let ids: Vec<String> = self.drive.items.keys().cloned().collect();
            if ids.is_empty() {
                return;
            }
            let id = RemoteId::new(&ids[self.script.below(ids.len())]);
            let below = self.drive.below(id.as_str());
            let wishes = &mut self.engine.on_demand;
            if action > 3 {
                // The later word holds for all that is in it.
                for id in below {
                    let id = RemoteId::new(&id);
                    wishes.fetch.remove(&id);
                    wishes.free.remove(&id);
                }
            }
            let line = format!("wish {action}: {id:?}");
            match action {
                3 => {
                    if !wishes.keep.remove(&id) {
                        wishes.keep.insert(id);
                    }
                }
                4 => {
                    wishes.free.remove(&id);
                    wishes.fetch.insert(id);
                }
                _ => {
                    wishes.fetch.remove(&id);
                    wishes.free.insert(id);
                }
            }
            line
        };
        self.note(&line);
    }

    /// A disk that fills a file in place goes on saying that it is whole and unchanged, as Windows does. So when
    /// the record of its coming was lost, the scan finds that out and tells the base. Nobody else could: the
    /// file has the size and the time it had while it was empty.
    fn tell_what_is_whole(&mut self) {
        if !self.disk.full {
            return;
        }
        let whole: Vec<(LocalFacts, Content)> = self
            .disk
            .entries
            .iter()
            .filter(|(_, entry)| entry.strange.is_none())
            .filter_map(|(id, entry)| Some((self.disk.facts(*id), entry.content?)))
            .collect();
        for base in self.engine.base.values_mut() {
            let found = whole.iter().find(|(facts, _)| *facts == base.local);
            if base.online.is_some()
                && let Some((_, content)) = found
            {
                (base.local_hash, base.online) = (Some(hash(*content)), None);
            }
        }
    }

    /// The marks of some online-only files get lost, on a disk where nothing else is known of them. Only
    /// for one cycle, and not while the drive's ids or a resync could take the base away: nobody can tell
    /// an empty file without a mark and without a base from a new one.
    fn lose_marks(&mut self) {
        let is_told_apart = !self.disk.old && !self.disk.full && !self.odd && !self.bare;
        if !is_told_apart || self.engine.resync.is_some() || self.engine.cursor.is_none() {
            return;
        }
        let ids: Vec<usize> = self.disk.entries.keys().copied().collect();
        for id in ids {
            let is_known = self.disk.mark(id).is_some_and(|mark| {
                let base = self.engine.base.get(&mark.id);
                base.is_some_and(|base| {
                    base.online.as_ref() == Some(&mark.version)
                        && base.local.identity == self.disk.facts(id).identity
                })
            });
            if is_known
                && self.script.one_in(4)
                && let Some(entry) = self.disk.entries.get_mut(&id)
            {
                entry.bare = true;
            }
        }
    }

    fn find_marks(&mut self) {
        for entry in self.disk.entries.values_mut() {
            entry.bare = false;
        }
    }

    /// The user deletes what they were told stands for nothing, or for nothing that is still there; whether
    /// there was any.
    fn tidy(&mut self) -> bool {
        let unknown = std::mem::take(&mut self.unknown);
        let mut is_changed = false;
        for id in unknown {
            if self.disk.entries.contains_key(&id) {
                let path = self.disk.path(id);
                self.delete_here(id);
                self.note(&format!("disk: delete {path}, which stands for nothing"));
                is_changed = true;
            }
        }
        is_changed
    }

    /// What stands for an item that is online only from now on.
    fn mark_of(&self, id: &str) -> Option<Mark> {
        let item = self.describe(id);
        Some(Mark {
            id: id.to_owned(),
            version: item.version()?,
            content: self.drive.items[id].content,
            size: item.size.filter(|_| self.disk.full).unwrap_or(0),
        })
    }

    /// Whether a file is here in a folder that is left out, synced in there, and as the drive has it.
    fn is_spared(&self, entry: usize, content: Content) -> bool {
        let is_left_out = |id: &str| self.engine.excluded.iter().any(|other| is_same(other, id));
        let mut above = entry;
        while above != 0
            && !self
                .synced_as(above)
                .any(|item| is_left_out(item.id.as_str()))
        {
            above = self.disk.entries[&above].parent;
        }
        above != 0
            && self.synced_as(entry).any(|item| {
                let id = item.id.as_str();
                let has_it = self.drive.items.get(id);
                let mut folder = &item.parent;
                // The base is a tree.
                while !is_left_out(folder.as_str())
                    && let Some(known) = self.engine.base.get(folder)
                {
                    folder = &known.parent;
                }
                // What the engine moves out of the folder now, since the drive did, may be deleted
                // here before it has moved: nothing tells that from a moment later.
                let mut there = id;
                while !is_left_out(there)
                    && let Some(known) = self.drive.items.get(there)
                {
                    there = &known.parent;
                }
                has_it.is_some_and(|known| known.content == content)
                    && is_left_out(folder.as_str())
                    && (!self.busy || is_left_out(there))
            })
    }

    /// The user no longer syncs a folder, or syncs it again.
    fn choose(&mut self, id: &str) {
        if self.engine.excluded.remove(id) {
            let now = self.drive.tick();
            self.engine.returned.insert(id.to_owned(), now);
        } else {
            self.engine.excluded.insert(id.to_owned());
        }
    }

    /// While the engine is paused a folder is left out, a part of it is deleted or moved here, and it is
    /// chosen again; perhaps not at once, or only for another one.
    fn change_a_choice(&mut self) -> Result<(), String> {
        let folders: Vec<String> = self
            .engine
            .base
            .values()
            .filter(|item| item.kind == Kind::Folder)
            .map(|item| item.id.as_str().to_owned())
            .filter(|id| self.drive.is_folder(id) && !self.engine.excluded.contains(id))
            .collect();
        if folders.is_empty() {
            return Ok(());
        }
        let folder = folders[self.script.below(folders.len())].clone();
        self.choose(&folder);
        self.note(&format!("left out {folder}"));
        for _ in 0..=self.script.below(3) {
            let known = self.engine.base.get(&RemoteId::new(&folder));
            let inode = known.map(|item| item.local.identity.inode);
            let mut entries = self.disk.entries.iter();
            let here = entries.find(|(id, entry)| **id != 0 && Some(entry.inode as u64) == inode);
            if let Some(here) = here.map(|(id, _)| *id)
                && self.script.one_in(2)
            {
                let mut inside = self.disk.below(here);
                inside.push(here);
                let picked = inside[self.script.below(inside.len())];
                let path = self.disk.path(picked);
                let gone = self.delete_here(picked);
                self.note(&format!("disk: delete {path} with {gone:?}, left out"));
            } else {
                self.users(2);
            }
            if self.script.one_in(6) {
                self.cycle()?;
            }
            if self.script.one_in(3) {
                // Undone, or changed once more.
                self.choose(&folder);
                self.note(&format!("chosen or left out {folder}"));
            }
        }
        if self.engine.excluded.contains(&folder) && !self.script.one_in(4) {
            self.choose(&folder);
            self.note(&format!("chosen again {folder}"));
        }
        Ok(())
    }

    /// Forgets what is missing in folders that are left out, or were; whether the plan may be made: not
    /// when a folder was chosen again after the disk was looked at.
    fn forget_missing(
        &mut self,
        remote: &RemoteTree,
        local: &LocalTree,
        seen: &BTreeMap<String, u64>,
    ) -> Result<bool, String> {
        if self.bug == Bug::LeftOutIsDeleted {
            self.engine.returned.clear();
            return Ok(true);
        }
        let base = Base::new(
            self.engine.binding.clone(),
            self.engine.base.values().cloned().collect(),
        )
        .map_err(|error| error.to_string())?;
        let returned: HashSet<RemoteId> = seen.keys().map(|id| RemoteId::new(id)).collect();
        let resync = self.engine.resync;
        let missing = crate::not_deleted(&base, remote, local, &returned, resync, &self.names());
        if !missing.is_empty() {
            self.note(&format!("engine: missing, not deleted: {missing:?}"));
        }
        self.done.forgotten += missing.len();
        for id in &missing {
            // One with the mark was about to be deleted by the engine when a crash came, before that was counted.
            if let Some(item) = self.engine.base.remove(id)
                && let Some(side) = item.removing
                && item.kind == Kind::File
                && self.bug != Bug::DeletionsForgotten
            {
                self.engine.lately.push((self.cycles, side, 1));
            }
        }
        let known = |id: &String, when: &u64| seen.get(id) == Some(when);
        let is_known = self
            .engine
            .returned
            .iter()
            .all(|(id, when)| known(id, when));
        if local.complete {
            // A crash before this only has it done again.
            if !self.quiet && !seen.is_empty() && self.script.one_in(8) {
                self.done.crashes += 1;
                return Ok(false);
            }
            self.engine.returned.retain(|id, when| !known(id, when));
        }
        Ok(is_known || !local.complete)
    }

    /// One change by somebody at the drive.
    fn use_drive(&mut self) {
        let folders = self.drive.folders();
        let folder = folders[self.script.below(folders.len())].clone();
        let ids: Vec<String> = self.drive.items.keys().cloned().collect();
        let action = self.script.below(10);
        let picked = (!ids.is_empty()).then(|| ids[self.script.below(ids.len())].clone());
        let name = self.user_name(false);
        let free = !self.drive.taken(&folder, &name, None);
        let hashed = !self.bare || self.script.one_in(2);
        let line = match (action, picked) {
            (0 | 1, _) | (_, None) if free => {
                let content = self.new_content();
                let id = self.drive.add(&folder, &name, Some(content), hashed);
                if self.meddling && self.script.one_in(2) {
                    self.drive.change(&id, true, |item| item.altered = true);
                }
                format!("drive: new {name} = {content} as {id} in {folder}")
            }
            (2, _) if free => {
                let id = self.drive.add(&folder, &name, None, true);
                if self.odd && self.script.one_in(4) {
                    self.drive
                        .change(&id, true, |item| item.kind = RemoteKind::Other);
                }
                format!("drive: new folder {name} as {id} in {folder}")
            }
            (3 | 4, Some(id)) if self.drive.items[&id].kind == RemoteKind::File => {
                let content = self.new_content();
                self.let_go.insert(self.drive.items[&id].content);
                if action == 3 {
                    self.drive.change(&id, true, |item| item.content = content);
                } else {
                    // Saved by deleting and creating.
                    let old = self.drive.items[&id].clone();
                    self.drive.remove(&id, self.personal);
                    self.drive
                        .add(&old.parent, &old.name, Some(content), hashed);
                }
                format!("drive: edit {id} = {content} ({action})")
            }
            (5, Some(id)) => {
                let gone = self.drive.remove(&id, self.personal);
                self.let_go.extend(&gone);
                format!("drive: delete {id} with {gone:?}")
            }
            (6 | 7, Some(id))
                if !self.drive.inside(&folder, &id)
                    && !self.drive.taken(&folder, &name, Some(&id)) =>
            {
                self.drive.change(&id, false, |item| {
                    item.parent.clone_from(&folder);
                    item.name.clone_from(&name);
                });
                format!("drive: move {id} to {}", self.drive.path(&id))
            }
            (8, Some(id)) => {
                let other = ids[self.script.below(ids.len())].clone();
                if self.drive.inside(&id, &other) || self.drive.inside(&other, &id) {
                    return;
                }
                let (a, b) = (
                    self.drive.items[&id].clone(),
                    self.drive.items[&other].clone(),
                );
                for (id, place) in [(&id, b), (&other, a)] {
                    self.drive.change(id, false, |item| {
                        (item.parent, item.name) = (place.parent, place.name);
                    });
                }
                format!("drive: swap {id} {other}")
            }
            (9, Some(id)) if self.odd && self.drive.is_folder(&id) => {
                self.choose(&id);
                format!("exclude or include {id}")
            }
            _ => return,
        };
        self.note(&line);
    }

    fn users(&mut self, most: usize) {
        if self.quiet {
            return;
        }
        for _ in 0..self.script.below(most + 1) {
            if self.online && self.script.one_in(3) {
                self.use_on_demand();
            } else if self.script.one_in(2) {
                self.use_disk();
            } else {
                self.use_drive();
            }
        }
    }

    fn describe(&self, id: &str) -> RemoteItem {
        let item = &self.drive.items[id];
        let file = item.kind == RemoteKind::File;
        RemoteItem {
            id: RemoteId::new(id),
            parent: Some(RemoteId::new(&item.parent)),
            name: item.name.clone(),
            kind: item.kind,
            size: file.then(|| size(item.content) + u64::from(item.altered)),
            hash: (file && item.hashed).then(|| {
                if item.altered {
                    Hash::new(&format!("described{}", item.content))
                } else {
                    hash(item.content)
                }
            }),
            etag: Some(item.etag.to_string().into()),
            ctag: (!self.bare).then(|| item.ctag.to_string().into()),
            existence: Existence::Present,
            excluded: false,
            skipped: false,
            link: false,
            pinned: false,
        }
    }

    /// Brings what the engine knows of the drive up to date: with the changes, or by listing all
    /// of it, which may leave things out and takes its time.
    fn read_drive(&mut self) {
        let is_bare = self.disk.entries.values().any(|entry| entry.bare);
        if !self.quiet && !is_bare && self.script.one_in(12) {
            self.engine.cursor = None;
            self.engine.resync = Some(if self.script.one_in(2) {
                Resync::ApplyDifferences
            } else {
                Resync::UploadDifferences
            });
            self.note("engine: resync");
        }
        let start = self.drive.clock;
        if let Some(cursor) = self.engine.cursor {
            let mut listed = BTreeSet::new();
            let changed: Vec<String> = self
                .drive
                .items
                .iter()
                .filter(|(_, item)| item.changed > cursor)
                .map(|(id, _)| id.clone())
                .collect();
            for id in changed {
                let item = self.describe(&id);
                self.engine.seen.insert(id.clone(), item);
                listed.insert(id);
            }
            for (id, (_, when)) in &self.drive.deleted {
                if *when > cursor
                    && let Some(seen) = self.engine.seen.get_mut(id)
                {
                    seen.existence = Existence::Deleted;
                    listed.insert(id.clone());
                }
            }
            // What was in a deleted folder and is not listed itself went with it, it seems.
            loop {
                let gone: Vec<String> = self
                    .engine
                    .seen
                    .iter()
                    .filter(|(id, item)| {
                        item.existence == Existence::Present
                            && !listed.contains(*id)
                            && item.parent.as_ref().is_some_and(|parent| {
                                self.engine
                                    .seen
                                    .get(parent.as_str())
                                    .is_some_and(|above| above.existence != Existence::Present)
                            })
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                if gone.is_empty() {
                    break;
                }
                for id in gone {
                    if let Some(item) = self.engine.seen.get_mut(&id) {
                        item.existence = Existence::Unlisted;
                    }
                }
            }
        } else {
            let mut listed: BTreeMap<String, RemoteItem> = BTreeMap::new();
            let ids: Vec<String> = self.drive.items.keys().cloned().collect();
            let half = ids.len() / 2;
            for (place, id) in ids.iter().enumerate() {
                if place == half {
                    self.users(2);
                }
                let left_out = !self.quiet && self.script.one_in(8);
                if self.drive.items.contains_key(id) && !left_out {
                    let item = self.describe(id);
                    listed.insert(id.clone(), item);
                }
            }
            for (id, item) in &mut self.engine.seen {
                if !listed.contains_key(id) && item.existence == Existence::Present {
                    item.existence = Existence::Unlisted;
                }
            }
            self.engine.seen.extend(listed);
        }
        self.engine.cursor = Some(start);
    }

    fn remote_tree(&mut self) -> RemoteTree {
        let mut items: Vec<RemoteItem> = self.engine.seen.values().cloned().collect();
        for item in &mut items {
            item.excluded = self.engine.excluded.contains(item.id.as_str());
            item.skipped = self.engine.skip && item.name.ends_with('~');
            if self.bug == Bug::TrustOmissions && item.existence == Existence::Unlisted {
                item.existence = Existence::Deleted;
            }
            if self.bug == Bug::MissingHashIsEqual
                && item.hash.is_none()
                && item.kind == RemoteKind::File
                && let Some(id) = self
                    .disk
                    .entries
                    .values()
                    .find(|entry| entry.name == item.name && entry.content.is_some())
            {
                item.hash = id.content.map(hash);
                item.size = id.content.map(size);
            }
        }
        // The order must not matter.
        if self.script.one_in(2) {
            items.reverse();
        }
        RemoteTree::new(&RemoteId::new(&self.drive.root), items, &self.names())
            .expect("ids are unique")
    }

    /// Scans the disk; also which entry is which file.
    fn scan(&mut self) -> Result<(LocalTree, Vec<usize>), String> {
        self.tell_what_is_whole();
        let mut scan = LocalTree::scan(self.disk.facts(0).identity);
        let mut files = vec![0];
        let mut next = 0;
        let mut refs = vec![LocalRef::ROOT];
        while let Some(folder) = files.get(next).copied() {
            let place = refs[next];
            next += 1;
            if !self.disk.is_folder(folder) || self.too_deep(folder) {
                continue;
            }
            let partial = !self.quiet && self.script.one_in(24);
            if partial && self.bug != Bug::TrustPartialScans {
                scan.incomplete(place);
            }
            for id in self.disk.children(folder) {
                if partial && self.script.one_in(2) {
                    continue;
                }
                let entry = self.disk.entries[&id].clone();
                let facts = self.disk.facts(id);
                let mark = self.disk.mark(id);
                let known = self
                    .engine
                    .hashes
                    .get(&id)
                    .filter(|(then, _)| *then == facts)
                    .map(|(_, content)| hash(*content));
                let added = scan
                    .add(
                        place,
                        LocalItem {
                            skipped: self.engine.skip && entry.name.ends_with('~'),
                            page: None,
                            online: mark.filter(|_| self.bug != Bug::MarksUnseen),
                            name: entry.name.into_bytes().into(),
                            kind: if entry.link {
                                LocalKind::Link
                            } else if self.too_deep(id) {
                                LocalKind::NotEntered
                            } else if entry.content.is_some() || entry.online.is_some() {
                                LocalKind::File
                            } else {
                                LocalKind::Folder
                            },
                            facts,
                            hash: if !self.quiet && self.script.one_in(32) {
                                if self.script.one_in(2) {
                                    LocalHash::Unreadable
                                } else {
                                    LocalHash::Open
                                }
                            } else {
                                known.map_or(LocalHash::Unknown, LocalHash::Known)
                            },
                        },
                    )
                    .expect("a folder that was added before");
                files.push(id);
                refs.push(added);
            }
        }
        let tree = scan.finish().map_err(|error| error.to_string())?;
        Ok((tree, files))
    }

    fn too_deep(&self, id: usize) -> bool {
        self.shallow && self.disk.is_folder(id) && self.disk.depth(id) >= 2
    }

    /// The base is a tree, whatever became of the steps. Folders may be missing from it.
    fn check_base(&self) -> Result<(), String> {
        let base = &self.engine.base;
        for item in base.values() {
            let mut above = &item.parent;
            for _ in 0..=base.len() {
                match base.get(above) {
                    Some(folder) => above = &folder.parent,
                    None => break,
                }
            }
            if base.contains_key(above) {
                return Err("the base has folders inside each other".to_owned());
            }
        }
        Ok(())
    }

    /// Whether an item goes because the user no longer syncs a folder the base has it in, or moved
    /// it here into one.
    fn is_chosen(&self, id: &RemoteId) -> bool {
        let identity = self.engine.base[id].local.identity;
        // As it was when the plan was made.
        let disk = &self.planned_disk;
        let mut here = disk
            .entries
            .keys()
            .copied()
            .find(|entry| disk.facts(*entry).identity == identity)
            .unwrap_or(0);
        while here != 0 {
            let identity = disk.facts(here).identity;
            let mut items = self.engine.base.values();
            // The excluded folder may have taken the place of another, and has its name.
            let entry = &disk.entries[&here];
            let mut excluded = self.planned.iter();
            if items.any(|item| item.local.identity == identity && self.is_below_chosen(&item.id))
                || excluded.any(|id| {
                    let known = self.planned_with.get(id);
                    known.is_some_and(|item| item.name == entry.name)
                })
            {
                return true;
            }
            here = entry.parent;
        }
        self.is_below_chosen(id)
    }

    fn is_below_chosen(&self, id: &RemoteId) -> bool {
        let mut above = id;
        loop {
            if self
                .planned
                .iter()
                .any(|id| stem(id) == stem(above.as_str()))
            {
                return true;
            }
            match self.engine.base.get(above) {
                Some(item) => above = &item.parent,
                // Its folder has left the base already, for that very reason.
                None => return *above != self.engine.binding.remote_root,
            }
        }
    }

    /// How many files a step deletes that nobody was asked about, and where.
    fn unasked(&self, step: &Step) -> Option<(Side, BTreeSet<RemoteId>)> {
        let side = match &step.action {
            Action::TrashLocal { .. } | Action::RemoveOnline { .. } => Side::Local,
            Action::DeleteRemote { .. } => Side::Remote,
            _ => return None,
        };
        let counts = |id: &&RemoteId| {
            let decided = self.engine.decisions.iter().any(|decision| {
                decision.side == side && decision.id == **id && decision.choice == Choice::Delete
            });
            let chosen = matches!(
                &step.action,
                Action::TrashLocal {
                    why: Why::Excluded,
                    ..
                } | Action::RemoveOnline {
                    why: Why::Excluded,
                    ..
                }
            ) && self.is_chosen(id);
            !decided && !chosen && self.engine.base[*id].kind == Kind::File
        };
        Some((
            side,
            step.base.remove.iter().filter(counts).cloned().collect(),
        ))
    }

    fn cycle(&mut self) -> Result<bool, String> {
        let is_through = self.one_cycle();
        self.busy = false;
        is_through
    }

    #[allow(clippy::too_many_lines, reason = "one plan from its input to its end")]
    fn one_cycle(&mut self) -> Result<bool, String> {
        self.cycles += 1;
        let recent = self.cycles.saturating_sub(WINDOW);
        self.engine.lately.retain(|(cycle, ..)| *cycle > recent);
        self.deleted.retain(|(cycle, ..)| *cycle > recent);
        self.read_drive();
        self.users(1);
        let returned = self.engine.returned.clone();
        let (local, files) = self.scan()?;
        self.busy = true;
        if !self.quiet && self.odd && self.script.one_in(16) {
            // A choice between the look at the disk and the one at the drive.
            let folders: Vec<String> = self.engine.excluded.iter().cloned().collect();
            if let Some(folder) = folders.first() {
                self.choose(folder);
                self.note(&format!("chosen again {folder}, late"));
            }
        }
        self.planned_disk.clone_from(&self.disk);
        let remote = self.remote_tree();
        if !self.forget_missing(&remote, &local, &returned)? {
            return Ok(false);
        }
        self.planned.clone_from(&self.engine.excluded);
        self.planned_with.clone_from(&self.engine.seen);
        self.planned_base.clone_from(&self.engine.base);
        self.users(2);
        let base = Base::new(
            self.engine.binding.clone(),
            self.engine.base.values().cloned().collect(),
        )
        .map_err(|error| error.to_string())?;
        let lately = |side| {
            let of_side = self
                .engine
                .lately
                .iter()
                .filter(|(_, other, _)| *other == side);
            of_side.map(|(.., files)| files).sum()
        };
        let base = base.deleted_lately(Lately {
            local: lately(Side::Local),
            remote: lately(Side::Remote),
        });
        let options = Options {
            mode: self.mode,
            limits: if self.bug == Bug::NoStops {
                Limits::new(90, 10_000)
            } else {
                Limits::new(60, 6)
            }
            .ok_or("limits")?,
            doubts_deletions: false,
            device: "laptop".to_owned(),
            date: "2026-12-22".to_owned(),
            resync: self.engine.resync,
            decisions: self.engine.decisions.clone(),
            asked: if self.bug == Bug::QuestionsForgotten {
                Vec::new()
            } else {
                self.engine.asked.clone()
            },
            path_limit: 4000,
            refused: HashSet::new(),
            awaits_hashes: false,
            on_demand: self.engine.on_demand.clone(),
        };
        let careless = self.bug == Bug::MovedOutForgotten;
        let names = self.names();
        let make = || plan_with(&base, &remote, &local, &options, &names, careless);
        let plan = make();
        if plan != make() {
            return Err("the same input gave two plans".to_owned());
        }
        self.done.plans += 1;
        let mut folders: Vec<_> = self
            .engine
            .base
            .values()
            .filter(|item| item.kind == Kind::Folder)
            .map(|item| item.local.identity.inode)
            .collect();
        folders.sort_unstable();
        if !self.disk.old && folders.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("two base items are one local folder".to_owned());
        }
        check_form(&plan)?;
        if !plan.is_empty() {
            let text = format!(
                "plan: stops {:?} questions {:?} fresh {}",
                plan.stops, plan.questions, plan.fresh_base
            );
            self.note(&text);
            let trees = format!(
                "here  {:?}\nthere {:?}",
                self.disk.tree(),
                self.drive.tree()
            );
            self.note(&trees);
            let base: Vec<_> = self
                .engine
                .base
                .values()
                .map(|item| {
                    (
                        &item.id,
                        &item.parent,
                        &item.name,
                        item.local.identity.inode,
                    )
                })
                .collect();
            self.note(&format!("base  {base:?}"));
        }
        if plan.fresh_base {
            self.engine.base.clear();
            self.engine.binding = Binding {
                remote_root: RemoteId::new(&self.drive.root),
                local_root: self.disk.facts(0).identity,
            };
        }
        if let Some(old) = &plan.old_root {
            let root = RemoteId::new(&self.drive.root);
            for item in self.engine.base.values_mut() {
                if item.parent == *old {
                    item.parent = root.clone();
                }
            }
            self.engine.binding.remote_root = root;
        }
        self.answer(&plan, &local, &files);
        if let Some(fault) = self.fault {
            return Err(fault.to_owned());
        }
        for id in &plan.wishes_done {
            self.engine.on_demand.fetch.remove(id);
            self.engine.on_demand.free.remove(id);
        }
        let settles = |step: &Step| {
            matches!(
                step.action,
                Action::RecordLocal { .. } | Action::RenewOnline { .. }
            )
        };
        if plan.withheld && !plan.steps.iter().all(settles) {
            return Err("a stopped plan has steps".to_owned());
        }
        self.see_reports(&plan, &files);
        self.count_deletions(&plan)?;
        self.execute(&plan, &remote, &local, &files)?;
        if plan.is_empty() && self.engine.resync.is_some() {
            self.engine.resync = None;
            return Ok(false);
        }
        if plan.is_empty() {
            // What stays only because of an answer needs it still, and so does what cannot be judged now.
            let is_open =
                |side: Side, id: &RemoteId| plan.still_asked.contains(&(side, id.clone()));
            let engine = &mut self.engine;
            engine
                .decisions
                .retain(|decided| is_open(decided.side, &decided.id));
            engine.asked.retain(|(side, id)| is_open(*side, id));
            // The question is over once only such files are left as stay because the user said so.
            let stays = |(side, id): &(Side, RemoteId)| {
                let is_online = (engine.base.get(id)).is_some_and(|item| item.online.is_some());
                let mut decided = engine.decisions.iter();
                *side == Side::Local
                    && is_online
                    && decided.any(|decided| {
                        (decided.side, &decided.id, decided.choice)
                            == (*side, id, Choice::BringBack)
                    })
            };
            if engine.asked.iter().all(stays) && std::mem::take(&mut engine.answered) {
                self.engine.lately.clear();
                self.deleted.clear();
            }
            let told: Vec<String> = plan
                .reports
                .iter()
                .map(|report| {
                    let id = report.local.map(|entry| files[entry.0 as usize]);
                    let here = id
                        .filter(|id| self.disk.entries.contains_key(id))
                        .map(|id| self.disk.path(id));
                    let there = report.remote.map(|item| remote.get(item).id.clone());
                    format!("{:?} {here:?} {there:?}", report.reason)
                })
                .collect();
            let (here, there) = (self.disk.tree(), self.drive.tree());
            self.note(&format!(
                "at rest: {told:?} excluded {:?}\nhere  {here:?}\nthere {there:?}",
                self.engine.excluded
            ));
            self.reported = plan
                .reports
                .iter()
                .filter_map(|report| report.remote)
                .map(|item| remote.get(item).id.as_str().to_owned())
                .collect();
            self.reported_here = plan
                .reports
                .iter()
                .filter_map(|report| report.local)
                .map(|entry| files[entry.0 as usize])
                .collect();
            self.unknown = plan
                .reports
                .iter()
                .filter(|report| {
                    matches!(report.reason, Reason::OnlineUnknown | Reason::OnlineGone)
                })
                .filter_map(|report| report.local)
                .map(|entry| files[entry.0 as usize])
                .collect();
        }
        Ok(plan.is_empty() && self.engine.cursor.is_some())
    }

    /// Counts what is told of files that are online only.
    fn see_reports(&mut self, plan: &Plan, files: &[usize]) {
        for report in &plan.reports {
            let entry = report.local.map(|entry| files[entry.0 as usize]);
            let entry = entry.and_then(|entry| self.disk.entries.get(&entry));
            let is_strange = entry.is_some_and(|entry| entry.strange.is_some());
            match report.reason {
                Reason::OnlineUnknown if is_strange => self.done.broken += 1,
                Reason::OnlineGone => self.done.stayed += 1,
                _ => {}
            }
        }
    }

    fn answer(&mut self, plan: &Plan, local: &LocalTree, files: &[usize]) {
        // For longer than a deletion counts, now and then.
        let is_away = !self.quiet && (self.cycles / (WINDOW + 2)) % 3 == 1;
        for stop in &plan.stops {
            self.done.stops += 1;
            let files = stop.files.iter().map(|id| (stop.side, id.clone()));
            self.engine.asked.extend(files);
            if is_away {
                self.note("user: no answer yet");
                continue;
            }
            let choice = if stop.reason == StopReason::LooksEmpty || self.script.one_in(2) {
                Choice::BringBack
            } else {
                Choice::Delete
            };
            self.note(&format!("user: {choice:?}"));
            self.engine.answered = true;
            for id in &stop.files {
                self.engine
                    .decisions
                    .retain(|decision| (decision.side, &decision.id) != (stop.side, id));
                self.engine.decisions.push(Decision {
                    side: stop.side,
                    id: id.clone(),
                    choice,
                });
            }
        }
        for question in &plan.questions {
            match question {
                Question::Hash(entry) => {
                    if local.get(*entry).online.is_some() {
                        self.fault = Some("an online-only file was to be hashed");
                    }
                    let id = files[entry.0 as usize];
                    if let Some(content) =
                        self.disk.entries.get(&id).and_then(|entry| entry.content)
                        && self.disk.facts(id) == local.get(*entry).facts
                    {
                        self.engine
                            .hashes
                            .insert(id, (self.disk.facts(id), content));
                    }
                }
                Question::Exists(id) => {
                    self.done.asked += 1;
                    let id = id.as_str();
                    if self.drive.items.contains_key(id) {
                        let item = self.describe(id);
                        self.engine.seen.insert(id.to_owned(), item);
                        self.engine.cursor = None;
                    } else {
                        let gone = RemoteItem {
                            id: RemoteId::new(id),
                            parent: None,
                            name: String::new(),
                            kind: RemoteKind::File,
                            size: None,
                            hash: None,
                            etag: None,
                            ctag: None,
                            existence: Existence::NotFound,
                            excluded: false,
                            skipped: false,
                            link: false,
                            pinned: false,
                        };
                        self.engine
                            .seen
                            .entry(id.to_owned())
                            .or_insert(gone)
                            .existence = Existence::NotFound;
                    }
                }
            }
        }
    }

    /// The safety limits, counted again without the planner.
    fn count_deletions(&self, plan: &Plan) -> Result<(), String> {
        let files = self.engine.base.values();
        let files = files.filter(|item| item.kind == Kind::File).count();
        // What was deleted before a crash and came back.
        let back = |id: &&RemoteId| {
            plan.steps
                .iter()
                .any(|step| step.base.forget.as_ref() == Some(*id))
        };
        // One item counts once, though a crash made it go again.
        let lately = |side: Side| -> BTreeSet<RemoteId> {
            let of_side = self.deleted.iter().filter(|(_, other, _)| *other == side);
            let ids = of_side.flat_map(|(.., ids)| ids);
            ids.filter(|id| !back(id)).cloned().collect()
        };
        let counted: usize = self.engine.lately.iter().map(|(.., files)| files).sum();
        let before = files + counted.max(lately(Side::Local).len() + lately(Side::Remote).len());
        for side in [Side::Local, Side::Remote] {
            let now = plan.steps.iter().filter_map(|step| self.unasked(step));
            let now: BTreeSet<RemoteId> = now
                .filter(|(other, _)| *other == side)
                .flat_map(|(_, files)| files)
                .collect();
            let is_asked = |id: &&RemoteId| {
                let mut asked = self.engine.asked.iter();
                asked.any(|(other, asked)| (*other, asked) == (side, *id))
            };
            if let Some(id) = now.iter().find(is_asked) {
                return Err(format!(
                    "{id:?} is deleted while the user is asked about it"
                ));
            }
            let deleted = now.union(&lately(side)).count();
            if !now.is_empty() && (deleted > 6 || deleted * 100 > before * 60) {
                return Err(format!(
                    "{deleted} of {before} files deleted without asking: {:?} {:?} {:?}",
                    self.deleted, self.engine.lately, plan.steps
                ));
            }
        }
        Ok(())
    }

    fn execute(
        &mut self,
        plan: &Plan,
        remote: &RemoteTree,
        local: &LocalTree,
        files: &[usize],
    ) -> Result<(), String> {
        let mut synced_with = BTreeMap::new();
        for item in self.engine.base.values() {
            *synced_with.entry(item.local.identity.inode).or_insert(0) += 1;
        }
        let mut run = Run {
            synced_with,
            remote,
            local,
            files,
            made: vec![None; plan.steps.len()],
            etags: BTreeMap::new(),
        };
        let mut done = vec![false; plan.steps.len()];
        let mut left: Vec<usize> = (0..plan.steps.len()).collect();
        loop {
            // Any step may be next that waits for no other.
            let ready: Vec<usize> = (0..left.len())
                .filter(|place| {
                    let after = &plan.steps[left[*place]].after;
                    after.iter().all(|other| done[other.0 as usize])
                })
                .collect();
            if ready.is_empty() {
                break;
            }
            self.order ^= self.order << 13;
            self.order ^= self.order >> 7;
            self.order ^= self.order << 17;
            let next = usize::try_from(self.order >> 40).unwrap_or(0) % ready.len();
            let place = left.remove(ready[next]);
            let step = &plan.steps[place];
            if self.script.one_in(8) {
                self.users(1);
            }
            self.done.steps += 1;
            let before = self.mode != Mode::TwoWay;
            let drive = before.then(|| self.drive.tree());
            let counted = self.deleted.len();
            let end = self.step(&mut run, place, step);
            if matches!(end, End::Refused) {
                self.deleted.truncate(counted);
                self.mark(&step.base.remove, None);
            }
            let word = match end {
                End::Done => "done",
                End::Refused => "refused",
                End::Crashed => "crash",
            };
            self.note(&format!(
                "step {place}: {word}: {:?} {:?}",
                step.action, step.base
            ));
            if drive.is_some_and(|drive| drive != self.drive.tree()) {
                return Err("download-only changed the drive".to_owned());
            }
            if let Some(fault) = self.fault {
                return Err(fault.to_owned());
            }
            self.check_contents()?;
            self.check_base()?;
            if self.settled && matches!(end, End::Refused) {
                return Err("a step was refused though nothing changed".to_owned());
            }
            match end {
                End::Done => done[place] = true,
                End::Refused => {
                    self.done.refused += 1;
                    if self.quiet {
                        // Something is not as it expected, so it looks again.
                        self.engine.cursor = None;
                    }
                }
                End::Crashed => {
                    self.done.crashes += 1;
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn check_contents(&self) -> Result<(), String> {
        let here = self.disk.entries.values().filter_map(|entry| entry.content);
        let there = self.drive.items.values().map(|item| item.content);
        let kept: BTreeSet<Content> = here.chain(there).collect();
        let first = if self.online { ONLINE } else { 0 };
        match (first + 1..=self.contents)
            .find(|content| !self.let_go.contains(content) && !kept.contains(content))
        {
            Some(lost) => Err(format!("content {lost} is lost")),
            None => Ok(()),
        }
    }

    fn holds(&self, run: &Run<'_>, step: &Step, check: &Check) -> bool {
        let as_scanned = |entry: LocalRef| {
            let id = run.files[entry.0 as usize];
            self.disk.entries.contains_key(&id) && {
                let (now, then) = (self.disk.facts(id), run.local.get(entry));
                let is_folder = self.disk.is_folder(id);
                now.identity == then.facts.identity
                    && is_folder == (then.kind == LocalKind::Folder)
                    && self.disk.entries[&id].link == (then.kind == LocalKind::Link)
                    && (is_folder || now == then.facts)
                    && self.disk.mark(id) == then.online
            }
        };
        let as_seen = |item: RemoteRef| {
            let seen = run.remote.get(item);
            let id = seen.id.as_str();
            self.drive.items.get(id).is_some_and(|now| {
                let expected = run.etags.get(id).copied();
                expected.map_or_else(
                    || seen.etag.as_deref() == Some(&*now.etag.to_string()),
                    |etag| etag == now.etag,
                )
            })
        };
        match check {
            Check::LocalAsScanned(entry, path) => {
                as_scanned(*entry)
                    && self.disk.find(&path.path()) == Some(run.files[entry.0 as usize])
            }
            Check::LocalFree(path) => {
                let found = self.disk.find(&path.path());
                // It may be there itself, with another spelling of the name.
                found.is_none_or(|found| {
                    matches!(&step.action, Action::MoveLocal { local, .. }
                        if run.files[local.0 as usize] == found)
                })
            }
            Check::LocalHoldsOnly(entry, contents) => {
                self.bug == Bug::FoldersUnseen || {
                    let id = run.files[entry.0 as usize];
                    let now: BTreeSet<usize> = self.disk.below(id).into_iter().collect();
                    let then: BTreeSet<usize> = contents
                        .iter()
                        .map(|entry| run.files[entry.0 as usize])
                        .collect();
                    now == then && contents.iter().all(|entry| as_scanned(*entry))
                }
            }
            Check::RemoteAsSeen(item) => as_seen(*item),
            Check::RemoteGone(id) => {
                self.bug == Bug::TrustOmissions || !self.drive.items.contains_key(id.as_str())
            }
            Check::RemoteHoldsOnly(item, contents) => {
                self.bug == Bug::FoldersUnseen || {
                    let id = run.remote.get(*item).id.as_str();
                    let now: BTreeSet<String> = self.drive.below(id).into_iter().collect();
                    let then: BTreeSet<String> = contents
                        .iter()
                        .map(|item| run.remote.get(*item).id.as_str().to_owned())
                        .collect();
                    now == then && contents.iter().all(|item| as_seen(*item))
                }
            }
            // The call itself makes certain of it.
            Check::RemoteNameFree => true,
            Check::LocalStillAbsent(path, identity) => {
                let is_it = |facts: &LocalFacts| facts.identity == *identity;
                let told = run.local.items.iter().skip(1);
                let told = told
                    .filter(|entry| entry.kind != LocalKind::Link && is_it(&entry.facts))
                    .count();
                // The item itself is one of them.
                let items = self.engine.base.values();
                let items = items.filter(|item| is_it(&item.local)).count();
                let found = self.disk.find(&path.path());
                told < items.max(1) && found.is_none_or(|found| !is_it(&self.disk.facts(found)))
            }
            Check::ContentMatches(entry, item) => {
                let id = run.files[entry.0 as usize];
                let here = self.disk.entries.get(&id).and_then(|entry| entry.content);
                here.is_some() && run.remote.get(*item).hash == here.map(hash)
            }
            Check::ContentIs(entry, expected) => {
                let id = run.files[entry.0 as usize];
                let here = self.disk.entries.get(&id).and_then(|entry| entry.content);
                here.map(hash).as_ref() == Some(expected)
            }
            Check::BaseAsPlanned(id, before) => {
                self.bug == Bug::RecordsStale
                    || self.is_as_planned(id, before) && self.has_its_mark(run, step)
            }
        }
    }

    /// Whether the base says what it said when the plan was made.
    fn is_as_planned(&self, id: &RemoteId, before: &Before) -> bool {
        let now = self.engine.base.get(id);
        match before {
            Before::Any => true,
            Before::Absent => now.is_none(),
            Before::Is(then) => now.is_some_and(|now| {
                (now.local, &now.local_hash, &now.online)
                    == (then.local, &then.local_hash, &then.online)
            }),
        }
    }

    /// Whether a file that was scanned with a mark still has it, for a step that only records that.
    fn has_its_mark(&self, run: &Run<'_>, step: &Step) -> bool {
        let (Action::Record { local, .. } | Action::RecordLocal { local }) = &step.action else {
            return true;
        };
        let then = &run.local.get(*local).online;
        let id = run.files[local.0 as usize];
        then.is_none() || self.disk.entries.contains_key(&id) && self.disk.mark(id) == *then
    }

    /// A program opens the file of a step that marks or removes it, and writes to it, after the checks. The
    /// engine holds the file and looks once more, so then it does nothing; whether it goes on.
    fn is_held(&mut self, run: &Run<'_>, step: &Step) -> bool {
        let (local, bug) = match &step.action {
            Action::RenewOnline { local, .. } => (*local, Bug::RenewsUnchecked),
            Action::RemoveOnline { local, .. } => (*local, Bug::RemovesUnchecked),
            Action::FreeSpace { local, .. } => (*local, Bug::FreesUnchecked),
            _ => return true,
        };
        if !self.online || self.quiet || !self.script.one_in(4) {
            return true;
        }
        let id = run.files[local.0 as usize];
        if self.disk.entries.contains_key(&id) {
            self.write_in_place(id);
        }
        self.bug == bug
            || self.bug == Bug::NoChecks
            || step
                .checks()
                .iter()
                .all(|check| self.holds(run, step, check))
    }

    /// The base says of no file that it is online only after a program has written to it.
    fn check_mark(&mut self, step: &Step, run: &Run<'_>) {
        let (Action::Record { local, .. } | Action::RecordLocal { local }) = &step.action else {
            return;
        };
        let id = run.files[local.0 as usize];
        let is_written = self
            .disk
            .entries
            .get(&id)
            .is_some_and(|entry| entry.content.is_some());
        if is_written && step.base.before != Before::Any && run.local.get(*local).online.is_some() {
            self.fault = Some("a mark was recorded that a program had taken away");
        }
    }

    fn folder(&self, path: &LocalPath) -> Option<usize> {
        self.disk
            .find(&path.folder)
            .filter(|folder| self.disk.is_folder(*folder))
    }

    #[allow(clippy::too_many_lines)] // One arm for each action.
    fn step(&mut self, run: &mut Run<'_>, place: usize, step: &Step) -> End {
        if !self.quiet && self.script.one_in(48) {
            return End::Crashed;
        }
        let is_unchecked =
            self.bug == Bug::FreesUnchecked && matches!(step.action, Action::FreeSpace { .. });
        if self.bug != Bug::NoChecks
            && !is_unchecked
            && !step
                .checks()
                .iter()
                .all(|check| self.holds(run, step, check))
        {
            return End::Refused;
        }
        if !self.quiet && self.script.one_in(48) {
            // These only write the database: when that fails, nothing more may be done.
            return match &step.action {
                Action::Record { .. } | Action::Forget | Action::RecordLocal { .. } => End::Crashed,
                _ => End::Refused,
            };
        }
        // Without birth times a file that was moved cannot be told from a new one; nor can the one
        // of two items be told that a moved file belongs to, when both were synced with it.
        let unedited = matches!(&step.action, Action::KeepBoth { local, remote, .. }
            if !self.disk.old && self.engine.resync != Some(Resync::UploadDifferences)
                && self.engine.base.get(&run.remote.get(*remote).id)
                    .is_some_and(|base| base.local == run.local.get(*local).facts
                        && run.synced_with.get(&base.local.identity.inode) == Some(&1)));
        // Written down before the step acts.
        if let Some(id) = &step.base.forget
            && (self.bug != Bug::ForgetsLate || step.action == Action::Forget)
        {
            self.engine.base.remove(id);
            self.came_back(id);
        }
        if (self.bug != Bug::ForgetsLate || matches!(step.action, Action::RecordLocal { .. }))
            && let (Some(adopt), Some(id)) = (&step.base.adopt, &step.id)
            && let Some(base) = self.engine.base.get_mut(id)
        {
            base.local = adopt.local;
            base.local_hash.clone_from(&adopt.local_hash);
            base.online.clone_from(&adopt.online);
        }
        if let Action::MoveLocal {
            interim: true,
            local,
            to,
            ..
        } = &step.action
        {
            let identity = run.local.get(*local).facts.identity;
            self.interim(
                step,
                Side::Local,
                &to.name.to_string_lossy(),
                Some(identity),
            );
        }
        if let Action::MoveRemote {
            interim: true,
            name,
            ..
        } = &step.action
        {
            self.interim(step, Side::Remote, name, None);
        }
        let side = match &step.action {
            Action::TrashLocal { .. } | Action::RemoveOnline { .. } => Side::Local,
            _ => Side::Remote,
        };
        // Forgetting what an earlier step deleted leaves the mark of that one.
        if self.bug != Bug::DeletesUnmarked && step.action != Action::Forget {
            self.mark(&step.base.remove, Some(side));
        }
        if !self.quiet && self.script.one_in(48) {
            return End::Crashed;
        }
        if !self.quiet
            && self.script.one_in(48)
            && !matches!(
                step.action,
                Action::Record { .. } | Action::Forget | Action::RecordLocal { .. }
            )
        {
            return End::Refused;
        }
        if !self.is_held(run, step) {
            return End::Refused;
        }
        self.check_mark(step, run);
        self.check_deletion(step, run);
        self.check_online(step, run);
        self.deleted.extend(
            self.unasked(step)
                .map(|(side, files)| (self.cycles, side, files)),
        );
        let now = i64::try_from(self.drive.tick()).unwrap_or(0);
        let remote_id = |item: RemoteRef| run.remote.get(item).id.as_str().to_owned();
        let file = |entry: LocalRef| run.files[entry.0 as usize];
        // What the step was about, for the base: the local entry and the remote id.
        let mut pair: Option<(usize, String)> = None;
        match &step.action {
            Action::Forget => {}
            // The base has it by now.
            Action::RecordLocal { .. } => self.done.settled += 1,
            Action::CreateOnline { remote, to } => {
                let id = remote_id(*remote);
                let Some(folder) = self.folder(to) else {
                    return End::Refused;
                };
                let name = to.name.to_string_lossy();
                if !self.drive.items.contains_key(&id) || self.disk.child(folder, &name).is_some() {
                    return End::Refused;
                }
                let made = self.disk.add(folder, &name, None, now);
                let mark = self.mark_of(&id);
                if let Some(entry) = self.disk.entries.get_mut(&made) {
                    entry.online = mark;
                }
                self.done.shown += 1;
                pair = Some((made, id));
            }
            Action::RenewOnline { remote, local, .. }
            | Action::Fetch { remote, local, .. }
            | Action::FreeSpace { remote, local, .. } => {
                let (id, old) = (remote_id(*remote), file(*local));
                if !self.drive.items.contains_key(&id) || !self.disk.entries.contains_key(&old) {
                    return End::Refused;
                }
                let is_fetch = matches!(step.action, Action::Fetch { .. });
                let is_free = matches!(step.action, Action::FreeSpace { .. });
                match (is_fetch, is_free) {
                    (true, _) => self.done.fetched += 1,
                    (_, true) => self.done.freed += 1,
                    _ => self.done.renewed += 1,
                }
                let before = self.disk.entries[&old].clone();
                let content = is_fetch.then(|| self.drive.items[&id].content);
                // Nobody could tell what was there: it is kept when it is not what came.
                let is_aside = is_fetch && before.content.is_some() && before.content != content;
                let is_linked = |entry: &&Entry| entry.inode == before.inode;
                let is_shared = self.disk.entries.values().filter(is_linked).count() > 1;
                // Another file is put in its place, or it changes itself.
                let is_exchanged = (is_fetch || is_free) && (!self.disk.full || is_shared);
                let made = if let (true, Action::Fetch { copy, .. }) = (is_aside, &step.action) {
                    if self.disk.child(before.parent, copy).is_some() {
                        return End::Refused;
                    }
                    if let Some(entry) = self.disk.entries.get_mut(&old) {
                        entry.name.clone_from(copy);
                        entry.strange = None;
                    }
                    self.done.kept_aside += 1;
                    self.disk.add(before.parent, &before.name, None, now)
                } else if is_exchanged {
                    self.disk.entries.remove(&old);
                    self.disk.add(before.parent, &before.name, None, now)
                } else {
                    old
                };
                let mark = self.mark_of(&id).filter(|_| !is_fetch);
                if let Some(entry) = self.disk.entries.get_mut(&made) {
                    (entry.content, entry.online) = (content, mark);
                    (entry.bare, entry.strange, entry.mtime) = (false, None, now);
                }
                pair = Some((made, id));
            }
            Action::RemoveOnline { local, .. } => {
                self.disk.remove(file(*local));
                self.done.unshown += 1;
            }
            Action::Record { local, remote } => {
                // Exactly what was compared, whatever is there by now.
                let entry = run.local.get(*local);
                let here = match &entry.hash {
                    LocalHash::Known(hash) => Some(hash.clone()),
                    _ => None,
                };
                self.record(
                    step,
                    run,
                    (
                        entry.facts,
                        here,
                        entry.online.as_ref().map(|mark| mark.version.clone()),
                    ),
                    &run.remote.get(*remote).clone(),
                );
                return End::Done;
            }
            Action::CreateLocalFolder { remote, to } => {
                let Some(folder) = self.folder(to) else {
                    return End::Refused;
                };
                let name = to.name.to_string_lossy();
                if self.disk.child(folder, &name).is_some() {
                    return End::Refused;
                }
                let id = self.disk.add(folder, &name, None, now);
                pair = Some((id, remote_id(*remote)));
            }
            Action::Download { remote, to } => {
                let id = remote_id(*remote);
                let (Some(folder), Some(item)) = (self.folder(to), self.drive.items.get(&id))
                else {
                    return End::Refused;
                };
                let name = to.name.to_string_lossy();
                if self.disk.child(folder, &name).is_some() {
                    return End::Refused;
                }
                let made = self.disk.add(folder, &name, Some(item.content), now);
                pair = Some((made, id));
            }
            Action::MoveLocal { local, to, .. } => {
                let Some(folder) = self.folder(to) else {
                    return End::Refused;
                };
                let id = file(*local);
                let name = to.name.to_string_lossy();
                let holder = self.disk.child(folder, &name);
                if self.disk.inside(folder, id) || holder.is_some_and(|holder| holder != id) {
                    return End::Refused;
                }
                if let Some(entry) = self.disk.entries.get_mut(&id) {
                    entry.parent = folder;
                    entry.name = to.name.to_string_lossy().into_owned();
                }
            }
            Action::CreateRemoteFolder {
                local,
                parent,
                name,
                ..
            }
            | Action::Upload {
                local,
                parent,
                name,
                ..
            } => {
                let Some(parent) = run.folder(parent) else {
                    return End::Refused;
                };
                let id = file(*local);
                let Some(content) = self.disk.entries.get(&id).map(|entry| entry.content) else {
                    return End::Refused;
                };
                if !self.drive.is_folder(&parent)
                    || self.is_taken(&parent, name, None)
                    || !Names::default().fits_there(name.as_bytes(), false, false)
                {
                    return End::Refused;
                }
                let hashed = !self.bare || self.script.one_in(2);
                let made = self.drive.add(&parent, name, content, hashed);
                run.made[place] = Some(made.clone());
                pair = Some((id, made));
            }
            Action::MoveRemote {
                remote,
                parent,
                name,
                ..
            } => {
                let id = remote_id(*remote);
                let Some(item) = self.drive.items.get(&id) else {
                    return End::Refused;
                };
                let folder = match parent {
                    None => item.parent.clone(),
                    Some(parent) => match run.folder(parent) {
                        Some(parent) => parent,
                        None => return End::Refused,
                    },
                };
                if !self.drive.is_folder(&folder)
                    || self.is_taken(&folder, name, Some(&id))
                    || self.drive.inside(&folder, &id)
                {
                    return End::Refused;
                }
                self.drive.change(&id, false, |item| {
                    item.parent = folder;
                    item.name.clone_from(name);
                });
                run.etags.insert(id.clone(), self.drive.items[&id].etag);
            }
            Action::Replace {
                remote, local, at, ..
            }
            | Action::KeepBoth {
                remote, local, at, ..
            } => {
                let id = remote_id(*remote);
                let old = file(*local);
                let (Some(folder), Some(item)) = (self.folder(at), self.drive.items.get(&id))
                else {
                    return End::Refused;
                };
                let content = item.content;
                let name = at.name.to_string_lossy().into_owned();
                if let Action::KeepBoth { copy, .. } = &step.action {
                    if self.disk.entries.get(&old).and_then(|entry| entry.content) == Some(content)
                    {
                        pair = Some((old, id));
                    } else if self.bug == Bug::OverwriteConflicts {
                        self.disk.entries.remove(&old);
                    } else {
                        if self.disk.child(folder, copy).is_some() {
                            return End::Refused;
                        }
                        self.done.conflicts += 1;
                        if unedited {
                            self.fault = Some("a conflict of an unedited file");
                        }
                        if let Some(entry) = self.disk.entries.get_mut(&old) {
                            entry.name.clone_from(copy);
                        }
                        if !self.quiet && self.script.one_in(8) {
                            return End::Crashed;
                        }
                    }
                } else {
                    self.disk.entries.remove(&old);
                }
                if pair.is_none() {
                    if self.disk.child(folder, &name).is_some() {
                        return End::Refused;
                    }
                    let made = self.disk.add(folder, &name, Some(content), now);
                    pair = Some((made, remote_id(*remote)));
                }
            }
            Action::Update { remote, local, .. } => {
                let id = remote_id(*remote);
                let from = file(*local);
                let Some(content) = self.disk.entries.get(&from).and_then(|entry| entry.content)
                else {
                    return End::Refused;
                };
                if !self.drive.items.contains_key(&id) {
                    return End::Refused;
                }
                let old = self.drive.items[&id].content;
                if old != content {
                    if self.spared.contains(&old) {
                        // The user put another file in the place of the one they deleted.
                        self.let_go.insert(old);
                    }
                    self.drive.change(&id, true, |item| item.content = content);
                    run.etags.insert(id.clone(), self.drive.items[&id].etag);
                }
                pair = Some((from, id));
            }
            Action::TrashLocal { local, .. } => {
                self.disk.remove(file(*local));
                self.done.trashed += 1;
            }
            Action::DeleteRemote { remote, .. } => {
                self.drive.remove(&remote_id(*remote), self.personal);
                self.done.recycled += 1;
            }
        }
        if !self.quiet && self.script.one_in(48) {
            return End::Crashed;
        }
        if let Some((entry, id)) = &pair
            && !(self.disk.entries.contains_key(entry) && self.drive.items.contains_key(id))
        {
            // Only without the checks: then the call itself fails.
            return End::Refused;
        }
        if let Some(side) = step.base.deleted {
            let is_file = |id: &&RemoteId| {
                self.engine
                    .base
                    .get(*id)
                    .is_some_and(|item| item.kind == Kind::File)
            };
            let ids: BTreeSet<RemoteId> =
                step.base.remove.iter().filter(is_file).cloned().collect();
            let files = ids.len();
            if step.action == Action::Forget {
                self.deleted.push((self.cycles, side, ids));
            }
            if self.bug != Bug::DeletionsForgotten {
                self.engine.lately.push((self.cycles, side, files));
            }
        }
        let is_forget = step.action == Action::Forget;
        if let Some(id) = step.base.replaces.as_ref().or(step
            .base
            .forget
            .as_ref()
            .filter(|_| is_forget))
        {
            // Deleted before a crash, but it came back, or is still here by another hard link.
            self.came_back(id);
        }
        for id in step.base.remove.iter().chain(&step.base.forget) {
            self.engine.base.remove(id);
        }
        if let Some((entry, id)) = pair {
            let facts = self.disk.facts(entry);
            let item = self.describe(&id);
            let here = self.disk.entries[&entry].content.map(hash);
            let online = self.disk.mark(entry).map(|mark| mark.version);
            self.record(step, run, (facts, here, online), &item);
            if matches!(step.action, Action::Upload { .. } | Action::Update { .. }) {
                self.meddle(&id);
            }
        } else if let (Some(id), Some((folder, name))) = (&step.id, &step.base.place)
            && let Some(folder) = run.folder(folder)
            && let Some(base) = self.engine.base.get_mut(id)
        {
            base.parent = RemoteId::new(&folder);
            base.name.clone_from(name);
            base.interim = None;
        }
        End::Done
    }

    /// The drive changes a file right after it was sent, sometimes.
    fn meddle(&mut self, id: &str) {
        if self.meddling && !self.quiet && self.script.one_in(3) {
            let content = self.new_content();
            let altered = self.script.one_in(2);
            self.let_go.insert(self.drive.items[id].content);
            self.drive.change(id, true, |item| {
                (item.content, item.altered) = (content, altered);
            });
            self.note(&format!("drive: makes {id} {content}"));
        }
    }

    /// What is online only is no content: it is not sent, kept as a version or put into a trash.
    fn check_online(&mut self, step: &Step, run: &Run<'_>) {
        let local = match &step.action {
            Action::Upload { local, .. }
            | Action::Update { local, .. }
            | Action::Replace { local, .. }
            | Action::KeepBoth { local, .. }
            | Action::TrashLocal { local, .. } => *local,
            _ => return,
        };
        let id = run.files[local.0 as usize];
        if self.disk.entries.contains_key(&id) && self.disk.holds_online(id) {
            self.fault = Some("an online-only file was taken for a content");
        }
    }

    /// What is deleted on one side because it was deleted on the other must really be gone there,
    /// even when its content would survive.
    fn check_deletion(&mut self, step: &Step, run: &Run<'_>) {
        let ids = &step.base.remove;
        match &step.action {
            Action::TrashLocal {
                why: Why::Excluded,
                local,
                ..
            }
            | Action::RemoveOnline {
                why: Why::Excluded,
                local,
                ..
            } => {
                if !self.may_leave(run.files[local.0 as usize]) {
                    self.fault = Some("what was moved out of an excluded folder goes to the trash");
                }
            }
            Action::TrashLocal {
                why: Why::Deleted, ..
            }
            | Action::RemoveOnline {
                why: Why::Deleted, ..
            } => {
                if ids
                    .iter()
                    .any(|id| self.drive.items.contains_key(id.as_str()))
                {
                    self.fault = Some("the drive still has what goes to the trash");
                }
            }
            // Without birth times a moved file is a deleted and a new one.
            Action::DeleteRemote { .. } if !self.disk.old => {
                let here = |id: &RemoteId| {
                    self.engine.base.get(id).is_some_and(|base| {
                        let identity = base.local.identity;
                        // Another item may be the same file, by another hard link.
                        let items = run.synced_with.get(&identity.inode).copied();
                        self.disk
                            .entries
                            .iter()
                            // Into a skipped folder is out of the sync folder.
                            .filter(|(id, entry)| {
                                let skipped =
                                    self.engine.skip && self.disk.path(**id).contains('~');
                                !entry.link && !skipped
                            })
                            .filter(|(entry, _)| {
                                // What was in a skipped folder then was as good as deleted.
                                self.planned_disk.entries.contains_key(entry)
                                    && !(self.engine.skip
                                        && self.planned_disk.path(**entry).contains('~'))
                                    && self.disk.facts(**entry).identity == identity
                            })
                            .count()
                            >= items.unwrap_or(1)
                    })
                };
                if ids.iter().any(here) {
                    self.fault = Some("this computer still has what goes to the recycle bin");
                }
            }
            _ => {}
        }
    }

    /// Whether something here was in a folder that is no longer synced, or was moved into one on the
    /// drive, when the plan was made: only that may go from here without having been deleted there.
    fn may_leave(&self, entry: usize) -> bool {
        let base = &self.planned_base;
        // An excluded folder that took the place of the one that was synced has another id.
        let replaced: BTreeSet<&str> = self
            .planned
            .iter()
            .filter(|id| !base.values().any(|item| is_same(item.id.as_str(), id)))
            .filter_map(|id| Some(self.planned_with.get(id)?.name.as_str()))
            .collect();
        let allowed: BTreeSet<usize> = base
            .values()
            .filter(|item| {
                self.is_chosen_itself(item.id.as_str())
                    || item.kind == Kind::Folder && replaced.contains(item.name.as_str())
                    || self.was_moved_in(item)
            })
            .flat_map(|item| self.places_here(&item.id, base.len()))
            .collect();
        let mut above = entry;
        while above != 0 {
            if allowed.contains(&above) {
                return true;
            }
            match self.planned_disk.entries.get(&above) {
                Some(known) => above = known.parent,
                None => return false,
            }
        }
        false
    }

    /// Whether this very folder was excluded when the plan was made.
    fn is_chosen_itself(&self, id: &str) -> bool {
        self.planned.iter().any(|other| is_same(other, id))
    }

    /// Whether the drive had an item in an excluded folder when the plan was made, as far as the
    /// engine knew; `None` when it did not know the way from the root to it.
    fn was_excluded(&self, id: &str) -> Option<bool> {
        let mut is_excluded = false;
        let mut above = id;
        for _ in 0..=self.planned_with.len() {
            if is_same(above, &self.drive.root) {
                return Some(is_excluded);
            }
            is_excluded |= self.is_chosen_itself(above);
            let mut known = self.planned_with.iter();
            let (_, known) = known
                .find(|(id, item)| item.existence == Existence::Present && is_same(id, above))?;
            above = known.parent.as_ref()?.as_str();
        }
        None
    }

    /// Whether somebody moved an item on the drive from a synced folder into an excluded one. A
    /// folder the base does not have proves nothing.
    fn was_moved_in(&self, item: &BaseItem) -> bool {
        let now = self.planned_with.get(item.id.as_str());
        let has_moved = now
            .and_then(|now| now.parent.as_ref())
            .is_some_and(|parent| !is_same(parent.as_str(), item.parent.as_str()));
        if !has_moved || self.was_excluded(item.id.as_str()) != Some(true) {
            return false;
        }
        // Where its folder is not there any more, the one that was in tells.
        let mut above = item.parent.as_str();
        for _ in 0..=self.planned_base.len() {
            if let Some(is_excluded) = self.was_excluded(above) {
                return !is_excluded;
            }
            match self.planned_base.get(&RemoteId::new(above)) {
                Some(folder) => above = folder.parent.as_str(),
                None => return false,
            }
        }
        false
    }

    /// Where an item of the base was here when the plan was made: what is the very file or folder,
    /// and what has its place.
    fn places_here(&self, id: &RemoteId, left: usize) -> Vec<usize> {
        let disk = &self.planned_disk;
        let Some(item) = self.planned_base.get(id) else {
            // The root, or a folder nobody knows any more.
            let is_root = is_same(id.as_str(), &self.drive.root);
            return if is_root { vec![0] } else { Vec::new() };
        };
        let entries = disk.entries.keys().copied();
        let mut found: Vec<usize> = entries
            .filter(|entry| {
                // A copied mark stands for its item as well as the first one does.
                disk.facts(*entry).identity == item.local.identity
                    || disk.mark(*entry).is_some_and(|mark| mark.id == item.id)
            })
            .collect();
        if left > 0 {
            let interim = item.interim.as_ref().map(|interim| interim.name.as_str());
            for folder in self.places_here(&item.parent, left - 1) {
                let names = std::iter::once(item.name.as_str()).chain(interim);
                found.extend(names.filter_map(|name| disk.child(folder, name)));
            }
        }
        found
    }

    fn came_back(&mut self, id: &RemoteId) {
        for (.., ids) in &mut self.deleted {
            ids.remove(id);
        }
    }

    fn mark(&mut self, ids: &[RemoteId], side: Option<Side>) {
        for id in ids {
            if let Some(base) = self.engine.base.get_mut(id) {
                base.removing = side;
            }
        }
    }

    fn interim(&mut self, step: &Step, side: Side, name: &str, identity: Option<Identity>) {
        self.done.interim += 1;
        if let Some(base) = step.id.as_ref().and_then(|id| self.engine.base.get_mut(id)) {
            base.interim = Some(Interim {
                side,
                name: name.to_owned(),
                identity,
            });
        }
    }

    /// Records an item both sides have now.
    fn record(
        &mut self,
        step: &Step,
        run: &Run<'_>,
        (local, here, online): (LocalFacts, Option<Hash>, Option<Version>),
        remote: &RemoteItem,
    ) {
        let old = step.base.replaces.as_ref().unwrap_or(&remote.id);
        let before = self.engine.base.remove(old);
        if let Some(old) = &step.base.replaces {
            for item in self.engine.base.values_mut() {
                if item.parent == *old {
                    item.parent = remote.id.clone();
                }
            }
        }
        let place =
            step.base.place.as_ref().and_then(|(folder, name)| {
                Some((RemoteId::new(&run.folder(folder)?), name.clone()))
            });
        let (parent, name, interim) = match (place, &before) {
            (Some((parent, name)), _) => (parent, name, None),
            (None, Some(before)) => (
                before.parent.clone(),
                before.name.clone(),
                before.interim.clone(),
            ),
            (None, None) => return,
        };
        let kind = if remote.kind == RemoteKind::Folder {
            Kind::Folder
        } else {
            Kind::File
        };
        let mut item = BaseItem {
            id: remote.id.clone(),
            parent,
            name,
            kind,
            size: remote.size,
            hash: remote.hash.clone(),
            etag: remote.etag.clone(),
            ctag: remote.ctag.clone(),
            local,
            local_hash: here
                .or_else(|| before.as_ref().and_then(|before| before.local_hash.clone()))
                .filter(|_| online.is_none()),
            altered: false,
            interim,
            removing: None,
            online,
        };
        if let (false, Some(before)) = (step.base.facts, before) {
            (item.size, item.hash) = (before.size, before.hash);
            (item.etag, item.ctag, item.local) = (before.etag, before.ctag, before.local);
            (item.local_hash, item.online) = (before.local_hash, before.online);
        }
        self.engine.base.insert(item.id.clone(), item);
    }

    /// Every id of the drive changes, the root's too.
    fn new_ids(&mut self) {
        let now = self.drive.tick();
        let new = |id: &str| format!("{id}n{now}");
        self.drive.root = new(&self.drive.root);
        let items = std::mem::take(&mut self.drive.items);
        for (id, mut item) in items {
            item.parent = new(&item.parent);
            self.drive.items.insert(new(&id), item);
        }
        self.engine.excluded = self.engine.excluded.iter().map(|id| new(id)).collect();
        let wishes = &mut self.engine.on_demand;
        for ids in [&mut wishes.keep, &mut wishes.fetch, &mut wishes.free] {
            *ids = ids
                .iter()
                .map(|id| RemoteId::new(&new(id.as_str())))
                .collect();
        }
        self.engine.cursor = None;
        self.engine.resync = Some(Resync::UploadDifferences);
        self.note("drive: every id is new");
    }

    /// Whether an item takes no part, for itself or for a folder it is in.
    fn is_out(&self, id: &str) -> bool {
        let mut above = id;
        while let Some(item) = self.drive.items.get(above) {
            if item.kind == RemoteKind::Other
                || self.engine.excluded.contains(above)
                || self.engine.skip && item.name.contains('~')
            {
                return true;
            }
            above = &item.parent;
        }
        false
    }

    /// Whether an entry here was reported, or a folder it is in.
    fn was_told(&self, entry: usize) -> bool {
        let mut above = entry;
        while above != 0 {
            // What is in the way of a remote item is told with that one.
            let path = self.disk.path(above);
            let is_path =
                |id: &String| self.drive.items.contains_key(id) && self.drive.path(id) == path;
            if self.reported_here.contains(&above) || self.reported.iter().any(is_path) {
                return true;
            }
            above = self.disk.entries[&above].parent;
        }
        false
    }

    /// Whether an item was synced, or a folder it is in below the root.
    fn is_known(&self, id: &str) -> bool {
        let mut above = id;
        while let Some(item) = self.drive.items.get(above) {
            let here = |known: &BaseItem| {
                stem(known.id.as_str()) == stem(above)
                    || known.parent.as_str() == item.parent && known.name == item.name
            };
            if self.engine.base.values().any(here) {
                return true;
            }
            above = &item.parent;
        }
        false
    }

    fn synced_as(&self, entry: usize) -> impl Iterator<Item = &BaseItem> {
        let identity = self.disk.facts(entry).identity;
        let items = self.engine.base.values();
        items.filter(move |item| item.local.identity == identity)
    }

    /// Whether an item was reported, or a folder it is in.
    fn is_in_told(&self, id: &str) -> bool {
        let mut above = id;
        while let Some(item) = self.drive.items.get(above) {
            if self.reported.contains(above) {
                return true;
            }
            above = &item.parent;
        }
        false
    }

    /// Whether something here that was told, itself or with a folder it is in, is the item or has
    /// its place.
    fn is_with_told(&self, id: &str) -> bool {
        let there = &self.drive.items[id];
        let path = self.drive.path(id);
        // The folder the item is in, wherever that is here.
        let is_folder = |entry: usize| {
            let mut items = self.synced_as(entry);
            entry == 0 && there.parent == self.drive.root
                || items.any(|item| is_same(item.id.as_str(), &there.parent))
        };
        self.disk.entries.iter().any(|(entry, known)| {
            *entry != 0
                && self.was_told(*entry)
                && (known.name == there.name
                    && (self.disk.path(*entry) == path || is_folder(known.parent))
                    // What is online only stands by its mark for its item, also a copy a program made of it.
                    || known.online.as_ref().is_some_and(|mark| is_same(&mark.id, id))
                    || self.synced_as(*entry).any(|item| {
                        // What was synced with it may be back there under another id.
                        let is_replaced = !self.drive.items.contains_key(item.id.as_str())
                            && item.name == there.name
                            && is_same(item.parent.as_str(), &there.parent);
                        is_same(item.id.as_str(), id) || is_replaced
                    }))
        })
    }

    /// The drive refuses a name that is taken. The engine did not expect that, so it lists the
    /// drive again; but it must not try what it could have known.
    fn is_taken(&mut self, parent: &str, name: &str, but: Option<&str>) -> bool {
        if !self.drive.taken(parent, name, but) {
            return false;
        }
        self.engine.cursor = None;
        let known = self.planned_with.iter().any(|(id, item)| {
            Some(id.as_str()) != but
                && !matches!(item.existence, Existence::Deleted | Existence::NotFound)
                && item
                    .parent
                    .as_ref()
                    .is_some_and(|other| other.as_str() == parent)
                && fold(&item.name) == fold(name)
                && self
                    .drive
                    .items
                    .get(id)
                    .is_some_and(|now| now.name == item.name && now.parent == parent)
        });
        if known && self.quiet {
            self.fault = Some("a name was wanted that is known to be taken");
        }
        true
    }

    /// The last check: nothing changes any more, and both sides are the same.
    fn compare(&self) -> Result<(), String> {
        self.check_contents()?;
        let (here, there) = (self.disk.tree(), self.drive.tree());
        if self.mode != Mode::TwoWay {
            // Of a drive that takes no changes also what the user deleted or edited here is here again.
            let comes_back = self.mode == Mode::ReadOnly;
            let deep = self.disk.entries.keys().any(|entry| self.too_deep(*entry));
            // What cannot be downloaded, because the user put something in its place, is reported.
            for (id, item) in &self.drive.items {
                if item.kind == RemoteKind::File
                    && (comes_back || !self.let_go.contains(&item.content))
                    && !here.values().any(|other| *other == Some(item.content))
                    && !self.is_in_told(id)
                    && !self.is_out(id)
                    && !self.is_with_told(id)
                    // Nothing is deleted while a folder cannot be read, so it is not missed.
                    && !(deep && self.is_known(id))
                {
                    let path = &item.name;
                    return Err(format!("{path} was not downloaded"));
                }
            }
            return Ok(());
        }
        if self.odd {
            self.compare_left_out()?;
            return self.compare_odd();
        }
        if here != there {
            return Err(format!(
                "the sides differ:\nhere  {here:?}\nthere {there:?}"
            ));
        }
        if here.len() != self.engine.base.len() {
            return Err("the base does not have what both sides have".to_owned());
        }
        self.compare_on_demand()
    }

    /// Everything is here that is to be, and nothing is still to be done.
    fn compare_on_demand(&self) -> Result<(), String> {
        let wishes = &self.engine.on_demand;
        if !wishes.fetch.is_empty() || !wishes.free.is_empty() {
            return Err(format!("a wish does not end: {wishes:?}"));
        }
        let entries = self.disk.entries.iter();
        for (id, mark) in entries.filter_map(|(id, entry)| Some((id, entry.online.as_ref()?))) {
            let mut above = mark.id.as_str();
            let mut is_kept = !wishes.on;
            while let Some(item) = self.drive.items.get(above) {
                is_kept |= wishes.keep.contains(&RemoteId::new(above));
                above = &item.parent;
            }
            if is_kept {
                let path = self.disk.path(*id);
                return Err(format!("{path} is online only, and was to be kept here"));
            }
        }
        Ok(())
    }
}

impl World<'_> {
    /// With nothing that cannot be synced anywhere, a folder that is left out is gone from here, with
    /// everything that was put into it.
    fn compare_left_out(&self) -> Result<(), String> {
        if !self.reported.is_empty() || !self.reported_here.is_empty() {
            return Ok(());
        }
        let is_left = |entry: &&usize| {
            let mut items = self.synced_as(**entry);
            items.any(|item| self.engine.excluded.contains(item.id.as_str()))
        };
        let mut entries = self.disk.entries.keys().filter(|entry| **entry != 0);
        match entries.find(is_left) {
            Some(entry) => Err(format!(
                "{} is left out, and nobody said why it is still here",
                self.disk.path(*entry)
            )),
            None => Ok(()),
        }
    }

    /// With names one side cannot hold, links and folders that do not sync: whatever is not the
    /// same on both sides was reported, itself or a folder it is in.
    fn compare_odd(&self) -> Result<(), String> {
        let told = |entry| self.was_told(entry);
        let base_of = |entry| self.synced_as(entry);
        let deep = self.disk.entries.keys().any(|entry| self.too_deep(*entry));
        for (entry, known) in self.disk.entries.iter().filter(|(entry, _)| **entry != 0) {
            let path = self.disk.path(*entry);
            let does_not_sync = |entry: usize| {
                self.disk.entries[&entry].link
                    || self.engine.skip && self.disk.path(entry).contains('~')
                    || told(entry)
            };
            if does_not_sync(*entry) {
                continue;
            }
            // What is in a folder that somebody moved into a reported one there waits with it.
            let mut above = known.parent;
            let mut waits_there = false;
            while above != 0 && !waits_there {
                waits_there = base_of(above).any(|item| self.is_in_told(item.id.as_str()));
                above = self.disk.entries[&above].parent;
            }
            if waits_there {
                continue;
            }
            // A folder with nothing but such things is not made there; they are told. And one that
            // was deleted there stays while what is in it cannot go where it was moved there.
            let holds = |entry: usize| {
                does_not_sync(entry)
                    || base_of(entry).any(|item| {
                        let id = item.id.as_str();
                        self.drive.items.contains_key(id)
                            && (self.is_with_told(id) || self.is_in_told(id))
                    })
            };
            let is_folder = self.disk.is_folder(*entry);
            if is_folder && (holds(*entry) || self.disk.below(*entry).into_iter().any(holds)) {
                continue;
            }
            // Nothing is deleted or moved while a folder cannot be read.
            let named = |item: &BaseItem| item.name == known.name;
            let waits =
                deep && (self.engine.base.values().any(named) || base_of(*entry).next().is_some());
            let fine = waits
                || base_of(*entry).any(|item| {
                    let id = item.id.as_str();
                    self.drive.items.get(id).is_some_and(|there| {
                        self.is_in_told(id)
                            || self.drive.path(id) == path
                                && (known.content.is_none()
                                    || self.disk.version(*entry) == Some(there.content))
                    })
                });
            if !fine {
                return Err(format!("nobody said that {path} is only here"));
            }
        }
        if deep {
            // Then what is missing here is not deleted there, which is told with the folder.
            return Ok(());
        }
        for (id, item) in &self.drive.items {
            let is_below = |other: &String| {
                let mut above = other.as_str();
                while above != id {
                    match self.drive.items.get(above) {
                        Some(item) => above = &item.parent,
                        None => return false,
                    }
                }
                true
            };
            let out = self.is_with_told(id)
                || self.is_in_told(id)
                || self.is_out(id)
                || self.reported.iter().any(is_below)
                || self
                    .drive
                    .items
                    .keys()
                    .any(|other| is_below(other) && self.is_with_told(other));
            // A folder stays there too while something in it is still here in another place, which
            // then is no proof that it was deleted.
            let is_here = |other: &String| {
                // The drive may have given it a new id that the engine has not taken over, or knows beside the
                // one it had before.
                let base = self.engine.base.values();
                let mut base = base.filter(|base| is_same(base.id.as_str(), other));
                base.any(|base| {
                    let mut entries = self.disk.entries.keys();
                    entries.any(|entry| {
                        self.disk.facts(*entry).identity == base.local.identity
                            && (other == id || self.disk.path(*entry) != self.drive.path(other))
                    })
                })
            };
            let mut items = self.drive.items.keys();
            let here = items.any(|other| is_below(other) && is_here(other));
            if !out && !here {
                return Err(format!("nobody said that {} is only there", item.name));
            }
        }
        Ok(())
    }
}

/// Whether two ids are those of one item, before and after the drive gave everything a new one.
fn is_same(a: &str, b: &str) -> bool {
    stem(a) == stem(b)
}

/// An id without what it got when the drive gave everything a new one.
fn stem(id: &str) -> &str {
    id.split('n').next().unwrap_or(id)
}

struct Run<'r> {
    /// How many items each file was synced with when the plan was made.
    synced_with: BTreeMap<u64, usize>,
    remote: &'r RemoteTree,
    local: &'r LocalTree,
    /// The file each entry was.
    files: &'r [usize],
    /// The ids the provider gave.
    made: Vec<Option<String>>,
    /// The tags earlier steps left.
    etags: BTreeMap<String, u64>,
}

impl Run<'_> {
    fn folder(&self, folder: &RemoteFolder) -> Option<String> {
        match folder {
            RemoteFolder::Id(id) => Some(id.as_str().to_owned()),
            RemoteFolder::MadeBy(step) => self.made[step.0 as usize].clone(),
        }
    }
}

/// What holds for every plan, whatever it is about.
fn check_form(plan: &Plan) -> Result<(), String> {
    for (place, step) in plan.steps.iter().enumerate() {
        if step.after.iter().any(|other| other.0 as usize >= place) {
            return Err(format!("step {place} comes after a later one"));
        }
        let made = match &step.action {
            Action::CreateRemoteFolder { parent, .. }
            | Action::Upload { parent, .. }
            | Action::MoveRemote {
                parent: Some(parent),
                ..
            } => Some(parent),
            _ => None,
        };
        if let Some(RemoteFolder::MadeBy(other)) = made
            && !step.after.contains(other)
            && !step.after.iter().any(|step| *step > *other)
        {
            return Err(format!("step {place} does not wait for its folder"));
        }
    }
    Ok(())
}

/// Runs one course of events, with `bug` in the engine.
///
/// # Errors
///
/// What went wrong, and everything that happened before it.
pub fn run(bytes: &[u8], bug: Bug) -> Result<Seen, String> {
    run_on(bytes, bug, false)
}

/// The same, on a disk that takes names for one that differ only in capitals if it `folds`.
///
/// # Errors
///
/// As for [`run`].
pub fn run_on(bytes: &[u8], bug: Bug, folds: bool) -> Result<Seen, String> {
    run_with(bytes, bug, folds, false, None)
}

/// The same with files on demand: users who open what is online only, keep, fetch and free, and turn
/// the whole on and off; programs that cut one to nothing, copy its mark or damage it; marks that get lost;
/// and disks that show such a file in either of two ways.
///
/// # Errors
///
/// As for [`run`].
pub fn run_online(bytes: &[u8], bug: Bug) -> Result<Seen, String> {
    run_online_on(bytes, bug, false)
}

/// The same, on a disk that takes names for one that differ only in capitals if it `folds`.
///
/// # Errors
///
/// As for [`run`].
pub fn run_online_on(bytes: &[u8], bug: Bug, folds: bool) -> Result<Seen, String> {
    run_with(bytes, bug, folds, true, None)
}

/// The same with a drive that takes no changes ([`Mode::ReadOnly`]), with files on demand if it is `online`:
/// nothing is ever changed there, and at the end the drive's version of every file is here, whatever was
/// done to it.
///
/// # Errors
///
/// As for [`run`].
pub fn run_read_only(bytes: &[u8], bug: Bug, online: bool) -> Result<Seen, String> {
    run_with(bytes, bug, false, online, Some(Mode::ReadOnly))
}

fn run_with(
    bytes: &[u8],
    bug: Bug,
    folds: bool,
    online: bool,
    mode: Option<Mode>,
) -> Result<Seen, String> {
    let mut script = Script { bytes };
    let kind = script.next();
    let shows = if online { script.next() } else { 0 };
    let mut world = World {
        disk: Disk {
            entries: BTreeMap::new(),
            old: kind & 1 != 0 && kind & 2 != 0,
            folds,
            full: shows & 1 != 0,
        },
        drive: Drive {
            root: "root".to_owned(),
            ..Drive::default()
        },
        engine: Engine {
            base: BTreeMap::new(),
            binding: Binding {
                remote_root: RemoteId::new("root"),
                local_root: Identity {
                    fs_id: 7,
                    inode: 0,
                    birth: None,
                },
            },
            seen: BTreeMap::new(),
            cursor: None,
            resync: None,
            hashes: BTreeMap::new(),
            decisions: Vec::new(),
            asked: Vec::new(),
            answered: false,
            lately: Vec::new(),
            excluded: BTreeSet::new(),
            returned: BTreeMap::new(),
            skip: false,
            on_demand: OnDemand {
                on: shows & 6 != 0,
                ..OnDemand::default()
            },
        },
        contents: if online { ONLINE } else { 0 },
        let_go: BTreeSet::new(),
        spared: BTreeSet::new(),
        busy: false,
        mode: match mode {
            Some(mode) => mode,
            None if kind & 0b1_1100 == 0b1_1100 => Mode::DownloadOnly,
            None => Mode::TwoWay,
        },
        odd: kind & 32 != 0 && kind & 64 != 0,
        personal: kind & 128 != 0,
        bare: kind & 0b110_0000 == 0b010_0000,
        meddling: kind & 0b110_0000 == 0b100_0000,
        shallow: kind & 32 != 0 && kind & 64 != 0 && kind & 2 != 0,
        quiet: false,
        settled: false,
        planned: BTreeSet::new(),
        planned_with: BTreeMap::new(),
        planned_disk: Disk::default(),
        planned_base: BTreeMap::new(),
        cycles: 0,
        order: bytes.iter().fold(1, |order: u64, byte| {
            order.wrapping_mul(31).wrapping_add(u64::from(*byte))
        }) | 1,
        deleted: Vec::new(),
        done: Seen::default(),
        fault: None,
        reported: BTreeSet::new(),
        reported_here: BTreeSet::new(),
        unknown: BTreeSet::new(),
        online,
        log: String::new(),
        script,
        bug,
    };
    world.disk.entries.insert(
        0,
        Entry {
            inode: 0,
            parent: 0,
            name: String::new(),
            content: None,
            online: None,
            bare: false,
            strange: None,
            link: false,
            mtime: 0,
            birth: 0,
        },
    );
    world.engine.binding.local_root = world.disk.facts(0).identity;
    match course(&mut world) {
        Ok(()) => Ok(world.done),
        Err(error) => Err(format!("{error}\n{}", world.log)),
    }
}

fn course(world: &mut World<'_>) -> Result<(), String> {
    // Some files that both sides have before the first sync, a few of them the same.
    for _ in 0..world.script.below(6) {
        let content = world.new_content();
        let name = NAMES[world.script.below(NAMES.len())];
        if world.drive.taken("root", name, None) {
            world.let_go.insert(content);
        } else {
            let hashed = !world.bare;
            world.drive.add("root", name, Some(content), hashed);
            if world.script.one_in(3) && world.disk.child(0, name).is_none() {
                let now = i64::try_from(world.drive.tick()).unwrap_or(0);
                world.disk.add(0, name, Some(content), now);
            }
        }
    }
    let mut cycles = 0;
    while !world.script.bytes.is_empty() && cycles < 40 {
        cycles += 1;
        world.users(5);
        match world.script.below(48) {
            47 => world.new_ids(),
            46 => {
                // The database was replaced.
                world.engine.base.clear();
                world.engine.seen.clear();
                world.engine.cursor = None;
                world.engine.resync = None;
                world.engine.lately.clear();
                world.engine.asked.clear();
                world.engine.answered = false;
                world.engine.on_demand = OnDemand {
                    on: world.engine.on_demand.on,
                    ..OnDemand::default()
                };
                world.deleted.clear();
                world.note("engine: a new database");
            }
            45 if world.odd => world.engine.skip = !world.engine.skip,
            40..=44 if world.odd => world.change_a_choice()?,
            _ => {}
        }
        if world.online && world.script.one_in(4) {
            world.lose_marks();
        }
        world.cycle()?;
        world.find_marks();
    }
    world.quiet = true;
    world.note("quiet");
    // First with what the engine knows: what it does not know of may keep the sides apart, but not
    // the engine busy.
    let mut left = 40;
    while !world.cycle()? {
        left -= 1;
        if left == 0 {
            return Err("the engine does not come to rest".to_owned());
        }
    }
    // An item an enumeration left out is found by the next.
    world.settled = true;
    world.note("listed again");
    world.engine.cursor = None;
    for _ in 0..40 {
        if world.cycle()? {
            if world.tidy() {
                continue;
            }
            world.compare()?;
            // And nothing is left to do.
            return if world.cycle()? {
                Ok(())
            } else {
                Err("a plan followed an empty one".to_owned())
            };
        }
    }
    Err("the sides do not come to rest".to_owned())
}
