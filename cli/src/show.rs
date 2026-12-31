//! What is printed. Names, addresses and messages come from the provider and from other users of a
//! shared drive: in text they are escaped as in the log ([`asya_drive_log::escape`]), and in JSON
//! every character a terminal may act on or hide is written as `\uXXXX`, which reads back as the
//! same name.

use std::fmt::Write as _;

use asya_drive_ipc::types::{
    AccountState, AccountSummary, FolderContents, FolderTreeStatus, StatusReason, TreeNotice,
    TreeProblem,
};
use asya_drive_log::{escape, must_escape};
use serde_json::Value;

use crate::service::Service;

/// `value` as JSON text, safe to print.
pub(crate) fn json(value: &Value) -> String {
    let text = format!("{value:#}");
    let mut shown = String::with_capacity(text.len() + 1);
    for character in text.chars() {
        // Inside strings JSON's own escapes took care of the C0 controls; the line breaks left are
        // the layout's.
        if character != '\n' && must_escape(character) {
            for unit in character.encode_utf16(&mut [0; 2]) {
                // Writing to a string cannot fail.
                let _ = write!(shown, "\\u{unit:04x}");
            }
        } else {
            shown.push(character);
        }
    }
    shown.push('\n');
    shown
}

/// `bytes` as the window writes a size (DESIGN §14): 1024-based, tenths below ten.
pub(crate) fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return match bytes {
            1 => "1 byte".to_owned(),
            1000.. => format!("1,{:03} bytes", bytes - 1000),
            _ => format!("{bytes} bytes"),
        };
    }
    let bytes = u128::from(bytes);
    let mut unit = 0;
    while unit + 1 < UNITS.len() && bytes >> (10 * (unit + 2)) > 0 {
        unit += 1;
    }
    let one = 1_u128 << (10 * (unit + 1));
    if bytes < 10 * one {
        let tenths = (bytes * 10 + one / 2) / one;
        let (whole, tenth) = (tenths / 10, tenths % 10);
        return if tenth == 0 {
            format!("{whole} {}", UNITS[unit])
        } else {
            format!("{whole}.{tenth} {}", UNITS[unit])
        };
    }
    let whole = (bytes + one / 2) / one;
    if whole >= 1024 && unit + 1 < UNITS.len() {
        return format!("1 {}", UNITS[unit + 1]);
    }
    format!("{whole} {}", UNITS[unit])
}

/// The heading of the folder lines.
pub(crate) const HEADING: &str = "       SIZE     FILES  FOLDER\n";

/// A folder's line: what is below it ("…" while that is not known), then `name`, already escaped,
/// `level` levels in.
pub(crate) fn folder_line(
    contents: Option<FolderContents>,
    level: usize,
    name: &str,
    excluded: bool,
) -> String {
    let unknown = || "…".to_owned();
    let bytes = contents.map_or_else(unknown, |contents| size(contents.bytes));
    let files = contents.map_or_else(unknown, |contents| contents.files.to_string());
    let excluded = if excluded { "  (not kept)" } else { "" };
    format!(
        "{bytes:>11}  {files:>8}  {:indent$}{name}{excluded}\n",
        "",
        indent = level * 2
    )
}

/// A path as text: `/` for the top level, `/Documents/Work`.
pub(crate) fn path(names: &[String]) -> String {
    if names.is_empty() {
        return "/".to_owned();
    }
    names.iter().fold(String::new(), |mut path, name| {
        path.push('/');
        path.push_str(&escape(name));
        path
    })
}

/// An account's state in a few words.
pub(crate) fn state(state: AccountState, reason: Option<StatusReason>, service: Service) -> String {
    service.say(match state {
        AccountState::SetupNotFinished => "setup not finished",
        AccountState::SignedOut => match reason {
            Some(StatusReason::AdminConsentRequired) => {
                "signed out: the organisation has to approve Asya Drive"
            }
            Some(StatusReason::BlockedByPolicy) => {
                "signed out: the organisation's policy blocks the sign-in"
            }
            Some(StatusReason::ClientRefused) => "signed out: <company> refuses your client",
            Some(StatusReason::Expired) => "signed out: the sign-in was for a limited time",
            _ => "signed out",
        },
        AccountState::KeyringLocked if cfg!(target_os = "macos") => "waiting for the keychain",
        AccountState::KeyringLocked => "waiting for the keyring",
        AccountState::SecretStoreMissing => "no password store",
        AccountState::NoDefaultKeyring => "no default keyring",
        AccountState::DriveReplaced => "<your drive> was replaced",
        AccountState::SafetyStop => "stopped: many files would be deleted",
        AccountState::DatabaseNewer => "needs a newer Asya Drive",
        AccountState::Database => "its record on this computer can't be used",
        AccountState::FilesUnavailable => "its files can't be shown",
        AccountState::MovingFiles => "changing how files are kept",
        AccountState::SetupAgain => "the folder has to be set up again",
        AccountState::FolderProblem => "the folder can't be used",
        AccountState::DiskFull => "not enough disk space",
        AccountState::Waiting => "waiting for <company>",
        AccountState::Paused => "paused",
        AccountState::Offline => "offline",
        AccountState::GettingReady => "getting ready",
        AccountState::Metered => "waiting for an unmetered network",
        AccountState::Syncing => "syncing",
        AccountState::UpToDate => "up to date",
        AccountState::Unknown => "unknown state",
    })
}

/// An account's lines in the list.
pub(crate) fn account_lines(account: &AccountSummary, reason: Option<StatusReason>) -> String {
    format!(
        "{}\n  {}, {}\n  id {}\n",
        escape(&account.name),
        escape(&account.email),
        state(account.state, reason, Service::of(&account.provider)),
        escape(&account.id),
    )
}

/// Why the drive cannot be read now, as a sentence.
pub(crate) fn problem(problem: TreeProblem, service: Service) -> String {
    service.say(match problem {
        TreeProblem::Offline => "<Company> can't be reached.",
        TreeProblem::Throttled => "<Company> asked Asya Drive to wait before it asks again.",
        TreeProblem::Provider => "<Company> answered with an error.",
        TreeProblem::DriveNotFound => "<Company> says this drive isn't there.",
        TreeProblem::ChangesUnreadable => {
            "<Company>'s list of changes couldn't be followed several times in a row."
        }
        TreeProblem::ListedTooOften => {
            "<Company>'s list of changes keeps asking for the whole drive to be read again."
        }
        TreeProblem::Database => {
            "Asya Drive's record of this drive on this computer can't be used; the log of \
             asya-drived.service says why."
        }
        TreeProblem::DatabaseNewer => {
            "A newer Asya Drive wrote its record of this drive on this computer; install that \
             version again."
        }
        TreeProblem::ApiNotEnabled => {
            "The Google Drive API is off in your project at Google. Switch it on there, and Asya \
             Drive goes on by itself."
        }
        TreeProblem::ProviderNotOffered => {
            "This version of Asya Drive doesn't work with <drive>. The account and its sign-in are kept \
             as they are, for a version that does."
        }
        TreeProblem::NeedsSignIn => "The account is signed out.",
        TreeProblem::KeyringLocked if cfg!(target_os = "macos") => "The keychain is locked.",
        TreeProblem::KeyringLocked => "The keyring is locked.",
        TreeProblem::NoSecretStore => "No password store can be used.",
        TreeProblem::NoDefaultKeyring => "The password store has no default keyring.",
        TreeProblem::Unknown => "The drive can't be read, for a reason this version doesn't know.",
    })
}

/// What happened to the record of the drive.
fn notice(notice: TreeNotice) -> &'static str {
    match notice {
        TreeNotice::Replaced => {
            "Asya Drive's record of this drive was damaged and has been made again (the damaged one \
             was kept). If you had chosen folders not to keep, choose them again."
        }
        TreeNotice::Lost => {
            "Asya Drive's record of this drive was missing and has been made again. If you had \
             chosen folders not to keep, choose them again."
        }
        TreeNotice::Exchanged => {
            "Asya Drive's record of this drive is not the one it last used. Check which folders are \
             chosen not to be kept."
        }
        TreeNotice::Unknown => "Something happened to Asya Drive's record of this drive.",
    }
}

/// How far what is shown can be trusted: the lines for standard error, none when all is well.
/// `now` is in seconds since 1970.
pub(crate) fn notes(status: &FolderTreeStatus, service: Service, now: i64) -> Vec<String> {
    let mut notes = Vec::new();
    if !status.complete {
        notes.push(
            "The drive hasn't been read whole yet: folders may be missing, and sizes aren't known."
                .to_owned(),
        );
    } else if !status.up_to_date {
        notes.push("Changes are still being read: this may be out of date.".to_owned());
    }
    if let Some(why) = status.problem {
        let mut note = problem(why, service);
        if let Some(at) = status.retry_at {
            // Writing to a string cannot fail.
            let _ = write!(note, " Asya Drive tries again {}.", wait(at, now));
        }
        notes.push(note);
    }
    if let Some(what) = status.notice {
        notes.push(notice(what).to_owned());
    }
    notes
}

/// When something at `at` is, seen from `now`, both in seconds since 1970.
pub(crate) fn wait(at: i64, now: i64) -> String {
    let minutes = at.saturating_sub(now).max(0).saturating_add(59) / 60;
    match minutes {
        0 | 1 => "in a minute".to_owned(),
        2..=90 => format!("in {minutes} minutes"),
        _ => format!("in {} hours", (minutes + 30) / 60),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use proptest::prelude::*;
    use serde_json::json;

    use super::*;

    #[test]
    fn sizes_read_as_in_the_window() {
        for (bytes, text) in [
            (0, "0 bytes"),
            (1, "1 byte"),
            (11, "11 bytes"),
            (1007, "1,007 bytes"),
            (1023, "1,023 bytes"),
            (1024, "1 KB"),
            (1_258_291, "1.2 MB"),
            (312 << 30, "312 GB"),
            ((1 << 40) - 1, "1 TB"),
            (u64::MAX, "16384 PB"),
        ] {
            assert_eq!(size(bytes), text, "{bytes}");
        }
    }

    #[test]
    fn lines_line_up_and_say_what_is_not_known() {
        let contents = FolderContents {
            folders: 1,
            files: 12,
            bytes: 2048,
        };
        assert_eq!(
            folder_line(Some(contents), 1, "Work", true),
            "       2 KB        12    Work  (not kept)\n"
        );
        assert_eq!(
            folder_line(None, 0, "/", false),
            "          …         …  /\n"
        );
        assert_eq!(path(&[]), "/");
        assert_eq!(path(&["a\nb".to_owned(), "c".to_owned()]), "/a\\nb/c");
    }

    #[test]
    fn notes_say_how_far_the_tree_can_be_trusted() {
        let mut status = FolderTreeStatus {
            complete: true,
            up_to_date: true,
            ..FolderTreeStatus::default()
        };
        let onedrive = Service::of("onedrive");
        assert_eq!(notes(&status, onedrive, 0), Vec::<String>::new());
        status.problem = Some(TreeProblem::Offline);
        status.retry_at = Some(300);
        assert_eq!(
            notes(&status, onedrive, 0),
            ["Microsoft can't be reached. Asya Drive tries again in 5 minutes."]
        );
        let google = notes(&status, Service::of("google"), 0);
        assert!(google[0].starts_with("Google can't"), "{google:?}");
        status.problem = Some(TreeProblem::ProviderNotOffered);
        status.retry_at = None;
        assert_eq!(
            notes(&status, Service::of("google"), 0),
            [
                "This version of Asya Drive doesn't work with Google Drive. The account and its sign-in \
                 are kept as they are, for a version that does."
            ]
        );
        status.complete = false;
        status.notice = Some(TreeNotice::Lost);
        assert_eq!(notes(&status, onedrive, 0).len(), 3);
        assert_eq!(wait(-5, 0), "in a minute");
        assert_eq!(wait(6 * 3600, 0), "in 6 hours");
        assert_eq!(wait(i64::MAX, i64::MIN), wait(i64::MAX, 0));
    }

    proptest! {
        #[test]
        fn json_is_safe_and_reads_back_the_same(name in any::<String>()) {
            let value = json!({ "name": name, "path": [name] });
            let text = json(&value);
            prop_assert!(!text.chars().any(|c| c != '\n' && must_escape(c)));
            prop_assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), value);
        }

        #[test]
        fn no_name_leaves_its_line(name in any::<String>()) {
            let line = folder_line(None, 0, &escape(&name), false);
            prop_assert_eq!(line.matches('\n').count(), 1);
            prop_assert!(!line.trim_end_matches('\n').chars().any(must_escape));
        }
    }
}
