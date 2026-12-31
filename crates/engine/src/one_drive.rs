//! OneDrive as the engine's [`Drive`], through `crates/onedrive`.

use std::{
    future::Future,
    io,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use asya_drive_local::Name;
use asya_drive_onedrive as provider;
use asya_drive_state::{
    Answer, DeltaItem, InvalidValue, ItemId, ItemKind, RemoteEntry, UnusableItem, UnusableReason,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWrite;

use crate::drive::{
    CheckIn, ContentHash, Drive, DriveError, FetchError, Fetched, Known, Overtaken,
    PartialDownload, Place, Recycled, Refusal, Relocation, Restored, Source, Upload, UploadProblem,
    UploadTo, Wanted, Wrote, holds_only,
};

/// How long a request to delete a folder may count on the look into it.
const LOOK_COUNTS: Duration = Duration::from_secs(30);
/// How often a folder is looked into before its deletion is left for later.
const LAST_LOOKS: usize = 3;

/// A drive of a Microsoft account.
#[derive(Debug, Clone)]
pub struct OneDrive {
    graph: provider::Graph,
    drive: provider::DriveId,
    /// Its names follow the rules of a library.
    has_library_names: bool,
    is_a_sites: bool,
}

impl OneDrive {
    /// The drive `drive`, reached as `graph` is signed in.
    #[must_use]
    pub fn new(graph: provider::Graph, drive: provider::DriveId) -> Self {
        Self {
            graph,
            drive,
            has_library_names: false,
            is_a_sites: false,
        }
    }

    /// Whether it is one of a work or school account: then it is a `SharePoint` library, which forbids
    /// one more name at its top.
    #[must_use]
    pub fn in_library(self, is_library: bool) -> Self {
        Self {
            has_library_names: is_library,
            ..self
        }
    }

    /// It is a library of a `SharePoint` site, which others share, and not the account's own drive
    /// ([`Drive::is_library`]).
    #[must_use]
    pub fn of_a_site(self) -> Self {
        Self {
            has_library_names: true,
            is_a_sites: true,
            ..self
        }
    }

    /// The request that deletes `id`, without a look into it.
    async fn recycle_now(
        &self,
        id: &provider::ItemId,
        known: &provider::KnownVersion,
    ) -> Result<Recycled, DriveError> {
        let done = self
            .graph
            .recycle(&self.drive, id, known)
            .await
            .map_err(failure)?;
        Ok(match done {
            provider::Recycled::Done | provider::Recycled::AlreadyGone => Recycled::Done,
            provider::Recycled::Refused(why) => Recycled::Refused(refusal(why)),
        })
    }
}

/// Deletes `item` with `request`. A folder's version does not say that something was put into it, so
/// every folder is looked into again directly before the request: what came since the caller looked
/// stays.
///
/// What comes in the short time between that look and the request goes to the recycle bin with the
/// folder; Graph has no request that would prevent it. So a request that takes long, waiting for the
/// drive or trying again, is given up, and there is another look before the next one.
pub(crate) async fn look_and_recycle<D, F>(
    drive: &D,
    item: &Known,
    contents: &[Known],
    request: impl Fn() -> F,
) -> Result<Recycled, DriveError>
where
    D: Drive,
    F: Future<Output = Result<Recycled, DriveError>>,
{
    if item.kind != Some(ItemKind::Folder) {
        return request().await;
    }
    for _ in 0..LAST_LOOKS {
        if !holds_only(drive, item, contents).await? {
            return Ok(Recycled::HoldsMore);
        }
        if let Ok(end) = tokio::time::timeout(LOOK_COUNTS, request()).await {
            return end;
        }
    }
    Err(DriveError::Failed(
        "OneDrive did not answer in time.".to_owned(),
    ))
}

/// Whether `OneDrive` takes a name, `at_library_top` directly at the top of a `SharePoint` library.
pub(crate) fn takes_name(name: &[u8], is_folder: bool, at_library_top: bool) -> bool {
    let what = if is_folder {
        provider::NameFor::Folder
    } else {
        provider::NameFor::File
    };
    if at_library_top {
        provider::check_name_at_library_root(name, what).is_ok()
    } else {
        provider::check_name(name, what).is_ok()
    }
}

/// `OneDrive` takes names for one that differ only in capitals, or in how a letter is composed.
pub(crate) fn name_key(name: &str) -> String {
    Name::from_disk(name)
        .ok()
        .and_then(|name| name.clash_key())
        .unwrap_or_else(|| name.to_owned())
}

impl ContentHash for provider::QuickXorHasher {
    fn update(&mut self, piece: &[u8]) {
        provider::QuickXorHasher::update(self, piece);
    }

    fn finish(self) -> String {
        provider::QuickXorHasher::finish(&self).to_string()
    }
}

impl PartialDownload for provider::Partial {
    type Hash = provider::QuickXorHasher;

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

fn failure(error: provider::Error) -> DriveError {
    match error {
        // Another session of the account takes over, and nothing is wrong with what was asked for.
        provider::Error::Offline { .. } | provider::Error::Aborted => DriveError::Offline,
        provider::Error::Throttled { retry_after } => DriveError::Throttled(retry_after),
        provider::Error::SignInAgain { .. } | provider::Error::AccountMismatch => {
            DriveError::SignInAgain
        }
        other => DriveError::Failed(other.to_string()),
    }
}

fn unusable_id(_: impl std::error::Error) -> DriveError {
    DriveError::Failed("an id cannot be used".to_owned())
}

impl Drive for OneDrive {
    type Hash = provider::QuickXorHasher;
    type Partial = provider::Partial;

    fn service(&self) -> &'static str {
        "OneDrive"
    }

    fn takes_name(&self, name: &[u8], is_folder: bool, at_top: bool) -> bool {
        takes_name(name, is_folder, at_top && self.has_library_names)
    }

    fn name_key(&self, name: &str) -> String {
        name_key(name)
    }

    /// The names in a folder are unique.
    fn names_repeat(&self) -> bool {
        false
    }

    /// Everything it lists as a file has content.
    fn page_limit(&self) -> Option<usize> {
        None
    }

    fn page_in(&self, _: &[u8]) -> Option<ItemId> {
        None
    }

    fn fits_page(&self, _: &[u8]) -> bool {
        true
    }

    /// A folder goes with what is in it, in one request that says what that was.
    fn trashes_each(&self) -> bool {
        false
    }

    /// What is gone from the account's own drive was deleted, and of a site's library each item is asked for.
    fn hides_lost_access(&self) -> bool {
        false
    }

    fn is_library(&self) -> bool {
        self.is_a_sites
    }

    async fn reach(&self) -> Result<(), DriveError> {
        match self.graph.library(&self.drive).await.map_err(failure)? {
            provider::Found::There(_) => Ok(()),
            provider::Found::NoAccess => Err(DriveError::LibraryClosed),
            // What Graph says is no library any more is as good as gone. An answer that was not understood is an error.
            provider::Found::Nothing | provider::Found::SomethingElse => {
                Err(DriveError::LibraryNotFound)
            }
        }
    }

    async fn is_checked_out(&self, item: &ItemId) -> Result<Option<bool>, DriveError> {
        let id = provider_id(item)?;
        let said = self.graph.publication(&self.drive, &id).await;
        Ok(said.map_err(failure)?.and_then(|said| is_out(said.level)))
    }

    async fn check_in(&self, item: &ItemId) -> Result<CheckIn, DriveError> {
        let id = provider_id(item)?;
        let done = self.graph.check_in(&self.drive, &id).await;
        Ok(match done.map_err(failure)? {
            provider::CheckedIn::Done | provider::CheckedIn::AlreadyIn => CheckIn::Done,
            provider::CheckedIn::Refused(provider::WriteRefusal::Gone) => CheckIn::Gone,
            provider::CheckedIn::Refused(why) => CheckIn::Refused(match refusal(why) {
                Refusal::NoPermission(what) | Refusal::Rejected(what) => Some(what),
                _ => None,
            }),
            _ => CheckIn::Refused(None),
        })
    }

    /// `If-Match` refuses to replace a version nobody here knows.
    fn can_overtake(&self) -> bool {
        false
    }

    async fn ask(&self, item: &ItemId) -> Result<Answer, DriveError> {
        let id = provider::ItemId::new(item.as_str()).map_err(unusable_id)?;
        let answer = match self.graph.item(&self.drive, &id).await {
            Err(provider::Error::Provider { details })
                if self.is_a_sites && details.http_status == Some(403) =>
            {
                return Err(DriveError::NoAccess(details.code));
            }
            answer => answer.map_err(failure)?,
        };
        match answer {
            provider::ItemAnswer::Gone(_) => Ok(Answer::NotFound),
            provider::ItemAnswer::Present(item) => {
                entry(*item).map(|entry| Answer::Item(DeltaItem::Present(entry)))
            }
            provider::ItemAnswer::Unusable(item) => unusable_item(*item).map(Answer::Item),
        }
        .map_err(unusable_id)
    }

    async fn fetch<W>(
        &self,
        file: &Wanted,
        partial: &mut provider::Partial,
        writer: &mut W,
        mut progress: impl FnMut(u64) + Send,
        cancel: impl Future<Output = ()> + Send,
    ) -> Result<Fetched, FetchError>
    where
        W: AsyncWrite + Unpin + Send,
    {
        let id = provider_id(&file.file.id)?;
        let version = file_version(&file.file);
        let held = file.held.as_deref();
        let wanted = provider::RemoteFile {
            drive: &self.drive,
            item: &id,
            version: &version,
            held: held.and_then(|hash| provider::QuickXorHash::parse(hash).ok()),
        };
        self.graph
            .download(
                wanted,
                partial,
                writer,
                |so_far| progress(so_far.received),
                cancel,
            )
            .await
            .map(|done| Fetched {
                size: done.size,
                hash: done.hash.to_string(),
            })
            .map_err(|error| match error {
                provider::DownloadError::Cancelled => FetchError::Cancelled,
                provider::DownloadError::Changed { .. } | provider::DownloadError::Gone => {
                    FetchError::Changed
                }
                provider::DownloadError::Refused { .. } => FetchError::Refused,
                provider::DownloadError::ContentDiffers { try_later, .. } => {
                    FetchError::Differs { try_later }
                }
                provider::DownloadError::PartialUnusable => FetchError::StartAgain,
                provider::DownloadError::Write(_) => FetchError::Write,
                provider::DownloadError::Interrupted => FetchError::Interrupted,
                provider::DownloadError::Provider(error) => FetchError::Drive(failure(error)),
                _ => FetchError::Drive(DriveError::Failed("an unknown answer".to_owned())),
            })
    }

    async fn children(&self, folder: &ItemId) -> Result<Option<Vec<DeltaItem>>, DriveError> {
        let id = provider_id(folder)?;
        let mut found = Vec::new();
        let mut link: Option<provider::GraphLink> = None;
        loop {
            let from = match &link {
                None => provider::ChildrenFrom::Folder(&id),
                Some(link) => provider::ChildrenFrom::Link(link),
            };
            let page = match self.graph.children_page(&self.drive, from).await {
                Ok(page) => page,
                Err(provider::Error::Provider { details }) if details.http_status == Some(404) => {
                    // The page alone is no proof: the item's own answer is.
                    let answer = self.graph.item(&self.drive, &id).await.map_err(failure)?;
                    return match answer {
                        provider::ItemAnswer::Gone(_) => Ok(None),
                        _ => Err(DriveError::Failed(
                            "a folder that is there cannot be listed".to_owned(),
                        )),
                    };
                }
                Err(error) => return Err(failure(error)),
            };
            for item in page.items {
                found.push(DeltaItem::Present(entry(item).map_err(unusable_id)?));
            }
            for item in page.unusable {
                found.push(unusable_item(item).map_err(unusable_id)?);
            }
            match page.next {
                Some(next) => link = Some(next),
                None => return Ok(Some(found)),
            }
        }
    }

    /// The drive chooses them.
    fn new_id(&self) -> impl Future<Output = Result<Option<ItemId>, DriveError>> + Send {
        std::future::ready(Ok(None))
    }

    async fn create_folder(&self, to: &Place, _: Option<&ItemId>) -> Result<Wrote, DriveError> {
        let Some(to) = destination(to)? else {
            return Ok(Wrote::Refused(Refusal::NameNotAllowed(None)));
        };
        wrote(
            self.graph
                .create_folder(&self.drive, &to)
                .await
                .map_err(failure)?,
        )
    }

    async fn relocate(&self, item: &Known, to: &Relocation) -> Result<Wrote, DriveError> {
        let id = provider_id(&item.id)?;
        let known = known_version(item)?;
        let name = match to.name.as_deref().map(provider::ItemName::new) {
            Some(Err(_)) => return Ok(Wrote::Refused(Refusal::NameNotAllowed(None))),
            Some(Ok(name)) => Some(name),
            None => None,
        };
        let folder = to.folder.as_ref().map(provider_id).transpose()?;
        let relocation = match (folder, name) {
            (None, Some(name)) => provider::Relocation::Rename(name),
            (Some(folder), None) => provider::Relocation::Move(folder),
            (Some(parent), Some(name)) => {
                provider::Relocation::MoveAndRename(provider::Destination { parent, name })
            }
            (None, None) => return Err(DriveError::Failed("a move to nowhere".to_owned())),
        };
        let what = if item.kind == Some(ItemKind::Folder) {
            provider::NameFor::Folder
        } else {
            provider::NameFor::File
        };
        let done = self
            .graph
            .relocate(&self.drive, &id, &known, &relocation, what)
            .await
            .map_err(failure)?;
        Ok(match done {
            provider::Relocated::Done(item) | provider::Relocated::AlreadyThere(item) => {
                Wrote::Done(boxed(*item)?)
            }
            provider::Relocated::OtherContent(item) => Wrote::Altered(boxed(*item)?),
            provider::Relocated::Misplaced { name, .. } => Wrote::Refused(misplaced(name)),
            provider::Relocated::Refused(why) => Wrote::Refused(refusal(why)),
        })
    }

    /// A folder goes to `OneDrive`'s recycle bin with what is in it, as one entry of it.
    async fn recycle(
        &self,
        item: &Known,
        contents: &[Known],
        _: &[ItemId],
    ) -> Result<Recycled, DriveError> {
        let id = provider_id(&item.id)?;
        let known = known_version(item)?;
        look_and_recycle(self, item, contents, || self.recycle_now(&id, &known)).await
    }

    /// Never asked: it does not trash each by itself.
    fn look_in_trash(
        &self,
        _: &Known,
        _: &[ItemId],
    ) -> impl Future<Output = Result<Option<Recycled>, DriveError>> + Send {
        std::future::ready(Ok(None))
    }

    /// Nor this.
    fn restore(&self, _: &ItemId) -> impl Future<Output = Result<Restored, DriveError>> + Send {
        std::future::ready(Ok(Restored::Not))
    }

    /// Nor this: no version is overtaken.
    fn overtaken(
        &self,
        _: &ItemId,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<Overtaken, DriveError>> + Send {
        std::future::ready(Ok(Overtaken::Nobody))
    }

    async fn upload<S: Source>(
        &self,
        upload: &Upload,
        session: Option<&str>,
        source: &Arc<S>,
        keep: &(dyn Fn(Option<&str>) + Send + Sync),
        sent: &(dyn Fn(u64) + Send + Sync),
    ) -> Result<Wrote, DriveError> {
        let hash = provider::QuickXorHash::parse(&upload.hash)
            .map_err(|_| DriveError::Failed("a hash cannot be used".to_owned()))?;
        let to = match &upload.to {
            UploadTo::New { place, .. } => match destination(place)? {
                Some(to) => provider::UploadTo::New(to),
                None => return Ok(Wrote::Refused(Refusal::NameNotAllowed(None))),
            },
            UploadTo::Replace(item) => provider::UploadTo::Replace {
                item: provider_id(&item.id)?,
                known: known_version(item)?,
            },
        };
        let upload = provider::Upload {
            to,
            content: provider::FileContent {
                size: upload.size,
                hash,
            },
            modified: upload
                .modified_ms
                .and_then(provider::Timestamp::from_unix_millis),
        };
        let source = Arc::new(Reads(Arc::clone(source)));
        let mut session = session.and_then(|text| self.go_on_with(text, &upload));
        for _ in 0..SESSIONS {
            let mut open = match session.take() {
                Some(open) => open,
                None => match self.graph.start_upload(&self.drive, &upload).await {
                    Ok(provider::UploadStart::Session(open)) => {
                        let address = open.url().expose_secret();
                        keep(Some(&kept_session(address, open.record())?));
                        *open
                    }
                    Ok(provider::UploadStart::Ended(end)) => {
                        return self.without_session(&upload, &source, end).await;
                    }
                    Err(error) => return not_sent(error),
                },
            };
            let address = open.url().clone();
            let progress = |record: &provider::UploadRecord| {
                // It fails for no value there is.
                if let Ok(text) = kept_session(address.expose_secret(), record) {
                    keep(Some(&text));
                }
                sent(record.sent.size);
            };
            match self
                .graph
                .continue_upload(&mut open, &source, &progress)
                .await
            {
                Ok(provider::UploadEnd::Written(end)) => {
                    if matches!(
                        end,
                        provider::Written::Refused(provider::WriteRefusal::NoSession)
                    ) {
                        keep(None);
                    }
                    return self.without_session(&upload, &source, end).await;
                }
                Ok(provider::UploadEnd::StartAgain) => keep(None),
                Ok(provider::UploadEnd::Later(why)) => return Ok(Wrote::Refused(refusal(why))),
                Err(error) => return not_sent(error),
            }
        }
        Err(DriveError::Failed(
            "OneDrive ended the upload several times.".to_owned(),
        ))
    }
}

/// How many upload sessions one call begins before it leaves the file for later.
const SESSIONS: usize = 3;

/// What has to be kept of an upload session. The address is a right to write the file for anybody
/// who has it, so this has no `Debug`.
#[derive(Serialize, Deserialize)]
struct KeptSession {
    address: String,
    expires: Option<i64>,
    sent: (u64, String),
    sending: (u64, String),
    commits: bool,
}

fn kept_session(address: &str, record: &provider::UploadRecord) -> Result<String, DriveError> {
    let content = |content: &provider::FileContent| (content.size, content.hash.to_string());
    let kept = KeptSession {
        address: address.to_owned(),
        expires: record.expires.map(provider::Timestamp::unix_millis),
        sent: content(&record.sent),
        sending: content(&record.sending),
        commits: record.commits,
    };
    serde_json::to_string(&kept)
        .map_err(|_| DriveError::Failed("an upload cannot be kept".to_owned()))
}

/// The engine's source as the provider reads it.
struct Reads<S>(Arc<S>);

impl<S: Source> provider::UploadSource for Reads<S> {
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()> {
        self.0.read_exact_at(buffer, offset)
    }
}

impl OneDrive {
    /// The session `text` tells of, for `upload`; `None` when it cannot be read or is over.
    fn go_on_with(&self, text: &str, upload: &provider::Upload) -> Option<provider::UploadSession> {
        let kept: KeptSession = serde_json::from_str(text).ok()?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        if kept
            .expires
            .is_some_and(|expires| i64::try_from(now.as_millis()).is_ok_and(|now| expires <= now))
        {
            return None;
        }
        let content = |(size, hash): (u64, String)| {
            let hash = provider::QuickXorHash::parse(&hash).ok()?;
            Some(provider::FileContent { size, hash })
        };
        let record = provider::UploadRecord {
            drive: self.drive.clone(),
            upload: upload.clone(),
            expires: kept.expires.and_then(provider::Timestamp::from_unix_millis),
            sent: content(kept.sent)?,
            sending: content(kept.sending)?,
            commits: kept.commits,
        };
        let address = provider::UploadUrl::new(kept.address).ok()?;
        Some(provider::UploadSession::stored(address, record))
    }

    /// `end`, or what comes of sending the file in one request when that is what is left.
    async fn without_session<S: Source>(
        &self,
        upload: &provider::Upload,
        source: &Arc<Reads<S>>,
        end: provider::Written,
    ) -> Result<Wrote, DriveError> {
        let has_none = matches!(
            end,
            provider::Written::Refused(provider::WriteRefusal::NoSession)
        );
        if !has_none || upload.content.size > provider::SMALL_UPLOAD_MAX {
            return uploaded(end, self.is_a_sites);
        }
        match self.graph.upload_small(&self.drive, upload, source).await {
            Ok(end) => uploaded(end, self.is_a_sites),
            Err(error) => not_sent(error),
        }
    }
}

/// An upload's error: what concerns this file alone is a refusal.
fn not_sent(error: provider::Error) -> Result<Wrote, DriveError> {
    if matches!(error, provider::Error::UploadPermission { .. }) {
        // Without Microsoft's own words, which can quote an address.
        let said = error.details();
        tracing::info!(
            code = ?error.code(),
            status = ?said.and_then(|said| said.http_status),
            numbers = ?said.map(|said| &said.error_codes),
            "a large file needs a permission"
        );
    }
    match error {
        provider::Error::UploadPermission { problem, .. } => {
            let (problem, text) = match problem {
                provider::UploadProblem::ConsentMissing => (
                    UploadProblem::NotAgreed,
                    "You have not allowed Asya Drive yet to upload files larger than 250 MB.",
                ),
                provider::UploadProblem::AdminApproval => (
                    UploadProblem::AdminApproval,
                    "An administrator of your organisation has to allow Asya Drive to upload \
                     files larger than 250 MB.",
                ),
                provider::UploadProblem::NotRegistered => (
                    UploadProblem::NotRegistered,
                    "The app registration that Asya Drive signs in with does not have the \
                     permission for files larger than 250 MB.",
                ),
                provider::UploadProblem::Blocked => (
                    UploadProblem::Blocked,
                    "Your organisation's rules keep Asya Drive from uploading files larger than \
                     250 MB.",
                ),
                _ => (
                    UploadProblem::NotKnown,
                    "Files larger than 250 MB need a permission that Asya Drive does not have.",
                ),
            };
            let text = text.to_owned();
            Ok(Wrote::Refused(Refusal::UploadPermission { problem, text }))
        }
        provider::Error::Local { source, .. } => {
            Ok(Wrote::Refused(Refusal::Unreadable(source.to_string())))
        }
        error => Err(failure(error)),
    }
}

fn provider_id(id: &ItemId) -> Result<provider::ItemId, DriveError> {
    provider::ItemId::new(id.as_str()).map_err(unusable_id)
}

/// `None` when the name is none the drive's API can carry.
fn destination(place: &Place) -> Result<Option<provider::Destination>, DriveError> {
    let parent = provider_id(&place.folder)?;
    Ok(provider::ItemName::new(&place.name)
        .ok()
        .map(|name| provider::Destination { parent, name }))
}

/// The version a download asks for.
fn file_version(file: &Known) -> provider::FileVersion {
    provider::FileVersion {
        size: file.size,
        hash: match file.hash.as_deref().map(provider::QuickXorHash::parse) {
            Some(Ok(hash)) => provider::FileHash::Known(hash),
            Some(Err(_)) => provider::FileHash::Malformed,
            None => provider::FileHash::Missing,
        },
        etag: file.etag.clone(),
        ctag: file.ctag.clone(),
    }
}

fn known_version(known: &Known) -> Result<provider::KnownVersion, DriveError> {
    let hash = known
        .hash
        .as_deref()
        .and_then(|hash| provider::QuickXorHash::parse(hash).ok());
    let content = known
        .size
        .zip(hash)
        .map(|(size, hash)| provider::FileContent { size, hash });
    provider::KnownVersion::new(known.etag.as_deref(), known.ctag.as_deref(), content)
        .map_err(|_| DriveError::Failed("OneDrive gives this item no version.".to_owned()))
}

fn boxed(item: provider::DriveItem) -> Result<Box<RemoteEntry>, DriveError> {
    entry(item).map(Box::new).map_err(unusable_id)
}

fn wrote(written: provider::Written) -> Result<Wrote, DriveError> {
    Ok(match written {
        provider::Written::Done(item) | provider::Written::AlreadyThere(item) => {
            Wrote::Done(boxed(*item)?)
        }
        provider::Written::Altered(item) => Wrote::Altered(boxed(*item)?),
        provider::Written::Misplaced { name, .. } => Wrote::Refused(misplaced(name)),
        provider::Written::Refused(why) => Wrote::Refused(refusal(why)),
    })
}

/// The end of an upload, which in a site's library can leave the file checked out. The answer need not say it.
fn uploaded(written: provider::Written, is_a_sites: bool) -> Result<Wrote, DriveError> {
    let level = match &written {
        provider::Written::Done(item)
        | provider::Written::AlreadyThere(item)
        | provider::Written::Altered(item) => item.publication.as_ref().map(|said| said.level),
        _ => None,
    };
    let stays_out = is_a_sites && level.and_then(is_out) == Some(true);
    Ok(match wrote(written)? {
        Wrote::Done(entry) if stays_out => Wrote::CheckedOut {
            entry,
            is_altered: false,
        },
        Wrote::Altered(entry) if stays_out => Wrote::CheckedOut {
            entry,
            is_altered: true,
        },
        wrote => wrote,
    })
}

/// Whether a file of this level is checked out; `None` when that is not said.
fn is_out(level: provider::PublicationLevel) -> Option<bool> {
    match level {
        provider::PublicationLevel::Published => Some(false),
        provider::PublicationLevel::CheckedOut => Some(true),
        _ => None,
    }
}

fn misplaced(name: Option<provider::ItemName>) -> Refusal {
    Refusal::Misplaced(name.map(|name| name.as_str().to_owned()))
}

fn refusal(why: provider::WriteRefusal) -> Refusal {
    use provider::WriteRefusal as Why;
    let said = |details: &provider::ProviderDetails| {
        if details.message.is_empty() {
            details.code.clone()
        } else {
            details.message.clone()
        }
    };
    match why {
        Why::Changed { .. } | Why::Gone | Why::ParentGone => Refusal::Changed,
        Why::NameTaken { .. } => Refusal::NameTaken,
        Why::NameNotAllowed(problem) => {
            Refusal::NameNotAllowed(problem.map(|problem| problem.to_string()))
        }
        Why::PathTooLong => Refusal::PathTooLong,
        Why::TooLarge => Refusal::TooLarge,
        Why::TooManyItems => Refusal::TooManyItems,
        Why::QuotaFull => Refusal::QuotaFull,
        Why::NoPermission(details) => Refusal::NoPermission(said(&details)),
        Why::Locked => Refusal::Locked,
        Why::Malware => Refusal::Malware,
        Why::LocalChanged => Refusal::LocalChanged,
        Why::NoSession => Refusal::NoSession,
        Why::Rejected(details) => Refusal::Rejected(said(&details)),
        _ => Refusal::Rejected("OneDrive refuses it.".to_owned()),
    }
}

fn id(id: &provider::ItemId) -> Result<ItemId, InvalidValue> {
    ItemId::new(id.as_str())
}

fn entry(item: provider::DriveItem) -> Result<RemoteEntry, InvalidValue> {
    let kind = match &item.kind {
        provider::ItemKind::Root => ItemKind::Root,
        provider::ItemKind::Folder { .. } => ItemKind::Folder,
        provider::ItemKind::File { .. } => ItemKind::File,
        provider::ItemKind::Package { .. } => ItemKind::Package,
        provider::ItemKind::Shortcut(_) => ItemKind::Shortcut,
        _ => ItemKind::Unknown,
    };
    Ok(RemoteEntry {
        id: id(&item.id)?,
        parent: match &item.parent {
            Some(parent) if kind != ItemKind::Root => Some(id(&parent.id)?),
            _ => None,
        },
        also_in: Vec::new(),
        name: item.name.as_str().to_owned(),
        hash: match &item.kind {
            provider::ItemKind::File { hash, .. } => hash.known().map(|hash| hash.to_string()),
            _ => None,
        },
        kind,
        size: item.size,
        etag: item.etag,
        ctag: item.ctag,
        modified_ms: item.modified.map(provider::Timestamp::unix_millis),
    })
}

fn unusable_item(item: provider::UnusableItem) -> Result<DeltaItem, InvalidValue> {
    Ok(DeltaItem::Unusable(UnusableItem {
        id: id(&item.id)?,
        reason: match item.reason {
            provider::UnusableReason::NoParent => UnusableReason::NoParent,
            provider::UnusableReason::InvalidParent => UnusableReason::InvalidParent,
            provider::UnusableReason::OwnParent => UnusableReason::OwnParent,
            provider::UnusableReason::OtherDrive => UnusableReason::OtherDrive,
            _ => UnusableReason::Name,
        },
        name: item.name,
        parent: item.parent.as_ref().map(id).transpose()?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_that_is_replaced_is_no_fault_of_the_file() {
        assert_eq!(failure(provider::Error::Aborted), DriveError::Offline);
    }

    /// Only a file that is said to be published is taken for one others see.
    #[test]
    fn a_file_counts_as_seen_by_others_only_when_the_drive_says_so() {
        use provider::PublicationLevel as Level;
        assert_eq!(is_out(Level::Published), Some(false));
        assert_eq!(is_out(Level::CheckedOut), Some(true));
        assert_eq!(is_out(Level::Unknown), None);
    }

    /// The window offers another way out of each (DESIGN §22.12), so the code goes along with the words.
    #[test]
    fn what_is_in_the_way_of_a_permission_for_large_files_keeps_its_code() {
        use provider::UploadProblem as Is;
        let mut texts = std::collections::HashSet::new();
        for (is, known) in [
            (Is::ConsentMissing, UploadProblem::NotAgreed),
            (Is::AdminApproval, UploadProblem::AdminApproval),
            (Is::NotRegistered, UploadProblem::NotRegistered),
            (Is::Blocked, UploadProblem::Blocked),
        ] {
            let error = || provider::Error::UploadPermission {
                problem: is,
                details: None,
            };
            let Ok(Wrote::Refused(Refusal::UploadPermission { problem, text })) = not_sent(error())
            else {
                panic!("{is:?} is no refusal");
            };
            assert_eq!(problem, known);
            assert_eq!(problem.code(), Some(error().code()));
            assert!(texts.insert(text), "each says something else");
        }
        assert_eq!(UploadProblem::NotKnown.code(), None);
    }

    #[test]
    fn one_name_more_is_forbidden_at_the_top_of_a_library() {
        for (name, at_library_top, is_taken) in [
            ("Forms", false, true),
            ("Forms", true, false),
            ("forms.txt", true, true),
            ("a:b", false, false),
        ] {
            assert_eq!(
                takes_name(name.as_bytes(), true, at_library_top),
                is_taken,
                "{name}"
            );
        }
    }

    #[test]
    fn capitals_and_composed_letters_make_no_other_name() {
        assert_eq!(name_key("Caf\u{e9}"), name_key("cafe\u{301}"));
        assert_ne!(name_key("a"), name_key("b"));
    }

    #[test]
    fn a_hash_over_pieces_is_the_hash_of_the_whole() {
        let mut hash = provider::QuickXorHasher::default();
        ContentHash::update(&mut hash, b"some ");
        ContentHash::update(&mut hash, b"content");
        let whole = provider::QuickXorHash::of(b"some content").to_string();
        assert_eq!(ContentHash::finish(hash), whole);
    }

    #[test]
    fn a_download_asks_for_the_hash_as_it_was_told() {
        let known = |hash: Option<&str>| Known {
            id: ItemId::new("i").unwrap(),
            kind: Some(ItemKind::File),
            parent: None,
            also_in: Vec::new(),
            name: None,
            etag: Some("e".to_owned()),
            ctag: Some("c".to_owned()),
            size: Some(4),
            hash: hash.map(str::to_owned),
            modified_ms: None,
        };
        let hash = provider::QuickXorHash::of(b"abcd");
        for (told, asked) in [
            (Some(hash.to_string()), provider::FileHash::Known(hash)),
            (Some("not a hash".to_owned()), provider::FileHash::Malformed),
            (None, provider::FileHash::Missing),
        ] {
            let version = file_version(&known(told.as_deref()));
            assert_eq!(version.hash, asked);
            assert_eq!(
                (version.size, version.ctag.as_deref()),
                (Some(4), Some("c"))
            );
        }
    }
}
