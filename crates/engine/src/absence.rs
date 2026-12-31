//! What a site's library answered of the items its change feed calls gone (ARCHITECTURE §5, "SharePoint
//! libraries").
//!
//! In a library access can be taken away, and nobody promises that the feed tells that apart from a deletion. So nothing
//! that the sync folder has is taken for gone on the feed's word: the drive is asked for the item by its id. Gone is what it
//! proves to be gone. What it does not let the account see stays here, and the user is told.
//!
//! This is only in memory: after a start everything is asked again.

use std::collections::HashMap;

use asya_drive_state::ItemId;
use asya_drive_sync::Existence;

/// How long an item without access is not asked for again, in seconds: nothing tells when somebody gives it back.
const DENIED_FOR: i64 = 24 * 60 * 60;

/// One answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Said {
    /// Which absence it is about ([`asya_drive_state::SettledTree::absent_since`]).
    since: Option<i64>,
    existence: Existence,
    at: i64,
}

/// The answers, by the item's id.
#[derive(Debug, Default)]
pub(crate) struct Absences {
    said: HashMap<String, Said>,
}

impl Absences {
    /// The drive said `existence` of `id`, whose absence is the one of `since`.
    pub(crate) fn say(&mut self, id: &ItemId, since: Option<i64>, existence: Existence, at: i64) {
        let said = Said {
            since,
            existence,
            at,
        };
        self.said.insert(id.as_str().to_owned(), said);
    }

    /// What is known of `id`; `None` when it has to be asked for. An answer about an earlier absence says nothing of
    /// this one: the item was there again in between.
    pub(crate) fn of(&self, id: &str, since: Option<i64>, now: i64) -> Option<Existence> {
        let said = self.said.get(id).filter(|said| said.since == since)?;
        // A clock that was put back asks again.
        let is_over = !(said.at..said.at.saturating_add(DENIED_FOR)).contains(&now);
        (said.existence != Existence::Lost || !is_over).then_some(said.existence)
    }

    /// Whether the drive does not let the account see `id`, as far as is known `now`.
    pub(crate) fn is_denied(&self, id: &str, since: Option<i64>, now: i64) -> bool {
        self.of(id, since, now) == Some(Existence::Lost)
    }

    /// Everything without access is asked for again.
    pub(crate) fn ask_again(&mut self) {
        self.said
            .retain(|_, said| said.existence != Existence::Lost);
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

    proptest! {
        /// Only an answer that said so, about this very absence, makes an item count as gone.
        #[test]
        fn nothing_is_gone_that_was_not_said_to_be(
            answers in proptest::collection::vec((0..3_u8, 0..3_i64, any::<bool>()), 0..30),
            asked in 0..3_u8,
            since in 0..3_i64,
        ) {
            let mut absences = Absences::default();
            let mut last = HashMap::new();
            for (id, since, is_gone) in answers {
                let existence = if is_gone { Existence::Deleted } else { Existence::Lost };
                let name = id.to_string();
                absences.say(&ItemId::new(&name).unwrap(), Some(since), existence, 0);
                last.insert(id, (since, existence));
            }
            let is_gone = absences.of(&asked.to_string(), Some(since), 0) == Some(Existence::Deleted);
            prop_assert_eq!(is_gone, last.get(&asked) == Some(&(since, Existence::Deleted)));
        }
    }
}
