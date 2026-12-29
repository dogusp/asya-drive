//! Google's addresses: fixed `https` constants, one host for the drive and two for signing in.
//!
//! **How tests reach a fake server, and why shipped programs cannot**: as in `crates/onedrive`
//! (`src/endpoints.rs` there has the whole reasoning). Another address can only be given with the
//! `test-endpoints` feature, which only this crate's own `[dev-dependencies]` entry enables, and
//! it must be plain `http` on a loopback address.

use std::time::Duration;

use asya_drive_auth::http::{REQUEST_TIMEOUT, Timing as Retry};
use url::Url;

use crate::error::Error;

/// The host of every request about the drive: the API, content, and upload sessions.
const GOOGLE: &str = "https://www.googleapis.com/";

/// Where the user signs in, and where tokens are given
/// (<https://developers.google.com/identity/protocols/oauth2/native-app>).
const AUTHORIZE: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN: &str = "https://oauth2.googleapis.com/token";

/// Timing. Fixed in production; shorter waits for tests so they do not sleep.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timing {
    /// The waits, as `asya-drive-auth` counts them.
    pub(crate) retry: Retry,
    /// How long one request may take, and how long a transfer may stay silent.
    pub(crate) patience: Duration,
    /// The slowest an upload may be: this many bytes in a second, on top of `patience`.
    pub(crate) upload_rate: usize,
    /// The slowest a download may be: this many bytes in this time.
    pub(crate) slowest: (u64, Duration),
}

impl Timing {
    pub(crate) const PRODUCTION: Self = Self {
        retry: Retry::PRODUCTION,
        patience: REQUEST_TIMEOUT,
        upload_rate: 32 * 1024,
        slowest: (180 * 1024, Duration::from_secs(180)),
    };
}

/// Where requests go.
#[derive(Clone, Debug)]
pub(crate) struct Endpoints {
    base: Url,
    /// The page the browser opens for a sign-in.
    pub(crate) authorize: Url,
    /// Where codes and refresh tokens are exchanged.
    pub(crate) token: Url,
    pub(crate) timing: Timing,
    /// Whether this is the test address: plain HTTP to loopback, no proxy.
    pub(crate) is_test: bool,
}

impl Endpoints {
    /// Google's own address.
    pub(crate) fn google() -> Result<Self, Error> {
        Ok(Self {
            base: Url::parse(GOOGLE).map_err(|_| BAD_ADDRESS)?,
            authorize: Url::parse(AUTHORIZE).map_err(|_| BAD_ADDRESS)?,
            token: Url::parse(TOKEN).map_err(|_| BAD_ADDRESS)?,
            timing: Timing::PRODUCTION,
            is_test: false,
        })
    }

    /// A fake server's address, with short waits.
    #[cfg(feature = "test-endpoints")]
    pub(crate) fn for_tests(base: &str) -> Result<Self, Error> {
        let base = Url::parse(base).map_err(|_| BAD_ADDRESS)?;
        let is_loopback = matches!(base.host_str(), Some("127.0.0.1" | "[::1]" | "localhost"));
        if base.scheme() != "http" || !is_loopback || base.path() != "/" {
            return Err(BAD_ADDRESS);
        }
        Ok(Self {
            authorize: base.join("o/oauth2/v2/auth").map_err(|_| BAD_ADDRESS)?,
            token: base.join("token").map_err(|_| BAD_ADDRESS)?,
            base,
            // Short waits, and as much time for the work itself as in production: a slow machine
            // must not fail a test.
            timing: Timing {
                retry: Retry {
                    retry_base: Duration::from_millis(5),
                    retry_cap: Duration::from_millis(20),
                    min_retry_wait: Duration::from_millis(5),
                    ..Retry::PRODUCTION
                },
                ..Timing::PRODUCTION
            },
            is_test: true,
        })
    }

    /// The address of `path` with `query`, each value percent-encoded. `path` is made of fixed
    /// text and of ids, which need no encoding ([`ItemId`](crate::ItemId)).
    pub(crate) fn address(&self, path: &str, query: &[(&str, &str)]) -> Result<Url, Error> {
        let mut url = self.base.join(path).map_err(|_| BAD_ADDRESS)?;
        if url.origin() != self.base.origin() || url.path().trim_start_matches('/') != path {
            return Err(BAD_ADDRESS);
        }
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        Ok(url)
    }

    /// Whether `url` is on the server the access token belongs to.
    pub(crate) fn is_ours(&self, url: &Url) -> bool {
        url.origin() == self.base.origin()
    }
}

const BAD_ADDRESS: Error = Error::InvalidResponse {
    reason: "an address could not be built",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_built_on_googles_host_alone() {
        let google = Endpoints::google().unwrap();
        let url = google
            .address(
                "drive/v3/files",
                &[("q", "name = 'a&b'"), ("pageSize", "1")],
            )
            .unwrap();
        assert_eq!(
            url.as_str(),
            "https://www.googleapis.com/drive/v3/files?q=name+%3D+%27a%26b%27&pageSize=1"
        );
        assert!(google.is_ours(&url));
        // The access token goes to neither of these.
        for sign_in in [&google.authorize, &google.token] {
            assert!(sign_in.scheme() == "https" && !google.is_ours(sign_in));
        }
        for path in [
            "//evil.example/x",
            "https://evil.example/x",
            "a/../b",
            "a?b",
        ] {
            assert!(google.address(path, &[]).is_err(), "{path}");
        }
    }

    #[cfg(feature = "test-endpoints")]
    #[test]
    fn a_test_address_is_on_this_computer() {
        assert!(Endpoints::for_tests("http://127.0.0.1:1234/").is_ok());
        for other in [
            "https://127.0.0.1:1234/",
            "http://192.0.2.1/",
            "http://localhost.example/",
            "http://127.0.0.1/x",
        ] {
            assert!(Endpoints::for_tests(other).is_err(), "{other}");
        }
    }
}
