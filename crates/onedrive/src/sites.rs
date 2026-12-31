//! `SharePoint` sites and their document libraries: finding the one a user wants to sync (ARCHITECTURE
//! §5, "SharePoint libraries"). Nothing here syncs; a library that was found is a drive like the
//! user's own, with a [`DriveId`] for every other call of this crate.
//!
//! - **Permissions.** Looking for sites ([`Graph::sites_page`], [`Graph::site_at`]) needs
//!   [`PERMISSION`], which the ordinary sign-in does not ask for: these two go out with a token of
//!   their own, and are refused with [`Error::SitesPermission`] without it. So does the question for a
//!   library's required columns ([`Graph::required_columns`]). Everything else here goes
//!   out with the account's own token. Microsoft may put every permission that was agreed to into that one
//!   too, this one included (ARCHITECTURE §5, to be seen live): the ordinary token is not relied on for it.
//! - **Addresses the user pasted** are only read for what they name. Nothing is ever sent to them: Graph
//!   is asked about them. A link made with "Share" is looked at, never accepted.
//! - **Answers** are lists to choose from. An entry that cannot be used is left out, which can
//!   delete nothing: no synced library is ever looked for in them.
//! - Names and addresses of sites tell who the user works for: they are never logged, and errors have
//!   none.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde::de::IgnoredAny;
use url::Url;

use crate::endpoints::Endpoints;
use crate::error::{Error, GraphErrorBody, ProviderDetails};
use crate::graph::{Answer, Graph};
use crate::item::ItemAnswer;
use crate::items::{DriveId, Facet, InvalidValue, ItemId, ItemKind, ItemName, Lenient, MAX_ID_LEN};
use crate::listing::{
    GraphLink, checked_link, encode_segment, graph_address, link_url, plain_address, provider,
};
use crate::oauth::SCOPES;
use crate::sharepoint::{UploadProblem, organisation_host};

/// The delegated permission looking for sites needs: the least one Microsoft names for the followed
/// sites, the search and a site by its address.
pub(crate) const PERMISSION: &str = "Sites.Read.All";

/// What the token for it is kept under beside `SharePoint`'s: Graph's own host.
pub(crate) const TOKEN_KEY: &str = "graph.microsoft.com";

/// The fields asked of a site.
const SITE_FIELDS: &str = "$select=id,displayName,name,webUrl,isPersonalSite";

/// The fields asked of a library.
const LIBRARY_FIELDS: &str = "$select=id,name,driveType,webUrl";

/// The fields asked of what an address leads to.
const PLACE_FIELDS: &str = "$select=id,name,root,folder,parentReference";

/// The most bytes read of one answer: sites and libraries come with a few short fields.
pub(crate) const ANSWER_CAP: usize = 2 * 1024 * 1024;

/// The longest text searched for, in characters.
const MAX_SEARCH: usize = 200;

/// The longest name kept, in characters: `SharePoint` allows 255 in a file's or a library's name.
const MAX_SHOWN: usize = 255;

/// The longest address accepted, in bytes.
const MAX_ADDRESS_LEN: usize = 8 * 1024;

/// The scopes of a sign-in that asks for the permission.
pub(crate) fn sign_in_scopes() -> String {
    format!("{SCOPES} {PERMISSION}")
}

/// The scopes of the token: the permission, and what brings the ID token and the rotated refresh token,
/// as in every other refresh.
pub(crate) fn token_scopes() -> String {
    format!("openid profile offline_access https://graph.microsoft.com/{PERMISSION}")
}

/// What stands between an account and looking for `SharePoint` sites, and who can change it
/// ([`Error::SitesPermission`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SitesProblem {
    /// The permission was not agreed to yet: a sign-in that asks for it is the way
    /// ([`OAuthClient::start_browser_sign_in_for_sites`](crate::OAuthClient::start_browser_sign_in_for_sites)).
    ConsentMissing,
    /// Only an administrator of the organisation can agree to it
    /// ([`TenantId::sites_consent_address`](crate::TenantId::sites_consent_address)).
    AdminApproval,
    /// The app registration does not allow asking for it: whoever owns it adds it.
    NotRegistered,
    /// The organisation's rules refuse it, or Graph does not take the token.
    Blocked,
    /// A personal account has no sites. Microsoft is not asked.
    PersonalAccount,
}

impl SitesProblem {
    /// The error's stable code ([`Error::code`]).
    pub(crate) fn code(self) -> &'static str {
        match self {
            Self::ConsentMissing => "sites_consent_missing",
            Self::AdminApproval => "sites_admin_approval_required",
            Self::NotRegistered => "sites_permission_not_registered",
            Self::Blocked => "sites_blocked_by_policy",
            Self::PersonalAccount => "sites_personal_account",
        }
    }
}

/// What has to happen, for the error's text.
impl fmt::Display for SitesProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ConsentMissing => "it was not agreed to",
            Self::AdminApproval => "an administrator has to approve it",
            Self::NotRegistered => "the app registration does not list it",
            Self::Blocked => "the organisation does not allow it",
            Self::PersonalAccount => "a personal account has no sites",
        })
    }
}

/// The token endpoint refuses both permissions in the same words.
impl From<UploadProblem> for SitesProblem {
    fn from(problem: UploadProblem) -> Self {
        match problem {
            UploadProblem::ConsentMissing => Self::ConsentMissing,
            UploadProblem::AdminApproval => Self::AdminApproval,
            UploadProblem::NotRegistered => Self::NotRegistered,
            UploadProblem::Blocked => Self::Blocked,
        }
    }
}

/// A site's id, as Graph gives it: the organisation's host, the site collection's id and the site's,
/// with commas between them.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SiteId(String);

impl SiteId {
    /// `id` as it is.
    ///
    /// # Errors
    ///
    /// [`InvalidValue`] unless `id` is at most [`MAX_ID_LEN`] bytes of letters, digits, `.` and `-`, in
    /// three parts with commas between them.
    pub fn new(id: &str) -> Result<Self, InvalidValue> {
        let is_part = |part: &str| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".-".contains(&byte))
        };
        if id.len() > MAX_ID_LEN {
            Err(InvalidValue::new(
                "a site id",
                "must be at most 512 bytes long",
            ))
        } else if id.split(',').count() != 3 || !id.split(',').all(is_part) {
            Err(InvalidValue::new(
                "a site id",
                "must be a host and two ids with commas between them",
            ))
        } else {
            Ok(Self(id.to_owned()))
        }
    }

    /// The id.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Without the id, which begins with the organisation's name.
impl fmt::Debug for SiteId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SiteId({} bytes)", self.0.len())
    }
}

/// A `SharePoint` site, to choose from. `Debug` leaves out its name and address.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Site {
    /// Its id, for [`LibrariesFrom::Site`].
    pub id: SiteId,
    /// Its title, as Microsoft gives it: text from outside, without control characters. Two sites may
    /// have the same one.
    pub name: String,
    /// Its address in the browser, when it is one of an organisation's `SharePoint`. It tells two
    /// sites of one name apart.
    pub address: Option<String>,
}

impl fmt::Debug for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Site")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// A document library, to choose from. `Debug` leaves out its name and address.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Library {
    /// The library as a drive, for every other call of this crate.
    pub drive: DriveId,
    /// Its title, as Microsoft gives it: text from outside, without control characters.
    pub name: String,
    /// Its address in the browser, when it is one of an organisation's `SharePoint`.
    pub address: Option<String>,
}

impl fmt::Debug for Library {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Library")
            .field("drive", &self.drive)
            .finish_non_exhaustive()
    }
}

impl Library {
    /// The name its site has in its address (`Team` in `…/sites/Team/Shared%20Documents`), for a library
    /// whose site was not looked at. `None` for one of the organisation's root site.
    #[must_use]
    pub fn site_in_address(&self) -> Option<String> {
        let address = SharePointAddress::parse(self.address.as_deref()?).ok()?;
        let site = address.site?;
        let (_, name) = site.split_once('/')?;
        shown(Some(decoded(name)))
    }
}

/// Where an address leads. `Debug` has the two ids alone.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LibraryPlace {
    /// The library.
    pub library: Library,
    /// The folder in it: the address's own, or the one its file lies in. `None` for the library as a
    /// whole, and for a file outside its folders.
    pub folder: Option<LibraryFolder>,
}

impl fmt::Debug for LibraryPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LibraryPlace")
            .field("library", &self.library)
            .field("folder", &self.folder)
            .finish()
    }
}

/// A folder of a library that an address leads to. `Debug` leaves out its name and path.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LibraryFolder {
    /// The folder. This is what it is known by: names and places change.
    pub id: ItemId,
    /// Its name, when Graph says one that can be used.
    pub name: Option<ItemName>,
    /// The folders from the library's top down to it, itself the last, when Graph says. Only to show:
    /// a local path is never built from it.
    pub path: Option<Vec<ItemName>>,
}

impl fmt::Debug for LibraryFolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LibraryFolder")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl LibraryFolder {
    /// The folder `name` in the folders `above` it.
    fn below(id: ItemId, above: Option<Vec<ItemName>>, name: Option<ItemName>) -> Self {
        let path = above.zip(name.clone()).map(|(mut path, name)| {
            path.push(name);
            path
        });
        Self { id, name, path }
    }
}

/// Where a request for sites starts.
#[derive(Clone, Copy, Debug)]
pub enum SitesFrom<'a> {
    /// The sites the user follows. Microsoft notes that this list "might return incorrect results", so
    /// one that is empty does not mean that there are none.
    Followed,
    /// The sites of the organisation that match these words, as far as the user may see them.
    Search(&'a str),
    /// The `next` link of an earlier page.
    Link(&'a GraphLink),
}

/// One page of sites.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SitesPage {
    /// The sites, in Graph's order, without the ones that only hold a person's `OneDrive`.
    pub sites: Vec<Site>,
    /// The next page's link, or `None` on the last page.
    pub next: Option<GraphLink>,
}

/// Where a request for libraries starts.
#[derive(Clone, Copy, Debug)]
pub enum LibrariesFrom<'a> {
    /// The libraries of this site.
    Site(&'a SiteId),
    /// The `next` link of an earlier page.
    Link(&'a GraphLink),
}

/// One page of a site's libraries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LibrariesPage {
    /// The document libraries, in Graph's order. The ones `SharePoint` keeps for itself are not there.
    pub libraries: Vec<Library>,
    /// The next page's link, or `None` on the last page.
    pub next: Option<GraphLink>,
}

/// What an address stands for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found<T> {
    /// This.
    There(T),
    /// Nothing the user can see. `SharePoint` may say so of what it only keeps from them.
    Nothing,
    /// The user may not open it.
    NoAccess,
    /// Something else: somebody's `OneDrive`, or a link that names no site.
    SomethingElse,
}

impl<T> Found<T> {
    fn map<U>(self, change: impl FnOnce(T) -> U) -> Found<U> {
        match self {
            Self::There(found) => Found::There(change(found)),
            Self::Nothing => Found::Nothing,
            Self::NoAccess => Found::NoAccess,
            Self::SomethingElse => Found::SomethingElse,
        }
    }
}

/// Why a text is no address of a site or a library.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum AddressProblem {
    /// It is no web address, or a very long one.
    #[error("this is not a web address")]
    NotAnAddress,
    /// It is not `https` on an organisation's `sharepoint.com`.
    #[error("this is not an address of a SharePoint site")]
    NotSharePoint,
}

/// The address of a site, of a library or of a folder in one, as the user copied it from the browser or
/// from "Share". Only `https` on an organisation's own `sharepoint.com` host.
#[derive(Clone, PartialEq, Eq)]
pub struct SharePointAddress {
    /// What Graph is asked about: without what only says how the page is shown.
    item: Url,
    host: String,
    /// The site's path (`sites/Team`), empty for the organisation's root site, `None` when the address
    /// does not say.
    site: Option<String>,
}

/// Without the address, which names the organisation.
impl fmt::Debug for SharePointAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SharePointAddress").finish_non_exhaustive()
    }
}

impl SharePointAddress {
    /// Reads what the user pasted. `https://` may be missing, as some browsers don't show it.
    ///
    /// # Errors
    ///
    /// [`AddressProblem`].
    pub fn parse(text: &str) -> Result<Self, AddressProblem> {
        let text = text.trim();
        if text.is_empty() || text.len() > MAX_ADDRESS_LEN || text.contains(char::is_control) {
            return Err(AddressProblem::NotAnAddress);
        }
        let url = if text.contains("://") {
            Url::parse(text)
        } else {
            Url::parse(&format!("https://{text}"))
        };
        let mut item = url.map_err(|_| AddressProblem::NotAnAddress)?;
        let host = organisation_host(&item).ok_or(AddressProblem::NotSharePoint)?;
        item.set_fragment(None);

        let segments: Vec<String> = item
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect();
        // `/:f:/s/Team/…`: a link made with "Share". What opens it is in the whole of it.
        let is_link = segments.first().is_some_and(|first| first.starts_with(':'));
        if is_link {
            return Ok(Self {
                item,
                host,
                site: None,
            });
        }
        if let Some(path) = shown_folder(&item, &segments) {
            item.set_path(&path);
        }
        item.set_query(None);
        let site = site_path(&host, &segments);
        Ok(Self { item, host, site })
    }

    /// The address as Graph takes one: `u!` and the address in base64url.
    fn token(&self) -> String {
        format!("u!{}", URL_SAFE_NO_PAD.encode(self.item.as_str()))
    }
}

/// The path of what a library's own page shows. In the browser that page is
/// `{library}/Forms/{view}.aspx`, and a folder in it is the query's `id`, a path on the server.
fn shown_folder(url: &Url, segments: &[String]) -> Option<String> {
    let [library @ .., forms, page] = segments else {
        return None;
    };
    let is_page = page
        .rsplit_once('.')
        .is_some_and(|(_, ending)| ending.eq_ignore_ascii_case("aspx"));
    if !is_page || !forms.eq_ignore_ascii_case("forms") || library.is_empty() {
        return None;
    }
    let folder = url
        .query_pairs()
        .find(|(name, value)| name == "id" && value.starts_with('/'));
    Some(match folder {
        Some((_, path)) => {
            let encoded: Vec<String> = path.split('/').map(encode_segment).collect();
            encoded.join("/")
        }
        None => format!("/{}", library.join("/")),
    })
}

/// The path of the site an address lies in. A site below another one cannot be told from a library,
/// so its parent is given; the search finds it.
fn site_path(host: &str, segments: &[String]) -> Option<String> {
    // `contoso-my.sharepoint.com` holds the people's OneDrives, and no sites.
    if host.split('.').next()?.ends_with("-my") {
        return None;
    }
    match segments {
        [kind, name, ..]
            if kind.eq_ignore_ascii_case("sites") || kind.eq_ignore_ascii_case("teams") =>
        {
            is_plain(name).then(|| format!("{}/{name}", kind.to_ascii_lowercase()))
        }
        _ => Some(String::new()),
    }
}

/// Whether a segment of an address, encoded as it is, stays one segment in Graph's `:/path` syntax.
fn is_plain(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    segment
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"-._~%'()".contains(&byte))
        && !["%2f", "%5c", "%3a", "%25"]
            .iter()
            .any(|special| lower.contains(special))
}

/// A segment of an address as text.
fn decoded(segment: &str) -> String {
    let query = segment.replace('+', "%2B").replace('&', "%26");
    url::form_urlencoded::parse(format!("x={query}").as_bytes())
        .next()
        .map(|(_, value)| value.into_owned())
        .unwrap_or_default()
}

/// A name as it may be shown: without control characters, not empty, and not longer than names are.
pub(crate) fn shown(name: Option<String>) -> Option<String> {
    let name: String = name?
        .chars()
        .filter(|letter| !letter.is_control())
        .take(MAX_SHOWN)
        .collect();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

/// An address Microsoft gave, when it may be opened in the browser.
fn browser_address(address: Option<String>) -> Option<String> {
    let address = address.filter(|address| address.len() <= MAX_ADDRESS_LEN)?;
    let url = Url::parse(&address).ok()?;
    organisation_host(&url).map(|_| String::from(url))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSite {
    #[serde(default)]
    id: Lenient<String>,
    #[serde(default)]
    display_name: Lenient<String>,
    #[serde(default)]
    name: Lenient<String>,
    #[serde(default)]
    web_url: Lenient<String>,
    #[serde(default)]
    is_personal_site: Lenient<bool>,
}

impl RawSite {
    fn is_personal(&self) -> bool {
        self.is_personal_site.0 == Some(true)
    }

    /// `None` when its id cannot be used.
    fn site(self) -> Option<Site> {
        let id = SiteId::new(&self.id.0?).ok()?;
        let name = shown(self.display_name.0).or_else(|| shown(self.name.0));
        let address = browser_address(self.web_url.0);
        // The root site may have no title: its host tells which it is.
        let name = name.or_else(|| shown(id.as_str().split(',').next().map(str::to_owned)))?;
        Some(Site { id, name, address })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawLibrary {
    #[serde(default)]
    id: Lenient<String>,
    #[serde(default)]
    name: Lenient<String>,
    #[serde(default)]
    drive_type: Lenient<String>,
    #[serde(default)]
    web_url: Lenient<String>,
}

impl RawLibrary {
    fn is_library(&self) -> bool {
        self.drive_type.0.as_deref() == Some("documentLibrary")
    }

    /// `None` when its id cannot be used.
    fn library(self) -> Option<Library> {
        let drive = DriveId::new(&self.id.0?).ok()?;
        let address = browser_address(self.web_url.0);
        let name = shown(self.name.0)
            .or_else(|| {
                let (_, last) = address.as_deref()?.rsplit_once('/')?;
                shown(Some(decoded(last)))
            })
            .unwrap_or_else(|| "Library".to_owned());
        Some(Library {
            drive,
            name,
            address,
        })
    }
}

#[derive(Deserialize)]
#[serde(bound = "T: serde::de::DeserializeOwned")]
struct RawPage<T> {
    value: Vec<Lenient<T>>,
    #[serde(default, rename = "@odata.nextLink")]
    next_link: Option<String>,
}

/// The entries of a page that could be read, and its next link on Graph.
fn read_page<T: serde::de::DeserializeOwned>(
    body: &[u8],
    endpoints: &Endpoints,
) -> Result<(Vec<T>, Option<GraphLink>), Error> {
    let raw: RawPage<T> = serde_json::from_slice(body).map_err(|_| Error::InvalidResponse {
        reason: "a page of sites or libraries is not valid",
    })?;
    let next = raw
        .next_link
        .map(|next| checked_link(&next, endpoints))
        .transpose()?;
    let entries = raw.value.into_iter().filter_map(|entry| entry.0).collect();
    Ok((entries, next))
}

pub(crate) fn parse_sites_page(body: &[u8], endpoints: &Endpoints) -> Result<SitesPage, Error> {
    let (raw, next) = read_page::<RawSite>(body, endpoints)?;
    let sites = raw
        .into_iter()
        .filter(|site| !site.is_personal())
        .filter_map(RawSite::site)
        .collect();
    Ok(SitesPage { sites, next })
}

pub(crate) fn parse_libraries_page(
    body: &[u8],
    endpoints: &Endpoints,
) -> Result<LibrariesPage, Error> {
    let (raw, next) = read_page::<RawLibrary>(body, endpoints)?;
    let libraries = raw
        .into_iter()
        .filter(RawLibrary::is_library)
        .filter_map(RawLibrary::library)
        .collect();
    Ok(LibrariesPage { libraries, next })
}

pub(crate) fn parse_site(body: &[u8]) -> Result<Found<Site>, Error> {
    const INVALID: Error = Error::InvalidResponse {
        reason: "Graph's site is not valid",
    };
    let raw: RawSite = serde_json::from_slice(body).map_err(|_| INVALID)?;
    if raw.is_personal() {
        return Ok(Found::SomethingElse);
    }
    raw.site().map(Found::There).ok_or(INVALID)
}

/// The library `asked`. Whoever is told [`Found::SomethingElse`] or [`Found::Nothing`] stops syncing it, so
/// only an answer that is understood says so; every other one is an error.
pub(crate) fn parse_library(body: &[u8], asked: &DriveId) -> Result<Found<Library>, Error> {
    let invalid = |reason| Error::InvalidResponse { reason };
    let raw: RawLibrary =
        serde_json::from_slice(body).map_err(|_| invalid("Graph's drive is not valid"))?;
    // What is said of another drive, or of none, says nothing about this one.
    let id = raw.id.0.as_deref().and_then(|id| DriveId::new(id).ok());
    let id = id.ok_or_else(|| invalid("a library has no id that can be used"))?;
    if !id.same_drive(asked) {
        return Err(invalid("Graph gave another library than the one asked for"));
    }
    match raw.drive_type.0.as_deref() {
        Some("documentLibrary") => raw
            .library()
            .map(Found::There)
            .ok_or_else(|| invalid("a library has no id that can be used")),
        Some("personal" | "business") => Ok(Found::SomethingElse),
        _ => Err(invalid("Graph does not say what kind of drive this is")),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawShared {
    #[serde(default)]
    id: Lenient<String>,
    #[serde(default)]
    name: Lenient<String>,
    #[serde(default)]
    root: Facet<IgnoredAny>,
    #[serde(default)]
    folder: Facet<IgnoredAny>,
    #[serde(default)]
    parent_reference: Lenient<RawParent>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawParent {
    #[serde(default)]
    drive_id: Lenient<String>,
    #[serde(default)]
    id: Lenient<String>,
    #[serde(default)]
    path: Lenient<String>,
}

/// What an address leads to: the drive, and the place in it.
pub(crate) struct Shared {
    pub(crate) drive: DriveId,
    place: Place,
}

enum Place {
    /// The drive as a whole, or a file outside its folders.
    Top,
    Folder(LibraryFolder),
    /// The folder with this id, of which Graph said no more. It may be the drive's top.
    Unsure(ItemId),
}

/// The drive the item behind an address lies in, and the folder it leads to.
pub(crate) fn parse_shared(body: &[u8]) -> Result<Shared, Error> {
    let invalid = |reason| Error::InvalidResponse { reason };
    let raw: Option<RawShared> = serde_json::from_slice(body).ok();
    let (raw, parent) = raw
        .and_then(|mut raw| {
            let parent = raw.parent_reference.0.take()?;
            Some((raw, parent))
        })
        .ok_or(invalid("Graph does not say in which drive an item lies"))?;
    let drive = parent.drive_id.0.and_then(|id| DriveId::new(&id).ok());
    let drive = drive.ok_or(invalid("Graph does not say in which drive an item lies"))?;

    if raw.root.is_present() {
        let place = Place::Top;
        return Ok(Shared { drive, place });
    }
    // From here on a folder that cannot be told is an error: taken for the whole library, all of it
    // would be fetched in place of one folder.
    let unknown = || invalid("Graph does not say to which folder an address leads");
    let id = |id: Option<String>| id.and_then(|id| ItemId::new(&id).ok()).ok_or_else(unknown);
    let above = parent.path.0.as_deref().and_then(folders_in);
    let place = if raw.folder.is_present() && parent.id.0.is_none() && parent.path.0.is_none() {
        // The drive's top, or a folder whose parent the user may not see.
        Place::Unsure(id(raw.id.0)?)
    } else if raw.folder.is_present() {
        let name = raw.name.0.and_then(|name| ItemName::new(&name).ok());
        Place::Folder(LibraryFolder::below(id(raw.id.0)?, above, name))
    } else {
        match above {
            Some(path) if path.is_empty() => Place::Top,
            Some(path) => Place::Folder(LibraryFolder {
                id: id(parent.id.0)?,
                name: path.last().cloned(),
                path: Some(path),
            }),
            None => Place::Unsure(id(parent.id.0)?),
        }
    };
    Ok(Shared { drive, place })
}

/// The folders of a `parentReference.path` (`/drives/{id}/root:/Plans/2026`), from the drive's top
/// down: "you can safely ignore everything up to the first `:`", says Microsoft's `itemReference`
/// page. `None` when one of them has no name that can be used.
fn folders_in(path: &str) -> Option<Vec<ItemName>> {
    let (_, below) = path.split_once(':')?;
    below
        .split('/')
        .filter(|segment| !segment.is_empty())
        .map(|segment| ItemName::new(&decoded(segment)).ok())
        .collect()
}

/// The codes of a `403` that is not about what was asked for: Graph's limits, and a permission the app
/// itself does not have.
const NOT_ABOUT_IT: [&str; 4] = [
    "activityLimitReached",
    "throttledRequest",
    "tooManyRequests",
    "Authorization_RequestDenied",
];

impl ProviderDetails {
    /// Whether Graph refused because the user can't open what was asked for, or because it is not there: a `404`, and
    /// every `403` but for Graph's limits and a permission the app itself does not have.
    #[must_use]
    pub fn is_closed_or_gone(&self) -> bool {
        match self.http_status {
            Some(404) => true,
            Some(403) => !NOT_ABOUT_IT
                .iter()
                .any(|other| self.code.eq_ignore_ascii_case(other)),
            _ => false,
        }
    }
}

/// What a refusal says of the one thing that was asked for. Every `403` is "no access", whatever its code,
/// but for [`NOT_ABOUT_IT`].
fn missing<T>(details: ProviderDetails, error: &GraphErrorBody) -> Result<Found<T>, Error> {
    let is_about_it = || {
        !error.codes().any(|code| {
            NOT_ABOUT_IT
                .iter()
                .any(|other| code.eq_ignore_ascii_case(other))
        })
    };
    match details.http_status {
        Some(404) => Ok(Found::Nothing),
        Some(403) if is_about_it() => Ok(Found::NoAccess),
        _ => Err(provider(details)),
    }
}

/// A page that names itself as the next one would never end.
pub(crate) fn ends(from: Option<&GraphLink>, next: Option<&GraphLink>) -> Result<(), Error> {
    if from.is_some() && from == next {
        return Err(Error::InvalidResponse {
            reason: "a page names itself as the next page",
        });
    }
    Ok(())
}

impl Graph {
    /// One page of the sites the user follows (`GET /me/followedSites`), or of the ones that match
    /// some words (`GET /sites?search=`). Words with nothing in them find nothing, and Graph is not
    /// asked.
    ///
    /// # Errors
    ///
    /// [`Error::SitesPermission`] without the permission; [`Error::InvalidResponse`] for a page that
    /// cannot be read, a link that does not point at Graph, and a page that names itself as the next one;
    /// and the errors of every Graph call.
    pub async fn sites_page(&self, from: SitesFrom<'_>) -> Result<SitesPage, Error> {
        let endpoints = self.endpoints();
        let mut link = None;
        let url = match from {
            SitesFrom::Followed => {
                graph_address(endpoints, "me/followedSites", &[], Some(SITE_FIELDS))?
            }
            SitesFrom::Search(words) => {
                let words: String = words.trim().chars().take(MAX_SEARCH).collect();
                if words.is_empty() {
                    return Ok(SitesPage::default());
                }
                let query = format!("search={}&{SITE_FIELDS}", encode_segment(&words));
                graph_address(endpoints, "sites", &[], Some(&query))?
            }
            SitesFrom::Link(next) => {
                link = Some(next);
                link_url(next, endpoints)?
            }
        };
        match self.get_url_for_sites(url, ANSWER_CAP).await? {
            Answer::Ok(body) => {
                let page = parse_sites_page(&body, endpoints)?;
                ends(link, page.next.as_ref())?;
                tracing::debug!(sites = page.sites.len(), "read a page of sites");
                Ok(page)
            }
            Answer::Failed { details, .. } => Err(provider(details)),
        }
    }

    /// The site an address lies in (`GET /sites/{host}:/{path}`): the one whose name follows `/sites/`
    /// or `/teams/`, or the organisation's root site. A link made with "Share" does not name its site
    /// and is [`Found::SomethingElse`]: [`library_at`](Self::library_at) reads those.
    ///
    /// # Errors
    ///
    /// [`Error::SitesPermission`] without the permission, and the errors of every Graph call.
    pub async fn site_at(&self, address: &SharePointAddress) -> Result<Found<Site>, Error> {
        let endpoints = self.endpoints();
        let Some(site) = &address.site else {
            return Ok(Found::SomethingElse);
        };
        let mut path = format!("{}sites/{}", endpoints.graph.path(), address.host);
        if !site.is_empty() {
            path.push_str(":/");
            path.push_str(site);
        }
        let url = plain_address(endpoints, &path, Some(SITE_FIELDS))?;
        match self.get_url_for_sites(url, ANSWER_CAP).await? {
            Answer::Ok(body) => parse_site(&body),
            Answer::Failed { details, error } => missing(details, &error),
        }
    }

    /// One page of a site's document libraries (`GET /sites/{site-id}/drives`), with the account's own
    /// permission.
    ///
    /// # Errors
    ///
    /// [`Error::Provider`] with `403` or `404` for a site the user cannot open;
    /// [`Error::InvalidResponse`] as for [`sites_page`](Self::sites_page); and the errors of every
    /// Graph call.
    pub async fn libraries_page(&self, from: LibrariesFrom<'_>) -> Result<LibrariesPage, Error> {
        let endpoints = self.endpoints();
        let (url, link) = match from {
            LibrariesFrom::Site(site) => {
                let segments = [site.as_str(), "drives"];
                let url = graph_address(endpoints, "sites", &segments, Some(LIBRARY_FIELDS))?;
                (url, None)
            }
            LibrariesFrom::Link(link) => (link_url(link, endpoints)?, Some(link)),
        };
        match self.get_url(url, ANSWER_CAP, None).await? {
            Answer::Ok(body) => {
                let page = parse_libraries_page(&body, endpoints)?;
                ends(link, page.next.as_ref())?;
                tracing::debug!(libraries = page.libraries.len(), "read a page of libraries");
                Ok(page)
            }
            Answer::Failed { details, .. } => Err(provider(details)),
        }
    }

    /// The library `drive` is (`GET /drives/{drive-id}`), with the account's own permission: its name now,
    /// and whether the user can still open it. [`Found::SomethingElse`] for a drive that is somebody's
    /// `OneDrive`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidResponse`] when the answer is about another drive or does not say of what kind this one
    /// is, and the errors of every Graph call.
    pub async fn library(&self, drive: &DriveId) -> Result<Found<Library>, Error> {
        let url = graph_address(
            self.endpoints(),
            "drives",
            &[drive.as_str()],
            Some(LIBRARY_FIELDS),
        )?;
        match self.get_url(url, ANSWER_CAP, None).await? {
            Answer::Ok(body) => parse_library(&body, drive),
            Answer::Failed { details, error } => missing(details, &error),
        }
    }

    /// The library an address lies in, and the folder in it that the address leads to: the library's own
    /// address, one of a folder or file in it, or a link made with "Share"
    /// (`GET /shares/{address}/driveItem`), with the account's own permission. So a library can be
    /// added without the permission to look for sites. The link is not accepted for the user:
    /// one that would first have to be opened in the browser is [`Found::NoAccess`] or [`Found::Nothing`].
    ///
    /// # Errors
    ///
    /// [`Error::InvalidResponse`] when Graph names a place in the library but not which, so that it is
    /// never taken for the whole library; and the errors of every Graph call.
    pub async fn library_at(
        &self,
        address: &SharePointAddress,
    ) -> Result<Found<LibraryPlace>, Error> {
        let token = address.token();
        let url = graph_address(
            self.endpoints(),
            "shares",
            &[&token, "driveItem"],
            Some(PLACE_FIELDS),
        )?;
        match self.get_url(url, ANSWER_CAP, None).await? {
            Answer::Ok(body) => {
                let Shared { drive, place } = parse_shared(&body)?;
                let found = self.library(&drive).await?;
                let folder = match place {
                    Place::Folder(folder) => Some(folder),
                    Place::Unsure(folder) if matches!(found, Found::There(_)) => {
                        self.folder_at(&drive, folder).await?
                    }
                    Place::Top | Place::Unsure(_) => None,
                };
                Ok(found.map(|library| LibraryPlace { library, folder }))
            }
            // The request is a fixed, valid one but for the address: a `400` is about that.
            Answer::Failed { details, .. } if details.http_status == Some(400) => {
                Ok(Found::Nothing)
            }
            Answer::Failed { details, error } => missing(details, &error),
        }
    }

    /// The folder `id` of a library; `None` for the library's top.
    async fn folder_at(&self, drive: &DriveId, id: ItemId) -> Result<Option<LibraryFolder>, Error> {
        Ok(match self.item(drive, &id).await? {
            ItemAnswer::Present(item) if item.kind == ItemKind::Root => None,
            ItemAnswer::Present(item) => {
                let above = item.parent.and_then(|parent| parent.path);
                let above = above.as_deref().and_then(folders_in);
                Some(LibraryFolder::below(id, above, Some(item.name)))
            }
            // Gone since, or without a name: the listing of the library will say so.
            ItemAnswer::Unusable(_) | ItemAnswer::Gone(_) => {
                Some(LibraryFolder::below(id, None, None))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn address(text: &str) -> SharePointAddress {
        SharePointAddress::parse(text).unwrap()
    }

    #[test]
    fn a_site_id_is_a_host_and_two_ids() {
        let id = "contoso.sharepoint.com,2C712604-1370-44E7-A1F5-426573FDA80A,2D2244C3-251A-49EA-93A8-39E1C3A060FE";
        assert_eq!(SiteId::new(id).unwrap().as_str(), id);
        assert!(!format!("{:?}", SiteId::new(id).unwrap()).contains("contoso"));
        let long = format!("a,b,{}", "c".repeat(MAX_ID_LEN));
        for bad in [
            "", "root", "a,b", "a,,b", "a,b,c,d", "a/b,c,d", "a,b,c?", &long,
        ] {
            assert!(SiteId::new(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_address_says_which_site_it_lies_in() {
        for (text, site) in [
            ("https://contoso.sharepoint.com", Some("")),
            (
                "https://contoso.sharepoint.com/Shared%20Documents",
                Some(""),
            ),
            (
                "https://contoso.sharepoint.com/sites/Team",
                Some("sites/Team"),
            ),
            (" contoso.sharepoint.com/sites/Team/ ", Some("sites/Team")),
            (
                "https://CONTOSO.sharepoint.com/Teams/Team/Shared Documents/Plans?web=1#x",
                Some("teams/Team"),
            ),
            ("https://contoso.sharepoint.com/sites/a:b", None),
            ("https://contoso.sharepoint.com/sites/a%2Fb", None),
            ("https://contoso.sharepoint.com/:f:/s/Team/Abc?e=1", None),
            (
                "https://contoso-my.sharepoint.com/personal/user_contoso_example/Documents",
                None,
            ),
        ] {
            assert_eq!(address(text).site.as_deref(), site, "{text}");
        }
        assert!(!format!("{:?}", address("https://contoso.sharepoint.com")).contains("contoso"));
    }

    #[test]
    fn a_librarys_page_in_the_browser_is_read_as_what_it_shows() {
        let base = "https://contoso.sharepoint.com/sites/Team/Shared%20Documents";
        for (text, item) in [
            (format!("{base}/Forms/AllItems.aspx"), base.to_owned()),
            (
                format!(
                    "{base}/Forms/AllItems.aspx?id=%2Fsites%2FTeam%2FShared%20Documents%2FPlans%20100%25&viewid=1"
                ),
                format!("{base}/Plans%20100%25"),
            ),
            // An `id` that is no path is none.
            (format!("{base}/Forms/AllItems.aspx?id=7"), base.to_owned()),
            (format!("{base}/Plans?web=1"), format!("{base}/Plans")),
            (
                "https://contoso.sharepoint.com/:f:/s/Team/Abc?e=1#x".to_owned(),
                "https://contoso.sharepoint.com/:f:/s/Team/Abc?e=1".to_owned(),
            ),
        ] {
            assert_eq!(address(&text).item.as_str(), item, "{text}");
        }
    }

    #[test]
    fn an_address_elsewhere_is_refused() {
        for (text, problem) in [
            ("", AddressProblem::NotAnAddress),
            ("https://", AddressProblem::NotAnAddress),
            (
                "https://contoso.sharepoint.com/a\nb",
                AddressProblem::NotAnAddress,
            ),
            (
                "http://contoso.sharepoint.com/",
                AddressProblem::NotSharePoint,
            ),
            (
                "https://sharepoint.com/sites/Team",
                AddressProblem::NotSharePoint,
            ),
            (
                "https://contoso.sharepoint.com.evil.example/",
                AddressProblem::NotSharePoint,
            ),
            (
                "https://user@contoso.sharepoint.com/",
                AddressProblem::NotSharePoint,
            ),
            (
                "https://evil.example/contoso.sharepoint.com",
                AddressProblem::NotSharePoint,
            ),
            ("file:///etc/passwd", AddressProblem::NotSharePoint),
            ("Team", AddressProblem::NotSharePoint),
        ] {
            assert_eq!(SharePointAddress::parse(text), Err(problem), "{text:?}");
        }
    }

    #[test]
    fn a_librarys_site_is_read_from_its_address() {
        let library = |address: Option<&str>| Library {
            drive: DriveId::new("b!x").unwrap(),
            name: "Documents".to_owned(),
            address: address.map(str::to_owned),
        };
        for (address, site) in [
            (
                Some("https://contoso.sharepoint.com/sites/Team%20One/Shared%20Documents"),
                Some("Team One"),
            ),
            (
                Some("https://contoso.sharepoint.com/Shared%20Documents"),
                None,
            ),
            (None, None),
        ] {
            assert_eq!(library(address).site_in_address().as_deref(), site);
        }
    }

    /// What an address leads to, as text: the folder's id, its name and its path.
    fn place(json: &str) -> Result<String, &'static str> {
        let text = |name: &ItemName| name.as_str().to_owned();
        match parse_shared(json.as_bytes()) {
            Ok(shared) => Ok(match shared.place {
                Place::Top => "top".to_owned(),
                Place::Unsure(id) => format!("ask {id}"),
                Place::Folder(folder) => {
                    let path = folder.path.map(|path| {
                        let names: Vec<String> = path.iter().map(text).collect();
                        names.join(" > ")
                    });
                    format!(
                        "{} {:?} {path:?}",
                        folder.id,
                        folder.name.as_ref().map(text)
                    )
                }
            }),
            Err(Error::InvalidResponse { reason }) => Err(reason),
            Err(other) => panic!("{other:?}"),
        }
    }

    #[test]
    fn an_address_leads_to_a_folder_or_to_the_whole_library() {
        let below = r#""parentReference":{"driveId":"b!x","id":"P","path":"/drives/b!x/root:"#;
        for (item, expected) in [
            (
                r#"{"id":"R","name":"root","root":{},"folder":{},"parentReference":{"driveId":"b!x"}}"#.to_owned(),
                "top",
            ),
            // Nothing above it and no facet: never the whole library without a look.
            (
                r#"{"id":"R","folder":{},"parentReference":{"driveId":"b!x"}}"#.to_owned(),
                "ask R",
            ),
            (
                format!(r#"{{"id":"F","name":"Plans","folder":{{}},{below}"}}}}"#),
                r#"F Some("Plans") Some("Plans")"#,
            ),
            (
                format!(r#"{{"id":"F","name":"50% + c","folder":{{}},{below}/A%20b/c%2Bd+e:f%25"}}}}"#),
                r#"F Some("50% + c") Some("A b > c+d+e:f% > 50% + c")"#,
            ),
            // As far as Graph says it.
            (
                r#"{"id":"F","name":"Plans","folder":{},"parentReference":{"driveId":"b!x","id":"P"}}"#.to_owned(),
                r#"F Some("Plans") None"#,
            ),
            (
                format!(r#"{{"id":"F","folder":{{}},{below}/A"}}}}"#),
                "F None None",
            ),
            (
                format!(r#"{{"id":"F","name":"Plans","folder":{{}},{below}/a%2Fb"}}}}"#),
                r#"F Some("Plans") None"#,
            ),
            // A file, and a notebook, are in a folder.
            (
                format!(r#"{{"id":"X","name":"a.txt",{below}/A/B"}}}}"#),
                r#"P Some("B") Some("A > B")"#,
            ),
            (format!(r#"{{"id":"X","name":"a.txt",{below}"}}}}"#), "top"),
            (
                r#"{"id":"X","name":"a.txt","parentReference":{"driveId":"b!x","id":"P"}}"#.to_owned(),
                "ask P",
            ),
        ] {
            assert_eq!(place(&item).as_deref(), Ok(expected), "{item}");
        }
    }

    #[test]
    fn a_folder_that_cannot_be_told_is_never_the_whole_library() {
        for item in [
            r#"{"folder":{},"parentReference":{"driveId":"b!x","id":"P"}}"#,
            r#"{"id":"not an id","folder":{},"parentReference":{"driveId":"b!x","id":"P"}}"#,
            r#"{"id":"X","parentReference":{"driveId":"b!x","path":"/drive/root:/A"}}"#,
            r#"{"id":"X","parentReference":{"driveId":"b!x","id":"not an id"}}"#,
            r#"{"id":"X","parentReference":{"driveId":"b!x"}}"#,
        ] {
            assert!(place(item).unwrap_err().contains("which folder"), "{item}");
        }
        for item in [
            "",
            "[]",
            r#"{"id":"F","folder":{}}"#,
            r#"{"id":"F","folder":{},"parentReference":{"driveId":"not an id"}}"#,
        ] {
            assert!(place(item).unwrap_err().contains("which drive"), "{item}");
        }
    }

    #[test]
    fn only_an_answer_that_is_understood_says_what_a_drive_is() {
        let asked = DriveId::new("b!x").unwrap();
        let library = |body: &str| parse_library(body.as_bytes(), &asked);
        let found =
            library(r#"{"id":"b!x","name":"Plans","driveType":"documentLibrary"}"#).unwrap();
        assert!(matches!(found, Found::There(library) if library.name == "Plans"));
        for kind in ["personal", "business"] {
            let body = format!(r#"{{"id":"b!x","driveType":"{kind}"}}"#);
            assert_eq!(library(&body).unwrap(), Found::SomethingElse, "{body}");
        }
        for body in [
            "",
            "[]",
            "{}",
            r#"{"id":"b!x"}"#,
            r#"{"id":"b!x","driveType":7}"#,
            r#"{"id":"b!x","driveType":null}"#,
            r#"{"id":"b!x","driveType":"somethingNew"}"#,
            r#"{"driveType":"documentLibrary"}"#,
            r#"{"driveType":"business"}"#,
            r#"{"id":"not an id","driveType":"business"}"#,
            r#"{"id":"b!y","driveType":"business"}"#,
            r#"{"id":"b!y","driveType":"documentLibrary"}"#,
        ] {
            assert!(
                matches!(library(body), Err(Error::InvalidResponse { .. })),
                "{body}"
            );
        }
    }

    #[test]
    fn a_403_is_no_access_unless_it_is_about_something_else() {
        let said = |status, body: &str| {
            let error = GraphErrorBody::parse(body.as_bytes());
            missing::<()>(error.details(status), &error)
        };
        for body in [
            r#"{"error":{"code":"accessDenied"}}"#,
            r#"{"error":{"code":"notAllowed"}}"#,
            r#"{"error":{"code":"accessDenied","innerError":{"code":"siteLocked"}}}"#,
            "",
        ] {
            assert_eq!(said(403, body).unwrap(), Found::NoAccess, "{body}");
        }
        for body in [
            r#"{"error":{"code":"activityLimitReached"}}"#,
            r#"{"error":{"code":"accessDenied","innerError":{"code":"throttledRequest"}}}"#,
            r#"{"error":{"code":"TooManyRequests"}}"#,
            r#"{"error":{"code":"Authorization_RequestDenied"}}"#,
        ] {
            assert!(
                matches!(said(403, body), Err(Error::Provider { .. })),
                "{body}"
            );
        }
        assert_eq!(said(404, "").unwrap(), Found::Nothing);
        assert!(said(400, r#"{"error":{"code":"accessDenied"}}"#).is_err());
    }

    #[test]
    fn a_limit_of_graph_closes_nothing() {
        let says = |http_status, code: &str| {
            let details = ProviderDetails {
                code: code.to_owned(),
                http_status,
                ..ProviderDetails::default()
            };
            details.is_closed_or_gone()
        };
        assert!(says(Some(404), "itemNotFound") && says(Some(403), "accessDenied"));
        assert!(says(Some(403), "") && says(Some(403), "aLaterCode"));
        for code in NOT_ABOUT_IT {
            assert!(!says(Some(403), code), "{code}");
        }
        assert!(!says(Some(500), "accessDenied") && !says(None, "accessDenied"));
    }

    #[test]
    fn debug_shows_no_name_and_no_address() {
        let secret = |text: &str| format!("Secret {text}");
        let address = Some("https://contoso.sharepoint.com/sites/Secret".to_owned());
        let library = Library {
            drive: DriveId::new("b!x").unwrap(),
            name: secret("library"),
            address: address.clone(),
        };
        let site = Site {
            id: SiteId::new("contoso.sharepoint.com,1,2").unwrap(),
            name: secret("site"),
            address,
        };
        let name = ItemName::new("Secret folder").unwrap();
        let folder = LibraryFolder::below(ItemId::new("F").unwrap(), Some(Vec::new()), Some(name));
        let place = LibraryPlace {
            library: library.clone(),
            folder: Some(folder),
        };
        let sites = SitesPage {
            sites: vec![site],
            next: None,
        };
        let libraries = LibrariesPage {
            libraries: vec![library],
            next: None,
        };
        let text = format!("{sites:?} {libraries:?} {:?}", Found::There(place));
        assert!(!text.contains("Secret"), "{text}");
        assert!(!text.contains("contoso"), "{text}");
        assert!(text.contains("b!x"), "{text}");
    }

    #[test]
    fn a_name_is_shown_without_control_characters_and_cut() {
        let name = |text: &str| shown(Some(text.to_owned()));
        assert_eq!(name(" a\u{1b}\nb ").as_deref(), Some("ab"));
        assert_eq!(name(" \n"), None);
        assert_eq!(name(&"x".repeat(1_000)).unwrap().len(), MAX_SHOWN);
    }

    proptest! {
        /// Whatever was pasted, Graph is asked about an address on an organisation's `SharePoint`, and
        /// the site's path adds nothing to Graph's address.
        #[test]
        fn a_pasted_address_stays_on_sharepoint(
            path in "[a-zA-Z0-9.:/\\\\%?#&=+@' -]{0,60}",
            forms in proptest::bool::ANY,
        ) {
            let forms = if forms { "/Forms/AllItems.aspx?id=/x" } else { "" };
            let text = format!("https://contoso.sharepoint.com/{path}{forms}");
            if let Ok(address) = SharePointAddress::parse(&text) {
                prop_assert_eq!(organisation_host(&address.item), Some(address.host.clone()));
                if let Some(site) = &address.site {
                    prop_assert!(site.is_empty() || site.split('/').count() == 2);
                    prop_assert!(!site.contains([':', '?', '#', '\\']), "{}", site);
                }
            }
        }
    }
}
