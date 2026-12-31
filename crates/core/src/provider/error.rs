//! What a provider's errors mean for an account, whatever the provider.

use std::time::Duration;

use asya_drive_engine::DriveError;
use asya_drive_gdrive as google;
use asya_drive_ipc::types::{Expiry, codes};
use asya_drive_onedrive as onedrive;

use super::Identity;
use crate::file::SignedOut;

/// An error of a provider's side or of a sign-in.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    #[error(transparent)]
    OneDrive(#[from] onedrive::Error),
    #[error(transparent)]
    Google(#[from] google::Error),
    /// Asking a Google Drive about one item failed, as the engine's translation says it
    /// ([`super::Drive::item`]).
    #[error(transparent)]
    Item(#[from] DriveError),
    /// Another Google account signed in than the one meant.
    #[error("the sign-in belongs to another account")]
    AnotherAccount {
        /// Its address, if Google gave one.
        email: Option<String>,
    },
    /// This daemon does not work with the account's provider ([`crate::Core::with_google`]).
    #[error("this version of Asya Drive can't use accounts of this provider")]
    NotOffered,
}

/// What an error asks of whoever reads an account's drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trouble {
    /// The provider cannot be reached.
    Offline,
    /// It asks to wait, for this long if it said so.
    Throttled(Option<Duration>),
    /// The Google Drive API is off for the user's project.
    ApiOff,
    /// It knows nothing under the id that was asked for.
    NotThere,
    /// Its answer says nothing of the account; another try may work.
    Provider,
    /// It is about the account itself, whose own task finds out what.
    Account,
}

impl Error {
    /// Whether the provider answered that the account may not see what it was asked for: nothing of the sign-in, and no
    /// trouble of the provider's.
    pub(crate) fn is_not_let_in(&self) -> bool {
        match self {
            Self::OneDrive(onedrive::Error::Provider { details }) => {
                details.http_status == Some(403)
            }
            Self::Item(error) => matches!(error, DriveError::NoAccess(_)),
            _ => false,
        }
    }

    /// The stable code (`asya_drive_ipc::types::codes`).
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::OneDrive(error) => error.code(),
            Self::AnotherAccount { .. } | Self::Google(google::Error::AnotherAccount) => {
                codes::DIFFERENT_ACCOUNT
            }
            Self::Google(error) => error.code(),
            Self::Item(error) => match error {
                DriveError::Offline => codes::OFFLINE,
                DriveError::Throttled(_) => codes::THROTTLED,
                _ => codes::PROVIDER_ERROR,
            },
            Self::NotOffered => codes::PROVIDER_NOT_OFFERED,
        }
    }

    /// The text behind **Show details**, when there is more to say than the error itself. It may hold
    /// the provider's words.
    pub(crate) fn details_text(&self) -> Option<String> {
        match self {
            Self::OneDrive(error) => error.details_text(),
            Self::Google(error) => error.details_text(),
            Self::AnotherAccount { .. } => None,
            Self::Item(_) | Self::NotOffered => Some(format!("Error: {self}\n")),
        }
    }

    /// The error with what is known of the account it is about: a personal Microsoft account has no
    /// organisation to approve anything.
    pub(crate) fn with_known_account(self, identity: &Identity) -> Self {
        match (self, identity) {
            (Self::OneDrive(error), Identity::OneDrive(identity)) => {
                Self::OneDrive(error.with_known_account(identity))
            }
            (error, _) => error,
        }
    }

    pub(crate) fn trouble(&self) -> Trouble {
        match self {
            Self::OneDrive(error) => match error {
                // The session was replaced meanwhile: the new one goes on, and nothing is the matter.
                onedrive::Error::Offline { .. } | onedrive::Error::Aborted => Trouble::Offline,
                onedrive::Error::Throttled { retry_after } => Trouble::Throttled(*retry_after),
                onedrive::Error::Provider { details } if details.http_status == Some(404) => {
                    Trouble::NotThere
                }
                onedrive::Error::Provider { .. } | onedrive::Error::InvalidResponse { .. } => {
                    Trouble::Provider
                }
                _ => Trouble::Account,
            },
            Self::Google(error) => match error {
                google::Error::Offline { .. } | google::Error::Aborted => Trouble::Offline,
                google::Error::Throttled { retry_after } => Trouble::Throttled(*retry_after),
                google::Error::ApiNotEnabled { .. } => Trouble::ApiOff,
                google::Error::Provider { .. }
                | google::Error::InvalidResponse { .. }
                | google::Error::IncompleteListing
                | google::Error::ContentsHidden => Trouble::Provider,
                _ => Trouble::Account,
            },
            Self::Item(error) => match error {
                DriveError::Offline => Trouble::Offline,
                DriveError::Throttled(wait) => Trouble::Throttled(*wait),
                DriveError::SignInAgain | DriveError::Closed(_) => Trouble::Account,
                DriveError::LibraryClosed | DriveError::LibraryNotFound => Trouble::NotThere,
                _ => Trouble::Provider,
            },
            Self::AnotherAccount { .. } | Self::NotOffered => Trouble::Account,
        }
    }

    /// Whether the user has to switch on the Google Drive API for their project. The sign-in is good
    /// all the same.
    pub(crate) fn is_api_off(&self) -> bool {
        self.trouble() == Trouble::ApiOff
    }

    /// Whether nothing is wrong and somebody only ended it: the user cancelled the sign-in, or, of a saved
    /// one, another session has taken over from the one that was asked.
    pub(crate) fn is_aborted(&self) -> bool {
        matches!(
            self,
            Self::OneDrive(onedrive::Error::Aborted) | Self::Google(google::Error::Aborted)
        )
    }

    /// Whether the saved sign-in is over while the client is right: a new sign-in with it helps.
    pub(crate) fn is_over(&self) -> bool {
        matches!(
            self,
            Self::OneDrive(onedrive::Error::SignInAgain { .. })
                | Self::Google(
                    google::Error::SignInAgain { .. } | google::Error::SignInExpired { .. }
                )
        )
    }

    /// Why the account is signed out after this error, or `None` when asking again may change it.
    /// `stopped` is the session's own word on whether the provider's answer ended it
    /// ([`super::Session::is_stopped`]): of the errors without a reason of their own only the session
    /// knows, as the same error on one of the drive's calls (a 403) says nothing of the sign-in.
    pub(crate) fn signed_out(&self, stopped: bool) -> Option<SignedOut> {
        match self {
            Self::OneDrive(error) => match error {
                onedrive::Error::SignInAgain { .. } => Some(SignedOut::Ended),
                onedrive::Error::AccountMismatch | onedrive::Error::DifferentAccount { .. } => {
                    Some(SignedOut::AccountMismatch)
                }
                onedrive::Error::AdminConsentRequired { .. } => {
                    Some(SignedOut::AdminConsentRequired)
                }
                onedrive::Error::BlockedByPolicy { .. } => Some(SignedOut::BlockedByPolicy),
                onedrive::Error::PermissionsNotGranted { .. } => {
                    Some(SignedOut::PermissionsNotGranted)
                }
                _ => stopped.then_some(SignedOut::ClientRefused),
            },
            Self::Google(error) => match error {
                google::Error::SignInAgain { .. } => Some(SignedOut::Ended),
                google::Error::SignInExpired { .. } => Some(SignedOut::Expired),
                google::Error::AnotherAccount => Some(SignedOut::AccountMismatch),
                google::Error::BlockedByPolicy { .. } => Some(SignedOut::BlockedByPolicy),
                google::Error::PermissionsNotGranted { .. } => {
                    Some(SignedOut::PermissionsNotGranted)
                }
                google::Error::ClientRefused { .. } => Some(SignedOut::ClientRefused),
                _ => stopped.then_some(SignedOut::ClientRefused),
            },
            Self::AnotherAccount { .. } => Some(SignedOut::AccountMismatch),
            Self::Item(_) | Self::NotOffered => None,
        }
    }

    /// Why a sign-in that expired did ([`SignedOut::Expired`]).
    pub(crate) fn expiry(&self) -> Option<Expiry> {
        match self {
            Self::Google(google::Error::SignInExpired { because, .. }) => Some(expiry(*because)),
            _ => None,
        }
    }

    /// What is wrong with the user's own client, as one of `codes`.
    pub(crate) fn client_problem(&self) -> Option<&'static str> {
        match self {
            Self::Google(google::Error::ClientRefused { problem, .. }) => Some(problem.code()),
            _ => None,
        }
    }
}

/// Why a sign-in ends by itself, in the words of the interface.
pub(crate) fn expiry(because: google::Expiry) -> Expiry {
    match because {
        google::Expiry::TimeLimit => Expiry::TimeLimit,
        google::Expiry::TestingOrTimeLimit => Expiry::TestingOrTimeLimit,
        google::Expiry::TestingOrTakenBack => Expiry::TestingOrTakenBack,
        _ => Expiry::Unknown,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    fn of_onedrive(code: &str, status: u16) -> Error {
        let mut details = onedrive::ProviderDetails::default();
        details.code = code.to_owned();
        details.http_status = Some(status);
        Error::OneDrive(onedrive::Error::Provider {
            details: Box::new(details),
        })
    }

    #[test]
    fn answers_that_stop_the_session_have_their_reason() {
        let onedrive = |error: onedrive::Error| Error::OneDrive(error);
        let blocked = Box::<onedrive::ProviderDetails>::default();
        let cases = [
            (
                onedrive(onedrive::Error::SignInAgain { details: None }),
                SignedOut::Ended,
            ),
            (
                onedrive(onedrive::Error::AccountMismatch),
                SignedOut::AccountMismatch,
            ),
            (
                onedrive(onedrive::Error::BlockedByPolicy {
                    details: blocked.clone(),
                }),
                SignedOut::BlockedByPolicy,
            ),
            (
                onedrive(onedrive::Error::AdminConsentRequired {
                    tenant_id: None,
                    organisation: None,
                    details: blocked,
                }),
                SignedOut::AdminConsentRequired,
            ),
            (
                onedrive(onedrive::Error::PermissionsNotGranted {
                    missing: vec!["Files.ReadWrite.All"],
                }),
                SignedOut::PermissionsNotGranted,
            ),
            (
                of_onedrive("unauthorized_client", 400),
                SignedOut::ClientRefused,
            ),
            (of_onedrive("invalid_client", 401), SignedOut::ClientRefused),
            (
                google::Error::SignInAgain { details: None }.into(),
                SignedOut::Ended,
            ),
            (
                google::Error::SignInExpired {
                    because: google::Expiry::TimeLimit,
                    details: Box::default(),
                }
                .into(),
                SignedOut::Expired,
            ),
            (
                google::Error::AnotherAccount.into(),
                SignedOut::AccountMismatch,
            ),
            (
                google::Error::PermissionsNotGranted {
                    details: Box::default(),
                }
                .into(),
                SignedOut::PermissionsNotGranted,
            ),
            (
                google::Error::BlockedByPolicy {
                    details: Box::default(),
                }
                .into(),
                SignedOut::BlockedByPolicy,
            ),
            (
                google::Error::ClientRefused {
                    problem: google::ClientProblem::Deleted,
                    details: Box::default(),
                }
                .into(),
                SignedOut::ClientRefused,
            ),
        ];
        for (error, reason) in cases {
            assert_eq!(error.signed_out(true), Some(reason), "{error:?}");
        }
    }

    #[test]
    fn answers_that_may_change_are_waited_out() {
        // Which errors end the session is the session's rule and tested there; one that did not is
        // waited out, whatever its status.
        for error in [
            of_onedrive("server_error", 500),
            of_onedrive("accessDenied", 403),
            onedrive::Error::Throttled { retry_after: None }.into(),
            onedrive::Error::InvalidResponse { reason: "x" }.into(),
            google::Error::Throttled { retry_after: None }.into(),
            google::Error::ApiNotEnabled {
                details: Box::default(),
            }
            .into(),
            google::Error::Provider {
                details: Box::default(),
            }
            .into(),
        ] {
            assert_eq!(error.signed_out(false), None, "{error:?}");
        }
    }

    #[test]
    fn an_expired_sign_in_and_a_refused_client_say_what_they_are() {
        let expired: Error = google::Error::SignInExpired {
            because: google::Expiry::TestingOrTakenBack,
            details: Box::default(),
        }
        .into();
        assert_eq!(expired.expiry(), Some(Expiry::TestingOrTakenBack));
        assert!(expired.is_over());
        let refused: Error = google::Error::ClientRefused {
            problem: google::ClientProblem::SecretReplacedOrGone,
            details: Box::default(),
        }
        .into();
        assert_eq!(
            refused.client_problem(),
            Some(codes::CLIENT_SECRET_REPLACED_OR_GONE)
        );
        assert!(!refused.is_over());
    }

    #[test]
    fn the_codes_of_a_refused_client_are_those_of_the_interface() {
        use google::ClientProblem as Problem;
        for (problem, code) in [
            (Problem::NotFound, codes::CLIENT_NOT_FOUND),
            (Problem::Deleted, codes::CLIENT_DELETED),
            (Problem::WrongSecret, codes::CLIENT_SECRET_WRONG),
            (
                Problem::SecretReplacedOrGone,
                codes::CLIENT_SECRET_REPLACED_OR_GONE,
            ),
            (Problem::WrongType, codes::CLIENT_TYPE_WRONG),
            (Problem::OutsideOrganisation, codes::CLIENT_OF_ORGANISATION),
            (Problem::OfAnotherAccount, codes::CLIENT_OF_ANOTHER_ACCOUNT),
        ] {
            assert_eq!(problem.code(), code);
        }
        assert_eq!(asya_drive_ipc::types::GOOGLES_PAGE, google::GOOGLES_PAGE);
    }

    #[test]
    fn what_the_reader_of_a_drive_does_after_an_error() {
        assert_eq!(
            of_onedrive("itemNotFound", 404).trouble(),
            Trouble::NotThere
        );
        assert_eq!(of_onedrive("x", 500).trouble(), Trouble::Provider);
        // Of a single item this is an answer, and still nothing of the account.
        let closed = of_onedrive("accessDenied", 403);
        assert!(closed.is_not_let_in());
        assert_eq!(closed.trouble(), Trouble::Provider);
        assert!(!of_onedrive("itemNotFound", 404).is_not_let_in());
        assert!(Error::Item(DriveError::NoAccess("x".to_owned())).is_not_let_in());
        let of = |error: google::Error| Error::Google(error).trouble();
        assert_eq!(of(google::Error::AnotherDrive), Trouble::Account);
        // The session was replaced while it was asked: nothing the account has to look into.
        assert_eq!(of(google::Error::Aborted), Trouble::Offline);
        let aborted = Error::OneDrive(onedrive::Error::Aborted);
        assert_eq!(aborted.trouble(), Trouble::Offline);
        assert_eq!(aborted.signed_out(false), None);
        assert_eq!(of(google::Error::IncompleteListing), Trouble::Provider);
        assert_eq!(
            of(google::Error::ApiNotEnabled {
                details: Box::default()
            }),
            Trouble::ApiOff
        );
        let of = |error: DriveError| Error::Item(error).trouble();
        assert_eq!(of(DriveError::Throttled(None)), Trouble::Throttled(None));
        assert_eq!(of(DriveError::Closed("x".to_owned())), Trouble::Account);
        assert_eq!(of(DriveError::Failed("x".to_owned())), Trouble::Provider);
        assert_eq!(of(DriveError::NoAccess("x".to_owned())), Trouble::Provider);
        assert_eq!(of(DriveError::LibraryClosed), Trouble::NotThere);
        assert_eq!(of(DriveError::LibraryNotFound), Trouble::NotThere);
    }
}
