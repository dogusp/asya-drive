//! Signing in to a cloud drive for Asya Drive: the part that every provider shares (ARCHITECTURE
//! §5, "The sign-in code"). No provider's address, error code or identity is in here, and no Qt, D-Bus or
//! Secret Service.
//!
//! A provider crate builds its sign-in from these:
//!
//! - [`BrowserAttempt`]: the authorisation code flow with PKCE `S256` and a fresh `state` through the
//!   system browser and a loopback redirect, or with the redirect's address pasted by the user
//!   ([`PastedRedirect`]). The code is exchanged with [`Approved::exchange`].
//! - [`DeviceAttempt`]: the device code flow, for a provider that offers it for the scopes needed.
//! - [`Endpoint`]: the requests to a token endpoint. A refusal is data ([`Refusal`]), without the
//!   secrets that were sent; [`parse_token_answer`] and [`id_token_claims`] read a success.
//! - [`Session`]: hands out access tokens and renews them, one request at a time.
//! - [`http`]: the HTTPS client, retries, `Retry-After` and bounded bodies, for the provider's API
//!   too.
//!
//! What it guarantees:
//!
//! - The loopback listener binds `127.0.0.1` (and `::1` for a redirect to `localhost`) alone, on a
//!   free port, accepts the one `GET` whose `state` matches and ignores everything else, and gives up
//!   after 10 minutes or when cancelled.
//! - Secrets (tokens, codes, verifiers, device codes, a client secret) are zeroised on drop, never
//!   logged, their `Debug` is redacted, and they are taken out of a provider's error before its text
//!   is kept. An [`Error`]'s text never holds the provider's words.
//! - HTTPS alone, through rustls with the system's root store; no redirects are followed.
//! - A sign-in without a refresh token or an ID token, or whose ID token has not the `nonce` that was
//!   sent, gives no tokens.
//! - A rotated refresh token is handed over before anything uses it, also when whoever asked for the
//!   refresh gave up meanwhile. What a refresh answered for another account is never used; the
//!   provider crate says which account that is, and what an answer without an ID token means.

mod browser;
mod cancel;
mod device;
mod error;
pub mod http;
mod id_token;
mod loopback;
mod pkce;
mod refusal;
mod secret;
mod session;
mod token;

pub use browser::{
    Approved, Authorization, BrowserAttempt, NotTaken, PastedRedirect, SignInUrl, usable_login_hint,
};
pub use cancel::CancelHandle;
pub use device::{DeviceAttempt, VerificationAddresses};
pub use error::Error;
pub use id_token::id_token_claims;
pub use loopback::LoopbackHost;
pub use refusal::{ErrorBody, OAuthError, Refusal, TEXT_CAP, cap_str, cap_text, is_final};
pub use secret::{AccessToken, ClientSecret, RefreshToken, zeroizing_bytes};
pub use session::{OtherTokens, Provider, RefreshFailure, Renewing, Session, SessionError};
pub use token::{Body, Endpoint, Fewer, IdClaims, SignedIn, TokenAnswer, parse_token_answer};

/// Entry points for the fuzz targets (`fuzz/`, and those of the provider crates) and the property
/// tests: the parsers of input that comes from outside, each total (never panics) for any bytes.
#[cfg(feature = "fuzzing")]
#[doc(hidden)]
pub mod fuzzing {
    use crate::secret::State;
    use crate::{ErrorBody, Fewer, OAuthError, Refusal as _, VerificationAddresses};

    /// The `state` the redirect parser is given.
    pub const STATE: &str = "fuzz-state-0123456789abcdefghijklmnopqrstuv";
    /// The listener port the redirect parser is given.
    pub const PORT: u16 = 41234;

    /// Parses a loopback request head; `true` when it would be accepted.
    #[must_use]
    pub fn redirect_request(head: &[u8]) -> bool {
        matches!(
            crate::loopback::parse_request(head, &State::new(STATE.to_owned()), PORT),
            crate::loopback::Verdict::Accept(_)
        )
    }

    /// Parses a pasted redirect address; `true` when it would be accepted.
    #[must_use]
    pub fn pasted_address(text: &[u8]) -> bool {
        let Ok(text) = std::str::from_utf8(text) else {
            return false;
        };
        matches!(
            crate::loopback::parse_address(text, &State::new(STATE.to_owned()), PORT),
            crate::loopback::Verdict::Accept(_)
        )
    }

    /// Parses a device code endpoint's answer; `true` when it would be accepted.
    #[must_use]
    pub fn device_code(body: &[u8], addresses: &VerificationAddresses) -> bool {
        crate::device::parse_device_code_answer(body, addresses).is_ok()
    }

    /// Runs every parser of a sign-in endpoint's answers on `body`.
    ///
    /// # Panics
    ///
    /// When a secret that was sent is left in an error: that is a bug, and the fuzz target's
    /// finding.
    pub fn oauth_json(body: &[u8]) {
        const SECRET: &str = "FAKE/SECRET+0123456789";
        let addresses = VerificationAddresses {
            known: &[("sign-in.example", "/device")],
            refusal: "another address",
        };
        let _ = device_code(body, &addresses);
        for fewer in [Fewer::Refuse, Fewer::Accept] {
            let _ = crate::parse_token_answer(
                body,
                |granted| {
                    if granted.contains("files") {
                        Vec::new()
                    } else {
                        vec!["files"]
                    }
                },
                fewer,
                crate::id_token_claims::<serde_json::Value>,
            );
        }
        let refused = ErrorBody::parse(body, &[SECRET]);
        if let Some(error) = refused.and_then(|body| OAuthError::read(&body, 400)) {
            for text in [
                Some(&error.code),
                Some(&error.message),
                error.subtype.as_ref(),
            ]
            .into_iter()
            .flatten()
            {
                assert!(!text.contains(SECRET), "a secret is left");
            }
        }
        if let Ok(token) = std::str::from_utf8(body) {
            let _ = crate::id_token_claims::<serde_json::Value>(token);
        }
    }
}
