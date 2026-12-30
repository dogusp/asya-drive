//! What a choice of folders means for the drive's tree and for what is on this computer: which folders
//! it leaves out, what comes and goes with it, which of those left out are still here, and what a folder
//! holds that nobody can choose. Nothing in here changes anything, and nothing keeps the engine or the
//! change feed from writing: what was synced is read beside them, as the tree is.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use asya_drive_ipc::types::{NameTrouble, OtherKind, RemoteOther};
use asya_drive_local::{Name, NameProblem, PATH_MAX};
use asya_drive_state::{
    BaseItem, BaseKind, DriveId, Error as StateError, Fate, ItemId, ItemKind, ItemState,
    LocalIdentity, LocalState, Reader, RemoteItem, SyncRoot, Tree, UnusableReason,
};

use super::{AccountTree, Figures, TreeError};
use crate::cancel::Cancel;

/// The most folders above an item that are looked at. The drive's own limit is far below; a loop in what
/// it says ends here.
const HIGH: usize = 4096;

/// What to do with a folder in a choice that the drive does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Missing {
    /// The choice is refused.
    Refused,
    /// It is passed over when it was certainly deleted since the choice was checked. While the drive has
    /// not said so, the choice is refused as [`StateError::NotSettled`]: it can be made in a moment.
    PassedOver,
}

/// A choice of folders as it is stored, and the one that holds now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Chosen {
    /// The folders to leave out, each with all below it, and none below another; by id.
    pub(crate) excluded: Vec<ItemId>,
    /// Those left out now.
    pub(crate) before: HashSet<ItemId>,
}

/// What a choice changes on the drive's side.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Changes {
    /// The folders left out anew, none below another.
    pub(crate) leaves: Vec<ItemId>,
    /// The folders that come back, none below another, each with what stays left out below it.
    pub(crate) returns: Vec<(ItemId, Vec<ItemId>)>,
    /// The paths of all folders left out, those that have one.
    pub(crate) paths: Vec<Vec<String>>,
}

/// A folder left out that is still on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Left {
    pub(crate) id: ItemId,
    /// Where, in the sync folder.
    pub(crate) path: PathBuf,
}

/// A synced file, as far as a look at the disk needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncedFile {
    pub(crate) local: LocalState,
    /// The hash of what was here when it was synced, where it is known.
    pub(crate) hash: Option<String>,
    /// Unchanged here, it goes with its folder. Not when the drive has a newer version by now, or none that
    /// can be compared: then what is here is not what the drive has. What is online only always goes: there is
    /// nothing in it.
    pub(crate) goes: bool,
    /// An edit of it can be sent. Not when the drive has a newer version, or serves the file otherwise than
    /// it describes it, or when it is the page of a document.
    pub(crate) takes_edits: bool,
}

impl SyncedFile {
    /// The file that was synced as `base` and is `now` on the drive.
    fn new(base: &BaseItem, now: Option<&RemoteItem>) -> Self {
        let is_page = now.and_then(|now| now.kind).is_some_and(ItemKind::is_page);
        // What is deleted there goes here as well.
        let now = now.filter(|now| now.state == ItemState::Present);
        let is_other = is_served_otherwise(base) || now.is_some_and(|now| is_newer(base, now));
        Self {
            local: base.local,
            goes: is_page
                || base.online.is_some()
                || !is_other && now.is_none_or(|now| now.hash.is_some()),
            takes_edits: !is_page && !is_other,
            hash: base.local_hash.clone(),
        }
    }
}

/// What was synced of a folder that is left out anew.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Going {
    /// The folder, in the sync folder.
    pub(crate) path: PathBuf,
    /// Its files.
    files: Vec<SyncedFile>,
    /// Which of them is at which path in the sync folder.
    by_path: HashMap<PathBuf, usize>,
    /// Which of them is which file.
    by_identity: HashMap<LocalIdentity, usize>,
    /// Their bytes.
    pub(crate) bytes: u64,
}

impl Going {
    pub(crate) fn add(&mut self, path: PathBuf, file: SyncedFile) {
        self.bytes = self.bytes.saturating_add(file.local.size);
        let at = self.files.len();
        self.by_identity.insert(file.local.identity, at);
        self.by_path.insert(path, at);
        self.files.push(file);
    }

    /// The file that is at `path` now and is `identity`: the one that was there, or one of these that
    /// was moved.
    pub(crate) fn file(&self, path: &Path, identity: &LocalIdentity) -> Option<&SyncedFile> {
        let at = self.by_path.get(path);
        let at = at.or_else(|| self.by_identity.get(identity))?;
        self.files.get(*at)
    }
}

/// What a choice changes on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Here {
    /// The sync folder, as the database knows it; `None` without one.
    pub(crate) root: Option<SyncRoot>,
    /// The folders left out anew that are here.
    pub(crate) going: Vec<Going>,
    /// The bytes that are still here of folders that come back.
    pub(crate) bytes_back: u64,
}

/// The folders above items, each looked up once.
struct Climb<'t, 'c> {
    tree: &'t Tree<'c>,
    parents: HashMap<ItemId, Option<ItemId>>,
    /// How many steps up were made.
    #[cfg(test)]
    steps: usize,
}

impl<'t, 'c> Climb<'t, 'c> {
    fn new(tree: &'t Tree<'c>) -> Self {
        Self {
            tree,
            parents: HashMap::new(),
            #[cfg(test)]
            steps: 0,
        }
    }

    fn parent(&mut self, id: &ItemId) -> Result<Option<ItemId>, StateError> {
        #[cfg(test)]
        {
            self.steps += 1;
        }
        if let Some(parent) = self.parents.get(id) {
            return Ok(parent.clone());
        }
        let parent = self.tree.item(id)?.and_then(|item| item.parent);
        self.parents.insert(id.clone(), parent.clone());
        Ok(parent)
    }

    /// The first folder above `id` that is one of `folders`.
    fn within(
        &mut self,
        id: &ItemId,
        folders: &HashSet<ItemId>,
    ) -> Result<Option<ItemId>, StateError> {
        let mut at = id.clone();
        for _ in 0..HIGH {
            let Some(parent) = self.parent(&at)? else {
                break;
            };
            if folders.contains(&parent) {
                return Ok(Some(parent));
            }
            at = parent;
        }
        Ok(None)
    }

    /// Those of `folders` that are not below another of them, by id.
    fn topmost(&mut self, folders: &HashSet<ItemId>) -> Result<Vec<ItemId>, StateError> {
        let mut top = Vec::with_capacity(folders.len());
        for id in folders {
            if self.within(id, folders)?.is_none() {
                top.push(id.clone());
            }
        }
        top.sort_unstable_by(|one, other| one.as_str().cmp(other.as_str()));
        Ok(top)
    }
}

/// The choice that leaves out `excluded`, but nothing at or below one of `include`.
fn chosen(
    tree: &Tree<'_>,
    excluded: &[ItemId],
    include: &[ItemId],
    missing: Missing,
) -> Result<Chosen, StateError> {
    let before: HashSet<ItemId> = tree.exclusions()?.into_iter().collect();
    let kind = |id: &ItemId| -> Result<Option<ItemKind>, StateError> {
        let item = tree.item(id)?;
        let item = item.filter(|item| item.state == ItemState::Present);
        Ok(item.and_then(|item| item.kind))
    };
    let pass_over = |id: &ItemId| match missing {
        Missing::Refused => Err(StateError::NotAFolder(id.clone())),
        // One that was only not listed, or is held back, may be there again in a moment.
        Missing::PassedOver => match tree.settled(|tree| tree.fate(id))? {
            Fate::Gone(_) => Ok(()),
            _ => Err(StateError::NotSettled),
        },
    };
    let mut back = HashSet::new();
    for id in include {
        match kind(id)? {
            Some(ItemKind::Folder | ItemKind::Root) => {
                back.insert(id.clone());
            }
            _ => pass_over(id)?,
        }
    }
    let mut climb = Climb::new(tree);
    let mut wanted = HashSet::new();
    for id in excluded {
        // One that is left out already stays so, whatever has become of it: `Store::set_exclusions`.
        if kind(id)? != Some(ItemKind::Folder) && !before.contains(id) {
            pass_over(id)?;
            continue;
        }
        if !back.contains(id) && climb.within(id, &back)?.is_none() {
            wanted.insert(id.clone());
        }
    }
    Ok(Chosen {
        excluded: climb.topmost(&wanted)?,
        before,
    })
}

/// What `chosen` changes on the drive's side. Each folder is climbed from a few times, however many
/// others there are.
fn changes(climb: &mut Climb<'_, '_>, chosen: &Chosen) -> Result<Changes, StateError> {
    let now: HashSet<ItemId> = chosen.excluded.iter().cloned().collect();
    let mut changes = Changes::default();
    for id in &chosen.excluded {
        if !chosen.before.contains(id) && climb.within(id, &chosen.before)?.is_none() {
            changes.leaves.push(id.clone());
        }
        changes.paths.extend(climb.tree.path_of(id)?);
    }
    let mut returning = HashSet::new();
    for id in climb.topmost(&chosen.before)? {
        if !now.contains(&id) && climb.within(&id, &now)?.is_none() {
            returning.insert(id.clone());
            changes.returns.push((id, Vec::new()));
        }
    }
    // None of those that come back is below another, so what stays out is in one of them at most.
    let mut still_out: HashMap<ItemId, Vec<ItemId>> = HashMap::new();
    for id in &chosen.excluded {
        if let Some(folder) = climb.within(id, &returning)? {
            still_out.entry(folder).or_default().push(id.clone());
        }
    }
    for (id, out) in &mut changes.returns {
        *out = still_out.remove(id).unwrap_or_default();
    }
    Ok(changes)
}

/// The bytes that come to this computer by `changes`, without what is still here of them.
fn coming(figures: &Figures, changes: &Changes) -> u64 {
    let bytes = |id: &ItemId| {
        let contents = figures.outline.contents(id);
        contents.map_or(0, |contents| contents.bytes)
    };
    let of_one = |(folder, still_out): &(ItemId, Vec<ItemId>)| {
        let out: u64 = still_out.iter().map(bytes).sum();
        bytes(folder).saturating_sub(out)
    };
    changes.returns.iter().map(of_one).sum()
}

/// The path of `item`, which is synced, in the sync folder; `None` when what is above it is not.
fn base_path(
    reader: &Reader,
    root: &SyncRoot,
    item: &BaseItem,
) -> Result<Option<PathBuf>, StateError> {
    let mut names = vec![item.name.clone()];
    let mut above = item.parent.clone();
    for _ in 0..HIGH {
        if above == root.remote_folder {
            return Ok(Some(names.iter().rev().collect()));
        }
        let Some(parent) = reader.base_item(root.key, &above)? else {
            return Ok(None);
        };
        names.push(parent.name);
        above = parent.parent;
    }
    Ok(None)
}

/// Those of `folders` that are synced under `root`, in their order, each with its place.
fn synced_folders(
    reader: &Reader,
    root: &SyncRoot,
    folders: Vec<ItemId>,
) -> Result<Vec<Left>, StateError> {
    let mut here = Vec::new();
    for id in folders {
        if let Some(item) = reader.base_item(root.key, &id)?
            && item.kind == BaseKind::Folder
            && let Some(path) = base_path(reader, root, &item)?
        {
            here.push(Left { id, path });
        }
    }
    Ok(here)
}

/// Goes through what is synced below `folder`, which is at `path`, but not below one of `without`, and
/// gives `found` each file with its path. Ends early when `cancel` says so.
fn walk(
    reader: &Reader,
    root: &SyncRoot,
    (folder, path): (ItemId, PathBuf),
    without: &HashSet<ItemId>,
    cancel: &Cancel,
    found: &mut impl FnMut(PathBuf, &BaseItem) -> Result<(), StateError>,
) -> Result<(), StateError> {
    // The base is a tree; were it not, this ends all the same.
    let mut seen = HashSet::from([folder.clone()]);
    let mut open = vec![(folder, path)];
    while let Some((folder, path)) = open.pop() {
        if cancel.is_cancelled() {
            return Ok(());
        }
        for item in reader.base_children(root.key, &folder)? {
            if cancel.is_cancelled() {
                return Ok(());
            }
            let path = path.join(&item.name);
            match item.kind {
                BaseKind::File => found(path, &item)?,
                BaseKind::Folder if without.contains(&item.id) => {}
                BaseKind::Folder => {
                    if seen.insert(item.id.clone()) {
                        open.push((item.id, path));
                    }
                }
            }
        }
    }
    Ok(())
}

/// What `changes` means for what is synced under `root`, as far as it was looked through before `cancel`.
fn here(
    reader: &Reader,
    root: SyncRoot,
    tree: &Tree<'_>,
    changes: Changes,
    cancel: &Cancel,
) -> Result<Here, StateError> {
    let mut here = Here::default();
    let nothing = HashSet::new();
    for Left { id, path } in synced_folders(reader, &root, changes.leaves)? {
        let mut going = Going {
            path: path.clone(),
            ..Going::default()
        };
        let mut found = |path: PathBuf, item: &BaseItem| -> Result<(), StateError> {
            let now = tree.item(&item.id)?;
            going.add(path, SyncedFile::new(item, now.as_ref()));
            Ok(())
        };
        walk(reader, &root, (id, path), &nothing, cancel, &mut found)?;
        here.going.push(going);
    }
    for (id, still_out) in changes.returns {
        let still_out: HashSet<ItemId> = still_out.into_iter().collect();
        // Nothing goes of one that comes back; only its bytes count.
        let mut found = |_: PathBuf, item: &BaseItem| -> Result<(), StateError> {
            if item.online.is_some() {
                return Ok(());
            }
            let bytes = item.size.unwrap_or(item.local.size);
            here.bytes_back = here.bytes_back.saturating_add(bytes);
            Ok(())
        };
        let begin = (id, PathBuf::new());
        walk(reader, &root, begin, &still_out, cancel, &mut found)?;
    }
    here.root = Some(root);
    Ok(here)
}

/// Whether the drive has another version of the file than the one that was synced as `base`: by the same
/// signs, in the same order, as the sync engine's planner.
fn is_newer(base: &BaseItem, now: &RemoteItem) -> bool {
    if let (Some(then), Some(now)) = (base.size, now.size)
        && then != now
    {
        return true;
    }
    for (then, now) in [
        (&base.hash, &now.hash),
        (&base.ctag, &now.ctag),
        (&base.etag, &now.etag),
    ] {
        if let (Some(then), Some(now)) = (then, now) {
            return then != now;
        }
    }
    true
}

/// Whether the drive serves the file otherwise than it describes it: the sync engine then never takes an
/// edit in a folder that leaves for a newer version of it.
fn is_served_otherwise(item: &BaseItem) -> bool {
    // Of one that is online only nothing was served, and what stands for it here has a size of its own.
    if item.altered || item.online.is_some() {
        return false;
    }
    match (&item.hash, &item.local_hash) {
        (Some(there), Some(here)) => there != here,
        _ => item.size.is_some_and(|size| size != item.local.size),
    }
}

/// What is wrong with a name, if this computer cannot hold it.
fn name_trouble(name: &str) -> Option<NameTrouble> {
    Name::from_remote(name).err().map(|problem| match problem {
        NameProblem::Slash => NameTrouble::Slash,
        NameProblem::TooLong => NameTrouble::TooLong,
        _ => NameTrouble::Other,
    })
}

/// What `item` is told as, if it cannot be chosen, or not come down. `above` is the length of the path
/// of the folder it is in.
fn other(item: &RemoteItem, above: usize, is_twin: bool, on_onedrive: bool) -> Option<RemoteOther> {
    let name = item.name.as_deref().unwrap_or_default();
    let trouble = name_trouble(name);
    let kind = match item.kind? {
        ItemKind::Package => OtherKind::Notebook,
        // OneDrive's are the shared folders somebody added to their drive.
        ItemKind::Shortcut if on_onedrive => OtherKind::SharedFolder,
        ItemKind::Shortcut => OtherKind::Shortcut,
        ItemKind::Unusable(UnusableReason::Hidden) => OtherKind::HiddenContents,
        ItemKind::Unusable(UnusableReason::OtherDrive) => OtherKind::SharedFolder,
        ItemKind::Unusable(UnusableReason::Name) => OtherKind::Name,
        // A file that is not for download is among the files that do not sync, as other files are.
        ItemKind::Unusable(UnusableReason::NotOffered | UnusableReason::Outside) => return None,
        ItemKind::Unusable(_) | ItemKind::Unknown => OtherKind::Unknown,
        ItemKind::Folder if trouble.is_some() => OtherKind::Name,
        ItemKind::Folder if is_twin => OtherKind::SameName,
        ItemKind::Folder if above + 1 + name.len() > PATH_MAX => OtherKind::TooDeep,
        _ => return None,
    };
    Some(RemoteOther {
        id: item.id.as_str().to_owned(),
        name: name.to_owned(),
        kind,
        name_problem: (kind == OtherKind::Name).then(|| trouble.unwrap_or(NameTrouble::Other)),
    })
}

impl AccountTree {
    /// The choice that leaves `excluded` out, but nothing at or below one of `include`; one that is
    /// `missing` on the drive is refused or passed over.
    pub(crate) async fn chosen(
        &self,
        drive: DriveId,
        excluded: Vec<ItemId>,
        include: Vec<ItemId>,
        missing: Missing,
    ) -> Result<Chosen, TreeError> {
        self.read(drive, move |tree| {
            chosen(tree, &excluded, &include, missing)
        })
        .await
    }

    /// What `chosen` changes, and how many bytes come with it: `None` until the drive was listed whole.
    pub(crate) async fn changes(
        &self,
        drive: DriveId,
        chosen: Chosen,
    ) -> Result<(Changes, Option<u64>), TreeError> {
        let changes = self
            .read(drive.clone(), move |tree| {
                changes(&mut Climb::new(tree), &chosen)
            })
            .await?;
        let figures = self.outline(drive).await?;
        let bytes = figures.map(|figures| coming(&figures, &changes));
        Ok((changes, bytes))
    }

    /// The bytes of the drive that `excluded`, of which none is below another, leaves to sync; `None`
    /// until the drive was listed whole.
    pub(crate) async fn kept_bytes(
        &self,
        drive: DriveId,
        excluded: &[ItemId],
    ) -> Result<Option<u64>, TreeError> {
        let Some(Figures { outline, .. }) = self.outline(drive).await? else {
            return Ok(None);
        };
        let out: u64 = excluded
            .iter()
            .filter_map(|id| outline.contents(id))
            .map(|contents| contents.bytes)
            .sum();
        Ok(Some(outline.summary().bytes.saturating_sub(out)))
    }

    /// What `changes` means for what is on this computer, read with a connection of its own. Once `cancel` says that nobody waits for it any
    /// more it ends early, and what it gives then is not whole.
    pub(crate) async fn here(
        &self,
        drive: DriveId,
        changes: Changes,
        cancel: Cancel,
    ) -> Result<Here, TreeError> {
        self.read_long(drive, move |reader, key, tree| {
            match reader.sync_roots(key)?.pop() {
                Some(root) => here(reader, root, tree, changes, &cancel),
                None => Ok(Here::default()),
            }
        })
        .await
    }

    /// The folders left out that are still on this computer, by their paths.
    pub(crate) async fn leaving(&self, drive: DriveId) -> Result<Vec<Left>, TreeError> {
        self.read_synced(drive, |reader, key, tree| {
            let Some(root) = reader.sync_roots(key)?.pop() else {
                return Ok(Vec::new());
            };
            let mut here = synced_folders(reader, &root, tree.exclusions()?)?;
            here.sort_unstable_by(|one, other| one.path.cmp(&other.path));
            Ok(here)
        })
        .await
    }

    /// Those of `folders` that are on this computer as synced ones.
    pub(crate) async fn synced_among(
        &self,
        drive: DriveId,
        folders: Vec<ItemId>,
    ) -> Result<HashSet<ItemId>, TreeError> {
        self.read_synced(drive, move |reader, key, _| {
            let Some(root) = reader.sync_roots(key)?.pop() else {
                return Ok(HashSet::new());
            };
            let mut here = HashSet::new();
            for id in folders {
                if reader.base_item(root.key, &id)?.is_some() {
                    here.insert(id);
                }
            }
            Ok(here)
        })
        .await
    }

    /// Every folder that one of the folders left out is somewhere below.
    pub(crate) async fn above_excluded(
        &self,
        drive: DriveId,
    ) -> Result<HashSet<ItemId>, TreeError> {
        self.read(drive, |tree| {
            let mut above = HashSet::new();
            for id in tree.exclusions()? {
                let mut item = tree.item(&id)?;
                // What is gone is below nothing any more.
                if item
                    .as_ref()
                    .is_none_or(|item| item.state != ItemState::Present)
                {
                    continue;
                }
                while let Some(parent) = item.and_then(|item| item.parent) {
                    // What is above that one is known.
                    if !above.insert(parent.clone()) {
                        break;
                    }
                    item = tree.item(&parent)?;
                }
            }
            Ok(above)
        })
        .await
    }

    /// What `folder` (the top one when `None`) holds that cannot be chosen or cannot come down, by name;
    /// `None` when the drive has no top folder yet. `root` is the length of the sync folder's path.
    pub(crate) async fn others(
        &self,
        drive: DriveId,
        folder: Option<ItemId>,
        root: usize,
        on_onedrive: bool,
    ) -> Result<Option<Vec<RemoteOther>>, TreeError> {
        self.read(drive, move |tree| {
            let folder = match folder {
                Some(folder) => {
                    let item = tree.item(&folder)?;
                    let is_folder = item.is_some_and(|item| {
                        item.state == ItemState::Present
                            && matches!(item.kind, Some(ItemKind::Folder | ItemKind::Root))
                    });
                    if !is_folder {
                        return Err(StateError::NotAFolder(folder));
                    }
                    folder
                }
                None => match tree.root()? {
                    Some(root) => root.id,
                    None => return Ok(None),
                },
            };
            let path = tree.path_of(&folder)?.unwrap_or_default();
            let above = root + path.iter().map(|name| name.len() + 1).sum::<usize>();
            let children = tree.children(&folder)?;
            let mut names: HashMap<&str, u32> = HashMap::new();
            for name in children.iter().filter_map(|child| child.name.as_deref()) {
                *names.entry(name).or_default() += 1;
            }
            let is_twin = |child: &RemoteItem| {
                let name = child.name.as_deref();
                name.is_some_and(|name| names.get(name).is_some_and(|count| *count > 1))
            };
            let mut others: Vec<RemoteOther> = children
                .iter()
                .filter_map(|child| other(child, above, is_twin(child), on_onedrive))
                .collect();
            others
                .sort_unstable_by(|one, other| (&one.name, &one.id).cmp(&(&other.name, &other.id)));
            Ok(Some(others))
        })
        .await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_state::Store;
    use proptest::prelude::*;

    use super::*;

    fn item(name: Option<&str>, kind: ItemKind) -> RemoteItem {
        RemoteItem {
            id: ItemId::new("A!1").unwrap(),
            parent: None,
            also_in: Vec::new(),
            name: name.map(str::to_owned),
            kind: Some(kind),
            size: None,
            hash: None,
            etag: None,
            ctag: None,
            modified_ms: None,
            state: ItemState::Present,
            held: false,
        }
    }

    fn told(item: &RemoteItem, is_twin: bool, on_onedrive: bool) -> Option<OtherKind> {
        other(item, 20, is_twin, on_onedrive).map(|other| other.kind)
    }

    #[test]
    fn what_cannot_be_chosen_says_what_it_is() {
        let unusable = |reason| item(Some("x"), ItemKind::Unusable(reason));
        for (item, expected) in [
            (item(Some("Notes"), ItemKind::Package), OtherKind::Notebook),
            (unusable(UnusableReason::Hidden), OtherKind::HiddenContents),
            (
                unusable(UnusableReason::OtherDrive),
                OtherKind::SharedFolder,
            ),
            (unusable(UnusableReason::OwnParent), OtherKind::Unknown),
            (item(Some("x"), ItemKind::Unknown), OtherKind::Unknown),
        ] {
            assert_eq!(told(&item, false, true), Some(expected), "{item:?}");
        }
        let shortcut = item(Some("Team"), ItemKind::Shortcut);
        assert_eq!(told(&shortcut, false, true), Some(OtherKind::SharedFolder));
        assert_eq!(told(&shortcut, false, false), Some(OtherKind::Shortcut));
        // Files are told among those that do not sync.
        for kind in [
            ItemKind::File,
            ItemKind::Document,
            ItemKind::Unusable(UnusableReason::NotOffered),
        ] {
            assert_eq!(told(&item(Some("a/b"), kind), true, false), None);
        }
    }

    #[test]
    fn a_folder_that_cannot_come_down_says_why() {
        let folder = |name: &str| item(Some(name), ItemKind::Folder);
        assert_eq!(told(&folder("Work"), false, true), None);
        assert_eq!(told(&folder("Work"), true, true), Some(OtherKind::SameName));
        let long = "x".repeat(300);
        for (name, trouble) in [
            ("a/b", NameTrouble::Slash),
            (long.as_str(), NameTrouble::TooLong),
            ("..", NameTrouble::Other),
        ] {
            let other = other(&folder(name), 0, true, true).unwrap();
            assert_eq!(
                (other.kind, other.name_problem),
                (OtherKind::Name, Some(trouble))
            );
            assert_eq!(other.name, name);
        }
        let nameless = item(None, ItemKind::Unusable(UnusableReason::Name));
        let other_of = other(&nameless, 0, false, true).unwrap();
        assert_eq!(other_of.name, "");
        assert_eq!(other_of.name_problem, Some(NameTrouble::Other));
        // The last length that still fits.
        let of = |above| other(&folder("Work"), above, false, true).map(|other| other.kind);
        assert_eq!(of(PATH_MAX - 5), None);
        assert_eq!(of(PATH_MAX - 4), Some(OtherKind::TooDeep));
    }

    /// The first of the drive's folders is the top one; each other is in one before it.
    fn drive() -> impl Strategy<Value = Vec<usize>> {
        prop::collection::vec(any::<prop::sample::Index>(), 1..24).prop_map(|parents| {
            let parents = parents.iter().enumerate();
            parents.map(|(at, parent)| parent.index(at + 1)).collect()
        })
    }

    /// Whether folder `at` is one of `folders` or below one.
    fn is_in(parents: &[usize], folders: &[usize], mut at: usize) -> bool {
        loop {
            if folders.contains(&at) {
                return true;
            }
            if at == 0 {
                return false;
            }
            at = parents[at - 1];
        }
    }

    /// A database with these folders.
    fn store(folder: &Path, parents: &[usize]) -> (Store, asya_drive_state::DriveKey) {
        use asya_drive_state::{AccountKey, DeltaItem, DeltaPage, HashKind, RemoteEntry};
        let account = AccountKey::new(&"a".repeat(32)).unwrap();
        let mut store = Store::open(folder, &account, None).unwrap().store;
        let drive = DriveId::new("drive").unwrap();
        let key = store.add_drive(&drive, HashKind::QuickXor).unwrap();
        let entry = |at: usize, parent: Option<usize>| {
            DeltaItem::Present(RemoteEntry {
                id: id(at),
                parent: parent.map(id),
                also_in: Vec::new(),
                name: format!("f{at}"),
                kind: if at == 0 {
                    ItemKind::Root
                } else {
                    ItemKind::Folder
                },
                size: None,
                hash: None,
                etag: None,
                ctag: None,
                modified_ms: None,
            })
        };
        let mut items = vec![entry(0, None)];
        for (at, parent) in parents.iter().enumerate() {
            items.push(entry(at + 1, Some(*parent)));
        }
        let page = DeltaPage {
            items,
            link: final_link(),
        };
        let cursor = store.cursor(key).unwrap();
        store.apply_delta_page(key, &cursor, &page).unwrap();
        (store, key)
    }

    /// The end of a drive's changes.
    fn final_link() -> asya_drive_state::PageLink {
        use asya_drive_state::{DeltaLink, PageLink};
        PageLink::Final(DeltaLink::new("https://graph.example/delta").unwrap())
    }

    fn id(at: usize) -> ItemId {
        ItemId::new(&format!("A!{at}")).unwrap()
    }

    proptest! {
        /// Whatever is checked and unchecked: a folder is left out exactly when the choice says so, and
        /// what comes and goes is the difference to the one before.
        #[test]
        fn a_choice_means_the_same_however_it_is_said(
            parents in drive(),
            picks in prop::collection::vec((any::<prop::sample::Index>(), 0..3_u8), 0..12),
        ) {
            let dir = tempfile::tempdir().unwrap();
            let (mut store, key) = store(dir.path(), &parents);
            let of = |which: u8| -> Vec<usize> {
                let picks = picks.iter().filter(|(_, kind)| *kind == which);
                // Never the top folder.
                picks.map(|(at, _)| at.index(parents.len()) + 1).collect()
            };
            let ids = |folders: &[usize]| -> Vec<ItemId> { folders.iter().copied().map(id).collect() };
            let (before, excluded, include) = (of(0), of(1), of(2));
            store.set_exclusions(key, &ids(&before)).unwrap();
            let tree = store.tree(key);
            let choice = chosen(&tree, &ids(&excluded), &ids(&include), Missing::Refused).unwrap();
            let change = changes(&mut Climb::new(&tree), &choice).unwrap();
            prop_assert_eq!(change.paths.len(), choice.excluded.len());

            let all = 0..=parents.len();
            let now: Vec<usize> = all.clone().filter(|at| choice.excluded.contains(&id(*at))).collect();
            let wanted: Vec<usize> = excluded
                .iter()
                .copied()
                .filter(|at| !is_in(&parents, &include, *at))
                .collect();
            let leaves: Vec<usize> = all.clone().filter(|at| change.leaves.contains(&id(*at))).collect();
            for at in all {
                let is_out = is_in(&parents, &now, at);
                prop_assert_eq!(is_out, is_in(&parents, &wanted, at), "{}", at);
                let was_out = is_in(&parents, &before, at);
                // Below a folder that goes, some may have been out before.
                prop_assert!(!is_out || was_out || is_in(&parents, &leaves, at), "{}", at);
                let returns = change.returns.iter().any(|(folder, still_out)| {
                    let still: Vec<usize> = (0..=parents.len())
                        .filter(|at| still_out.contains(&id(*at)))
                        .collect();
                    let folder: Vec<usize> =
                        (0..=parents.len()).filter(|at| id(*at) == *folder).collect();
                    is_in(&parents, &folder, at) && !is_in(&parents, &still, at)
                });
                prop_assert_eq!(returns, was_out && !is_out, "{}", at);
            }
            for one in &now {
                let others: Vec<usize> = now.iter().copied().filter(|at| at != one).collect();
                prop_assert!(!is_in(&parents, &others, *one));
            }
        }
    }

    #[test]
    fn a_folder_the_drive_does_not_have_is_refused_or_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        // 1, with 2 in it, and 3.
        let (mut store, key) = store(dir.path(), &[0, 1, 0]);
        store.set_exclusions(key, &[id(2)]).unwrap();
        let tree = store.tree(key);
        let gone = [id(2), id(9)];
        for (excluded, include) in [(&gone[..], &[][..]), (&[][..], &gone[..])] {
            let refused = chosen(&tree, excluded, include, Missing::Refused);
            assert!(matches!(refused, Err(StateError::NotAFolder(folder)) if folder == id(9)));
        }
        // Nobody knows what became of it: it is not left out of the choice without a word.
        for (excluded, include) in [(&gone[..], &[][..]), (&[][..], &gone[..])] {
            let later = chosen(&tree, excluded, include, Missing::PassedOver);
            assert!(matches!(later, Err(StateError::NotSettled)), "{later:?}");
        }
        let later = chosen(&tree, &gone, &[], Missing::PassedOver);
        let reply = TreeError::from(later.unwrap_err()).reply();
        assert!(
            matches!(reply, asya_drive_ipc::DaemonError::Busy(_)),
            "{reply:?}"
        );
        // The drive said that it is deleted.
        let page = asya_drive_state::DeltaPage {
            items: vec![asya_drive_state::DeltaItem::Deleted(
                asya_drive_state::Tombstone {
                    id: id(3),
                    parent: None,
                    name: None,
                    kind: Some(ItemKind::Folder),
                },
            )],
            link: final_link(),
        };
        let cursor = store.cursor(key).unwrap();
        store.apply_delta_page(key, &cursor, &page).unwrap();
        let tree = store.tree(key);
        let choice = chosen(&tree, &[id(2), id(3)], &[], Missing::PassedOver).unwrap();
        assert_eq!(choice.excluded, [id(2)]);
        assert_eq!(choice.before, HashSet::from([id(2)]));
        // The top folder cannot be left out; checking it checks everything.
        let refused = chosen(&tree, &[id(0)], &[], Missing::Refused);
        assert!(matches!(refused, Err(StateError::NotAFolder(_))));
        let choice = chosen(&tree, &[id(2)], &[id(0)], Missing::Refused).unwrap();
        assert_eq!(choice.excluded, [] as [asya_drive_state::ItemId; 0]);
    }

    /// As many folders come back as stay out, one in each: the work grows with their number, not with its
    /// square.
    #[test]
    fn many_folders_are_climbed_from_a_few_times_each() {
        const MANY: usize = 1000;
        let dir = tempfile::tempdir().unwrap();
        let above = std::iter::repeat_n(0, MANY).chain(1..=MANY);
        let (mut store, key) = store(dir.path(), &above.collect::<Vec<_>>());
        let ids = |folders: std::ops::RangeInclusive<usize>| folders.map(id).collect::<Vec<_>>();
        store.set_exclusions(key, &ids(1..=MANY)).unwrap();
        let tree = store.tree(key);
        let inside = ids(MANY + 1..=2 * MANY);
        let choice = chosen(&tree, &inside, &[], Missing::Refused).unwrap();
        let mut climb = Climb::new(&tree);
        let change = changes(&mut climb, &choice).unwrap();
        assert_eq!(change.leaves, [] as [asya_drive_state::ItemId; 0]);
        assert_eq!(change.returns.len(), MANY);
        for (folder, still_out) in &change.returns {
            let at: usize = folder.as_str()[2..].parse().unwrap();
            assert_eq!(*still_out, [id(at + MANY)]);
        }
        assert!(climb.steps < 40 * MANY, "{}", climb.steps);
    }

    fn base(at: usize, parent: usize, kind: BaseKind) -> BaseItem {
        BaseItem {
            id: id(at),
            parent: id(parent),
            name: format!("f{at}"),
            kind,
            size: Some(5),
            hash: Some("h1".to_owned()),
            etag: Some("e1".to_owned()),
            ctag: Some("c1".to_owned()),
            modified_ms: None,
            local: LocalState {
                identity: LocalIdentity {
                    fs_id: 1,
                    inode: u64::try_from(at).unwrap(),
                    birth: None,
                },
                size: 5,
                mtime: asya_drive_state::Timestamp { sec: 1, nsec: 0 },
            },
            local_hash: None,
            online: None,
            altered: false,
            interim: None,
            removing: None,
        }
    }

    /// 1 has the folders 10 to 15, each with three files; 2 and 3 have one file each.
    #[test]
    fn what_a_choice_means_here_is_read_beside_the_writer() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, key) = store(dir.path(), &[0]);
        let local = base(0, 1, BaseKind::Folder).local.identity;
        let mark = asya_drive_state::RootMark {
            id: [1; 16],
            disk: None,
            round: 0,
        };
        let root = store
            .add_sync_root(
                key,
                &id(0),
                Path::new(&crate::testing::place("/home/ada/OneDrive")),
                local,
                &mark,
            )
            .unwrap();
        let reader = store.reader().unwrap();
        // Of an online-only file no bytes are here.
        let online = BaseItem {
            online: Some("hash:h1".to_owned()),
            ..base(21, 2, BaseKind::File)
        };
        let mut folders = vec![(1, 0), (2, 0), (3, 0)];
        folders.extend((10..16).map(|folder| (folder, 1)));
        let mut files = vec![(20, 2), (30, 3)];
        files.extend((10..16).flat_map(|folder| (1..=3).map(move |n| (folder * 10 + n, folder))));
        for (items, kind) in [(folders, BaseKind::Folder), (files, BaseKind::File)] {
            for (item, parent) in items {
                store.record_base(root, &base(item, parent, kind)).unwrap();
            }
        }
        store.record_base(root, &online).unwrap();
        let bound = reader.sync_roots(key).unwrap().remove(0);
        let look = |changes: Changes, cancel: &Cancel| {
            here(&reader, bound.clone(), &reader.tree(key), changes, cancel).unwrap()
        };
        let changes = Changes {
            // 99 is not here.
            leaves: vec![id(3), id(99), id(12)],
            returns: vec![(id(1), vec![id(12), id(13)]), (id(2), Vec::new())],
            paths: Vec::new(),
        };
        let found = look(changes.clone(), &Cancel::new());
        assert_eq!(found.root.as_ref(), Some(&bound));
        let going: Vec<_> = found
            .going
            .iter()
            .map(|going| (going.path.as_path(), going.files.len(), going.bytes))
            .collect();
        assert_eq!(
            going,
            [(Path::new("f3"), 1, 5), (Path::new("f1/f12"), 3, 15)]
        );
        assert!(
            found.going[1]
                .by_path
                .contains_key(Path::new("f1/f12/f121"))
        );
        // Four of the six folders in 1, and the file in 2.
        assert_eq!(found.bytes_back, (4 * 3 + 1) * 5);
        // Nobody waits for it any more: it reads no further.
        let cancel = Cancel::new();
        cancel.cancel();
        let cut_short = look(changes, &cancel);
        assert_eq!((cut_short.going.len(), cut_short.bytes_back), (2, 0));
        assert!(cut_short.going.iter().all(|going| going.files.is_empty()));
        // One that was taken out of the base is not here any more.
        assert!(store.forget_base(root, &id(3)).unwrap());
        let left = synced_folders(&reader, &bound, vec![id(3), id(2)]).unwrap();
        let left: Vec<_> = left.into_iter().map(|left| (left.id, left.path)).collect();
        assert_eq!(left, [(id(2), "f2".into())]);
    }

    #[test]
    fn only_what_the_drive_has_as_it_is_here_goes() {
        let base = base(1, 0, BaseKind::File);
        let there = RemoteItem {
            size: Some(5),
            hash: Some("h1".to_owned()),
            etag: Some("e1".to_owned()),
            ctag: Some("c1".to_owned()),
            ..item(Some("f1"), ItemKind::File)
        };
        let of = |base: &BaseItem, now: Option<&RemoteItem>| {
            let file = SyncedFile::new(base, now);
            (file.goes, file.takes_edits)
        };
        assert_eq!(of(&base, Some(&there)), (true, true));
        // Another name or place is no other version.
        let moved = RemoteItem {
            etag: Some("e2".to_owned()),
            name: Some("other".to_owned()),
            ..there.clone()
        };
        assert_eq!(of(&base, Some(&moved)), (true, true));
        for newer in [
            RemoteItem {
                hash: Some("h2".to_owned()),
                ..there.clone()
            },
            RemoteItem {
                size: Some(6),
                ..there.clone()
            },
        ] {
            assert_eq!(of(&base, Some(&newer)), (false, false), "{newer:?}");
        }
        // Nothing to compare with.
        let unknown = RemoteItem {
            hash: None,
            ..there.clone()
        };
        assert_eq!(of(&base, Some(&unknown)), (false, true));
        // Served otherwise than described: what is here is not what the drive says it has.
        let otherwise = BaseItem {
            local_hash: Some("h3".to_owned()),
            ..base.clone()
        };
        assert_eq!(of(&otherwise, Some(&there)), (false, false));
        // Online only, what stands for it here is empty, and goes with its folder.
        let mut online = BaseItem {
            local_hash: None,
            online: Some("hash:h1".to_owned()),
            ..base.clone()
        };
        online.local.size = 0;
        assert_eq!(of(&online, Some(&there)), (true, true));
        // Whatever the drive has by now, and says of it.
        let newer = RemoteItem {
            hash: Some("h2".to_owned()),
            ..there.clone()
        };
        assert_eq!(of(&online, Some(&newer)), (true, false));
        assert_eq!(of(&online, Some(&unknown)), (true, true));
        // Deleted there, it goes here as well.
        let deleted = RemoteItem {
            state: ItemState::Deleted,
            hash: None,
            ..there
        };
        assert_eq!(of(&base, Some(&deleted)), (true, true));
        // The page of a document goes, and takes no edit.
        let page = item(Some("f1"), ItemKind::Document);
        assert_eq!(of(&base, Some(&page)), (true, false));
    }

    #[test]
    fn a_file_is_known_where_it_was_and_where_it_went() {
        let state = |inode| LocalState {
            identity: LocalIdentity {
                fs_id: 1,
                inode,
                birth: None,
            },
            size: 5,
            mtime: asya_drive_state::Timestamp { sec: 1, nsec: 0 },
        };
        let file = SyncedFile {
            local: state(7),
            goes: true,
            takes_edits: true,
            hash: Some("h1".to_owned()),
        };
        let mut going = Going::default();
        going.add("Work/a".into(), file.clone());
        assert_eq!(going.bytes, 5);
        // Saved anew it is another file at the same place.
        assert_eq!(
            going.file(Path::new("Work/a"), &state(8).identity),
            Some(&file)
        );
        assert_eq!(
            going.file(Path::new("Work/b"), &state(7).identity),
            Some(&file)
        );
        assert_eq!(going.file(Path::new("Work/b"), &state(8).identity), None);
    }
}
