//! What the account file keeps of an account's sync folder: where it is, what it is known by, and
//! how far the user's consent goes. The state database can be lost; this cannot be lost with it, so
//! nothing ever syncs in a folder the user did not confirm for what the record says.
//!
//! The record is written before the state database is touched ([`FolderState::Binding`]), so a crash
//! at any point of a setup is finished at the next start and never begun again from the wrong end.
//!
//! With files on demand on Linux the files are not at the path the user knows, but in a storage folder beside
//! it ([`Storage`]); on macOS that is among Asya Drive's own data. What the user wants (`when_opened`) and where
//! the files are (`storage`) are kept apart: the first is changed by a call, the second only by the account's host, one written step after the other
//! (`crate::on_demand`, ARCHITECTURE §7).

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

/// How far the files are on their way into the storage folder, or back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Step {
    /// They are being moved into it. The folder is at one of the two places.
    Into,
    /// They are in it, and shown at the folder's path as long as Asya Drive runs.
    There,
    /// They are being moved back: all of them are on this computer.
    Back,
    /// They are being moved back without what is online only: nobody could download that any more.
    Leave,
}

/// Where the files of a folder with files on demand are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Storage {
    /// The storage folder's full path, beside the folder the user knows.
    pub(crate) path: String,
    /// How far they are.
    pub(crate) step: Step,
    /// The permissions the folder had, which it gets back.
    pub(crate) mode: u32,
}

impl Storage {
    /// Its path.
    pub(crate) fn folder(&self) -> &Path {
        Path::new(&self.path)
    }
}

/// One account's sync folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about the folder, not a step of one state"
)]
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
    /// The user wants files to download when they are opened.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) when_opened: bool,
    /// Where the files are while that is so, and until all is as before again; `None`: at `path`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) storage: Option<Storage>,
    /// The user wants the space of what need not be here freed once the files are in the storage folder.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) free_up: bool,
    /// While the files are moved back for good ([`Step::Leave`]): they had never all been in the storage folder, so no
    /// mark in it is one of ours.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) foreign_marks: bool,
    /// While the files are to go into a storage folder ([`Step::Into`]) or are moved back for good: they were in one before
    /// and somebody put them at the folder's own place, so the marks in them are ours.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) own_marks: bool,
    /// While the files are in a storage folder: where the user wants them once they are an ordinary folder again, where the
    /// system chose the folder they are shown in (macOS). Also before there is a `storage`, for a folder that was made among
    /// the storage folders and is not to stay there. Once they are on the way out it stays as it is. `None`: where the folder had been, or in the home folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) goes_to: Option<String>,
    /// The folder in the home folder it belongs in when it has no place of its own: the one of its organisation, for a
    /// library of a site. `None`: in the home folder itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) within: Option<String>,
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
            when_opened: false,
            storage: None,
            free_up: false,
            foreign_marks: false,
            own_marks: false,
            goes_to: None,
            within: None,
        };
        record.is_valid().then_some(record)
    }

    /// Its path, as the user knows it. With files on demand that is where the files are shown, and nothing of
    /// ours may read or change them through it: see [`files`](Self::files).
    pub(crate) fn folder(&self) -> &Path {
        Path::new(&self.path)
    }

    /// Where its files are on the disk. While they are being moved into the storage folder that is still the
    /// folder itself: nothing uses either before the move is done.
    pub(crate) fn files(&self) -> &Path {
        match &self.storage {
            Some(storage) if storage.step != Step::Into => storage.folder(),
            _ => self.folder(),
        }
    }

    /// Its files are in the storage folder, and nothing is being moved.
    pub(crate) fn is_stored(&self) -> bool {
        let storage = self.storage.as_ref();
        storage.is_some_and(|storage| storage.step == Step::There)
    }

    /// Nothing was moved, and nothing is: the files are at the folder's own place, and go nowhere else.
    pub(crate) fn stays(&mut self) {
        self.storage = None;
        self.goes_to = None;
    }

    /// Has the files moved back for good from now on.
    pub(crate) fn leaves(&mut self) {
        let has_no_marks = self.has_no_marks();
        if let Some(storage) = &mut self.storage {
            storage.step = Step::Leave;
            self.foreign_marks = has_no_marks;
        }
    }

    /// Has the files moved away for good from the folder's own place, which is among the storage folders though nothing was
    /// begun with it. It was made there for the user alone.
    pub(crate) fn leaves_from_its_own_place(&mut self) {
        self.storage = Some(Storage {
            path: self.path.clone(),
            step: Step::Leave,
            mode: 0o700,
        });
        self.foreign_marks = true;
        self.own_marks = false;
    }

    /// No file of it was ever online only, so a mark in it came from elsewhere.
    pub(crate) fn has_no_marks(&self) -> bool {
        let storage = self.storage.as_ref();
        let was_never_there = storage.is_none_or(|storage| storage.step == Step::Into);
        self.foreign_marks || (was_never_there && !self.own_marks)
    }

    /// The files are being moved.
    pub(crate) fn is_moving(&self) -> bool {
        self.storage.is_some() && !self.is_stored()
    }

    /// The files are being moved out of the storage folder, maybe to [`goes_to`](Self::goes_to) already.
    pub(crate) fn is_going_out(&self) -> bool {
        let storage = self.storage.as_ref();
        storage.is_some_and(|storage| matches!(storage.step, Step::Back | Step::Leave))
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
        root.local_path == self.files()
            && Some(root.mark.id) == bytes(&self.marker)
            && root.identity.inode == self.inode
            && root.identity.fs_id == self.fs_id
    }

    /// Whether the daemon could have written it.
    pub(crate) fn is_valid(&self) -> bool {
        let is_right = |storage: &Storage| {
            is_plain(&storage.path)
                && Kept::HERE.is_right(self.folder(), storage.folder())
                && storage.mode & !0o7777 == 0
        };
        is_plain(&self.path)
            && self.root().is_some()
            && self.storage.as_ref().is_none_or(is_right)
            && self.goes_to.as_deref().is_none_or(is_plain)
    }

    /// Drops the parts the daemon never writes; returns whether there were any.
    pub(crate) fn tidy(&mut self) -> bool {
        let mut changed = false;
        if self.state == FolderState::Bound {
            changed = self.excluded.take().is_some() || self.merge;
            self.merge = false;
        }
        if (self.foreign_marks || self.own_marks) && self.storage.is_none() {
            self.foreign_marks = false;
            self.own_marks = false;
            changed = true;
        }
        if self.storage.is_none() && self.when_opened && self.goes_to.take().is_some() {
            changed = true;
        }
        if self.within.as_deref().is_some_and(|name| !is_name(name)) {
            self.within = None;
            changed = true;
        }
        if self.free_up && !self.when_opened {
            self.free_up = false;
            changed = true;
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

/// Where a system has the files of a folder with files on demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kept {
    /// Beside the folder: what is moved is only ever renamed (Linux).
    Beside,
    /// In the folder itself (Windows).
    InIt,
    /// Anywhere else, as the system chose the folder: or in it, before it is shown for the first time (macOS).
    Apart,
}

impl Kept {
    const HERE: Self = if cfg!(windows) {
        Self::InIt
    } else if cfg!(target_os = "macos") {
        Self::Apart
    } else {
        Self::Beside
    };

    /// Whether the files of `folder` can be in `storage`.
    fn is_right(self, folder: &Path, storage: &Path) -> bool {
        match self {
            Self::Beside => storage != folder && storage.parent() == folder.parent(),
            Self::InIt => storage == folder,
            Self::Apart => {
                storage == folder || !(storage.starts_with(folder) || folder.starts_with(storage))
            }
        }
    }
}

/// Whether `text` is a full path of plain parts only, as following the links leaves them.
fn is_plain(text: &str) -> bool {
    let path = Path::new(text);
    path.is_absolute()
        && text.len() <= FOLDER_PATH_MAX
        && !text.contains('\0')
        && path.components().collect::<PathBuf>().as_os_str() == path.as_os_str()
        && !path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
}

/// Whether `name` is one name, of no hidden folder.
fn is_name(name: &str) -> bool {
    !name.starts_with('.')
        && !name.contains('\\')
        && asya_drive_ipc::types::is_relative_path(name)
        && !name.contains('/')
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
    fn where_the_files_go_is_kept_while_they_are_in_a_storage_folder() {
        let mut record = stored(folder("/home/ada/OneDrive"), Step::There);
        record.goes_to = Some(place("/home/ada/Mine"));
        assert!(record.is_valid() && !record.tidy());
        let text = serde_json::to_string(&record).unwrap();
        assert_eq!(serde_json::from_str::<FolderRecord>(&text).unwrap(), record);
        record.goes_to = Some("Mine".to_owned());
        assert!(!record.is_valid());
        record.storage = None;
        assert!(record.tidy() && record.goes_to.is_none());
        // Made among the storage folders, and not begun yet: the place is not forgotten.
        record.when_opened = false;
        record.goes_to = Some(place("/home/ada/Mine"));
        assert!(record.is_valid() && !record.tidy());
        assert!(record.goes_to.is_some());
    }

    /// It comes from other people's text, and a file goes there.
    #[test]
    fn the_folder_of_an_organisation_is_one_name() {
        let mut record = folder("/home/ada/Example/Plans");
        record.within = Some("Example".to_owned());
        assert!(!record.tidy());
        let text = serde_json::to_string(&record).unwrap();
        assert_eq!(serde_json::from_str::<FolderRecord>(&text).unwrap(), record);
        for odd in ["", ".", "..", "/", "/etc", "a/b", "a\\b", ".ssh"] {
            record.within = Some(odd.to_owned());
            assert!(record.tidy() && record.within.is_none(), "{odd:?}");
        }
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

    /// `record` with its files in a storage folder, as far as `step`.
    pub(crate) fn stored(mut record: FolderRecord, step: Step) -> FolderRecord {
        let path = if cfg!(windows) {
            record.folder().to_owned()
        } else {
            record.folder().with_file_name(".OneDrive (Asya Drive)")
        };
        record.when_opened = matches!(step, Step::Into | Step::There);
        record.storage = Some(Storage {
            path: path.to_str().unwrap().to_owned(),
            step,
            mode: 0o755,
        });
        record
    }

    /// Before the move is written down as done, whoever asks is told of the place the state database has too.
    #[test]
    fn where_the_files_are_follows_the_step() {
        let plain = folder("/home/ada/OneDrive");
        assert_eq!(plain.files(), plain.folder());
        assert!(!plain.is_stored() && !plain.is_moving());
        for step in [Step::Into, Step::There, Step::Back, Step::Leave] {
            let record = stored(plain.clone(), step);
            assert!(record.is_valid());
            let is_at_its_own = step == Step::Into || cfg!(windows);
            assert_eq!(record.files() == record.folder(), is_at_its_own);
            assert_eq!(record.is_stored(), step == Step::There);
            assert_eq!(record.is_moving(), step != Step::There);
            let text = serde_json::to_string(&record).unwrap();
            assert_eq!(serde_json::from_str::<FolderRecord>(&text).unwrap(), record);
        }
        let text = serde_json::to_string(&plain).unwrap();
        assert!(!text.contains("when_opened") && !text.contains("storage"));
    }

    #[test]
    fn the_files_are_beside_the_folder_or_stay_in_it() {
        let folder = Path::new("/home/ada/OneDrive");
        for (storage, beside, stays, apart) in [
            ("/home/ada/OneDrive", false, true, true),
            ("/home/ada/.OneDrive", true, false, true),
            ("/home/ada/OneDrive/.in", false, false, false),
            ("/home/ada", false, false, false),
            ("/home/other/OneDrive", false, false, true),
        ] {
            let storage = Path::new(storage);
            for (kept, is_right) in [
                (Kept::Beside, beside),
                (Kept::InIt, stays),
                (Kept::Apart, apart),
            ] {
                assert_eq!(kept.is_right(folder, storage), is_right, "{storage:?}");
            }
        }
        assert!(stored(self::folder("/home/ada/OneDrive"), Step::There).is_valid());
    }

    /// The files are only ever renamed: a storage folder elsewhere was not written by us.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_storage_folder_is_beside_the_folder() {
        let record = stored(folder("/home/ada/OneDrive"), Step::There);
        for path in [
            "/home/ada/OneDrive",
            "/home/ada/OneDrive/.in",
            "/home/other/.OneDrive",
            "/home/ada/../.x",
        ] {
            let mut record = record.clone();
            record.storage.as_mut().unwrap().path = place(path);
            assert!(!record.is_valid(), "{path}");
        }
        let mut record = record;
        record.storage.as_mut().unwrap().mode = 0o100_700;
        assert!(!record.is_valid());
    }

    #[test]
    fn space_is_freed_only_where_files_come_back_when_opened() {
        let mut record = folder("/a");
        record.free_up = true;
        assert!(record.tidy());
        assert!(!record.free_up);
        record.when_opened = true;
        record.free_up = true;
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
