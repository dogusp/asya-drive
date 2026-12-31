//! How long something waits for news of the drive before the user is told that they do not come.

/// How many cycles with news it takes at least: one page may have been on its way already.
const CYCLES: u32 = 5;
/// How long it takes at least, in seconds. A drive works out the hash of a new file after it took it in, a
/// work account's often only after minutes, and cycles with news can follow each other within a second. Ten
/// minutes are more than that takes as a rule, and short enough for somebody who waits to be told why.
const AT_LEAST: i64 = 10 * 60;
/// How much of the time between two cycles with news counts, in seconds. More of it was not spent waiting for
/// the drive: it could not be reached, or the computer slept.
const LONGEST_GAP: i64 = 2 * NEWS_EVERY;
/// How often the change feed is asked for meanwhile, in seconds.
pub(crate) const NEWS_EVERY: i64 = 60;
/// How soon it is asked for the second time when the drive said that something changed, in seconds. The time between
/// doubles from here up to [`NEWS_EVERY`].
pub(crate) const NEWS_SOON: i64 = 2;

/// A wait for news of the drive. Only cycles that had some count, and the time between them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Wait {
    /// How many cycles; none before it began.
    cycles: u32,
    /// How many seconds.
    waited: i64,
    /// When the last of them was.
    at: i64,
}

impl Wait {
    /// It begins with this cycle.
    pub(crate) fn begun(now: i64) -> Self {
        Self {
            cycles: 1,
            waited: 0,
            at: now,
        }
    }

    pub(crate) fn has_begun(self) -> bool {
        self.cycles > 0
    }

    /// One more cycle that had news.
    pub(crate) fn count(&mut self, now: i64) {
        // A clock that was put back adds nothing.
        let gap = now.saturating_sub(self.at).clamp(0, LONGEST_GAP);
        self.waited = self.waited.saturating_add(gap);
        self.cycles = self.cycles.saturating_add(1);
        self.at = now;
    }

    /// Whether the news would have come by now.
    pub(crate) fn is_over(self) -> bool {
        self.cycles > CYCLES && self.waited >= AT_LEAST
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a wait is over after cycles with news at `times`.
    fn is_over(times: impl IntoIterator<Item = i64>) -> bool {
        let mut wait = Wait::begun(1_000);
        for time in times {
            wait.count(1_000 + time);
        }
        wait.is_over()
    }

    #[test]
    fn it_takes_the_cycles_and_the_time() {
        assert!(!is_over([]));
        // Many cycles in a short time.
        assert!(!is_over(1..AT_LEAST));
        assert!(is_over(1..=AT_LEAST));
        // A long time in few cycles.
        let apart = |cycles: i64| (1..=cycles).map(|at| at * LONGEST_GAP);
        assert!(!is_over(apart(4)));
        assert!(is_over(apart(5)));
    }

    #[test]
    fn time_without_the_drive_does_not_count() {
        // Five cycles in one minute, then a night, and one more.
        assert!(!is_over([10, 20, 30, 40, 50, 30_000]));
        // A clock that was put back neither ends it nor makes it longer than before.
        assert!(!is_over([10, -50_000, -49_990, -49_980, -49_970, -49_960]));
        assert!(is_over((0..=AT_LEAST).map(|at| at - 50_000)));
    }

    #[test]
    fn one_that_has_not_begun_is_not_over() {
        let wait = Wait::default();
        assert!(!wait.has_begun() && !wait.is_over());
        assert!(Wait::begun(5).has_begun());
    }
}
