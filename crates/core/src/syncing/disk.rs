//! The disk of a sync folder, as the interface shows it: how much is free, whether it is connected,
//! what makes a trash on it; and opening something in the folder for the file manager.
//!
//! Everything here blocks, for a moment on a disk that answers: it runs in `spawn_blocking`.

use std::{fs::File, path::Path};

use asya_drive_desktop::{TrashOf, trash_of};
use asya_drive_ipc::types::{ShowResult, Space, is_relative_path};
use asya_drive_local::{DiskSpace, Error, Name, RelPath, open_folder_to_show, open_item_to_show};

/// Less than this is little space on any disk: 2 GB, counted by 1024 as OneDrive does.
const LITTLE: u64 = 2 * 1024 * 1024 * 1024;

/// What is free for the user on a disk, and its size, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Room {
    pub(crate) free: u64,
    pub(crate) size: u64,
}

impl Room {
    /// The disk of `folder`, or of the folder it will be made in; `None` when it cannot be asked.
    pub(crate) fn of(folder: &Path) -> Option<Self> {
        let DiskSpace { free, size } = DiskSpace::at(folder)?;
        Some(Self { free, size })
    }

    /// Whether less than a tenth of the disk or 2 GB is free.
    pub(crate) fn is_low(self) -> bool {
        self.free < LITTLE || self.free < self.size / 10
    }

    /// Whether `needed` bytes fit.
    pub(crate) fn fits(self, needed: u64) -> Space {
        match self.free.checked_sub(needed) {
            None => Space::TooSmall,
            // A disk that has little space already gets no fuller by nothing.
            Some(_) if needed == 0 => Space::Fits,
            Some(free) if (Self { free, ..self }).is_low() => Space::Tight,
            Some(_) => Space::Fits,
        }
    }
}

/// The command that makes a trash for the user on the disk whose top folder is `top`; `None` when the
/// path cannot be given safely in one.
#[cfg(target_os = "linux")]
fn trash_command(top: &Path) -> Option<String> {
    let top = top.to_str()?.trim_end_matches('/');
    let unsafe_in_command = |letter: char| {
        matches!(letter, '\'' | '\\' | ':') || letter.is_control() || !is_plain(letter)
    };
    if top.is_empty() || top.contains(unsafe_in_command) {
        return None;
    }
    let user = rustix::process::getuid().as_raw();
    let group = rustix::process::getgid().as_raw();
    Some(format!(
        "sudo install -d -m 700 -o {user} -g {group} '{top}/.Trash-{user}'"
    ))
}

/// No command makes one on the other systems.
#[cfg(not(target_os = "linux"))]
fn trash_command(_top: &Path) -> Option<String> {
    None
}

/// Not one of the characters that change how the text around them is shown.
#[cfg(target_os = "linux")]
fn is_plain(letter: char) -> bool {
    !matches!(letter,
        '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

/// Why the trash takes nothing of a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NoTrash {
    /// Its disk has none, with the command that makes one.
    Missing(Option<String>),
    /// It is out of reach of any.
    OutOfReach,
}

/// Whether the things of `folder` can go to the user's trash, which is found from `data_home`
/// ([`crate::Machine`]); one that cannot be looked at says nothing.
pub(crate) fn trash(folder: &Path, data_home: &Path) -> Option<NoTrash> {
    match trash_of(folder, data_home) {
        Ok(TrashOf::Missing(top)) => Some(NoTrash::Missing(trash_command(&top))),
        Ok(TrashOf::OutOfReach) => Some(NoTrash::OutOfReach),
        Ok(TrashOf::Home | TrashOf::Disk(_)) | Err(_) => None,
    }
}

/// What the user is told when something cannot be opened.
fn not_opened(error: &Error) -> ShowResult {
    match error {
        Error::NotFound => ShowResult::Gone,
        Error::NotAFolder => ShowResult::NotAFolder,
        Error::Denied { .. } => ShowResult::Unreadable,
        _ => ShowResult::Failed,
    }
}

/// The sync folder `root`, open.
pub(crate) fn open_folder(root: &Path) -> Result<File, ShowResult> {
    open_folder_to_show(root).map_err(|error| not_opened(&error))
}

/// What is at `path` in the sync folder `root`, and the folder it is in, both open. No link is
/// followed on the way, and a link at its end is what is opened, so nothing outside the sync folder
/// can be reached.
pub(crate) fn open_inside(root: &Path, path: &str) -> Result<(File, File), ShowResult> {
    let below = is_relative_path(path).then(|| {
        path.split('/').try_fold(RelPath::root(), |folder, name| {
            Some(folder.join(&Name::from_disk(name).ok()?))
        })
    });
    // What no path can be is nowhere.
    let below = below.flatten().ok_or(ShowResult::Gone)?;
    // Says first what is wrong with the sync folder itself.
    open_folder(root)?;
    open_item_to_show(root, &below).map_err(|error| match error {
        // A part of the way is a link or a file now: what was meant is not there.
        Error::NotAFolder => ShowResult::Gone,
        error => not_opened(&error),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::fs;

    use super::*;
    use crate::testing::link;

    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn space_is_low_below_a_tenth_or_two_gigabytes() {
        let room = |free, size| Room { free, size };
        assert!(!room(100 * GB, 1000 * GB).is_low());
        assert!(room(99 * GB, 1000 * GB).is_low());
        assert!(room(2 * GB - 1, 10 * GB).is_low());
        assert!(!room(2 * GB, 10 * GB).is_low());
        let disk = room(150 * GB, 1000 * GB);
        assert_eq!(disk.fits(50 * GB), Space::Fits);
        assert_eq!(disk.fits(51 * GB), Space::Tight);
        assert_eq!(disk.fits(150 * GB), Space::Tight);
        assert_eq!(disk.fits(150 * GB + 1), Space::TooSmall);
        assert_eq!(room(GB, 1000 * GB).fits(0), Space::Fits);
        let dir = tempfile::tempdir().unwrap();
        let here = Room::of(dir.path()).unwrap();
        assert!(here.free <= here.size && here.size > 0);
        assert_eq!(
            Room::of(&dir.path().join("not/yet")).unwrap().size,
            here.size
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_command_is_only_given_for_a_path_that_is_safe_in_one() {
        let user = rustix::process::getuid().as_raw();
        let command = trash_command(Path::new("/run/media/ada/My disk")).unwrap();
        assert!(
            command.starts_with("sudo install -d -m 700 -o ")
                && command.ends_with(&format!(" '/run/media/ada/My disk/.Trash-{user}'")),
            "{command}"
        );
        for path in ["/", "/a'b", "/a\\b", "/a:b", "/a\nb", "/a\u{202e}b"] {
            assert_eq!(trash_command(Path::new(path)), None, "{path:?}");
        }
    }

    #[test]
    fn nothing_outside_the_folder_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/c.txt"), "x").unwrap();
        fs::write(dir.path().join("secret"), "x").unwrap();
        link(dir.path(), &root.join("out"));
        link(&dir.path().join("secret"), &root.join("link"));
        for good in ["a", "a/b", "a/b/c.txt", "link", "out"] {
            assert!(open_inside(&root, good).is_ok(), "{good}");
        }
        let link = open_inside(&root, "link").unwrap().0;
        let kind = link.metadata().unwrap().file_type();
        assert!(kind.is_symlink());
        for bad in [
            "out/secret",
            "../secret",
            "a/../../secret",
            "/etc/passwd",
            "",
            "a/b/c.txt/d",
            "nothing",
        ] {
            assert_eq!(
                open_inside(&root, bad).err(),
                Some(ShowResult::Gone),
                "{bad}"
            );
        }
        assert!(open_folder(&root).is_ok());
        assert_eq!(
            open_folder(&dir.path().join("secret")).err(),
            Some(ShowResult::NotAFolder)
        );
        assert_eq!(
            open_folder(&dir.path().join("gone")).err(),
            Some(ShowResult::Gone)
        );
    }
}
