//! OneDrive through Microsoft Graph, for Asya Drive: Microsoft sign-in, tokens, the account's
//! identity and its quota, the drive's items (a folder's children and the drive's delta, page
//! by page: [`Graph::delta_page`], [`Graph::children_page`]), and OneDrive's content hash,
//! `QuickXorHash` ([`QuickXorHasher`]) (ARCHITECTURE §5). A library only: no Qt, no D-Bus, no
//! Secret Service; the daemon wires those. The sign-in flows, the loopback listener and the renewal
//! of tokens are `asya-drive-auth`'s, shared with the other providers.
//!
//! # Signing in
//!
//! ```no_run
//! # async fn example() -> Result<(), asya_drive_onedrive::Error> {
//! use asya_drive_onedrive::{BrowserSignInOptions, ClientId, Graph, OAuthClient, Session};
//!
//! let oauth = OAuthClient::new(ClientId::builtin())?;
//! let attempt = oauth.start_browser_sign_in(&BrowserSignInOptions::default()).await?;
//! // The daemon opens this address through the OpenURI portal; Cancel calls
//! // `attempt.cancel_handle().cancel()`.
//! let _address = attempt.sign_in_url().as_str();
//! let tokens = attempt.finish().await?;
//! // Store `tokens.refresh_token()` in the Secret Service with `tokens.client_id()`, then:
//! let session = Session::new(tokens, |rotated| {
//!     // Microsoft rotated the refresh token: store `rotated` in place of the old one.
//!     let _ = rotated;
//! });
//! let graph = Graph::new(session);
//! let identity = graph.account_identity().await?;
//! // Compared with the stored identity before anything syncs, on every start too:
//! // `stored.ensure_same_account(&identity)?`.
//! let quota = graph.quota().await?;
//! # let _ = (identity, quota);
//! # Ok(())
//! # }
//! ```
//!
//! # Reading the drive
//!
//! ```no_run
//! # async fn example(graph: asya_drive_onedrive::Graph, identity: asya_drive_onedrive::AccountIdentity) -> Result<(), Box<dyn std::error::Error>> {
//! use asya_drive_onedrive::{DeltaAnswer, DeltaFrom, DeltaPageLink, DriveId, GraphLink};
//!
//! let drive = DriveId::new(identity.drive_id())?;
//! let mut link: Option<GraphLink> = None; // or the stored delta link
//! loop {
//!     let from = link.as_ref().map_or(DeltaFrom::Start, DeltaFrom::Link);
//!     match graph.delta_page(&drive, from).await? {
//!         DeltaAnswer::Page(page) => {
//!             // Store `page.items` with `page.link` in one transaction, then go on.
//!             match page.link {
//!                 DeltaPageLink::Next(next) => link = Some(next),
//!                 DeltaPageLink::Final(_delta) => break, // ask it for changes later
//!             }
//!         }
//!         // Start a full enumeration; nothing is deleted because of it alone.
//!         DeltaAnswer::Resync(_kind) => link = None,
//!         // The state database's `recover` decides where to go on, and when to give up.
//!         DeltaAnswer::LinkRefused(refusal) => return Err(format!("{refusal:?}").into()),
//!     }
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # Fetching a file
//!
//! ```no_run
//! # async fn example(graph: asya_drive_onedrive::Graph, drive: asya_drive_onedrive::DriveId, item: asya_drive_onedrive::DriveItem, temporary: std::fs::File) -> Result<(), Box<dyn std::error::Error>> {
//! use asya_drive_onedrive::{FileVersion, PartialFile, RemoteFile};
//!
//! let version = FileVersion::of(&item).ok_or("not a file")?;
//! let remote = RemoteFile { drive: &drive, item: &item.id, version: &version, held: None };
//! let mut partial = PartialFile::open(temporary).await?;
//! let done = partial.download(&graph, remote, |_progress| {}, std::future::pending()).await?;
//! let temporary = partial.into_file().await?;
//! // Only now: check its length against `done.size`, sync it and rename it into place.
//! # let _ = (done, temporary);
//! # Ok(())
//! # }
//! ```
//!
//! After an error the same [`PartialFile`] is used again: it goes on or starts again as it has to.
//! [`Checked`] says what the bytes were checked against, and [`Checked::AsServed`] comes with
//! duties (ARCHITECTURE §5, "Files served otherwise than described").
//!
//! # Uploading a file
//!
//! ```no_run
//! # async fn example(graph: asya_drive_onedrive::Graph, drive: asya_drive_onedrive::DriveId, upload: asya_drive_onedrive::Upload) -> Result<(), Box<dyn std::error::Error>> {
//! use asya_drive_onedrive::{UploadEnd, UploadStart, WriteRefusal, Written};
//!
//! let file = std::sync::Arc::new(std::fs::File::open("report.pdf")?);
//! // `upload` is recorded before anything is sent; after a restart the same call is safe.
//! let written = match graph.start_upload(&drive, &upload).await? {
//!     UploadStart::Ended(Written::Refused(WriteRefusal::NoSession)) => {
//!         graph.upload_small(&drive, &upload, &file).await?
//!     }
//!     UploadStart::Ended(written) => written,
//!     UploadStart::Session(mut session) => {
//!         // Store `session.url()` and `session.record()` in the state database first, and the
//!         // record again each time it is reported.
//!         match graph.continue_upload(&mut session, &file, &|_record| {}).await? {
//!             UploadEnd::Written(written) => written,
//!             UploadEnd::StartAgain => return Ok(()), // forget the address and start again
//!             UploadEnd::Later(_why) => return Ok(()), // keep the address, continue later
//!         }
//!     }
//! };
//! # let _ = written;
//! # Ok(())
//! # }
//! ```
//!
//! # What this crate guarantees
//!
//! - **Public client, PKCE `S256`**: no client secret anywhere; a fresh verifier and `state`
//!   from the operating system's CSPRNG for every attempt; the `state` is compared (in constant
//!   time) before the code is used.
//! - **The loopback listener** binds `127.0.0.1` (and `::1` on the same port) only, accepts one
//!   matching `GET` and ignores everything else, and gives up after 10 minutes or when
//!   cancelled ([`loopback`](crate#the-loopback-listener) below).
//! - **Secrets** (tokens, codes, verifiers, device codes) are zeroised on drop, never logged,
//!   and their `Debug` is redacted; `Error`'s `Display` never contains Microsoft's text.
//! - **Transport**: HTTPS through rustls with the system's root store; Microsoft's addresses are
//!   fixed `https` constants; `429`/`503` wait `Retry-After` (at least a second, at most five
//!   minutes; a longer wait is returned as [`Error::Throttled`] for the caller to schedule),
//!   throttled per account; `401` refreshes once, then [`Error::SignInAgain`].
//! - **Drive items**: addresses are built on `graph.microsoft.com` with every id
//!   percent-encoded as one path segment; Graph's paging links are followed only when they
//!   point there; a page is capped in bytes and items; an item whose name or parent cannot be
//!   used is handed on as [`ItemChange::Unusable`], and a page is refused whole only when an item
//!   leaves no safe reading (never trimmed, so nothing looks deleted); an expired delta link is
//!   a typed [`DeltaAnswer::Resync`] and one Graph refuses a [`DeltaAnswer::LinkRefused`], never
//!   an empty drive.
//! - **One item**: [`Graph::item`] says [`ItemAnswer::Gone`] on proof alone (Graph's own
//!   `itemNotFound` before and after it showed the drive, or the `deleted` facet); anything less is an error.
//! - **Downloads**: a file is reported as fetched only when its size and `QuickXorHash` are
//!   Graph's, or with [`Checked`] saying what else was checked; two versions are never joined;
//!   the access token goes to Graph alone, never to an address it redirects to, and such an
//!   address is never logged.
//! - **Writes**: none is blind (`If-Match` for what exists, "fail when the name is taken" for
//!   what is new) and none is repeated after its answer was lost without looking first; the same
//!   call again is always safe ([`Written`]). Answers are checked (id, folder, name, size,
//!   hash). Deleting is [`Graph::recycle`], to the recycle bin; there is no other call for it.
//!   An upload's address ([`UploadUrl`]) is a secret, and only Microsoft's hosts get content.
//! - **`SharePoint`'s own token** is got only when an upload address of a work or school drive does
//!   not open by itself, kept in memory for exactly that address's `*.sharepoint.com` host, and sent
//!   nowhere else. When it is refused ([`Error::UploadPermission`]), everything else goes on; only
//!   [`OAuthClient::start_browser_sign_in_for_uploads`] asks the user for its permission.
//! - **`SharePoint` sites** ([`Graph::sites_page`], [`Graph::site_at`]) are looked for with a token of their
//!   own, whose permission only [`OAuthClient::start_browser_sign_in_for_sites`] asks for. Without it
//!   ([`Error::SitesPermission`]) everything else goes on, and a library is still found by its address
//!   ([`Graph::library_at`]). The same token tells which columns a library requires
//!   ([`Graph::required_columns`]).
//! - **Checked out files**: what an answer says of it is in [`DriveItem::publication`]; nothing is checked
//!   in but by [`Graph::check_in`], and never what is known to be checked out to somebody else.
//!
//! # The loopback listener
//!
//! See ARCHITECTURE §5. Wrong path, method, `Host` or `state`, garbage, requests over 8 KiB and
//! clients slower than 10 seconds are answered with a static page and ignored; at most 32
//! connections are served at a time (a new one closes the oldest still sending its request),
//! so idle connections cannot lock the browser out, and the redirect counts the moment it is
//! read.

mod columns;
mod download;
mod endpoints;
mod error;
mod graph;
mod guid;
mod http;
mod identity;
mod item;
mod items;
mod listing;
mod names;
mod oauth;
mod quickxor;
#[cfg(feature = "fuzzing")]
mod quickxor_reference;
mod session;
mod sharepoint;
mod sites;
mod timestamp;
mod upload;
mod write;

pub use asya_drive_auth::{
    AccessToken, CancelHandle, NotTaken, PastedRedirect, RefreshToken, SignInUrl,
};
pub use columns::RequiredColumns;
pub use download::{
    Checked, DownloadError, Downloaded, FileVersion, MAX_CONCURRENT_DOWNLOADS, MAX_RESTARTS,
    Partial, PartialFile, Progress, Refusal, RemoteFile,
};
#[cfg(feature = "test-endpoints")]
pub use endpoints::TestEndpoints;
pub use error::{Error, ProviderDetails};
pub use graph::Graph;
pub use guid::{BUILTIN_CLIENT_ID, ClientId, InvalidGuid, PERSONAL_ACCOUNTS_TENANT, TenantId};
pub use identity::{
    AccountIdentity, AccountKind, DriveType, IdentityParts, InvalidIdentity, Quota, QuotaState,
};
pub use item::{GoneProof, ItemAnswer};
pub use items::{
    CheckedOutBy, DeletedItem, DriveId, DriveItem, FileHash, InvalidValue, ItemChange, ItemId,
    ItemKind, ItemName, MAX_ID_LEN, MAX_NAME_LEN, MAX_PAGE_ITEMS, ParentReference, Publication,
    PublicationLevel, RemoteKind, RemoteTarget, UnusableItem, UnusableReason,
};
pub use listing::{
    ChildrenFrom, ChildrenPage, DeltaAnswer, DeltaFrom, DeltaPage, DeltaPageLink, GraphLink,
    LinkRefusal, MAX_LINK_LEN, PAGE_BODY_CAP, PAGE_SIZE, ResyncKind,
};
pub use names::{
    MAX_PATH_UNITS, NameFor, NameProblem, check_name, check_name_at_library_root, path_fits,
};
pub use oauth::{
    BrowserSignIn, BrowserSignInOptions, DeviceSignIn, OAuthClient, REDIRECT_URI, SCOPES, TokenSet,
    VERIFICATION_ADDRESSES,
};
pub use quickxor::{InvalidQuickXorHash, QuickXorHash, QuickXorHasher};
pub use session::Session;
pub use sharepoint::UploadProblem;
pub use sites::{
    AddressProblem, Found, LibrariesFrom, LibrariesPage, Library, LibraryFolder, LibraryPlace,
    SharePointAddress, Site, SiteId, SitesFrom, SitesPage, SitesProblem,
};
pub use timestamp::Timestamp;
pub use upload::{
    Cancelled, LARGEST_FILE, SMALL_UPLOAD_MAX, Upload, UploadEnd, UploadRecord, UploadSession,
    UploadSource, UploadStart, UploadTo, UploadUrl,
};
#[cfg(feature = "test-endpoints")]
#[doc(hidden)]
pub use write::probing;
pub use write::{
    CheckedIn, Destination, FileContent, KnownVersion, Recycled, Relocated, Relocation,
    WriteRefusal, Written,
};

/// Entry points for the fuzz targets (`fuzz/`) and the property tests: the parsers of input
/// that comes from outside, each total (never panics) for any bytes; and `QuickXorHash` with the
/// slow implementations it is checked against.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing {
    use asya_drive_auth::ErrorBody;

    use crate::guid::BUILTIN_CLIENT_ID;
    use crate::{QuickXorHash, QuickXorHasher};

    pub use crate::quickxor_reference::{
        MicrosoftReference as QuickXorMicrosoftReference, Naive as QuickXorNaive,
        naive as quickxor_naive,
    };

    /// Runs every JSON parser of Microsoft's answers on `body`.
    pub fn microsoft_json(body: &[u8]) {
        for resource in [
            crate::oauth::Resource::Graph,
            crate::oauth::Resource::SharePoint("contoso-my.sharepoint.com"),
            crate::oauth::Resource::Sites,
        ] {
            let _ = crate::oauth::parse_token_response(body, &BUILTIN_CLIENT_ID, resource);
        }
        for secret in ["", "secret"] {
            let refused = ErrorBody::parse(body, &[secret]);
            if let Some(details) =
                refused.and_then(|body| crate::error::parse_oauth_error(&body, Some(400)))
            {
                let _ = crate::sharepoint::classify(&details);
            }
        }
        let _ = asya_drive_auth::fuzzing::device_code(body, &crate::oauth::VERIFICATION);
        let _ = crate::error::GraphErrorBody::parse(body).details(500);
        let _ = crate::graph::parse_me(body);
        let _ = crate::graph::parse_drive(body);
        let _ = crate::graph::parse_quota(body);
        let _ = crate::graph::parse_organisation(body, &crate::PERSONAL_ACCOUNTS_TENANT);
        if let Ok(endpoints) = crate::endpoints::Endpoints::microsoft() {
            let _ = crate::sites::parse_sites_page(body, &endpoints);
            let _ = crate::sites::parse_libraries_page(body, &endpoints);
            let _ = crate::columns::parse_columns(body, &endpoints);
        }
        let _ = crate::sites::parse_site(body);
        if let Ok(shared) = crate::sites::parse_shared(body) {
            let _ = crate::sites::parse_library(body, &shared.drive);
        }
        if let Ok(asked) = crate::ItemId::new("A1B2C3D4E5F6A7B!101") {
            let _ = crate::write::parse_publication(body, &asked);
        }
        if let Ok(text) = std::str::from_utf8(body) {
            let _ = crate::oauth::parse_id_token(text, &BUILTIN_CLIENT_ID);
            let _ = crate::oauth::VERIFICATION.check(text);
            let _ = crate::SharePointAddress::parse(text);
        }
    }

    /// The drives the drive-item parsers are given: a personal drive id, compared in its
    /// canonical form, and a work one, compared exactly (the fixtures' two drives).
    pub const DRIVES: [&str; 2] = [
        "0a1b2c3d4e5f6a7b",
        "b!AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdEfGhIjKlMnOpQrStUvWx",
    ];

    /// Runs every parser of drive items and their pages on `body`, as Graph's answer for each
    /// of [`DRIVES`] on Microsoft's own addresses: delta and children pages, the resync codes of
    /// an error, and, as text, a timestamp, a link and a name.
    ///
    /// # Panics
    ///
    /// When a page that parsed breaks what the parser guarantees (more than
    /// [`MAX_PAGE_ITEMS`](crate::MAX_PAGE_ITEMS) items, two roots, a deleted root, a present
    /// item without a valid name or, unless it is the root, without a parent, an unusable item
    /// that is its own parent, a link off Graph): that is a bug, and the fuzz target's finding.
    pub fn drive_items(body: &[u8]) {
        use crate::{DeltaPageLink, DriveId, GraphLink, ItemChange, ItemKind};

        let Ok(endpoints) = crate::endpoints::Endpoints::microsoft() else {
            return;
        };
        let check = |items: &[ItemChange], links: &[&GraphLink]| {
            assert!(items.len() <= crate::MAX_PAGE_ITEMS, "too many items");
            let mut roots = items.iter().filter_map(|item| match item {
                ItemChange::Present(item) if item.kind == ItemKind::Root => Some(&item.id),
                _ => None,
            });
            if let Some(root) = roots.next() {
                assert!(roots.all(|other| other == root), "two roots");
                assert!(
                    !items
                        .iter()
                        .any(|item| matches!(item, ItemChange::Deleted(gone) if &gone.id == root)),
                    "a deleted root"
                );
            }
            for item in items {
                if let ItemChange::Unusable(item) = item {
                    assert_ne!(item.parent.as_ref(), Some(&item.id), "its own parent");
                    let name = item.name.as_deref().unwrap_or("x");
                    assert!(
                        !name.is_empty() && name.len() <= crate::MAX_NAME_LEN,
                        "an unusable name"
                    );
                }
                if let ItemChange::Present(item) = item {
                    let name = item.name.as_str();
                    assert!(!name.is_empty() && !name.contains(['/', '\0']), "a name");
                    assert_eq!(item.parent.is_none(), item.kind == ItemKind::Root, "parent");
                    if let Some(parent) = &item.parent {
                        assert_ne!(parent.id, item.id, "its own parent");
                    }
                }
            }
            for link in links {
                assert!(
                    crate::listing::link_url(link, &endpoints).is_ok(),
                    "a link off Graph"
                );
            }
        };
        for drive in DRIVES {
            let Ok(drive) = DriveId::new(drive) else {
                return;
            };
            if let Ok(page) = crate::listing::parse_delta_page(body, &drive, &endpoints) {
                let (DeltaPageLink::Next(link) | DeltaPageLink::Final(link)) = &page.link;
                check(&page.items, &[link]);
            }
            if let Ok(page) = crate::listing::parse_children_page(body, &drive, &endpoints) {
                let links: Vec<&GraphLink> = page.next.iter().collect();
                let items: Vec<ItemChange> = (page.items.into_iter().map(ItemChange::Present))
                    .chain(page.unusable.into_iter().map(ItemChange::Unusable))
                    .collect();
                check(&items, &links);
            }
        }
        let error = crate::error::GraphErrorBody::parse(body);
        assert!(
            crate::listing::resync_kind(410, &error).is_some(),
            "a 410 that is not a resync"
        );
        let _ = crate::listing::resync_kind(400, &error);
        let _ = error.details(400);
        if let Ok(text) = std::str::from_utf8(body) {
            let _ = crate::Timestamp::parse(text);
            let _ = crate::ItemName::new(text);
            let _ = crate::ItemId::new(text);
            if let Ok(link) = GraphLink::new(text) {
                let _ = crate::listing::link_url(&link, &endpoints);
            }
        }
    }

    /// Runs every parser of a download's answers on `body`: as text, a `Content-Range`, an
    /// `ETag` and a download address; and as Graph's answer for one item of each of [`DRIVES`].
    ///
    /// # Panics
    ///
    /// When something accepted breaks its rule (a range outside its content, an address that is
    /// not `https` on a public name, an item other than the one asked for): that is a bug, and
    /// the fuzz target's finding.
    pub fn download_answers(body: &[u8]) {
        if let Ok(text) = std::str::from_utf8(body) {
            crate::download::fuzz_answer(text);
        }
        let Ok(asked) = crate::ItemId::new("A1B2C3D4E5F6A7B!101") else {
            return;
        };
        for drive in DRIVES {
            let Ok(drive) = crate::DriveId::new(drive) else {
                return;
            };
            if let Ok(crate::ItemAnswer::Present(item)) =
                crate::item::parse_item(body, &drive, &asked)
            {
                assert!(
                    item.id.as_str().eq_ignore_ascii_case(asked.as_str()),
                    "another item"
                );
            }
        }
    }

    /// Runs every parser of an upload's answers on `body`: an upload session, its state, and as
    /// text an upload address and a file's name; and the check of names on the raw bytes.
    ///
    /// # Panics
    ///
    /// When something accepted breaks its rule: that is a bug, and the fuzz target's finding.
    pub fn upload_answers(body: &[u8]) {
        crate::upload::fuzz_answer(body);
        for kind in [crate::NameFor::File, crate::NameFor::Folder] {
            if crate::check_name(body, kind).is_ok() {
                let name = std::str::from_utf8(body);
                assert!(
                    name.is_ok_and(|name| !name.is_empty() && !name.contains(['/', '\\', ':'])),
                    "a name OneDrive refuses"
                );
            }
        }
    }

    /// Hashes `input` with [`QuickXorHasher`] in one piece and in the pieces `input` itself
    /// describes, with the port of Microsoft's C# in the same pieces and with the naive
    /// implementation; then reads the hash back from its text and parses `input` as a hash.
    /// Each piece's length is the next two bytes of `input` (little-endian, cycling), capped
    /// at what is left: from empty to the whole rest, so pieces within a 160-byte block,
    /// across one and across many all show up.
    ///
    /// # Panics
    ///
    /// When any two of them disagree, or the text does not round-trip: that is a bug, and the
    /// fuzz target's finding.
    pub fn quickxor(input: &[u8]) {
        let whole = QuickXorHash::of(input);

        let mut pieces = QuickXorHasher::new();
        let mut microsoft = QuickXorMicrosoftReference::new();
        let mut rest = input;
        let mut lengths = input
            .chunks(2)
            .map(|pair| match *pair {
                [low, high] => u16::from_le_bytes([low, high]),
                [low] => u16::from(low),
                _ => 0,
            })
            .cycle();
        while !rest.is_empty() {
            let length = usize::from(lengths.next().unwrap_or(1)).min(rest.len());
            if length == 0 {
                // An empty piece must change nothing; then one byte, so the loop moves on.
                pieces.update(&[]);
                microsoft.update(&[]);
            }
            let (piece, after) = rest.split_at(length.max(1));
            pieces.update(piece);
            microsoft.update(piece);
            rest = after;
        }
        assert_eq!(
            pieces.byte_count(),
            u64::try_from(input.len()).unwrap_or(u64::MAX)
        );
        assert_eq!(pieces.finish(), whole, "pieces differ from one piece");
        assert_eq!(
            &microsoft.finish(),
            whole.as_bytes(),
            "differs from Microsoft's"
        );
        assert_eq!(
            &quickxor_naive(input),
            whole.as_bytes(),
            "differs from the naive one"
        );

        let text = whole.to_string();
        assert_eq!(
            text.parse::<QuickXorHash>(),
            Ok(whole),
            "the text does not round-trip"
        );
        if let Ok(text) = std::str::from_utf8(input)
            && let Ok(parsed) = text.parse::<QuickXorHash>()
        {
            // Only Graph's canonical form parses, so the text comes back unchanged.
            assert_eq!(parsed.to_string(), text, "a non-canonical text parsed");
        }
    }
}
