//! What the store says of itself, the same on every system.

use zbus::names::OwnedUniqueName;

/// Whether the Secret Service can take a token right now; see [`crate::SecretStore::availability`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// The default collection exists and is unlocked, and none of our items is locked.
    Unlocked,
    /// The default collection, or one of our items, is locked: [`crate::SecretStore::unlock`] asks
    /// the user to unlock it.
    Locked,
    /// The service has no keyring at all (only the session's in-memory one, if any): a GNOME
    /// Keyring that never had a login keyring, a KWallet without a wallet, a password manager
    /// that shares no database. [`crate::SecretStore::unlock`] asks the service to create a default
    /// one, which shows the service's own window.
    NoKeyring,
    /// The service has keyrings but none is its default: the user chooses one in their password
    /// manager. Asya Drive does not create another (it would be a second database next to the
    /// user's own); [`crate::SecretStore::unlock`] returns [`crate::Error::NoKeyring`].
    NoDefaultKeyring,
}

/// What becomes of an item of a form this version does not know ([`crate::Error::UnknownForm`]), which a later
/// version may have made, when a refresh token alone is stored for its account.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownItem {
    /// It stays, and nothing is stored: it may hold a client secret nobody could bring back.
    Keep,
    /// It is replaced. For a sign-in the user just made themselves: this version can use nothing of the
    /// item, and the account would stay signed out for ever.
    Replace,
}

/// How [`crate::SecretStore::unlock`] ended when it succeeded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unlocked {
    /// Nothing was locked; no prompt was shown.
    AlreadyUnlocked,
    /// The default collection or our items were locked and now all are unlocked: through the
    /// service's prompt, at once without one, or (when the service gave no prompt and unlocks
    /// in a window of its own) after the user unlocked them there.
    Unlocked,
    /// There was no keyring; the service created the default one (usually after asking the
    /// user for its password).
    KeyringCreated,
}

/// The service that shows a prompt, as long as it is on the bus it was on then: see
/// [`crate::SecretStore::store_telling`]. Both parts are the bus's own ids and say nothing of the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromptOwner {
    pub(crate) bus: String,
    pub(crate) service: String,
}

impl PromptOwner {
    /// The owner whose [`PromptOwner::bus`] and [`PromptOwner::service`] were kept; `None` when
    /// they are not a bus's id and a unique bus name.
    #[must_use]
    pub fn new(bus: &str, service: &str) -> Option<Self> {
        (Self::is_bus_id(bus) && OwnedUniqueName::try_from(service).is_ok()).then(|| Self {
            bus: bus.to_owned(),
            service: service.to_owned(),
        })
    }

    pub(crate) fn is_bus_id(text: &str) -> bool {
        text.len() == 32 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
    }

    /// The id of the bus.
    #[must_use]
    pub fn bus(&self) -> &str {
        &self.bus
    }

    /// The service's unique name on it.
    #[must_use]
    pub fn service(&self) -> &str {
        &self.service
    }
}
