//! How every failure of a sign-in becomes the `{code, details, …}` the window shows (DESIGN
//! §7.3, §7.8), and what each error of the password store means for an account.
//!
//! `details` always starts with "Asya Drive error: {code}". It is built from the fixed sentences of
//! this crate, the system's error text and the provider's error fields
//! ([`crate::provider::Error::details_text`]), never from a token, a code, a client's secret or an
//! address with a query. The provider's message is text from outside, which nothing promises to be free of them: every
//! text goes through [`crate::details::tidy`], which says what it finds and what it cannot.

use std::fmt::Write as _;

use asya_drive_gdrive as google;
use asya_drive_ipc::types::{SignInError, StatusReason, codes};
use asya_drive_onedrive::Error as OneDriveError;
use asya_drive_secrets::Error as StoreError;

use crate::{
    details::{self, Known},
    provider::{ClientId, Error as ProviderError, Trouble},
    sites::Permission,
    status::StoreBlock,
};

/// A failed sign-in, boxed: [`SignInError`] is large, and it travels through every step.
pub(crate) type Failure = Box<SignInError>;

/// The reason a password store error gives for "missing" (DESIGN §5.2, "Which password store
/// row shows").
pub(crate) fn missing_reason(error: &StoreError) -> StatusReason {
    match error {
        StoreError::NoService(_) => StatusReason::NotRunning,
        StoreError::EncryptionUnsupported(_) => StatusReason::NoEncryption,
        _ => StatusReason::NotAnswering,
    }
}

/// The first line of every `details`, and `body` after it, tidied; the secrets in `known` are
/// taken out.
fn details(code: &str, body: Option<String>, known: &Known) -> String {
    let mut text = format!("Asya Drive error: {code}\n");
    if let Some(body) = body {
        text.push_str(&body);
        if !text.ends_with('\n') {
            text.push('\n');
        }
    }
    details::tidy(&text, known)
}

/// The details of an answer of the provider's that signed an account out: they are kept in the
/// account file with the reason ([`crate::file::SignedOutRecord`]).
pub(crate) fn signed_out(error: &ProviderError, client_id: &ClientId, known: &Known) -> String {
    details(error.code(), said(error, client_id), known)
}

/// The details of an answer of the provider's to a question of the user's that says nothing of the account; `known`
/// are the secrets of its session.
pub(crate) fn of_a_question(error: &ProviderError, known: &Known) -> String {
    details(error.code(), error.details_text(), known)
}

/// What the provider said, and for a policy of Google's the client's ID: an administrator who wants to
/// allow the client needs it (DESIGN §18.5). It is no secret.
fn said(error: &ProviderError, client_id: &ClientId) -> Option<String> {
    let said = error.details_text();
    match error {
        ProviderError::Google(google::Error::BlockedByPolicy { .. }) => Some(format!(
            "Client ID: {client_id}\n{}",
            said.unwrap_or_default()
        )),
        _ => said,
    }
}

/// Signing in again: the password store does not have the client any more, or `error`, not one this
/// version can use.
pub(crate) fn client_missing(error: Option<&StoreError>) -> Failure {
    const WHAT: &str = "The password store holds no client for this account.";
    let body = match error {
        Some(error) => format!("{WHAT}\n{}", chain("reading the client", error)),
        None => WHAT.to_owned(),
    };
    Box::new(plain(codes::CLIENT_MISSING, Some(body)))
}

/// The details of a sign-out that failed at `what`, a fixed sentence, with `error`.
pub(crate) fn sign_out_failed(what: &str, error: &str) -> String {
    let body = format!("What failed: {what}\nError: {error}\n");
    details(codes::LOCAL_FAILURE, Some(body), &Known::default())
}

/// The details of what the password store said when an account's sign-in was needed, `block`
/// being the state it gave the account (`None`: it answered, and holds no sign-in for it, or with an
/// `error` one that cannot be used).
/// `error` is the store's, when it was one.
pub(crate) fn store_state(block: Option<StoreBlock>, error: Option<&StoreError>) -> String {
    let (code, what) = match block {
        None if error.is_some() => (
            "missing",
            "The password store holds something for this account that is not a sign-in this version \
             of Asya Drive can use. None of it was sent.",
        ),
        None => (
            "missing",
            "The password store's default keyring is unlocked and holds no sign-in for this \
             account.",
        ),
        Some(StoreBlock::Locked) => (
            "keyring_locked",
            "The keyring that holds the sign-in is locked, or the password store shows no \
             keyring.",
        ),
        Some(StoreBlock::NoDefaultKeyring) => (
            codes::NO_DEFAULT_KEYRING,
            "The password store has keyrings, but none is the default.",
        ),
        Some(StoreBlock::Missing(_)) => (
            codes::NO_SECRET_STORE,
            "The password store could not be used.",
        ),
    };
    let body = match error {
        Some(error) => format!("{what}\n{}", chain("reading the sign-in", error)),
        None => what.to_owned(),
    };
    details(code, Some(body), &Known::default())
}

/// The details of an account whose renewed sign-in waits to be stored: the password store wants
/// to show a prompt, which background work never lets it.
pub(crate) fn renewed_sign_in_waits() -> String {
    details(
        "keyring_locked",
        Some(
            "A renewed sign-in waits to be saved: the password store asks for permission first."
                .to_owned(),
        ),
        &Known::default(),
    )
}

/// What failed and the system's error, as `details` lines.
fn chain(what: &str, error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = format!("What failed: {what}\nError: {error}\n");
    let mut cause = error.source();
    while let Some(inner) = cause {
        let _ = writeln!(text, "Caused by: {inner}");
        cause = inner.source();
    }
    text
}

/// A sign-in error with only a code and details.
fn plain(code: &str, body: Option<String>) -> SignInError {
    SignInError {
        code: code.to_owned(),
        details: details(code, body, &Known::default()),
        ..SignInError::default()
    }
}

/// The sign-in was cancelled here.
pub(crate) fn aborted() -> Failure {
    Box::new(plain(codes::ABORTED, None))
}

/// Something on this computer failed: `what` a fixed sentence.
pub(crate) fn local(what: &str, error: &(dyn std::error::Error + 'static)) -> Failure {
    Box::new(plain(codes::LOCAL_FAILURE, Some(chain(what, error))))
}

/// The account is added already, as `account`.
pub(crate) fn already_added(account: &str) -> Failure {
    Box::new(SignInError {
        account_id: Some(account.to_owned()),
        ..plain(codes::ALREADY_ADDED, None)
    })
}

/// A store error met while the store was being made ready or the sign-in saved. `creating`:
/// the daemon had asked the store to create a keyring.
pub(crate) fn from_store(error: &StoreError, creating: bool) -> Failure {
    Box::new(match error {
        StoreError::Cancelled => *aborted(),
        StoreError::Dismissed | StoreError::Locked if creating => plain(
            codes::NO_KEYRING_OPEN,
            Some(chain("the password store's keyring", error)),
        ),
        StoreError::Dismissed | StoreError::Locked => plain(
            codes::KEYRING_STILL_LOCKED,
            Some(chain("unlocking the keyring", error)),
        ),
        StoreError::NoKeyring => plain(
            codes::NO_DEFAULT_KEYRING,
            Some(chain("finding the default keyring", error)),
        ),
        other => SignInError {
            reason: Some(missing_reason(other)),
            ..plain(
                codes::NO_SECRET_STORE,
                Some(chain("using the password store", other)),
            )
        },
    })
}

/// An error of the provider's side or of the sign-in itself. `client_id` builds the administrator
/// consent address; `known` are the secrets of this sign-in so far.
pub(crate) fn from_provider(error: &ProviderError, client_id: &ClientId, known: &Known) -> Failure {
    of_sign_in(error, None, client_id, known)
}

/// As [`from_provider`], of a sign-in that asked for `permission` besides the usual ones: what an administrator approves
/// is that one then.
pub(crate) fn of_sign_in(
    error: &ProviderError,
    permission: Option<Permission>,
    client_id: &ClientId,
    known: &Known,
) -> Failure {
    let code = error.code();
    let mut result = Box::new(SignInError {
        details: details(code, said(error, client_id), known),
        ..plain(code, None)
    });
    if let Trouble::Throttled(Some(wait)) = error.trouble() {
        let wait = i64::try_from(wait.as_secs()).unwrap_or(i64::MAX);
        result.retry_at = Some(crate::unix_now().saturating_add(wait));
    }
    let error = match error {
        _ if error.is_aborted() => return aborted(),
        ProviderError::OneDrive(error) => error,
        ProviderError::AnotherAccount { email } => {
            result.other_email.clone_from(email);
            return result;
        }
        _ => return result,
    };
    match error {
        OneDriveError::AdminConsentRequired {
            tenant_id,
            organisation,
            ..
        } => {
            result.organisation.clone_from(organisation);
            result.admin_consent_address = tenant_id.zip(client_id.microsoft()).and_then(
                |(tenant, client_id)| match permission {
                    None => tenant.admin_consent_address(&client_id),
                    Some(Permission::Sites) => tenant.sites_consent_address(&client_id),
                    Some(Permission::Uploads) => tenant.uploads_consent_address(&client_id),
                },
            );
        }
        OneDriveError::PermissionsNotGranted { missing } => {
            result.missing = Some(missing.iter().map(|scope| (*scope).to_owned()).collect());
        }
        OneDriveError::DifferentAccount { signed_in_as } => {
            result.other_email = Some(signed_in_as.clone());
        }
        OneDriveError::NoDrive { email, .. } => {
            result.email.clone_from(email);
        }
        _ => {}
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use asya_drive_onedrive::TenantId;
    use std::time::Duration;

    fn builtin() -> ClientId {
        ClientId::Microsoft(asya_drive_onedrive::ClientId::builtin())
    }

    #[test]
    fn every_details_starts_with_its_code() {
        let errors = [
            from_store(&StoreError::Locked, false),
            from_store(&StoreError::Dismissed, true),
            from_store(&StoreError::NoKeyring, false),
            from_store(&StoreError::TimedOut, false),
            from_store(&StoreError::Cancelled, false),
            from_provider(
                &OneDriveError::TimedOut.into(),
                &builtin(),
                &Known::default(),
            ),
            local("opening a file", &std::io::Error::other("disk on fire")),
            already_added("x"),
        ];
        for error in errors {
            assert!(
                error
                    .details
                    .starts_with(&format!("Asya Drive error: {}\n", error.code)),
                "{error:?}"
            );
        }
    }

    #[test]
    fn a_sign_in_that_cannot_be_used_is_not_called_absent() {
        let absent = store_state(None, None);
        assert!(absent.contains("holds no sign-in"), "{absent}");
        for error in [StoreError::UnknownForm, StoreError::OtherClient] {
            let found = store_state(None, Some(&error));
            assert!(found.starts_with("Asya Drive error: missing\n"), "{found}");
            assert!(!found.contains("holds no sign-in"), "{found}");
            assert!(found.contains(&error.to_string()), "{found}");
        }
    }

    #[test]
    fn store_errors_pick_the_design_rows() {
        assert_eq!(
            from_store(&StoreError::Locked, false).code,
            "keyring_still_locked"
        );
        assert_eq!(
            from_store(&StoreError::Dismissed, false).code,
            "keyring_still_locked"
        );
        assert_eq!(
            from_store(&StoreError::Dismissed, true).code,
            "no_keyring_open"
        );
        assert_eq!(
            from_store(&StoreError::NoKeyring, true).code,
            "no_default_keyring"
        );
        assert_eq!(from_store(&StoreError::Cancelled, true).code, "aborted");
        let missing = from_store(&StoreError::TimedOut, false);
        assert_eq!(missing.code, "no_secret_store");
        assert_eq!(missing.reason, Some(StatusReason::NotAnswering));
        let missing = from_store(&StoreError::Protocol("x"), false);
        assert_eq!(missing.reason, Some(StatusReason::NotAnswering));
    }

    #[test]
    fn an_administrator_is_asked_for_the_permission_the_sign_in_was_for() {
        let tenant = TenantId::parse("11111111-2222-3333-4444-555555555555").unwrap();
        let client = asya_drive_onedrive::ClientId::builtin();
        let error = OneDriveError::AdminConsentRequired {
            tenant_id: Some(tenant),
            organisation: None,
            details: Box::default(),
        };
        let error = ProviderError::from(error);
        for (permission, address) in [
            (None, tenant.admin_consent_address(&client)),
            (
                Some(Permission::Sites),
                tenant.sites_consent_address(&client),
            ),
            (
                Some(Permission::Uploads),
                tenant.uploads_consent_address(&client),
            ),
        ] {
            let failure = of_sign_in(&error, permission, &builtin(), &Known::default());
            assert!(address.is_some());
            assert_eq!(failure.admin_consent_address, address, "{permission:?}");
        }
    }

    #[test]
    fn provider_errors_carry_their_fields() {
        let tenant = TenantId::parse("11111111-2222-3333-4444-555555555555").unwrap();
        let consent = from_provider(
            &OneDriveError::AdminConsentRequired {
                tenant_id: Some(tenant),
                organisation: Some("Contoso".to_owned()),
                details: Box::default(),
            }
            .into(),
            &builtin(),
            &Known::default(),
        );
        assert_eq!(consent.code, "admin_consent_required");
        assert_eq!(consent.organisation.as_deref(), Some("Contoso"));
        assert_eq!(
            consent.admin_consent_address.as_deref(),
            Some(
                "https://login.microsoftonline.com/11111111-2222-3333-4444-555555555555/\
                 adminconsent?client_id=ad35f57e-d23f-4a68-a1fb-42d6b1c559c8"
            )
        );
        let throttled = from_provider(
            &OneDriveError::Throttled {
                retry_after: Some(Duration::from_secs(600)),
            }
            .into(),
            &builtin(),
            &Known::default(),
        );
        assert!(throttled.retry_at.unwrap() >= crate::unix_now() + 599);
        let missing = from_provider(
            &OneDriveError::PermissionsNotGranted {
                missing: vec!["User.Read"],
            }
            .into(),
            &builtin(),
            &Known::default(),
        );
        assert_eq!(missing.missing, Some(vec!["User.Read".to_owned()]));
        assert!(missing.details.contains("Missing permissions: User.Read"));
        let other = from_provider(
            &OneDriveError::DifferentAccount {
                signed_in_as: "b@example.com".to_owned(),
            }
            .into(),
            &builtin(),
            &Known::default(),
        );
        assert_eq!(other.other_email.as_deref(), Some("b@example.com"));
        assert_eq!(
            from_provider(
                &OneDriveError::Aborted.into(),
                &builtin(),
                &Known::default()
            )
            .code,
            "aborted"
        );
    }

    #[test]
    fn googles_errors_carry_their_fields() {
        let client = crate::provider::google_client(1);
        let of = |error: ProviderError| from_provider(&error, &client, &Known::default());

        let other = of(ProviderError::AnotherAccount {
            email: Some("b@example.com".to_owned()),
        });
        assert_eq!(other.code, "different_account");
        assert_eq!(other.other_email.as_deref(), Some("b@example.com"));

        let throttled = of(google::Error::Throttled {
            retry_after: Some(Duration::from_secs(600)),
        }
        .into());
        assert!(throttled.retry_at.unwrap() >= crate::unix_now() + 599);
        assert_eq!(of(google::Error::Aborted.into()).code, "aborted");

        // An administrator who is asked to allow the client needs its ID.
        let blocked = google::Error::BlockedByPolicy {
            details: Box::default(),
        };
        let blocked = of(blocked.into());
        assert_eq!(blocked.code, "blocked_by_policy");
        let id = format!("Client ID: {client}\n");
        assert!(blocked.details.contains(&id), "{}", blocked.details);
        assert_eq!(blocked.admin_consent_address, None);

        let refused = google::Error::ClientRefused {
            problem: google::ClientProblem::WrongSecret,
            details: Box::default(),
        };
        assert_eq!(of(refused.into()).code, "client_secret_wrong");
        assert_eq!(client_missing(None).code, "client_missing");
    }
}
