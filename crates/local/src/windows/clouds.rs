//! The folders that other programs keep in sync, as Windows knows them.
//!
//! `OneDrive` puts the `SharePoint` libraries it syncs beside its own folder, in `{organisation}\{site} - {library}`, which
//! no variable names, and which is where Asya Drive proposes to put them too. Two programs that keep one folder in sync
//! undo each other's work, so such a folder is refused. Every program with files on demand writes its folders into one list
//! (`SyncRootManager`), an entry each: `{program}!{user}!{account}`, with the folder of each user in `UserSyncRoots`.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt as _,
    path::{Path, PathBuf},
    ptr,
};

use asya_drive_portable::windows::{user, wide};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS,
        ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    },
    System::Registry::{
        HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW,
        RegGetValueW, RegOpenKeyExW,
    },
};

use crate::check::OtherRoot;

/// Where Windows' list is.
const LIST: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\SyncRootManager";

/// What our own entries begin with (`asya-drive-cloud-files`). Whose those are is known better elsewhere.
const OURS: &str = "AsyaDrive";

/// The longest name of a key, with its end.
const NAME: usize = 256;

/// The longest path Windows has, with its end.
const PATH: usize = 32 * 1024;

/// The folders of this user that another program keeps in sync at this moment. One that is not there any more is left out:
/// not every program takes its entry away.
///
/// # Errors
///
/// What Windows says when the list is there and can't be read.
pub(crate) fn clouds() -> io::Result<Vec<OtherRoot>> {
    let listed = listed(HKEY_LOCAL_MACHINE, LIST, &user()?)?;
    Ok(listed
        .into_iter()
        .filter(|other| other.path.is_dir())
        .collect())
}

/// An open key.
struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: it was opened by `open`, and is closed once.
        unsafe { RegCloseKey(self.0) };
    }
}

/// An error, or `None` for what is not there or is closed to this user: it may go at any moment, and each program says who
/// may read its own entry.
fn failed(error: u32) -> Option<io::Error> {
    match error {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_ACCESS_DENIED => None,
        error => Some(io::Error::from_raw_os_error(error.cast_signed())),
    }
}

fn open(above: HKEY, name: &str) -> io::Result<Option<Key>> {
    let name = wide(name.as_ref())?;
    let mut key = ptr::null_mut();
    // SAFETY: `above` is open, the name has its end, and `key` takes the new handle.
    match unsafe { RegOpenKeyExW(above, name.as_ptr(), 0, KEY_READ, &raw mut key) } {
        ERROR_SUCCESS => Ok(Some(Key(key))),
        error => failed(error).map_or(Ok(None), Err),
    }
}

/// The names of the keys in `key`.
fn names(key: &Key) -> io::Result<Vec<String>> {
    let mut names = Vec::new();
    for number in 0.. {
        let mut name = [0_u16; NAME];
        let mut length = 256;
        // SAFETY: the key is open, `name` has as many letters as `length` says, and the rest may be null.
        let answer = unsafe {
            RegEnumKeyExW(
                key.0,
                number,
                name.as_mut_ptr(),
                &raw mut length,
                ptr::null(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        match answer {
            ERROR_SUCCESS => {
                let letters = usize::try_from(length).unwrap_or(NAME).min(NAME);
                names.push(String::from_utf16_lossy(&name[..letters]));
            }
            ERROR_NO_MORE_ITEMS => break,
            error => return Err(io::Error::from_raw_os_error(error.cast_signed())),
        }
    }
    Ok(names)
}

/// The folder that the text `name` in the key `below` names.
fn folder(key: &Key, below: &str, name: &str) -> io::Result<Option<PathBuf>> {
    let (below, name) = (wide(below.as_ref())?, wide(name.as_ref())?);
    let mut value = vec![0_u16; PATH];
    let mut size = u32::try_from(size_of_val(value.as_slice())).map_err(io::Error::other)?;
    // SAFETY: the key is open, both names have their end, and `size` is the size of `value` in bytes.
    let answer = unsafe {
        RegGetValueW(
            key.0,
            below.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            value.as_mut_ptr().cast(),
            &raw mut size,
        )
    };
    match answer {
        ERROR_SUCCESS => {}
        // No path is as long as that.
        ERROR_MORE_DATA => return Ok(None),
        error => return failed(error).map_or(Ok(None), Err),
    }
    let end = value.iter().position(|letter| *letter == 0);
    value.truncate(end.unwrap_or(value.len()));
    let path = PathBuf::from(OsString::from_wide(&value));
    Ok(is_a_folder(&path).then_some(path))
}

/// Not a whole disk either: an entry that says so would forbid every folder of it.
fn is_a_folder(path: &Path) -> bool {
    path.is_absolute() && path.parent().is_some()
}

/// What the list `list` has for `user`, but for our own.
fn listed(hive: HKEY, list: &str, user: &str) -> io::Result<Vec<OtherRoot>> {
    let Some(list) = open(hive, list)? else {
        return Ok(Vec::new());
    };
    let mut found = Vec::new();
    for name in names(&list)? {
        let program = name.split('!').next().unwrap_or_default();
        if program.eq_ignore_ascii_case(OURS) {
            continue;
        }
        let Some(entry) = open(list.0, &name)? else {
            continue;
        };
        if let Some(path) = folder(&entry, "UserSyncRoots", user)? {
            let program = if program.is_empty() {
                "another program"
            } else {
                program
            };
            found.push(OtherRoot {
                account: program.to_owned(),
                path,
            });
        }
    }
    Ok(found)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use windows_sys::Win32::System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RegDeleteTreeW, RegSetKeyValueW,
    };

    use super::*;

    const ADA: &str = "S-1-5-21-7";

    /// A list of the test's own, never Windows'.
    struct List(String);

    impl List {
        fn new(name: &str) -> Self {
            Self(format!(
                r"Software\AsyaDriveTest-{}-clouds-{name}",
                std::process::id()
            ))
        }

        fn add(&self, entry: &str, user: &str, folder: &str) {
            let key = wide(format!(r"{}\{entry}\UserSyncRoots", self.0).as_ref()).unwrap();
            let (user, folder) = (wide(user.as_ref()).unwrap(), wide(folder.as_ref()).unwrap());
            // SAFETY: every text has its end, and the size is that of the value in bytes.
            let answer = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    user.as_ptr(),
                    REG_SZ,
                    folder.as_ptr().cast(),
                    u32::try_from(size_of_val(folder.as_slice())).unwrap(),
                )
            };
            assert_eq!(answer, ERROR_SUCCESS);
        }

        fn read(&self) -> Vec<(String, PathBuf)> {
            let listed = listed(HKEY_CURRENT_USER, &self.0, ADA).unwrap();
            let mut listed: Vec<_> = listed
                .into_iter()
                .map(|other| (other.account, other.path))
                .collect();
            listed.sort();
            listed
        }
    }

    impl Drop for List {
        fn drop(&mut self) {
            let key = wide(self.0.as_ref()).unwrap();
            // SAFETY: the name has its end.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
        }
    }

    /// `OneDrive` has an entry for each library beside the one for its own folder.
    #[test]
    fn the_libraries_of_another_program_are_found_and_ours_are_not() {
        let list = List::new("libraries");
        assert_eq!(list.read(), []);
        let library = r"C:\Users\ada\Example\Marketing - Documents";
        list.add(
            "OneDrive!S-1-5-21-7!Business1",
            ADA,
            r"C:\Users\ada\OneDrive - Example",
        );
        list.add("OneDrive!S-1-5-21-7!Business1|a1", ADA, library);
        list.add(
            "AsyaDrive!S-1-5-21-7!00ab",
            ADA,
            r"C:\Users\ada\Example\Sales - Documents",
        );
        list.add(
            "OneDrive!S-1-5-21-8!Personal",
            "S-1-5-21-8",
            r"C:\Users\bob\OneDrive",
        );
        let of = |path: &str| ("OneDrive".to_owned(), PathBuf::from(path));
        assert_eq!(
            list.read(),
            [of(library), of(r"C:\Users\ada\OneDrive - Example")]
        );
    }

    #[test]
    fn an_entry_that_names_no_folder_forbids_nothing() {
        let list = List::new("odd");
        for (number, folder) in ["", "relative", r"C:\", r"\\?\C:\"].iter().enumerate() {
            list.add(&format!("Other!{number}"), ADA, folder);
        }
        assert_eq!(list.read(), []);
        list.add("!", ADA, r"D:\Cloud");
        assert_eq!(
            list.read(),
            [("another program".to_owned(), PathBuf::from(r"D:\Cloud"))]
        );
    }

    /// Whatever is on this computer: the real list can be read, and only what is there is told.
    #[test]
    fn windows_own_list_is_read() {
        for other in clouds().unwrap() {
            assert!(other.path.is_dir());
        }
    }
}
