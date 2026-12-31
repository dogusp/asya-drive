//! The settings that hold for the whole of Asya Drive, and what has to be remembered of the desktop over
//! restarts: `$XDG_STATE_HOME/asya-drive/settings.json`, beside the account file and written in the same
//! way.
//!
//! Nothing here keeps the daemon from starting: a file that cannot be read counts as none, so the
//! defaults hold, and the next change writes a new one. Only a file of a newer Asya Drive is never
//! overwritten: its settings cannot be changed then.

use std::collections::BTreeMap;

use asya_drive_ipc::types::{Appearance, IssueGroup};
use serde::{Deserialize, Serialize};

use crate::file::{AccountFile, FileError};

/// The file's name in the state folder.
pub(crate) const FILE: &str = "settings.json";

/// The format this version writes and the newest it reads.
pub(crate) const VERSION: u32 = 1;

/// What is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Kept {
    version: u32,
    /// The tray icon is wanted.
    pub(crate) show_tray: bool,
    /// Light or dark.
    pub(crate) appearance: Appearance,
    /// Large files wait on a metered network.
    pub(crate) pause_on_metered: bool,
    /// Starting at login.
    pub(crate) login: KeptLogin,
    /// What the user was told of each account that is not to be told again after a restart.
    pub(crate) told: BTreeMap<String, Told>,
}

impl Default for Kept {
    fn default() -> Self {
        Self {
            version: VERSION,
            show_tray: true,
            appearance: Appearance::System,
            pause_on_metered: true,
            login: KeptLogin::default(),
            told: BTreeMap::new(),
        }
    }
}

/// What is known of starting at login.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct KeptLogin {
    /// What it was when the desktop last said.
    pub(crate) on: Option<bool>,
    /// The desktop was asked for this, and its answer was not heard. Until it is, nobody can say
    /// whether Asya Drive starts at login: the user may have allowed it while no daemon ran.
    pub(crate) asked: Option<bool>,
    /// What was kept could not be read once, and the desktop has not said since how it is. While
    /// [`on`](Self::on) is empty, nobody knows it then, which is not the same as off.
    pub(crate) lost: bool,
    /// It was turned on once with the first account that syncs. What the user makes of it later holds.
    pub(crate) offered: bool,
}

/// What the user was told of an account.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Told {
    /// How many files that need the user there were when it was last said, or fewer if there were
    /// fewer since.
    pub(crate) files: u64,
    /// When, seconds since 1970.
    pub(crate) files_at: Option<i64>,
    /// When it was said that nothing synced for a day.
    pub(crate) stuck_at: Option<i64>,
    /// Since when the library took no changes, when that was told.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) read_only: Option<i64>,
    /// The number of the safety stop that was last told.
    pub(crate) stop: Option<u64>,
    /// Of the groups that have a notification of their own: since when the newest file was that was told.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) groups: BTreeMap<IssueGroup, i64>,
    /// When it was said of each of these, seconds since 1970.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) groups_at: BTreeMap<IssueGroup, i64>,
}

impl Told {
    /// Sets the times after `now` to it: the clock was ahead when they were written, and until they have
    /// passed they would silence what comes.
    fn not_after(&mut self, now: i64) {
        let times = [&mut self.files_at, &mut self.stuck_at];
        let of_groups = self.groups.values_mut().chain(self.groups_at.values_mut());
        for at in times.into_iter().flatten().chain(of_groups) {
            *at = now.min(*at);
        }
    }
}

/// Only the version, which every format has.
#[derive(Deserialize)]
struct Version {
    version: u32,
}

/// Reads the settings; `None` when there are none yet. **This blocks.**
///
/// # Errors
///
/// [`FileError::Newer`] for a newer format; the others when the file cannot be read or is none of ours.
pub(crate) fn load(file: &AccountFile) -> Result<Option<Kept>, FileError> {
    let Some(bytes) = file.read_beside(FILE)? else {
        return Ok(None);
    };
    let path = file.path().with_file_name(FILE);
    let wrong = |error: serde_json::Error| FileError::Io {
        what: "read",
        path: path.clone(),
        source: error.into(),
    };
    let Version { version } = serde_json::from_slice(&bytes).map_err(wrong)?;
    if version > VERSION {
        return Err(FileError::Newer {
            path,
            found: version,
        });
    }
    let mut kept: Kept = serde_json::from_slice(&bytes).map_err(wrong)?;
    kept.version = VERSION;
    let now = crate::unix_now();
    for told in kept.told.values_mut() {
        told.not_after(now);
    }
    if kept.appearance == Appearance::Unknown {
        kept.appearance = Appearance::System;
    }
    Ok(Some(kept))
}

/// Writes the settings. **This blocks.**
pub(crate) fn save(file: &AccountFile, kept: &Kept) -> Result<(), FileError> {
    let text = serde_json::to_string_pretty(kept).map_err(|error| FileError::Io {
        what: "write",
        path: file.path().with_file_name(FILE),
        source: error.into(),
    })?;
    file.save_beside(FILE, &text)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn write(dir: &std::path::Path, text: &[u8]) -> AccountFile {
        std::fs::write(dir.join(FILE), text).unwrap();
        AccountFile::new(dir.to_owned())
    }

    #[test]
    fn what_was_kept_is_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = AccountFile::new(dir.path().to_owned());
        assert_eq!(load(&file).unwrap(), None);
        let mut kept = Kept {
            show_tray: false,
            appearance: Appearance::Dark,
            pause_on_metered: false,
            ..Kept::default()
        };
        kept.login.asked = Some(true);
        kept.told.insert(
            "a".to_owned(),
            Told {
                files: 3,
                files_at: Some(9),
                stuck_at: None,
                read_only: Some(6),
                stop: Some(u64::MAX),
                groups: BTreeMap::from([(IssueGroup::Overtaken, 7)]),
                groups_at: BTreeMap::from([(IssueGroup::Overtaken, 8)]),
            },
        );
        save(&file, &kept).unwrap();
        assert_eq!(load(&file).unwrap(), Some(kept));
        crate::testing::assert_private(&dir.path().join(FILE));
        // Nothing is left of the writing.
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    /// The clock was ahead when it was written.
    #[test]
    fn no_time_after_now_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let file = AccountFile::new(dir.path().to_owned());
        let before = crate::unix_now();
        let mut kept = Kept::default();
        let told = Told {
            files: 3,
            files_at: Some(before + 5000),
            stuck_at: Some(i64::MAX),
            read_only: Some(before + 5000),
            stop: None,
            groups: BTreeMap::from([
                (IssueGroup::Overtaken, before + 5000),
                (IssueGroup::TookAlong, 7),
            ]),
            groups_at: BTreeMap::from([(IssueGroup::Overtaken, i64::MAX)]),
        };
        kept.told.insert("a".to_owned(), told);
        save(&file, &kept).unwrap();
        let read = load(&file).unwrap().unwrap().told.remove("a").unwrap();
        let is_now = |at: i64| (before..=crate::unix_now()).contains(&at);
        assert!(read.files_at.is_some_and(is_now) && read.stuck_at.is_some_and(is_now));
        assert!(is_now(read.groups[&IssueGroup::Overtaken]));
        assert!(is_now(read.groups_at[&IssueGroup::Overtaken]));
        // Compared with what the library's record says, and never a time to wait from.
        assert_eq!(read.read_only, Some(before + 5000));
        assert_eq!((read.files, read.groups[&IssueGroup::TookAlong]), (3, 7));
    }

    #[test]
    fn what_a_file_does_not_say_is_as_usual() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(
            dir.path(),
            br#"{"version": 1, "show_tray": false, "appearance": "sepia", "more": 1}"#,
        );
        let expected = Kept {
            show_tray: false,
            ..Kept::default()
        };
        assert_eq!(load(&file).unwrap(), Some(expected));
    }

    #[test]
    fn a_newer_file_and_a_broken_one_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let file = write(dir.path(), br#"{"version": 2, "show_tray": "later"}"#);
        assert!(matches!(
            load(&file),
            Err(FileError::Newer { found: 2, .. })
        ));
        for broken in [&b""[..], b"[]", b"{}", br#"{"version": 1, "login": 7}"#] {
            let file = write(dir.path(), broken);
            assert!(
                matches!(load(&file), Err(FileError::Io { .. })),
                "{broken:?}"
            );
        }
    }

    proptest! {
        #[test]
        fn no_file_stops_the_start(bytes in proptest::collection::vec(any::<u8>(), 0..200)) {
            let dir = tempfile::tempdir().unwrap();
            let _ = load(&write(dir.path(), &bytes));
        }
    }
}
