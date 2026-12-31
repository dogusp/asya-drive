//! The pages with a long list (DESIGN §10.6, §5.1, §6): the files that can't sync, everything that
//! was done, and all the files of a safety stop. Each is read page by page ([`Paged`]) as the
//! reader goes on.
//!
//! A list is known by its rows' keys: the window says which are on screen and which was chosen,
//! never by a number that may mean another row by then.

use std::collections::HashSet;

use asya_drive_ipc::{
    DaemonError,
    types::{
        AccountState, ActivityEntry, IssueCount, IssueGroup, IssueItem, IssueSection,
        LibraryShortcut, StopFile, StopSort, SyncIssues,
    },
};

use super::{
    Account, Call, CallError, Dialog, Effect, Machine, Page, Reply, conflicts::ConflictList,
    documents::Wish,
};
use crate::accounts::{
    format::Clock,
    issues::{self, GroupButton, Place, Stands},
    paged::{Cursor, Listed, Paged, Paging},
    service::Service,
    states, stops,
    view::{Action, Button, ListRow, ListView, RowKind},
    words,
};
use crate::text::{details_from_outside, from_outside};

pub(super) const READING_BEFORE: &str = "reading before";
pub(super) const READING: &str = "reading";
pub(super) const FAILED: &str = "failed";

pub(super) const NOT_DONE: &str = "Asya Drive couldn't do that. Try again.";
/// What only a running sync can do is not asked for while it is known to be paused.
pub(super) const PAUSED: &str = "Asya Drive can't do this while syncing is paused. Resume syncing, then try \
                                 again.";
pub(super) const MOVED: &str = "The list has just changed. Look at it again.";
const NOT_SYNCING: &str = "This account isn't syncing now, so Asya Drive can't do this yet.";

/// The groups of files that stay in a folder that is left out, the likeliest first.
const STAYING: [IssueGroup; 3] = [
    IssueGroup::StaysHere,
    IssueGroup::OnlyHere,
    IssueGroup::NotCompared,
];

/// The list on the page, and whose it is.
#[derive(Debug, Clone)]
pub(super) struct Listing {
    pub(super) account: String,
    pub(super) kind: Kind,
}

#[derive(Debug, Clone)]
pub(super) enum Kind {
    Files(FilesList),
    Activity(Paged<ActivityEntry>),
    Conflicts(ConflictList),
    StopFiles {
        stop: String,
        sort: StopSort,
        files: Paged<StopFile>,
    },
}

/// The page "Files that can't sync": one group is open at a time, so that one list is held.
#[derive(Debug, Clone, Default)]
pub(super) struct FilesList {
    open: Option<OpenGroup>,
    /// The user has opened or closed a group: none opens by itself any more.
    chosen: bool,
    /// The group the page was opened for.
    start: Option<Place>,
    /// The shortcuts to libraries, which are among the files that are not supported.
    shortcuts: Vec<LibraryShortcut>,
    /// They were asked for.
    asked: bool,
}

#[derive(Debug, Clone)]
struct OpenGroup {
    place: Place,
    files: Paged<IssueItem>,
    /// The files whose details are open.
    details: HashSet<String>,
}

impl OpenGroup {
    fn new(place: Place) -> Self {
        Self {
            place,
            files: Paged::default(),
            details: HashSet::new(),
        }
    }
}

/// A row of the page "Files that can't sync", without its words.
enum Slot<'a> {
    Section(&'static str),
    Group(&'a IssueCount),
    File(&'a IssueItem),
    Reading(&'static str),
    Failed,
}

impl Slot<'_> {
    fn key(&self) -> String {
        match self {
            Self::Section(title) => format!("section {title}"),
            Self::Group(count) => issues::group_key((count.group, count.section)),
            Self::File(item) => issues::file_key(&item.id),
            Self::Reading(key) => (*key).to_owned(),
            Self::Failed => FAILED.to_owned(),
        }
    }
}

impl FilesList {
    /// The rows in their order.
    fn slots<'a>(&'a self, known: &'a SyncIssues) -> Vec<Slot<'a>> {
        let mut slots = Vec::new();
        for (section, title) in issues::SECTIONS {
            let mut groups = known
                .groups
                .iter()
                .filter(|count| count.count > 0 && issues::section(count) == section)
                .peekable();
            if groups.peek().is_some() {
                slots.push(Slot::Section(title));
            }
            for count in groups {
                slots.push(Slot::Group(count));
                if let Some(open) = &self.open
                    && open.place == (count.group, count.section)
                {
                    if open.files.earlier() {
                        slots.push(Slot::Reading(READING_BEFORE));
                    }
                    slots.extend(open.files.rows().map(Slot::File));
                    if open.files.failed() {
                        slots.push(Slot::Failed);
                    } else if open.files.more() || !open.files.known() {
                        slots.push(Slot::Reading(READING));
                    }
                }
            }
        }
        slots
    }

    /// The shortcut to a library that this file of a group is.
    fn shortcut(&self, group: IssueGroup, item: &IssueItem) -> Option<&LibraryShortcut> {
        let id = item
            .item
            .as_ref()
            .filter(|_| group == IssueGroup::NotSupported)?;
        self.shortcuts.iter().find(|shortcut| shortcut.item == *id)
    }

    /// The only group of "To fix" is open from the start.
    fn open_first(&mut self, known: &SyncIssues) {
        if self.chosen || self.open.is_some() {
            return;
        }
        let mut fix = known
            .groups
            .iter()
            .filter(|count| count.count > 0 && issues::section(count) == IssueSection::Fix);
        if let (Some(count), None) = (fix.next(), fix.next())
            && issues::opens(count)
        {
            self.open = Some(OpenGroup::new((count.group, count.section)));
        }
    }
}

impl Listing {
    fn paging(&mut self) -> Option<&mut dyn Reader> {
        match &mut self.kind {
            Kind::Files(list) => list
                .open
                .as_mut()
                .map(|open| &mut open.files as &mut dyn Reader),
            Kind::Activity(entries) => Some(entries),
            Kind::Conflicts(list) => Some(&mut list.rows),
            Kind::StopFiles { files, .. } => Some(files),
        }
    }

    /// The call that reads the page at `cursor`.
    fn call(&self, cursor: Cursor) -> Option<Call> {
        let id = self.account.clone();
        Some(match &self.kind {
            Kind::Files(list) => {
                let (group, section) = list.open.as_ref()?.place;
                Call::IssueItems(id, group, section, cursor)
            }
            Kind::Activity(_) => Call::Entries(id, cursor),
            Kind::Conflicts(_) => Call::Conflicts(id, cursor),
            Kind::StopFiles { stop, sort, .. } => Call::StopFiles(id, stop.clone(), *sort, cursor),
        })
    }

    /// Whether `call` reads this list and no other.
    fn is_read_by(&self, call: &Call) -> bool {
        let (Call::IssueItems(.., cursor)
        | Call::Entries(_, cursor)
        | Call::Conflicts(_, cursor)
        | Call::StopFiles(.., cursor)) = call
        else {
            return false;
        };
        self.call(cursor.clone()).as_ref() == Some(call)
    }
}

/// What the lists have in common, whatever their rows are.
trait Reader {
    fn due(&mut self) -> Option<Cursor>;
    fn fail(&mut self, asked: &Cursor);
    fn renew(&mut self);
    fn retry(&mut self);
    fn restart(&mut self);
}

impl<T: Paging> Reader for Paged<T> {
    fn due(&mut self) -> Option<Cursor> {
        Self::due(self)
    }
    fn fail(&mut self, asked: &Cursor) {
        Self::fail(self, asked);
    }
    fn renew(&mut self) {
        Self::renew(self);
    }
    fn retry(&mut self) {
        Self::retry(self);
    }
    fn restart(&mut self) {
        Self::restart(self);
    }
}

/// The keys of the held rows from the first to the last on screen, when both are known.
pub(super) fn span<'a>(keys: &'a [String], first: &str, last: &str) -> Option<&'a [String]> {
    let first = keys.iter().position(|key| key == first)?;
    let last = keys.iter().position(|key| key == last)?;
    keys.get(first..=last)
}

/// The keys of the rows of a list without groups.
fn plain_keys<T: Paging>(list: &Paged<T>) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    if list.earlier() {
        keys.push(READING_BEFORE.to_owned());
    }
    keys.extend(list.rows().map(Paging::key));
    if list.failed() {
        keys.push(FAILED.to_owned());
    } else if list.more() {
        keys.push(READING.to_owned());
    }
    keys
}

/// Whether `key` is of a row that stands for others that are not held.
pub(super) fn is_mark(key: &str) -> bool {
    matches!(key, READING_BEFORE | READING | FAILED)
}

fn see_plain<T: Paging>(rows: &mut Paged<T>, first: &str, last: &str) {
    let keys = plain_keys(rows);
    if let Some(shown) = span(&keys, first, last) {
        let mut shown = shown.iter().filter(|key| !is_mark(key));
        let from = shown.next();
        let to = shown.next_back().or(from);
        rows.see(from.map(String::as_str), to.map(String::as_str));
    }
}

pub(super) fn reading(key: &str) -> ListRow {
    ListRow {
        key: key.to_owned(),
        kind: RowKind::Reading,
        spoken: "Loading more".to_owned(),
        ..ListRow::default()
    }
}

pub(super) fn not_read() -> ListRow {
    let title = "Couldn't read more of the list.";
    ListRow {
        key: FAILED.to_owned(),
        kind: RowKind::Failed,
        title: title.to_owned(),
        spoken: title.to_owned(),
        button: Button::new("Try again", Action::ReadAgain),
        ..ListRow::default()
    }
}

/// The rows of a list without groups.
fn plain_rows<T: Paging>(list: &Paged<T>, row: impl Fn(&T) -> ListRow) -> Vec<ListRow> {
    let mut rows = Vec::new();
    if list.earlier() {
        rows.push(reading(READING_BEFORE));
    }
    rows.extend(list.rows().map(row));
    // A list that was never read has a page of its own for both.
    if list.known() {
        if list.failed() {
            rows.push(not_read());
        } else if list.more() {
            rows.push(reading(READING));
        }
    }
    rows
}

/// An entry of the activity of an account with so many `conflicts`.
fn entry_row(
    entry: &ActivityEntry,
    conflicts: u64,
    service: Service,
    clock: &dyn Clock,
) -> ListRow {
    let row = states::activity_row(entry, service, clock);
    let to_conflicts = states::leads_to_conflicts(entry, conflicts);
    ListRow {
        key: row.id,
        kind: RowKind::Entry,
        icon: row.icon,
        title: row.name,
        text: row.place,
        action: row.action,
        figure: row.time,
        spoken: row.spoken,
        shows: row.shows || to_conflicts,
        stayed: row.stayed,
        to_conflicts,
        ..ListRow::default()
    }
}

/// The ways to sort the files of a stop.
const SORTS: [(StopSort, &str, Action); 3] = [
    (StopSort::Name, "Name", Action::SortByName),
    (StopSort::Folder, "Folder", Action::SortByFolder),
    (StopSort::Size, "Size", Action::SortBySize),
];

impl Machine {
    // ---- Coming and going -----------------------------------------------------------------

    /// Whether a page of the account shown is on screen: its own, or one that belongs to it.
    pub(super) fn on_account(&self) -> bool {
        matches!(
            self.page,
            Page::Account
                | Page::Files
                | Page::Activity
                | Page::Conflicts
                | Page::Stop
                | Page::StopFiles
                | Page::Choose
                | Page::Here
        )
    }

    /// The account whose page can open another one now.
    pub(super) fn leads_on(&self) -> Option<String> {
        self.current
            .clone()
            .filter(|_| self.page == Page::Account && self.dialog.is_none())
            .filter(|id| {
                self.account(id)
                    .is_some_and(|account| account.summary.setup_finished)
            })
    }

    /// **Review** in a banner, and the link of the Folder card.
    pub(super) fn review_files(&mut self) {
        if let Some(id) = self.leads_on() {
            self.read(Call::Issues(id.clone()));
            self.page = Page::Files;
            self.listing = Some(Listing {
                account: id,
                kind: Kind::Files(FilesList::default()),
            });
            self.arrange_files();
        }
    }

    /// An entry of the activity about files that stayed in a folder was chosen: their group opens, or, when
    /// there is none any more, the folder at `path`.
    pub(super) fn show_stayed(&mut self, id: String, path: String) {
        let place = self
            .account(&id)
            .and_then(|account| account.syncing.issues.as_ref())
            .and_then(|known| {
                STAYING.iter().find_map(|group| {
                    known
                        .groups
                        .iter()
                        .find(|count| count.group == *group && count.count > 0)
                        .filter(|count| issues::opens(count))
                        .map(|count| (count.group, count.section))
                })
            });
        let Some(place) = place else {
            self.show_path(id, path);
            return;
        };
        self.read(Call::Issues(id.clone()));
        self.page = Page::Files;
        self.listing = Some(Listing {
            account: id,
            kind: Kind::Files(FilesList {
                open: Some(OpenGroup::new(place)),
                chosen: true,
                start: Some(place),
                ..FilesList::default()
            }),
        });
    }

    /// Shows the file at `path` in the file manager.
    pub(super) fn show_path(&mut self, id: String, path: String) {
        let call = Call::ShowFile(id, path);
        // A double click asks once.
        if !self.calling(&call) {
            self.call(call);
        }
    }

    /// **Show all** beside the recent activity.
    pub(super) fn show_activity(&mut self) {
        if let Some(id) = self.leads_on() {
            self.page = Page::Activity;
            self.listing = Some(Listing {
                account: id,
                kind: Kind::Activity(Paged::default()),
            });
        }
    }

    /// What follows from the page for its list: one that is not on screen is let go, one whose
    /// account left takes its page with it, and the page that is due is asked for.
    pub(super) fn settle_list(&mut self) {
        let lists = |page: Page| {
            matches!(
                page,
                Page::Files | Page::Activity | Page::Conflicts | Page::StopFiles
            )
        };
        let whose = self.current.as_deref().filter(|id| {
            self.account(id)
                .is_some_and(|account| account.summary.setup_finished)
        });
        if lists(self.page)
            && self
                .listing
                .as_ref()
                .is_none_or(|listing| whose != Some(listing.account.as_str()))
        {
            self.page = Page::Account;
        }
        if !lists(self.page) {
            self.listing = None;
        }
        self.read_file_shortcuts();
        self.read_past_nothing();
        let call = self.listing.as_mut().and_then(|listing| {
            let cursor = listing.paging()?.due()?;
            listing.call(cursor)
        });
        if let Some(call) = call {
            self.call(call);
        }
    }

    /// A shortcut to a library that stands among the files that can't sync has a way on (DESIGN §22.11).
    fn read_file_shortcuts(&mut self) {
        let Some(Listing {
            account,
            kind: Kind::Files(list),
        }) = &self.listing
        else {
            return;
        };
        let due = !list.asked
            && self.account(account).is_some_and(|account| {
                self.takes_libraries(account)
                    && account.syncing.issues.as_ref().is_some_and(|known| {
                        known
                            .groups
                            .iter()
                            .any(|count| count.group == IssueGroup::NotSupported && count.count > 0)
                    })
            });
        if !due {
            return;
        }
        let id = account.clone();
        if let Some(Listing {
            kind: Kind::Files(list),
            ..
        }) = &mut self.listing
        {
            list.asked = true;
        }
        self.read(Call::Shortcuts(id));
    }

    pub(super) fn shortcuts_of_files(&mut self, id: &str, shortcuts: &[LibraryShortcut]) {
        if let Some(Listing {
            account,
            kind: Kind::Files(list),
        }) = &mut self.listing
            && account == id
        {
            list.shortcuts = shortcuts.to_vec();
        }
    }

    /// The shortcut in the row with this key.
    fn shortcut_with(&self, key: &str) -> Option<&LibraryShortcut> {
        let ((group, _), item) = self.file_with(key)?;
        let Kind::Files(list) = &self.listing.as_ref()?.kind else {
            return None;
        };
        list.shortcut(group, item)
    }

    /// The row of a file; that of a shortcut to a library leads on.
    fn with_shortcut(&self, shortcut: Option<&LibraryShortcut>, mut row: ListRow) -> ListRow {
        let Some(shortcut) = shortcut else {
            return row;
        };
        let (text, button) = self.leads_to(shortcut).words();
        if row.reason.is_empty() {
            row.spoken = format!("{}, {text}", row.spoken);
        } else {
            row.spoken = row.spoken.replace(&row.reason, &text);
        }
        row.reason = text;
        row.button = button;
        row
    }

    // ---- What the daemon says ---------------------------------------------------------------

    /// `SyncIssuesChanged`: the status counts them, and an open group may have other files.
    pub(super) fn issues_changed(&mut self, id: String) {
        if let Some(listing) = &mut self.listing
            && listing.account == id
            && matches!(listing.kind, Kind::Files(_))
            && let Some(list) = listing.paging()
        {
            list.renew();
        }
        self.news(id.clone(), Call::Status);
        self.news(id, Call::Issues);
    }

    /// `ActivityChanged`.
    pub(super) fn activity_changed(&mut self, id: String) {
        if let Some(listing) = &mut self.listing
            && listing.account == id
            && matches!(listing.kind, Kind::Activity(_))
            && let Some(list) = listing.paging()
        {
            list.renew();
        }
        self.news(id, Call::Activity);
    }

    /// The daemon answers again: what is held may be old, and nothing asked before is answered.
    pub(super) fn restart_list(&mut self) {
        if let Some(list) = self.listing.as_mut().and_then(Listing::paging) {
            list.restart();
        }
        if let Some(Listing {
            kind: Kind::Files(list),
            ..
        }) = &mut self.listing
        {
            list.asked = false;
        }
    }

    /// The groups were read, or could not be.
    pub(super) fn issues_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        let read = match result {
            Ok(Reply::Issues(issues)) => Some(issues),
            // The connection's own page says it.
            Err(CallError::Lost) => return,
            Ok(_) | Err(_) => None,
        };
        let Some(account) = self.account_mut(id) else {
            return;
        };
        account.syncing.issues_unread = read.is_none();
        if let Some(issues) = read {
            account.syncing.issues = Some(issues);
            self.arrange_files();
            self.read_uploads(id);
        }
    }

    /// Fits the open group to the groups there are: the only one to fix opens by itself, and one
    /// that is done closes and says so.
    fn arrange_files(&mut self) {
        let Some(Listing {
            account,
            kind: Kind::Files(list),
        }) = &mut self.listing
        else {
            return;
        };
        let known = self
            .accounts
            .iter()
            .chain(&self.libraries)
            .find(|known| known.id() == account)
            .and_then(|account| {
                Some((
                    account.syncing.issues.as_ref()?,
                    Service::of(&account.summary),
                ))
            });
        let Some((known, service)) = known else {
            return;
        };
        if let Some(open) = &list.open {
            let place = open.place;
            let there = known
                .groups
                .iter()
                .any(|count| count.count > 0 && (count.group, count.section) == place);
            if !there {
                list.open = None;
                // While not all is known, a group that isn't there may still have files.
                if known.known {
                    self.list_news.send(done(place, service));
                }
            }
        }
        list.open_first(known);
    }

    /// A page of the list on screen came, or could not be read.
    pub(super) fn page_read(&mut self, call: &Call, result: Result<Reply, CallError>) {
        let (Call::IssueItems(_, _, _, cursor)
        | Call::Entries(_, cursor)
        | Call::Conflicts(_, cursor)
        | Call::StopFiles(_, _, _, cursor)) = call
        else {
            return;
        };
        let reads = self
            .listing
            .as_ref()
            .filter(|listing| listing.is_read_by(call))
            .map(|listing| listing.account.clone());
        let Some(id) = reads else { return };
        let reply = match result {
            Ok(reply) => Some(reply),
            // The connection's own page says it, and everything is read again after it.
            Err(CallError::Lost) => return,
            // It has ended, or is another one: its own page says which.
            Err(CallError::Refused(DaemonError::UnknownStop(_))) => {
                self.page = Page::Stop;
                self.read(Call::Stops(id));
                return;
            }
            Err(CallError::Refused(
                DaemonError::NoSyncRoot(_) | DaemonError::UnknownAccount(_),
            )) => {
                self.page = Page::Account;
                self.read_accounts();
                return;
            }
            Err(_) => None,
        };
        let Some(listing) = &mut self.listing else {
            return;
        };
        let next = match (&mut listing.kind, reply) {
            (
                Kind::Files(FilesList {
                    open: Some(open), ..
                }),
                Some(Reply::IssueItems(page)),
            ) => open.files.take(cursor, page.items, page.more),
            (Kind::Activity(entries), Some(Reply::Activity(page))) => {
                entries.take(cursor, page.entries, page.more)
            }
            (Kind::Conflicts(list), Some(Reply::Conflicts(page))) => {
                list.waits_for = page.waits_for;
                let (rows, more) = Listed::of(page);
                list.rows.take(cursor, rows, more)
            }
            (Kind::StopFiles { files, .. }, Some(Reply::StopFiles(page))) => {
                files.take(cursor, page.files, page.more)
            }
            _ => {
                if let Some(list) = listing.paging() {
                    list.fail(cursor);
                }
                None
            }
        };
        if let Some(call) = next.and_then(|cursor| listing.call(cursor)) {
            self.call(call);
        }
    }

    // ---- What the user does ---------------------------------------------------------------

    /// The rows with these keys are the first and the last on screen.
    pub(super) fn rows_seen(&mut self, first: &str, last: &str) {
        if self.chooses() {
            self.folder_rows_seen(first, last);
            return;
        }
        if self.finds() {
            self.sites_seen(first, last);
            return;
        }
        let Some(Listing { account, kind }) = &mut self.listing else {
            return;
        };
        match kind {
            Kind::Activity(entries) => see_plain(entries, first, last),
            Kind::Conflicts(cards) => cards.see(first, last),
            Kind::StopFiles { files, .. } => see_plain(files, first, last),
            Kind::Files(files) => {
                let Some(known) = self
                    .accounts
                    .iter()
                    .chain(&self.libraries)
                    .find(|known| known.id() == account)
                    .and_then(|account| account.syncing.issues.as_ref())
                else {
                    return;
                };
                let shown: Vec<String> = {
                    let slots = files.slots(known);
                    let keys: Vec<String> = slots.iter().map(Slot::key).collect();
                    let place = |key: &str| keys.iter().position(|known| known == key);
                    let (Some(from), Some(to)) = (place(first), place(last)) else {
                        return;
                    };
                    slots
                        .iter()
                        .take(to + 1)
                        .skip(from)
                        .filter_map(|slot| match slot {
                            Slot::File(item) => Some(item.id.clone()),
                            _ => None,
                        })
                        .collect()
                };
                if let Some(open) = &mut files.open {
                    open.files.see(
                        shown.first().map(String::as_str),
                        shown.last().map(String::as_str),
                    );
                }
            }
        }
    }

    /// A row was chosen: a group opens or closes, and so do the details of a file.
    pub(super) fn open_row(&mut self, key: &str) {
        if self.chooses() {
            self.open_folder_row(key);
            return;
        }
        let Some(place) = self.group_at(key) else {
            if let Some(Listing {
                kind:
                    Kind::Files(FilesList {
                        open: Some(open), ..
                    }),
                ..
            }) = &mut self.listing
                && let Some(item) = open
                    .files
                    .rows()
                    .find(|item| issues::file_key(&item.id) == key)
                && item.detail.is_some()
            {
                let id = item.id.clone();
                if !open.details.remove(&id) {
                    open.details.insert(id);
                }
            }
            return;
        };
        if let Some(Listing {
            kind: Kind::Files(list),
            ..
        }) = &mut self.listing
        {
            list.chosen = true;
            list.open = if list.open.as_ref().is_some_and(|open| open.place == place) {
                None
            } else {
                Some(OpenGroup::new(place))
            };
        }
    }

    /// The group whose row has this key, when it can be opened.
    fn group_at(&self, key: &str) -> Option<Place> {
        self.known_issues()?
            .groups
            .iter()
            .find(|count| issues::group_key((count.group, count.section)) == key)
            .filter(|count| issues::opens(count))
            .map(|count| (count.group, count.section))
    }

    /// The groups of the account whose list is on screen.
    fn known_issues(&self) -> Option<&SyncIssues> {
        let listing = self.listing.as_ref()?;
        self.account(&listing.account)?.syncing.issues.as_ref()
    }

    /// The button of a row, the first where it has several.
    pub(super) fn press_row(&mut self, key: &str) {
        if self.chooses() {
            self.press_folder_row(key);
            return;
        }
        if self.finds() {
            self.press_site(key);
            return;
        }
        if key == FAILED {
            self.read_again();
            return;
        }
        if self.dialog.is_some() {
            return;
        }
        if let Some(count) = self.group_with(key).cloned() {
            let id = self.listing.as_ref().map(|listing| listing.account.clone());
            if !id.is_some_and(|id| self.act_on_uploads(&id, &count, None)) {
                self.press_group(&count);
            }
        } else if let Some(shortcut) = self.shortcut_with(key).cloned()
            && let Some(listing) = &self.listing
        {
            let account = listing.account.clone();
            self.follow_shortcut(&account, &shortcut);
        } else if let Some((place, item)) = self.file_with(key)
            && let Some(listing) = &self.listing
        {
            let id = listing.account.clone();
            let two_way = self.goes_both_ways(&id);
            let (main, _) = issues::file_buttons(place.0, item, two_way, self.service_of(&id));
            let item = item.item.clone();
            if let Some(action) = main {
                self.act_on_file(id, action, item);
            }
        }
    }

    /// Another button of a row. It is done only while the row has it: a list that was read again
    /// meanwhile may have changed under the pointer.
    pub(super) fn act_on_row(&mut self, key: &str, action: Action) {
        if self.dialog.is_some() || self.chooses() {
            return;
        }
        let Some(listing) = &self.listing else { return };
        let id = listing.account.clone();
        let two_way = self.goes_both_ways(&id);
        let service = self.service_of(&id);
        if let Some(count) = self.group_with(key) {
            let has = issues::group_more(count, two_way, service)
                .iter()
                .any(|button| button.action == Some(action));
            let section = count.section;
            let count = count.clone();
            match action {
                Action::BinDocuments if has => self.wish_for_all(id, Wish::Bin, section),
                Action::SeeWebTrash if has => self.see_on_web(id, None),
                Action::OpenSite if has => self.open_site(),
                _ => {
                    if !self.act_on_uploads(&id, &count, Some(action))
                        && action == Action::RetryUploads
                    {
                        self.press_group(&count);
                    }
                }
            }
        } else if let Some((place, item)) = self.file_with(key) {
            let (main, more) = issues::file_buttons(place.0, item, two_way, service);
            let has = main == Some(action) || more.iter().any(|one| one.action == Some(action));
            let item = item.item.clone();
            if has {
                self.act_on_file(id, action, item);
            }
        }
    }

    fn act_on_file(&mut self, id: String, action: Action, item: Option<String>) {
        // A row without an id on the drive has no buttons.
        let Some(item) = item else { return };
        match action {
            Action::BringBackLink => self.wish_for(id, Wish::BringBack, item),
            Action::BinDocument => self.wish_for(id, Wish::Bin, item),
            Action::RestoreDocument => self.wish_for(id, Wish::Restore, item),
            Action::SeeOnWeb => self.see_on_web(id, Some(item)),
            _ => {}
        }
    }

    /// The group whose row has this key.
    fn group_with(&self, key: &str) -> Option<&IssueCount> {
        self.known_issues()?
            .groups
            .iter()
            .find(|count| issues::group_key((count.group, count.section)) == key)
    }

    /// The file whose row has this key, and the group it is in.
    fn file_with(&self, key: &str) -> Option<(Place, &IssueItem)> {
        let Kind::Files(list) = &self.listing.as_ref()?.kind else {
            return None;
        };
        let open = list.open.as_ref()?;
        let item = open
            .files
            .rows()
            .find(|item| issues::file_key(&item.id) == key)?;
        Some((open.place, item))
    }

    fn press_group(&mut self, count: &IssueCount) {
        let Some(listing) = &self.listing else { return };
        let id = listing.account.clone();
        let group = count.group;
        let Some(button) = issues::button(count, self.goes_both_ways(&id)) else {
            return;
        };
        if self.group_busy(&id, group, button) {
            return;
        }
        let call = match button {
            GroupButton::Retry if self.is_paused(&id) => {
                self.toast(PAUSED.to_owned());
                return;
            }
            GroupButton::Retry => Call::RetryIssues(id, group),
            GroupButton::Read | GroupButton::Leave if group.is_notice() => {
                // The button is for the whole group as it is on screen, whether its files show or not. A
                // file that joins later is told of again.
                let Some(until) = count.newest_at else { return };
                Call::DismissNotices(id, group, until)
            }
            GroupButton::Read | GroupButton::Leave => Call::DismissIssues(id, group),
            GroupButton::BringBack => {
                self.wish_for_all(id, Wish::BringBack, count.section);
                return;
            }
            GroupButton::Restore => {
                self.wish_for_all(id, Wish::Restore, count.section);
                return;
            }
        };
        self.call(call);
    }

    /// Whether the daemon still works on what the button of this group asks.
    fn group_busy(&self, id: &str, group: IssueGroup, button: GroupButton) -> bool {
        if matches!(button, GroupButton::BringBack | GroupButton::Restore) {
            return self.documents_busy(id, group, None);
        }
        self.calls.values().any(|running| match running {
            Call::RetryIssues(account, of) => {
                button == GroupButton::Retry && account == id && *of == group
            }
            Call::DismissIssues(account, of) | Call::DismissNotices(account, of, _) => {
                button != GroupButton::Retry && account == id && *of == group
            }
            _ => false,
        })
    }

    /// **Got it** on the news of a group, in a banner.
    pub(super) fn dismiss_news(&mut self, group: IssueGroup) {
        if let Some(id) = self.leads_on() {
            let call = Call::DismissIssues(id, group);
            if !self.calling(&call) {
                self.call(call);
            }
        }
    }

    /// How a button of a group went.
    pub(super) fn group_answered(&mut self, call: &Call, result: &Result<Reply, CallError>) {
        let (Call::RetryIssues(id, _) | Call::DismissIssues(id, _) | Call::DismissNotices(id, ..)) =
            call
        else {
            return;
        };
        match result {
            Ok(_) => {
                if matches!(call, Call::RetryIssues(..)) {
                    self.toast("Asya Drive tries them again in the next sync.".to_owned());
                }
                // The daemon says so with a signal as well; the page need not wait for it.
                self.issues_changed(id.clone());
            }
            Err(error) => self.not_done(id, error, NOT_DONE),
        }
    }

    /// Whether syncing of the account is paused, as far as the window knows.
    pub(super) fn is_paused(&self, id: &str) -> bool {
        self.account(id)
            .is_some_and(|account| account.summary.state == AccountState::Paused)
    }

    /// Something small was not done, and nothing on the page says why.
    pub(super) fn not_done(&mut self, id: &str, error: &CallError, words: &str) {
        match error {
            CallError::Lost => {}
            CallError::Refused(DaemonError::NotAllowed(_)) => {
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::Refused);
                }
            }
            CallError::Refused(DaemonError::NoSyncRoot(_) | DaemonError::UnknownAccount(_)) => {
                self.read_accounts();
            }
            CallError::Refused(DaemonError::Busy(_)) => {
                self.toast(words::STILL_WORKING.to_owned());
            }
            CallError::Refused(DaemonError::NotSyncing(_)) => {
                let text = if self.is_paused(id) {
                    PAUSED
                } else {
                    NOT_SYNCING
                };
                self.toast(text.to_owned());
                self.read_accounts();
            }
            CallError::Refused(_) | CallError::Unsupported => {
                self.toast(words.to_owned());
                self.read_all(id);
            }
        }
    }

    /// **Show in folder** of a row, or the files that stayed.
    pub(super) fn show_row(&mut self, key: &str) {
        if self.dialog.is_some() {
            return;
        }
        let Some(listing) = &self.listing else { return };
        let id = listing.account.clone();
        let conflicts = self.account(&id).map_or(0, Account::conflicts);
        let to_conflicts = matches!(&listing.kind, Kind::Activity(entries)
            if entries
                .find(key)
                .is_some_and(|entry| states::leads_to_conflicts(entry, conflicts)));
        if to_conflicts {
            self.open_conflicts(id);
            return;
        }
        let mut stayed = false;
        let path = match &listing.kind {
            Kind::Files(list) => list.open.as_ref().and_then(|open| {
                open.files
                    .rows()
                    .find(|item| issues::file_key(&item.id) == key)
                    .and_then(|item| issues::file_path(open.place.0, item))
            }),
            Kind::Activity(entries) => entries.find(key).and_then(|entry| {
                stayed = states::stayed(entry);
                states::activity_path(entry)
            }),
            // Of a conflict each version has its own button. Those of a stop that are gone here can't be
            // shown, and the page does not say which are.
            Kind::Conflicts(_) | Kind::StopFiles { .. } => None,
        };
        match path {
            Some(path) if stayed => self.show_stayed(id, path),
            Some(path) => self.show_path(id, path),
            None => {}
        }
    }

    /// **Copy the path** in a row: its place in the trash.
    pub(super) fn copy_row(&mut self, key: &str) {
        self.copy_of_row(key, "Path copied", |item| item.trashed.clone());
    }

    /// **Copy details** in a row.
    pub(super) fn copy_row_details(&mut self, key: &str) {
        self.copy_of_row(key, "Details copied", |item| {
            item.detail.as_deref().map(details_from_outside)
        });
    }

    fn copy_of_row(&mut self, key: &str, said: &str, text: fn(&IssueItem) -> Option<String>) {
        let Some(Listing {
            kind: Kind::Files(FilesList {
                open: Some(open), ..
            }),
            ..
        }) = &self.listing
        else {
            return;
        };
        let copied = open
            .files
            .rows()
            .find(|item| issues::file_key(&item.id) == key)
            .and_then(text);
        if let Some(text) = copied {
            self.effects.push(Effect::Copy(text));
            self.toast(said.to_owned());
        }
    }

    /// **Try again** where a list could not be read.
    pub(super) fn read_again(&mut self) {
        if self.page == Page::Stop {
            self.read_stops_again();
            return;
        }
        let Some(listing) = &mut self.listing else {
            return;
        };
        let id = listing.account.clone();
        let groups = matches!(listing.kind, Kind::Files(_));
        if let Some(list) = listing.paging() {
            list.retry();
        }
        if groups
            && let Some(account) = self.account_mut(&id)
            && account.syncing.issues_unread
        {
            account.syncing.issues_unread = false;
            self.read(Call::Issues(id));
        }
    }

    /// The files of a stop in another order.
    pub(super) fn sort(&mut self, by: StopSort) {
        if let Some(Listing {
            kind: Kind::StopFiles { sort, files, .. },
            ..
        }) = &mut self.listing
            && *sort != by
        {
            *sort = by;
            *files = Paged::default();
        }
    }

    // ---- What is drawn --------------------------------------------------------------------

    /// The page around the list, and its rows.
    pub(super) fn list_view(&self, clock: &dyn Clock) -> (ListView, Vec<ListRow>) {
        let Some(listing) = &self.listing else {
            return (ListView::default(), Vec::new());
        };
        let Some(account) = self.account(&listing.account) else {
            return (ListView::default(), Vec::new());
        };
        let view = ListView {
            caption: from_outside(&account.summary.name),
            news: self.list_news.clone(),
            ..ListView::default()
        };
        let service = Service::of(&account.summary);
        match &listing.kind {
            Kind::Files(list) => self.files_view(account, list, view, clock),
            Kind::Activity(entries) => {
                let conflicts = account.conflicts();
                let rows = plain_rows(entries, |entry| entry_row(entry, conflicts, service, clock));
                let view = ListView {
                    title: "Activity",
                    ..view
                };
                (
                    around(
                        view,
                        entries.known(),
                        entries.failed(),
                        rows.is_empty(),
                        ("clock", "Nothing yet", "What Asya Drive did shows here."),
                    ),
                    rows,
                )
            }
            Kind::Conflicts(list) => self.conflicts_view(account, list, view, clock),
            Kind::StopFiles { sort, files, .. } => {
                let rows = plain_rows(files, stops::file_row);
                let view = ListView {
                    title: "Files that would be deleted",
                    body: self
                        .shown_stop()
                        .map(|stop| stops::list_body(stop, service))
                        .unwrap_or_default(),
                    sorts: SORTS
                        .iter()
                        .map(|(_, words, action)| Button::new(words, *action))
                        .collect(),
                    sorted: SORTS
                        .iter()
                        .position(|(by, ..)| by == sort)
                        .unwrap_or_default(),
                    ..view
                };
                (
                    around(
                        view,
                        files.known(),
                        files.failed(),
                        rows.is_empty(),
                        ("file", "No files", "The list is empty."),
                    ),
                    rows,
                )
            }
        }
    }

    fn files_view(
        &self,
        account: &Account,
        list: &FilesList,
        view: ListView,
        clock: &dyn Clock,
    ) -> (ListView, Vec<ListRow>) {
        let service = Service::of(&account.summary);
        let two_way = self.goes_both_ways(account.id());
        let known = account.syncing.issues.as_ref();
        let group = list.open.as_ref().map(|open| open.place.0);
        let rows: Vec<ListRow> = known
            .map(|known| list.slots(known))
            .unwrap_or_default()
            .into_iter()
            .map(|slot| match &slot {
                Slot::Section(title) => ListRow {
                    key: slot.key(),
                    title: (*title).to_owned(),
                    spoken: (*title).to_owned(),
                    ..ListRow::default()
                },
                Slot::Group(count) => {
                    let place = (count.group, count.section);
                    let stands = Stands {
                        opened: list.open.as_ref().is_some_and(|open| open.place == place),
                        busy: issues::button(count, two_way).is_some_and(|button| {
                            self.group_busy(account.id(), count.group, button)
                        }),
                        two_way,
                    };
                    Self::with_uploads(
                        account,
                        count,
                        issues::group_row(count, stands, service, clock),
                    )
                }
                Slot::File(item) => {
                    let group = group.unwrap_or(IssueGroup::Unknown);
                    let stands = Stands {
                        opened: list
                            .open
                            .as_ref()
                            .is_some_and(|open| open.details.contains(&item.id)),
                        busy: self.documents_busy(account.id(), group, item.item.as_deref()),
                        two_way,
                    };
                    self.with_shortcut(
                        list.shortcut(group, item),
                        issues::file_row(group, item, stands, service),
                    )
                }
                Slot::Reading(key) => reading(key),
                Slot::Failed => not_read(),
            })
            .collect();
        let all_known = known.is_none_or(|known| known.known);
        let body = if rows.is_empty() {
            String::new()
        } else if !all_known {
            service.fill(issues::MORE_UNKNOWN)
        } else {
            "Everything else syncs. Asya Drive doesn't delete any of these files.".to_owned()
        };
        let not_known = service.fill(issues::NOT_KNOWN);
        let view = ListView {
            title: "Files that can't sync",
            body,
            start: list.start.and_then(|place| {
                let key = issues::group_key(place);
                rows.iter().position(|row| row.key == key)
            }),
            ..view
        };
        let view = around(
            view,
            known.is_some(),
            account.syncing.issues_unread && known.is_none(),
            rows.is_empty(),
            if all_known {
                (
                    "cloud-check",
                    "Everything syncs",
                    "Files that need your attention are listed here.",
                )
            } else {
                ("file", "Not known yet", not_known.as_str())
            },
        );
        (view, rows)
    }

    /// Whether the list on screen says how long ago something was.
    pub(super) fn list_tells_time(&self) -> bool {
        matches!(
            self.listing,
            Some(Listing {
                kind: Kind::Activity(_),
                ..
            })
        )
    }
}

/// What is read out when the open group is done.
fn done((group, section): Place, service: Service) -> String {
    // Its files are gone, and so is their number: the title is the one for several.
    let count = IssueCount {
        group,
        section,
        count: 0,
        oldest_at: None,
        newest_at: None,
        retry_at: None,
        news: false,
    };
    let title = issues::title(&count, service);
    let words = title
        .split_once(' ')
        .map_or(title.as_str(), |(_, words)| words);
    format!("{words}: done")
}

/// The page of a list that is being read, could not be read, or has nothing in it.
pub(super) fn around(
    view: ListView,
    known: bool,
    failed: bool,
    empty: bool,
    (icon, title, text): (&'static str, &'static str, &str),
) -> ListView {
    if !known && failed {
        ListView {
            empty_icon: "triangle-exclamation-point",
            empty_title: "Couldn't read the list",
            empty_text: "The background service couldn't give it.".to_owned(),
            empty_button: Button::new("Try again", Action::ReadAgain),
            ..view
        }
    } else if !known {
        ListView {
            loading: true,
            ..view
        }
    } else if empty {
        ListView {
            empty_icon: icon,
            empty_title: title,
            empty_text: text.to_owned(),
            ..view
        }
    } else {
        view
    }
}
