//! Opening the sign-in page in the user's browser, from the daemon (ARCHITECTURE §4, §8): what may be
//! opened, and what is told when it was not. How it is opened is each system's own: the portal and
//! `xdg-open` on Linux, Windows' shell, `open` on a Mac.
//!
//! When nothing opened a browser, [`Browser::open`] returns [`NotOpened`], which the window
//! shows as "Asya Drive couldn't open a browser" with the address to copy (`docs/DESIGN.md` §7.3).
//!
//! Only [`SignInAddress`]es are opened: Microsoft's authorize addresses on [`SIGN_IN_HOST`] and
//! Google's on [`GOOGLE_SIGN_IN_HOST`], checked when one is made. The address itself is never logged; it
//! holds the sign-in's `state` and PKCE challenge.

use std::fmt;

pub use crate::sys::browser::*;

/// The host of Microsoft's sign-in addresses: its identity platform.
pub const SIGN_IN_HOST: &str = "login.microsoftonline.com";

/// The host of Google's sign-in addresses. No others are opened.
pub const GOOGLE_SIGN_IN_HOST: &str = "accounts.google.com";

/// The longest sign-in address accepted, in bytes. Microsoft's authorize addresses are a few
/// hundred bytes; browsers and portals handle far more, but nothing of ours needs it.
pub const SIGN_IN_ADDRESS_MAX: usize = 8192;

/// A sign-in address that may be opened: Microsoft's authorize endpoint,
/// `https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize`, or Google's,
/// `https://accounts.google.com/o/oauth2/v2/auth`, optionally followed by `?` and a query, at most
/// [`SIGN_IN_ADDRESS_MAX`] bytes.
///
/// - The host is a byte prefix followed by `/`, so it is exactly one of the two: nothing
///   before it can be read as a user name, nothing after it as a port or another host.
/// - The tenant is `common`, `organizations`, `consumers` or a GUID; the rest of the path is
///   exactly `oauth2/v2.0/authorize`. Google's path is exactly `o/oauth2/v2/auth`.
/// - Only the characters RFC 3986 allows in a path and a query are accepted: letters, digits,
///   `-._~`, `!&'()*+,;=`, `:@/?`, and `%` followed by two hex digits. Everything else is
///   refused, `$` included (systemd and shells give it a meaning), and so are `#`, `[`, `]`,
///   `\`, spaces, control characters and anything outside ASCII, so no browser or launcher
///   can read the address differently from this check.
#[derive(Clone, PartialEq, Eq)]
pub struct SignInAddress(String);

/// Why an address is not a [`SignInAddress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AddressRefused {
    /// It starts neither with `https://login.microsoftonline.com/` nor with
    /// `https://accounts.google.com/`.
    #[error("the address is not an https address on {SIGN_IN_HOST} or {GOOGLE_SIGN_IN_HOST}")]
    NotSignInHost,
    /// It is longer than [`SIGN_IN_ADDRESS_MAX`] bytes.
    #[error("the address is longer than {SIGN_IN_ADDRESS_MAX} bytes")]
    TooLong,
    /// It holds a character RFC 3986 does not allow in a path or query, a `$`, or a `%` not
    /// followed by two hex digits.
    #[error("the address holds a character that is not allowed in a sign-in address")]
    BadCharacter,
    /// Its path is not `/{tenant}/oauth2/v2.0/authorize` with a tenant of `common`,
    /// `organizations`, `consumers` or a GUID, nor at Google `/o/oauth2/v2/auth`.
    #[error("the address is not the provider's authorize endpoint")]
    NotAuthorizeEndpoint,
}

impl SignInAddress {
    /// Checks `address`.
    ///
    /// # Errors
    ///
    /// [`AddressRefused`] says which rule it breaks.
    pub fn new(address: &str) -> Result<Self, AddressRefused> {
        if address.len() > SIGN_IN_ADDRESS_MAX {
            return Err(AddressRefused::TooLong);
        }
        let on = |host: &str| {
            let rest = address.strip_prefix("https://")?;
            rest.strip_prefix(host)?.strip_prefix('/')
        };
        let (rest, is_google) = match (on(SIGN_IN_HOST), on(GOOGLE_SIGN_IN_HOST)) {
            (Some(rest), _) => (rest, false),
            (None, Some(rest)) => (rest, true),
            (None, None) => return Err(AddressRefused::NotSignInHost),
        };
        if !uri_characters(rest) {
            return Err(AddressRefused::BadCharacter);
        }
        let path = rest.split_once('?').map_or(rest, |(path, _query)| path);
        match path.split('/').collect::<Vec<_>>().as_slice() {
            [tenant, "oauth2", "v2.0", "authorize"] if !is_google && is_tenant(tenant) => {
                Ok(Self(address.to_owned()))
            }
            ["o", "oauth2", "v2", "auth"] if is_google => Ok(Self(address.to_owned())),
            _ => Err(AddressRefused::NotAuthorizeEndpoint),
        }
    }

    /// The address as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SignInAddress {
    /// Shows the path only: the query holds the sign-in's `state` and PKCE challenge.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.0.split('?').next().unwrap_or_default();
        if path.len() == self.0.len() {
            f.debug_tuple("SignInAddress").field(&path).finish()
        } else {
            f.debug_tuple("SignInAddress")
                .field(&format_args!("{path}?…"))
                .finish()
        }
    }
}

/// Whether `text` holds only what RFC 3986 allows in a path and a query, without `$`, and every
/// `%` starts a percent-encoded byte.
fn uri_characters(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'%' => {
                let encoded = bytes.get(index + 1..index + 3);
                if !encoded.is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit)) {
                    return false;
                }
                index += 3;
                continue;
            }
            // Unreserved, sub-delimiters but `$`, and what a path and a query add.
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'.'
            | b'_'
            | b'~'
            | b'!'
            | b'&'
            | b'\''
            | b'('
            | b')'
            | b'*'
            | b'+'
            | b','
            | b';'
            | b'='
            | b':'
            | b'@'
            | b'/'
            | b'?' => {}
            _ => return false,
        }
        index += 1;
    }
    true
}

/// Whether `tenant` is one Microsoft's authorize endpoint takes for a public client:
/// `common`, `organizations`, `consumers`, or a directory's GUID.
fn is_tenant(tenant: &str) -> bool {
    if matches!(tenant, "common" | "organizations" | "consumers") {
        return true;
    }
    let groups: Vec<&str> = tenant.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|byte| byte.is_ascii_hexdigit())
        })
}

/// The address of a page that the program names itself, such as the project's (Windows and macOS). Whether the page is
/// one to open is for who names it to know; here it is that nothing but a page in the browser can come of it.
#[cfg(any(test, not(target_os = "linux")))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageAddress(String);

#[cfg(any(test, not(target_os = "linux")))]
impl PageAddress {
    /// `address`, when it is a complete `https` address, with a host's name and nothing that has to be escaped.
    #[must_use]
    pub fn new(address: &str) -> Option<Self> {
        let rest = address.strip_prefix("https://")?;
        let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
        let plain = |byte: u8| {
            byte.is_ascii_graphic()
                && !matches!(
                    byte,
                    b'"' | b'<' | b'>' | b'\\' | b'^' | b'`' | b'{' | b'|' | b'}'
                )
        };
        let is_host = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-');
        (address.len() <= SIGN_IN_ADDRESS_MAX
            && host.starts_with(|first: char| first.is_ascii_alphanumeric())
            && host.bytes().all(is_host)
            && rest.bytes().all(plain))
        .then(|| Self(address.to_owned()))
    }

    /// The address as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Nothing opened a browser: the window shows "Asya Drive couldn't open a browser" and offers the
/// address to copy (`docs/DESIGN.md` §7.3).
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotOpened {
    /// The user closed the chooser the desktop showed (only on Linux). Nothing else is tried.
    #[error("the browser chooser was closed")]
    Cancelled,
    /// The desktop took the request but did not answer within its time; nothing else is tried, because a
    /// chooser or a browser may still be on its way.
    #[error("the desktop did not answer the request to open a browser in time")]
    TimedOut,
    /// It could not be opened, and why.
    #[error("no browser could be opened")]
    Failed(#[source] NoBrowser),
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn a_page_is_a_plain_https_address() {
        for good in [
            "https://github.com/dogusp/asya-drive",
            "https://console.cloud.google.com/apis/enableflow;apiid=drive.googleapis.com?project=a-1",
            "https://example.com",
            "https://example.com?a=%20b#c",
        ] {
            assert_eq!(PageAddress::new(good).unwrap().as_str(), good);
        }
        for bad in [
            "",
            "https://",
            "https:///etc",
            "http://example.com",
            "file:///C:/Windows/System32/calc.exe",
            "https://-example.com",
            "https://user@example.com",
            "https://example.com:8080/",
            "https://example.com/a b",
            "https://example.com/\"b",
            "https://example.com/\u{202e}",
        ] {
            assert_eq!(PageAddress::new(bad), None, "{bad}");
        }
    }

    const AUTHORIZE: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/authorize";

    #[test]
    fn only_microsofts_authorize_endpoint_is_accepted() {
        for good in [
            format!("{AUTHORIZE}?client_id=x&state=y"),
            AUTHORIZE.to_owned(),
            format!("{AUTHORIZE}?"),
            "https://login.microsoftonline.com/organizations/oauth2/v2.0/authorize?a=b".to_owned(),
            "https://login.microsoftonline.com/consumers/oauth2/v2.0/authorize?a=b".to_owned(),
            "https://login.microsoftonline.com/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0/oauth2/v2.0/authorize".to_owned(),
            "https://login.microsoftonline.com/0F1E2D3C-4B5A-6978-8796-A5B4C3D2E1F0/oauth2/v2.0/authorize".to_owned(),
            // What `url`'s form encoding produces, and the other characters RFC 3986 allows.
            format!("{AUTHORIZE}?scope=offline_access+Files.ReadWrite&redirect_uri=http%3A%2F%2F127.0.0.1%3A1234"),
            format!("{AUTHORIZE}?a=-._~!&'()*+,;=:@/?"),
        ] {
            assert_eq!(SignInAddress::new(&good).unwrap().as_str(), good);
        }
    }

    #[test]
    fn googles_authorize_endpoint_is_accepted_and_nothing_else_there() {
        let good = "https://accounts.google.com/o/oauth2/v2/auth?client_id=x&state=y";
        assert_eq!(SignInAddress::new(good).unwrap().as_str(), good);
        for bad in [
            "https://accounts.google.com/o/oauth2/auth",
            "https://accounts.google.com/o/oauth2/v2/auth/",
            "https://accounts.google.com/x/o/oauth2/v2/auth",
            "https://accounts.google.com/common/oauth2/v2.0/authorize",
            "https://accounts.google.com/Logout",
            "https://login.microsoftonline.com/o/oauth2/v2/auth",
        ] {
            let refused = Err(AddressRefused::NotAuthorizeEndpoint);
            assert_eq!(SignInAddress::new(bad), refused, "{bad}");
        }
    }

    #[test]
    fn other_hosts_and_characters_are_refused() {
        for (bad, why) in [
            (
                "https://accounts.google.com.evil.example/o/oauth2/v2/auth",
                AddressRefused::NotSignInHost,
            ),
            (
                "https://accounts.google.com:443/o/oauth2/v2/auth",
                AddressRefused::NotSignInHost,
            ),
            (
                "https://accounts.google.com/o/oauth2/v2/auth?a=$b",
                AddressRefused::BadCharacter,
            ),
            (
                "http://login.microsoftonline.com/common",
                AddressRefused::NotSignInHost,
            ),
            (
                "https://login.microsoftonline.com",
                AddressRefused::NotSignInHost,
            ),
            (
                "https://login.microsoftonline.com.evil.example/x",
                AddressRefused::NotSignInHost,
            ),
            (
                "https://login.microsoftonline.com:443/x",
                AddressRefused::NotSignInHost,
            ),
            (
                "https://user@login.microsoftonline.com/x",
                AddressRefused::NotSignInHost,
            ),
            (
                "https://evil.example/?https://login.microsoftonline.com/",
                AddressRefused::NotSignInHost,
            ),
            (
                "HTTPS://LOGIN.MICROSOFTONLINE.COM/x",
                AddressRefused::NotSignInHost,
            ),
            ("javascript:alert(1)", AddressRefused::NotSignInHost),
            ("file:///etc/passwd", AddressRefused::NotSignInHost),
            (
                "https://login.microsoftonline.com/a b",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/a\\b",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/a#frag",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/a\nb",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/ü",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/[::1]",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/a\"b",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/a<b>",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/a{b}",
                AddressRefused::BadCharacter,
            ),
            (
                "https://login.microsoftonline.com/a|b^`",
                AddressRefused::BadCharacter,
            ),
        ] {
            assert_eq!(SignInAddress::new(bad), Err(why), "{bad:?}");
        }
    }

    #[test]
    fn only_the_authorize_path_is_accepted() {
        for (bad, why) in [
            (
                "https://login.microsoftonline.com/x",
                AddressRefused::NotAuthorizeEndpoint,
            ),
            (
                "https://login.microsoftonline.com/common/oauth2/v2.0/token",
                AddressRefused::NotAuthorizeEndpoint,
            ),
            (
                "https://login.microsoftonline.com/common/oauth2/v2.0/authorize/",
                AddressRefused::NotAuthorizeEndpoint,
            ),
            (
                "https://login.microsoftonline.com/common/oauth2/authorize",
                AddressRefused::NotAuthorizeEndpoint,
            ),
            (
                "https://login.microsoftonline.com/evil/oauth2/v2.0/authorize",
                AddressRefused::NotAuthorizeEndpoint,
            ),
            (
                "https://login.microsoftonline.com/common/../common/oauth2/v2.0/authorize",
                AddressRefused::NotAuthorizeEndpoint,
            ),
            (
                "https://login.microsoftonline.com/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f/oauth2/v2.0/authorize",
                AddressRefused::NotAuthorizeEndpoint,
            ),
            (
                "https://login.microsoftonline.com/0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1fg/oauth2/v2.0/authorize",
                AddressRefused::NotAuthorizeEndpoint,
            ),
            (
                "https://login.microsoftonline.com/%63ommon/oauth2/v2.0/authorize",
                AddressRefused::NotAuthorizeEndpoint,
            ),
        ] {
            assert_eq!(SignInAddress::new(bad), Err(why), "{bad:?}");
        }
        let long = format!("{AUTHORIZE}?a={}", "a".repeat(SIGN_IN_ADDRESS_MAX));
        assert_eq!(SignInAddress::new(&long), Err(AddressRefused::TooLong));
    }

    #[test]
    fn dollar_signs_and_broken_percent_escapes_are_refused() {
        for bad in [
            "?a=$HOME",
            "?a=${HOME}",
            "?a=$$",
            "?a=%",
            "?a=%4",
            "?a=%zz",
            "?a=%4g",
            "?a=100%",
        ] {
            assert_eq!(
                SignInAddress::new(&format!("{AUTHORIZE}{bad}")),
                Err(AddressRefused::BadCharacter),
                "{bad}"
            );
        }
        assert!(SignInAddress::new(&format!("{AUTHORIZE}?a=%24HOME%2a")).is_ok());
    }

    #[test]
    fn debug_output_hides_the_query() {
        let address = SignInAddress::new(&format!("{AUTHORIZE}?state=secret-state")).unwrap();
        let printed = format!("{address:?}");
        assert_eq!(printed, format!("SignInAddress({AUTHORIZE}?…)"));
        let plain = SignInAddress::new(AUTHORIZE).unwrap();
        assert_eq!(
            format!("{plain:?}"),
            format!("SignInAddress({AUTHORIZE:?})")
        );
    }

    /// The characters a query may hold, as single characters or percent escapes.
    fn query_piece() -> impl Strategy<Value = String> {
        prop_oneof!["[A-Za-z0-9._~!&'()*+,;=:@/?-]", "%[0-9A-Fa-f]{2}",]
    }

    proptest! {
        #[test]
        fn accepted_addresses_keep_the_endpoint_and_allowed_characters_only(tail in ".{0,200}") {
            let candidate = format!("{AUTHORIZE}?{tail}");
            if let Ok(address) = SignInAddress::new(&candidate) {
                let prefix = format!("{AUTHORIZE}?");
                let refused: &[u8] = b"$#[]\\\"<>{}|^`";
                let starts = address.as_str().starts_with(&prefix);
                let allowed = address
                    .as_str()
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && !refused.contains(&b));
                prop_assert!(starts);
                prop_assert!(allowed);
            }
        }

        #[test]
        fn every_query_of_allowed_characters_is_accepted(
            pieces in proptest::collection::vec(query_piece(), 0..100),
        ) {
            let candidate = format!("{AUTHORIZE}?{}", pieces.concat());
            prop_assert!(SignInAddress::new(&candidate).is_ok(), "{candidate}");
        }

        #[test]
        fn nothing_else_is_accepted(any in ".{0,200}") {
            prop_assume!(!any.starts_with("https://login.microsoftonline.com/"));
            prop_assert!(SignInAddress::new(&any).is_err());
        }

        #[test]
        fn no_other_path_is_accepted(path in "[A-Za-z0-9./-]{0,80}") {
            prop_assume!(![
                "common/oauth2/v2.0/authorize",
                "organizations/oauth2/v2.0/authorize",
                "consumers/oauth2/v2.0/authorize",
            ].contains(&path.as_str()));
            prop_assume!(!path.ends_with("/oauth2/v2.0/authorize"));
            let candidate = format!("https://login.microsoftonline.com/{path}");
            prop_assert!(SignInAddress::new(&candidate).is_err());
        }
    }
}
