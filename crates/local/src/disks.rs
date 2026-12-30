//! The disks of this computer, for what the user is told of a sync folder: how much is free, whether the
//! disk is connected, whether two folders can have a file in common.
//!
//! Everything here blocks, for a moment on a disk that answers.

use std::path::Path;
#[cfg(any(test, feature = "testing"))]
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
};

use crate::{DiskId, sys, write::reserve};

/// What is free for the user on a disk, and its size, in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiskSpace {
    /// What the user can still fill.
    pub free: u64,
    /// The whole.
    pub size: u64,
}

impl DiskSpace {
    /// The disk of `folder`, or of the folder it will be made in; `None` when it cannot be asked.
    #[must_use]
    pub fn at(folder: &Path) -> Option<Self> {
        let folder = folder.ancestors().find(|folder| folder.exists())?;
        let room = sys::room_at(folder).ok()?;
        Some(Self {
            free: room.free,
            size: room.all,
        })
    }

    /// How many bytes a download may take of it: something of every disk is left to other programs.
    #[must_use]
    pub fn usable(self) -> u64 {
        self.free.saturating_sub(reserve(self.size))
    }
}

/// Which disks are there.
#[derive(Debug, Clone, Default)]
pub struct Disks {
    system: sys::Disks,
    #[cfg(any(test, feature = "testing"))]
    pretended: Option<Arc<Mutex<Pretended>>>,
}

/// What a test has the system say.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Clone, Default)]
pub struct Pretended {
    /// The disks that are connected; `None` when the system does not say.
    pub connected: Option<Vec<DiskId>>,
    /// The top folder of every disk, each free of links; `None` when the system does not say.
    pub tops: Option<Vec<PathBuf>>,
}

impl Disks {
    /// What a test says of the disks, and can change at any time.
    #[cfg(any(test, feature = "testing"))]
    #[must_use]
    pub fn pretended(says: &Arc<Mutex<Pretended>>) -> Self {
        Self {
            pretended: Some(Arc::clone(says)),
            ..Self::default()
        }
    }

    /// Changes what the test says, of these and of every copy of them; nothing where the system itself is asked.
    #[cfg(any(test, feature = "testing"))]
    pub fn pretend(&self, change: impl FnOnce(&mut Pretended)) {
        if let Some(says) = &self.pretended {
            change(&mut says.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }

    #[cfg(any(test, feature = "testing"))]
    fn says(&self) -> Option<Pretended> {
        let says = self.pretended.as_ref()?;
        Some(says.lock().unwrap_or_else(PoisonError::into_inner).clone())
    }

    /// Whether the disk is connected and mounted; `None` when the system does not say.
    #[must_use]
    pub fn is_connected(&self, disk: DiskId) -> Option<bool> {
        #[cfg(any(test, feature = "testing"))]
        if let Some(says) = self.says() {
            return says.connected.map(|disks| disks.contains(&disk));
        }
        self.system.is_mounted(disk.to_bytes())
    }

    /// Whether `folder`, or the folder it will be made in, certainly has no file in common with the sync
    /// folder `silent`, whose disk does not answer and which is not touched. Asya Drive never reaches from a
    /// sync folder into another file system, so two on different ones have none, as long as neither is a view
    /// of the other.
    ///
    /// So they are apart on two disks of this computer; on Linux, which says where a share comes from, also
    /// on one of those and a share of another computer. Everything else may overlap: two device numbers do
    /// not say that the files are others. A share can be mounted twice (over NFS and over SMB, or as two
    /// folders of it, one in the other), and a pool such as mergerfs, or a share of this computer's own,
    /// shows the files of a disk below it.
    #[must_use]
    pub fn is_apart(&self, folder: &Path, silent: &Path) -> bool {
        #[cfg(any(test, feature = "testing"))]
        if let Some(says) = self.says() {
            let real = folder
                .ancestors()
                .find_map(|folder| std::fs::canonicalize(folder).ok());
            let tops = says.tops.unwrap_or_default();
            let top = |path: &Path| {
                let path = bare(path);
                let above = tops.iter().filter(|top| path.starts_with(bare(top)));
                above.max_by_key(|top| top.components().count())
            };
            return real
                .is_some_and(|real| top(&real).zip(top(silent)).is_some_and(|(a, b)| a != b));
        }
        self.system.is_apart(folder, silent)
    }
}

/// `path` in the form in which two can be compared: Windows writes one in a long form too.
#[cfg(any(test, feature = "testing"))]
fn bare(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(plain) = asya_drive_portable::windows::plain(path) {
        return plain;
    }
    path.to_owned()
}

/// The number of the file system of what is at `path`, where that is a folder and no link. It says only
/// whether two folders are on one, and only until the computer starts again.
#[must_use]
pub fn file_system_at(path: &Path) -> Option<u64> {
    sys::device_at(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_says_how_much_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let here = DiskSpace::at(dir.path()).unwrap();
        assert!(here.free <= here.size && here.size > 0);
        let new = DiskSpace::at(&dir.path().join("not/yet")).unwrap();
        assert_eq!(new.size, here.size);
    }

    #[test]
    fn a_hundredth_of_a_disk_is_left_to_others() {
        let usable = |free, size| DiskSpace { free, size }.usable();
        assert_eq!(usable(500, 1000), 490);
        assert_eq!(usable(9, 1000), 0);
        // At most this much of a large one.
        assert_eq!(usable(5 << 30, 1 << 50), 4 << 30);
    }

    #[test]
    fn only_a_folder_has_a_file_system() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("b"), "").unwrap();
        let here = file_system_at(dir.path());
        assert!(here.is_some());
        assert_eq!(file_system_at(&dir.path().join("a")), here);
        for name in ["b", "none"] {
            assert_eq!(file_system_at(&dir.path().join(name)), None, "{name}");
        }
    }

    #[test]
    fn a_test_can_say_which_disks_there_are() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let says = Arc::default();
        let disks = Disks::pretended(&says);
        let one = DiskId::from_bytes([1; 16]);
        let there = home.join("disk/OneDrive");
        assert_eq!(disks.is_connected(one), None);
        assert!(!disks.is_apart(&home, &there));
        *says.lock().unwrap() = Pretended {
            connected: Some(vec![one]),
            tops: Some(vec![home.clone(), home.join("disk")]),
        };
        assert_eq!(disks.is_connected(one), Some(true));
        assert_eq!(disks.is_connected(DiskId::from_bytes([2; 16])), Some(false));
        assert!(disks.is_apart(&home.join("new"), &there));
        assert!(!disks.is_apart(&home, &home.join("other")));
    }
}
