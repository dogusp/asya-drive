//! The tokens of one signed-in Google account: `asya-drive-auth`'s session with Google's side of it,
//! as the [`AccessTokens`] that [`GoogleDrive`](crate::GoogleDrive) asks for.

use std::fmt;
use std::sync::Arc;

use asya_drive_auth::{
    AccessToken, Provider, RefreshFailure, RefreshToken, SessionError, TokenAnswer,
};
use tokio::time::Instant;

use crate::error::Error;
use crate::http::Throttle;
use crate::signin::{ClientId, GoogleClient, GoogleUser, NewSignIn, SignInTime, is_subject};
use crate::tokens::{AccessTokens, IssuedToken, TokenFuture};

/// The tokens of one signed-in account. Cheap to clone; the clones share them.
///
/// Google gives no new refresh token in general. When it does, `on_rotate` is called with it before
/// it is used, and the caller stores it in place of the old one, **in the item with the client secret
/// as that is by then**: read, changed and stored while nobody else can change it, since the user
/// may have put in a new secret meanwhile. The callback must return quickly, and can still be called for a minute after the session
/// was dropped ([`asya_drive_auth::Session`]).
///
/// Once Google gives an answer that asking again cannot change ([`Error::SignInAgain`],
/// [`Error::SignInExpired`], [`Error::ClientRefused`], [`Error::BlockedByPolicy`],
/// [`Error::PermissionsNotGranted`], [`Error::AnotherAccount`]), the session stays stopped and every
/// later call returns that error. Being offline or throttled never stops it.
/// [`Error::ApiNotEnabled`] is an answer of Drive's and does not stop it either: it works as soon as
/// the user has switched the API on.
#[derive(Clone)]
pub struct Session {
    tokens: Arc<asya_drive_auth::Session<Google>>,
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session")
            .field("client", self.client())
            .finish_non_exhaustive()
    }
}

/// Google's side of an account's tokens.
struct Google {
    client: GoogleClient,
    /// The account's `sub`.
    subject: String,
    time: SignInTime,
}

impl Provider for Google {
    type Error = Error;
    type Claims = GoogleUser;
    type Others = ();

    async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
    ) -> Result<TokenAnswer<GoogleUser>, RefreshFailure<Error>> {
        self.client
            .refresh(refresh_token, throttle, self.time)
            .await
    }

    /// Google's own sample of a refresh has no ID token, so one that is missing says nothing: the
    /// answer is for this account's own refresh token.
    fn is_this_account(&self, claims: Option<&GoogleUser>) -> bool {
        claims.is_none_or(|user| user.subject == self.subject)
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
        Self::AnotherAccount
    }

    fn is_sign_in_again(&self) -> bool {
        matches!(self, Self::SignInAgain { .. } | Self::SignInExpired { .. })
    }
}

impl Session {
    /// The session of a sign-in that just finished. The caller stores what [`NewSignIn`] says;
    /// `on_rotate` is called only for later refresh tokens.
    pub fn new(
        sign_in: NewSignIn,
        on_rotate: impl Fn(&RefreshToken) + Send + Sync + 'static,
    ) -> Self {
        let google = Google {
            client: sign_in.client,
            subject: sign_in.user.subject,
            time: sign_in.time,
        };
        let first = (sign_in.access_token, sign_in.refresh_at);
        Self::build(google, sign_in.refresh_token, Some(first), on_rotate)
    }

    /// A session from what is stored (the daemon starting, or the user putting in a new client
    /// secret): the first request refreshes. `issued_to` is the client id that was stored **with the
    /// refresh token**, in the same item, not the account file's: the two are written at different
    /// moments. `subject` and `time` those of the sign-in.
    ///
    /// # Errors
    ///
    /// [`Error::SignInAgain`] when `client` has another id than `issued_to`: a refresh token works only
    /// with the client it was given to, and is never sent with another. [`Error::InvalidResponse`] when
    /// `subject` is none.
    pub fn from_refresh_token(
        client: GoogleClient,
        issued_to: &ClientId,
        refresh_token: RefreshToken,
        subject: &str,
        time: SignInTime,
        on_rotate: impl Fn(&RefreshToken) + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        if client.id() != issued_to {
            return Err(Error::SignInAgain { details: None });
        }
        if !is_subject(subject) {
            return Err(Error::InvalidResponse {
                reason: "the stored account has no user id",
            });
        }
        let google = Google {
            client,
            subject: subject.to_owned(),
            time,
        };
        Ok(Self::build(google, refresh_token, None, on_rotate))
    }

    fn build(
        google: Google,
        refresh_token: RefreshToken,
        first: Option<(AccessToken, Instant)>,
        on_rotate: impl Fn(&RefreshToken) + Send + Sync + 'static,
    ) -> Self {
        Self {
            tokens: Arc::new(asya_drive_auth::Session::new(
                google,
                refresh_token,
                first,
                on_rotate,
            )),
        }
    }

    /// Goes on where `old` is, the session of the same account that this one replaces: with the newest
    /// refresh token when the one this session was made with has been replaced, which is handed to
    /// `on_rotate` first. To be called before anything else. `old` gets no more tokens, and a request
    /// of its that is under way is waited for, at most a minute
    /// ([`asya_drive_auth::Session::take_over`]).
    pub async fn take_over(&self, old: &Self) {
        self.tokens.take_over(&old.tokens).await;
    }

    /// The client this account signed in with.
    #[must_use]
    pub fn client(&self) -> &GoogleClient {
        &self.tokens.provider().client
    }

    /// Refreshes now, whatever the access token's age: checks that the sign-in still works.
    ///
    /// # Errors
    ///
    /// The error that stopped the session, and those of a refresh.
    pub async fn refresh_now(&self) -> Result<(), Error> {
        self.tokens
            .renew(|mut renewing| async move { renewing.refresh().await.map(|_| ()) })
            .await
    }

    /// Whether the session has stopped: only the user can help then. Waits for a refresh in
    /// progress.
    pub async fn is_stopped(&self) -> bool {
        self.tokens.is_stopped().await
    }
}

impl AccessTokens for Session {
    fn current(&self) -> TokenFuture<'_, IssuedToken> {
        Box::pin(async move {
            let (token, issue) = self.tokens.current().await?;
            Ok(IssuedToken { token, issue })
        })
    }

    fn renew(&self, refused: u64) -> TokenFuture<'_, ()> {
        Box::pin(self.tokens.refresh_after_rejection(refused))
    }
}
