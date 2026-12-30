//! The requests of later starts, handed to the window once it can take them.

use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use tokio::sync::oneshot;

use super::{Answer, Closing};
use crate::launch::LaunchIds;

/// The least time between two requests without a launch id that the window acts on: a burst of
/// starts from a terminal shows the window once (DESIGN §4.1).
pub const TOKENLESS_SPACING: Duration = Duration::from_secs(1);

/// How many times in a row the window shows itself for other starts, whatever launch ids they
/// carry: any program can make up an id, so an id is no proof that the user asked.
pub const SHOW_BURST: u32 = 3;

/// After [`SHOW_BURST`] showings, the least time between two: a request that comes earlier waits
/// for its turn, merged with those that come meanwhile (the newest launch ids win).
pub const SHOW_SPACING: Duration = Duration::from_millis(500);

/// Hands the launch ids of later starts to the window, once it can take them.
///
/// `Activate` may arrive before the window exists (the name is claimed before Qt starts) or
/// once it is closing. Until [`Deliveries::open`] the requests wait, merged into one, and are
/// answered at once: the window is starting and shows itself. After [`Deliveries::close`] they
/// are refused with [`Closing`]. While the window is open, at most one showing is queued on the
/// Qt thread: requests that arrive meanwhile are merged into it (the newest launch ids win), the
/// queued call takes the result ([`Deliveries::take`]), and only then are they answered. A
/// request queued but not taken when the window closes is refused, so no start exits trusting a
/// window that never showed itself for it.
///
/// Any program on the session bus can ask, with any printable text as its launch ids, so every
/// showing counts against one limit: [`SHOW_BURST`] in a row, then one per [`SHOW_SPACING`]. A
/// request beyond it stays queued until its turn ([`Next::Wait`]) and gathers those that come
/// meanwhile. Requests without a launch id that the window system knows
/// ([`WindowSystem::usable`]) are also acted on at most once per [`TOKENLESS_SPACING`]. Queueing runs with the lock held, so `close` returns only
/// once none is under way: the application can then be destroyed safely.
#[derive(Debug)]
pub struct Deliveries {
    state: Mutex<Delivery>,
}

/// The window system the window is on, which says which launch ids mean anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowSystem {
    /// Knows activation tokens.
    Wayland,
    /// Knows startup-notification ids.
    X11,
    /// Neither (offscreen, in the tests); both are kept.
    Other,
}

impl WindowSystem {
    /// `ids` without what this window system does nothing with, so that a request with only an
    /// activation token on X11 counts as one without a launch id, and so does one with only a
    /// startup id on Wayland.
    #[must_use]
    pub fn usable(self, ids: LaunchIds) -> LaunchIds {
        match self {
            Self::Wayland => LaunchIds {
                startup_id: None,
                ..ids
            },
            Self::X11 => LaunchIds {
                activation_token: None,
                ..ids
            },
            Self::Other => ids,
        }
    }
}

/// What the Qt thread does next for the starts that asked ([`Deliveries::take`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    /// Shows the window with these launch ids, merged from every request it answers.
    Show(LaunchIds),
    /// Asks again after this long: the window was shown too often just now.
    Wait(Duration),
    /// Nothing: no request is queued, or the window is closing.
    Nothing,
}

/// Limits how often the window shows itself: [`SHOW_BURST`] at once, one more for every
/// [`SHOW_SPACING`] that passes.
#[derive(Debug, Default)]
struct Showings {
    /// When the whole burst is available again; `None` or past when it is.
    whole_at: Option<Instant>,
}

impl Showings {
    /// Counts a showing at `now`.
    ///
    /// # Errors
    ///
    /// How long to wait, when it is too early for one; nothing is counted then.
    fn show(&mut self, now: Instant) -> Result<(), Duration> {
        let whole_at = self.whole_at.map_or(now, |at| at.max(now));
        let wait = whole_at
            .saturating_duration_since(now)
            .saturating_sub(SHOW_SPACING * (SHOW_BURST - 1));
        if !wait.is_zero() {
            return Err(wait);
        }
        self.whole_at = Some(whole_at + SHOW_SPACING);
        Ok(())
    }
}

#[derive(Debug)]
enum Delivery {
    /// No window yet; the requests so far, merged.
    Waiting(Option<LaunchIds>),
    /// The window takes requests.
    Open {
        /// Which launch ids mean anything.
        system: WindowSystem,
        /// The request a queued showing will take; `None` when none is queued.
        pending: Option<LaunchIds>,
        /// The starts whose requests the queued showing answers when it takes them.
        answers: Vec<oneshot::Sender<()>>,
        /// When a request without launch ids was last acted on.
        last_tokenless: Option<Instant>,
        /// The limit on every showing.
        showings: Showings,
    },
    /// The window is closing or gone.
    Closed,
}

impl Default for Deliveries {
    fn default() -> Self {
        Self::new()
    }
}

/// `newer` with what it lacks taken from `older`.
fn merge(older: Option<LaunchIds>, newer: LaunchIds) -> LaunchIds {
    let Some(older) = older else {
        return newer;
    };
    LaunchIds {
        activation_token: newer.activation_token.or(older.activation_token),
        startup_id: newer.startup_id.or(older.startup_id),
    }
}

impl Deliveries {
    /// No window yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            state: Mutex::new(Delivery::Waiting(None)),
        }
    }

    fn state(&self) -> MutexGuard<'_, Delivery> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A request from another start at `now`. Kept (merged) until the window takes requests,
    /// and answered at once; while it does, merged into the queued showing, or queued with
    /// `post` when none is, and answered when the showing takes it.
    ///
    /// # Errors
    ///
    /// [`Closing`] once the window is closing.
    pub fn deliver(
        &self,
        ids: LaunchIds,
        now: Instant,
        post: impl FnOnce(),
    ) -> Result<Answer, Closing> {
        let mut state = self.state();
        match &mut *state {
            Delivery::Waiting(waiting) => {
                *waiting = Some(merge(waiting.take(), ids));
                Ok(Answer::now())
            }
            Delivery::Open {
                system,
                pending,
                answers,
                last_tokenless,
                showings: _,
            } => {
                let ids = system.usable(ids);
                let tokenless = ids.activation_token.is_none() && ids.startup_id.is_none();
                if tokenless
                    && last_tokenless
                        .is_some_and(|last| now.saturating_duration_since(last) < TOKENLESS_SPACING)
                {
                    // The window was asked a moment ago; this asks for nothing more, and is
                    // answered with the showing that is queued, if one is.
                    if pending.is_none() {
                        return Ok(Answer::now());
                    }
                } else {
                    if tokenless {
                        *last_tokenless = Some(now);
                    }
                    if pending.is_some() {
                        *pending = Some(merge(pending.take(), ids));
                    } else {
                        *pending = Some(ids);
                        post();
                    }
                }
                let (answer, taken) = oneshot::channel();
                answers.push(answer);
                Ok(Answer(Some(taken)))
            }
            Delivery::Closed => Err(Closing),
        }
    }

    /// The window can show itself, on `system`: a request that waited for it is queued with
    /// `post`.
    pub fn open(&self, system: WindowSystem, post: impl FnOnce()) {
        let mut state = self.state();
        if let Delivery::Waiting(waiting) = &mut *state {
            let pending = waiting.take().map(|ids| system.usable(ids));
            let queue = pending.is_some();
            *state = Delivery::Open {
                system,
                pending,
                answers: Vec::new(),
                last_tokenless: None,
                showings: Showings::default(),
            };
            if queue {
                post();
            }
        }
    }

    /// For the queued showing, on the Qt thread at `now`: the merged request it shows the window
    /// with. The starts it came from are answered now: nothing can come between this and the
    /// showing on that thread. When it is too early for another showing ([`Next::Wait`]) the
    /// request stays queued, and the caller takes it after that time.
    pub fn take(&self, now: Instant) -> Next {
        match &mut *self.state() {
            Delivery::Open {
                pending,
                answers,
                showings,
                ..
            } => {
                let Some(ids) = pending.take() else {
                    return Next::Nothing;
                };
                if let Err(wait) = showings.show(now) {
                    *pending = Some(ids);
                    return Next::Wait(wait);
                }
                for answer in answers.drain(..) {
                    // A start that gave up waiting has nobody to tell.
                    let _ = answer.send(());
                }
                Next::Show(ids)
            }
            Delivery::Waiting(_) | Delivery::Closed => Next::Nothing,
        }
    }

    /// The window is closing: later requests are refused, and so is one queued but not yet
    /// taken. Returns once no request is being queued.
    pub fn close(&self) {
        // Dropping the queued requests' answers refuses them.
        *self.state() = Delivery::Closed;
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use proptest::prelude::*;

    use super::*;

    pub(in super::super) fn token(token: &str) -> LaunchIds {
        LaunchIds {
            activation_token: Some(token.to_owned()),
            startup_id: None,
        }
    }

    fn startup(id: &str) -> LaunchIds {
        LaunchIds {
            activation_token: None,
            startup_id: Some(id.to_owned()),
        }
    }

    fn counter() -> (Arc<AtomicUsize>, impl Fn() -> Box<dyn FnOnce()>) {
        let posts = Arc::new(AtomicUsize::new(0));
        let make = {
            let posts = Arc::clone(&posts);
            move || -> Box<dyn FnOnce()> {
                let posts = Arc::clone(&posts);
                Box::new(move || {
                    posts.fetch_add(1, Ordering::SeqCst);
                })
            }
        };
        (posts, make)
    }

    #[test]
    fn requests_wait_for_the_window_merged_and_are_refused_once_it_closes() {
        let deliveries = Deliveries::new();
        let (posts, post) = counter();
        let now = Instant::now();
        // Before the window: kept, merged, nothing queued.
        let _answer = deliveries.deliver(token("first"), now, post()).unwrap();
        let _answer = deliveries.deliver(startup("x11"), now, post()).unwrap();
        let _answer = deliveries.deliver(token("second"), now, post()).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 0);
        assert_eq!(deliveries.take(now), Next::Nothing);
        deliveries.open(WindowSystem::Other, post());
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        assert_eq!(
            deliveries.take(now),
            Next::Show(LaunchIds {
                activation_token: Some("second".to_owned()),
                startup_id: Some("x11".to_owned()),
            })
        );
        assert_eq!(deliveries.take(now), Next::Nothing);
        // Opening again changes nothing.
        deliveries.open(WindowSystem::Other, post());
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        deliveries.close();
        assert!(matches!(
            deliveries.deliver(token("late"), now, post()),
            Err(Closing)
        ));
        deliveries.open(WindowSystem::Other, post());
        assert!(matches!(
            deliveries.deliver(token("later"), now, post()),
            Err(Closing)
        ));
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        assert_eq!(deliveries.take(now), Next::Nothing);
    }

    #[test]
    fn opening_with_nothing_waiting_queues_nothing() {
        let deliveries = Deliveries::default();
        deliveries.open(WindowSystem::Other, || panic!("nothing waited"));
        assert_eq!(deliveries.take(Instant::now()), Next::Nothing);
        deliveries.close();
    }

    #[test]
    fn at_most_one_showing_is_queued_and_the_newest_ids_win() {
        let deliveries = Deliveries::new();
        let (posts, post) = counter();
        deliveries.open(WindowSystem::Other, post());
        let now = Instant::now();
        for index in 0..100 {
            let _answer = deliveries
                .deliver(token(&format!("t{index}")), now, post())
                .unwrap();
        }
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        assert_eq!(deliveries.take(now), Next::Show(token("t99")));
        // Taken: the next request queues again.
        let _answer = deliveries.deliver(token("next"), now, post()).unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn requests_without_ids_are_acted_on_once_a_second() {
        let deliveries = Deliveries::new();
        let (posts, post) = counter();
        deliveries.open(WindowSystem::Other, post());
        let start = Instant::now();
        let now = start;
        let _answer = deliveries
            .deliver(LaunchIds::default(), start, post())
            .unwrap();
        assert_eq!(deliveries.take(now), Next::Show(LaunchIds::default()));
        for offset in [10, 500, 999] {
            let _answer = deliveries
                .deliver(
                    LaunchIds::default(),
                    start + Duration::from_millis(offset),
                    post(),
                )
                .unwrap();
        }
        assert_eq!(posts.load(Ordering::SeqCst), 1);
        assert_eq!(deliveries.take(now), Next::Nothing);
        // A request with a launch id is not held back so.
        let _answer = deliveries
            .deliver(token("t"), start + Duration::from_millis(5), post())
            .unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 2);
        assert_eq!(deliveries.take(now), Next::Show(token("t")));
        let _answer = deliveries
            .deliver(LaunchIds::default(), start + TOKENLESS_SPACING, post())
            .unwrap();
        assert_eq!(posts.load(Ordering::SeqCst), 3);
    }

    /// A program that floods the window with made-up ids shows it a few times, then at the
    /// limit's pace, each time with the newest ids; no request is lost and none is answered
    /// before its showing.
    #[tokio::test]
    async fn made_up_ids_do_not_get_past_the_limit_on_showings() {
        let deliveries = Deliveries::new();
        let (posts, post) = counter();
        deliveries.open(WindowSystem::Wayland, post());
        let start = Instant::now();
        let mut shown = Vec::new();
        let mut waiting_until = start;
        let mut answers = Vec::new();
        // One request a millisecond for ten seconds; the Qt thread takes what is queued at once,
        // or when it was told to come back.
        for millisecond in 0..10_000_u32 {
            let now = start + Duration::from_millis(millisecond.into());
            answers.push(
                deliveries
                    .deliver(token(&format!("junk{millisecond}")), now, post())
                    .unwrap(),
            );
            if now < waiting_until {
                continue;
            }
            match deliveries.take(now) {
                Next::Show(ids) => {
                    assert_eq!(ids, token(&format!("junk{millisecond}")), "not the newest");
                    shown.push(now);
                }
                Next::Wait(wait) => waiting_until = now + wait,
                Next::Nothing => panic!("a request was lost"),
            }
        }
        let burst = usize::try_from(SHOW_BURST).unwrap();
        assert_eq!(
            shown[burst - 1].duration_since(start),
            Duration::from_millis(u64::from(SHOW_BURST) - 1)
        );
        // The burst, then one per spacing.
        let after_burst = Duration::from_secs(10).as_millis() / SHOW_SPACING.as_millis();
        let shown_after_burst = u128::try_from(shown.len() - burst).unwrap();
        assert!(
            (after_burst - 1..=after_burst).contains(&shown_after_burst),
            "{} showings",
            shown.len()
        );
        for pair in shown[burst..].windows(2) {
            assert!(pair[1] - pair[0] >= SHOW_SPACING, "{pair:?}");
        }
        // Queued once per showing, plus the one still waiting for its turn.
        assert!(posts.load(Ordering::SeqCst) <= shown.len() + 1);
        // The last request waits for its turn, then is shown and answered.
        let last = answers.pop().unwrap();
        let end = start + Duration::from_secs(20);
        assert_eq!(deliveries.take(end), Next::Show(token("junk9999")));
        assert_eq!(last.wait().await, Ok(()));
    }

    /// A request that waits for its turn is refused, not left hanging, when the window closes.
    #[tokio::test]
    async fn a_request_waiting_for_its_turn_is_refused_when_the_window_closes() {
        let deliveries = Deliveries::new();
        deliveries.open(WindowSystem::Other, || {});
        let now = Instant::now();
        for _ in 0..SHOW_BURST {
            let _answer = deliveries.deliver(token("t"), now, || {}).unwrap();
            assert_eq!(deliveries.take(now), Next::Show(token("t")));
        }
        let waits = deliveries.deliver(token("late"), now, || {}).unwrap();
        assert_eq!(deliveries.take(now), Next::Wait(SHOW_SPACING));
        deliveries.close();
        assert_eq!(deliveries.take(now + SHOW_SPACING), Next::Nothing);
        assert_eq!(waits.wait().await, Err(Closing));
    }

    /// An id the window system does nothing with is no launch id: such requests count as having
    /// none, and are acted on once a second.
    #[test]
    fn an_id_of_the_other_window_system_is_no_launch_id() {
        for (system, useless, useful) in [
            (WindowSystem::X11, token("t"), startup("s")),
            (WindowSystem::Wayland, startup("s"), token("t")),
        ] {
            let deliveries = Deliveries::new();
            let (posts, post) = counter();
            deliveries.open(system, post());
            let now = Instant::now();
            for _ in 0..5 {
                let _answer = deliveries.deliver(useless.clone(), now, post()).unwrap();
                deliveries.take(now);
            }
            assert_eq!(posts.load(Ordering::SeqCst), 1, "{system:?}");
            let _answer = deliveries.deliver(useful.clone(), now, post()).unwrap();
            assert_eq!(posts.load(Ordering::SeqCst), 2, "{system:?}");
            assert_eq!(deliveries.take(now), Next::Show(useful), "{system:?}");
        }
        // One that came before the window: shown all the same, without the useless id.
        let deliveries = Deliveries::new();
        let _answer = deliveries
            .deliver(token("t"), Instant::now(), || {})
            .unwrap();
        deliveries.open(WindowSystem::X11, || {});
        assert_eq!(
            deliveries.take(Instant::now()),
            Next::Show(LaunchIds::default())
        );
    }

    /// The answer to a start: at once before the window exists; once the showing has taken the
    /// request while it is open; refused when the window closes first.
    #[tokio::test]
    async fn a_start_is_answered_only_once_the_window_has_taken_its_request() {
        let deliveries = Deliveries::new();
        let now = Instant::now();
        let early = deliveries.deliver(token("early"), now, || {}).unwrap();
        assert_eq!(early.wait().await, Ok(()));
        deliveries.open(WindowSystem::Other, || {});
        assert_eq!(deliveries.take(now), Next::Show(token("early")));

        let first = deliveries.deliver(token("a"), now, || {}).unwrap();
        let second = deliveries.deliver(token("b"), now, || {}).unwrap();
        let mut first = tokio::spawn(first.wait());
        tokio::task::yield_now().await;
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut first)
                .await
                .is_err(),
            "answered before the window took the request"
        );
        assert_eq!(deliveries.take(now), Next::Show(token("b")));
        assert_eq!(first.await.unwrap(), Ok(()));
        assert_eq!(second.wait().await, Ok(()));

        // A request without ids, a moment after another: answered with the queued showing.
        let tokenless = deliveries
            .deliver(LaunchIds::default(), now, || {})
            .unwrap();
        let queued = deliveries.deliver(token("c"), now, || {}).unwrap();
        let again = deliveries
            .deliver(LaunchIds::default(), now, || {})
            .unwrap();
        assert_eq!(deliveries.take(now), Next::Show(token("c")));
        for answer in [tokenless, queued, again] {
            assert_eq!(answer.wait().await, Ok(()));
        }
        // With nothing queued, it asks for nothing and is answered at once.
        let alone = deliveries
            .deliver(LaunchIds::default(), now, || panic!("nothing to queue"))
            .unwrap();
        assert_eq!(alone.wait().await, Ok(()));

        // Queued but not taken when the window closes: refused.
        let late = deliveries.deliver(token("d"), now, || {}).unwrap();
        deliveries.close();
        assert_eq!(late.wait().await, Err(Closing));
        assert_eq!(deliveries.take(now), Next::Nothing);
    }

    /// `close` waits for a request being queued on another thread.
    #[test]
    fn close_waits_for_a_request_being_queued() {
        let deliveries = Arc::new(Deliveries::new());
        deliveries.open(WindowSystem::Other, || {});
        let (started, wait) = std::sync::mpsc::channel();
        let finished = Arc::new(AtomicBool::new(false));
        let thread = {
            let deliveries = Arc::clone(&deliveries);
            let finished = Arc::clone(&finished);
            std::thread::spawn(move || {
                let _answer = deliveries
                    .deliver(token("x"), Instant::now(), || {
                        started.send(()).unwrap();
                        std::thread::sleep(Duration::from_millis(200));
                        finished.store(true, Ordering::SeqCst);
                    })
                    .unwrap();
            })
        };
        wait.recv().unwrap();
        deliveries.close();
        assert!(finished.load(Ordering::SeqCst));
        thread.join().unwrap();
    }

    /// A start's answer, whether a take and a close came after its request, and what it heard
    /// once it did.
    type Heard = (Answer, bool, bool, Option<Result<(), Closing>>);

    /// What a start has heard so far.
    fn heard(answer: &mut Answer) -> Option<Result<(), Closing>> {
        match &mut answer.0 {
            None => Some(Ok(())),
            Some(taken) => match taken.try_recv() {
                Ok(()) => Some(Ok(())),
                Err(oneshot::error::TryRecvError::Empty) => None,
                Err(oneshot::error::TryRecvError::Closed) => Some(Err(Closing)),
            },
        }
    }

    proptest! {
        /// Whatever arrives in whatever order, at most one showing is queued at a time, a queued
        /// one always has a request to take, and nothing is queued once the window closes. A
        /// start is told its request was taken only when the window took it (or at once, before
        /// the window exists or with nothing to ask), refused only when the window closed, and
        /// once the window has closed no start is left waiting.
        #[test]
        fn deliveries_never_queue_twice(
            steps in proptest::collection::vec(0_u8..6, 0..60),
        ) {
            let deliveries = Deliveries::new();
            let queued = Arc::new(AtomicUsize::new(0));
            let mut closed = false;
            let mut now = Instant::now();
            // Each start's answer, whether a take or a close came after its request, and what
            // it heard once it did.
            let mut answers: Vec<Heard> = Vec::new();
            for step in steps {
                now += Duration::from_millis(300);
                let post = {
                    let queued = Arc::clone(&queued);
                    move || { queued.fetch_add(1, Ordering::SeqCst); }
                };
                let delivered = match step {
                    0 => Some(deliveries.deliver(token("t"), now, post)),
                    1 => Some(deliveries.deliver(LaunchIds::default(), now, post)),
                    2 => { deliveries.open(WindowSystem::Other, post); None }
                    3 => {
                        // `Wait` leaves the request queued and its starts waiting.
                        if matches!(deliveries.take(now), Next::Show(_)) {
                            prop_assert_eq!(queued.fetch_sub(1, Ordering::SeqCst), 1);
                            for (_, taken, _, _) in &mut answers {
                                *taken = true;
                            }
                        }
                        None
                    }
                    4 => Some(deliveries.deliver(startup("s"), now, post)),
                    _ => {
                        deliveries.close();
                        closed = true;
                        for (_, _, after_close, _) in &mut answers {
                            *after_close = true;
                        }
                        None
                    }
                };
                if let Some(Ok(answer)) = delivered {
                    answers.push((answer, false, false, None));
                }
                prop_assert!(queued.load(Ordering::SeqCst) <= 1);
                for (answer, taken, after_close, result) in &mut answers {
                    if result.is_none() {
                        *result = heard(answer);
                        match result {
                            Some(Ok(())) if answer.0.is_some() => prop_assert!(*taken),
                            Some(Err(Closing)) => prop_assert!(*after_close),
                            None => prop_assert!(!*after_close),
                            Some(Ok(())) => {}
                        }
                    }
                }
                if closed {
                    let refused = matches!(deliveries.deliver(token("t"), now, || ()), Err(Closing));
                    prop_assert!(refused);
                }
            }
        }
    }
}
