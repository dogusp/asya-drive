//! What the account file keeps of an account's sync folder: where it is, what it is known by, and
//! how far the user's consent goes. The state database can be lost; this cannot be lost with it, so
//! nothing ever syncs in a folder the user did not confirm for what the record says.
//!
//! The record is written before the state database is touched ([`FolderState::Binding`]), so a crash
//! at any point of a setup is finished at the next start and never begun again from the wrong end.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use asya_drive_ipc::types::{EXCLUDED_MAX, FOLDER_PATH_MAX};
use asya_drive_local::{DiskId, Identity, RootId, RootRecord, Timestamp};
use asya_drive_state as state;
use serde::{Deserialize, Serialize};

/// The most groups of files that do not sync whose last look is kept: there are far fewer.
const MAX_SEEN: usize = 64;

/// How far the binding of a folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FolderState {
    /// The user confirmed it and its marker is written; the state database may not know it yet.
    /// Nothing syncs until it does.
    Binding,
    /// The state database knows it: it syncs.
    Bound,
    /// The state database was lost: nothing syncs before the user confirms the folder again.
    Again,
}

/// One account's sync folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FolderRecord {
    /// Its full path, links followed.
    pub(crate) path: String,
    /// The folder's identity when it was bound (`asya_drive_local::Identity`).
    pub(crate) fs_id: u64,
    pub(crate) inode: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) birth: Option<Birth>,
    /// The number in its marker, 32 hexadecimal digits.
    pub(crate) marker: String,
    /// Its file system's UUID, 32 hexadecimal digits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) disk: Option<String>,
    /// The marker's round when it was bound; the state database has the current one.
    pub(crate) round: u64,
    /// How far it is.
    pub(crate) state: FolderState,
    /// The user agreed that what they change in it reaches the drive. Without that word, also in a file
    /// that does not say, Asya Drive only downloads.
    #[serde(default)]
    pub(crate) two_way: bool,
    /// While [`FolderState::Binding`]: the user was told that the folder is merged with the drive, so
    /// nothing the state database knows of an earlier time is used for it, or what is missing in the
    /// folder would count as deleted. Only the very folder found at another place goes on without.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) merge: bool,
    /// The folders of the drive the user left out, for the state database to take while
    /// [`FolderState::Binding`]; `None`: those it has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) excluded: Option<Vec<String>>,
    /// When both sides were last found in step, seconds since 1970.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) last_sync: Option<i64>,
    /// When this very folder was last in step with the choice of folders of now, seconds since 1970; `None`
    /// while it never was. `last_sync` is also of a folder before it. Written a little later than it is so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) in_step: Option<i64>,
    /// For each group of files that do not sync, when the user last looked at it, seconds since
    /// 1970.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) seen: BTreeMap<String, i64>,
    /// Since when the drive's tree holds something back, seconds since 1970; `None` while it holds
    /// nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) held_since: Option<i64>,
}

/// When an inode was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Birth {
    pub(crate) sec: i64,
    pub(crate) nsec: u32,
}

impl FolderRecord {
    /// The folder at `path`, just bound as `record`, to be merged; `None` when the path is not text the interface
    /// can carry.
    pub(crate) fn binding(
        path: &Path,
        record: &RootRecord,
        excluded: Option<Vec<String>>,
    ) -> Option<Self> {
        let path = path.to_str()?.to_owned();
        let record = Self {
            path,
            fs_id: record.identity.fs_id,
            inode: record.identity.inode,
            birth: record.identity.birth.map(|birth| Birth {
                sec: birth.sec(),
                nsec: birth.nsec(),
            }),
            marker: hex(&record.id.to_bytes()),
            disk: record.disk.map(|disk| hex(&disk.to_bytes())),
            round: record.round,
            state: FolderState::Binding,
            two_way: false,
            merge: true,
            excluded,
            last_sync: None,
            in_step: None,
            seen: BTreeMap::new(),
            held_since: None,
        };
        record.is_valid().then_some(record)
    }

    /// Its path.
    pub(crate) fn folder(&self) -> &Path {
        Path::new(&self.path)
    }

    /// What it was known by when it was bound; `None` only for a record that breaks the rules, which
    /// is never kept.
    pub(crate) fn root(&self) -> Option<RootRecord> {
        Some(RootRecord {
            identity: Identity {
                fs_id: self.fs_id,
                inode: self.inode,
                birth: match self.birth {
                    None => None,
                    Some(birth) => Some(Timestamp::new(birth.sec, birth.nsec)?),
                },
            },
            id: RootId::from_bytes(bytes(&self.marker)?),
            disk: match &self.disk {
                None => None,
                Some(disk) => Some(DiskId::from_bytes(bytes(disk)?)),
            },
            round: self.round,
        })
    }

    /// Whether the state database's `root` is this folder.
    pub(crate) fn is(&self, root: &state::SyncRoot) -> bool {
        root.local_path == self.folder()
            && Some(root.mark.id) == bytes(&self.marker)
            && root.identity.inode == self.inode
            && root.identity.fs_id == self.fs_id
    }

    /// Whether the daemon could have written it.
    pub(crate) fn is_valid(&self) -> bool {
        let path = PathBuf::from(&self.path);
        path.is_absolute()
            && self.path.len() <= FOLDER_PATH_MAX
            && !self.path.contains('\0')
            // Only plain parts, as following the links leaves them.
            && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
            && !path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            && self.root().is_some()
    }

    /// Drops the parts the daemon never writes; returns whether there were any.
    pub(crate) fn tidy(&mut self) -> bool {
        let mut changed = false;
        if self.state == FolderState::Bound {
            changed = self.excluded.take().is_some() || self.merge;
            self.merge = false;
        }
        if let Some(excluded) = &mut self.excluded {
            let count = excluded.len();
            excluded.retain(|id| state::ItemId::new(id).is_ok());
            excluded.truncate(EXCLUDED_MAX);
            changed |= excluded.len() != count;
        }
        while self.seen.len() > MAX_SEEN {
            self.seen.pop_last();
            changed = true;
        }
        changed
    }
}

/// A root as `asya-drive-local` knows it, from what the state database keeps; `None` for a time no
/// clock shows.
pub(crate) fn local_record(root: &state::SyncRoot) -> Option<RootRecord> {
    Some(RootRecord {
        identity: Identity {
            fs_id: root.identity.fs_id,
            inode: root.identity.inode,
            birth: match root.identity.birth {
                None => None,
                Some(birth) => Some(Timestamp::new(birth.sec, birth.nsec)?),
            },
        },
        id: RootId::from_bytes(root.mark.id),
        disk: root.mark.disk.map(DiskId::from_bytes),
        round: root.mark.round,
    })
}

fn hex(bytes: &[u8; 16]) -> String {
    format!("{:032x}", u128::from_be_bytes(*bytes))
}

fn bytes(hex: &str) -> Option<[u8; 16]> {
    asya_drive_ipc::types::is_id(hex)
        .then(|| u128::from_str_radix(hex, 16).ok())
        .flatten()
        .map(u128::to_be_bytes)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
pub(crate) mod tests {
    use super::*;
    use crate::testing::place;
    use proptest::prelude::*;

    /// A bound folder at `path`, which is written as on Unix.
    pub(crate) fn folder(path: &str) -> FolderRecord {
        let mut record = FolderRecord::binding(Path::new(&place(path)), &root(7), None).unwrap();
        record.state = FolderState::Bound;
        record.merge = false;
        record
    }

    fn root(n: u8) -> RootRecord {
        RootRecord {
            identity: Identity {
                fs_id: u64::MAX,
                inode: 12,
                birth: Timestamp::new(-5, 999_999_999),
            },
            id: RootId::from_bytes([n; 16]),
            disk: Some(DiskId::from_bytes([
                0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
            ])),
            round: 4,
        }
    }

    #[test]
    fn a_record_says_what_was_bound() {
        let record = folder("/home/ada/OneDrive");
        assert_eq!(record.root(), Some(root(7)));
        let text = serde_json::to_string(&record).unwrap();
        assert_eq!(serde_json::from_str::<FolderRecord>(&text).unwrap(), record);
        let mut plain = root(8);
        plain.identity.birth = None;
        plain.disk = None;
        let record = FolderRecord::binding(Path::new(&place("/srv/x")), &plain, None).unwrap();
        assert_eq!(record.root(), Some(plain));
    }

    #[test]
    fn a_file_that_does_not_say_so_never_uploads() {
        let mut record = folder("/a");
        record.two_way = true;
        let mut json = serde_json::to_value(&record).unwrap();
        let read = |json: &serde_json::Value| -> FolderRecord {
            serde_json::from_value(json.clone()).unwrap()
        };
        assert!(read(&json).two_way);
        json.as_object_mut().unwrap().remove("two_way").unwrap();
        assert!(!read(&json).two_way);
    }

    #[test]
    fn what_the_daemon_never_writes_is_refused() {
        for path in ["", "x", "/a/../b", "/a//b", "/a/", "/a/./b", "/a\0b"] {
            assert_eq!(
                FolderRecord::binding(Path::new(&place(path)), &root(1), None),
                None,
                "{path:?}"
            );
        }
        #[cfg(unix)]
        {
            let odd = asya_drive_portable::os_name(b"/home/\xff");
            assert_eq!(FolderRecord::binding(Path::new(&odd), &root(1), None), None);
        }
        for break_it in [
            (|record| record.marker = "x".to_owned()) as fn(&mut FolderRecord),
            |record| record.disk = Some("0".repeat(31)),
            |record| {
                record.birth = Some(Birth {
                    sec: 0,
                    nsec: 1_000_000_000,
                });
            },
        ] {
            let mut record = folder("/a");
            break_it(&mut record);
            assert!(!record.is_valid(), "{record:?}");
        }
    }

    #[test]
    fn a_choice_is_kept_only_while_it_waits() {
        let mut record = folder("/a");
        record.excluded = Some(vec!["A".to_owned()]);
        assert!(record.tidy());
        assert_eq!(record.excluded, None);
        record.merge = true;
        assert!(record.tidy());
        assert!(!record.merge);
        record.state = FolderState::Binding;
        record.merge = true;
        record.excluded = Some(vec!["A".to_owned(), String::new()]);
        assert!(record.tidy());
        assert_eq!(record.excluded, Some(vec!["A".to_owned()]));
        assert!(record.merge);
        assert!(!record.tidy());
    }

    proptest! {
        #[test]
        fn every_number_survives(id: [u8; 16], disk: Option<[u8; 16]>, inode: u64, round: u64) {
            let root = RootRecord {
                identity: Identity { fs_id: 1, inode, birth: None },
                id: RootId::from_bytes(id),
                disk: disk.map(DiskId::from_bytes),
                round,
            };
            let record = FolderRecord::binding(Path::new(&place("/a")), &root, None).unwrap();
            prop_assert_eq!(record.root(), Some(root));
        }
    }
}
