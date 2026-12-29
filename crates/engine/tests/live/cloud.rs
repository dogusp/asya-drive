//! A drive as these tests reach it **beside** the engine: the hand that changes things as another
//! device would, and the eyes that say what is really there. Both go straight to the provider's crate,
//! never through the engine or its database. Another provider is another [`Cloud`].

use asya_drive_engine::Drive;
use asya_drive_state::{DeltaLink, DeltaPage, DriveId, Failure, HashKind, ItemId};

pub(crate) use crate::test_drive::Kind;

/// What a live test gives, or a sentence for the person running it.
pub(crate) type Live<T = ()> = Result<T, String>;

/// `Err(why)` unless `is_so`.
pub(crate) fn ensure(is_so: bool, why: impl FnOnce() -> String) -> Live {
    if is_so { Ok(()) } else { Err(why()) }
}

/// An error of this computer's, for the person running the tests. A provider's may have its own words
/// in it: only its code is shown (`microsoft.rs`).
pub(crate) fn told(what: &str, error: &dyn std::fmt::Debug) -> String {
    format!("{what}: {error:?}")
}

/// An item as the provider describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) id: ItemId,
    pub(crate) parent: Option<ItemId>,
    pub(crate) name: String,
    pub(crate) kind: Kind,
    pub(crate) size: Option<u64>,
    pub(crate) hash: Option<String>,
    pub(crate) etag: Option<String>,
    pub(crate) ctag: Option<String>,
    /// Whether it is certain that it belongs to the account, and not to somebody who shares it.
    pub(crate) is_own: bool,
}

/// What came of taking something back out of the drive's recycle bin.
#[derive(Debug)]
pub(crate) enum Restored {
    /// It was in there, and is in the drive again.
    Yes,
    /// This service has no request for that, with what it answered.
    CannotTell(String),
}

/// A test account's drive.
pub(crate) trait Cloud {
    /// The same drive as the engine takes it.
    type Drive: Drive;

    /// The hash it gives for content.
    const HASH: HashKind;

    /// Names Linux takes and this drive does not.
    const REFUSED: &'static [&'static str];

    /// Whether a folder of it can have two items of one name. Then a name in other capitals is another
    /// name too.
    const NAMES_REPEAT: bool;

    /// The account's name in the environment and in the Secret Service.
    fn account(&self) -> &'static str;

    fn id(&self) -> &DriveId;

    fn drive(&self) -> Self::Drive;

    /// The hash of `content`, as the drive writes it.
    fn hash(content: &[u8]) -> String;

    /// The address of the upload that the engine keeps as `session`. It is a secret: it is compared,
    /// never shown.
    fn upload_address(session: &str) -> Option<String>;

    /// The page of the change feed after `after`, as the daemon would give it to the state database.
    async fn page(&self, after: Option<&DeltaLink>) -> Live<Result<DeltaPage, Failure>>;

    /// What is directly in `folder`.
    async fn children(&self, folder: &ItemId) -> Live<Vec<Seen>>;

    /// The item, or `None` when the drive says that it has none with this id.
    async fn look(&self, id: &ItemId) -> Live<Option<Seen>>;

    async fn content(&self, file: &Seen) -> Live<Vec<u8>>;

    async fn make_folder(&self, parent: &ItemId, name: &str) -> Live<ItemId>;

    /// A new file, last changed at [`MODIFIED`].
    async fn put(&self, parent: &ItemId, name: &str, content: &[u8]) -> Live<ItemId>;

    async fn replace(&self, file: &ItemId, content: &[u8]) -> Live;

    /// Another folder, another name, or both.
    async fn relocate(&self, item: &ItemId, parent: Option<&ItemId>, name: Option<&str>) -> Live;

    /// Into the drive's recycle bin, never further.
    async fn recycle(&self, item: &ItemId) -> Live;

    /// Back out of the recycle bin, which proves that it was in there.
    async fn restore(&self, item: &ItemId) -> Live<Restored>;
}

/// When the files the tests put on the drive were last changed, milliseconds since 1970.
pub(crate) const MODIFIED: i64 = 1_700_000_000_000;
