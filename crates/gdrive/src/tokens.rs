//! Where the drive's access tokens come from: an [`AccessTokens`], which [`Session`](crate::Session)
//! is. The tests give the drive others.

use std::fmt;
use std::pin::Pin;

use asya_drive_auth::AccessToken;

use crate::error::Error;

/// What the calls of [`AccessTokens`] return: a boxed future, so that the trait can be used as
/// `dyn AccessTokens`.
pub type TokenFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, Error>> + Send + 'a>>;

/// An access token, and which one of its account's it is.
#[derive(Clone, Debug)]
pub struct IssuedToken {
    /// The token.
    pub token: AccessToken,
    /// Its number: higher for every token that took the place of another.
    pub issue: u64,
}

/// The access tokens of one signed-in account.
///
/// Every request asks [`current`](Self::current) for the token to send. When Google answers `401`,
/// the request calls [`renew`](Self::renew) with the number of the token that was refused, and
/// is sent once more with what `current` gives then. A second `401` is
/// [`Error::SignInAgain`]; nothing is ever refreshed twice for one request.
///
/// Many requests run at the same time and can all be refused for the same token. An
/// implementation therefore refreshes only when `refused` is still its current token, lets the
/// others wait for that one refresh, and returns `Ok` at once when a newer token is there.
pub trait AccessTokens: fmt::Debug + Send + Sync + 'static {
    /// The token to use now, refreshed first when it is known to have expired.
    ///
    /// # Errors
    ///
    /// [`Error::SignInAgain`] and its relatives ([`Session`](crate::Session) lists them) when the
    /// account's sign-in no longer works, [`Error::Offline`], [`Error::Throttled`]: they become the
    /// error of the request.
    fn current(&self) -> TokenFuture<'_, IssuedToken>;

    /// Google refused the token with the number `refused`: get another one, unless there is one
    /// already.
    ///
    /// # Errors
    ///
    /// As [`current`](Self::current).
    fn renew(&self, refused: u64) -> TokenFuture<'_, ()>;
}
