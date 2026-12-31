//! What makes something new on the drive, a folder or a file's content, is written down before it is
//! asked for, and stays written down until it is known what became of it.
//!
//! An answer can be lost, and the user goes on meanwhile: they rename the file, edit it or delete it.
//! Without a record the drive's new item would then belong to nobody here, and come down as a second
//! one. So before each plan the drive is asked what became of every change that has no answer. What was
//! made is recorded as it was sent, and what the user did since is a change of that.
//!
//! The record of an upload also has what goes on with it after a restart. That is a secret, so the
//! records are in the state database ([`Store::keep_upload`]) and have no `Debug`.
//!
//! [`Store::keep_upload`]: asya_drive_state::Store::keep_upload

use std::{collections::HashSet, sync::Arc};

use asya_drive_local::{FileState, Identity, SyncRoot};
use asya_drive_state::{
    Answer, BaseKind, BaseUpdate, ConflictRecord, ConflictStage, DeltaItem, Error as StateError,
    ItemId, ItemKind, ItemState, Keep, LocalIdentity, OwnChange, RemoteEntry, RemoteItem, RootKey,
    Timestamp,
};
use asya_drive_sync::{Action, Plan, RemoteFolder};
use serde::{Deserialize, Serialize};

use crate::{
    convert,
    database::Database,
    drive::{Drive, DriveError, Place, Upload, UploadTo},
    journal::{KeptFile, KeptIdentity},
    scan::Found,
    send::{NotSent, facts_of},
    there::There,
    worker::{Halt, Unanswered, Worker},
    writes,
};

/// How long the record of a change stays that was not made when the drive was asked, in seconds: a
/// request that seemed lost may still be on its way there.
const LATE: i64 = 60 * 60;

/// What the state database keeps of a change.
#[derive(Serialize, Deserialize)]
struct Kept {
    /// Which change it is: a session goes on with no other.
    describes: String,
    /// What an upload goes on with.
    session: Option<String>,
    made: Made,
    /// When it was begun, seconds since 1970.
    at: i64,
    /// The drive said since that it was not made.
    is_known: bool,
}

/// What tells that it was made, and what the base is to have then.
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Made {
    to: To,
    what: What,
}

#[derive(Clone, Serialize, Deserialize)]
enum To {
    /// A new item, with its id when the drive takes one.
    New {
        folder: String,
        name: String,
        id: Option<String>,
    },
    /// The next version of `id`, made from the one with the tag `from`.
    Next {
        id: String,
        #[serde(default)]
        from: Option<String>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
enum What {
    Folder(KeptIdentity),
    /// A file, as it was sent.
    File {
        hash: String,
        file: KeptFile,
    },
}

/// Keeps the record of one change.
pub(crate) struct Keeper {
    database: Arc<Database>,
    root: RootKey,
    name: String,
    describes: String,
    made: Made,
    at: i64,
}

impl Keeper {
    /// For a folder made at `to` for the one here.
    pub(crate) fn of_folder(
        (database, root): (&Arc<Database>, RootKey),
        to: &Place,
        identity: Identity,
        at: i64,
    ) -> Self {
        Self {
            database: Arc::clone(database),
            root,
            name: folder_name(to.folder.as_str(), &to.name),
            describes: format!("{}/{}", to.folder, to.name),
            made: Made {
                to: To::new(to),
                what: What::Folder(identity.into()),
            },
            at,
        }
    }

    /// For `upload` of `file`.
    pub(crate) fn of_upload(
        (database, root): (&Arc<Database>, RootKey),
        upload: &Upload,
        file: &FileState,
        at: i64,
    ) -> Self {
        let content = (upload.size, &upload.hash, upload.modified_ms);
        let (name, describes, to) = match &upload.to {
            UploadTo::New { place, .. } => (
                new_name(place.folder.as_str(), &place.name),
                format!("{}/{} {content:?}", place.folder, place.name),
                To::new(place),
            ),
            UploadTo::Replace(item) => {
                // A rename there changes the first tag, and does not stop the upload.
                let from = (item.ctag.as_ref().or(item.etag.as_ref()), &item.hash);
                (
                    next_name(item.id.as_str()),
                    format!("{} {from:?} {content:?}", item.id),
                    To::Next {
                        id: item.id.as_str().to_owned(),
                        from: item.ctag.clone(),
                    },
                )
            }
        };
        let what = What::File {
            hash: upload.hash.clone(),
            file: file.into(),
        };
        Self {
            database: Arc::clone(database),
            root,
            name,
            describes,
            made: Made { to, what },
            at,
        }
    }

    /// What the record is called.
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    /// Gives something new its id, when the drive takes one, and writes down that it is asked for from
    /// now on. After it comes the step `what`.
    ///
    /// The id a former request for the same place had is used again: that request may still arrive, and
    /// then the drive refuses this one.
    pub(crate) async fn ready<D: Drive>(
        &mut self,
        drive: &D,
        session: Option<&str>,
        what: &'static str,
    ) -> Result<Option<ItemId>, NotSent> {
        let own = if matches!(self.made.to, To::New { .. }) {
            let kept = self.kept_id();
            match kept.map_err(|error| NotSent::Database(error.to_string()))? {
                Some(id) => Some(id),
                None => drive.new_id().await.map_err(NotSent::Drive)?,
            }
        } else {
            None
        };
        if let To::New { id, .. } = &mut self.made.to {
            *id = own.as_ref().map(|id| id.as_str().to_owned());
        }
        self.keep(session).map_err(NotSent::Database)?;
        crate::step(what).map_err(NotSent::Database)?;
        Ok(own)
    }

    /// The id kept for something new in the same place, whatever its content was.
    fn kept_id(&self) -> Result<Option<ItemId>, StateError> {
        let text = self.database.store().upload(self.root, &self.name)?;
        let kept = text.and_then(|text| serde_json::from_str::<Kept>(&text).ok());
        Ok(kept
            .filter(|kept| kept.made.to.is_place_of(&self.made.to))
            .and_then(|kept| kept.made.to.own_id()))
    }

    /// Writes down that the change is asked for from now on, with what it goes on with.
    pub(crate) fn keep(&self, session: Option<&str>) -> Result<(), String> {
        crate::step("write down what is asked for")?;
        let kept = Kept {
            describes: self.describes.clone(),
            session: session.map(str::to_owned),
            made: self.made.clone(),
            at: self.at,
            is_known: false,
        };
        let text = serde_json::to_string(&kept).map_err(|error| error.to_string())?;
        let mut store = self.database.store();
        let done = store.keep_upload(self.root, &self.name, &text);
        done.map_err(|error| error.to_string())
    }

    /// The session kept for exactly this change.
    pub(crate) fn session(&self) -> Result<Option<String>, StateError> {
        let text = self.database.store().upload(self.root, &self.name)?;
        Ok(text
            .and_then(|text| serde_json::from_str::<Kept>(&text).ok())
            .filter(|kept| kept.describes == self.describes)
            .and_then(|kept| kept.session))
    }
}

impl To {
    fn new(place: &Place) -> Self {
        Self::New {
            folder: place.folder.as_str().to_owned(),
            name: place.name.clone(),
            id: None,
        }
    }

    /// Whether both are something new, in one folder and with one name.
    fn is_place_of(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::New { folder, name, .. },
                Self::New {
                    folder: f, name: n, ..
                },
            ) => (folder, name) == (f, n),
            _ => false,
        }
    }

    /// The id something new has, when the drive took one.
    fn own_id(&self) -> Option<ItemId> {
        match self {
            Self::New { id: Some(id), .. } => ItemId::new(id).ok(),
            _ => None,
        }
    }
}

/// FNV-1a: a short name for a long one. Two changes of one name only take each other's session away.
pub(crate) fn short(text: &str) -> String {
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// What the record of a folder made at this place is called.
pub(crate) fn folder_name(folder: &str, name: &str) -> String {
    format!("f{}", short(&format!("{folder}/{name}")))
}

/// The same of a new file.
pub(crate) fn new_name(folder: &str, name: &str) -> String {
    format!("n{}", short(&format!("{folder}/{name}")))
}

fn next_name(item: &str) -> String {
    format!("r{}", short(item))
}

/// What the drive says of a change nobody heard of.
enum Said {
    /// It was made: this is it.
    Made(Box<RemoteEntry>),
    NotMade,
    /// It could not say, for this reason.
    Nothing(String),
}

/// How the question what became of a change ended.
enum Learned {
    /// All that can be known is.
    All,
    /// The feed told something meanwhile, perhaps of this.
    Moved,
    /// The drive could not say, for this reason.
    Nothing(String),
}

/// How often one cycle asks again because the feed told something meanwhile.
const ASKED_AGAIN: usize = 3;

impl Made {
    /// Whether an item with this content is what was made.
    fn is(&self, kind: Option<ItemKind>, size: Option<u64>, hash: Option<&String>) -> bool {
        match &self.what {
            What::Folder(_) => kind == Some(ItemKind::Folder),
            What::File { hash: sent, file } => {
                let sent_size = file.state().map(|file| file.size);
                kind == Some(ItemKind::File) && size == sent_size && hash == Some(sent)
            }
        }
    }

    /// Whether an item with the name of the new file is all the drive made of it so far: a work account's makes an
    /// empty file when it opens an upload session, and lists it only much later. With the answer lost, nobody else tells
    /// whose it is. Should it be somebody's own empty file, it gets this content, and nothing is lost by that.
    fn is_begun(&self, kind: Option<ItemKind>, size: Option<u64>, hash: Option<&String>) -> bool {
        let is_new = matches!(self.to, To::New { id: None, .. });
        let has_content = match &self.what {
            What::Folder(_) => false,
            What::File { file, .. } => file.state().is_some_and(|file| file.size > 0),
        };
        is_new && has_content && kind == Some(ItemKind::File) && size == Some(0) && hash.is_some()
    }

    fn is_entry(&self, entry: &RemoteEntry) -> bool {
        let (kind, size, hash) = (Some(entry.kind), entry.size, entry.hash.as_ref());
        self.is(kind, size, hash) || self.is_begun(kind, size, hash)
    }

    fn is_item(&self, item: &RemoteItem) -> bool {
        let (kind, size, hash) = (item.kind, item.size, item.hash.as_ref());
        item.state == ItemState::Present
            && (self.is(kind, size, hash) || self.is_begun(kind, size, hash))
    }

    /// Who it is here.
    fn identity(&self) -> Option<Identity> {
        match &self.what {
            What::Folder(identity) => Some((*identity).into()),
            What::File { file, .. } => file.state().map(|file| file.identity),
        }
    }
}

impl<D: Drive> Worker<D> {
    fn kept(&self, name: &str) -> Result<Option<Kept>, Halt> {
        let text = self.database.store().upload(self.root, name)?;
        Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
    }

    fn keep(&self, name: &str, kept: &Kept) -> Result<(), Halt> {
        crate::step("write down what became of a change").map_err(Halt::Database)?;
        let text =
            serde_json::to_string(kept).map_err(|error| Halt::Database(error.to_string()))?;
        self.database.store().keep_upload(self.root, name, &text)?;
        Ok(())
    }

    /// The drive did not make the change `name`. Its session may go on later.
    pub(crate) fn was_not_made(&self, name: &str) -> Result<(), Halt> {
        match self.kept(name)? {
            Some(kept) if !kept.is_known => self.keep(
                name,
                &Kept {
                    is_known: true,
                    ..kept
                },
            ),
            _ => Ok(()),
        }
    }

    /// Finds out what became of the changes that have no answer, and records those that were made. What
    /// the drive cannot say of something new is in [`unanswered`](Self::unanswered).
    pub(crate) fn learn(&mut self, root: &mut SyncRoot, found: &Found) -> Result<(), Halt> {
        self.unanswered.clear();
        let names = self.database.store().uploads(self.root)?;
        for name in names {
            if writes::is_apart(&name) {
                continue;
            }
            let Some(kept) = self.kept(&name)? else {
                self.database.store().forget_upload(self.root, &name)?;
                continue;
            };
            let mut asked = 0;
            let what = loop {
                match self.learn_of(root, found, &name, &kept)? {
                    Learned::All => break None,
                    Learned::Moved if asked < ASKED_AGAIN => asked += 1,
                    Learned::Moved => break Some(None),
                    Learned::Nothing(what) => break Some(Some(what)),
                }
            };
            // The next version of an item goes to that item, whatever became of the last.
            if let (Some(what), To::New { .. }) = (what, &kept.made.to)
                && let Some(who) = kept.made.identity()
            {
                let unanswered = Unanswered { record: name, what };
                self.unanswered.insert(who, unanswered);
            }
        }
        Ok(())
    }

    /// The same for the change `name`.
    fn learn_of(
        &mut self,
        root: &mut SyncRoot,
        found: &Found,
        name: &str,
        kept: &Kept,
    ) -> Result<Learned, Halt> {
        // The feed may have told already.
        let (item, changes) = match self.listed(&kept.made)? {
            Some(item) => {
                let who = kept.made.identity().map(convert::identity);
                let is_certain = kept.made.to.own_id().is_some() || !kept.is_known;
                if !is_certain && who.is_none_or(|who| !found.identities().contains(&who)) {
                    // The drive did not have it when it was asked, and it is not here any more: this
                    // may as well be somebody else's, and nobody here deleted that.
                    return Ok(Learned::All);
                }
                (item, Vec::new())
            }
            None if kept.is_known => return Ok(Learned::All),
            None => {
                let before = self.revision_now()?;
                let entry = match self.ask_for(&kept.made)? {
                    Said::Made(entry) => *entry,
                    Said::NotMade => {
                        self.was_not_made(name)?;
                        return Ok(Learned::All);
                    }
                    Said::Nothing(what) => return Ok(Learned::Nothing(what)),
                };
                let seen = {
                    let store = self.database.store();
                    let tree = store.tree(self.key.0);
                    if tree.status()?.revision != before {
                        return Ok(Learned::Moved);
                    }
                    tree.item(&entry.id)?
                };
                let item = convert::listed(&entry);
                let change = OwnChange {
                    item: DeltaItem::Present(entry),
                    seen,
                };
                (item, vec![change])
            }
        };
        // Before anything ends the record: also when a plan has given the base this version already,
        // nobody has asked yet whom it overtook.
        if let To::Next { from, .. } = &kept.made.to {
            self.may_have_overtaken(&item.id, from.as_ref(), item.ctag.as_ref())?;
        }
        let is_begun = (kept.made).is_begun(item.kind, item.size, item.hash.as_ref());
        if matches!(kept.made.what, What::File { .. }) && !is_begun {
            let is_new = matches!(kept.made.to, To::New { .. });
            self.was_uploaded_unheard(&item.id, is_new)?;
        }
        let Some(update) = self.as_sent(&kept.made, &item)? else {
            // The base has it, or the file has a history the plan looks after.
            self.database.store().forget_upload(self.root, name)?;
            return Ok(Learned::All);
        };
        self.begin(root)?;
        self.record_there(&changes, &update, Some(name))?;
        Ok(Learned::All)
    }

    /// Whether a change of one of the two files of `pair`, or of its items, was asked for and nobody has
    /// heard yet what became of it. Until then the drive may have more of the pair than is known here.
    pub(crate) fn has_unheard(&self, pair: &ConflictRecord) -> Result<bool, Halt> {
        let names = self.database.store().uploads(self.root)?;
        for name in names {
            if writes::is_apart(&name) {
                continue;
            }
            let Some(kept) = self.kept(&name)?.filter(|kept| !kept.is_known) else {
                continue;
            };
            let is_of_pair = match &kept.made.to {
                To::Next { id, .. } => {
                    let mut items = std::iter::once(&pair.item).chain(&pair.twin);
                    items.any(|item| item.as_str().eq_ignore_ascii_case(id))
                }
                // A program may have saved the copy anew since, and then it is another file.
                To::New { name, .. } => {
                    let copy = pair.copy.path.file_name();
                    copy.is_some_and(|copy| copy.as_encoded_bytes() == name.as_bytes())
                }
            };
            let who = kept.made.identity().map(convert::kept_identity);
            let is_file =
                |who: LocalIdentity| who == pair.copy.identity || who == pair.original.identity;
            if is_of_pair || who.is_some_and(is_file) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether the file `identity` was kept in the place of another item than `id`. An upload of it as `id`
    /// that is heard of only now must not claim it: the other item would count as deleted here.
    fn was_kept_elsewhere(&self, identity: Identity, id: &ItemId) -> Result<bool, Halt> {
        let pairs = self
            .database
            .store()
            .conflicts(self.root, None, usize::MAX)?;
        let identity = convert::kept_identity(identity);
        Ok(pairs.iter().any(|pair| {
            let is_here = pair.order.as_ref().is_some_and(|order| {
                order.keep == Keep::Here && order.stage == ConflictStage::Here
            });
            // The file is one of two versions again: then the upload may be the newer conflict's own.
            let is_superseded = || {
                pairs.iter().any(|newer| {
                    newer.key > pair.key
                        && newer.item == pair.item
                        && newer.copy.identity == pair.copy.identity
                })
            };
            is_here
                && pair.copy.identity == identity
                && pair.item != *id
                && (pair.twin.as_ref() == Some(id) || !is_superseded())
        }))
    }

    fn revision_now(&self) -> Result<u64, Halt> {
        let store = self.database.store();
        let status = store.tree(self.key.0).status()?;
        Ok(status.revision)
    }

    /// What was made, as the drive's tree has it.
    fn listed(&self, made: &Made) -> Result<Option<RemoteItem>, Halt> {
        let store = self.database.store();
        let tree = store.tree(self.key.0);
        let own_id = made.to.own_id();
        let item = match (&own_id, &made.to) {
            (Some(id), _) => tree.item(id)?,
            (None, To::Next { id, .. }) => match ItemId::new(id) {
                Ok(id) => tree.item(&id)?,
                Err(_) => None,
            },
            (None, To::New { folder, name, .. }) => match ItemId::new(folder) {
                Ok(folder) => {
                    let inside = tree.children(&folder)?;
                    let mut inside = inside.into_iter();
                    inside.find(|item| item.name.as_ref() == Some(name) && made.is_item(item))
                }
                Err(_) => None,
            },
        };
        let Some(item) = item.filter(|item| made.is_item(item)) else {
            return Ok(None);
        };
        // Nothing was put into a folder nobody heard of; one with an id of ours needs no such proof.
        let is_ours = own_id.is_some()
            || item.kind != Some(ItemKind::Folder)
            || tree.children(&item.id)?.is_empty();
        Ok(is_ours.then_some(item))
    }

    /// Asks the drive whether it has what was to be made.
    fn ask_for(&self, made: &Made) -> Result<Said, Halt> {
        let drive = Arc::clone(&self.drive);
        let mut stopping = self.stopping.clone();
        let said = self.runtime.block_on(async {
            tokio::select! {
                said = look_for(&*drive, made) => Some(said),
                _ = stopping.wait_for(|stop| *stop) => None,
            }
        });
        match said {
            None => Err(Halt::Stop),
            Some(Ok(said)) => Ok(said),
            Some(Err(DriveError::Failed(what) | DriveError::NoAccess(what))) => {
                tracing::warn!(what, "the drive did not say what became of a change");
                Ok(Said::Nothing(what))
            }
            Some(Err(error)) => Err(Halt::Drive(error)),
        }
    }

    /// What the base gets of `item`, which was made as `made` says; `None` when there is nothing to
    /// record.
    fn as_sent(&self, made: &Made, item: &RemoteItem) -> Result<Option<BaseUpdate>, Halt> {
        let Some(identity) = made.identity() else {
            return Ok(None);
        };
        if self.was_kept_elsewhere(identity, &item.id)? {
            return Ok(None);
        }
        let store = self.database.store();
        let known = store.base_item(self.root, &item.id)?;
        let place = match &made.to {
            To::Next { .. } => {
                if known.is_none_or(|known| known.hash == item.hash) {
                    return Ok(None);
                }
                None
            }
            To::New { folder, name, .. } => {
                let kept = convert::kept_identity(identity);
                if known.is_some() || !store.base_by_identity(self.root, &kept)?.is_empty() {
                    return Ok(None);
                }
                let Ok(folder) = ItemId::new(folder) else {
                    return Ok(None);
                };
                Some((folder, name.clone()))
            }
        };
        let facts = match &made.what {
            What::Folder(_) => {
                facts_of(item, BaseKind::Folder, convert::kept_folder(identity), None)
            }
            What::File { hash, file } => {
                let Some(file) = file.state() else {
                    return Ok(None);
                };
                let mut local = convert::kept_file(&file);
                let mut hash = Some(hash.clone());
                if made.is_begun(item.kind, item.size, item.hash.as_ref()) {
                    // As if the file had been empty when it was sent: what it has now is a change of that, and goes up as
                    // its next version.
                    local.size = 0;
                    local.mtime = Timestamp { sec: 0, nsec: 0 };
                    hash.clone_from(&item.hash);
                }
                facts_of(item, BaseKind::File, local, hash)
            }
        };
        Ok(Some(BaseUpdate {
            id: Some(item.id.clone()),
            place,
            facts: Some(facts),
            ..BaseUpdate::default()
        }))
    }

    /// Ends what is kept of the changes no step of `plan` asks for again: the session at once, the
    /// record when a request cannot be on its way any more.
    pub(crate) fn end_unwanted(&mut self, there: &There, plan: &Plan) -> Result<(), Halt> {
        let names = self.database.store().uploads(self.root)?;
        if names.is_empty() {
            return Ok(());
        }
        let wanted: HashSet<String> = plan
            .steps
            .iter()
            .filter_map(|step| match &step.action {
                Action::Upload {
                    parent: RemoteFolder::Id(folder),
                    name,
                    ..
                } => Some(new_name(folder.as_str(), name)),
                Action::CreateRemoteFolder {
                    parent: RemoteFolder::Id(folder),
                    name,
                    ..
                } => Some(folder_name(folder.as_str(), name)),
                Action::Update { remote, .. } => {
                    Some(next_name(there.tree.get(*remote).id.as_str()))
                }
                // Nothing was asked for yet in a folder that is still to be made.
                _ => None,
            })
            .collect();
        let now = self.now();
        for name in names.iter().filter(|name| !wanted.contains(*name)) {
            let Some(kept) = self.kept(name)? else {
                continue;
            };
            // Also when the clock was put back.
            if kept.is_known && now.abs_diff(kept.at) >= LATE.unsigned_abs() {
                crate::step("end what is kept of a change").map_err(Halt::Database)?;
                self.database.store().forget_upload(self.root, name)?;
            } else if kept.session.is_some() {
                self.keep(
                    name,
                    &Kept {
                        session: None,
                        ..kept
                    },
                )?;
            }
        }
        Ok(())
    }
}

/// Looks at the drive itself for what was to be made.
async fn look_for<D: Drive>(drive: &D, made: &Made) -> Result<Said, DriveError> {
    let unusable = |_| DriveError::Failed("an id cannot be used".to_owned());
    match &made.to {
        // Wherever it is by now, and whatever it is called.
        To::Next { id, .. } | To::New { id: Some(id), .. } => {
            let id = ItemId::new(id).map_err(unusable)?;
            Ok(match drive.ask(&id).await? {
                Answer::Item(DeltaItem::Present(entry)) if made.is_entry(&entry) => {
                    Said::Made(Box::new(entry))
                }
                _ => Said::NotMade,
            })
        }
        To::New {
            folder,
            name,
            id: None,
        } => {
            let folder = ItemId::new(folder).map_err(unusable)?;
            let inside = drive.children(&folder).await?.unwrap_or_default();
            let found = inside.into_iter().find_map(|item| match item {
                DeltaItem::Present(entry) if entry.name == *name && made.is_entry(&entry) => {
                    Some(entry)
                }
                _ => None,
            });
            let Some(entry) = found else {
                return Ok(Said::NotMade);
            };
            if entry.kind == ItemKind::Folder {
                // Nothing was put into it yet: with anything in it, it is somebody else's.
                let inside = drive.children(&entry.id).await?;
                if inside.is_none_or(|inside| !inside.is_empty()) {
                    return Ok(Said::NotMade);
                }
            }
            Ok(Said::Made(Box::new(entry)))
        }
    }
}
