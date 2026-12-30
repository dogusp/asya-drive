//! What can go wrong between Asya Drive and the Secret Service.

use crate::Cause;
#[cfg(target_os = "linux")]
use crate::linux::CryptoFailure;

/// Why an operation on the Secret Service failed.
///
/// No variant carries a secret, and none of their messages contains one.
///
/// # What the daemon makes of each (ARCHITECTURE §8)
///
/// Signing in makes the store ready before any browser opens and stores the token
/// ([`crate::SecretStore::store`]); its failures are the `SignInError` codes of
/// `docs/DESIGN.md` §7.3. Signing out deletes it ([`crate::SecretStore::delete`]);
/// `SignOut(account, refuse)` ends with a `SignOutResult` (§9.4, §9.7), and
/// `SignOut(account, defer)` removes the account at once and queues the deletion for whenever
/// the store answers, whatever the error.
///
/// | Error | Signing in (code) | `SignOut(refuse)` (result) |
/// | --- | --- | --- |
/// | `Ok` | continues to the next step | `ok` |
/// | [`Error::Locked`] | the `waiting_for_keyring` step: [`crate::SecretStore::unlock`], then again; still locked: `keyring_still_locked` | the `waiting_for_keyring` step: `unlock`, then delete again; still locked: `keyring_still_locked` |
/// | [`Error::NoKeyring`] | [`crate::Availability::NoKeyring`]: the `creating_keyring` step, `unlock` creates one, then again; [`crate::Availability::NoDefaultKeyring`]: `no_default_keyring` | [`crate::Availability::NoKeyring`]: the `waiting_for_keyring` step, `unlock` asks the store to open one, then delete again; dismissed: `keyring_still_locked`; [`crate::Availability::NoDefaultKeyring`]: `no_default_keyring` |
/// | [`Error::Dismissed`] | `keyring_still_locked`; `no_keyring_open` when the store was asked to create its keyring | `keyring_still_locked` |
/// | [`Error::PromptNeeded`] | (never: signing in may prompt) | (never: signing out may prompt) |
/// | [`Error::Cancelled`] | `aborted`; a sign-in that was being stored is queued for deletion, in case the open dialog stores it later | `cancelled`: the account stays as it was |
/// | [`Error::NoService`] | `no_secret_store`, reason `not_running` | `no_secret_store`, reason `not_running` |
/// | [`Error::EncryptionUnsupported`] | `no_secret_store`, reason `no_encryption` | (`delete` opens no session) |
/// | [`Error::ServiceVanished`], [`Error::TimedOut`], [`Error::BusClosed`], [`Error::Refused`], [`Error::Protocol`], `Error::Crypto`, [`Error::Bus`] | `no_secret_store`, reason `not_answering`, the cause in the details | `no_secret_store`, reason `not_answering` |
///
/// An account's own task makes the same errors its state when it loads the token (DESIGN §5.2):
/// [`Error::Locked`] and [`Error::NoKeyring`] with no keyring at all are `keyring_locked`, a store
/// without a default keyring `no_default_keyring`, and the rest `secret_store_missing` with the
/// reasons above; it then waits for an unlock, a keyring or a Secret Service to appear
/// ([`crate::SecretStore::watch`]), and never prompts on its own. Work the user did not
/// start (storing a rotated token, deleting a queued one) uses
/// [`crate::SecretStore::store_without_prompt`] and [`crate::SecretStore::delete_without_prompt`]:
/// [`Error::PromptNeeded`] shows the account as `keyring_locked` and waits for the user's own
/// next dealing with the store.
///
/// [`Error::OtherClient`], [`Error::UnknownForm`] and [`Error::Unstorable`] are not about the store,
/// which answered: the first two while loading or storing mean that the account has to sign in
/// again, and a rotated token that meets one is dropped. Trying again changes none of them.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// No Secret Service runs in this session and the bus could not start one: nothing owns
    /// `org.freedesktop.secrets` and no installed service provides it, or the one that does
    /// failed to start.
    #[error("no password store is running in this session")]
    NoService(#[source] Cause),

    /// The keyring that holds, or would hold, the item is locked. Nothing was read or changed;
    /// [`crate::SecretStore::unlock`] asks the user to unlock it, and
    /// `SecretStore::wait_until_unlocked` waits for them to do it some other way.
    #[error("the keyring is locked")]
    Locked,

    /// The service runs but has no default collection: nothing can be stored, and a read or a
    /// deletion that found nothing cannot tell "no item" from "an item in a keyring that is not
    /// open" (KeePassXC with its database closed, GNOME Keyring without its keyring file), so it
    /// says this instead of "none" or "deleted". [`crate::SecretStore::availability`] tells whether
    /// [`crate::SecretStore::unlock`] can create one ([`crate::Availability::NoKeyring`]) or
    /// the user has to choose a default in their password manager
    /// ([`crate::Availability::NoDefaultKeyring`], where `unlock` returns this error too).
    #[error("the password store has no default keyring")]
    NoKeyring,

    /// The service asked to show a prompt (to allow storing or deleting an item), and the call
    /// was one that never shows one ([`crate::SecretStore::store_without_prompt`],
    /// [`crate::SecretStore::delete_without_prompt`]): nothing was shown and nothing changed.
    /// The caller waits for the user to act (an unlock they asked for) and then uses the call
    /// that may prompt.
    #[error("the password store asked to show a prompt, which this call does not do")]
    PromptNeeded,

    /// The user dismissed the Secret Service's prompt (to unlock or create the keyring, or to
    /// allow the change): the service said so (`Completed` with `dismissed` true). What the
    /// call had done before the prompt stays done: a deletion of several items that was
    /// dismissed at the second keeps the first deleted.
    #[error("the keyring prompt was dismissed")]
    Dismissed,

    /// The caller's `cancel` future completed before the operation ended, at whatever step it
    /// was. A dialog the service had opened stays open (the store never closes one, see
    /// [`crate::SecretStore`]), and what the user answers there still applies: a keyring
    /// unlocked there stays unlocked, and a change the dialog was asking to allow can still
    /// happen. So after a cancelled `store` the token may still be stored later, for as long as the
    /// service runs ([`crate::SecretStore::store_telling`]): a caller that gives up on the account
    /// deletes its key again until then. A cancelled `delete` checks before it
    /// returns: it returns `Ok` when the items are gone after all, and this error only when one
    /// is still there.
    #[error("the operation was cancelled")]
    Cancelled,

    /// The Secret Service quit or was replaced while the operation ran: its bus name changed
    /// owner, or it disconnected before replying. Trying again talks to whatever owns the name
    /// then.
    #[error("the password store went away during the operation")]
    ServiceVanished(#[source] Option<Cause>),

    /// The Secret Service did not answer a call within the store's time limit
    /// ([`crate::CALL_TIMEOUT`] unless changed with [`crate::SecretStore::with_call_timeout`]).
    /// Waits for the user (prompts) have no time limit; they end with `cancel`.
    #[error("the password store did not answer in time")]
    TimedOut,

    /// The store's own connection to the session bus closed (the bus or the session ended).
    /// Nothing more can be asked on it.
    #[error("the connection to the session bus closed")]
    BusClosed(#[source] Option<Cause>),

    /// The service cannot encrypt secrets in transit (it refused the
    /// `dh-ietf1024-sha256-aes128-cbc-pkcs7` session). Asya Drive never sends a token in the clear,
    /// so it cannot use this service.
    #[error("the password store does not support encrypted sessions")]
    EncryptionUnsupported(#[source] Cause),

    /// The service answered something that breaks the Secret Service protocol: a reply of the
    /// wrong shape, a secret that does not decrypt, a stored token that is not UTF-8 text, or an
    /// item that does not hold what was just stored in it.
    #[error("the password store broke the protocol: {0}")]
    Protocol(&'static str),

    /// The stored sign-in is not this account's: it names another client of the user's own, another
    /// provider, or a client where there should be none ([`crate::SignInSecrets`]). None of it may be
    /// sent. A store says so, and changes nothing, when a refresh token alone was to take the place
    /// of a sign-in with a client secret.
    #[error("the stored sign-in belongs to another client or provider")]
    OtherClient,

    /// The stored sign-in is marked as Asya Drive's, and is not whole or is of a form this version does
    /// not know: a later version may have made it. None of it is sent.
    #[error("the stored sign-in is not in a form this version knows")]
    UnknownForm,

    /// A refresh token, client id or client secret that could not be read back as it was: it is empty
    /// or has a line break where that is not possible, or looks like an item of Asya Drive's. No
    /// provider's does. Nothing was stored.
    #[error("the sign-in's secrets are not of the form they can be stored in")]
    Unstorable,

    /// The session's cryptography failed: an invalid public key from the service, a secret
    /// that does not decrypt, or the system's random number generator.
    #[cfg(target_os = "linux")]
    #[error("the encrypted session with the password store failed")]
    Crypto(#[source] CryptoFailure),

    /// The service refused the call with an error of its own (for example
    /// `org.freedesktop.DBus.Error.AccessDenied` from a service that refuses this app).
    #[error("the password store refused the request")]
    Refused(#[source] Cause),

    /// The bus refused the call itself, or another bus error that is none of the above.
    #[error("the D-Bus connection to the password store failed")]
    Bus(#[source] Cause),
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::error::Error as _;

    #[test]
    fn messages_name_the_failure_and_keep_the_cause() {
        let error = Error::NoService(zbus::Error::InvalidReply);
        assert_eq!(
            error.to_string(),
            "no password store is running in this session"
        );
        assert!(error.source().is_some());
        assert_eq!(Error::Locked.to_string(), "the keyring is locked");
        assert_eq!(
            Error::Protocol("a reply of the wrong shape").to_string(),
            "the password store broke the protocol: a reply of the wrong shape"
        );
        let crypto = Error::from(crate::linux::CryptoError::BadPublicKey);
        assert_eq!(
            crypto.source().map(ToString::to_string).as_deref(),
            Some("the Secret Service sent an invalid public key")
        );
    }
}
