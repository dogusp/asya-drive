//! The drive's side, as much of it as syncing needs, and nothing of one provider: hashes and tags are
//! the provider's own texts, which the engine only stores and compares. [`OneDrive`](crate::OneDrive)
//! and [`GoogleDrive`](crate::GoogleDrive) are two, the tests' stand-in another. What one of them does
//! and others do not (pages in the place of documents, a trash that takes along what is in a folder) has
//! a question of its own here, and a drive without it says so.

use std::{collections::HashMap, future::Future, io, sync::Arc, time::Duration};

use asya_drive_state::{Answer, DeltaItem, ItemId, ItemKind, RemoteEntry};
use futures_util::future::try_join_all;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWrite;

/// How many requests about items run at a time.
pub(crate) const QUESTIONS_AT_A_TIME: usize = 4;

/// Why the drive cannot be asked now. None of these says anything about a file.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DriveError {
    /// It cannot be reached.
    #[error("the drive cannot be reached")]
    Offline,
    /// It asks to wait.
    #[error("the drive asks to wait")]
    Throttled(Option<Duration>),
    /// The account has to sign in again.
    #[error("the account has to sign in again")]
    SignInAgain,
    /// The account may not use the drive at the moment, whatever is asked for, and why. This goes into the log, so it is a
    /// sentence of ours or a code, and never what the service said in its own words: they may name a file or a site.
    #[error("the drive cannot be used: {0}")]
    Closed(String),
    /// The account may not see what was asked for, and why, as for [`Closed`](Self::Closed). It is about that alone, and
    /// says that it is there or was: never that it is gone.
    #[error("no access: {0}")]
    NoAccess(String),
    /// The site no longer lets the account into the library ([`Drive::reach`]).
    #[error("the library cannot be opened any more")]
    LibraryClosed,
    /// The library is not there, or the site does not show it ([`Drive::reach`]).
    #[error("the library cannot be found")]
    LibraryNotFound,
    /// Any other failure, and what it is, as for [`Closed`](Self::Closed). It is about what was asked for alone.
    #[error("the drive failed: {0}")]
    Failed(String),
}

/// The hash a drive tells the content of files by, taken over its pieces in their order.
pub trait ContentHash: Default + Send + 'static {
    /// The next piece.
    fn update(&mut self, piece: &[u8]);

    /// The hash of all of them, as the drive writes it.
    fn finish(self) -> String;
}

/// How much of a file is written so far, and whatever else a drive has to know to go on from there.
/// The default is nothing.
pub trait PartialDownload: Default + Send {
    /// The drive's hash.
    type Hash: ContentHash;

    /// What a temporary file holds, which was read back through `written`.
    fn from_written(written: Self::Hash) -> Self;

    /// How many bytes are written.
    fn received(&self) -> u64;

    /// Whether a download can go on from here: the one question to ask after an error.
    fn can_continue(&self) -> bool;
}

/// A file to fetch.
#[derive(Debug, Clone)]
pub struct Wanted {
    /// The file, in the version wanted and no other.
    pub file: Known,
    /// The hash of another, older version that is here: what is sent may be that one still.
    pub held: Option<String>,
}

/// What was fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fetched {
    /// Bytes written in all.
    pub size: u64,
    /// Their hash.
    pub hash: String,
}

/// Why a file was not fetched.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FetchError {
    /// It was called off.
    #[error("called off")]
    Cancelled,
    /// Another version is there now, or none: the change feed will tell.
    #[error("the file changed on the drive")]
    Changed,
    /// The drive does not give it, and asking again does not help.
    #[error("the drive refuses to give the file")]
    Refused,
    /// The drive takes it for malware or spam.
    #[error("the drive takes the file for malware")]
    Malware,
    /// Its owner does not let this account download it.
    #[error("the file's owner does not let others download it")]
    NotOffered,
    /// Too many have fetched it lately. That passes, in hours.
    #[error("the file was fetched too often lately")]
    TooOften,
    /// What is sent is not the file. With `try_later` that may pass.
    #[error("what the drive sends is not the file it lists")]
    Differs {
        /// Whether waiting may help.
        try_later: bool,
    },
    /// What is written cannot be gone on with: start again from nothing.
    #[error("the partial file cannot be continued")]
    StartAgain,
    /// The writer failed.
    #[error("the file could not be written")]
    Write,
    /// The connection kept breaking.
    #[error("the download kept being interrupted")]
    Interrupted,
    /// The drive cannot be asked now.
    #[error(transparent)]
    Drive(#[from] DriveError),
}

/// Where something is to be: a folder, by its id, and a name in it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Place {
    /// The folder's id.
    pub folder: ItemId,
    /// The name.
    pub name: String,
}

/// An item as the caller knows it. A change is made from this version: while the drive has another
/// one, it is not made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Known {
    /// Its id.
    pub id: ItemId,
    /// What it is.
    pub kind: Option<ItemKind>,
    /// The folder it is in, and is shown in here.
    pub parent: Option<ItemId>,
    /// The other folders it is in at the same time, where the drive has such items.
    pub also_in: Vec<ItemId>,
    /// Its name.
    pub name: Option<String>,
    /// The tag that changes with anything about it, where the drive has one.
    pub etag: Option<String>,
    /// The tag that changes with its content, where the drive has one.
    pub ctag: Option<String>,
    /// The size of a file.
    pub size: Option<u64>,
    /// The hash of a file's content; of a document's, that of its page ([`Drive::page_in`]).
    pub hash: Option<String>,
    /// When it was last changed, milliseconds since 1970. Of a document nothing else tells that its
    /// content is another.
    pub modified_ms: Option<i64>,
}

/// Where an upload goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadTo {
    /// A new file. A name that is taken is [`Refusal::NameTaken`]: nothing is replaced.
    New {
        /// Its folder and name.
        place: Place,
        /// The id it gets, when the drive takes one ([`Drive::new_id`]).
        id: Option<ItemId>,
    },
    /// New content for a file, while it is at the version the new content was made from.
    Replace(Known),
}

/// A file to upload: all it takes to do it, and to recognise it when it was done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upload {
    /// Where it goes.
    pub to: UploadTo,
    /// Its size.
    pub size: u64,
    /// The hash of its content.
    pub hash: String,
    /// When it was last changed here, milliseconds since 1970.
    pub modified_ms: Option<i64>,
}

/// Another place for an item: at least one of the two is another than now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relocation {
    /// The folder it goes into; `None` when it stays in its own.
    pub folder: Option<ItemId>,
    /// The name it gets; `None` when it keeps its own.
    pub name: Option<String>,
}

/// The content of an upload, read at any position.
pub trait Source: Send + Sync + 'static {
    /// Fills `buffer` with the content from `offset` on.
    ///
    /// # Errors
    ///
    /// [`io::ErrorKind::UnexpectedEof`] when the content ends before that.
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()>;
}

/// How a change of the drive ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wrote {
    /// The drive has what was asked for, by this call or by an earlier one whose answer was lost.
    Done(Box<RemoteEntry>),
    /// Done, and the content is not what the caller knows. Of an upload: the drive changed the file
    /// itself when it took it in. Of a move: someone may have changed it.
    Altered(Box<RemoteEntry>),
    /// The upload is done, and the library has the file checked out: others do not see what was sent.
    CheckedOut {
        /// The file as it is there now.
        entry: Box<RemoteEntry>,
        /// As with [`Altered`](Self::Altered): the drive changed the file itself.
        is_altered: bool,
    },
    /// Nothing was done.
    Refused(Refusal),
}

/// How a deletion ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recycled {
    /// The item is not in the drive any more: it is in its recycle bin, put there by this call.
    Done,
    /// It was in the recycle bin already, by an earlier call whose answer was lost, or by somebody
    /// else. A drive that cannot tell says [`Done`](Self::Done).
    WasThere,
    /// It was gone for good already. A drive that cannot tell says [`Done`](Self::Done).
    WasGone,
    /// Nothing was done: the folder holds something the caller did not name.
    HoldsMore,
    /// The folder is in the trash and took these along, which nobody had seen, and it cannot be taken out
    /// again ([`Drive::trashes_each`]).
    TookAlong(Vec<ItemId>),
    /// Nothing was done.
    Refused(Refusal),
}

/// What came of taking something out of the drive's trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restored {
    /// It is there again, or was.
    Done(Box<RemoteEntry>),
    /// It is gone for good, and the drive proves it as it does for [`Drive::ask`].
    Gone,
    /// It cannot be, for now or for ever: a folder above it is in the trash, or the drive refuses and does not say more.
    Not,
}

/// How the checking in of a file ended ([`Drive::check_in`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CheckIn {
    /// Others see the file, by this call or already.
    Done,
    /// The file is not there any more.
    Gone,
    /// It is still checked out, with what was said, if anything was: for the user alone, and for no log.
    Refused(Option<String>),
}

/// Whether somebody saved a file in the very moment its new version arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overtaken {
    /// Nobody did.
    Nobody,
    /// Another version lies under the new one, in the file's history alone.
    Somebody,
    /// The drive's history does not say.
    NotKnown,
}

/// What stands between an account and the permission its large files need, and so who can change it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum UploadProblem {
    /// The user has not agreed to it, and can.
    NotAgreed,
    /// Only an administrator of the organisation can agree to it.
    AdminApproval,
    /// The app registration the account signs in with does not have it.
    NotRegistered,
    /// The organisation does not allow it.
    Blocked,
    /// The drive did not say which of these it is.
    NotKnown,
}

impl UploadProblem {
    /// The stable code of it, as the provider's errors have it (`upload_consent_missing` …); `None` when it is not known.
    #[must_use]
    pub fn code(self) -> Option<&'static str> {
        Some(match self {
            Self::NotAgreed => "upload_consent_missing",
            Self::AdminApproval => "upload_admin_approval_required",
            Self::NotRegistered => "upload_permission_not_registered",
            Self::Blocked => "upload_blocked_by_policy",
            Self::NotKnown => return None,
        })
    }
}

/// Why the drive does not take a change. The texts are plain sentences, or what the provider said.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// The item is not at the known version, or it or its folder is not there: the change feed will
    /// tell.
    Changed,
    /// Another item has the name.
    NameTaken,
    /// Another item has the id that was to be the new one's, or had it: it needs another one
    /// ([`Drive::new_id`]).
    IdUsed,
    /// It cannot hold the name.
    NameNotAllowed(Option<String>),
    /// It made the item under another name or in another folder, and left it there.
    Misplaced(Option<String>),
    /// The path is too long for it.
    PathTooLong,
    /// The file is larger than it takes.
    TooLarge,
    /// The folder, or the drive, holds as many items as it can.
    TooManyItems,
    /// It is full.
    QuotaFull,
    /// The account may not change this.
    NoPermission(String),
    /// Files of this size need a permission of their own, which the account does not have.
    UploadPermission {
        /// What is in its way, for whoever offers a way out.
        problem: UploadProblem,
        /// The same as a plain sentence.
        text: String,
    },
    /// Somebody has it open there, or has checked it out.
    Locked,
    /// It takes the content for malware.
    Malware,
    /// The file here is not the one the upload was started for any more.
    LocalChanged,
    /// The file here cannot be read.
    Unreadable(String),
    /// Large files do not get through at the moment.
    NoSession,
    /// It ended the upload of this very content again and again, each time after all of it was sent:
    /// it is not tried before much later.
    KeepsEnding,
    /// Anything else.
    Rejected(String),
}

/// The drive a root is synced with. Every call can be dropped at any await.
///
/// A change that ends with an `Err` may have been made or not: the same call again finds out, and
/// never makes a second item of it.
///
/// Nothing has a default: whoever wraps a drive, or adds one, answers every question about it, and no
/// answer is another drive's by oversight.
pub trait Drive: Send + Sync + 'static {
    /// The hash it tells content by.
    type Hash: ContentHash;

    /// What it knows of a download that is not finished.
    type Partial: PartialDownload<Hash = Self::Hash>;

    /// What it is called where the user reads of it.
    fn service(&self) -> &'static str;

    /// Whether it takes the local name `name`; `at_top` directly in its top folder.
    fn takes_name(&self, name: &[u8], is_folder: bool, at_top: bool) -> bool;

    /// What two names share that it takes for one in the same folder.
    fn name_key(&self, name: &str) -> String;

    /// Whether one folder of it can hold several items of one name.
    fn names_repeat(&self) -> bool;

    /// The most bytes a page has that stands here for something without content of its own, a document
    /// that only opens in a browser; `None` for a drive that has none. Such an item is told with the
    /// name, the size and the hash of its page, and [`fetch`](Self::fetch) makes the page.
    fn page_limit(&self) -> Option<usize>;

    /// The document that `content` is the page of: only when it is that page byte for byte.
    fn page_in(&self, content: &[u8]) -> Option<ItemId>;

    /// Whether a page can have the local name `name`, so that the document can have the name that goes
    /// with it.
    fn fits_page(&self, name: &[u8]) -> bool;

    /// Whether its trash takes along what is in a folder, without a word of it. Then what is in a folder
    /// is put there item by item before the folder, [`recycle`](Self::recycle) has to find the folder
    /// empty, and the engine remembers what it put there ([`asya_drive_state::Store::begin_trash`]).
    fn trashes_each(&self) -> bool;

    /// Whether an item this account has no access to any more is told in the same words as one that was
    /// deleted for good. Then neither says that the copy here is worth nothing: it stays, and the user is
    /// told ([`Group::LeftDrive`](crate::Group::LeftDrive)). An item its trash had is known to be deleted.
    fn hides_lost_access(&self) -> bool;

    /// Whether it is the library of a site, which others share. There the account can lose the right to see something, or
    /// to change it, without anybody deleting it: what the feed calls gone is asked for ([`ask`](Self::ask)) before
    /// anything goes from here, and answered with [`DriveError::NoAccess`] when the account may not see it.
    fn is_library(&self) -> bool;

    /// Whether the library itself can still be opened: [`DriveError::LibraryClosed`] or
    /// [`DriveError::LibraryNotFound`] when it cannot. Then nothing that is missing in it says anything. Asked
    /// only of a [library](Self::is_library).
    fn reach(&self) -> impl Future<Output = Result<(), DriveError>> + Send;

    /// Whether the file `item` is checked out, so that others do not see what was uploaded. `None` when the drive answers
    /// and does not say it: that is no answer, and it is asked again. Asked only of a [library](Self::is_library).
    fn is_checked_out(
        &self,
        item: &ItemId,
    ) -> impl Future<Output = Result<Option<bool>, DriveError>> + Send;

    /// Checks in the file `item`, which the engine uploaded as a new one. The same call again is safe.
    fn check_in(&self, item: &ItemId) -> impl Future<Output = Result<CheckIn, DriveError>> + Send;

    /// Whether a new version can overtake one that somebody saves in the same moment, because the drive
    /// has no request that prevents it. Then [`overtaken`](Self::overtaken) is asked after each.
    fn can_overtake(&self) -> bool;

    /// Asks for one item by its id. [`Answer::NotFound`] is proof that it is gone, and is given for
    /// nothing less.
    fn ask(&self, item: &ItemId) -> impl Future<Output = Result<Answer, DriveError>> + Send;

    /// Writes what is missing of a file to `writer`, from [`PartialDownload::received`] on, and
    /// checks the whole.
    fn fetch<W>(
        &self,
        file: &Wanted,
        partial: &mut Self::Partial,
        writer: &mut W,
        progress: impl FnMut(u64) + Send,
        cancel: impl Future<Output = ()> + Send,
    ) -> impl Future<Output = Result<Fetched, FetchError>> + Send
    where
        W: AsyncWrite + Unpin + Send;

    /// What is directly in `folder` now; `None` when it is not there.
    fn children(
        &self,
        folder: &ItemId,
    ) -> impl Future<Output = Result<Option<Vec<DeltaItem>>, DriveError>> + Send;

    /// An id for something new, which nothing has and nobody else is given; `None` for a drive that
    /// chooses the ids itself. It is written down before the request that uses it. So what a request
    /// made whose answer was lost can be asked for by its id, whatever it is called by then, and the
    /// same request again makes no second item.
    fn new_id(&self) -> impl Future<Output = Result<Option<ItemId>, DriveError>> + Send;

    /// Makes a folder, with this `id` when the drive takes one. A drive that takes none takes a folder
    /// that has the name already for it.
    fn create_folder(
        &self,
        to: &Place,
        id: Option<&ItemId>,
    ) -> impl Future<Output = Result<Wrote, DriveError>> + Send;

    /// Renames an item, moves it, or both in one step.
    fn relocate(
        &self,
        item: &Known,
        to: &Relocation,
    ) -> impl Future<Output = Result<Wrote, DriveError>> + Send;

    /// Moves an item, a folder with everything in it, to the drive's recycle bin. `contents` is all
    /// that is in it as far as the caller knows, the deepest first.
    ///
    /// A folder goes only while it holds nothing else, nothing in another version either:
    /// [`Recycled::HoldsMore`]. The caller has looked before, which may be a while ago. How to make
    /// sure of it as late as the drive allows, how long a request may count on that, and what is done
    /// about anything that came all the same is the drive's own matter. Nothing is ever deleted for
    /// good.
    ///
    /// A drive that [`trashes_each`](Self::trashes_each) gets no `contents`, but in `in_trash` what is
    /// below the folder in the trash and known to belong there. The same call again, after an error
    /// too, looks again for what the folder took along.
    fn recycle(
        &self,
        item: &Known,
        contents: &[Known],
        in_trash: &[ItemId],
    ) -> impl Future<Output = Result<Recycled, DriveError>> + Send;

    /// What became of a [`recycle`](Self::recycle) nobody heard the answer of, with the same `item` and
    /// `in_trash`; `None` when the item is not in the trash. It puts nothing there: only a plan does. What
    /// went along unseen, or was changed in the moment it went, comes out of the trash again as it would
    /// have then. Asked only of one that [`trashes_each`](Self::trashes_each).
    fn look_in_trash(
        &self,
        item: &Known,
        in_trash: &[ItemId],
    ) -> impl Future<Output = Result<Option<Recycled>, DriveError>> + Send;

    /// Takes an item out of the drive's trash again. Asked only of one that
    /// [`trashes_each`](Self::trashes_each).
    fn restore(&self, item: &ItemId) -> impl Future<Output = Result<Restored, DriveError>> + Send;

    /// Whether the version `ours` of `file`, which an upload made, took the place of another one than
    /// `known`, the version it was made from; both are the tags that change with the content. Asked only
    /// of a drive that [`can_overtake`](Self::can_overtake).
    fn overtaken(
        &self,
        file: &ItemId,
        known: &str,
        ours: &str,
    ) -> impl Future<Output = Result<Overtaken, DriveError>> + Send;

    /// Uploads a file, or goes on with the upload `session` tells of. The drive has the file only
    /// when all of it arrived and is what [`Upload::hash`] says.
    ///
    /// `keep` is given what is needed to go on after a restart, before anything is sent that counts
    /// on it, and `None` when that is over and the file may be sent another way; what it gets holds a
    /// secret. `sent` is told how much the
    /// drive has.
    fn upload<S: Source>(
        &self,
        upload: &Upload,
        session: Option<&str>,
        source: &Arc<S>,
        keep: &(dyn Fn(Option<&str>) + Send + Sync),
        sent: &(dyn Fn(u64) + Send + Sync),
    ) -> impl Future<Output = Result<Wrote, DriveError>> + Send;
}

/// Whether what is there `now` has the content the caller knows.
fn is_same_content(seen: &Known, now: &RemoteEntry) -> bool {
    if seen.kind != Some(now.kind) {
        return false;
    }
    if now.kind.is_page() {
        // The page is the same whatever is in the document.
        return seen.modified_ms.is_some() && seen.modified_ms == now.modified_ms;
    }
    if now.kind != ItemKind::File {
        // What is in a folder is looked at by itself.
        return true;
    }
    match (&seen.hash, &now.hash) {
        (Some(seen), Some(now)) => seen == now,
        _ => match (&seen.ctag, &now.ctag) {
            (Some(seen), Some(now)) => seen == now,
            _ => seen.etag.is_some() && seen.etag == now.etag,
        },
    }
}

/// Whether what a folder holds now is something of `known`, unchanged. What is not there any more is
/// no obstacle: it was moved away, and stays.
fn is_as_known(known: &HashMap<&ItemId, &Known>, item: &DeltaItem) -> bool {
    match item {
        DeltaItem::Present(now) => known
            .get(&now.id)
            .is_some_and(|seen| is_same_content(seen, now)),
        DeltaItem::Deleted(_) | DeltaItem::Trashed { .. } => true,
        DeltaItem::Unusable(_) => false,
    }
}

/// Whether the drive has nothing in `item`, or in a folder below it, that is not in `contents` or is
/// another content by now. Of what is no folder nothing is asked.
pub(crate) async fn holds_only<D: Drive>(
    drive: &D,
    item: &Known,
    contents: &[Known],
) -> Result<bool, DriveError> {
    let known: HashMap<&ItemId, &Known> = contents.iter().map(|one| (&one.id, one)).collect();
    let folders: Vec<&ItemId> = std::iter::once(item)
        .chain(contents)
        .filter(|one| one.kind == Some(ItemKind::Folder))
        .map(|one| &one.id)
        .collect();
    for some in folders.chunks(QUESTIONS_AT_A_TIME) {
        let mut asked = Vec::with_capacity(some.len());
        for folder in some {
            asked.push(drive.children(folder));
        }
        let listings = try_join_all(asked).await?;
        let mut inside = listings.iter().flatten().flatten();
        if !inside.all(|item| is_as_known(&known, item)) {
            return Ok(false);
        }
    }
    Ok(true)
}
