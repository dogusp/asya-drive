//! The device code flow (RFC 8628), for a machine without a browser and a provider that offers it
//! for the scopes Asya Drive needs. Google does not (ARCHITECTURE §5).

use std::fmt;
use std::time::Duration;

use secrecy::{ExposeSecret as _, SecretString};
use serde::Deserialize;
use tokio::time::Instant;
use url::Url;

use crate::cancel::{CancelHandle, CancelWaiter, cancel_pair};
use crate::error::Error;
use crate::http::{Throttle, Timing};
use crate::refusal::Refusal;
use crate::secret::DeviceCode;
use crate::token::{Endpoint, Seconds, SignedIn, TokenAnswer};

/// The longest a device code may stay valid, whatever the answer says.
const MAX_DEVICE_CODE_LIFETIME: Duration = Duration::from_secs(30 * 60);

/// Device code polling, in the provider's seconds ([`Timing::poll_second`]): the interval when the
/// answer gives none (RFC 8628 §3.2), the shortest and longest interval used whatever it says, and
/// what `slow_down` adds (RFC 8628 §3.5).
const DEFAULT_POLL_SECONDS: u32 = 5;
const MIN_POLL_SECONDS: u32 = 1;
const MAX_POLL_SECONDS: u32 = 60;
const SLOW_DOWN_SECONDS: u32 = 5;

/// How long after the code's end an answer already on its way is still waited for, in the
/// provider's seconds.
const GRACE_SECONDS: u32 = 10;

/// The addresses a provider may send the user to with a device code.
#[derive(Clone, Copy, Debug)]
pub struct VerificationAddresses {
    /// Host and exact path of each. Nothing else is shown to the user, not even another path on
    /// the same host.
    pub known: &'static [(&'static str, &'static str)],
    /// The reason given when the provider's answer names another one, a fixed sentence.
    pub refusal: &'static str,
}

impl VerificationAddresses {
    /// `address`, only if it is exactly one of the known ones: `https`, a known host and path, no
    /// user name, password, port, query or fragment (ARCHITECTURE §5: device codes are what
    /// phishing abuses, and the address is shown for the user to type).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidResponse`] for any other.
    pub fn check(&self, address: &str) -> Result<Url, Error> {
        let url = Url::parse(address).map_err(|_| Error::InvalidResponse {
            reason: "the verification address is not valid",
        })?;
        let known = match url.host() {
            Some(url::Host::Domain(host)) => self
                .known
                .iter()
                .any(|&(known_host, path)| host == known_host && url.path() == path),
            _ => false,
        };
        if url.scheme() != "https"
            || !known
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
        {
            return Err(Error::InvalidResponse {
                reason: self.refusal,
            });
        }
        Ok(url)
    }
}

/// A device code sign-in in progress: the user enters [`user_code`](Self::user_code) at
/// [`verification_uri`](Self::verification_uri) on any device.
pub struct DeviceAttempt {
    device_code: DeviceCode,
    user_code: String,
    verification_uri: Url,
    expires_at: Instant,
    interval: Duration,
    cancel: CancelHandle,
    waiter: CancelWaiter,
    throttle: Throttle,
}

/// Without the codes: whoever reads the user code in a log could enter it as themselves.
impl fmt::Debug for DeviceAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceAttempt")
            .field("verification_uri", &self.verification_uri.as_str())
            .finish_non_exhaustive()
    }
}

impl DeviceAttempt {
    /// Asks the device code `endpoint` for a code with `form` (`client_id` and `scope`). The
    /// verification address is taken only after it was checked against `addresses`.
    ///
    /// # Errors
    ///
    /// As [`Endpoint::post`]; [`Error::InvalidResponse`] for an unknown verification address.
    pub async fn start<D: Refusal>(
        endpoint: &Endpoint<'_>,
        form: &[(&str, &str)],
        addresses: &VerificationAddresses,
    ) -> Result<Result<Self, D>, Error> {
        let throttle = Throttle::default();
        let body = match endpoint.post(form, &throttle).await? {
            Ok(body) => body,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let parsed = parse_device_code_answer(&body, addresses)?;
        let interval = endpoint.timing.poll_second
            * parsed
                .interval_seconds
                .clamp(MIN_POLL_SECONDS, MAX_POLL_SECONDS);
        let (cancel, waiter) = cancel_pair();
        Ok(Ok(Self {
            device_code: parsed.device_code,
            user_code: parsed.user_code,
            verification_uri: parsed.verification_uri,
            expires_at: Instant::now() + parsed.expires_in,
            interval,
            cancel,
            waiter,
            throttle,
        }))
    }

    /// The code the user types on the provider's page.
    #[must_use]
    pub fn user_code(&self) -> &str {
        &self.user_code
    }

    /// The provider's verification address, checked.
    #[must_use]
    pub fn verification_uri(&self) -> &str {
        self.verification_uri.as_str()
    }

    /// How long the code stays valid from now.
    #[must_use]
    pub fn expires_in(&self) -> Duration {
        self.expires_at.saturating_duration_since(Instant::now())
    }

    /// A handle that cancels this attempt from elsewhere.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    /// Polls the token `endpoint` until the user signed in, declined, or the code expired (RFC 8628
    /// §3.4, §3.5: `authorization_pending` waits, `slow_down` adds 5 seconds to the interval).
    ///
    /// A poll that fails for a moment is not the end of the sign-in: the user may be signing in on
    /// a phone while this computer's network comes and goes. After no answer, a request to wait, a
    /// `408`, a `5xx`, `temporarily_unavailable` or `server_error` the polling goes on, 5 seconds
    /// slower each time and not before the provider said. Asking again is safe: if the lost answer
    /// had the tokens, the code is used up and the next poll is refused.
    ///
    /// The code's lifetime ends it all, also a poll that hangs or waits: an answer on its way gets
    /// 10 seconds more.
    ///
    /// `client` is what names the app, `parse` reads the tokens
    /// ([`parse_token_answer`](crate::parse_token_answer)). `Ok(Err(_))` is the provider's
    /// refusal, for the caller to tell a user who declined from everything else.
    ///
    /// # Errors
    ///
    /// [`Error::TimedOut`] when the code expired, [`Error::Aborted`] when cancelled,
    /// [`Error::InvalidResponse`] when the refresh token or the ID token is missing or the answer is
    /// too large, [`Error::Status`] for an error status that is not for a moment and has no OAuth
    /// error, and those of `parse`.
    pub async fn finish<C, D: Refusal, E: From<Error>>(
        self,
        endpoint: &Endpoint<'_>,
        client: &[(&str, &str)],
        parse: impl Fn(&[u8]) -> Result<TokenAnswer<C>, E>,
    ) -> Result<Result<SignedIn<C>, D>, E> {
        let Self {
            device_code,
            expires_at,
            mut interval,
            mut waiter,
            throttle,
            ..
        } = self;
        let own: &[(&str, &str)] = &[
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("device_code", device_code.expose_secret()),
        ];
        let form = [client, own].concat();
        let last_answer = expires_at + endpoint.timing.poll_second * GRACE_SECONDS;
        let mut asked_to_wait = Duration::ZERO;
        loop {
            // Not past the code's end, however long the provider asked to wait.
            let left = expires_at.saturating_duration_since(Instant::now());
            tokio::select! {
                () = tokio::time::sleep(interval.max(asked_to_wait).min(left)) => {}
                () = waiter.cancelled() => return Err(Error::Aborted.into()),
            }
            if Instant::now() >= expires_at {
                return Err(Error::TimedOut.into());
            }
            asked_to_wait = Duration::ZERO;
            let answer = tokio::select! {
                answer = endpoint.post_with_status::<D>(&form, &throttle) => answer,
                () = waiter.cancelled() => return Err(Error::Aborted.into()),
                () = tokio::time::sleep_until(last_answer) => return Err(Error::TimedOut.into()),
            };
            let answer = match answer {
                Ok(answer) => answer,
                Err(error) if is_for_a_moment(&error) => {
                    tracing::debug!(%error, "a device code poll failed; polling on");
                    if let Error::Throttled {
                        retry_after: Some(wait),
                    } = error
                    {
                        asked_to_wait = wait;
                    }
                    interval = slowed_down(interval, endpoint.timing);
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            match answer {
                Ok(body) => return Ok(Ok(parse(&body)?.into_signed_in()?)),
                Err((status, refusal)) => match refusal.code() {
                    "authorization_pending" => {}
                    "slow_down" | "temporarily_unavailable" | "server_error" => {
                        interval = slowed_down(interval, endpoint.timing);
                    }
                    _ if is_momentary_status(status) => {
                        interval = slowed_down(interval, endpoint.timing);
                    }
                    _ => return Ok(Err(refusal)),
                },
            }
        }
    }
}

/// Whether a poll that failed with `error` may do better a little later.
fn is_for_a_moment(error: &Error) -> bool {
    match error {
        Error::Offline { .. } | Error::Throttled { .. } => true,
        Error::Status { status } => is_momentary_status(*status),
        _ => false,
    }
}

/// `408` and every `5xx`: the server's trouble, not an answer about the sign-in.
fn is_momentary_status(status: u16) -> bool {
    status == 408 || (500..600).contains(&status)
}

/// The poll interval after a `slow_down` or a failed poll: 5 (of the provider's) seconds longer, at
/// most 60.
fn slowed_down(interval: Duration, timing: &Timing) -> Duration {
    (interval + timing.poll_second * SLOW_DOWN_SECONDS).min(timing.poll_second * MAX_POLL_SECONDS)
}

#[derive(Deserialize)]
struct RawDeviceCode {
    device_code: SecretString,
    user_code: String,
    #[serde(default)]
    verification_uri: Option<String>,
    #[serde(default)]
    verification_url: Option<String>,
    expires_in: Seconds,
    #[serde(default)]
    interval: Option<Seconds>,
}

pub(crate) struct DeviceCodeAnswer {
    device_code: DeviceCode,
    user_code: String,
    verification_uri: Url,
    expires_in: Duration,
    interval_seconds: u32,
}

/// Parses the device code endpoint's answer. The provider's own `message` is not used: the
/// caller words the instruction itself, with the checked address and code.
pub(crate) fn parse_device_code_answer(
    body: &[u8],
    addresses: &VerificationAddresses,
) -> Result<DeviceCodeAnswer, Error> {
    let invalid = |reason| Error::InvalidResponse { reason };
    let raw: RawDeviceCode =
        serde_json::from_slice(body).map_err(|_| invalid("the device code answer is not valid"))?;
    if raw.device_code.expose_secret().is_empty() {
        return Err(invalid("the device code is empty"));
    }
    if raw.user_code.is_empty()
        || raw.user_code.len() > 32
        || !raw
            .user_code
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        return Err(invalid("the user code is not a code"));
    }
    let address = raw
        .verification_uri
        .or(raw.verification_url)
        .ok_or(invalid(
            "the device code answer has no verification address",
        ))?;
    let verification_uri = addresses.check(&address)?;
    let expires_in = Duration::from_secs(
        raw.expires_in
            .get()
            .ok_or(invalid("the device code lifetime is not a number"))?,
    )
    .min(MAX_DEVICE_CODE_LIFETIME);
    let interval_seconds = raw
        .interval
        .and_then(|i| i.get())
        .map_or(DEFAULT_POLL_SECONDS, |seconds| {
            u32::try_from(seconds).unwrap_or(u32::MAX)
        });
    Ok(DeviceCodeAnswer {
        device_code: DeviceCode::from_secret(raw.device_code),
        user_code: raw.user_code,
        verification_uri,
        expires_in,
        interval_seconds,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const ADDRESSES: VerificationAddresses = VerificationAddresses {
        known: &[("sign-in.example", "/device")],
        refusal: "another address",
    };

    #[test]
    fn only_the_known_address_is_shown() {
        for good in [
            "https://sign-in.example/device",
            "https://SIGN-IN.example/device",
            "https://sign-in.example:443/device",
        ] {
            assert!(ADDRESSES.check(good).is_ok(), "{good}");
        }
        for bad in [
            "http://sign-in.example/device",
            "https://sign-in.example/device/",
            "https://sign-in.example/other",
            "https://sign-in.example/device?code=ABCD",
            "https://sign-in.example/device#x",
            "https://user@sign-in.example/device",
            "https://:word@sign-in.example/device",
            "https://sign-in.example:8443/device",
            "https://sign-in.example./device",
            "https://sign-in.example.evil.example/device",
            "https://192.0.2.1/device",
        ] {
            assert!(
                matches!(
                    ADDRESSES.check(bad),
                    Err(Error::InvalidResponse {
                        reason: "another address"
                    })
                ),
                "{bad}"
            );
        }
        assert!(ADDRESSES.check("").is_err());
    }

    #[test]
    fn slow_down_adds_five_seconds_up_to_a_minute() {
        let timing = Timing::PRODUCTION;
        let mut interval = Duration::from_secs(5);
        let mut seen = Vec::new();
        for _ in 0..13 {
            interval = slowed_down(interval, &timing);
            seen.push(interval.as_secs());
        }
        assert_eq!(seen, [10, 15, 20, 25, 30, 35, 40, 45, 50, 55, 60, 60, 60]);
    }

    #[test]
    fn only_failures_for_a_moment_are_polled_past() {
        for (status, goes_on) in [
            (400, false),
            (401, false),
            (404, false),
            (408, true),
            (499, false),
            (500, true),
            (502, true),
            (504, true),
            (599, true),
        ] {
            assert_eq!(
                is_for_a_moment(&Error::Status { status }),
                goes_on,
                "{status}"
            );
        }
        assert!(is_for_a_moment(&Error::Throttled { retry_after: None }));
        for ends in [
            Error::Aborted,
            Error::TimedOut,
            Error::InvalidResponse { reason: "fake" },
        ] {
            assert!(!is_for_a_moment(&ends), "{ends:?}");
        }
    }

    fn parse(fields: &str) -> Result<DeviceCodeAnswer, Error> {
        let body = format!(
            r#"{{"device_code":"fake","user_code":"FAKE-1234","verification_uri":"https://sign-in.example/device"{fields}}}"#
        );
        parse_device_code_answer(body.as_bytes(), &ADDRESSES)
    }

    #[test]
    fn device_code_intervals_are_kept_between_one_second_and_a_minute() {
        let answer = |interval: &str| {
            parse(&format!(r#","expires_in":900{interval}"#))
                .unwrap_or_else(|error| panic!("{error}"))
                .interval_seconds
                .clamp(MIN_POLL_SECONDS, MAX_POLL_SECONDS)
        };
        assert_eq!(answer(""), 5);
        assert_eq!(answer(r#","interval":0"#), 1);
        assert_eq!(answer(r#","interval":"7""#), 7);
        assert_eq!(answer(r#","interval":86400"#), 60);
        assert_eq!(answer(r#","interval":99999999999"#), 60);
    }

    #[test]
    fn a_code_never_lives_longer_than_half_an_hour() {
        let lifetime = |seconds: &str| {
            parse(&format!(r#","expires_in":{seconds}"#))
                .map(|answer| answer.expires_in)
                .ok()
        };
        assert_eq!(lifetime("900"), Some(Duration::from_secs(900)));
        assert_eq!(lifetime("99999999"), Some(MAX_DEVICE_CODE_LIFETIME));
        assert_eq!(lifetime(r#""soon""#), None);
    }

    #[test]
    fn a_user_code_is_letters_digits_and_hyphens() {
        let long = "A".repeat(33);
        for bad in ["", "AB CD", "<b>", long.as_str()] {
            let body = serde_json::json!({
                "device_code": "fake",
                "user_code": bad,
                "verification_url": "https://sign-in.example/device",
                "expires_in": 900,
            });
            assert!(
                parse_device_code_answer(body.to_string().as_bytes(), &ADDRESSES).is_err(),
                "{bad}"
            );
        }
    }

    proptest! {
        #[test]
        fn parsing_never_panics(body in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_device_code_answer(&body, &ADDRESSES);
        }
    }
}
