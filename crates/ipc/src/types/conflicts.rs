//! Files that changed in two places, of which both versions were kept (DESIGN §10): which they are, and
//! what the user wants of them.

use serde::{Deserialize, Serialize};
use zbus::{DeserializeDict, SerializeDict, Type};

use super::LeavingWait;

/// The most conflicts one `ReviewConflicts` names.
pub const CONFLICTS_MAX: usize = 10_000;

/// Conflicts the user has not marked as reviewed, the newest first: `Conflicts`' answer.
#[derive(Debug, Clone, PartialEq, Eq, Default, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct ConflictPage {
    /// Those of this page. There can be fewer than asked for, also none, and more after them.
    pub conflicts: Vec<Conflict>,
    /// What to ask for the next page with; absent when there is none.
    pub next: Option<u64>,
    /// How many more there are among those of this page whose files are not where they were, as when one
    /// was moved while the account is paused: they are listed once the account syncs and finds them again.
    /// The sum over all pages is how many are missing from the whole list.
    pub not_found: u64,
    /// What keeps the account from doing what the user wants of them; a choice made meanwhile is done
    /// after that. Never [`LeavingWait::Quota`] or [`LeavingWait::Trash`].
    pub waits_for: Option<LeavingWait>,
}

/// One file of which two versions are here.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct Conflict {
    /// Its id within the account, never 0: a later conflict has a greater one.
    pub id: u64,
    /// Both versions as they were read, in one word. `KeepConflictVersion` takes it, and does nothing once
    /// either is another one.
    pub generation: String,
    /// The drive's version, under the name of the file.
    pub remote: ConflictVersion,
    /// This computer's version, under the name of the copy.
    pub local: ConflictVersion,
    /// Whether this computer's version is on the drive too. If it is not, it is in this file only.
    pub uploaded: bool,
    /// When it happened, in seconds since 1970.
    pub happened_at: i64,
    /// Which versions can be kept alone. Keeping both always can.
    pub offers: Vec<KeptVersion>,
    /// The version the user wants to keep, while that is not done yet.
    pub under_way: Option<KeptVersion>,
    /// Why the version they wanted to keep before was not kept.
    pub trouble: Option<ConflictTrouble>,
}

/// One version of a [`Conflict`], as the file is on this computer.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct ConflictVersion {
    /// The folder it is in, as a path in the sync folder; empty for the sync folder itself.
    pub folder: String,
    /// Its name there, unchanged: show it as plain text.
    pub name: String,
    /// Its size in bytes.
    pub size: u64,
    /// When it was changed, in seconds since 1970.
    pub modified_at: i64,
}

/// One of the two versions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum KeptVersion {
    /// The drive's. The copy goes to the trash here, and to the drive's when it is there too.
    Remote,
    /// This computer's, under the name of the file. The file that had it goes to the trash here; on the drive
    /// it becomes an older version, and a copy that is there goes to the trash there.
    Local,
    /// A version this program does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// Why both versions are still there though the user wanted one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum ConflictTrouble {
    /// One of them changed since the user said so.
    Changed,
    /// The trash did not take the other one.
    TrashRefused,
    /// A reason this version does not know (sent by a newer daemon).
    #[serde(other)]
    Unknown,
}

/// What became of a choice about conflicts: the answer of `KeepConflictVersion`, `ReviewConflict` and
/// `ReviewConflicts`.
#[derive(Debug, Clone, PartialEq, Eq, SerializeDict, DeserializeDict, Type)]
#[zbus(signature = "a{sv}")]
pub struct ConflictAnswer {
    /// The answer.
    pub result: ConflictResult,
    /// For [`ConflictResult::Waiting`]: the change's id, for `CancelPendingChange` and its like.
    pub change: Option<String>,
    /// How many conflicts it is about: those that are marked as reviewed by it, or 1.
    pub count: u64,
    /// For a version that is to be kept: what that waits for once the choice holds, as
    /// [`ConflictPage::waits_for`].
    pub waits_for: Option<LeavingWait>,
}

/// Whether a choice about conflicts was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Type)]
#[zbus(signature = "s")]
#[serde(rename_all = "snake_case")]
pub enum ConflictResult {
    /// It holds now, over restarts too. The version that is not kept goes as soon as it can.
    Applied,
    /// It holds when the grace period is over; until then nothing is changed.
    Waiting,
    /// The two versions are not those the user saw, or there is no such conflict any more. Nothing was
    /// changed.
    Changed,
    /// This version cannot be kept alone ([`Conflict::offers`]). Nothing was changed.
    NotOffered,
    /// The version that was chosen before is being kept already, which cannot be changed any more. Nothing was
    /// changed by this.
    UnderWay,
    /// Not now: the sync folder itself has a problem. Nothing was changed.
    FolderProblem,
    /// Not now: a safety stop waits for its answer. Nothing was changed.
    SafetyStop,
    /// Not now: the setup of the folder is not finished, or has to be confirmed again. Nothing was changed.
    SettingUp,
    /// Not now: another drive is in the place of the account's. Nothing was changed.
    DriveReplaced,
    /// An answer this version does not know (sent by a newer daemon).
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

    fn version(name: &str) -> ConflictVersion {
        ConflictVersion {
            folder: "Notes".to_owned(),
            name: name.to_owned(),
            size: 12,
            // Before 1970, as a file can say.
            modified_at: -1,
        }
    }

    #[test]
    fn a_page_survives_the_bus() {
        let nothing = ConflictPage::default();
        assert_eq!(round_trip(&nothing), nothing);
        let conflict = Conflict {
            id: 7,
            generation: "a".repeat(64),
            remote: version("Recipes.md"),
            local: version("Recipes (conflict).md"),
            uploaded: true,
            happened_at: 5,
            offers: vec![KeptVersion::Remote, KeptVersion::Local],
            under_way: Some(KeptVersion::Local),
            trouble: Some(ConflictTrouble::TrashRefused),
        };
        let plain = Conflict {
            offers: Vec::new(),
            under_way: None,
            trouble: None,
            ..conflict.clone()
        };
        let page = ConflictPage {
            conflicts: vec![conflict, plain],
            next: Some(6),
            not_found: 2,
            waits_for: Some(LeavingWait::Paused),
        };
        assert_eq!(round_trip(&page), page);
    }

    #[test]
    fn an_answer_survives_the_bus() {
        for (result, change) in [
            (ConflictResult::Waiting, Some("1".repeat(32))),
            (ConflictResult::Changed, None),
        ] {
            let answer = ConflictAnswer {
                result,
                change,
                count: 3,
                waits_for: Some(LeavingWait::SignedOut),
            };
            assert_eq!(round_trip(&answer), answer);
        }
    }

    #[test]
    fn every_value_has_its_documented_name() {
        fn name(value: &(impl Serialize + Type)) -> String {
            let encoded = to_bytes(Context::new(LE, 0), value).unwrap();
            encoded.deserialize().unwrap().0
        }
        fn read<T: Type + for<'de> Deserialize<'de>>(text: &str) -> T {
            let encoded = to_bytes(Context::new(LE, 0), &text).unwrap();
            encoded.deserialize().unwrap().0
        }
        assert_eq!(name(&KeptVersion::Remote), "remote");
        assert_eq!(name(&KeptVersion::Local), "local");
        assert_eq!(name(&ConflictTrouble::Changed), "changed");
        assert_eq!(name(&ConflictTrouble::TrashRefused), "trash_refused");
        let results = [
            (ConflictResult::Applied, "applied"),
            (ConflictResult::Waiting, "waiting"),
            (ConflictResult::Changed, "changed"),
            (ConflictResult::NotOffered, "not_offered"),
            (ConflictResult::UnderWay, "under_way"),
            (ConflictResult::FolderProblem, "folder_problem"),
            (ConflictResult::SafetyStop, "safety_stop"),
            (ConflictResult::SettingUp, "setting_up"),
            (ConflictResult::DriveReplaced, "drive_replaced"),
        ];
        for (result, expected) in results {
            assert_eq!(name(&result), expected);
        }
        // Of a newer daemon.
        assert_eq!(read::<ConflictResult>("later"), ConflictResult::Unknown);
        assert_eq!(read::<KeptVersion>("later"), KeptVersion::Unknown);
        assert_eq!(read::<ConflictTrouble>("later"), ConflictTrouble::Unknown);
    }
}
