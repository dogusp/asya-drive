//! What of an account depends on its provider, in one place: who it is ([`Identity`]), the client it
//! signs in with ([`ClientId`]), its tokens and its drive ([`Session`], [`Drive`]), and what the
//! provider's errors mean for it ([`Error`]). The rest of the core is the same for every provider and
//! names none.
//!
//! OneDrive is `crates/onedrive`, Google Drive `crates/gdrive`. Their differences that reach further
//! than this module:
//!
//! - A Google account signs in with a client of the user's own, whose secret is in the password store
//!   beside the refresh token, and so is the client's ID (`asya_drive_secrets::SignInSecrets`).
//! - A Google account can exist before its drive is known: the sign-in worked, and the Google Drive API
//!   is still off for the user's project ([`Error::is_api_off`]).

mod drive;
mod error;
mod identity;
mod session;

use std::fmt;

use asya_drive_gdrive as google;
use asya_drive_ipc::types::{
    PROVIDER_GOOGLE, PROVIDER_GOOGLE_NAME, PROVIDER_ONEDRIVE, PROVIDER_ONEDRIVE_NAME,
};
use asya_drive_onedrive as onedrive;
use asya_drive_state::HashKind;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub(crate) use self::{
    drive::Drive,
    error::{Error, Trouble, expiry},
    identity::Identity,
    session::Session,
};
#[cfg(test)]
pub(crate) use self::{identity::tests::google_identity, tests::google_client};

/// The words for a drive, in the middle of a sentence unless they are one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DriveWords {
    /// What has the files.
    pub(crate) service: &'static str,
    pub(crate) drive: &'static str,
    /// There is no more room.
    pub(crate) full: &'static str,
}

/// The providers there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Service {
    OneDrive,
    Google,
}

impl Service {
    /// The provider with this id on the interface and in the account file.
    pub(crate) fn of(id: &str) -> Option<Self> {
        match id {
            PROVIDER_ONEDRIVE => Some(Self::OneDrive),
            PROVIDER_GOOGLE => Some(Self::Google),
            _ => None,
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::OneDrive => PROVIDER_ONEDRIVE,
            Self::Google => PROVIDER_GOOGLE,
        }
    }

    /// The name of the drive, as people read it.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::OneDrive => PROVIDER_ONEDRIVE_NAME,
            Self::Google => PROVIDER_GOOGLE_NAME,
        }
    }

    /// Who answers, waits and signs the user in, as people call it (DESIGN §18.9).
    pub(crate) fn company(self) -> &'static str {
        match self {
            Self::OneDrive => "Microsoft",
            Self::Google => "Google",
        }
    }

    /// What people read of one of its drives, or of a library of a site (DESIGN §22.13).
    pub(crate) fn words(self, is_library: bool) -> DriveWords {
        if is_library {
            return DriveWords {
                service: "SharePoint",
                drive: "the library",
                full: "The storage of this site is full",
            };
        }
        match self {
            Self::OneDrive => DriveWords {
                service: self.name(),
                drive: "your OneDrive",
                full: "Your OneDrive is full",
            },
            Self::Google => DriveWords {
                service: self.name(),
                drive: "your Google Drive",
                full: "Your Google storage is full",
            },
        }
    }

    /// The hash the drive gives of its files (ARCHITECTURE §5).
    pub(crate) fn hash(self) -> HashKind {
        match self {
            Self::OneDrive => HashKind::QuickXor,
            Self::Google => HashKind::Md5,
        }
    }
}

/// The client (application) an account signs in with, by its ID, which is no secret. Written as its
/// text: a Google one is known by its ending, which none of Microsoft's has.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum ClientId {
    Microsoft(onedrive::ClientId),
    Google(google::ClientId),
}

impl ClientId {
    pub(crate) fn service(&self) -> Service {
        match self {
            Self::Microsoft(_) => Service::OneDrive,
            Self::Google(_) => Service::Google,
        }
    }

    /// Whether it is Asya Drive's own, which it has at Microsoft alone.
    pub(crate) fn is_builtin(&self) -> bool {
        match self {
            Self::Microsoft(id) => id.is_builtin(),
            Self::Google(_) => false,
        }
    }

    pub(crate) fn microsoft(&self) -> Option<onedrive::ClientId> {
        match self {
            Self::Microsoft(id) => Some(*id),
            Self::Google(_) => None,
        }
    }

    pub(crate) fn google(&self) -> Option<&google::ClientId> {
        match self {
            Self::Google(id) => Some(id),
            Self::Microsoft(_) => None,
        }
    }
}

impl fmt::Display for ClientId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Microsoft(id) => id.fmt(f),
            Self::Google(id) => id.fmt(f),
        }
    }
}

impl Serialize for ClientId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for ClientId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if let Ok(id) = google::ClientId::parse(&text) {
            return Ok(Self::Google(id));
        }
        onedrive::ClientId::parse(&text)
            .map(Self::Microsoft)
            .map_err(serde::de::Error::custom)
    }
}

/// Whether `project` can be the ID of a Google project, which goes into addresses of Google's
/// console: lower case letters, digits and hyphens, 6 to 30 of them (Google's rule).
pub(crate) fn is_project(project: &str) -> bool {
    (6..=30).contains(&project.len())
        && project
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
pub(crate) mod tests {
    use super::*;

    /// A client of a user's own at Google.
    pub(crate) fn google_client(n: u8) -> ClientId {
        let text = format!("12345678901{n}-fakefakefake.apps.googleusercontent.com");
        ClientId::Google(google::ClientId::parse(&text).unwrap())
    }

    #[test]
    fn a_client_id_is_kept_as_its_text_and_read_back_as_its_providers() {
        let builtin = ClientId::Microsoft(onedrive::ClientId::builtin());
        for id in [builtin.clone(), google_client(1)] {
            let text = serde_json::to_string(&id).unwrap();
            assert_eq!(text, format!("\"{id}\""));
            assert_eq!(serde_json::from_str::<ClientId>(&text).unwrap(), id);
        }
        assert!(builtin.is_builtin() && !google_client(1).is_builtin());
        assert_eq!(google_client(1).service(), Service::Google);
        for bad in ["\"\"", "\"GOCSPX-fake\"", "\"nothing\"", "7"] {
            assert!(serde_json::from_str::<ClientId>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_provider_is_known_by_its_id() {
        for service in [Service::OneDrive, Service::Google] {
            assert_eq!(Service::of(service.id()), Some(service));
        }
        assert_eq!(Service::of("dropbox"), None);
    }

    #[test]
    fn only_the_id_of_a_project_goes_into_an_address() {
        assert!(is_project("asya-drive-12345"));
        for bad in [
            "short",
            "Upper-case",
            "a&b=c-long",
            "with space",
            &"a".repeat(31),
        ] {
            assert!(!is_project(bad), "{bad}");
        }
    }
}
