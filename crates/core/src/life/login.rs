//! Starting at login (DESIGN §9.2): asking the desktop, keeping what it said, and telling an answer that
//! comes late.
//!
//! The Background portal says whether Asya Drive starts at login only in its answer to a request, which
//! may be a question to the user that stays open for minutes. So the request is written down before it is
//! made: a daemon that ends meanwhile finds "asked, not answered" at its next start and does not call it
//! off or on ([`KeptLogin::asked`]). Neither does one whose settings could not be read
//! ([`KeptLogin::lost`]). systemd can be asked at any time, which settles both.

use std::{sync::Arc, time::Duration};

use asya_drive_desktop::autostart::{Autostart, AutostartError, StartAtLogin as Told};
use asya_drive_ipc::{
    Event,
    types::{LoginAnswer, StartAtLogin},
};
use asya_drive_log::chain;
use tokio::{sync::oneshot, time::timeout};
use tracing::{debug, info};

use super::{Inner, settings::KeptLogin};
use crate::shared::{Live, Shared};

/// How long a caller waits for the desktop before it is told that it is being asked, and how long the
/// settings wait for systemd.
const PATIENCE: Duration = Duration::from_secs(2);

/// Starting at login in this run.
#[derive(Default)]
pub(super) struct Login {
    /// `None` without a session.
    autostart: Option<Autostart>,
    /// What stands in the way, or is open.
    answer: Option<LoginAnswer>,
    details: Option<String>,
    /// Counts the requests: only the answer to the last one holds.
    request: u64,
    /// Whose turn it is to change systemd's unit: two changes at once could end in the order in which
    /// they came to systemd, not in the one the user made them.
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl Login {
    pub(super) fn use_desktop(&mut self, autostart: Autostart) {
        self.autostart = Some(autostart);
    }

    /// What the settings say, with `kept`.
    pub(super) fn shown(&self, kept: &KeptLogin) -> StartAtLogin {
        if self.autostart.is_none() {
            return StartAtLogin {
                on: Some(false),
                answer: Some(LoginAnswer::NoSystemd),
                details: None,
            };
        }
        let (on, answer) = match (kept.asked, self.answer) {
            // Where it was, until it is known.
            (Some(_), Some(LoginAnswer::Asking)) => (kept.on, self.answer),
            (Some(_), answer) => (None, answer.or(Some(LoginAnswer::Unanswered))),
            // After settings that could not be read: until the desktop says something.
            (None, answer) if kept.lost => (kept.on, answer),
            (None, answer) => (Some(kept.on.unwrap_or(false)), answer),
        };
        StartAtLogin {
            on,
            answer,
            details: self.details.clone(),
        }
    }
}

/// What an error says of starting at login, and its name on the interface.
fn verdict(error: &AutostartError) -> (Option<bool>, LoginAnswer) {
    match error {
        AutostartError::Denied => (Some(false), LoginAnswer::Denied),
        AutostartError::NotTurnedOff => (Some(true), LoginAnswer::NotTurnedOff),
        AutostartError::Unanswered => (None, LoginAnswer::Unanswered),
        AutostartError::NotInstalled => (Some(false), LoginAnswer::NotInstalled),
        AutostartError::Masked => (Some(false), LoginAnswer::Masked),
        AutostartError::OnForEveryone => (Some(true), LoginAnswer::OnForEveryone),
        AutostartError::NoEffect => (None, LoginAnswer::NoEffect),
        AutostartError::Systemd(_) => (Some(false), LoginAnswer::NoSystemd),
        _ => (None, LoginAnswer::Failed),
    }
}

/// Whether `answer` is about how things are, not about a change that was asked for.
fn is_a_state(answer: LoginAnswer) -> bool {
    matches!(
        answer,
        LoginAnswer::NotInstalled
            | LoginAnswer::Masked
            | LoginAnswer::OnForEveryone
            | LoginAnswer::NoSystemd
    )
}

impl Inner {
    fn login_error(&mut self, error: &AutostartError) {
        let (on, answer) = verdict(error);
        if on.is_some() {
            self.kept.login.on = on;
            self.kept.login.lost = false;
        }
        if answer != LoginAnswer::Unanswered {
            self.kept.login.asked = None;
        }
        self.login.answer = Some(answer);
        self.login.details = Some(chain(error));
    }

    /// The desktop answered request `number`, which was to turn it `on`.
    fn login_answered(&mut self, number: u64, on: bool, result: &Result<(), AutostartError>) {
        // A later request is open, or answered: its answer is the one that counts.
        if self.login.request != number {
            return;
        }
        match result {
            Ok(()) => {
                self.kept.login.on = Some(on);
                self.kept.login.lost = false;
                self.kept.login.asked = None;
                self.login.answer = None;
                self.login.details = None;
            }
            Err(error) => self.login_error(error),
        }
    }

    /// The desktop says how it is, by itself or because systemd was asked.
    fn login_is(&mut self, on: bool) {
        // The answer to the request that is open says more.
        if self.login.answer == Some(LoginAnswer::Asking) {
            return;
        }
        let asked = self.kept.login.asked.take();
        let before = self.kept.login.on.replace(on);
        self.kept.login.lost = false;
        let late = match asked {
            // The user answered after the wait was over, and not as it was asked.
            Some(true) if !on => Some(LoginAnswer::Denied),
            Some(false) if on => Some(LoginAnswer::NotTurnedOff),
            _ => None,
        };
        if asked.is_some() || before != Some(on) || self.login.answer.is_some_and(is_a_state) {
            self.login.answer = late;
            self.login.details = None;
        }
    }
}

/// Whether what is kept or shown changes with `change`, which is then told and written.
async fn note(shared: &Shared, change: impl FnOnce(&mut Inner)) {
    let (kept, shown) = shared.life.with(|inner| {
        let seen = |inner: &Inner| {
            let kept = inner.kept.login.clone();
            let shown = inner.login.shown(&kept);
            (kept, shown)
        };
        let before = seen(inner);
        change(inner);
        let after = seen(inner);
        (before.0 != after.0, before.1 != after.1)
    });
    if kept {
        shared.life.save_or_log().await;
    }
    if shown {
        shared.emit(Event::SettingsChanged);
    }
}

/// Turns starting at login on or off, and says what is known of it at most [`PATIENCE`] later. The rest
/// comes as a change of the settings.
pub(super) async fn ask(shared: &Arc<Shared>, on: bool) -> StartAtLogin {
    request(shared, on, |_| true).await;
    let life = &shared.life;
    life.with(|inner| inner.login.shown(&inner.kept.login))
}

/// Asks the desktop, when `is_wanted` agrees to it: in the same moment in which the request gets its place
/// among the others. Returns whether it was asked; waits at most [`PATIENCE`] for the answer.
async fn request(shared: &Arc<Shared>, on: bool, is_wanted: impl FnOnce(&Inner) -> bool) -> bool {
    let life = &shared.life;
    let begun = life.with(|inner| {
        let autostart = inner.login.autostart.clone()?;
        if !is_wanted(inner) {
            return None;
        }
        inner.login.request += 1;
        inner.login.answer = Some(LoginAnswer::Asking);
        inner.login.details = None;
        inner.kept.login.asked = Some(on);
        // Whoever says on or off has decided it: nothing turns it on by itself any more.
        inner.kept.login.offered = true;
        Some((
            autostart,
            inner.login.request,
            Arc::clone(&inner.login.turn),
        ))
    });
    let Some((autostart, number, turn)) = begun else {
        return false;
    };
    // Before the desktop is asked: should the daemon end, the next one knows that nobody knows.
    life.save_or_log().await;
    let (done, answered) = oneshot::channel();
    let asking = Arc::clone(shared);
    shared.spawn(async move {
        let change = async {
            // A question to the user can be open for minutes, and a new wish does not wait for it.
            let _turn = if autostart.may_ask_the_user() {
                None
            } else {
                Some(turn.lock_owned().await)
            };
            let is_last = asking.life.with(|inner| inner.login.request == number);
            if is_last {
                Some(autostart.set(on).await)
            } else {
                None
            }
        };
        let result = tokio::select! {
            result = change => result,
            () = asking.stop.cancelled() => return,
        };
        let Some(result) = result else {
            debug!(
                on,
                "starting at login was asked for once more; only the last wish counts"
            );
            let _ = done.send(());
            return;
        };
        if let Err(error) = &result {
            info!(error = %chain(error), on, "starting at login was not changed as asked");
        }
        note(&asking, |inner| inner.login_answered(number, on, &result)).await;
        let _ = done.send(());
    });
    // An answer in time, or not: what is shown says which.
    let _ = timeout(PATIENCE, answered).await;
    true
}

/// Asks systemd how it is now: the user may have changed it with its own tools. The portal tells nothing.
pub(super) async fn refresh(shared: &Shared) {
    let now = shared.life.with(|inner| {
        // The answer to the request that is open says more.
        let is_open = inner.login.answer == Some(LoginAnswer::Asking);
        let autostart = inner.login.autostart.clone().filter(|_| !is_open)?;
        Some((autostart, inner.login.request))
    });
    let Some((autostart, number)) = now else {
        return;
    };
    // What was read before a request says nothing of how it is after it.
    let is_news = |inner: &Inner| inner.login.request == number;
    match timeout(PATIENCE, autostart.state()).await {
        Ok(Ok(Told::Untold)) => {}
        Ok(Ok(told)) => {
            note(shared, |inner| {
                if is_news(inner) {
                    inner.login_is(told == Told::On);
                }
            })
            .await;
        }
        Ok(Err(error)) => {
            note(shared, |inner| {
                if is_news(inner) {
                    inner.login_error(&error);
                }
            })
            .await;
        }
        Err(_) => debug!("the desktop does not say in time whether Asya Drive starts at login"),
    }
}

/// Listens for answers that come late, and turns starting at login on with the first account that syncs.
pub(super) async fn run(shared: Arc<Shared>, autostart: Autostart) {
    let mut granted = autostart.granted();
    let mut changes = shared.life.changes.subscribe();
    refresh(&shared).await;
    loop {
        changes.borrow_and_update();
        if is_first_account(&shared) {
            offer(&shared).await;
        }
        tokio::select! {
            told = granted.changed() => {
                if told.is_err() {
                    return;
                }
                let told = *granted.borrow_and_update();
                match told {
                    Told::On => note(&shared, |inner| inner.login_is(true)).await,
                    Told::Off => note(&shared, |inner| inner.login_is(false)).await,
                    Told::Untold => {}
                }
            }
            // The sender lives in what this task holds: there is no error.
            _ = changes.changed() => {}
            () = shared.stop.cancelled() => return,
        }
    }
}

fn is_first_account(shared: &Shared) -> bool {
    !shared.life.with(|inner| inner.kept.login.offered)
        && shared.with(|state| state.accounts.iter().any(Live::has_folder))
}

/// DESIGN §9.2: "on after the first account". Once: what the user makes of it holds, before and after.
async fn offer(shared: &Arc<Shared>) {
    let asked = request(shared, true, |inner| {
        let shown = inner.login.shown(&inner.kept.login);
        // With an answer the user was faster, or it is not for us to change.
        !inner.kept.login.offered && shown.on == Some(false) && shown.answer.is_none()
    })
    .await;
    if asked {
        info!("the first account syncs: Asya Drive starts at login from now on");
    } else {
        shared.life.with(|inner| inner.kept.login.offered = true);
        shared.life.save_or_log().await;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_desktop::Surroundings;
    use asya_drive_test_bus::TestBus;

    use super::*;

    /// As in a Flatpak, on a bus where nobody answers.
    async fn inner(bus: &TestBus) -> Inner {
        let mut inner = Inner::default();
        let session = bus.connect().await.unwrap();
        inner
            .login
            .use_desktop(Autostart::new(session, Surroundings::Flatpak));
        inner
    }

    fn ask(inner: &mut Inner, on: bool) -> u64 {
        inner.login.request += 1;
        inner.login.answer = Some(LoginAnswer::Asking);
        inner.kept.login.asked = Some(on);
        inner.login.request
    }

    fn shown(inner: &Inner) -> (Option<bool>, Option<LoginAnswer>) {
        let shown = inner.login.shown(&inner.kept.login);
        (shown.on, shown.answer)
    }

    #[tokio::test]
    async fn an_answer_settles_it() {
        let bus = TestBus::builder().start_or_fail();
        let mut inner = inner(&bus).await;
        assert_eq!(shown(&inner), (Some(false), None));
        let number = ask(&mut inner, true);
        assert_eq!(shown(&inner), (None, Some(LoginAnswer::Asking)));
        inner.login_answered(number, true, &Ok(()));
        assert_eq!(shown(&inner), (Some(true), None));
        let number = ask(&mut inner, false);
        assert_eq!(shown(&inner), (Some(true), Some(LoginAnswer::Asking)));
        inner.login_answered(number, false, &Err(AutostartError::NotTurnedOff));
        assert_eq!(shown(&inner), (Some(true), Some(LoginAnswer::NotTurnedOff)));
        assert_eq!(inner.kept.login.asked, None);
    }

    /// Nobody can say what the user answered, so it is neither on nor off, over a restart too.
    #[tokio::test]
    async fn asked_and_not_answered_is_not_off() {
        let bus = TestBus::builder().start_or_fail();
        let mut first = inner(&bus).await;
        let number = ask(&mut first, true);
        first.login_answered(number, true, &Err(AutostartError::Unanswered));
        assert_eq!(shown(&first), (None, Some(LoginAnswer::Unanswered)));

        let mut next = inner(&bus).await;
        next.kept = first.kept.clone();
        assert_eq!(shown(&next), (None, Some(LoginAnswer::Unanswered)));
        // The answer comes after all.
        next.login_is(true);
        assert_eq!(shown(&next), (Some(true), None));
        // Or it is no.
        first.login_is(false);
        assert_eq!(shown(&first), (Some(false), Some(LoginAnswer::Denied)));
    }

    /// Settings that could not be read may have said on: it is not known, over restarts too, until the
    /// desktop says how it is.
    #[tokio::test]
    async fn what_was_lost_is_not_off() {
        let bus = TestBus::builder().start_or_fail();
        let mut lost = inner(&bus).await;
        lost.kept.login.lost = true;
        lost.kept.login.offered = true;
        assert_eq!(shown(&lost), (None, None));
        // An answer that says nothing of how it is leaves it so.
        let number = ask(&mut lost, true);
        assert_eq!(shown(&lost), (None, Some(LoginAnswer::Asking)));
        lost.login_answered(number, true, &Err(AutostartError::NoEffect));
        assert_eq!(shown(&lost), (None, Some(LoginAnswer::NoEffect)));

        let after_a_start = || async {
            let mut next = inner(&bus).await;
            next.kept = lost.kept.clone();
            assert_eq!(shown(&next), (None, None));
            next
        };
        for on in [false, true] {
            let mut next = after_a_start().await;
            next.login_is(on);
            assert_eq!(shown(&next), (Some(on), None));
            let mut next = after_a_start().await;
            let number = ask(&mut next, on);
            next.login_answered(number, on, &Ok(()));
            assert_eq!(shown(&next), (Some(on), None));
            assert!(!next.kept.login.lost);
        }
        let mut next = after_a_start().await;
        let number = ask(&mut next, true);
        next.login_answered(number, true, &Err(AutostartError::Denied));
        assert_eq!(shown(&next), (Some(false), Some(LoginAnswer::Denied)));
        assert!(!next.kept.login.lost);
    }

    #[tokio::test]
    async fn only_the_last_request_counts() {
        let bus = TestBus::builder().start_or_fail();
        let mut inner = inner(&bus).await;
        let first = ask(&mut inner, true);
        let second = ask(&mut inner, false);
        inner.login_answered(first, true, &Ok(()));
        assert_eq!(shown(&inner), (None, Some(LoginAnswer::Asking)));
        // Nor is what the desktop says meanwhile the answer.
        inner.login_is(true);
        assert_eq!(inner.kept.login.asked, Some(false));
        inner.login_answered(second, false, &Ok(()));
        assert_eq!(shown(&inner), (Some(false), None));
    }

    #[tokio::test]
    async fn a_refusal_is_said_until_something_changes() {
        let bus = TestBus::builder().start_or_fail();
        let mut inner = inner(&bus).await;
        let number = ask(&mut inner, true);
        inner.login_answered(number, true, &Err(AutostartError::Denied));
        // The portal's own note of the same answer changes nothing.
        inner.login_is(false);
        assert_eq!(shown(&inner), (Some(false), Some(LoginAnswer::Denied)));
        inner.login_is(true);
        assert_eq!(shown(&inner), (Some(true), None));
        inner.login_error(&AutostartError::Masked);
        assert_eq!(shown(&inner), (Some(false), Some(LoginAnswer::Masked)));
        inner.login_is(false);
        assert_eq!(shown(&inner), (Some(false), None));
    }
}
