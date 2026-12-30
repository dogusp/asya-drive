//! Asya Drive's refresh tokens in the user's Secret Service, and nowhere else (ARCHITECTURE §8), each
//! with the secret of the user's own client where the provider gives one ([`SignInSecrets`]).
//!
//! [`SecretStore`] stores, reads and deletes one sign-in per account through the freedesktop
//! Secret Service D-Bus API: GNOME Keyring, KWallet, KeePassXC, oo7 and any other service that
//! owns `org.freedesktop.secrets`. Not the Secret portal: it keeps an encrypted keyring file in
//! the app's data folder, and tokens are never written to files.
//!
//! # What the daemon can tell apart
//!
//! | Situation | Result |
//! | --- | --- |
//! | no Secret Service runs and none can be started | [`Error::NoService`] |
//! | the default keyring, or an item that may be ours, is locked | [`Availability::Locked`]; [`Error::Locked`] from `store`, `read`, `delete` |
//! | the service has no keyring at all | [`Availability::NoKeyring`]; [`SecretStore::unlock`] creates one |
//! | the service has keyrings but no default one | [`Availability::NoDefaultKeyring`]; [`Error::NoKeyring`] |
//! | the user unlocked it at our prompt | [`Unlocked::Unlocked`] from [`SecretStore::unlock`] |
//! | the user dismissed the prompt | [`Error::Dismissed`] |
//! | the caller's `cancel` completed first | [`Error::Cancelled`] (the desktop's dialog stays open, see [`SecretStore`]) |
//! | the user unlocked it some other way | `SecretStore::wait_until_unlocked` returns |
//! | a Secret Service appeared on the bus | `SecretStore::wait_for_service` returns |
//! | anything about the service changed | [`StoreChanges::next`] returns, from [`SecretStore::watch`] |
//! | the service quit or was replaced during the call | [`Error::ServiceVanished`] |
//! | the service did not answer a call in time | [`Error::TimedOut`] |
//! | our session bus connection closed | [`Error::BusClosed`] |
//! | the service cannot encrypt secrets in transit | [`Error::EncryptionUnsupported`] |
//! | no token found for the account, and no locked keyring in sight | `Ok(None)` from [`SecretStore::read`], `Ok(0)` from [`SecretStore::delete`] (a keyring the service does not show may still hold one) |
//! | the item is another client's or provider's, or a token alone was to replace one with a client secret | [`Error::OtherClient`] |
//! | the item is of a form this version does not know | [`Error::UnknownForm`]; only a new sign-in of the user's replaces it ([`UnknownItem`]) |
//! | success | `Ok` |
//!
//! [`Error`] maps each of these to the daemon's sign-in states and `SignOut` results.
//!
//! Deleting needs only the [`AccountKey`], so a sign-out the daemon had to postpone because the
//! store was unreachable ("Remove anyway", `docs/DESIGN.md` §9.4) is carried out later without
//! the token.
//!
//! # Why our own client of the D-Bus API
//!
//! Decided 2026-12-15 (ARCHITECTURE §8 has the reasons in full): the maintained crates did not
//! fit. `oo7` 0.7 needs Rust 1.95 (the workspace builds with 1.89) and always brings its
//! portal-backed file keyring, which our rule forbids; `secret-service` 6 panics in library code
//! when the random number generator fails, keeps the session key and decrypted secrets in
//! ordinary memory, and cannot stop waiting for a prompt. The protocol is small: this crate
//! speaks it with the zbus 6 the workspace already uses and the RustCrypto primitives, and
//! proves it against a real GNOME Keyring in its tests.
//!
//! # Windows and macOS
//!
//! There the same [`SecretStore`] keeps them in Credential Manager and in the login keychain. Of the table above
//! only what those have can come: Windows' store is open whenever the user is logged in; the keychain can be
//! locked, and asks after an update whether the new version may read what the old one stored, which is
//! [`Availability::Locked`] as well.
//!
//! # Secrets in memory
//!
//! Tokens are [`secrecy::SecretString`]s: zeroised when dropped, `{:?}` prints `[REDACTED]`.
//! The session's private exponent, the shared value in each form this crate holds it, the HKDF
//! input and state, the AES key and every plaintext buffer this crate fills are zeroised too;
//! copies made in registers or on the stack inside the arithmetic and cipher crates are beyond
//! its reach, and the token handed to zbus for sending is ciphertext. Nothing secret is logged:
//! the crate's few `debug` lines name object paths only.

mod account;
mod error;
#[cfg(target_os = "linux")]
mod linux;
mod sign_in;
mod types;
#[cfg(any(test, not(target_os = "linux")))]
mod vault;

#[cfg(all(feature = "testing", not(target_os = "linux")))]
pub use vault::memory::InMemory;

#[cfg(target_os = "linux")]
use linux as sys;
#[cfg(not(target_os = "linux"))]
use vault as sys;

pub use account::{ACCOUNT_KEY_MAX, AccountKey, InvalidAccountKey, ItemLabel, LABEL_NAME_MAX};
pub use error::Error;
#[cfg(target_os = "linux")]
pub use linux::CryptoFailure;
pub use secrecy::{ExposeSecret, SecretString};
pub use sign_in::{ClientSecrets, OwnClient, SignInSecrets};
pub use sys::{
    Cause,
    store::{CALL_TIMEOUT, SecretStore, StoreChanges, StoreWatch},
};
pub use types::{Availability, PromptOwner, UnknownItem, Unlocked};

/// The `xdg:schema` attribute of every item Asya Drive stores: a refresh token, and in the same
/// item the client secret and client id that belong to it, if there are any ([`SignInSecrets`]).
pub const SCHEMA: &str = "io.github.dogusp.AsyaDrive.RefreshToken";

/// The `application` attribute of every item Asya Drive stores.
pub const APPLICATION: &str = "asya-drive";

/// The Secret Service's well-known bus name, which the Flatpak talks to
/// (`--talk-name=org.freedesktop.secrets`, ARCHITECTURE §9).
#[cfg(target_os = "linux")]
pub const SERVICE_NAME: &str = sys::store::SERVICE_NAME;
