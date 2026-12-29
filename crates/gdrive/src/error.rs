//! Errors, typed as in `crates/onedrive`, so that the daemon can say what each means for the user.
//!
//! Google's own reason and message are kept as data ([`ProviderDetails`]) for "Show details" and
//! never become part of an error's `Display`: a message may hold a file's id or an address.

use std::fmt::Write as _;
use std::io;
use std::time::Duration;

use serde::Deserialize;

/// What can go wrong while talking to Google Drive.
///
/// Every variant but [`SignInAgain`](Self::SignInAgain), [`SignInExpired`](Self::SignInExpired),
/// [`Declined`](Self::Declined), [`ClientRefused`](Self::ClientRefused),
/// [`ApiNotEnabled`](Self::ApiNotEnabled), [`PermissionsNotGranted`](Self::PermissionsNotGranted),
/// [`BlockedByPolicy`](Self::BlockedByPolicy), [`AnotherAccount`](Self::AnotherAccount) and
/// [`AnotherDrive`](Self::AnotherDrive) may pass by itself. **None of them says anything about a file**: nothing is deleted because of one.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Google could not be reached: no network, DNS, TLS or a connection that broke.
    #[error("Google could not be reached")]
    Offline {
        /// The transport error, without any address.
        #[source]
        source: reqwest::Error,
    },
    /// Google asked to slow down (`403` with a rate limit's reason, `429`, `503`) for longer than
    /// this crate waits by itself, or kept asking after several attempts.
    #[error("Google asked to wait before trying again")]
    Throttled {
        /// How long to wait. Google rarely says; then it is this crate's own back-off.
        retry_after: Option<Duration>,
    },
    /// The account's sign-in no longer works, or Google refused a token that was just refreshed.
    #[error("the account has to sign in again")]
    SignInAgain {
        /// Google's answer, when it sent one.
        details: Option<Box<ProviderDetails>>,
    },
    /// The sign-in no longer works, because its time was over or most likely so ([`Expiry`]).
    #[error("the sign-in was good for a limited time, which is over")]
    SignInExpired {
        /// Whose time it was, as far as it can be known.
        because: Expiry,
        /// Google's answer.
        details: Box<ProviderDetails>,
    },
    /// The user said no on Google's page.
    #[error("the sign-in was declined")]
    Declined {
        /// Google's answer.
        details: Box<ProviderDetails>,
    },
    /// Google does not take the user's own client: it has to be put right in Google's console, or
    /// typed in again.
    #[error("Google does not accept the client: {problem}")]
    ClientRefused {
        /// What is wrong with it.
        problem: ClientProblem,
        /// Google's answer.
        details: Box<ProviderDetails>,
    },
    /// The tokens are another Google account's than the one that signed in.
    #[error("the sign-in belongs to another Google account")]
    AnotherAccount,
    /// The project of the client id in use has not switched on the Google Drive API
    /// (`accessNotConfigured`): likely with a client id of the user's own.
    #[error("the Google Drive API is not enabled for this client id")]
    ApiNotEnabled {
        /// Google's answer.
        details: Box<ProviderDetails>,
    },
    /// The sign-in does not cover Google Drive (`insufficientPermissions`): the user left the
    /// permission out.
    #[error("the sign-in did not grant access to Google Drive")]
    PermissionsNotGranted {
        /// Google's answer.
        details: Box<ProviderDetails>,
    },
    /// The administrators of the user's organisation do not allow apps to use Drive
    /// (`domainPolicy`).
    #[error("the organisation's policy does not allow this app to use Google Drive")]
    BlockedByPolicy {
        /// Google's answer.
        details: Box<ProviderDetails>,
    },
    /// The account's My Drive is not the one asked about: its root folder has another id. Nothing
    /// may be compared with it.
    #[error("the account's drive is another one than expected")]
    AnotherDrive,
    /// The account may see this folder and not what is in it (`canListChildren` is `false`: a folder
    /// with limited access). Google answers a listing of it with nothing, which must not be taken
    /// for an empty folder.
    #[error("what is in the folder may not be seen")]
    ContentsHidden,
    /// The caller cancelled a sign-in. From a [`Session`](crate::Session): another one
    /// [took over](crate::Session::take_over), or the runtime ended. The sign-in is good then, and nobody
    /// has to be told.
    #[error("the sign-in was cancelled")]
    Aborted,
    /// A sign-in waited too long for its answer.
    #[error("the sign-in took too long")]
    TimedOut,
    /// Google said that its listing is not complete (`incompleteSearch`). It is not used: what is
    /// left out would look deleted.
    #[error("Google could not list the whole drive")]
    IncompleteListing,
    /// Google answered with an error this crate does not single out.
    #[error("Google answered with an error")]
    Provider {
        /// Google's answer.
        details: Box<ProviderDetails>,
    },
    /// Google's answer did not have the documented shape.
    #[error("Google's answer could not be understood: {reason}")]
    InvalidResponse {
        /// What was wrong, a fixed sentence.
        reason: &'static str,
    },
    /// Something on this computer failed (reading a file to upload, the TLS set-up).
    #[error("{context}")]
    Local {
        /// What failed, a fixed sentence.
        context: &'static str,
        /// The system's error.
        #[source]
        source: io::Error,
    },
}

impl Error {
    /// A transport error, without the address it was about: an upload's address is a secret, and
    /// a search holds a file's name.
    pub(crate) fn offline(error: reqwest::Error) -> Self {
        Self::Offline {
            source: error.without_url(),
        }
    }

    /// A stable code for this error, the same in every version: for the daemon's D-Bus errors,
    /// logs and tests.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Offline { .. } => "offline",
            Self::Throttled { .. } => "throttled",
            Self::SignInAgain { .. } => "sign_in_again",
            Self::SignInExpired { .. } => "sign_in_expired",
            Self::Declined { .. } => "declined",
            Self::ClientRefused { problem, .. } => problem.code(),
            Self::AnotherAccount => "another_account",
            Self::ApiNotEnabled { .. } => "api_not_enabled",
            Self::PermissionsNotGranted { .. } => "permissions_not_granted",
            Self::BlockedByPolicy { .. } => "blocked_by_policy",
            Self::AnotherDrive => "another_drive",
            Self::ContentsHidden => "contents_hidden",
            Self::Aborted => "aborted",
            Self::TimedOut => "timed_out",
            Self::IncompleteListing => "incomplete_listing",
            Self::Provider { .. } => "provider_error",
            Self::InvalidResponse { .. } => "invalid_response",
            Self::Local { .. } => "local_failure",
        }
    }

    /// A copy of this error, for a session that stopped with it; `None` for one that never stops a
    /// session.
    pub(crate) fn replay(&self) -> Option<Self> {
        Some(match self {
            Self::SignInAgain { details } => Self::SignInAgain {
                details: details.clone(),
            },
            Self::SignInExpired { because, details } => Self::SignInExpired {
                because: *because,
                details: details.clone(),
            },
            Self::ClientRefused { problem, details } => Self::ClientRefused {
                problem: *problem,
                details: details.clone(),
            },
            Self::PermissionsNotGranted { details } => Self::PermissionsNotGranted {
                details: details.clone(),
            },
            Self::BlockedByPolicy { details } => Self::BlockedByPolicy {
                details: details.clone(),
            },
            Self::Provider { details } => Self::Provider {
                details: details.clone(),
            },
            Self::AnotherAccount => Self::AnotherAccount,
            _ => return None,
        })
    }

    /// Google's reason and message, for "Show details", when the error carries them.
    #[must_use]
    pub fn details(&self) -> Option<&ProviderDetails> {
        match self {
            Self::SignInExpired { details, .. }
            | Self::Declined { details }
            | Self::ClientRefused { details, .. }
            | Self::ApiNotEnabled { details }
            | Self::PermissionsNotGranted { details }
            | Self::BlockedByPolicy { details }
            | Self::Provider { details } => Some(details),
            Self::SignInAgain { details } => details.as_deref(),
            _ => None,
        }
    }

    /// Plain text for "Show details" and "Copy details"; `None` when there is nothing more to say
    /// than the error itself. It may hold Google's words: show it as plain text, never log it.
    #[must_use]
    pub fn details_text(&self) -> Option<String> {
        if let Some(details) = self.details() {
            return Some(details.to_text());
        }
        let mut text = format!("Error: {}\n", self.code());
        match self {
            Self::InvalidResponse { reason } => {
                let _ = writeln!(text, "Reason: {reason}");
            }
            Self::Local { context, source } => {
                let _ = writeln!(text, "What failed: {context}");
                let _ = writeln!(text, "System error: {source}");
            }
            Self::Throttled {
                retry_after: Some(wait),
            } => {
                let _ = writeln!(text, "Retry after: {} seconds", wait.as_secs());
            }
            Self::Offline { source } => {
                let _ = writeln!(text, "Transport error: {source}");
                let mut cause = std::error::Error::source(source);
                while let Some(inner) = cause {
                    let _ = writeln!(text, "Caused by: {inner}");
                    cause = std::error::Error::source(inner);
                }
            }
            _ => return None,
        }
        Some(text)
    }
}

/// Why a sign-in ended by itself. Google gives one answer (`invalid_grant`) for all of these and for
/// access that was taken back, so where two causes look the same both are named: the user is told
/// both.
///
/// A project whose publishing status is "Testing" gets sign-ins of 7 days. The user publishes it
/// ("Publish app"), and signs in again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Expiry {
    /// The user gave access for a limited time, and Google said at the sign-in when it ends.
    TimeLimit,
    /// Google said at the sign-in that it ends after about 7 days: the project is in "Testing", or
    /// the user gave access for a week.
    TestingOrTimeLimit,
    /// Google said nothing, and the sign-in worked for 7 to 14 days at most: the project is in
    /// "Testing", or the access was taken back just then (by the user, or because their password or
    /// their organisation's rules changed).
    TestingOrTakenBack,
}

/// What is wrong with a client of the user's own in Google's console.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ClientProblem {
    /// Google knows no client with this id: it was not copied whole, or its project is gone.
    #[error("there is none with this ID")]
    NotFound,
    /// It was deleted, by hand or by Google after six months without use. It can be restored for
    /// 30 days.
    #[error("it was deleted")]
    Deleted,
    /// The secret is not this client's, or was disabled.
    #[error("its secret is wrong")]
    WrongSecret,
    /// Google refused it when it was asked for a new access token, after the sign-in had worked: its
    /// secret was replaced, or it does not exist any more. Google's answer is the same.
    #[error("its secret is no longer valid, or it no longer exists")]
    SecretReplacedOrGone,
    /// It is not one for a "Desktop app": another type does not take the redirect to this computer.
    #[error("it is not for a desktop app")]
    WrongType,
    /// Its project is for the members of an organisation (user type "Internal"), and this account is
    /// none.
    #[error("it is for the members of an organisation")]
    OutsideOrganisation,
    /// Its project is for the account that made it alone (user type "Personal"), and this is another.
    #[error("it is for the account that made it")]
    OfAnotherAccount,
}

impl ClientProblem {
    /// The code of the error that has this problem ([`Error::code`]).
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::NotFound => "client_not_found",
            Self::Deleted => "client_deleted",
            Self::WrongSecret => "client_secret_wrong",
            Self::SecretReplacedOrGone => "client_secret_replaced_or_gone",
            Self::WrongType => "client_type_wrong",
            Self::OutsideOrganisation => "client_of_organisation",
            Self::OfAnotherAccount => "client_of_another_account",
        }
    }
}

/// The codes Google writes on its own page when it refuses a sign-in there, each with the code
/// ([`Error::code`]) of the error that means the same. Google then sends the browser nowhere and
/// Asya Drive hears nothing, so the user is told what they mean while the sign-in waits.
///
/// `not_a_test_user` has no error, as nothing but the page shows it: the project's status is "Testing"
/// and the account is not on its list of test users. There `access_denied` means that; the same code
/// in a redirect means that the user said no ([`Error::Declined`]).
///
/// `invalid_request` says only that the request was wrong. Asya Drive's is always the same, so what
/// is left is a client that does not allow this way of signing in: one of another type.
///
/// Most are from Google's page on the [flow for desktop
/// apps](https://developers.google.com/identity/protocols/oauth2/native-app), `client_user_mismatch`
/// from the one on the [app's audience](https://support.google.com/cloud/answer/15549945).
/// `invalid_client` is on neither: the [flow for web
/// servers](https://developers.google.com/identity/protocols/oauth2/web-server) has it for a wrong
/// secret, which is not in this address, so here it is taken for a wrong id. `access_denied` for a
/// missing test user is known from reports alone. The live tests settle these.
pub const GOOGLES_PAGE: &[(&str, &str)] = &[
    ("access_denied", "not_a_test_user"),
    ("admin_policy_enforced", "blocked_by_policy"),
    ("client_user_mismatch", "client_of_another_account"),
    ("deleted_client", "client_deleted"),
    ("invalid_client", "client_not_found"),
    ("invalid_request", "client_type_wrong"),
    ("org_internal", "client_of_organisation"),
    ("redirect_uri_mismatch", "client_type_wrong"),
];

/// The words of a refusal at sign-in; `error_subtype` stands behind the code.
impl From<asya_drive_auth::OAuthError> for ProviderDetails {
    fn from(error: asya_drive_auth::OAuthError) -> Self {
        let reason = match error.subtype {
            Some(subtype) => format!("{} ({subtype})", error.code),
            None => error.code,
        };
        Self {
            reason,
            message: error.message,
            http_status: error.http_status,
        }
    }
}

impl From<asya_drive_auth::Error> for Error {
    fn from(error: asya_drive_auth::Error) -> Self {
        use asya_drive_auth::Error as Shared;

        match error {
            Shared::Aborted => Self::Aborted,
            Shared::TimedOut => Self::TimedOut,
            Shared::Offline { source } => Self::Offline { source },
            Shared::Throttled { retry_after } => Self::Throttled { retry_after },
            Shared::Status { status } => Self::Provider {
                details: Box::new(ProviderDetails {
                    http_status: Some(status),
                    ..ProviderDetails::default()
                }),
            },
            Shared::InvalidResponse { reason } => Self::InvalidResponse { reason },
            Shared::PermissionsNotGranted { missing } => Self::PermissionsNotGranted {
                details: Box::new(ProviderDetails {
                    message: format!("Not granted: {}", missing.join(" ")),
                    ..ProviderDetails::default()
                }),
            },
            Shared::Local { context, source } => Self::Local { context, source },
        }
    }
}

/// Google's own words about an error: for the user who asks for details, never for a log (the
/// message may name a file's id or an e-mail address).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderDetails {
    /// `error.errors[0].reason` (`rateLimitExceeded`), or `error.status`; at sign-in the OAuth error
    /// code. Empty when Google gave none.
    pub reason: String,
    /// `error.message`, or `error_description` at sign-in.
    pub message: String,
    /// The HTTP status.
    pub http_status: Option<u16>,
}

impl ProviderDetails {
    /// Plain text for "Copy details": one `Name: value` line per field that is set.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut text = String::new();
        if !self.reason.is_empty() {
            let _ = writeln!(text, "Error: {}", self.reason);
        }
        if !self.message.is_empty() {
            let _ = writeln!(text, "Message: {}", self.message);
        }
        if let Some(status) = self.http_status {
            let _ = writeln!(text, "HTTP status: {status}");
        }
        text
    }
}

/// The longest text kept of an error's message or reason, in characters.
const MAX_TEXT: usize = 1000;

/// An answer whose status is an error: the status and every reason in its body.
#[derive(Clone, Debug)]
pub(crate) struct Failure {
    pub(crate) status: u16,
    reasons: Vec<String>,
    details: ProviderDetails,
}

#[derive(Default, Deserialize)]
struct RawFailure {
    error: Option<RawError>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawError {
    message: serde_json::Value,
    status: serde_json::Value,
    errors: Vec<RawReason>,
    /// The form of Google's newer APIs (<https://google.aip.dev/193>): `ErrorInfo` has a reason.
    details: Vec<RawReason>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct RawReason {
    reason: serde_json::Value,
}

fn short(value: &serde_json::Value) -> Option<String> {
    let text = value.as_str()?;
    (!text.is_empty()).then(|| text.chars().take(MAX_TEXT).collect())
}

impl Failure {
    /// Reads an error answer. A body that is not Google's JSON says nothing, and the status still
    /// counts.
    pub(crate) fn parse(status: u16, body: &[u8]) -> Self {
        let raw = serde_json::from_slice::<RawFailure>(body)
            .ok()
            .and_then(|raw| raw.error)
            .unwrap_or_default();
        let mut reasons: Vec<String> = (raw.errors.iter().chain(&raw.details))
            .filter_map(|error| short(&error.reason))
            .take(16)
            .collect();
        reasons.extend(short(&raw.status));
        let details = ProviderDetails {
            reason: reasons.first().cloned().unwrap_or_default(),
            message: short(&raw.message).unwrap_or_default(),
            http_status: Some(status),
        };
        Self {
            status,
            reasons,
            details,
        }
    }

    /// Whether Google gave one of these reasons.
    pub(crate) fn says(&self, reasons: &[&str]) -> bool {
        (self.reasons.iter()).any(|given| reasons.contains(&given.as_str()))
    }

    /// Google's reason, for logs: a fixed word of its API, and nothing when it is not one.
    pub(crate) fn reason(&self) -> &str {
        let reason = &self.details.reason;
        let is_word = reason.len() <= 64
            && (reason.bytes()).all(|byte| byte.is_ascii_alphabetic() || byte == b'_');
        if is_word { reason } else { "" }
    }

    pub(crate) fn details(&self) -> ProviderDetails {
        self.details.clone()
    }

    /// Whether Google asked to slow down. The rate limits come as `403` too, told from a missing
    /// permission by the reason alone (<https://developers.google.com/workspace/drive/api/guides/handle-errors>).
    pub(crate) fn is_rate_limit(&self) -> bool {
        self.status == 429 || self.status == 403 && self.says(RATE_LIMITS)
    }

    /// Whether the limit is a whole day's.
    pub(crate) fn is_daily_limit(&self) -> bool {
        self.says(&["dailyLimitExceeded"])
    }

    /// The error of an answer that says nothing about the item asked for.
    pub(crate) fn into_error(self) -> Error {
        let details = Box::new(self.details());
        match self.status {
            401 => Error::SignInAgain {
                details: Some(details),
            },
            403 if self.says(&["accessNotConfigured", "SERVICE_DISABLED"]) => {
                Error::ApiNotEnabled { details }
            }
            403 if self.says(&["insufficientPermissions", "ACCESS_TOKEN_SCOPE_INSUFFICIENT"]) => {
                Error::PermissionsNotGranted { details }
            }
            403 if self.says(&["domainPolicy"]) => Error::BlockedByPolicy { details },
            _ => Error::Provider { details },
        }
    }

    /// Whether the error is about the account or the app, not about the item asked for.
    pub(crate) fn is_about_the_account(&self) -> bool {
        matches!(
            self.clone().into_error(),
            Error::SignInAgain { .. }
                | Error::ApiNotEnabled { .. }
                | Error::PermissionsNotGranted { .. }
                | Error::BlockedByPolicy { .. }
        )
    }
}

/// The reasons of a `403` that means "slower". `sharingRateLimitExceeded` is about sharing, which
/// this crate does not do, and `downloadQuotaExceeded` about one file.
const RATE_LIMITS: &[&str] = &[
    "rateLimitExceeded",
    "userRateLimitExceeded",
    "dailyLimitExceeded",
    "RATE_LIMIT_EXCEEDED",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(status: u16, reason: &str) -> Failure {
        let body = format!(
            r#"{{"error":{{"code":{status},"message":"About file 1abc","errors":[{{"domain":"global","reason":"{reason}","message":"About file 1abc"}}]}}}}"#
        );
        Failure::parse(status, body.as_bytes())
    }

    #[test]
    fn a_403_is_a_limit_or_a_refusal_by_its_reason() {
        for (status, reason, limit) in [
            (403, "userRateLimitExceeded", true),
            (403, "rateLimitExceeded", true),
            (403, "dailyLimitExceeded", true),
            (429, "rateLimitExceeded", true),
            (429, "", true),
            (403, "insufficientFilePermissions", false),
            (403, "storageQuotaExceeded", false),
            (403, "downloadQuotaExceeded", false),
            (403, "", false),
            (400, "rateLimitExceeded", false),
        ] {
            assert_eq!(
                failure(status, reason).is_rate_limit(),
                limit,
                "{status} {reason}"
            );
        }
    }

    #[test]
    fn errors_about_the_account_have_their_own_types() {
        for (status, reason, code) in [
            (401, "authError", "sign_in_again"),
            (403, "accessNotConfigured", "api_not_enabled"),
            (403, "insufficientPermissions", "permissions_not_granted"),
            (403, "domainPolicy", "blocked_by_policy"),
            (403, "insufficientFilePermissions", "provider_error"),
            (404, "notFound", "provider_error"),
        ] {
            let failure = failure(status, reason);
            assert_eq!(
                failure.is_about_the_account(),
                code != "provider_error",
                "{reason}"
            );
            let error = failure.into_error();
            assert_eq!(error.code(), code);
            assert!(!error.to_string().contains("1abc"));
            assert!(error.details_text().unwrap().contains("About file 1abc"));
        }
    }

    #[test]
    fn a_body_that_is_not_googles_leaves_the_status() {
        for body in [
            &b""[..],
            b"<html>",
            b"[]",
            b"{\"error\":3}",
            b"{\"error\":{\"errors\":null}}",
        ] {
            let failure = Failure::parse(502, body);
            assert_eq!(failure.status, 502);
            assert_eq!(failure.reason(), "");
        }
        let newer = Failure::parse(403, br#"{"error":{"status":"PERMISSION_DENIED"}}"#);
        assert_eq!(newer.reason(), "PERMISSION_DENIED");
    }

    #[test]
    fn the_reasons_of_googles_newer_errors_are_found() {
        for (reason, code) in [
            ("SERVICE_DISABLED", "api_not_enabled"),
            ("ACCESS_TOKEN_SCOPE_INSUFFICIENT", "permissions_not_granted"),
        ] {
            let body = format!(
                r#"{{"error":{{"code":403,"status":"PERMISSION_DENIED","errors":[{{"reason":"forbidden"}}],"details":[{{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"{reason}","domain":"googleapis.com"}},{{"@type":"type.googleapis.com/google.rpc.LocalizedMessage","message":"x"}}]}}}}"#
            );
            let failure = Failure::parse(403, body.as_bytes());
            assert_eq!(failure.into_error().code(), code);
        }
    }

    #[test]
    fn a_shared_failure_keeps_its_meaning() {
        use asya_drive_auth::Error as Shared;
        for (shared, code) in [
            (Shared::Aborted, "aborted"),
            (Shared::TimedOut, "timed_out"),
            (Shared::Throttled { retry_after: None }, "throttled"),
            (Shared::Status { status: 502 }, "provider_error"),
            (Shared::InvalidResponse { reason: "x" }, "invalid_response"),
            (
                Shared::PermissionsNotGranted { missing: vec!["x"] },
                "permissions_not_granted",
            ),
        ] {
            assert_eq!(Error::from(shared).code(), code);
        }
    }

    #[test]
    fn a_session_that_stopped_gives_its_error_again() {
        let details = Box::new(ProviderDetails {
            reason: "x".to_owned(),
            ..ProviderDetails::default()
        });
        for error in [
            Error::SignInAgain { details: None },
            Error::SignInExpired {
                because: Expiry::TimeLimit,
                details: details.clone(),
            },
            Error::ClientRefused {
                problem: ClientProblem::WrongSecret,
                details: details.clone(),
            },
            Error::PermissionsNotGranted {
                details: details.clone(),
            },
            Error::BlockedByPolicy {
                details: details.clone(),
            },
            Error::Provider { details },
            Error::AnotherAccount,
        ] {
            let again = error.replay().unwrap();
            assert_eq!(format!("{again:?}"), format!("{error:?}"));
        }
        assert!(Error::TimedOut.replay().is_none());
    }

    /// The window finds the words for a code of Google's page where it has those of the error.
    #[test]
    fn every_code_of_googles_page_leads_to_an_error() {
        let details = Box::<ProviderDetails>::default();
        let blocked = Error::BlockedByPolicy { details }.code();
        for (code, meaning) in GOOGLES_PAGE {
            let is_a_client = [
                ClientProblem::NotFound,
                ClientProblem::Deleted,
                ClientProblem::WrongType,
                ClientProblem::OutsideOrganisation,
                ClientProblem::OfAnotherAccount,
            ]
            .iter()
            .any(|problem| problem.code() == *meaning);
            assert!(
                is_a_client || *meaning == blocked || *meaning == "not_a_test_user",
                "{code}"
            );
        }
    }

    #[test]
    fn the_subtype_of_a_refusal_is_in_its_details() {
        let details = ProviderDetails::from(asya_drive_auth::OAuthError {
            code: "invalid_grant".to_owned(),
            subtype: Some("invalid_rapt".to_owned()),
            ..asya_drive_auth::OAuthError::default()
        });
        assert_eq!(details.to_text(), "Error: invalid_grant (invalid_rapt)\n");
    }

    #[test]
    fn a_reason_that_is_not_a_word_is_not_logged() {
        assert_eq!(failure(403, "a name.txt").reason(), "");
    }
}
