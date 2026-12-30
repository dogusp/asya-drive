//! Windows' Credential Manager: entries of this user on this computer, which Windows encrypts for them. They do not go
//! along to another computer, as a sign-in is this one's.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{io, ptr};

use asya_drive_portable::windows::wide;
use secrecy::SecretString;
use windows_sys::Win32::{
    Foundation::{ERROR_NO_SUCH_LOGON_SESSION, ERROR_NOT_FOUND},
    Security::Credentials::{
        CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW,
        CredFree, CredReadW, CredWriteW,
    },
};
use zeroize::{Zeroize as _, Zeroizing};

use super::{
    Ask, Cause, Vault,
    parts::{self, Entries},
};
use crate::{AccountKey, Availability, Error, ItemLabel};

/// The user's Credential Manager.
#[derive(Debug)]
pub(super) struct CredentialManager(());

impl CredentialManager {
    pub(super) fn new() -> Self {
        Self(())
    }
}

/// It is open for as long as the user is logged in, and asks nothing.
impl Vault for CredentialManager {
    fn availability(&self) -> Result<Availability, Error> {
        // Whether this logon has one at all: one over the network may not.
        self.names("io.github.dogusp.AsyaDrive/")
            .map(|_| Availability::Unlocked)
    }

    fn unlock(&self) -> Result<(), Error> {
        Ok(())
    }

    fn read(&self, account: &AccountKey) -> Result<Option<SecretString>, Error> {
        parts::read(self, account)
    }

    fn write(
        &self,
        account: &AccountKey,
        label: &ItemLabel,
        text: &SecretString,
        _: Ask,
    ) -> Result<(), Error> {
        parts::write(self, account, label, text)
    }

    fn delete(&self, account: &AccountKey, _: Ask) -> Result<usize, Error> {
        parts::delete(self, account)
    }
}

/// An answer of Windows', which is given back at the end. What it holds of secrets is written over first. Nothing
/// says that its parts lie at the addresses their types want (Wine's do not), so they are read as if they did not.
struct Entry(*mut CREDENTIALW);

impl Entry {
    fn content(&self) -> Zeroizing<Vec<u8>> {
        // SAFETY: Windows wrote the entry, and it is there until it is freed.
        let entry = unsafe { self.0.read_unaligned() };
        if entry.CredentialBlob.is_null() {
            return Zeroizing::default();
        }
        let length = entry.CredentialBlobSize as usize;
        // SAFETY: Windows says that the content is this long.
        Zeroizing::new(unsafe { std::slice::from_raw_parts(entry.CredentialBlob, length) }.to_vec())
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        // SAFETY: the entry is Windows' answer to one read, which nobody else has.
        unsafe {
            wipe(self.0);
            CredFree(self.0.cast());
        }
    }
}

/// Writes over the content of `entry`.
///
/// # Safety
///
/// `entry` is one that Windows gave and that was not freed, and nobody else uses it.
unsafe fn wipe(entry: *mut CREDENTIALW) {
    // SAFETY: as the caller says; the content is as long as Windows says.
    unsafe {
        let entry = entry.read_unaligned();
        if !entry.CredentialBlob.is_null() {
            let length = entry.CredentialBlobSize as usize;
            std::slice::from_raw_parts_mut(entry.CredentialBlob, length).zeroize();
        }
    }
}

impl Entries for CredentialManager {
    fn get(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
        let name = text(name)?;
        let mut entry = ptr::null_mut();
        // SAFETY: the name ends with a zero, and `entry` takes the answer.
        let done = unsafe { CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &raw mut entry) };
        Ok(found(done)?.map(|()| Entry(entry).content()))
    }

    fn put(&self, name: &str, label: &ItemLabel, content: &[u8]) -> Result<(), Error> {
        let (mut name, mut label) = (text(name)?, text(label.as_str())?);
        let mut content = Zeroizing::new(content.to_vec());
        let entry = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: name.as_mut_ptr(),
            CredentialBlobSize: u32::try_from(content.len()).map_err(|_| Error::Unstorable)?,
            CredentialBlob: content.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            // What people read beside the name.
            UserName: label.as_mut_ptr(),
            ..CREDENTIALW::default()
        };
        // SAFETY: the texts end with a zero, and all that the entry points to is there for longer than the call.
        if unsafe { CredWriteW(&raw const entry, 0) } == 0 {
            return Err(failure());
        }
        Ok(())
    }

    fn remove(&self, name: &str) -> Result<(), Error> {
        let name = text(name)?;
        // SAFETY: the name ends with a zero.
        let done = unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) };
        found(done).map(drop)
    }

    fn names(&self, beginning: &str) -> Result<Vec<String>, Error> {
        let filter = text(&format!("{beginning}*"))?;
        let (mut count, mut all) = (0, ptr::null_mut());
        // SAFETY: the filter ends with a zero, and the two take the answer.
        let done = unsafe { CredEnumerateW(filter.as_ptr(), 0, &raw mut count, &raw mut all) };
        if found(done)?.is_none() {
            return Ok(Vec::new());
        }
        let mut names = Vec::new();
        for at in 0..count as usize {
            // SAFETY: Windows gave `count` entries; each has a name that ends with a zero. It is one answer, freed as
            // one below, and nobody else has it.
            unsafe {
                let entry = all.add(at).read_unaligned();
                wipe(entry);
                let name = entry.read_unaligned().TargetName;
                let mut letters = Vec::new();
                loop {
                    match name.add(letters.len()).read_unaligned() {
                        0 => break,
                        letter => letters.push(letter),
                    }
                }
                names.push(String::from_utf16_lossy(&letters));
            }
        }
        // SAFETY: it is Windows' answer, and nothing points into it any more.
        unsafe { CredFree(all.cast()) };
        // Windows looks for the letters in either case.
        names.retain(|name| name.starts_with(beginning));
        Ok(names)
    }
}

fn text(text: &str) -> Result<Vec<u16>, Error> {
    wide(text.as_ref()).map_err(|_| Error::Unstorable)
}

/// `None` when Windows says that there is no such entry.
fn found(done: i32) -> Result<Option<()>, Error> {
    if done != 0 {
        return Ok(Some(()));
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_NOT_FOUND.cast_signed()) {
        return Ok(None);
    }
    Err(of(&error))
}

fn failure() -> Error {
    of(&io::Error::last_os_error())
}

fn of(error: &io::Error) -> Error {
    let code = error.raw_os_error().unwrap_or_default();
    if code == ERROR_NO_SUCH_LOGON_SESSION.cast_signed() {
        return Error::NoService(Cause(code));
    }
    Error::Refused(Cause(code))
}

#[cfg(test)]
mod tests {
    use secrecy::ExposeSecret as _;

    use super::*;

    /// On the real store, under a name that no account has.
    #[test]
    fn a_sign_in_is_kept_and_deleted() {
        let mut id = [0; 8];
        getrandom::fill(&mut id).unwrap();
        let account = AccountKey::new(format!("Test-{}", u64::from_ne_bytes(id))).unwrap();
        let label = ItemLabel::sign_in("OneDrive", "ada@example.com");
        let store = CredentialManager::new();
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
        assert_eq!(store.delete(&account, Ask::Never).unwrap(), 1);
        assert_eq!(store.delete(&account, Ask::Never).unwrap(), 0);
        assert!(store.read(&account).unwrap().is_none());
    }
}
