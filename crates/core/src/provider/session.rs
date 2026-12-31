//! The tokens of one signed-in account, and what is asked with them of the account alone: who it is and
//! how full its drive is.

use std::{fmt, sync::Arc};

use asya_drive_gdrive::{self as google, AccessTokens as _};
use asya_drive_onedrive::{self as onedrive, Graph};
use asya_drive_secrets::SecretString;

use super::{Drive, Error, Identity, identity::GoogleIdentity};
use crate::{env::Google, file::StoredStorage};

/// The session of one account. Clones share its tokens, and at Google its limits.
#[derive(Clone, Debug)]
pub(crate) enum Session {
    OneDrive(onedrive::Session),
    Google(GoogleSession),
}

/// A Google account's tokens with its drive.
#[derive(Clone)]
pub(crate) struct GoogleSession {
    tokens: google::Session,
    /// One for the account: its clones share how often Google may be asked.
    drive: google::GoogleDrive,
    /// Who signed in.
    who: GoogleIdentity,
}

impl fmt::Debug for GoogleSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleSession")
            .field("tokens", &self.tokens)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// The session of a sign-in at Google that just finished, and who signed in.
    pub(crate) fn of_google_sign_in(
        google: &dyn Google,
        signed_in: google::NewSignIn,
        on_rotate: impl Fn(&google::RefreshToken) + Send + Sync + 'static,
    ) -> Result<(Self, Identity), Error> {
        let who = GoogleIdentity::signed_in(signed_in.subject(), signed_in.email());
        let tokens = google::Session::new(signed_in, on_rotate);
        let drive = google.drive(Arc::new(tokens.clone()))?;
        let session = Self::Google(GoogleSession {
            tokens,
            drive,
            who: who.clone(),
        });
        Ok((session, Identity::Google(who)))
    }

    /// The session of a saved sign-in at Google, whose refresh token was given to `client`.
    pub(crate) fn of_saved_google(
        google: &dyn Google,
        client: google::GoogleClient,
        refresh: google::RefreshToken,
        identity: &Identity,
        time: google::SignInTime,
        on_rotate: impl Fn(&google::RefreshToken) + Send + Sync + 'static,
    ) -> Result<Self, Error> {
        let Identity::Google(who) = identity else {
            return Err(Error::NotOffered);
        };
        // The item in the password store names its client, and the caller took it for this one.
        let issued_to = client.id().clone();
        let tokens = google::Session::from_refresh_token(
            client,
            &issued_to,
            refresh,
            who.subject(),
            time,
            on_rotate,
        )?;
        let drive = google.drive(Arc::new(tokens.clone()))?;
        Ok(Self::Google(GoogleSession {
            tokens,
            drive,
            who: who.clone(),
        }))
    }

    /// The access token in use now, renewed when it is due: what no error may show.
    pub(crate) async fn access_token(&self) -> Result<SecretString, Error> {
        Ok(match self {
            Self::OneDrive(session) => session.access_token().await?.expose_secret().into(),
            Self::Google(session) => {
                let issued = session.tokens.current().await?;
                issued.token.expose_secret().into()
            }
        })
    }

    /// Asks the provider for a new access token, whatever the age of the one there is: whether the
    /// saved sign-in and its client still work.
    pub(crate) async fn refresh_now(&self) -> Result<(), Error> {
        match self {
            Self::OneDrive(session) => session.access_token().await.map(drop)?,
            Self::Google(session) => session.tokens.refresh_now().await?,
        }
        Ok(())
    }

    /// Goes on where `old` is, the account's session that this one replaces: with its newest refresh token,
    /// when the one this session was made with is an older one of the same sign-in. Called before this
    /// session is asked for anything. It waits for a request of `old`'s, at most a minute; given up
    /// meanwhile, nothing has moved, and whoever replaces `old` next gets the token from it.
    pub(crate) async fn take_over(&self, old: &Self) {
        match (self, old) {
            (Self::OneDrive(new), Self::OneDrive(old)) => new.take_over(old).await,
            (Self::Google(new), Self::Google(old)) => new.tokens.take_over(&old.tokens).await,
            // An account never changes its provider.
            _ => {}
        }
    }

    /// Whether the provider's answer ended the sign-in.
    pub(crate) async fn is_stopped(&self) -> bool {
        match self {
            Self::OneDrive(session) => session.is_stopped().await,
            Self::Google(session) => session.tokens.is_stopped().await,
        }
    }

    /// Who is signed in, and their drive.
    pub(crate) async fn identity(&self) -> Result<Identity, Error> {
        Ok(match self {
            Self::OneDrive(session) => {
                Identity::OneDrive(Graph::new(session.clone()).account_identity().await?)
            }
            Self::Google(session) => {
                let drive = session.drive.identity().await?;
                Identity::Google(session.who.with_drive(drive))
            }
        })
    }

    /// How full the drive is, as it is kept: read `at`.
    pub(crate) async fn storage(&self, at: i64) -> Result<StoredStorage, Error> {
        Ok(match self {
            Self::OneDrive(session) => {
                StoredStorage::new(&Graph::new(session.clone()).quota().await?, at)
            }
            Self::Google(session) => StoredStorage::of_google(&session.drive.quota().await?, at),
        })
    }

    /// The drive of `identity`; `None` when that has none yet, or is not of this session's provider.
    pub(crate) fn drive(&self, identity: &Identity) -> Option<Drive> {
        match (self, identity) {
            (Self::OneDrive(session), Identity::OneDrive(identity)) => {
                Drive::onedrive(Graph::new(session.clone()), identity.drive_id())
            }
            (Self::Google(session), Identity::Google(identity)) => {
                Some(Drive::Google(session.drive.my_drive(identity.root()?)))
            }
            _ => None,
        }
    }

    /// The `SharePoint` library with the drive's id `id`; `None` at another provider, or when it is no such id.
    pub(crate) fn library(&self, id: &str) -> Option<Drive> {
        match self {
            Self::OneDrive(session) => Drive::onedrive(Graph::new(session.clone()), id),
            Self::Google(_) => None,
        }
    }

    /// Microsoft Graph with this session; `None` at another provider.
    pub(crate) fn graph(&self) -> Option<Graph> {
        match self {
            Self::OneDrive(session) => Some(Graph::new(session.clone())),
            Self::Google(_) => None,
        }
    }
}
