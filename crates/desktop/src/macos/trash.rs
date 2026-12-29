//! The Trash: the user's own on the disk of the home folder, and one for each user on every other disk.

use std::{
    ffi::OsStr,
    io,
    os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    path::{Path, PathBuf},
};

use crate::trash::{TrashOf, nearest};

/// `sys/mount.h`: a file system that cannot be written to, and one that is on this machine.
const MNT_RDONLY: u32 = 0x0000_0001;
const MNT_LOCAL: u32 = 0x0000_1000;

/// Where the things of `folder` go; for one that is not there yet, those of the folder it will be made in.
/// `home` is the user's home folder, or one on its disk. **This blocks.**
///
/// # Errors
///
/// What the system says when a folder on the way cannot be looked at.
pub fn trash_of(folder: &Path, home: &Path) -> io::Result<TrashOf> {
    let path = nearest(folder)?;
    if std::fs::metadata(&path)?.dev() == std::fs::metadata(nearest(home)?)?.dev() {
        return Ok(TrashOf::Home);
    }
    let disk = rustix::fs::statfs(&path)?;
    let top: Vec<u8> = disk
        .f_mntonname
        .iter()
        .map(|unit| unit.cast_unsigned())
        .take_while(|&byte| byte != 0)
        .collect();
    let top = PathBuf::from(OsStr::from_bytes(&top));
    // A server's disk has none that every program finds.
    Ok(if disk.f_flags & (MNT_LOCAL | MNT_RDONLY) == MNT_LOCAL {
        TrashOf::Disk(top)
    } else {
        TrashOf::Missing(top)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_disk_of_the_home_folder_uses_its_trash() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("not/there/yet");
        assert_eq!(trash_of(&folder, dir.path()).unwrap(), TrashOf::Home);
        assert!(!dir.path().join("not").exists());
    }

    /// `/dev` is a file system of its own on every Mac, on this machine.
    #[test]
    fn another_disk_is_told_with_its_top_folder() {
        let dir = tempfile::tempdir().unwrap();
        let found = trash_of(Path::new("/dev/fd"), dir.path()).unwrap();
        assert_eq!(found, TrashOf::Disk("/dev".into()));
    }
}
