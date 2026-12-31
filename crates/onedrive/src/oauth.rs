//! Microsoft sign-in: the authorisation code flow with PKCE through the system browser and a
//! loopback redirect, the device code flow, and token refresh (ARCHITECTURE §5).
//!
//! The flows are `asya-drive-auth`'s; here is what Microsoft adds to them: its addresses and
//! scopes, what its ID tokens and errors mean, and `SharePoint` as a second resource. Asya Drive is
//! a public client: no request carries a client secret.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use asya_drive_auth::{
    AccessToken, Approved, Authorization, BrowserAttempt, CancelHandle, DeviceAttempt, Endpoint,
    Fewer, LoopbackHost, PastedRedirect, RefreshFailure, RefreshToken, SignInUrl, SignedIn,
    VerificationAddresses, id_token_claims, parse_token_answer, usable_login_hint,
};
use serde::Deserialize;
use tokio::time::Instant;
use url::Url;

use crate::endpoints::Endpoints;
use crate::error::{
    Error, OAuthStage, ProviderDetails, classify_oauth_error, refresh_error_is_terminal,
};
use crate::guid::{ClientId, TenantId};
use crate::http::{self, Throttle};
use crate::sharepoint;
use crate::sites;

/// The scopes every sign-in asks for: `openid` (the ID token, whose `tid` tells personal from
/// work and school accounts and names the organisation's tenant), `profile` (the ID token's
/// `oid`, which Microsoft includes only with it), `offline_access` (a refresh token),
/// `User.Read` (`/me`) and `Files.ReadWrite.All` (own files and files shared with the user).
/// Looking for `SharePoint` sites needs one more, and large uploads to some organisations another; only
/// a sign-in of its own asks for each ([`OAuthClient::start_browser_sign_in_for_sites`],
/// [`OAuthClient::start_browser_sign_in_for_uploads`]).
pub const SCOPES: &str = "openid profile offline_access User.Read Files.ReadWrite.All";

/// The scopes the token must carry; a sign-in granting fewer is refused.
const REQUIRED_SCOPES: &[&str] = &["User.Read", "Files.ReadWrite.All"];

/// The redirect URI registered for the built-in client id, and the one a user's own app
/// registration needs ("Mobile and desktop applications"). Microsoft lets the port of a
/// loopback redirect vary, so each sign-in uses `http://localhost:{port}` with a port of its
/// own.
pub const REDIRECT_URI: &str = "http://localhost";

/// The issuer every Microsoft identity platform v2 ID token of tenant `{tid}` carries.
const ISSUER_PREFIX: &str = "https://login.microsoftonline.com/";

/// The device code verification addresses Microsoft uses, host and exact path:
/// `microsoft.com/devicelogin` for work and school accounts, `www.microsoft.com/link` for
/// personal ones, and the identity platform's own device page. Nothing else is shown to the
/// user, not even another path on the same host.
pub const VERIFICATION_ADDRESSES: &[(&str, &str)] = &[
    ("microsoft.com", "/devicelogin"),
    ("www.microsoft.com", "/devicelogin"),
    ("microsoft.com", "/link"),
    ("www.microsoft.com", "/link"),
    ("login.microsoftonline.com", "/common/oauth2/deviceauth"),
    ("login.microsoft.com", "/common/oauth2/deviceauth"),
];

/// [`VERIFICATION_ADDRESSES`] as the shared device code flow checks them.
pub(crate) const VERIFICATION: VerificationAddresses = VerificationAddresses {
    known: VERIFICATION_ADDRESSES,
    refusal: "the verification address is not one of Microsoft's",
};

/// Talks to Microsoft's sign-in endpoints for one client id. Cheap to clone; clones share one
/// HTTP client. Throttling is per account and per sign-in attempt, not per client: one
/// account's `429` never holds up another account's refresh or a new sign-in.
#[derive(Clone)]
pub struct OAuthClient {
    pub(crate) inner: Arc<OAuthInner>,
}

pub(crate) struct OAuthInner {
    pub(crate) http: reqwest::Client,
    pub(crate) endpoints: Endpoints,
    client_id: ClientId,
}

impl fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClient")
            .field("client_id", &self.inner.client_id)
            .finish_non_exhaustive()
    }
}

impl OAuthClient {
    /// A client for Microsoft's own endpoints with `client_id` (the built-in
    /// [`BUILTIN_CLIENT_ID`](crate::BUILTIN_CLIENT_ID) or the user's own).
    ///
    /// # Errors
    ///
    /// [`Error::Local`] when the TLS or HTTP client cannot be set up.
    pub fn new(client_id: ClientId) -> Result<Self, Error> {
        Self::with_endpoints(client_id, Endpoints::microsoft()?)
    }

    /// A client for a fake Microsoft server on a loopback address, for this crate's
    /// integration tests only (see [`TestEndpoints`](crate::TestEndpoints)).
    ///
    /// # Errors
    ///
    /// When an address is not plain HTTP on loopback, or the HTTP client cannot be set up.
    #[cfg(feature = "test-endpoints")]
    pub fn for_tests(
        client_id: ClientId,
        endpoints: crate::endpoints::TestEndpoints,
    ) -> Result<Self, Error> {
        Self::with_endpoints(client_id, endpoints.into_endpoints()?)
    }

    /// As [`for_tests`](Self::for_tests), with `address` (plain HTTP on loopback) standing for the
    /// `SharePoint` host named `host`: what is sent there, a token included, goes to `address`.
    ///
    /// # Errors
    ///
    /// As [`for_tests`](Self::for_tests).
    #[cfg(feature = "test-endpoints")]
    #[doc(hidden)]
    pub fn for_tests_with_sharepoint(
        client_id: ClientId,
        endpoints: crate::endpoints::TestEndpoints,
        address: &str,
        host: &str,
    ) -> Result<Self, Error> {
        let address = crate::endpoints::TestEndpoints::loopback_base(address)?;
        let mut endpoints = endpoints.into_endpoints()?;
        endpoints.sharepoint = Some((address, host.to_owned()));
        Self::with_endpoints(client_id, endpoints)
    }

    fn with_endpoints(client_id: ClientId, endpoints: Endpoints) -> Result<Self, Error> {
        Ok(Self {
            inner: Arc::new(OAuthInner {
                http: http::build_client(&endpoints)?,
                endpoints,
                client_id,
            }),
        })
    }

    /// The client id this client signs in with.
    #[must_use]
    pub fn client_id(&self) -> &ClientId {
        &self.inner.client_id
    }

    /// Starts a browser sign-in: opens the loopback listener and builds the sign-in address
    /// with a fresh PKCE verifier and `state`. The caller opens [`BrowserSignIn::sign_in_url`]
    /// in the browser (the daemon uses the OpenURI portal) and awaits
    /// [`BrowserSignIn::finish`]. The 10 minutes start now.
    ///
    /// # Errors
    ///
    /// [`Error::Local`] when no loopback port can be opened or the random number generator
    /// fails.
    pub async fn start_browser_sign_in(
        &self,
        options: &BrowserSignInOptions,
    ) -> Result<BrowserSignIn, Error> {
        self.start_browser(options, SCOPES).await
    }

    /// As [`start_browser_sign_in`](Self::start_browser_sign_in), asking also for the permission to look
    /// for `SharePoint` sites: for an account that is signed in, when the user first looks for a site
    /// (ARCHITECTURE §5, "SharePoint libraries"). Its tokens are an ordinary sign-in's. Whether the
    /// permission was given shows when it is first used ([`Error::SitesPermission`]); the
    /// account keeps its earlier sign-in until this one succeeded.
    ///
    /// # Errors
    ///
    /// As [`start_browser_sign_in`](Self::start_browser_sign_in).
    pub async fn start_browser_sign_in_for_sites(
        &self,
        options: &BrowserSignInOptions,
    ) -> Result<BrowserSignIn, Error> {
        self.start_browser(options, &sites::sign_in_scopes()).await
    }

    /// As [`start_browser_sign_in`](Self::start_browser_sign_in), asking also for `SharePoint`'s
    /// permission for uploads: for a work or school account that is signed in, when a large file needs it
    /// ([`Error::UploadPermission`] with
    /// [`UploadProblem::ConsentMissing`](crate::UploadProblem::ConsentMissing)). Its tokens are an ordinary
    /// sign-in's, for Graph. Whether the permission was given shows when the next upload needs it; the
    /// account keeps its earlier sign-in until this one succeeded, and what was agreed to before
    /// stays agreed to.
    ///
    /// # Errors
    ///
    /// As [`start_browser_sign_in`](Self::start_browser_sign_in).
    pub async fn start_browser_sign_in_for_uploads(
        &self,
        options: &BrowserSignInOptions,
    ) -> Result<BrowserSignIn, Error> {
        self.start_browser(options, &sharepoint::sign_in_scopes())
            .await
    }

    async fn start_browser(
        &self,
        options: &BrowserSignInOptions,
        scope: &str,
    ) -> Result<BrowserSignIn, Error> {
        let hint = usable_login_hint(options.login_hint.as_deref());
        let attempt = BrowserAttempt::start(&Authorization {
            provider: "Microsoft",
            address: &self.inner.endpoints.authorize,
            client_id: &self.inner.client_id.to_string(),
            scope,
            response_mode: Some("query"),
            redirect: LoopbackHost::Localhost,
            nonce: false,
            more: &[hint.map_or(("prompt", "select_account"), |hint| ("login_hint", hint))],
        })
        .await?;
        Ok(BrowserSignIn {
            oauth: self.clone(),
            attempt,
        })
    }

    /// Starts a device code sign-in (for the CLI without a browser on the machine). The
    /// verification address is returned only after its host was checked to be Microsoft's.
    ///
    /// # Errors
    ///
    /// The errors of [`Error`] for Microsoft's answer; [`Error::InvalidResponse`] when the
    /// verification address is not on a Microsoft host.
    pub async fn start_device_sign_in(&self) -> Result<DeviceSignIn, Error> {
        self.start_device(SCOPES).await
    }

    /// As [`start_browser_sign_in_for_sites`](Self::start_browser_sign_in_for_sites), with a device
    /// code.
    ///
    /// # Errors
    ///
    /// As [`start_device_sign_in`](Self::start_device_sign_in).
    pub async fn start_device_sign_in_for_sites(&self) -> Result<DeviceSignIn, Error> {
        self.start_device(&sites::sign_in_scopes()).await
    }

    /// As [`start_browser_sign_in_for_uploads`](Self::start_browser_sign_in_for_uploads), with a device
    /// code. Microsoft documents a request for the permissions of two resources for the browser's
    /// sign-in, and says nothing of it for this one (ARCHITECTURE §5, to be seen live).
    ///
    /// # Errors
    ///
    /// As [`start_device_sign_in`](Self::start_device_sign_in).
    pub async fn start_device_sign_in_for_uploads(&self) -> Result<DeviceSignIn, Error> {
        self.start_device(&sharepoint::sign_in_scopes()).await
    }

    async fn start_device(&self, scope: &str) -> Result<DeviceSignIn, Error> {
        let client_id = self.inner.client_id.to_string();
        let endpoint = self.endpoint(&self.inner.endpoints.device_code);
        let form = [("client_id", client_id.as_str()), ("scope", scope)];
        match DeviceAttempt::start(&endpoint, &form, &VERIFICATION).await? {
            Ok(attempt) => Ok(DeviceSignIn {
                oauth: self.clone(),
                attempt,
            }),
            Err(details) => Err(classify_oauth_error(details, OAuthStage::DeviceStart, None)),
        }
    }

    /// Exchanges an authorisation code with its PKCE verifier.
    async fn exchange_code(&self, approved: &Approved) -> Result<TokenSet, Error> {
        let client_id = self.inner.client_id.to_string();
        let answer = approved
            .exchange(
                &self.endpoint(&self.inner.endpoints.token),
                &[("client_id", client_id.as_str())],
                &[("scope", SCOPES)],
                |body| parse_token_response(body, &self.inner.client_id, Resource::Graph),
            )
            .await?;
        match answer {
            Ok(tokens) => Ok(self.token_set(tokens)),
            Err(details) => Err(classify_oauth_error(
                details,
                OAuthStage::CodeExchange,
                None,
            )),
        }
    }

    /// The tokens of a finished sign-in, with the client that got them.
    fn token_set(&self, tokens: SignedIn<IdClaims>) -> TokenSet {
        TokenSet {
            oauth: self.clone(),
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            refresh_at: tokens.refresh_at,
            id_claims: tokens.claims,
        }
    }

    /// Renews the tokens with a refresh token, through the account's own `throttle`. The
    /// answer's refresh token, when there is one, replaces the old one (Microsoft rotates
    /// them). `tenant` is the account's, for classifying Microsoft's errors.
    pub(crate) async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
        tenant: TenantId,
    ) -> Result<TokenAnswer, RefreshFailure<Error>> {
        let answer = self
            .refreshed(refresh_token, throttle, SCOPES, Resource::Graph)
            .await;
        match answer {
            Ok(Ok(tokens)) => Ok(tokens),
            Ok(Err(details)) => {
                let terminal = refresh_error_is_terminal(&details);
                Err(RefreshFailure {
                    error: classify_oauth_error(details, OAuthStage::Refresh, Some(tenant)),
                    terminal,
                })
            }
            Err(error) => {
                // An answer without the scopes Asya Drive needs will not get better by asking
                // again: consent was reduced, and only a new sign-in asks for it.
                let terminal = matches!(error, Error::PermissionsNotGranted { .. });
                Err(RefreshFailure { error, terminal })
            }
        }
    }

    /// A token for uploads to `host`, a `SharePoint` host, from the account's refresh token, through
    /// the account's own `throttle`. As with [`refresh`](Self::refresh), a refresh token in the
    /// answer replaces the old one. `Ok(Err(_))` is Microsoft's refusal.
    pub(crate) async fn sharepoint_token(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
        host: &str,
    ) -> Result<Result<TokenAnswer, ProviderDetails>, Error> {
        let scopes = sharepoint::scopes(host);
        self.refreshed(refresh_token, throttle, &scopes, Resource::SharePoint(host))
            .await
    }

    /// A token for looking for `SharePoint` sites, in the same way.
    pub(crate) async fn sites_token(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
    ) -> Result<Result<TokenAnswer, ProviderDetails>, Error> {
        let scopes = sites::token_scopes();
        self.refreshed(refresh_token, throttle, &scopes, Resource::Sites)
            .await
    }

    /// One refresh for `scopes`: the tokens, or Microsoft's OAuth error as data.
    async fn refreshed(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
        scopes: &str,
        resource: Resource<'_>,
    ) -> Result<Result<TokenAnswer, ProviderDetails>, Error> {
        let client_id = self.inner.client_id.to_string();
        let answer = self
            .endpoint(&self.inner.endpoints.token)
            .refresh(
                &[("client_id", client_id.as_str())],
                refresh_token,
                &[("scope", scopes)],
                throttle,
            )
            .await?;
        match answer {
            Ok(body) => parse_token_response(&body, &self.inner.client_id, resource).map(Ok),
            Err(details) => Ok(Err(details)),
        }
    }

    /// How `url`, one of Microsoft's sign-in endpoints, is asked.
    fn endpoint<'a>(&'a self, url: &'a Url) -> Endpoint<'a> {
        Endpoint {
            http: &self.inner.http,
            url,
            timing: &self.inner.endpoints.timing,
        }
    }
}

/// Options of a browser sign-in.
#[derive(Clone, Debug, Default)]
pub struct BrowserSignInOptions {
    /// The account expected to sign in (its e-mail address), when signing in again: Microsoft
    /// then offers that account first. Without one, Microsoft asks which account to use
    /// (`prompt=select_account`). A hint is a convenience, not a check: the identity is
    /// compared afterwards ([`AccountIdentity::ensure_same_account`](crate::AccountIdentity::ensure_same_account)).
    pub login_hint: Option<String>,
}

/// A browser sign-in in progress: the loopback listener is open.
pub struct BrowserSignIn {
    oauth: OAuthClient,
    attempt: BrowserAttempt,
}

impl fmt::Debug for BrowserSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserSignIn")
            .field("url", self.attempt.sign_in_url())
            .field("redirect_uri", &self.attempt.redirect_uri())
            .finish_non_exhaustive()
    }
}

impl BrowserSignIn {
    /// The address to open in the browser.
    #[must_use]
    pub fn sign_in_url(&self) -> &SignInUrl {
        self.attempt.sign_in_url()
    }

    /// The redirect URI of this attempt, `http://localhost:{port}`.
    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        self.attempt.redirect_uri()
    }

    /// A handle that cancels this attempt from elsewhere.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        self.attempt.cancel_handle()
    }

    /// The other way for the redirect to come back, for a browser on another computer: the user
    /// pastes the address it ended at ([`PastedRedirect::submit`]).
    #[must_use]
    pub fn pasted_redirect(&self) -> PastedRedirect {
        self.attempt.pasted_redirect()
    }

    /// Waits for the browser to come back (at most 10 minutes from the start), then exchanges
    /// the code. Dropping the future, or cancelling, closes the listener.
    ///
    /// # Errors
    ///
    /// [`Error::TimedOut`], [`Error::Aborted`], and Microsoft's answers as typed errors:
    /// [`Error::CancelledByUser`], [`Error::AdminConsentRequired`], [`Error::BlockedByPolicy`],
    /// [`Error::Provider`] and the others of [`Error`].
    pub async fn finish(self) -> Result<TokenSet, Error> {
        let Self { oauth, attempt } = self;
        attempt
            .finish(
                |error| classify_oauth_error(error.into(), OAuthStage::Redirect, None),
                |approved| async move { oauth.exchange_code(&approved).await },
            )
            .await
    }
}

/// A device code sign-in in progress: the user enters [`user_code`](Self::user_code) at
/// [`verification_uri`](Self::verification_uri) on any device.
pub struct DeviceSignIn {
    oauth: OAuthClient,
    attempt: DeviceAttempt,
}

/// Without the codes: whoever reads the user code in a log could enter it as themselves.
impl fmt::Debug for DeviceSignIn {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceSignIn")
            .field("verification_uri", &self.attempt.verification_uri())
            .finish_non_exhaustive()
    }
}

impl DeviceSignIn {
    /// The code the user types on Microsoft's page.
    #[must_use]
    pub fn user_code(&self) -> &str {
        self.attempt.user_code()
    }

    /// Microsoft's verification address, checked: `https` on one of Microsoft's hosts.
    #[must_use]
    pub fn verification_uri(&self) -> &str {
        self.attempt.verification_uri()
    }

    /// How long the code stays valid from now.
    #[must_use]
    pub fn expires_in(&self) -> Duration {
        self.attempt.expires_in()
    }

    /// A handle that cancels this attempt from elsewhere.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        self.attempt.cancel_handle()
    }

    /// Polls until the user signed in, declined, or the code expired (RFC 8628 §3.4, §3.5:
    /// `authorization_pending` waits, `slow_down` adds 5 seconds to the interval). A poll that
    /// fails for a moment (no answer, throttled, `408`, `5xx`, `temporarily_unavailable`,
    /// `server_error`) is not the end of the sign-in: the polling goes on, slower, until the code
    /// expires. The user may be signing in on a phone while this computer's network comes and goes.
    ///
    /// # Errors
    ///
    /// [`Error::TimedOut`] when the code expired, [`Error::CancelledByUser`] when the user
    /// declined, [`Error::Aborted`] when cancelled, and the others of [`Error`].
    pub async fn finish(self) -> Result<TokenSet, Error> {
        let Self { oauth, attempt } = self;
        let client_id = oauth.inner.client_id.to_string();
        let endpoint = oauth.endpoint(&oauth.inner.endpoints.token);
        let answer = attempt
            .finish(&endpoint, &[("client_id", client_id.as_str())], |body| {
                parse_token_response(body, &oauth.inner.client_id, Resource::Graph)
            })
            .await?;
        match answer {
            Ok(tokens) => Ok(oauth.token_set(tokens)),
            Err(details) => Err(classify_oauth_error(details, OAuthStage::DevicePoll, None)),
        }
    }
}

/// The tokens of a successful sign-in, and the client that got them: a refresh token works
/// only with the client id it was issued to, so the client goes with the tokens into the
/// [`Session`](crate::Session).
#[derive(Debug)]
pub struct TokenSet {
    pub(crate) oauth: OAuthClient,
    pub(crate) access_token: AccessToken,
    pub(crate) refresh_token: RefreshToken,
    pub(crate) refresh_at: Instant,
    pub(crate) id_claims: IdClaims,
}

impl TokenSet {
    /// The access token.
    #[must_use]
    pub fn access_token(&self) -> &AccessToken {
        &self.access_token
    }

    /// The refresh token, for the Secret Service.
    #[must_use]
    pub fn refresh_token(&self) -> &RefreshToken {
        &self.refresh_token
    }

    /// The client id the tokens were issued to, to be stored with the refresh token: a
    /// stored refresh token is used again only with this client id.
    #[must_use]
    pub fn client_id(&self) -> &ClientId {
        self.oauth.client_id()
    }

    /// The tenant the account signed in to ([`PERSONAL_ACCOUNTS_TENANT`](crate::PERSONAL_ACCOUNTS_TENANT)
    /// for personal accounts).
    #[must_use]
    pub fn tenant_id(&self) -> &TenantId {
        &self.id_claims.tenant_id
    }
}

/// A token endpoint answer, with what this crate reads from its ID token.
pub(crate) type TokenAnswer = asya_drive_auth::TokenAnswer<IdClaims>;

/// What this crate reads from the ID token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IdClaims {
    pub(crate) tenant_id: TenantId,
    /// The user's object id, lowercase. Always present for work and school accounts; a
    /// personal account's ID token may leave it out.
    pub(crate) object_id: Option<String>,
}

impl asya_drive_auth::IdClaims for IdClaims {
    /// No sign-in at Microsoft sends one ([`Authorization::nonce`]).
    fn nonce(&self) -> Option<&str> {
        None
    }
}

/// What an access token is for.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Resource<'a> {
    /// Microsoft Graph.
    Graph,
    /// Uploads to this `SharePoint` host.
    SharePoint(&'a str),
    /// Microsoft Graph, for looking for `SharePoint` sites.
    Sites,
}

impl Resource<'_> {
    /// What Asya Drive needs there and `scope`, the scopes granted, does not have.
    fn missing(self, scope: &str) -> Vec<&'static str> {
        let required: &[&'static str] = match self {
            Self::Graph => REQUIRED_SCOPES,
            Self::SharePoint(_) => &[sharepoint::PERMISSION],
            Self::Sites => &[sites::PERMISSION],
        };
        let is = |granted: &str, required: &str| match self {
            Self::Graph => scope_is(granted, required),
            Self::SharePoint(host) => sharepoint::grants(granted, host),
            // Each of these reads all sites too.
            Self::Sites => [required, "Sites.ReadWrite.All", "Sites.Manage.All"]
                .iter()
                .any(|enough| scope_is(granted, enough)),
        };
        required
            .iter()
            .copied()
            .filter(|required| !scope.split_ascii_whitespace().any(|one| is(one, required)))
            .collect()
    }
}

/// Parses a token endpoint success answer: a `Bearer` token, its lifetime, the scopes granted
/// (every one Asya Drive needs of `resource`), the refresh token and the ID token's claims.
pub(crate) fn parse_token_response(
    body: &[u8],
    client_id: &ClientId,
    resource: Resource<'_>,
) -> Result<TokenAnswer, Error> {
    // A token beside the main one that opens less still brings the account's next refresh token.
    let fewer = match resource {
        Resource::Graph => Fewer::Refuse,
        Resource::SharePoint(_) | Resource::Sites => Fewer::Accept,
    };
    Ok(parse_token_answer(
        body,
        |scope| resource.missing(scope),
        fewer,
        |token| parse_id_token(token, client_id),
    )?)
}

/// Whether a granted scope (`Files.ReadWrite.All`, or with Graph's resource prefix) is `required`.
fn scope_is(granted: &str, required: &str) -> bool {
    let bare = granted
        .rsplit_once('/')
        .map_or(granted, |(resource, scope)| {
            if resource.eq_ignore_ascii_case("https://graph.microsoft.com")
                || resource.eq_ignore_ascii_case("00000003-0000-0000-c000-000000000000")
            {
                scope
            } else {
                granted
            }
        });
    bare.eq_ignore_ascii_case(required)
}

#[derive(Deserialize)]
struct RawIdClaims {
    aud: String,
    iss: String,
    tid: String,
    #[serde(default)]
    oid: Option<String>,
}

/// Reads `tid` and `oid` from the ID token of a token endpoint answer.
///
/// The signature is not checked: the token came straight from Microsoft's token endpoint over
/// TLS in answer to this client's own request, which OpenID Connect Core §3.1.3.7 accepts in
/// place of the signature for the code flow. What is checked: the audience is this client id,
/// the tenant is a GUID, the issuer is that tenant's v2 issuer, and the object id is there for
/// a work or school account (a personal account's may be missing).
pub(crate) fn parse_id_token(
    token: &str,
    client_id: &ClientId,
) -> Result<IdClaims, asya_drive_auth::Error> {
    let invalid = |reason| asya_drive_auth::Error::InvalidResponse { reason };
    let claims: RawIdClaims = id_token_claims(token)?;
    if ClientId::parse(&claims.aud).ok() != Some(*client_id) {
        return Err(invalid("the ID token is for another app"));
    }
    let tenant_id =
        TenantId::parse(&claims.tid).map_err(|_| invalid("the ID token's tenant is not a GUID"))?;
    if claims.iss != format!("{ISSUER_PREFIX}{tenant_id}/v2.0") {
        return Err(invalid("the ID token's issuer is not Microsoft's"));
    }
    let object_id = match claims.oid {
        Some(oid)
            if !oid.is_empty()
                && oid.len() <= 64
                && oid.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') =>
        {
            Some(oid.to_ascii_lowercase())
        }
        Some(_) => return Err(invalid("the ID token's object id is not an id")),
        None if tenant_id.is_personal_accounts() => None,
        None => return Err(invalid("the ID token has no object id")),
    };
    Ok(IdClaims {
        tenant_id,
        object_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BUILTIN_CLIENT_ID;
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use proptest::prelude::*;

    const TENANT: &str = "11111111-2222-3333-4444-555555555555";

    fn jwt(claims: &serde_json::Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("{header}.{payload}.c2lnbmF0dXJl")
    }

    fn claims(tid: &str) -> serde_json::Value {
        serde_json::json!({
            "aud": BUILTIN_CLIENT_ID.to_string(),
            "iss": format!("https://login.microsoftonline.com/{tid}/v2.0"),
            "tid": tid,
            "oid": "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE",
            "ver": "2.0",
        })
    }

    #[test]
    fn id_tokens_give_their_tenant_and_object() {
        let parsed = parse_id_token(&jwt(&claims(TENANT)), &BUILTIN_CLIENT_ID).unwrap();
        assert_eq!(parsed.tenant_id.to_string(), TENANT);
        assert_eq!(
            parsed.object_id.as_deref(),
            Some("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee")
        );
    }

    #[test]
    fn a_personal_id_token_may_leave_out_the_object_id_and_a_work_one_may_not() {
        let personal = crate::PERSONAL_ACCOUNTS_TENANT.to_string();
        let mut without = claims(&personal);
        without.as_object_mut().unwrap().remove("oid");
        let parsed = parse_id_token(&jwt(&without), &BUILTIN_CLIENT_ID).unwrap();
        assert!(parsed.tenant_id.is_personal_accounts());
        assert_eq!(parsed.object_id, None);

        let mut work_without = claims(TENANT);
        work_without.as_object_mut().unwrap().remove("oid");
        assert!(parse_id_token(&jwt(&work_without), &BUILTIN_CLIENT_ID).is_err());
        let mut odd = claims(TENANT);
        odd["oid"] = "a b".into();
        assert!(parse_id_token(&jwt(&odd), &BUILTIN_CLIENT_ID).is_err());
    }

    #[test]
    fn the_scopes_ask_for_the_profile_and_everything_else_needed() {
        let scopes: Vec<&str> = SCOPES.split(' ').collect();
        assert_eq!(
            scopes,
            [
                "openid",
                "profile",
                "offline_access",
                "User.Read",
                "Files.ReadWrite.All"
            ]
        );
    }

    #[test]
    fn id_tokens_for_another_app_or_issuer_are_refused() {
        let mut other_app = claims(TENANT);
        other_app["aud"] = "1a2b3c4d-1a2b-1a2b-1a2b-1a2b3c4d5e6f".into();
        let mut other_issuer = claims(TENANT);
        other_issuer["iss"] = "https://evil.example/v2.0".into();
        let mut bad_tenant = claims(TENANT);
        bad_tenant["tid"] = "common".into();
        for token in [
            jwt(&other_app),
            jwt(&other_issuer),
            jwt(&bad_tenant),
            "not.a.jwt.at-all".to_owned(),
            "onlyone".to_owned(),
            format!("a.{}.c", "!!!"),
        ] {
            assert!(
                parse_id_token(&token, &BUILTIN_CLIENT_ID).is_err(),
                "{token}"
            );
        }
    }

    #[test]
    fn token_answers_need_bearer_and_the_scopes() {
        let id = jwt(&claims(TENANT));
        let body = serde_json::json!({
            "token_type": "Bearer",
            "scope": "https://graph.microsoft.com/Files.ReadWrite.All https://graph.microsoft.com/User.Read openid",
            "expires_in": 3599,
            "access_token": "fake-access",
            "refresh_token": "fake-refresh",
            "id_token": id,
        });
        let answer = parse_token_response(
            body.to_string().as_bytes(),
            &BUILTIN_CLIENT_ID,
            Resource::Graph,
        )
        .unwrap();
        assert_eq!(answer.access_token.expose_secret(), "fake-access");
        assert!(answer.refresh_at > Instant::now() + Duration::from_secs(3000));

        let mut fewer = body.clone();
        fewer["scope"] = "User.Read openid".into();
        assert!(matches!(
            parse_token_response(fewer.to_string().as_bytes(), &BUILTIN_CLIENT_ID, Resource::Graph),
            Err(Error::PermissionsNotGranted { missing }) if missing == vec!["Files.ReadWrite.All"]
        ));
        let mut mac = body.clone();
        mac["token_type"] = "MAC".into();
        assert!(
            parse_token_response(
                mac.to_string().as_bytes(),
                &BUILTIN_CLIENT_ID,
                Resource::Graph
            )
            .is_err()
        );
        let mut text_lifetime = body;
        text_lifetime["expires_in"] = "3599".into();
        assert!(
            parse_token_response(
                text_lifetime.to_string().as_bytes(),
                &BUILTIN_CLIENT_ID,
                Resource::Graph
            )
            .is_ok()
        );
    }

    #[test]
    fn verification_addresses_must_be_microsofts() {
        for good in [
            "https://microsoft.com/devicelogin",
            "https://www.microsoft.com/link",
            "https://MICROSOFT.COM/devicelogin",
            "https://login.microsoftonline.com/common/oauth2/deviceauth",
        ] {
            assert!(VERIFICATION.check(good).is_ok(), "{good}");
        }
        for bad in [
            "http://microsoft.com/devicelogin",
            "https://microsoft.com.evil.example/devicelogin",
            "https://evil.example/microsoft.com",
            "https://microsoft.com@evil.example/",
            "https://user@microsoft.com/devicelogin",
            "https://microsoft.com:8443/devicelogin",
            "https://microsoft.com./devicelogin",
            "https://micr\u{043e}soft.com/devicelogin",
            "https://aka.ms/devicelogin",
            "https://microsoft.com/devicelogin?otc=ABCD",
            "https://microsoft.com/devicelogin#x",
            "https://microsoft.com/devicelogin/",
            "https://microsoft.com/fwlink/?linkid=1",
            "https://www.microsoft.com/en-us/link",
            "https://login.live.com/oauth20_remoteconnect.srf",
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            "https://microsoft.com/",
            "https://192.0.2.1/",
            "javascript:alert(1)",
            "",
        ] {
            assert!(VERIFICATION.check(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn graph_resource_prefixes_are_understood() {
        assert!(scope_is(
            "https://graph.microsoft.com/User.Read",
            "User.Read"
        ));
        assert!(scope_is("user.read", "User.Read"));
        assert!(scope_is(
            "00000003-0000-0000-c000-000000000000/User.Read",
            "User.Read"
        ));
        assert!(!scope_is("https://evil.example/User.Read", "User.Read"));
        assert!(!scope_is("User.ReadBasic.All", "User.Read"));
    }

    proptest! {
        #[test]
        fn token_parsing_never_panics(body in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_token_response(&body, &BUILTIN_CLIENT_ID, Resource::Graph);
        }

        #[test]
        fn id_token_parsing_never_panics(token in "[A-Za-z0-9_.-]{0,300}") {
            let _ = parse_id_token(&token, &BUILTIN_CLIENT_ID);
        }
    }
}
