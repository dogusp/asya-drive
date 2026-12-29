//! Choosing folders once an account syncs, and changes that can still be taken back (DESIGN §4.5,
//! §8, §19): what the calls about both answer.

use serde::{Deserialize, Serialize};
use zbus::{DeserializeDict, SerializeDict, Type};

use super::Space;

/// How long a change that waits can be held at the most, in seconds; also the longest grace period.
pub const UNDO_HOLD_LIMIT: u32 = 60;

/// What a choice of folders would do: `PreviewSelection`'s answer. What is absent is not known.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct SelectionPreview {
    /// Names what the user is told here: the folders, and how many files in them are not on the drive.
    /// Another choice, or other files, have another one; the bytes do not count. The command line has a
    /// script agree to it.
    pub id: String,
    /// Bytes that would come to this computer; absent until the drive was listed whole once.
    pub download_bytes: Option<u64>,
    /// How many of the folders left out anew are on this computer; what is below one is not counted.
    pub remove_folders: u64,
    /// The bytes of the synced files in them.
    pub remove_bytes: u64,
    /// Files in them that are new or were changed and go up first, before the copy here goes to the trash;
    /// absent when the folders could not be looked through in time. None while the account only
    /// downloads ([`two_way`](Self::two_way)).
    ///
    /// This is what can be known in the time a preview has. Counted here, and staying all the same, are a
    /// copy of a document's page that was not found out as one yet, and a file the drive will refuse for
    /// more than its name, such as a path that is too long. A file that was saved again as it was counts
    /// here, or as staying, when there was no time to compare its content.
    pub unuploaded: Option<Vec<FolderFiles>>,
    /// Files in them that stay where they are and no longer sync, since the drive does not get them as they
    /// are here: links, names it cannot hold, what it refused, pages of documents that were changed, and
    /// files of which it has a newer version by now. While the account only downloads also everything
    /// that is new or was changed here. Absent as [`unuploaded`](Self::unuploaded).
    pub local_only: Option<Vec<FolderFiles>>,
    /// Changes go both ways, as [`SyncRootStatus::two_way`](super::SyncRootStatus::two_way) says. Without it
    /// nothing goes up first. False for an account without a folder, from which nothing leaves.
    pub two_way: bool,
    /// Bytes free on the folder's disk; without a folder, on that of the one that was checked.
    pub free_bytes: Option<u64>,
    /// The disk's size.
    pub disk_bytes: Option<u64>,
    /// Whether the download fits; what goes to the trash is not counted as free.
    pub space: Option<Space>,
    /// For an account without a folder, with a checked one: how many of the folders left out are in it
    /// already. They stay as they are.
    pub present_unchecked: Option<u64>,
}

/// How many files of a folder something is said of.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct FolderFiles {
    /// The folder's path in the sync folder.
    pub folder: String,
    /// The files, never 0.
    pub count: u64,
}

/// What became of a choice of folders: `ApplySelection`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct SelectionAnswer {
    /// The answer.
    pub result: SelectionResult,
    /// For [`SelectionResult::Waiting`]: the change's id, for `CancelPendingChange` and its like.
    pub change: Option<String>,
}

/// Whether a choice of folders was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum SelectionResult {
    /// It holds now. What goes from this computer goes as soon as it can.
    Applied,
    /// It holds when the grace period is over; until then nothing is changed.
    Waiting,
    /// Not now: the sync folder itself has a problem. Nothing was changed.
    FolderProblem,
    /// Not now: a safety stop waits for its answer. Nothing was changed.
    SafetyStop,
    /// Not now: the setup of the folder is not finished, or has to be confirmed again; that takes the
    /// choice. Nothing was changed.
    SettingUp,
    /// Not now: another drive is in the place of the account's. Nothing was changed.
    DriveReplaced,
    /// An answer this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// The choice of this connection that still waits: `PendingSelection`'s answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct PendingSelection {
    /// The change's id; absent when none waits.
    pub change: Option<String>,
    /// The folders it leaves out.
    pub excluded: Vec<String>,
}

/// How a change that waited ended: what `PendingChangeFinished` carries.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct ChangeOutcome {
    /// How.
    pub result: ChangeResult,
    /// For [`ChangeResult::Failed`], [`ChangeResult::Changed`], [`ChangeResult::NotOffered`] and
    /// [`ChangeResult::UnderWay`]: why, as plain text for a details section.
    pub details: Option<String>,
}

/// How a change that waited ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum ChangeResult {
    /// It holds now.
    Applied,
    /// It was taken back, or a newer one took its place: nothing was changed.
    Cancelled,
    /// It could not be made: nothing was changed.
    Failed,
    /// What it was about is not what the user saw any more, as a [`Conflict`](super::Conflict) of which a
    /// file changed: nothing was changed.
    Changed,
    /// It cannot be done any more, as keeping one version of a conflict once the account only downloads:
    /// nothing was changed.
    NotOffered,
    /// Something else that was chosen before is being done already, as with a conflict of which one version is
    /// being kept: nothing was changed.
    UnderWay,
    /// An end this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// What the maker of a change that waits says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeStep {
    /// Its time stands still, up to [`UNDO_HOLD_LIMIT`].
    Hold,
    /// Its time goes on.
    Release,
    /// It is made now.
    Commit,
    /// It is not made.
    Cancel,
}

/// What a folder of the drive holds that has no check box of its own, or cannot come down as it is:
/// `ListRemoteOthers`' answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct RemoteOtherPage {
    /// The items, ordered by name (byte order), then id. Something that is also among the folder's
    /// subfolders has the same id there.
    pub others: Vec<RemoteOther>,
    /// Whether more follow: ask again with the last one's name and id.
    pub more: bool,
}

/// One item of a [`RemoteOtherPage`].
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct RemoteOther {
    /// Its id.
    pub id: String,
    /// Its name as the drive has it, unchanged: show it as plain text. Empty when it has none that can
    /// be told.
    pub name: String,
    /// What it is, or what is wrong with it.
    pub kind: OtherKind,
    /// For [`OtherKind::Name`]: what is wrong.
    pub name_problem: Option<NameTrouble>,
}

/// Why an item in the tree cannot be chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum OtherKind {
    /// A shared folder the user added to their drive.
    SharedFolder,
    /// A notebook.
    Notebook,
    /// A shortcut to something elsewhere.
    Shortcut,
    /// This computer cannot hold its name.
    Name,
    /// Another item of the folder has the same name, and the drive allows that.
    SameName,
    /// A folder whose contents the account may not see.
    HiddenContents,
    /// Its path would be longer than programs here can open.
    TooDeep,
    /// Something else that does not sync, or that this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// What is wrong with a name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum NameTrouble {
    /// It has a slash, which separates folders here.
    Slash,
    /// It is too long.
    TooLong,
    /// It cannot be used for another reason.
    #[serde(other)]
    Other,
}

/// What the folders wait for that were left out and are still on this computer; also what a choice about a
/// [`Conflict`](super::Conflict) waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum LeavingWait {
    /// The provider cannot be reached.
    Offline,
    /// The account is paused.
    Paused,
    /// Something new or changed in them has to be uploaded first, and the drive is full.
    Quota,
    /// The account is signed out.
    SignedOut,
    /// The trash takes nothing.
    Trash,
    /// The user's answer to a safety stop is still being carried out
    /// ([`SafetyStop::answered`](super::SafetyStop::answered)).
    StopAnswer,
    /// A reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use zbus::wire::{LE, serialized::Context, to_bytes};

    use super::*;

    fn round_trip<T>(value: &T) -> T
    where
        T: Serialize + for<'de> Deserialize<'de> + Type,
    {
        let encoded = to_bytes(Context::new(LE, 0), value).unwrap();
        encoded.deserialize().unwrap().0
    }

    fn files(folder: &str, count: u64) -> FolderFiles {
        FolderFiles {
            folder: folder.to_owned(),
            count,
        }
    }

    #[test]
    fn a_preview_survives_the_bus_and_what_is_not_known_stays_unknown() {
        let nothing = SelectionPreview::default();
        assert_eq!(round_trip(&nothing), nothing);
        let known = SelectionPreview {
            id: "0".repeat(32),
            download_bytes: Some(0),
            remove_folders: 2,
            remove_bytes: 3,
            // Looked through with nothing found is not the same as not looked through.
            unuploaded: Some(Vec::new()),
            local_only: Some(vec![files("Work/Old", 4), files("a\nb", 1)]),
            two_way: true,
            free_bytes: Some(5),
            disk_bytes: Some(6),
            space: Some(Space::Tight),
            present_unchecked: Some(0),
        };
        assert_eq!(round_trip(&known), known);
    }

    #[test]
    fn the_other_answers_survive_the_bus() {
        let answer = SelectionAnswer {
            result: SelectionResult::Waiting,
            change: Some("1".repeat(32)),
        };
        assert_eq!(round_trip(&answer), answer);
        for pending in [
            PendingSelection::default(),
            PendingSelection {
                change: Some("1".repeat(32)),
                excluded: vec!["A!1".to_owned()],
            },
        ] {
            assert_eq!(round_trip(&pending), pending);
        }
        let outcome = ChangeOutcome {
            result: ChangeResult::Failed,
            details: Some("the disk is full".to_owned()),
        };
        assert_eq!(round_trip(&outcome), outcome);
        let page = RemoteOtherPage {
            others: vec![
                RemoteOther {
                    id: "A!2".to_owned(),
                    name: "a/b".to_owned(),
                    kind: OtherKind::Name,
                    name_problem: Some(NameTrouble::Slash),
                },
                RemoteOther {
                    id: "A!3".to_owned(),
                    name: String::new(),
                    kind: OtherKind::Unknown,
                    name_problem: None,
                },
            ],
            more: true,
        };
        assert_eq!(round_trip(&page), page);
    }

    #[test]
    fn every_value_has_its_documented_name() {
        fn name(value: &(impl Serialize + Type)) -> String {
            let encoded = to_bytes(Context::new(LE, 0), value).unwrap();
            encoded.deserialize().unwrap().0
        }
        let results = [
            SelectionResult::Applied,
            SelectionResult::Waiting,
            SelectionResult::FolderProblem,
            SelectionResult::SafetyStop,
            SelectionResult::SettingUp,
            SelectionResult::DriveReplaced,
        ];
        assert_eq!(
            results.map(|value| name(&value)),
            [
                "applied",
                "waiting",
                "folder_problem",
                "safety_stop",
                "setting_up",
                "drive_replaced"
            ]
        );
        let kinds = [
            OtherKind::SharedFolder,
            OtherKind::Notebook,
            OtherKind::Shortcut,
            OtherKind::Name,
            OtherKind::SameName,
            OtherKind::HiddenContents,
            OtherKind::TooDeep,
        ];
        assert_eq!(
            kinds.map(|value| name(&value)),
            [
                "shared_folder",
                "notebook",
                "shortcut",
                "name",
                "same_name",
                "hidden_contents",
                "too_deep"
            ]
        );
        let waits = [
            LeavingWait::Offline,
            LeavingWait::Paused,
            LeavingWait::Quota,
            LeavingWait::SignedOut,
            LeavingWait::Trash,
            LeavingWait::StopAnswer,
        ];
        assert_eq!(
            waits.map(|value| name(&value)),
            [
                "offline",
                "paused",
                "quota",
                "signed_out",
                "trash",
                "stop_answer"
            ]
        );
        let ends = [
            ChangeResult::Applied,
            ChangeResult::Cancelled,
            ChangeResult::Failed,
            ChangeResult::Changed,
            ChangeResult::NotOffered,
            ChangeResult::UnderWay,
        ];
        assert_eq!(
            ends.map(|value| name(&value)),
            [
                "applied",
                "cancelled",
                "failed",
                "changed",
                "not_offered",
                "under_way"
            ]
        );
        let names = [NameTrouble::Slash, NameTrouble::TooLong, NameTrouble::Other];
        assert_eq!(
            names.map(|value| name(&value)),
            ["slash", "too_long", "other"]
        );
    }

    #[test]
    fn what_a_newer_daemon_says_is_unknown() {
        let encoded = to_bytes(Context::new(LE, 0), &"from_a_newer_daemon").unwrap();
        let result: SelectionResult = encoded.deserialize().unwrap().0;
        assert_eq!(result, SelectionResult::Unknown);
        let wait: LeavingWait = encoded.deserialize().unwrap().0;
        assert_eq!(wait, LeavingWait::Unknown);
        let end: ChangeResult = encoded.deserialize().unwrap().0;
        assert_eq!(end, ChangeResult::Unknown);
        let kind: OtherKind = encoded.deserialize().unwrap().0;
        assert_eq!(kind, OtherKind::Unknown);
    }
}
