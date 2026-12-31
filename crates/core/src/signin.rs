//! A sign-in, from the password store check to the stored account (DESIGN §7.3, §7.8).
//!
//! 1. The password store is made ready before any browser opens: unlocked (`waiting_for_keyring`),
//!    or asked to create its keyring (`creating_keyring`); a store that is missing, has no
//!    default keyring or stays locked ends the attempt with its row.
//! 2. The browser opens the sign-in page (`browser_opened`, or `browser_failed` with the address
//!    for **Copy sign-in address**); the daemon waits for the provider to send the browser back,
//!    or for the address another device's browser ended at (`SubmitSignInAddress`).
//! 3. The identity is read from the provider. A new account that is already added ends as
//!    `already_added`; signing an account in again must be the same account (ARCHITECTURE §5):
//!    another one ends as `different_account`, and the same person with another drive is taken.
//!    The tokens of a refused sign-in are dropped (they zeroise), never stored.
//! 4. A new account is written to the account file marked as being added, its sign-in stored in
//!    the password store (labelled "Asya Drive: OneDrive sign-in for {email}", or Google Drive), then the mark
//!    removed: a crash in between never leaves half an account (see `crate::file`). Signing in
//!    again replaces the stored sign-in, and with it the client id when it changed.
//!
//! When the attempt is cancelled while the store saves the sign-in, or the save fails, the
//! sign-in is queued for deletion: if the store saved it after all, it is deleted again
//! (DESIGN §7.3, "Cancel while the desktop's window is open"). For an account signed in again, the
//! prompt left open is remembered with it, for when it is signed out (`crate::saving`).
//!
//! # With a device code
//!
//! At Microsoft the command line can ask for a code instead of step 2: its user enters it on another
//! device, at an address the provider crate checked (`device_code`), and nothing is opened here. Such codes
//! are what phishing abuses, so nothing else starts one (ARCHITECTURE §5). All the other steps are the
//! same, the check of who signed in too. Google has no such codes for a whole Drive.
//!
//! # At Google
//!
//! The user's own client goes with every sign-in: one they just gave, or the one an account has, whose
//! secret is read from the password store once that is open (`client_missing` when it is not there). It is
//! stored with the sign-in it got, in one item.
//!
//! Another secret for the client an account has needs no browser: it is tried at once with the saved
//! sign-in, and saved when Google takes it. When Google takes it and says that the sign-in itself has
//! ended, it is saved too, and the attempt goes on in the browser. Any other answer changes nothing.
//!
//! An account whose project has the Google Drive API switched off is added all the same: its sign-in is
//! good, and the account says what is to be done (`crate::account`).

use std::{pin::pin, sync::Arc};

use asya_drive_gdrive::{self as google, CancelHandle, ClientSecret};
use asya_drive_ipc::{
    Event,
    types::{SignInError, SignInStep, codes},
};
use asya_drive_onedrive::{self as onedrive, BrowserSignInOptions, RefreshToken, TokenSet};
use asya_drive_secrets::{
    AccountKey, Availability, Error as StoreError, ExposeSecret as _, ItemLabel, SecretString,
    SignInSecrets, UnknownItem,
};
use tracing::{debug, info};
use zbus::names::OwnedUniqueName;

use crate::{
    account::{self, SignedIn},
    cancel::{Cancel, either},
    clients::{GoogleKey, KeySecret},
    details::Known,
    env::Google,
    errors::{self, Failure},
    file::{AccountRecord, LeftPrompts, MAX_OTHER_CLIENT_IDS, Pending, SignedInAt},
    ids,
    names::Names,
    provider::{ClientId, Error as ProviderError, Identity, Service, Session},
    saving,
    shared::{Account, Shared},
    sites::Permission,
};

/// How the user signs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Way {
    /// On a page that opens here, or whose address is opened elsewhere.
    Browser,
    /// By entering a code on any device; only when the user of the command line asked for it.
    DeviceCode,
}

/// The client to sign in with.
#[derive(Debug, Clone)]
pub(crate) enum Client {
    Microsoft(onedrive::ClientId, Way),
    Google {
        key: GoogleKey,
        /// The caller's draft it was taken from, which goes once the sign-in succeeded.
        draft: Option<String>,
    },
}

impl Client {
    pub(crate) fn service(&self) -> Service {
        match self {
            Self::Microsoft(..) => Service::OneDrive,
            Self::Google { .. } => Service::Google,
        }
    }
}

/// What a sign-in is for.
#[derive(Debug, Clone)]
pub(crate) enum Kind {
    /// A new account.
    New,
    /// An account already added, signed in again (`ReauthenticateAccount`), maybe with another
    /// client (`SetClientId`, `SetClient`).
    Again {
        /// The account.
        account: String,
        /// Its stored identity.
        identity: Box<Identity>,
        /// A permission the sign-in asks for besides the usual ones, at Microsoft in the browser. The account
        /// keeps its sign-in when nothing comes of it, as in every other sign-in again.
        permission: Option<Permission>,
    },
}

impl Kind {
    /// The address the sign-in page is asked to start with.
    fn hint(&self) -> Option<&str> {
        match self {
            Self::Again { identity, .. } => {
                Some(identity.email()).filter(|email| !email.is_empty())
            }
            Self::New => None,
        }
    }

    fn permission(&self) -> Option<Permission> {
        match self {
            Self::Again { permission, .. } => *permission,
            Self::New => None,
        }
    }

    /// `error` for the user, of a sign-in with `client`; `known` are its secrets so far.
    fn failure(&self, error: ProviderError, client: &ClientId, known: &Known) -> Failure {
        let error = match self {
            Self::Again { identity, .. } => error.with_known_account(identity),
            Self::New => error,
        };
        errors::of_sign_in(&error, self.permission(), client, known)
    }
}

/// How a sign-in ended that did not fail, with the account.
enum Done {
    SignedIn(String),
    /// The new secret of the account's client was saved, and its sign-in goes on with it.
    Saved(String),
}

/// What a sign-in got, to be kept for an account.
struct New {
    identity: Identity,
    client_id: ClientId,
    project: Option<String>,
    signed_in_at: Option<SignedInAt>,
    /// What the password store is to have.
    secrets: SignInSecrets,
    session: SignedIn,
}

/// A sign-in's id, caller and cancel flag.
#[derive(Debug, Clone)]
pub(crate) struct Attempt {
    pub(crate) id: String,
    pub(crate) caller: OwnedUniqueName,
    pub(crate) cancel: Cancel,
}

impl Attempt {
    fn progress(&self, shared: &Shared, step: SignInStep) {
        shared.emit(Event::SignInProgress {
            to: self.caller.clone(),
            id: self.id.clone(),
            step,
        });
    }

    /// Ends when the attempt is cancelled or the daemon stops.
    async fn cancelled(&self, shared: &Shared) {
        either(&self.cancel, &shared.stop).await;
    }
}

/// Runs the sign-in and reports how it ended.
pub(crate) async fn run(shared: Arc<Shared>, attempt: Attempt, kind: Kind, client: Client) {
    let draft = match &client {
        Client::Microsoft(..) => None,
        Client::Google { draft, .. } => draft.clone(),
    };
    let result = sign_in(&shared, &attempt, &kind, client).await;
    shared.with(|state| {
        state.sign_ins.remove(&attempt.id);
        // The password store has the client now. After a failure it stays, for another try: also when a
        // new secret was saved and the sign-in in the browser failed.
        if let Some(draft) = draft.filter(|_| result.is_ok()) {
            state.clients.remove(&attempt.caller, &draft);
        }
    });
    match result {
        Ok(Done::SignedIn(account)) => {
            info!(account = %account, "signed in");
            attempt.progress(&shared, SignInStep::Succeeded { account });
        }
        Ok(Done::Saved(account)) => {
            info!(account = %account, "a new secret of the account's client was saved");
            let goes_on = false;
            attempt.progress(&shared, SignInStep::Saved { account, goes_on });
        }
        Err(error) => {
            info!(code = %error.code, "a sign-in ended without signing in");
            remember_approval(&shared, &kind, &error);
            attempt.progress(&shared, SignInStep::Failed(*error));
        }
    }
}

/// Remembers that an administrator has to approve the permission this sign-in was for, before its caller hears of it.
fn remember_approval(shared: &Shared, kind: &Kind, error: &SignInError) {
    let Kind::Again {
        account,
        permission: Some(permission),
        ..
    } = kind
    else {
        return;
    };
    if error.code == codes::ADMIN_CONSENT_REQUIRED {
        shared.update_account(account, |live| {
            live.approvals.keep(*permission, error.details.clone());
        });
    }
}

/// `future`, or [`errors::aborted`] when the attempt is cancelled first.
async fn or_abort<T>(
    shared: &Shared,
    attempt: &Attempt,
    future: impl Future<Output = T>,
) -> Result<T, Failure> {
    tokio::select! {
        value = future => Ok(value),
        () = attempt.cancelled(shared) => Err(errors::aborted()),
    }
}

async fn sign_in(
    shared: &Arc<Shared>,
    attempt: &Attempt,
    kind: &Kind,
    client: Client,
) -> Result<Done, Failure> {
    // The secrets of this sign-in so far, which no error may show.
    let mut known = Known::default();
    let new = match client {
        Client::Microsoft(id, way) => {
            ready_store(shared, attempt).await?;
            at_microsoft(shared, attempt, kind, (id, way), &mut known).await?
        }
        Client::Google { key, .. } => {
            // Before the password store: nobody unlocks a keyring for nothing.
            let Some(google) = shared.google.clone() else {
                let client_id = ClientId::Google(key.id);
                return Err(kind.failure(ProviderError::NotOffered, &client_id, &known));
            };
            let google = google.as_ref();
            ready_store(shared, attempt).await?;
            let (key, secret) = with_secret(shared, attempt, key).await?;
            known.add(secret.expose_secret());
            // The one the account has is no other secret.
            let is_known =
                |account: &str| matches!(&key.secret, KeySecret::OfAccount(of) if of == account);
            if let Kind::Again {
                account, identity, ..
            } = kind
                && !is_known(account)
            {
                let tried = Tried {
                    google,
                    account,
                    identity,
                    key: &key,
                    secret: &secret,
                };
                match tried.run(shared, attempt, &mut known).await? {
                    Secret::Works => return Ok(Done::Saved(account.clone())),
                    Secret::SignInOver => attempt.progress(
                        shared,
                        SignInStep::Saved {
                            account: account.clone(),
                            goes_on: true,
                        },
                    ),
                    Secret::NotTried => {}
                }
            }
            let result = at_google(shared, attempt, kind, google, (key, secret), &mut known);
            result.await?
        }
    };
    let account = match kind {
        Kind::New => add(shared, attempt, new).await?,
        Kind::Again {
            account, identity, ..
        } => {
            if !identity.same_account(&new.identity) {
                info!(account = %account, "signed in again to another drive of the same person; an account without a folder takes the new one");
            }
            again(shared, attempt, account, new, kind.permission()).await?
        }
    };
    Ok(Done::SignedIn(account))
}

/// A sign-in page of a provider's, before it was opened.
struct SignInPage {
    address: String,
    host: String,
    /// Stops the sign-in; what waits for it then ends by itself.
    cancel: CancelHandle,
}

impl SignInPage {
    /// Makes the page known to the calls about this attempt; fails when it was cancelled meanwhile.
    fn publish(
        &self,
        shared: &Shared,
        attempt: &Attempt,
        pasted: google::PastedRedirect,
        known: &mut Known,
    ) -> Result<(), Failure> {
        if let Some(state) = state_of(&self.address) {
            known.add(state);
        }
        shared.with(|state| {
            if let Some(op) = state.sign_ins.get_mut(&attempt.id) {
                op.address = Some(self.address.clone());
                op.provider_cancel = Some(self.cancel.clone());
                op.pasted = Some(pasted);
            }
        });
        if attempt.cancel.is_cancelled() || shared.stop.is_cancelled() {
            return Err(errors::aborted());
        }
        Ok(())
    }

    /// Opens the page and waits for `finish`, which ends once the provider sent the browser back.
    async fn browse<T, E>(
        &self,
        shared: &Shared,
        attempt: &Attempt,
        finish: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        let mut finish = pin!(finish);
        let early = tokio::select! {
            biased;
            tokens = &mut finish => Some(tokens),
            opened = shared.env.browser.open(&self.address) => {
                attempt.progress(shared, if opened {
                    SignInStep::BrowserOpened { host: self.host.clone() }
                } else {
                    SignInStep::BrowserFailed
                });
                None
            }
        };
        if let Some(tokens) = early {
            return tokens;
        }
        tokio::select! {
            tokens = &mut finish => tokens,
            () = shared.stop.cancelled() => {
                self.cancel.cancel();
                finish.await
            }
        }
    }
}

/// Signs in at Microsoft: the browser or a code, then who it was.
async fn at_microsoft(
    shared: &Shared,
    attempt: &Attempt,
    kind: &Kind,
    (id, way): (onedrive::ClientId, Way),
    known: &mut Known,
) -> Result<New, Failure> {
    let client_id = ClientId::Microsoft(id);
    let failed =
        |error: onedrive::Error, known: &Known| kind.failure(error.into(), &client_id, known);
    let oauth = shared.env.microsoft.client(id);
    let oauth = oauth.map_err(|error| failed(error, known))?;
    let tokens = match way {
        Way::Browser => {
            let options = BrowserSignInOptions {
                login_hint: kind.hint().map(str::to_owned),
            };
            let started = async {
                match kind.permission() {
                    None => oauth.start_browser_sign_in(&options).await,
                    Some(Permission::Sites) => {
                        oauth.start_browser_sign_in_for_sites(&options).await
                    }
                    Some(Permission::Uploads) => {
                        oauth.start_browser_sign_in_for_uploads(&options).await
                    }
                }
            };
            let sign_in = or_abort(shared, attempt, started)
                .await?
                .map_err(|error| failed(error, known))?;
            let page = SignInPage {
                address: sign_in.sign_in_url().as_str().to_owned(),
                host: sign_in.sign_in_url().host().to_owned(),
                cancel: sign_in.cancel_handle(),
            };
            page.publish(shared, attempt, sign_in.pasted_redirect(), known)?;
            page.browse(shared, attempt, sign_in.finish()).await
        }
        Way::DeviceCode => with_device_code(shared, attempt, &oauth).await?,
    };
    let tokens = tokens.map_err(|error| failed(error, known))?;

    // The tokens go into the session; the refresh token is kept to be stored.
    let refresh = SecretString::from(tokens.refresh_token().expose_secret().to_owned());
    known.add(refresh.expose_secret());
    known.add(tokens.access_token().expose_secret());
    let (callback, rotated) = account::rotation_channel();
    let session = Session::OneDrive(onedrive::Session::new(tokens, callback));
    let identity = or_abort(shared, attempt, session.identity())
        .await?
        .and_then(|now| same_person(kind, &now).map(|()| now))
        .map_err(|error| kind.failure(error, &client_id, known))?;
    let secrets = SignInSecrets::token_alone(refresh.clone())
        .map_err(|error| errors::from_store(&error, false))?;
    Ok(New {
        identity,
        client_id: client_id.clone(),
        project: None,
        signed_in_at: None,
        secrets,
        session: SignedIn {
            session,
            client_id,
            rotated,
            refresh,
        },
    })
}

/// Asks for a device code, tells the caller of it and waits until it was used. Given up, nothing asks for
/// the tokens any more, so the code is worth nothing to anybody.
async fn with_device_code(
    shared: &Shared,
    attempt: &Attempt,
    oauth: &onedrive::OAuthClient,
) -> Result<Result<TokenSet, onedrive::Error>, Failure> {
    let sign_in = match or_abort(shared, attempt, oauth.start_device_sign_in()).await? {
        Ok(sign_in) => sign_in,
        Err(error) => return Ok(Err(error)),
    };
    let left = i64::try_from(sign_in.expires_in().as_secs()).unwrap_or(i64::MAX);
    attempt.progress(
        shared,
        SignInStep::DeviceCode {
            address: sign_in.verification_uri().to_owned(),
            code: sign_in.user_code().to_owned(),
            expires_at: crate::unix_now().saturating_add(left),
        },
    );
    or_abort(shared, attempt, sign_in.finish()).await
}

/// Signs in at Google with the user's own client `key`, whose secret is `secret`.
async fn at_google(
    shared: &Shared,
    attempt: &Attempt,
    kind: &Kind,
    google: &dyn Google,
    (key, secret): (GoogleKey, ClientSecret),
    known: &mut Known,
) -> Result<New, Failure> {
    let client_id = ClientId::Google(key.id.clone());
    let failed =
        |error: google::Error, known: &Known| kind.failure(error.into(), &client_id, known);
    let to_store = SecretString::from(secret.expose_secret().to_owned());
    let client = google.client(key.id.clone(), secret);
    let client = client.map_err(|error| failed(error, known))?;
    let sign_in = or_abort(shared, attempt, client.start_sign_in(kind.hint()))
        .await?
        .map_err(|error| failed(error, known))?;
    let page = SignInPage {
        address: sign_in.sign_in_url().as_str().to_owned(),
        host: sign_in.sign_in_url().host().to_owned(),
        cancel: sign_in.cancel_handle(),
    };
    page.publish(shared, attempt, sign_in.pasted_redirect(), known)?;
    let new = page.browse(shared, attempt, sign_in.finish()).await;
    let new = new.map_err(|error| failed(error, known))?;

    let refresh = SecretString::from(new.refresh_token().expose_secret().to_owned());
    known.add(refresh.expose_secret());
    let signed_in_at = Some(SignedInAt::of(new.time()));
    let (callback, rotated) = account::rotation_channel();
    // Another account's tokens are not used for anything.
    let (session, who) = Session::of_google_sign_in(google, new, callback)
        .and_then(|(session, who)| same_person(kind, &who).map(|()| (session, who)))
        .map_err(|error| kind.failure(error, &client_id, known))?;
    if let Ok(access) = session.access_token().await {
        known.add(access.expose_secret());
    }
    let identity = match or_abort(shared, attempt, session.identity()).await? {
        // The drive is known once the API is on; the account's task looks for it.
        Err(error) if error.is_api_off() => who,
        identity => identity
            .and_then(|now| same_person(kind, &now).map(|()| now))
            .map_err(|error| kind.failure(error, &client_id, known))?,
    };
    let own = account::own_client(&key.id);
    let secrets = SignInSecrets::with_client(own, to_store, refresh.clone())
        .map_err(|error| errors::from_store(&error, false))?;
    Ok(New {
        identity,
        client_id: client_id.clone(),
        project: key.project,
        signed_in_at,
        secrets,
        session: SignedIn {
            session,
            client_id,
            rotated,
            refresh,
        },
    })
}

/// Whether `now` may sign in for `kind`: anybody for a new account, else the person it is of.
fn same_person(kind: &Kind, now: &Identity) -> Result<(), ProviderError> {
    match kind {
        Kind::New => Ok(()),
        Kind::Again { identity, .. } => identity.ensure_same_user(now),
    }
}

/// The client with its secret, which is read from the password store when an account has it there. After a
/// change of client that was cut short that may be another one of the account's than the one it names: the
/// one the password store has is the one that works.
async fn with_secret(
    shared: &Shared,
    attempt: &Attempt,
    key: GoogleKey,
) -> Result<(GoogleKey, ClientSecret), Failure> {
    let account = match &key.secret {
        KeySecret::Given(secret) => {
            let secret = secret.clone();
            return Ok((key, secret));
        }
        KeySecret::OfAccount(account) => account,
    };
    let there = or_abort(shared, attempt, read(shared, account)).await?;
    let Some(secrets) = there? else {
        return Err(errors::client_missing(None));
    };
    let mut ids = vec![key.id.clone()];
    shared.with(|state| {
        if let Some(live) = state.visible(account) {
            let own = &live.account.own;
            let all = std::iter::once(&own.client_id).chain(&own.other_client_ids);
            ids.extend(all.filter_map(ClientId::google).cloned());
        }
    });
    let Some((id, own)) = account::client_in(&secrets, ids.iter()) else {
        return Err(errors::client_missing(Some(&StoreError::OtherClient)));
    };
    let secret = ClientSecret::new(own.client_secret.expose_secret().to_owned());
    if *id == key.id {
        return Ok((key, secret));
    }
    let id = id.clone();
    // The project is known of the client that was not kept.
    let project = None;
    let key = GoogleKey { id, project, ..key };
    Ok((key, secret))
}

/// What the password store has for `account`; an item this version cannot use is as good as none.
async fn read(shared: &Shared, account: &str) -> Result<Option<SignInSecrets>, Failure> {
    let key = store_key(account)?;
    match shared.env.store.read(&key).await {
        Ok(found) => Ok(found),
        Err(error @ StoreError::UnknownForm) => Err(errors::client_missing(Some(&error))),
        Err(error) => Err(errors::from_store(&error, false)),
    }
}

fn store_key(account: &str) -> Result<AccountKey, Failure> {
    AccountKey::new(account)
        .map_err(|error| errors::local("making the password store's key", &error))
}

/// Another secret for the client an account has.
struct Tried<'a> {
    google: &'a dyn Google,
    account: &'a str,
    identity: &'a Identity,
    key: &'a GoogleKey,
    secret: &'a ClientSecret,
}

/// What Google said to it.
enum Secret {
    /// It works, and was saved.
    Works,
    /// It works and was saved; the account's sign-in has ended.
    SignInOver,
    /// It is of another client than the account's, or there is no sign-in to try it with.
    NotTried,
}

impl Tried<'_> {
    /// Tries the secret with the saved sign-in. Whatever fails leaves everything as it was.
    async fn run(
        &self,
        shared: &Arc<Shared>,
        attempt: &Attempt,
        known: &mut Known,
    ) -> Result<Secret, Failure> {
        let client_id = ClientId::Google(self.key.id.clone());
        let time = shared.with(|state| {
            let own = &state.visible(self.account)?.account.own;
            (own.client_id == client_id).then_some(own.signed_in)
        });
        let Some(Some(time)) = time else {
            return Ok(Secret::NotTried);
        };
        let there = or_abort(shared, attempt, read(shared, self.account)).await?;
        let Ok(Some(there)) = there else {
            return Ok(Secret::NotTried);
        };
        let Ok(own) = there.of_client(account::own_client(&self.key.id)) else {
            return Ok(Secret::NotTried);
        };
        known.add(own.refresh_token.expose_secret());
        let failed =
            |error: ProviderError, known: &Known| errors::from_provider(&error, &client_id, known);
        let refresh = RefreshToken::new(own.refresh_token.expose_secret().to_owned());
        let (callback, rotated) = account::rotation_channel();
        let client = self.google.client(self.key.id.clone(), self.secret.clone());
        let session = client.map_err(ProviderError::from).and_then(|client| {
            let time = time.time();
            Session::of_saved_google(self.google, client, refresh, self.identity, time, callback)
        });
        let session = session.map_err(|error| failed(error, known))?;
        let tried = or_abort(shared, attempt, session.refresh_now()).await?;
        let is_over = tried.as_ref().is_err_and(ProviderError::is_over);
        if let Err(error) = tried
            && !is_over
        {
            return Err(failed(error, known));
        }
        let renewed = rotated.borrow().clone();
        self.save(shared, attempt, renewed.as_deref(), is_over)
            .await?;
        Ok(if is_over {
            Secret::SignInOver
        } else {
            Secret::Works
        })
    }

    /// Puts the secret beside the sign-in the password store has, or the one it `renewed` itself to, and
    /// lets the account's task start afresh with it.
    async fn save(
        &self,
        shared: &Arc<Shared>,
        attempt: &Attempt,
        renewed: Option<&SecretString>,
        is_over: bool,
    ) -> Result<(), Failure> {
        // As in `again`: the task stores nothing after what is stored here.
        account::stop(shared, self.account);
        let saved = self.store(shared, attempt, renewed).await;
        if saved.is_ok() {
            shared.update_account(self.account, |live| {
                let client = ClientId::Google(self.key.id.clone());
                if live.own.settle_client(client) || self.key.project.is_some() {
                    live.own.project.clone_from(&self.key.project);
                }
                if !is_over {
                    live.own.signed_out = None;
                    live.last_error = None;
                    live.store_answered();
                }
            });
            shared.persist_or_log().await;
        }
        account::start(shared, self.account, None);
        saved
    }

    async fn store(
        &self,
        shared: &Shared,
        attempt: &Attempt,
        renewed: Option<&SecretString>,
    ) -> Result<(), Failure> {
        let own = account::own_client(&self.key.id);
        let secret = SecretString::from(self.secret.expose_secret().to_owned());
        let lock = shared.secret_lock(self.account);
        let _work = shared.user_work();
        let _guard = or_abort(shared, attempt, lock.lock()).await?;
        // Read again under the lock: the task may have stored a newer sign-in meanwhile.
        let there = read(shared, self.account).await?;
        let there = there.ok_or_else(|| errors::client_missing(None))?;
        let secrets = there
            .with_client_secret(own, secret)
            .and_then(|secrets| match renewed {
                Some(token) => secrets.with_refresh_token(own, token.clone()),
                None => Ok(secrets),
            })
            .map_err(|error| errors::from_store(&error, false))?;
        store_secrets(shared, attempt, self.account, self.identity, &secrets).await
    }
}

/// The `state` in the sign-in page's address, as it stands there.
fn state_of(address: &str) -> Option<&str> {
    let (_, query) = address.split_once('?')?;
    query
        .split('&')
        .find_map(|parameter| parameter.strip_prefix("state="))
}

/// Makes the password store ready to take a sign-in, before any browser opens or a code is asked for.
async fn ready_store(shared: &Shared, attempt: &Attempt) -> Result<(), Failure> {
    attempt.progress(shared, SignInStep::CheckingStore);
    let store = &shared.env.store;
    let _work = shared.user_work();
    // Unlocking once, or creating a keyring and then unlocking it, is all a store can need.
    for _ in 0..3 {
        match or_abort(shared, attempt, store.availability()).await? {
            Ok(Availability::Unlocked) => return Ok(()),
            Ok(Availability::Locked) => {
                attempt.progress(shared, SignInStep::WaitingForKeyring);
                unlock(shared, attempt, false).await?;
            }
            Ok(Availability::NoKeyring) => {
                attempt.progress(shared, SignInStep::CreatingKeyring);
                unlock(shared, attempt, true).await?;
            }
            Ok(Availability::NoDefaultKeyring) => {
                return Err(errors::from_store(&StoreError::NoKeyring, false));
            }
            Err(error) => return Err(errors::from_store(&error, false)),
        }
    }
    Err(errors::from_store(&StoreError::Locked, false))
}

/// Asks the store to unlock its keyring, or to create one (`creating`), and waits for the user.
async fn unlock(shared: &Shared, attempt: &Attempt, creating: bool) -> Result<(), Failure> {
    shared
        .env
        .store
        .unlock(attempt.cancelled(shared))
        .await
        .map(|_| shared.user_acted())
        .map_err(|error| errors::from_store(&error, creating))
}

/// Stores `secrets` as the sign-in of account `id`, who is `identity`, unlocking the store when it locked meanwhile.
/// The caller holds the account's secret lock.
async fn store_secrets(
    shared: &Shared,
    attempt: &Attempt,
    id: &str,
    identity: &Identity,
    secrets: &SignInSecrets,
) -> Result<(), Failure> {
    let key = store_key(id)?;
    let label = ItemLabel::sign_in(identity.service().name(), identity.email());
    let store = &shared.env.store;
    // The user's own sign-in: what a later version left there is of no use to this one.
    let secrets = (secrets, UnknownItem::Replace);
    for _ in 0..3 {
        match saving::store(shared, id, &key, &label, secrets, attempt.cancelled(shared)).await {
            Ok(()) => {
                shared.user_acted();
                return Ok(());
            }
            Err(StoreError::Locked) => {
                attempt.progress(shared, SignInStep::WaitingForKeyring);
                unlock(shared, attempt, false).await?;
            }
            Err(StoreError::NoKeyring) => match store.availability().await {
                Ok(Availability::NoKeyring) => {
                    attempt.progress(shared, SignInStep::CreatingKeyring);
                    unlock(shared, attempt, true).await?;
                }
                Ok(Availability::Locked) => {
                    attempt.progress(shared, SignInStep::WaitingForKeyring);
                    unlock(shared, attempt, false).await?;
                }
                Ok(Availability::Unlocked) => {}
                Ok(Availability::NoDefaultKeyring) => {
                    return Err(errors::from_store(&StoreError::NoKeyring, false));
                }
                Err(error) => return Err(errors::from_store(&error, false)),
            },
            Err(error) => return Err(errors::from_store(&error, false)),
        }
    }
    Err(errors::from_store(&StoreError::Locked, false))
}

/// Adds a new account.
async fn add(shared: &Arc<Shared>, attempt: &Attempt, new: New) -> Result<String, Failure> {
    let id = ids::new_id().map_err(|error| errors::local("making an account id", &error))?;
    let identity = &new.identity;
    let existing = shared.with(|state| {
        if let Some(existing) = state
            .accounts
            .iter()
            .find(|live| live.own.identity.same_user(identity))
        {
            return Some(existing.record.id.clone());
        }
        let name = state
            .accounts
            .iter()
            .map(|live| live.record.name.as_str())
            .collect::<Names>()
            .take_default(identity);
        state.accounts.push(Account::new(AccountRecord {
            id: id.clone(),
            provider: identity.service().id().to_owned(),
            name,
            identity: identity.clone(),
            client_id: new.client_id.clone(),
            other_client_ids: Vec::new(),
            project: new.project.clone(),
            signed_in: new.signed_in_at,
            signed_out: None,
            prompts: Vec::new(),
            storage: None,
            database_id: None,
            tree_notice: None,
            replaced_drives: Vec::new(),
            folder: None,
            paused: false,
            replaced_by: None,
            pending: Some(Pending::Adding),
        }));
        None
    });
    if let Some(existing) = existing {
        return Err(errors::already_added(&existing));
    }
    let forget = || async {
        shared.with(|state| {
            state.accounts.retain(|live| live.record.id != id);
            // Without the prompt it may have left open: see `Pending::left_prompts`.
            Shared::queue_deletion(state, &id, Vec::new());
        });
        shared.persist_or_log().await;
        shared.deletions.notify_one();
    };
    if let Err(error) = shared.persist().await {
        shared.with(|state| state.accounts.retain(|live| live.record.id != id));
        shared.release_secret_lock(&id);
        return Err(errors::local("writing the account file", &error));
    }
    let lock = shared.secret_lock(&id);
    let stored = {
        let _work = shared.user_work();
        let _guard = lock.lock().await;
        store_secrets(shared, attempt, &id, identity, &new.secrets).await
    };
    if let Err(error) = stored {
        forget().await;
        return Err(error);
    }
    shared.with(|state| {
        if let Some(live) = state.account_mut(&id) {
            live.own.pending = None;
        }
    });
    if let Err(error) = shared.persist().await {
        forget().await;
        return Err(errors::local("writing the account file", &error));
    }
    debug!(account = %id, "a new account was added");
    shared.accounts_changed();
    account::start(shared, &id, Some(new.session));
    Ok(id)
}

/// The ids of `others` the stored sign-in may be for after a new one was stored: none, unless one of the
/// store's `prompts` is left that can still put an older one in its place ([`crate::account`]). Room for
/// another change is kept: the oldest go, which are the last.
fn still_possible(prompts: &[LeftPrompts], others: &[ClientId]) -> Vec<ClientId> {
    if prompts.is_empty() {
        return Vec::new();
    }
    let kept = others.iter().take(MAX_OTHER_CLIENT_IDS - 1);
    kept.cloned().collect()
}

/// Signs account `id` in again: replaces its sign-in, its client when it changed, and its
/// identity when the same person's drive was replaced.
#[allow(
    clippy::too_many_lines,
    reason = "one sign-in from its checks to its end"
)]
async fn again(
    shared: &Arc<Shared>,
    attempt: &Attempt,
    id: &str,
    new: New,
    permission: Option<Permission>,
) -> Result<String, Failure> {
    let New {
        identity,
        client_id,
        project,
        signed_in_at,
        secrets,
        session,
    } = new;
    let old = shared.with(|state| {
        state
            .account(id)
            .filter(|live| live.visible() && !live.signing_out)
            .map(|live| {
                let own = &live.own;
                let others = own.other_client_ids.clone();
                (own.client_id.clone(), others, own.project.clone())
            })
    });
    let Some((old_client_id, old_others, old_project)) = old else {
        // Signed out or removed while the browser was open.
        return Err(errors::aborted());
    };
    // Until the new sign-in is stored, the stored one may be for any id it could be for before.
    let mut others = old_others.clone();
    others.insert(0, old_client_id.clone());
    others.retain(|other| *other != client_id);
    if client_id != old_client_id && others.len() > MAX_OTHER_CLIENT_IDS {
        return Err(errors::local(
            "changing the client id",
            &std::io::Error::other(
                "too many changes of the client id were cut short; sign in with the current one first",
            ),
        ));
    }
    // At Google a file without the project's name leaves the one that is known of the same client.
    let project = project.or_else(|| {
        let known = old_project.clone();
        known.filter(|_| client_id == old_client_id)
    });
    let set_client = |current: &ClientId, others: &[ClientId], project: &Option<String>| {
        shared.with(|state| {
            if let Some(live) = state.account_mut(id) {
                live.own.client_id = current.clone();
                live.own.other_client_ids = others.to_vec();
                live.own.project.clone_from(project);
            }
        });
    };
    // The running task stops first, so it stores nothing of the old sign-in after the new one.
    account::stop(shared, id);
    let restart = || account::start(shared, id, None);
    if client_id != old_client_id {
        set_client(&client_id, &others, &project);
        if let Err(error) = shared.persist().await {
            set_client(&old_client_id, &old_others, &old_project);
            restart();
            return Err(errors::local("writing the account file", &error));
        }
    }
    let lock = shared.secret_lock(id);
    let stored = 'stored: {
        let _work = shared.user_work();
        let guard = tokio::select! {
            guard = lock.lock() => guard,
            () = attempt.cancelled(shared) => break 'stored Err(errors::aborted()),
        };
        let stored = store_secrets(shared, attempt, id, &identity, &secrets).await;
        // Decided under the secret lock: a sign-out that began meanwhile deletes what was
        // stored once it gets the lock, and nothing of this sign-in may start after it.
        let out = stored.is_ok()
            && shared
                .update_account(id, |live| {
                    if !live.startable() {
                        return true;
                    }
                    live.set_identity(identity);
                    live.own.signed_out = None;
                    live.own.client_id = client_id.clone();
                    live.own.other_client_ids = still_possible(&live.own.prompts, &others);
                    live.own.project = project;
                    live.own.signed_in = signed_in_at;
                    live.approvals.signed_in(permission);
                    live.store_answered();
                    live.last_error = None;
                    live.retry_at = None;
                    false
                })
                .unwrap_or(true);
        drop(guard);
        if out {
            return Err(errors::aborted());
        }
        stored
    };
    if let Err(error) = stored {
        if client_id != old_client_id {
            // The store may have saved the new sign-in after all (cancelled, or no answer in
            // time): the old client id comes first again, and the new one joins those the
            // stored sign-in may be for, so the task tries them all (see `crate::account`).
            others.retain(|other| *other != old_client_id);
            others.insert(0, client_id);
            set_client(&old_client_id, &others, &old_project);
            shared.persist_or_log().await;
        }
        restart();
        return Err(error);
    }
    // Should this write fail, the file keeps the other client ids beside the new one, and the
    // next start tries them all (see `crate::account`).
    shared.persist_or_log().await;
    account::start(shared, id, Some(session));
    Ok(id.to_owned())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;
    use crate::provider::tests::google_client;

    /// With no room for all, the newest changes stay known: their prompts are the likeliest to be open.
    #[test]
    fn at_the_limit_the_oldest_client_is_forgotten() {
        let newest = google_client(2);
        let mut others = vec![google_client(1); MAX_OTHER_CLIENT_IDS];
        others[0] = newest.clone();
        *others.last_mut().unwrap() = google_client(3);
        assert_eq!(
            still_possible(&[], &others),
            [] as [crate::provider::ClientId; 0]
        );
        let open = LeftPrompts {
            bus: "0123456789abcdef0123456789abcdef".to_owned(),
            service: ":1.7".to_owned(),
            open: 1,
        };
        let kept = still_possible(&[open], &others);
        assert_eq!(kept.len(), MAX_OTHER_CLIENT_IDS - 1);
        assert_eq!(kept[0], newest);
        assert!(!kept.contains(&google_client(3)));
    }
}
