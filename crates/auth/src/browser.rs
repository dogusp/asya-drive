//! The authorisation code flow with PKCE, through the system browser and a loopback redirect
//! (RFC 8252, RFC 7636).

use std::fmt;

use tokio::sync::mpsc;
use tokio::time::Instant;
use url::Url;

use crate::cancel::{CancelHandle, CancelWaiter, cancel_pair};
use crate::error::Error;
use crate::http::Throttle;
use crate::loopback::{
    Limits, LoopbackHost, LoopbackListener, Redirect, SIGN_IN_TIMEOUT, Verdict, parse_address,
};
use crate::pkce::{Pkce, new_nonce, new_state};
use crate::refusal::{OAuthError, Refusal};
use crate::secret::{AuthorizationCode, Nonce, PkceVerifier, State};
use crate::token::{Endpoint, IdClaims, SignedIn, TokenAnswer};

/// What a provider wants in its sign-in address. The PKCE challenge, the `state` and the redirect
/// are added by [`BrowserAttempt::start`]; nothing in it is a secret, and no secret goes in.
#[derive(Clone, Copy, Debug)]
pub struct Authorization<'a> {
    /// The provider's name as the browser's reply page writes it ("Google said: …").
    pub provider: &'static str,
    /// The provider's fixed authorisation endpoint.
    pub address: &'a Url,
    /// The app's client id.
    pub client_id: &'a str,
    /// The scopes, separated by spaces.
    pub scope: &'a str,
    /// `response_mode`, for a provider that takes it. The answer has to come in the query, where
    /// the listener reads it; that is what the code flow does without one.
    pub response_mode: Option<&'a str>,
    /// The redirect the app's registration allows.
    pub redirect: LoopbackHost,
    /// Whether to send an OpenID Connect `nonce`. [`Approved::exchange`] then takes only an ID token
    /// that brings it back.
    pub nonce: bool,
    /// The provider's other parameters (`prompt`, `login_hint`, `access_type`).
    pub more: &'a [(&'a str, &'a str)],
}

/// The login hint as it may go into a sign-in address: one that is too long or holds control
/// characters is left out rather than sent.
#[must_use]
pub fn usable_login_hint(hint: Option<&str>) -> Option<&str> {
    hint.filter(|hint| !hint.is_empty() && hint.len() <= 320 && !hint.chars().any(char::is_control))
}

/// The address the user opens to sign in. It holds the client id, the PKCE challenge, the `state`
/// and, where the provider crate asks for one, the `nonce`: nothing pre-authenticated, so it may be
/// copied (DESIGN §7.3, "Copy sign-in address"); its `Debug` still leaves out the query.
#[derive(Clone)]
pub struct SignInUrl(Url);

impl SignInUrl {
    /// The full address, to open or copy.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The host the browser opens (`login.microsoftonline.com`), for "A sign-in page from
    /// {host} opened in your browser".
    #[must_use]
    pub fn host(&self) -> &str {
        self.0.host_str().unwrap_or_default()
    }
}

impl fmt::Debug for SignInUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "SignInUrl({}://{}{}?…)",
            self.0.scheme(),
            self.0.host_str().unwrap_or_default(),
            self.0.path()
        )
    }
}

/// A browser sign-in in progress: the loopback listener is open.
pub struct BrowserAttempt {
    url: SignInUrl,
    listener: LoopbackListener,
    state: State,
    nonce: Option<Nonce>,
    verifier: PkceVerifier,
    redirect_uri: String,
    cancel: CancelHandle,
    waiter: CancelWaiter,
    deadline: Instant,
    throttle: Throttle,
    /// Redirects that were pasted ([`PastedRedirect`]), and the sending end for its handles.
    pasted: mpsc::Receiver<Redirect>,
    paste: mpsc::Sender<Redirect>,
}

impl fmt::Debug for BrowserAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrowserAttempt")
            .field("url", &self.url)
            .field("redirect_uri", &self.redirect_uri)
            .finish_non_exhaustive()
    }
}

impl BrowserAttempt {
    /// Opens the loopback listener and builds the sign-in address with a fresh PKCE verifier and
    /// `state`. The caller opens [`sign_in_url`](Self::sign_in_url) in the browser and awaits
    /// [`finish`](Self::finish). The 10 minutes start now.
    ///
    /// # Errors
    ///
    /// [`Error::Local`] when no loopback port can be opened or the random number generator
    /// fails.
    pub async fn start(authorization: &Authorization<'_>) -> Result<Self, Error> {
        let listener =
            LoopbackListener::bind(authorization.redirect, authorization.provider).await?;
        let redirect_uri = listener.redirect_uri();
        let pkce = Pkce::generate()?;
        let state = new_state()?;
        let nonce = authorization.nonce.then(new_nonce).transpose()?;
        let mut url = authorization.address.clone();
        {
            let mut query = url.query_pairs_mut();
            query
                .append_pair("client_id", authorization.client_id)
                .append_pair("response_type", "code")
                .append_pair("redirect_uri", &redirect_uri);
            if let Some(mode) = authorization.response_mode {
                query.append_pair("response_mode", mode);
            }
            query
                .append_pair("scope", authorization.scope)
                .append_pair("state", state.expose_secret())
                .append_pair("code_challenge", &pkce.challenge)
                .append_pair("code_challenge_method", "S256");
            if let Some(nonce) = &nonce {
                query.append_pair("nonce", nonce.expose_secret());
            }
            for (name, value) in authorization.more {
                query.append_pair(name, value);
            }
        }
        tracing::debug!(port = listener.port(), "browser sign-in started");
        let (cancel, waiter) = cancel_pair();
        // The first redirect counts, so there is room for one.
        let (paste, pasted) = mpsc::channel(1);
        Ok(Self {
            url: SignInUrl(url),
            listener,
            state,
            nonce,
            verifier: pkce.verifier,
            redirect_uri,
            cancel,
            waiter,
            deadline: Instant::now() + SIGN_IN_TIMEOUT,
            throttle: Throttle::default(),
            pasted,
            paste,
        })
    }

    /// The address to open in the browser.
    #[must_use]
    pub fn sign_in_url(&self) -> &SignInUrl {
        &self.url
    }

    /// The redirect URI of this attempt, with its port.
    #[must_use]
    pub fn redirect_uri(&self) -> &str {
        &self.redirect_uri
    }

    /// A handle that cancels this attempt from elsewhere.
    #[must_use]
    pub fn cancel_handle(&self) -> CancelHandle {
        self.cancel.clone()
    }

    /// The other way for the browser's redirect to come back: pasted by the user, for a browser on
    /// another computer, where the redirect's address leads nowhere. The listener stays open beside
    /// it, and [`finish`](Self::finish) goes on with whichever comes first.
    #[must_use]
    pub fn pasted_redirect(&self) -> PastedRedirect {
        PastedRedirect {
            state: self.state.clone(),
            port: self.listener.port(),
            sender: self.paste.clone(),
        }
    }

    /// Waits for the browser to come back (at most 10 minutes from the start), then gets the
    /// tokens with `exchange`. Dropping the future, or cancelling, closes the listener and drops
    /// what `exchange` had. `refused` makes the caller's error of what the browser brought back
    /// instead of a code.
    ///
    /// # Errors
    ///
    /// [`Error::TimedOut`] and [`Error::Aborted`], and those of `refused` and `exchange`.
    pub async fn finish<T, E, F>(
        self,
        refused: impl FnOnce(OAuthError) -> E,
        exchange: impl FnOnce(Approved) -> F,
    ) -> Result<T, E>
    where
        E: From<Error>,
        F: Future<Output = Result<T, E>>,
    {
        let Self {
            listener,
            state,
            nonce,
            verifier,
            redirect_uri,
            mut waiter,
            deadline,
            throttle,
            mut pasted,
            ..
        } = self;
        let redirect = tokio::select! {
            redirect = listener.wait(state, Limits::DEFAULT, deadline, &mut waiter) => redirect?,
            Some(redirect) = pasted.recv() => redirect,
        };
        // Whoever pastes from here on is told that it is over.
        drop(pasted);
        let code = match redirect {
            Redirect::Code(code) => code,
            Redirect::Error(error) => return Err(refused(error)),
        };
        let approved = Approved {
            code,
            nonce,
            verifier,
            redirect_uri,
            throttle,
        };
        tokio::select! {
            result = exchange(approved) => result,
            () = waiter.cancelled() => Err(Error::Aborted.into()),
        }
    }
}

/// Takes the address a browser on another computer ended at, for the sign-in of a machine without
/// one: the user opens the sign-in address anywhere, and the last page, on this computer's
/// loopback address, cannot load there. Its address holds what the listener would have got. A
/// clone is for the same attempt.
#[derive(Clone)]
pub struct PastedRedirect {
    state: State,
    port: u16,
    sender: mpsc::Sender<Redirect>,
}

impl fmt::Debug for PastedRedirect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PastedRedirect").finish_non_exhaustive()
    }
}

/// Why a pasted address was not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum NotTaken {
    /// It is not the address this attempt's browser ended at: half of it, another page's, or an
    /// earlier attempt's. The attempt goes on, and the user may paste again.
    #[error("this is not the address this sign-in ended at: {reason}")]
    NotTheRedirect {
        /// What was wrong, a fixed sentence.
        reason: &'static str,
    },
    /// The attempt has its redirect already, or ended.
    #[error("this sign-in is not waiting for an address any more")]
    Over,
}

impl PastedRedirect {
    /// Checks `address` as the loopback listener checks a request (its host, port, path and
    /// `state`, and a code or an error once) and lets [`BrowserAttempt::finish`] go on with it. An
    /// error the provider put into the address is taken too, and is `finish`'s to report.
    ///
    /// The address holds an authorisation code: it is worth nothing without this attempt's PKCE
    /// verifier, and still goes into no log.
    ///
    /// # Errors
    ///
    /// [`NotTaken`].
    pub fn submit(&self, address: &str) -> Result<(), NotTaken> {
        match parse_address(address, &self.state, self.port) {
            Verdict::Accept(redirect) => {
                self.sender.try_send(redirect).map_err(|_| NotTaken::Over)?;
                tracing::debug!("a pasted redirect was taken");
                Ok(())
            }
            Verdict::Ignore { reason, .. } => {
                tracing::debug!(reason, "a pasted address was not taken");
                Err(NotTaken::NotTheRedirect { reason })
            }
        }
    }
}

/// What the browser brought back: an authorisation code, good for one exchange.
pub struct Approved {
    code: AuthorizationCode,
    nonce: Option<Nonce>,
    verifier: PkceVerifier,
    redirect_uri: String,
    throttle: Throttle,
}

impl fmt::Debug for Approved {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Approved").finish_non_exhaustive()
    }
}

impl Approved {
    /// Exchanges the code with its PKCE verifier. `client` is what names the app (`client_id`, and
    /// `client_secret` where the provider wants one), `more` what the provider takes besides, and
    /// `parse` reads the answer ([`parse_token_answer`](crate::parse_token_answer)).
    ///
    /// The tokens come out only after the answer had a refresh token and an ID token, and, when the
    /// attempt sent a `nonce`, that ID token brought it back.
    ///
    /// # Errors
    ///
    /// As [`Endpoint::post`], those of `parse`, and [`Error::InvalidResponse`] for what is missing.
    /// `Ok(Err(_))` is the provider's refusal.
    pub async fn exchange<C: IdClaims, D: Refusal, E: From<Error>>(
        &self,
        endpoint: &Endpoint<'_>,
        client: &[(&str, &str)],
        more: &[(&str, &str)],
        parse: impl FnOnce(&[u8]) -> Result<TokenAnswer<C>, E>,
    ) -> Result<Result<SignedIn<C>, D>, E> {
        let own: &[(&str, &str)] = &[
            ("grant_type", "authorization_code"),
            ("code", self.code.expose_secret()),
            ("redirect_uri", self.redirect_uri.as_str()),
            ("code_verifier", self.verifier.expose_secret()),
        ];
        let form = [client, own, more].concat();
        let body = match endpoint.post(&form, &self.throttle).await? {
            Ok(body) => body,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let signed_in = parse(&body)?.into_signed_in()?;
        if !self.nonce_matches(signed_in.claims.nonce()) {
            return Err(Error::InvalidResponse {
                reason: "the ID token is not this sign-in's",
            }
            .into());
        }
        Ok(Ok(signed_in))
    }

    /// Whether the ID token's `nonce` is this attempt's. `true` for an attempt that sent none.
    fn nonce_matches(&self, claimed: Option<&str>) -> bool {
        self.nonce
            .as_ref()
            .is_none_or(|sent| claimed.is_some_and(|claimed| sent.matches(claimed)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hint_that_does_not_belong_into_an_address_is_left_out() {
        assert_eq!(
            usable_login_hint(Some("user@example.com")),
            Some("user@example.com")
        );
        let long = "a".repeat(321);
        for bad in [None, Some(""), Some("a\r\nb"), Some(long.as_str())] {
            assert_eq!(usable_login_hint(bad), None);
        }
    }

    #[test]
    fn a_nonce_that_was_sent_has_to_come_back() {
        let approved = |nonce: Option<&str>| Approved {
            code: AuthorizationCode::new("fake-code".to_owned()),
            nonce: nonce.map(|nonce| Nonce::new(nonce.to_owned())),
            verifier: PkceVerifier::new("fake-verifier".to_owned()),
            redirect_uri: "http://127.0.0.1:1".to_owned(),
            throttle: Throttle::default(),
        };
        assert!(approved(Some("sent")).nonce_matches(Some("sent")));
        assert!(!approved(Some("sent")).nonce_matches(Some("other")));
        assert!(!approved(Some("sent")).nonce_matches(None));
        assert!(approved(None).nonce_matches(None));
        assert!(!format!("{:?}", approved(Some("sent"))).contains("fake"));
    }
}
