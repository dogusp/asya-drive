//! Whether what is in a folder can be moved to the user's trash, by the rules of the
//! freedesktop.org trash specification: asked before a folder becomes a sync folder, so the user is
//! told at once what is missing and how to make it.
//!
//! This only looks. It makes no trash and moves nothing: that is the sync engine's own work
//! (`crates/local`), which looks again each time and has the last word.

use std::{
    io,
    path::{Path, PathBuf},
};

use rustix::{
    fs::{Access, AtFlags, CWD, FileType, Mode, StatxFlags},
    io::Errno,
};

/// Where the things of a folder go when they are moved to the trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashOf {
    /// The user's home trash.
    Home,
    /// A trash on the folder's own disk, whose top folder this is.
    Disk(PathBuf),
    /// Nowhere: the folder's disk, whose top folder this is, has no trash of the user's, and the
    /// user may not make one.
    Missing(PathBuf),
    /// Nowhere: the folder is in a Btrfs subvolume that is not mounted by itself, out of which
    /// nothing can be moved by a rename.
    OutOfReach,
}

/// What a folder is, as far as moving things out of it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Volume {
    device: (u32, u32),
    /// 0 where the kernel does not say.
    mount: u64,
}

struct Folder {
    volume: Volume,
    inode: u64,
    mode: Mode,
    owner: u32,
    is_directory: bool,
}

/// `path`, not followed when it is a link and `follow` is not set.
fn look(path: &Path, follow: bool) -> io::Result<Folder> {
    let flags = if follow {
        AtFlags::empty()
    } else {
        AtFlags::SYMLINK_NOFOLLOW
    };
    let stat = rustix::fs::statx(
        CWD,
        path,
        flags,
        StatxFlags::BASIC_STATS | StatxFlags::MNT_ID,
    )?;
    let mode = u32::from(stat.stx_mode);
    Ok(Folder {
        volume: Volume {
            device: (stat.stx_dev_major, stat.stx_dev_minor),
            mount: stat.stx_mnt_id,
        },
        inode: stat.stx_ino,
        mode: Mode::from_raw_mode(mode),
        owner: stat.stx_uid,
        is_directory: FileType::from_raw_mode(mode) == FileType::Directory,
    })
}

/// The nearest folder above `path`, or itself, that is there.
fn nearest(path: &Path) -> io::Result<PathBuf> {
    for folder in path.ancestors() {
        match std::fs::canonicalize(folder) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            found => return found,
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

/// Where the things of `folder` go; for one that is not there yet, those of the folder it will be
/// made in. `data_home` is the user's `$XDG_DATA_HOME`. **This blocks.**
///
/// # Errors
///
/// What the system says when a folder on the way cannot be looked at.
pub fn trash_of(folder: &Path, data_home: &Path) -> io::Result<TrashOf> {
    let user = rustix::process::getuid().as_raw();
    let mut path = nearest(folder)?;
    let start = look(&path, true)?;
    let home = nearest(&data_home.join("Trash"))?;
    if look(&home, true)
        .is_ok_and(|home| home.volume == start.volume && home.is_directory && home.owner == user)
    {
        return Ok(TrashOf::Home);
    }
    // Up to the top folder of the mounted file system.
    let mut here = start.inode;
    while let Some(parent) = path.parent() {
        let above = look(parent, true)?;
        if above.volume.mount == start.volume.mount && above.volume.device != start.volume.device {
            return Ok(TrashOf::OutOfReach);
        }
        // `/` is its own parent, also where a program was given another one.
        if above.volume != start.volume || above.inode == here {
            break;
        }
        here = above.inode;
        path.pop();
    }
    let usable = shared(&path, start.volume, user) || own(&path, start.volume, user);
    Ok(if usable {
        TrashOf::Disk(path)
    } else {
        TrashOf::Missing(path)
    })
}

/// Whether `$top/.Trash/$uid` can be used: `.Trash` is an administrator's (or the user's own) folder
/// with the sticky bit, and no link.
fn shared(top: &Path, volume: Volume, user: u32) -> bool {
    let shared = top.join(".Trash");
    let trusted = look(&shared, false).is_ok_and(|folder| {
        folder.is_directory
            && folder.volume == volume
            && folder.mode.contains(Mode::SVTX)
            && (folder.owner == user || folder.owner == 0)
    });
    trusted && is_ours(&shared.join(user.to_string()), &shared, volume, user)
}

/// Whether `$top/.Trash-$uid` can be used.
fn own(top: &Path, volume: Volume, user: u32) -> bool {
    is_ours(&top.join(format!(".Trash-{user}")), top, volume, user)
}

/// Whether the trash folder `path` is the user's alone, or can be made in `parent`.
fn is_ours(path: &Path, parent: &Path, volume: Volume, user: u32) -> bool {
    match look(path, false) {
        Ok(folder) => {
            let rights = Mode::RWXU | Mode::RWXG | Mode::RWXO;
            folder.is_directory
                && folder.volume == volume
                && folder.owner == user
                && folder.mode & rights == Mode::RWXU
        }
        Err(error) if error.raw_os_error() == Some(Errno::NOENT.raw_os_error()) => {
            rustix::fs::access(parent, Access::WRITE_OK | Access::EXEC_OK).is_ok()
        }
        Err(_) => false,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt as _, symlink},
    };

    use super::*;

    fn user() -> u32 {
        rustix::process::getuid().as_raw()
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[test]
    fn a_folder_beside_the_home_trash_uses_it_and_nothing_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("home/.local/share");
        fs::create_dir(dir.path().join("home")).unwrap();
        let folder = dir.path().join("home/OneDrive/not/there/yet");
        assert_eq!(trash_of(&folder, &data).unwrap(), TrashOf::Home);
        assert_eq!(fs::read_dir(dir.path().join("home")).unwrap().count(), 0);
        fs::create_dir_all(data.join("Trash")).unwrap();
        assert_eq!(trash_of(&folder, &data).unwrap(), TrashOf::Home);
    }

    /// `/proc` is another file system than any home folder, and only root seems able to make a trash
    /// there.
    #[test]
    fn a_disk_without_a_trash_is_told_with_its_top_folder() {
        let dir = tempfile::tempdir().unwrap();
        let expected = if user() == 0 {
            TrashOf::Disk("/proc".into())
        } else {
            TrashOf::Missing("/proc".into())
        };
        let found = trash_of(Path::new("/proc/self/fd"), dir.path()).unwrap();
        assert_eq!(found, expected);
    }

    #[test]
    fn a_trash_of_the_disk_is_the_users_alone() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let volume = look(top, true).unwrap().volume;
        let trash = top.join(format!(".Trash-{}", user()));
        // It can be made.
        assert!(own(top, volume, user()));
        assert!(!trash.exists());
        fs::create_dir(&trash).unwrap();
        for (mode, usable) in [
            (0o700, true),
            (0o755, false),
            (0o770, false),
            (0o1700, true),
        ] {
            set_mode(&trash, mode);
            assert_eq!(own(top, volume, user()), usable, "{mode:o}");
        }
        fs::remove_dir(&trash).unwrap();
        // A link is not followed, wherever it leads.
        let elsewhere = top.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        set_mode(&elsewhere, 0o700);
        symlink(&elsewhere, &trash).unwrap();
        assert!(!own(top, volume, user()));
    }

    #[test]
    fn a_trash_shared_by_all_needs_the_sticky_bit() {
        let dir = tempfile::tempdir().unwrap();
        let top = dir.path();
        let volume = look(top, true).unwrap().volume;
        assert!(!shared(top, volume, user()));
        let trash = top.join(".Trash");
        fs::create_dir(&trash).unwrap();
        set_mode(&trash, 0o777);
        assert!(!shared(top, volume, user()));
        set_mode(&trash, 0o1777);
        assert!(shared(top, volume, user()));
        assert!(!trash.join(user().to_string()).exists());
        fs::rename(&trash, top.join("real")).unwrap();
        symlink(top.join("real"), &trash).unwrap();
        assert!(!shared(top, volume, user()));
    }
}
