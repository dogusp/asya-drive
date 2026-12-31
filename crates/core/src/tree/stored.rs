//! What the state database knows of the contents here: which files are online only, what is always kept, and how much
//! space both take; and what the user wants of them (ARCHITECTURE §7, "How the engine sees it").
//!
//! It is read from what was synced, the base, and not from the disk: that has the same files, and a look at it would
//! wake a sleeping one. What is not in the base is not synced yet, or never.

use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    path::{Path, PathBuf},
};

use asya_drive_state::{
    BaseItem, BaseKind, DriveId, Error as StateError, ItemId, LocalState, Lookup, Reader, SyncRoot,
    Wish,
};
#[cfg(not(windows))]
use asya_drive_state::{ItemKind, ItemState};

use super::{AccountTree, TreeError};

/// How deep folders are followed. The drive's own limit is far below; a loop in what is stored ends here.
const DEEP: usize = 4096;

/// How much of some files is here and how much is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Amount {
    /// Bytes of the files that are here.
    pub(crate) here: u64,
    /// Those of them that the drive has as they are, byte for byte, and that are not always kept.
    pub(crate) freeable: u64,
    /// Bytes of those that are online only.
    pub(crate) online: u64,
    /// How many are online only.
    pub(crate) online_files: u64,
    /// The size of at least one of them is not known, so [`online`](Self::online) is too low.
    pub(crate) unsized_files: bool,
}

impl Amount {
    fn add(&mut self, item: &BaseItem, is_kept: bool) {
        if item.kind == BaseKind::Folder {
            return;
        }
        if item.online.is_some() {
            self.online_files += 1;
            match item.size {
                Some(size) => self.online = self.online.saturating_add(size),
                None => self.unsized_files = true,
            }
            return;
        }
        self.here = self.here.saturating_add(item.local.size);
        if !is_kept && item.hash.is_some() && item.local_hash == item.hash {
            self.freeable = self.freeable.saturating_add(item.local.size);
        }
    }

    /// Bytes that are online only, when that is known.
    pub(crate) fn online_bytes(&self) -> Option<u64> {
        (!self.unsized_files).then_some(self.online)
    }
}

/// Something that is always kept on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct KeptHere {
    /// Where it is in the sync folder.
    pub(crate) path: PathBuf,
    pub(crate) is_folder: bool,
    /// What is in it, itself for a file.
    pub(crate) amount: Amount,
}

/// What of the files is here, and what is always kept.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Contents {
    pub(crate) all: Amount,
    /// By path.
    pub(crate) kept: Vec<KeptHere>,
}

/// What a path of the sync folder is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Named {
    Synced(Box<Synced>),
    /// The drive has it, and it is not synced here.
    NotSynced,
    /// Neither the drive nor what was synced has it.
    Nothing,
}

/// Something that is synced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Synced {
    pub(crate) id: ItemId,
    /// It is always kept by a choice of its own.
    pub(crate) is_kept: bool,
    /// The folder above it that is always kept, from the sync folder on.
    pub(crate) covered_by: Option<PathBuf>,
    /// What is in it, itself for a file.
    pub(crate) amount: Amount,
}

/// A file by what its freeing depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileHere {
    pub(crate) id: ItemId,
    pub(crate) path: PathBuf,
    pub(crate) bytes: u64,
    /// The size it has on the drive, when that is known.
    pub(crate) size: Option<u64>,
    /// Something above it, or it itself, is always kept: it is not freed.
    pub(crate) is_kept: bool,
    /// What was synced is what the drive has, as far as anybody knows; `None` when the drive says nothing by which it
    /// could be told.
    pub(crate) is_same: Option<bool>,
    /// What it was when it was synced: with another time or size it was changed since.
    pub(crate) was: LocalState,
    /// The database has its content only on the drive. A program may have opened it a moment ago, and then it is here:
    /// only the disk tells.
    pub(crate) is_online: bool,
}

/// The folders read while paths are looked up, so that a thousand files of one folder read it once.
type Known = HashMap<ItemId, HashMap<String, BaseItem>>;

/// Reads what is in one sync folder.
struct Look<'a> {
    reader: &'a Reader,
    root: &'a SyncRoot,
    keeps: HashSet<ItemId>,
}

impl<'a> Look<'a> {
    fn new(reader: &'a Reader, root: &'a SyncRoot) -> Result<Self, StateError> {
        let wishes = reader.wishes(root.key)?;
        let keeps = wishes.into_iter().filter(|(_, wish)| *wish == Wish::Keep);
        Ok(Self {
            reader,
            root,
            keeps: keeps.map(|(id, _)| id).collect(),
        })
    }

    /// Shows `visit` everything in the folder `id` at `path`, folders before what is in them, each with whether
    /// something above it is always kept.
    fn below(
        &self,
        id: &ItemId,
        path: &Path,
        is_kept: bool,
        visit: &mut dyn FnMut(&BaseItem, &Path, bool),
    ) -> Result<(), StateError> {
        let mut left = vec![(id.clone(), path.to_owned(), is_kept, 0)];
        while let Some((id, path, is_kept, deep)) = left.pop() {
            for item in self.reader.base_children(self.root.key, &id)? {
                let path = path.join(&item.name);
                visit(&item, &path, is_kept);
                if item.kind == BaseKind::Folder && deep < DEEP {
                    let is_kept = is_kept || self.keeps.contains(&item.id);
                    left.push((item.id, path, is_kept, deep + 1));
                }
            }
        }
        Ok(())
    }

    /// What is in the folder `id`, all of it always kept if `is_kept`.
    fn amount_in(&self, id: &ItemId, is_kept: bool) -> Result<Amount, StateError> {
        let mut amount = Amount::default();
        self.below(id, Path::new(""), is_kept, &mut |item, _, is_kept| {
            amount.add(item, is_kept || self.keeps.contains(&item.id));
        })?;
        Ok(amount)
    }

    /// What the names lead to, from the sync folder on.
    fn find(&self, names: &[String], known: &mut Known) -> Result<Option<Synced>, StateError> {
        let top = &self.root.remote_folder;
        let mut covered_by = None;
        let mut above = PathBuf::new();
        let mut at: Option<BaseItem> = None;
        for name in names {
            let folder = match &at {
                None => top.clone(),
                Some(item) if item.kind == BaseKind::Folder => item.id.clone(),
                Some(_) => return Ok(None),
            };
            if covered_by.is_none() && self.keeps.contains(&folder) {
                covered_by = Some(above.clone());
            }
            let inside = match known.entry(folder) {
                Entry::Occupied(inside) => inside.into_mut(),
                Entry::Vacant(place) => {
                    let inside = self.reader.base_children(self.root.key, place.key())?;
                    let by_name = inside.into_iter().map(|item| (item.name.clone(), item));
                    place.insert(by_name.collect())
                }
            };
            let Some(item) = inside.get(name) else {
                return Ok(None);
            };
            above.push(name);
            at = Some(item.clone());
        }
        let id = at
            .as_ref()
            .map_or_else(|| top.clone(), |item| item.id.clone());
        let is_kept = self.keeps.contains(&id);
        let holds_kept = is_kept || covered_by.is_some();
        let amount = match &at {
            Some(item) if item.kind != BaseKind::Folder => {
                let mut amount = Amount::default();
                amount.add(item, holds_kept);
                amount
            }
            _ => self.amount_in(&id, holds_kept)?,
        };
        Ok(Some(Synced {
            id,
            is_kept,
            covered_by,
            amount,
        }))
    }

    fn contents(&self) -> Result<Contents, StateError> {
        let mut contents = Contents::default();
        let top = &self.root.remote_folder;
        if self.keeps.contains(top) {
            contents.kept.push(KeptHere {
                path: PathBuf::new(),
                is_folder: true,
                amount: Amount::default(),
            });
        }
        // The places in `kept` of the folders that are kept, by their paths: few.
        let kept = &mut contents.kept;
        let all = &mut contents.all;
        self.below(
            top,
            Path::new(""),
            self.keeps.contains(top),
            &mut |item, path, above| {
                let is_own = self.keeps.contains(&item.id);
                all.add(item, above || is_own);
                if is_own {
                    kept.push(KeptHere {
                        path: path.to_owned(),
                        is_folder: item.kind == BaseKind::Folder,
                        amount: Amount::default(),
                    });
                }
                if above || is_own {
                    for one in kept.iter_mut().filter(|one| path.starts_with(&one.path)) {
                        one.amount.add(item, true);
                    }
                }
            },
        )?;
        contents
            .kept
            .sort_by(|one, other| one.path.cmp(&other.path));
        Ok(contents)
    }
}

impl AccountTree {
    /// Runs `read` with what is synced with `drive`; `None` without a sync folder.
    async fn look<T: Send + 'static>(
        &self,
        drive: DriveId,
        read: impl FnOnce(&Look<'_>) -> Result<T, StateError> + Send + 'static,
    ) -> Result<Option<T>, TreeError> {
        self.read_long(drive, |reader, key, _| {
            let Some(root) = reader.sync_roots(key)?.pop() else {
                return Ok(None);
            };
            read(&Look::new(reader, &root)?).map(Some)
        })
        .await
    }

    /// How much of the files is here, and what is always kept.
    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the method itself is not general enough in its lifetimes"
    )]
    pub(crate) async fn contents(&self, drive: DriveId) -> Result<Option<Contents>, TreeError> {
        self.look(drive, |look| look.contents()).await
    }

    /// What each of `paths` is, given by the names from the sync folder on; none for the folder itself.
    pub(crate) async fn named(
        &self,
        drive: DriveId,
        paths: Vec<Vec<String>>,
    ) -> Result<Vec<Named>, TreeError> {
        self.read_long(drive, move |reader, key, tree| {
            let root = reader.sync_roots(key)?.pop();
            let look = root
                .as_ref()
                .map(|root| Look::new(reader, root))
                .transpose()?;
            let mut found = Vec::with_capacity(paths.len());
            let mut known = Known::new();
            for names in &paths {
                let synced = look
                    .as_ref()
                    .map(|look| look.find(names, &mut known))
                    .transpose()?;
                found.push(match synced.flatten() {
                    Some(synced) => Named::Synced(Box::new(synced)),
                    None => match tree.lookup(names)? {
                        Lookup::NotFound => Named::Nothing,
                        _ => Named::NotSynced,
                    },
                });
            }
            Ok(found)
        })
        .await
    }

    /// The files that `ids` name, themselves or by a folder; with none all there are. Those that are online only as far
    /// as the database knows are among them ([`FileHere::is_online`]).
    pub(crate) async fn files_here(
        &self,
        drive: DriveId,
        ids: Vec<ItemId>,
    ) -> Result<Vec<FileHere>, TreeError> {
        let wanted: HashSet<ItemId> = ids.into_iter().collect();
        let files = self
            .look(drive, move |look| {
                let mut files = Vec::new();
                let mut inside: HashSet<PathBuf> = HashSet::new();
                let top = &look.root.remote_folder;
                let all = wanted.is_empty() || wanted.contains(top);
                let is_kept = look.keeps.contains(top);
                look.below(top, Path::new(""), is_kept, &mut |item, path, is_kept| {
                    let above = path.parent().is_some_and(|above| inside.contains(above));
                    let is_wanted = all || above || wanted.contains(&item.id);
                    if item.kind == BaseKind::Folder {
                        if is_wanted {
                            inside.insert(path.to_owned());
                        }
                    } else if is_wanted {
                        files.push(FileHere {
                            id: item.id.clone(),
                            path: path.to_owned(),
                            bytes: item.local.size,
                            size: item.size,
                            is_kept: is_kept || look.keeps.contains(&item.id),
                            is_same: item
                                .hash
                                .as_ref()
                                .map(|hash| item.local_hash.as_ref() == Some(hash)),
                            was: item.local,
                            is_online: item.online.is_some(),
                        });
                    }
                })?;
                Ok(files)
            })
            .await?;
        Ok(files.unwrap_or_default())
    }

    /// How the files `ids` are synced now: whether each is online only. One that is not synced any more is not among
    /// them.
    pub(crate) async fn are_online(
        &self,
        drive: DriveId,
        ids: Vec<ItemId>,
    ) -> Result<HashMap<ItemId, bool>, TreeError> {
        let now = self
            .look(drive, move |look| {
                let mut now = HashMap::with_capacity(ids.len());
                for id in ids {
                    if let Some(item) = look.reader.base_item(look.root.key, &id)? {
                        now.insert(id, item.online.is_some());
                    }
                }
                Ok(now)
            })
            .await?;
        Ok(now.unwrap_or_default())
    }

    /// The online-only files: the number of each on the disk, and the version it stands for.
    pub(crate) async fn online_files(
        &self,
        drive: DriveId,
    ) -> Result<HashMap<u64, String>, TreeError> {
        self.with_root(drive, |store, root| {
            let items = store.base_items(root.key)?.into_iter();
            Ok(items
                .filter_map(|item| Some((item.local.identity.inode, item.online?)))
                .collect())
        })
        .await
        .map(Option::unwrap_or_default)
    }

    /// [`online_files`](Self::online_files) of the folder with the marker `marker`; `None` when the database knows
    /// another folder or none, and so nothing of this one.
    pub(crate) async fn online_files_of(
        &self,
        drive: DriveId,
        marker: String,
    ) -> Result<Option<HashMap<u64, String>>, TreeError> {
        let found = self.with_root(drive, move |store, root| {
            if format!("{:032x}", u128::from_be_bytes(root.mark.id)) != marker {
                return Ok(None);
            }
            let items = store.base_items(root.key)?.into_iter();
            Ok(Some(
                items
                    .filter_map(|item| Some((item.local.identity.inode, item.online?)))
                    .collect(),
            ))
        });
        found.await.map(Option::flatten)
    }

    /// Whether any file is online only.
    pub(crate) async fn has_online(&self, drive: DriveId) -> Result<bool, TreeError> {
        self.online_files(drive)
            .await
            .map(|files| !files.is_empty())
    }

    /// The files of the folder with the marker `marker` are at `path` from now on, and new ones are only shown there if
    /// `on_demand`. Doing it again changes nothing. A folder with another marker is not this one: nothing is written.
    pub(crate) async fn files_are_at(
        &self,
        drive: DriveId,
        path: PathBuf,
        marker: String,
        on_demand: bool,
    ) -> Result<(), TreeError> {
        self.with_root(drive, move |store, root| {
            if format!("{:032x}", u128::from_be_bytes(root.mark.id)) != marker {
                return Ok(());
            }
            if root.local_path != path {
                store.move_root(root.key, &path, &root.identity)?;
            }
            if root.on_demand != on_demand {
                store.set_on_demand(root.key, on_demand)?;
            }
            Ok(())
        })
        .await
        .map(drop)
    }

    /// The folder with the marker `marker` is an ordinary one at `path` from now on, without the files that were online only.
    /// What was synced is forgotten first, so nobody who still takes the folder for the one before finds anything deleted in
    /// it: also when this is cut off after that, and the path is still the one before. What is always kept stays.
    pub(crate) async fn left_storage(
        &self,
        drive: DriveId,
        path: PathBuf,
        marker: String,
    ) -> Result<(), TreeError> {
        self.with_root(drive, move |store, root| {
            if format!("{:032x}", u128::from_be_bytes(root.mark.id)) != marker {
                return Ok(());
            }
            store.rebind_root(root.key, &root.remote_folder, root.identity, &root.mark)?;
            if root.local_path != path {
                store.move_root(root.key, &path, &root.identity)?;
            }
            store.set_on_demand(root.key, false)
        })
        .await
        .map(drop)
    }

    /// Those of the items `ids` that are files on the drive.
    #[cfg(not(windows))]
    pub(crate) async fn files_of_the_drive(
        &self,
        drive: DriveId,
        ids: Vec<ItemId>,
    ) -> Result<HashSet<String>, TreeError> {
        self.write(drive, move |store, key| {
            let tree = store.tree(key);
            let mut found = HashSet::new();
            for id in ids {
                let item = tree.item(&id)?;
                if item.is_some_and(|item| {
                    item.kind == Some(ItemKind::File) && item.state == ItemState::Present
                }) {
                    found.insert(id.as_str().to_owned());
                }
            }
            Ok(found)
        })
        .await
    }

    /// Whether new files are only shown from now on. Off, everything online only is fetched.
    pub(crate) async fn show_only(&self, drive: DriveId, on_demand: bool) -> Result<(), TreeError> {
        self.with_root(drive, move |store, root| {
            if root.on_demand == on_demand {
                return Ok(());
            }
            store.set_on_demand(root.key, on_demand)
        })
        .await
        .map(drop)
    }

    /// Writes down what the user wants of `ids`; with none of everything. Which ids that were.
    pub(crate) async fn wish(
        &self,
        drive: DriveId,
        ids: Vec<ItemId>,
        wish: Wish,
    ) -> Result<Vec<ItemId>, TreeError> {
        self.with_root(drive, move |store, root| {
            let ids = if ids.is_empty() {
                vec![root.remote_folder.clone()]
            } else {
                ids
            };
            let ids = if wish == Wish::Free {
                // What is always kept is not freed by a word about something else.
                let wishes = store.wishes(root.key)?;
                let keeps = wishes.iter().filter(|(_, wish)| *wish == Wish::Keep);
                let keeps: HashSet<&ItemId> = keeps.map(|(id, _)| id).collect();
                ids.into_iter().filter(|id| !keeps.contains(id)).collect()
            } else {
                ids
            };
            store.wish(root.key, &ids, wish)?;
            Ok(ids)
        })
        .await
        .map(Option::unwrap_or_default)
    }

    /// Takes the wish `wish` of `ids` back, where it still holds.
    pub(crate) async fn end_wish(
        &self,
        drive: DriveId,
        ids: Vec<ItemId>,
        wish: Wish,
    ) -> Result<(), TreeError> {
        self.with_root(drive, move |store, root| {
            let ended: Vec<_> = ids.into_iter().map(|id| (id, wish)).collect();
            store.end_wishes(root.key, &ended)
        })
        .await
        .map(drop)
    }

    /// Whether the wish `wish` holds for one of `ids`.
    pub(crate) async fn is_wished(
        &self,
        drive: DriveId,
        ids: Vec<ItemId>,
        wish: Wish,
    ) -> Result<bool, TreeError> {
        self.with_root(drive, move |store, root| {
            let wishes = store.wishes(root.key)?;
            Ok(wishes
                .iter()
                .any(|(id, now)| *now == wish && ids.contains(id)))
        })
        .await
        .map(Option::unwrap_or_default)
    }

    /// Runs `work` with the folder `drive` is synced with; `None` without one.
    async fn with_root<T: Send + 'static>(
        &self,
        drive: DriveId,
        work: impl FnOnce(&mut asya_drive_state::Store, &SyncRoot) -> Result<T, StateError>
        + Send
        + 'static,
    ) -> Result<Option<T>, TreeError> {
        self.write(drive, |store, key| {
            let root = store.sync_roots(key)?.pop();
            root.map(|root| work(store, &root)).transpose()
        })
        .await
    }
}
