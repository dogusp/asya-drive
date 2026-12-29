//! Signing in at Google with a client id of the user's own: the flow for desktop apps, through the
//! system browser, with PKCE and a redirect to this computer
//! (<https://developers.google.com/identity/protocols/oauth2/native-app>).
//!
//! `asya-drive-auth` does the work and its checks. Here is what is Google's: the form of a client id
//! and its secret, the addresses, what is asked for, the ID token's claims, and what each refusal
//! means. ARCHITECTURE §5 ("Google sign-in") has the reasons.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use asya_drive_auth::{
    AccessToken, Approved, Authorization, BrowserAttempt, CancelHandle, ClientSecret, Endpoint,
    Fewer, IdClaims, LoopbackHost, OAuthError, PastedRedirect, RefreshFailure, RefreshToken,
    SignInUrl, TokenAnswer, id_token_claims, is_final, parse_token_answer, usable_login_hint,
};
use serde::Deserialize;
use tokio::time::Instant;

use crate::endpoints::Endpoints;
use crate::error::{ClientProblem, Error, Expiry, ProviderDetails};
use crate::http::{self, Throttle};

/// The permission a sync folder needs: all of the user's Drive.
const DRIVE: &str = "https://www.googleapis.com/auth/drive";

/// What every sign-in asks for: who it is (`openid`, `email`) and [`DRIVE`].
const SCOPES: &str = "openid email https://www.googleapis.com/auth/drive";

/// How every client id of Google's ends.
const CLIENT_ID_END: &str = ".apps.googleusercontent.com";

/// How a client secret made today begins. Google does not document it, and older secrets do not
/// have it, so it only tells which of the two was put in the wrong field.
const SECRET_START: &str = "GOCSPX-";

/// The longest client id or client secret taken.
const MAX_CREDENTIAL: usize = 255;

/// The two forms of Google's name in an ID token.
const ISSUERS: [&str; 2] = ["https://accounts.google.com", "accounts.google.com"];

/// Refusals of the token endpoint that pass by themselves, besides OAuth's own. Google documents
/// this one for device codes alone; were it to come here, it must not sign the user out.
const TEMPORARY: &[&str] = &["rate_limit_exceeded"];

/// How long a refresh token works that belongs to a project in "Testing".
const TESTING: Duration = Duration::from_secs(7 * 24 * 3600);

/// How long after that a refusal is still put down to it: the computer may have been off.
const TESTING_NOTICED: Duration = Duration::from_secs(7 * 24 * 3600);

/// How far the clocks of this computer and of Google may be apart.
const CLOCKS: Duration = Duration::from_secs(3600);

/// The id of the user's own client in Google's console, checked for its form alone. It is no secret.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ClientId(String);

/// Why a text is not a client id.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidClientId {
    /// There is nothing in it.
    #[error("the client ID is empty")]
    Empty,
    /// It is a client secret: the two fields were mixed up.
    #[error("this is a client secret, not a client ID")]
    IsTheSecret,
    /// It has quotation marks around it, as in the file Google offers for download.
    #[error("the client ID has quotation marks around it")]
    Quoted,
    /// It does not end as Google's do: a part of one, or a project's name.
    #[error("a client ID of Google's ends with .apps.googleusercontent.com")]
    NotGoogles,
    /// It has characters no client id has (a space, a slash), or is too long.
    #[error("the client ID has characters that do not belong in it")]
    Malformed,
}

impl ClientId {
    /// Takes `text` as it was pasted, without the white space around it.
    ///
    /// # Errors
    ///
    /// [`InvalidClientId`]. Whether Google knows the id shows only on Google's page.
    pub fn parse(text: &str) -> Result<Self, InvalidClientId> {
        let text = text.trim();
        if text.is_empty() {
            return Err(InvalidClientId::Empty);
        }
        if is_quoted(text) {
            return Err(InvalidClientId::Quoted);
        }
        if text.starts_with(SECRET_START) {
            return Err(InvalidClientId::IsTheSecret);
        }
        let own = text
            .strip_suffix(CLIENT_ID_END)
            .ok_or(InvalidClientId::NotGoogles)?;
        let is_formed = !own.is_empty()
            && text.len() <= MAX_CREDENTIAL
            && own
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        if is_formed {
            Ok(Self(text.to_owned()))
        } else {
            Err(InvalidClientId::Malformed)
        }
    }

    /// The id, to be shown and stored.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a text is not a client secret. It never holds the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InvalidClientSecret {
    /// There is nothing in it.
    #[error("the client secret is empty")]
    Empty,
    /// It has quotation marks around it, as in the file Google offers for download. No secret of
    /// Google's is known to begin or end with one.
    #[error("the client secret has quotation marks around it")]
    Quoted,
    /// It is a client id: the two fields were mixed up.
    #[error("this is a client ID, not a client secret")]
    IsTheId,
    /// It has stars in it: Google's console shows a secret whole only when it is made, and hides
    /// most of it afterwards.
    #[error("this is a client secret with a part of it hidden")]
    Hidden,
    /// It has characters no client secret has (a space, a line break), or is too long.
    #[error("the client secret has characters that do not belong in it")]
    Malformed,
}

/// Takes a client secret as it was pasted, without the white space around it.
///
/// # Errors
///
/// [`InvalidClientSecret`]. Whether it is the right one shows only when a code is exchanged
/// ([`ClientProblem::WrongSecret`]).
pub fn parse_client_secret(text: &str) -> Result<ClientSecret, InvalidClientSecret> {
    let text = text.trim();
    if text.is_empty() {
        Err(InvalidClientSecret::Empty)
    } else if is_quoted(text) {
        Err(InvalidClientSecret::Quoted)
    } else if text.ends_with(CLIENT_ID_END) {
        Err(InvalidClientSecret::IsTheId)
    } else if text.contains(['*', '\u{2022}']) {
        Err(InvalidClientSecret::Hidden)
    } else if text.len() > MAX_CREDENTIAL || !text.bytes().all(|byte| byte.is_ascii_graphic()) {
        Err(InvalidClientSecret::Malformed)
    } else {
        Ok(ClientSecret::new(text.to_owned()))
    }
}

/// Whether `text` begins or ends with a quotation mark of any kind.
fn is_quoted(text: &str) -> bool {
    let marks = [
        '"', '\'', '`', '\u{2018}', '\u{2019}', '\u{201c}', '\u{201d}', '\u{201e}', '\u{ab}',
        '\u{bb}',
    ];
    text.starts_with(marks) || text.ends_with(marks)
}

/// The user's own client: what every sign-in and every refresh names. Cheap to clone.
#[derive(Clone)]
pub struct GoogleClient {
    inner: Arc<Inner>,
}

struct Inner {
    http: reqwest::Client,
    endpoints: Endpoints,
    id: ClientId,
    secret: ClientSecret,
}

impl fmt::Debug for GoogleClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleClient")
            .field("id", &self.inner.id)
            .finish_non_exhaustive()
    }
}

/// Where an OAuth error came from: the same code can mean different things.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Redirect,
    Exchange,
    Refresh,
}

impl GoogleClient {
    /// The client `id` with its secret. Nothing is asked yet.
    ///
    /// # Errors
    ///
    /// [`Error::Local`] when the HTTPS client cannot be set up.
    pub fn new(id: ClientId, secret: ClientSecret) -> Result<Self, Error> {
        Self::at(Endpoints::google()?, id, secret)
    }

    /// As [`new`](Self::new), but at a fake server on this computer (`http://127.0.0.1:41234/`).
    ///
    /// # Errors
    ///
    /// As [`new`](Self::new), and [`Error::InvalidResponse`] when `base` is not plain HTTP to a
    /// loopback address.
    #[cfg(feature = "test-endpoints")]
    #[doc(hidden)]
    pub fn for_tests(base: &str, id: ClientId, secret: ClientSecret) -> Result<Self, Error> {
        Self::at(Endpoints::for_tests(base)?, id, secret)
    }

    fn at(endpoints: Endpoints, id: ClientId, secret: ClientSecret) -> Result<Self, Error> {
        Ok(Self {
            inner: Arc::new(Inner {
                http: http::build_client(&endpoints)?,
                endpoints,
                id,
                secret,
            }),
        })
    }

    /// The client's id. Store it with the account: a refresh token works with this one alone.
    #[must_use]
    pub fn id(&self) -> &ClientId {
        &self.inner.id
    }

    /// Opens the listener for the redirect and builds the address the user opens. `login_hint` is the
    /// e-mail address of an account that signs in again; without one Google shows its list of
    /// accounts.
    ///
    /// Google shows its consent page every time: it gives a refresh token only then.
    ///
    /// # Errors
    ///
    /// [`Error::Local`] when no port can be opened or there are no random numbers.
    pub async fn start_sign_in(&self, login_hint: Option<&str>) -> Result<BrowserSignIn, Error> {
        let mut more = vec![("access_type", "offline")];
        match usable_login_hint(login_hint) {
            Some(hint) => more.extend([("prompt", "consent"), ("login_hint", hint)]),
            None => more.push(("prompt", "select_account consent")),
        }
        let attempt = BrowserAttempt::start(&Authorization {
            provider: "Google",
            address: &self.inner.endpoints.authorize,
            client_id: self.inner.id.as_str(),
            scope: SCOPES,
            response_mode: None,
            redirect: LoopbackHost::Ipv4,
            nonce: true,
            more: &more,
        })
        .await?;
        Ok(BrowserSignIn {
            client: self.clone(),
            attempt,
        })
    }

    fn endpoint(&self) -> Endpoint<'_> {
        Endpoint {
            http: &self.inner.http,
            url: &self.inner.endpoints.token,
            timing: &self.inner.endpoints.timing.retry,
        }
    }

    /// What names the app in a request to the token endpoint.
    fn credentials(&self) -> [(&str, &str); 2] {
        [
            ("client_id", self.inner.id.as_str()),
            ("client_secret", self.inner.secret.expose_secret()),
        ]
    }

    async fn exchange(&self, approved: &Approved) -> Result<NewSignIn, Error> {
        let mut lifetime = None;
        let answer = approved
            .exchange::<_, OAuthError, _>(&self.endpoint(), &self.credentials(), &[], |body| {
                lifetime = refresh_lifetime(body);
                parse_tokens(body, &self.inner.id)
            })
            .await?;
        let tokens = answer.map_err(|refused| classify(refused, Stage::Exchange))?;
        let at = SystemTime::now();
        Ok(NewSignIn {
            client: self.clone(),
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            refresh_at: tokens.refresh_at,
            user: tokens.claims,
            time: SignInTime {
                at,
                ends: lifetime.and_then(|lifetime| at.checked_add(lifetime)),
            },
        })
    }

    /// One refresh; `time` is when the account signed in.
    pub(crate) async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
        time: SignInTime,
    ) -> Result<TokenAnswer<GoogleUser>, RefreshFailure<Error>> {
        let answer = self
            .endpoint()
            .refresh::<OAuthError>(&self.credentials(), refresh_token, &[], throttle)
            .await;
        let refused = match answer {
            Ok(Ok(body)) => {
                return parse_tokens(&body, &self.inner.id).map_err(|error| RefreshFailure {
                    // Only a new sign-in asks for the permission again.
                    terminal: matches!(error, asya_drive_auth::Error::PermissionsNotGranted { .. }),
                    error: error.into(),
                });
            }
            Ok(Err(refused)) => refused,
            Err(error) => {
                return Err(RefreshFailure {
                    error: error.into(),
                    terminal: false,
                });
            }
        };
        if !is_final(&refused.code, refused.http_status, TEMPORARY) {
            return Err(RefreshFailure {
                error: passing(refused),
                terminal: false,
            });
        }
        let error = match (
            classify(refused, Stage::Refresh),
            time.ended(SystemTime::now()),
        ) {
            (
                Error::SignInAgain {
                    details: Some(details),
                },
                Some(because),
            ) => Error::SignInExpired { because, details },
            (error, _) => error,
        };
        Err(RefreshFailure {
            error,
            terminal: true,
        })
    }
}

/// A refusal that may be another answer in a while.
fn passing(refused: OAuthError) -> Error {
    if TEMPORARY.contains(&refused.code.as_str()) {
        Error::Throttled { retry_after: None }
    } else {
        Error::Provider {
            details: Box::new(refused.into()),
        }
    }
}

/// What a final refusal of Google's means. The code decides, never the words beside it: those are not
/// documented.
fn classify(refused: OAuthError, stage: Stage) -> Error {
    if TEMPORARY.contains(&refused.code.as_str()) {
        return passing(refused);
    }
    let problem = match refused.code.as_str() {
        // Google knew the id when it showed its page; so what is wrong afterwards is the secret.
        "invalid_client" if stage == Stage::Redirect => Some(ClientProblem::NotFound),
        "invalid_client" if stage == Stage::Exchange => Some(ClientProblem::WrongSecret),
        "invalid_client" => Some(ClientProblem::SecretReplacedOrGone),
        "deleted_client" => Some(ClientProblem::Deleted),
        "redirect_uri_mismatch" => Some(ClientProblem::WrongType),
        // Google's pages do not have it. OAuth's own meaning (RFC 6749 §4.1.2.1, §5.2) is a client
        // that may not sign in this way. One that did before is not of a wrong type.
        "unauthorized_client" if stage != Stage::Refresh => Some(ClientProblem::WrongType),
        "org_internal" => Some(ClientProblem::OutsideOrganisation),
        "client_user_mismatch" => Some(ClientProblem::OfAnotherAccount),
        _ => None,
    };
    let is = |code: &str| refused.code == code;
    let declined = stage == Stage::Redirect && is("access_denied");
    let policy = is("admin_policy_enforced");
    let ended = stage == Stage::Refresh && is("invalid_grant");
    let details = Box::new(ProviderDetails::from(refused));
    if let Some(problem) = problem {
        Error::ClientRefused { problem, details }
    } else if declined {
        Error::Declined { details }
    } else if policy {
        Error::BlockedByPolicy { details }
    } else if ended {
        Error::SignInAgain {
            details: Some(details),
        }
    } else {
        Error::Provider { details }
    }
}

/// A sign-in in progress: the listener for the redirect is open.
pub struct BrowserSignIn {
    client: GoogleClient,
    attempt: BrowserAttempt,
}

impl fmt::Debug for BrowserSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserSignIn")
            .field("client", &self.client)
            .field("attempt", &self.attempt)
            .finish()
    }
}

impl BrowserSignIn {
    /// The address to open in a browser.
    #[must_use]
    pub fn sign_in_url(&self) -> &SignInUrl {
        self.attempt.sign_in_url()
    }

    /// Cancels this sign-in from elsewhere.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        self.attempt.cancel_handle()
    }

    /// For a computer without a browser: the user opens the address on another one and pastes the
    /// address of the last page, which cannot load there ([`PastedRedirect::submit`]).
    #[must_use]
    pub fn pasted_redirect(&self) -> PastedRedirect {
        self.attempt.pasted_redirect()
    }

    /// Waits for the browser, or for the pasted address (at most 10 minutes from the start), and gets
    /// the tokens. Dropping the future, or cancelling, closes the listener.
    ///
    /// **Google shows many of its refusals on its own page and sends the browser nowhere**: this
    /// then waits until it is cancelled. [`GOOGLES_PAGE`](crate::GOOGLES_PAGE) says what the codes on
    /// that page mean, to be offered while it waits.
    ///
    /// # Errors
    ///
    /// [`Error::Declined`], [`Error::ClientRefused`], [`Error::PermissionsNotGranted`],
    /// [`Error::BlockedByPolicy`], [`Error::TimedOut`], [`Error::Aborted`], and the errors of every
    /// call.
    pub async fn finish(self) -> Result<NewSignIn, Error> {
        let Self { client, attempt } = self;
        attempt
            .finish(
                |refused| classify(refused, Stage::Redirect),
                |approved| async move { client.exchange(&approved).await },
            )
            .await
    }
}

/// A finished sign-in. For an account that signs in again, first of all
/// [`ensure_same_account`](Self::ensure_same_account). Store the refresh token, the client secret and
/// the client's id together in the Secret Service; the client's id, [`subject`](Self::subject) and [`time`](Self::time) with the account.
pub struct NewSignIn {
    pub(crate) client: GoogleClient,
    pub(crate) access_token: AccessToken,
    pub(crate) refresh_token: RefreshToken,
    pub(crate) refresh_at: Instant,
    pub(crate) user: GoogleUser,
    pub(crate) time: SignInTime,
}

impl fmt::Debug for NewSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewSignIn")
            .field("client", &self.client)
            .field("time", &self.time)
            .finish_non_exhaustive()
    }
}

impl NewSignIn {
    /// The client that signed in.
    #[must_use]
    pub fn client(&self) -> &GoogleClient {
        &self.client
    }

    /// The refresh token, for the Secret Service and nowhere else.
    #[must_use]
    pub fn refresh_token(&self) -> &RefreshToken {
        &self.refresh_token
    }

    /// Checks that this is the account whose [`subject`](Self::subject) was stored at its first
    /// sign-in. The user can pick another account on Google's page, whatever address was suggested
    /// there. Nothing of this sign-in may be stored or used for the account when it is another.
    ///
    /// # Errors
    ///
    /// [`Error::AnotherAccount`].
    pub fn ensure_same_account(&self, stored_subject: &str) -> Result<(), Error> {
        if self.user.subject == stored_subject {
            Ok(())
        } else {
            Err(Error::AnotherAccount)
        }
    }

    /// Google's id of the user (`sub`), the same whatever their e-mail address is. It is another id than the one Drive gives
    /// ([`AccountIdentity::user_id`](crate::AccountIdentity::user_id)).
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.user.subject
    }

    /// The user's e-mail address, only to be shown.
    #[must_use]
    pub fn email(&self) -> Option<&str> {
        self.user.email.as_deref()
    }

    /// When it was, and when it ends if Google said so.
    #[must_use]
    pub fn time(&self) -> SignInTime {
        self.time
    }
}

/// When an account signed in, and until when that works. Stored with the account, it tells why a
/// sign-in ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SignInTime {
    /// When the tokens were given.
    pub at: SystemTime,
    /// When the refresh token ends, if Google said so (`refresh_token_expires_in`). Google documents
    /// that for access the user gave for a limited time. A sign-in that ends can be told to the user
    /// at once.
    pub ends: Option<SystemTime>,
}

impl SignInTime {
    /// Why the sign-in will end by itself, when Google said that it will: what the user can be told
    /// as soon as they signed in. `None` when Google said nothing, which is no promise.
    #[must_use]
    pub fn will_end(self) -> Option<Expiry> {
        let lifetime = self.ends?.duration_since(self.at).unwrap_or_default();
        Some(if lifetime.abs_diff(TESTING) <= CLOCKS {
            Expiry::TestingOrTimeLimit
        } else {
            Expiry::TimeLimit
        })
    }

    /// Why a refresh token that no longer works at `now` ended by itself; `None` when nothing says
    /// that it did.
    fn ended(self, now: SystemTime) -> Option<Expiry> {
        if let Some(ends) = self.ends {
            let is_running = ends.duration_since(now).is_ok_and(|left| left > CLOCKS);
            return if is_running { None } else { self.will_end() };
        }
        let age = now.duration_since(self.at).ok()?;
        (age + CLOCKS >= TESTING && age <= TESTING + TESTING_NOTICED)
            .then_some(Expiry::TestingOrTakenBack)
    }
}

/// What this crate reads from an ID token.
pub(crate) struct GoogleUser {
    pub(crate) subject: String,
    email: Option<String>,
    nonce: Option<String>,
}

impl IdClaims for GoogleUser {
    fn nonce(&self) -> Option<&str> {
        self.nonce.as_deref()
    }
}

#[derive(Deserialize)]
struct RawClaims {
    iss: String,
    aud: String,
    sub: String,
    #[serde(default)]
    email: Option<String>,
    #[serde(default)]
    nonce: Option<String>,
}

fn parse_id_token(token: &str, client: &ClientId) -> Result<GoogleUser, asya_drive_auth::Error> {
    let invalid = |reason| asya_drive_auth::Error::InvalidResponse { reason };
    let claims: RawClaims = id_token_claims(token)?;
    if !ISSUERS.contains(&claims.iss.as_str()) {
        return Err(invalid("the ID token is not from Google"));
    }
    if claims.aud != client.as_str() {
        return Err(invalid("the ID token is for another app"));
    }
    if !is_subject(&claims.sub) {
        return Err(invalid("the ID token does not say who signed in"));
    }
    Ok(GoogleUser {
        subject: claims.sub,
        email: claims.email.filter(|email| !email.trim().is_empty()),
        nonce: claims.nonce,
    })
}

/// Google documents at most 255 ASCII characters.
pub(crate) fn is_subject(text: &str) -> bool {
    (1..=255).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_graphic())
}

pub(crate) fn parse_tokens(
    body: &[u8],
    client: &ClientId,
) -> Result<TokenAnswer<GoogleUser>, asya_drive_auth::Error> {
    // The user can leave Drive out on Google's page, and Google then gives the rest.
    let missing = |granted: &str| {
        if granted.split_ascii_whitespace().any(|scope| scope == DRIVE) {
            Vec::new()
        } else {
            vec![DRIVE]
        }
    };
    parse_token_answer(body, missing, Fewer::Refuse, |token| {
        parse_id_token(token, client)
    })
}

/// How long the refresh token in `body` works, when Google says so.
pub(crate) fn refresh_lifetime(body: &[u8]) -> Option<Duration> {
    #[derive(Deserialize)]
    struct Raw {
        refresh_token_expires_in: Option<u64>,
    }
    let raw: Raw = serde_json::from_slice(body).ok()?;
    raw.refresh_token_expires_in.map(Duration::from_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "123456789012-fakefakefake.apps.googleusercontent.com";

    #[test]
    fn a_client_id_is_checked_for_its_form() {
        for good in [ID, " 1234.apps.googleusercontent.com\n"] {
            assert_eq!(ClientId::parse(good).unwrap().as_str(), good.trim());
        }
        let long = format!("{}{CLIENT_ID_END}", "1".repeat(MAX_CREDENTIAL));
        for (bad, why) in [
            (" ", InvalidClientId::Empty),
            (
                "\"1-a.apps.googleusercontent.com\"",
                InvalidClientId::Quoted,
            ),
            ("GOCSPX-fake", InvalidClientId::IsTheSecret),
            ("my-project-1234", InvalidClientId::NotGoogles),
            ("123456789012-fakefakefake", InvalidClientId::NotGoogles),
            (CLIENT_ID_END, InvalidClientId::Malformed),
            (
                "https://x/1.apps.googleusercontent.com",
                InvalidClientId::Malformed,
            ),
            ("1 2.apps.googleusercontent.com", InvalidClientId::Malformed),
            (long.as_str(), InvalidClientId::Malformed),
        ] {
            assert_eq!(ClientId::parse(bad), Err(why), "{bad}");
        }
    }

    #[test]
    fn a_client_secret_is_checked_for_its_form() {
        for good in ["GOCSPX-fake_1", "\tolderSecretWithoutPrefix "] {
            let secret = parse_client_secret(good).unwrap();
            assert_eq!(secret.expose_secret(), good.trim());
        }
        let long = "a".repeat(MAX_CREDENTIAL + 1);
        for (bad, why) in [
            ("", InvalidClientSecret::Empty),
            ("\"GOCSPX-fake\"", InvalidClientSecret::Quoted),
            ("GOCSPX-fake'", InvalidClientSecret::Quoted),
            ("\u{201c}GOCSPX-fake\u{201d}", InvalidClientSecret::Quoted),
            (ID, InvalidClientSecret::IsTheId),
            ("****abcd", InvalidClientSecret::Hidden),
            ("\u{2022}\u{2022}abcd", InvalidClientSecret::Hidden),
            ("two words", InvalidClientSecret::Malformed),
            ("s\u{e9}cret", InvalidClientSecret::Malformed),
            (long.as_str(), InvalidClientSecret::Malformed),
        ] {
            assert_eq!(parse_client_secret(bad).unwrap_err(), why, "{bad}");
        }
    }

    #[test]
    fn each_refusal_has_its_own_meaning() {
        for (code, stage, meaning) in [
            ("access_denied", Stage::Redirect, "declined"),
            ("access_denied", Stage::Exchange, "provider_error"),
            (
                "admin_policy_enforced",
                Stage::Redirect,
                "blocked_by_policy",
            ),
            ("admin_policy_enforced", Stage::Refresh, "blocked_by_policy"),
            ("invalid_client", Stage::Redirect, "client_not_found"),
            ("invalid_client", Stage::Exchange, "client_secret_wrong"),
            (
                "invalid_client",
                Stage::Refresh,
                "client_secret_replaced_or_gone",
            ),
            ("deleted_client", Stage::Refresh, "client_deleted"),
            (
                "redirect_uri_mismatch",
                Stage::Exchange,
                "client_type_wrong",
            ),
            ("unauthorized_client", Stage::Exchange, "client_type_wrong"),
            ("unauthorized_client", Stage::Refresh, "provider_error"),
            ("org_internal", Stage::Redirect, "client_of_organisation"),
            (
                "client_user_mismatch",
                Stage::Redirect,
                "client_of_another_account",
            ),
            ("invalid_grant", Stage::Exchange, "provider_error"),
            ("invalid_grant", Stage::Refresh, "sign_in_again"),
            ("rate_limit_exceeded", Stage::Exchange, "throttled"),
            ("something_new", Stage::Refresh, "provider_error"),
        ] {
            let refused = OAuthError {
                code: code.to_owned(),
                ..OAuthError::default()
            };
            assert_eq!(classify(refused, stage).code(), meaning, "{code}");
        }
    }

    #[test]
    fn a_sign_in_that_ended_after_a_week_says_so() {
        const DAY: Duration = Duration::from_secs(24 * 3600);
        let at = SystemTime::UNIX_EPOCH + 20_000_u32 * DAY;
        let unknown = SignInTime { at, ends: None };
        for (days, ended) in [
            (0_u32, None),
            (6, None),
            (7, Some(Expiry::TestingOrTakenBack)),
            (12, Some(Expiry::TestingOrTakenBack)),
            (15, None),
        ] {
            assert_eq!(unknown.ended(at + days * DAY), ended, "{days}");
        }
        // A clock that was set back.
        assert_eq!(unknown.ended(at - DAY), None);
        assert_eq!(unknown.will_end(), None);

        let hour = Duration::from_secs(3600);
        for (lifetime, because) in [
            (30 * DAY, Expiry::TimeLimit),
            (DAY, Expiry::TimeLimit),
            (8 * DAY, Expiry::TimeLimit),
            (7 * DAY, Expiry::TestingOrTimeLimit),
            // A second less, as Google counts what remains.
            (Duration::from_secs(604_799), Expiry::TestingOrTimeLimit),
        ] {
            let known = SignInTime {
                at,
                ends: Some(at + lifetime),
            };
            assert_eq!(known.will_end(), Some(because));
            assert_eq!(known.ended(at + lifetime - 2 * hour), None);
            for later in [Duration::ZERO, 90 * DAY] {
                assert_eq!(known.ended(at + lifetime + later), Some(because));
            }
        }
    }

    #[test]
    fn the_lifetime_of_a_refresh_token_is_read_when_it_is_there() {
        let read = |body: &str| refresh_lifetime(body.as_bytes());
        assert_eq!(
            read(r#"{"refresh_token_expires_in":604799}"#),
            Some(Duration::from_secs(604_799))
        );
        for without in ["{}", r#"{"refresh_token_expires_in":-1}"#, "", "[]"] {
            assert_eq!(read(without), None, "{without}");
        }
    }
}
