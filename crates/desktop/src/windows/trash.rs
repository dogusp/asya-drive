//! The Recycle Bin.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{ffi::OsString, io, os::windows::ffi::OsStringExt as _, path::Path};

use asya_drive_portable::windows::{plain, wide};
use windows_sys::Win32::{
    Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW},
    System::WindowsProgramming::DRIVE_FIXED,
};

use crate::trash::{TrashOf, nearest};

/// Where the things of `folder` go; for one that is not there yet, those of the folder it will be made in.
/// Every disk that is built in has a Recycle Bin, and no other has one. **This blocks.**
///
/// That the user switched the bin off, or that it is too small, is only known when something is put into it.
///
/// # Errors
///
/// What Windows says when a folder on the way cannot be looked at.
pub fn trash_of(folder: &Path, _: &Path) -> io::Result<TrashOf> {
    let path = nearest(folder)?;
    let path = plain(&path).unwrap_or(path);
    let path = wide(path.as_os_str())?;
    // The top is never longer than the path, but for a `\\` at its end.
    let mut top = vec![0_u16; path.len() + 1];
    let room = u32::try_from(top.len()).map_err(io::Error::other)?;
    // SAFETY: `path` ends with a zero, and `top` has as much room as is said.
    if unsafe { GetVolumePathNameW(path.as_ptr(), top.as_mut_ptr(), room) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call above ended it with a zero.
    if unsafe { GetDriveTypeW(top.as_ptr()) } == DRIVE_FIXED {
        return Ok(TrashOf::Home);
    }
    let end = top.iter().position(|&unit| unit == 0);
    let top = OsString::from_wide(&top[..end.unwrap_or(top.len())]);
    Ok(TrashOf::Missing(top.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_that_is_built_in_has_a_bin() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("not/there/yet");
        assert_eq!(trash_of(&folder, dir.path()).unwrap(), TrashOf::Home);
        assert!(!dir.path().join("not").exists());
    }
}
