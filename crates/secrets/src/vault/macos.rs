//! The Mac's login keychain. The newer one, kept by the system in another place, takes only programs with a paid
//! certificate.
//!
//! macOS gives an item to the program that made it, and knows a program without such a certificate by its very code: a
//! new version of ours is another program, and the user is asked once whether it may read the item. That is told as a
//! locked store, so that the question comes only when the user goes on to unlock it.
#![allow(unsafe_code, reason = "one call of the system's that no crate has")]

use std::{
    path::PathBuf,
    sync::{Mutex, MutexGuard, PoisonError},
};

use secrecy::{ExposeSecret as _, SecretString};
use security_framework::{
    base::Error as KeychainError,
    item::{
        ItemAddOptions, ItemAddValue, ItemClass, ItemSearchOptions, ItemUpdateOptions,
        ItemUpdateValue, Limit, Location, SearchResult, update_item,
    },
    os::macos::keychain::{KeychainUserInteractionLock, SecKeychain},
};
use zeroize::Zeroizing;

use super::{Ask, Cause, Vault};
use crate::{AccountKey, Availability, Error, ItemLabel, SCHEMA};

/// `SecBase.h`.
const USER_CANCELED: i32 = -128;
const AUTH_FAILED: i32 = -25293;
const NOT_AVAILABLE: i32 = -25291;
const NO_SUCH_KEYCHAIN: i32 = -25294;
const ITEM_NOT_FOUND: i32 = -25300;
const NO_DEFAULT_KEYCHAIN: i32 = -25307;
const INTERACTION_NOT_ALLOWED: i32 = -25308;

/// `kSecUnlockStateStatus`.
const UNLOCKED: u32 = 1;

/// Whether the system may ask is one switch for the whole program, so one call at a time uses it.
static SWITCH: Mutex<()> = Mutex::new(());

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    /// `SecKeychain.h`
    fn SecKeychainGetStatus(keychain: *mut core::ffi::c_void, status: *mut u32) -> i32;
}

/// A keychain.
#[derive(Debug)]
pub(super) struct Keychain {
    /// One of a test's own; `None`: the user's.
    file: Option<PathBuf>,
}

/// For as long as it is there the system asks the user nothing for us, or may.
struct Turn {
    // Before the other: it is let go of first.
    _quiet: Option<KeychainUserInteractionLock>,
    _one: MutexGuard<'static, ()>,
}

fn turn(ask: Ask) -> Result<Turn, Error> {
    let one = SWITCH.lock().unwrap_or_else(PoisonError::into_inner);
    let quiet = match ask {
        Ask::Allowed => None,
        Ask::Never => Some(SecKeychain::disable_user_interaction().map_err(of)?),
    };
    Ok(Turn {
        _quiet: quiet,
        _one: one,
    })
}

impl Keychain {
    pub(super) fn of_this_user() -> Self {
        Self { file: None }
    }

    fn open(&self) -> Result<SecKeychain, Error> {
        if let Some(file) = &self.file {
            return SecKeychain::open(file).map_err(of);
        }
        SecKeychain::default().map_err(of)
    }

    /// Our items in `keychain`, or the one of `account`.
    fn search(keychain: &SecKeychain, account: Option<&str>) -> ItemSearchOptions {
        let mut search = ItemSearchOptions::new();
        search
            .keychains(std::slice::from_ref(keychain))
            .class(ItemClass::generic_password())
            .service(SCHEMA);
        if let Some(account) = account {
            search.account(account);
        }
        search
    }

    /// The accounts that have an item. Who may read an item is not asked for this.
    fn accounts(keychain: &SecKeychain) -> Result<Vec<String>, Error> {
        let mut search = Self::search(keychain, None);
        search.load_attributes(true).limit(Limit::All);
        let found = match search.search() {
            Err(error) if error.code() == ITEM_NOT_FOUND => return Ok(Vec::new()),
            found => found.map_err(of)?,
        };
        let accounts = found.iter().filter_map(SearchResult::simplify_dict);
        Ok(accounts
            .filter_map(|mut attributes| attributes.remove("acct"))
            .collect())
    }

    fn content(
        keychain: &SecKeychain,
        account: &str,
        ask: Ask,
    ) -> Result<Option<SecretString>, Error> {
        let mut search = Self::search(keychain, Some(account));
        search.load_data(true).limit(1);
        let found = match search.search() {
            Err(error) if error.code() == ITEM_NOT_FOUND => return Ok(None),
            found => found.map_err(|error| refused(error, ask))?,
        };
        let Some(SearchResult::Data(content)) = found.into_iter().next() else {
            return Err(Error::Protocol("the keychain gave an item without content"));
        };
        let content = Zeroizing::new(content);
        let text = str::from_utf8(&content)
            .map_err(|_| Error::Protocol("the stored secret is not UTF-8 text"))?;
        Ok(Some(SecretString::from(text)))
    }

    fn is_open(keychain: &SecKeychain) -> Result<bool, Error> {
        use core_foundation::base::TCFType as _;
        let mut status = 0;
        // SAFETY: the keychain is alive, and `status` takes the answer.
        let done =
            unsafe { SecKeychainGetStatus(keychain.as_concrete_TypeRef().cast(), &raw mut status) };
        if done != 0 {
            return Err(of(KeychainError::from_code(done)));
        }
        Ok(status & UNLOCKED != 0)
    }
}

/// What it means for a change that the system would have to ask.
fn changing(keychain: &SecKeychain, error: KeychainError, ask: Ask) -> Error {
    match refused(error, ask) {
        Error::Locked if Keychain::is_open(keychain).unwrap_or(false) => Error::PromptNeeded,
        error => error,
    }
}

impl Vault for Keychain {
    fn availability(&self) -> Result<Availability, Error> {
        let _turn = turn(Ask::Never)?;
        let keychain = match self.open() {
            Err(Error::NoKeyring) => return Ok(Availability::NoDefaultKeyring),
            keychain => keychain?,
        };
        match Self::is_open(&keychain) {
            Ok(true) => {}
            Ok(false) => return Ok(Availability::Locked),
            Err(Error::NoKeyring) => return Ok(Availability::NoDefaultKeyring),
            Err(error) => return Err(error),
        }
        for account in Self::accounts(&keychain)? {
            match Self::content(&keychain, &account, Ask::Never) {
                Err(Error::Locked) => return Ok(Availability::Locked),
                Ok(_) | Err(Error::Protocol(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(Availability::Unlocked)
    }

    fn unlock(&self) -> Result<(), Error> {
        let _turn = turn(Ask::Allowed)?;
        let mut keychain = self.open()?;
        if !Self::is_open(&keychain)? {
            keychain.unlock(None).map_err(of)?;
        }
        for account in Self::accounts(&keychain)? {
            match Self::content(&keychain, &account, Ask::Allowed) {
                Ok(_) | Err(Error::Protocol(_)) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn read(&self, account: &AccountKey) -> Result<Option<SecretString>, Error> {
        let _turn = turn(Ask::Never)?;
        let keychain = self.open()?;
        let content = Self::content(&keychain, account.as_str(), Ask::Never)?;
        // A locked one may keep to itself what it has.
        if content.is_none() && !Self::is_open(&keychain)? {
            return Err(Error::Locked);
        }
        Ok(content)
    }

    fn write(
        &self,
        account: &AccountKey,
        label: &ItemLabel,
        text: &SecretString,
        ask: Ask,
    ) -> Result<(), Error> {
        let _turn = turn(ask)?;
        let keychain = self.open()?;
        if ask == Ask::Never && !Self::is_open(&keychain)? {
            return Err(Error::Locked);
        }
        let content = core_foundation::data::CFData::from_buffer(text.expose_secret().as_bytes());
        let mut change = ItemUpdateOptions::new();
        change
            .set_value(ItemUpdateValue::Data(content.clone()))
            .set_label(label.as_str());
        // In one step, so that there is always one of the two.
        match update_item(&Self::search(&keychain, Some(account.as_str())), &change) {
            Err(error) if error.code() == ITEM_NOT_FOUND => {}
            done => return done.map_err(|error| changing(&keychain, error, ask)),
        }
        let mut item = ItemAddOptions::new(ItemAddValue::Data {
            class: ItemClass::generic_password(),
            data: content,
        });
        item.set_service(SCHEMA)
            .set_account_name(account.as_str())
            .set_label(label.as_str())
            .set_location(Location::FileKeychain(keychain.clone()));
        item.add().map_err(|error| changing(&keychain, error, ask))
    }

    fn delete(&self, account: &AccountKey, ask: Ask) -> Result<usize, Error> {
        let _turn = turn(ask)?;
        let keychain = self.open()?;
        if ask == Ask::Never && !Self::is_open(&keychain)? {
            return Err(Error::Locked);
        }
        match Self::search(&keychain, Some(account.as_str())).delete() {
            Ok(()) => Ok(1),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(0),
            Err(error) => Err(changing(&keychain, error, ask)),
        }
    }
}

/// Where nobody was asked, nobody said no either: the system would have had to ask.
fn refused(error: KeychainError, ask: Ask) -> Error {
    match of(error) {
        Error::Dismissed if ask == Ask::Never => Error::Locked,
        error => error,
    }
}

fn of(error: KeychainError) -> Error {
    match error.code() {
        INTERACTION_NOT_ALLOWED => Error::Locked,
        USER_CANCELED | AUTH_FAILED => Error::Dismissed,
        NOT_AVAILABLE | NO_SUCH_KEYCHAIN | NO_DEFAULT_KEYCHAIN => Error::NoKeyring,
        code => Error::Refused(Cause(code)),
    }
}

#[cfg(test)]
mod tests {
    use security_framework::os::macos::keychain::CreateOptions;

    use super::*;

    /// A keychain of the test's own, never the user's.
    #[test]
    fn a_sign_in_is_kept_and_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("test.keychain");
        let mut keychain = CreateOptions::new()
            .password("made up")
            .create(&file)
            .unwrap();
        let store = Keychain { file: Some(file) };
        let account = AccountKey::new("test").unwrap();
        let other = AccountKey::new("other").unwrap();
        let label = ItemLabel::sign_in("OneDrive", "ada@example.com");
        assert_eq!(store.availability().unwrap(), Availability::Unlocked);
        assert!(store.read(&account).unwrap().is_none());
        for text in [
            "short".to_owned(),
            "ü".repeat(3000),
            "short again".to_owned(),
        ] {
            let secret = SecretString::from(text.as_str());
            store.write(&account, &label, &secret, Ask::Never).unwrap();
            let there = store.read(&account).unwrap().unwrap();
            assert_eq!(there.expose_secret(), text);
        }
        assert!(store.read(&other).unwrap().is_none());
        assert_eq!(
            Keychain::accounts(&store.open().unwrap()).unwrap(),
            ["test"]
        );
        assert_eq!(store.availability().unwrap(), Availability::Unlocked);

        // Locked, it says so, and shows no question.
        lock(&keychain);
        assert_eq!(store.availability().unwrap(), Availability::Locked);
        assert!(matches!(store.read(&account), Err(Error::Locked)));
        assert!(matches!(store.read(&other), Err(Error::Locked)));
        let secret = SecretString::from("new");
        let refused = store.write(&account, &label, &secret, Ask::Never);
        assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");
        let refused = store.delete(&account, Ask::Never);
        assert!(matches!(refused, Err(Error::Locked)), "{refused:?}");

        keychain.unlock(Some("made up")).unwrap();
        assert_eq!(store.delete(&account, Ask::Never).unwrap(), 1);
        assert_eq!(store.delete(&account, Ask::Never).unwrap(), 0);
        let gone = Keychain {
            file: Some(dir.path().join("none.keychain")),
        };
        assert_eq!(gone.availability().unwrap(), Availability::NoDefaultKeyring);
    }

    fn lock(keychain: &SecKeychain) {
        use core_foundation::base::TCFType as _;
        #[link(name = "Security", kind = "framework")]
        unsafe extern "C" {
            /// `SecKeychain.h`
            fn SecKeychainLock(keychain: *mut core::ffi::c_void) -> i32;
        }
        // SAFETY: the keychain is alive.
        assert_eq!(
            unsafe { SecKeychainLock(keychain.as_concrete_TypeRef().cast()) },
            0
        );
    }
}
