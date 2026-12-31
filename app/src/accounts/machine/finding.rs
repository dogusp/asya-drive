//! The page that adds a `SharePoint` library (DESIGN §22.3, §22.4): the followed sites, a search, an address, the
//! permission they need, and the call that adds one. The words are those of [`super::super::libraries`].

use std::{sync::Arc, time::Duration};

use asya_drive_ipc::types::{
    Access, AddResult, AddressAnswer, AddressLeadsTo, FoundLibrary, FoundSite, LibraryShortcut,
    PermissionAccess, SitePage, SitesReason, SitesTrouble,
};

use super::super::{
    libraries::{
        self as shown, AtAddress, FindView, Here, InPlace, Listing, PermissionView, SiteEntry,
        SiteHas, address_line,
    },
    states::tilde,
    view::{ListRow, Once},
};
use super::{
    Action, Call, CallError, DaemonError, Effect, Machine, OTHER_VERSION, Page, Reply, Timer,
    choosing::Goes, details_from_outside, isolated, libraries::missing, message,
};

/// How many sites are asked for their libraries at once.
const AT_ONCE: usize = 3;

/// How long the page waits before it tries again by itself, when nobody said how long.
const PATIENCE: u64 = 30;

/// From how many letters on words are searched for without Enter.
const SHORTEST: usize = 2;

/// What is typed is an address or a few words; what is longer is neither.
const LONGEST: usize = 4096;

/// From how many rows before the end on more are read.
const EARLY: usize = 5;

/// What the list is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asks {
    Followed,
    Words(String),
    Address(String),
}

/// Why there is no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Trouble {
    SignedOut,
    Offline,
    /// So many seconds are left.
    Wait(u64),
    /// With what there is to say of it.
    NoAnswer(String),
}

/// A site and what is known of its libraries.
#[derive(Debug, Clone)]
struct Site {
    found: FoundSite,
    /// Those read so far.
    libraries: Vec<FoundLibrary>,
    has: Has,
    /// **Add** was pressed before it was known what the site has.
    pressed: bool,
    opened: bool,
}

/// How far the libraries of a site are read.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Has {
    Unread,
    /// The number of the call.
    Reading(u64),
    Read,
    Failed,
}

impl Site {
    fn new(site: FoundSite) -> Self {
        Self {
            found: site,
            libraries: Vec::new(),
            has: Has::Unread,
            pressed: false,
            opened: false,
        }
    }

    fn key(&self) -> String {
        format!("site {}", self.found.id)
    }
}

/// What an address leads to.
#[derive(Debug, Clone)]
enum Led {
    Library(Box<AddressAnswer>),
    /// It is in `sites`, or it is said under the field.
    Else(Option<AtAddress>),
}

/// The page, with what was typed and found.
#[derive(Debug, Clone)]
pub(super) struct Finding {
    pub(super) account: String,
    /// What the field holds.
    typed: String,
    asks: Asks,
    /// The question under way; the answers to older ones are dropped.
    request: Option<u64>,
    /// It was asked since the connection is there.
    begun: bool,
    /// What the rows are the answer to; `None` before the first.
    shows: Option<Asks>,
    sites: Vec<Site>,
    /// Where the list goes on.
    next: Option<String>,
    /// More of it is being read.
    more: Option<u64>,
    more_failed: bool,
    led: Led,
    trouble: Option<Trouble>,
    /// The permission to look for sites, as far as it was said.
    pub(super) permission: Option<PermissionAccess>,
    shortcuts: Vec<LibraryShortcut>,
    /// The first and the last row in sight.
    seen: Option<(String, String)>,
    /// Counts the waits: only the newest goes on.
    waits: u32,
    news: Once<String>,
}

impl Finding {
    fn new(account: String) -> Self {
        Self {
            account,
            typed: String::new(),
            asks: Asks::Followed,
            request: None,
            begun: false,
            shows: None,
            sites: Vec::new(),
            next: None,
            more: None,
            more_failed: false,
            led: Led::Else(None),
            trouble: None,
            permission: None,
            shortcuts: Vec::new(),
            seen: None,
            waits: 0,
            news: Once::default(),
        }
    }

    /// The connection ended: nothing that was asked is answered any more.
    pub(super) fn disconnected(&mut self) {
        self.begun = false;
        self.request = None;
        self.more = None;
        self.waits = self.waits.wrapping_add(1);
        for site in &mut self.sites {
            site.pressed = false;
            if matches!(site.has, Has::Reading(_)) {
                site.has = Has::Unread;
            }
        }
    }

    /// The permission is known to be missing.
    fn lacks_permission(&self) -> bool {
        self.permission.as_ref().and_then(missing).is_some()
    }

    /// The rows are those of an older question.
    fn is_dimmed(&self) -> bool {
        self.request.is_some() && self.shows.as_ref().is_some_and(|shows| *shows != self.asks)
    }

    /// The library at the address, once one is there.
    fn at_address(&self) -> Option<(&AddressAnswer, &FoundLibrary)> {
        match &self.led {
            Led::Library(answer) => Some((answer, answer.library.as_ref()?)),
            Led::Else(_) => None,
        }
    }

    fn clear_rows(&mut self) {
        self.sites.clear();
        self.next = None;
        self.more = None;
        self.more_failed = false;
        self.led = Led::Else(None);
        self.seen = None;
    }
}

/// A library that is being added, and then opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Adding {
    drive: String,
    /// The account it is for, and the page that asked: only there its setup opens by itself.
    account: String,
    page: Page,
    /// The library it became, until the list has it.
    arriving: Option<String>,
}

impl Machine {
    // ---- The page -----------------------------------------------------------------------------

    /// **Add a library**.
    pub(super) fn add_library(&mut self, id: &str) {
        if self.dialog.is_some()
            || !self
                .account(id)
                .is_some_and(|account| self.takes_libraries(account))
            || self.keeps(Goes::AddLibrary(id.to_owned()))
        {
            return;
        }
        if self.page == Page::AddLibrary
            && self
                .finding
                .as_ref()
                .is_some_and(|finding| finding.account == id)
        {
            return;
        }
        self.leave_flow();
        // Cancel leads back to where it was opened, unless that was another account.
        if self
            .current
            .as_deref()
            .is_none_or(|current| self.owner(current) != id)
        {
            self.current = Some(id.to_owned());
        }
        self.finding = Some(Finding::new(id.to_owned()));
        self.page = Page::AddLibrary;
    }

    /// Whether the rows on screen are those of this page.
    pub(super) fn finds(&self) -> bool {
        self.page == Page::AddLibrary && self.finding.is_some()
    }

    /// The page is forgotten when it was left for something else than the setup of what it found, and what is due for
    /// it is asked.
    pub(super) fn settle_finding(&mut self) {
        let stays = self.finding.as_ref().is_some_and(|finding| {
            let takes = self
                .account(&finding.account)
                .is_some_and(|account| self.takes_libraries(account));
            takes
                && match self.page {
                    Page::AddLibrary => true,
                    Page::Folder { .. } => self.folder.as_ref().is_some_and(|step| {
                        self.owner(&step.account) == finding.account
                                // It can be gone from the list before the answer that says so.
                                || self.calling(&Call::CancelLibrary(step.account.clone()))
                    }),
                    _ => false,
                }
        });
        if !stays {
            self.finding = None;
            if self.page == Page::AddLibrary {
                self.page = Page::Account;
            }
            return;
        }
        if self.page != Page::AddLibrary {
            return;
        }
        if let Some(finding) = &mut self.finding
            && !finding.begun
        {
            finding.begun = true;
            let account = finding.account.clone();
            self.read(Call::Shortcuts(account));
            self.ask_sites();
        }
        self.read_site_libraries();
    }

    /// What the field holds. `sure` is Enter: even one letter is searched for then.
    pub(super) fn type_site(&mut self, text: String, sure: bool) {
        if !self.finds() || self.dialog.is_some() || text.len() > LONGEST {
            return;
        }
        let Some(finding) = &mut self.finding else {
            return;
        };
        let words = text.trim();
        let asks = if words.is_empty() {
            Asks::Followed
        } else if shown::is_address(words) {
            Asks::Address(words.to_owned())
        } else if sure || words.chars().count() >= SHORTEST {
            Asks::Words(words.to_owned())
        } else {
            finding.typed = text;
            return;
        };
        finding.typed = text;
        // The same question again only when it had no answer.
        if finding.asks == asks && !(sure && finding.trouble.is_some()) {
            return;
        }
        finding.asks = asks;
        self.ask_sites();
    }

    /// Asks what the field holds.
    fn ask_sites(&mut self) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        finding.trouble = None;
        finding.more = None;
        finding.more_failed = false;
        finding.request = None;
        finding.waits = finding.waits.wrapping_add(1);
        let account = finding.account.clone();
        let call = match &finding.asks {
            Asks::Address(address) => Call::LookAtAddress(account, address.clone()),
            // The card stands there already, and the answer would be the same.
            Asks::Followed | Asks::Words(_) if finding.lacks_permission() => {
                finding.clear_rows();
                finding.shows = Some(finding.asks.clone());
                return;
            }
            Asks::Followed => Call::FindSites(account, String::new(), None),
            Asks::Words(words) => Call::FindSites(account, words.clone(), None),
        };
        let request = self.call(call);
        if let Some(finding) = &mut self.finding {
            finding.request = request;
        }
    }

    /// **Try again** and F5.
    pub(super) fn find_again(&mut self) {
        if !self.finds() || self.dialog.is_some() {
            return;
        }
        let Some(finding) = &mut self.finding else {
            return;
        };
        if finding.request.is_some() {
            return;
        }
        if finding.more_failed {
            self.read_more_sites();
            return;
        }
        let account = finding.account.clone();
        if finding.lacks_permission() && !matches!(finding.asks, Asks::Address(_)) {
            self.check_sites_access();
        } else {
            self.ask_sites();
        }
        self.read(Call::Shortcuts(account));
    }

    /// The page waited long enough, or a second of it is over.
    pub(super) fn find_later(&mut self, waits: u32) {
        let Some(finding) = self
            .finding
            .as_mut()
            .filter(|finding| finding.waits == waits)
        else {
            return;
        };
        match &mut finding.trouble {
            Some(Trouble::Wait(left)) if *left > 1 => {
                *left -= 1;
                self.wait_to_find(1);
            }
            Some(Trouble::Wait(_) | Trouble::Offline) => self.ask_sites(),
            _ => {}
        }
    }

    fn wait_to_find(&mut self, seconds: u64) {
        if let Some(finding) = &self.finding {
            self.effects.push(Effect::Wait(
                Timer::FindAgain(finding.waits),
                Duration::from_secs(seconds),
            ));
        }
    }

    // ---- The answers --------------------------------------------------------------------------

    pub(super) fn sites_found(&mut self, request: u64, result: Result<Reply, CallError>) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        let first = finding.request == Some(request);
        if !first && finding.more != Some(request) {
            return;
        }
        let page = match result {
            Ok(Reply::Sites(page)) => *page,
            Err(CallError::Lost) => return,
            Err(error) => SitePage {
                trouble: Some(unanswered(error)),
                ..SitePage::default()
            },
            Ok(_) => SitePage {
                trouble: Some(unanswered(CallError::Unsupported)),
                ..SitePage::default()
            },
        };
        if first {
            finding.request = None;
            finding.clear_rows();
            finding.shows = Some(finding.asks.clone());
        } else {
            finding.more = None;
            if page.trouble.is_some() {
                finding.more_failed = true;
                return;
            }
        }
        for site in page.sites {
            if !finding.sites.iter().any(|known| known.found.id == site.id) {
                finding.sites.push(Site::new(site));
            }
        }
        finding.next = page.next;
        if first {
            if let Some(trouble) = page.trouble {
                self.sites_troubled(trouble);
            } else {
                // Microsoft answered, so the permission is there.
                finding.permission = None;
            }
            self.tell_found();
        }
    }

    pub(super) fn address_looked_at(&mut self, request: u64, result: Result<Reply, CallError>) {
        let Some(finding) = self
            .finding
            .as_mut()
            .filter(|finding| finding.request == Some(request))
        else {
            return;
        };
        let answer = match result {
            Ok(Reply::AddressAt(answer)) => answer,
            Err(CallError::Lost) => return,
            Err(error) => Box::new(AddressAnswer {
                trouble: Some(unanswered(error)),
                ..AddressAnswer::default()
            }),
            Ok(_) => Box::new(AddressAnswer {
                trouble: Some(unanswered(CallError::Unsupported)),
                ..AddressAnswer::default()
            }),
        };
        finding.request = None;
        finding.clear_rows();
        finding.shows = Some(finding.asks.clone());
        if let Some(trouble) = answer.trouble {
            self.sites_troubled(trouble);
            self.tell_found();
            return;
        }
        let mut asks_permission = false;
        finding.led = match answer.leads_to {
            Some(AddressLeadsTo::Library) if answer.library.is_some() => Led::Library(answer),
            Some(AddressLeadsTo::Site) if answer.site.is_some() => {
                finding.sites.extend(answer.site.map(Site::new));
                Led::Else(None)
            }
            Some(AddressLeadsTo::SiteNeedsPermission) => {
                asks_permission = finding.permission.is_none();
                Led::Else(Some(AtAddress::SiteWithoutPermission))
            }
            Some(AddressLeadsTo::NotSharepoint) => Led::Else(Some(AtAddress::NotSharePoint)),
            Some(AddressLeadsTo::SomethingElse) => Led::Else(Some(AtAddress::SomethingElse)),
            Some(AddressLeadsTo::NoAccess) => Led::Else(Some(AtAddress::NoAccess)),
            // A library or a site without its words, or a word of a newer version: nothing to be added.
            Some(
                AddressLeadsTo::Library
                | AddressLeadsTo::Site
                | AddressLeadsTo::Nothing
                | AddressLeadsTo::Unknown,
            )
            | None => Led::Else(Some(AtAddress::Nothing)),
        };
        if asks_permission {
            let account = finding.account.clone();
            self.read_sites_access(account, false);
        }
        self.tell_found();
    }

    pub(super) fn shortcuts_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        // Those that could not be read are only not offered.
        let Ok(Reply::Shortcuts(read)) = result else {
            return;
        };
        self.shortcuts_of_tree(id, &read.shortcuts);
        self.shortcuts_of_files(id, &read.shortcuts);
        if let Some(finding) = self
            .finding
            .as_mut()
            .filter(|finding| finding.account == id)
        {
            finding.shortcuts = read.shortcuts;
        }
    }

    /// Why the sites are not there. What an answer says of the time to wait are seconds from now on ([`Reply::at`]).
    fn sites_troubled(&mut self, trouble: SitesTrouble) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        let details = trouble
            .details
            .as_deref()
            .map(details_from_outside)
            .unwrap_or_default();
        let wait = match trouble.reason {
            SitesReason::Permission => {
                finding.permission = Some(trouble.permission.unwrap_or(PermissionAccess {
                    access: Access::Unknown,
                    own_client: false,
                    consent_address: None,
                    details: trouble.details,
                }));
                return;
            }
            SitesReason::NotSignedIn => {
                finding.trouble = Some(Trouble::SignedOut);
                return;
            }
            SitesReason::Offline => {
                finding.trouble = Some(Trouble::Offline);
                PATIENCE
            }
            SitesReason::Throttled => {
                let seconds = trouble
                    .retry_at
                    .and_then(|seconds| u64::try_from(seconds).ok())
                    .map_or(PATIENCE, |seconds| seconds.max(1));
                finding.trouble = Some(Trouble::Wait(seconds));
                1
            }
            SitesReason::NoAnswer | SitesReason::Replaced | SitesReason::Unknown => {
                finding.trouble = Some(Trouble::NoAnswer(details));
                return;
            }
        };
        self.wait_to_find(wait);
    }

    /// A screen reader hears what came of it.
    fn tell_found(&mut self) {
        let view = self.find_view();
        let Some(finding) = &mut self.finding else {
            return;
        };
        let count = finding.sites.len() + usize::from(finding.at_address().is_some());
        let news = [
            view.line,
            view.permission.title.to_owned(),
            view.in_place.title,
            view.in_place.text,
        ]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(". ");
        finding.news.send(if news.is_empty() {
            match count {
                1 => "1 result".to_owned(),
                count => format!("{count} results"),
            }
        } else {
            news
        });
    }

    // ---- The permission -----------------------------------------------------------------------

    /// **Check again** on the card.
    pub(super) fn check_sites_access(&mut self) {
        if self.finds()
            && self.dialog.is_none()
            && let Some(finding) = &self.finding
        {
            let account = finding.account.clone();
            self.read_sites_access(account, true);
        }
    }

    /// Whether `account` has the permission; `again` asks Microsoft, whatever was known.
    pub(super) fn read_sites_access(&mut self, account: String, again: bool) {
        let call = Call::SitesAccess(account, again);
        if !self.calling(&call) {
            self.call(call);
        }
    }

    pub(super) fn sites_access_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        let Some(finding) = self
            .finding
            .as_mut()
            .filter(|finding| finding.account == id)
        else {
            return;
        };
        let trouble = match result {
            Ok(Reply::SitesAccess(answer)) => {
                if let Some(access) = answer.access {
                    if missing(&access).is_none() {
                        self.sites_allowed(id);
                    } else {
                        finding.permission = Some(access);
                        self.tell_found();
                    }
                    return;
                }
                answer
                    .trouble
                    .unwrap_or_else(|| unanswered(CallError::Unsupported))
            }
            Err(CallError::Lost) => return,
            Err(error) => unanswered(error),
            Ok(_) => unanswered(CallError::Unsupported),
        };
        let text = self.trouble_text(id, &trouble);
        self.toast(text);
    }

    /// The permission is there: what was asked before is asked now.
    pub(super) fn sites_allowed(&mut self, account: &str) {
        if let Some(finding) = self
            .finding
            .as_mut()
            .filter(|finding| finding.account == account)
        {
            finding.permission = None;
            self.ask_sites();
        }
    }

    // ---- The rows -----------------------------------------------------------------------------

    /// The first and the last row in sight.
    pub(super) fn sites_seen(&mut self, first: &str, last: &str) {
        let keys: Vec<String> = self
            .site_entries()
            .into_iter()
            .map(|entry| entry.key)
            .collect();
        let near = keys
            .iter()
            .position(|key| key == last)
            .is_some_and(|at| at + EARLY >= keys.len());
        let Some(finding) = &mut self.finding else {
            return;
        };
        finding.seen = Some((first.to_owned(), last.to_owned()));
        if near && !finding.more_failed {
            self.read_more_sites();
        }
    }

    fn read_more_sites(&mut self) {
        let Some(finding) = &mut self.finding else {
            return;
        };
        if finding.more.is_some() || finding.request.is_some() {
            return;
        }
        let Some(next) = finding.next.clone() else {
            finding.more_failed = false;
            return;
        };
        let words = match &finding.asks {
            Asks::Followed => String::new(),
            Asks::Words(words) => words.clone(),
            Asks::Address(_) => return,
        };
        finding.more_failed = false;
        let call = Call::FindSites(finding.account.clone(), words, Some(next));
        let more = self.call(call);
        if let Some(finding) = &mut self.finding {
            finding.more = more;
        }
    }

    /// What the sites in sight have is read, a few at a time, those first whose **Add** was pressed.
    fn read_site_libraries(&mut self) {
        loop {
            let Some(finding) = &self.finding else { return };
            if finding.is_dimmed() {
                return;
            }
            let running = finding
                .sites
                .iter()
                .filter(|site| matches!(site.has, Has::Reading(_)))
                .count();
            if running >= AT_ONCE {
                return;
            }
            let place = |key: &str| finding.sites.iter().position(|site| site.key() == key);
            // A heading or a library is in sight at an end: the sites between are, and more is no harm.
            let (from, to) = finding.seen.as_ref().map_or((0, 0), |(first, last)| {
                let from = place(first).unwrap_or(0);
                (from, place(last).unwrap_or(from + 2 * EARLY))
            });
            let due = |site: &&Site| site.has == Has::Unread;
            let next = finding
                .sites
                .iter()
                .filter(due)
                .find(|site| site.pressed)
                .or_else(|| {
                    finding
                        .sites
                        .iter()
                        .take(to.saturating_add(1))
                        .skip(from)
                        .find(due)
                });
            let Some(id) = next.map(|site| site.found.id.clone()) else {
                return;
            };
            if !self.read_libraries_of(&id, None) {
                return;
            }
        }
    }

    /// Asks for the libraries of a site; false when nobody can be asked.
    fn read_libraries_of(&mut self, site: &str, next: Option<String>) -> bool {
        let Some(account) = self.finding.as_ref().map(|finding| finding.account.clone()) else {
            return false;
        };
        let Some(request) = self.call(Call::SiteLibraries(account, site.to_owned(), next)) else {
            return false;
        };
        if let Some(site) = self.site_mut(site) {
            site.has = Has::Reading(request);
        }
        true
    }

    fn site_mut(&mut self, id: &str) -> Option<&mut Site> {
        self.finding
            .as_mut()?
            .sites
            .iter_mut()
            .find(|site| site.found.id == id)
    }

    pub(super) fn site_libraries_read(
        &mut self,
        request: u64,
        id: &str,
        result: Result<Reply, CallError>,
    ) {
        let finds = self.finds();
        let Some(site) = self
            .site_mut(id)
            .filter(|site| site.has == Has::Reading(request))
        else {
            return;
        };
        let page = match result {
            Ok(Reply::SiteLibraries(page)) if page.trouble.is_none() => *page,
            Err(CallError::Lost) => return,
            Ok(_) | Err(_) => {
                site.has = Has::Failed;
                site.pressed = false;
                return;
            }
        };
        for library in page.libraries {
            if !site
                .libraries
                .iter()
                .any(|known| known.drive == library.drive)
            {
                site.libraries.push(library);
            }
        }
        if page.next.is_some() {
            self.read_libraries_of(id, page.next);
            return;
        }
        site.has = Has::Read;
        // What was pressed meanwhile is done now.
        if std::mem::take(&mut site.pressed) && finds {
            match site.libraries.as_slice() {
                [] => {}
                [one] => {
                    let one = one.clone();
                    self.take_from_page(&one, None);
                }
                _ => site.opened = true,
            }
        }
    }

    /// Enter on a row, a click on it, or its button.
    pub(super) fn press_site(&mut self, key: &str) {
        if self.dialog.is_some() {
            return;
        }
        let Some(finding) = self.finding.as_mut().filter(|finding| !finding.is_dimmed()) else {
            return;
        };
        if let Some(site) = finding.sites.iter_mut().find(|site| site.key() == key) {
            match (&site.has, site.libraries.as_slice()) {
                (Has::Unread | Has::Reading(_), _) => site.pressed = true,
                (Has::Failed, _) => {
                    site.libraries.clear();
                    site.has = Has::Unread;
                }
                (Has::Read, []) => {}
                (Has::Read, [one]) => {
                    let one = one.clone();
                    self.take_from_page(&one, None);
                }
                (Has::Read, _) => site.opened = !site.opened,
            }
            return;
        }
        if let Some(item) = key.strip_prefix("shortcut ") {
            if let Some(shortcut) = finding
                .shortcuts
                .iter()
                .find(|shortcut| shortcut.item == item)
                .cloned()
            {
                let account = finding.account.clone();
                self.take_shortcut(&account, &shortcut);
            }
            return;
        }
        let Some(drive) = key.strip_prefix("library ") else {
            return;
        };
        let found = finding
            .at_address()
            .filter(|(_, library)| library.drive == drive)
            .map(|(answer, library)| {
                let folder = answer
                    .folder
                    .as_ref()
                    .map(|folder| (folder.id.clone(), folder.name.clone()));
                (library.clone(), folder)
            })
            .or_else(|| {
                finding
                    .sites
                    .iter()
                    .flat_map(|site| &site.libraries)
                    .find(|library| library.drive == drive)
                    .map(|library| (library.clone(), None))
            });
        if let Some((library, folder)) = found {
            self.take_from_page(&library, folder);
        }
    }

    /// Nothing that was pressed on the page is done once a setup is open.
    pub(super) fn forget_presses(&mut self) {
        for site in self
            .finding
            .iter_mut()
            .flat_map(|finding| &mut finding.sites)
        {
            site.pressed = false;
        }
    }

    // ---- Adding -------------------------------------------------------------------------------

    /// The library a shortcut leads to, starting with its folder.
    pub(super) fn take_shortcut(&mut self, account: &str, shortcut: &LibraryShortcut) {
        self.take_found(
            account,
            &shortcut.library,
            Some((shortcut.folder.clone(), Some(shortcut.name.clone()))),
        );
    }

    /// A library of the page, for the account of the page.
    fn take_from_page(&mut self, library: &FoundLibrary, folder: Option<(String, Option<String>)>) {
        let account = self
            .finding
            .as_ref()
            .filter(|_| self.page == Page::AddLibrary)
            .map(|finding| finding.account.clone());
        if let Some(account) = account {
            self.take_found(&account, library, folder);
        }
    }

    /// Adds a library to `account`, or goes on with the setup of one that is here.
    fn take_found(
        &mut self,
        account: &str,
        library: &FoundLibrary,
        folder: Option<(String, Option<String>)>,
    ) {
        let here = self.here(library);
        match here {
            Here::Added(_) | Here::Adding => {}
            Here::Unfinished => {
                if let Some(id) = library.added.as_ref().map(|added| added.library.clone()) {
                    self.open_folder_step(id, false);
                }
            }
            Here::No | Here::Elsewhere(_) => {
                let call = Call::AddLibrary(account.to_owned(), library.drive.clone(), folder);
                if self.adding.is_none() && self.call(call).is_some() {
                    self.adding = Some(Adding {
                        drive: library.drive.clone(),
                        account: account.to_owned(),
                        page: self.page,
                        arriving: None,
                    });
                    self.arrange_shortcuts();
                }
            }
        }
    }

    pub(super) fn library_added(
        &mut self,
        id: &str,
        drive: &str,
        result: Result<Reply, CallError>,
    ) {
        let Some(adding) = self
            .adding
            .as_mut()
            .filter(|adding| adding.drive == drive && adding.arriving.is_none())
        else {
            return;
        };
        let answer = match result {
            Ok(Reply::LibraryAdded(answer)) => *answer,
            Err(CallError::Lost) => {
                self.end_adding();
                return;
            }
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                self.end_adding();
                if self.dialog.is_none() {
                    self.dialog = Some(super::Dialog::Refused);
                }
                return;
            }
            Ok(_) | Err(_) => asya_drive_ipc::types::AddLibraryAnswer::default(),
        };
        if let (Some(AddResult::Added | AddResult::AlreadyAdded), Some(library)) =
            (answer.result, answer.library)
        {
            adding.arriving = Some(library);
            self.read_accounts();
            return;
        }
        self.end_adding();
        let email = self
            .account(id)
            .map_or_else(String::new, |account| account.summary.email.clone());
        let why = match (answer.result, answer.trouble) {
            (Some(AddResult::NoAccess), _) => address_line(AtAddress::NoAccess, &email),
            (Some(AddResult::Nothing), _) => address_line(AtAddress::Nothing, &email),
            (_, Some(trouble)) => self.trouble_text(id, &trouble),
            _ => "Try again.".to_owned(),
        };
        self.toast(format!("Couldn't add this library. {why}"));
        // It may be there all the same.
        self.read_accounts();
    }

    /// The row that has it can be pressed again.
    fn end_adding(&mut self) {
        self.adding = None;
        self.arrange_shortcuts();
    }

    /// The library that was added is in the list: its setup opens, or its page when it was here before.
    pub(super) fn open_added(&mut self) {
        let Some(id) = self
            .adding
            .as_ref()
            .and_then(|adding| adding.arriving.clone())
        else {
            return;
        };
        let Some(finished) = self
            .account(&id)
            .map(|library| library.summary.setup_finished)
        else {
            // The list that has it is on its way; one without it has it no more.
            if !self.reads.contains_key(&Call::Libraries) {
                self.end_adding();
            }
            return;
        };
        // Who went somewhere else meanwhile stays there: it is in the sidebar.
        let stays = !self.shows_asker();
        self.end_adding();
        if stays {
            return;
        }
        if finished {
            self.choice = None;
            self.page = Page::Account;
            self.unfold_owner(&id);
            self.current = Some(id);
        } else {
            self.choice = None;
            self.open_folder_step(id, false);
        }
    }

    /// Whether the page that asked for the library shows still, with nothing on it that would be lost.
    fn shows_asker(&self) -> bool {
        let Some(adding) = &self.adding else {
            return false;
        };
        let account = match (&self.finding, self.page) {
            (Some(finding), Page::AddLibrary) => Some(finding.account.as_str()),
            _ => self.current.as_deref(),
        };
        self.dialog.is_none()
            && self.page == adding.page
            && account == Some(adding.account.as_str())
            && !self.has_changed_folders()
    }

    // ---- What it shows ------------------------------------------------------------------------

    /// Whether a library is on this computer.
    pub(super) fn here(&self, library: &FoundLibrary) -> Here {
        if self
            .adding
            .as_ref()
            .is_some_and(|adding| adding.drive == library.drive)
        {
            return Here::Adding;
        }
        let added = library
            .added
            .as_ref()
            .and_then(|added| Some((added, self.account(&added.library)?)));
        if let Some((added, known)) = added {
            if !known.summary.setup_finished {
                return Here::Unfinished;
            }
            return Here::Added(
                known
                    .folder_path()
                    .or(added.path.as_deref())
                    .map(|path| tilde(path, self.home.as_deref()))
                    .unwrap_or_default(),
            );
        }
        library
            .also_with
            .as_ref()
            .and_then(|others| others.first())
            .map_or(Here::No, |other| Here::Elsewhere(other.clone()))
    }

    /// The row of one library, named after its site.
    fn library_entry(&self, key: &str, site: Option<&str>, library: &FoundLibrary) -> SiteEntry {
        let here = self.here(library);
        let address = library.address.as_deref().map(without_scheme);
        match site.filter(|site| !site.is_empty()) {
            Some(site) => shown::site(
                key,
                site,
                address,
                false,
                &SiteHas::One {
                    library: library.name.clone(),
                    here,
                },
            ),
            None => SiteEntry {
                child: false,
                ..shown::library_of(key, &library.name, &here)
            },
        }
    }

    fn site_entries(&self) -> Vec<SiteEntry> {
        let Some(finding) = &self.finding else {
            return Vec::new();
        };
        let mut entries = Vec::new();
        if finding.asks == Asks::Followed && !finding.shortcuts.is_empty() {
            entries.push(SiteEntry::heading("Shortcuts in your OneDrive".to_owned()));
            entries.extend(finding.shortcuts.iter().map(|shortcut| {
                self.library_entry(
                    &format!("shortcut {}", shortcut.item),
                    shortcut.site.as_deref(),
                    &shortcut.library,
                )
            }));
        }
        let at_address = finding.at_address();
        if finding.sites.is_empty() && at_address.is_none() {
            return entries;
        }
        entries.push(SiteEntry::heading(match &finding.shows {
            Some(Asks::Words(words)) => format!("Sites that match \"{}\"", isolated(words)),
            Some(Asks::Address(_)) => "At this address".to_owned(),
            Some(Asks::Followed) | None => "Sites you follow".to_owned(),
        }));
        if let Some((answer, library)) = at_address {
            entries.push(self.library_entry(
                &format!("library {}", library.drive),
                answer.site_name.as_deref(),
                library,
            ));
        }
        for site in &finding.sites {
            let name = site.found.name.as_str();
            let twice = finding
                .sites
                .iter()
                .filter(|other| other.found.name.to_lowercase() == name.to_lowercase())
                .nth(1)
                .is_some();
            let has = match (&site.has, site.libraries.as_slice()) {
                (Has::Unread | Has::Reading(_), _) => SiteHas::Unread {
                    pressed: site.pressed,
                },
                (Has::Failed, _) => SiteHas::Failed,
                (Has::Read, []) => SiteHas::None,
                (Has::Read, [one]) => SiteHas::One {
                    library: one.name.clone(),
                    here: self.here(one),
                },
                (Has::Read, all) => SiteHas::Several {
                    count: all.len(),
                    opened: site.opened,
                },
            };
            let address = site.found.address.as_deref().map(without_scheme);
            entries.push(shown::site(&site.key(), name, address, twice, &has));
            if site.opened && site.has == Has::Read && site.libraries.len() > 1 {
                entries.extend(site.libraries.iter().map(|library| {
                    shown::library_of(
                        &format!("library {}", library.drive),
                        &library.name,
                        &self.here(library),
                    )
                }));
            }
        }
        entries
    }

    /// The rows of the page, for the list; `None` while another page shows.
    pub(super) fn site_rows(&self) -> Option<Arc<Vec<ListRow>>> {
        self.finds().then(|| {
            Arc::new(
                self.site_entries()
                    .into_iter()
                    .map(|entry| ListRow {
                        key: entry.key.clone(),
                        site: Some(Box::new(entry)),
                        ..ListRow::default()
                    })
                    .collect(),
            )
        })
    }

    /// What a toast says of a question that had no answer.
    fn trouble_text(&self, id: &str, trouble: &SitesTrouble) -> String {
        let name = self
            .account(id)
            .map_or_else(String::new, |account| account.summary.name.clone());
        let state = match trouble.reason {
            SitesReason::NotSignedIn => Listing::SignedOut(name),
            SitesReason::Offline => {
                return "You're offline. Connect to the internet and try again.".to_owned();
            }
            SitesReason::Throttled => {
                return "Microsoft asked Asya Drive to slow down. Try again in a minute."
                    .to_owned();
            }
            SitesReason::Permission
            | SitesReason::NoAnswer
            | SitesReason::Replaced
            | SitesReason::Unknown => Listing::NoAnswer(String::new()),
        };
        shown::listing(&state, "").text
    }

    pub(super) fn find_view(&self) -> FindView {
        let Some(finding) = self.finding.as_ref().filter(|_| self.finds()) else {
            return FindView::default();
        };
        let account = self.account(&finding.account);
        let email = account.map_or("", |account| account.summary.email.as_str());
        let looks = finding.request.is_some();
        let line = match (&finding.asks, &finding.led) {
            (Asks::Address(_), _) if looks => Some(AtAddress::Looking),
            (Asks::Address(_), Led::Else(at)) => *at,
            _ => None,
        };
        // At an address the card only stands where it helps.
        let shows_card = match &finding.asks {
            Asks::Address(_) => line == Some(AtAddress::SiteWithoutPermission),
            Asks::Followed | Asks::Words(_) => finding.trouble.is_none(),
        };
        let permission = finding
            .permission
            .as_ref()
            .filter(|_| shows_card)
            .and_then(|access| {
                let details = access.details.as_deref().map(details_from_outside);
                Some(shown::permission(
                    missing(access)?,
                    details.as_deref().unwrap_or_default(),
                ))
            })
            .map(|card| self.busy_card(&finding.account, card))
            .unwrap_or_default();
        FindView {
            with: (self
                .accounts
                .iter()
                .filter(|account| self.takes_libraries(account))
                .count()
                > 1)
            .then(|| email.to_owned()),
            typed: finding.typed.clone(),
            usable: finding.trouble != Some(Trouble::SignedOut),
            searching: looks && matches!(finding.asks, Asks::Words(_)),
            line: line.map_or_else(String::new, |at| address_line(at, email)),
            in_place: if permission.title.is_empty() {
                self.in_place_of_sites(finding, email)
            } else {
                InPlace::default()
            },
            permission,
            dimmed: finding.is_dimmed(),
            news: finding.news.value.clone(),
            news_serial: finding.news.serial,
        }
    }

    /// **Check again** turns while Microsoft is asked.
    fn busy_card(&self, account: &str, mut card: PermissionView) -> PermissionView {
        if self.calling(&Call::SitesAccess(account.to_owned(), true)) {
            for press in [&mut card.primary, &mut card.other] {
                if press.does == Some(Action::CheckSitesAgain) {
                    press.busy = true;
                }
            }
        }
        card
    }

    /// What stands in the place of the rows, or under them.
    fn in_place_of_sites(&self, finding: &Finding, email: &str) -> InPlace {
        let state = match (&finding.trouble, &finding.asks) {
            (Some(Trouble::SignedOut), _) => Listing::SignedOut(
                self.account(&finding.account)
                    .map_or_else(String::new, |account| account.summary.name.clone()),
            ),
            (Some(Trouble::Offline), _) => Listing::Offline,
            (Some(Trouble::Wait(seconds)), _) => Listing::Wait(*seconds),
            (Some(Trouble::NoAnswer(details)), _) => Listing::NoAnswer(details.clone()),
            (None, Asks::Address(_)) => return InPlace::default(),
            (None, asks) => {
                if finding.request.is_some() || finding.shows.is_none() {
                    // A search has its spinner in the field.
                    if *asks == Asks::Followed && finding.sites.is_empty() {
                        Listing::Loading
                    } else {
                        return InPlace::default();
                    }
                } else if finding.more_failed {
                    Listing::MoreFailed
                } else if finding.more.is_some() {
                    Listing::More
                } else if !finding.sites.is_empty() || finding.next.is_some() {
                    return InPlace::default();
                } else if let Asks::Words(words) = asks {
                    Listing::NoMatch(words.clone())
                } else {
                    Listing::NoneFollowed
                }
            }
        };
        shown::listing(&state, email)
    }
}

/// An address as people read it.
fn without_scheme(address: &str) -> &str {
    address.strip_prefix("https://").unwrap_or(address)
}

/// The background service did not say what the answer is.
fn unanswered(error: CallError) -> SitesTrouble {
    SitesTrouble {
        details: Some(match error {
            CallError::Refused(error) => message(error),
            CallError::Unsupported | CallError::Lost => OTHER_VERSION.to_owned(),
        }),
        ..SitesTrouble::new(SitesReason::NoAnswer)
    }
}
