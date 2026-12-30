//! Our name and icon for a folder in Explorer.
//!
//! Windows reads them from a list that every such program writes itself into, one entry per user and folder
//! (`SyncRootManager`). The list is the computer's, but ordinary users may add to it; the entry names the user it is for. It
//! only decides what is shown: a folder works the same without it, so nobody has to wait for it, and what goes wrong is
//! logged.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{io, path::Path, ptr};

use asya_drive_portable::windows as portable;
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_WRITE, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ,
        REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW,
    },
};

/// Where Windows' list is.
const LIST: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager";

/// The name of the entry for the root `id` of `user`. The form is Windows': provider, user and account.
fn entry(user: &str, id: &str) -> String {
    format!(r"{LIST}\AsyaDrive!{user}!{id}")
}

fn done(answer: u32) -> io::Result<()> {
    if answer == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(answer.cast_signed()))
    }
}

/// An open key.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `make` opened it, and it is closed once.
            unsafe { RegCloseKey(self.0) };
        }
    }
}

impl Key {
    /// Makes the key `name`, or opens the one that is there.
    fn make(name: &str) -> io::Result<Self> {
        let name = portable::wide(name.as_ref())?;
        let mut key = Self(ptr::null_mut());
        // SAFETY: the name has its end, `key` takes the new handle, and what may be null is.
        let answer = unsafe {
            RegCreateKeyExW(
                HKEY_LOCAL_MACHINE,
                name.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                ptr::null(),
                &raw mut key.0,
                ptr::null_mut(),
            )
        };
        done(answer).map(|()| key)
    }

    /// Sets a text, which has its end.
    fn text(&self, name: &str, kind: REG_VALUE_TYPE, value: &[u16]) -> io::Result<()> {
        let value: Vec<u8> = value.iter().flat_map(|part| part.to_le_bytes()).collect();
        let name = portable::wide(name.as_ref())?;
        let length = u32::try_from(value.len()).map_err(io::Error::other)?;
        // SAFETY: the key is open, the name has its end, and as many bytes are read as `value` has.
        done(unsafe { RegSetValueExW(self.0, name.as_ptr(), 0, kind, value.as_ptr(), length) })
    }
}

/// Has Explorer show the folder at `path`, which the root `id` was registered for, as `name` and with the first icon in the
/// program `icon`.
pub(super) fn show(id: &str, name: &str, icon: &Path, path: &[u16]) -> io::Result<()> {
    let user = portable::user()?;
    let entry = entry(&user, id);
    let key = Key::make(&entry)?;
    key.text(
        "DisplayNameResource",
        REG_EXPAND_SZ,
        &portable::wide(name.as_ref())?,
    )?;
    let mut place = icon.as_os_str().to_owned();
    place.push(",0");
    key.text("IconResource", REG_EXPAND_SZ, &portable::wide(&place)?)?;
    Key::make(&format!(r"{entry}\UserSyncRoots"))?.text(&user, REG_SZ, path)
}

/// Takes the entry for the root `id` away, if there is one.
pub(super) fn forget(id: &str) -> io::Result<()> {
    let name = portable::wide(entry(&portable::user()?, id).as_ref())?;
    // SAFETY: the name has its end, and is that of one entry of ours.
    match unsafe { RegDeleteTreeW(HKEY_LOCAL_MACHINE, name.as_ptr()) } {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(()),
        answer => done(answer),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_of_one_user_and_one_folder() {
        assert_eq!(
            entry("S-1-5-21-7", "00ab"),
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager\AsyaDrive!S-1-5-21-7!00ab"
        );
    }
}
