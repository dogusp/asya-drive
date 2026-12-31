//! Finding the `SharePoint` libraries of an account and adding one (ARCHITECTURE §5, "SharePoint libraries"; DESIGN
//! §22.3, §22.4), and what else is about a library alone.
//!
//! - **Everything is asked with the account's own session,** once its identity check passed. The permission to look for sites
//!   is a second access token of that session, in memory only (`asya_drive_onedrive`); a refusal of it says nothing of
//!   the account and changes nothing of its state.
//! - **What a caller was shown is remembered for that caller,** until it leaves the bus: how a list goes on, so that no
//!   link of Microsoft's goes through the interface, and the titles of the sites, which only the permission gives and
//!   a library's own answer does not have. Nothing of it is stored. A caller can only go on with its own lists.
//! - **An address is only read for what it names.** It is neither stored nor logged as it was given, nor opened.
//! - **A library is asked for once more when it is added:** its names and its address are Microsoft's, never the
//!   caller's.

pub(crate) mod wire;

use std::{
    collections::{HashMap, VecDeque},
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_ipc::{
    DaemonError,
    types::{AccountState, OtherKind, StorageError},
};
use asya_drive_log::chain;
use asya_drive_onedrive::{
    self as onedrive, DriveId, Found, Graph, GraphLink, ItemAnswer, ItemId, ItemKind,
    LibrariesFrom, RemoteKind, SharePointAddress, SiteId, SitesFrom, SitesProblem,
};
use asya_drive_secrets::ExposeSecret as _;
use tracing::{debug, info};
use zbus::names::OwnedUniqueName;

use crate::{
    Core, Running, account,
    cancel::Cancel,
    details::Known,
    errors,
    libraries::{LibraryRecord, MAX_LIBRARIES},
    pending,
    provider::{Error as ProviderError, Trouble},
    shared::{Library, Shared, State},
    shown_account, signin, signout, unknown_account,
};
pub use crate::{
    libraries::{StartsWith, Writing},
    live::OutOfReach,
};

/// How long a question waits for the account's session, which the first check after a start or a sign-in gives.
const SESSION_WAIT: Duration = Duration::from_secs(5);

/// How many lists of one caller can go on: the sites, and the libraries of the sites in sight.
const LISTS: usize = 64;

/// How many titles are remembered for one caller. One that is forgotten is read from the library's address.
const TITLES: usize = 2000;

/// How many of those who left the bus are remembered: far more than leave while one call waits to be carried out.
const GONE: usize = 256;

/// How many shortcuts of an account are looked at.
const SHORTCUTS: u32 = 50;

/// Whether an account may look for sites, and what helps when not (DESIGN §22.4).
#[derive(Clone, PartialEq, Eq)]
pub struct SitesAccess {
    /// Whether it may.
    pub access: Access,
    /// The account's client is one of the user's own, who adds the permission to it.
    pub own_client: bool,
    /// Where an administrator approves the permission, for [`Access::AdminApproval`].
    pub consent_address: Option<String>,
    /// What Microsoft said, for **Show details**.
    pub details: Option<String>,
}

/// See [`SitesAccess`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// It may.
    Granted,
    /// The user was not asked yet: [`Core::begin_permission`].
    ConsentMissing,
    /// Only an administrator can agree.
    AdminApproval,
    /// The client does not have the permission.
    NotRegistered,
    /// The organisation refuses it.
    Blocked,
    /// A personal account, or one at another provider: there are no sites.
    Personal,
}

/// A permission that a sign-in of its own asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    /// Looking for `SharePoint` sites.
    Sites,
    /// `SharePoint`'s own, for uploads of more than 250 MB.
    Uploads,
}

/// Why a question about sites has no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SitesError {
    /// The question itself was refused.
    #[error(transparent)]
    Refused(#[from] DaemonError),
    /// The account may not look for sites.
    #[error("the account may not look for sites")]
    Permission(Box<SitesAccess>),
    /// The account is signed out, or its sign-in cannot be read.
    #[error("the account is not signed in")]
    NotSignedIn,
    /// Microsoft cannot be reached.
    #[error("Microsoft cannot be reached")]
    Offline,
    /// Microsoft asked to wait, for this long if it said so.
    #[error("Microsoft asked to wait")]
    Throttled(Option<Duration>),
    /// It gave no answer that can be used; what it said, for **Show details**.
    #[error("Microsoft gave no answer that can be used")]
    NoAnswer(String),
    /// The caller asked for something else meanwhile.
    #[error("another question took its place")]
    Replaced,
}

/// A site, to choose from.
#[derive(Clone, PartialEq, Eq)]
pub struct FoundSite {
    /// Its id, for [`Core::site_libraries`].
    pub id: String,
    /// Its title: text from outside. Two sites may have the same one.
    pub name: String,
    /// Its address in the browser.
    pub address: Option<String>,
}

/// Some sites.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sites {
    /// The sites, in Microsoft's order.
    pub sites: Vec<FoundSite>,
    /// What the rest is asked for with; `None` when these are all.
    pub next: Option<String>,
}

/// A library, to choose from.
#[derive(Clone, PartialEq, Eq)]
pub struct FoundLibrary {
    /// Its drive's id, for [`Core::add_library`].
    pub drive: String,
    /// Its title: text from outside.
    pub name: String,
    /// Its address in the browser.
    pub address: Option<String>,
    /// The library here, when the account has it already.
    pub added: Option<Added>,
    /// The names of the other accounts that have it.
    pub also_with: Vec<String>,
}

/// A library that is here already.
#[derive(Clone, PartialEq, Eq)]
pub struct Added {
    /// Its id here.
    pub library: String,
    /// Its folder; `None` while its setup is not finished.
    pub path: Option<String>,
}

/// Some libraries of a site.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Libraries {
    /// The libraries, in Microsoft's order. None for a site the user may not open.
    pub libraries: Vec<FoundLibrary>,
    /// As [`Sites::next`].
    pub next: Option<String>,
}

/// Where an address leads.
#[derive(Clone, PartialEq, Eq)]
pub enum AddressLeadsTo {
    /// To a library, or into one.
    Library {
        /// The library.
        library: FoundLibrary,
        /// Its site's name, as far as it is known.
        site: Option<String>,
        /// The folder in it.
        folder: Option<FoundFolder>,
    },
    /// To a site.
    Site(FoundSite),
    /// To a site, which cannot be looked at without the permission.
    SiteNeedsPermission,
    /// It is no address of an organisation's `SharePoint`.
    NotSharePoint,
    /// To somebody's `OneDrive`, or something else.
    SomethingElse,
    /// The user may not open it.
    NoAccess,
    /// Nothing is there that the user can see.
    Nothing,
}

/// A folder in a library.
#[derive(Clone, PartialEq, Eq)]
pub struct FoundFolder {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// The names of the folders down to it, itself the last. Only to show.
    pub path: Option<Vec<String>>,
}

/// A shortcut in the user's `OneDrive` that leads to a library.
#[derive(Clone, PartialEq, Eq)]
pub struct LibraryShortcut {
    /// The shortcut's id in the account's own drive.
    pub item: String,
    /// Its name there.
    pub name: String,
    /// The library.
    pub library: FoundLibrary,
    /// Its site's name, as far as it is known.
    pub site: Option<String>,
    /// The id of the folder in it that the shortcut stands for.
    pub folder: String,
}

/// What came of adding a library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AddedLibrary {
    /// It is there, with this id, and its setup is to be finished.
    New(String),
    /// The account has it already, with this id.
    Already(String),
    /// The user may not open it.
    NoAccess,
    /// There is no such library that the user can see.
    Nothing,
}

/// A library here, for the list in the window.
#[derive(Clone, PartialEq, Eq)]
pub struct LibrarySummary {
    /// Its id. Every call that takes an account's takes it, but those about the sign-in, the storage and the name.
    pub id: String,
    /// The id of the account it belongs to.
    pub account: String,
    /// Its site's name, as far as it is known.
    pub site: Option<String>,
    /// Its own.
    pub library: String,
    /// Its state.
    pub state: AccountState,
    /// Whether it has a folder.
    pub setup_finished: bool,
    /// It takes no changes from here.
    pub read_only: bool,
}

/// What the library's page shows besides its state (DESIGN §22.6, §22.7).
#[derive(Clone, PartialEq, Eq)]
pub struct LibraryDetails {
    /// Its address in the browser: one of an organisation's `SharePoint`, checked as it was stored.
    pub address: Option<String>,
    /// Its organisation's name.
    pub organisation: Option<String>,
    /// Whether changes can reach it, and why not.
    pub writing: Writing,
    /// It was found out that no change can reach it, and the user has not said to have read it.
    pub read_only_news: bool,
    /// The folder that alone starts checked in its setup.
    pub starts_with: Option<StartsWith>,
    /// Why it cannot be reached though its account can. It stopped then, and nothing is deleted.
    pub out_of_reach: Option<OutOfReach>,
    /// It waits until its account is signed in again, or its sign-in can be read.
    pub waits_for_account: bool,
    /// Its account is paused, whatever it was set to itself.
    pub paused_with_account: bool,
}

/// What the callers were shown.
#[derive(Debug, Default)]
pub(crate) struct Questions {
    callers: HashMap<OwnedUniqueName, Shown>,
    /// Who left the bus last. A call can be carried out after its caller is known to have left, and the bus gives no name a
    /// second time: nothing is remembered for these any more.
    gone: VecDeque<OwnedUniqueName>,
}

/// What one caller was shown.
#[derive(Default)]
struct Shown {
    /// The question about sites that runs, or ran last.
    asks: Option<Cancel>,
    /// The lists that go on, the oldest first, by the word the caller goes on with.
    lists: VecDeque<(String, List)>,
    /// The titles of sites, by the ids of the sites and of the libraries in them.
    titles: VecDeque<(String, String)>,
}

/// What a question of an account's is asked with.
struct Asked {
    graph: Graph,
    /// What no answer may show.
    known: Hidden,
}

/// The secrets of an account as a question is asked, and where those are that it gets on the way.
struct Hidden {
    known: Known,
    graph: Graph,
}

impl Hidden {
    /// All of them, once the question was asked: the token for looking for sites is got with it, and the account's own may
    /// have been renewed.
    fn now(&self) -> Known {
        let mut known = self.known.clone();
        for token in self.graph.session().held_access_tokens() {
            known.add(token.expose_secret());
        }
        known
    }
}

/// How a list of `account`'s goes on.
#[derive(Clone)]
struct List {
    account: String,
    /// The site whose libraries these are; `None` for a list of sites.
    site: Option<String>,
    link: GraphLink,
}

/// `Debug` of what holds names, addresses and ids from outside: the fields that are none of these alone.
macro_rules! says_only {
    ($($what:ident { $($field:ident),* })*) => {$(
        impl fmt::Debug for $what {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($what))
                    $(.field(stringify!($field), &self.$field))*
                    .finish_non_exhaustive()
            }
        }
    )*};
}

says_only! {
    SitesAccess { access, own_client }
    FoundSite {}
    FoundLibrary { added }
    Added { library }
    FoundFolder {}
    LibraryShortcut {}
    LibrarySummary { id, account, state, setup_finished, read_only }
    LibraryDetails { writing, read_only_news, out_of_reach, waits_for_account, paused_with_account }
    Shown {}
    List { account }
}

impl fmt::Debug for AddressLeadsTo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Library { .. } => "Library",
            Self::Site(_) => "Site",
            Self::SiteNeedsPermission => "SiteNeedsPermission",
            Self::NotSharePoint => "NotSharePoint",
            Self::SomethingElse => "SomethingElse",
            Self::NoAccess => "NoAccess",
            Self::Nothing => "Nothing",
        })
    }
}

/// Puts `value` at the end of `all`, of which `most` are kept.
fn push<T>(all: &mut VecDeque<T>, value: T, most: usize) {
    if all.len() >= most {
        all.pop_front();
    }
    all.push_back(value);
}

impl Shown {
    fn title(&self, id: &str) -> Option<String> {
        let mut titles = self.titles.iter().rev();
        titles
            .find(|(of, _)| of == id)
            .map(|(_, title)| title.clone())
    }

    fn name(&mut self, id: &str, title: &str) {
        if self.title(id).as_deref() != Some(title) {
            let named = (id.to_owned(), title.to_owned());
            push(&mut self.titles, named, TITLES);
        }
    }

    /// Keeps how a list goes on; the word for it.
    fn goes_on(&mut self, list: List) -> Result<String, DaemonError> {
        let word = crate::new_operation_id()?;
        push(&mut self.lists, (word.clone(), list), LISTS);
        Ok(word)
    }
}

impl Questions {
    /// What `caller` was shown; `None` when it has left the bus.
    fn of(&mut self, caller: &OwnedUniqueName) -> Option<&mut Shown> {
        let is_there = !self.gone.contains(caller);
        is_there.then(|| self.callers.entry(caller.clone()).or_default())
    }

    /// The list `word` of `caller`, when it is one of `account`'s, and of `site`.
    fn list(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        site: Option<&str>,
        word: &str,
    ) -> Result<GraphLink, DaemonError> {
        let shown = self.callers.get(caller);
        let found = shown.and_then(|shown| {
            let mut lists = shown.lists.iter();
            lists.find(|(known, list)| {
                known == word && list.account == account && list.site.as_deref() == site
            })
        });
        let found = found.map(|(_, list)| list.link.clone());
        found.ok_or_else(|| {
            DaemonError::InvalidArgument("this list does not go on; ask for it anew".to_owned())
        })
    }

    fn title(&self, caller: &OwnedUniqueName, id: &str) -> Option<String> {
        self.callers.get(caller)?.title(id)
    }

    /// Forgets everything of `caller`, who left the bus, and ends what it asks.
    pub(crate) fn forget(&mut self, caller: &OwnedUniqueName) {
        push(&mut self.gone, caller.clone(), GONE);
        if let Some(asks) = self.callers.remove(caller).and_then(|shown| shown.asks) {
            asks.cancel();
        }
    }
}

/// The library of `account` with the drive `drive`.
fn added(state: &State, account: &str, drive: &DriveId) -> Option<Added> {
    let mut below = state.libraries_of(account);
    let library = below.find(|library| is_same(library, drive))?;
    let record = &library.live.record;
    Some(Added {
        library: record.id.clone(),
        path: record.folder.as_ref().map(|folder| folder.path.clone()),
    })
}

fn is_same(library: &Library, drive: &DriveId) -> bool {
    DriveId::new(&library.drive_id).is_ok_and(|own| own.same_drive(drive))
}

/// `library` with what is known of it here.
fn found_library(state: &State, account: &str, library: onedrive::Library) -> FoundLibrary {
    let others = state.libraries.iter();
    let others = others.filter(|other| other.account != account && is_same(other, &library.drive));
    let names = others.filter_map(|other| Some(state.account(&other.account)?.record.name.clone()));
    FoundLibrary {
        added: added(state, account, &library.drive),
        also_with: names.collect(),
        drive: library.drive.as_str().to_owned(),
        name: library.name,
        address: library.address,
    }
}

fn found_site(site: onedrive::Site) -> FoundSite {
    FoundSite {
        id: site.id.as_str().to_owned(),
        name: site.name,
        address: site.address,
    }
}

fn argument(what: &str) -> DaemonError {
    DaemonError::InvalidArgument(what.to_owned())
}

/// The account of `library` is being signed out, or it is being ended itself.
fn ends_already() -> DaemonError {
    DaemonError::Busy("the library is being removed already".to_owned())
}

/// Does `work` to its end, also when the caller stops waiting for it.
async fn whole<T: Send + 'static>(
    shared: &Shared,
    work: impl Future<Output = T> + Send + 'static,
) -> Result<T, DaemonError> {
    let (tell, told) = tokio::sync::oneshot::channel();
    shared.spawn(async move {
        // Nobody listens any more: it is done all the same.
        let _ = tell.send(work.await);
    });
    told.await
        .map_err(|_| DaemonError::Failed("Asya Drive is stopping".to_owned()))
}

impl Running {
    /// Microsoft Graph for `account`, which has to be one of an organisation. Waits a moment for a session that is still
    /// being checked.
    async fn graph(&self, account: &str) -> Result<Asked, SitesError> {
        let given = self.of_account(account, |live| {
            if !live.may_have_libraries() {
                return Err(SitesError::Permission(Box::new(SitesAccess {
                    access: Access::Personal,
                    own_client: !live.own.client_id.is_builtin(),
                    consent_address: None,
                    details: None,
                })));
            }
            let runtime = live.runtime.as_ref().filter(|_| live.startable());
            let given = runtime
                .ok_or(SitesError::NotSignedIn)?
                .of_libraries
                .subscribe();
            let facts = live.facts();
            let is_out = facts.signed_out.is_some() || facts.block.is_some();
            if is_out && given.borrow().is_none() {
                return Err(SitesError::NotSignedIn);
            }
            Ok(given)
        })?;
        let mut given = given?;
        // Taken out at once: what is waited for holds the channel's lock.
        let wait = async { given.wait_for(Option::is_some).await.ok()?.clone() };
        // `None` when the task ended with its sender, or nothing came.
        let session = tokio::time::timeout(SESSION_WAIT, wait).await;
        let session = session.ok().flatten();
        let graph = session.as_ref().and_then(crate::provider::Session::graph);
        if let Some((session, graph)) = session.zip(graph) {
            let mut known = self.shared.with(|state| {
                let secrets = state.account(account)?.secrets.as_ref()?;
                Some(secrets.known())
            });
            // When there is none, the question itself says why.
            if let Ok(access) = session.access_token().await {
                known.get_or_insert_default().add(access.expose_secret());
            }
            let known = Hidden {
                known: known.unwrap_or_default(),
                graph: graph.clone(),
            };
            return Ok(Asked { graph, known });
        }
        Err(match self.of_account(account, |live| live.last_error)? {
            Some(StorageError::Offline) => SitesError::Offline,
            Some(StorageError::Throttled) => SitesError::Throttled(None),
            _ => SitesError::NotSignedIn,
        })
    }

    /// What `error` means for a question about sites of `account`, asked with the secrets `hidden`.
    fn sites_error(&self, account: &str, hidden: &Hidden, error: onedrive::Error) -> SitesError {
        let mut known = hidden.now();
        // The refresh token may be another one too by now.
        let newest = self.shared.with(|state| {
            let secrets = state.account(account)?.secrets.as_ref()?;
            Some(secrets.known())
        });
        if let Some(newest) = newest {
            known.extend(newest);
        }
        let known = &known;
        if let onedrive::Error::SitesPermission { problem, .. } = &error {
            let access = match problem {
                SitesProblem::ConsentMissing => Access::ConsentMissing,
                SitesProblem::AdminApproval => Access::AdminApproval,
                SitesProblem::NotRegistered => Access::NotRegistered,
                SitesProblem::PersonalAccount => Access::Personal,
                // Also for a reason added later: nothing but another look helps.
                _ => Access::Blocked,
            };
            let details = errors::of_a_question(&error.into(), known);
            let answer = self.of_account(account, |live| {
                let own = &live.own;
                // The sign-in for it was told more than a question without a browser is.
                let refused = live.approvals.needed(Permission::Sites);
                let (access, details) = match refused.filter(|_| access == Access::ConsentMissing) {
                    Some(said) => (Access::AdminApproval, said.to_owned()),
                    None => (access, details),
                };
                let needs_address = access == Access::AdminApproval;
                SitesAccess {
                    access,
                    own_client: !own.client_id.is_builtin(),
                    consent_address: needs_address
                        .then(|| own.identity.sites_consent_address(&own.client_id))
                        .flatten(),
                    details: Some(details),
                }
            });
            return match answer {
                Ok(answer) => SitesError::Permission(Box::new(answer)),
                Err(gone) => gone.into(),
            };
        }
        let error = ProviderError::from(error);
        debug!(account = %account, code = error.code(), "a question about sites has no answer");
        match error.trouble() {
            Trouble::Offline => SitesError::Offline,
            Trouble::Throttled(wait) => SitesError::Throttled(wait),
            Trouble::Account => {
                // Its own task finds out what is wrong, and shows it.
                let gap = self.shared.env.timing.check_now_gap;
                let now = Instant::now();
                self.shared.with(|state| {
                    let live = state.account_mut(account);
                    if let Some(live) = live.filter(|live| live.may_check(now, gap)) {
                        live.wake(now, false);
                    }
                });
                SitesError::NotSignedIn
            }
            _ => SitesError::NoAnswer(errors::of_a_question(&error, known)),
        }
    }

    /// That the sign-in for looking for sites was refused for want of an administrator counts no more.
    fn forget_sites_approval(&self, account: &str) {
        self.shared.with(|state| {
            if let Some(live) = state.account_mut(account) {
                live.approvals.forget(Permission::Sites);
            }
        });
    }

    async fn sites_access(&self, account: &str, again: bool) -> Result<SitesAccess, SitesError> {
        let asked = async {
            let Asked { graph, known } = self.graph(account).await?;
            let failed = |error| self.sites_error(account, &known, error);
            if again {
                self.forget_sites_approval(account);
                // A refusal is remembered for a while; a new token of the account's asks anew.
                graph.session().refresh_now().await.map_err(failed)?;
            }
            let looked = graph.sites_page(SitesFrom::Followed).await;
            looked.map(drop).map_err(failed)
        };
        match asked.await {
            Ok(()) => {
                self.forget_sites_approval(account);
                Ok(SitesAccess {
                    access: Access::Granted,
                    own_client: self
                        .of_account(account, |live| !live.own.client_id.is_builtin())?,
                    consent_address: None,
                    details: None,
                })
            }
            Err(SitesError::Permission(answer)) => Ok(*answer),
            Err(error) => Err(error),
        }
    }

    async fn find_sites(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        words: &str,
        next: Option<&str>,
    ) -> Result<Sites, SitesError> {
        let link = self.shared.with(|state| {
            let questions = &state.questions;
            next.map(|word| questions.list(caller, account, None, word))
                .transpose()
        })?;
        let asks = Cancel::new();
        let before = self.shared.with(|state| {
            let shown = state.questions.of(caller)?;
            Some(shown.asks.replace(asks.clone()))
        });
        let Some(before) = before else {
            return Err(SitesError::Replaced);
        };
        if let Some(before) = before {
            before.cancel();
        }
        let from = match &link {
            Some(link) => SitesFrom::Link(link),
            None if words.trim().is_empty() => SitesFrom::Followed,
            None => SitesFrom::Search(words),
        };
        let asked = async {
            let Asked { graph, known } = self.graph(account).await?;
            let page = graph.sites_page(from).await;
            page.map_err(|error| self.sites_error(account, &known, error))
        };
        let page = tokio::select! {
            page = asked => page?,
            () = asks.cancelled() => return Err(SitesError::Replaced),
        };
        self.shared.with(|state| {
            // The caller may have left while Microsoft was asked: nothing is remembered for it then.
            let shown = state.questions.of(caller);
            let Some(shown) = shown.filter(|_| !asks.is_cancelled()) else {
                return Err(SitesError::Replaced);
            };
            for site in &page.sites {
                shown.name(site.id.as_str(), &site.name);
            }
            let next = page.next.map(|link| {
                shown.goes_on(List {
                    account: account.to_owned(),
                    site: None,
                    link,
                })
            });
            Ok(Sites {
                next: next.transpose()?,
                sites: page.sites.into_iter().map(found_site).collect(),
            })
        })
    }

    async fn site_libraries(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        site: &str,
        next: Option<&str>,
    ) -> Result<Libraries, SitesError> {
        let id = SiteId::new(site).map_err(|_| argument("that isn't the id of a site"))?;
        let link = self.shared.with(|state| {
            let questions = &state.questions;
            next.map(|word| questions.list(caller, account, Some(site), word))
                .transpose()
        })?;
        let Asked { graph, known } = self.graph(account).await?;
        let from = match &link {
            Some(link) => LibrariesFrom::Link(link),
            None => LibrariesFrom::Site(&id),
        };
        let page = match graph.libraries_page(from).await {
            Ok(page) => page,
            // A site that is closed to the user, or gone.
            Err(onedrive::Error::Provider { details }) if details.is_closed_or_gone() => {
                return Ok(Libraries::default());
            }
            Err(error) => return Err(self.sites_error(account, &known, error)),
        };
        self.shared.with(|state| {
            let mut next = None;
            if let Some(shown) = state.questions.of(caller) {
                if let Some(title) = shown.title(site) {
                    for library in &page.libraries {
                        shown.name(library.drive.as_str(), &title);
                    }
                }
                let goes_on = page.next.map(|link| {
                    shown.goes_on(List {
                        account: account.to_owned(),
                        site: Some(site.to_owned()),
                        link,
                    })
                });
                next = goes_on.transpose()?;
            }
            let libraries = page.libraries.into_iter();
            Ok(Libraries {
                libraries: libraries
                    .map(|library| found_library(state, account, library))
                    .collect(),
                next,
            })
        })
    }

    async fn look_at_address(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        address: &str,
    ) -> Result<AddressLeadsTo, SitesError> {
        self.of_account(account, |_| ())?;
        let Ok(address) = SharePointAddress::parse(address) else {
            return Ok(AddressLeadsTo::NotSharePoint);
        };
        let Asked { graph, known } = self.graph(account).await?;
        let failed = |error| self.sites_error(account, &known, error);
        let nothing = match graph.library_at(&address).await.map_err(failed)? {
            Found::There(place) => {
                let site = self.title_of(caller, &place.library);
                let folder = place.folder.map(|folder| FoundFolder {
                    id: folder.id.as_str().to_owned(),
                    name: folder.name.map(|name| name.as_str().to_owned()),
                    path: folder.path.map(|path| {
                        let names = path.iter().map(|name| name.as_str().to_owned());
                        names.collect()
                    }),
                });
                let library = place.library;
                let library = (self.shared).with(|state| found_library(state, account, library));
                return Ok(AddressLeadsTo::Library {
                    library,
                    site,
                    folder,
                });
            }
            Found::NoAccess => return Ok(AddressLeadsTo::NoAccess),
            Found::Nothing => AddressLeadsTo::Nothing,
            Found::SomethingElse => AddressLeadsTo::SomethingElse,
        };
        // No library: it may be the site itself, which only the permission can tell.
        match graph.site_at(&address).await {
            Ok(Found::There(site)) => {
                let site = found_site(site);
                self.shared.with(|state| {
                    if let Some(shown) = state.questions.of(caller) {
                        shown.name(&site.id, &site.name);
                    }
                });
                Ok(AddressLeadsTo::Site(site))
            }
            Ok(Found::NoAccess) => Ok(AddressLeadsTo::NoAccess),
            Ok(Found::Nothing) => Ok(AddressLeadsTo::Nothing),
            Ok(Found::SomethingElse) => Ok(nothing),
            Err(onedrive::Error::SitesPermission { .. }) => Ok(AddressLeadsTo::SiteNeedsPermission),
            Err(error) => Err(failed(error)),
        }
    }

    /// The name of the site `library` is in: its title when the caller was shown it, or the one in the address.
    fn title_of(&self, caller: &OwnedUniqueName, library: &onedrive::Library) -> Option<String> {
        let title = self
            .shared
            .with(|state| state.questions.title(caller, library.drive.as_str()));
        title.or_else(|| library.site_in_address())
    }

    async fn library_shortcuts(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
    ) -> Result<Vec<LibraryShortcut>, SitesError> {
        let own = self.of_account(account, |live| {
            live.own.identity.drive_id().map(str::to_owned)
        })?;
        let Some(own) = own.and_then(|own| DriveId::new(&own).ok()) else {
            return Ok(Vec::new());
        };
        let Asked { graph, known } = self.graph(account).await?;
        // "Add shortcut to OneDrive" puts them at the top of the drive.
        let there = self.list_remote_others(account, None, None, SHORTCUTS);
        let there = there.await?.others.into_iter();
        let mut shortcuts = Vec::new();
        for other in there.filter(|other| other.kind == OtherKind::SharedFolder) {
            let failed = |error| self.sites_error(account, &known, error);
            let Ok(item) = ItemId::new(&other.id) else {
                continue;
            };
            let answer = graph.item(&own, &item).await.map_err(failed)?;
            let ItemAnswer::Present(item) = answer else {
                continue;
            };
            let ItemKind::Shortcut(target) = item.kind else {
                continue;
            };
            let (RemoteKind::Folder, Some(drive), Some(folder)) =
                (target.kind, target.drive_id, target.id)
            else {
                continue;
            };
            // Somebody's folder in their OneDrive is a shortcut of the same kind.
            let Found::There(library) = graph.library(&drive).await.map_err(failed)? else {
                continue;
            };
            let site = self.title_of(caller, &library);
            let library = (self.shared).with(|state| found_library(state, account, library));
            shortcuts.push(LibraryShortcut {
                item: other.id,
                name: other.name,
                library,
                site,
                folder: folder.as_str().to_owned(),
            });
        }
        Ok(shortcuts)
    }

    async fn add_library(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        drive: &str,
        starts_with: Option<StartsWith>,
    ) -> Result<AddedLibrary, SitesError> {
        let drive = DriveId::new(drive).map_err(|_| argument("that isn't the id of a drive"))?;
        if let Some(folder) = &starts_with
            && ItemId::new(&folder.id).is_err()
        {
            return Err(argument("that isn't the id of a folder").into());
        }
        let already = self.shared.with(|state| {
            shown_account(state, account)?;
            Ok::<_, DaemonError>(added(state, account, &drive))
        })?;
        if let Some(already) = already {
            return Ok(AddedLibrary::Already(already.library));
        }
        let Asked { graph, known } = self.graph(account).await?;
        let found = graph.library(&drive).await;
        let library = match found.map_err(|error| self.sites_error(account, &known, error))? {
            Found::There(library) => library,
            Found::NoAccess => return Ok(AddedLibrary::NoAccess),
            Found::Nothing | Found::SomethingElse => return Ok(AddedLibrary::Nothing),
        };
        let id = crate::new_operation_id()?;
        let site = self.title_of(caller, &library);
        let record = LibraryRecord::new(id, account, &library, site, starts_with);
        let shared = Arc::clone(&self.shared);
        let kept = whole(&self.shared, async move {
            keep(&shared, record, &library.drive).await
        });
        Ok(kept.await??)
    }

    fn libraries(&self) -> Vec<LibrarySummary> {
        self.shared.with(|state| {
            let shown = state.all().filter(crate::shared::Entry::visible);
            let shown = shown.filter_map(|live| {
                let library = live.library?;
                Some(LibrarySummary {
                    id: live.record.id.clone(),
                    account: library.account.clone(),
                    site: library.site.clone(),
                    library: library.title.clone(),
                    state: live.status().state,
                    setup_finished: live.folder().is_some(),
                    read_only: library.writing.is_read_only(),
                })
            });
            shown.collect()
        })
    }

    /// The same as [`Running::visible`] for what only a library has.
    fn of_library<T>(
        &self,
        library: &str,
        pick: impl FnOnce(&crate::shared::Entry<'_>, &Library) -> T,
    ) -> Result<T, DaemonError> {
        let picked = self.visible(library, |live| live.library.map(|own| pick(live, own)))?;
        picked.ok_or_else(|| argument("that is an account, not a library"))
    }

    fn library_details(&self, library: &str) -> Result<LibraryDetails, DaemonError> {
        self.of_library(library, |live, own| LibraryDetails {
            out_of_reach: live.shown_out_of_reach(),
            waits_for_account: live.waits_for_account(),
            paused_with_account: live.is_paused_with_account(),
            address: own.address.clone(),
            organisation: (live.account.own.identity.organisation()).map(str::to_owned),
            writing: own.writing,
            read_only_news: own.read_only_since.is_some(),
            starts_with: own.starts_with.clone(),
        })
    }

    /// Ends `library`, with `only_unfinished` one alone whose setup is not finished; whether it ended.
    async fn stop_library(
        &self,
        library: &str,
        only_unfinished: bool,
    ) -> Result<bool, DaemonError> {
        self.of_library(library, |_, _| ())?;
        let ends = self.shared.change(library, |state| {
            // Nobody ends it twice, nor while its account ends.
            let live = state
                .live(library)
                .filter(crate::shared::Entry::startable)?;
            // Looked at and marked in one step: a setup finishes before this, and it stays, or not at all.
            if only_unfinished && live.folder().is_some() {
                return Some(false);
            }
            // Nothing starts or is set up in it any more.
            state.live_mut(library)?.signing_out = true;
            Some(true)
        });
        if !ends.ok_or_else(ends_already)? {
            return Ok(false);
        }
        // Nothing that waits is made any more.
        let taken_back = (self.shared).with(|state| state.changes.of_account(library));
        pending::cancelled(&self.shared, taken_back);
        let (shared, id) = (Arc::clone(&self.shared), library.to_owned());
        let stopped = whole(&self.shared, async move {
            signout::stop_library(&shared, &id).await
        });
        stopped.await?.map_err(|error| {
            DaemonError::Failed(format!("cannot write the account file: {}", chain(&error)))
        })?;
        Ok(true)
    }

    async fn try_writing_again(&self, library: &str) -> Result<(), DaemonError> {
        self.of_library(library, |_, _| ())?;
        // Of one that takes changes nothing is to be found out.
        let before = self.shared.update_library(library, |library| {
            let is_read_only = library.writing.is_read_only();
            is_read_only.then(|| {
                library.tries_again = true;
                let since = library.read_only_since.take();
                (std::mem::take(&mut library.writing), since)
            })
        });
        let Some((before, since)) = before.ok_or_else(unknown_account)? else {
            return Ok(());
        };
        if let Err(error) = self.shared.persist().await {
            self.shared.update_library(library, |library| {
                // Unless something was found out meanwhile.
                if library.writing == Writing::NotKnown {
                    library.writing = before;
                    library.read_only_since = since;
                    library.tries_again = false;
                }
            });
            self.shared.persist_until_written();
            return Err(DaemonError::Failed(format!(
                "cannot write the account file: {}",
                chain(&error)
            )));
        }
        info!(library = %library, "changes to a library are tried again");
        self.shared.accounts_changed();
        let sync = (self.shared).with(|state| Some(Arc::clone(&state.live(library)?.live.sync)));
        if let Some(sync) = sync {
            sync.begins_anew(&self.shared);
        }
        Ok(())
    }

    async fn dismiss_read_only(&self, library: &str) -> Result<(), DaemonError> {
        self.of_library(library, |_, _| ())?;
        let since = self
            .shared
            .update_library(library, |library| library.read_only_since.take())
            .ok_or_else(unknown_account)?;
        if since.is_none() {
            return Ok(());
        }
        if let Err(error) = self.shared.persist().await {
            self.shared.update_library(library, |library| {
                // Unless something was found out meanwhile.
                if library.writing.is_read_only() {
                    library.read_only_since = library.read_only_since.or(since);
                }
            });
            self.shared.persist_until_written();
            return Err(DaemonError::Failed(format!(
                "cannot write the account file: {}",
                chain(&error)
            )));
        }
        self.shared.accounts_changed();
        Ok(())
    }

    fn begin_permission(
        &self,
        caller: OwnedUniqueName,
        account: &str,
        permission: Permission,
    ) -> Result<String, DaemonError> {
        let (client, has_sites) = self.of_account(account, |live| {
            (live.own.client_id.microsoft(), live.may_have_libraries())
        })?;
        let client = client
            .filter(|_| has_sites)
            .ok_or_else(|| argument("only a work or school account has this permission"))?;
        let client = signin::Client::Microsoft(client, signin::Way::Browser);
        self.begin_again_for(caller, account, client, Some(permission))
    }
}

/// Keeps the new library `record`, whose drive is `drive`, and starts what runs for it.
async fn keep(
    shared: &Arc<Shared>,
    record: LibraryRecord,
    drive: &DriveId,
) -> Result<AddedLibrary, DaemonError> {
    let id = record.id.clone();
    let already = shared.with(|state| {
        let account = record.account.as_str();
        // While Microsoft was asked much can have happened.
        if !shown_account(state, account)?.startable() {
            return Err(DaemonError::Busy(
                "the account is being signed out".to_owned(),
            ));
        }
        if let Some(already) = added(state, account, drive) {
            return Ok(Some(already.library));
        }
        if state.libraries.len() >= MAX_LIBRARIES {
            return Err(DaemonError::TooManyAccounts(format!(
                "Asya Drive keeps at most {MAX_LIBRARIES} libraries; stop syncing one first"
            )));
        }
        state.libraries.push(Library::new(record));
        Ok(None)
    })?;
    if let Some(already) = already {
        return Ok(AddedLibrary::Already(already));
    }
    if let Err(error) = shared.persist().await {
        signout::drop_library(shared, &id);
        // Whatever the file holds after the failure, it gets what is true.
        shared.persist_until_written();
        return Err(DaemonError::Failed(format!(
            "cannot write the account file: {}",
            chain(&error)
        )));
    }
    // Its account can be signed out while the file is written, and it with that; or another window ended it.
    if shared.with(|state| state.library(&id).is_none()) {
        return Err(DaemonError::Busy(
            "the library was removed again while it was added".to_owned(),
        ));
    }
    info!(library = %id, "a library was added; its setup is to be finished");
    account::start_library(shared, &id);
    shared.accounts_changed();
    Ok(AddedLibrary::New(id))
}

/// What the interface asks about libraries. No argument is trusted. Who may call is decided before it comes here.
impl Core {
    /// Whether `account` may look for sites. `again` asks Microsoft also when it refused a moment ago.
    ///
    /// # Errors
    ///
    /// Any [`SitesError`] but [`SitesError::Permission`], which is an answer here.
    pub async fn sites_access(
        &self,
        account: &str,
        again: bool,
    ) -> Result<SitesAccess, SitesError> {
        self.ready().await?.sites_access(account, again).await
    }

    /// Starts signing `account` in once more in the browser, for one permission more; the sign-in's id. The sign-in
    /// of before stays until this one succeeded, as the same account.
    ///
    /// # Errors
    ///
    /// As `ReauthenticateAccount`; [`DaemonError::InvalidArgument`] for an account that is no organisation's.
    pub async fn begin_permission(
        &self,
        caller: OwnedUniqueName,
        account: &str,
        permission: Permission,
    ) -> Result<String, DaemonError> {
        self.ready()
            .await?
            .begin_permission(caller, account, permission)
    }

    /// The sites of the organisation that match `words`; without any, those the user follows. `next` goes on with a
    /// list. A new question of the same caller ends the one before.
    ///
    /// # Errors
    ///
    /// Any [`SitesError`].
    pub async fn find_sites(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        words: &str,
        next: Option<&str>,
    ) -> Result<Sites, SitesError> {
        let running = self.ready().await?;
        running.find_sites(caller, account, words, next).await
    }

    /// The libraries of `site`. It needs no permission of its own.
    ///
    /// # Errors
    ///
    /// Any [`SitesError`].
    pub async fn site_libraries(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        site: &str,
        next: Option<&str>,
    ) -> Result<Libraries, SitesError> {
        let running = self.ready().await?;
        running.site_libraries(caller, account, site, next).await
    }

    /// Where `address` leads.
    ///
    /// # Errors
    ///
    /// Any [`SitesError`].
    pub async fn look_at_address(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        address: &str,
    ) -> Result<AddressLeadsTo, SitesError> {
        let running = self.ready().await?;
        running.look_at_address(caller, account, address).await
    }

    /// The shortcuts at the top of the account's own `OneDrive` that lead into a library.
    ///
    /// # Errors
    ///
    /// Any [`SitesError`]; [`DaemonError::TreeNotReady`] before anything of the drive was read.
    pub async fn library_shortcuts(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
    ) -> Result<Vec<LibraryShortcut>, SitesError> {
        self.ready().await?.library_shortcuts(caller, account).await
    }

    /// Adds the library with the drive `drive` below `account`; its setup is to be finished. `starts_with` is the
    /// folder that alone starts checked there.
    ///
    /// # Errors
    ///
    /// Any [`SitesError`]; [`DaemonError::TooManyAccounts`] when there are as many libraries as can be kept.
    pub async fn add_library(
        &self,
        caller: &OwnedUniqueName,
        account: &str,
        drive: &str,
        starts_with: Option<StartsWith>,
    ) -> Result<AddedLibrary, SitesError> {
        let running = self.ready().await?;
        running
            .add_library(caller, account, drive, starts_with)
            .await
    }

    /// The libraries there are, in the order they were added.
    ///
    /// # Errors
    ///
    /// When the daemon could not start.
    pub async fn list_libraries(&self) -> Result<Vec<LibrarySummary>, DaemonError> {
        Ok(self.ready().await?.libraries())
    }

    /// What the page of `library` shows besides its state.
    ///
    /// # Errors
    ///
    /// [`DaemonError::UnknownAccount`], and [`DaemonError::InvalidArgument`] for an account.
    pub async fn library_details(&self, library: &str) -> Result<LibraryDetails, DaemonError> {
        self.ready().await?.library_details(library)
    }

    /// Ends syncing `library`, also one whose setup is not finished. Every file stays but those that are online only,
    /// and nothing changes on the site.
    ///
    /// # Errors
    ///
    /// As [`Core::library_details`]; [`DaemonError::Busy`] when it is ending already, [`DaemonError::Failed`] when the
    /// account file cannot be written: it goes on as before then.
    pub async fn stop_library(&self, library: &str) -> Result<(), DaemonError> {
        let ended = self.ready().await?.stop_library(library, false).await;
        ended.map(drop)
    }

    /// Gives up the setup of `library`, which ends it as [`Core::stop_library`] does. One that is set up by now stays as
    /// it is; whether it ended.
    ///
    /// # Errors
    ///
    /// As [`Core::stop_library`].
    pub async fn cancel_library(&self, library: &str) -> Result<bool, DaemonError> {
        self.ready().await?.stop_library(library, true).await
    }

    /// Counts `library` as one that can be written to until an upload says otherwise: somebody changed the site's settings.
    ///
    /// # Errors
    ///
    /// As [`Core::library_details`]; [`DaemonError::Failed`] when the account file cannot be written.
    pub async fn try_writing_again(&self, library: &str) -> Result<(), DaemonError> {
        self.ready().await?.try_writing_again(library).await
    }

    /// The user has read that `library` takes no changes ([`LibraryDetails::read_only_news`]). It is told again only when that
    /// is found out anew.
    ///
    /// # Errors
    ///
    /// As [`library_details`](Self::library_details), and [`DaemonError::Failed`] when it cannot be written down: it is news then
    /// as before.
    pub async fn dismiss_read_only(&self, library: &str) -> Result<(), DaemonError> {
        self.ready().await?.dismiss_read_only(library).await
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    fn caller(n: u32) -> OwnedUniqueName {
        OwnedUniqueName::try_from(format!(":1.{n}")).unwrap()
    }

    fn list(account: &str, site: Option<&str>) -> List {
        List {
            account: account.to_owned(),
            site: site.map(str::to_owned),
            link: GraphLink::new("https://graph.microsoft.com/v1.0/sites?$skiptoken=a").unwrap(),
        }
    }

    /// A word is worth something only to its caller, and for what it was given for.
    #[test]
    fn a_list_goes_on_only_for_who_was_shown_it() {
        let mut questions = Questions::default();
        let (me, other) = (caller(1), caller(2));
        let sites = questions.of(&me).unwrap().goes_on(list("a", None)).unwrap();
        let libraries = questions
            .of(&me)
            .unwrap()
            .goes_on(list("a", Some("s")))
            .unwrap();
        // As often as it is asked for: the answer can have been lost.
        for _ in 0..2 {
            assert!(questions.list(&me, "a", None, &sites).is_ok());
            assert!(questions.list(&me, "a", Some("s"), &libraries).is_ok());
        }
        for (caller, account, site, word) in [
            (&other, "a", None, &sites),
            (&me, "b", None, &sites),
            (&me, "a", Some("s"), &sites),
            (&me, "a", None, &libraries),
            (&me, "a", Some("t"), &libraries),
        ] {
            assert!(questions.list(caller, account, site, word).is_err());
        }
        questions.forget(&me);
        assert!(questions.list(&me, "a", None, &sites).is_err());
    }

    #[test]
    fn what_is_remembered_for_a_caller_has_an_end() {
        let mut shown = Shown::default();
        for n in 0..TITLES + 10 {
            shown.name(&n.to_string(), "Team");
            shown.name(&n.to_string(), "Team");
        }
        assert_eq!(shown.titles.len(), TITLES);
        assert_eq!(shown.title("9"), None);
        assert_eq!(shown.title("10").as_deref(), Some("Team"));
        // A site that was renamed.
        shown.name("10", "Plans");
        assert_eq!(shown.title("10").as_deref(), Some("Plans"));
        for _ in 0..LISTS + 10 {
            shown.goes_on(list("a", None)).unwrap();
        }
        assert_eq!(shown.lists.len(), LISTS);
    }

    /// Whoever leaves the bus asks nothing any more.
    #[test]
    fn a_caller_that_leaves_ends_its_question() {
        let mut questions = Questions::default();
        let asks = Cancel::new();
        questions.of(&caller(1)).unwrap().asks = Some(asks.clone());
        questions.forget(&caller(2));
        assert!(!asks.is_cancelled());
        questions.forget(&caller(1));
        assert!(asks.is_cancelled());
        // A call of its that is only carried out now leaves nothing behind.
        assert!(questions.of(&caller(1)).is_none() && questions.callers.is_empty());
        for n in 10..10 + 2 * u32::try_from(GONE).unwrap() {
            questions.forget(&caller(n));
        }
        assert_eq!(questions.gone.len(), GONE);
    }

    /// Logs and panics print these, and must not tell what the user has or where.
    #[test]
    fn what_is_printed_has_no_names_addresses_or_ids_from_outside() {
        const SECRET: &str = "contoso-plans";
        let text = || SECRET.to_owned();
        let library = FoundLibrary {
            drive: text(),
            name: text(),
            address: Some(text()),
            added: Some(Added {
                library: "0".to_owned(),
                path: Some(text()),
            }),
            also_with: vec![text()],
        };
        let site = FoundSite {
            id: text(),
            name: text(),
            address: Some(text()),
        };
        let folder = FoundFolder {
            id: text(),
            name: Some(text()),
            path: Some(vec![text()]),
        };
        let access = SitesAccess {
            access: Access::AdminApproval,
            own_client: false,
            consent_address: Some(text()),
            details: Some(text()),
        };
        let mut shown = Shown::default();
        shown.name(SECRET, SECRET);
        let record = LibraryRecord {
            name: text(),
            site: Some(text()),
            drive_id: text(),
            address: Some(text()),
            ..crate::libraries::tests::library(1, &crate::file::tests::record(1))
        };
        let printed = [
            format!("{library:?} {site:?} {folder:?} {shown:?}"),
            format!("{:?}", SitesError::Permission(Box::new(access))),
            format!("{:?}", AddressLeadsTo::Site(site.clone())),
            format!(
                "{:?}",
                AddressLeadsTo::Library {
                    library: library.clone(),
                    site: Some(text()),
                    folder: Some(folder),
                }
            ),
            format!(
                "{:?}",
                LibraryShortcut {
                    item: text(),
                    name: text(),
                    library,
                    site: Some(text()),
                    folder: text(),
                }
            ),
            format!(
                "{:?}",
                List {
                    site: Some(text()),
                    ..list("a", None)
                }
            ),
            format!("{:?}", Library::new(record)),
        ];
        for printed in printed {
            assert!(!printed.contains(SECRET), "{printed}");
        }
    }

    /// Account 1 with its tasks, as far as a library sees them, and a new library below it.
    async fn adding(session: &crate::testing::Session, folder: &std::path::Path) -> Adding {
        let shared = crate::databases::tests::shared(session, folder).await;
        let mut account = crate::shared::Account::new(crate::file::tests::record(1));
        account.live.runtime = Some(crate::shared::Runtime::new());
        let record = crate::libraries::tests::library(1, &account.to_record());
        shared.with(|state| state.accounts = vec![account]);
        let writes = shared.hold_writes().await;
        let (with, new) = (Arc::clone(&shared), record.clone());
        let kept = tokio::spawn(async move {
            let drive = DriveId::new(&new.drive_id).unwrap();
            keep(&with, new, &drive).await
        });
        while shared.with(|state| state.libraries.is_empty()) {
            tokio::task::yield_now().await;
        }
        Adding {
            shared,
            id: record.id,
            writes: Some(writes),
            kept,
        }
    }

    /// A library that is being added: its record waits to be written.
    struct Adding {
        shared: Arc<Shared>,
        id: String,
        writes: Option<tokio::sync::OwnedMutexGuard<()>>,
        kept: tokio::task::JoinHandle<Result<AddedLibrary, DaemonError>>,
    }

    impl Adding {
        /// Waits until its database may be deleted.
        async fn until_closed(&self) {
            let closed = async {
                while !self
                    .shared
                    .with(|state| state.deletable_databases.contains(&self.id))
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(20), closed)
                .await
                .unwrap();
        }
    }

    /// Its account starts while the new library is written, and it with that. When the write fails, nothing of it stays:
    /// no task and no database.
    #[tokio::test]
    async fn a_library_that_cannot_be_written_ends_though_it_was_started() {
        let session = crate::testing::Session::start();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("file");
        std::fs::write(&file, "").unwrap();
        let mut adding = adding(&session, &file.join("state")).await;
        account::start_library(&adding.shared, &adding.id);
        let stop = adding.shared.with(|state| {
            let library = state.library(&adding.id).unwrap();
            library.live.runtime.as_ref().unwrap().stop.clone()
        });
        adding.writes = None;
        let kept = (&mut adding.kept).await.unwrap();
        assert!(matches!(kept, Err(DaemonError::Failed(_))), "{kept:?}");
        assert!(stop.is_cancelled());
        assert!(adding.shared.with(|state| state.libraries.is_empty()));
        adding.until_closed().await;
        adding.shared.stop.cancel();
    }

    /// One that was ended while it was written is not said to be added, and does not start.
    #[tokio::test]
    async fn a_library_that_ends_while_it_is_written_is_not_added() {
        let session = crate::testing::Session::start();
        let dir = tempfile::tempdir().unwrap();
        let mut adding = adding(&session, dir.path()).await;
        signout::drop_library(&adding.shared, &adding.id);
        adding.writes = None;
        let kept = (&mut adding.kept).await.unwrap();
        assert!(matches!(kept, Err(DaemonError::Busy(_))), "{kept:?}");
        assert!(adding.shared.with(|state| state.libraries.is_empty()));
        adding.until_closed().await;
        adding.shared.stop.cancel();
    }
}
