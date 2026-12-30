//! What is in the sync folder: a scan of `crates/local` gathered, and made into the planner's
//! [`LocalTree`].

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::ControlFlow,
    path::PathBuf,
    time::Duration,
};

use asya_drive_local::{
    Error, FileState, FolderState, Identity, Item, Name, Reading, RelPath, ScanEvent, ScanOptions,
    Scanned, SkipReason, SyncRoot, TempName,
};
use asya_drive_sync::{
    Hash, InputError, LocalFacts, LocalHash, LocalItem, LocalKind, LocalRef, LocalTree, RemoteId,
    Timestamp,
};
use asya_drive_watch::{Depth, Place as Watched};

use crate::{
    convert,
    on_demand::{Marked, Told},
    system::Marking,
};

/// Who is there cannot be told: no item of a base is this one.
const NOBODY: LocalFacts = LocalFacts {
    identity: asya_drive_sync::Identity {
        fs_id: 0,
        inode: 0,
        birth: None,
    },
    size: 0,
    mtime: Timestamp { sec: 0, nsec: 0 },
};

#[derive(Debug)]
enum Entry {
    File(FileState),
    Skipped(SkipReason),
    Unreadable,
}

#[derive(Debug)]
struct Folder {
    state: FolderState,
    entries: Vec<(Name, Entry)>,
    is_read: bool,
}

/// Which files programs have open for writing, as the watcher says.
#[derive(Debug, Clone)]
pub(crate) struct OpenFiles {
    /// Those known.
    pub(crate) paths: HashSet<PathBuf>,
    /// There may be others: a file changed within this time is taken for one.
    pub(crate) recent: Option<Duration>,
}

/// The hash of each file that was read, as it was then.
pub(crate) type Hashes = HashMap<Identity, (FileState, String)>;

/// The document each file is the page of ([`crate::Drive::page_in`]), as the file was then; `None` for a
/// file that is none. Made for what was found before the planner's tree is made of it.
pub(crate) type Pages = HashMap<Identity, (FileState, Option<RemoteId>)>;

/// What a scan found.
#[derive(Debug)]
pub(crate) struct Found {
    folders: BTreeMap<RelPath, Folder>,
    /// Folders not certain to be complete.
    pub(crate) unsettled: HashSet<RelPath>,
    /// The scan, which alone proves that something is gone; `None` once single places were looked at
    /// again.
    pub(crate) scanned: Option<Scanned>,
}

/// An entry of the planner's tree, as it is on the disk.
#[derive(Debug, Clone)]
pub(crate) struct Place {
    pub(crate) folder: LocalRef,
    pub(crate) name: Name,
    pub(crate) item: Option<Item>,
}

/// The planner's tree with what each entry of it is.
#[derive(Debug)]
pub(crate) struct Here {
    pub(crate) tree: LocalTree,
    /// By entry; the sync folder itself is not in it.
    pub(crate) places: HashMap<LocalRef, Place>,
    /// Some file counts as open only because it is recent: look again in this time.
    pub(crate) look_again: bool,
}

/// Reads the whole folder. `stopped` is asked between two items.
pub(crate) fn scan(root: &SyncRoot, stopped: &dyn Fn() -> bool) -> Result<Found, Error> {
    let mut folders = BTreeMap::new();
    let mut sink = |event: ScanEvent<'_>| {
        if stopped() {
            return ControlFlow::Break(());
        }
        take(&mut folders, event);
        ControlFlow::Continue(())
    };
    let mut scanned = root.scan(&RelPath::root(), ScanOptions::default(), &mut sink)?;
    if !scanned.is_settled() {
        scanned = root.scan_again(scanned, ScanOptions::default(), &mut sink)?;
    }
    let unsettled = scanned.changed_since().iter().cloned().collect();
    Ok(Found {
        folders,
        unsettled,
        scanned: Some(scanned),
    })
}

fn take(folders: &mut BTreeMap<RelPath, Folder>, event: ScanEvent<'_>) {
    let (folder, name, entry) = match event {
        ScanEvent::Folder { path, state } => {
            folders.insert(
                path.clone(),
                Folder {
                    state,
                    entries: Vec::new(),
                    is_read: false,
                },
            );
            return;
        }
        ScanEvent::FolderEnd { path, reading } => {
            if let Some(folder) = folders.get_mut(path) {
                folder.is_read = reading == Reading::Complete;
            }
            return;
        }
        ScanEvent::Again { path } => {
            if let Some(folder) = folders.get_mut(path) {
                folder.entries.clear();
                folder.is_read = false;
            }
            return;
        }
        ScanEvent::NoLonger { path } => {
            let below: Vec<RelPath> = folders
                .range(path.clone()..)
                .map(|(folder, _)| folder)
                .take_while(|folder| {
                    folder
                        .as_path()
                        .as_os_str()
                        .as_encoded_bytes()
                        .starts_with(path.as_path().as_os_str().as_encoded_bytes())
                })
                .filter(|folder| folder.as_path().starts_with(path.as_path()))
                .cloned()
                .collect();
            for folder in below {
                folders.remove(&folder);
            }
            return;
        }
        ScanEvent::File {
            folder,
            name,
            state,
        } => (folder, name, Entry::File(state)),
        ScanEvent::Skipped {
            folder,
            name,
            reason,
        } => (folder, name, Entry::Skipped(reason)),
        ScanEvent::Unreadable { folder, name, .. } => (folder, name, Entry::Unreadable),
        _ => return,
    };
    if let Some(folder) = folders.get_mut(folder) {
        folder.entries.push((name.clone(), entry));
    }
}

impl Found {
    /// Whether what it does not tell is not there.
    pub(crate) fn is_whole(&self) -> bool {
        self.scanned
            .as_ref()
            .is_some_and(|scanned| scanned.is_settled() && scanned.summary().is_complete())
    }

    /// Whether everything `base` has is there, each file and folder as the one it knows.
    pub(crate) fn has_all(&self, base: &asya_drive_sync::Base) -> bool {
        let there = self.identities();
        // What was looked at again was whole before.
        (self.scanned.is_none() || self.is_whole())
            && base
                .items()
                .iter()
                .all(|item| there.contains(&item.local.identity))
    }

    /// Looks again at `places`; whether that was enough. It is for a file that was changed in its
    /// place, and for what is new. Anything else, as something that is gone or moved, needs a scan of
    /// everything, and this is worth nothing then.
    pub(crate) fn refresh(
        &mut self,
        root: &SyncRoot,
        places: &[Watched],
        stopped: &dyn Fn() -> bool,
    ) -> bool {
        self.scanned = None;
        if places.is_empty() {
            return true;
        }
        let mut known = self.identities();
        places
            .iter()
            .all(|place| self.look_again(root, place, &mut known, stopped).is_some())
    }

    /// `None` when it was not enough.
    fn look_again(
        &mut self,
        root: &SyncRoot,
        place: &Watched,
        known: &mut HashSet<asya_drive_sync::Identity>,
        stopped: &dyn Fn() -> bool,
    ) -> Option<()> {
        let path = convert::rel_path(&place.path)?;
        let (above, name) = path.split()?;
        if name.is_ours() {
            return Some(());
        }
        let item = root.look(&path).ok()?;
        if let Some(folder) = self.folders.get_mut(&path) {
            let Some(Item::Folder(state)) = item else {
                return None;
            };
            let is_same = state.identity == folder.state.identity && place.depth == Depth::Entry;
            folder.state = state;
            return is_same.then_some(());
        }
        let entries = &mut self.folders.get_mut(&above)?.entries;
        let before = entries.iter_mut().find(|(other, _)| *other == name);
        match (item, before) {
            (None, None) => Some(()),
            (Some(Item::File(now)), Some((_, Entry::File(then))))
                if now.identity == then.identity =>
            {
                *then = now;
                Some(())
            }
            (Some(Item::File(now)), None) => {
                entries.push((name, Entry::File(now)));
                known.insert(convert::identity(now.identity)).then_some(())
            }
            (Some(Item::Folder(_)), None) => {
                let mut new = BTreeMap::new();
                let mut sink = |event: ScanEvent<'_>| {
                    if stopped() {
                        return ControlFlow::Break(());
                    }
                    take(&mut new, event);
                    ControlFlow::Continue(())
                };
                let scanned = root.scan(&path, ScanOptions::default(), &mut sink).ok()?;
                if !scanned.is_settled() || !scanned.summary().is_complete() {
                    return None;
                }
                let new = Self {
                    folders: new,
                    unsettled: HashSet::new(),
                    scanned: None,
                };
                let is_new = new.everyone().all(|one| known.insert(one));
                self.folders.extend(new.folders);
                is_new.then_some(())
            }
            _ => None,
        }
    }

    /// Our temporary files, and the folder each is in.
    pub(crate) fn temporaries(&self) -> HashMap<TempName, RelPath> {
        self.temporary_files()
            .filter_map(|(name, path)| Some((name, path.split()?.0)))
            .collect()
    }

    /// Where each of our temporary files is. In a replacement that stopped between its steps two belong to one
    /// [`TempName`], where the system takes several: the user's old file beside the new one.
    pub(crate) fn temporary_files(&self) -> impl Iterator<Item = (TempName, RelPath)> {
        self.folders.iter().flat_map(|(path, folder)| {
            folder.entries.iter().filter_map(move |(name, entry)| {
                let is_ours = matches!(entry, Entry::Skipped(SkipReason::Temporary));
                let temp = TempName::from_name(name).filter(|_| is_ours)?;
                Some((temp, path.join(name)))
            })
        })
    }

    /// Every file, with its path.
    pub(crate) fn files(&self) -> impl Iterator<Item = (RelPath, FileState)> {
        self.folders.iter().flat_map(|(path, folder)| {
            folder
                .entries
                .iter()
                .filter_map(|(name, entry)| match entry {
                    Entry::File(state) => Some((path.join(name), *state)),
                    _ => None,
                })
        })
    }

    /// Every folder with its path, the sync folder itself first, each before what is in it.
    pub(crate) fn folders(&self) -> impl Iterator<Item = (&RelPath, &FolderState)> {
        self.folders
            .iter()
            .map(|(path, folder)| (path, &folder.state))
    }

    /// The file `path` was only touched by us since, and is `now`.
    pub(crate) fn was_touched(&mut self, path: &RelPath, now: FileState) {
        let Some((folder, name)) = path.split() else {
            return;
        };
        let folder = self.folders.get_mut(&folder);
        let entries = folder.into_iter().flat_map(|folder| &mut folder.entries);
        for (_, entry) in entries.filter(|(other, _)| *other == name) {
            if let Entry::File(then) = entry
                && now.same_content(then)
            {
                *then = now;
            }
        }
    }

    /// Whether the file `who` is there, wherever it is.
    pub(crate) fn has_file(&self, who: &asya_drive_state::LocalIdentity) -> bool {
        self.folders.values().any(|folder| {
            folder.entries.iter().any(|(_, entry)| {
                matches!(entry, Entry::File(state) if convert::kept_identity(state.identity) == *who)
            })
        })
    }

    /// Everyone who is there.
    pub(crate) fn identities(&self) -> HashSet<asya_drive_sync::Identity> {
        self.everyone().collect()
    }

    /// The same, one by one: of a file with several names, each time.
    fn everyone(&self) -> impl Iterator<Item = asya_drive_sync::Identity> {
        let folders = self.folders.values().map(|folder| folder.state.identity);
        let files = self.folders.values().flat_map(|folder| {
            folder.entries.iter().filter_map(|(_, entry)| match entry {
                Entry::File(state) => Some(state.identity),
                _ => None,
            })
        });
        folders.chain(files).map(convert::identity)
    }

    /// The planner's tree of it, with what is known of the files' content: their `hashes`, which are
    /// `pages`, and which have none and are `marked`. `now` is what a file changed a moment ago is compared with.
    /// `unfinished` when the last cycle here did not finish: then nothing missing is a deletion.
    /// The temporary files `ours` are left out: they keep no folder that is to go.
    pub(crate) fn tree(
        &self,
        (hashes, pages, marked): (&Hashes, &Pages, &Marked),
        unreadable: &HashSet<Identity>,
        open: &OpenFiles,
        ours: &HashSet<RelPath>,
        (now, unfinished): (i64, bool),
    ) -> Result<Here, InputError> {
        let root = self
            .folders
            .get(&RelPath::root())
            .ok_or(InputError::NotAFolder)?;
        let mut scan = LocalTree::scan(convert::identity(root.state.identity));
        let mut places = HashMap::new();
        let mut refs: HashMap<&RelPath, LocalRef> = HashMap::new();
        let mut look_again = false;
        // A folder's path sorts before those of what is in it.
        for (path, folder) in &self.folders {
            let place = match path.split() {
                None => LocalRef::ROOT,
                Some((above, name)) => {
                    let above = *refs.get(&above).ok_or(InputError::NotAFolder)?;
                    let added = scan.add(
                        above,
                        LocalItem {
                            name: name.as_os_str().as_encoded_bytes().into(),
                            kind: LocalKind::Folder,
                            facts: LocalFacts {
                                identity: convert::identity(folder.state.identity),
                                ..NOBODY
                            },
                            hash: LocalHash::Unknown,
                            skipped: false,
                            page: None,
                            online: None,
                        },
                    )?;
                    let item = Some(Item::Folder(folder.state));
                    places.insert(
                        added,
                        Place {
                            folder: above,
                            name,
                            item,
                        },
                    );
                    added
                }
            };
            refs.insert(path, place);
            if !folder.is_read || self.unsettled.contains(path) {
                scan.incomplete(place);
            }
            for (name, entry) in &folder.entries {
                if matches!(entry, Entry::Skipped(SkipReason::Temporary))
                    && ours.contains(&path.join(name))
                {
                    continue;
                }
                let is_open = |state: &FileState| {
                    if open.paths.contains(path.join(name).as_path()) {
                        return true;
                    }
                    let recent = open.recent.is_some_and(|recent| {
                        let age = now.saturating_sub(state.mtime.sec());
                        u64::try_from(age).is_ok_and(|age| age < recent.as_secs())
                    });
                    look_again |= recent;
                    recent
                };
                let page = match entry {
                    Entry::File(state) => pages.get(&state.identity),
                    _ => None,
                };
                let item = LocalItem {
                    page: page.and_then(|(_, page)| page.clone()),
                    ..local_item(name, entry, (hashes, marked), unreadable, is_open)
                };
                let added = scan.add(place, item)?;
                if matches!(
                    entry,
                    Entry::Unreadable | Entry::Skipped(SkipReason::PathTooLong)
                ) {
                    // Of the folder it is in every name is known. What is in this one can be anything that
                    // is missing elsewhere.
                    scan.prove_nothing();
                    scan.incomplete(added);
                }
                places.insert(
                    added,
                    Place {
                        folder: place,
                        name: name.clone(),
                        item: match entry {
                            Entry::File(state) => Some(Item::File(*state)),
                            _ => None,
                        },
                    },
                );
            }
        }
        if unfinished || !self.is_whole() {
            scan.prove_nothing();
        }
        Ok(Here {
            tree: scan.finish()?,
            places,
            look_again,
        })
    }
}

fn local_item(
    name: &Name,
    entry: &Entry,
    (hashes, marked): (&Hashes, &Marked),
    unreadable: &HashSet<Identity>,
    is_open: impl FnOnce(&FileState) -> bool,
) -> LocalItem {
    let told = match entry {
        Entry::File(state) => marked.get(&state.identity),
        _ => None,
    };
    let online = match told {
        Some(Told::Mark(Marking::OnlineOnly(mark))) => Some(mark.clone()),
        _ => None,
    };
    let (kind, facts, hash, skipped) = match entry {
        // There is no content that could be known, read or written to.
        Entry::File(state) if online.is_some() => (
            LocalKind::File,
            convert::file_facts(state),
            LocalHash::Unknown,
            false,
        ),
        // Whether there is a content nobody knows, so it is taken for one that cannot be read.
        Entry::File(state) if told == Some(&Told::Mark(Marking::Unknown)) => (
            LocalKind::File,
            convert::file_facts(state),
            LocalHash::Unreadable,
            false,
        ),
        // What was seen of it is over already, so it waits for the next look.
        Entry::File(state) if told == Some(&Told::Changing) => (
            LocalKind::File,
            convert::file_facts(state),
            LocalHash::Open,
            false,
        ),
        Entry::File(state) => {
            let hash = match hashes.get(&state.identity) {
                Some((then, hash)) if state.is_untouched(then) => LocalHash::Known(Hash::new(hash)),
                _ if unreadable.contains(&state.identity) => LocalHash::Unreadable,
                _ if is_open(state) => LocalHash::Open,
                _ => LocalHash::Unknown,
            };
            (LocalKind::File, convert::file_facts(state), hash, false)
        }
        Entry::Unreadable => (LocalKind::File, NOBODY, LocalHash::Unreadable, false),
        Entry::Skipped(reason) => {
            let (kind, skipped) = match reason {
                SkipReason::Link => (LocalKind::Link, false),
                SkipReason::Special => (LocalKind::Special, false),
                SkipReason::Temporary | SkipReason::Marker => (LocalKind::File, true),
                _ => (LocalKind::NotEntered, false),
            };
            (kind, NOBODY, LocalHash::Unknown, skipped)
        }
    };
    LocalItem {
        name: name.as_os_str().as_encoded_bytes().into(),
        kind,
        facts,
        hash,
        skipped,
        page: None,
        online,
    }
}

/// Which version of a file an attempt to send it is about.
pub(crate) fn version_of(file: &FileState) -> String {
    format!("{} {:?}", file.size, file.mtime)
}

impl Here {
    /// The version of `entry` an issue names when the drive did not take it; a folder has none.
    pub(crate) fn version(&self, entry: LocalRef) -> String {
        let item = self.places.get(&entry).and_then(|place| place.item);
        match item {
            Some(Item::File(file)) => version_of(&file),
            _ => String::new(),
        }
    }

    /// The path of `entry` relative to the sync folder, as it was scanned.
    pub(crate) fn path(&self, entry: LocalRef) -> PathBuf {
        let mut names = Vec::new();
        let mut at = entry;
        while let Some(place) = self.places.get(&at) {
            names.push(place.name.as_os_str());
            at = place.folder;
        }
        convert::below(names)
    }
}
