//! Google Drive through its API v3: the counterpart of `crates/onedrive`.
//!
//! [`GoogleDrive`] is one signed-in account: who it is, how full it is, new ids. [`MyDrive`] is its
//! My Drive, known by the id of the root folder: everything about items.
//!
//! - **Reading**: [`MyDrive::feed_page`] gives the whole drive first and then what changes, as one
//!   sequence without a gap between the two; [`MyDrive::item`] one item, with proof when it is
//!   gone; [`MyDrive::children_page`] a folder.
//! - **Fetching**: [`MyDrive::download`] and [`PartialFile`], checked by size and MD5.
//! - **Writing**: folders, renames, moves, times and the trash; uploads in one request or in
//!   parts that go on after a restart. Nothing is ever deleted for good.
//!
//! **Signing in** is with a client of the user's own: [`GoogleClient::start_sign_in`] gives a
//! [`NewSignIn`], and [`Session`] keeps its tokens fresh. The drive takes them as [`AccessTokens`]. The
//! flow, the HTTPS client, the account's throttle and the token's type are those of
//! `asya-drive-auth`, as OneDrive's are.
//!
//! # What Google allows and Linux does not
//!
//! Each of these loses files when it is taken for something else, so each has a type of its own:
//!
//! | In Google Drive | Here |
//! | --- | --- |
//! | Two items with one name in a folder | [`same_names`], [`WriteRefusal::NameTaken`] |
//! | Names with `/`, empty ones, long ones | [`Name::issue`], [`Item::local_name`] |
//! | A document without content | [`ItemKind::Native`], [`Item::link_file`], [`read_link_file`] |
//! | An item in several folders | [`Placement::InSeveral`] |
//! | An item in no folder one can see | [`ItemChange::Outside`], never a deletion |
//! | The trash, and gone for good | [`ItemChange::Trashed`], [`ItemChange::Removed`] |
//! | A folder whose contents are hidden, and listed as none | [`Error::ContentsHidden`], [`WriteRefusal::ContentsHidden`] |
//! | A file one may see and not fetch | [`Abilities::download`], [`Refusal`] |
//!
//! # Logging
//!
//! `tracing` events hold ids of items (at the debug level, and at warnings about one item), counts,
//! statuses and Google's fixed reason words. Never a name, an address, a token, a cursor or
//! Google's messages.

mod account;
mod client;
mod download;
mod endpoints;
mod error;
mod hash;
mod http;
mod ids;
mod items;
mod links;
mod my_drive;
mod names;
mod session;
mod signin;
mod timestamp;
mod tokens;
mod upload;
mod write;

pub use asya_drive_auth::{
    AccessToken, CancelHandle, ClientSecret, NotTaken, PastedRedirect, RefreshToken, SignInUrl,
};

pub use account::{AccountIdentity, MAX_NEW_IDS, Quota};
pub use client::{GoogleDrive, MAX_CONCURRENT_DOWNLOADS};
pub use download::{
    Checked, DownloadError, Downloaded, FileVersion, MAX_RESTARTS, Partial, PartialFile, Progress,
    Refusal,
};
pub use error::{ClientProblem, Error, Expiry, GOOGLES_PAGE, ProviderDetails};
pub use hash::{FileContent, Md5Hash, Md5Hasher, ParseHashError};
pub use ids::{Cursor, InvalidValue, ItemId, MAX_CURSOR_LEN, MAX_ID_LEN, RevisionId};
pub use items::{
    Abilities, FileHash, Item, ItemChange, ItemKind, LinkFile, OutsideItem, OutsideReason,
    Placement,
};
pub use links::{
    LINK_SUFFIX, LinkCheck, LinkTarget, MAX_LINK_FILE, NativeKind, document_name,
    link_file_content, link_file_name, read_link_file, web_address,
};
pub use my_drive::{
    ChildrenPage, FeedAnswer, FeedCursor, FeedPage, ItemAnswer, MAX_PAGE_ITEMS, MyDrive,
    PAGE_BODY_CAP, ReadFrom, ResyncReason,
};
pub use names::{MAX_LOCAL_NAME, Name, NameIssue, name_issue, same_names};
pub use session::Session;
pub use signin::{
    BrowserSignIn, ClientId, GoogleClient, InvalidClientId, InvalidClientSecret, NewSignIn,
    SignInTime, parse_client_secret,
};
pub use timestamp::Timestamp;
pub use tokens::{AccessTokens, IssuedToken, TokenFuture};
pub use upload::{
    LARGEST_FILE, Overtaken, SMALL_UPLOAD_MAX, SessionUrl, Upload, UploadEnd, UploadRecord,
    UploadSession, UploadSource, UploadStart, UploadTo,
};
pub use write::{Destination, Known, WriteRefusal, Written};

/// The parsers of untrusted input, for the fuzz target and the property tests.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing {
    use crate::ids::Position;
    use crate::items::ItemChange;
    use crate::{
        Cursor, FeedCursor, ItemId, LinkCheck, Placement, download, error, my_drive, upload,
    };

    /// Reads `data` as every answer about items there is, and checks what must hold for each item
    /// that comes out.
    ///
    /// # Panics
    ///
    /// When it does not hold: that is the finding.
    pub fn drive_items(data: &[u8]) {
        let Ok(root) = ItemId::new("ROOT") else {
            return;
        };
        if let Ok((items, _)) = my_drive::parse_list(data, &root) {
            assert!(items.len() <= my_drive::MAX_PAGE_ITEMS);
            for item in &items {
                check(item, &root);
            }
        }
        if let Ok(page) = my_drive::parse_changes(data, &root) {
            page.items.iter().for_each(|item| check(item, &root));
            let (FeedCursor::Next(cursor) | FeedCursor::Final(cursor)) = page.cursor;
            assert!(matches!(cursor.position(), Some(Position::Changes { .. })));
        }
        for asked in ["A", "ROOT"] {
            if let Ok(asked) = ItemId::new(asked) {
                let _ = my_drive::parse_item(data, &root, &asked);
            }
        }
        let _ = crate::account::parse_quota(data);
        let failure = error::Failure::parse(403, data);
        assert!(failure.reason().len() <= 64);
        if let Ok(text) = std::str::from_utf8(data) {
            let _ = download::ContentRange::parse(text);
            let _ = upload::received_range(Some(text));
            if let Ok(cursor) = Cursor::new(text) {
                let _ = cursor.position();
            }
        }
    }

    /// Reads `data` as a file on the disk that may be a link file.
    ///
    /// # Panics
    ///
    /// When it is taken for one of ours and is not exactly such a page.
    pub fn link_file(data: &[u8]) {
        use crate::{MAX_LINK_FILE, NativeKind, link_file_content};
        if let LinkCheck::Ours(target) = crate::read_link_file(data) {
            assert!(data.len() <= MAX_LINK_FILE);
            let kinds = [
                NativeKind::Document,
                NativeKind::Spreadsheet,
                NativeKind::Presentation,
                NativeKind::Other,
            ];
            assert!(kinds.into_iter().any(|kind| {
                link_file_content(kind, &target.id, target.name.as_str()).as_bytes() == data
            }));
        }
    }

    /// Reads `data` as an answer of the token endpoint.
    ///
    /// # Panics
    ///
    /// When the tokens that come out are for nobody.
    pub fn token_answer(data: &[u8]) {
        let _ = crate::signin::refresh_lifetime(data);
        let Ok(client) = crate::ClientId::parse(CLIENT_ID) else {
            return;
        };
        if let Ok(answer) = crate::signin::parse_tokens(data, &client)
            && let Some(user) = answer.claims
        {
            assert!(crate::signin::is_subject(&user.subject));
        }
    }

    /// The client the ID tokens of [`token_answer`] have to be for.
    pub const CLIENT_ID: &str = "1-a.apps.googleusercontent.com";

    fn check(change: &ItemChange, root: &ItemId) {
        let id = change.id();
        assert!(id.as_str().bytes().all(|byte| byte.is_ascii_graphic()));
        let (ItemChange::Present(item) | ItemChange::Trashed { item, .. }) = change else {
            return;
        };
        match &item.placement {
            Placement::Root => assert_eq!(id, root),
            Placement::In(parent) => assert_ne!(parent, id),
            Placement::InSeveral(parents) => {
                assert!(parents.len() > 1 && !parents.contains(id));
                assert!(parents.is_sorted_by(|a, b| a < b));
            }
            Placement::Unknown => assert!(matches!(change, ItemChange::Trashed { .. })),
        }
        if let Ok(name) = item.local_name() {
            assert!((1..=255).contains(&name.len()) && !name.contains(['/', '\0']));
            assert!(name != "." && name != "..");
        }
        if let Some(link) = item.link_file() {
            assert!(item.content().is_none());
            // Longer ones are of names no file can have.
            if item.local_name().is_ok() {
                let read = crate::read_link_file(link.content.as_bytes());
                assert!(matches!(read, LinkCheck::Ours(target) if target.id == item.id));
            }
        }
    }
}
