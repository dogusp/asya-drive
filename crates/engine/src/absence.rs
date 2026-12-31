//! What a site's library answered of the items its change feed calls gone (ARCHITECTURE §5, "SharePoint
//! libraries").
//!
//! In a library access can be taken away, and nobody promises that the feed, or the answer to a question, tells that apart
//! from a deletion. So nothing that the sync folder has is taken for gone on the feed's word: the drive is asked for the
//! item by its id. What it does not let the account see stays here, and the user is told. What it does not find counts as
//! gone only when it did not find it twice, with [`GONE_AFTER`] in between: a permission that is changed, or a site that is
//! worked on, is mostly over by then. When it was not found first is in the journal, so that no start shortens that time
//! or begins it anew. The rest is only in memory: after a start everything is asked again.

use std::collections::HashMap;

use asya_drive_state::ItemId;
use asya_drive_sync::Existence;

/// How long an item is not asked for again that the account may not see, or that is there though the drive's list leaves it
/// out, in seconds: nothing tells when that changes.
const DENIED_FOR: i64 = 24 * 60 * 60;

/// How long an item has not been found before it counts as gone, in seconds.
pub(crate) const GONE_AFTER: i64 = 6 * 60 * 60;

/// One answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Said {
    /// Which absence it is about ([`asya_drive_state::SettledTree::absent_since`]); `None` for an item the drive's tree has
    /// never had.
    since: Option<i64>,
    existence: Existence,
    at: i64,
    /// Until when it holds; `None` for as long as the absence lasts.
    until: Option<i64>,
}

impl Said {
    /// Whether it still says something `now`. A clock that was put back asks again.
    fn holds(&self, now: i64) -> bool {
        self.until
            .is_none_or(|until| (self.at..until).contains(&now))
    }
}

/// The answers, by the item's id.
#[derive(Debug, Default)]
pub(crate) struct Absences {
    said: HashMap<String, Said>,
    /// When each item was not found first, as the journal has it.
    first: HashMap<String, i64>,
}

impl Absences {
    /// What is known of another sync folder: only what its journal has of when each item was not found `first`.
    pub(crate) fn begin(first: HashMap<String, i64>) -> Self {
        Self {
            said: HashMap::new(),
            first,
        }
    }

    /// The drive said `existence` of `id`, whose absence is the one of `since`. [`Existence::Lost`] is that the account may
    /// not see it, and [`Existence::Waiting`] that it is there.
    pub(crate) fn say(&mut self, id: &ItemId, since: Option<i64>, existence: Existence, at: i64) {
        let is_for_now = matches!(existence, Existence::Lost | Existence::Waiting);
        let until = is_for_now.then(|| at.saturating_add(DENIED_FOR));
        self.keep(id, since, existence, at, until);
    }

    fn keep(
        &mut self,
        id: &ItemId,
        since: Option<i64>,
        existence: Existence,
        at: i64,
        until: Option<i64>,
    ) {
        let said = Said {
            since,
            existence,
            at,
            until,
        };
        self.said.insert(id.as_str().to_owned(), said);
    }

    /// The drive did not find `id`, whose absence is the one of `since`. `Some` with the time that has to be written down
    /// before anything is made of it, when this is the first time.
    #[must_use]
    pub(crate) fn not_found(&mut self, id: &ItemId, since: Option<i64>, at: i64) -> Option<i64> {
        let before = self.first.get(id.as_str()).copied();
        // With a clock that was put back nobody knows how long it was.
        let first = before.filter(|first| *first <= at);
        let is_gone = first.is_some_and(|first| at.saturating_sub(first) >= GONE_AFTER);
        if is_gone {
            self.keep(id, since, Existence::Deleted, at, None);
            return None;
        }
        let until = first.unwrap_or(at).saturating_add(GONE_AFTER);
        self.keep(id, since, Existence::Waiting, at, Some(until));
        if first.is_none() {
            self.first.insert(id.as_str().to_owned(), at);
            return Some(at);
        }
        None
    }

    /// `id` is not missing any more, or nobody asks: whether the journal has to forget when it was not found first.
    #[must_use]
    pub(crate) fn is_found(&mut self, id: &str) -> bool {
        self.first.remove(id).is_some()
    }

    /// The items that were not found once.
    pub(crate) fn missing(&self) -> impl Iterator<Item = &str> {
        self.first.keys().map(String::as_str)
    }

    /// What is known of `id`; `None` when it has to be asked for. An answer about an earlier absence says nothing of
    /// this one: the item was there again in between.
    pub(crate) fn of(&self, id: &str, since: Option<i64>, now: i64) -> Option<Existence> {
        let said = self.said.get(id).filter(|said| said.since == since)?;
        said.holds(now).then_some(said.existence)
    }

    /// The same of every item that the drive's tree has never had.
    pub(crate) fn never_listed(&self, now: i64) -> impl Iterator<Item = (&str, Existence)> {
        let said = self.said.iter();
        said.filter(move |(_, said)| said.since.is_none() && said.holds(now))
            .map(|(id, said)| (id.as_str(), said.existence))
    }

    /// Whether the drive does not let the account see `id`, as far as is known `now`.
    pub(crate) fn is_denied(&self, id: &str, since: Option<i64>, now: i64) -> bool {
        self.of(id, since, now) == Some(Existence::Lost)
    }

    /// Whether `id` was not found once and is asked for again later.
    pub(crate) fn is_pending(&self, id: &str) -> bool {
        self.first.contains_key(id)
            && (self.said.get(id)).is_some_and(|said| said.existence == Existence::Waiting)
    }

    /// The items the drive does not show at the moment though they may be there, or are.
    pub(crate) fn unseen(&self) -> impl Iterator<Item = &str> {
        let said = self.said.iter();
        said.filter(|(_, said)| said.existence == Existence::Waiting)
            .map(|(id, _)| id.as_str())
    }

    /// When the first item that was not found once is to be asked for again, after `now`.
    pub(crate) fn pending_until(&self, now: i64) -> Option<i64> {
        let pending = self.said.iter().filter(|(id, _)| self.is_pending(id));
        pending
            .filter_map(|(_, said)| said.until)
            .filter(|until| *until > now)
            .min()
    }

    /// Everything without access is asked for again, and what is there though no list has it. What was only not found is
    /// not: no wish of the user shortens [`GONE_AFTER`].
    pub(crate) fn ask_again(&mut self) {
        let first = &self.first;
        self.said.retain(|id, said| match said.existence {
            Existence::Lost => false,
            Existence::Waiting => first.contains_key(id),
            _ => true,
        });
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn an_answer_is_about_one_absence_and_no_access_is_asked_for_again() {
        let id = ItemId::new("a").unwrap();
        let mut absences = Absences::default();
        assert_eq!(absences.of("a", Some(3), 0), None);
        absences.say(&id, Some(3), Existence::Deleted, 10);
        assert_eq!(
            absences.of("a", Some(3), i64::MAX),
            Some(Existence::Deleted)
        );
        assert_eq!(
            absences.of("a", Some(4), 10),
            None,
            "it was back in between"
        );
        absences.say(&id, Some(4), Existence::Lost, 10);
        assert!(absences.is_denied("a", Some(4), 10 + DENIED_FOR - 1));
        assert!(!absences.is_denied("a", Some(4), 10 + DENIED_FOR));
        assert!(
            !absences.is_denied("a", Some(4), 9),
            "the clock was put back"
        );
        absences.ask_again();
        assert_eq!(absences.of("a", Some(4), 10), None);
    }

    /// The drive has it, though its list leaves it out: that may end without a word, too.
    #[test]
    fn what_is_there_and_left_out_of_the_list_is_asked_for_again() {
        let ids = ["a", "b"].map(|id| ItemId::new(id).unwrap());
        let mut absences = Absences::default();
        absences.say(&ids[0], Some(3), Existence::Waiting, 10);
        let last = 10 + DENIED_FOR - 1;
        assert_eq!(absences.of("a", Some(3), last), Some(Existence::Waiting));
        assert_eq!(absences.of("a", Some(3), last + 1), None);
        assert!(!absences.is_pending("a"), "it is no first time");
        assert_eq!(absences.pending_until(10), None);
        assert_eq!(absences.not_found(&ids[1], Some(3), 10), Some(10));
        let unseen: std::collections::BTreeSet<&str> = absences.unseen().collect();
        assert_eq!(unseen, ["a", "b"].into());
        // The wish of the user ends only what somebody said of it, and not the time of the other.
        absences.ask_again();
        assert_eq!(absences.of("a", Some(3), 10), None);
        assert!(absences.is_pending("b"));
        // Not found from then on, it has all the time.
        assert_eq!(absences.not_found(&ids[0], Some(3), last), Some(last));
        assert!(absences.is_pending("a"));
    }

    #[test]
    fn what_is_not_found_once_is_asked_for_again_and_is_not_gone() {
        let id = ItemId::new("a").unwrap();
        let mut absences = Absences::default();
        assert_eq!(absences.not_found(&id, Some(3), 10), Some(10));
        let late = 10 + GONE_AFTER;
        assert_eq!(
            absences.of("a", Some(3), late - 1),
            Some(Existence::Waiting)
        );
        assert_eq!(absences.of("a", Some(3), late), None, "it is asked again");
        assert_eq!(absences.pending_until(10), Some(late));
        assert_eq!(absences.pending_until(late), None);
        // Asked again too early, by the user or for another absence, nothing changes.
        absences.ask_again();
        assert_eq!(absences.not_found(&id, Some(4), late - 1), None);
        assert_eq!(
            absences.of("a", Some(4), late - 1),
            Some(Existence::Waiting)
        );
        assert_eq!(absences.pending_until(late - 1), Some(late));
        // A start knows only the first time.
        let mut absences = Absences::begin(HashMap::from([("a".to_owned(), 10)]));
        assert_eq!(absences.of("a", Some(4), late), None);
        assert_eq!(absences.not_found(&id, Some(4), late), None);
        assert_eq!(absences.of("a", Some(4), late), Some(Existence::Deleted));
        assert!(!absences.is_pending("a"));
        // It was there again: from the beginning.
        assert!(absences.is_found("a") && !absences.is_found("a"));
        assert_eq!(absences.not_found(&id, Some(5), late), Some(late));
        assert!(absences.is_pending("a"));
        // The clock was put back.
        assert_eq!(absences.not_found(&id, Some(5), 7), Some(7));
        assert_eq!(
            absences.of("a", Some(5), 6 + GONE_AFTER),
            Some(Existence::Waiting)
        );
    }

    #[test]
    fn what_was_never_listed_is_told_by_itself() {
        let ids = ["a", "b", "c"].map(|id| ItemId::new(id).unwrap());
        let mut absences = Absences::default();
        absences.say(&ids[0], None, Existence::Lost, 0);
        assert_eq!(absences.not_found(&ids[1], None, 0), Some(0));
        absences.say(&ids[2], Some(1), Existence::Lost, 0);
        let mut said: Vec<_> = absences.never_listed(1).collect();
        said.sort_by_key(|(id, _)| *id);
        assert_eq!(said, [("a", Existence::Lost), ("b", Existence::Waiting)]);
        let later: Vec<_> = absences.never_listed(GONE_AFTER).collect();
        assert_eq!(later, [("a", Existence::Lost)]);
        assert_eq!(absences.never_listed(DENIED_FOR).count(), 0);
    }

    /// What happens to one of three items.
    #[derive(Debug, Clone, Copy)]
    enum Event {
        NotFound,
        Denied,
        /// It is there, and no list has it.
        There,
        Found,
        /// The program ends and starts again.
        Start,
        AskAgain,
    }

    fn event() -> impl Strategy<Value = Event> {
        prop_oneof![
            4 => Just(Event::NotFound),
            1 => Just(Event::Denied),
            1 => Just(Event::There),
            1 => Just(Event::Found),
            1 => Just(Event::Start),
            1 => Just(Event::AskAgain),
        ]
    }

    proptest! {
        /// An item counts as gone only when it was not found now and at least [`GONE_AFTER`] before, and never was there,
        /// or without access, in between.
        #[test]
        fn nothing_is_gone_that_was_not_missing_for_long(
            events in proptest::collection::vec((0..3_usize, event(), 0..GONE_AFTER), 0..40),
        ) {
            let ids = ["a", "b", "c"].map(|id| ItemId::new(id).unwrap());
            let mut absences = Absences::default();
            // What the journal has.
            let mut kept: HashMap<String, i64> = HashMap::new();
            // Since when each was missing whenever it was asked for.
            let mut missing = [None; 3];
            let mut now = 0;
            for (which, event, later) in events {
                now += later;
                let id = &ids[which];
                match event {
                    Event::NotFound => {
                        missing[which].get_or_insert(now);
                        if let Some(at) = absences.not_found(id, Some(1), now) {
                            kept.insert(id.as_str().to_owned(), at);
                        }
                        let is_gone = absences.of(id.as_str(), Some(1), now) == Some(Existence::Deleted);
                        let is_long = missing[which].is_some_and(|first| now - first >= GONE_AFTER);
                        prop_assert_eq!(is_gone, is_long);
                    }
                    Event::Denied | Event::There | Event::Found => {
                        missing[which] = None;
                        if absences.is_found(id.as_str()) {
                            kept.remove(id.as_str());
                        }
                        if matches!(event, Event::Denied) {
                            absences.say(id, Some(1), Existence::Lost, now);
                            prop_assert!(absences.is_denied(id.as_str(), Some(1), now));
                        }
                        if matches!(event, Event::There) {
                            absences.say(id, Some(1), Existence::Waiting, now);
                            prop_assert!(!absences.is_pending(id.as_str()));
                            prop_assert_eq!(absences.of(id.as_str(), Some(1), now + DENIED_FOR), None);
                        }
                    }
                    Event::Start => absences = Absences::begin(kept.clone()),
                    Event::AskAgain => absences.ask_again(),
                }
            }
        }
    }
}
