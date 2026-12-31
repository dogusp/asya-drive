//! The drive's side and the base, read from the state database for the planner.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use asya_drive_state::{
    Error, Fate, ItemId, ItemKind, ItemState, ResyncKind, SettledTree, Side, Store, SyncRoot,
    UnusableReason,
};
use asya_drive_sync::{
    Base, BaseItem, Binding, Existence, Kind, Lately, NameRules, RemoteId, RemoteItem, RemoteKind,
    RemoteRef, RemoteTree, Step,
};

use crate::{
    absence::Absences,
    convert,
    given::{self, Given},
    issues::{Group, NameReason},
};

/// How many rows are read at a time.
const PAGE: usize = 1000;

/// Something of the drive that the user is told about whatever the plan is.
#[derive(Debug)]
pub(crate) struct Odd {
    pub(crate) id: String,
    pub(crate) path: PathBuf,
    pub(crate) group: Group,
    pub(crate) detail: Option<String>,
}

/// Both of them, from one state of the database.
#[derive(Debug)]
pub(crate) struct There {
    pub(crate) base: Base,
    pub(crate) tree: RemoteTree,
    /// The remote folder's id now.
    pub(crate) root: ItemId,
    pub(crate) resync: Option<ResyncKind>,
    pub(crate) odd: Vec<Odd>,
    /// The folders the user chose not to sync.
    pub(crate) excluded: Vec<ItemId>,
    /// Those that were and are chosen again, each with the tree's revision of that, until what was
    /// missing in them is seen to (`Worker::spare_left_out`).
    pub(crate) returned: Vec<(ItemId, u64)>,
    /// The folder and the name of each of the drive's folders.
    pub(crate) folders: Folders,
    /// The files that are called otherwise here than on the drive, whose names [`tree`](Self::tree) has as they are here.
    pub(crate) given: Given,
    /// Whether that is not what the database has. It has to be written down before anything is done with it.
    pub(crate) is_given_anew: bool,
    /// Where several items of a folder can have one name: each that shares its own, with how many do.
    twins: HashMap<RemoteId, Twins>,
    /// The files the drive lists without a hash, each with its folder.
    hashless: Vec<(RemoteId, RemoteId)>,
}

/// The folder and the name of each of the drive's folders but the top one.
type Folders = HashMap<RemoteId, (Option<RemoteId>, String)>;

/// Those of one name in one folder.
#[derive(Debug, Default, Clone, Copy)]
struct Twins {
    documents: usize,
    others: usize,
}

impl Twins {
    fn count(self) -> usize {
        self.documents + self.others
    }
}

impl There {
    /// Whether the drive has the folder `id` in one the user chose not to sync, or as one.
    pub(crate) fn is_left_out(&self, id: &RemoteId) -> bool {
        let mut at = id;
        // Were the folders a loop, this ends all the same.
        for _ in 0..=self.folders.len() {
            if self.excluded.iter().any(|out| out.as_str() == at.as_str()) {
                return true;
            }
            match self.folders.get(at) {
                Some((Some(above), _)) => at = above,
                _ => return false,
            }
        }
        false
    }

    /// The files that are to leave this computer with their folder and have no hash there yet.
    pub(crate) fn lacking_hashes(&self) -> impl Iterator<Item = &RemoteId> {
        self.hashless
            .iter()
            .filter(|(id, folder)| self.is_left_out(folder) && self.based(id).is_some())
            .map(|(id, _)| id)
    }

    /// The files whose folder is `folder`, and folders in it, as they are here and there now.
    fn within<'a>(&'a self, folder: &'a RemoteId) -> impl Iterator<Item = &'a RemoteItem> {
        self.tree.items().iter().filter(move |item| {
            item.parent.as_ref() == Some(folder)
                && !matches!(item.existence, Existence::Deleted | Existence::NotFound)
        })
    }

    /// What the drive is to call `item` in `folder` when it is to be called `name` here. A number of ours never goes there,
    /// also not in a conflict name, unless something has that other name already.
    pub(crate) fn name_to_send(&self, item: &RemoteItem, name: &str, folder: &RemoteId) -> String {
        let own = self.given.name_there(&item.id, name);
        let Some(conflict) = self.given.conflict_name_there(&item.id, name) else {
            return own.to_owned();
        };
        let is_taken = self
            .within(folder)
            .any(|one| self.given.name_there(&one.id, &one.name) == conflict);
        if is_taken { own.to_owned() } else { conflict }
    }

    /// What the file is called here that has `name` in `folder` on the drive, when that is another name.
    pub(crate) fn numbered(&self, folder: &RemoteId, name: &str) -> Option<&str> {
        self.within(folder)
            .find_map(|item| self.given.here_of(item, name))
    }

    /// The item of the base with this id.
    pub(crate) fn based(&self, id: &RemoteId) -> Option<&BaseItem> {
        let items = self.base.items();
        let found = items.binary_search_by(|item| item.id.cmp(id));
        found.ok().map(|found| &items[found])
    }

    /// The folder that leaves this computer when the base loses what `step` takes from it, because the
    /// user no longer syncs it, or somebody moved it into such a folder on the drive: the outermost.
    pub(crate) fn leaves_with(&self, step: &Step) -> Option<&BaseItem> {
        let ids = step.base.forget.iter().chain(&step.base.remove);
        ids.filter_map(|id| self.based(id)).find(|item| {
            item.kind == Kind::Folder
                && self.is_left_out(&item.id)
                && !self.is_left_out(&item.parent)
        })
    }

    /// What is wrong with the name of `item`, which the planner says is another's too (`is_shared`), or
    /// none that is possible here.
    pub(crate) fn name_reason(&self, item: RemoteRef, is_shared: bool) -> Option<NameReason> {
        let item = self.tree.get(item);
        if is_shared {
            return self.twins.get(&item.id).map(|twins| NameReason::SameName {
                count: twins.count(),
                with_document: twins.documents > 0 && twins.others > 0,
            });
        }
        // Of a document its own name may be the matter, which the page's has with a suffix.
        let own = item.name.rsplit_once('.').filter(|_| item.link);
        NameReason::of(&item.name).or_else(|| NameReason::of(own?.0))
    }
}

/// Why there is nothing to plan with.
#[derive(Debug)]
pub(crate) enum NotNow {
    /// The change feed has to go on first.
    Feed,
    /// The drive with this name says of no folder that it is the top one.
    NoTop(&'static str),
    Database(String),
}

impl From<Error> for NotNow {
    fn from(error: Error) -> Self {
        match error {
            Error::NotSettled | Error::Enumerating => Self::Feed,
            other => Self::Database(other.to_string()),
        }
    }
}

/// How far back the safety limits count, in seconds (`asya_drive_sync::Lately`).
const LATELY: i64 = 24 * 60 * 60;

/// What the drive is like, as far as it matters here.
#[derive(Clone, Copy)]
pub(crate) struct Ways<'a> {
    /// What the user knows it as.
    pub(crate) service: &'static str,
    /// Its rules for names.
    pub(crate) rules: &'a dyn NameRules,
    /// [`Drive::hides_lost_access`](crate::Drive::hides_lost_access).
    pub(crate) hides_lost_access: bool,
    /// What a [library](crate::Drive::is_library) answered of what is gone; `None` for any other drive.
    pub(crate) absences: Option<&'a Absences>,
}

/// Reads them, `now`, from a drive with these `ways`. `asked` is what the drive said of items its tree
/// has never had.
#[allow(clippy::too_many_lines, reason = "all of it is read from one state")]
pub(crate) fn read(
    store: &Store,
    root: &SyncRoot,
    ways: Ways<'_>,
    asked: &HashMap<String, Existence>,
    now: i64,
) -> Result<There, NotNow> {
    let Ways {
        service,
        rules,
        hides_lost_access,
        absences,
    } = ways;
    let mut missing_root = false;
    let there = store.tree(root.drive).settled(|tree| {
        let status = tree.settled_status();
        // A root is always the drive's top folder, so its id is all that can have changed: the drive
        // says which folder that is now. Once a folder below the top can be bound this has to refuse
        // instead: with the top in the place of a folder that is gone, everything here would be
        // compared with the whole drive (ROADMAP, "Before a folder of the drive can be a root").
        let bound = tree.item(&root.remote_folder)?;
        let top = match bound {
            Some(item)
                if item.state == ItemState::Present && item.kind == Some(ItemKind::Folder) =>
            {
                Some(item)
            }
            _ => tree.root()?,
        };
        let Some(top) = top else {
            missing_root = true;
            return Err(Error::NotSettled);
        };
        let excluded = tree.exclusions()?;
        let returned = tree.returned()?;
        let mut items = remote_items(tree, &top.id, &excluded, hides_lost_access)?;
        // Also what is in a folder that neither side knows any more.
        let base = store.base_items(root.key)?;
        let base: Vec<BaseItem> = base.iter().map(convert::base_item).collect();
        if let Some(absences) = absences {
            only_proven(tree, &mut items.0, &base, absences, now)?;
        }
        let deleted = |side| {
            let files = store.recent_deletions(root.key, side, now.saturating_sub(LATELY));
            files.map(|files| usize::try_from(files).unwrap_or(usize::MAX))
        };
        let lately = Lately {
            local: deleted(Side::Local)?,
            remote: deleted(Side::Remote)?,
        };
        let given = store.given_names(root.key)?;
        let mut is_kept = HashSet::new();
        for name in &given {
            // It may come out of the trash again, and the file here with it.
            if tree.is_own_trash(&name.id)? {
                is_kept.insert(convert::remote_id(&name.id));
            }
        }
        let given = (Given::kept(given), is_kept);
        Ok((
            status,
            (top.id, excluded, returned),
            items,
            (base, given),
            lately,
        ))
    });
    if missing_root {
        return Err(NotNow::NoTop(service));
    }
    let (status, (top, excluded, returned), (items, special), (base, given), lately) = there?;
    let input = |error: asya_drive_sync::InputError| NotNow::Database(error.to_string());
    let base = Base::new(
        Binding {
            remote_root: convert::remote_id(&root.remote_folder),
            local_root: convert::identity(convert::root_record(root).identity),
        },
        base,
    )
    .map_err(input)?
    .deleted_lately(lately);
    let (before, is_kept) = given;
    let mut items = complete(items, &base, asked, &before);
    let given = if rules.names_repeat() {
        let top = convert::remote_id(&top);
        given::give(&mut items, &top, &base, &before, &is_kept, rules)
    } else {
        Given::default()
    };
    let is_given_anew = given != before;
    let folders: Folders = items
        .iter()
        .filter(|item| item.kind == RemoteKind::Folder)
        .map(|item| (item.id.clone(), (item.parent.clone(), item.name.clone())))
        .collect();
    let above = Above {
        top: convert::remote_id(&top),
        folders: &folders,
        excluded: excluded.iter().map(convert::remote_id).collect(),
    };
    let mut odd: Vec<Odd> = special
        .iter()
        .filter_map(|item| odd_one(item, &above, &base, service))
        .collect();
    odd.extend(served_otherwise(&base));
    // One that was not found once may be gone, and is no riddle yet.
    let is_pending = |id: &str| absences.is_some_and(|absences| absences.is_pending(id));
    odd.extend(left_out(&items, &base, asked, &is_pending, service));
    let twins = if rules.names_repeat() {
        count_twins(&items, rules)
    } else {
        HashMap::new()
    };
    let hashless = items
        .iter()
        .filter(|item| {
            item.kind == RemoteKind::File
                && item.hash.is_none()
                && item.existence == Existence::Present
                && !item.link
        })
        .filter_map(|item| Some((item.id.clone(), item.parent.clone()?)))
        .collect();
    let tree = RemoteTree::new(&convert::remote_id(&top), items, rules).map_err(input)?;
    Ok(There {
        base,
        tree,
        root: top,
        resync: status.resync,
        odd,
        excluded,
        returned,
        folders,
        given,
        is_given_anew,
        twins,
        hashless,
    })
}

/// The items that share their name with another one of their folder.
fn count_twins(items: &[RemoteItem], rules: &dyn NameRules) -> HashMap<RemoteId, Twins> {
    let mut all: HashMap<(&RemoteId, String), Twins> = HashMap::new();
    let mut named = Vec::new();
    for item in items {
        if item.existence != Existence::Present {
            continue;
        }
        if let Some(parent) = &item.parent {
            let key = (parent, rules.clash_key(&item.name));
            let twins = all.entry(key.clone()).or_default();
            if item.link {
                twins.documents += 1;
            } else {
                twins.others += 1;
            }
            named.push((&item.id, key));
        }
    }
    named
        .into_iter()
        .filter_map(|(id, key)| Some((id.clone(), *all.get(&key)?)))
        .filter(|(_, twins)| twins.count() > 1)
        .collect()
}

/// The items, and those of them the user may have to know something of.
type Items = (Vec<RemoteItem>, Vec<asya_drive_state::RemoteItem>);

/// The drive's items.
fn remote_items(
    tree: &SettledTree<'_>,
    top: &ItemId,
    excluded: &[ItemId],
    hides_lost_access: bool,
) -> Result<Items, Error> {
    // A document's page is worth nothing without the document, whatever became of that.
    let may_be_lost = |item: &asya_drive_state::RemoteItem| {
        hides_lost_access && !item.kind.is_some_and(ItemKind::is_page)
    };
    let excluded: HashSet<&ItemId> = excluded.iter().collect();
    let (mut items, mut special) = (Vec::new(), Vec::new());
    let mut after: Option<ItemId> = None;
    loop {
        let page = tree.items(after.as_ref(), PAGE)?;
        let is_last = page.len() < PAGE;
        after = page.last().map(|item| item.id.clone());
        for item in page {
            if item.id == *top || item.kind == Some(ItemKind::Root) {
                continue;
            }
            let existence = match (item.state, item.kind) {
                (ItemState::Present, Some(ItemKind::Unusable(_))) => {
                    special.push(item.clone());
                    Existence::Waiting
                }
                (ItemState::Present, kind) => {
                    if !matches!(kind, Some(ItemKind::Folder | ItemKind::File))
                        || !item.also_in.is_empty()
                    {
                        special.push(item.clone());
                    }
                    Existence::Present
                }
                // What is gone is asked for one by one.
                _ => match tree.fate(&item.id)? {
                    Fate::Gone(_) if may_be_lost(&item) && !tree.was_in_trash(&item.id)? => {
                        Existence::Lost
                    }
                    Fate::Gone(_) => Existence::Deleted,
                    Fate::Ask(_) => Existence::Unlisted,
                    Fate::Present(_) | Fate::Wait(_) | Fate::Unknown => Existence::Waiting,
                },
            };
            let is_excluded = excluded.contains(&item.id);
            items.push(convert::remote_item(&item, existence, is_excluded));
        }
        if is_last {
            return Ok((items, special));
        }
    }
}

/// Of what `base` has, only that is gone which the library said so of when it was asked for it: the rest is a question, or
/// stays because the account may not see it any more. What `base` does not have is no question either once the library said
/// that the account may not see it.
fn only_proven(
    tree: &SettledTree<'_>,
    items: &mut [RemoteItem],
    base: &[BaseItem],
    absences: &Absences,
    now: i64,
) -> Result<(), Error> {
    let synced: HashSet<&RemoteId> = base.iter().map(|item| &item.id).collect();
    for item in items {
        if !matches!(
            item.existence,
            Existence::Deleted | Existence::Unlisted | Existence::Waiting
        ) {
            continue;
        }
        let is_synced = synced.contains(&item.id);
        if !is_synced && item.existence != Existence::Unlisted {
            continue;
        }
        let Ok(id) = ItemId::new(item.id.as_str()) else {
            continue;
        };
        let Some(since) = tree.absent_since(&id)? else {
            continue;
        };
        let said = absences.of(item.id.as_str(), Some(since), now);
        if !is_synced {
            // Nothing of it is here. It is there as far as anybody can know, so its folder is not deleted there; and asking
            // again would never end.
            if said == Some(Existence::Lost) {
                item.existence = Existence::Waiting;
            }
            continue;
        }
        item.existence = match (item.existence, said) {
            // Also in a folder that is gone and waits for it. One that was not found once waits for the second time.
            (_, Some(said @ (Existence::Lost | Existence::Waiting)))
            | (Existence::Deleted, Some(said)) => said,
            (Existence::Deleted, None) => Existence::Unlisted,
            (as_it_was, _) => as_it_was,
        };
    }
    Ok(())
}

/// The folders above an item.
struct Above<'a> {
    top: RemoteId,
    folders: &'a Folders,
    excluded: HashSet<RemoteId>,
}

/// Where an item of the drive is.
enum At {
    /// There, below the top folder.
    Synced(PathBuf),
    /// In a folder the user chose not to sync, or one itself.
    Excluded,
    /// Nobody knows; its name alone.
    Unknown(PathBuf),
}

impl Above<'_> {
    fn at(&self, item: &asya_drive_state::RemoteItem) -> At {
        let name = item.name.as_deref().unwrap_or_default();
        if self.excluded.contains(&convert::remote_id(&item.id)) {
            return At::Excluded;
        }
        let mut names = vec![name];
        let mut at = item.parent.as_ref().map(convert::remote_id);
        // Were the folders a loop, there would be more names than folders.
        while let Some(id) = at.take()
            && names.len() <= self.folders.len() + 1
        {
            if id == self.top {
                return At::Synced(convert::below(names));
            }
            if self.excluded.contains(&id) {
                return At::Excluded;
            }
            let Some((above, name)) = self.folders.get(&id) else {
                break;
            };
            names.push(name);
            at.clone_from(above);
        }
        At::Unknown(name.into())
    }
}

/// What the user has to know of `item`, one that is not a plain file or folder in one folder.
fn odd_one(
    item: &asya_drive_state::RemoteItem,
    above: &Above<'_>,
    base: &Base,
    service: &str,
) -> Option<Odd> {
    let id = convert::remote_id(&item.id);
    let (group, detail) = match item.kind {
        Some(ItemKind::Unusable(UnusableReason::Outside)) => {
            // Everything others share with the account is outside too, and nobody missed it here.
            let was_here = base.items().binary_search_by(|one| one.id.cmp(&id)).is_ok();
            return was_here.then(|| Odd {
                id: item.id.as_str().to_owned(),
                path: base_path(base, &id),
                group: Group::LeftDrive,
                detail: None,
            });
        }
        Some(ItemKind::Unusable(UnusableReason::Hidden)) => (Group::HiddenContents, None),
        Some(ItemKind::Unusable(UnusableReason::NotOffered)) => (Group::NotOffered, None),
        Some(ItemKind::Unusable(UnusableReason::Name)) => (
            Group::RenameThere,
            Some("This name cannot be used on this computer.".to_owned()),
        ),
        Some(ItemKind::Unusable(UnusableReason::OtherDrive)) => (
            Group::NoPlace,
            Some("Its folder is on another drive.".to_owned()),
        ),
        Some(ItemKind::Unusable(_)) => (
            Group::NoPlace,
            Some(format!("{service} does not say which folder it is in.")),
        ),
        Some(ItemKind::Folder | ItemKind::File) if !item.also_in.is_empty() => {
            (Group::SeveralFolders, None)
        }
        Some(kind) if kind.is_page() && !item.also_in.is_empty() => (Group::SeveralFolders, None),
        Some(ItemKind::Document) => (Group::Documents, None),
        Some(ItemKind::Encrypted) => (Group::Encrypted, None),
        _ => (Group::NotSupported, None),
    };
    let path = match above.at(item) {
        At::Synced(path) => path,
        At::Unknown(name) if !group.is_synced() => name,
        At::Excluded | At::Unknown(_) => return None,
    };
    Some(Odd {
        id: item.id.as_str().to_owned(),
        path,
        group,
        detail,
    })
}

/// Adds what the drive said of items that are in the base and that its tree has never had. The base knows each by its name
/// here, and gets the drive's `before` that one is given again.
fn complete(
    mut items: Vec<RemoteItem>,
    base: &Base,
    asked: &HashMap<String, Existence>,
    before: &Given,
) -> Vec<RemoteItem> {
    if asked.is_empty() {
        return items;
    }
    let known: HashSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
    let more: Vec<RemoteItem> = base
        .items()
        .iter()
        .filter(|item| !known.contains(item.id.as_str()))
        .filter_map(|item| {
            Some(RemoteItem {
                id: item.id.clone(),
                parent: Some(item.parent.clone()),
                name: before.name_there(&item.id, &item.name).to_owned(),
                kind: match item.kind {
                    Kind::Folder => RemoteKind::Folder,
                    Kind::File => RemoteKind::File,
                },
                size: None,
                hash: None,
                etag: None,
                ctag: None,
                existence: *asked.get(item.id.as_str())?,
                excluded: false,
                skipped: false,
                link: false,
                pinned: false,
            })
        })
        .collect();
    items.extend(more);
    items
}

/// What was synced and is on the drive, which says so when it is asked, but which is missing in its
/// list even after everything was listed again for that. Nothing is done with it, since nobody says
/// where it is or whether it changed. `items` has what [`complete`] added. Of one that `is_pending` nobody knows yet
/// whether the drive has it.
fn left_out(
    items: &[RemoteItem],
    base: &Base,
    asked: &HashMap<String, Existence>,
    is_pending: &dyn Fn(&str) -> bool,
    service: &str,
) -> Vec<Odd> {
    if !asked.values().any(|said| *said == Existence::Waiting) {
        return Vec::new();
    }
    let waiting: HashSet<&RemoteId> = items
        .iter()
        .filter(|item| {
            // One the tree has got meanwhile has its own state there.
            item.existence == Existence::Waiting
                && asked.get(item.id.as_str()) == Some(&Existence::Waiting)
                && !is_pending(item.id.as_str())
        })
        .map(|item| &item.id)
        .collect();
    let synced = base.items().iter().map(|item| &item.id);
    synced
        .filter(|id| waiting.contains(id))
        .map(|id| Odd {
            id: id.as_str().to_owned(),
            path: base_path(base, id),
            group: Group::NoPlace,
            detail: Some(format!(
                "{service} has this item but leaves it out of its list, so it is not synced."
            )),
        })
        .collect()
}

/// The files whose content here is not what the drive describes, because it sends another.
fn served_otherwise(base: &Base) -> Vec<Odd> {
    base.items()
        .iter()
        // What the drive altered as it took it in was sent from here: nothing to tell.
        // Of an online-only file there is no content here.
        .filter(|item| !item.altered && item.online.is_none())
        .filter(|item| match (&item.hash, &item.local_hash) {
            (Some(there), Some(here)) => there != here,
            // Without both hashes the size tells, as it does for the planner.
            _ => item.kind == Kind::File && item.size.is_some_and(|size| size != item.local.size),
        })
        .map(|item| {
            let is_photo = item
                .name
                .rsplit_once('.')
                .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("heic"));
            Odd {
                id: item.id.as_str().to_owned(),
                path: base_path(base, &item.id),
                group: if is_photo {
                    Group::LivePhoto
                } else {
                    Group::AsServed
                },
                detail: None,
            }
        })
        .collect()
}

/// Where the base has `id`, relative to the sync folder.
pub(crate) fn base_path(base: &Base, id: &RemoteId) -> PathBuf {
    let items = base.items();
    let mut names = Vec::new();
    let mut at = id;
    while let Ok(place) = items.binary_search_by(|item| item.id.cmp(at)) {
        names.push(items[place].name.as_str());
        at = &items[place].parent;
        // The base has no loops; were there one, the path would be too long to be true.
        if names.len() > items.len() {
            break;
        }
    }
    convert::below(names)
}

#[cfg(test)]
mod tests {
    use asya_drive_state::GivenName;
    use asya_drive_sync::{Identity, LocalFacts, Timestamp};

    use super::*;

    struct Plain;

    impl NameRules for Plain {
        fn fits_there(&self, _: &[u8], _: bool, _: bool) -> bool {
            true
        }

        fn fits_here(&self, _: &str, _: bool) -> bool {
            true
        }

        fn clash_key(&self, name: &str) -> String {
            name.to_owned()
        }

        fn names_repeat(&self) -> bool {
            true
        }
    }

    /// The drive leaves out a file that has a number here. When it is listed again it is called as before.
    #[test]
    fn a_file_the_drive_leaves_out_for_a_while_keeps_its_name_here() {
        let (top, id) = (RemoteId::new("top"), RemoteId::new("b"));
        let who = |inode| Identity {
            fs_id: 1,
            inode,
            birth: None,
        };
        let synced = BaseItem {
            id: id.clone(),
            parent: top.clone(),
            name: "a (2).txt".to_owned(),
            kind: Kind::File,
            size: Some(1),
            hash: None,
            etag: None,
            ctag: None,
            local: LocalFacts {
                identity: who(2),
                size: 1,
                mtime: Timestamp { sec: 1, nsec: 0 },
            },
            local_hash: None,
            online: None,
            altered: false,
            interim: None,
            removing: None,
        };
        let binding = Binding {
            remote_root: top.clone(),
            local_root: who(1),
        };
        let base = Base::new(binding, vec![synced]).unwrap();
        let before = Given::kept(vec![GivenName {
            id: ItemId::new("b").unwrap(),
            here: "a (2).txt".to_owned(),
            there: "a.txt".to_owned(),
        }]);
        for said in [Existence::Waiting, Existence::Lost, Existence::NotFound] {
            let asked = HashMap::from([("b".to_owned(), said)]);
            let mut items = complete(Vec::new(), &base, &asked, &before);
            let kept = HashSet::new();
            let given = given::give(&mut items, &top, &base, &before, &kept, &Plain);
            assert_eq!(items[0].name, "a (2).txt", "{said:?}");
            assert_eq!(given, before, "{said:?}");
        }
    }
}
