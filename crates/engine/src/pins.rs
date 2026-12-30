//! What the system's own file manager shows of files on demand, and lets the user say there (ARCHITECTURE §7): on
//! Windows Explorer's "Always keep on this device" and "Free up space". Elsewhere nothing here does anything
//! ([`Placeholders::has_pins`]).
//!
//! **The wishes in the database are the truth**, and what the file manager shows follows them. A pin is taken for a word
//! of the user's only when it is neither what was there at the last look nor what we were writing ourselves
//! ([`asya_drive_state::Pinned`]). So the two cannot drive each other in a circle: a wish changes only by a word, and
//! what we write is written down before and is never one; and we write only where a pin differs from the wishes, which
//! after that it does not. It also makes no difference when the user said it, or whether anything of ours ran then.
//!
//! The same limits hold as for the same words in our own window. What a folder above keeps, or what is always kept
//! itself, is not freed; what a folder above keeps cannot be let go alone; and nothing is kept that the disk has no
//! room for. What is not done shows at once: the file manager says again what holds, and the user is told why, once for
//! all they say within a minute ([`StillKept`]).
//!
//! In one thing its words are taken as it means them. It writes a word into everything in a folder, so when the user
//! lets a folder go, what they had chosen in it goes too: it lost its pin before their eyes.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use asya_drive_local::{DiskSpace, FileState, Item, RelPath, SyncRoot};
use asya_drive_state::{
    BaseItem, BaseKind, ItemId, ItemState, LocalIdentity, Pin, Pinned, Said, Wish,
};
use asya_drive_sync::OnlineMark;

use crate::{
    convert,
    drive::Drive,
    opened::{NoRoom, StillKept},
    scan::Found,
    system::{Extras, HeldFile, HeldFor, Marking, NotDone, NotHeld, Placeholders, Shows},
    view::Done,
    worker::{Halt, Worker},
};

/// What the user says in the file manager within this many seconds after another word is told as one with it.
const ONE_WORD: i64 = 60;

/// A file of which the look at its mark told more.
#[derive(Debug, Clone)]
pub(crate) struct Looked {
    pub(crate) path: RelPath,
    pub(crate) state: FileState,
    pub(crate) extras: Extras,
    /// Its content is here.
    pub(crate) is_here: bool,
}

/// The base, by who everybody is.
struct Known {
    items: Vec<BaseItem>,
    by_id: HashMap<ItemId, usize>,
    by_who: HashMap<LocalIdentity, usize>,
    /// The drive's folder that is synced. It is no item.
    top: ItemId,
}

impl Known {
    fn new(items: Vec<BaseItem>, top: ItemId) -> Self {
        let by_id = items.iter().enumerate();
        let by_id = by_id.map(|(at, item)| (item.id.clone(), at)).collect();
        let by_who = items.iter().enumerate();
        let by_who = by_who.map(|(at, item)| (item.local.identity, at)).collect();
        Self {
            items,
            by_id,
            by_who,
            top,
        }
    }

    fn get(&self, id: &ItemId) -> Option<&BaseItem> {
        self.by_id.get(id).map(|at| &self.items[*at])
    }

    fn who(&self, who: LocalIdentity) -> Option<&BaseItem> {
        self.by_who.get(&who).map(|at| &self.items[*at])
    }

    /// `id` and every folder it is in.
    fn above<'a>(&'a self, id: &'a ItemId) -> impl Iterator<Item = &'a ItemId> {
        let above = std::iter::successors(Some(id), |id| self.get(id).map(|item| &item.parent));
        // Were the folders a loop, this ends all the same.
        above.take(self.items.len() + 1)
    }

    /// Whether `id` is one of `all`, or in one of them.
    fn is_in(&self, id: &ItemId, all: &HashSet<ItemId>) -> bool {
        self.which(id, all).is_some()
    }

    /// The one of `all` that `id` is, or that is nearest above it.
    fn which<'a>(&'a self, id: &'a ItemId, all: &HashSet<ItemId>) -> Option<&'a ItemId> {
        if all.is_empty() {
            return None;
        }
        self.above(id).find(|id| all.contains(*id))
    }
}

/// What is to be written down of an item that shows no pin now, though it did. Its file may have become an ordinary one,
/// as when the system forgot the folder and the file was edited meanwhile: the system is told of it later, and then it
/// has no pin, which says nothing of what the user wants. What was there still counts as no word either, as it may only
/// not be readable now. `None` when that is written down already.
fn is_out_of_sight(known: Pinned) -> Option<Pinned> {
    if known.pin == Pin::None || known.next == Some(Pin::None) {
        return None;
    }
    Some(Pinned {
        // What was being written may be there as well, and is what is wanted.
        pin: known.next.unwrap_or(known.pin),
        next: Some(Pin::None),
        ..known
    })
}

/// A file or a folder that can show a pin.
#[derive(Debug, Clone)]
struct Here {
    id: ItemId,
    path: RelPath,
    inode: u64,
    pin: Pin,
    /// What is written down of it, if that is of this very file.
    known: Option<Pinned>,
    /// What is written down is of another one that was in its place.
    is_other: bool,
}

impl Here {
    /// What the user said here since the last look. In a folder that is `unfinished` ([`SyncRoot::is_unfinished`]) a pin
    /// that is gone says nothing, as nothing else does that is missing there: it comes back, and can be taken away
    /// again.
    fn word(&self, unfinished: bool) -> Option<Pin> {
        let is_known = match &self.known {
            Some(known) => {
                self.pin == known.pin
                    || known.next == Some(self.pin)
                    || self.pin == Pin::None && unfinished
            }
            None => self.pin == Pin::None,
        };
        (!is_known).then_some(self.pin)
    }

    /// What is to be written down of it when it is to show `wanted`, unless it is written down already.
    fn record(&self, wanted: Pin) -> Option<Pinned> {
        let now = Pinned {
            id: self.id.clone(),
            inode: self.inode,
            pin: self.pin,
            next: (wanted != self.pin).then_some(wanted),
        };
        let is_nothing = now.pin == Pin::None && now.next.is_none();
        let is_written = match &self.known {
            Some(known) => *known == now,
            None => is_nothing && !self.is_other,
        };
        (!is_written).then_some(now)
    }
}

/// What follows from what the user said.
#[derive(Debug, Default, PartialEq, Eq)]
struct Decided {
    said: Said,
    /// What is always kept from now on.
    keep: HashSet<ItemId>,
    /// What cannot be kept, for want of room, and how many bytes it would take.
    no_room: Vec<(ItemId, u64)>,
    /// What stays always kept though the user said otherwise of it, and the item that is kept: itself, or a folder above.
    still_kept: Vec<(ItemId, ItemId)>,
}

/// Makes wishes of the words `said`, each with its item, folders before what is in them. `keep` is what is always kept so
/// far, and `free` what the disk has room for, where that is known.
fn decide(
    known: &Known,
    said: &[(&ItemId, Pin)],
    mut keep: HashSet<ItemId>,
    mut free: Option<u64>,
) -> Decided {
    let of = |wanted: Pin| {
        let all = said.iter().filter(move |(_, pin)| *pin == wanted);
        all.map(|(id, _)| *id)
    };
    let mut decided = Decided::default();
    for id in of(Pin::None) {
        if keep.remove(id) {
            decided.said.ended.push((id.clone(), Wish::Keep));
        }
    }
    let mut still_kept = Vec::new();
    for id in of(Pin::None) {
        if let Some(by) = known.which(id, &keep) {
            still_kept.push((id.clone(), by.clone()));
        }
    }
    let mut asked = HashSet::new();
    let mut order = Vec::new();
    for id in of(Pin::Keep) {
        if !known.is_in(id, &keep) && !known.is_in(id, &asked) {
            asked.insert(id.clone());
            order.push(id);
        }
    }
    let mut bytes: HashMap<&ItemId, u64> = HashMap::new();
    if !asked.is_empty() {
        for item in known.items.iter().filter(|item| item.online.is_some()) {
            if known.is_in(&item.id, &keep) {
                continue;
            }
            if let Some(asked) = known.above(&item.id).find(|id| asked.contains(*id)) {
                let sum = bytes.entry(asked).or_default();
                *sum = sum.saturating_add(item.size.unwrap_or(0));
            }
        }
    }
    for id in order {
        let needed = bytes.get(id).copied().unwrap_or(0);
        if free.is_some_and(|free| needed > free) {
            decided.no_room.push((id.clone(), needed));
            continue;
        }
        free = free.map(|free| free - needed);
        keep.insert(id.clone());
        decided.said.wishes.push((id.clone(), Wish::Keep));
    }
    let mut freed = HashSet::new();
    for id in of(Pin::Free) {
        // What stays in a folder whose space is freed is no surprise: the rest of it goes.
        if known.is_in(id, &freed) {
            continue;
        }
        if let Some(by) = known.which(id, &keep) {
            still_kept.push((id.clone(), by.clone()));
        } else {
            freed.insert(id.clone());
            decided.said.wishes.push((id.clone(), Wish::Free));
        }
    }
    decided.still_kept = still_kept;
    decided.keep = keep;
    decided
}

impl<D: Drive> Worker<D> {
    /// The system's part, where its file manager shows what is wanted.
    fn pinning(&self) -> Option<Arc<dyn Placeholders>> {
        self.system.clone().filter(|system| system.has_pins())
    }

    /// Tells the system which files are as on the drive, takes what the user said in its file manager for their wish, and has
    /// it show what they want. Before the plan is made, which knows of all that then.
    pub(crate) fn follow_pins(
        &mut self,
        bound: &asya_drive_state::SyncRoot,
        root: &SyncRoot,
        found: &mut Found,
    ) -> Result<(), Halt> {
        let looked = std::mem::take(&mut self.looks);
        let Some(system) = self.pinning().filter(|_| bound.on_demand) else {
            return Ok(());
        };
        let (known, mut pins, keep) = {
            let store = self.database.store();
            let items = store.base_items(self.root)?;
            let pins = store.pins(self.root)?.into_iter();
            let pins: HashMap<_, _> = pins.map(|pinned| (pinned.id.clone(), pinned)).collect();
            let wishes = store.wishes(self.root)?.into_iter();
            let keep = wishes.filter(|(_, wish)| *wish == Wish::Keep);
            let keep: HashSet<ItemId> = keep.map(|(id, _)| id).collect();
            (Known::new(items, bound.remote_folder.clone()), pins, keep)
        };
        let mut here = self.folders_that_show(&*system, root, (&known, &*found))?;
        here.extend(self.files_that_show(&*system, root, (&known, &mut *found), looked)?);
        for one in &mut here {
            let written = pins.remove(&one.id);
            one.is_other = written.is_some();
            one.known = written.filter(|written| written.inode == one.inode);
        }

        let unfinished = root.is_unfinished();
        let said: Vec<_> = here
            .iter()
            .filter_map(|one| Some((&one.id, one.word(unfinished)?)))
            .collect();
        let is_asked = said.iter().any(|(_, pin)| *pin == Pin::Keep);
        let free = is_asked.then(|| DiskSpace::at(root.path())).flatten();
        // As much stays free as with every download, or it would be promised now and refused later.
        let usable = free.map(DiskSpace::usable);
        let decided = decide(&known, &said, keep, usable);
        let wanted = |one: &Here| {
            if known.is_in(&one.id, &decided.keep) {
                Pin::Keep
            } else {
                Pin::None
            }
        };
        let mut records: Vec<Pinned> = here
            .iter()
            .filter_map(|one| one.record(wanted(one)))
            .collect();
        records.extend(pins.into_values().filter_map(is_out_of_sight));
        if !records.is_empty() || decided.said != Said::default() {
            crate::step("write down what the user said in the file manager")
                .map_err(Halt::Database)?;
            let mut store = self.database.store();
            store.record_pins(self.root, &decided.said, &records)?;
        }
        self.tell_of(&here, &decided, free.map(|space| space.free));
        let differing = here.iter().filter(|one| wanted(one) != one.pin);
        let differing: Vec<_> = differing.map(|one| (one, wanted(one))).collect();
        self.show_pins(&*system, root, found, &differing)
    }

    fn tell_of(&mut self, here: &[Here], decided: &Decided, free: Option<u64>) {
        let kept = decided.said.wishes.iter();
        let kept = kept.filter(|(_, wish)| *wish == Wish::Keep);
        let kept: HashSet<&ItemId> = kept.map(|(id, _)| id).collect();
        for one in here {
            if kept.contains(&one.id) && !one.path.is_root() {
                self.did(Done::AlwaysKept, one.path.as_path().to_owned());
            }
        }
        for (_, needed) in &decided.no_room {
            tracing::warn!(
                needed,
                "what the user wants to keep on this computer has no room on its disk"
            );
        }
        // All of it at once: a selection of files is one thing the user did.
        let needed = decided.no_room.iter().map(|(_, needed)| needed);
        let needed = needed.fold(0_u64, |all, needed| all.saturating_add(*needed));
        if let (false, Some(supply)) = (decided.no_room.is_empty(), &self.supply) {
            supply.has_no_room(NoRoom { needed, free });
        }
        // The first says it for all: the folder comes before what is in it.
        let path_of = |id: &ItemId| {
            let one = here.iter().find(|one| one.id == *id);
            one.map(|one| one.path.as_path().to_owned())
        };
        let first = decided.still_kept.first();
        let still_kept = first.and_then(|(id, by)| {
            Some(StillKept {
                path: path_of(id)?,
                by: path_of(by).filter(|_| id != by),
            })
        });
        let Some(what) = still_kept else {
            return;
        };
        // The file manager writes a word for a folder into one thing after the other, and a look may come in between.
        let now = self.now();
        let last = self.still_kept.replace(now);
        let is_the_same_word =
            last.is_some_and(|last| (last..last.saturating_add(ONE_WORD)).contains(&now));
        if let Some(supply) = self.supply.as_ref().filter(|_| !is_the_same_word) {
            supply.is_still_kept(what);
        }
    }

    /// The folders that can show a pin, those above first. One the system does not know yet as the drive's is told to it.
    fn folders_that_show(
        &self,
        system: &dyn Placeholders,
        root: &SyncRoot,
        (known, found): (&Known, &Found),
    ) -> Result<Vec<Here>, Halt> {
        let mut here = Vec::new();
        for (path, state) in found.folders() {
            if self.is_stopping() {
                return Err(Halt::Stop);
            }
            let id = if path.is_root() {
                &known.top
            } else {
                match known.who(convert::kept_identity(state.identity)) {
                    Some(item) if item.kind == BaseKind::Folder => &item.id,
                    _ => continue,
                }
            };
            let look = || system.look_at_folder(root, path);
            let mut extras = look();
            if extras.as_ref().is_ok_and(|extras| !extras.is_settled) {
                crate::step("tell the system of a folder").map_err(Halt::Database)?;
                extras = system
                    .settle_folder(root, path, &convert::remote_id(id))
                    .and_then(|()| look());
            }
            match extras {
                Ok(Extras { pin: Some(pin), .. }) => here.push(Here {
                    id: id.clone(),
                    path: path.clone(),
                    inode: state.identity.inode,
                    pin,
                    known: None,
                    is_other: false,
                }),
                Ok(_) => {}
                Err(error) => {
                    tracing::debug!(%error, "a folder does not show what is wanted of it");
                }
            }
        }
        Ok(here)
    }

    /// The same of the files.
    fn files_that_show(
        &mut self,
        system: &dyn Placeholders,
        root: &SyncRoot,
        (known, found): (&Known, &mut Found),
        looked: Vec<Looked>,
    ) -> Result<Vec<Here>, Halt> {
        let mut here = Vec::new();
        for mut file in looked {
            if self.is_stopping() {
                return Err(Halt::Stop);
            }
            let Some(item) = known.who(convert::kept_identity(file.state.identity)) else {
                continue;
            };
            if !file.extras.is_settled
                && file.is_here
                && let Some(now) = self.settle_file(system, root, item, &file)?
            {
                found.was_touched(&file.path, now);
                file.state = now;
                if let Ok((Marking::No, extras)) = system.look(root, &file.path, &now) {
                    file.extras = extras;
                }
            }
            if let Some(pin) = file.extras.pin {
                here.push(Here {
                    id: item.id.clone(),
                    path: file.path,
                    inode: file.state.identity.inode,
                    pin,
                    known: None,
                    is_other: false,
                });
            }
        }
        Ok(here)
    }

    /// Tells the system that the file is as on the drive, when that is proven of its very bytes: they were read since
    /// anything of the file changed, they are what the base has as synced, and the drive has the same. The file as it is
    /// after that; `None` when nothing was told.
    ///
    /// What is known of a file is of the moment it was read. Whoever wrote to it since, or writes to it between that and
    /// this, moved its time that no program can set; then it is not told.
    fn settle_file(
        &mut self,
        system: &dyn Placeholders,
        root: &SyncRoot,
        item: &BaseItem,
        file: &Looked,
    ) -> Result<Option<FileState>, Halt> {
        let state = &file.state;
        let is_refused = self.not_settled.get(&state.identity);
        if is_refused.is_some_and(|then| state.is_untouched(then)) {
            return Ok(None);
        }
        let is_synced = item.online.is_none()
            && item.removing.is_none()
            && item.interim.is_none()
            && !item.altered
            && item.local == convert::kept_file(state)
            && item.local_hash.is_some()
            && item.local_hash == item.hash;
        if !is_synced || state.links > 1 || self.is_stale(item.id.as_str()) {
            return Ok(None);
        }
        let there = self.database.store().tree(self.key.0).item(&item.id)?;
        let there = there.filter(|there| there.state == ItemState::Present);
        let Some(there) = there.filter(|there| there.hash == item.hash) else {
            return Ok(None);
        };
        let now = self.now();
        let Some(shows) = self
            .shows(&there, now)
            .filter(|shows| shows.size == state.size)
        else {
            return Ok(None);
        };
        // The time of the file stays, also where the drive keeps less of it.
        let shows = Shows {
            modified: state.mtime,
            ..shows
        };
        let hash = self.try_hash(root, &file.path, state)?.ok();
        let Some(hash) = hash.filter(|hash| item.hash.as_ref() == Some(hash)) else {
            return Ok(None);
        };
        crate::step("tell the system that a file is as on the drive").map_err(Halt::Database)?;
        let held = match system.hold(root, &file.path, HeldFor::Freeing) {
            Ok(held) => held,
            Err(NotHeld::InUse | NotHeld::NotThere) => return Ok(None),
            Err(NotHeld::Disk(error)) => {
                tracing::debug!(%error, "a synced file cannot be held");
                self.not_settled.insert(state.identity, *state);
                return Ok(None);
            }
        };
        if !Self::is_as_scanned(&*held, state, None).unwrap_or(false) {
            return Ok(None);
        }
        let done = held.settle(state, &shows);
        // Nobody else was at it, so its content is the one that was read.
        let now = root.look(&file.path).ok().flatten();
        let now = now.and_then(|now| now.as_file().copied());
        let now = now.filter(|now| now.same_content(state));
        if let Some(now) = now {
            self.hashes.insert(now.identity, (now, hash));
        }
        drop(held);
        match done {
            Ok(()) => {
                self.not_settled.remove(&state.identity);
                Ok(now)
            }
            // Somebody was at it, or is: that passes.
            Err(NotDone::Changed | NotDone::InUse) => Ok(None),
            Err(error) => {
                tracing::debug!(%error, "the system is not told that a file is as on the drive");
                // A part of it may have been done, which moves a time. As it is now it is not tried again before
                // something changes it, or the next start: each time would read all of it.
                self.not_settled
                    .insert(state.identity, now.unwrap_or(*state));
                Ok(now)
            }
        }
    }

    /// Has the file manager show what is wanted for each of `differing`. That was written down before.
    fn show_pins(
        &mut self,
        system: &dyn Placeholders,
        root: &SyncRoot,
        found: &mut Found,
        differing: &[(&Here, Pin)],
    ) -> Result<(), Halt> {
        let mut shown = Vec::new();
        let mut stopped = false;
        for (one, wanted) in differing {
            if self.is_stopping() {
                stopped = true;
                break;
            }
            crate::step("show a wish in the file manager").map_err(Halt::Database)?;
            match system.show_pin(root, &one.path, one.pin, *wanted) {
                Ok(true) => {
                    self.not_shown.remove(&(one.inode, *wanted));
                    shown.push(Pinned {
                        id: one.id.clone(),
                        inode: one.inode,
                        pin: *wanted,
                        next: None,
                    });
                    // Only its time that no program sets has moved.
                    if let Ok(Some(Item::File(now))) = root.look(&one.path) {
                        found.was_touched(&one.path, now);
                    }
                }
                // Once more soon, and after that whenever there is a look anyway.
                Ok(false) => self.look_again |= self.not_shown.insert((one.inode, *wanted)),
                Err(error) => {
                    tracing::debug!(%error, "the file manager does not show a wish");
                    self.look_again |= self.not_shown.insert((one.inode, *wanted));
                }
            }
        }
        if !shown.is_empty() {
            crate::step("write down what the file manager shows").map_err(Halt::Database)?;
            let mut store = self.database.store();
            store.record_pins(self.root, &Said::default(), &shown)?;
        }
        if stopped { Err(Halt::Stop) } else { Ok(()) }
    }

    /// Lets the `held` file `id` stand for `shows` ([`HeldFile::stand_for`]). The system may have to take its pin away for
    /// that moment. It is written down before that it does: were the program to end in the middle, a pin that is gone
    /// would be a word of the user's, and what they always keep would be kept no more.
    pub(crate) fn stands_for(
        &self,
        held: &dyn HeldFile,
        (id, state): (&ItemId, &FileState),
        old: Option<&OnlineMark>,
        shows: &Shows,
    ) -> Result<Result<(), NotDone>, Halt> {
        let pinned = if self.pinning().is_some() {
            let pinned = self.database.store().pin_of(self.root, id)?;
            pinned.filter(|pinned| {
                pinned.inode == state.identity.inode
                    && pinned.pin == Pin::Keep
                    && pinned.next.is_none()
            })
        } else {
            None
        };
        let note = |pinned: &Pinned| {
            crate::step("write down that a pin goes for a moment").map_err(Halt::Database)?;
            let mut store = self.database.store();
            store.note_pin(self.root, pinned).map_err(Halt::from)
        };
        if let Some(pinned) = &pinned {
            note(&Pinned {
                next: Some(Pin::None),
                ..pinned.clone()
            })?;
        }
        let done = held.stand_for(old, shows);
        if done.is_ok()
            && let Some(pinned) = &pinned
        {
            note(pinned)?;
        }
        Ok(done)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_state::{LocalState, Timestamp};

    use super::*;

    fn id(id: &str) -> ItemId {
        ItemId::new(id).unwrap()
    }

    fn item(name: &str, parent: &str, online: Option<u64>) -> BaseItem {
        let is_folder = name.starts_with("folder");
        BaseItem {
            id: id(name),
            parent: id(parent),
            name: name.to_owned(),
            kind: if is_folder {
                BaseKind::Folder
            } else {
                BaseKind::File
            },
            size: online,
            hash: None,
            etag: None,
            ctag: None,
            modified_ms: None,
            local: LocalState {
                identity: LocalIdentity {
                    fs_id: 1,
                    inode: name.bytes().map(u64::from).sum(),
                    birth: None,
                },
                size: 0,
                mtime: Timestamp { sec: 0, nsec: 0 },
            },
            local_hash: None,
            altered: false,
            interim: None,
            removing: None,
            online: online.map(|_| "hash:h".to_owned()),
        }
    }

    /// `folder` with `a` of 10 bytes and `folder2` with `b` of 20, and `c` of 30 beside them.
    fn known() -> Known {
        let items = vec![
            item("a", "folder", Some(10)),
            item("b", "folder2", Some(20)),
            item("c", "root", Some(30)),
            item("folder", "root", None),
            item("folder2", "folder", None),
        ];
        Known::new(items, id("root"))
    }

    fn ids(all: &[&str]) -> HashSet<ItemId> {
        all.iter().copied().map(id).collect()
    }

    fn decided(
        said: &[(&str, Pin)],
        keep: &[&str],
        free: Option<u64>,
    ) -> (Vec<String>, Vec<String>) {
        let said: Vec<_> = said.iter().map(|(name, pin)| (id(name), *pin)).collect();
        let said: Vec<_> = said.iter().map(|(id, pin)| (id, *pin)).collect();
        let decided = decide(&known(), &said, ids(keep), free);
        let text = |(id, wish): &(ItemId, Wish)| format!("{wish:?} {}", id.as_str());
        let begun = decided.said.wishes.iter().map(text).collect();
        (begun, decided.said.ended.iter().map(text).collect())
    }

    #[test]
    fn a_word_for_a_folder_is_one_wish() {
        // The file manager writes it into everything.
        let all = ["folder", "folder2", "a", "b"].map(|name| (name, Pin::Keep));
        assert_eq!(decided(&all, &[], None).0, ["Keep folder"]);
        let all = all.map(|(name, _)| (name, Pin::Free));
        assert_eq!(decided(&all, &[], None).0, ["Free folder"]);
        // A look in the middle of that, before the folder itself had it.
        let some = [("folder2", Pin::Keep), ("a", Pin::Keep), ("b", Pin::Keep)];
        assert_eq!(decided(&some, &[], None).0, ["Keep folder2", "Keep a"]);
        assert_eq!(decided(&some, &["root"], None).0, [""; 0]);
    }

    #[test]
    fn the_same_limits_hold_as_in_the_window() {
        let nothing = (Vec::<String>::new(), Vec::<String>::new());
        // Always kept, itself or by its folder.
        for keep in ["a", "folder", "root"] {
            assert_eq!(decided(&[("a", Pin::Free)], &[keep], None), nothing);
        }
        assert_eq!(
            decided(&[("folder", Pin::Free), ("a", Pin::Free)], &["a"], None).0,
            ["Free folder"]
        );
        // What a folder keeps is not let go alone.
        assert_eq!(decided(&[("a", Pin::None)], &["folder"], None), nothing);
        let gone = decided(
            &[("folder", Pin::None), ("a", Pin::None)],
            &["folder"],
            None,
        );
        assert_eq!(gone.1, ["Keep folder"]);
        // What was chosen in a folder lost its pin with it.
        let both = ["folder", "a"];
        let gone = decided(&both.map(|name| (name, Pin::None)), &both, None);
        assert_eq!(gone.1, ["Keep folder", "Keep a"]);
    }

    #[test]
    fn what_stays_kept_against_a_word_is_told_with_what_keeps_it() {
        let told = |said: &[(&str, Pin)], keep: &[&str]| {
            let said: Vec<_> = said.iter().map(|(name, pin)| (id(name), *pin)).collect();
            let said: Vec<_> = said.iter().map(|(id, pin)| (id, *pin)).collect();
            let decided = decide(&known(), &said, ids(keep), None);
            let text = |(id, by): &(ItemId, ItemId)| format!("{} by {}", id.as_str(), by.as_str());
            decided.still_kept.iter().map(text).collect::<Vec<_>>()
        };
        for word in [Pin::Free, Pin::None] {
            assert_eq!(told(&[("a", word)], &["folder"]), ["a by folder"]);
            // The nearest one is named.
            let keep = ["root", "folder2"];
            assert_eq!(told(&[("b", word)], &keep), ["b by folder2"]);
        }
        assert_eq!(told(&[("a", Pin::Free)], &["a"]), ["a by a"]);
        // That one does what was said.
        assert_eq!(told(&[("a", Pin::None)], &["a"]), [""; 0]);
        let both = [("folder", Pin::Free), ("a", Pin::Free)];
        assert_eq!(told(&both, &["a"]), [""; 0]);
        let both = [("folder", Pin::None), ("a", Pin::None)];
        assert_eq!(told(&both, &["folder"]), [""; 0]);
    }

    #[test]
    fn nothing_is_kept_that_the_disk_has_no_room_for() {
        let folder = [("folder", Pin::Keep), ("a", Pin::Keep)];
        assert_eq!(decided(&folder, &[], Some(30)).0, ["Keep folder"]);
        assert_eq!(decided(&folder, &[], Some(29)).0, [""; 0]);
        // What is kept already comes anyway.
        assert_eq!(decided(&folder, &["b"], Some(29)).0, ["Keep folder"]);
        // Each is asked for alone, and what does not fit keeps no other from it.
        let three = [("c", Pin::Keep), ("a", Pin::Keep), ("b", Pin::Keep)];
        assert_eq!(decided(&three, &[], Some(40)).0, ["Keep c", "Keep a"]);
    }

    fn here(pin: Pin, known: Option<(Pin, Option<Pin>)>) -> Here {
        Here {
            id: id("a"),
            path: RelPath::root(),
            inode: 5,
            pin,
            known: known.map(|(pin, next)| Pinned {
                id: id("a"),
                inode: 5,
                pin,
                next,
            }),
            is_other: false,
        }
    }

    #[test]
    fn only_what_nobody_wrote_is_a_word() {
        use Pin::{Free, Keep, None as Nothing};

        for (pin, known, word) in [
            (Nothing, None, None),
            (Keep, None, Some(Keep)),
            (Free, None, Some(Free)),
            (Keep, Some((Keep, None)), None),
            (Nothing, Some((Keep, None)), Some(Nothing)),
            (Free, Some((Keep, None)), Some(Free)),
            // We were writing: it has one of the two.
            (Nothing, Some((Keep, Some(Nothing))), None),
            (Keep, Some((Keep, Some(Nothing))), None),
            (Free, Some((Keep, Some(Nothing))), Some(Free)),
            (Free, Some((Free, Some(Nothing))), None),
            (Keep, Some((Free, Some(Nothing))), Some(Keep)),
        ] {
            assert_eq!(here(pin, known).word(false), word, "{pin:?} {known:?}");
            // Then nothing that is missing says anything.
            let word = word.filter(|word| *word != Nothing);
            assert_eq!(here(pin, known).word(true), word, "{pin:?} {known:?}");
        }
    }

    /// What cannot be seen for a while may have lost its pin with nobody's doing, or have it still: neither is a word then.
    #[test]
    fn a_pin_that_is_out_of_sight_says_nothing_later() {
        let all = [Pin::None, Pin::Keep, Pin::Free];
        let nexts = [None, Some(Pin::None), Some(Pin::Keep)];
        for (pin, next) in all.iter().flat_map(|pin| nexts.map(|next| (*pin, next))) {
            let known = Pinned {
                id: id("a"),
                inode: 5,
                pin,
                next,
            };
            let written = is_out_of_sight(known.clone());
            let now = written.clone().unwrap_or(known);
            assert_eq!(is_out_of_sight(now.clone()), None, "it is written once");
            for seen in [Pin::None, next.unwrap_or(pin)] {
                let word = here(seen, Some((now.pin, now.next))).word(false);
                assert_eq!(word, None, "{pin:?} {next:?}: {seen:?}");
            }
        }
    }

    /// After what we write is written there is nothing left to write, nor to be heard: there is no circle.
    #[test]
    fn what_we_write_is_no_word_and_ends() {
        let all = [Pin::None, Pin::Keep, Pin::Free];
        for (pin, before) in all.iter().flat_map(|pin| all.map(|before| (*pin, before))) {
            for wanted in [Pin::None, Pin::Keep] {
                let one = here(pin, Some((before, None)));
                let written = one.record(wanted);
                let next = (wanted != pin).then_some(wanted);
                let known = Some((pin, next));
                assert_eq!(written.is_none(), (before, None) == (pin, next));
                for now in [pin, wanted] {
                    assert_eq!(here(now, known).word(false), None);
                }
                assert_eq!(here(wanted, Some((wanted, None))).record(wanted), None);
            }
        }
        // Of another file that was in its place nothing stays.
        let other = Here {
            is_other: true,
            ..here(Pin::None, None)
        };
        assert!(other.record(Pin::None).is_some());
    }
}
