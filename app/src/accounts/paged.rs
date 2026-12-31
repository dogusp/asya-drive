//! A long list read page by page, of which only the pages around the reader are held.
//!
//! A list of files can have a hundred thousand rows. [`Paged`] holds at most [`PAGES`] pages of
//! [`PAGE`] rows: it asks for the next page as the reader comes near the end of what it holds and
//! lets go of the farthest one, whose start it remembers so that it can be read again.
//!
//! - **The list changes under the reader.** After [`Paged::renew`] what is held is read once more
//!   into a second copy, page after page, and takes the place of the first in one step. Pages are
//!   named by the row before them and not by a count, so a row that came or went elsewhere moves
//!   nothing on screen.
//! - **No holes and no repeats.** A page that does not end where the held ones begin is followed by
//!   the ones after it, until the held rows are reached.
//! - **One question at a time.** [`Paged::due`] gives the page to ask for; an answer to another
//!   question than the last one is dropped.
//!
//! It does no I/O and knows nothing of the daemon but the shape of its pages ([`Paging`]).

use std::collections::{HashSet, VecDeque};

use asya_drive_ipc::types::{ActivityEntry, Conflict, ConflictPage, IssueItem, StopFile};

/// The rows of a page.
pub const PAGE: u32 = 100;

/// The pages held at most.
pub const PAGES: usize = 5;

/// How near the end of the held rows the reader comes before more are read.
const NEAR: usize = 40;

/// Where a page starts.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Cursor {
    /// At the first row.
    Start,
    /// After the file with this id.
    After(String),
    /// Before the entry with this number, in a list that counts down.
    Before(u64),
    /// After this many rows, in a list that never changes.
    Offset(u32),
}

/// A row of a list the daemon gives in pages.
pub trait Paging: Clone {
    /// What names the row, as long as it is in the list.
    fn key(&self) -> String;
    /// Where the page after this row starts; `count` rows of the page at `start` end with it.
    fn next(&self, start: &Cursor, count: usize) -> Cursor;
    /// Whether this row stands where `other` does, or after it.
    fn reaches(&self, other: &Self) -> bool;
    /// How many entries this row stands for that the daemon can't list.
    fn unlisted(&self) -> u64 {
        0
    }
}

impl Paging for IssueItem {
    fn key(&self) -> String {
        self.id.clone()
    }

    fn next(&self, _start: &Cursor, _count: usize) -> Cursor {
        Cursor::After(self.id.clone())
    }

    fn reaches(&self, other: &Self) -> bool {
        self.id >= other.id
    }
}

impl Paging for ActivityEntry {
    fn key(&self) -> String {
        self.id.to_string()
    }

    fn next(&self, _start: &Cursor, _count: usize) -> Cursor {
        Cursor::Before(self.id)
    }

    fn reaches(&self, other: &Self) -> bool {
        self.id <= other.id
    }
}

impl Paging for StopFile {
    fn key(&self) -> String {
        format!("{}/{}", self.folder, self.name)
    }

    fn next(&self, start: &Cursor, count: usize) -> Cursor {
        let before = match start {
            Cursor::Offset(offset) => *offset,
            _ => 0,
        };
        Cursor::Offset(before.saturating_add(u32::try_from(count).unwrap_or(u32::MAX)))
    }

    /// The files of a stop are frozen: what is read again is the same.
    fn reaches(&self, other: &Self) -> bool {
        self == other
    }
}

/// A row of the list of conflicts, which the daemon gives in pages that can be short or even empty with more
/// after them: each page ends with a mark that knows where the next one starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listed {
    /// A file that changed in two places.
    Conflict(Box<Conflict>),
    /// The end of a page.
    End {
        /// The page after it starts before this id; 0 where there is none.
        before: u64,
        /// How many conflicts of the page have files that were not found.
        missing: u64,
    },
}

impl Listed {
    /// The rows of `page`, and whether more follow.
    #[must_use]
    pub fn of(page: ConflictPage) -> (Vec<Self>, bool) {
        let more = page.next.is_some();
        let mut rows: Vec<Self> = page
            .conflicts
            .into_iter()
            .map(|conflict| Self::Conflict(Box::new(conflict)))
            .collect();
        if more || page.not_found > 0 {
            rows.push(Self::End {
                before: page.next.unwrap_or(0),
                missing: page.not_found,
            });
        }
        (rows, more)
    }

    /// The conflict; `None` for the end of a page.
    #[must_use]
    pub fn conflict(&self) -> Option<&Conflict> {
        match self {
            Self::Conflict(conflict) => Some(conflict),
            Self::End { .. } => None,
        }
    }

    /// Where it stands in a list that counts down: the end of a page is after the conflict it is named by.
    const fn rank(&self) -> (u64, bool) {
        match self {
            Self::Conflict(conflict) => (conflict.id, true),
            Self::End { before, .. } => (*before, false),
        }
    }
}

impl Paging for Listed {
    fn key(&self) -> String {
        match self {
            Self::Conflict(conflict) => conflict.id.to_string(),
            Self::End { before, .. } => format!("end {before}"),
        }
    }

    fn next(&self, _start: &Cursor, _count: usize) -> Cursor {
        match self {
            Self::Conflict(conflict) => Cursor::Before(conflict.id),
            Self::End { before, .. } => Cursor::Before(*before),
        }
    }

    fn reaches(&self, other: &Self) -> bool {
        self.rank() <= other.rank()
    }

    fn unlisted(&self) -> u64 {
        match self {
            Self::Conflict(_) => 0,
            Self::End { missing, .. } => *missing,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Page<T> {
    start: Cursor,
    rows: Vec<T>,
}

impl<T: Paging> Page<T> {
    fn unlisted(&self) -> u64 {
        unlisted(self.rows.iter().map(Paging::unlisted))
    }
}

/// The sum of `counts`.
fn unlisted(counts: impl Iterator<Item = u64>) -> u64 {
    counts.fold(0, u64::saturating_add)
}

/// What is kept of a page that was let go.
#[derive(Debug, Clone, PartialEq)]
struct LetGo<T> {
    start: Cursor,
    /// Its first row, if it had one.
    first: Option<T>,
    /// [`Paging::unlisted`] of its rows, as it was when they were read last.
    unlisted: u64,
}

/// The rows held, and where those before them start.
#[derive(Debug, Clone, PartialEq)]
struct Window<T> {
    /// The pages let go before the first held one, the nearest last.
    before: Vec<LetGo<T>>,
    pages: VecDeque<Page<T>>,
    /// Where the page after the last held one starts; `None` at the end of the list.
    after: Option<Cursor>,
}

impl<T: Paging> Window<T> {
    fn at(start: Cursor, before: Vec<LetGo<T>>) -> Self {
        Self {
            before,
            pages: VecDeque::new(),
            after: Some(start),
        }
    }

    fn rows(&self) -> impl Iterator<Item = &T> {
        self.pages.iter().flat_map(|page| &page.rows)
    }

    fn len(&self) -> usize {
        self.pages.iter().map(|page| page.rows.len()).sum()
    }

    /// Adds the page that starts at `after`; one too many at the front is let go.
    fn push(&mut self, rows: Vec<T>, more: bool) {
        let Some(start) = self.after.take() else {
            return;
        };
        let next = rows.last().map(|last| last.next(&start, rows.len()));
        let held: HashSet<String> = self.rows().map(Paging::key).collect();
        let rows: Vec<T> = rows
            .into_iter()
            .filter(|row| !held.contains(&row.key()))
            .collect();
        // A page without a new row would be asked for again and again.
        if rows.is_empty() {
            return;
        }
        self.after = next.filter(|_| more);
        self.pages.push_back(Page { start, rows });
        if self.pages.len() > PAGES
            && let Some(first) = self.pages.pop_front()
        {
            self.before.push(LetGo {
                unlisted: first.unlisted(),
                first: first.rows.into_iter().next(),
                start: first.start,
            });
        }
    }
}

/// The question under way.
#[derive(Debug, Clone, PartialEq)]
enum Reading<T> {
    /// The page after the held ones.
    Next(Cursor),
    /// The page before them.
    Previous(Cursor),
    /// The held ones again, into a second copy, until it has reached the row.
    Again { fresh: Window<T>, until: Option<T> },
}

/// A long list, held in part.
#[derive(Debug, Clone, PartialEq)]
pub struct Paged<T> {
    held: Window<T>,
    /// The held rows are to be read again; at first there are none.
    stale: bool,
    /// They were read at least once.
    known: bool,
    reading: Option<Reading<T>>,
    /// The last question failed: nothing more is asked until [`Paged::retry`].
    failed: bool,
    /// The first and the last held row on screen.
    seen: Option<(usize, usize)>,
}

impl<T: Paging> Default for Paged<T> {
    fn default() -> Self {
        Self {
            held: Window::at(Cursor::Start, Vec::new()),
            stale: true,
            known: false,
            reading: None,
            failed: false,
            seen: None,
        }
    }
}

impl<T: Paging> Paged<T> {
    /// The held rows, in order.
    pub fn rows(&self) -> impl Iterator<Item = &T> {
        self.held.rows()
    }

    /// The held row with this key.
    #[must_use]
    pub fn find(&self, key: &str) -> Option<&T> {
        self.rows().find(|row| row.key() == key)
    }

    /// Whether the list was read at all.
    #[must_use]
    pub fn known(&self) -> bool {
        self.known
    }

    /// Whether the last question failed.
    #[must_use]
    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Whether rows follow the held ones.
    #[must_use]
    pub fn more(&self) -> bool {
        self.held.after.is_some()
    }

    /// How many entries the daemon can't list, from the start of the list to the end of the held rows: also those of
    /// the pages that were let go.
    #[must_use]
    pub fn unlisted(&self) -> u64 {
        let gone = self.held.before.iter().map(|page| page.unlisted);
        unlisted(gone.chain(self.held.pages.iter().map(Page::unlisted)))
    }

    /// The first row the reader was shown that `is` accepts: of the pages that were let go only the first row of
    /// each is known, and it is as it was when it was read last.
    #[must_use]
    pub fn first(&self, is: impl Fn(&T) -> bool) -> Option<&T> {
        let gone = self
            .held
            .before
            .iter()
            .filter_map(|page| page.first.as_ref());
        gone.chain(self.rows()).find(|row| is(row))
    }

    /// Whether rows come before the held ones.
    #[must_use]
    pub fn earlier(&self) -> bool {
        !self.held.before.is_empty()
    }

    /// The list has changed: what is held is to be read again.
    pub fn renew(&mut self) {
        self.stale = true;
        self.failed = false;
    }

    /// **Try again**.
    pub fn retry(&mut self) {
        self.failed = false;
    }

    /// The question under way has no answer any more; what is held is read again.
    pub fn restart(&mut self) {
        self.reading = None;
        self.renew();
    }

    /// The rows with these keys are the first and the last on screen; a key that is not held is on
    /// neither side of what is.
    pub fn see(&mut self, first: Option<&str>, last: Option<&str>) {
        let place = |key: &str| self.rows().position(|row| row.key() == key);
        let first = first.and_then(place);
        let last = last.and_then(place);
        self.seen = match (first, last) {
            (Some(first), Some(last)) => Some((first, last)),
            (Some(row), None) | (None, Some(row)) => Some((row, row)),
            (None, None) => None,
        };
    }

    /// The keys of the first and the last row on screen.
    fn seen_keys(&self) -> Option<(Option<String>, Option<String>)> {
        self.seen.map(|(first, last)| {
            let key = |row| self.rows().nth(row).map(Paging::key);
            (key(first), key(last))
        })
    }

    /// Changes the held rows, and lets those go for which `stays` says no: what is known to be so before the
    /// list is read again.
    pub fn edit(&mut self, mut stays: impl FnMut(&mut T) -> bool) {
        let keys = self.seen_keys();
        for page in &mut self.held.pages {
            page.rows.retain_mut(&mut stays);
        }
        // What is being read may have come from before it.
        if let Some(Reading::Again { fresh, .. }) = &mut self.reading {
            for page in &mut fresh.pages {
                page.rows.retain_mut(&mut stays);
            }
        }
        if let Some((first, last)) = keys {
            self.see(first.as_deref(), last.as_deref());
        }
    }

    /// The page to ask for now, if any. It counts as asked for from here on.
    pub fn due(&mut self) -> Option<Cursor> {
        if self.reading.is_some() || self.failed {
            return None;
        }
        if self.stale {
            self.stale = false;
            let start = self
                .held
                .pages
                .front()
                .map_or(Cursor::Start, |page| page.start.clone());
            self.reading = Some(Reading::Again {
                fresh: Window::at(start.clone(), self.held.before.clone()),
                until: self.rows().last().cloned(),
            });
            return Some(start);
        }
        let (first, last) = self.seen?;
        if first < NEAR
            && let Some(page) = self.held.before.last()
        {
            let start = page.start.clone();
            self.reading = Some(Reading::Previous(start.clone()));
            return Some(start);
        }
        if last + NEAR >= self.held.len()
            && let Some(start) = &self.held.after
        {
            let start = start.clone();
            self.reading = Some(Reading::Next(start.clone()));
            return Some(start);
        }
        None
    }

    /// The question about the page at `asked` failed.
    pub fn fail(&mut self, asked: &Cursor) {
        if self.asks(asked) {
            // What was to be read again still is.
            self.stale |= matches!(self.reading, Some(Reading::Again { .. }));
            self.reading = None;
            self.failed = true;
        }
    }

    fn asks(&self, asked: &Cursor) -> bool {
        match &self.reading {
            Some(Reading::Next(start) | Reading::Previous(start)) => start == asked,
            Some(Reading::Again { fresh, .. }) => fresh.after.as_ref() == Some(asked),
            None => false,
        }
    }

    /// The page at `asked`, and whether more follow. Gives the page to ask for next when the answer
    /// is only a part of what is being read.
    pub fn take(&mut self, asked: &Cursor, rows: Vec<T>, more: bool) -> Option<Cursor> {
        if !self.asks(asked) {
            return None;
        }
        match self.reading.take()? {
            Reading::Next(_) => {
                let pages = self.held.before.len();
                let first = self.held.pages.front().map_or(0, |page| page.rows.len());
                self.held.push(rows, more);
                if self.held.before.len() > pages {
                    self.shift(|row| row.saturating_sub(first));
                }
                None
            }
            Reading::Previous(start) => self.take_previous(start, rows, more),
            Reading::Again { fresh, until } => self.go_on(fresh, until, rows, more),
        }
    }

    fn shift(&mut self, by: impl Fn(usize) -> usize) {
        self.seen = self.seen.map(|(first, last)| (by(first), by(last)));
    }

    fn take_previous(&mut self, start: Cursor, rows: Vec<T>, more: bool) -> Option<Cursor> {
        self.held.before.pop();
        let next = rows.last().map(|last| last.next(&start, rows.len()));
        let fits = more && next.as_ref() == self.held.pages.front().map(|page| &page.start);
        if !fits {
            // Rows came or went before the held ones: from here to the last of them once more.
            let fresh = Window::at(start, self.held.before.clone());
            let until = self.rows().last().cloned();
            return self.go_on(fresh, until, rows, more);
        }
        let count = rows.len();
        self.held.pages.push_front(Page { start, rows });
        if self.held.pages.len() > PAGES
            && let Some(last) = self.held.pages.pop_back()
        {
            self.held.after = Some(last.start);
        }
        self.shift(|row| row + count);
        None
    }

    /// Adds a page to the second copy; the copy is shown once it has reached `until`.
    fn go_on(
        &mut self,
        mut fresh: Window<T>,
        until: Option<T>,
        rows: Vec<T>,
        more: bool,
    ) -> Option<Cursor> {
        fresh.push(rows, more);
        // With all the pages there may be, what is on screen is enough: rows that joined before it
        // must not push it out at the front.
        let enough = if fresh.pages.len() < PAGES {
            until.as_ref()
        } else {
            self.seen
                .and_then(|(_, last)| self.rows().nth(last))
                .or(until.as_ref())
        };
        let reached = match (enough, fresh.rows().last()) {
            (Some(enough), Some(last)) => last.reaches(enough),
            _ => true,
        };
        if !reached && let Some(next) = fresh.after.clone() {
            self.reading = Some(Reading::Again { fresh, until });
            return Some(next);
        }
        // All that was held is gone, and so may be what was before it: from the start.
        if fresh.pages.is_empty() && !fresh.before.is_empty() {
            self.held = Window::at(Cursor::Start, Vec::new());
            self.stale = true;
            self.seen = None;
            return self.due();
        }
        let keys = self.seen_keys();
        self.held = fresh;
        self.known = true;
        if let Some((first, last)) = keys {
            self.see(first.as_deref(), last.as_deref());
        }
        None
    }
}

#[cfg(test)]
#[path = "paged_tests.rs"]
mod tests;
