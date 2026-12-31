//! The folders of a drive as far as the window has them, and which of them the user wants on this
//! computer (DESIGN §8, §19.2, §19.3). No words and no calls: [`super::folders`] says what is shown,
//! and the machine asks the daemon for what [`Tree::next_ask`] names.
//!
//! - **What is kept is what is left out.** `excluded` holds the unchecked folders. Everything else is
//!   on this computer, folders made later too.
//! - **Some of them have no place here.** The daemon gives the ids of what is left out, and the folders
//!   above them only as they are opened. Until then a folder it calls `partly` stands for them, and one
//!   the user checked whole is named in `include`: the daemon takes out what is below it.
//!   In the setup it also says which folders are above those that are not on this computer, so each of
//!   them counts for the folders it is in from the start.
//! - **A folder shown in part says nothing of its rest.** So it stands for what is left out below it
//!   as one that was never opened does, until all of it is read.
//! - **A folder is replaced whole.** What is read of it again shows when all of it is there, so rows
//!   neither blink nor jump, and no choice is lost.

use std::collections::{HashMap, HashSet};

use asya_drive_ipc::types::{
    AbsentFolder, EXCLUDED_MAX, FolderContents, NameTrouble, OtherKind, PAGE_MAX, RemoteFolderPage,
    RemoteOther, RemoteOtherPage, RemoteSubfolder,
};

/// How many folders a call asks for.
pub const PAGE: u32 = PAGE_MAX;
/// The top level, where the id of a folder stands. No folder has it.
pub const TOP: &str = "";
/// How many folders are sorted, and shown only when all of them are there. A folder with more keeps
/// the daemon's order and is read on as the user scrolls.
pub const SORTED: usize = if cfg!(test) { 5 } else { 5_000 };
/// How many folders beside each other the asterisk opens.
const SIBLINGS: usize = 50;
/// How many calls about folders run at a time.
const AT_ONCE: usize = 4;

/// The box of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// It is on this computer, with all that is below it.
    Checked,
    /// It is, without something below it.
    Partly,
    /// It is only on the drive.
    Unchecked,
}

/// A choice as the daemon takes it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Selected {
    /// The folders left out.
    pub excluded: Vec<String>,
    /// Folders below which nothing stays left out.
    pub include: Vec<String>,
}

/// What became of a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turned {
    /// The choice is another one now.
    Done,
    /// It cannot be turned.
    Nothing,
    /// It is, once the folders beside it are known.
    Waits,
    /// More folders than can be left out one by one: nothing changed.
    Full,
}

/// How far the levels down to a folder are read, all of each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Way {
    /// They are, and the folder has this id; [`TOP`] for the way to nowhere.
    Read(String),
    /// Some of it is still being read.
    Reading,
    /// Some of it could not be read: it waits for [`Tree::try_all_again`], or for a row's **Try again**.
    Failed,
    /// The folder isn't there.
    Gone,
}

/// What became of looking for a folder by the names above it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sought {
    /// It is there, with this id.
    Found(String),
    /// The folders above it are still being read.
    Reading,
    /// It isn't.
    Gone,
}

/// A folder, or something else that has a row among them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about the folder"
)]
pub struct Node {
    /// Its name as the drive has it.
    pub name: String,
    /// The folder it is in.
    parent: String,
    /// It can be opened.
    pub has_subfolders: bool,
    /// The daemon says that something below it is left out.
    partly: bool,
    /// It is left out and still on this computer.
    pub leaving: bool,
    /// What it holds.
    pub contents: Option<FolderContents>,
    /// Why it cannot be chosen.
    pub other: Option<(OtherKind, Option<NameTrouble>)>,
    /// It is a folder the daemon knows by its id, whatever is wrong with its name.
    is_folder: bool,
}

/// What a folder holds, as shown.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Level {
    /// The ids, in order.
    rows: Vec<String>,
    /// Nothing is missing.
    whole: bool,
    /// The drive changed since.
    stale: bool,
}

/// How far the reading of a folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// A call is due.
    Due,
    /// It is under way, with this number.
    Asked(u64),
    /// The daemon was busy: another is due in a moment.
    Busy,
    /// Enough for now: the next one when the user comes there.
    Enough,
    /// It failed.
    Failed,
}

/// A folder being read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Load {
    step: Step,
    folders: Vec<RemoteSubfolder>,
    others: Vec<RemoteOther>,
    /// The folders are all there; the rest is read.
    others_next: bool,
    after: Option<(String, String)>,
    /// It takes long enough to say so.
    slow: bool,
    /// How often in a row the daemon was busy.
    busy: u32,
    /// All of it is needed, not only what is on screen.
    eager: bool,
}

/// A call to make.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Ask {
    /// The folder, [`TOP`] for the top level.
    pub folder: String,
    /// After the item with this name and id.
    pub after: Option<(String, String)>,
    /// What cannot be chosen, in place of the folders.
    pub others: bool,
}

/// A row of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Walked<'tree> {
    /// How deep, 0 for the top level.
    pub level: usize,
    /// What.
    pub row: TreeRow<'tree>,
}

/// What a row of the tree is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreeRow<'tree> {
    /// A folder, or something among them.
    Node {
        /// Its id.
        id: &'tree str,
        /// What is known of it.
        node: &'tree Node,
        /// Its box, when it has one.
        mark: Option<Mark>,
        /// The box waits for the folders beside it.
        waits: bool,
        /// It is open.
        open: bool,
        /// Its place among those beside it, from 1.
        at: usize,
        /// How many those are.
        of: usize,
    },
    /// The folder with this id is being read, for the first time or on.
    Reading {
        /// Which.
        folder: &'tree str,
        /// How many are there already.
        count: usize,
        /// The daemon has been busy for so many seconds.
        busy: u32,
    },
    /// It could not be read.
    Failed {
        /// Which.
        folder: &'tree str,
    },
}

/// The folders and the choice.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Tree {
    nodes: HashMap<String, Node>,
    levels: HashMap<String, Level>,
    loads: HashMap<String, Load>,
    /// The folders to be read, the one opened last at the end.
    queue: Vec<String>,
    open: HashSet<String>,
    /// What is left out by the daemon's word.
    stored: HashSet<String>,
    /// What the user wants left out.
    excluded: HashSet<String>,
    /// Folders not opened yet that the user wants whole.
    include: HashSet<String>,
    /// The folder whose box waits for others, [`TOP`] for **Clear**.
    waits: Option<String>,
    /// The folders above each of `stored` that is not on this computer, from the top down: in the setup.
    places: HashMap<String, Vec<String>>,
    /// The folders whose box the user turned.
    turned: HashSet<String>,
    /// The files directly in the drive, and their bytes.
    files: Option<(u64, u64)>,
}

impl Tree {
    /// A tree of which nothing is known but what is left out.
    #[must_use]
    pub fn new(stored: Vec<String>) -> Self {
        let stored: HashSet<String> = stored.into_iter().collect();
        Self {
            excluded: stored.clone(),
            stored,
            ..Self::default()
        }
    }

    // ---- What there is ----------------------------------------------------------------------------

    /// The files directly in the drive, and their bytes.
    #[must_use]
    pub const fn files(&self) -> Option<(u64, u64)> {
        self.files
    }

    /// Something of the top level is there.
    #[must_use]
    pub fn is_known(&self) -> bool {
        self.levels.contains_key(TOP)
    }

    /// The top level is there and holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.levels
            .get(TOP)
            .is_some_and(|top| top.whole && top.rows.is_empty())
    }

    /// The top level could not be read, and nothing of it is there.
    #[must_use]
    pub fn has_failed(&self) -> bool {
        !self.is_known()
            && self
                .loads
                .get(TOP)
                .is_some_and(|load| load.step == Step::Failed)
    }

    /// For how many seconds the daemon was too busy for the top level.
    #[must_use]
    pub fn busy(&self) -> u32 {
        self.loads.get(TOP).map_or(0, |load| load.busy)
    }

    /// What is known of the folder with this id.
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.nodes.get(id)
    }

    /// The names from the top level down to it.
    #[must_use]
    pub fn path(&self, id: &str) -> Vec<&str> {
        let mut names: Vec<&str> = self
            .above(id)
            .filter_map(|id| self.nodes.get(id))
            .map(|node| node.name.as_str())
            .collect();
        names.reverse();
        names
    }

    /// The name of the folder it is in; `None` at the top level.
    #[must_use]
    pub fn parent_name(&self, id: &str) -> Option<&str> {
        let parent = &self.nodes.get(id)?.parent;
        self.nodes.get(parent).map(|node| node.name.as_str())
    }

    /// The folder with this id and those above it, upwards.
    fn above<'tree>(&'tree self, id: &str) -> impl Iterator<Item = &'tree str> + use<'tree> {
        let first = self.nodes.get_key_value(id);
        std::iter::successors(first, move |(_, node)| {
            self.nodes.get_key_value(&node.parent)
        })
        .map(|(id, _)| id.as_str())
    }

    fn is_at_or_below(&self, id: &str, folder: &str) -> bool {
        folder == TOP || self.above(id).any(|above| above == folder)
    }

    // ---- The choice -------------------------------------------------------------------------------

    /// The user wants something else than what holds.
    #[must_use]
    pub fn is_changed(&self) -> bool {
        self.excluded != self.stored || !self.include.is_empty()
    }

    /// Folders are left out that were not.
    #[must_use]
    pub fn leaves_out_more(&self) -> bool {
        !self.excluded.is_subset(&self.stored)
    }

    /// The choice, for the daemon.
    #[must_use]
    pub fn selected(&self) -> Selected {
        let mut excluded: Vec<String> = self.excluded.iter().cloned().collect();
        let mut include: Vec<String> = self
            .include
            .iter()
            .filter(|id| !self.is_left_out(id))
            .cloned()
            .collect();
        excluded.sort_unstable();
        include.sort_unstable();
        Selected { excluded, include }
    }

    /// Takes in what is left out by the daemon's word. Whether that is news to a user who chose
    /// something else.
    pub fn store(&mut self, stored: Vec<String>) -> bool {
        let stored: HashSet<String> = stored.into_iter().collect();
        if stored == self.stored {
            return false;
        }
        let changed = self.is_changed();
        self.stored = stored;
        if !changed {
            self.excluded.clone_from(&self.stored);
        }
        changed && self.is_changed()
    }

    /// In the setup: these folders are not on this computer. They are left out, unless the user has
    /// `chosen` already. Whether that is news.
    ///
    /// Another folder on this computer has others missing: those that were left out only because the one
    /// before did not have them come back, but for what the user turned.
    pub fn not_here(&mut self, folders: &[AbsentFolder], chosen: bool) -> bool {
        self.places = folders
            .iter()
            .map(|folder| (folder.id.clone(), folder.above.clone()))
            .collect();
        let folders: HashSet<String> = self.places.keys().cloned().collect();
        if folders == self.stored {
            return false;
        }
        let before = std::mem::replace(&mut self.stored, folders);
        if chosen {
            for id in before {
                if !self.stored.contains(&id) && !self.turned.contains(&id) {
                    self.excluded.remove(&id);
                }
            }
        } else {
            self.restore();
        }
        true
    }

    /// Leaves out what the daemon says, beside what the user left out.
    pub fn leave_out_stored(&mut self) -> Turned {
        self.waits = None;
        let before = (self.excluded.clone(), self.include.clone());
        self.excluded.extend(self.stored.iter().cloned());
        self.unless_full(before)
    }

    /// Everything the daemon says is left out.
    #[must_use]
    pub fn leaves_out_stored(&self) -> bool {
        self.stored.is_subset(&self.excluded)
    }

    /// Whether the two leave out the same.
    #[must_use]
    pub fn chooses_as(&self, other: &Self) -> bool {
        self.excluded == other.excluded && self.include == other.include
    }

    /// The choice of `other` holds from now on.
    pub fn now_holds(&mut self, other: &Self) {
        if self.chooses_as(other) {
            self.stored.clone_from(&self.excluded);
            self.include.clear();
        } else {
            self.stored.clone_from(&other.excluded);
        }
    }

    /// The daemon does not know a folder of the choice: the folders those chosen here are in are read
    /// again, so that what is gone goes.
    pub fn look_for_lost(&mut self) {
        let chosen = self.excluded.difference(&self.stored).chain(&self.include);
        let around: HashSet<String> = chosen
            .filter_map(|id| self.nodes.get(id))
            .map(|node| node.parent.clone())
            .collect();
        for folder in around {
            self.load(&folder);
            self.want(&folder);
        }
    }

    /// Back to what holds.
    pub fn restore(&mut self) {
        self.excluded.clone_from(&self.stored);
        self.include.clear();
        self.turned.clear();
        self.waits = None;
    }

    /// Forgets the choices of this window about folders that have no place here: the daemon does not
    /// know one of them any more.
    pub fn forget_lost(&mut self) {
        let Self {
            excluded,
            stored,
            nodes,
            ..
        } = self;
        excluded.retain(|id| nodes.contains_key(id) || stored.contains(id));
        self.include.retain(|id| self.nodes.contains_key(id));
    }

    fn is_left_out(&self, id: &str) -> bool {
        self.above(id).any(|above| self.excluded.contains(above))
    }

    /// Whether it has a box: a folder that cannot come has one only to show that it is left out.
    fn has_box(&self, id: &str) -> bool {
        self.nodes.get(id).is_some_and(|node| {
            node.is_folder
                && (node.other.is_none() || self.excluded.contains(id) || self.stored.contains(id))
        })
    }

    /// The folders not read yet, or not all, at or below `folder` that stand for something left out.
    fn stand_ins(&self, folder: &str) -> Vec<String> {
        let placed = |id: &String| self.nodes.contains_key(id) || self.places.contains_key(id);
        if self.excluded.iter().all(placed) {
            return Vec::new();
        }
        self.nodes
            .iter()
            .filter(|(id, node)| node.partly && node.is_folder && !self.is_whole(id))
            .filter(|(id, _)| self.is_at_or_below(id, folder))
            .map(|(id, _)| id.clone())
            .collect()
    }

    fn is_whole(&self, folder: &str) -> bool {
        self.levels
            .get(folder)
            .is_some_and(|level| level.whole && !level.stale)
    }

    /// The folder nearest above the one with this id, which has no row, that has one.
    fn nearest(&self, id: &str) -> Option<&str> {
        let above = self.places.get(id)?;
        above
            .iter()
            .rev()
            .find_map(|id| self.nodes.get_key_value(id))
            .map(|(id, _)| id.as_str())
    }

    /// The folders with something left out below them.
    fn partly(&self) -> HashSet<&str> {
        let mut partly = HashSet::new();
        let mut mark = |id: &str| {
            for above in self.above(id) {
                if !partly.insert(above) {
                    break;
                }
            }
        };
        for id in &self.excluded {
            match self.nodes.get(id) {
                Some(node) if node.other.is_none() => mark(&node.parent),
                Some(_) => {}
                None => {
                    if let Some(above) = self.nearest(id) {
                        mark(above);
                    }
                }
            }
        }
        for id in self.stand_ins(TOP) {
            if !self.include.contains(&id) {
                mark(&id);
            }
        }
        partly
    }

    fn mark(&self, id: &str, partly: &HashSet<&str>) -> Mark {
        if self.is_left_out(id) {
            Mark::Unchecked
        } else if partly.contains(id) {
            Mark::Partly
        } else {
            Mark::Checked
        }
    }

    /// The box of the folder with this id.
    #[must_use]
    pub fn mark_of(&self, id: &str) -> Mark {
        self.mark(id, &self.partly())
    }

    /// A click on the box of the folder with this id.
    pub fn turn(&mut self, id: &str) -> Turned {
        if !self.has_box(id) {
            return Turned::Nothing;
        }
        self.waits = None;
        self.turned.insert(id.to_owned());
        let before = (self.excluded.clone(), self.include.clone());
        if self.mark_of(id) == Mark::Checked {
            self.clear_below(id);
            // Those it named are below it, and left out with it.
            let mut include = std::mem::take(&mut self.include);
            include.retain(|chosen| !self.is_at_or_below(chosen, id));
            self.include = include;
            self.excluded.insert(id.to_owned());
        } else if !self.check(id) {
            self.waits = Some(id.to_owned());
            return Turned::Waits;
        }
        self.unless_full(before)
    }

    fn unless_full(&mut self, before: (HashSet<String>, HashSet<String>)) -> Turned {
        if self.excluded.len() > EXCLUDED_MAX {
            (self.excluded, self.include) = before;
            return Turned::Full;
        }
        Turned::Done
    }

    /// The folders that have to be read to their end before the one with this id can be checked, or,
    /// for [`TOP`], before everything can be left out.
    fn needed(&self, id: &str) -> Vec<String> {
        if id == TOP {
            return (!self.is_whole(TOP))
                .then(|| TOP.to_owned())
                .into_iter()
                .collect();
        }
        let up: Vec<&str> = self.above(id).collect();
        // The other subfolders on the way down from the one that is left out furthest up stay left out,
        // so all of them have to be known.
        let beside = up
            .iter()
            .rposition(|above| self.excluded.contains(*above))
            .map_or(&[][..], |top| &up[1..=top])
            .iter()
            .filter(|folder| !self.is_whole(folder))
            .map(|folder| (*folder).to_owned());
        // One shown in part: some of its rest may be left out. One never shown is named whole.
        let below = self
            .stand_ins(id)
            .into_iter()
            .filter(|folder| self.levels.contains_key(folder));
        beside.chain(below).collect()
    }

    /// Checks the folder and all below it; false while something is still to be read for it, which is
    /// then asked for.
    fn check(&mut self, id: &str) -> bool {
        let needed = self.needed(id);
        if !needed.is_empty() {
            for folder in needed {
                self.want(&folder);
            }
            return false;
        }
        let up: Vec<String> = self.above(id).map(ToOwned::to_owned).collect();
        // The one that is left out furthest up.
        if let Some(top) = up.iter().rposition(|above| self.excluded.contains(above)) {
            let way = &up[..top];
            for id in &up[..=top] {
                self.excluded.remove(id);
            }
            for (id, folder) in way.iter().zip(&up[1..=top]) {
                let beside = self
                    .levels
                    .get(folder)
                    .map_or(&[][..], |level| &level.rows[..]);
                for other in beside {
                    if other != id && self.nodes.get(other).is_some_and(|node| node.is_folder) {
                        self.excluded.insert(other.clone());
                    }
                }
            }
        }
        self.clear_below(id);
        true
    }

    /// Nothing at or below the folder is left out any more.
    fn clear_below(&mut self, id: &str) {
        let stand_ins = self.stand_ins(id);
        let below: Vec<String> = self
            .excluded
            .iter()
            .filter(|other| {
                if self.nodes.contains_key(*other) {
                    self.is_at_or_below(other, id)
                } else {
                    self.nearest(other)
                        .is_some_and(|above| self.is_at_or_below(above, id))
                }
            })
            .cloned()
            .collect();
        for other in below {
            self.excluded.remove(&other);
        }
        self.include.extend(stand_ins);
    }

    /// **Select all**.
    pub fn select_all(&mut self) {
        self.waits = None;
        self.excluded.clear();
        self.include.clear();
        self.turned.clear();
    }

    /// **Clear**: every folder of the top level is left out, once all of them are known.
    pub fn select_none(&mut self) -> Turned {
        let Some(top) = self.levels.get(TOP) else {
            return Turned::Nothing;
        };
        if !top.whole {
            self.want(TOP);
            self.waits = Some(TOP.to_owned());
            return Turned::Waits;
        }
        let all: HashSet<String> = top
            .rows
            .iter()
            .filter(|id| self.nodes.get(*id).is_some_and(|node| node.is_folder))
            .cloned()
            .collect();
        self.waits = None;
        self.turned.extend(all.iter().cloned());
        let before = (
            std::mem::replace(&mut self.excluded, all),
            std::mem::take(&mut self.include),
        );
        self.unless_full(before)
    }

    /// Does what a box or **Clear** waited for, once it can be done. `None` when the folders it needs
    /// could not be read: nothing changes.
    pub fn turn_waiting(&mut self) -> Option<Turned> {
        let Some(id) = self.waits.clone() else {
            return Some(Turned::Nothing);
        };
        let failed = self.needed(&id).iter().any(|folder| {
            self.loads
                .get(folder)
                .is_some_and(|load| load.step == Step::Failed)
        });
        if failed {
            self.waits = None;
            return None;
        }
        if id == TOP {
            return Some(self.select_none());
        }
        // The daemon may have said meanwhile that nothing of it is left out.
        if self.mark_of(&id) == Mark::Checked {
            self.waits = None;
            return Some(Turned::Done);
        }
        Some(self.turn(&id))
    }

    /// Looks for the folder at `path`, one name per level from the top, and opens those above it. What is not read
    /// yet is read; it is called again until it ends.
    pub fn seek(&mut self, path: &[String]) -> Sought {
        let mut folder = TOP.to_owned();
        for (depth, name) in path.iter().enumerate() {
            let next = self.rows_of(&folder).iter().find(|id| {
                self.nodes
                    .get(*id)
                    .is_some_and(|node| node.is_folder && node.name == *name)
            });
            let Some(next) = next.cloned() else {
                if self.is_whole(&folder) {
                    return Sought::Gone;
                }
                // One that failed waits for **Try again** in its row.
                let failed = self
                    .loads
                    .get(&folder)
                    .is_some_and(|load| load.step == Step::Failed);
                if !failed {
                    self.want(&folder);
                }
                return Sought::Reading;
            };
            if depth + 1 < path.len() {
                self.open.insert(next.clone());
            }
            folder = next;
        }
        if folder == TOP {
            Sought::Gone
        } else {
            Sought::Found(folder)
        }
    }

    /// The same, but only when every level on the way was read whole, and since the daemon last said that something
    /// changed: what is left out around the folder is all that is there then.
    pub fn way(&mut self, path: &[String]) -> Way {
        let mut folder = TOP.to_owned();
        if let Some(stops) = self.stops_at(&folder) {
            return stops;
        }
        for (depth, name) in path.iter().enumerate() {
            if depth > 0 {
                self.open.insert(folder.clone());
                if let Some(stops) = self.stops_at(&folder) {
                    return stops;
                }
            }
            let next = self.rows_of(&folder).iter().find(|id| {
                self.nodes
                    .get(*id)
                    .is_some_and(|node| node.is_folder && node.name == *name)
            });
            let Some(next) = next.cloned() else {
                return Way::Gone;
            };
            folder = next;
        }
        Way::Read(folder)
    }

    /// Why the way can't go through this folder yet; what is not read is asked for, but for what failed.
    fn stops_at(&mut self, folder: &str) -> Option<Way> {
        match self.loads.get(folder).map(|load| load.step == Step::Failed) {
            Some(true) => return Some(Way::Failed),
            None if self.is_whole(folder) => return None,
            _ => {}
        }
        self.want(folder);
        Some(Way::Reading)
    }

    /// What is left out now stays so: another folder on this computer doesn't bring it back.
    pub fn keep_left_out(&mut self) {
        self.turned.extend(self.excluded.iter().cloned());
    }

    /// How many files and folders are checked, as far as it is known: advice depends on it, nothing else. `None`
    /// while a folder of the top level doesn't know what it holds.
    #[must_use]
    pub fn checked_items(&self) -> Option<u64> {
        let partly = self.partly();
        let mut count = self.files.map_or(0, |(files, _)| files);
        let mut due: Vec<&String> = self.rows_of(TOP).iter().collect();
        while let Some(id) = due.pop() {
            let Some(node) = self.nodes.get(id).filter(|_| self.has_box(id)) else {
                continue;
            };
            let inside = self.rows_of(id);
            match self.mark(id, &partly) {
                Mark::Unchecked => {}
                Mark::Partly if !inside.is_empty() => due.extend(inside),
                Mark::Checked | Mark::Partly => {
                    let contents = node.contents?;
                    count = count
                        .saturating_add(contents.files)
                        .saturating_add(contents.folders)
                        .saturating_add(1);
                }
            }
        }
        Some(count)
    }

    // ---- Opening and closing ----------------------------------------------------------------------

    /// A box waits for other folders, or **Clear** does.
    #[must_use]
    pub const fn is_waiting(&self) -> bool {
        self.waits.is_some()
    }

    /// **Clear** waits for the rest of the top level.
    #[must_use]
    pub fn is_clearing(&self) -> bool {
        self.waits.as_deref() == Some(TOP)
    }

    /// Opens or closes a folder; whether it was one that can be.
    pub fn toggle(&mut self, id: &str) -> bool {
        if self.open.contains(id) {
            self.close(id);
            return true;
        }
        self.open_one(id)
    }

    fn open_one(&mut self, id: &str) -> bool {
        if !self.nodes.get(id).is_some_and(|node| node.has_subfolders) {
            return false;
        }
        if self.open.insert(id.to_owned()) && self.levels.get(id).is_none_or(|level| level.stale) {
            self.load(id);
        }
        true
    }

    fn close(&mut self, id: &str) {
        self.open.remove(id);
        // What a box waits for is still read.
        if self.waits.is_none() {
            self.loads.remove(id);
            if let Some(level) = self.levels.get_mut(id)
                && !level.whole
            {
                level.stale = true;
            }
        }
    }

    /// Opens the folders beside the one with this id, and it.
    pub fn open_beside(&mut self, id: &str) {
        let Some(level) = self
            .nodes
            .get(id)
            .and_then(|node| self.levels.get(&node.parent))
        else {
            return;
        };
        let closed: Vec<String> = level
            .rows
            .iter()
            .filter(|id| !self.open.contains(*id))
            .filter(|id| self.nodes.get(*id).is_some_and(|node| node.has_subfolders))
            .take(SIBLINGS)
            .cloned()
            .collect();
        // The one asked for last is read first: the first of them.
        for id in closed.iter().rev() {
            self.open_one(id);
        }
    }

    // ---- Reading ----------------------------------------------------------------------------------

    /// The drive is another by now: what shows is read again, the rest when it is opened.
    pub fn read_again(&mut self) {
        for level in self.levels.values_mut() {
            level.stale = true;
        }
        // The top level is asked for last, and so read first.
        let shown = self.shown_levels();
        for folder in shown.iter().rev() {
            self.load(folder);
        }
    }

    /// The open folders on screen, from the top.
    fn shown_levels(&self) -> Vec<String> {
        let mut shown = Vec::new();
        let mut next = vec![TOP];
        while let Some(folder) = next.pop() {
            shown.push(folder.to_owned());
            if let Some(level) = self.levels.get(folder) {
                let open = level.rows.iter().filter(|id| self.open.contains(*id));
                next.extend(open.map(String::as_str));
            }
        }
        shown
    }

    /// Reads a folder from its start. What a call under way about it answers counts no more.
    fn load(&mut self, folder: &str) {
        let eager = self.loads.get(folder).is_some_and(|load| load.eager);
        self.loads.insert(
            folder.to_owned(),
            Load {
                step: Step::Due,
                folders: Vec::new(),
                others: Vec::new(),
                others_next: false,
                after: None,
                slow: false,
                busy: 0,
                eager,
            },
        );
        self.queue.retain(|queued| queued != folder);
        self.queue.push(folder.to_owned());
    }

    /// All of the folder is needed.
    fn want(&mut self, folder: &str) {
        if self
            .loads
            .get(folder)
            .is_none_or(|load| load.step == Step::Failed)
        {
            self.load(folder);
        }
        if let Some(load) = self.loads.get_mut(folder) {
            load.eager = true;
            if load.step == Step::Enough {
                load.step = Step::Due;
                self.queue.push(folder.to_owned());
            }
        }
    }

    /// **Try again** on the row of a folder that could not be read.
    pub fn try_again(&mut self, folder: &str) {
        if self
            .loads
            .get(folder)
            .is_some_and(|load| load.step == Step::Failed)
        {
            self.load(folder);
        }
    }

    /// The same for all of them.
    pub fn try_all_again(&mut self) {
        let failed: Vec<String> = self
            .loads
            .iter()
            .filter(|(_, load)| load.step == Step::Failed)
            .map(|(folder, _)| folder.clone())
            .collect();
        for folder in failed {
            self.load(&folder);
        }
    }

    /// A folder is being read, or about to be, that somebody waits for.
    #[must_use]
    pub fn is_reading(&self) -> bool {
        self.loads
            .values()
            .any(|load| !matches!(load.step, Step::Enough | Step::Failed))
    }

    /// The daemon did not know yet how much is in some folder: it says when it does.
    #[must_use]
    pub fn lacks_sizes(&self) -> bool {
        self.nodes
            .values()
            .any(|node| node.is_folder && node.other.is_none() && node.contents.is_none())
    }

    /// The next call to make, if any, while `running` calls about folders are under way.
    pub fn next_ask(&mut self, running: usize) -> Option<Ask> {
        if running >= AT_ONCE {
            return None;
        }
        while let Some(folder) = self.queue.pop() {
            if let Some(load) = self.loads.get(&folder)
                && load.step == Step::Due
            {
                return Some(Ask {
                    folder,
                    after: load.after.clone(),
                    others: load.others_next,
                });
            }
        }
        None
    }

    /// The call [`Tree::next_ask`] gave was made, with this number. Whether it is the first about the
    /// folder, which shows nothing yet.
    pub fn asked(&mut self, ask: &Ask, request: u64) -> bool {
        let Some(load) = self.loads.get_mut(&ask.folder) else {
            return false;
        };
        load.step = Step::Asked(request);
        ask.after.is_none() && !ask.others && !self.levels.contains_key(&ask.folder)
    }

    /// The call could not be made: it stays due.
    pub fn not_asked(&mut self, ask: Ask) {
        self.queue.push(ask.folder);
    }

    /// The folder the call with this number is about, while its answer is wanted.
    fn awaited(&self, request: u64) -> Option<String> {
        self.loads
            .iter()
            .find(|(_, load)| load.step == Step::Asked(request))
            .map(|(folder, _)| folder.clone())
    }

    /// Something of the folder has been awaited for a moment.
    pub fn is_slow(&mut self, folder: &str) -> bool {
        match self.loads.get_mut(folder) {
            Some(load) if !load.slow => {
                load.slow = true;
                true
            }
            _ => false,
        }
    }

    /// A page of the folder's subfolders came.
    pub fn folders_read(&mut self, request: u64, page: RemoteFolderPage) {
        let Some(folder) = self.awaited(request) else {
            return;
        };
        if folder == TOP {
            self.files = Some((page.files, page.file_bytes));
        }
        let Some(load) = self.loads.get_mut(&folder) else {
            return;
        };
        load.busy = 0;
        load.after = page
            .subfolders
            .last()
            .filter(|_| page.more)
            .map(|last| (last.name.clone(), last.id.clone()));
        load.others_next = load.after.is_none();
        load.folders.extend(page.subfolders);
        self.page_read(&folder, false);
    }

    /// A page of what cannot be chosen in the folder came.
    pub fn others_read(&mut self, request: u64, page: RemoteOtherPage) {
        let Some(folder) = self.awaited(request) else {
            return;
        };
        let Some(load) = self.loads.get_mut(&folder) else {
            return;
        };
        load.busy = 0;
        load.after = page
            .others
            .last()
            .filter(|_| page.more)
            .map(|last| (last.name.clone(), last.id.clone()));
        let whole = load.after.is_none();
        load.others.extend(page.others);
        self.page_read(&folder, whole);
    }

    /// Shows what was read, if it is time, and says how it goes on.
    fn page_read(&mut self, folder: &str, whole: bool) {
        let (shown, was_whole) = self
            .levels
            .get(folder)
            .map_or((0, false), |level| (level.rows.len(), level.whole));
        // What is left out in one the user wants whole is only taken in when all of it is there.
        let in_one_go = was_whole || self.include.contains(folder);
        let Some(load) = self.loads.get_mut(folder) else {
            return;
        };
        let count = load.folders.len() + load.others.len();
        if whole {
            if let Some(load) = self.loads.remove(folder) {
                self.place(folder, &load, true);
            }
            return;
        }
        // Fewer than are there already would take rows away that come back at once.
        let in_part = !in_one_go && count > SORTED && count >= shown;
        load.step = if in_part && !load.eager {
            Step::Enough
        } else {
            self.queue.push(folder.to_owned());
            Step::Due
        };
        if in_part {
            let load = load.clone();
            self.place(folder, &load, false);
        }
    }

    /// The user comes to the end of what is there of the folder.
    pub fn read_on(&mut self, folder: &str) {
        if let Some(load) = self.loads.get_mut(folder)
            && load.step == Step::Enough
        {
            load.step = Step::Due;
            self.queue.push(folder.to_owned());
        }
    }

    /// The daemon was busy, or (`nothing_yet`) has read nothing of the drive so far. The folder, which
    /// is to be asked for again in a second.
    pub fn was_busy(&mut self, request: u64, nothing_yet: bool) -> Option<String> {
        let folder = self.awaited(request)?;
        if let Some(load) = self.loads.get_mut(&folder) {
            load.step = Step::Busy;
            load.busy = if nothing_yet {
                0
            } else {
                load.busy.saturating_add(1)
            };
        }
        Some(folder)
    }

    /// The second is over.
    pub fn ask_again(&mut self, folder: &str) {
        if let Some(load) = self.loads.get_mut(folder)
            && load.step == Step::Busy
        {
            load.step = Step::Due;
            self.queue.push(folder.to_owned());
        }
    }

    /// The call failed, or was not answered in time. Whether anybody waited for it.
    pub fn failed(&mut self, request: u64) -> bool {
        let Some(load) = self
            .awaited(request)
            .and_then(|folder| self.loads.get_mut(&folder))
        else {
            return false;
        };
        load.step = Step::Failed;
        true
    }

    /// The folder of the call is not on the drive any more.
    pub fn is_gone(&mut self, request: u64) {
        let Some(folder) = self.awaited(request) else {
            return;
        };
        if folder == TOP {
            self.failed(request);
            return;
        }
        if let Some(level) = self
            .nodes
            .get(&folder)
            .and_then(|node| self.levels.get_mut(&node.parent))
        {
            level.rows.retain(|id| *id != folder);
        }
        self.remove(&folder);
    }

    /// The daemon went away: nothing it was asked is answered, and all of it is read again.
    pub fn disconnected(&mut self) {
        self.loads.clear();
        self.queue.clear();
        self.waits = None;
        for level in self.levels.values_mut() {
            level.stale = true;
        }
    }

    /// Puts what was read of a folder in the place of what was there.
    fn place(&mut self, folder: &str, load: &Load, whole: bool) {
        let mut rows = Vec::with_capacity(load.folders.len() + load.others.len());
        let old = self.levels.remove(folder).unwrap_or_default();
        // The user checked the folder whole before it was read: what is left out in it is not.
        let cleared = self.include.remove(folder);
        let others: HashMap<&str, &RemoteOther> = load
            .others
            .iter()
            .map(|other| (other.id.as_str(), other))
            .collect();
        for read in &load.folders {
            let other = others.get(read.id.as_str());
            let is_new = !self.nodes.contains_key(&read.id);
            let node = Node {
                name: read.name.clone(),
                parent: folder.to_owned(),
                has_subfolders: read.has_subfolders,
                partly: read.partly,
                leaving: read.leaving,
                contents: read.contents,
                other: other.map(|other| (other.kind, other.name_problem)),
                is_folder: true,
            };
            if self.put(folder, &read.id, node) {
                if cleared && is_new {
                    self.excluded.remove(&read.id);
                    if read.partly {
                        self.include.insert(read.id.clone());
                    }
                }
                rows.push(read.id.clone());
            }
        }
        let folders: HashSet<&str> = load.folders.iter().map(|read| read.id.as_str()).collect();
        for read in &load.others {
            let node = Node {
                name: read.name.clone(),
                parent: folder.to_owned(),
                has_subfolders: false,
                partly: false,
                leaving: false,
                contents: None,
                other: Some((read.kind, read.name_problem)),
                is_folder: false,
            };
            if !folders.contains(read.id.as_str()) && self.put(folder, &read.id, node) {
                rows.push(read.id.clone());
            }
        }
        // Something renamed between two pages can be in both.
        let mut seen = HashSet::new();
        rows.retain(|id| seen.insert(id.clone()));
        if whole && rows.len() <= SORTED {
            rows.sort_by_cached_key(|id| {
                let name = self.nodes.get(id).map_or("", |node| node.name.as_str());
                (name.to_lowercase(), name.to_owned(), id.clone())
            });
        }
        let stay: HashSet<&str> = rows.iter().map(String::as_str).collect();
        let gone: Vec<&String> = old
            .rows
            .iter()
            .filter(|id| !stay.contains(id.as_str()))
            // One that is somewhere else by now has its place there.
            .filter(|id| {
                self.nodes
                    .get(*id)
                    .is_some_and(|node| node.parent == folder)
            })
            .collect();
        for id in gone {
            self.remove(id);
        }
        self.levels.insert(
            folder.to_owned(),
            Level {
                rows,
                whole,
                stale: false,
            },
        );
    }

    /// Gives a node its place in `folder`; false for one that cannot be there: no id, or a folder that
    /// is above it, which two readings at different times can say.
    fn put(&mut self, folder: &str, id: &str, node: Node) -> bool {
        if id == TOP || (folder != TOP && self.is_at_or_below(folder, id)) {
            return false;
        }
        if let Some(before) = self.nodes.get(id)
            && before.parent != folder
            && let Some(level) = self.levels.get_mut(&before.parent)
        {
            level.rows.retain(|row| row != id);
        }
        self.nodes.insert(id.to_owned(), node);
        true
    }

    /// Forgets a folder and all below it. What the user chose of it stays, for when it turns up in
    /// another place.
    fn remove(&mut self, id: &str) {
        let mut next = vec![id.to_owned()];
        while let Some(id) = next.pop() {
            self.nodes.remove(&id);
            self.loads.remove(&id);
            self.open.remove(&id);
            self.include.remove(&id);
            if self.waits.as_ref() == Some(&id) {
                self.waits = None;
            }
            if let Some(level) = self.levels.remove(&id) {
                next.extend(level.rows);
            }
        }
    }

    // ---- What shows -------------------------------------------------------------------------------

    /// The rows, from the top.
    #[must_use]
    pub fn walk(&self) -> Vec<Walked<'_>> {
        let partly = self.partly();
        let mut rows = Vec::new();
        // The folders being walked: which, its rows, and which of them comes next.
        let mut way = vec![(TOP, self.rows_of(TOP), 0_usize)];
        while let Some((folder, ids, next)) = way.last_mut() {
            let (folder, ids) = (*folder, *ids);
            let Some(id) = ids.get(*next) else {
                way.pop();
                let level = way.len();
                rows.extend(self.end_of(folder).map(|row| Walked { level, row }));
                continue;
            };
            *next += 1;
            let (at, of) = (*next, ids.len());
            let level = way.len() - 1;
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            let open = node.has_subfolders && self.open.contains(id);
            rows.push(Walked {
                level,
                row: TreeRow::Node {
                    id,
                    node,
                    mark: self.has_box(id).then(|| self.mark(id, &partly)),
                    waits: self.waits.as_ref() == Some(id),
                    open,
                    at,
                    of,
                },
            });
            if open {
                way.push((id, self.rows_of(id), 0));
            }
        }
        rows
    }

    fn rows_of(&self, folder: &str) -> &[String] {
        self.levels.get(folder).map_or(&[], |level| &level.rows)
    }

    /// The row after the last one of a folder that is not all there.
    fn end_of<'tree>(&'tree self, folder: &'tree str) -> Option<TreeRow<'tree>> {
        let level = self.levels.get(folder);
        if level.is_some_and(|level| level.whole) {
            return None;
        }
        // The top level says it in place of the tree.
        if folder == TOP && level.is_none() {
            return None;
        }
        let load = self.loads.get(folder)?;
        if load.step == Step::Failed {
            return Some(TreeRow::Failed { folder });
        }
        (load.slow || level.is_some()).then_some(TreeRow::Reading {
            folder,
            count: load.folders.len(),
            busy: load.busy,
        })
    }
}

#[cfg(test)]
#[path = "tree_tests.rs"]
mod tests;
