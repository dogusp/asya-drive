//! Online-only files that are gone here, on a system where they are in the user's own folder
//! ([`Placeholders::are_in_the_users_folder`](crate::Placeholders::are_in_the_users_folder), ARCHITECTURE §7).
//!
//! There the system may take them away itself: when a program takes the folder's registration back, every online-only file
//! goes with it, and nothing promises that the registration goes first. So one that is missing is no proof yet that the user
//! deleted it. It counts as deleted once two whole looks a minute apart missed it, no other went in between, and the folder is
//! still registered. What had its content here does not go in that way, and waits for nothing.
//!
//! This is only in memory: after a start the minute begins anew.

use std::collections::HashSet;

use asya_drive_state::ItemId;

use crate::{
    convert,
    drive::Drive,
    scan::Found,
    there::There,
    worker::{Halt, Worker},
};

/// How long no other may have gone, in seconds.
const PAUSE: i64 = 60;

/// The online-only files that the last whole look missed.
#[derive(Debug, Default)]
pub(crate) struct Missing {
    ids: HashSet<ItemId>,
    /// When the look ended that missed the last of them first.
    since: i64,
    /// The last look was whole, and began long enough after that.
    is_proven: bool,
}

impl Missing {
    /// A whole look from `began` to `ended` missed `ids`. One more than before begins the time again for all of them, and so
    /// does a clock that was put back.
    fn saw(&mut self, ids: HashSet<ItemId>, began: i64, ended: i64) {
        let is_as_before = self.since <= began && ids.is_subset(&self.ids);
        if !is_as_before {
            self.since = ended;
        }
        self.is_proven = is_as_before && began - self.since >= PAUSE;
        self.ids = ids;
    }

    /// As far as anybody can know, the user deleted `id`.
    fn is_deleted(&self, id: &ItemId) -> bool {
        self.is_proven && self.ids.contains(id)
    }
}

impl<D: Drive> Worker<D> {
    fn is_in_the_users_folder(&self) -> bool {
        let system = self.system.as_ref();
        system.is_some_and(|system| system.are_in_the_users_folder())
    }

    /// Notes which online-only files are missing in `found`, a look that began at `began`. After it the system was asked
    /// whether it still shows the folder, and does.
    pub(crate) fn note_missing(&mut self, found: &Found, began: i64) -> Result<(), Halt> {
        if !self.is_in_the_users_folder() {
            return Ok(());
        }
        if !found.is_whole() {
            // It says of nothing that it is gone.
            self.missing.is_proven = false;
            return Ok(());
        }
        let present = found.identities();
        let items = self.database.store().base_items(self.root)?;
        let online = items.iter().filter(|item| item.online.is_some());
        let missing = online
            .filter(|item| !present.contains(&convert::base_item(item).local.identity))
            .map(|item| item.id.clone())
            .collect();
        let ended = self.now();
        self.missing.saw(missing, began, ended);
        Ok(())
    }

    /// When to look again whether the user deleted all of `ids`, which are gone here; `None` when that is known.
    pub(crate) fn may_be_deleted_from<'a>(
        &self,
        there: &There,
        ids: impl IntoIterator<Item = &'a ItemId>,
    ) -> Option<i64> {
        if !self.is_in_the_users_folder() {
            return None;
        }
        let is_open = ids.into_iter().any(|id| {
            let known = there.based(&convert::remote_id(id));
            known.is_some_and(|known| known.online.is_some()) && !self.missing.is_deleted(id)
        });
        // One the last look did not miss yet has its whole time before it.
        let now = self.now();
        let at = self.missing.since.saturating_add(PAUSE);
        is_open.then(|| {
            if at > now {
                at
            } else {
                now.saturating_add(PAUSE)
            }
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn ids(numbers: &[u8]) -> HashSet<ItemId> {
        let ids = numbers.iter().map(|number| format!("item{number}"));
        ids.map(|id| ItemId::new(&id).unwrap()).collect()
    }

    fn is_deleted(missing: &Missing, number: u8) -> bool {
        ids(&[number]).iter().all(|id| missing.is_deleted(id))
    }

    #[test]
    fn a_file_is_deleted_once_a_minute_has_gone_by_without_another() {
        let mut missing = Missing::default();
        missing.saw(ids(&[1]), 100, 110);
        assert!(!is_deleted(&missing, 1));
        missing.saw(ids(&[1]), 169, 180);
        assert!(!is_deleted(&missing, 1), "it began too early");
        missing.saw(ids(&[1]), 170, 180);
        assert!(is_deleted(&missing, 1));
        // Another goes: that holds for both.
        missing.saw(ids(&[1, 2]), 190, 190);
        assert!(!is_deleted(&missing, 1) && !is_deleted(&missing, 2));
        missing.saw(ids(&[1, 2]), 250, 250);
        assert!(is_deleted(&missing, 1) && is_deleted(&missing, 2));
        // One that is back changes nothing for the other, and has all its time again when it goes once more.
        missing.saw(ids(&[1]), 251, 251);
        assert!(is_deleted(&missing, 1) && !is_deleted(&missing, 2));
        missing.saw(ids(&[1, 2]), 252, 252);
        assert!(!is_deleted(&missing, 1) && !is_deleted(&missing, 2));
        // The clock is put back.
        missing.saw(ids(&[1, 2]), 100, 100);
        assert!(!is_deleted(&missing, 2));
        missing.saw(ids(&[1, 2]), 160, 160);
        assert!(is_deleted(&missing, 2));
    }

    proptest! {
        /// Whatever goes and comes, a file only counts as deleted when every look of the last minute missed it, and none of them
        /// missed another for the first time.
        #[test]
        fn nothing_is_deleted_while_others_go(
            looks in prop::collection::vec((1_i64..50, prop::collection::hash_set(0_u8..4, 0..4)), 1..40),
        ) {
            let mut missing = Missing::default();
            let mut now = 1000;
            let mut before: Vec<(i64, HashSet<u8>)> = Vec::new();
            for (pause, gone) in looks {
                now += pause;
                let numbers: Vec<u8> = gone.iter().copied().collect();
                missing.saw(ids(&numbers), now, now);
                before.push((now, gone));
                for number in 0..4 {
                    // Back to the last look that missed something new.
                    let new = (1..before.len())
                        .rev()
                        .find(|at| !before[*at].1.is_subset(&before[*at - 1].1))
                        .unwrap_or(0);
                    let is_long_ago = now - before[new].0 >= PAUSE;
                    let is_gone = before[new..].iter().all(|(_, gone)| gone.contains(&number));
                    if is_deleted(&missing, number) {
                        prop_assert!(is_long_ago && is_gone);
                    } else {
                        prop_assert!(!(is_long_ago && is_gone));
                    }
                }
            }
        }
    }
}
