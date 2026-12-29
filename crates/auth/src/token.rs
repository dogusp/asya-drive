//! Requests to a token or device code endpoint, and the tokens they give.

use std::time::Duration;

use reqwest::header::{ACCEPT, CONTENT_TYPE};
use secrecy::{ExposeSecret as _, SecretString};
use serde::Deserialize;
use tokio::time::Instant;
use url::Url;
use zeroize::Zeroizing;

use crate::error::Error;
use crate::http::{self, Idempotent, Throttle, Timing};
use crate::refusal::{ErrorBody, Refusal};
use crate::secret::{AccessToken, RefreshToken, form_body, zeroizing_bytes};

/// The fields of a request whose values may stay in an error that quotes them. Every other one is
/// taken out as a secret, so that a field nobody thought of here is not shown.
const PUBLIC_FIELDS: &[&str] = &["client_id", "grant_type", "redirect_uri", "scope"];

/// The body of an answer, wiped when it is dropped.
pub type Body = Zeroizing<Vec<u8>>;

/// One of a provider's sign-in endpoints, and how it is asked.
#[derive(Clone, Copy, Debug)]
pub struct Endpoint<'a> {
    /// The client that asks ([`http::build_client`]).
    pub http: &'a reqwest::Client,
    /// The provider's fixed address.
    pub url: &'a Url,
    /// Retries and waits.
    pub timing: &'a Timing,
}

impl Endpoint<'_> {
    /// One `POST` of `form`: the body of a success, or the provider's OAuth error as data, without
    /// what was sent, but for the client id, the grant type, the scopes and the redirect. Never sent again after a transport error: an authorisation code
    /// works once.
    ///
    /// # Errors
    ///
    /// [`Error::Offline`], [`Error::Throttled`], [`Error::InvalidResponse`] for a body too large,
    /// and [`Error::Status`] for an error status without an OAuth error.
    pub async fn post<D: Refusal>(
        &self,
        form: &[(&str, &str)],
        throttle: &Throttle,
    ) -> Result<Result<Body, D>, Error> {
        let answer = self.post_with_status(form, throttle).await?;
        Ok(answer.map_err(|(_, refusal)| refusal))
    }

    /// As [`post`](Self::post), with the HTTP status a refusal came with.
    pub(crate) async fn post_with_status<D: Refusal>(
        &self,
        form: &[(&str, &str)],
        throttle: &Throttle,
    ) -> Result<Result<Body, (u16, D)>, Error> {
        let body = form_body(form);
        let response = http::send(
            || {
                self.http
                    .post(self.url.clone())
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .header(ACCEPT, "application/json")
                    .body(zeroizing_bytes(body.clone()))
            },
            Idempotent::No,
            throttle,
            self.timing,
        )
        .await?;
        let status = response.status();
        let body = http::read_body(response).await?;
        if status.is_success() {
            return Ok(Ok(body));
        }
        let secrets: Vec<&str> = form
            .iter()
            .filter(|(name, _)| !PUBLIC_FIELDS.contains(name))
            .map(|(_, value)| *value)
            .collect();
        let status = status.as_u16();
        ErrorBody::parse(&body, &secrets)
            .and_then(|body| D::read(&body, status))
            .map(|refusal| Err((status, refusal)))
            .ok_or(Error::Status { status })
    }

    /// Asks for new tokens with a refresh token (RFC 6749 §6). `client` is what names the app
    /// (`client_id`, and `client_secret` where the provider wants one), `more` what the provider
    /// takes besides (`scope`).
    ///
    /// # Errors
    ///
    /// As [`post`](Self::post).
    pub async fn refresh<D: Refusal>(
        &self,
        client: &[(&str, &str)],
        refresh_token: &RefreshToken,
        more: &[(&str, &str)],
        throttle: &Throttle,
    ) -> Result<Result<Body, D>, Error> {
        let own: &[(&str, &str)] = &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.expose_secret()),
        ];
        let form = [client, own, more].concat();
        self.post(&form, throttle).await
    }
}

/// A token endpoint answer.
#[derive(Debug)]
pub struct TokenAnswer<C> {
    /// The access token.
    pub access_token: AccessToken,
    /// The refresh token, when there is one: always at a sign-in, at a refresh only from a
    /// provider that rotates them.
    pub refresh_token: Option<RefreshToken>,
    /// When to renew the access token: ahead of its end.
    pub refresh_at: Instant,
    /// What the provider crate read from the ID token, when there is one.
    pub claims: Option<C>,
    /// Whether the access token opens what it was asked for. Always, but for an answer read with
    /// [`Fewer::Accept`]: that one still brings the account's next refresh token.
    pub grants_all: bool,
}

/// What a provider crate reads from an ID token, as far as this crate has to know it.
pub trait IdClaims {
    /// The token's `nonce`. [`Approved::exchange`](crate::Approved::exchange) compares it with the
    /// one that was sent. A provider crate whose sign-ins send none
    /// ([`Authorization::nonce`](crate::Authorization::nonce)) gives `None`.
    fn nonce(&self) -> Option<&str>;
}

/// The tokens of a finished sign-in: a refresh token and an ID token are always among them.
#[derive(Debug)]
pub struct SignedIn<C> {
    /// The access token.
    pub access_token: AccessToken,
    /// The refresh token, for the Secret Service.
    pub refresh_token: RefreshToken,
    /// When to renew the access token: ahead of its end.
    pub refresh_at: Instant,
    /// What the provider crate read from the ID token.
    pub claims: C,
}

impl<C> TokenAnswer<C> {
    /// The answer to a sign-in, refused when a refresh token or an ID token is missing.
    pub(crate) fn into_signed_in(self) -> Result<SignedIn<C>, Error> {
        Ok(SignedIn {
            access_token: self.access_token,
            refresh_token: self.refresh_token.ok_or(Error::InvalidResponse {
                reason: "the sign-in gave no refresh token",
            })?,
            refresh_at: self.refresh_at,
            claims: self.claims.ok_or(Error::InvalidResponse {
                reason: "the sign-in gave no ID token",
            })?,
        })
    }
}

/// `expires_in` and `interval` are numbers; Microsoft's older answers wrote strings.
#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum Seconds {
    Number(u64),
    Text(String),
}

impl Seconds {
    pub(crate) fn get(&self) -> Option<u64> {
        match self {
            Self::Number(n) => Some(*n),
            Self::Text(text) => text.parse().ok(),
        }
    }
}

#[derive(Deserialize)]
struct RawTokenAnswer {
    token_type: String,
    #[serde(default)]
    scope: Option<String>,
    expires_in: Seconds,
    access_token: SecretString,
    #[serde(default)]
    refresh_token: Option<SecretString>,
    #[serde(default)]
    id_token: Option<SecretString>,
}

/// What to do with a token that grants fewer scopes than Asya Drive needs. A user can leave
/// permissions out on Google's page, and an organisation can take them away.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fewer {
    /// [`Error::PermissionsNotGranted`], and nothing of the answer is used.
    Refuse,
    /// [`TokenAnswer::grants_all`] says so.
    Accept,
}

/// Parses a token endpoint success answer: a `Bearer` token, its lifetime, the scopes granted,
/// the refresh token and the ID token's claims.
///
/// `missing` gives the needed scopes that are not in the granted ones (`scope`, separated by
/// spaces). An answer without `scope` grants what was asked (RFC 6749 §5.1). `claims` reads and
/// checks the ID token ([`id_token_claims`](crate::id_token_claims)).
///
/// # Errors
///
/// [`Error::InvalidResponse`], [`Error::PermissionsNotGranted`], and those of `claims`.
pub fn parse_token_answer<C>(
    body: &[u8],
    missing: impl FnOnce(&str) -> Vec<&'static str>,
    fewer: Fewer,
    claims: impl FnOnce(&str) -> Result<C, Error>,
) -> Result<TokenAnswer<C>, Error> {
    let invalid = |reason| Error::InvalidResponse { reason };
    let raw: RawTokenAnswer =
        serde_json::from_slice(body).map_err(|_| invalid("the token answer is not valid"))?;
    if !raw.token_type.eq_ignore_ascii_case("bearer") {
        return Err(invalid("the token is not a bearer token"));
    }
    if raw.access_token.expose_secret().is_empty() {
        return Err(invalid("the access token is empty"));
    }
    let missing = raw.scope.as_deref().map_or_else(Vec::new, missing);
    let grants_all = missing.is_empty();
    if !grants_all && fewer == Fewer::Refuse {
        return Err(Error::PermissionsNotGranted { missing });
    }
    let lifetime = Duration::from_secs(
        raw.expires_in
            .get()
            .ok_or(invalid("the token lifetime is not a number"))?
            .min(24 * 3600),
    );
    // Renew ahead of expiry: five minutes before, or halfway for short lifetimes.
    let margin = (lifetime / 2).min(Duration::from_secs(300));
    let claims = match &raw.id_token {
        Some(token) => Some(claims(token.expose_secret())?),
        None => None,
    };
    Ok(TokenAnswer {
        access_token: AccessToken::from_secret(raw.access_token),
        refresh_token: raw
            .refresh_token
            .filter(|token| !token.expose_secret().is_empty())
            .map(RefreshToken::from_secret),
        refresh_at: Instant::now() + lifetime.saturating_sub(margin),
        claims,
        grants_all,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn parse(body: &serde_json::Value, fewer: Fewer) -> Result<TokenAnswer<String>, Error> {
        parse_token_answer(
            body.to_string().as_bytes(),
            |granted| {
                ["files"]
                    .into_iter()
                    .filter(|needed| !granted.split_ascii_whitespace().any(|one| one == *needed))
                    .collect()
            },
            fewer,
            |token| Ok(token.to_owned()),
        )
    }

    fn answer() -> serde_json::Value {
        serde_json::json!({
            "token_type": "Bearer",
            "scope": "openid files",
            "expires_in": 3599,
            "access_token": "fake-access",
            "refresh_token": "fake-refresh",
            "id_token": "fake-id",
        })
    }

    fn with(field: &str, value: serde_json::Value) -> serde_json::Value {
        let mut body = answer();
        body[field] = value;
        body
    }

    #[test]
    fn an_answer_gives_its_tokens_and_claims() {
        let read = parse(&answer(), Fewer::Refuse).unwrap();
        assert_eq!(read.access_token.expose_secret(), "fake-access");
        assert_eq!(read.refresh_token.unwrap().expose_secret(), "fake-refresh");
        assert_eq!(read.claims.as_deref(), Some("fake-id"));
        assert!(read.grants_all);
        let left = read.refresh_at - Instant::now();
        assert!(left > Duration::from_secs(3200) && left <= Duration::from_secs(3299));

        let mut bare = answer();
        for field in ["scope", "refresh_token", "id_token"] {
            bare.as_object_mut().unwrap().remove(field);
        }
        let read = parse(&bare, Fewer::Refuse).unwrap();
        assert!(read.refresh_token.is_none() && read.claims.is_none() && read.grants_all);
        let empty = parse(&with("refresh_token", "".into()), Fewer::Refuse).unwrap();
        assert!(empty.refresh_token.is_none());
    }

    #[test]
    fn a_sign_in_needs_a_refresh_token_and_an_id_token() {
        let signed_in = |body: &serde_json::Value| {
            parse(body, Fewer::Refuse).and_then(TokenAnswer::into_signed_in)
        };
        assert_eq!(signed_in(&answer()).unwrap().claims, "fake-id");
        for (field, why) in [
            ("refresh_token", "the sign-in gave no refresh token"),
            ("id_token", "the sign-in gave no ID token"),
        ] {
            assert!(
                matches!(
                    signed_in(&with(field, serde_json::Value::Null)),
                    Err(Error::InvalidResponse { reason }) if reason == why
                ),
                "{field}"
            );
        }
    }

    #[test]
    fn a_short_lifetime_is_renewed_halfway_and_a_long_one_is_cut() {
        let left = |seconds: serde_json::Value| {
            parse(&with("expires_in", seconds), Fewer::Refuse)
                .unwrap()
                .refresh_at
                - Instant::now()
        };
        assert!(left(60.into()) <= Duration::from_secs(30));
        assert!(left("60".into()) <= Duration::from_secs(30));
        assert!(left(u64::MAX.into()) <= Duration::from_secs(24 * 3600));
    }

    #[test]
    fn fewer_scopes_are_refused_or_told() {
        let fewer = with("scope", "openid".into());
        assert!(matches!(
            parse(&fewer, Fewer::Refuse),
            Err(Error::PermissionsNotGranted { missing }) if missing == ["files"]
        ));
        let read = parse(&fewer, Fewer::Accept).unwrap();
        assert!(!read.grants_all && read.refresh_token.is_some());
    }

    #[test]
    fn anything_but_a_bearer_token_with_a_lifetime_is_refused() {
        for (field, value) in [
            ("token_type", "MAC".into()),
            ("access_token", "".into()),
            ("access_token", serde_json::Value::Null),
            ("expires_in", "soon".into()),
        ] {
            assert!(
                matches!(
                    parse(&with(field, value), Fewer::Refuse),
                    Err(Error::InvalidResponse { .. })
                ),
                "{field}"
            );
        }
    }

    #[test]
    fn a_bad_id_token_spoils_the_answer() {
        let result = parse_token_answer::<()>(
            answer().to_string().as_bytes(),
            |_| Vec::new(),
            Fewer::Accept,
            |_| Err(Error::InvalidResponse { reason: "no" }),
        );
        assert!(matches!(
            result,
            Err(Error::InvalidResponse { reason: "no" })
        ));
    }

    proptest! {
        #[test]
        fn parsing_never_panics(body in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_token_answer(&body, |_| Vec::new(), Fewer::Refuse, |_| Ok(()));
        }
    }
}
