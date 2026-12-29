//! A provider's OAuth error answers, without the secrets the request carried.

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use zeroize::Zeroizing;

/// The most text kept from any one field a provider sent, in bytes.
pub const TEXT_CAP: usize = 2048;

/// The start of `text`, at most [`TEXT_CAP`] bytes, cut on a character boundary.
#[must_use]
pub fn cap_str(text: &str) -> String {
    let mut end = text.len().min(TEXT_CAP);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Cuts `text` to at most [`TEXT_CAP`] bytes on a character boundary.
#[must_use]
pub fn cap_text(text: String) -> String {
    if text.len() > TEXT_CAP {
        cap_str(&text)
    } else {
        text
    }
}

/// What stands in an answer's text for a secret this crate sent.
const REMOVED: &str = "[removed]";

/// The secrets one request carried (the client secret, the authorisation code, the PKCE verifier,
/// the device code, the refresh token), each as it is, as a form encodes it, and as an address
/// does.
struct Secrets(Vec<Zeroizing<String>>);

impl Secrets {
    fn new(secrets: &[&str]) -> Self {
        let mut forms: Vec<Zeroizing<String>> = secrets
            .iter()
            .filter(|secret| !secret.is_empty())
            .flat_map(|secret| {
                let form: Zeroizing<String> =
                    Zeroizing::new(form_urlencoded::byte_serialize(secret.as_bytes()).collect());
                let in_address = Zeroizing::new(form.replace('+', "%20"));
                let in_address = Zeroizing::new(in_address.replace('*', "%2A"));
                let in_address = Zeroizing::new(in_address.replace("%7E", "~"));
                [Zeroizing::new((*secret).to_owned()), form, in_address]
            })
            .collect();
        // One may be the beginning of another: the longest goes first, so nothing of it is left.
        forms.sort_by_key(|form| std::cmp::Reverse(form.len()));
        Self(forms)
    }

    /// `text` without any of the secrets, then cut to [`TEXT_CAP`]: in this order, since a secret
    /// cut in two would not be found.
    fn clean(&self, text: String) -> String {
        cap_text(self.0.iter().fold(text, |text, form| {
            if text.contains(form.as_str()) {
                Zeroizing::new(text).replace(form.as_str(), REMOVED)
            } else {
                text
            }
        }))
    }

    /// `value` with every text in it cleaned, the names of its fields too.
    fn clean_all(&self, value: Value) -> Value {
        match value {
            Value::String(text) => Value::String(self.clean(text)),
            Value::Array(values) => values
                .into_iter()
                .map(|value| self.clean_all(value))
                .collect(),
            Value::Object(fields) => fields
                .into_iter()
                .map(|(name, value)| (self.clean(name), self.clean_all(value)))
                .collect(),
            other => other,
        }
    }
}

/// The JSON of an answer that refused a request, without the secrets the request carried.
///
/// An error may quote them, and its text goes to "Show details" and the clipboard, while nobody
/// outside this crate knows most of the values to look for. So every text is cleaned and cut to
/// [`TEXT_CAP`] before a provider crate sees any of it: there is no way to the answer as it came.
pub struct ErrorBody(Value);

impl std::fmt::Debug for ErrorBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ErrorBody").finish_non_exhaustive()
    }
}

impl ErrorBody {
    /// Reads `body`, taking out `secrets`, the values the request carried. `None` when it is not
    /// JSON.
    #[must_use]
    pub fn parse(body: &[u8], secrets: &[&str]) -> Option<Self> {
        let value = serde_json::from_slice(body).ok()?;
        Some(Self(Secrets::new(secrets).clean_all(value)))
    }

    /// The answer as `T`; `None` when it has not that shape.
    #[must_use]
    pub fn read<T: DeserializeOwned>(&self) -> Option<T> {
        T::deserialize(&self.0).ok()
    }
}

/// A provider's answer to a token or device code request that it refused, as the provider crate
/// keeps it.
pub trait Refusal: Sized {
    /// Reads the body of an answer with the error status `status`. `None` when it is not an OAuth
    /// error; the caller then gets [`Error::Status`](crate::Error::Status).
    fn read(body: &ErrorBody, status: u16) -> Option<Self>;

    /// OAuth's `error` (`invalid_grant`, `authorization_pending`).
    fn code(&self) -> &str;
}

/// An OAuth error with the fields RFC 6749 §4.1.2.1 and §5.2 give it, and Google's one more: what
/// a browser brings back, and all there is to keep for a provider without fields of its own.
///
/// Its texts are the provider's, capped at [`TEXT_CAP`], and have to be shown as plain text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OAuthError {
    /// `error`.
    pub code: String,
    /// `error_description`, empty when there is none.
    pub message: String,
    /// Google's `error_subtype`: with `invalid_grant` it tells an organisation's session rule
    /// (`invalid_rapt`) from a sign-in that was taken back.
    pub subtype: Option<String>,
    /// The HTTP status, when the answer came over HTTP (not through the browser).
    pub http_status: Option<u16>,
}

#[derive(Deserialize)]
struct RawOAuthError {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
    #[serde(default)]
    error_subtype: Option<String>,
}

impl Refusal for OAuthError {
    fn read(body: &ErrorBody, status: u16) -> Option<Self> {
        let raw: RawOAuthError = body.read()?;
        if raw.error.is_empty() {
            return None;
        }
        Some(Self {
            code: raw.error,
            message: raw.error_description.unwrap_or_default(),
            subtype: raw.error_subtype,
            http_status: Some(status),
        })
    }

    fn code(&self) -> &str {
        &self.code
    }
}

/// Whether an OAuth error to a refresh will be the same answer next time, so that the session ends:
/// every error sent as a client error (`4xx` with an OAuth body), except the ones OAuth calls
/// temporary and the provider's own in `temporary`. Transport failures, throttling, server errors
/// and answers that are not OAuth errors are not.
///
/// `temporary` has no default on purpose: a code left out signs the user out for something that
/// passes by itself.
#[must_use]
pub fn is_final(code: &str, http_status: Option<u16>, temporary: &[&str]) -> bool {
    let client_error = http_status
        .is_some_and(|status| (400..500).contains(&status) && status != 408 && status != 429);
    client_error
        && !matches!(code, "temporarily_unavailable" | "server_error")
        && !temporary.contains(&code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn read(body: &[u8], secrets: &[&str]) -> Option<OAuthError> {
        OAuthError::read(&ErrorBody::parse(body, secrets)?, 400)
    }

    #[test]
    fn a_quoted_secret_is_removed_from_every_field_whole() {
        let code = "0.AX/secret+co*de=";
        // The second secret begins with the first, and one stands across the cap.
        let longer = "0.AX/secret+co*de=-and-more";
        let padding = "x".repeat(TEXT_CAP - 5);
        let body = serde_json::json!({
            "error": format!("bad {code}"),
            "error_description": format!("{longer} 0.AX%2Fsecret%2Bco*de%3D 0.AX%2Fsecret%2Bco%2Ade%3D {padding}"),
            "error_subtype": format!("{padding}{code}"),
        });
        let error = read(body.to_string().as_bytes(), &["", code, longer]).unwrap();
        let shown = format!("{error:?}");
        for part in ["0.AX", "secret+", "secret%", "and-more"] {
            assert!(!shown.contains(part), "{part}");
        }
        assert_eq!(error.code, "bad [removed]");
        assert!(
            error
                .message
                .starts_with("[removed] [removed] [removed] xxx")
        );
        assert!(error.message.len() <= TEXT_CAP);
        assert_eq!(error.http_status, Some(400));
    }

    #[test]
    fn only_an_oauth_error_is_one() {
        for body in ["", "<html>", "{}", r#"{"error":""}"#, r#"{"error":{}}"#] {
            assert_eq!(read(body.as_bytes(), &[]), None);
        }
        let error = read(
            br#"{"error":"invalid_grant","error_description":"reauth related error (invalid_rapt)","error_subtype":"invalid_rapt"}"#,
            &[],
        )
        .unwrap();
        assert_eq!(error.code(), "invalid_grant");
        assert_eq!(error.subtype.as_deref(), Some("invalid_rapt"));
    }

    /// A provider crate reads any shape it likes and never gets a secret.
    #[test]
    fn whatever_is_read_of_an_answer_is_clean() {
        let body = br#"{"error":{"a b":["x a+b","a%20b"],"n":7},"a b":"fine"}"#;
        let body = ErrorBody::parse(body, &["a b"]).unwrap();
        assert_eq!(
            body.read::<Value>().unwrap(),
            serde_json::json!({
                "error": {REMOVED: [format!("x {REMOVED}"), REMOVED], "n": 7},
                REMOVED: "fine",
            })
        );
        assert_eq!(format!("{body:?}"), "ErrorBody { .. }");
    }

    #[test]
    fn a_providers_own_temporary_code_is_not_final() {
        assert!(is_final("rate_limit_exceeded", Some(403), &[]));
        assert!(!is_final(
            "rate_limit_exceeded",
            Some(403),
            &["rate_limit_exceeded"]
        ));
    }

    #[test]
    fn final_errors_are_client_errors_that_are_not_temporary() {
        for (code, status) in [
            ("invalid_client", 401),
            ("invalid_grant", 400),
            ("invalid_scope", 400),
        ] {
            assert!(is_final(code, Some(status), &[]), "{code}");
        }
        for (code, status) in [
            ("temporarily_unavailable", Some(400)),
            ("server_error", Some(400)),
            ("invalid_grant", Some(503)),
            ("slow_down", Some(429)),
            ("invalid_request", Some(408)),
            ("invalid_grant", None),
        ] {
            assert!(!is_final(code, status, &[]), "{code}");
        }
    }

    #[test]
    fn long_text_is_capped_on_a_character_boundary() {
        let capped = cap_text("é".repeat(TEXT_CAP));
        assert!(capped.len() <= TEXT_CAP);
        assert!(capped.chars().all(|c| c == 'é'));
    }

    proptest! {
        #[test]
        fn the_parser_never_panics(body in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = read(&body, &["a"]);
        }

        #[test]
        fn no_secret_is_left(before in ".{0,20}", secret in "[A-Z0-9+/]{8,40}", after in ".{0,20}") {
            let cleaned = Secrets::new(&[secret.as_str()]).clean(format!("{before}{secret}{after}"));
            prop_assert!(!cleaned.contains(secret.as_str()));
        }
    }
}
