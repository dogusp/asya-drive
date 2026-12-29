//! Drive items as Google describes them (`files` resources), and what they mean for a folder on
//! the disk (ARCHITECTURE §5, "Google Drive").
//!
//! The reader is tolerant where a detail is missing and strict where a mistake could cost a file:
//!
//! - Unknown fields are ignored; an optional field that is missing, `null` or of another type
//!   counts as absent.
//! - **No item is ever dropped.** One that cannot be placed in My Drive, or is not described, is
//!   [`ItemChange::Outside`] with the reason: it exists, so it must never look deleted.
//! - Only an item without a usable id refuses its whole page ([`Error::InvalidResponse`]).
//! - Several parents, a name Linux cannot hold and a file that may not be downloaded are facts of
//!   the item ([`Placement`], [`Name::issue`], [`Abilities`]), for the planner to act on.

use serde::Deserialize;
use serde::de::{DeserializeOwned, Deserializer};

use crate::error::Error;
use crate::hash::{FileContent, Md5Hash};
use crate::ids::{ItemId, RevisionId};
use crate::links::{NativeKind, link_file_content, link_file_name};
use crate::names::{Name, NameIssue};
use crate::timestamp::Timestamp;

/// The fields asked for of every item: only what this crate reads.
pub(crate) const FIELDS: &str = "id,name,mimeType,parents,size,md5Checksum,version,\
headRevisionId,createdTime,modifiedTime,trashed,explicitlyTrashed,ownedByMe,driveId,\
shortcutDetails(targetId,targetMimeType),capabilities(canDownload,canModifyContent,canRename,\
canTrash,canAddChildren,canListChildren,canMoveItemWithinDrive)";

pub(crate) const FOLDER: &str = "application/vnd.google-apps.folder";
const SHORTCUT: &str = "application/vnd.google-apps.shortcut";

/// The longest MIME type kept, in bytes; a longer one is treated as absent.
const MAX_MIME_LEN: usize = 255;

/// The most parents of one item that are looked at. Google gives new items one; old ones can have
/// more.
const MAX_PARENTS: usize = 1000;

/// Where an item is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    /// It is the root of My Drive.
    Root,
    /// It is in this folder.
    In(ItemId),
    /// It is in all of these folders at once (two or more, each once, sorted): an item from before
    /// Google allowed one folder only. It is **one** item: changed in one place it is changed in
    /// all, and in the trash it is gone from all.
    ///
    /// Some of the folders may be other people's, which are not in the tree. Which of them the
    /// item is shown in is the planner's decision, once it knows the tree.
    InSeveral(Vec<ItemId>),
    /// Google does not say. Only an item in the trash is without a place; any other is
    /// [`ItemChange::Outside`].
    Unknown,
}

impl Placement {
    /// Whether the item is in `folder`, there or elsewhere too.
    #[must_use]
    pub fn is_in(&self, folder: &ItemId) -> bool {
        match self {
            Self::Root | Self::Unknown => false,
            Self::In(parent) => parent == folder,
            Self::InSeveral(parents) => parents.contains(folder),
        }
    }

    /// Its folder, when it is in one alone.
    #[must_use]
    pub fn only(&self) -> Option<&ItemId> {
        match self {
            Self::In(parent) => Some(parent),
            Self::Root | Self::InSeveral(_) | Self::Unknown => None,
        }
    }
}

/// A file's `md5Checksum` as Google gave it. Only [`Known`](Self::Known) can be compared.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileHash {
    /// The hash.
    Known(Md5Hash),
    /// Google gave none.
    Missing,
    /// Google gave something that is not an MD5.
    Malformed,
}

impl FileHash {
    /// The hash, when it is known.
    #[must_use]
    pub const fn known(self) -> Option<Md5Hash> {
        match self {
            Self::Known(hash) => Some(hash),
            Self::Missing | Self::Malformed => None,
        }
    }
}

/// What an item is.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ItemKind {
    /// A folder, the root too.
    Folder,
    /// A file with content of its own.
    File {
        /// The hash of its content, or why there is none.
        hash: FileHash,
        /// The id of its content's version: another one means other content.
        revision: Option<RevisionId>,
        /// Its MIME type, when Google says.
        mime_type: Option<String>,
    },
    /// Something only Google's sites open (a document, a form): no content and no size that mean
    /// anything on a disk. It becomes a link file ([`Item::link_file`]), which is never uploaded
    /// ([`read_link_file`](crate::read_link_file) tells it).
    Native(NativeKind),
    /// A shortcut to an item that may be anywhere. Never followed: what it points at may be
    /// someone else's, or a folder above it.
    Shortcut {
        /// The item it points at, when Google says.
        target: Option<ItemId>,
        /// Whether that is a folder, when Google says.
        to_folder: Option<bool>,
    },
    /// Google gave no type. Kept, never synced.
    Unknown,
}

/// What the account may do with an item, as Google says (`capabilities`); `None` when it does not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Abilities {
    /// Download its content. `Some(false)` is a file its owner does not let others download.
    pub download: Option<bool>,
    /// Change its content.
    pub change_content: Option<bool>,
    /// Rename it.
    pub rename: Option<bool>,
    /// Move it to the trash (only an item's owner may).
    pub trash: Option<bool>,
    /// Put items into it, when it is a folder.
    pub add_children: Option<bool>,
    /// See what is in it, when it is a folder. `Some(false)` for a folder means that its contents
    /// are **not known**, whatever a listing says: Google leaves them out everywhere.
    pub list_children: Option<bool>,
    /// Move it to another folder.
    pub move_it: Option<bool>,
}

/// An item of My Drive that is not in the trash, or one from the trash ([`ItemChange::Trashed`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Item {
    /// Its id.
    pub id: ItemId,
    /// Its name: any text, and not the only one of its kind in the folder.
    pub name: Name,
    /// Its folder or folders.
    pub placement: Placement,
    /// What it is.
    pub kind: ItemKind,
    /// Its size in bytes, when it is a file and Google says. The size Google gives a document of
    /// its own is what it takes from the quota, and is left out.
    pub size: Option<u64>,
    /// Google's counter for the item: higher after every change, those "not visible to the user"
    /// too. The same number is the same state; another one alone says little.
    pub version: Option<u64>,
    /// When it was created.
    pub created: Option<Timestamp>,
    /// When its content was last changed, as whoever changed it said: the time for the local file.
    pub modified: Option<Timestamp>,
    /// Whether it belongs to this account, and not to someone who shares it.
    pub owned_by_me: Option<bool>,
    /// What the account may do with it.
    pub abilities: Abilities,
}

/// A document's link file: its name and its content.
#[derive(Clone, PartialEq, Eq)]
pub struct LinkFile {
    /// The file's name.
    pub name: String,
    /// All of its content.
    pub content: String,
}

impl std::fmt::Debug for LinkFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LinkFile").finish_non_exhaustive()
    }
}

impl Item {
    /// The content of a file, when Google gave its size and hash.
    #[must_use]
    pub fn content(&self) -> Option<FileContent> {
        match self.kind {
            ItemKind::File { hash, .. } => Some(FileContent {
                size: self.size?,
                hash: hash.known()?,
            }),
            _ => None,
        }
    }

    /// The version of a file's content; `None` for everything but a file.
    #[must_use]
    pub fn revision(&self) -> Option<&RevisionId> {
        match &self.kind {
            ItemKind::File { revision, .. } => revision.as_ref(),
            _ => None,
        }
    }

    /// The link file of an item that only opens in a browser; `None` for every other one.
    #[must_use]
    pub fn link_file(&self) -> Option<LinkFile> {
        let ItemKind::Native(kind) = self.kind else {
            return None;
        };
        Some(LinkFile {
            name: link_file_name(self.name.as_str()),
            content: link_file_content(kind, &self.id, self.name.as_str()),
        })
    }

    /// The name it has on the disk: a link file's for a document, its own for all others.
    ///
    /// # Errors
    ///
    /// [`NameIssue`] when Linux cannot hold that name: the item is reported and not synced, with
    /// everything in it.
    pub fn local_name(&self) -> Result<String, NameIssue> {
        let name = match self.kind {
            ItemKind::Native(_) => link_file_name(self.name.as_str()),
            _ => self.name.as_str().to_owned(),
        };
        // The document's own name decides first: "" and ".." get no better with a suffix.
        match (self.name.issue(), crate::names::name_issue(&name)) {
            (None, None) => Ok(name),
            (Some(issue), _) | (None, Some(issue)) => Err(issue),
        }
    }
}

/// Why an item is not in My Drive as far as anyone can tell.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum OutsideReason {
    /// It has no folder this account can see: shared with the user and not added to My Drive, or
    /// its folder was taken away from under it.
    NoParent,
    /// It is in a shared drive.
    SharedDrive,
    /// What stands for its folder is not an id, or is the item itself.
    InvalidParent,
    /// It left the account's change log and is still there: nothing more will be heard of it.
    LeftTheLog,
    /// Google said that it changed, and not how.
    NotDescribed,
}

/// An item that exists and is not in My Drive. **Not a deletion.** One that was never here is
/// ignored (there can be thousands: everything others share). One that was here has been taken
/// out of My Drive; what to do with the local copy is the planner's to say.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct OutsideItem {
    /// Its id.
    pub id: ItemId,
    /// Its name, when Google gave it.
    pub name: Option<Name>,
    /// Why it is outside.
    pub reason: OutsideReason,
}

/// What Google says of one item now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemChange {
    /// It is in My Drive, as described.
    Present(Box<Item>),
    /// It is in the trash, by itself or with a folder above it.
    Trashed {
        /// The item.
        item: Box<Item>,
        /// Whether it was put there itself (`explicitlyTrashed`), and not a folder above it.
        by_itself: Option<bool>,
    },
    /// It is not there for this account any more: deleted for good, or no longer shared with it.
    /// Google does not say which
    /// (<https://developers.google.com/workspace/drive/api/guides/about-changes>, "Tombstones").
    Removed(ItemId),
    /// It exists, but not in My Drive.
    Outside(OutsideItem),
}

impl ItemChange {
    /// The item's id.
    #[must_use]
    pub fn id(&self) -> &ItemId {
        match self {
            Self::Present(item) | Self::Trashed { item, .. } => &item.id,
            Self::Removed(id) => id,
            Self::Outside(item) => &item.id,
        }
    }
}

// --- What Google sends --------------------------------------------------------------------

/// An optional field: absent, `null` and values of another shape than `T` are all `None`.
pub(crate) struct Lenient<T>(pub(crate) Option<T>);

impl<T> Default for Lenient<T> {
    fn default() -> Self {
        Self(None)
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Lenient<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        if value.is_null() {
            return Ok(Self(None));
        }
        Ok(Self(T::deserialize(value).ok()))
    }
}

/// A number: Google writes 64-bit ones as text, so that no reader rounds them.
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Number {
    Text(String),
    Plain(u64),
}

impl Number {
    pub(crate) fn value(self) -> Option<u64> {
        match self {
            // `parse` alone would take a leading `+`.
            Self::Text(text) if text.bytes().all(|byte| byte.is_ascii_digit()) => text.parse().ok(),
            Self::Text(_) => None,
            Self::Plain(value) => Some(value),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RawItem {
    pub(crate) id: String,
    #[serde(default)]
    name: Lenient<String>,
    #[serde(default)]
    mime_type: Lenient<String>,
    #[serde(default)]
    parents: Lenient<Vec<serde_json::Value>>,
    #[serde(default)]
    size: Lenient<Number>,
    #[serde(default)]
    md5_checksum: Lenient<serde_json::Value>,
    #[serde(default)]
    version: Lenient<Number>,
    #[serde(default)]
    head_revision_id: Lenient<String>,
    #[serde(default)]
    created_time: Lenient<String>,
    #[serde(default)]
    modified_time: Lenient<String>,
    #[serde(default)]
    trashed: Lenient<bool>,
    #[serde(default)]
    explicitly_trashed: Lenient<bool>,
    #[serde(default)]
    owned_by_me: Lenient<bool>,
    #[serde(default)]
    drive_id: Lenient<String>,
    #[serde(default)]
    shortcut_details: Lenient<RawShortcut>,
    #[serde(default)]
    capabilities: Lenient<RawAbilities>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct RawShortcut {
    target_id: Lenient<String>,
    target_mime_type: Lenient<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
#[allow(clippy::struct_field_names, reason = "Google's names")]
struct RawAbilities {
    can_download: Lenient<bool>,
    can_modify_content: Lenient<bool>,
    can_rename: Lenient<bool>,
    can_trash: Lenient<bool>,
    can_add_children: Lenient<bool>,
    can_list_children: Lenient<bool>,
    can_move_item_within_drive: Lenient<bool>,
}

/// An item's id, or the refusal of everything it came with: an item nobody can name cannot be
/// kept, and leaving it out would make it look deleted.
pub(crate) fn item_id(id: &str) -> Result<ItemId, Error> {
    ItemId::new(id).map_err(|_| {
        tracing::warn!(length = id.len(), "an item's id is not valid");
        Error::InvalidResponse {
            reason: "an item's id is not valid",
        }
    })
}

/// What `raw` means in the My Drive whose root is `root`.
pub(crate) fn convert(raw: RawItem, root: &ItemId) -> Result<ItemChange, Error> {
    let id = item_id(&raw.id)?;
    let name = raw.name.0.map(|name| Name::new(&name));
    if raw.drive_id.0.is_some() {
        return Ok(outside(id, name, OutsideReason::SharedDrive));
    }
    let is_trashed = raw.trashed.0 == Some(true);
    let placement = match placement(&id, raw.parents.0, root) {
        Ok(placement) => placement,
        // An item in the trash keeps what Google says of it: the trash is the fact that counts,
        // and where it was is known from before.
        Err(_) if is_trashed => Placement::Unknown,
        Err(reason) => return Ok(outside(id, name, reason)),
    };
    let kind = kind(
        &id,
        raw.mime_type.0,
        raw.md5_checksum.0,
        raw.head_revision_id.0,
        raw.shortcut_details.0,
    );
    let is_file = matches!(kind, ItemKind::File { .. });
    let abilities = raw.capabilities.0.unwrap_or_default();
    let time = |text: Lenient<String>| text.0.as_deref().and_then(Timestamp::parse);
    let item = Box::new(Item {
        // Google always gives a name; one that is missing is one Linux cannot hold.
        name: name.unwrap_or_else(|| Name::new("")),
        placement,
        size: raw.size.0.and_then(Number::value).filter(|_| is_file),
        kind,
        version: raw.version.0.and_then(Number::value),
        created: time(raw.created_time),
        modified: time(raw.modified_time),
        owned_by_me: raw.owned_by_me.0,
        abilities: Abilities {
            download: abilities.can_download.0,
            change_content: abilities.can_modify_content.0,
            rename: abilities.can_rename.0,
            trash: abilities.can_trash.0,
            add_children: abilities.can_add_children.0,
            list_children: abilities.can_list_children.0,
            move_it: abilities.can_move_item_within_drive.0,
        },
        id,
    });
    Ok(if is_trashed {
        if item.id == *root {
            return Err(Error::InvalidResponse {
                reason: "the drive's root is in the trash",
            });
        }
        ItemChange::Trashed {
            item,
            by_itself: raw.explicitly_trashed.0,
        }
    } else {
        ItemChange::Present(item)
    })
}

pub(crate) fn outside(id: ItemId, name: Option<Name>, reason: OutsideReason) -> ItemChange {
    ItemChange::Outside(OutsideItem { id, name, reason })
}

fn placement(
    id: &ItemId,
    parents: Option<Vec<serde_json::Value>>,
    root: &ItemId,
) -> Result<Placement, OutsideReason> {
    if id == root {
        return Ok(Placement::Root);
    }
    let parents = parents.unwrap_or_default();
    if parents.is_empty() {
        return Err(OutsideReason::NoParent);
    }
    if parents.len() > MAX_PARENTS {
        return Err(OutsideReason::InvalidParent);
    }
    let mut ids = parents
        .iter()
        .map(|parent| ItemId::new(parent.as_str()?).ok())
        .collect::<Option<Vec<_>>>()
        .filter(|ids| !ids.contains(id))
        .ok_or(OutsideReason::InvalidParent)?;
    ids.sort_unstable();
    ids.dedup();
    if ids.len() > 1 {
        return Ok(Placement::InSeveral(ids));
    }
    ids.pop().map(Placement::In).ok_or(OutsideReason::NoParent)
}

fn kind(
    id: &ItemId,
    mime: Option<String>,
    md5: Option<serde_json::Value>,
    revision: Option<String>,
    shortcut: Option<RawShortcut>,
) -> ItemKind {
    let mime = mime.filter(|mime| !mime.is_empty() && mime.len() <= MAX_MIME_LEN);
    let hash = match md5 {
        None => FileHash::Missing,
        Some(value) => {
            if let Some(hash) = value.as_str().and_then(|text| text.parse().ok()) {
                FileHash::Known(hash)
            } else {
                tracing::warn!(item = id.as_str(), "a file's hash is not an MD5");
                FileHash::Malformed
            }
        }
    };
    let revision = revision.and_then(|revision| RevisionId::new(&revision).ok());
    match mime.as_deref() {
        Some(FOLDER) => return ItemKind::Folder,
        Some(SHORTCUT) => {
            let shortcut = shortcut.unwrap_or_default();
            return ItemKind::Shortcut {
                target: (shortcut.target_id.0).and_then(|target| ItemId::new(&target).ok()),
                to_folder: shortcut.target_mime_type.0.map(|mime| mime == FOLDER),
            };
        }
        Some(mime) => {
            if let Some(native) = NativeKind::of(mime)
                // Some of Google's own types name files that do have content (photos). Only those
                // have an MD5; an encrypted one's is that of bytes nobody can use here.
                && (hash.known().is_none() || native == NativeKind::Encrypted)
            {
                return ItemKind::Native(native);
            }
        }
        None if hash == FileHash::Missing && revision.is_none() => return ItemKind::Unknown,
        None => {}
    }
    ItemKind::File {
        hash,
        revision,
        mime_type: mime,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn root() -> ItemId {
        ItemId::new("ROOT").unwrap()
    }

    fn read(value: serde_json::Value) -> Result<ItemChange, Error> {
        convert(serde_json::from_value(value).unwrap(), &root())
    }

    fn present(value: serde_json::Value) -> Item {
        match read(value).unwrap() {
            ItemChange::Present(item) => *item,
            other => panic!("{other:?}"),
        }
    }

    fn reason(value: serde_json::Value) -> OutsideReason {
        match read(value).unwrap() {
            ItemChange::Outside(item) => item.reason,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_file_is_read_whole() {
        let item = present(json!({
            "id": "F", "name": "a.txt", "mimeType": "text/plain", "parents": ["ROOT"],
            "size": "3", "md5Checksum": "900150983cd24fb0d6963f7d28e17f72", "version": "17",
            "headRevisionId": "R1", "createdTime": "2026-01-01T00:00:00.000Z",
            "modifiedTime": "1970-01-01T00:00:01.500Z", "trashed": false, "ownedByMe": true,
            "capabilities": { "canDownload": true, "canTrash": false, "canListChildren": false },
        }));
        assert_eq!(item.content(), Some(FileContent::of(b"abc")));
        assert_eq!(item.revision().unwrap().as_str(), "R1");
        assert_eq!(item.placement, Placement::In(root()));
        assert_eq!(item.version, Some(17));
        assert_eq!(item.modified.unwrap().unix_millis(), 1500);
        assert_eq!(item.owned_by_me, Some(true));
        assert_eq!(item.abilities.download, Some(true));
        assert_eq!(item.abilities.trash, Some(false));
        assert_eq!(item.abilities.list_children, Some(false));
        assert_eq!(item.abilities.rename, None);
        assert_eq!(item.local_name().as_deref(), Ok("a.txt"));
        assert!(item.link_file().is_none());
    }

    #[test]
    fn a_document_has_no_size_and_a_link_file() {
        let item = present(json!({
            "id": "D", "name": "Plan", "mimeType": "application/vnd.google-apps.document",
            "parents": ["ROOT"], "size": "1024",
        }));
        assert_eq!(item.kind, ItemKind::Native(NativeKind::Document));
        assert_eq!(item.size, None);
        assert_eq!(item.content(), None);
        assert_eq!(item.local_name().as_deref(), Ok("Plan.html"));
        let link = item.link_file().unwrap();
        assert_eq!(link.name, "Plan.html");
        assert!(link.content.contains("/document/d/D/edit"));
        assert!(!format!("{link:?}").contains("Plan"));
    }

    #[test]
    fn a_documents_name_leaves_room_for_the_ending() {
        let name = "a".repeat(250);
        let item = present(json!({
            "id": "D", "name": name, "mimeType": "application/vnd.google-apps.document",
            "parents": ["ROOT"],
        }));
        assert_eq!(item.local_name(), Ok(format!("{name}.html")));
    }

    #[test]
    fn a_document_with_a_name_linux_refuses_has_none_with_a_suffix_either() {
        for (name, issue) in [
            ("", NameIssue::Empty),
            ("..", NameIssue::Dots),
            ("a/b", NameIssue::Slash),
            ("a".repeat(251).as_str(), NameIssue::TooLong),
        ] {
            let item = present(json!({
                "id": "D", "name": name, "mimeType": "application/vnd.google-apps.form",
                "parents": ["ROOT"],
            }));
            assert_eq!(item.local_name(), Err(issue));
        }
    }

    #[test]
    fn a_photo_of_googles_own_type_is_a_file_when_it_has_content() {
        let mut raw = json!({
            "id": "P", "name": "p", "mimeType": "application/vnd.google-apps.photo",
            "parents": ["ROOT"], "md5Checksum": "900150983cd24fb0d6963f7d28e17f72", "size": 3,
        });
        assert!(matches!(present(raw.clone()).kind, ItemKind::File { .. }));
        assert_eq!(present(raw.clone()).size, Some(3));
        raw["mimeType"] = json!("application/vnd.google-gsuite.encrypted; content=\"text/plain\"");
        assert_eq!(present(raw).kind, ItemKind::Native(NativeKind::Encrypted));
    }

    #[test]
    fn a_shortcut_is_one_and_not_its_target() {
        let item = present(json!({
            "id": "S", "name": "s", "mimeType": SHORTCUT, "parents": ["ROOT"],
            "shortcutDetails": { "targetId": "T", "targetMimeType": FOLDER },
        }));
        assert_eq!(
            item.kind,
            ItemKind::Shortcut {
                target: Some(ItemId::new("T").unwrap()),
                to_folder: Some(true),
            }
        );
    }

    #[test]
    fn several_parents_stay_several() {
        let item = present(json!({
            "id": "F", "name": "a", "mimeType": "text/plain", "parents": ["B", "A", "B"],
        }));
        let [a, b] = ["A", "B"].map(|id| ItemId::new(id).unwrap());
        assert_eq!(
            item.placement,
            Placement::InSeveral(vec![a.clone(), b.clone()])
        );
        assert!(item.placement.is_in(&a) && item.placement.is_in(&b));
        assert_eq!(item.placement.only(), None);
        let twice = present(json!({ "id": "F", "name": "a", "parents": ["A", "A"] }));
        assert_eq!(twice.placement, Placement::In(a));
    }

    #[test]
    fn what_is_not_in_my_drive_is_outside_and_not_gone() {
        for (value, expected) in [
            (json!({ "id": "F" }), OutsideReason::NoParent),
            (json!({ "id": "F", "parents": [] }), OutsideReason::NoParent),
            (
                json!({ "id": "F", "parents": ["A"], "driveId": "X" }),
                OutsideReason::SharedDrive,
            ),
            (
                json!({ "id": "F", "parents": ["F"] }),
                OutsideReason::InvalidParent,
            ),
            (
                json!({ "id": "F", "parents": ["a/b"] }),
                OutsideReason::InvalidParent,
            ),
            (
                json!({ "id": "F", "parents": [7] }),
                OutsideReason::InvalidParent,
            ),
        ] {
            assert_eq!(reason(value), expected);
        }
    }

    #[test]
    fn the_root_needs_no_parent_and_is_never_in_the_trash() {
        let item = present(json!({ "id": "ROOT", "name": "My Drive", "mimeType": FOLDER }));
        assert_eq!(item.placement, Placement::Root);
        assert!(read(json!({ "id": "ROOT", "mimeType": FOLDER, "trashed": true })).is_err());
    }

    #[test]
    fn the_trash_is_told_and_only_by_true() {
        let trashed = read(json!({
            "id": "F", "name": "a", "trashed": true, "explicitlyTrashed": false,
        }));
        assert!(matches!(
            trashed.unwrap(),
            ItemChange::Trashed { item, by_itself: Some(false) }
                if item.placement == Placement::Unknown
        ));
        for value in [json!("true"), json!(1), json!(null), json!({})] {
            present(json!({ "id": "F", "name": "a", "parents": ["A"], "trashed": value }));
        }
    }

    #[test]
    fn an_id_that_cannot_be_used_refuses() {
        for id in ["", "root", "a/b", "ü"] {
            assert!(read(json!({ "id": id })).is_err(), "{id}");
        }
    }

    #[test]
    fn malformed_details_are_absent() {
        let item = present(json!({
            "id": "F", "name": "a", "mimeType": "text/plain", "parents": ["A"], "size": "+3",
            "md5Checksum": "xyz", "version": -1, "headRevisionId": ["R"], "modifiedTime": 5,
            "capabilities": { "canDownload": "yes" }, "ownedByMe": "no",
        }));
        assert_eq!((item.size, item.version, item.modified), (None, None, None));
        assert_eq!(item.abilities, Abilities::default());
        assert!(matches!(
            item.kind,
            ItemKind::File {
                hash: FileHash::Malformed,
                revision: None,
                ..
            }
        ));
        let bare = present(json!({ "id": "F", "name": "a", "parents": ["A"] }));
        assert_eq!(bare.kind, ItemKind::Unknown);
    }
}
