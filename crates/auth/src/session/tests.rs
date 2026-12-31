//! The session with a provider that answers from a list: what it asks with, when, and what it does
//! with each answer. The provider crates test it again against their own servers.

use std::collections::VecDeque;
use std::sync::Mutex as StdMutex;
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Fault {
    SignInAgain,
    AnotherAccount,
    Policy,
    Offline,
    Aborted,
}

impl From<Error> for Fault {
    fn from(_: Error) -> Self {
        Self::Aborted
    }
}

impl SessionError for Fault {
    fn code(&self) -> &'static str {
        "fault"
    }
    fn replay(&self) -> Option<Self> {
        (*self != Self::Offline).then(|| self.clone())
    }
    fn sign_in_again() -> Self {
        Self::SignInAgain
    }
    fn another_account() -> Self {
        Self::AnotherAccount
    }
    fn is_sign_in_again(&self) -> bool {
        *self == Self::SignInAgain
    }
}

/// Another resource's token.
#[derive(Default)]
struct Extra(Option<&'static str>);

impl OtherTokens for Extra {
    fn clear(&mut self) {
        self.0 = None;
    }
}

type Answer = Result<TokenAnswer<&'static str>, RefreshFailure<Fault>>;

/// Everything that happened, in order: refresh tokens sent and rotated ones handed over.
type Log = Arc<StdMutex<Vec<String>>>;

struct Fake {
    answers: StdMutex<VecDeque<Answer>>,
    log: Log,
}

impl Provider for Fake {
    type Error = Fault;
    type Claims = &'static str;
    type Others = Extra;

    async fn refresh(&self, refresh_token: &RefreshToken, _: &Throttle) -> Answer {
        let sent = format!("sent {}", refresh_token.expose_secret());
        self.log.lock().unwrap().push(sent);
        tokio::time::sleep(Duration::from_millis(20)).await;
        let next = self.answers.lock().unwrap().pop_front();
        next.expect("one refresh too many")
    }

    /// Takes an answer without an ID token, as the provider crates do.
    fn is_this_account(&self, claims: Option<&&'static str>) -> bool {
        claims.is_none_or(|claims| *claims == "me")
    }
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "one of the two answers of a script, beside `failure`"
)]
fn tokens(access: &str, refresh: Option<&str>, claims: Option<&'static str>) -> Answer {
    Ok(TokenAnswer {
        access_token: AccessToken::new(access.to_owned()),
        refresh_token: refresh.map(|token| RefreshToken::new(token.to_owned())),
        refresh_at: Instant::now() + Duration::from_secs(3000),
        claims,
        grants_all: true,
    })
}

fn failure(error: Fault, terminal: bool) -> Answer {
    Err(RefreshFailure { error, terminal })
}

fn session(answers: impl IntoIterator<Item = Answer>) -> (Arc<Session<Fake>>, Log) {
    session_from("r1", answers)
}

/// A session from the stored refresh token `stored`.
fn session_from(
    stored: &str,
    answers: impl IntoIterator<Item = Answer>,
) -> (Arc<Session<Fake>>, Log) {
    let log = Log::default();
    let provider = Fake {
        answers: StdMutex::new(answers.into_iter().collect()),
        log: Arc::clone(&log),
    };
    let rotations = Arc::clone(&log);
    let session = Session::new(
        provider,
        RefreshToken::new(stored.to_owned()),
        None,
        move |rotated: &RefreshToken| {
            let kept = format!("kept {}", rotated.expose_secret());
            rotations.lock().unwrap().push(kept);
        },
    );
    (Arc::new(session), log)
}

async fn refresh(session: &Session<Fake>) -> Result<(AccessToken, u64), Fault> {
    session
        .renew(|mut renewing| async move { renewing.refresh().await })
        .await
}

async fn current(session: &Session<Fake>) -> Result<(String, u64), Fault> {
    let (token, number) = session.current().await?;
    Ok((token.expose_secret().to_owned(), number))
}

#[tokio::test]
async fn a_rotated_refresh_token_is_handed_over_and_then_used() {
    let (session, log) = session([
        tokens("a1", Some("r2"), Some("me")),
        tokens("a2", None, None),
        tokens("a3", None, Some("me")),
    ]);
    assert_eq!(current(&session).await, Ok(("a1".to_owned(), 1)));
    assert_eq!(current(&session).await, Ok(("a1".to_owned(), 1)));
    session.refresh_after_rejection(1).await.unwrap();
    assert_eq!(current(&session).await, Ok(("a2".to_owned(), 2)));
    // An old `401` changes nothing.
    session.refresh_after_rejection(1).await.unwrap();
    assert_eq!(current(&session).await, Ok(("a2".to_owned(), 2)));
    // An answer without a refresh token keeps the last one.
    refresh(&session).await.unwrap();
    assert_eq!(
        *log.lock().unwrap(),
        ["sent r1", "kept r2", "sent r2", "sent r2"]
    );
}

#[tokio::test]
async fn many_who_need_a_token_wait_for_one_refresh() {
    let (session, log) = session([tokens("a1", None, None), tokens("a2", None, None)]);
    let all = |session: &Arc<Session<Fake>>| -> Vec<_> {
        (0..8)
            .map(|_| {
                let session = Arc::clone(session);
                tokio::spawn(async move { current(&session).await })
            })
            .collect()
    };
    for asked in all(&session) {
        assert_eq!(asked.await.unwrap(), Ok(("a1".to_owned(), 1)));
    }
    let refused: Vec<_> = (0..8)
        .map(|_| {
            let session = Arc::clone(&session);
            tokio::spawn(async move { session.refresh_after_rejection(1).await })
        })
        .collect();
    for refused in refused {
        assert_eq!(refused.await.unwrap(), Ok(()));
    }
    assert_eq!(current(&session).await, Ok(("a2".to_owned(), 2)));
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_good_token_is_given_while_another_request_is_under_way() {
    let (session, _) = session([tokens("a1", None, None)]);
    current(&session).await.unwrap();
    let _held = session.shared.renewal.lock().await;
    let given = tokio::time::timeout(Duration::from_secs(5), current(&session)).await;
    assert_eq!(given.unwrap(), Ok(("a1".to_owned(), 1)));
}

#[tokio::test]
async fn a_final_refusal_stops_the_session_and_nothing_else_does() {
    let (session, log) = session([
        failure(Fault::Offline, false),
        tokens("a1", None, None),
        failure(Fault::Policy, true),
    ]);
    assert_eq!(current(&session).await, Err(Fault::Offline));
    assert!(!session.is_stopped().await);
    current(&session).await.unwrap();
    session.others(|extra| extra.0 = Some("token"));

    let refused = refresh(&session).await;
    assert_eq!(refused.unwrap_err(), Fault::Policy);
    assert!(session.is_stopped().await);
    // The access tokens are gone, and nobody is asked again.
    assert_eq!(session.others(|extra| extra.0), None);
    assert_eq!(current(&session).await, Err(Fault::Policy));
    assert_eq!(session.refresh_after_rejection(1).await, Err(Fault::Policy));
    let still_good = session.renew(|renewing| async move { renewing.still_good() });
    assert_eq!(still_good.await, Err(Fault::Policy));
    assert_eq!(log.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn sign_in_again_stops_whoever_says_it_and_a_final_error_without_a_copy_becomes_it() {
    let (first, _) = session([failure(Fault::SignInAgain, false)]);
    assert_eq!(current(&first).await, Err(Fault::SignInAgain));
    assert!(first.is_stopped().await);

    let (second, _) = session([failure(Fault::Offline, true)]);
    assert_eq!(current(&second).await, Err(Fault::Offline));
    assert_eq!(current(&second).await, Err(Fault::SignInAgain));
}

/// What a message must not show: the token there is, also an old one, and nothing asked for it.
#[tokio::test]
async fn the_token_in_use_is_told_without_asking_for_one() {
    let mut first = tokens("a1", None, None);
    if let Ok(answer) = &mut first {
        answer.refresh_at = Instant::now();
    }
    let ends = failure(Fault::SignInAgain, true);
    let (session, log) = session([first, tokens("a2", None, None), ends]);
    let held = || {
        let token = session.held();
        token.map(|token| token.expose_secret().to_owned())
    };
    assert_eq!(held(), None);
    assert!(log.lock().unwrap().is_empty());
    refresh(&session).await.unwrap();
    assert_eq!(held().as_deref(), Some("a1"));
    refresh(&session).await.unwrap();
    assert_eq!(held().as_deref(), Some("a2"));
    assert_eq!(log.lock().unwrap().len(), 2);
    // A session that stopped has none.
    refresh(&session).await.unwrap_err();
    assert_eq!(held(), None);
}

#[tokio::test]
async fn tokens_of_another_account_are_never_used() {
    let (session, log) = session([tokens("a1", Some("r2"), Some("somebody"))]);
    assert_eq!(current(&session).await, Err(Fault::AnotherAccount));
    assert_eq!(current(&session).await, Err(Fault::AnotherAccount));
    // Its refresh token was not handed over either.
    assert_eq!(*log.lock().unwrap(), ["sent r1"]);
}

/// The provider may have ended the old refresh token by then: the new one is not lost with the
/// caller's patience, and nobody asks again with the old one.
#[tokio::test]
async fn a_refresh_given_up_by_its_caller_goes_on() {
    let (session, log) = session([tokens("a1", Some("r2"), None), tokens("a2", None, None)]);
    let given_up = tokio::time::timeout(Duration::from_millis(1), current(&session)).await;
    assert!(given_up.is_err());
    assert_eq!(current(&session).await, Ok(("a1".to_owned(), 1)));
    assert_eq!(*log.lock().unwrap(), ["sent r1", "kept r2"]);
    session.refresh_after_rejection(1).await.unwrap();
    assert_eq!(log.lock().unwrap().last().unwrap(), "sent r2");
}

/// What a caller does with the answer to a request of its own goes on with it.
#[tokio::test]
async fn a_job_given_up_by_its_caller_goes_on() {
    let (session, _) = session([]);
    let job = session.renew(|renewing| async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        renewing.others(|extra| extra.0 = Some("token"));
        Ok(())
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(1), job)
            .await
            .is_err()
    );
    // Waits for it.
    assert!(!session.is_stopped().await);
    assert_eq!(session.others(|extra| extra.0), Some("token"));
}

/// A session dropped while a refresh is under way still hands over what comes back, for a
/// minute; then the request ends too.
#[tokio::test(start_paused = true)]
async fn a_dropped_session_gives_its_request_a_minute() {
    let (first, log) = session([tokens("a1", Some("r2"), None)]);
    let given_up = tokio::time::timeout(Duration::from_millis(1), current(&first)).await;
    assert!(given_up.is_err());
    drop(first);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(*log.lock().unwrap(), ["sent r1", "kept r2"]);

    let (second, _) = session([]);
    let shared = Arc::downgrade(&second.shared);
    let job = second.renew(|renewing| async move {
        std::future::pending::<()>().await;
        renewing.still_good()
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(1), job)
            .await
            .is_err()
    );
    drop(second);
    tokio::time::sleep(REQUEST_TIMEOUT.checked_sub(Duration::from_secs(1)).unwrap()).await;
    assert!(shared.upgrade().is_some());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(shared.upgrade().is_none());
}

/// The password store still has `r1` when the new session starts, and the provider ends it with the
/// refresh that is under way.
#[tokio::test]
async fn a_session_that_replaces_another_waits_for_its_refresh() {
    let (old, old_log) = session([tokens("a1", Some("r2"), None)]);
    let given_up = tokio::time::timeout(Duration::from_millis(1), current(&old)).await;
    assert!(given_up.is_err());

    let (new, log) = session([tokens("a2", None, None)]);
    new.take_over(&old).await;
    assert_eq!(*old_log.lock().unwrap(), ["sent r1", "kept r2"]);
    assert_eq!(current(&new).await, Ok(("a2".to_owned(), 1)));
    // Stored by the new one's own callback, as nobody may listen to the old one's any more.
    assert_eq!(*log.lock().unwrap(), ["kept r2", "sent r2"]);
}

#[tokio::test]
async fn a_token_that_was_never_stored_goes_on_from_session_to_session() {
    let (first, _) = session([
        tokens("a1", Some("r2"), None),
        tokens("a2", Some("r3"), None),
    ]);
    refresh(&first).await.unwrap();
    refresh(&first).await.unwrap();
    // `r2` was stored, `r3` was not.
    let (second, log) = session_from("r2", [tokens("a3", Some("r4"), None)]);
    second.take_over(&first).await;
    current(&second).await.unwrap();
    assert_eq!(*log.lock().unwrap(), ["kept r3", "sent r3", "kept r4"]);
    // And nothing since `r1`, which the second session itself never had.
    let (third, log) = session([tokens("a4", None, None)]);
    third.take_over(&second).await;
    current(&third).await.unwrap();
    assert_eq!(*log.lock().unwrap(), ["kept r4", "sent r4"]);
}

#[tokio::test]
async fn a_newer_sign_in_keeps_its_own_token() {
    let (old, _) = session([tokens("a1", Some("r2"), None)]);
    refresh(&old).await.unwrap();
    // Signed in again, and the newest token itself: there is nothing to take.
    for stored in ["another", "r2"] {
        let (new, log) = session_from(stored, [tokens("a2", None, None)]);
        new.take_over(&old).await;
        current(&new).await.unwrap();
        assert_eq!(*log.lock().unwrap(), [format!("sent {stored}")]);
    }
    // The same token again is no other one.
    let (same, _) = session([tokens("a1", Some("r1"), None)]);
    refresh(&same).await.unwrap();
    let (new, log) = session([]);
    new.take_over(&same).await;
    assert!(log.lock().unwrap().is_empty());
}

/// Otherwise the old one would replace the token the new one just took.
#[tokio::test]
async fn a_replaced_session_asks_nobody_any_more() {
    let (old, log) = session([tokens("a1", None, None)]);
    current(&old).await.unwrap();
    let (new, _) = session([tokens("a2", None, None)]);
    new.take_over(&old).await;
    // Its access token is still good.
    assert_eq!(current(&old).await, Ok(("a1".to_owned(), 1)));
    assert_eq!(old.refresh_after_rejection(1).await, Err(Fault::Aborted));
    assert_eq!(current(&old).await, Err(Fault::Aborted));
    // That is nothing the user has to know of, and no reason to sign in again.
    assert!(!old.is_stopped().await);
    assert_eq!(*log.lock().unwrap(), ["sent r1"]);

    // To take over from itself is no change.
    new.take_over(&new).await;
    current(&new).await.unwrap();
}

/// A provider that never answers holds up the new session for a minute, not for ever.
#[tokio::test(start_paused = true)]
async fn a_request_that_never_ends_is_waited_for_a_minute() {
    let (old, _) = session([]);
    let job = old.renew(|renewing| async move {
        std::future::pending::<()>().await;
        renewing.still_good()
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(1), job)
            .await
            .is_err()
    );
    let (new, log) = session([tokens("a1", None, None)]);
    let started = Instant::now();
    new.take_over(&old).await;
    let waited = started.elapsed();
    assert!(waited >= REQUEST_TIMEOUT, "{waited:?}");
    assert!(
        waited < REQUEST_TIMEOUT + Duration::from_secs(1),
        "{waited:?}"
    );
    current(&new).await.unwrap();
    assert_eq!(*log.lock().unwrap(), ["sent r1"]);
}

/// The daemon stops an account's task while it waits: nothing was taken, and the next try gets it all.
#[tokio::test]
async fn a_takeover_given_up_can_be_made_again() {
    let (old, _) = session([tokens("a1", Some("r2"), None)]);
    let given_up = tokio::time::timeout(Duration::from_millis(1), current(&old)).await;
    assert!(given_up.is_err());
    let (new, log) = session([tokens("a2", None, None)]);
    let given_up = tokio::time::timeout(Duration::from_millis(1), new.take_over(&old)).await;
    assert!(given_up.is_err());
    assert!(log.lock().unwrap().is_empty());

    new.take_over(&old).await;
    // Once more changes nothing.
    new.take_over(&old).await;
    current(&new).await.unwrap();
    assert_eq!(*log.lock().unwrap(), ["kept r2", "sent r2"]);

    // The same by a session made after the one that gave up.
    let (old, _) = session([tokens("a1", Some("r2"), None)]);
    refresh(&old).await.unwrap();
    let (gone, _) = session([]);
    let held = old.shared.renewal.lock().await;
    let given_up = tokio::time::timeout(Duration::from_millis(1), gone.take_over(&old)).await;
    assert!(given_up.is_err());
    drop((held, gone));
    let (next, log) = session([]);
    next.take_over(&old).await;
    assert_eq!(*log.lock().unwrap(), ["kept r2"]);
}

/// As when the user puts in another client secret: the provider refused the client, and the newest
/// refresh token is as good as before.
#[tokio::test]
async fn a_stopped_session_hands_over_its_token_and_not_its_end() {
    let (old, _) = session([tokens("a1", Some("r2"), None), failure(Fault::Policy, true)]);
    refresh(&old).await.unwrap();
    assert_eq!(refresh(&old).await.unwrap_err(), Fault::Policy);
    assert!(old.is_stopped().await);

    let (new, log) = session([tokens("a2", None, None)]);
    new.take_over(&old).await;
    assert!(!new.is_stopped().await);
    assert_eq!(current(&new).await, Ok(("a2".to_owned(), 1)));
    assert_eq!(*log.lock().unwrap(), ["kept r2", "sent r2"]);
    assert!(old.is_stopped().await);
}

/// Nobody can get the new access token before the new refresh token was handed over: a daemon that
/// ends in between would otherwise have used a sign-in it did not store.
#[tokio::test]
async fn a_rotated_refresh_token_is_handed_over_before_the_access_token_is_there() {
    let itself: Arc<OnceLock<Weak<Session<Fake>>>> = Arc::default();
    let seen = Arc::new(StdMutex::new(Vec::new()));
    let (looked_at, writes) = (Arc::clone(&itself), Arc::clone(&seen));
    let provider = Fake {
        answers: StdMutex::new([tokens("a1", Some("r2"), None)].into_iter().collect()),
        log: Log::default(),
    };
    let refresh_token = RefreshToken::new("r1".to_owned());
    let session = Arc::new(Session::new(provider, refresh_token, None, move |_| {
        let session = looked_at.get().and_then(Weak::upgrade).unwrap();
        let good = session.shared.access().good();
        writes.lock().unwrap().push(good.is_some());
    }));
    itself.set(Arc::downgrade(&session)).unwrap();
    assert_eq!(current(&session).await, Ok(("a1".to_owned(), 1)));
    assert_eq!(*seen.lock().unwrap(), [false]);
}

fn broken() -> Result<(), Fault> {
    panic!("a test's own panic")
}

#[tokio::test]
async fn a_panic_of_a_job_is_its_callers_and_the_session_goes_on() {
    let (session, _) = session([tokens("a1", None, None)]);
    let asked = Arc::clone(&session);
    let caller = tokio::spawn(async move { asked.renew(|_| async { broken() }).await });
    assert!(caller.await.unwrap_err().is_panic());
    assert_eq!(current(&session).await, Ok(("a1".to_owned(), 1)));
}

#[test]
fn debug_shows_no_token() {
    let (session, _) = session([]);
    assert_eq!(format!("{session:?}"), "Session { .. }");
}
