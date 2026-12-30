//! The storage folder: where the files of a sync folder with files on demand really are.

use std::{
    ffi::OsStr,
    io,
    os::{fd::OwnedFd, unix::ffi::OsStrExt as _},
    path::Path,
};

use rustix::{
    fs::{Mode, OFlags, XattrFlags},
    io::Errno,
};

use crate::sys::{Stat, TO_KNOW, itself};

/// Says that a folder is a storage. It is also how it is found out that files can have attributes there.
const ATTRIBUTE: &str = "user.asya-drive.storage";

/// The permissions of the storage folder: its owner's alone.
const ALONE: u16 = 0o700;

/// `FUSE_SUPER_MAGIC`.
const FUSE: u32 = 0x6573_5546;

/// An open storage folder. It stays this folder when its name goes to another.
#[derive(Debug)]
pub struct Storage {
    pub(crate) root: OwnedFd,
    pub(crate) stat: Stat,
}

/// Why a folder cannot be the storage.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StorageProblem {
    /// It is not there, or not a folder (a link is none), or may not be opened.
    #[error("the storage folder can't be opened")]
    Open(#[source] io::Error),
    /// It belongs to another user.
    #[error("the storage folder belongs to another user")]
    NotOurs,
    /// Others may look into it.
    #[error("others may look into the storage folder")]
    Shared,
    /// It is itself shown by a program: a mount of ours, another cloud drive.
    #[error("the storage folder is not on a disk")]
    NotADisk,
    /// Its file system has no extended attributes for users, so nothing can be marked.
    #[error("files can't be marked on the disk of the storage folder")]
    NoAttributes(#[source] io::Error),
}

impl Storage {
    /// Takes everybody else's rights to the storage folder at `path`: it is 0700 afterwards. Call it before
    /// [`open`](Self::open), which refuses a folder that others may look into, and would do so at every start. A
    /// `chmod` of the sync folder does not reach the storage folder, but a program that is in there itself can do one.
    ///
    /// Everything is done to the folder that was looked at, whoever moves it meanwhile.
    ///
    /// # Errors
    ///
    /// [`StorageProblem::Open`], also when the rights can't be changed; [`StorageProblem::NotOurs`];
    /// [`StorageProblem::NotADisk`]. Nothing was changed then.
    pub fn close_to_others(path: &Path) -> Result<(), StorageProblem> {
        let (folder, stat) = ours(path)?;
        if stat.mode != ALONE {
            tracing::info!("the storage folder is closed to others again");
            let alone = Mode::from_raw_mode(ALONE.into());
            rustix::fs::chmod(itself(&folder), alone)
                .map_err(|problem| StorageProblem::Open(problem.into()))?;
        }
        Ok(())
    }

    /// Opens the folder at `path`, which has to be the user's alone (0700).
    ///
    /// # Errors
    ///
    /// [`StorageProblem`] when files on demand cannot be kept there.
    pub fn open(path: &Path) -> Result<Self, StorageProblem> {
        let (root, stat) = ours(path)?;
        if stat.mode & 0o077 != 0 {
            return Err(StorageProblem::Shared);
        }
        rustix::fs::setxattr(itself(&root), ATTRIBUTE, b"1", XattrFlags::empty())
            .map_err(|problem| StorageProblem::NoAttributes(problem.into()))?;
        Ok(Self { root, stat })
    }
}

/// Opens a folder of this user's that is on a disk.
fn ours(path: &Path) -> Result<(OwnedFd, Stat), StorageProblem> {
    let open = |problem: Errno| StorageProblem::Open(problem.into());
    let how = TO_KNOW | OFlags::DIRECTORY;
    let folder = rustix::fs::open(path, how, Mode::empty()).map_err(open)?;
    let stat = Stat::of(&folder).map_err(open)?;
    if stat.user != rustix::process::geteuid().as_raw() {
        return Err(StorageProblem::NotOurs);
    }
    let system = rustix::fs::fstatfs(&folder).map_err(open)?;
    if u32::try_from(system.f_type).is_ok_and(|kind| kind == FUSE) {
        return Err(StorageProblem::NotADisk);
    }
    Ok((folder, stat))
}

/// The names of the root's marker, and of one that is being written.
const MARKERS: [&str; 3] = [
    ".asya-drive-root",
    ".asya-drive-root-new",
    ".asya-drive-root-try",
];

/// Whether `name` in the storage folder itself is the root's marker, spelled in another way. A folder can be one that
/// makes no difference between upper and lower case (`chattr +F`), and by its rules more names are the same than by
/// ours. So what lies there under the name is compared, not the name. In other folders such a name is the user's.
pub(crate) fn is_marker_in_disguise(root: &OwnedFd, name: &OsStr) -> bool {
    let bytes = name.as_bytes();
    let similar = |marker: &&str| bytes.eq_ignore_ascii_case(marker.as_bytes());
    if bytes.is_ascii() && !MARKERS.iter().any(similar) {
        return false;
    }
    let Ok(found) = Stat::at(root, name) else {
        return false;
    };
    let is = |marker: &&str| {
        Stat::at(root, *marker).is_ok_and(|stat| stat.identity() == found.identity())
    };
    MARKERS.iter().any(is)
}

/// Whether a name is one of Asya Drive's own in a sync root: the root's marker and files that are being written. They are
/// not shown, and nobody can make them through the mount. `crates/local` (`src/name.rs`) gives these names.
pub(crate) fn is_ours(name: &[u8]) -> bool {
    MARKERS.iter().any(|marker| name == marker.as_bytes()) || name.starts_with(b".asya-drive-tmp-")
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::os::unix::fs::{PermissionsExt, symlink};

    use super::*;

    #[test]
    fn the_storage_is_a_folder_of_the_users_alone() {
        let folder = tempfile::tempdir().unwrap();
        let give = |mode| std::fs::set_permissions(folder.path(), PermissionsExt::from_mode(mode));
        give(0o700).unwrap();
        assert!(Storage::open(folder.path()).unwrap().stat.is_folder());
        let link = folder.path().join("link");
        symlink(folder.path(), &link).unwrap();
        let file = folder.path().join("file");
        std::fs::write(&file, "").unwrap();
        for wrong in [link, file, folder.path().join("none")] {
            assert!(
                matches!(Storage::open(&wrong), Err(StorageProblem::Open(_))),
                "{wrong:?}"
            );
        }
        give(0o750).unwrap();
        assert!(matches!(
            Storage::open(folder.path()),
            Err(StorageProblem::Shared)
        ));
    }

    #[test]
    fn a_storage_that_was_opened_to_others_can_be_shown_again() {
        let folder = tempfile::tempdir().unwrap();
        let storage = folder.path().join("storage");
        std::fs::create_dir(&storage).unwrap();
        let mode = || Stat::at(rustix::fs::CWD, &storage).unwrap().mode;
        for wrong in [0o755, 0o777, 0o000] {
            std::fs::set_permissions(&storage, PermissionsExt::from_mode(wrong)).unwrap();
            Storage::close_to_others(&storage).unwrap();
            assert_eq!(mode(), 0o700);
            Storage::open(&storage).unwrap();
        }
        Storage::close_to_others(&storage).unwrap();
        // Nothing behind a link, nothing of others, and nothing that is not there.
        std::fs::set_permissions(&storage, PermissionsExt::from_mode(0o755)).unwrap();
        let link = folder.path().join("link");
        symlink(&storage, &link).unwrap();
        assert!(matches!(
            Storage::close_to_others(&link),
            Err(StorageProblem::Open(_))
        ));
        assert_eq!(mode(), 0o755);
        if !rustix::process::geteuid().is_root() {
            assert!(matches!(
                Storage::close_to_others(Path::new("/")),
                Err(StorageProblem::NotOurs)
            ));
        }
        assert!(Storage::close_to_others(&folder.path().join("none")).is_err());
    }

    /// A second name for the marker stands for a folder that makes no difference between upper and lower case: both lead
    /// to the same file.
    #[test]
    fn the_marker_is_known_however_it_is_spelled() {
        let folder = tempfile::tempdir().unwrap();
        let root = rustix::fs::open(folder.path(), TO_KNOW, Mode::empty()).unwrap();
        let is = |name: &str| is_marker_in_disguise(&root, OsStr::new(name));
        let marker = folder.path().join(".asya-drive-root");
        std::fs::write(&marker, "").unwrap();
        // The user's own file in an ordinary folder.
        std::fs::write(folder.path().join(".Asya-Drive-Root"), "").unwrap();
        assert!(!is(".Asya-Drive-Root"));
        assert!(!is(".ASYA-DRIVE-ROOT"), "there is none");
        // The second has the long s, which is an s where case makes no difference.
        for name in [".ASYA-DRIVE-ROOT", ".a\u{17f}ya-drive-root"] {
            std::fs::hard_link(&marker, folder.path().join(name)).unwrap();
            assert!(is(name), "{name}");
        }
        std::fs::write(folder.path().join("Gr\u{fc}n"), "").unwrap();
        assert!(!is("Gr\u{fc}n") && !is("letter"));
    }

    #[test]
    fn only_our_own_names_are_ours() {
        assert!(is_ours(b".asya-drive-root"));
        assert!(is_ours(b".asya-drive-tmp-0123"));
        assert!(!is_ours(b".asya-drive-notes"));
        assert!(!is_ours(b"asya-drive-root"));
    }
}
