//! One signed-in account's tokens: the access token renewed before it expires and after a `401`,
//! one request to the token endpoint at a time, rotated refresh tokens handed to the caller before
//! anything uses them, the account checked on every refresh, and an end when the provider's
//! refusal is final.

use std::fmt;
use std::sync::{Arc, PoisonError};

use sha2::{Digest as _, Sha256};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio::time::Instant;

use crate::cancel::{CancelHandle, cancel_pair};
use crate::error::Error;
use crate::http::{REQUEST_TIMEOUT, Throttle};
use crate::secret::{AccessToken, RefreshToken};
use crate::token::TokenAnswer;

/// Called with the new refresh token whenever the provider rotates it.
type OnRotate = dyn Fn(&RefreshToken) + Send + Sync;

/// What a provider crate gives a [`Session`]: how to refresh, and whose account it is.
pub trait Provider: Send + Sync + 'static {
    /// The provider crate's error.
    type Error: SessionError;
    /// What it reads from an ID token.
    type Claims: Send;
    /// Access tokens besides the main one, for other resources of the same sign-in; `()` when
    /// there are none.
    type Others: OtherTokens;

    /// Asks for a new main access token with `refresh_token`, through the account's own
    /// `throttle`.
    ///
    /// # Errors
    ///
    /// The provider crate's error, and whether it is final.
    fn refresh(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
    ) -> impl Future<Output = Result<TokenAnswer<Self::Claims>, RefreshFailure<Self::Error>>> + Send;

    /// Whether a refresh answered for the account of this session. `claims` are its ID token's, and
    /// `None` when it had none: OpenID Connect Core §12.2 allows that, and what it means is the
    /// provider crate's to say. `false` ends the session.
    fn is_this_account(&self, claims: Option<&Self::Claims>) -> bool;
}

/// What a [`Session`] needs of a provider crate's error.
pub trait SessionError: From<Error> + Send + Sync + Sized + 'static {
    /// The error's stable code, for the log.
    fn code(&self) -> &'static str;
    /// A copy of the error, for a session that stopped with it and returns it again on every call;
    /// `None` for one that cannot be copied, which is never final.
    fn replay(&self) -> Option<Self>;
    /// The error "the account has to sign in again", without the provider's words.
    fn sign_in_again() -> Self;
    /// The error "the stored sign-in belongs to another account".
    fn another_account() -> Self;
    /// Whether this is "the account has to sign in again", which always stops a session.
    fn is_sign_in_again(&self) -> bool;
}

/// Access tokens besides the main one. In memory only, and gone when the session stops.
pub trait OtherTokens: Default + Send + 'static {
    /// Forgets every token and all that is known of them.
    fn clear(&mut self);
}

impl OtherTokens for () {
    fn clear(&mut self) {}
}

/// A refresh that failed, and whether asking the provider again would give the same answer.
#[derive(Debug)]
pub struct RefreshFailure<E> {
    /// What went wrong.
    pub error: E,
    /// Whether it is final: the session then stops.
    pub terminal: bool,
}

/// The tokens of one signed-in account.
///
/// When a refresh returns a new refresh token, `on_rotate` is called with it before it, or the
/// access token that came with it, is used, and the caller stores it in the Secret Service in
/// place of the old one. The callback runs while the refresh token is locked, so it must return
/// quickly (send the token to the task that writes the Secret Service; do not block). A provider
/// that does not rotate (Google, in general) gives none, and the old one stays.
///
/// **A request to the token endpoint is not given up with its caller.** It runs in a task of its
/// own (so a session is used inside a Tokio runtime): the provider may have ended the old refresh
/// token by the time the caller loses patience, and the new one is only in the answer. Even when
/// the session itself is dropped, a request under way has another minute, and `on_rotate` can
/// still be called in it. Whoever removed the account by then must not store that token.
///
/// Whether a refresh answered for the session's account is the provider crate's to say
/// ([`Provider::is_this_account`]), with the answer's ID token or without one. An answer for
/// another account is refused, and neither its access token nor its refresh token is used.
///
/// A session made from what is stored while another one of the same sign-in was in use first
/// [takes over](Self::take_over) from that one: the stored refresh token may be one that the provider
/// has already replaced.
///
/// Once the provider gives an answer that asking again cannot change
/// ([`RefreshFailure::terminal`]), the session stays stopped: every later call returns that error
/// without asking again. Being offline or throttled never stops a session.
pub struct Session<P: Provider> {
    shared: Arc<Shared<P>>,
    /// Tells the requests under way that the session was dropped, or that another one took over.
    dropped: CancelHandle,
}

impl<P: Provider> Drop for Session<P> {
    fn drop(&mut self) {
        self.dropped.cancel();
    }
}

/// What a session and its requests share.
struct Shared<P: Provider> {
    provider: P,
    /// Held for the whole of every request to the token endpoint, whatever it asks for: each one may
    /// rotate the refresh token, and the next has to use the new one.
    renewal: Arc<Mutex<Renewal<P::Error>>>,
    /// The access tokens in use, apart from `renewal`: a request with a token that is still good
    /// does not wait while another one is fetched. Never held across an `await`; whoever needs
    /// both takes `renewal` first.
    access: std::sync::Mutex<AccessTokens<P::Others>>,
    on_rotate: Box<OnRotate>,
    /// The token endpoint's throttle for this account.
    throttle: Throttle,
}

/// What gets new access tokens.
struct Renewal<E> {
    refresh: RefreshToken,
    /// The SHA-256 of every refresh token this sign-in had before `refresh`, as far as is known: 32
    /// bytes for each time the provider gave a new one, so some hundred kilobytes in a year.
    replaced: Vec<[u8; 32]>,
    /// The terminal error that stopped this session, returned again on every call.
    stopped: Option<E>,
}

impl<E> Renewal<E> {
    /// Uses `rotated` from here on.
    fn replace(&mut self, rotated: RefreshToken) {
        let old = fingerprint(&self.refresh);
        // A provider may send the same one again.
        if old != fingerprint(&rotated) {
            self.replaced.push(old);
        }
        self.refresh = rotated;
    }
}

fn fingerprint(token: &RefreshToken) -> [u8; 32] {
    Sha256::digest(token.expose_secret().as_bytes()).into()
}

/// The access tokens, in memory only. A session that stopped has none.
struct AccessTokens<O> {
    /// The main one, and when it is due to be renewed.
    main: Option<(AccessToken, Instant)>,
    /// Counts the main tokens, so a `401` for an old one does not refresh twice.
    generation: u64,
    others: O,
}

impl<O> AccessTokens<O> {
    /// The main token and its generation, unless it is due to be renewed.
    fn good(&self) -> Option<(AccessToken, u64)> {
        let (token, refresh_at) = self.main.as_ref()?;
        (Instant::now() < *refresh_at).then(|| (token.clone(), self.generation))
    }
}

impl<P: Provider> Shared<P> {
    fn access(&self) -> std::sync::MutexGuard<'_, AccessTokens<P::Others>> {
        self.access.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn others<T>(&self, with: impl FnOnce(&mut P::Others) -> T) -> T {
        with(&mut self.access().others)
    }
}

impl<P: Provider> fmt::Debug for Session<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").finish_non_exhaustive()
    }
}

impl<P: Provider> Session<P> {
    /// A session with a refresh token, new or from the Secret Service, and the access token of a
    /// sign-in with the time to renew it. The caller stores `refresh_token` itself; `on_rotate` is
    /// called only for later ones.
    ///
    /// A refresh token works only with the client id it was issued to: the caller sees to it that
    /// `provider` uses that one.
    pub fn new(
        provider: P,
        refresh_token: RefreshToken,
        access_token: Option<(AccessToken, Instant)>,
        on_rotate: impl Fn(&RefreshToken) + Send + Sync + 'static,
    ) -> Self {
        let shared = Shared {
            provider,
            renewal: Arc::new(Mutex::new(Renewal {
                refresh: refresh_token,
                replaced: Vec::new(),
                stopped: None,
            })),
            access: std::sync::Mutex::new(AccessTokens {
                main: access_token,
                generation: 0,
                others: P::Others::default(),
            }),
            on_rotate: Box::new(on_rotate),
            throttle: Throttle::default(),
        };
        let (dropped, _) = cancel_pair();
        Self {
            shared: Arc::new(shared),
            dropped,
        }
    }

    /// Goes on where `old` is, the session of the same sign-in that this one replaces. To be called
    /// before this session is asked for anything.
    ///
    /// `old` asks the token endpoint nothing more: it returns [`Error::Aborted`] where it would, and it
    /// has not [stopped](Self::is_stopped). A request it has under way is waited for, at most a minute, as
    /// its answer may hold a new refresh token. When the token this session was made with is one
    /// that `old` has replaced since, this session continues with the newest one, after handing it to its
    /// own `on_rotate`: what `old` handed over may never have been stored. A token that `old` never
    /// had comes from a newer sign-in, and is kept.
    ///
    /// While this waits, the session's own requests for tokens wait too. A caller who gives up may call
    /// again; `old` is not to be used any more either way.
    pub async fn take_over(&self, old: &Self) {
        if Arc::ptr_eq(&self.shared, &old.shared) {
            return;
        }
        let mut renewal = self.shared.renewal.lock().await;
        old.dropped.cancel();
        let before = old.shared.renewal.lock().await;
        // Nothing below waits: it happens as a whole or not at all.
        if !before.replaced.contains(&fingerprint(&renewal.refresh)) {
            return;
        }
        tracing::debug!("the stored refresh token was replaced already; using the newest one");
        renewal.replaced.clone_from(&before.replaced);
        renewal.refresh.clone_from(&before.refresh);
        drop(before);
        (self.shared.on_rotate)(&renewal.refresh);
    }

    /// The provider's side of this session.
    #[must_use]
    pub fn provider(&self) -> &P {
        &self.shared.provider
    }

    /// A valid access token and its number (higher for every token that took the place of
    /// another), refreshed first when it is due. One that is still good is given at once, also
    /// while another token is being fetched.
    ///
    /// # Errors
    ///
    /// The error that stopped the session, and those of a refresh.
    pub async fn current(&self) -> Result<(AccessToken, u64), P::Error> {
        let good = self.shared.access().good();
        if let Some(good) = good {
            return Ok(good);
        }
        self.renew(|mut renewing| async move {
            // Another request may have renewed it meanwhile.
            let good = renewing.shared.access().good();
            match good {
                Some(good) => Ok(good),
                None => renewing.refresh().await,
            }
        })
        .await
    }

    /// The provider refused the access token with the number `generation`: refresh, unless another
    /// request did already. The refused token is given to nobody from here on, whatever comes of
    /// the refresh.
    ///
    /// # Errors
    ///
    /// As [`current`](Self::current).
    pub async fn refresh_after_rejection(&self, generation: u64) -> Result<(), P::Error> {
        {
            let mut access = self.shared.access();
            if access.generation == generation {
                access.main = None;
            }
        }
        self.renew(move |mut renewing| async move {
            renewing.still_good()?;
            let now = renewing.shared.access().generation;
            if now == generation {
                renewing.refresh().await?;
            }
            Ok(())
        })
        .await
    }

    /// Whether the session has stopped. Waits for a refresh in progress.
    pub async fn is_stopped(&self) -> bool {
        self.shared.renewal.lock().await.stopped.is_some()
    }

    /// Waits until nobody asks the token endpoint, keeps everybody else from it, and runs `job`: for a
    /// request that is not the usual refresh. What `job` has to do with the answer belongs into
    /// it, since it goes on when the caller gives up ([`Session`]).
    ///
    /// # Errors
    ///
    /// Those of `job`, and [`Error::Aborted`] when the runtime ends or another session
    /// [took over](Self::take_over).
    ///
    /// # Panics
    ///
    /// When `job` does.
    pub async fn renew<T, F>(&self, job: impl FnOnce(Renewing<P>) -> F) -> Result<T, P::Error>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, P::Error>> + Send + 'static,
    {
        // Nothing is asked while waiting, so a caller who gives up here leaves nothing behind.
        let renewal = Arc::clone(&self.shared.renewal).lock_owned().await;
        if self.dropped.is_cancelled() {
            return Err(Error::Aborted.into());
        }
        let job = job(Renewing {
            shared: Arc::clone(&self.shared),
            renewal,
        });
        let mut dropped = self.dropped.waiter();
        let task = tokio::spawn(async move {
            let out_of_time = async {
                dropped.cancelled().await;
                tokio::time::sleep(REQUEST_TIMEOUT).await;
            };
            tokio::select! {
                done = job => Some(done),
                () = out_of_time => None,
            }
        });
        match task.await {
            Ok(Some(done)) => done,
            Ok(None) => Err(Error::Aborted.into()),
            Err(error) => match error.try_into_panic() {
                Ok(panic) => std::panic::resume_unwind(panic),
                Err(_cancelled) => Err(Error::Aborted.into()),
            },
        }
    }

    /// The main access token as it is now, due to be renewed or not; `None` when there is none. Nothing is asked
    /// for it, and it is not for a request ([`current`](Self::current) is): a message must not show it.
    #[must_use]
    pub fn held(&self) -> Option<AccessToken> {
        let access = self.shared.access();
        access.main.as_ref().map(|(token, _)| token.clone())
    }

    /// The account's other access tokens. `with` must not call the session: they are locked while
    /// it runs.
    pub fn others<T>(&self, with: impl FnOnce(&mut P::Others) -> T) -> T {
        self.shared.others(with)
    }
}

/// The right to ask the token endpoint, held by one task of the account at a time.
pub struct Renewing<P: Provider> {
    shared: Arc<Shared<P>>,
    renewal: OwnedMutexGuard<Renewal<P::Error>>,
}

impl<P: Provider> fmt::Debug for Renewing<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Renewing").finish_non_exhaustive()
    }
}

impl<P: Provider> Renewing<P> {
    /// Whether the session still goes on.
    ///
    /// # Errors
    ///
    /// The error that stopped it, if one did.
    pub fn still_good(&self) -> Result<(), P::Error> {
        match &self.renewal.stopped {
            None => Ok(()),
            Some(stopped) => Err(stopped.replay().unwrap_or_else(P::Error::sign_in_again)),
        }
    }

    /// The refresh token, for the next request and no longer: every answer may replace it.
    #[must_use]
    pub fn refresh_token(&self) -> &RefreshToken {
        &self.renewal.refresh
    }

    /// The token endpoint's throttle for this account.
    #[must_use]
    pub fn throttle(&self) -> &Throttle {
        &self.shared.throttle
    }

    /// The account's other access tokens, as [`Session::others`].
    pub fn others<T>(&self, with: impl FnOnce(&mut P::Others) -> T) -> T {
        self.shared.others(with)
    }

    /// Gets a new main access token and gives it back with its number.
    ///
    /// # Errors
    ///
    /// The error that stopped the session, and those of the refresh, which stops it when it is
    /// final.
    pub async fn refresh(&mut self) -> Result<(AccessToken, u64), P::Error> {
        self.still_good()?;
        tracing::debug!("refreshing the access token");
        let asked = self
            .shared
            .provider
            .refresh(&self.renewal.refresh, &self.shared.throttle)
            .await;
        let answer = match asked {
            Ok(answer) => answer,
            Err(failure) => {
                if failure.terminal || failure.error.is_sign_in_again() {
                    self.stop(&failure.error);
                }
                return Err(failure.error);
            }
        };
        let (token, refresh_at) = self.accept(answer)?;
        let mut access = self.shared.access();
        access.main = Some((token.clone(), refresh_at));
        access.generation += 1;
        Ok((token, access.generation))
    }

    /// Takes over what the token endpoint gave for the refresh token, whatever it was asked for:
    /// checks that it is for the account, and hands over a rotated refresh token before anything
    /// uses it. The access token, and when to renew it, are the caller's to keep.
    ///
    /// # Errors
    ///
    /// [`SessionError::another_account`], which stops the session.
    pub fn accept(
        &mut self,
        answer: TokenAnswer<P::Claims>,
    ) -> Result<(AccessToken, Instant), P::Error> {
        if !self.shared.provider.is_this_account(answer.claims.as_ref()) {
            tracing::warn!("a refresh signed in as another account; its tokens are not used");
            let error = P::Error::another_account();
            self.stop(&error);
            return Err(error);
        }
        if let Some(rotated) = answer.refresh_token {
            (self.shared.on_rotate)(&rotated);
            self.renewal.replace(rotated);
        }
        Ok((answer.access_token, answer.refresh_at))
    }

    fn stop(&mut self, error: &P::Error) {
        tracing::debug!(code = error.code(), "the session stopped");
        self.renewal.stopped = Some(error.replay().unwrap_or_else(P::Error::sign_in_again));
        let mut access = self.shared.access();
        access.main = None;
        access.others.clear();
    }
}

#[cfg(test)]
mod tests;
