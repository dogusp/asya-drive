//! HTTPS, as `asya-drive-auth` does it (its `http` module: the client, the account's throttle,
//! `Retry-After`, bounded bodies), and what only Google's API needs: rate limits that come as `403`
//! and are told by the body alone.

use std::time::{Duration, Instant};

use asya_drive_auth::http as shared;
use reqwest::Response;
use zeroize::Zeroizing;

pub(crate) use asya_drive_auth::http::{BODY_CAP, MAX_ATTEMPTS, Reach, Throttle, retry_after};

use crate::endpoints::{Endpoints, Timing};
use crate::error::{Error, Failure};

/// How long a day's limit is waited for before the caller asks again: Google does not say when it
/// ends (midnight, Pacific time).
const DAILY_LIMIT_WAIT: Duration = Duration::from_secs(3600);

/// The program and its version; nothing about the user or the machine.
const USER_AGENT: &str = concat!("asya-drive/", env!("CARGO_PKG_VERSION"));

/// The HTTP client for `endpoints` ([`shared::build_client`]): HTTPS only, but for the test
/// address, which is plain HTTP on loopback. No redirects are followed.
pub(crate) fn build_client(endpoints: &Endpoints) -> Result<reqwest::Client, Error> {
    Ok(shared::build_client(USER_AGENT, reach(endpoints))?)
}

#[cfg(feature = "test-endpoints")]
fn reach(endpoints: &Endpoints) -> Reach {
    if endpoints.is_test {
        Reach::TestServer
    } else {
        Reach::HttpsOnly
    }
}

/// Without the feature nothing but HTTPS can be asked, whatever the endpoints say.
#[cfg(not(feature = "test-endpoints"))]
fn reach(endpoints: &Endpoints) -> Reach {
    debug_assert!(!endpoints.is_test, "test addresses in a normal build");
    Reach::HttpsOnly
}

/// [`shared::wait_until_free`].
pub(crate) async fn wait_out(throttle: &Throttle, timing: &Timing) -> Result<(), Error> {
    Ok(shared::wait_until_free(throttle, &timing.retry).await?)
}

/// Takes note that Google asked to slow down with this answer, for every request of the account,
/// and says how long to wait: what `Retry-After` says, and at least what Google's guide asks for,
/// "1 second + random, 2 seconds + random, 4 seconds + random" and so on
/// (<https://developers.google.com/workspace/drive/api/guides/limits#exponential>).
pub(crate) fn slow_down(
    throttle: &Throttle,
    failure: &Failure,
    asked: Option<Duration>,
    timing: &Timing,
    attempt: u32,
) -> Duration {
    let mut wait = asked
        .unwrap_or(Duration::ZERO)
        .max(shared::growing_backoff(&timing.retry, attempt))
        .max(timing.retry.min_retry_wait);
    if failure.is_daily_limit() {
        wait = wait.max(DAILY_LIMIT_WAIT);
    }
    tracing::debug!(
        status = failure.status,
        reason = failure.reason(),
        wait_ms = u64::try_from(wait.as_millis()).unwrap_or(u64::MAX),
        attempt,
        "Google asked to wait"
    );
    throttle.push_back(Instant::now() + wait.min(timing.retry.max_retry_after));
    wait
}

/// The wait before a request is sent again that failed for another reason.
pub(crate) fn backoff(timing: &Timing, attempt: u32) -> Duration {
    shared::backoff(&timing.retry, attempt)
}

/// How long a request with this much content may take.
pub(crate) fn time_limit(timing: &Timing, length: usize) -> Duration {
    let seconds = u64::try_from(length / timing.upload_rate).unwrap_or(u64::MAX);
    timing.patience.saturating_add(Duration::from_secs(seconds))
}

/// Whether the status is a fault of the server's that another try may not meet. Google's pages
/// ask for a back-off for all of these.
pub(crate) fn may_pass(status: u16) -> bool {
    matches!(status, 408 | 500 | 502 | 503 | 504)
}

/// [`shared::read_body_capped`].
pub(crate) async fn read_body(response: Response, cap: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
    Ok(shared::read_body_capped(response, cap).await?)
}

/// Reads an answer whose status is an error. A body that is too large counts as empty, and so does one
/// that broke off or took too long when the status [says enough](says_enough).
///
/// # Errors
///
/// [`Error::Offline`] when the body did not come and the status leaves open what it is about: a `403` is
/// "slower" as well as "no". The request then has no answer.
pub(crate) async fn read_failure(response: Response) -> Result<Failure, Error> {
    let status = response.status().as_u16();
    match shared::read_error_body(response).await {
        Ok(body) => Ok(Failure::parse(status, &body)),
        Err(_) if says_enough(status) => Ok(Failure::parse(status, b"")),
        Err(error) => Err(error.into()),
    }
}

/// What a write or an upload ends with whose refusal never came whole. Not [`Error::Offline`], which would
/// stop the whole account for one item: this one is tried later.
pub(crate) const UNHEARD: Error = Error::InvalidResponse {
    reason: UNHEARD_REASON,
};

const UNHEARD_REASON: &str = "a refusal did not come whole";

/// Whether `error` is [`UNHEARD`]. Before a caller gets it the drive is asked once more, and what that
/// fails with comes first: the connection may really be gone.
pub(crate) fn is_unheard(error: &Error) -> bool {
    matches!(error, Error::InvalidResponse { reason } if *reason == UNHEARD_REASON)
}

/// Whether an error status means the same whatever Google's reason is.
pub(crate) fn says_enough(status: u16) -> bool {
    matches!(status, 401 | 408 | 410 | 413 | 429 | 500..=599)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limit(reason: &str) -> Failure {
        let body = format!(r#"{{"error":{{"errors":[{{"reason":"{reason}"}}]}}}}"#);
        Failure::parse(403, body.as_bytes())
    }

    #[test]
    fn a_rate_limit_waits_longer_every_time() {
        let timing = Timing::PRODUCTION;
        for (attempt, seconds) in [(1, 1), (2, 2), (3, 4), (4, 8), (6, 32), (60, 32)] {
            let throttle = Throttle::default();
            let wait = slow_down(
                &throttle,
                &limit("rateLimitExceeded"),
                None,
                &timing,
                attempt,
            );
            let least = Duration::from_secs(seconds);
            assert!(
                (least..=least + Duration::from_secs(1)).contains(&wait),
                "{attempt}: {wait:?}"
            );
        }
    }

    #[test]
    fn retry_after_and_a_days_limit_are_longer() {
        let timing = Timing::PRODUCTION;
        let throttle = Throttle::default();
        let asked = Some(Duration::from_secs(100));
        let wait = slow_down(&throttle, &limit("rateLimitExceeded"), asked, &timing, 1);
        assert_eq!(wait, Duration::from_secs(100));
        let wait = slow_down(&throttle, &limit("dailyLimitExceeded"), None, &timing, 1);
        assert_eq!(wait, DAILY_LIMIT_WAIT);
        // The account's other requests are held no longer than this crate waits.
        assert!(throttle.remaining().unwrap() <= timing.retry.max_retry_after);
    }

    #[tokio::test]
    async fn a_wait_that_is_too_long_is_the_callers() {
        let timing = Timing::PRODUCTION;
        let throttle = Throttle::default();
        assert!(wait_out(&throttle, &timing).await.is_ok());
        throttle.push_back(Instant::now() + Duration::from_secs(7200));
        assert!(matches!(
            wait_out(&throttle, &timing).await,
            Err(Error::Throttled { retry_after: Some(left) }) if left > Duration::from_secs(3600)
        ));
    }

    /// The client for Google's own address speaks HTTPS alone, in test builds too.
    #[tokio::test]
    async fn googles_client_never_asks_over_plain_http() {
        let client = build_client(&Endpoints::google().unwrap()).unwrap();
        let error = client.get("http://127.0.0.1:9/").send().await.unwrap_err();
        assert!(error.is_builder(), "{error:?}");
    }
}
