//! HTTPS, as `asya-drive-auth` does it (its `http` module: the client, retries with back-off,
//! `Retry-After`, bounded bodies), with this crate's own [`Error`] and `User-Agent`.

use std::time::Duration;

use asya_drive_auth::http as shared;
use reqwest::{RequestBuilder, Response, StatusCode};
use zeroize::Zeroizing;

pub(crate) use asya_drive_auth::http::{
    BODY_CAP, Idempotent, MAX_ATTEMPTS, REQUEST_TIMEOUT, Reach, Throttle, Timing, backoff, date,
    retry_after,
};

use crate::endpoints::Endpoints;
use crate::error::Error;

/// The `User-Agent`: the program and its version, nothing about the user or the machine, in the
/// form Microsoft asks for (`NONISV|company|app/version`; decorated traffic goes first when it
/// throttles). There is no company: the project's name stands in both places.
const USER_AGENT: &str = concat!("NONISV|asya-drive|asya-drive/", env!("CARGO_PKG_VERSION"));

/// The HTTP client for `endpoints` ([`shared::build_client`]): HTTPS only, but for the test
/// addresses, which are plain HTTP on loopback.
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

/// [`shared::send`].
pub(crate) async fn send(
    build: impl Fn() -> RequestBuilder,
    idempotent: Idempotent,
    throttle: &Throttle,
    timing: &Timing,
) -> Result<Response, Error> {
    Ok(shared::send(build, idempotent, throttle, timing).await?)
}

/// [`shared::send_within`].
pub(crate) async fn send_within(
    limit: Duration,
    build: impl Fn() -> RequestBuilder,
    idempotent: Idempotent,
    throttle: &Throttle,
    timing: &Timing,
) -> Result<Response, Error> {
    Ok(shared::send_within(limit, build, idempotent, throttle, timing).await?)
}

/// [`shared::send_once`]: nothing waits between the call and the request.
pub(crate) async fn send_once(
    limit: Duration,
    request: RequestBuilder,
    throttle: &Throttle,
    timing: &Timing,
    attempt: u32,
) -> Result<Response, Error> {
    Ok(shared::send_once(limit, request, throttle, timing, attempt).await?)
}

/// [`shared::wait_out`].
pub(crate) async fn wait_out(throttle: &Throttle, timing: &Timing) -> Result<(), Error> {
    Ok(shared::wait_out(throttle, timing).await?)
}

/// [`shared::read_body`].
pub(crate) async fn read_body(response: Response) -> Result<Zeroizing<Vec<u8>>, Error> {
    Ok(shared::read_body(response).await?)
}

/// [`shared::read_body_capped`].
pub(crate) async fn read_body_capped(
    response: Response,
    cap: usize,
) -> Result<Zeroizing<Vec<u8>>, Error> {
    Ok(shared::read_body_capped(response, cap).await?)
}

/// [`shared::read_error_body`].
pub(crate) async fn read_error_body(response: Response) -> Result<Zeroizing<Vec<u8>>, Error> {
    Ok(shared::read_error_body(response).await?)
}

/// As [`read_error_body`], for a refusal whose meaning is in Graph's code. A body that did not come
/// counts as empty when the status [says enough](says_enough).
///
/// # Errors
///
/// [`UNHEARD`] when the body did not come and the status leaves open what it is about: a `403` is a full
/// drive or "slower" as well as "no". The request then has no answer.
pub(crate) async fn read_refusal(response: Response) -> Result<Zeroizing<Vec<u8>>, Error> {
    let status = response.status();
    match read_error_body(response).await {
        Ok(body) => Ok(body),
        Err(_) if says_enough(status) => Ok(Zeroizing::new(Vec::new())),
        Err(_) => Err(UNHEARD),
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

/// What a write ends with after its answer was `lost` and the question to the drive failed with `asked`,
/// which says no more than the lost answer did, unless that was only [`UNHEARD`].
pub(crate) fn unresolved(lost: Error, asked: Error) -> Error {
    if is_unheard(&lost) { asked } else { lost }
}

/// Whether an error status means enough without Graph's code.
pub(crate) fn says_enough(status: StatusCode) -> bool {
    matches!(
        status.as_u16(),
        401 | 404 | 408 | 410 | 412 | 413 | 416 | 423 | 429 | 500..=599
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The client for Microsoft's own addresses speaks HTTPS alone, in test builds too.
    #[tokio::test]
    async fn microsofts_client_never_asks_over_plain_http() {
        let endpoints = Endpoints::microsoft().unwrap();
        let client = build_client(&endpoints).unwrap();
        let result = send(
            || client.get("http://127.0.0.1:9/"),
            Idempotent::No,
            &Throttle::default(),
            &endpoints.timing,
        )
        .await;
        let Err(Error::Offline { source }) = result else {
            panic!("{result:?}");
        };
        assert!(source.is_builder(), "{source:?}");
    }
}
