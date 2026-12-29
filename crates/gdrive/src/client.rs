//! One account's connection to Google Drive: requests that read, with everything they may need
//! again, and requests that write, which are sent once.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use asya_drive_auth::zeroizing_bytes;
use bytes::Bytes;
use reqwest::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderValue, LOCATION};
use reqwest::{Method, RequestBuilder};
use tokio::sync::Semaphore;
use url::Url;
use zeroize::Zeroizing;

use crate::endpoints::{Endpoints, Timing};
use crate::error::{Error, Failure};
use crate::http::{self, MAX_ATTEMPTS, Throttle};
use crate::ids::ItemId;
use crate::my_drive::MyDrive;
use crate::tokens::AccessTokens;

/// The most requests one account reads with at a time.
const MAX_READS: usize = 4;

/// The most writes of one account at a time, uploads' parts included. Google asks for few: writes
/// to one account in quick succession meet its limits first.
const MAX_WRITES: usize = 2;

/// The most files one account fetches at a time.
pub const MAX_CONCURRENT_DOWNLOADS: usize = 4;

/// Google Drive for one signed-in account. Cheap to clone; the clones share the account's limits,
/// so there should be one for each account.
#[derive(Clone)]
pub struct GoogleDrive {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) http: reqwest::Client,
    pub(crate) endpoints: Endpoints,
    tokens: Arc<dyn AccessTokens>,
    pub(crate) throttle: Throttle,
    reads: Semaphore,
    pub(crate) writes: Semaphore,
    pub(crate) downloads: Semaphore,
}

impl fmt::Debug for GoogleDrive {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleDrive").finish_non_exhaustive()
    }
}

/// The `Authorization` header, and the number of the token in it.
#[derive(Clone)]
pub(crate) struct Key {
    header: HeaderValue,
    pub(crate) issue: u64,
}

impl Key {
    pub(crate) fn sign(&self, request: RequestBuilder) -> RequestBuilder {
        request.header(AUTHORIZATION, self.header.clone())
    }
}

/// What came of a request that reads.
pub(crate) enum Answer {
    Ok(Zeroizing<Vec<u8>>),
    Failed(Failure),
}

/// A request that writes.
pub(crate) struct WriteRequest {
    pub(crate) method: Method,
    pub(crate) url: Url,
    pub(crate) content_type: String,
    pub(crate) body: Bytes,
    /// For the start of an upload: how long the file is.
    pub(crate) upload_length: Option<u64>,
}

impl WriteRequest {
    pub(crate) fn json(method: Method, url: Url, body: &serde_json::Value) -> Self {
        Self {
            method,
            url,
            content_type: "application/json; charset=UTF-8".to_owned(),
            body: Bytes::from(body.to_string()),
            upload_length: None,
        }
    }
}

/// What came of a request that writes, sent once.
pub(crate) enum Sent {
    /// Done: the answer's body, and where it points (an upload session).
    Done {
        body: Zeroizing<Vec<u8>>,
        location: Option<String>,
    },
    /// Google refused; nothing was done.
    Refused(Failure),
    /// It may have been done or not: the connection broke, or the server failed.
    Lost(Error),
    /// Nothing was done, and the account waits this long now.
    SlowDown(Duration),
    /// Nothing was done: the token was refused.
    KeyRefused(Failure),
}

impl GoogleDrive {
    /// Google Drive through `tokens`.
    ///
    /// # Errors
    ///
    /// [`Error::Local`] when the HTTPS client cannot be set up.
    pub fn new(tokens: Arc<dyn AccessTokens>) -> Result<Self, Error> {
        Self::at(Endpoints::google()?, tokens)
    }

    /// As [`new`](Self::new), but at a fake server on this computer (`http://127.0.0.1:41234/`).
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new), and [`Error::InvalidResponse`] when `base` is not plain HTTP to a
    /// loopback address.
    #[cfg(feature = "test-endpoints")]
    #[doc(hidden)]
    pub fn for_tests(base: &str, tokens: Arc<dyn AccessTokens>) -> Result<Self, Error> {
        Self::at(Endpoints::for_tests(base)?, tokens)
    }

    /// As [`for_tests`](Self::for_tests), for the tests of what a server is too slow for:
    /// `patience` is how long a request may take, whatever it sends, and a transfer be silent;
    /// `slowest` how many bytes a download has to give in what time.
    ///
    /// # Errors
    ///
    /// As [`for_tests`](Self::for_tests).
    #[cfg(feature = "test-endpoints")]
    #[doc(hidden)]
    pub fn for_tests_of_slowness(
        base: &str,
        tokens: Arc<dyn AccessTokens>,
        patience: Duration,
        slowest: (u64, Duration),
    ) -> Result<Self, Error> {
        let mut endpoints = Endpoints::for_tests(base)?;
        endpoints.timing.patience = patience;
        endpoints.timing.upload_rate = usize::MAX;
        endpoints.timing.slowest = slowest;
        Self::at(endpoints, tokens)
    }

    fn at(endpoints: Endpoints, tokens: Arc<dyn AccessTokens>) -> Result<Self, Error> {
        Ok(Self {
            inner: Arc::new(Inner {
                http: http::build_client(&endpoints)?,
                endpoints,
                tokens,
                throttle: Throttle::default(),
                reads: Semaphore::new(MAX_READS),
                writes: Semaphore::new(MAX_WRITES),
                downloads: Semaphore::new(MAX_CONCURRENT_DOWNLOADS),
            }),
        })
    }

    /// The drive whose root folder is `root`
    /// ([`AccountIdentity::root`](crate::AccountIdentity::root)): everything about its items is
    /// there. Nothing is asked yet.
    #[must_use]
    pub fn my_drive(&self, root: ItemId) -> MyDrive {
        MyDrive::new(self.clone(), root)
    }

    pub(crate) fn timing(&self) -> &Timing {
        &self.inner.endpoints.timing
    }

    /// Waits as long as the account was asked to.
    pub(crate) async fn wait_out(&self) -> Result<(), Error> {
        http::wait_out(&self.inner.throttle, self.timing()).await
    }

    /// The account waits, as Google asked with `failure`; how long.
    pub(crate) fn slow_down(
        &self,
        failure: &Failure,
        asked: Option<Duration>,
        attempt: u32,
    ) -> Duration {
        http::slow_down(&self.inner.throttle, failure, asked, self.timing(), attempt)
    }

    pub(crate) async fn back_off(&self, attempt: u32) {
        tokio::time::sleep(http::backoff(self.timing(), attempt)).await;
    }

    /// The token to send now, as a header: marked sensitive, and wiped when the client drops it.
    pub(crate) async fn key(&self) -> Result<Key, Error> {
        let issued = self.inner.tokens.current().await?;
        let token = issued.token.expose_secret().as_bytes();
        let mut value = Zeroizing::new(Vec::with_capacity(7 + token.len()));
        value.extend_from_slice(b"Bearer ");
        value.extend_from_slice(token);
        let mut header = HeaderValue::from_maybe_shared(zeroizing_bytes(value)).map_err(|_| {
            Error::InvalidResponse {
                reason: "the access token holds characters a header cannot",
            }
        })?;
        header.set_sensitive(true);
        Ok(Key {
            header,
            issue: issued.issue,
        })
    }

    /// Another token than `key`'s, once for one request: `renewed` remembers that.
    ///
    /// # Errors
    ///
    /// [`Error::SignInAgain`] the second time.
    pub(crate) async fn renew(
        &self,
        key: &Key,
        renewed: &mut bool,
        refusal: Failure,
    ) -> Result<(), Error> {
        if std::mem::replace(renewed, true) {
            return Err(refusal.into_error());
        }
        tracing::debug!("Google refused the access token; refreshing once");
        self.inner.tokens.renew(key.issue).await
    }

    /// A `GET` of `url`, repeated when the connection breaks, the server fails or Google asks to
    /// slow down, and once with another token after a `401`. At most `cap` bytes are read.
    pub(crate) async fn read(&self, url: Url, cap: usize) -> Result<Answer, Error> {
        // The semaphore is never closed; were it, the request would simply go without a permit.
        let _permit = self.inner.reads.acquire().await.ok();
        let timing = self.timing();
        let mut renewed = false;
        let mut attempt = 0;
        loop {
            attempt += 1;
            let last = attempt >= MAX_ATTEMPTS;
            self.wait_out().await?;
            let key = self.key().await?;
            let request = self
                .inner
                .http
                .get(url.clone())
                .header(ACCEPT, "application/json")
                .timeout(timing.patience);
            let answer = match key.sign(request).send().await {
                Ok(response) if response.status().is_success() => {
                    http::read_body(response, cap).await
                }
                Ok(response) => {
                    let asked = http::retry_after(response.headers(), SystemTime::now());
                    let failure = match http::read_failure(response).await {
                        Ok(failure) => failure,
                        Err(error) if last => return Err(error),
                        Err(_) => {
                            tracing::debug!(attempt, "an error did not come whole, retrying");
                            self.back_off(attempt).await;
                            continue;
                        }
                    };
                    if failure.status == 401 {
                        self.renew(&key, &mut renewed, failure).await?;
                        // Not a failed try: the token's age is nobody's fault.
                        attempt -= 1;
                        continue;
                    }
                    if failure.is_rate_limit() || (failure.status == 503 && asked.is_some()) {
                        let wait = self.slow_down(&failure, asked, attempt);
                        if last || wait > timing.retry.max_retry_after {
                            return Err(Error::Throttled {
                                retry_after: Some(wait),
                            });
                        }
                        continue;
                    }
                    if last || !http::may_pass(failure.status) {
                        return Ok(Answer::Failed(failure));
                    }
                    tracing::debug!(status = failure.status, attempt, "server error, retrying");
                    self.back_off(attempt).await;
                    continue;
                }
                Err(error) => Err(Error::offline(error)),
            };
            match answer {
                Err(Error::Offline { .. }) if !last => {
                    tracing::debug!(attempt, "a request failed, retrying");
                    self.back_off(attempt).await;
                }
                answer => return answer.map(Answer::Ok),
            }
        }
    }

    /// As [`read`](Self::read), for a request whose every error is the caller's.
    pub(crate) async fn read_ok(&self, url: Url, cap: usize) -> Result<Zeroizing<Vec<u8>>, Error> {
        match self.read(url, cap).await? {
            Answer::Ok(body) => Ok(body),
            Answer::Failed(failure) => Err(failure.into_error()),
        }
    }

    /// Sends `request` now and once, or not at all while a wait is pending: it is right only
    /// because of what was read a moment ago.
    pub(crate) async fn write_once(&self, request: &WriteRequest, key: &Key, attempt: u32) -> Sent {
        if let Some(left) = self.inner.throttle.remaining() {
            return Sent::SlowDown(left);
        }
        let mut builder = self
            .inner
            .http
            .request(request.method.clone(), request.url.clone())
            .header(ACCEPT, "application/json")
            .header(CONTENT_TYPE, &request.content_type)
            .timeout(http::time_limit(self.timing(), request.body.len()))
            .body(request.body.clone());
        if let Some(length) = request.upload_length {
            builder = builder.header("x-upload-content-length", length);
        }
        let response = match key.sign(builder).send().await {
            Ok(response) => response,
            Err(error) => return Sent::Lost(Error::offline(error)),
        };
        self.written(response, attempt).await
    }

    /// What the answer to a write means.
    pub(crate) async fn written(&self, response: reqwest::Response, attempt: u32) -> Sent {
        if response.status().is_success() {
            let location = (response.headers().get(LOCATION))
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            return match http::read_body(response, http::BODY_CAP).await {
                Ok(body) => Sent::Done { body, location },
                Err(error) => Sent::Lost(error),
            };
        }
        let asked = http::retry_after(response.headers(), SystemTime::now());
        let Ok(failure) = http::read_failure(response).await else {
            // Perhaps only "slower": another look and another try.
            return Sent::Lost(http::UNHEARD);
        };
        if failure.status == 401 {
            Sent::KeyRefused(failure)
        } else if failure.is_rate_limit() {
            Sent::SlowDown(self.slow_down(&failure, asked, attempt))
        } else if http::may_pass(failure.status) {
            // Google does not say that a failed server did nothing.
            if asked.is_some() {
                self.slow_down(&failure, asked, attempt);
            }
            Sent::Lost(failure.into_error())
        } else {
            Sent::Refused(failure)
        }
    }
}

#[cfg(all(test, feature = "test-endpoints"))]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::tokens::{IssuedToken, TokenFuture};

    #[derive(Debug)]
    struct NoTokens;

    impl AccessTokens for NoTokens {
        fn current(&self) -> TokenFuture<'_, IssuedToken> {
            Box::pin(std::future::ready(Err(Error::AnotherDrive)))
        }

        fn renew(&self, _refused: u64) -> TokenFuture<'_, ()> {
            Box::pin(std::future::ready(Err(Error::AnotherDrive)))
        }
    }

    /// What the look found would be old after a wait, so a write does not wait: nothing is sent.
    #[tokio::test]
    async fn a_write_is_not_sent_while_a_wait_is_pending() {
        // Nobody listens there: a request that is sent is lost.
        let drive = GoogleDrive::for_tests("http://127.0.0.1:9/", Arc::new(NoTokens)).unwrap();
        let address = drive.inner.endpoints.address("drive/v3/files", &[]);
        let request = WriteRequest::json(Method::POST, address.unwrap(), &serde_json::Value::Null);
        let key = Key {
            header: HeaderValue::from_static("Bearer x"),
            issue: 1,
        };
        let sent = drive.write_once(&request, &key, 1).await;
        assert!(matches!(sent, Sent::Lost(_)));
        let until = Instant::now() + Duration::from_secs(3600);
        drive.inner.throttle.push_back(until);
        let sent = drive.write_once(&request, &key, 1).await;
        assert!(matches!(sent, Sent::SlowDown(left) if left > Duration::from_secs(1800)));
    }
}
