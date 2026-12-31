//! One signed-in account: its tokens and the per-account request limits.
//!
//! `asya-drive-auth`'s session renews the access token before it expires and on `401`, hands rotated
//! refresh tokens to the caller, checks the account on every refresh and stops for good on a final
//! answer. Here is what Microsoft adds: whose account it is, which answers are final, and the
//! tokens for `SharePoint`.

use std::fmt;
use std::sync::Arc;

use asya_drive_auth::{AccessToken, RefreshFailure, RefreshToken, Renewing, SessionError};
use tokio::sync::Semaphore;
use tokio::time::Instant;

use crate::download::MAX_CONCURRENT_DOWNLOADS;
use crate::error::{Error, ProviderDetails};
use crate::guid::{PERSONAL_ACCOUNTS_TENANT, TenantId};
use crate::http::Throttle;
use crate::identity::{AccountIdentity, AccountKind};
use crate::oauth::{IdClaims, OAuthClient, TokenAnswer, TokenSet};
use crate::sharepoint::{self, HostTokens, Refusal, UploadProblem};
use crate::sites::{self, SitesProblem};

/// The most parts of files one account uploads at a time.
const MAX_CONCURRENT_UPLOADS: usize = 4;

/// The most renames and moves one account has under way at a time.
const MAX_CONCURRENT_MOVES: usize = 2;

/// The most Graph requests one account has in flight at a time.
pub(crate) const MAX_CONCURRENT_REQUESTS: usize = 4;

/// The tokens of one signed-in account. Cheap to clone; clones share the tokens, the throttles
/// and the request limit.
///
/// Microsoft rotates refresh tokens: when a refresh returns a new one, `on_rotate` is called
/// with it before it is used, and the caller stores it in the Secret Service in place of the
/// old one. The callback runs while the refresh token is locked, so it must return quickly
/// (send the token to the task that writes the Secret Service; do not block).
///
/// Every refresh answer's ID token must name the session's account (its tenant, and its
/// object id when there is one); one that names another account is refused with
/// [`Error::AccountMismatch`], and neither its access token nor its rotated refresh token is
/// used. For a personal account the ID token can only show the personal accounts tenant, so
/// the daemon also reads the identity ([`Graph::account_identity`](crate::Graph::account_identity))
/// and compares it ([`AccountIdentity::ensure_same_account`]) every time it starts, before any
/// sync.
///
/// Once Microsoft gives an answer that asking again cannot change ([`Error::SignInAgain`],
/// [`Error::AdminConsentRequired`], [`Error::BlockedByPolicy`], [`Error::AccountMismatch`],
/// [`Error::PermissionsNotGranted`], and any other OAuth client error such as
/// `invalid_client`), the session stays stopped: every later call returns that error without
/// asking Microsoft again. Being offline or throttled never stops a session.
#[derive(Clone)]
pub struct Session {
    pub(crate) inner: Arc<SessionInner>,
}

pub(crate) struct SessionInner {
    pub(crate) oauth: OAuthClient,
    /// The account's tokens; Graph's is the main one.
    tokens: asya_drive_auth::Session<Microsoft>,
    /// Graph's throttle for this account.
    pub(crate) throttle: Throttle,
    pub(crate) permits: Semaphore,
    /// One for each file being fetched, apart from `permits`: a long transfer must not hold up
    /// the account's other requests.
    pub(crate) transfers: Semaphore,
    /// One for each part being uploaded, apart from `permits` for the same reason. A request of
    /// `permits` never waits for one of these, so an upload may look at the drive while it holds one.
    pub(crate) uploads: Semaphore,
    /// One for each rename or move, held from its look at the drive to its answer. Apart from
    /// `permits`, which the looks need: holding one of those while asking for another could wait
    /// for ever.
    pub(crate) moves: Semaphore,
}

/// Microsoft's side of an account's tokens.
struct Microsoft {
    oauth: OAuthClient,
    /// The account's tenant and, when known, its object id: what every refresh must name.
    expected: IdClaims,
}

impl asya_drive_auth::Provider for Microsoft {
    type Error = Error;
    type Claims = IdClaims;
    /// `SharePoint`'s, for uploads, and Graph's for looking for sites.
    type Others = HostTokens;

    async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
    ) -> Result<TokenAnswer, RefreshFailure<Error>> {
        self.oauth
            .refresh(refresh_token, throttle, self.expected.tenant_id)
            .await
    }

    /// An answer without an ID token is taken, as OpenID Connect allows one: it is for this
    /// account's own refresh token.
    fn is_this_account(&self, claims: Option<&IdClaims>) -> bool {
        claims.is_none_or(|claims| names_the_account(claims, &self.expected))
    }
}

impl SessionError for Error {
    fn code(&self) -> &'static str {
        Self::code(self)
    }

    fn replay(&self) -> Option<Self> {
        Self::replay(self)
    }

    fn sign_in_again() -> Self {
        Self::SignInAgain { details: None }
    }

    fn another_account() -> Self {
        Self::AccountMismatch
    }

    fn is_sign_in_again(&self) -> bool {
        matches!(self, Self::SignInAgain { .. })
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("oauth", &self.inner.oauth)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// A session from a sign-in's tokens, with the client that got them. The caller stores
    /// `tokens.refresh_token()` (and `tokens.client_id()`) itself; `on_rotate` is called only
    /// for later rotations.
    pub fn new(
        tokens: TokenSet,
        on_rotate: impl Fn(&RefreshToken) + Send + Sync + 'static,
    ) -> Self {
        Self::build(
            tokens.oauth,
            tokens.id_claims,
            tokens.refresh_token,
            Some((tokens.access_token, tokens.refresh_at)),
            on_rotate,
        )
    }

    /// A session from a stored refresh token (the daemon starting): the first request
    /// refreshes. `account` is the identity stored with the token; every refresh must name it.
    ///
    /// # Errors
    ///
    /// [`Error::SignInAgain`] when `oauth`'s client id is not `client_id`, the one the refresh
    /// token was stored with ([`TokenSet::client_id`]): a refresh token works only with the
    /// client id it was issued to, so after the client id changed the account signs in again,
    /// and the token is never sent to another app's registration.
    pub fn from_refresh_token(
        oauth: OAuthClient,
        client_id: &crate::ClientId,
        refresh_token: RefreshToken,
        account: &AccountIdentity,
        on_rotate: impl Fn(&RefreshToken) + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        if oauth.client_id() != client_id {
            return Err(Error::SignInAgain { details: None });
        }
        let expected = match account.kind() {
            AccountKind::Personal => IdClaims {
                tenant_id: PERSONAL_ACCOUNTS_TENANT,
                object_id: None,
            },
            AccountKind::WorkOrSchool => IdClaims {
                tenant_id: account.tenant_id().copied().ok_or(Error::InvalidResponse {
                    reason: "a work or school account has no tenant",
                })?,
                object_id: Some(account.user_id().to_owned()),
            },
        };
        Ok(Self::build(oauth, expected, refresh_token, None, on_rotate))
    }

    fn build(
        oauth: OAuthClient,
        expected: IdClaims,
        refresh: RefreshToken,
        graph: Option<(AccessToken, Instant)>,
        on_rotate: impl Fn(&RefreshToken) + Send + Sync + 'static,
    ) -> Self {
        let microsoft = Microsoft {
            oauth: oauth.clone(),
            expected,
        };
        Self {
            inner: Arc::new(SessionInner {
                oauth,
                tokens: asya_drive_auth::Session::new(microsoft, refresh, graph, on_rotate),
                throttle: Throttle::default(),
                permits: Semaphore::new(MAX_CONCURRENT_REQUESTS),
                transfers: Semaphore::new(MAX_CONCURRENT_DOWNLOADS),
                uploads: Semaphore::new(MAX_CONCURRENT_UPLOADS),
                moves: Semaphore::new(MAX_CONCURRENT_MOVES),
            }),
        }
    }

    /// Goes on where `old` is, the session of the same account that this one replaces: with the newest
    /// refresh token when the one this session was made with has been replaced, which is handed to
    /// `on_rotate` first. To be called before anything else. `old` gets no more tokens, and a request
    /// of its that is under way is waited for, at most a minute
    /// ([`asya_drive_auth::Session::take_over`]).
    pub async fn take_over(&self, old: &Self) {
        self.inner.tokens.take_over(&old.inner.tokens).await;
    }

    /// The client this session signs in with.
    #[must_use]
    pub fn oauth(&self) -> &OAuthClient {
        &self.inner.oauth
    }

    /// The tenant of the session's account.
    pub(crate) fn tenant_id(&self) -> TenantId {
        self.id_claims().tenant_id
    }

    /// A valid access token, refreshed first when it expires within five minutes. One that is
    /// good for longer is given at once, also while another token is being fetched.
    ///
    /// # Errors
    ///
    /// [`Error::SignInAgain`] when the refresh token no longer works, the other terminal
    /// errors listed on [`Session`], and the errors of a refresh ([`Error::Offline`],
    /// [`Error::Throttled`], …).
    pub async fn access_token(&self) -> Result<AccessToken, Error> {
        self.current().await.map(|(token, _)| token)
    }

    /// Refreshes now, whatever the access token's age: checks that the sign-in still works
    /// (DESIGN §5.4, `CheckNow`). An upload permission that was refused is asked for again by
    /// the next upload that needs it.
    ///
    /// # Errors
    ///
    /// As [`access_token`](Self::access_token).
    pub async fn refresh_now(&self) -> Result<(), Error> {
        self.inner
            .tokens
            .renew(|mut renewing| async move {
                renewing.others(HostTokens::forget_refusals);
                renewing.refresh().await?;
                Ok(())
            })
            .await
    }

    /// Whether the session has stopped: Microsoft gave an answer that asking again cannot
    /// change (the list is on [`Session`]), so every call returns that error without asking
    /// Microsoft, and only a new sign-in helps. After an error from any call this tells one that
    /// ended the sign-in from one that only that call met, without repeating the rule. Waits
    /// for a refresh in progress.
    ///
    /// [`Error::SignInAgain`] can also come from Graph refusing a token that was just
    /// refreshed; the session then goes on, and this is `false`.
    pub async fn is_stopped(&self) -> bool {
        self.inner.tokens.is_stopped().await
    }

    /// The access token and its generation.
    pub(crate) async fn current(&self) -> Result<(AccessToken, u64), Error> {
        self.inner.tokens.current().await
    }

    /// Graph refused the access token of `generation`: refresh, unless another request did
    /// already. The refused token is given to nobody from here on, whatever comes of the refresh.
    pub(crate) async fn refresh_after_rejection(&self, generation: u64) -> Result<(), Error> {
        self.inner.tokens.refresh_after_rejection(generation).await
    }

    /// The account's tenant and object id: the sign-in's ID token, or the stored identity.
    pub(crate) fn id_claims(&self) -> &IdClaims {
        &self.inner.tokens.provider().expected
    }

    /// An access token for uploads to `host`, and its generation: got with the account's refresh
    /// token the first time, and again before it expires.
    ///
    /// `host` is a `SharePoint` host ([`sharepoint::token_host`]), and the token is for it alone.
    /// Being refused ([`Error::UploadPermission`]) changes nothing for the rest of the account. Where
    /// the answer could mean that the whole sign-in ended, a refresh for Graph decides.
    pub(crate) async fn sharepoint_token(&self, host: &str) -> Result<(AccessToken, u64), Error> {
        self.other_token(Wanted::Uploads(host.to_owned())).await
    }

    /// An access token for looking for `SharePoint` sites, and its generation, in the same way. Being
    /// refused is [`Error::SitesPermission`].
    pub(crate) async fn sites_token(&self) -> Result<(AccessToken, u64), Error> {
        if self.tenant_id().is_personal_accounts() {
            return Err(Error::SitesPermission {
                problem: SitesProblem::PersonalAccount,
                details: None,
            });
        }
        self.other_token(Wanted::Sites).await
    }

    /// Every access token the account has now, the main one first, and the last other one that was refused: what
    /// no message may show. Nothing is asked for them.
    #[must_use]
    pub fn held_access_tokens(&self) -> Vec<AccessToken> {
        let tokens = &self.inner.tokens;
        let mut held: Vec<AccessToken> = tokens.held().into_iter().collect();
        held.extend(tokens.others(|others| others.held()));
        held
    }

    /// Graph refused the token of `generation` for looking for sites: the next request gets another one.
    pub(crate) fn sites_rejected(&self, generation: u64) {
        self.sharepoint_rejected(sites::TOKEN_KEY, generation);
    }

    async fn other_token(&self, wanted: Wanted) -> Result<(AccessToken, u64), Error> {
        let tokens = &self.inner.tokens;
        let known = tokens.others(|others| others.get(wanted.key(), Instant::now()));
        if let Some(known) = known {
            return known;
        }
        let oauth = self.inner.oauth.clone();
        tokens
            .renew(|renewing| ask_for_other(oauth, renewing, wanted))
            .await
    }

    /// `host` refused its token of `generation`: the next upload gets another one.
    pub(crate) fn sharepoint_rejected(&self, host: &str, generation: u64) {
        self.inner
            .tokens
            .others(|others| others.rejected(host, generation));
    }

    /// `host` takes no token of this account, the one of `generation` neither: `error` is the answer
    /// for the next uploads too, as when Microsoft gives none.
    pub(crate) fn sharepoint_takes_none(&self, host: &str, generation: u64, error: &Error) {
        tracing::warn!(
            code = error.code(),
            "SharePoint does not take the access token for uploads"
        );
        self.inner
            .tokens
            .others(|others| others.takes_none(host, generation, error, Instant::now()));
    }
}

/// What an access token beside the main one is for.
enum Wanted {
    /// Uploads to this `SharePoint` host.
    Uploads(String),
    /// Looking for `SharePoint` sites.
    Sites,
}

impl Wanted {
    /// What it is kept under in [`HostTokens`].
    fn key(&self) -> &str {
        match self {
            Self::Uploads(host) => host,
            Self::Sites => sites::TOKEN_KEY,
        }
    }

    /// What it is for, for the log.
    fn purpose(&self) -> &'static str {
        match self {
            Self::Uploads(_) => "uploads to SharePoint",
            Self::Sites => "looking for SharePoint sites",
        }
    }

    fn refused(&self, problem: UploadProblem, details: Option<Box<ProviderDetails>>) -> Error {
        match self {
            Self::Uploads(_) => Error::UploadPermission { problem, details },
            Self::Sites => Error::SitesPermission {
                problem: problem.into(),
                details,
            },
        }
    }
}

/// The part of [`Session::other_token`] that asks Microsoft, or finds that another request did.
async fn ask_for_other(
    oauth: OAuthClient,
    mut renewing: Renewing<Microsoft>,
    wanted: Wanted,
) -> Result<(AccessToken, u64), Error> {
    renewing.still_good()?;
    // Another request may have asked meanwhile.
    let known = renewing.others(|others| others.get(wanted.key(), Instant::now()));
    if let Some(known) = known {
        return known;
    }
    tracing::debug!(purpose = wanted.purpose(), "getting another access token");
    let (refresh, throttle) = (renewing.refresh_token(), renewing.throttle());
    let asked = match &wanted {
        Wanted::Uploads(host) => oauth.sharepoint_token(refresh, throttle, host).await,
        Wanted::Sites => oauth.sites_token(refresh, throttle).await,
    };
    let (problem, details) = match asked {
        Ok(Ok(answer)) => {
            let grants_all = answer.grants_all;
            let (token, refresh_at) = renewing.accept(answer)?;
            if grants_all {
                let generation =
                    renewing.others(|others| others.keep(wanted.key(), token.clone(), refresh_at));
                return Ok((token, generation));
            }
            (UploadProblem::ConsentMissing, None)
        }
        Err(error) => return Err(error),
        Ok(Err(details)) => {
            let details = Box::new(details);
            match sharepoint::classify(&details) {
                Refusal::ForNow => return Err(Error::Provider { details }),
                Refusal::Problem(problem) => (problem, Some(details)),
                Refusal::PerhapsAll(problem) => {
                    renewing.refresh().await?;
                    (problem, Some(details))
                }
            }
        }
    };
    let error = wanted.refused(problem, details);
    tracing::warn!(
        code = error.code(),
        purpose = wanted.purpose(),
        "no such access token"
    );
    renewing.others(|others| others.refuse(wanted.key(), &error, Instant::now()));
    Err(error)
}

/// Whether a refresh's ID token names the expected account: the same tenant, and the same
/// object id whenever both are known.
fn names_the_account(claims: &IdClaims, expected: &IdClaims) -> bool {
    claims.tenant_id == expected.tenant_id
        && match (&claims.object_id, &expected.object_id) {
            (Some(got), Some(wanted)) => got == wanted,
            // A work account's ID token always carries `oid` (parse_id_token refuses one
            // without); a personal one may leave it out.
            _ => expected.tenant_id.is_personal_accounts() || expected.object_id.is_none(),
        }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(tenant: TenantId, object_id: Option<&str>) -> IdClaims {
        IdClaims {
            tenant_id: tenant,
            object_id: object_id.map(str::to_owned),
        }
    }

    #[test]
    fn a_refresh_must_name_the_same_tenant_and_user() {
        let work = TenantId::parse("11111111-2222-3333-4444-555555555555").unwrap();
        let other = TenantId::parse("99999999-2222-3333-4444-555555555555").unwrap();
        let user = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let expected = claims(work, Some(user));
        assert!(names_the_account(&claims(work, Some(user)), &expected));
        assert!(!names_the_account(&claims(other, Some(user)), &expected));
        assert!(!names_the_account(
            &claims(work, Some("ffffffff-bbbb-cccc-dddd-eeeeeeeeeeee")),
            &expected
        ));
        assert!(!names_the_account(&claims(work, None), &expected));

        let personal = claims(PERSONAL_ACCOUNTS_TENANT, None);
        assert!(names_the_account(
            &claims(PERSONAL_ACCOUNTS_TENANT, None),
            &personal
        ));
        assert!(names_the_account(
            &claims(
                PERSONAL_ACCOUNTS_TENANT,
                Some("00000000-0000-0000-0a1b-2c3d4e5f6a7b")
            ),
            &personal
        ));
        assert!(!names_the_account(&claims(work, Some(user)), &personal));
        let personal_known = claims(
            PERSONAL_ACCOUNTS_TENANT,
            Some("00000000-0000-0000-0a1b-2c3d4e5f6a7b"),
        );
        assert!(!names_the_account(
            &claims(
                PERSONAL_ACCOUNTS_TENANT,
                Some("00000000-0000-0000-ffff-2c3d4e5f6a7b")
            ),
            &personal_known
        ));
    }
}
