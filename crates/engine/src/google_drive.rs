//! Google Drive as the engine's [`Drive`], through `crates/gdrive` (ARCHITECTURE §5).
//!
//! What Google has and a folder on the disk has not is turned here into what the state database knows:
//! a document into a file, its page ([`link_file_content`](provider::link_file_content)), with that
//! page's name, size and hash; an item in several folders into one with
//! [`also_in`](RemoteEntry::also_in); what cannot be fetched or looked into, and what is not in My
//! Drive, into an [`UnusableItem`], which exists and is left alone.

use std::{future::Future, io, sync::Arc};

use asya_drive_gdrive as provider;
use asya_drive_state::{
    Answer, DeltaItem, DeltaLink, DeltaPage, InvalidValue, ItemId, ItemKind, PageLink, RemoteEntry,
    Tombstone, UnusableItem, UnusableReason,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt as _};

use crate::drive::{
    CheckIn, ContentHash, Drive, DriveError, FetchError, Fetched, Known, Overtaken,
    PartialDownload, Place, Recycled, Refusal, Relocation, Restored, Source, Upload, UploadTo,
    Wanted, Wrote,
};

/// The My Drive of a Google account.
#[derive(Debug, Clone)]
pub struct GoogleDrive {
    drive: provider::MyDrive,
}

impl GoogleDrive {
    /// The drive `drive`.
    #[must_use]
    pub fn new(drive: provider::MyDrive) -> Self {
        Self { drive }
    }

    /// `page` of the change feed for the state database. The first page of a listing has the top folder in
    /// it already: [`feed_page`](provider::MyDrive::feed_page) puts it there.
    ///
    /// # Errors
    ///
    /// [`InvalidValue`] when an id or the cursor is none the database can keep.
    pub fn delta_page(page: provider::FeedPage) -> Result<DeltaPage, InvalidValue> {
        let mut items = Vec::with_capacity(page.items.len());
        for change in page.items {
            items.push(match change {
                provider::ItemChange::Present(item) => present(&item)?,
                provider::ItemChange::Trashed { item, by_itself } => trashed(&item, by_itself)?,
                provider::ItemChange::Removed(gone) => DeltaItem::Deleted(Tombstone {
                    id: id(&gone)?,
                    parent: None,
                    name: None,
                    kind: None,
                }),
                provider::ItemChange::Outside(item) => outside(&item)?,
            });
        }
        let link = match page.cursor {
            provider::FeedCursor::Next(cursor) => PageLink::Next(DeltaLink::new(cursor.as_str())?),
            provider::FeedCursor::Final(cursor) => {
                PageLink::Final(DeltaLink::new(cursor.as_str())?)
            }
        };
        Ok(DeltaPage { items, link })
    }

    /// How a request to the trash ended that Google answered with `written`.
    async fn ended(
        &self,
        item: &Known,
        known: &provider::Known,
        written: provider::Written,
    ) -> Result<Recycled, DriveError> {
        use provider::{WriteRefusal as Why, Written};
        match written {
            Written::Done(now) => self.is_trashed(item, known, &now, Recycled::Done).await,
            Written::AlreadyThere(now) => {
                self.is_trashed(item, known, &now, Recycled::WasThere).await
            }
            Written::OtherContent(_) => Ok(Recycled::Refused(Refusal::Changed)),
            Written::Refused(Why::Gone) => Ok(Recycled::WasGone),
            Written::Refused(Why::NotEmpty) => Ok(Recycled::HoldsMore),
            Written::Refused(Why::TookAlong(along)) => {
                let along = along.iter().map(id).collect::<Result<Vec<_>, _>>();
                along.map(Recycled::TookAlong).map_err(unusable)
            }
            Written::Refused(why) => Ok(Recycled::Refused(refusal(why, false))),
        }
    }

    /// What came of a request to the trash: also whether what went there is what was known. A version
    /// somebody saved in the same moment is taken out again.
    async fn is_trashed(
        &self,
        item: &Known,
        known: &provider::Known,
        now: &provider::Item,
        end: Recycled,
    ) -> Result<Recycled, DriveError> {
        let is_same = match (&known.content, provider::FileVersion::of(now)) {
            _ if item.kind == Some(ItemKind::Folder) => true,
            (Some(known), Some(now)) => known.same_content(&now),
            (None, None) => known.modified.is_some() && known.modified == now.modified,
            _ => false,
        };
        if is_same {
            return Ok(end);
        }
        Ok(match self.drive.restore(&now.id).await.map_err(failure)? {
            provider::Written::Done(_) | provider::Written::AlreadyThere(_) => {
                Recycled::Refused(Refusal::Changed)
            }
            // It went there with a folder above it, by somebody else's hand.
            _ => end,
        })
    }
}

fn id(id: &provider::ItemId) -> Result<ItemId, InvalidValue> {
    ItemId::new(id.as_str())
}

fn is_page(item: &provider::Item) -> bool {
    matches!(item.kind, provider::ItemKind::Native(_))
}

/// The name an item has on the disk. One that Linux cannot hold is the planner's to report.
fn local_name(item: &provider::Item) -> String {
    if is_page(item) {
        provider::link_file_name(item.name.as_str())
    } else {
        item.name.as_str().to_owned()
    }
}

/// The name Google has for what is called `name` here.
fn googles_name(kind: Option<ItemKind>, name: &str) -> provider::Name {
    let is_page = kind.is_some_and(ItemKind::is_page);
    let own = name.strip_suffix(provider::LINK_SUFFIX);
    provider::Name::new(own.filter(|_| is_page).unwrap_or(name))
}

fn kind_of(item: &provider::Item) -> ItemKind {
    match &item.kind {
        provider::ItemKind::Folder if item.placement == provider::Placement::Root => ItemKind::Root,
        provider::ItemKind::Folder => ItemKind::Folder,
        provider::ItemKind::File { .. } => ItemKind::File,
        provider::ItemKind::Native(provider::NativeKind::Encrypted) => ItemKind::Encrypted,
        provider::ItemKind::Native(_) => ItemKind::Document,
        provider::ItemKind::Shortcut { .. } => ItemKind::Shortcut,
        _ => ItemKind::Unknown,
    }
}

fn entry(item: &provider::Item) -> Result<RemoteEntry, InvalidValue> {
    let (parent, also_in) = match &item.placement {
        provider::Placement::In(parent) => (Some(id(parent)?), Vec::new()),
        provider::Placement::InSeveral(parents) => {
            let mut parents = parents.iter().map(id).collect::<Result<Vec<_>, _>>()?;
            let first = (!parents.is_empty()).then(|| parents.remove(0));
            (first, parents)
        }
        provider::Placement::Root | provider::Placement::Unknown => (None, Vec::new()),
    };
    let page = item.link_file();
    let (size, hash) = match (&page, &item.kind) {
        (Some(page), _) => {
            let bytes = page.content.as_bytes();
            let hash = provider::Md5Hash::of(bytes).to_string();
            (Some(bytes.len() as u64), Some(hash))
        }
        (None, provider::ItemKind::File { hash, .. }) => {
            (item.size, hash.known().map(|hash| hash.to_string()))
        }
        _ => (None, None),
    };
    Ok(RemoteEntry {
        id: id(&item.id)?,
        parent,
        also_in,
        name: local_name(item),
        kind: kind_of(item),
        size,
        hash,
        etag: item.version.map(|version| version.to_string()),
        ctag: item.revision().map(|revision| revision.as_str().to_owned()),
        modified_ms: item.modified.map(provider::Timestamp::unix_millis),
    })
}

/// Why an item of My Drive is left alone, when it is.
fn left_alone(item: &provider::Item) -> Option<UnusableReason> {
    match item.kind {
        provider::ItemKind::Folder if item.abilities.list_children == Some(false) => {
            Some(UnusableReason::Hidden)
        }
        provider::ItemKind::File { .. } if item.abilities.download == Some(false) => {
            Some(UnusableReason::NotOffered)
        }
        _ => None,
    }
}

fn present(item: &provider::Item) -> Result<DeltaItem, InvalidValue> {
    let entry = entry(item)?;
    Ok(match left_alone(item) {
        Some(reason) if entry.kind != ItemKind::Root => DeltaItem::Unusable(UnusableItem {
            id: entry.id,
            reason,
            name: Some(entry.name),
            parent: entry.parent,
        }),
        _ => DeltaItem::Present(entry),
    })
}

fn outside(item: &provider::OutsideItem) -> Result<DeltaItem, InvalidValue> {
    Ok(DeltaItem::Unusable(UnusableItem {
        id: id(&item.id)?,
        reason: UnusableReason::Outside,
        name: item.name.as_ref().map(|name| name.as_str().to_owned()),
        parent: None,
    }))
}

fn trashed(item: &provider::Item, by_itself: Option<bool>) -> Result<DeltaItem, InvalidValue> {
    Ok(DeltaItem::Trashed {
        item: Tombstone {
            id: id(&item.id)?,
            parent: item.placement.only().map(id).transpose()?,
            name: Some(local_name(item)),
            kind: Some(kind_of(item)),
        },
        by_itself,
    })
}

fn unusable(_: impl std::error::Error) -> DriveError {
    DriveError::Failed("Google Drive's answer cannot be used.".to_owned())
}

fn provider_id(id: &ItemId) -> Result<provider::ItemId, DriveError> {
    provider::ItemId::new(id.as_str()).map_err(unusable)
}

fn provider_ids(ids: &[ItemId]) -> Result<Vec<provider::ItemId>, DriveError> {
    ids.iter().map(provider_id).collect()
}

fn failure(error: provider::Error) -> DriveError {
    use provider::Error;
    match error {
        // Another session of the account takes over, and nothing is wrong with what was asked for.
        Error::Offline { .. } | Error::Aborted => DriveError::Offline,
        Error::Throttled { retry_after } => DriveError::Throttled(retry_after),
        Error::SignInAgain { .. }
        | Error::SignInExpired { .. }
        | Error::Declined { .. }
        | Error::ClientRefused { .. }
        | Error::AnotherAccount
        | Error::PermissionsNotGranted { .. } => DriveError::SignInAgain,
        // Every request would end like this one.
        Error::ApiNotEnabled { .. } | Error::BlockedByPolicy { .. } | Error::AnotherDrive => {
            DriveError::Closed(error.to_string())
        }
        other => DriveError::Failed(other.to_string()),
    }
}

/// The version of a file's content that `file` names.
fn file_version(file: &Known) -> provider::FileVersion {
    provider::FileVersion {
        size: file.size,
        hash: match file.hash.as_deref().map(str::parse) {
            Some(Ok(hash)) => provider::FileHash::Known(hash),
            Some(Err(_)) => provider::FileHash::Malformed,
            None => provider::FileHash::Missing,
        },
        revision: file
            .ctag
            .as_deref()
            .and_then(|revision| provider::RevisionId::new(revision).ok()),
    }
}

fn known_item(item: &Known) -> Result<provider::Known, DriveError> {
    let mut folders = item
        .parent
        .iter()
        .chain(&item.also_in)
        .map(provider_id)
        .collect::<Result<Vec<_>, _>>()?;
    folders.sort();
    let placement = match folders.len() {
        0 => provider::Placement::Unknown,
        1 => provider::Placement::In(folders.remove(0)),
        _ => provider::Placement::InSeveral(folders),
    };
    Ok(provider::Known {
        name: googles_name(item.kind, item.name.as_deref().unwrap_or_default()),
        placement,
        content: (item.kind == Some(ItemKind::File)).then(|| file_version(item)),
        modified: item
            .modified_ms
            .and_then(provider::Timestamp::from_unix_millis),
    })
}

fn destination(place: &Place) -> Result<provider::Destination, DriveError> {
    Ok(provider::Destination {
        parent: provider_id(&place.folder)?,
        name: provider::Name::new(&place.name),
    })
}

fn boxed(item: &provider::Item) -> Result<Box<RemoteEntry>, DriveError> {
    entry(item).map(Box::new).map_err(unusable)
}

fn wrote(written: provider::Written, is_new: bool) -> Result<Wrote, DriveError> {
    Ok(match written {
        provider::Written::Done(item) | provider::Written::AlreadyThere(item) => {
            Wrote::Done(boxed(&item)?)
        }
        // The file here stays the one that counts, and the feed tells what is there.
        provider::Written::OtherContent(_) => Wrote::Refused(Refusal::Changed),
        provider::Written::Refused(why) => Wrote::Refused(refusal(why, is_new)),
    })
}

/// Why Google does not take a change; `is_new` when it was to make something new.
fn refusal(why: provider::WriteRefusal, is_new: bool) -> Refusal {
    use provider::WriteRefusal as Why;
    let said = |details: &provider::ProviderDetails| {
        if details.message.is_empty() {
            details.reason.clone()
        } else {
            details.message.clone()
        }
    };
    match why {
        // What was made with this id is in the trash, or somewhere else: another needs another id.
        Why::IdUsed(_) => Refusal::IdUsed,
        Why::Trashed(_) | Why::Outside(_) | Why::Gone if is_new => Refusal::IdUsed,
        Why::Changed(_)
        | Why::Trashed(_)
        | Why::Outside(_)
        | Why::Gone
        | Why::ParentGone
        | Why::SeveralParents(_)
        | Why::NotEmpty
        | Why::TookAlong(_) => Refusal::Changed,
        Why::NameTaken(_) => Refusal::NameTaken,
        Why::ContentsHidden => Refusal::NoPermission(
            "You don't have access to what is in this folder on Google Drive.".to_owned(),
        ),
        Why::Root => Refusal::Rejected("Google Drive's top folder stays as it is.".to_owned()),
        Why::NotAllowed(details) => Refusal::NoPermission(said(&details)),
        Why::QuotaFull => Refusal::QuotaFull,
        Why::TooManyItems => Refusal::TooManyItems,
        Why::TooDeep => Refusal::Rejected(
            "The folder is as deep below the top as Google Drive allows.".to_owned(),
        ),
        Why::TooLarge => Refusal::TooLarge,
        Why::LocalChanged => Refusal::LocalChanged,
        Why::Rejected(details) => Refusal::Rejected(said(&details)),
        _ => Refusal::Rejected("Google Drive refuses it.".to_owned()),
    }
}

/// An upload's error: what concerns the file here alone is a refusal.
fn not_sent(error: provider::Error) -> Result<Wrote, DriveError> {
    match error {
        provider::Error::Local { source, .. } => {
            Ok(Wrote::Refused(Refusal::Unreadable(source.to_string())))
        }
        error => Err(failure(error)),
    }
}

/// The page of the document `file`, when it is the one with the hash it names. Which of the few forms its
/// address has follows from the hash, so nobody need be asked.
fn page_of(file: &Known) -> Option<String> {
    let id = provider::ItemId::new(file.id.as_str()).ok()?;
    let name = googles_name(file.kind, file.name.as_deref()?);
    let wanted = file.hash.as_deref()?;
    [
        provider::NativeKind::Document,
        provider::NativeKind::Spreadsheet,
        provider::NativeKind::Presentation,
        provider::NativeKind::Other,
    ]
    .into_iter()
    .map(|kind| provider::link_file_content(kind, &id, name.as_str()))
    .find(|page| provider::Md5Hash::of(page.as_bytes()).to_string() == wanted)
}

impl ContentHash for provider::Md5Hasher {
    fn update(&mut self, piece: &[u8]) {
        provider::Md5Hasher::update(self, piece);
    }

    fn finish(self) -> String {
        provider::Md5Hasher::finish(&self).to_string()
    }
}

impl PartialDownload for provider::Partial {
    type Hash = provider::Md5Hasher;

    fn from_written(written: Self::Hash) -> Self {
        provider::Partial::from_written(written)
    }

    fn received(&self) -> u64 {
        provider::Partial::received(self)
    }

    fn can_continue(&self) -> bool {
        provider::Partial::can_continue(self)
    }
}

fn not_fetched(error: provider::DownloadError) -> FetchError {
    use provider::{DownloadError as Why, Refusal};
    match error {
        Why::Cancelled => FetchError::Cancelled,
        Why::Changed { .. }
        | Why::Gone
        | Why::Outside
        | Why::Refused {
            refusal: Refusal::NotAFile,
            ..
        } => FetchError::Changed,
        Why::Refused { refusal, .. } => match refusal {
            Refusal::Abusive => FetchError::Malware,
            Refusal::NotAllowed => FetchError::NotOffered,
            Refusal::QuotaExceeded => FetchError::TooOften,
            _ => FetchError::Refused,
        },
        Why::ContentDiffers => FetchError::Differs { try_later: false },
        Why::PartialUnusable => FetchError::StartAgain,
        Why::Interrupted => FetchError::Interrupted,
        Why::Write(_) => FetchError::Write,
        Why::Provider(error) => FetchError::Drive(failure(error)),
        _ => FetchError::Drive(DriveError::Failed("an unknown answer".to_owned())),
    }
}

impl Drive for GoogleDrive {
    type Hash = provider::Md5Hasher;
    type Partial = provider::Partial;

    fn service(&self) -> &'static str {
        "Google Drive"
    }

    /// Google takes any text for a name.
    fn takes_name(&self, name: &[u8], _: bool, _: bool) -> bool {
        std::str::from_utf8(name).is_ok()
    }

    /// Two names are one only when they are the same.
    fn name_key(&self, name: &str) -> String {
        name.to_owned()
    }

    fn names_repeat(&self) -> bool {
        true
    }

    fn page_limit(&self) -> Option<usize> {
        Some(provider::MAX_LINK_FILE)
    }

    fn page_in(&self, content: &[u8]) -> Option<ItemId> {
        match provider::read_link_file(content) {
            provider::LinkCheck::Ours(target) => id(&target.id).ok(),
            provider::LinkCheck::Edited | provider::LinkCheck::Other => None,
        }
    }

    fn fits_page(&self, name: &[u8]) -> bool {
        std::str::from_utf8(name).is_ok_and(|name| provider::document_name(name).is_some())
    }

    fn trashes_each(&self) -> bool {
        true
    }

    fn is_library(&self) -> bool {
        false
    }

    /// Never asked: it is no library.
    fn reach(&self) -> impl Future<Output = Result<(), DriveError>> + Send {
        std::future::ready(Ok(()))
    }

    /// Nor this: nothing is checked out.
    fn is_checked_out(
        &self,
        _: &ItemId,
    ) -> impl Future<Output = Result<Option<bool>, DriveError>> + Send {
        std::future::ready(Ok(Some(false)))
    }

    /// Nor this.
    fn check_in(&self, _: &ItemId) -> impl Future<Output = Result<CheckIn, DriveError>> + Send {
        std::future::ready(Ok(CheckIn::Done))
    }

    fn hides_lost_access(&self) -> bool {
        true
    }

    fn can_overtake(&self) -> bool {
        true
    }

    async fn ask(&self, item: &ItemId) -> Result<Answer, DriveError> {
        let id = provider_id(item)?;
        match self.drive.item(&id).await.map_err(failure)? {
            provider::ItemAnswer::Present(item) => present(&item).map(Answer::Item),
            // Whether with a folder above it Google says only in its change log.
            provider::ItemAnswer::Trashed(item) => trashed(&item, None).map(Answer::Item),
            provider::ItemAnswer::Outside(item) => outside(&item).map(Answer::Item),
            provider::ItemAnswer::Gone => Ok(Answer::NotFound),
        }
        .map_err(unusable)
    }

    async fn fetch<W>(
        &self,
        Wanted { file, .. }: &Wanted,
        partial: &mut provider::Partial,
        writer: &mut W,
        mut progress: impl FnMut(u64) + Send,
        cancel: impl Future<Output = ()> + Send,
    ) -> Result<Fetched, FetchError>
    where
        W: AsyncWrite + Unpin + Send,
    {
        if file.kind.is_some_and(ItemKind::is_page) {
            let page = page_of(file).ok_or(FetchError::Changed)?;
            if partial.received() > 0 {
                return Err(FetchError::StartAgain);
            }
            let written = writer.write_all(page.as_bytes()).await;
            written.map_err(|_| FetchError::Write)?;
            progress(page.len() as u64);
            return Ok(Fetched {
                size: page.len() as u64,
                hash: provider::Md5Hash::of(page.as_bytes()).to_string(),
            });
        }
        let id = provider_id(&file.id)?;
        let version = file_version(file);
        self.drive
            .download(
                &id,
                &version,
                partial,
                writer,
                |so_far: provider::Progress| progress(so_far.received),
                cancel,
            )
            .await
            .map(|done| Fetched {
                size: done.size,
                hash: done.hash.to_string(),
            })
            .map_err(not_fetched)
    }

    async fn children(&self, folder: &ItemId) -> Result<Option<Vec<DeltaItem>>, DriveError> {
        let folder = provider_id(folder)?;
        let mut found = Vec::new();
        let mut next: Option<provider::Cursor> = None;
        loop {
            let page = match self.drive.children_page(&folder, next.as_ref()).await {
                Ok(page) => page,
                Err(provider::Error::Provider { details }) if details.http_status == Some(404) => {
                    // The page alone is no proof: the folder's own answer is.
                    return match self.drive.item(&folder).await.map_err(failure)? {
                        provider::ItemAnswer::Gone | provider::ItemAnswer::Trashed(_) => Ok(None),
                        _ => Err(DriveError::Failed(
                            "a folder that is there cannot be listed".to_owned(),
                        )),
                    };
                }
                Err(error) => return Err(failure(error)),
            };
            for item in &page.items {
                found.push(present(item).map_err(unusable)?);
            }
            for item in &page.outside {
                found.push(outside(item).map_err(unusable)?);
            }
            match page.next {
                Some(more) => next = Some(more),
                None => return Ok(Some(found)),
            }
        }
    }

    async fn new_id(&self) -> Result<Option<ItemId>, DriveError> {
        let ids = self.drive.account().new_ids(1).await.map_err(failure)?;
        let new = ids.first().ok_or_else(|| {
            DriveError::Failed("Google Drive gave no id for a new item.".to_owned())
        })?;
        id(new).map(Some).map_err(unusable)
    }

    async fn create_folder(&self, to: &Place, id: Option<&ItemId>) -> Result<Wrote, DriveError> {
        let id = provider_id(id.ok_or_else(no_id)?)?;
        let done = self.drive.create_folder(&id, &destination(to)?).await;
        wrote(done.map_err(failure)?, true)
    }

    async fn relocate(&self, item: &Known, to: &Relocation) -> Result<Wrote, DriveError> {
        let id = provider_id(&item.id)?;
        let known = known_item(item)?;
        let Some(folder) = to.folder.as_ref().or(item.parent.as_ref()) else {
            return Err(DriveError::Failed("a move to nowhere".to_owned()));
        };
        let is_page = item.kind.is_some_and(ItemKind::is_page);
        let name = match to.name.as_deref() {
            None => known.name.clone(),
            Some(name) if !is_page => provider::Name::new(name),
            Some(name) => match provider::document_name(name) {
                Some(name) => provider::Name::new(name),
                None => return Ok(Wrote::Refused(Refusal::NameNotAllowed(None))),
            },
        };
        let to = provider::Destination {
            parent: provider_id(folder)?,
            name,
        };
        let done = self.drive.relocate(&id, &known, &to).await;
        Ok(match done.map_err(failure)? {
            provider::Written::Done(now) | provider::Written::AlreadyThere(now) => {
                // Its content may be another by now, and goes with it.
                let is_other = known.content.as_ref().is_some_and(|known| {
                    provider::FileVersion::of(&now).is_none_or(|now| !known.same_content(&now))
                });
                if is_other {
                    Wrote::Altered(boxed(&now)?)
                } else {
                    Wrote::Done(boxed(&now)?)
                }
            }
            other => wrote(other, false)?,
        })
    }

    async fn recycle(
        &self,
        item: &Known,
        _: &[Known],
        in_trash: &[ItemId],
    ) -> Result<Recycled, DriveError> {
        let id = provider_id(&item.id)?;
        let known = known_item(item)?;
        let done = self
            .drive
            .trash(&id, &known, &provider_ids(in_trash)?)
            .await;
        self.ended(item, &known, done.map_err(failure)?).await
    }

    async fn look_in_trash(
        &self,
        item: &Known,
        in_trash: &[ItemId],
    ) -> Result<Option<Recycled>, DriveError> {
        let id = provider_id(&item.id)?;
        let known = known_item(item)?;
        let found = self
            .drive
            .look_in_trash(&id, &provider_ids(in_trash)?)
            .await;
        match found.map_err(failure)? {
            Some(written) => self.ended(item, &known, written).await.map(Some),
            None => Ok(None),
        }
    }

    async fn restore(&self, item: &ItemId) -> Result<Restored, DriveError> {
        let id = provider_id(item)?;
        match self.drive.restore(&id).await.map_err(failure)? {
            provider::Written::Done(item) | provider::Written::AlreadyThere(item) => {
                boxed(&item).map(Restored::Done)
            }
            provider::Written::Refused(provider::WriteRefusal::Gone) => Ok(Restored::Gone),
            provider::Written::OtherContent(_) | provider::Written::Refused(_) => Ok(Restored::Not),
        }
    }

    async fn overtaken(
        &self,
        file: &ItemId,
        known: &str,
        ours: &str,
    ) -> Result<Overtaken, DriveError> {
        let id = provider_id(file)?;
        let (Ok(known), Ok(ours)) = (
            provider::RevisionId::new(known),
            provider::RevisionId::new(ours),
        ) else {
            return Ok(Overtaken::NotKnown);
        };
        let said = self.drive.overtaken(&id, &known, &ours).await;
        Ok(match said.map_err(failure)? {
            provider::Overtaken::Nobody => Overtaken::Nobody,
            provider::Overtaken::Versions(_) => Overtaken::Somebody,
            provider::Overtaken::NotKnown => Overtaken::NotKnown,
        })
    }

    async fn upload<S: Source>(
        &self,
        upload: &Upload,
        session: Option<&str>,
        source: &Arc<S>,
        keep: &(dyn Fn(Option<&str>) + Send + Sync),
        sent: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<Wrote, DriveError> {
        let is_new = matches!(upload.to, UploadTo::New { .. });
        let upload = provider_upload(upload)?;
        let source = Arc::new(Reads(Arc::clone(source)));
        let kept: Option<KeptSession> = session.and_then(|text| serde_json::from_str(text).ok());
        let kept = kept.unwrap_or_default();
        let (mut restarts, mut is_stuck) = (kept.restarts, kept.is_stuck);
        let mut open = kept.open(&upload);
        while restarts <= provider::MAX_RESTARTS {
            let mut session = match open.take() {
                Some(session) => session,
                None => match self.drive.start_upload(&upload, &source).await {
                    Ok(provider::UploadStart::Session(session)) => {
                        is_stuck = false;
                        let address = session.url().expose_secret();
                        keep(Some(&kept_session(
                            address,
                            session.record(),
                            restarts,
                            false,
                        )?));
                        *session
                    }
                    Ok(provider::UploadStart::Ended(end)) => return wrote(end, is_new),
                    Err(error) => return not_sent(error),
                },
            };
            let address = session.url().clone();
            let progress = |record: &provider::UploadRecord| {
                // It fails for no value there is.
                if let Ok(text) = kept_session(address.expose_secret(), record, restarts, false) {
                    keep(Some(&text));
                }
                sent(record.sent.size);
            };
            let end = self
                .drive
                .continue_upload(&mut session, &source, &progress)
                .await;
            match end {
                Ok(provider::UploadEnd::Written(end)) => return wrote(end, is_new),
                Ok(provider::UploadEnd::StartAgain) => {}
                // Google takes nothing of what is sent. When that is so again, the session is over.
                Err(provider::Error::InvalidResponse { .. }) if is_stuck => {}
                Err(error @ provider::Error::InvalidResponse { .. }) => {
                    let address = address.expose_secret();
                    let text = kept_session(address, session.record(), restarts, true)?;
                    keep(Some(&text));
                    return not_sent(error);
                }
                Err(error) => return not_sent(error),
            }
            restarts += 1;
            is_stuck = false;
            // Only the count is left of it, also after a restart of the program.
            keep(Some(&text_of(&KeptSession {
                restarts,
                ..KeptSession::default()
            })?));
        }
        keep(None);
        Ok(Wrote::Refused(Refusal::KeepsEnding))
    }
}

fn no_id() -> DriveError {
    DriveError::Failed("a new item needs an id".to_owned())
}

fn provider_upload(upload: &Upload) -> Result<provider::Upload, DriveError> {
    let hash = upload.hash.parse::<provider::Md5Hash>();
    let hash = hash.map_err(|_| DriveError::Failed("a hash cannot be used".to_owned()))?;
    Ok(provider::Upload {
        to: match &upload.to {
            UploadTo::New { place, id } => provider::UploadTo::New {
                id: provider_id(id.as_ref().ok_or_else(no_id)?)?,
                to: destination(place)?,
            },
            UploadTo::Replace(item) => provider::UploadTo::Replace {
                item: provider_id(&item.id)?,
                known: known_item(item)?,
            },
        },
        content: provider::FileContent {
            size: upload.size,
            hash,
        },
        modified: upload
            .modified_ms
            .and_then(provider::Timestamp::from_unix_millis),
        mime_type: None,
    })
}

/// What has to be kept of an upload session, and how often this content was started again. The address
/// is a right to write the file for anybody who has it, so this has no `Debug`.
#[derive(Default, Serialize, Deserialize)]
struct KeptSession {
    /// `None` when there is no session, only the count.
    address: Option<String>,
    sent: (u64, String),
    sending: (u64, String),
    restarts: u32,
    /// Google took nothing of what was sent the last time.
    is_stuck: bool,
}

impl KeptSession {
    /// The session, for `upload`; `None` when there is none.
    fn open(self, upload: &provider::Upload) -> Option<provider::UploadSession> {
        let content = |(size, hash): (u64, String)| {
            Some(provider::FileContent {
                size,
                hash: hash.parse().ok()?,
            })
        };
        let record = provider::UploadRecord {
            upload: upload.clone(),
            sent: content(self.sent)?,
            sending: content(self.sending)?,
        };
        let address = provider::SessionUrl::new(self.address?).ok()?;
        Some(provider::UploadSession::stored(address, record))
    }
}

fn kept_session(
    address: &str,
    record: &provider::UploadRecord,
    restarts: u32,
    is_stuck: bool,
) -> Result<String, DriveError> {
    let content = |content: &provider::FileContent| (content.size, content.hash.to_string());
    text_of(&KeptSession {
        address: Some(address.to_owned()),
        sent: content(&record.sent),
        sending: content(&record.sending),
        restarts,
        is_stuck,
    })
}

fn text_of(kept: &KeptSession) -> Result<String, DriveError> {
    serde_json::to_string(kept)
        .map_err(|_| DriveError::Failed("an upload cannot be kept".to_owned()))
}

/// The engine's source as the provider reads it.
struct Reads<S>(Arc<S>);

impl<S: Source> provider::UploadSource for Reads<S> {
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()> {
        self.0.read_exact_at(buffer, offset)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_that_is_replaced_is_no_fault_of_the_file() {
        assert_eq!(failure(provider::Error::Aborted), DriveError::Offline);
    }

    fn document(name: &str, page: &str) -> Known {
        Known {
            id: ItemId::new("DOC").unwrap(),
            kind: Some(ItemKind::Document),
            parent: Some(ItemId::new("b").unwrap()),
            also_in: Vec::new(),
            name: Some(name.to_owned()),
            etag: None,
            ctag: None,
            size: Some(page.len() as u64),
            hash: Some(provider::Md5Hash::of(page.as_bytes()).to_string()),
            modified_ms: Some(5),
        }
    }

    #[test]
    fn a_page_is_made_again_from_what_the_database_has() {
        let id = provider::ItemId::new("DOC").unwrap();
        for kind in [
            provider::NativeKind::Document,
            provider::NativeKind::Spreadsheet,
            provider::NativeKind::Presentation,
            provider::NativeKind::Form,
            provider::NativeKind::Encrypted,
            provider::NativeKind::Other,
        ] {
            let page = provider::link_file_content(kind, &id, "Plan <1>");
            let made = page_of(&document("Plan <1>.html", &page));
            assert_eq!(made.as_deref(), Some(page.as_str()), "{kind:?}");
            // It was renamed since.
            assert_eq!(page_of(&document("Other.html", &page)), None);
        }
    }

    #[test]
    fn a_document_is_known_to_google_by_its_own_name() {
        let known = known_item(&document("a.html.html", "")).unwrap();
        assert_eq!(known.name.as_str(), "a.html");
        assert!(known.content.is_none());
        let file = Known {
            kind: Some(ItemKind::File),
            ..document("a.html", "")
        };
        assert_eq!(known_item(&file).unwrap().name.as_str(), "a.html");
    }

    #[test]
    fn all_folders_of_an_item_are_named_in_the_order_google_gives() {
        let item = Known {
            also_in: vec![ItemId::new("c").unwrap(), ItemId::new("a").unwrap()],
            ..document("a.html", "")
        };
        let provider::Placement::InSeveral(folders) = known_item(&item).unwrap().placement else {
            panic!("it is in several");
        };
        let folders: Vec<&str> = folders.iter().map(provider::ItemId::as_str).collect();
        assert_eq!(folders, ["a", "b", "c"]);
    }

    #[test]
    fn only_the_count_is_left_of_a_session_that_ended() {
        let upload = provider::Upload {
            to: provider::UploadTo::New {
                id: provider::ItemId::new("new").unwrap(),
                to: provider::Destination {
                    parent: provider::ItemId::new("b").unwrap(),
                    name: provider::Name::new("a"),
                },
            },
            content: provider::FileContent::of(b"abc"),
            modified: None,
            mime_type: None,
        };
        let text = text_of(&KeptSession {
            restarts: 2,
            ..KeptSession::default()
        })
        .unwrap();
        let kept: KeptSession = serde_json::from_str(&text).unwrap();
        assert_eq!(kept.restarts, 2);
        assert!(kept.open(&upload).is_none());
    }
}
