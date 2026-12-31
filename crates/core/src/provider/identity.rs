//! Who an account is: what is compared to say that it is the same one, and what is only shown.

use std::fmt;

use asya_drive_gdrive as google;
use asya_drive_ipc::types::AccountKind;
use asya_drive_onedrive::{
    AccountIdentity, AccountKind as MicrosoftKind, Error as OneDriveError, IdentityParts,
};
use serde::{Deserialize, Serialize};

use super::{ClientId, Error, Service};

/// The identity of an account at its provider, as the account file has it: a OneDrive's as it always
/// was.
///
/// Equal ones have the same values, down to the address that is only shown;
/// [`Self::same_account`] is what says that two are one account.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(crate) enum Identity {
    OneDrive(AccountIdentity),
    Google(GoogleIdentity),
}

/// Who a Google account is.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GoogleIdentity {
    /// Google's id of the user at the sign-in (`sub`).
    subject: String,
    /// Only shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    email: Option<String>,
    /// Only shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    display_name: Option<String>,
    /// `None` as long as the Google Drive API did not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drive: Option<GoogleRoot>,
}

/// The drive of a Google account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GoogleRoot {
    /// Drive's id of the user (`permissionId`), another than the sign-in's.
    user: String,
    /// The id of My Drive's top folder, which is what the drive is known by.
    root: String,
}

impl fmt::Debug for GoogleIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleIdentity")
            .field("drive", &self.drive.is_some())
            .finish_non_exhaustive()
    }
}

impl GoogleIdentity {
    /// Who just signed in, before the drive said anything.
    pub(super) fn signed_in(subject: &str, email: Option<&str>) -> Self {
        Self {
            subject: subject.to_owned(),
            email: email.map(str::to_owned),
            display_name: None,
            drive: None,
        }
    }

    /// With what the drive says now.
    pub(super) fn with_drive(&self, drive: google::AccountIdentity) -> Self {
        Self {
            subject: self.subject.clone(),
            email: drive.email.or_else(|| self.email.clone()),
            display_name: drive.display_name,
            drive: Some(GoogleRoot {
                user: drive.user_id,
                root: drive.root.as_str().to_owned(),
            }),
        }
    }

    pub(super) fn subject(&self) -> &str {
        &self.subject
    }

    pub(super) fn root(&self) -> Option<google::ItemId> {
        google::ItemId::new(&self.drive.as_ref()?.root).ok()
    }

    fn is_valid(&self) -> bool {
        let is_id = |text: &str| {
            (1..=255).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_graphic())
        };
        is_id(&self.subject)
            && self
                .drive
                .as_ref()
                .is_none_or(|drive| !drive.user.is_empty() && self.root().is_some())
    }

    /// The same person, as far as both say it.
    fn same_user(&self, other: &Self) -> bool {
        let users = self.drive.as_ref().zip(other.drive.as_ref());
        self.subject == other.subject && users.is_none_or(|(one, two)| one.user == two.user)
    }
}

impl Identity {
    pub(crate) fn service(&self) -> Service {
        match self {
            Self::OneDrive(_) => Service::OneDrive,
            Self::Google(_) => Service::Google,
        }
    }

    /// Whether what a file said can be one; `crates/onedrive` checks its own as it reads it.
    pub(crate) fn is_valid(&self) -> bool {
        match self {
            Self::OneDrive(_) => true,
            Self::Google(identity) => identity.is_valid(),
        }
    }

    /// Personal, or of an organisation. Google does not say.
    pub(crate) fn kind(&self) -> AccountKind {
        match self {
            Self::OneDrive(identity) => match identity.kind() {
                MicrosoftKind::Personal => AccountKind::Personal,
                MicrosoftKind::WorkOrSchool => AccountKind::Work,
            },
            Self::Google(_) => AccountKind::Unknown,
        }
    }

    /// The e-mail address, only to be shown; empty when Google gave none.
    pub(crate) fn email(&self) -> &str {
        match self {
            Self::OneDrive(identity) => identity.email(),
            Self::Google(identity) => identity.email.as_deref().unwrap_or_default(),
        }
    }

    /// The organisation's name.
    pub(crate) fn organisation(&self) -> Option<&str> {
        match self {
            Self::OneDrive(identity) => identity.organisation(),
            Self::Google(_) => None,
        }
    }

    /// The id of the account's drive; `None` as long as the Google Drive API is off.
    pub(crate) fn drive_id(&self) -> Option<&str> {
        match self {
            Self::OneDrive(identity) => Some(identity.drive_id()),
            Self::Google(identity) => Some(identity.drive.as_ref()?.root.as_str()),
        }
    }

    /// Whether both are the same person's.
    pub(crate) fn same_user(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::OneDrive(one), Self::OneDrive(two)) => one.same_user(two),
            (Self::Google(one), Self::Google(two)) => one.same_user(two),
            _ => false,
        }
    }

    /// Whether both are the same person's with the same drive.
    pub(crate) fn same_account(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::OneDrive(one), Self::OneDrive(two)) => one.same_account(two),
            _ => self.same_user(other) && self.drive_id() == other.drive_id(),
        }
    }

    /// Whether what signed in now is the person this is of. Another drive of the same person is no
    /// error: the caller sees it by [`Self::same_account`].
    pub(crate) fn ensure_same_user(&self, now: &Self) -> Result<(), Error> {
        match (self, now) {
            (Self::OneDrive(stored), Self::OneDrive(now)) => {
                match stored.ensure_same_account(now) {
                    Ok(()) | Err(OneDriveError::DriveReplaced { .. }) => Ok(()),
                    Err(error) => Err(error.into()),
                }
            }
            _ if self.same_user(now) => Ok(()),
            _ => Err(Error::AnotherAccount {
                email: Some(now.email().to_owned()).filter(|email| !email.is_empty()),
            }),
        }
    }

    /// The address at which an administrator allows `client` for the account's organisation.
    pub(crate) fn admin_consent_address(&self, client: &ClientId) -> Option<String> {
        match (self, client) {
            (Self::OneDrive(identity), ClientId::Microsoft(client)) => {
                identity.tenant_id()?.admin_consent_address(client)
            }
            _ => None,
        }
    }

    /// The same for `SharePoint`'s permission for large uploads alone.
    pub(crate) fn uploads_consent_address(&self, client: &ClientId) -> Option<String> {
        match (self, client) {
            (Self::OneDrive(identity), ClientId::Microsoft(client)) => {
                identity.tenant_id()?.uploads_consent_address(client)
            }
            _ => None,
        }
    }

    /// The same for the permission to look for `SharePoint` sites alone.
    pub(crate) fn sites_consent_address(&self, client: &ClientId) -> Option<String> {
        match (self, client) {
            (Self::OneDrive(identity), ClientId::Microsoft(client)) => {
                identity.tenant_id()?.sites_consent_address(client)
            }
            _ => None,
        }
    }
}

impl PartialEq for Identity {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            // `AccountIdentity` compares accounts, not values.
            (Self::OneDrive(one), Self::OneDrive(two)) => {
                IdentityParts::from(one.clone()) == IdentityParts::from(two.clone())
            }
            (Self::Google(one), Self::Google(two)) => one == two,
            _ => false,
        }
    }
}

impl Eq for Identity {}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
pub(crate) mod tests {
    use super::*;

    /// Google account `n`; its drive too with `root`.
    pub(crate) fn google_identity(n: u8, root: Option<&str>) -> Identity {
        Identity::Google(GoogleIdentity {
            subject: format!("10000000000000000{n:03}"),
            email: Some(format!("user{n}@example.com")),
            display_name: None,
            drive: root.map(|root| GoogleRoot {
                user: format!("user{n}"),
                root: root.to_owned(),
            }),
        })
    }

    #[test]
    fn a_google_account_is_kept_as_it_is_and_never_read_as_a_onedrive() {
        for identity in [google_identity(1, None), google_identity(1, Some("ROOT1"))] {
            let text = serde_json::to_string(&identity).unwrap();
            let read: Identity = serde_json::from_str(&text).unwrap();
            assert_eq!(read, identity);
            assert!(read.is_valid());
            assert_eq!(read.service(), Service::Google);
            assert_eq!(read.kind(), AccountKind::Unknown);
        }
        let more = r#"{"subject": "1", "later": true}"#;
        assert!(serde_json::from_str::<Identity>(more).is_err());
        for bad in [
            r#"{"subject": ""}"#,
            r#"{"subject": "a b"}"#,
            r#"{"subject": "1", "drive": {"user": "", "root": "R"}}"#,
            r#"{"subject": "1", "drive": {"user": "u", "root": "a/b"}}"#,
        ] {
            assert!(!serde_json::from_str::<Identity>(bad).unwrap().is_valid());
        }
    }

    #[test]
    fn the_person_and_the_drive_say_which_account_it_is() {
        let unknown = google_identity(1, None);
        let known = google_identity(1, Some("ROOT1"));
        let replaced = google_identity(1, Some("ROOT2"));
        let other = google_identity(2, Some("ROOT1"));
        assert!(unknown.same_user(&known) && !unknown.same_account(&known));
        assert_eq!(
            (unknown.drive_id(), known.drive_id()),
            (None, Some("ROOT1"))
        );
        assert!(known.same_user(&replaced) && !known.same_account(&replaced));
        assert!(known.ensure_same_user(&replaced).is_ok());
        assert!(!known.same_user(&other));
        let error = known.ensure_same_user(&other).unwrap_err();
        assert_eq!(error.code(), "different_account");
        assert!(
            !known.same_user(&Identity::OneDrive(crate::file::tests::onedrive_identity(
                1
            )))
        );
    }

    #[test]
    fn what_is_logged_names_nobody() {
        let text = format!("{:?}", google_identity(1, Some("ROOT1")));
        assert!(!text.contains("user1") && !text.contains("ROOT1"), "{text}");
    }
}
