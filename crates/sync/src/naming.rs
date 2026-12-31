//! The middle of planning: whether every kept item can have its place on both sides, and what
//! happens when a name is taken.
//!
//! An item that cannot get its place on one side stays where it is on both, and is reported.
//! That can take a place another item was to get, so whoever wanted that name is looked at again,
//! until nothing changes: every further look comes from one more item that stays, so it ends.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::{
    input::{Existence, LocalHash, NONE, RemoteKind, Scope, at},
    merge::{Content, Fate, Merge, ROOT, Seen},
    names::{is_conflict_of, key_here, with_note},
    plan::{Mode, Question, Reason},
};

/// What holds a name in a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Holder {
    /// Something that does not sync, or does not move now; its node, if it has one.
    Fixed(u32),
    /// The node that has, or gets, this place on both sides.
    Synced(u32),
    /// An item there that may be gone or not, by its index there.
    Unsure(u32),
    /// A synced item the provider has not listed at all, by its index in the base.
    Asked(u32),
}

/// The names of one folder.
#[derive(Debug, Default)]
struct Folder {
    /// By [`key_here`].
    here: HashMap<Vec<u8>, Holder>,
    /// By clash key, with the name itself.
    there: HashMap<String, (Holder, String)>,
    /// The items that need a place in it, in the order in which they get one.
    coming: Vec<u32>,
    /// By the clash key of the name an item wants: their places in `coming`.
    wants: HashMap<String, Vec<usize>>,
    /// What each of them holds: the key here, and the key there.
    holds: HashMap<u32, (Vec<u8>, Option<String>)>,
    /// Those to be looked at, by their places in `coming`.
    due: BTreeSet<usize>,
}

impl Folder {
    fn wanted(&mut self, key: &str) {
        self.due.extend(self.wants.get(key).into_iter().flatten());
    }

    /// Takes back what `node` holds.
    fn release(&mut self, node: u32) -> Option<(Vec<u8>, Option<String>)> {
        let (here, key) = self.holds.remove(&node)?;
        if self.here.get(&here) == Some(&Holder::Synced(node)) {
            self.here.remove(&here);
        }
        if let Some(key) = &key
            && self
                .there
                .get(key)
                .is_some_and(|(holder, _)| *holder == Holder::Synced(node))
        {
            self.there.remove(key);
        }
        Some((here, key))
    }
}

/// What came of looking for an item's place.
enum Settled {
    Done,
    /// It stays where it is, on both sides.
    Stays(Option<Reason>),
}

pub(crate) struct Naming<'m, 'a> {
    pub(crate) merge: &'m mut Merge<'a>,
    /// The names given to items whose own is taken.
    renamed: HashMap<u32, String>,
    /// For a folder, every name that is or will be used in it, as clash keys.
    used: HashMap<u32, HashSet<String>>,
    /// The local versions' new names, for the conflicts and for what may become one, by node.
    copies: HashMap<u32, String>,
    queue: VecDeque<u32>,
    queued: Vec<bool>,
    /// Folders looked at once. Only one that is looked at again keeps its names.
    seen: HashSet<u32>,
    folders: HashMap<u32, Folder>,
    /// By folder: the names there of synced items the provider has not listed at all.
    asked: HashMap<u32, Vec<u32>>,
    /// The folder looked at now, which looks again by itself.
    current: u32,
    /// New folders here with the very name and place of one that is no longer synced.
    leftover: BTreeSet<u32>,
}

/// The names planning gave: to items whose own was taken, and to conflict copies.
#[derive(Debug, Default)]
pub(crate) struct Names {
    pub(crate) renamed: HashMap<u32, String>,
    pub(crate) copies: HashMap<u32, String>,
}

pub(crate) fn name(merge: &mut Merge<'_>) -> Names {
    let queued = vec![false; merge.nodes.len()];
    let mut asked: HashMap<u32, Vec<u32>> = HashMap::new();
    for node in &merge.nodes {
        if node.r == Seen::Ask && node.remote == NONE && node.base != NONE && node.home != NONE {
            asked.entry(node.home).or_default().push(node.base);
        }
    }
    let mut naming = Naming {
        merge,
        renamed: HashMap::new(),
        used: HashMap::new(),
        copies: HashMap::new(),
        queue: VecDeque::new(),
        queued,
        seen: HashSet::new(),
        folders: HashMap::new(),
        asked,
        current: NONE,
        leftover: BTreeSet::new(),
    };
    for place in 0..naming.merge.order.len() {
        let folder = naming.merge.order[place];
        if naming.merge.nodes[at(folder)].folder {
            naming.push(folder);
        }
    }
    while let Some(folder) = naming.queue.pop_front() {
        naming.queued[at(folder)] = false;
        naming.folder(folder);
    }
    naming.name_copies();
    naming.tell_leftovers();
    Names {
        renamed: naming.renamed,
        copies: naming.copies,
    }
}

impl Naming<'_, '_> {
    fn key(&self, name: &str) -> String {
        self.merge.rules.clash_key(name)
    }

    fn here_key(&self, name: &[u8]) -> Vec<u8> {
        key_here(self.merge.rules, name)
    }

    fn push(&mut self, folder: u32) {
        if folder != NONE
            && folder != self.current
            && !std::mem::replace(&mut self.queued[at(folder)], true)
        {
            self.queue.push_back(folder);
        }
    }

    fn two_way(&self) -> bool {
        self.merge.options.mode == Mode::TwoWay
    }

    /// Whether the node has its place on that side already.
    fn local_there(&self, node: u32) -> bool {
        let current = &self.merge.nodes[at(node)];
        current.has_local()
            && self.merge.local_parent(node) == current.parent
            && *self.merge.local.item(current.local).name == *current.name
    }

    fn remote_there(&self, node: u32) -> bool {
        let current = &self.merge.nodes[at(node)];
        current.has_remote()
            && self.merge.remote_parent(node) == current.parent
            && self.merge.remote.item(current.remote).name.as_bytes() == &*current.name
    }

    fn at_rest(&self, node: u32) -> bool {
        self.local_there(node) && self.remote_there(node)
    }

    /// Whether something can be put into the local folder.
    fn local_open(&self, folder: u32) -> bool {
        let node = &self.merge.nodes[at(folder)];
        match node.l {
            Seen::Present => {
                !self.merge.local.partial[at(node.local)] && !self.merge.closed(folder)
            }
            Seen::Held => false,
            _ => node.fate == Fate::Keep && !node.no_local && !node.stay,
        }
    }

    /// Whether something here in the folder can get another name: also in one that is no longer synced,
    /// where a new file whose name is taken there gets a conflict name to go up with.
    fn renames_in(&self, folder: u32) -> bool {
        let node = &self.merge.nodes[at(folder)];
        self.local_open(folder)
            || self.two_way()
                && self.merge.closed(folder)
                && node.has_local()
                && !self.merge.local.partial[at(node.local)]
    }

    /// Whether the item can get its place here: a new name for what is in the folder already, or all of it.
    fn can_come_here(&self, node: u32, folder: u32) -> bool {
        if self.merge.local_parent(node) == folder {
            self.renames_in(folder)
        } else {
            self.local_open(folder)
        }
    }

    fn remote_open(&self, folder: u32) -> bool {
        let node = &self.merge.nodes[at(folder)];
        match node.r {
            // What is in one that is no longer synced goes up before the folder goes from here.
            Seen::Present => {
                !self.merge.closed(folder) || matches!(node.fate, Fate::Keep | Fate::Frozen)
            }
            Seen::Gone | Seen::Never => node.fate == Fate::Keep && !node.no_remote && !node.stay,
            Seen::Ask | Seen::Held => false,
        }
    }

    /// The bytes of a folder's path here, with the separator after it.
    fn path_length(&self, mut folder: u32) -> usize {
        let mut length = 0;
        while folder != ROOT {
            let node = &self.merge.nodes[at(folder)];
            length += 1 + self
                .renamed
                .get(&folder)
                .map_or(node.name.len(), String::len);
            folder = node.parent;
        }
        length
    }

    /// The item stays where it is: from now on it holds the names it has.
    fn stay(&mut self, node: u32, reason: Option<Reason>) {
        self.merge.nodes[at(node)].stay = true;
        self.renamed.remove(&node);
        if let Some(reason) = reason {
            self.merge.report_node(node, reason);
        }
        let current = &self.merge.nodes[at(node)];
        if current.has_local() {
            let folder = self.merge.local_parent(node);
            let name = self.merge.local.item(current.local).name.to_vec();
            let key = self.key(&String::from_utf8_lossy(&name));
            let here = self.here_key(&name);
            if let Some(names) = self.folders.get_mut(&folder) {
                names.here.insert(here, Holder::Fixed(node));
                names.wanted(&key);
            }
            self.push(folder);
        }
        let current = &self.merge.nodes[at(node)];
        if current.has_remote() {
            let folder = self.merge.remote_parent(node);
            let name = self.merge.remote.item(current.remote).name.clone();
            let key = self.key(&name);
            if let Some(names) = self.folders.get_mut(&folder) {
                names.wanted(&key);
                names.there.insert(key, (Holder::Fixed(node), name));
            }
            self.push(folder);
        }
    }

    /// Everything in a folder has to be looked at again.
    fn push_all(&mut self, folder: u32) {
        if let Some(names) = self.folders.get_mut(&folder) {
            names.due.extend(0..names.coming.len());
        }
        self.push(folder);
    }

    fn fixed(&self, node: u32) -> bool {
        node == NONE || {
            let node = &self.merge.nodes[at(node)];
            node.stay || matches!(node.fate, Fate::Frozen | Fate::Leave | Fate::Evict)
        }
    }

    fn folder(&mut self, folder: u32) {
        if !self.folders.contains_key(&folder) {
            let names = self.names_of(folder);
            if names.coming.is_empty() {
                return;
            }
            self.folders.insert(folder, names);
        }
        self.current = folder;
        let length = self.path_length(folder);
        while let Some(names) = self.folders.get_mut(&folder)
            && let Some(place) = names.due.pop_first()
        {
            let node = names.coming[place];
            // It is in the table while it is looked at only to be told of what happens there.
            let mut names = std::mem::take(names);
            let before = names.release(node);
            let settled = if self.merge.nodes[at(node)].stay {
                Settled::Done
            } else {
                self.settle(node, folder, length, &mut names)
            };
            let after = names.holds.get(&node);
            if let Some((here, key)) = before
                && after.is_none_or(|(now, _)| *now != here)
            {
                let key = key.unwrap_or_else(|| self.key(&String::from_utf8_lossy(&here)));
                names.wanted(&key);
            }
            self.folders.insert(folder, names);
            if let Settled::Stays(reason) = settled {
                let reason = reason.or_else(|| self.stays_empty(node));
                if reason.is_none() && self.is_uncompared(node) {
                    self.merge.unsaid.push((node, Reason::Blocked));
                }
                self.stay(node, reason);
            }
        }
        self.current = NONE;
        // Most folders are never looked at again.
        if self.seen.insert(folder) {
            self.folders.remove(&folder);
        }
    }

    /// The names of a folder as they are, and who needs one.
    fn names_of(&self, folder: u32) -> Folder {
        let merge = &*self.merge;
        let mut coming: Vec<u32> = merge.kids[at(folder)]
            .iter()
            .copied()
            .filter(|kid| {
                let node = &merge.nodes[at(*kid)];
                node.fate == Fate::Keep && !node.stay && !self.at_rest(*kid)
            })
            .collect();
        let mut names = Folder::default();
        if coming.is_empty() {
            return names;
        }
        // What the remote side already has keeps its name; then what was synced before.
        coming.sort_by_cached_key(|kid| {
            let node = &merge.nodes[at(*kid)];
            (
                !self.remote_there(*kid),
                !node.has_remote(),
                node.base == NONE && node.replaced == NONE,
                node.name.to_vec(),
                *kid,
            )
        });
        for (place, node) in coming.iter().enumerate() {
            let name = String::from_utf8_lossy(&merge.nodes[at(*node)].name);
            names.wants.entry(self.key(&name)).or_default().push(place);
        }
        names.due = (0..coming.len()).collect();
        names.coming = coming;
        let holder = |node: u32| {
            if self.fixed(node) {
                Some(Holder::Fixed(node))
            } else {
                (merge.nodes[at(node)].fate == Fate::Keep && self.at_rest(node))
                    .then_some(Holder::Synced(node))
            }
        };
        for entry in merge.local.children(merge.nodes[at(folder)].local) {
            if let Some(holder) = holder(merge.local_node[at(*entry)]) {
                let name = &merge.local.item(*entry).name;
                names.here.insert(self.here_key(name), holder);
            }
        }
        let there = merge.nodes[at(folder)].remote;
        for item in merge.unsure_in(there) {
            let known = merge.remote.item(*item);
            if !known.name.is_empty() {
                let holder = (Holder::Unsure(*item), known.name.clone());
                names.there.insert(self.key(&known.name), holder);
            }
        }
        for item in self.asked.get(&folder).into_iter().flatten() {
            let name = &merge.base[at(*item)].name;
            let holder = (Holder::Asked(*item), name.clone());
            names.there.entry(self.key(name)).or_insert(holder);
        }
        for item in merge.remote.children(there) {
            if let Some(holder) = holder(merge.remote_node[at(*item)]) {
                let name = &merge.remote.item(*item).name;
                names.there.insert(self.key(name), (holder, name.clone()));
            }
        }
        names
    }

    /// Finds one item's place, or decides that it does not get it.
    #[allow(clippy::too_many_lines, reason = "one item's cases, one after another")]
    fn settle(&mut self, node: u32, folder: u32, length: usize, names: &mut Folder) -> Settled {
        let current = &self.merge.nodes[at(node)];
        let (has_local, has_remote) = (current.has_local(), current.has_remote());
        let (is_folder, no_local) = (current.folder, current.no_local);
        let name = current.name.to_vec();
        let here_key = self.here_key(&name);
        let too_long =
            !self.local_there(node) && length + name.len() > self.merge.options.path_limit;
        // What is only on the remote side keeps its name, unless that is one we gave it for a moment
        // and its own is taken by now.
        let ours = !has_local && self.two_way() && !self.remote_there(node);
        let mut rename = false;
        if !has_local {
            if no_local {
                return Settled::Done;
            }
            let reason = if !self.local_open(folder) {
                Some(None)
            } else if too_long {
                Some(Some(Reason::PathTooLong))
            } else {
                match names.here.get(&here_key) {
                    None | Some(Holder::Unsure(_) | Holder::Asked(_)) => None,
                    Some(Holder::Fixed(holder)) => {
                        Some(self.waits(node, *holder, Reason::TakenHere))
                    }
                    Some(Holder::Synced(_)) if ours => {
                        rename = true;
                        None
                    }
                    Some(Holder::Synced(_)) => Some(Some(Reason::SameName)),
                }
            };
            if let Some(reason) = reason {
                self.merge.nodes[at(node)].no_local = true;
                if let Some(reason) = reason {
                    self.merge.report_node(node, reason);
                }
                if is_folder {
                    self.push_all(node);
                }
                return Settled::Done;
            }
        } else if has_remote
            && (!self.local_there(node) && !self.can_come_here(node, folder)
                || self.two_way() && !self.remote_there(node) && !self.remote_open(folder))
        {
            if self.two_way() && !self.remote_there(node) && !self.remote_open(folder) {
                self.merge.tell_unseen_folder(folder);
            }
            return Settled::Stays(None);
        } else if has_remote && too_long {
            return Settled::Stays(Some(Reason::PathTooLong));
        } else if !has_remote && self.two_way() && !self.remote_open(folder) {
            self.merge.tell_unseen_folder(folder);
            self.block_remote(node, None);
        }
        let text = String::from_utf8_lossy(&name).into_owned();
        let key = self.key(&text);
        if has_local {
            match names.here.get(&here_key) {
                Some(Holder::Fixed(holder)) if has_remote && !self.local_there(node) => {
                    let reason = self.waits(node, *holder, Reason::TakenHere);
                    return Settled::Stays(reason);
                }
                Some(_) => rename = true,
                None => {}
            }
        }
        let wants_remote =
            self.two_way() && !self.remote_there(node) && !self.merge.nodes[at(node)].no_remote;
        if !rename
            && wants_remote
            && let Some((holder, other)) = names.there.get(&key)
        {
            let reason = match holder {
                // Whatever has the name in a folder that is no longer synced keeps it: it does not
                // come here, so nobody could settle it.
                Holder::Synced(_) | Holder::Fixed(_) if self.merge.closed(folder) => {
                    rename = has_local;
                    None
                }
                Holder::Synced(_) if *other == text => {
                    rename = has_local || ours;
                    None
                }
                Holder::Synced(_) => Some(Some(Reason::OnlyCase)),
                Holder::Fixed(holder) => {
                    let reason = self.taken_there((node, folder), *holder, other, &text);
                    if reason == Some(Reason::LikeExcluded)
                        && is_folder
                        && !has_remote
                        && *other == text
                    {
                        self.leftover.insert(node);
                    }
                    Some(reason)
                }
                Holder::Asked(item) => {
                    let id = self.merge.base[at(*item)].id.clone();
                    self.merge.questions.push(Question::Exists(id));
                    Some(None)
                }
                Holder::Unsure(item) => {
                    let item = self.merge.remote.item(*item);
                    Some(if item.existence == Existence::Unlisted {
                        let id = item.id.clone();
                        self.merge.questions.push(Question::Exists(id));
                        None
                    } else {
                        Some(Reason::TakenThere)
                    })
                }
            };
            if let Some(reason) = reason {
                if has_remote {
                    return Settled::Stays(reason);
                }
                self.block_remote(node, reason);
            }
        }
        if rename {
            // The provider's item cannot get the new name too when only this side follows; then an
            // item that is out of the way already would get another one with every plan.
            let settled = !self.two_way() && has_remote && !self.local_there(node);
            if settled || !self.renames_in(folder) {
                return Settled::Stays(None);
            }
            let given = self
                .renamed
                .get(&node)
                .cloned()
                .or_else(|| self.has_conflict_name(node, folder, &text, names))
                .or_else(|| self.free_name(folder, &text, is_folder, length));
            let Some(given) = given else {
                if has_local {
                    return Settled::Stays(Some(Reason::PathTooLong));
                }
                self.merge.nodes[at(node)].no_local = true;
                self.merge.report_node(node, Reason::PathTooLong);
                if is_folder {
                    self.push_all(node);
                }
                return Settled::Done;
            };
            let key = self.key(&given);
            let here_key = self.here_key(given.as_bytes());
            names.here.insert(here_key.clone(), Holder::Synced(node));
            let holder = (Holder::Synced(node), given.clone());
            names.there.insert(key.clone(), holder);
            names.holds.insert(node, (here_key, Some(key)));
            self.renamed.insert(node, given);
        } else {
            self.renamed.remove(&node);
            names.here.insert(here_key.clone(), Holder::Synced(node));
            let there = !self.merge.nodes[at(node)].no_remote;
            if there {
                let holder = (Holder::Synced(node), text);
                names.there.insert(key.clone(), holder);
            }
            names.holds.insert(node, (here_key, there.then_some(key)));
        }
        Settled::Done
    }

    /// What is told of an item that stays where it is, when there is nothing else to tell. While the base does not know an
    /// online-only file it gets no content: a program that opens it is refused, and its user has to know why.
    fn stays_empty(&self, node: u32) -> Option<Reason> {
        let current = &self.merge.nodes[at(node)];
        let is_empty = current.base == NONE && !current.folder && current.shown.is_empty();
        is_empty.then_some(Reason::Blocked)
    }

    /// Whether the base knows neither side of a file that stays where it is, and the two are not the same. Nothing is done
    /// with them before they have one place, so each hides the other.
    fn is_uncompared(&self, node: u32) -> bool {
        let current = &self.merge.nodes[at(node)];
        current.base == NONE
            && !current.folder
            && current.has_local()
            && current.has_remote()
            && !matches!(current.content, Content::Nothing | Content::Record)
    }

    /// The name the item has in `folder` on one side, when that is a conflict name for `name`: given
    /// by an earlier plan, or by another computer. A new one with every plan would never end.
    fn has_conflict_name(
        &self,
        node: u32,
        folder: u32,
        name: &str,
        names: &Folder,
    ) -> Option<String> {
        let merge = &*self.merge;
        let current = &merge.nodes[at(node)];
        let here = (current.has_local() && merge.local_parent(node) == folder)
            .then(|| std::str::from_utf8(&merge.local.item(current.local).name).ok())
            .flatten();
        let there = (current.has_remote() && merge.remote_parent(node) == folder)
            .then(|| &*merge.remote.item(current.remote).name);
        there
            .into_iter()
            .chain(here)
            .find(|found| {
                let key = self.key(found);
                is_conflict_of(found, name, current.folder)
                    && !names.wants.contains_key(&key)
                    && !names.here.contains_key(&self.here_key(found.as_bytes()))
                    && !names.there.contains_key(&key)
            })
            .map(str::to_owned)
    }

    /// The reason to report of `node` when a name is held; none when a question is out that settles it. What holds it may also
    /// wait for the user, or for time, without any question: then it is told in the end ([`Merge::unsaid`]).
    fn waits(&mut self, node: u32, holder: u32, reason: Reason) -> Option<Reason> {
        let asked = holder != NONE && {
            let node = &self.merge.nodes[at(holder)];
            node.fate == Fate::Frozen && node.l != Seen::Held && node.r != Seen::Held
        };
        if asked {
            self.merge.unsaid.push((node, reason));
            return None;
        }
        Some(reason)
    }

    fn taken_there(
        &mut self,
        (node, folder): (u32, u32),
        holder: u32,
        other: &str,
        name: &str,
    ) -> Option<Reason> {
        let remote = self.merge.remote;
        let excluded = remote
            .named(
                self.merge.nodes[at(folder)].remote,
                &self.key(other),
                self.merge.rules,
            )
            .any(|item| remote.scope[at(item)] == Scope::Excluded);
        if excluded {
            Some(Reason::LikeExcluded)
        } else if holder != NONE && other != name {
            self.waits(node, holder, Reason::OnlyCase)
        } else {
            self.waits(node, holder, Reason::TakenThere)
        }
    }

    fn block_remote(&mut self, node: u32, reason: Option<Reason>) {
        if std::mem::replace(&mut self.merge.nodes[at(node)].no_remote, true) {
            return;
        }
        if let Some(reason) = reason {
            self.merge.report_node(node, reason);
        }
        if self.merge.nodes[at(node)].folder {
            self.push_all(node);
        }
    }

    /// A conflict name for `name` that nothing in `folder` has on either side, or will have; `None`
    /// when it would be too long for the path. `length` is that of the folder's path.
    fn free_name(
        &mut self,
        folder: u32,
        name: &str,
        is_folder: bool,
        length: usize,
    ) -> Option<String> {
        let merge = &*self.merge;
        let used = self.used.entry(folder).or_insert_with(|| {
            let node = &merge.nodes[at(folder)];
            let bytes = |name: &[u8]| merge.rules.clash_key(&String::from_utf8_lossy(name));
            merge
                .local
                .children(node.local)
                .iter()
                .map(|entry| bytes(&merge.local.item(*entry).name))
                .chain(
                    merge
                        .remote
                        .children(node.remote)
                        .iter()
                        .map(|item| bytes(merge.remote.item(*item).name.as_bytes())),
                )
                .chain(
                    merge
                        .unsure_in(node.remote)
                        .iter()
                        .map(|item| bytes(merge.remote.item(*item).name.as_bytes())),
                )
                .chain(
                    merge.kids[at(folder)]
                        .iter()
                        .map(|kid| bytes(&merge.nodes[at(*kid)].name)),
                )
                .collect()
        });
        let options = merge.options;
        let most = options.path_limit.saturating_sub(length);
        let mut number = 1_u64;
        loop {
            let note = if number == 1 {
                format!("conflict, {}, {}", options.device, options.date)
            } else {
                format!("conflict, {}, {}, {number}", options.device, options.date)
            };
            let given = with_note(name, &note, is_folder, most)?;
            if used.insert(merge.rules.clash_key(&given)) {
                return Some(given);
            }
            number += 1;
        }
    }

    /// Whether `node` is a folder that is only here, with the very name and place of one that is no longer
    /// synced.
    fn is_leftover(&self, node: u32) -> bool {
        let current = &self.merge.nodes[at(node)];
        let above = self.merge.nodes[at(current.parent)].remote;
        let is_only_here = current.folder
            && current.fate == Fate::Keep
            && current.has_local()
            && !current.has_remote();
        is_only_here && self.like(above, node) != NONE
    }

    /// A folder with the name and place of one that is no longer synced is what stayed of that one, or
    /// was made in its place. Nothing in it is uploaded, and each file says so itself.
    fn tell_leftovers(&mut self) {
        if !self.two_way() {
            // No name is looked for on the drive then, so nothing has found them.
            let folders = self.merge.order.iter().copied();
            self.leftover = folders.filter(|folder| self.is_leftover(*folder)).collect();
        }
        let mut open: Vec<(u32, u32)> = Vec::new();
        for folder in &self.leftover {
            let above = self.merge.nodes[at(self.merge.nodes[at(*folder)].parent)].remote;
            open.push((*folder, self.like(above, *folder)));
        }
        while let Some((folder, there)) = open.pop() {
            for kid in self.merge.kids[at(folder)].clone() {
                let node = &self.merge.nodes[at(kid)];
                if node.fate != Fate::Keep || !node.has_local() {
                    continue;
                }
                let like = self.like(there, kid);
                if node.folder {
                    open.push((kid, like));
                } else if self.merge.local.item(node.local).hash != LocalHash::Unreadable {
                    // It is there too, and nobody knows whether it is the same.
                    let is_unknown = like != NONE && {
                        let like = self.merge.remote.item(like);
                        like.kind == RemoteKind::File && !like.link && like.hash.is_none()
                    };
                    let reason = if is_unknown {
                        Reason::NoHash
                    } else {
                        Reason::InExcluded
                    };
                    self.merge.report_node(kid, reason);
                }
            }
        }
    }

    /// What the remote folder `above` has in no synced folder under the very name of `node`; `NONE` when it
    /// is nothing.
    fn like(&self, above: u32, node: u32) -> u32 {
        let remote = self.merge.remote;
        let Ok(name) = std::str::from_utf8(&self.merge.nodes[at(node)].name) else {
            return NONE;
        };
        if above == NONE {
            return NONE;
        }
        remote
            .named(above, &self.key(name), self.merge.rules)
            .find(|item| {
                remote.scope[at(*item)] == Scope::Excluded && remote.item(*item).name == name
            })
            .unwrap_or(NONE)
    }

    fn name_copies(&mut self) {
        for place in 0..self.merge.order.len() {
            let node = self.merge.order[place];
            let current = &self.merge.nodes[at(node)];
            if !matches!(
                current.content,
                Content::KeepBoth | Content::Replace | Content::Fetch
            ) {
                continue;
            }
            let folder = if current.stay {
                self.merge.local_parent(node)
            } else {
                current.parent
            };
            if folder == NONE || !self.local_open(folder) {
                // It waits until the folder it is in syncs again.
                self.merge.nodes[at(node)].content = Content::Nothing;
                continue;
            }
            let name = match self.renamed.get(&node) {
                Some(given) => given.clone(),
                None => String::from_utf8_lossy(&current.name).into_owned(),
            };
            let length = self.path_length(folder);
            if let Some(copy) = self.free_name(folder, &name, false, length) {
                self.copies.insert(node, copy);
            } else {
                let current = &mut self.merge.nodes[at(node)];
                (current.content, current.nameless) = (Content::Nothing, true);
                self.merge.report_node(node, Reason::PathTooLong);
            }
        }
    }
}
