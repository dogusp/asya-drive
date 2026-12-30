//! The last part of planning: the steps, in an order in which each can run when its turn comes.
//!
//! Each side's folders are made, moved and renamed one by one on paper first. A step waits for
//! the one that makes its folder, frees its name, or takes its folder out of the item itself.
//! When steps wait for each other in a ring (two files swapping names), one item gets another name
//! for a moment. Contents follow, and what is deleted goes last, unless its name is needed.

use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use asya_drive_portable::{join_below, os_name};

use crate::{
    input::{
        Identity, LocalFacts, LocalHash, LocalKind, LocalRef, NONE, RemoteId, RemoteRef, Side,
        Timestamp, at, index,
    },
    merge::{Content, Fate, Merge, ROOT, Seen},
    names::{NamesHere, with_note},
    naming::Names,
    plan::{Action, Adopt, BaseUpdate, Before, LocalPath, Mode, RemoteFolder, Step, StepId, Why},
};

/// Why something cannot be done yet.
enum Blocked {
    /// It has to wait for this node; whether that node holds the name it needs.
    By(u32, bool),
    /// It cannot be done in this plan. The next one looks again.
    Never,
}

/// What a deletion takes along.
#[derive(Default)]
struct Unit {
    items: Vec<u32>,
    after: Vec<u32>,
}

/// One side as it is after the steps so far.
struct State {
    /// Where a node is now, once it has been moved: its folder and its name.
    now: HashMap<u32, (u32, Vec<u8>)>,
    made: Vec<bool>,
    gone: Vec<bool>,
    /// What still has to be made or moved.
    pending: Vec<bool>,
    /// The last step that made, moved or removed the node.
    last: Vec<u32>,
    paths: HashMap<u32, Arc<Path>>,
    /// The steps whose paths go through a folder where it is now.
    through: HashMap<u32, Vec<u32>>,
}

impl State {
    fn new(count: usize) -> Self {
        Self {
            now: HashMap::new(),
            made: vec![false; count],
            gone: vec![false; count],
            pending: vec![false; count],
            last: vec![NONE; count],
            paths: HashMap::new(),
            through: HashMap::new(),
        }
    }
}

struct Order<'m, 'a> {
    merge: &'m Merge<'a>,
    names: &'m Names,
    steps: Vec<Step>,
    local: State,
    remote: State,
    /// Items that stay where they are, since one side could not follow the other.
    barred: &'m HashSet<u32>,
    /// The folders the base has by now, for the items whose place a step records: the folder's
    /// node, and the step.
    placed: HashMap<u32, (u32, u32)>,
    /// The steps that forget an item, by the place the base has it at: its folder's id there, none
    /// for the root, and its name.
    forgotten: HashMap<(Option<&'a RemoteId>, &'a str), u32>,
    /// The same by the file or folder it was synced with.
    forgotten_here: HashMap<Identity, u32>,
    lookup: &'m Lookup,
    /// What was moved out of a folder that is no longer synced and leaves the base with it, by the
    /// step that forgets it. It takes no other part.
    released: HashMap<u32, u32>,
    /// The steps that record who an entry here is.
    recorded: HashMap<u32, u32>,
    /// What is to be deleted there, and has a name something else needs.
    wanted: HashSet<u32>,
}

/// What is looked up more than once, the same for every round of [`steps`].
struct Lookup {
    /// By folder that is excluded on the remote side: what the base has directly in it.
    synced_in: HashMap<u32, Vec<u32>>,
    /// For what is to be deleted on the remote side: the entries here with the identity it was synced
    /// with.
    namesakes: HashMap<Identity, Vec<u32>>,
    here: NamesHere,
}

impl Lookup {
    fn new(merge: &Merge<'_>) -> Self {
        let mut synced_in: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut namesakes: HashMap<Identity, Vec<u32>> = HashMap::new();
        for node in &merge.order {
            let known = &merge.nodes[at(*node)];
            let Some(base) = merge.base.get(at(known.base)) else {
                continue;
            };
            if merge.is_excluded(known.home) {
                synced_in.entry(known.home).or_default().push(*node);
            }
            if known.fate == Fate::DeleteRemote {
                namesakes.entry(base.local.identity).or_default();
            }
        }
        if !namesakes.is_empty() {
            for (entry, known) in (0..).zip(&merge.local.items).skip(1) {
                // Never the item itself: it got the number after that one was gone.
                if matches!(known.kind, LocalKind::Link | LocalKind::Special) {
                    continue;
                }
                if let Some(found) = namesakes.get_mut(&known.facts.identity) {
                    found.push(entry);
                }
            }
        }
        Self {
            synced_in,
            namesakes,
            here: NamesHere::default(),
        }
    }
}

/// The steps, and the nodes that cannot get their place because of what is in their way.
pub(crate) fn steps(merge: &Merge<'_>, names: &Names) -> (Vec<Step>, Vec<u32>) {
    // An item that one side would move and the other cannot would be moved with every plan. It
    // stays instead, which can keep others where they are.
    let lookup = Lookup::new(merge);
    let mut barred = HashSet::new();
    let mut round = 0;
    loop {
        round += 1;
        let half: Vec<u32> = {
            let order = ordered(merge, names, &lookup, &barred);
            let left_out = |node: &u32| {
                let wants = |side| order.wants(side, *node);
                order.is_left_behind(*node)
                    || if round <= ROUNDS {
                        order.is_half_done(*node)
                    } else {
                        wants(Side::Remote) && (wants(Side::Local) || merge.moved_out(*node))
                    }
            };
            let half: Vec<u32> = merge.order.iter().copied().filter(left_out).collect();
            if half.is_empty() {
                let waits = |node: &u32| {
                    order.local.pending[at(*node)]
                        || order.remote.pending[at(*node)]
                        || order.barred.contains(node)
                };
                let stuck = merge.order.iter().copied().filter(waits).collect();
                return (order.steps, stuck);
            }
            half
        };
        barred.extend(half);
    }
}

/// How often items are left out one after another, before all that move on both sides are.
const ROUNDS: usize = 16;

/// The steps that are taken even while everything else is withheld ([`Plan::withheld`](crate::Plan)): they put
/// right what the base or the mark says of a file, where they disagree, and wait for nothing.
pub(crate) fn settling(merge: &Merge<'_>, names: &Names) -> Vec<Step> {
    let lookup = Lookup::new(merge);
    let barred = HashSet::new();
    let mut order = begin(merge, names, &lookup, &barred);
    for node in &merge.order {
        let known = &merge.nodes[at(*node)];
        match known.content {
            Content::Settle => order.record_local(*node),
            Content::Renew if known.fate == Fate::Frozen => order.renew(*node),
            _ => {}
        }
    }
    order.steps
}

fn begin<'m, 'a>(
    merge: &'m Merge<'a>,
    names: &'m Names,
    lookup: &'m Lookup,
    barred: &'m HashSet<u32>,
) -> Order<'m, 'a> {
    let count = merge.nodes.len();
    Order {
        merge,
        names,
        steps: Vec::new(),
        local: State::new(count),
        remote: State::new(count),
        barred,
        placed: HashMap::new(),
        forgotten: HashMap::new(),
        forgotten_here: HashMap::new(),
        lookup,
        released: HashMap::new(),
        recorded: HashMap::new(),
        wanted: HashSet::new(),
    }
}

fn ordered<'m, 'a>(
    merge: &'m Merge<'a>,
    names: &'m Names,
    lookup: &'m Lookup,
    barred: &'m HashSet<u32>,
) -> Order<'m, 'a> {
    let mut order = begin(merge, names, lookup, barred);
    for item in &merge.dropped {
        let step = order.forget(*item, Vec::new());
        order.forgets(*item, step);
    }
    order.forget_rest(false);
    order.release();
    for node in &merge.order {
        order.local.pending[at(*node)] = order.wants(Side::Local, *node);
        order.remote.pending[at(*node)] = order.wants(Side::Remote, *node);
    }
    order.arrange(Side::Local);
    order.arrange(Side::Remote);
    for node in &merge.order {
        order.content(*node);
    }
    for side in [Side::Local, Side::Remote] {
        for node in &merge.order {
            order.remove(side, *node);
        }
    }
    order.forget_rest(true);
    order.give_way();
    order
}

fn removes(side: Side, fate: Fate) -> bool {
    match side {
        Side::Local => matches!(fate, Fate::DeleteLocal | Fate::Evict),
        Side::Remote => fate == Fate::DeleteRemote,
    }
}

impl<'a> Order<'_, 'a> {
    fn state(&self, side: Side) -> &State {
        match side {
            Side::Local => &self.local,
            Side::Remote => &self.remote,
        }
    }

    fn state_mut(&mut self, side: Side) -> &mut State {
        match side {
            Side::Local => &mut self.local,
            Side::Remote => &mut self.remote,
        }
    }

    /// Whether one side has moved the item, for good or for a moment, and then nothing more could be
    /// done.
    fn is_half_done(&self, node: u32) -> bool {
        let moved = |side| self.state(side).now.contains_key(&node);
        let waits = |side| self.state(side).pending[at(node)];
        (moved(Side::Local) || moved(Side::Remote)) && (waits(Side::Local) || waits(Side::Remote))
    }

    fn has(&self, side: Side, node: u32) -> bool {
        let node = &self.merge.nodes[at(node)];
        match side {
            Side::Local => node.l == Seen::Present,
            Side::Remote => node.r == Seen::Present,
        }
    }

    /// The name an item gets.
    fn name(&self, node: u32) -> &[u8] {
        match self.names.renamed.get(&node) {
            Some(name) => name.as_bytes(),
            None => &self.merge.nodes[at(node)].name,
        }
    }

    fn name_text(&self, node: u32) -> String {
        String::from_utf8_lossy(self.name(node)).into_owned()
    }

    /// Where a node was when the plan was made.
    fn origin(&self, side: Side, node: u32) -> (u32, &'a [u8]) {
        let merge = self.merge;
        let known = &merge.nodes[at(node)];
        match side {
            Side::Local => (
                merge.local_parent(node),
                &merge.local.item(known.local).name,
            ),
            Side::Remote => (
                merge.remote_parent(node),
                merge.remote.item(known.remote).name.as_bytes(),
            ),
        }
    }

    /// Where it is now: its folder's node ([`NONE`] when that has none) and its name.
    fn location(&self, side: Side, node: u32) -> (u32, &[u8]) {
        if let Some((folder, name)) = self.state(side).now.get(&node) {
            (*folder, name)
        } else if self.has(side, node) {
            self.origin(side, node)
        } else {
            (self.merge.nodes[at(node)].parent, self.name(node))
        }
    }

    /// Whether the node has to be made or moved on that side.
    fn wants(&self, side: Side, node: u32) -> bool {
        let known = &self.merge.nodes[at(node)];
        if node == ROOT
            || known.fate != Fate::Keep
            || known.stay
            || self.barred.contains(&node)
            || self.released.contains_key(&node)
            || side == Side::Remote && self.merge.options.mode == Mode::DownloadOnly
        {
            return false;
        }
        if self.has(side, node) {
            self.origin(side, node) != (known.parent, self.name(node))
        } else {
            match side {
                Side::Local => !known.no_local,
                Side::Remote => !known.no_remote,
            }
        }
    }

    fn arrange(&mut self, side: Side) {
        let mut queue: VecDeque<u32> = self
            .merge
            .order
            .iter()
            .copied()
            .filter(|node| self.state(side).pending[at(*node)])
            .collect();
        let mut waiting: BTreeMap<u32, (u32, bool)> = BTreeMap::new();
        let mut waiters: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut names = 0_u32;
        loop {
            while let Some(node) = queue.pop_front() {
                waiting.remove(&node);
                let removing = removes(side, self.merge.nodes[at(node)].fate);
                if self.state(side).gone[at(node)]
                    || !removing && !self.state(side).pending[at(node)]
                {
                    continue;
                }
                let done = if removing {
                    self.unit(side, node)
                        .map(|unit| self.emit_removal(side, node, unit))
                } else {
                    self.settle(side, node)
                };
                match done {
                    Ok(()) => queue.extend(waiters.remove(&node).unwrap_or_default()),
                    Err(Blocked::By(other, by_name)) => {
                        if removes(side, self.merge.nodes[at(other)].fate) {
                            if side == Side::Remote {
                                self.wanted.insert(other);
                            }
                            // Its deletion is only wanted now, so nothing else starts it.
                            if !waiting.contains_key(&other) {
                                queue.push_back(other);
                            }
                        }
                        waiting.insert(node, (other, by_name));
                        waiters.entry(other).or_default().push(node);
                    }
                    Err(Blocked::Never) => {}
                }
            }
            let Some(other) = self.ring(side, &waiting) else {
                break;
            };
            names += 1;
            if !self.make_room(side, other, names) {
                break;
            }
            queue.extend(waiters.remove(&other).unwrap_or_default());
        }
    }

    /// The first item, in a ring of steps that wait for each other, that holds a name another
    /// needs.
    fn ring(&self, side: Side, waiting: &BTreeMap<u32, (u32, bool)>) -> Option<u32> {
        let mut passed: HashSet<u32> = HashSet::new();
        for start in waiting.keys() {
            let mut way = Vec::new();
            let mut node = *start;
            while passed.insert(node) {
                way.push(node);
                match waiting.get(&node) {
                    Some((other, _)) => node = *other,
                    None => break,
                }
            }
            let Some(begin) = way.iter().position(|passed| *passed == node) else {
                continue;
            };
            let found = way[begin..]
                .iter()
                .filter_map(|node| waiting.get(node))
                .filter(|(_, by_name)| *by_name)
                .map(|(other, _)| *other)
                .filter(|other| self.has(side, *other) && !self.state(side).now.contains_key(other))
                .min();
            if found.is_some() {
                return found;
            }
        }
        None
    }

    /// Makes one item or moves it to its place, if that can be done now.
    fn settle(&mut self, side: Side, node: u32) -> Result<(), Blocked> {
        let known = &self.merge.nodes[at(node)];
        let folder = known.parent;
        if self.released.contains_key(&folder) {
            // On the other side it is not where the user has it here.
            return Err(Blocked::Never);
        }
        if !self.has(side, folder) && !self.state(side).made[at(folder)] {
            return Err(if self.state(side).pending[at(folder)] {
                Blocked::By(folder, false)
            } else {
                Blocked::Never
            });
        }
        let moves = self.has(side, node);
        if moves && known.folder {
            self.not_inside(side, node, folder)?;
        }
        self.name_free(side, node)?;
        if moves {
            let name = self.name(node).to_vec();
            self.emit_move(side, node, folder, &name, false);
        } else if known.folder {
            self.emit_folder(side, node);
        }
        let state = self.state_mut(side);
        state.pending[at(node)] = false;
        state.made[at(node)] = true;
        Ok(())
    }

    /// Whether `folder` is outside of `node` by now.
    fn not_inside(&self, side: Side, node: u32, folder: u32) -> Result<(), Blocked> {
        let mut above = folder;
        let mut wait = None;
        while above != ROOT && above != NONE {
            if above == node {
                return Err(wait.map_or(Blocked::Never, |other| Blocked::By(other, false)));
            }
            if wait.is_none() && self.has(side, above) && self.state(side).pending[at(above)] {
                wait = Some(above);
            }
            above = self.folder_of(side, above);
        }
        Ok(())
    }

    /// The nearest folder above a node that has a node itself: one that is here in a folder that
    /// does not sync is below the folders around that one too.
    fn folder_of(&self, side: Side, node: u32) -> u32 {
        let folder = self.location(side, node).0;
        if folder != NONE {
            return folder;
        }
        let merge = self.merge;
        let known = &merge.nodes[at(node)];
        let (mut above, parent, nodes) = match side {
            Side::Local => (known.local, &merge.local.parent, &merge.local_node),
            Side::Remote => (known.remote, &merge.remote.parent, &merge.remote_node),
        };
        loop {
            above = parent[at(above)];
            if above == NONE {
                return ROOT;
            }
            if nodes[at(above)] != NONE {
                return nodes[at(above)];
            }
        }
    }

    /// The nodes that had the place of `node` when the plan was made ([`NONE`] for what is none).
    fn before(&self, side: Side, node: u32) -> Vec<u32> {
        let merge = self.merge;
        let folder = &merge.nodes[at(merge.nodes[at(node)].parent)];
        let mut found: Vec<u32> = match side {
            Side::Local => self
                .lookup
                .here
                .of(merge.local, merge.rules, folder.local, self.name(node))
                .into_iter()
                .map(|entry| merge.local_node[at(entry)])
                .collect(),
            Side::Remote => merge
                .remote
                .named(
                    folder.remote,
                    &merge.rules.clash_key(&self.name_text(node)),
                    merge.rules,
                )
                .map(|item| merge.remote_node[at(item)])
                .collect(),
        };
        found.retain(|other| *other != node);
        found
    }

    fn name_free(&self, side: Side, node: u32) -> Result<(), Blocked> {
        let state = self.state(side);
        for other in self.before(side, node) {
            if other == NONE {
                return Err(Blocked::Never);
            }
            if state.gone[at(other)] || state.now.contains_key(&other) {
                continue;
            }
            return Err(
                if state.pending[at(other)] || removes(side, self.merge.nodes[at(other)].fate) {
                    Blocked::By(other, true)
                } else {
                    Blocked::Never
                },
            );
        }
        Ok(())
    }

    /// The path of a local folder now.
    fn folder_path(&mut self, node: u32) -> Arc<Path> {
        if node == ROOT {
            return Arc::from(Path::new(""));
        }
        if let Some(path) = self.local.paths.get(&node) {
            return Arc::clone(path);
        }
        let path: Arc<Path> = self.local_path(node).path().into();
        self.local.paths.insert(node, Arc::clone(&path));
        path
    }

    /// Where a node is now, or will be made.
    fn local_path(&mut self, node: u32) -> LocalPath {
        let (folder, name) = self.location(Side::Local, node);
        let name = name.to_vec();
        let folder = if folder == NONE {
            // In a folder that does not sync: its path is as scanned, below the last that does.
            let local = self.merge.local;
            let mut above = local.parent[at(self.merge.nodes[at(node)].local)];
            let mut names = Vec::new();
            while self.merge.local_node[at(above)] == NONE {
                names.push(os_name(&local.item(above).name));
                above = local.parent[at(above)];
            }
            let mut path: PathBuf = self
                .folder_path(self.merge.local_node[at(above)])
                .to_path_buf();
            for name in names.iter().rev() {
                path = join_below(&path, name);
            }
            path.into()
        } else {
            self.folder_path(folder)
        };
        LocalPath::new(folder, &name)
    }

    /// The steps on `side` that decided where the node is: its own, and those of the folders it is
    /// in, as far as they are not implied by a later one.
    fn way(&self, side: Side, node: u32) -> Vec<u32> {
        let mut found: Vec<u32> = Vec::new();
        let mut above = node;
        while above != ROOT && above != NONE {
            let last = self.state(side).last[at(above)];
            if last != NONE && found.iter().all(|step| *step < last) {
                found.push(last);
            }
            above = self.folder_of(side, above);
        }
        found
    }

    /// The steps that freed the place of `node`.
    fn freed(&self, side: Side, node: u32) -> Vec<u32> {
        self.before(side, node)
            .iter()
            .filter(|other| **other != NONE)
            .map(|other| self.state(side).last[at(*other)])
            .filter(|step| *step != NONE)
            .collect()
    }

    fn push(
        &mut self,
        action: Action,
        id: Option<RemoteId>,
        mut after: Vec<u32>,
        mut base: BaseUpdate,
    ) -> u32 {
        base.before = self.base_before(&action, id.as_ref());
        after.extend(self.place_left(&base));
        after.extend(self.file_left(&action, id.as_ref()));
        after.sort_unstable();
        after.dedup();
        after.shrink_to_fit();
        let step = index(self.steps.len());
        if base.facts
            && let Action::Record { local, .. }
            | Action::Upload { local, .. }
            | Action::CreateRemoteFolder { local, .. }
            | Action::Update { local, .. } = &action
        {
            self.recorded.insert(local.0, step);
        }
        self.steps.push(Step {
            action,
            id,
            after: after.into_iter().map(StepId).collect(),
            base,
        });
        step
    }

    /// What the base has to say still of a file that is online only before the step or after it
    /// ([`Before`]).
    fn base_before(&self, action: &Action, id: Option<&RemoteId>) -> Before {
        let (Action::Record { local, .. }
        | Action::RecordLocal { local }
        | Action::RenewOnline { local, .. }
        | Action::Fetch { local, .. }
        | Action::FreeSpace { local, .. }) = action
        else {
            return Before::Any;
        };
        let Some(id) = id else {
            return Before::Any;
        };
        let base = self.merge.base;
        let found = base.binary_search_by(|item| item.id.cmp(id)).ok();
        let known = found.map(|item| &base[item]);
        let is_online = matches!(
            action,
            Action::RenewOnline { .. } | Action::FreeSpace { .. }
        ) || self.merge.local.get(*local).mark().is_some()
            || known.is_some_and(|known| known.online.is_some());
        // Another step of this plan forgets it, maybe before this one.
        let is_dropped = || found.is_some_and(|item| self.merge.dropped.contains(&index(item)));
        if !is_online || is_dropped() {
            return Before::Any;
        }
        known.map_or(Before::Absent, |known| {
            Before::Is(Adopt {
                local: known.local,
                local_hash: known.local_hash.clone(),
                online: known.online.clone(),
            })
        })
    }

    /// The step that forgets what the base has at the place that is recorded: with two items at one
    /// place, a crash between the two steps would make one the other's old version.
    fn place_left(&self, base: &BaseUpdate) -> Option<u32> {
        let (RemoteFolder::Id(folder), name) = base.place.as_ref()? else {
            return None;
        };
        if self.forgotten.is_empty() {
            return None;
        }
        let remote = self.merge.remote;
        let folder = if *folder == remote.item(remote.root).id {
            None
        } else {
            let node = self.merge.remote_node.get(at(remote.find(folder)));
            let node = *node.filter(|node| **node != NONE)?;
            Some(self.old_id(node)?)
        };
        self.forgotten.get(&(folder.as_ref(), &**name)).copied()
    }

    /// Remembers that `step` forgets a base item.
    fn forgets(&mut self, item: u32, step: u32) {
        let base = self.merge.base;
        let known = &base[at(item)];
        let folder = base.binary_search_by(|other| other.id.cmp(&known.parent));
        let folder = folder.is_ok().then_some(&known.parent);
        self.forgotten.insert((folder, &known.name), step);
        self.forgotten_here.insert(known.local.identity, step);
    }

    /// The steps that forget items that were synced with the file or folder `action` is about, or
    /// with the one its own item was: while the base has both, one tells what became of the other.
    fn file_left(&self, action: &Action, id: Option<&RemoteId>) -> Vec<u32> {
        if self.forgotten_here.is_empty() || *action == Action::Forget {
            return Vec::new();
        }
        let base = self.merge.base;
        let own = id
            .and_then(|id| base.binary_search_by(|item| item.id.cmp(id)).ok())
            .map(|item| base[item].local.identity);
        let here = match action {
            Action::Record { local, .. }
            | Action::Upload { local, .. }
            | Action::CreateRemoteFolder { local, .. }
            | Action::Update { local, .. }
            | Action::Replace { local, .. }
            | Action::RenewOnline { local, .. }
            | Action::Fetch { local, .. }
            | Action::FreeSpace { local, .. }
            | Action::RecordLocal { local }
            | Action::KeepBoth { local, .. } => Some(self.merge.local.item(local.0).facts.identity),
            _ => None,
        };
        own.into_iter()
            .chain(here)
            .filter_map(|identity| self.forgotten_here.get(&identity).copied())
            .collect()
    }

    /// Remembers that `step` uses a path in `folder`, which must not move before it is done. Only
    /// for steps made while folders still move.
    fn goes_through(&mut self, folder: u32, step: u32) {
        let mut above = folder;
        while above != ROOT && above != NONE {
            self.local.through.entry(above).or_default().push(step);
            above = self.folder_of(Side::Local, above);
        }
    }

    /// Whether the base may say by now that `node` is in `folder`, and the steps that must have run
    /// for that. It may not while it does not have the folder, or has it inside `node`: after a
    /// crash neither would hang on the root.
    fn may_be_in(&self, node: u32, folder: u32) -> Option<Vec<u32>> {
        let mut after: Vec<u32> = Vec::new();
        let mut above = folder;
        // The base is a tree and stays one; were it not, this ends all the same.
        let mut left = self.merge.nodes.len();
        while above != ROOT {
            if above == node || above == NONE || left == 0 {
                return None;
            }
            left -= 1;
            if let Some((folder, step)) = self.placed.get(&above) {
                if after.iter().all(|other| other < step) {
                    after.push(*step);
                }
                above = *folder;
            } else if self.merge.nodes[at(above)].base == NONE {
                return None;
            } else {
                above = self.merge.nodes[at(above)].home;
            }
        }
        Some(after)
    }

    /// Records what is already the same on both sides for the folders above a new item, so that the
    /// base has them before it.
    fn record_above(&mut self, folder: u32) {
        let mut open = Vec::new();
        let mut above = folder;
        while above != ROOT && !self.placed.contains_key(&above) {
            let known = &self.merge.nodes[at(above)];
            if known.base != NONE {
                break;
            }
            open.push(above);
            above = known.parent;
        }
        for folder in open.into_iter().rev() {
            let known = &self.merge.nodes[at(folder)];
            if known.has_local() && known.has_remote() && known.fate == Fate::Keep {
                self.both(folder);
            }
        }
    }

    fn remote_ref(&self, node: u32) -> RemoteRef {
        RemoteRef(self.merge.nodes[at(node)].remote)
    }

    fn local_ref(&self, node: u32) -> LocalRef {
        LocalRef(self.merge.nodes[at(node)].local)
    }

    /// The id the node is known by: the remote one, or the base's when it is gone there.
    fn id(&self, node: u32) -> Option<RemoteId> {
        let known = &self.merge.nodes[at(node)];
        self.old_id(node).or_else(|| {
            known
                .has_remote()
                .then(|| self.merge.remote.item(known.remote).id.clone())
        })
    }

    fn old_id(&self, node: u32) -> Option<RemoteId> {
        let known = &self.merge.nodes[at(node)];
        let base = if known.base == NONE {
            known.replaced
        } else {
            known.base
        };
        (base != NONE).then(|| self.merge.base[at(base)].id.clone())
    }

    /// The base's id, when the recorded item will have another.
    fn replaces(&self, node: u32) -> Option<RemoteId> {
        let old = self.old_id(node)?;
        let known = &self.merge.nodes[at(node)];
        (!known.has_remote() || self.merge.remote.item(known.remote).id != old).then_some(old)
    }

    fn remote_folder(&self, node: u32) -> Option<RemoteFolder> {
        let known = &self.merge.nodes[at(node)];
        if known.has_remote() {
            Some(RemoteFolder::Id(
                self.merge.remote.item(known.remote).id.clone(),
            ))
        } else if self.remote.made[at(node)] {
            Some(RemoteFolder::MadeBy(StepId(self.remote.last[at(node)])))
        } else {
            None
        }
    }

    /// The place both sides agree on once the steps so far have run: folder and name each on its
    /// own, and what they do not agree on stays as the base has it.
    fn agreed(&self, node: u32) -> Option<(u32, String)> {
        let known = &self.merge.nodes[at(node)];
        let base = (known.base != NONE).then(|| &self.merge.base[at(known.base)]);
        let (here, name) = self.location(Side::Local, node);
        let (there, other_name) = self.location(Side::Remote, node);
        let folder = if here == there {
            here
        } else {
            base.map(|_| known.home)?
        };
        let name = if name == other_name {
            String::from_utf8_lossy(other_name).into_owned()
        } else {
            base?.name.clone()
        };
        (folder != NONE).then_some((folder, name))
    }

    /// The place to record with a step, when the base does not have it already.
    fn new_place(&self, node: u32) -> Option<(RemoteFolder, String)> {
        let known = &self.merge.nodes[at(node)];
        let (folder, name) = self.agreed(node)?;
        if known.base != NONE {
            let base = &self.merge.base[at(known.base)];
            // A folder that is forgotten and made anew has another id.
            let same = folder == ROOT || self.merge.nodes[at(folder)].base != NONE;
            if same && folder == known.home && name == base.name && base.interim.is_none() {
                return None;
            }
        }
        Some((self.remote_folder(folder)?, name))
    }

    fn emit_folder(&mut self, side: Side, node: u32) {
        let folder = self.merge.nodes[at(node)].parent;
        self.record_above(folder);
        let mut after = self.way(side, folder);
        let above = self.may_be_in(node, folder);
        // Where the base has its folder inside it, or does not have it yet, its old place stays for
        // now.
        let recorded = above.is_some() || self.merge.nodes[at(node)].base == NONE;
        after.extend(above.unwrap_or_default());
        after.extend(self.freed(side, node));
        let to = self.local_path(node);
        let (action, id) = match side {
            Side::Local => (
                Action::CreateLocalFolder {
                    remote: self.remote_ref(node),
                    to,
                },
                self.id(node),
            ),
            Side::Remote => {
                after.extend(self.way(Side::Local, node));
                let Some(parent) = self.remote_folder(folder) else {
                    return;
                };
                (
                    Action::CreateRemoteFolder {
                        local: self.local_ref(node),
                        from: to,
                        parent,
                        name: self.name_text(node),
                    },
                    None,
                )
            }
        };
        let base = BaseUpdate {
            replaces: self.replaces(node),
            place: self
                .remote_folder(folder)
                .filter(|_| recorded)
                .map(|folder| (folder, self.name_text(node))),
            facts: true,
            ..BaseUpdate::default()
        };
        let placed = base.place.is_some();
        let step = self.push(action, id, after, base);
        self.state_mut(side).last[at(node)] = step;
        self.goes_through(self.folder_of(Side::Local, node), step);
        if placed {
            self.placed.insert(node, (folder, step));
        }
    }

    fn emit_move(&mut self, side: Side, node: u32, folder: u32, name: &[u8], interim: bool) {
        let mut after = self.way(side, node);
        if folder != NONE {
            after.extend(self.way(side, folder));
        }
        if !interim {
            after.extend(self.freed(side, node));
        }
        let from = self.local_path(node);
        let old_folder = self.folder_of(Side::Local, node);
        if side == Side::Local {
            after.extend(self.local.through.remove(&node).unwrap_or_default());
        }
        let stays = self.location(side, node).0 == folder;
        let state = self.state_mut(side);
        state.now.insert(node, (folder, name.to_vec()));
        state.paths.clear();
        let action = match side {
            Side::Local => Action::MoveLocal {
                local: self.local_ref(node),
                remote: self.has(Side::Remote, node).then(|| self.remote_ref(node)),
                from,
                to: self.local_path(node),
                interim,
            },
            Side::Remote => {
                // The remote item follows the local one, which is in its place by now.
                after.extend(self.way(Side::Local, node));
                Action::MoveRemote {
                    remote: self.remote_ref(node),
                    parent: if stays {
                        None
                    } else {
                        self.remote_folder(folder)
                    },
                    name: String::from_utf8_lossy(name).into_owned(),
                    interim,
                }
            }
        };
        let both = self.has(Side::Local, node) && self.has(Side::Remote, node);
        let last = side == Side::Remote || !self.remote.pending[at(node)];
        // When the base does not have the folder where it is now, the place is recorded later.
        let based = self.merge.nodes[at(node)].base != NONE;
        let place = if based && both && !interim && last {
            self.agreed(node)
                .and_then(|(folder, _)| self.may_be_in(node, folder))
                .and_then(|steps| {
                    let place = self.new_place(node)?;
                    after.extend(steps);
                    Some(place)
                })
        } else {
            None
        };
        let agreed = self.agreed(node).filter(|_| place.is_some());
        let base = BaseUpdate {
            place,
            ..BaseUpdate::default()
        };
        let step = self.push(action, self.id(node), after, base);
        self.state_mut(side).last[at(node)] = step;
        if let Some((folder, _)) = agreed {
            self.placed.insert(node, (folder, step));
        }
        self.goes_through(self.folder_of(Side::Local, node), step);
        if side == Side::Local {
            self.goes_through(old_folder, step);
            self.local.through.entry(node).or_default().push(step);
        }
    }

    /// Gives an item another name for a moment; whether there is one.
    fn make_room(&mut self, side: Side, node: u32, number: u32) -> bool {
        let (folder, name) = self.location(side, node);
        let name = String::from_utf8_lossy(name).into_owned();
        let above = self.folder_path(folder).as_os_str().len() + 1;
        let most = self.merge.options.path_limit.saturating_sub(above);
        let folder_node = &self.merge.nodes[at(folder)];
        let mut number = number;
        let given = loop {
            let Some(given) = with_note(
                &name,
                &format!("moving {number}"),
                self.merge.nodes[at(node)].folder,
                most,
            ) else {
                return false;
            };
            let taken = !self
                .lookup
                .here
                .of(
                    self.merge.local,
                    self.merge.rules,
                    folder_node.local,
                    given.as_bytes(),
                )
                .is_empty()
                || self
                    .merge
                    .remote
                    .named(
                        folder_node.remote,
                        &self.merge.rules.clash_key(&given),
                        self.merge.rules,
                    )
                    .next()
                    .is_some()
                || self
                    .merge
                    .unsure_in(folder_node.remote)
                    .iter()
                    .any(|item| self.merge.remote.item(*item).name == given)
                || self.merge.kids[at(folder)]
                    .iter()
                    .any(|kid| self.name(*kid) == given.as_bytes());
            if !taken {
                break given;
            }
            number = number.wrapping_add(1);
        };
        self.emit_move(side, node, folder, given.as_bytes(), true);
        true
    }

    /// What was moved out of a folder that is no longer synced, and does not follow on the drive in
    /// this plan: its name cannot be held there, or only this computer follows. While the base has
    /// that folder, it is an item that was moved. Without the folder nothing would tell it from what
    /// is still in there, and has to go. So it leaves the base first, and is a new file from then on.
    /// So does what the base has in it, from the bottom, for the same reason.
    fn release(&mut self) {
        let merge = self.merge;
        let lookup = self.lookup;
        let inside = |node: &u32| lookup.synced_in.get(node).into_iter().flatten().copied();
        let stays = |node: &u32| {
            let known = &merge.nodes[at(*node)];
            let stays = known.fate != Fate::Keep || known.stay || self.barred.contains(node);
            // Where its folder is not known, nothing tells whose move it was.
            known.home == NONE || stays && merge.leaves(known.home)
        };
        let mut found: Vec<u32> = merge
            .order
            .iter()
            .copied()
            .filter(|node| merge.moved_out(*node) && stays(node))
            .collect();
        let mut seen: HashSet<u32> = found.iter().copied().collect();
        let mut next = 0;
        while let Some(folder) = found.get(next).copied() {
            next += 1;
            found.extend(
                inside(&folder).filter(|item| merge.moved_out(*item) && seen.insert(*item)),
            );
        }
        for node in found.iter().rev() {
            let after = inside(node)
                .filter_map(|item| self.released.get(&item).copied())
                .collect();
            let base = merge.nodes[at(*node)].base;
            let step = self.forget(base, after);
            self.forgets(base, step);
            self.released.insert(*node, step);
        }
    }

    /// The step after which the base no longer has the item in the folder it was in.
    fn left_home(&self, node: u32) -> Option<u32> {
        let home = self.merge.nodes[at(node)].home;
        let placed = self.placed.get(&node);
        self.released.get(&node).copied().or_else(|| {
            placed
                .filter(|(folder, _)| *folder != home)
                .map(|(_, step)| *step)
        })
    }

    /// Whether an item that was moved out would lose its folder in the base without having a new one.
    fn is_left_behind(&self, node: u32) -> bool {
        self.merge.moved_out(node)
            && self.merge.leaves(self.merge.nodes[at(node)].home)
            && self.left_home(node).is_none()
    }

    /// The steps after which the base may lose a folder that is no longer synced: by then it has
    /// everything that was moved out of it elsewhere, or not at all. `None` while it does not.
    fn emptied(&self, folder: u32) -> Option<Vec<u32>> {
        let mut after = Vec::new();
        for item in self.lookup.synced_in.get(&folder).into_iter().flatten() {
            match self.left_home(*item) {
                Some(step) => after.push(step),
                None if self.merge.moved_out(*item) => return None,
                None => {}
            }
        }
        Some(after)
    }

    /// The steps after which every entry here that has the identity of `node` is known to be another
    /// item: another hard link, or without birth times a renamed file or a new one with the same
    /// number. `None` while there is one of which nobody knows that, for example because it does not
    /// sync: then nothing proves that `node` was deleted here
    /// ([`Check::LocalStillAbsent`](crate::Check::LocalStillAbsent)).
    fn proven(&self, node: u32) -> Option<Vec<u32>> {
        let merge = self.merge;
        let identity = &merge
            .base
            .get(at(merge.nodes[at(node)].base))?
            .local
            .identity;
        let mut after = Vec::new();
        for entry in self.lookup.namesakes.get(identity).into_iter().flatten() {
            let other = merge.local_node[at(*entry)];
            let is_known = merge.nodes.get(at(other)).is_some_and(|known| {
                let base = merge.base.get(at(known.base));
                base.is_some_and(|base| base.local.identity == *identity)
                    && matches!(known.fate, Fate::Keep | Fate::Frozen)
                    // Another file takes its place, and the base has that one then.
                    && !matches!(
                        known.content,
                        Content::Replace
                            | Content::KeepBoth
                            | Content::Renew
                            | Content::Fetch
                            | Content::Free
                    )
                    && !self.released.contains_key(&other)
            });
            if !is_known {
                after.push(*self.recorded.get(entry)?);
            }
        }
        Some(after)
    }

    /// Something needs the name there of an item whose deletion here cannot be proven, and may be
    /// that very item: a folder without birth times whose name got a capital. Each would wait for
    /// the other for ever. So once nothing else is left to do the item is forgotten instead, and both
    /// are new.
    fn give_way(&mut self) {
        if !self.steps.is_empty() || !self.merge.questions.is_empty() {
            return;
        }
        let merge = self.merge;
        let wanted = self.wanted.iter().copied();
        let mut found: Vec<u32> = wanted.filter(|node| !self.remote.gone[at(*node)]).collect();
        found.sort_unstable();
        for node in found {
            let base = merge.nodes[at(node)].base;
            let step = self.forget(base, Vec::new());
            self.forgets(base, step);
        }
    }

    /// Everything a deletion would take along, when all of it is to go.
    fn unit(&self, side: Side, node: u32) -> Result<Unit, Blocked> {
        let merge = self.merge;
        let state = self.state(side);
        let fate = merge.nodes[at(node)].fate;
        let mut unit = Unit::default();
        let mut open = vec![node];
        while let Some(folder) = open.pop() {
            let known = &merge.nodes[at(folder)];
            if self.released.contains_key(&folder) {
                return Err(Blocked::Never);
            }
            let after = match fate {
                Fate::Evict => self.emptied(folder),
                Fate::DeleteRemote => self.proven(folder),
                _ => Some(Vec::new()),
            };
            unit.after.extend(after.ok_or(Blocked::Never)?);
            let inside: Vec<u32> = match side {
                Side::Local => merge
                    .local
                    .children(known.local)
                    .iter()
                    .map(|entry| merge.local_node[at(*entry)])
                    .collect(),
                Side::Remote => merge
                    .remote
                    .children(known.remote)
                    .iter()
                    .map(|item| merge.remote_node[at(*item)])
                    .collect(),
            };
            for other in inside {
                if other == NONE {
                    return Err(Blocked::Never);
                }
                let left = state.gone[at(other)]
                    || state.now.get(&other).is_some_and(|(now, _)| *now != folder);
                if left {
                    unit.after.push(state.last[at(other)]);
                } else if merge.nodes[at(other)].fate == fate {
                    unit.items.push(other);
                    open.push(other);
                } else if state.pending[at(other)] {
                    return Err(Blocked::By(other, false));
                } else {
                    return Err(Blocked::Never);
                }
            }
        }
        Ok(unit)
    }

    /// Takes away what stands for an online-only file, by itself: in the trash it would be a file
    /// without content.
    fn emit_online_removal(&mut self, node: u32, before: &[u32]) {
        let mut after = self.way(Side::Local, node);
        after.extend(before.iter().filter(|step| **step != NONE));
        let folder = self.folder_of(Side::Local, node);
        let known = &self.merge.nodes[at(node)];
        let is_excluded = known.fate == Fate::Evict;
        let is_counted = self.merge.deletes(known) == Some(Side::Local)
            && !self.merge.agreed(Side::Local, known);
        let action = Action::RemoveOnline {
            local: self.local_ref(node),
            at: self.local_path(node),
            why: if is_excluded {
                Why::Excluded
            } else {
                Why::Deleted
            },
            remote: is_excluded.then(|| self.remote_ref(node)),
        };
        let base = BaseUpdate {
            remove: self.old_id(node).into_iter().collect(),
            deleted: is_counted.then_some(Side::Local),
            ..BaseUpdate::default()
        };
        let step = self.push(action, self.old_id(node), after, base);
        self.goes_through(folder, step);
        self.local.gone[at(node)] = true;
        self.local.last[at(node)] = step;
    }

    /// The same without what is online only, which goes first: a folder is put into the trash once nothing
    /// in it is without content.
    fn without_online(&mut self, unit: Unit) -> Unit {
        let Unit { items, mut after } = unit;
        let (online, items): (Vec<u32>, Vec<u32>) = items
            .into_iter()
            .partition(|item| self.merge.is_online(*item));
        for item in online {
            self.emit_online_removal(item, &[]);
            after.push(self.local.last[at(item)]);
        }
        Unit { items, after }
    }

    fn emit_removal(&mut self, side: Side, node: u32, mut unit: Unit) {
        if side == Side::Local {
            if self.merge.is_online(node) {
                self.emit_online_removal(node, &unit.after);
                return;
            }
            unit = self.without_online(unit);
        }
        let mut after = self.way(side, node);
        after.extend(unit.after.iter().filter(|step| **step != NONE));
        let nodes = &self.merge.nodes;
        let folder = self.folder_of(Side::Local, node);
        let absent = if side == Side::Remote {
            let mut folders = HashSet::new();
            let mut absent = Vec::with_capacity(unit.items.len() + 1);
            for item in std::iter::once(&node).chain(&unit.items) {
                let known = &self.merge.base[at(nodes[at(*item)].base)];
                folders.insert(nodes[at(*item)].home);
                absent.push((self.absent_path(*item), known.local.identity));
            }
            for folder in folders {
                after.extend(self.last_place(folder));
            }
            absent
        } else {
            Vec::new()
        };
        let action = match side {
            Side::Local => {
                let why = if nodes[at(node)].fate == Fate::Evict {
                    Why::Excluded
                } else {
                    Why::Deleted
                };
                let copies = if why == Why::Excluded {
                    std::iter::once(&node)
                        .chain(&unit.items)
                        .filter(|item| !nodes[at(**item)].folder)
                        .map(|item| (self.local_ref(*item), self.remote_ref(*item)))
                        .collect()
                } else {
                    Vec::new()
                };
                Action::TrashLocal {
                    local: self.local_ref(node),
                    at: self.local_path(node),
                    contents: unit
                        .items
                        .iter()
                        .map(|item| self.local_ref(*item))
                        .collect(),
                    why,
                    copies,
                }
            }
            Side::Remote => Action::DeleteRemote {
                remote: self.remote_ref(node),
                contents: unit
                    .items
                    .iter()
                    .map(|item| self.remote_ref(*item))
                    .collect(),
                absent,
            },
        };
        // The user is asked about files, and has the last word about those.
        let deleted = std::iter::once(&node).chain(&unit.items).any(|item| {
            let known = &nodes[at(*item)];
            self.merge.deletes(known) == Some(side) && !self.merge.agreed(side, known)
        });
        let base = BaseUpdate {
            remove: std::iter::once(&node)
                .chain(&unit.items)
                .filter_map(|item| self.old_id(*item))
                .collect(),
            deleted: deleted.then_some(side),
            ..BaseUpdate::default()
        };
        let step = self.push(action, self.old_id(node), after, base);
        if side == Side::Local {
            self.goes_through(folder, step);
        }
        let state = self.state_mut(side);
        for item in std::iter::once(node).chain(unit.items) {
            state.gone[at(item)] = true;
            state.last[at(item)] = step;
        }
    }

    /// Where the base has an item that is not here any more, by the folders as they are now.
    fn absent_path(&mut self, node: u32) -> LocalPath {
        let known = &self.merge.nodes[at(node)];
        let base = &self.merge.base[at(known.base)];
        let name = base
            .interim
            .as_ref()
            .filter(|interim| interim.side == Side::Local)
            .map_or(&base.name, |interim| &interim.name);
        // Its folders that are gone as well, from the bottom.
        let mut names = vec![name.as_str()];
        let mut above = known.home;
        while above != NONE && !self.is_here(above) && names.len() <= self.merge.base.len() {
            let known = &self.merge.nodes[at(above)];
            let Some(base) = self.merge.base.get(at(known.base)) else {
                above = NONE;
                break;
            };
            names.push(&base.name);
            above = known.home;
        }
        let name = names.remove(0);
        let mut path = if above == NONE {
            PathBuf::new()
        } else {
            self.folder_path(above).to_path_buf()
        };
        for name in names.iter().rev() {
            path = join_below(&path, name.as_ref());
        }
        LocalPath::new(path.into(), name.as_bytes())
    }

    fn is_here(&self, node: u32) -> bool {
        node == ROOT || self.has(Side::Local, node) || self.local.last[at(node)] != NONE
    }

    /// The steps that decided the path of a folder of the base, or of the nearest above it that is
    /// here.
    fn last_place(&self, folder: u32) -> Vec<u32> {
        let mut above = folder;
        let mut left = self.merge.base.len();
        while above != NONE && !self.is_here(above) && left > 0 {
            above = self.merge.nodes[at(above)].home;
            left -= 1;
        }
        if above == NONE {
            Vec::new()
        } else {
            self.way(Side::Local, above)
        }
    }

    /// Deletes what is left to delete, each folder as one where all of it goes. The nodes come
    /// after their folders.
    fn remove(&mut self, side: Side, node: u32) {
        if removes(side, self.merge.nodes[at(node)].fate)
            && !self.state(side).gone[at(node)]
            && let Ok(unit) = self.unit(side, node)
        {
            self.emit_removal(side, node, unit);
        }
    }

    fn content(&mut self, node: u32) {
        let known = &self.merge.nodes[at(node)];
        let (l, r) = (known.has_local(), known.has_remote());
        if known.content == Content::Settle && !self.released.contains_key(&node) {
            self.record_local(node);
            return;
        }
        if node == ROOT
            || known.fate != Fate::Keep
                && !matches!(known.content, Content::Update | Content::Renew)
                && !(known.folder && known.content == Content::Record)
            || self.released.contains_key(&node)
        {
            return;
        }
        if l && r {
            self.both(node);
        } else if !known.folder && r && self.local.made[at(node)] {
            let mut after = self.way(Side::Local, known.parent);
            after.extend(self.may_be_in(node, known.parent).unwrap_or_default());
            after.extend(self.freed(Side::Local, node));
            let is_wanted = self.merge.wants_here(known);
            let (remote, to) = (self.remote_ref(node), self.local_path(node));
            let action = if is_wanted {
                Action::Download { remote, to }
            } else {
                Action::CreateOnline { remote, to }
            };
            let base = BaseUpdate {
                replaces: self.replaces(node),
                place: self
                    .remote_folder(known.parent)
                    .map(|folder| (folder, self.name_text(node))),
                facts: true,
                ..BaseUpdate::default()
            };
            let is_placed = base.place.is_some();
            let step = self.push(action, self.id(node), after, base);
            if is_placed {
                self.placed.insert(node, (known.parent, step));
            }
        } else if !known.folder && l && self.remote.made[at(node)] {
            let Some(parent) = self.remote_folder(known.parent) else {
                return;
            };
            let mut after = self.way(Side::Local, node);
            after.extend(self.way(Side::Remote, known.parent));
            after.extend(self.may_be_in(node, known.parent).unwrap_or_default());
            after.extend(self.freed(Side::Remote, node));
            let action = Action::Upload {
                local: self.local_ref(node),
                from: self.local_path(node),
                parent: parent.clone(),
                name: self.name_text(node),
            };
            let base = BaseUpdate {
                replaces: self.replaces(node),
                place: Some((parent, self.name_text(node))),
                facts: true,
                ..BaseUpdate::default()
            };
            self.push(action, None, after, base);
        }
    }

    /// What the base is to say of an item before its step acts ([`Adopt`]).
    ///
    /// With the file that was synced still here under another name, a crash after the change and
    /// before its record would make that one look like an old version of this. And once an
    /// upload has begun, a file here with the old content is no longer what the drive's newer
    /// version was made from.
    fn adopt(&self, node: u32) -> Option<Adopt> {
        let known = &self.merge.nodes[at(node)];
        let update = known.content == Content::Update;
        let old = self.merge.base.get(at(known.base))?;
        if !(update || known.content == Content::Replace && known.split) {
            return None;
        }
        Some(Adopt {
            local: LocalFacts {
                identity: self.merge.local.item(known.local).facts.identity,
                // Of an online-only file the size here was only shown.
                size: old
                    .size
                    .filter(|_| old.online.is_some())
                    .unwrap_or(old.local.size),
                mtime: Timestamp::NEVER,
            },
            local_hash: old.local_hash.clone().filter(|_| !update),
            online: None,
        })
    }

    /// Writes what is here into the base, which said something else of it.
    fn record_local(&mut self, node: u32) {
        let local = self.local_ref(node);
        let entry = self.merge.local.get(local);
        let online = entry.mark().map(|mark| mark.version.clone());
        let local_hash = match &entry.hash {
            LocalHash::Known(hash) if online.is_none() => Some(hash.clone()),
            _ => None,
        };
        let base = BaseUpdate {
            adopt: Some(Adopt {
                local: entry.facts,
                local_hash,
                online,
            }),
            ..BaseUpdate::default()
        };
        let action = Action::RecordLocal { local };
        self.push(action, self.old_id(node), Vec::new(), base);
    }

    /// Marks a file anew that waits for that alone, whatever is to become of it.
    fn renew(&mut self, node: u32) {
        let action = Action::RenewOnline {
            remote: self.remote_ref(node),
            local: self.local_ref(node),
            at: self.local_path(node),
        };
        let base = BaseUpdate {
            replaces: self.replaces(node),
            facts: true,
            ..BaseUpdate::default()
        };
        self.push(action, self.id(node), Vec::new(), base);
    }

    /// The content of an item both sides have, or only its record.
    fn both(&mut self, node: u32) {
        if self.merge.nodes[at(node)].base == NONE && self.placed.contains_key(&node) {
            return;
        }
        let known = &self.merge.nodes[at(node)];
        let unfinished = self.local.pending[at(node)] || self.remote.pending[at(node)];
        let agreed = self.agreed(node);
        let above = agreed
            .as_ref()
            .and_then(|(folder, _)| self.may_be_in(node, *folder));
        // A move that could not be planned leaves the place as the base has it.
        let place = if unfinished || above.is_none() || self.placed.contains_key(&node) {
            None
        } else {
            self.new_place(node)
        };
        let based = known.base != NONE;
        if !based && (place.is_none() || known.content == Content::Nothing) {
            // Its content is not compared yet, or the two sides have different names for it and
            // there is nothing older to go by.
            return;
        }
        let remote = self.remote_ref(node);
        let local = self.local_ref(node);
        let action = match known.content {
            Content::Nothing if place.is_none() => return,
            Content::Nothing | Content::Record => Action::Record { local, remote },
            Content::Update => Action::Update {
                remote,
                local,
                from: self.local_path(node),
            },
            Content::Renew => Action::RenewOnline {
                remote,
                local,
                at: self.local_path(node),
            },
            Content::Free => Action::FreeSpace {
                remote,
                local,
                synced: self.merge.synced_hash(known).cloned(),
                at: self.local_path(node),
            },
            // It has a step of its own.
            Content::Settle => return,
            Content::Replace | Content::KeepBoth | Content::Fetch => {
                let Some(copy) = self.names.copies.get(&node).cloned() else {
                    return;
                };
                let at = self.local_path(node);
                match known.content {
                    Content::Replace => Action::Replace {
                        remote,
                        local,
                        at,
                        copy,
                    },
                    Content::Fetch => Action::Fetch {
                        remote,
                        local,
                        at,
                        copy,
                    },
                    _ => Action::KeepBoth {
                        remote,
                        local,
                        at,
                        copy,
                    },
                }
            }
        };
        let mut after = self.way(Side::Local, node);
        after.extend(self.way(Side::Remote, node));
        after.extend(above.unwrap_or_default());
        let mut base = BaseUpdate {
            replaces: self.replaces(node),
            place,
            facts: known.content != Content::Nothing,
            ..BaseUpdate::default()
        };
        base.adopt = self.adopt(node);
        if known.content == Content::KeepBoth {
            base.forget = self.old_id(node);
            base.replaces = None;
            // The base is gone by then, so the whole place is needed.
            base.place = self
                .agreed(node)
                .and_then(|(folder, name)| Some((self.remote_folder(folder)?, name)));
        }
        let folder = agreed
            .map(|(folder, _)| folder)
            .filter(|_| base.place.is_some());
        let step = self.push(action, self.id(node), after, base);
        if let Some(folder) = folder {
            self.placed.insert(node, (folder, step));
        }
    }

    fn forget(&mut self, item: u32, after: Vec<u32>) -> u32 {
        let id = self.merge.base[at(item)].id.clone();
        let base = BaseUpdate {
            forget: Some(id.clone()),
            ..BaseUpdate::default()
        };
        self.push(Action::Forget, Some(id), after, base)
    }

    /// What takes no part any more leaves the base: the files first, for others may have their
    /// places, and the folders last, each after what was in it.
    fn forget_rest(&mut self, folders: bool) {
        let merge = self.merge;
        for node in merge.order.iter().rev() {
            let known = &merge.nodes[at(*node)];
            let base = if known.base == NONE {
                known.replaced
            } else {
                known.base
            };
            let leaves = matches!(known.fate, Fate::Leave | Fate::Forget);
            if base != NONE && leaves && known.folder == folders && !self.goes_with(*node) {
                if known.fate == Fate::Forget
                    && let Some(side) = merge.was_deleted(*node)
                {
                    let id = merge.base[at(base)].id.clone();
                    let update = BaseUpdate {
                        remove: vec![id.clone()],
                        deleted: Some(side),
                        ..BaseUpdate::default()
                    };
                    let step = self.push(Action::Forget, Some(id), Vec::new(), update);
                    self.forgets(base, step);
                    continue;
                }
                self.forget_whole(*node, base);
            }
        }
    }

    /// Forgets the item `base` of `node`, and in the same step what leaves the base with it.
    fn forget_whole(&mut self, node: u32, base: u32) {
        let merge = self.merge;
        let mut whole = vec![node];
        let mut next = 0;
        while let Some(folder) = whole.get(next).copied() {
            next += 1;
            let kids = merge.kids[at(folder)].iter().copied();
            whole.extend(kids.filter(|kid| self.goes_with(*kid)));
        }
        let mut after = Vec::new();
        for folder in &whole {
            // `steps` looks at those again.
            let Some(steps) = self.emptied(*folder) else {
                return;
            };
            after.extend(steps);
            let kids = merge.kids[at(*folder)].iter();
            let last = kids.map(|kid| self.local.last[at(*kid)]);
            after.extend(last.filter(|step| *step != NONE));
        }
        let id = merge.base[at(base)].id.clone();
        let bases = whole[1..].iter().map(|node| merge.nodes[at(*node)].base);
        let others: Vec<u32> = bases.collect();
        let update = BaseUpdate {
            forget: Some(id.clone()),
            remove: others
                .iter()
                .map(|other| merge.base[at(*other)].id.clone())
                .collect(),
            ..BaseUpdate::default()
        };
        let step = self.push(Action::Forget, Some(id), after, update);
        for base in std::iter::once(base).chain(others) {
            self.forgets(base, step);
        }
    }

    /// Whether what stays here of a folder that is no longer synced leaves the base with the folder it
    /// is in, in one step: were it to go first, a crash after that would leave something in there that
    /// looks new.
    fn goes_with(&self, node: u32) -> bool {
        let merge = self.merge;
        let known = &merge.nodes[at(node)];
        let folder = &merge.nodes[at(known.parent)];
        known.base != NONE
            && known.fate == Fate::Leave
            && merge.closed(node)
            && merge.closed(known.parent)
            && folder.fate == Fate::Leave
            && folder.base != NONE
    }
}
