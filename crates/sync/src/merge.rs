//! The first half of planning: which items of the three trees are one item, where each belongs,
//! and what becomes of it. No order and no steps yet: those are `naming` and `order`.

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
};

use crate::{
    input::{
        Base, BaseItem, Existence, Hash, Identity, Kind, LocalHash, LocalItem, LocalKind, LocalRef,
        LocalTree, NONE, OnlineMark, RemoteId, RemoteItem, RemoteKind, RemoteRef, RemoteTree,
        Scope, Side, Version, at, index,
    },
    names::{NameRules, NamesHere},
    plan::{Choice, Mode, Options, Question, Reason, Report, Resync},
};

/// The node of the sync folder itself.
pub(crate) const ROOT: u32 = 0;

/// What a side has of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Seen {
    /// It never had it, as far as the base knows.
    Never,
    Present,
    /// It had it, and there is proof that it is gone.
    Gone,
    /// It may be gone; the provider has to be asked.
    Ask,
    /// Nothing may be concluded.
    Held,
}

/// What becomes of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fate {
    /// Both sides should have it.
    Keep,
    DeleteLocal,
    DeleteRemote,
    /// Its folder is no longer synced: the local copy goes, the remote one stays.
    Evict,
    /// It stays here and takes no part any more.
    Leave,
    /// It is left alone on both sides, with its base.
    Frozen,
    /// Neither side has it.
    Forget,
    /// It became part of another node.
    Dead,
}

/// What a kept file's content needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Content {
    Nothing,
    Record,
    Update,
    Replace,
    KeepBoth,
    /// Online only, and the drive has another version.
    Renew,
    /// Online only, and wanted here.
    Fetch,
    /// Here, and to be online only.
    Free,
    /// The base is to say first what is here.
    Settle,
}

/// What a file here is, by its mark and by what the base says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shown {
    /// A file like any other.
    Content,
    /// Online only: the mark and the base say the same.
    Online,
    /// The base says online only, and the content of that very version is here.
    Arrived,
    /// It is marked, and the base says something else or nothing.
    Unsure,
    /// The base says online only, and it is the same file, empty: only its mark is lost.
    Bare,
    /// The base says online only, and it is the same file, untouched, without a mark and with another
    /// content than that version's. Nobody knows what that is.
    Broken,
    /// The same without anything to compare: the drive gives no hash of that version. Or the file is empty
    /// though somebody touched it since, so its mark is lost or a program emptied it. The drive's version
    /// takes its place, and what is there is kept beside it when it is another one.
    Doubtful,
}

impl Shown {
    /// Whether there is no content here, or none that is to be trusted.
    pub(crate) fn is_empty(self) -> bool {
        !self.has_content()
    }

    /// Whether there is a content here: the user's, or a version of the drive's.
    fn has_content(self) -> bool {
        matches!(self, Self::Content | Self::Arrived)
    }
}

/// What the user wants done once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Once {
    Fetch,
    Free,
}

/// Why a file's content cannot be compared yet.
enum Waits {
    /// It has to be hashed first.
    Hash,
    Unreadable,
    Open,
    /// It is online only, and nobody knows of what.
    Unknown,
    /// It is the page of another item, which is never sent.
    Page,
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)] // Independent facts, each named.
pub(crate) struct Node<'a> {
    /// Its base, where one is still trusted.
    pub(crate) base: u32,
    /// A base whose id this node replaces once it is recorded.
    pub(crate) replaced: u32,
    pub(crate) remote: u32,
    pub(crate) local: u32,
    pub(crate) r: Seen,
    pub(crate) l: Seen,
    pub(crate) folder: bool,
    pub(crate) fate: Fate,
    /// Where it belongs: the folder's node, and the name in it.
    pub(crate) parent: u32,
    pub(crate) name: Cow<'a, [u8]>,
    /// The node of the folder its base has it in.
    pub(crate) home: u32,
    pub(crate) content: Content,
    /// The local content differs from the base, or may.
    edited_l: bool,
    edited_r: bool,
    moved_l: bool,
    moved_r: bool,
    /// A folder above it moved on the side that still has it, and is gone on the other.
    carried_l: bool,
    carried_r: bool,
    /// The file that was synced is still here under another name, while this one took its place.
    pub(crate) split: bool,
    /// It stays where it is on both sides, wherever it belongs.
    pub(crate) stay: bool,
    /// It cannot be made on this side.
    pub(crate) no_local: bool,
    pub(crate) no_remote: bool,
    /// It would go from this computer, once something still to be found out is certain.
    pub(crate) doomed: bool,
    /// It would go from this computer, once the base or its mark is put right, which is its next step.
    pub(crate) settles: bool,
    /// No name was found for what would be put aside, so its content cannot come.
    pub(crate) nameless: bool,
    pub(crate) shown: Shown,
    /// It is always kept on this device, itself or with a folder.
    kept: bool,
    /// What is to be done with it once, and the node that was said of.
    once: Option<(Once, u32)>,
}

impl Node<'_> {
    pub(crate) fn has_local(&self) -> bool {
        self.l == Seen::Present
    }

    pub(crate) fn has_remote(&self) -> bool {
        self.r == Seen::Present
    }
}

/// The two sides brought together.
pub(crate) struct Merge<'a> {
    pub(crate) base: &'a [BaseItem],
    pub(crate) remote: &'a RemoteTree,
    pub(crate) local: &'a LocalTree,
    pub(crate) options: &'a Options,
    pub(crate) rules: &'a dyn NameRules,
    pub(crate) nodes: Vec<Node<'a>>,
    pub(crate) kids: Vec<Vec<u32>>,
    /// The live nodes that hang on the root, each after its folder.
    pub(crate) order: Vec<u32>,
    pub(crate) remote_node: Vec<u32>,
    pub(crate) local_node: Vec<u32>,
    /// Base items that take no part any more.
    pub(crate) dropped: Vec<u32>,
    pub(crate) questions: Vec<Question>,
    /// What waits for something that a question is to settle, by its node, and what is told of it when there is no question
    /// and no step left that could.
    pub(crate) unsaid: Vec<(u32, Reason)>,
    pub(crate) reports: Vec<Report>,
    /// Entries that never sync, by local index.
    pub(crate) local_out: Vec<bool>,
    /// Folders that hold something that does not sync, by index in their tree.
    local_extra: Vec<bool>,
    remote_extra: Vec<bool>,
    /// Remote folders that hold something of which nothing is certain.
    remote_unsure: Vec<bool>,
    /// By remote folder: what was in it, or still is, but is not certain to be gone.
    unsure_in: HashMap<u32, Vec<u32>>,
    /// By node: it is in a folder the user no longer syncs, on both sides or on neither any more.
    closed: Vec<bool>,
    /// By node: closed because somebody moved it there on the remote side.
    moved_in: Vec<bool>,
    decisions: HashMap<(Side, &'a RemoteId), Choice>,
    asked: HashSet<(Side, &'a RemoteId)>,
    /// What was moved out of a folder that is no longer synced is lost sight of, as it once was
    /// ([`plan_with`](crate::plan_with)).
    careless: bool,
}

/// The base as a tree, with what each item is on either side.
struct Links {
    /// The base index of the folder; `items.len()` for the root.
    parent: Vec<u32>,
    /// Every item, after its folder where that is known.
    order: Vec<u32>,
    remote: Vec<u32>,
    r: Vec<Seen>,
    local: Vec<u32>,
    l: Vec<Seen>,
    /// The base is no longer trusted: both sides count as new.
    dropped: Vec<bool>,
    /// Another file is at its place, and the one that was synced is still here elsewhere.
    split: Vec<bool>,
}

fn base_order(parent: &[u32]) -> Vec<u32> {
    let count = parent.len();
    let mut kids: Vec<Vec<u32>> = vec![Vec::new(); count + 1];
    let mut starts = vec![index(count)];
    for (item, folder) in parent.iter().enumerate() {
        if *folder == NONE {
            starts.push(index(item));
        } else {
            kids[at(*folder)].push(index(item));
        }
    }
    // What only a loop holds together comes last.
    starts.extend(0..index(count));
    let mut order = Vec::with_capacity(count);
    let mut seen = vec![false; count + 1];
    for start in starts {
        if std::mem::replace(&mut seen[at(start)], true) {
            continue;
        }
        let mut next = order.len();
        if at(start) == count {
            order.extend(&kids[count]);
            for kid in &kids[count] {
                seen[at(*kid)] = true;
            }
        } else {
            order.push(start);
        }
        while next < order.len() {
            let folder: u32 = order[next];
            next += 1;
            for kid in &kids[at(folder)] {
                if !std::mem::replace(&mut seen[at(*kid)], true) {
                    order.push(*kid);
                }
            }
        }
    }
    order
}

/// Whether the remote content is still what was synced. A missing hash proves nothing by itself;
/// then the provider's own tags of this same item decide, and without them it may have changed.
fn remote_edited(base: &BaseItem, remote: &RemoteItem) -> bool {
    if let (Some(before), Some(now)) = (base.size, remote.size)
        && before != now
    {
        return true;
    }
    if let (Some(before), Some(now)) = (&base.hash, &remote.hash) {
        return before != now;
    }
    if let (Some(before), Some(now)) = (&base.ctag, &remote.ctag) {
        return before != now;
    }
    match (&base.etag, &remote.etag) {
        (Some(before), Some(now)) => before != now,
        _ => true,
    }
}

/// Indices sorted by identity, and those with one identity.
struct ByIdentity {
    sorted: Vec<(Key, u32)>,
}

type Key = (u64, u64, Option<(i64, u32)>);

fn key(identity: &Identity) -> Key {
    (
        identity.fs_id,
        identity.inode,
        identity.birth.map(|birth| (birth.sec, birth.nsec)),
    )
}

impl ByIdentity {
    fn new<'i>(items: impl Iterator<Item = (u32, &'i Identity)>) -> Self {
        let mut sorted: Vec<_> = items
            .map(|(item, identity)| (key(identity), item))
            .collect();
        sorted.sort_unstable();
        Self { sorted }
    }

    fn of(&self, identity: &Identity) -> impl Iterator<Item = u32> + '_ {
        let wanted = key(identity);
        let start = self.sorted.partition_point(|(key, _)| *key < wanted);
        self.sorted[start..]
            .iter()
            .take_while(move |(key, _)| *key == wanted)
            .map(|(_, item)| *item)
    }
}

fn is_kind(entry: &LocalItem, kind: Kind) -> bool {
    match kind {
        Kind::Folder => entry.kind == LocalKind::Folder,
        Kind::File => entry.kind == LocalKind::File,
    }
}

impl Links {
    fn new(
        base: &[BaseItem],
        roots: [&RemoteId; 2],
        remote: &RemoteTree,
        local: &LocalTree,
        resync: Option<Resync>,
        rules: &dyn NameRules,
    ) -> Self {
        let count = base.len();
        let find = |id: &RemoteId| {
            if roots.contains(&id) {
                index(count)
            } else {
                base.binary_search_by(|item| item.id.cmp(id))
                    .map_or(NONE, index)
            }
        };
        let parent: Vec<u32> = base.iter().map(|item| find(&item.parent)).collect();
        let mut links = Self {
            order: base_order(&parent),
            parent,
            remote: vec![NONE; count],
            r: vec![Seen::Held; count],
            local: vec![NONE; count],
            l: vec![Seen::Held; count],
            dropped: vec![false; count],
            split: vec![false; count],
        };
        links.link_remote(base, remote, resync, rules);
        links.link_local(base, remote, local, rules);
        links.settle_absent(base, remote, rules);
        links
    }

    fn link_remote(
        &mut self,
        base: &[BaseItem],
        remote: &RemoteTree,
        resync: Option<Resync>,
        rules: &dyn NameRules,
    ) {
        let mut claimed = vec![false; remote.items.len()];
        for place in 0..self.order.len() {
            let item = at(self.order[place]);
            let known = &base[item];
            let found = remote.find(&known.id);
            let state = if found == NONE {
                Seen::Ask
            } else {
                let now = remote.item(found);
                match now.existence {
                    Existence::Present if !remote.reachable[at(found)] => Seen::Held,
                    Existence::Present => {
                        match (now.kind, known.kind) {
                            (RemoteKind::Other, _) => Seen::Held,
                            (RemoteKind::Folder, Kind::Folder) | (RemoteKind::File, Kind::File) => {
                                self.remote[item] = found;
                                // What a pattern skips leaves the base.
                                self.dropped[item] = remote.scope[at(found)] == Scope::Out;
                                Seen::Present
                            }
                            // Another thing under the same id.
                            _ => {
                                self.dropped[item] = true;
                                Seen::Held
                            }
                        }
                    }
                    Existence::Deleted | Existence::NotFound => Seen::Gone,
                    Existence::Unlisted => Seen::Ask,
                    Existence::Waiting | Existence::Lost => Seen::Held,
                }
            };
            self.r[item] = state;
            if !matches!(state, Seen::Gone | Seen::Ask) {
                continue;
            }
            // Its place may be taken by an item with a new id: a root whose id changed, or a
            // file replaced by deleting and creating it.
            let folder = match self.parent[item] {
                NONE => continue,
                folder if at(folder) == base.len() => remote.root,
                folder => self.remote[at(folder)],
            };
            let key = rules.clash_key(&known.name);
            let mut same = remote.named(folder, &key, rules).filter(|other| {
                let other_item = remote.item(*other);
                other_item.name == known.name
                    && remote.scope[at(*other)] != Scope::Out
                    && !claimed[at(*other)]
                    && base
                        .binary_search_by(|item| item.id.cmp(&other_item.id))
                        .is_err()
            });
            let (Some(other), None) = (same.next(), same.next()) else {
                continue;
            };
            let now = remote.item(other);
            let take = match (now.kind, known.kind) {
                (RemoteKind::Folder, Kind::Folder) => true,
                (RemoteKind::File, Kind::File) => {
                    let equal = known.hash.is_some()
                        && known.hash == now.hash
                        && !remote_edited(known, now);
                    // One that is online only has no content here that could be a version beside the new one.
                    if !equal
                        && state == Seen::Gone
                        && resync == Some(Resync::UploadDifferences)
                        && known.online.is_none()
                    {
                        self.dropped[item] = true;
                    }
                    // What Asya Drive deleted there itself was not replaced by anybody.
                    equal || state == Seen::Gone && known.removing != Some(Side::Remote)
                }
                _ => false,
            };
            if take && !self.dropped[item] {
                claimed[at(other)] = true;
                self.remote[item] = other;
                self.r[item] = Seen::Present;
            }
        }
    }

    /// What is missing here says something of its remote side that is known only now.
    ///
    /// - Where several items of a folder can have one name, another one with the name of an item that is
    ///   gone there is its neighbour, and not its next version: that the user deleted the one here
    ///   must not delete the other there. Nor must it say anything of what is in such a folder.
    /// - What is lost there and gone here is gone.
    fn settle_absent(&mut self, base: &[BaseItem], remote: &RemoteTree, rules: &dyn NameRules) {
        let mut undone = vec![false; base.len()];
        for place in 0..self.order.len() {
            let item = at(self.order[place]);
            let found = remote.find(&base[item].id);
            let existence = (found != NONE).then(|| remote.item(found).existence);
            if existence == Some(Existence::Lost) && self.l[item] == Seen::Gone {
                self.r[item] = Seen::Gone;
            }
            if !rules.names_repeat() || self.remote[item] == NONE || self.remote[item] == found {
                continue;
            }
            let folder = self.parent[item];
            let is_in_undone = folder != NONE && at(folder) < undone.len() && undone[at(folder)];
            if self.l[item] == Seen::Gone || is_in_undone {
                undone[item] = true;
                self.stands_alone(base, remote, item);
            }
        }
    }

    /// The one that has the place of `item` on the drive is not its next version.
    fn stands_alone(&mut self, base: &[BaseItem], remote: &RemoteTree, item: usize) {
        let found = remote.find(&base[item].id);
        let existence = (found != NONE).then(|| remote.item(found).existence);
        self.remote[item] = NONE;
        self.r[item] = match existence {
            Some(Existence::Deleted | Existence::NotFound) => Seen::Gone,
            _ => Seen::Ask,
        };
    }

    /// The entry at the place the base has for `item`, in the folder that is its folder now: whatever the disk
    /// finds there, if need be under another spelling of the name.
    fn at_place(
        &self,
        base: &[BaseItem],
        local: &LocalTree,
        item: usize,
        (names, rules): (&NamesHere, &dyn NameRules),
    ) -> u32 {
        let folder = match self.parent[item] {
            NONE => return NONE,
            folder if at(folder) == base.len() => 0,
            folder => self.local[at(folder)],
        };
        if folder == NONE {
            return NONE;
        }
        let known = &base[item];
        if let Some(interim) = &known.interim
            && interim.side == Side::Local
        {
            let found = local.named(folder, interim.name.as_bytes());
            if found != NONE && interim.identity == Some(local.item(found).facts.identity) {
                return found;
            }
        }
        names.at(local, rules, folder, known.name.as_bytes())
    }

    #[allow(
        clippy::too_many_lines,
        reason = "passes whose order matters, best read together"
    )]
    fn link_local(
        &mut self,
        base: &[BaseItem],
        remote: &RemoteTree,
        local: &LocalTree,
        rules: &dyn NameRules,
    ) {
        let names = NamesHere::default();
        let mut claimed = vec![false; local.items.len()];
        let entries = ByIdentity::new(
            (1..index(local.items.len())).map(|entry| (entry, &local.item(entry).facts.identity)),
        );
        let owners = ByIdentity::new(
            (0..index(base.len())).map(|item| (item, &base[at(item)].local.identity)),
        );
        let link = |links: &mut Self, claimed: &mut Vec<bool>, item: usize, entry: u32| {
            links.local[item] = entry;
            links.l[item] = Seen::Present;
            claimed[at(entry)] = true;
            // What a pattern skips leaves the base.
            links.dropped[item] |= local.skipped[at(entry)];
        };
        let order = std::mem::take(&mut self.order);
        let of_kind = |kind| {
            order
                .iter()
                .map(|item| at(*item))
                .filter(move |item| base[*item].kind == kind)
        };
        // Folders first, since the place of everything else depends on them. A folder is itself
        // wherever it is.
        for item in of_kind(Kind::Folder) {
            let identity = &base[item].local.identity;
            let place = self.at_place(base, local, item, (&names, rules));
            let itself = entries
                .of(identity)
                .filter(|entry| identity.birth.is_some() || *entry == place)
                .find(|entry| is_kind(local.item(*entry), Kind::Folder) && !claimed[at(*entry)]);
            if let Some(entry) = itself {
                link(self, &mut claimed, item, entry);
            } else if place != NONE
                && base[item].removing != Some(Side::Local)
                && is_kind(local.item(place), Kind::Folder)
                && !claimed[at(place)]
                && !owned(&owners, local.item(place), |_| true)
                // Without birth times: another item with the same place that knows this very
                // folder. Two have one place while the drive's new name for one cannot be held.
                && !owners.of(&local.item(place).facts.identity).any(|owner| {
                    at(owner) != item
                        && base[at(owner)].parent == base[item].parent
                        && base[at(owner)].name == base[item].name
                })
            {
                link(self, &mut claimed, item, place);
            }
        }
        // A page tells by itself which item it opens, wherever it is and whoever it is by now: copied
        // and the first one removed, or brought back from the desktop's trash. But a file that was
        // synced, is at its place and is no page any more, is the user's version of it.
        let mut pages: HashMap<&RemoteId, Vec<u32>> = HashMap::new();
        for entry in 1..index(local.items.len()) {
            if let Some(page) = &local.item(entry).page
                && is_kind(local.item(entry), Kind::File)
            {
                pages.entry(page).or_default().push(entry);
            }
        }
        for item in of_kind(Kind::File) {
            let Some(found) = pages.get(&base[item].id) else {
                continue;
            };
            let there = match self.remote[item] {
                NONE => remote.find(&base[item].id),
                there => there,
            };
            if there == NONE || !remote.item(there).link {
                continue;
            }
            let place = self.at_place(base, local, item, (&names, rules));
            let is_itself =
                |entry: u32| local.item(entry).facts.identity == base[item].local.identity;
            if place != NONE
                && !found.contains(&place)
                && is_itself(place)
                && is_kind(local.item(place), Kind::File)
            {
                continue;
            }
            let free = || found.iter().copied().filter(|entry| !claimed[at(*entry)]);
            let entry = free()
                .find(|entry| *entry == place)
                .or_else(|| free().find(|entry| is_itself(*entry)))
                .or_else(|| free().next());
            if let Some(entry) = entry {
                link(self, &mut claimed, item, entry);
            }
        }
        self.link_marked(base, remote, local, (&names, rules), (&order, &mut claimed));
        // What is marked and still nobody's is no version of anything.
        let is_marked = |entry: u32| local.item(entry).mark().is_some();
        // A file at its own place, for the items the remote side has first: when one is gone there,
        // and the file is that of another which is not at its own place, it was moved here. Then
        // the first says nothing about it.
        let mut stale = vec![false; base.len()];
        let gone = |links: &Self, item: usize| matches!(links.r[item], Seen::Gone | Seen::Ask);
        let present = of_kind(Kind::File).filter(|item| !gone(self, *item));
        let present: Vec<usize> = present.collect();
        let others: Vec<usize> = of_kind(Kind::File)
            .filter(|item| gone(self, *item))
            .collect();
        for item in present.into_iter().chain(others) {
            let place = self.at_place(base, local, item, (&names, rules));
            if place != NONE
                && self.local[item] == NONE
                && !claimed[at(place)]
                && !is_marked(place)
                && is_kind(local.item(place), Kind::File)
                && local.item(place).facts.identity == base[item].local.identity
                // An inode is used again where there are no birth times.
                && (base[item].removing != Some(Side::Local)
                    || local.item(place).facts == base[item].local)
            {
                let identity = &base[item].local.identity;
                stale[item] = gone(self, item)
                    && owners.of(identity).any(|owner| {
                        let owner = at(owner);
                        self.r[owner] == Seen::Present && self.local[owner] == NONE
                    });
                if !stale[item] {
                    link(self, &mut claimed, item, place);
                }
            }
        }
        // The very file the base knows, by identity, size and time. Without birth times that is all there is
        // to tell it from another file that got its number.
        let is_very = |entry: u32, known: &BaseItem| {
            let here = local.item(entry);
            is_kind(here, Kind::File) && here.mark().is_none() && here.facts == known.local
        };
        let own_elsewhere = |known: &BaseItem| {
            entries.of(&known.local.identity).any(|entry| {
                is_very(entry, known)
                    || known.local.identity.birth.is_some()
                        && is_kind(local.item(entry), Kind::File)
            })
        };
        // Another file at its place, that is not a synced file moved there: an editor's save by
        // renaming. An identity whose own path still has it is a hard link, no move. What is at
        // the place of a file Asya Drive took away is a new file.
        for item in of_kind(Kind::File) {
            if self.local[item] != NONE || stale[item] || base[item].removing == Some(Side::Local) {
                continue;
            }
            // What was online only has its content on the drive alone. While not everything here was seen, it may
            // have been moved, and then this file is no new version that could take the place of that content.
            // The same when its own file is somewhere else without its mark: that one tells what became of it.
            if base[item].online.is_some() && (!local.complete || own_elsewhere(&base[item])) {
                continue;
            }
            let place = self.at_place(base, local, item, (&names, rules));
            if place != NONE
                && is_kind(local.item(place), Kind::File)
                && !claimed[at(place)]
                && !is_marked(place)
                && !owned(&owners, local.item(place), |owner| {
                    self.local[at(owner)] == NONE
                        || local.item(self.local[at(owner)]).facts.identity
                            != base[at(owner)].local.identity
                })
            {
                self.split[item] =
                    !local.complete || entries.of(&base[item].local.identity).next().is_some();
                link(self, &mut claimed, item, place);
            }
        }
        // A file somewhere else was moved. Hard links have several names and items for one file:
        // the items whose own name is gone get the names nobody has, first those that know the
        // file as it is now.
        for exact in [true, false] {
            for item in of_kind(Kind::File) {
                let known = &base[item].local;
                let is_known_by_birth = known.identity.birth.is_some();
                if self.local[item] != NONE
                    || stale[item]
                    || !(is_known_by_birth || exact && base[item].online.is_some())
                {
                    continue;
                }
                let found = entries.of(&known.identity).find(|entry| {
                    let here = local.item(*entry);
                    is_kind(here, Kind::File)
                        && !claimed[at(*entry)]
                        && here.mark().is_none()
                        && (!exact || here.facts == *known)
                });
                if let Some(entry) = found {
                    link(self, &mut claimed, item, entry);
                }
            }
        }
        for item in order.iter().map(|item| at(*item)) {
            if self.local[item] != NONE {
                continue;
            }
            if stale[item] {
                self.dropped[item] = true;
                continue;
            }
            let place = self.at_place(base, local, item, (&names, rules));
            // Something online only is there, of which nobody knows what it stands for: maybe for this.
            if place != NONE && !claimed[at(place)] && is_marked(place) {
                continue;
            }
            let folder = self.parent[item];
            // It is still here as something that does not sync, such as a folder too deep to be
            // read: that is no deletion, and nothing else can be said of it.
            let identity = &base[item].local.identity;
            let differs = |entry| !is_kind(local.item(entry), base[item].kind);
            let itself = if identity.birth.is_some() {
                entries.of(identity).find(|entry| differs(*entry))
            } else {
                let is_itself = place != NONE
                    && local.item(place).facts.identity == *identity
                    && local.item(place).kind == LocalKind::NotEntered;
                is_itself.then_some(place)
            };
            if let Some(entry) = itself {
                // What a pattern skips leaves the base, as anywhere else.
                self.dropped[item] = local.skipped[at(entry)];
                continue;
            }
            // Nor of what was in such a folder.
            if folder != NONE
                && at(folder) != base.len()
                && self.l[at(folder)] == Seen::Held
                && !self.dropped[at(folder)]
            {
                continue;
            }
            let hidden = folder != NONE
                && at(folder) != base.len()
                && self.dropped[at(folder)]
                && (self.local[at(folder)] == NONE || local.skipped[at(self.local[at(folder)])]);
            // Another item was synced with the very file or folder at this one's place, or without
            // birth times something of another kind has its number, so nothing tells what happened to
            // this one: that is no deletion either.
            let is_taken = |place: u32| {
                place != NONE
                    && (claimed[at(place)] || differs(place))
                    && local.item(place).facts.identity == *identity
            };
            // It may also have the name of a renaming that began when its file was another one.
            let interim = base[item].interim.as_ref();
            let interim = interim.filter(|interim| interim.side == Side::Local);
            let home = if folder == NONE {
                NONE
            } else if at(folder) == base.len() {
                0
            } else {
                self.local[at(folder)]
            };
            let for_now = interim
                .filter(|_| home != NONE)
                .map_or(NONE, |interim| local.named(home, interim.name.as_bytes()));
            let taken = is_taken(place)
                || is_taken(for_now)
                || base[item].kind == Kind::Folder
                    && identity.birth.is_some()
                    && entries.of(identity).next().is_some();
            // Without birth times a file is known by its place alone, which nobody knows once its
            // folder has left the base.
            let lost = folder == NONE && identity.birth.is_none();
            // And while nothing is certain about it, a file with its number elsewhere can become
            // that of another item. Both must not have it, or this one's end would be that file's.
            let elsewhere = identity.birth.is_none()
                && base[item].kind == Kind::File
                && self.r[item] != Seen::Present
                && !(local.complete && self.r[item] == Seen::Gone)
                && entries.of(identity).next().is_some();
            if taken
                || lost
                || elsewhere
                || hidden && self.l[at(folder)] != Seen::Gone
                || place != NONE
                    && (local.skipped[at(place)]
                        || !matches!(local.item(place).kind, LocalKind::File | LocalKind::Folder))
            {
                // Its place no longer syncs: that is no deletion.
                self.dropped[item] = true;
            } else if local.complete {
                self.l[item] = Seen::Gone;
            }
        }
        self.order = order;
    }

    /// An online-only file tells by its mark which item it stands for, wherever it is: moved, or put
    /// there by a step whose record was lost. But where the item's own file is still here without a mark,
    /// that is the item: it has a content, and the marked one is a copy of what was there before.
    fn link_marked(
        &mut self,
        base: &[BaseItem],
        remote: &RemoteTree,
        local: &LocalTree,
        names: (&NamesHere, &dyn NameRules),
        (order, claimed): (&[u32], &mut [bool]),
    ) {
        let mut marked: HashMap<&RemoteId, Vec<u32>> = HashMap::new();
        for entry in 1..index(local.items.len()) {
            if let Some(mark) = local.item(entry).mark() {
                marked.entry(&mark.id).or_default().push(entry);
            }
        }
        // A lost mark takes nothing away from that: the very empty file the base knows is still what stands for
        // the item, wherever it was moved.
        let empty = ByIdentity::new(
            (1..index(local.items.len()))
                .filter(|entry| {
                    let entry = local.item(*entry);
                    entry.kind == LocalKind::File && entry.online.is_none() && entry.facts.size == 0
                })
                .map(|entry| (entry, &local.item(entry).facts.identity)),
        );
        let mut without_mark = HashSet::new();
        for known in base.iter().filter(|known| known.online.is_some()) {
            let itself = empty.of(&known.local.identity);
            let mut itself = itself.filter(|entry| local.item(*entry).facts == known.local);
            if let Some(entry) = itself.next() {
                marked.entry(&known.id).or_default().push(entry);
                without_mark.insert(entry);
            }
        }
        if marked.is_empty() {
            return;
        }
        let unmarked = ByIdentity::new(
            (1..index(local.items.len()))
                .filter(|entry| {
                    let entry = local.item(*entry);
                    entry.kind == LocalKind::File && entry.online.is_none()
                })
                .map(|entry| (entry, &local.item(entry).facts.identity)),
        );
        for item in order.iter().map(|item| at(*item)) {
            if base[item].kind != Kind::File {
                continue;
            }
            let identity = &base[item].local.identity;
            let place = self.at_place(base, local, item, names);
            let mut there = self.remote[item];
            if there != NONE && remote.item(there).id != base[item].id {
                // It has the item's place on the drive, and a file of its own somewhere else here: then it is no next
                // version of the item, but another one that was moved there.
                let its = marked.get(&remote.item(there).id);
                let is_another = its.is_some_and(|its| {
                    let is_here = |entry: &u32| {
                        *entry == place || local.item(*entry).facts.identity == *identity
                    };
                    !its.iter().any(is_here)
                });
                if is_another {
                    self.stands_alone(base, remote, item);
                    there = NONE;
                }
            }
            let new_id = (there != NONE).then(|| &remote.item(there).id);
            let found: Vec<u32> = std::iter::once(&base[item].id)
                .chain(new_id)
                .filter_map(|id| marked.get(id))
                .flatten()
                .copied()
                .filter(|entry| !claimed[at(*entry)])
                .collect();
            if found.is_empty() || self.local[item] != NONE {
                continue;
            }
            let is_own_here = unmarked.of(identity).any(|entry| {
                !claimed[at(entry)]
                    && !found.contains(&entry)
                    && (identity.birth.is_some() || entry == place)
            });
            if is_own_here {
                continue;
            }
            let is_itself = |entry: &&u32| local.item(**entry).facts.identity == *identity;
            // One without its mark goes before every copy that has it: only the base says that it is no
            // content, and once a copy stands for the item nothing does, and the empty file would be sent.
            let entry = found
                .iter()
                .find(|entry| without_mark.contains(*entry))
                .or_else(|| found.iter().find(|entry| **entry == place))
                .or_else(|| found.iter().find(is_itself))
                .or_else(|| found.first());
            if let Some(entry) = entry.copied() {
                self.local[item] = entry;
                self.l[item] = Seen::Present;
                claimed[at(entry)] = true;
                self.dropped[item] |= local.skipped[at(entry)];
            }
        }
    }
}

/// The items of the base that are missing here though nobody deleted them by that: see
/// [`not_deleted`](crate::not_deleted).
pub(crate) fn not_deleted<S: std::hash::BuildHasher>(
    base: &Base,
    remote: &RemoteTree,
    local: &LocalTree,
    returned: &HashSet<RemoteId, S>,
    resync: Option<Resync>,
    rules: &dyn NameRules,
) -> Vec<RemoteId> {
    if !local.present || !local.complete || base.binding.local_root != local.item(0).facts.identity
    {
        return Vec::new();
    }
    let items = &base.items;
    // What the remote side has by now in a folder that came back.
    let mut is_back = vec![false; remote.items.len()];
    for item in &remote.order {
        let above = remote.parent[at(*item)];
        is_back[at(*item)] =
            above != NONE && is_back[at(above)] || returned.contains(&remote.item(*item).id);
    }
    let is_out = |id: &RemoteId| {
        let found = remote.find(id);
        returned.contains(id)
            || found != NONE
                && (is_back[at(found)]
                    || remote.item(found).excluded
                    || remote.scope[at(found)] == Scope::Excluded)
    };
    // And what the base has in one, or in one that is left out now, wherever the remote side moved
    // it since.
    let find = |id: &RemoteId| {
        items
            .binary_search_by(|item| item.id.cmp(id))
            .map_or(NONE, index)
    };
    let parent: Vec<u32> = items.iter().map(|item| find(&item.parent)).collect();
    let mut is_in = vec![false; items.len()];
    for item in base_order(&parent) {
        let known = &items[at(item)];
        let folder = parent[at(item)];
        is_in[at(item)] =
            folder != NONE && is_in[at(folder)] || is_out(&known.id) || is_out(&known.parent);
    }
    if returned.is_empty() && !is_in.contains(&true) {
        return Vec::new();
    }
    let roots = [&base.binding.remote_root, &remote.item(remote.root).id];
    let links = Links::new(items, roots, remote, local, resync, rules);
    // The drive may have given everything a new id.
    for item in &links.order {
        let (now, folder) = (links.remote[at(*item)], links.parent[at(*item)]);
        is_in[at(*item)] |=
            now != NONE && is_back[at(now)] || is_in.get(at(folder)).is_some_and(|is_in| *is_in);
    }
    (0..items.len())
        .filter(|item| is_in[*item] && links.l[*item] == Seen::Gone && !links.dropped[*item])
        // Asya Drive took that one away itself, which the planner knows.
        .filter(|item| items[*item].removing != Some(Side::Local))
        .map(|item| items[item].id.clone())
        .collect()
}

/// Whether `entry` is a synced file or folder that has been moved here: some base item for which
/// `counts` has its identity.
fn owned(owners: &ByIdentity, entry: &LocalItem, counts: impl Fn(u32) -> bool) -> bool {
    entry.facts.identity.birth.is_some() && owners.of(&entry.facts.identity).any(counts)
}

impl<'a> Merge<'a> {
    pub(crate) fn new(
        base: &'a Base,
        fresh: bool,
        remote: &'a RemoteTree,
        local: &'a LocalTree,
        options: &'a Options,
        rules: &'a dyn NameRules,
        careless: bool,
    ) -> Self {
        let items: &[BaseItem] = if fresh { &[] } else { &base.items };
        let roots = [&base.binding.remote_root, &remote.item(remote.root).id];
        let links = Links::new(items, roots, remote, local, options.resync, rules);
        let mut merge = Self {
            base: items,
            remote,
            local,
            options,
            rules,
            nodes: Vec::with_capacity(remote.items.len().max(local.items.len()) + 1),
            kids: Vec::new(),
            order: Vec::new(),
            remote_node: vec![NONE; remote.items.len()],
            local_node: vec![NONE; local.items.len()],
            dropped: Vec::new(),
            questions: Vec::new(),
            unsaid: Vec::new(),
            reports: Vec::new(),
            local_out: vec![false; local.items.len()],
            local_extra: vec![false; local.items.len()],
            remote_extra: vec![false; remote.items.len()],
            remote_unsure: vec![false; remote.items.len()],
            unsure_in: HashMap::new(),
            closed: Vec::new(),
            moved_in: Vec::new(),
            decisions: options
                .decisions
                .iter()
                .map(|decision| ((decision.side, &decision.id), decision.choice))
                .collect(),
            asked: options.asked.iter().map(|(side, id)| (*side, id)).collect(),
            careless,
        };
        let base_node = merge.make_nodes(&links);
        merge.look_at_marks();
        merge.place(&links, &base_node);
        merge.break_loops();
        merge.judge(&links, &base_node);
        drop(links);
        merge.join();
        merge.leave_pages();
        merge.go_up_first();
        merge.settle_folders();
        merge.wait_with_folders();
        merge.follow_new_ids();
        merge.read_wishes();
        merge.compare_contents();
        merge.tell_what_stays();
        merge
    }

    fn node(l: Seen, local: u32, r: Seen, remote: u32, folder: bool) -> Node<'a> {
        Node {
            base: NONE,
            replaced: NONE,
            remote,
            local,
            r,
            l,
            folder,
            fate: Fate::Keep,
            parent: ROOT,
            name: Cow::Borrowed(b""),
            home: NONE,
            content: Content::Nothing,
            edited_l: false,
            edited_r: false,
            moved_l: false,
            moved_r: false,
            carried_l: false,
            carried_r: false,
            split: false,
            stay: false,
            no_local: false,
            no_remote: false,
            doomed: false,
            settles: false,
            nameless: false,
            shown: Shown::Content,
            kept: false,
            once: None,
        }
    }

    fn report(&mut self, local: u32, remote: u32, reason: Reason) {
        self.reports.push(Report {
            local: (local != NONE).then_some(LocalRef(local)),
            remote: (remote != NONE).then_some(RemoteRef(remote)),
            reason,
        });
    }

    pub(crate) fn report_node(&mut self, node: u32, reason: Reason) {
        let Node { local, remote, .. } = self.nodes[at(node)];
        self.report(local, remote, reason);
    }

    /// Tells what is [`unsaid`](Self::unsaid), each item once and only where nothing else was told of it.
    pub(crate) fn tell_unsaid(&mut self) {
        let reports = self.reports.iter();
        let mut told: HashSet<_> = reports
            .map(|report| (report.local, report.remote))
            .collect();
        for (node, reason) in std::mem::take(&mut self.unsaid) {
            let Node { local, remote, .. } = self.nodes[at(node)];
            let local_ref = (local != NONE).then_some(LocalRef(local));
            let remote_ref = (remote != NONE).then_some(RemoteRef(remote));
            if told.insert((local_ref, remote_ref)) {
                self.report(local, remote, reason);
            }
        }
    }

    /// One node for each item, whatever sides have it; the base's first. Returns each base
    /// item's node.
    fn make_nodes(&mut self, links: &Links) -> Vec<u32> {
        let mut base_node = vec![NONE; self.base.len()];
        self.nodes.push(Self::node(
            Seen::Present,
            0,
            Seen::Present,
            self.remote.root,
            true,
        ));
        self.local_node[0] = ROOT;
        self.remote_node[at(self.remote.root)] = ROOT;
        for item in 0..self.base.len() {
            if links.dropped[item] {
                self.dropped.push(index(item));
                continue;
            }
            let (local, remote) = (links.local[item], links.remote[item]);
            let made = index(self.nodes.len());
            base_node[item] = made;
            if local != NONE {
                self.local_node[at(local)] = made;
            }
            if remote != NONE {
                self.remote_node[at(remote)] = made;
            }
            let mut node = Self::node(
                links.l[item],
                local,
                links.r[item],
                remote,
                self.base[item].kind == Kind::Folder,
            );
            node.base = index(item);
            node.split = links.split[item];
            self.nodes.push(node);
        }
        self.close(links, &base_node);
        self.add_remote();
        self.add_local();
        self.closed.resize(self.nodes.len(), false);
        self.moved_in.resize(self.nodes.len(), false);
        base_node
    }

    /// Which items are in a folder the user no longer syncs. Here that is only what lies in such a
    /// folder on this computer as well: what the user moved out of it takes part like anything else,
    /// and so does what is in it. Everything here has a base, since nothing else of such a folder
    /// has a node. An item whose folder the base does not have proves nothing by that: it may as well
    /// have been moved out.
    fn close(&mut self, links: &Links, base_node: &[u32]) {
        let (local, remote) = (self.local, self.remote);
        self.closed = vec![false; self.nodes.len()];
        self.moved_in = vec![false; self.nodes.len()];
        let home = |merge: &Self, node: u32| match links.parent[at(merge.nodes[at(node)].base)] {
            NONE => NONE,
            folder if at(folder) == merge.base.len() => ROOT,
            folder => base_node[at(folder)],
        };
        let is_excluded = |item: u32| item != NONE && remote.scope[at(item)] == Scope::Excluded;
        // Whether somebody moved it there into the excluded folder, from one that is synced. For a
        // folder that is not there any more, the one it was in tells.
        let moved_in = |merge: &Self, node: u32, folder: u32| {
            if folder == NONE || merge.remote_parent(node) == folder {
                return false;
            }
            let mut above = folder;
            // The base is a tree; were it not, this ends all the same.
            for _ in 0..merge.base.len() {
                if above == NONE || merge.nodes[at(above)].has_remote() {
                    break;
                }
                above = home(merge, above);
            }
            merge
                .nodes
                .get(at(above))
                .is_some_and(|known| known.has_remote() && !is_excluded(known.remote))
        };
        let mut inside = vec![(false, false); local.items.len()];
        for entry in 1..index(local.items.len()) {
            let above = inside[at(local.parent[at(entry)])];
            let node = self.local_node[at(entry)];
            inside[at(entry)] = above;
            if node == NONE || !is_excluded(self.nodes[at(node)].remote) {
                continue;
            }
            let home = home(self, node);
            let found = if remote.item(self.nodes[at(node)].remote).excluded {
                (true, false)
            } else if above.0 {
                above
            } else {
                let moved = moved_in(self, node, home);
                (moved || self.careless && home == NONE, moved)
            };
            (self.closed[at(node)], self.moved_in[at(node)]) = found;
            if found.0 {
                inside[at(entry)] = found;
            }
        }
        for item in &remote.order {
            let node = self.remote_node[at(*item)];
            if node == NONE || !is_excluded(*item) || self.nodes[at(node)].local != NONE {
                continue;
            }
            let above = self.remote_parent(node);
            let moved = moved_in(self, node, home(self, node));
            let is_here = above != NONE && !self.closed[at(above)] && !moved;
            self.closed[at(node)] = remote.item(*item).excluded || !is_here;
            self.moved_in[at(node)] = !remote.item(*item).excluded
                && (moved || above != NONE && self.moved_in[at(above)]);
        }
    }

    /// Whether an entry here and a remote item have the same names all the way up to a folder that both
    /// sides are known to have.
    fn is_same_place(&self, mut entry: u32, mut item: u32) -> bool {
        let (remote, local) = (self.remote, self.local);
        loop {
            let here: &[u8] = &local.item(entry).name;
            if here != remote.item(item).name.as_bytes() {
                return false;
            }
            (entry, item) = (local.parent[at(entry)], remote.parent[at(item)]);
            if item == NONE || entry == 0 || item == remote.root {
                return entry == 0 && item == remote.root;
            }
            let node = self.local_node[at(entry)];
            if node != NONE {
                return node == self.remote_node[at(item)];
            }
        }
    }

    /// Why something new here can't be sent.
    fn unfit(&self, entry: u32) -> Option<Reason> {
        let known = self.local.item(entry);
        let is_in_root = self.local.parent[at(entry)] == 0;
        match known.kind {
            LocalKind::Link => Some(Reason::Link),
            LocalKind::Special => Some(Reason::Special),
            LocalKind::NotEntered => Some(Reason::NotEntered),
            kind => (!self
                .rules
                .fits_there(&known.name, kind == LocalKind::Folder, is_in_root))
            .then_some(Reason::LocalName),
        }
    }

    fn add_remote(&mut self) {
        let (remote, local) = (self.remote, self.local);
        // Without a base an online-only file still tells which item it stands for. Where nothing is synced it
        // tells nothing, as any file there.
        let mut marked: HashMap<&RemoteId, Vec<u32>> = HashMap::new();
        let mut out_here = vec![false; local.items.len()];
        for entry in 1..index(local.items.len()) {
            let is_new = self.local_node[at(entry)] == NONE;
            out_here[at(entry)] = is_new
                && (out_here[at(local.parent[at(entry)])]
                    || local.skipped[at(entry)]
                    || self.unfit(entry).is_some());
            if let Some(mark) = local.item(entry).mark()
                && is_new
                && !out_here[at(entry)]
            {
                marked.entry(&mark.id).or_default().push(entry);
            }
        }
        let mut out = vec![false; remote.items.len()];
        for item in &remote.order {
            let folder = remote.parent[at(*item)];
            let twin = remote.twin[at(*item)];
            if self.remote_node[at(*item)] != NONE {
                if self.closed(self.remote_node[at(*item)]) {
                    self.remote_extra[at(folder)] = true;
                } else if twin {
                    // It is synced already and goes on, but the other one waits for a name.
                    self.report(NONE, *item, Reason::SameName);
                }
                continue;
            }
            let known = remote.item(*item);
            let bad = !self.rules.fits_here(&known.name, folder == remote.root);
            if out[at(folder)] || bad || twin || remote.scope[at(*item)] != Scope::Synced {
                if (bad || twin) && !out[at(folder)] && remote.scope[at(*item)] == Scope::Synced {
                    let reason = if bad {
                        Reason::RemoteName
                    } else {
                        Reason::SameName
                    };
                    self.report(NONE, *item, reason);
                }
                out[at(*item)] = true;
                self.remote_extra[at(folder)] = true;
                continue;
            }
            let made = index(self.nodes.len());
            self.remote_node[at(*item)] = made;
            let here = (known.kind == RemoteKind::File)
                .then_some(&known.id)
                .and_then(|id| marked.remove(id))
                .and_then(|entries| {
                    // The others are copies of what stands for it.
                    let mut same = entries.iter().copied();
                    let in_place = same.find(|entry| self.is_same_place(*entry, *item));
                    in_place.or(entries.first().copied())
                });
            if let Some(entry) = here {
                self.local_node[at(entry)] = made;
            }
            self.nodes.push(Self::node(
                here.map_or(Seen::Never, |_| Seen::Present),
                here.unwrap_or(NONE),
                Seen::Present,
                *item,
                known.kind == RemoteKind::Folder,
            ));
        }
        for item in 0..remote.items.len() {
            let folder = remote.parent[item];
            let unsure = match remote.items[item].existence {
                Existence::Present => !remote.reachable[item],
                Existence::Deleted | Existence::NotFound | Existence::Lost => false,
                Existence::Unlisted | Existence::Waiting => true,
            };
            if unsure && folder != NONE {
                self.remote_unsure[at(folder)] = true;
                self.unsure_in.entry(folder).or_default().push(index(item));
            }
        }
    }

    fn add_local(&mut self) {
        let local = self.local;
        for entry in 1..index(local.items.len()) {
            let known = local.item(entry);
            let folder = local.parent[at(entry)];
            if local.partial[at(entry)] && !local.skipped[at(entry)] {
                self.report(entry, NONE, Reason::Unreadable);
            }
            if self.local_node[at(entry)] != NONE {
                continue;
            }
            let reason = if self.local_out[at(folder)] || local.skipped[at(entry)] {
                None
            } else {
                self.unfit(entry)
            };
            if reason.is_some() || self.local_out[at(folder)] || local.skipped[at(entry)] {
                if let Some(reason) = reason {
                    self.report(entry, NONE, reason);
                }
                self.local_out[at(entry)] = true;
                self.local_extra[at(folder)] = true;
                continue;
            }
            let made = index(self.nodes.len());
            self.local_node[at(entry)] = made;
            self.nodes.push(Self::node(
                Seen::Present,
                entry,
                Seen::Never,
                NONE,
                known.kind == LocalKind::Folder,
            ));
        }
        if local.partial[0] {
            self.report(0, NONE, Reason::Unreadable);
        }
    }

    /// Whether the user no longer syncs the folder this node is in, or this folder.
    pub(crate) fn closed(&self, node: u32) -> bool {
        self.closed.get(at(node)).is_some_and(|closed| *closed)
    }

    /// Whether an item of the base is in a folder the user no longer syncs on the remote side, and
    /// not here: it was moved out of it here, or the folder it is in was.
    pub(crate) fn moved_out(&self, node: u32) -> bool {
        !self.careless
            && !self.closed(node)
            && self.is_excluded(node)
            && self.nodes[at(node)].base != NONE
    }

    /// Whether the remote side has the item in a folder the user no longer syncs, or as one.
    pub(crate) fn is_excluded(&self, node: u32) -> bool {
        self.nodes.get(at(node)).is_some_and(|known| {
            known.has_remote() && self.remote.scope[at(known.remote)] == Scope::Excluded
        })
    }

    /// Whether the base is to lose this folder, which the user no longer syncs.
    pub(crate) fn leaves(&self, folder: u32) -> bool {
        self.closed(folder)
            && matches!(
                self.nodes[at(folder)].fate,
                Fate::Evict | Fate::Leave | Fate::Forget
            )
    }

    /// Whether it leaves this computer because it was moved, on the remote side, into a folder that
    /// is not synced: nobody chose that for this item.
    pub(crate) fn moved_in(&self, node: u32) -> bool {
        self.moved_in[at(node)]
    }

    /// Whether what stands for an online-only file is all there is of it here.
    pub(crate) fn is_online(&self, node: u32) -> bool {
        self.nodes[at(node)].shown == Shown::Online
    }

    /// Whether the user said that a file is to go from `side`.
    pub(crate) fn agreed(&self, side: Side, node: &Node<'_>) -> bool {
        self.choice(side, node.base) == Some(Choice::Delete)
    }

    /// Whether what stands for an online-only file would go from here, and the user said that it is to come
    /// back. It has no content that could be brought back, so it only stays.
    fn stays_shown(&self, base: u32, node: &Node<'_>) -> bool {
        node.shown == Shown::Online && self.choice(Side::Local, base) == Some(Choice::BringBack)
    }

    /// Whether the folder that the base has the file `node` in is not there any more on the remote side, as far as that
    /// says.
    pub(crate) fn is_folder_gone(&self, node: &Node<'_>) -> bool {
        let folder = self.nodes.get(at(node.home));
        folder.is_some_and(|folder| folder.base != NONE && folder.r != Seen::Present)
    }

    /// The side a file goes from without anybody having chosen that for it.
    pub(crate) fn deletes(&self, node: &Node<'_>) -> Option<Side> {
        match node.fate {
            _ if node.folder => None,
            Fate::DeleteLocal => Some(Side::Local),
            Fate::Evict if self.moved_in[at(self.local_node[at(node.local)])] => Some(Side::Local),
            Fate::DeleteRemote => Some(Side::Remote),
            _ => None,
        }
    }

    /// The side Asya Drive deleted a file on before a crash, as far as it can be told, when the user
    /// was not asked about it.
    pub(crate) fn was_deleted(&self, node: u32) -> Option<Side> {
        let Node {
            base,
            replaced,
            local,
            remote,
            l,
            r,
            moved_l,
            ..
        } = self.nodes[at(node)];
        // What took its place may be one item with something new on the other side by now.
        let united = base == NONE;
        let base = if united { replaced } else { base };
        let known = self.base.get(at(base))?;
        let is_file = |entry| self.local.item(entry).facts.identity == known.local.identity;
        known.removing.filter(|side| {
            // Another hard link of the file may be left, which looks as if it had moved.
            let gone = match side {
                Side::Local => {
                    l != Seen::Present || moved_l || united && local != NONE && !is_file(local)
                }
                Side::Remote => {
                    let is_item = |item| self.remote.item(item).id == known.id;
                    r != Seen::Present || united && remote != NONE && !is_item(remote)
                }
            };
            gone && known.kind == Kind::File
                && (!self.closed(node) || self.moved_in(node))
                && self.choice(*side, base) != Some(Choice::Delete)
        })
    }

    /// What `folder` had on the remote side, by their index there, that may be gone or not.
    pub(crate) fn unsure_in(&self, folder: u32) -> &[u32] {
        self.unsure_in.get(&folder).map_or(&[], Vec::as_slice)
    }

    /// The node of the folder an item is in here, unless nothing in it syncs.
    pub(crate) fn local_parent(&self, node: u32) -> u32 {
        let local = self.nodes[at(node)].local;
        if local == NONE {
            NONE
        } else {
            self.local_node[at(self.local.parent[at(local)])]
        }
    }

    pub(crate) fn remote_parent(&self, node: u32) -> u32 {
        let remote = self.nodes[at(node)].remote;
        if remote == NONE {
            NONE
        } else {
            self.remote_node[at(self.remote.parent[at(remote)])]
        }
    }

    /// Where every item belongs: its folder and its name are two changes, each taken from the
    /// side that made it, and from the remote side when both did.
    #[allow(clippy::too_many_lines, reason = "one decision for name and folder")]
    fn place(&mut self, links: &Links, base_node: &[u32]) {
        for node in 1..index(self.nodes.len()) {
            let current = &self.nodes[at(node)];
            let (base, l, r) = (current.base, current.has_local(), current.has_remote());
            let (local, remote) = (self.local, self.remote);
            let here: &'a [u8] = if l {
                &local.item(current.local).name
            } else {
                b""
            };
            let there: &'a str = if r {
                &remote.item(current.remote).name
            } else {
                ""
            };
            let known: Option<&'a BaseItem> = (base != NONE).then(|| &self.base[at(base)]);
            let folder = match known {
                None => NONE,
                Some(_) => match links.parent[at(base)] {
                    NONE => NONE,
                    folder if at(folder) == self.base.len() => ROOT,
                    folder => base_node[at(folder)],
                },
            };
            let (from_l, from_r) = (self.local_parent(node), self.remote_parent(node));
            let interim = |side| {
                known
                    .and_then(|known| known.interim.as_ref())
                    .filter(|interim| interim.side == side)
                    .map(|interim| interim.name.as_str())
            };
            // Compared with the base; a name we gave for a moment is no change.
            let there_now = r.then(|| remote.item(current.remote));
            // A page is found again by its ending: without it only the page gets its name back.
            let is_nameless =
                there_now.is_some_and(|there| there.link) && !self.rules.fits_link(here);
            let is_pinned = there_now.is_some_and(|there| there.pinned) && known.is_some();
            let renamed_l = l
                && !is_nameless
                && known.is_some_and(|known| {
                    here != known.name.as_bytes()
                        && interim(Side::Local).is_none_or(|name| here != name.as_bytes())
                });
            let renamed_r = r
                && known.is_some_and(|known| {
                    there != known.name && interim(Side::Remote) != Some(there)
                });
            let given = |name: &'a [u8], side: Side| match (known, interim(side)) {
                (Some(known), Some(interim)) if name == interim.as_bytes() => known.name.as_bytes(),
                _ => name,
            };
            let moved_l = l && known.is_some() && (renamed_l || from_l != folder);
            let moved_r = r && known.is_some() && (renamed_r || from_r != folder);
            let bad_l = renamed_l && !self.rules.fits_there(here, current.folder, from_l == ROOT);
            let bad_r = renamed_r && !self.rules.fits_here(there, from_r == ROOT);
            let mut stay = false;
            let mut reason = None;
            let (parent, name): (u32, &'a [u8]) = if l && r && !self.closed(node) {
                let name = if renamed_r && !bad_r {
                    there.as_bytes()
                } else if renamed_l && !bad_l {
                    here
                } else {
                    // Without a base only the mark brought them together, and the remote side has the
                    // last word on both.
                    known.map_or(there.as_bytes(), |known| known.name.as_bytes())
                };
                // A name one side cannot hold stays where it is until somebody changes it.
                if bad_r {
                    (stay, reason) = (true, Some(Reason::RemoteName));
                } else if bad_l && !renamed_r {
                    (stay, reason) = (true, Some(Reason::LocalName));
                }
                // What the user moved into a folder that is no longer synced goes there on the remote
                // side too, before it leaves this computer with that folder.
                // The base forgot the folder, as it does with one that was left out and went missing, and
                // the drive has the item where it was: only the user moved it.
                let is_as_it_was = folder == NONE
                    && known.is_some_and(|known| {
                        remote.item(current.remote).parent.as_ref() == Some(&known.parent)
                    });
                let usable_l =
                    from_l != NONE && (!self.closed(from_l) || self.may_go_up(current.local));
                let moved_out = self.remote.scope[at(current.remote)] == Scope::Excluded;
                let parent = match (usable_l, from_r != NONE) {
                    // It is in other folders too, so it is not moved out of this one.
                    (true, _) if moved_out && is_pinned => {
                        (stay, reason) = (true, Some(Reason::InExcluded));
                        from_l
                    }
                    // The user moved it out of a folder that is no longer synced.
                    (true, _) if moved_out => from_l,
                    (true, true) if is_pinned || from_r != folder && !is_as_it_was => from_r,
                    (true, true) => from_l,
                    (true, false) => {
                        stay = true;
                        from_l
                    }
                    // Somebody moved it out there.
                    (false, true) if from_l != NONE && from_r != folder => from_r,
                    (false, there) => {
                        stay = true;
                        if from_l != NONE {
                            reason = Some(Reason::InExcluded);
                        }
                        // What was moved out is not in its old folder here, wherever it is.
                        if there && !moved_out { from_r } else { ROOT }
                    }
                };
                // Somebody gave it a place there that another item has as well: it keeps the one it
                // has here, which is reported already.
                stay |= known.is_some() && moved_r && remote.twin[at(current.remote)];
                (parent, name)
            } else if l {
                stay = from_l == NONE;
                let name = given(here, Side::Local);
                if bad_l {
                    (stay, reason) = (true, Some(Reason::LocalName));
                }
                (if stay && from_l == NONE { ROOT } else { from_l }, name)
            } else if r {
                stay = from_r == NONE;
                let name = given(there.as_bytes(), Side::Remote);
                if bad_r {
                    (stay, reason) = (true, Some(Reason::RemoteName));
                }
                (if from_r == NONE { ROOT } else { from_r }, name)
            } else {
                let above = if folder == NONE { ROOT } else { folder };
                (above, known.map_or(b"", |known| known.name.as_bytes()))
            };
            // A name that was fine in one folder may not be at the top.
            if !stay {
                let there = r && (from_r, there.as_bytes()) != (parent, name) || !r && moved_l;
                let here = l && (from_l, here) != (parent, name) || !l && moved_r;
                let top = parent == ROOT;
                if there && !self.rules.fits_there(name, current.folder, top) {
                    (stay, reason) = (true, Some(Reason::LocalName));
                } else if here
                    && std::str::from_utf8(name).is_ok_and(|name| !self.rules.fits_here(name, top))
                {
                    (stay, reason) = (true, Some(Reason::RemoteName));
                }
            }
            let current = &mut self.nodes[at(node)];
            current.parent = parent;
            current.name = Cow::Borrowed(name);
            current.home = folder;
            current.moved_l = moved_l;
            current.moved_r = moved_r;
            current.stay = stay;
            if let Some(reason) = reason {
                self.report_node(node, reason);
            }
        }
    }

    /// Two folders moved into each other, one on each side, would hang on nothing: there the
    /// remote moves win, whose tree has no loops.
    fn break_loops(&mut self) {
        // 0: not seen, 1: on the way, 2: reaches the root.
        let mut state = vec![0_u8; self.nodes.len()];
        state[at(ROOT)] = 2;
        let mut way = Vec::new();
        for start in 1..index(self.nodes.len()) {
            loop {
                let mut node = start;
                while state[at(node)] == 0 {
                    state[at(node)] = 1;
                    way.push(node);
                    node = self.nodes[at(node)].parent;
                }
                if state[at(node)] == 2 {
                    for passed in way.drain(..) {
                        state[at(passed)] = 2;
                    }
                    break;
                }
                // A loop, from `node` round to itself.
                let begin = way.iter().position(|passed| *passed == node).unwrap_or(0);
                let turned = way[begin..]
                    .iter()
                    .copied()
                    .filter(|node| {
                        let there = self.remote_parent(*node);
                        there != NONE && there != self.nodes[at(*node)].parent
                    })
                    .min();
                if let Some(turned) = turned {
                    self.nodes[at(turned)].parent = self.remote_parent(turned);
                } else {
                    // Each side alone is a tree, so this does not happen; if it did, the item
                    // would stay where it is.
                    self.nodes[at(node)].parent = ROOT;
                    self.nodes[at(node)].stay = true;
                }
                for passed in way.drain(..) {
                    state[at(passed)] = 0;
                }
            }
        }
    }

    pub(crate) fn choice(&self, side: Side, base: u32) -> Option<Choice> {
        self.decisions
            .get(&(side, &self.base[at(base)].id))
            .copied()
    }

    /// Whether the user was asked about deleting `id` on `side` ([`Options::asked`]).
    pub(crate) fn is_asked(&self, side: Side, id: &RemoteId) -> bool {
        self.asked.contains(&(side, id))
    }

    /// Whether the content here differs from the base; `None` when only its hash can tell.
    fn local_edited(&self, node: &Node<'_>) -> Option<bool> {
        let known = &self.base[at(node.base)];
        let entry = self.local.item(node.local);
        if known.online.is_some() {
            // There was nothing here, so only the hash of that version tells whether this is it.
            return match (&entry.hash, &known.hash) {
                (LocalHash::Known(now), Some(before)) => Some(now != before),
                (LocalHash::Unknown, _) => None,
                _ => Some(true),
            };
        }
        if self.is_link(node) {
            // The name is in the page, so one of an earlier name is another content, and no edit.
            return Some(!self.is_own_page(node) && entry.facts != known.local);
        }
        match (&entry.hash, &known.local_hash) {
            (LocalHash::Known(now), Some(before)) => Some(now != before),
            _ if entry.facts == known.local => Some(false),
            (LocalHash::Unknown, Some(_)) if entry.facts.size == known.local.size => None,
            _ => Some(true),
        }
    }

    /// Whether the item has no content of its own ([`RemoteItem::link`]), as far as is known of what
    /// is gone.
    fn is_link(&self, node: &Node<'_>) -> bool {
        let there = match (node.remote, node.base) {
            (NONE, NONE) => NONE,
            (NONE, base) => self.remote.find(&self.base[at(base)].id),
            (there, _) => there,
        };
        there != NONE && self.remote.item(there).link
    }

    /// Whether what is here is a page that opens this very item.
    fn is_own_page(&self, node: &Node<'_>) -> bool {
        let Some(page) = &self.local.item(node.local).page else {
            return false;
        };
        node.remote != NONE && self.remote.item(node.remote).id == *page
            || node.base != NONE && self.base[at(node.base)].id == *page
    }

    /// Whether the user put the page of another item in the place of this one, which is an ordinary file. The remote
    /// side never gets a page as the content of anything.
    fn is_foreign_page(&self, node: &Node<'_>) -> bool {
        self.is_page_of_another(node) && !self.is_link(node)
    }

    /// Whether what is here is the page of another item, whatever this one is.
    fn is_page_of_another(&self, node: &Node<'_>) -> bool {
        node.has_local() && self.local.item(node.local).page.is_some() && !self.is_own_page(node)
    }

    /// Whether the user deleted something here that the remote side has in several folders, or that
    /// is in a folder of that kind which was `deleted` with it. Of a drive that takes no changes
    /// everything comes back that is still in a synced folder.
    fn is_put_back(&self, node: &Node<'_>, deleted: bool) -> bool {
        if node.l != Seen::Gone || node.r != Seen::Present {
            return false;
        }
        match self.options.mode {
            Mode::TwoWay => deleted || self.remote.item(node.remote).pinned,
            Mode::DownloadOnly => false,
            Mode::ReadOnly => self.remote.scope[at(node.remote)] == Scope::Synced,
        }
    }

    /// What becomes of every item with a base, from what each side did to it. A change of
    /// content, name or folder wins over a deletion.
    fn judge(&mut self, links: &Links, base_node: &[u32]) {
        // By base item: it is put back here, for its own sake or for its folder's.
        let mut put_back = vec![false; self.base.len()];
        for item in &links.order {
            let node = base_node[at(*item)];
            if node == NONE {
                continue;
            }
            let mut current = self.nodes[at(node)].clone();
            let folder = links.parent[at(*item)];
            let with_folder = put_back.get(at(folder)).is_some_and(|folder| *folder);
            put_back[at(*item)] = self.is_put_back(&current, with_folder);
            if folder != NONE
                && at(folder) != self.base.len()
                && let Some(above) = self.nodes.get(at(base_node[at(folder)]))
            {
                current.carried_l = above.r == Seen::Gone && (above.moved_l || above.carried_l);
                current.carried_r = above.l == Seen::Gone && (above.moved_r || above.carried_r);
            }
            let mut unsure = false;
            // What is online only is no content, so nobody edited it.
            if !current.folder && current.has_local() && current.shown == Shown::Content {
                let edited = self.local_edited(&current);
                (current.edited_l, unsure) = (edited.unwrap_or(true), edited.is_none());
            }
            if !current.folder && current.has_remote() {
                current.edited_r =
                    remote_edited(&self.base[at(*item)], self.remote.item(current.remote));
            }
            // In a folder that is no longer synced nothing comes back: that it is gone here is as it
            // should be.
            let fate = if self.closed(node) {
                self.evict(node, &mut current, unsure)
            } else if self.brought_back(*item, &mut current, put_back[at(*item)]) {
                Fate::Keep
            } else if self.options.mode != Mode::TwoWay
                && current.has_remote()
                && self.remote.scope[at(current.remote)] == Scope::Excluded
            {
                // Moved out of a folder that is no longer synced: the drive cannot follow, and what
                // happens there no longer concerns this computer. It leaves the base with that
                // folder (`order`).
                if current.has_local() && self.local_parent(node) != current.home {
                    self.report_node(node, Reason::InExcluded);
                }
                Fate::Frozen
            } else {
                self.fate(*item, &mut current, unsure)
            };
            current.fate = self.settle_first(node, &mut current, fate);
            self.nodes[at(node)] = current;
        }
    }

    /// Whether an item that is absent on one side is kept: the user chose so, it was Asya Drive that
    /// deleted it there and it is back on the other, or it is `put_back` whatever they chose. Its base
    /// is forgotten at once: from then on it is new, and nothing can take it for deleted again.
    fn brought_back(&mut self, base: u32, node: &mut Node<'_>, put_back: bool) -> bool {
        let side = match (node.l, node.r) {
            (Seen::Present, Seen::Gone | Seen::Ask) => Side::Local,
            (Seen::Gone, Seen::Present) => Side::Remote,
            _ => return false,
        };
        if side == Side::Local && node.shown.is_empty() {
            return false;
        }
        let removing = self.base[at(base)].removing;
        let ours = removing.is_some_and(|there| there != side)
            && (node.l, node.r) != (Seen::Present, Seen::Ask);
        if !ours && !put_back && self.choice(side, base) != Some(Choice::BringBack) {
            return false;
        }
        match side {
            Side::Local => {
                node.r = Seen::Never;
                node.shown = Shown::Content;
            }
            Side::Remote => node.l = Seen::Never,
        }
        node.base = NONE;
        self.dropped.push(base);
        true
    }

    fn fate(&mut self, base: u32, node: &mut Node<'_>, unsure: bool) -> Fate {
        let upload = self.options.resync == Some(Resync::UploadDifferences);
        let is_link = self.is_link(node);
        match (node.l, node.r) {
            // Until the drive has it again.
            (Seen::Present, Seen::Gone) if self.stays_shown(base, node) => {
                self.report(node.local, NONE, Reason::OnlineGone);
                Fate::Frozen
            }
            // Whatever is there without a content to send stays too, and nobody is asked again.
            (Seen::Present, Seen::Ask)
                if node.shown.is_empty()
                    && self.choice(Side::Local, base) == Some(Choice::BringBack) =>
            {
                self.questions
                    .push(Question::Exists(self.base[at(base)].id.clone()));
                Fate::Frozen
            }
            // There is no content here to go up again, wherever it was moved.
            (Seen::Present, Seen::Gone) if node.shown.is_empty() => Fate::DeleteLocal,
            // A page is worth nothing without what it opens, wherever it was moved. The page tells so itself
            // where the remote side does not know the item any more.
            (Seen::Present, Seen::Gone) if is_link && !node.edited_l || self.is_own_page(node) => {
                Fate::DeleteLocal
            }
            // Nor does the page of another item go up in the place of what is gone there, a page or not.
            (Seen::Present, Seen::Gone) if node.edited_l && self.is_page_of_another(node) => {
                self.report(node.local, NONE, Reason::LinkCopy);
                Fate::Leave
            }
            // The page was all there was of it here, so the item is not deleted for its sake, nor the
            // page made again, before the user said which. A folder it is in waits with it.
            (Seen::Gone, Seen::Present)
                if is_link && self.choice(Side::Remote, base) != Some(Choice::Delete) =>
            {
                if self.options.mode == Mode::TwoWay {
                    self.report(NONE, node.remote, Reason::LinkDeleted);
                }
                Fate::Frozen
            }
            (Seen::Gone, Seen::Present) if is_link => Fate::DeleteRemote,
            (Seen::Present | Seen::Gone, Seen::Ask) => {
                node.doomed = node.has_local();
                self.questions
                    .push(Question::Exists(self.base[at(base)].id.clone()));
                Fate::Frozen
            }
            (Seen::Present, Seen::Gone) => {
                let listed = self.remote.find(&self.base[at(base)].id);
                let concluded =
                    listed == NONE || self.remote.item(listed).existence != Existence::Deleted;
                if node.moved_l || node.carried_l || upload && concluded {
                    Fate::Keep
                } else if unsure {
                    self.questions.push(Question::Hash(LocalRef(node.local)));
                    node.doomed = true;
                    Fate::Frozen
                } else if node.edited_l {
                    Fate::Keep
                } else {
                    Fate::DeleteLocal
                }
            }
            (Seen::Gone, Seen::Present) => {
                if node.edited_r || node.moved_r || node.carried_r {
                    Fate::Keep
                } else {
                    Fate::DeleteRemote
                }
            }
            (Seen::Gone, Seen::Gone) => Fate::Forget,
            (Seen::Held, _) | (_, Seen::Held) => {
                let listed = self.remote.find(&self.base[at(base)].id);
                if node.l == Seen::Present && listed != NONE {
                    if self.remote.item(listed).existence == Existence::Lost {
                        self.report(node.local, listed, Reason::Lost);
                    } else if self.tells_unseen() {
                        if node.moved_l || node.edited_l && !unsure {
                            self.report(node.local, listed, Reason::Unseen);
                        } else if unsure {
                            // Its hash may say that nothing was changed here.
                            self.questions.push(Question::Hash(LocalRef(node.local)));
                        }
                    }
                }
                Fate::Frozen
            }
            _ => Fate::Keep,
        }
    }

    /// Whether the user is told that a change made here waits for an item the remote side does not show at the moment.
    fn tells_unseen(&self) -> bool {
        self.options.doubts_deletions && self.options.mode != Mode::DownloadOnly
    }

    /// Tells of the folder nearest above what is put into the folder `node` that it cannot go there now, when that is because
    /// the remote side does not show the folder.
    pub(crate) fn tell_unseen_folder(&mut self, node: u32) {
        if !self.tells_unseen() {
            return;
        }
        let mut folder = node;
        // Were the folders a loop, this ends all the same.
        for _ in 0..self.nodes.len() {
            let current = &self.nodes[at(folder)];
            let (local, base) = (current.local, current.base);
            if current.r == Seen::Held && base != NONE {
                let listed = self.remote.find(&self.base[at(base)].id);
                if listed != NONE {
                    self.report(local, listed, Reason::Unseen);
                }
                return;
            }
            if current.parent == folder || current.parent == NONE {
                return;
            }
            folder = current.parent;
        }
    }

    /// Whether changes go to the remote side, and it did not refuse this entry as it is now.
    fn may_go_up(&self, local: u32) -> bool {
        self.options.mode == Mode::TwoWay && !self.options.refused.contains(&LocalRef(local))
    }

    /// Whether an item in a folder the user no longer syncs got a new name or place here, which the
    /// remote side is to have before the local copy goes. Where the remote side changed it as well, or
    /// its content cannot go there, the name does not go alone. And where another has its new name the
    /// copy goes without it: only inside of such a folder a name can be given to it instead.
    fn is_renamed_first(&self, index: u32, node: &Node<'_>) -> bool {
        let is_plain = || {
            !node.edited_r
                && (!node.edited_l
                    || !self.is_link(node)
                        && !self.base[at(node.base)].served_otherwise()
                        && !matches!(
                            self.local.item(node.local).hash,
                            LocalHash::Unreadable | LocalHash::Open
                        ))
        };
        node.moved_l
            && !node.moved_r
            && !node.stay
            && !self.moved_in(index)
            && !self.remote.item(node.remote).pinned
            && self.may_go_up(node.local)
            && (node.folder || is_plain())
            && self.has_place_there(node)
    }

    /// Whether an item can certainly get its place on the remote side: in a folder that is no longer
    /// synced, or a new one in there, or where nothing has its name.
    fn has_place_there(&self, node: &Node<'_>) -> bool {
        let mut above = node.parent;
        while above != ROOT && !self.closed(above) {
            let folder = &self.nodes[at(above)];
            if folder.base != NONE || folder.has_remote() {
                break;
            }
            above = folder.parent;
        }
        if above != ROOT && self.closed(above) {
            return true;
        }
        let folder = &self.nodes[at(node.parent)];
        let key = self.rules.clash_key(&String::from_utf8_lossy(&node.name));
        folder.has_remote()
            && self
                .remote
                .named(folder.remote, &key, self.rules)
                .all(|other| other == node.remote)
    }

    /// An item in a folder the user no longer syncs: its local copy goes when the remote side has
    /// the same content; what was not uploaded is uploaded first; the rest stays.
    fn evict(&mut self, index: u32, node: &mut Node<'_>, unsure: bool) -> Fate {
        match node.l {
            Seen::Gone => return Fate::Forget,
            Seen::Present => {}
            _ => return Fate::Frozen,
        }
        if self.is_renamed_first(index, node) {
            return Fate::Keep;
        }
        node.stay = true;
        if node.folder {
            return Fate::Evict;
        }
        if self.moved_in(index) && self.stays_shown(node.base, node) {
            self.report_node(index, Reason::OnlineGone);
            return Fate::Frozen;
        }
        if node.shown.is_empty() {
            return Fate::Evict;
        }
        if self.moved_in(index) && self.choice(Side::Local, node.base) == Some(Choice::BringBack) {
            // It stays where it is, as a new file.
            return Fate::Leave;
        }
        let there = self.remote.item(node.remote).hash.as_ref();
        let same = match &self.local.item(node.local).hash {
            LocalHash::Known(here) => there == Some(here),
            _ => {
                !node.edited_l
                    && !node.edited_r
                    && there.is_some()
                    && !self.base[at(node.base)].served_otherwise()
            }
        };
        if same {
            Fate::Evict
        } else if self.is_link(node) {
            // What the user made of a page is nothing the remote side can take for the item.
            self.report_node(index, Reason::InExcluded);
            Fate::Leave
        } else if unsure && there.is_some() {
            self.questions.push(Question::Hash(LocalRef(node.local)));
            node.doomed = self.moved_in(index);
            Fate::Frozen
        } else if node.edited_l
            && !node.edited_r
            && !self.base[at(node.base)].served_otherwise()
            && self.may_go_up(node.local)
            && !self.is_foreign_page(node)
            && !matches!(
                self.local.item(node.local).hash,
                LocalHash::Unreadable | LocalHash::Open
            )
        {
            node.content = Content::Update;
            Fate::Frozen
        } else if node.edited_l && self.local.item(node.local).hash == LocalHash::Open {
            Fate::Frozen
        } else if there.is_none() && self.local.item(node.local).hash != LocalHash::Unreadable {
            if self.options.awaits_hashes {
                return Fate::Frozen;
            }
            self.report_node(index, Reason::NoHash);
            Fate::Leave
        } else {
            self.report_node(index, Reason::InExcluded);
            Fate::Leave
        }
    }

    /// While the base and the mark do not say the same of a file, it neither goes from here nor anywhere
    /// else: first the base has to know what is here, and the next plan decides.
    fn settle_first(&mut self, index: u32, node: &mut Node<'_>, fate: Fate) -> Fate {
        // A copy that has the mark, while the one the base knows is gone: nothing takes that away before the base knows it.
        let is_copy = node.shown == Shown::Online
            && self.base.get(at(node.base)).is_some_and(|known| {
                known.local.identity != self.local.item(node.local).facts.identity
            });
        if node.shown == Shown::Content
            || node.shown == Shown::Online && !is_copy
            || node.base == NONE
            || matches!(fate, Fate::Frozen | Fate::Forget | Fate::DeleteRemote)
            || fate == Fate::Keep && node.has_remote()
        {
            return fate;
        }
        // The remote side may have a new id for it, which only a new mark can name.
        let can_renew = node.has_remote() && self.remote.item(node.remote).version().is_some();
        match node.shown {
            Shown::Unsure | Shown::Bare if can_renew => node.content = Content::Renew,
            Shown::Unsure | Shown::Arrived | Shown::Online => node.content = Content::Settle,
            _ => {
                self.report_node(index, Reason::OnlineUnknown);
                return Fate::Frozen;
            }
        }
        // What the next plan would do with it counts for the safety limits now.
        node.settles = (fate == Fate::DeleteLocal || fate == Fate::Evict && self.moved_in(index))
            && self.choice(Side::Local, node.base) != Some(Choice::BringBack);
        Fate::Frozen
    }

    /// Whether an item is only here and wanted on the other side, or the other way round.
    fn half(&self, node: u32) -> Option<Side> {
        let node = &self.nodes[at(node)];
        if node.fate != Fate::Keep || node.stay {
            return None;
        }
        match (node.has_local(), node.has_remote()) {
            (true, false) => Some(Side::Local),
            (false, true) => Some(Side::Remote),
            _ => None,
        }
    }

    /// Walks from the root, and makes one of two items that are each only on one side and have
    /// the same place: the first sync with files already there, or a step whose record was lost.
    fn join(&mut self) {
        self.kids = vec![Vec::new(); self.nodes.len()];
        for node in 1..index(self.nodes.len()) {
            self.kids[at(self.nodes[at(node)].parent)].push(node);
        }
        self.order.reserve(self.nodes.len());
        self.order.push(ROOT);
        let mut next = 0;
        while let Some(folder) = self.order.get(next).copied() {
            next += 1;
            self.join_in(folder);
            let nodes = &self.nodes;
            self.kids[at(folder)].retain(|kid| nodes[at(*kid)].fate != Fate::Dead);
            self.order.extend(&self.kids[at(folder)]);
        }
    }

    fn join_in(&mut self, folder: u32) {
        let halves = |merge: &Self, side| -> Vec<u32> {
            merge.kids[at(folder)]
                .iter()
                .copied()
                .filter(|kid| merge.half(*kid) == Some(side))
                .collect()
        };
        let here = halves(self, Side::Local);
        if here.is_empty() {
            return;
        }
        let mut there = halves(self, Side::Remote);
        if there.is_empty() {
            return;
        }
        let mut exact: HashMap<(Cow<'a, [u8]>, bool), Vec<u32>> = HashMap::new();
        for kid in here {
            let node = &self.nodes[at(kid)];
            exact
                .entry((node.name.clone(), node.folder))
                .or_default()
                .push(kid);
        }
        there.retain(|kid| {
            let node = &self.nodes[at(*kid)];
            let Some(found) = exact
                .get_mut(&(node.name.clone(), node.folder))
                .and_then(Vec::pop)
            else {
                return true;
            };
            if !self.may_unite(found, *kid) {
                return true;
            }
            self.unite(found, *kid);
            false
        });
        // The same but for upper and lower case, when nothing else could be meant.
        let mut by_key: HashMap<(String, bool), (Vec<u32>, Vec<u32>)> = HashMap::new();
        let rules = self.rules;
        let text = |node: &Node<'_>| {
            std::str::from_utf8(&node.name)
                .ok()
                .map(|name| rules.clash_key(name))
        };
        for kid in exact.into_values().flatten() {
            let node = &self.nodes[at(kid)];
            if let Some(name) = text(node) {
                by_key.entry((name, node.folder)).or_default().0.push(kid);
            }
        }
        for kid in there {
            let node = &self.nodes[at(kid)];
            if let Some(name) = text(node)
                && let Some(pair) = by_key.get_mut(&(name, node.folder))
            {
                pair.1.push(kid);
            }
        }
        let place = self.nodes[at(folder)].local;
        for (left, right) in by_key.into_values() {
            if let ([left], [right]) = (&*left, &*right)
                && self.local.named(place, &self.nodes[at(*right)].name) == NONE
            {
                self.unite(*left, *right);
            }
        }
    }

    /// Whether two items of one place can be one: a page is nobody's but its own item's, unless the
    /// remote side has it as an ordinary file.
    fn may_unite(&self, left: u32, right: u32) -> bool {
        let there = self.remote.item(self.nodes[at(right)].remote);
        let page = self.local.item(self.nodes[at(left)].local).page.as_ref();
        page.is_none_or(|page| !there.link || *page == there.id)
    }

    /// A page that is no item's own stays where it is: as a file it would be of no use to anybody. So does
    /// an online-only file that stands for no item: it is no content.
    fn leave_pages(&mut self) {
        for node in 1..index(self.nodes.len()) {
            let current = &self.nodes[at(node)];
            if current.fate == Fate::Keep
                && current.base == NONE
                && current.has_local()
                && !current.has_remote()
            {
                let entry = self.local.item(current.local);
                let reason = if entry.mark().is_some() {
                    Reason::OnlineUnknown
                } else if entry.page.is_some() {
                    Reason::LinkCopy
                } else {
                    continue;
                };
                self.nodes[at(node)].fate = Fate::Leave;
                self.report_node(node, reason);
            }
        }
    }

    /// What is only here in a folder the user no longer syncs goes up first, new folders too, and
    /// leaves this computer with a later plan, like everything the remote side has. What can never go
    /// up stays here and is told. After [`join`](Self::join), so each comes after its folder.
    fn go_up_first(&mut self) {
        // What is new came after `close`.
        self.closed.resize(self.nodes.len(), false);
        self.moved_in.resize(self.nodes.len(), false);
        for place in 1..self.order.len() {
            let node = self.order[place];
            let current = &self.nodes[at(node)];
            let (folder, local) = (current.parent, current.local);
            if current.fate != Fate::Keep || !current.has_local() || !self.closed(folder) {
                continue;
            }
            let (is_folder, is_new) = (current.folder, !current.has_remote());
            let cannot = self.nodes[at(folder)].fate == Fate::Leave
                || !self.may_go_up(local)
                || current.stay
                || !is_folder && self.local.item(local).hash == LocalHash::Unreadable;
            if !is_new {
                // Only its folder keeps it from getting its new place there.
                if self.nodes[at(folder)].fate == Fate::Leave {
                    self.stays_after_all(node);
                }
                continue;
            }
            // What is in it goes up, or stays, like itself.
            self.closed[at(node)] |= is_folder;
            if cannot {
                self.nodes[at(node)].fate = Fate::Leave;
                self.report_node(node, Reason::InExcluded);
            } else if !is_folder && self.local.item(local).hash == LocalHash::Open {
                self.nodes[at(node)].fate = Fate::Frozen;
            } else {
                self.find_there(node);
            }
        }
    }

    /// An item was moved, here, into a new folder that cannot be made on the remote side.
    fn stays_after_all(&mut self, node: u32) {
        let mut current = self.nodes[at(node)].clone();
        current.stay = true;
        if self.closed(node) {
            let unsure = !current.folder
                && current.shown == Shown::Content
                && self.local_edited(&current).is_none();
            let fate = self.evict(node, &mut current, unsure);
            current.fate = self.settle_first(node, &mut current, fate);
        } else {
            self.report_node(node, Reason::InExcluded);
        }
        self.nodes[at(node)] = current;
    }

    /// The remote side may have the very thing already that is new here, though nothing of its folder
    /// is synced: from an upload whose record was lost, or put there by hand. Then they are one item.
    /// With anything else of its name there, what is here gets another name (`naming`).
    fn find_there(&mut self, node: u32) {
        let (remote, rules) = (self.remote, self.rules);
        let current = &self.nodes[at(node)];
        let above = self.nodes[at(current.parent)].remote;
        if above == NONE || current.base != NONE || current.replaced != NONE {
            return;
        }
        let Ok(name) = std::str::from_utf8(&current.name) else {
            return;
        };
        let key = rules.clash_key(name);
        let same: Vec<u32> = remote.named(above, &key, rules).collect();
        let [found] = *same else {
            return;
        };
        let there = remote.item(found);
        let is_same = there.name == name
            && !there.link
            && remote.scope[at(found)] == Scope::Excluded
            && self.remote_node[at(found)] == NONE
            && if current.folder {
                there.kind == RemoteKind::Folder
            } else {
                let here = self.local.item(current.local);
                there.kind == RemoteKind::File
                    && match (&here.hash, &there.hash) {
                        (LocalHash::Known(here), Some(there)) => here == there,
                        (LocalHash::Unknown, Some(_)) => {
                            there.size.is_none_or(|size| size == here.facts.size)
                        }
                        _ => false,
                    }
            };
        if is_same {
            self.remote_node[at(found)] = node;
            let current = &mut self.nodes[at(node)];
            (current.remote, current.r) = (found, Seen::Present);
        }
    }

    /// `left`, which is only here, and `right`, which is only there, are one item.
    fn unite(&mut self, left: u32, right: u32) {
        let other = self.nodes[at(right)].clone();
        self.nodes[at(right)].fate = Fate::Dead;
        self.remote_node[at(other.remote)] = left;
        let node = &mut self.nodes[at(left)];
        node.remote = other.remote;
        node.r = Seen::Present;
        node.name = other.name;
        // What was synced once says nothing about this pair: both are new.
        if node.base != NONE {
            node.replaced = node.base;
        }
        if other.base != NONE {
            if node.replaced != NONE {
                self.dropped.push(node.replaced);
            }
            node.replaced = other.base;
        }
        node.base = NONE;
        let kids = std::mem::take(&mut self.kids[at(right)]);
        for kid in &kids {
            self.nodes[at(*kid)].parent = left;
        }
        self.kids[at(left)].extend(kids);
    }

    /// Folders last, from the bottom: one goes only when everything in it goes.
    fn settle_folders(&mut self) {
        let mut partial = self.local.partial.clone();
        for entry in (1..partial.len()).rev() {
            if partial[entry] {
                partial[at(self.local.parent[entry])] = true;
            }
        }
        for place in (1..self.order.len()).rev() {
            let node = self.order[place];
            let current = &self.nodes[at(node)];
            if !current.folder {
                continue;
            }
            let (fate, local, remote) = (current.fate, current.local, current.remote);
            let bare = current.base == NONE && current.replaced == NONE && !current.has_remote();
            let kids = || self.kids[at(node)].iter().map(|kid| &self.nodes[at(*kid)]);
            let any = |fate: Fate| kids().any(|kid| kid.fate == fate);
            // Something here that could not be opened, a synced folder maybe, is no new file that needs this
            // one there.
            let is_unread = |kid: &Node<'_>| {
                kid.base == NONE && !kid.folder && kid.has_local() && partial[at(kid.local)]
            };
            let holds_kept = kids().any(|kid| kid.fate == Fate::Keep && !is_unread(kid));
            let settled = match fate {
                Fate::DeleteLocal | Fate::DeleteRemote if holds_kept => Fate::Keep,
                Fate::DeleteLocal
                    if partial[at(local)]
                        || kids().any(|kid| kid.fate == Fate::Frozen && kid.l != Seen::Gone) =>
                {
                    Fate::Frozen
                }
                Fate::DeleteLocal if self.local_extra[at(local)] || any(Fate::Leave) => Fate::Leave,
                Fate::DeleteRemote
                    if self.remote_unsure[at(remote)]
                        || kids().any(|kid| kid.fate == Fate::Frozen && kid.r != Seen::Gone) =>
                {
                    Fate::Frozen
                }
                // What is not synced must not go with it, so the folder comes back.
                Fate::DeleteRemote if self.remote_extra[at(remote)] => Fate::Keep,
                // Something in it goes up first, or waits.
                Fate::Evict
                    if partial[at(local)]
                        || any(Fate::Keep)
                        || kids().any(|kid| kid.fate == Fate::Frozen && kid.has_local()) =>
                {
                    Fate::Frozen
                }
                // Something in it stays. The base loses all of it in one step, once nothing else is
                // left: what lost its item before its folder did would look new, and go up.
                Fate::Evict if self.local_extra[at(local)] || any(Fate::Leave) => {
                    if any(Fate::Evict) {
                        Fate::Frozen
                    } else {
                        Fate::Leave
                    }
                }
                // A new folder that holds only what does not sync is not made on the other side:
                // one that was deleted there would come back again and again. In one that is no
                // longer synced it is, while something in it waits to go up.
                Fate::Keep
                    if bare
                        && !any(Fate::Keep)
                        && !(self.closed(node) && any(Fate::Frozen))
                        && (partial[at(local)]
                            || self.local_extra[at(local)]
                            || any(Fate::Leave)) =>
                {
                    Fate::Leave
                }
                other => other,
            };
            if settled == Fate::Frozen && fate == Fate::DeleteRemote {
                self.ask_inside(remote);
            }
            if settled == Fate::Leave && !matches!(fate, Fate::Keep | Fate::Leave) {
                self.report_node(node, Reason::HoldsUnsynced);
            }
            self.nodes[at(node)].fate = settled;
        }
        for place in 1..self.order.len() {
            let node = self.order[place];
            let current = &self.nodes[at(node)];
            // What is only here, in a folder that stays without being synced, stays with it.
            if current.fate == Fate::Keep
                && current.base == NONE
                && current.replaced == NONE
                && !current.has_remote()
                && current.parent != ROOT
                && self.nodes[at(current.parent)].fate == Fate::Leave
            {
                self.nodes[at(node)].fate = Fate::Leave;
                self.report_node(node, Reason::InExcluded);
            }
            if self.nodes[at(node)].fate == Fate::DeleteRemote && self.options.mode != Mode::TwoWay
            {
                self.nodes[at(node)].fate = Fate::Frozen;
            }
        }
    }

    /// What stays in a folder that is no longer synced leaves the base only with that folder: without
    /// its item it would look like something new, and go up beside the version the remote side has.
    fn wait_with_folders(&mut self) {
        for place in 1..self.order.len() {
            let node = self.order[place];
            let current = &self.nodes[at(node)];
            if current.fate == Fate::Leave
                && current.base != NONE
                && self.closed(node)
                && self.closed(current.parent)
                && matches!(
                    self.nodes[at(current.parent)].fate,
                    Fate::Frozen | Fate::Keep
                )
            {
                self.nodes[at(node)].fate = Fate::Frozen;
            }
        }
    }

    /// A folder that is no longer synced and still waits for something in it may have another id there by
    /// now. The base has to know it: what goes up in the folder is recorded in the new one, and with
    /// only the old in the base it would belong nowhere, be forgotten and found again without an end.
    fn follow_new_ids(&mut self) {
        for node in 1..index(self.nodes.len()) {
            let current = &self.nodes[at(node)];
            if current.folder
                && current.fate == Fate::Frozen
                && current.base != NONE
                && current.l == Seen::Present
                && current.r == Seen::Present
                && self.closed(node)
                && self.base[at(current.base)].id != self.remote.item(current.remote).id
            {
                self.nodes[at(node)].content = Content::Record;
            }
        }
    }

    /// Asks for what may still be in a folder that would go, and was never synced.
    fn ask_inside(&mut self, folder: u32) {
        for item in self.unsure_in.get(&folder).into_iter().flatten() {
            let known = self.remote.item(*item);
            if known.existence == Existence::Unlisted
                && self
                    .base
                    .binary_search_by(|base| base.id.cmp(&known.id))
                    .is_err()
            {
                self.questions.push(Question::Exists(known.id.clone()));
            }
        }
    }

    /// What every file here is.
    fn look_at_marks(&mut self) {
        for node in 1..index(self.nodes.len()) {
            let current = &self.nodes[at(node)];
            if !current.folder && current.has_local() {
                self.nodes[at(node)].shown = self.shown(current);
            }
        }
    }

    fn shown(&self, node: &Node<'_>) -> Shown {
        let entry = self.local.item(node.local);
        let known = self.base.get(at(node.base));
        let version = known.and_then(|known| known.online.as_ref());
        match (entry.mark(), known, version) {
            (Some(mark), Some(known), Some(version))
                if mark.id == known.id && mark.version == *version =>
            {
                Shown::Online
            }
            (Some(_), ..) => Shown::Unsure,
            (None, Some(known), Some(_)) => {
                let is_same_file = entry.facts.identity == known.local.identity;
                let is_untouched = entry.facts == known.local;
                match (&entry.hash, &known.hash) {
                    (LocalHash::Known(now), Some(before)) if now == before => Shown::Arrived,
                    _ if is_untouched && entry.facts.size == 0 => Shown::Bare,
                    _ if is_same_file && entry.facts.size == 0 => Shown::Doubtful,
                    (LocalHash::Known(_), Some(_)) if is_untouched => Shown::Broken,
                    (LocalHash::Known(_) | LocalHash::Unknown, None) if is_untouched => {
                        Shown::Doubtful
                    }
                    _ => Shown::Content,
                }
            }
            (None, ..) => Shown::Content,
        }
    }

    /// What the user wants of the content of each file: from the folders down.
    fn read_wishes(&mut self) {
        let wishes = &self.options.on_demand;
        if wishes.keep.is_empty() && wishes.fetch.is_empty() && wishes.free.is_empty() {
            return;
        }
        for place in 0..self.order.len() {
            let node = self.order[place];
            let current = &self.nodes[at(node)];
            let above = &self.nodes[at(current.parent)];
            let (mut kept, mut once) = if node == ROOT {
                (false, None)
            } else {
                (above.kept, above.once)
            };
            let ids = self.ids(current);
            let is_in = |wanted: &HashSet<RemoteId>| {
                let mut ids = ids.into_iter().flatten();
                ids.any(|id| wanted.contains(id))
            };
            kept |= is_in(&wishes.keep);
            if is_in(&wishes.fetch) {
                once = Some((Once::Fetch, node));
            } else if is_in(&wishes.free) {
                once = Some((Once::Free, node));
            }
            let current = &mut self.nodes[at(node)];
            (current.kept, current.once) = (kept, once);
            if current.folder
                && current.has_remote()
                && matches!(once, Some((Once::Fetch, _)))
                && self.remote_unsure[at(current.remote)]
            {
                // What is in it is to be fetched too, and it is not known yet what that is.
                let folder = current.remote;
                self.ask_inside(folder);
            }
        }
    }

    /// The ids an item is known by: there, and in the base.
    fn ids(&self, node: &Node<'_>) -> [Option<&'a RemoteId>; 3] {
        let (base, remote) = (self.base, self.remote);
        let known = |item: u32| base.get(at(item)).map(|item| &item.id);
        let there = (node.remote != NONE).then(|| &remote.item(node.remote).id);
        [there, known(node.base), known(node.replaced)]
    }

    /// Whether the content of a file the remote side has belongs here, and is not only shown.
    pub(crate) fn wants_here(&self, node: &Node<'_>) -> bool {
        !self.options.on_demand.on
            || node.kept
            || matches!(node.once, Some((Once::Fetch, _)))
            || self.remote.item(node.remote).version().is_none()
    }

    /// Whether a file that needs nothing else, or only a newer version, is to give its space back.
    fn frees(&self, node: &Node<'_>) -> bool {
        let Some(known) = self.base.get(at(node.base)) else {
            return false;
        };
        let there = self.remote.item(node.remote).hash.as_ref();
        // Only a hash proves that the drive has it, or had it before its newer version.
        let is_proven = if node.edited_r || there.is_none() {
            !node.split && self.synced_hash(node).is_some()
        } else {
            let here = known.local_hash.as_ref();
            here.is_none_or(|here| there == Some(here))
        };
        matches!(node.once, Some((Once::Free, _)))
            && node.shown == Shown::Content
            && !self.wants_here(node)
            && !node.edited_l
            && is_proven
            && !known.served_otherwise()
            && !matches!(
                self.local.item(node.local).hash,
                LocalHash::Unreadable | LocalHash::Open
            )
    }

    /// The hash of what was synced, where that has to prove that the drive has or had what is freed: it has
    /// a newer version by now, or gives no hash of the one it has.
    pub(crate) fn synced_hash(&self, node: &Node<'_>) -> Option<&'a Hash> {
        let known = self.base.get(at(node.base))?;
        if !node.edited_r && self.remote.item(node.remote).hash.is_some() {
            return None;
        }
        let here = known.local_hash.as_ref();
        here.filter(|here| known.hash.as_ref() == Some(*here))
    }

    /// What was to be done once and is done, or cannot be ([`Plan::wishes_done`](crate::Plan::wishes_done)).
    pub(crate) fn wishes_done(&self) -> Vec<RemoteId> {
        let wishes = &self.options.on_demand;
        if wishes.fetch.is_empty() && wishes.free.is_empty() {
            return Vec::new();
        }
        let mut waiting: HashSet<&RemoteId> = HashSet::new();
        for node in self.order.iter().map(|node| &self.nodes[at(*node)]) {
            if let Some((once, of)) = node.once
                && self.is_waiting(node, once)
            {
                waiting.extend(self.ids(&self.nodes[at(of)]).into_iter().flatten());
            }
        }
        let all = wishes.fetch.union(&wishes.free);
        let mut done: Vec<RemoteId> = all.filter(|id| !waiting.contains(id)).cloned().collect();
        done.sort_unstable();
        done
    }

    fn is_waiting(&self, node: &Node<'_>, once: Once) -> bool {
        if !matches!(node.fate, Fate::Keep | Fate::Frozen) {
            return false;
        }
        // Nothing is certain about it yet.
        let is_unsure = node.l == Seen::Held || node.r == Seen::Held || node.r == Seen::Ask;
        if node.folder {
            // More may be in it than is known.
            let is_listed = !node.has_remote() || !self.remote_unsure[at(node.remote)];
            return once == Once::Fetch && (is_unsure || !is_listed);
        }
        if is_unsure {
            return true;
        }
        match once {
            Once::Fetch if node.has_local() => {
                // One that waits for nothing this computer could do stays as it is.
                let can_come = node.fate == Fate::Keep || node.content != Content::Nothing;
                node.shown.is_empty()
                    && node.shown != Shown::Broken
                    && node.has_remote()
                    && can_come
                    && !node.nameless
            }
            Once::Fetch => node.fate == Fate::Keep && !node.no_local,
            Once::Free => {
                node.has_local()
                    && node.has_remote()
                    && !node.kept
                    && node.shown.has_content()
                    && self.is_to_be_freed_later(node)
            }
        }
    }

    /// Whether a file with a content here, which both sides have, may be freed by a later plan.
    fn is_to_be_freed_later(&self, node: &Node<'_>) -> bool {
        let there = self.remote.item(node.remote).hash.as_ref();
        let here = &self.local.item(node.local).hash;
        match node.content {
            Content::Free | Content::Record | Content::Settle => true,
            // With a hash of the version that comes it can be proven then.
            Content::Replace if there.is_some() => true,
            content => {
                // What the base does not know as a content is looked at first. Once it was, and is not
                // the drive's, it is the user's and stays.
                let known = self.base.get(at(node.base));
                let is_new = known.is_none_or(|known| known.online.is_some());
                is_new && (content != Content::Nothing || *here == LocalHash::Unknown)
                    || self.options.awaits_hashes && there.is_none() && !node.edited_l
            }
        }
    }

    /// What the content of the files needs that both sides have.
    fn compare_contents(&mut self) {
        for place in 1..self.order.len() {
            let node = self.order[place];
            let current = &self.nodes[at(node)];
            if current.fate != Fate::Keep || !current.has_local() {
                continue;
            }
            let entry = self.local.item(current.local);
            if !current.has_remote() {
                if !current.folder && entry.hash == LocalHash::Unreadable {
                    self.nodes[at(node)].no_remote = true;
                    self.report_node(node, Reason::Unreadable);
                } else if !current.folder && entry.hash == LocalHash::Open {
                    self.nodes[at(node)].no_remote = true;
                }
                continue;
            }
            let content = if current.folder {
                self.folder_record(current)
            } else {
                match self.file_content(current) {
                    // A newer version is not downloaded only to be freed.
                    Ok(Content::Nothing | Content::Replace) if self.frees(current) => Content::Free,
                    Ok(content) => content,
                    Err(waits) => {
                        let local = current.local;
                        self.nodes[at(node)].stay = true;
                        match waits {
                            Waits::Unreadable => self.report_node(node, Reason::Unreadable),
                            Waits::Hash => self.questions.push(Question::Hash(LocalRef(local))),
                            Waits::Open => {}
                            Waits::Unknown => self.report_node(node, Reason::OnlineUnknown),
                            Waits::Page => self.report_node(node, Reason::LinkCopy),
                        }
                        continue;
                    }
                }
            };
            self.nodes[at(node)].content = content;
        }
    }

    /// Of a drive that takes no changes: tells what is only here, or was moved or renamed here.
    fn tell_what_stays(&mut self) {
        if self.options.mode != Mode::ReadOnly {
            return;
        }
        for place in 1..self.order.len() {
            let node = self.order[place];
            let current = &self.nodes[at(node)];
            if current.fate != Fate::Keep || !current.has_local() {
                continue;
            }
            let is_only_here = !current.has_remote()
                && if current.folder {
                    // What is in it says so itself.
                    self.kids[at(node)].is_empty()
                } else {
                    self.local.item(current.local).hash != LocalHash::Unreadable
                };
            let was_moved = current.has_remote() && current.moved_l && !current.moved_r;
            if is_only_here || was_moved {
                self.report_node(node, Reason::ReadOnly);
            }
        }
    }

    fn folder_record(&self, node: &Node<'_>) -> Content {
        let same = node.base != NONE && {
            let known = &self.base[at(node.base)];
            known.id == self.remote.item(node.remote).id
                && known.local.identity == self.local.item(node.local).facts.identity
                && known.removing.is_none()
        };
        if same {
            Content::Nothing
        } else {
            Content::Record
        }
    }

    /// What a file needs that has no content here. It is never compared, sent or kept beside another.
    fn online_content(&self, node: &Node<'_>) -> Result<Content, Waits> {
        let here = self.local.item(node.local);
        let there = self.remote.item(node.remote);
        if node.shown == Shown::Broken {
            return Err(Waits::Unknown);
        }
        if node.shown == Shown::Doubtful || self.wants_here(node) {
            return Ok(Content::Fetch);
        }
        let is_current = |mark: &OnlineMark| {
            let is_version = |now: &Version| {
                // The drive began to give a hash, or left it out: that alone is no other version.
                *now == mark.version
                    || node.shown == Shown::Online
                        && !node.edited_r
                        && now.kind() != mark.version.kind()
            };
            mark.id == there.id && there.version().as_ref().is_some_and(is_version)
        };
        if !here.mark().is_some_and(is_current) {
            return Ok(Content::Renew);
        }
        let is_known = node.shown == Shown::Online && !node.edited_r && {
            let known = &self.base[at(node.base)];
            known.id == there.id
                && known.local == here.facts
                && known.removing.is_none()
                && (known.hash.is_some()
                    || there.hash.is_none() && known.etag == there.etag && known.ctag == there.ctag)
        };
        Ok(if is_known {
            Content::Nothing
        } else {
            Content::Record
        })
    }

    fn file_content(&self, node: &Node<'_>) -> Result<Content, Waits> {
        if node.shown.is_empty() {
            return self.online_content(node);
        }
        if node.shown == Shown::Arrived && node.edited_r {
            // An older version is here, which the base has to say before it is replaced.
            return Ok(Content::Settle);
        }
        let here = self.local.item(node.local);
        let there = self.remote.item(node.remote);
        let (edited_l, edited_r) = if node.base == NONE {
            (true, true)
        } else {
            (node.edited_l, node.edited_r)
        };
        let equal = match (&here.hash, &there.hash) {
            (LocalHash::Known(here), Some(there)) => Some(here == there),
            _ if there.size.is_some_and(|size| size != here.facts.size) => Some(false),
            (LocalHash::Unknown, Some(_)) => None,
            _ => Some(false),
        };
        match here.hash {
            LocalHash::Unreadable if edited_l => return Err(Waits::Unreadable),
            LocalHash::Open if edited_l => return Err(Waits::Open),
            // The content may only have come, without anybody having edited it.
            LocalHash::Unknown
                if self
                    .base
                    .get(at(node.base))
                    .is_some_and(|known| known.online.is_some()) =>
            {
                return Err(Waits::Hash);
            }
            _ => {}
        }
        if edited_l && !edited_r && equal != Some(true) && self.is_foreign_page(node) {
            return Err(Waits::Page);
        }
        if self.options.mode == Mode::ReadOnly
            && edited_l
            && node.base != NONE
            && here.hash == LocalHash::Unknown
            && self.local_edited(node).is_none()
        {
            // Its hash may say that nothing was edited at all, and then it is no version of the user's, whatever
            // changed there.
            return Err(Waits::Hash);
        }
        let upload = self.options.resync == Some(Resync::UploadDifferences);
        if there.link {
            let is_own = self.is_own_page(node);
            // The page of another name, or of one the item had.
            let differs = match (&here.hash, &there.hash) {
                (LocalHash::Known(here), Some(there)) => here != there,
                _ => edited_r,
            };
            if differs && (is_own || !edited_l) {
                return Ok(Content::Replace);
            }
            if edited_l && !is_own {
                // It became a file of the user's, which goes on as one beside the page.
                return Ok(match (edited_r, self.options.mode) {
                    (false, Mode::DownloadOnly) => Content::Nothing,
                    _ => Content::KeepBoth,
                });
            }
            if node.base == NONE {
                return Ok(Content::Record);
            }
        }
        Ok(match (edited_l, edited_r && !there.link) {
            (false, false) => {
                let known = &self.base[at(node.base)];
                let stale = known.id != there.id
                    || known.local != here.facts
                    // It was not deleted after all: from now on its absence is the user's doing.
                    || known.removing.is_some()
                    || known.online.is_some()
                    // Without a hash the tags are what tells the next change.
                    || known.hash.is_none() && (known.etag != there.etag || known.ctag != there.ctag)
                    || known.hash.is_none() && there.hash.is_some();
                if stale {
                    Content::Record
                } else {
                    Content::Nothing
                }
            }
            (true, false) if equal == Some(true) => Content::Record,
            (true, false) if self.options.mode == Mode::DownloadOnly => Content::Nothing,
            (true, false) if self.options.mode == Mode::ReadOnly => match equal {
                // Its hash may say that nothing was edited at all.
                None => return Err(Waits::Hash),
                Some(_) => Content::KeepBoth,
            },
            // What is here is not what the provider has, so an edit of it is no newer version of
            // that: it becomes a file of its own.
            (true, false) if self.base[at(node.base)].served_otherwise() => Content::KeepBoth,
            (true, false) => Content::Update,
            (false, true) if !upload => Content::Replace,
            // The local file is what was synced, and that is what changed there.
            (false, true) => Content::KeepBoth,
            _ => match equal {
                Some(true) => Content::Record,
                Some(false) => Content::KeepBoth,
                None => return Err(Waits::Hash),
            },
        })
    }
}
