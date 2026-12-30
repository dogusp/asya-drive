//! The words of files on demand (DESIGN §20): how an account's files are kept, what of them is on this
//! computer, what is always kept, freeing space, and files that could not be opened. Pure functions, as
//! [`super::words`].
//!
//! A figure the background service leaves out is not known: it is left out here too, never shown as 0.

use asya_drive_ipc::types::{
    AlwaysKept, ChangeFilesAnswer, ChangeFilesResult, FilesAnswer, FilesHere, FilesMode,
    FilesNotOpened, FilesWait, FreedUp, FreedUpResult, NotOpenedReason, PathRefusal, StayedFile,
    StayedReason, WhenOpened, WhenOpenedResult,
};

use super::{
    format::{Clock, Rounding, size, thousands, when_wait_ends},
    service::Service,
    states::counted,
    system::HERE,
    view::{Action, BannerView, Button, ChoiceView, KeptRow, OptionView, StayedRow, Tone},
};
use crate::text::{from_outside, isolated};

/// **Free up space**, in Windows' own words (DESIGN §20.1).
pub const FREE_UP: &str = "Free up space";

/// From how many bytes on freeing space is offered against a full disk (DESIGN §20.7).
const WORTH_FREEING: u64 = 100 << 20;

/// In place of the folder field, where the system chooses the folder.
pub const SYSTEM_FOLDER: &str = "macOS keeps this folder. You find it in the sidebar of Finder.";

/// The same while an account is set up again that had a folder: that is not left behind, and no new one is made.
pub const SYSTEM_FOLDER_AGAIN: &str = "macOS keeps this folder. You find it in the sidebar of Finder. The folder this \
                                       account had goes into it, with everything that is in it.";

/// The account keeps everything, or downloads files when they are opened.
const WHEN_OPENED: &str = "Files download when you open them";
const EVERYTHING: &str = "Keep everything on this computer";

/// No desktop chooser opened.
pub const NO_CHOOSER: &str = "Asya Drive couldn't open your desktop's file chooser. You can use \
                              asya-drive-cli always-keep instead.";

/// The same for freeing space.
pub const NO_CHOOSER_FREE: &str = "Asya Drive couldn't open your desktop's file chooser. You can use \
                                   asya-drive-cli free-up instead.";

/// A call did not do what was asked, and nobody can say more.
pub const NOT_DONE: &str = "Nothing was changed. Try again.";

/// Nobody can say what came of it.
pub const NOT_TOLD: &str = "Asya Drive can't tell whether that worked.";

/// The disk has little space left below this (DESIGN §8.4).
const LITTLE_SPACE: u64 = 2 << 30;

/// The account's files download when they are opened, as far as the background service says so.
#[must_use]
pub fn when_opened(files: Option<&FilesHere>) -> bool {
    files.is_some_and(|files| files.files == FilesMode::WhenOpened)
}

/// Freeing space would bring enough to be offered against a full disk.
#[must_use]
pub fn worth_freeing(files: Option<&FilesHere>) -> bool {
    when_opened(files)
        && files
            .and_then(|files| files.freeable_bytes)
            .is_some_and(|bytes| bytes >= WORTH_FREEING)
}

fn n_files(count: u64) -> String {
    counted(count, "file", "files")
}

/// "Writer", "Writer and Draw", "Writer, Draw and 3 more": names of programs, which are untrusted.
fn programs(names: Option<&Vec<String>>) -> Option<String> {
    let names = names?;
    let shown: Vec<String> = names.iter().take(3).map(|name| isolated(name)).collect();
    let more = names.len().saturating_sub(shown.len());
    let (last, before) = shown.split_last()?;
    Some(if more > 0 {
        format!("{} and {more} more", shown.join(", "))
    } else if before.is_empty() {
        last.clone()
    } else {
        format!("{} and {last}", before.join(", "))
    })
}

// ---- Whether it can be had ------------------------------------------------------------------------

/// Whether files can download when they are opened.
#[must_use]
pub fn possible(answer: &WhenOpened) -> bool {
    answer.result == WhenOpenedResult::Possible
}

/// [`reason`], for a place that has no command to show.
fn reason_alone(answer: &WhenOpened) -> String {
    reason(&WhenOpened {
        command: None,
        ..answer.clone()
    })
}

/// Why they can't, and what would help (DESIGN §20.2); empty when they can.
#[must_use]
pub fn reason(answer: &WhenOpened) -> String {
    let disk = || {
        answer
            .file_system
            .as_deref()
            .map(isolated)
            .unwrap_or_default()
    };
    match answer.result {
        WhenOpenedResult::Possible => String::new(),
        WhenOpenedResult::Flatpak => {
            "The Flatpak of Asya Drive can't do this: Flatpak doesn't let apps show files that aren't \
             downloaded. The .rpm and .deb packages can."
                .to_owned()
        }
        WhenOpenedResult::NoFuse if answer.command.is_some() => {
            "Needs the package fuse3, which isn't on this computer. Install it with this command, then \
             try again:"
                .to_owned()
        }
        WhenOpenedResult::NoFuse => {
            "Needs the package fuse3, which isn't on this computer.".to_owned()
        }
        WhenOpenedResult::NotAllowed => {
            "This computer doesn't let programs show files that aren't downloaded. Its administrator can \
             allow it."
                .to_owned()
        }
        WhenOpenedResult::FileSystem if answer.file_system.is_some() => format!(
            "This disk ({}) can't hold files that aren't downloaded. Choose a folder on another disk.",
            disk()
        ),
        WhenOpenedResult::FileSystem => {
            "This disk can't hold files that aren't downloaded. Choose a folder on another disk."
                .to_owned()
        }
        WhenOpenedResult::NotNtfs if answer.file_system.is_some() => format!(
            "Works only on a disk with the NTFS file system; this one has {}. Choose a folder on another \
             disk, such as C:.",
            disk()
        ),
        WhenOpenedResult::NotNtfs => {
            "Works only on a disk with the NTFS file system. Choose a folder on another disk, such as C:."
                .to_owned()
        }
        WhenOpenedResult::WindowsTooOld => "Needs Windows 10, version 1709 or newer.".to_owned(),
        WhenOpenedResult::MacBuild => {
            "This version of Asya Drive for the Mac can't do this yet.".to_owned()
        }
        WhenOpenedResult::FolderInUse => match programs(answer.programs.as_ref()) {
            Some(names) => format!(
                "{names} {} files of this folder open. {}, then try again.",
                if answer.programs.as_ref().is_some_and(|all| all.len() == 1) {
                    "has"
                } else {
                    "have"
                },
                if answer.programs.as_ref().is_some_and(|all| all.len() == 1) {
                    "Close it"
                } else {
                    "Close them"
                }
            ),
            None => {
                "A program has files of this folder open. Close it, then try again.".to_owned()
            }
        },
        WhenOpenedResult::Unknown => "This can't be used here.".to_owned(),
    }
}

/// Looking again can help: the user can do something about it without another folder.
const fn can_retry(result: WhenOpenedResult) -> bool {
    matches!(
        result,
        WhenOpenedResult::NoFuse | WhenOpenedResult::FolderInUse
    )
}

/// The choice on the Folder step. `answer` is the check's, once there is one; `needed` what everything takes;
/// `chosen` the way that is selected.
#[must_use]
pub fn choice(
    answer: Option<&WhenOpened>,
    chosen: FilesMode,
    needed: Option<u64>,
    held: bool,
) -> ChoiceView {
    let can = answer.is_none_or(possible);
    let why = answer.map(reason).unwrap_or_default();
    let everything = "Every file is downloaded now and opens without the internet.";
    ChoiceView {
        shows: true,
        when_opened: OptionView {
            title: WHEN_OPENED,
            text: if can {
                "You see all your files here, and they take almost no space until you open them. Files you \
                 haven't opened need the internet."
                    .to_owned()
            } else {
                why
            },
            selected: chosen == FilesMode::WhenOpened,
            enabled: can,
        },
        everything: OptionView {
            title: EVERYTHING,
            text: needed.map_or_else(
                || everything.to_owned(),
                |needed| format!("{everything} Needs {}.", size(needed, Rounding::Up)),
            ),
            selected: chosen != FilesMode::WhenOpened,
            enabled: true,
        },
        held,
        command: answer
            .filter(|_| !can)
            .and_then(|answer| answer.command.as_deref())
            .map(from_outside)
            .unwrap_or_default(),
        retry: if answer.is_some_and(|answer| can_retry(answer.result)) {
            Button::new("Try again", Action::CheckFolder)
        } else {
            Button::default()
        },
        details: answer
            .filter(|_| !can)
            .and_then(|answer| answer.details.as_deref())
            .map(crate::text::details_from_outside)
            .unwrap_or_default(),
        system_folder: "",
    }
}

/// What is said once an account is set up so.
#[must_use]
pub fn set_up(name: &str, place: &str, by_system: bool) -> String {
    if by_system {
        format!(
            "{name} is ready. Your files are in the sidebar of Finder and download when you open them."
        )
    } else {
        format!("{name} is ready. Files in {place} download when you open them.")
    }
}

// ---- How much is here -----------------------------------------------------------------------------

/// "12 GB on this computer · 300 GB online only"; what is not known is left out.
fn here_and_online(files: &FilesHere) -> Option<String> {
    let here = files
        .here_bytes
        .map(|bytes| format!("{} on this computer", size(bytes, Rounding::Down)));
    let online = files
        .online_bytes
        .map(|bytes| format!("{} online only", size(bytes, Rounding::Nearest)));
    let known: Vec<String> = here.into_iter().chain(online).collect();
    (!known.is_empty()).then(|| known.join(" · "))
}

/// The line of the Folder card; empty for an account that keeps everything.
#[must_use]
pub fn card_line(files: Option<&FilesHere>) -> String {
    files
        .filter(|_| when_opened(files))
        .map(|files| {
            here_and_online(files)
                .unwrap_or_else(|| "Working out what is on this computer…".to_owned())
        })
        .unwrap_or_default()
}

/// The share of the account's files that is here, 0 to 1, and in words.
#[must_use]
pub fn share(files: &FilesHere) -> Option<(f64, String)> {
    let here = files.here_bytes?;
    let all = here.saturating_add(files.online_bytes?);
    if all == 0 {
        return None;
    }
    let share = u128::from(here) * 1000 / u128::from(all);
    let share = u32::try_from(share).unwrap_or(1000);
    Some((
        f64::from(share) / 1000.0,
        format!("{} percent of {}", share / 10, size(all, Rounding::Nearest)),
    ))
}

/// The row in Settings (DESIGN §20.4): the way that holds, the line under it, and its button. `asked`: a change
/// is on its way to the background service.
#[must_use]
pub fn settings_row(files: &FilesHere, asked: bool) -> (&'static str, String, Button) {
    let change = |text: &str| Button::new(text, Action::ChangeFiles);
    if files.changing_to == Some(FilesMode::Everything) {
        let waits = match files.waits_for {
            Some(FilesWait::Offline) => {
                Some("Downloading everything waits until you're back online.")
            }
            Some(FilesWait::Paused) => Some("Downloading everything waits until you resume."),
            Some(FilesWait::SignedOut) => Some("Downloading everything waits until you sign in."),
            Some(FilesWait::Space) => {
                Some("Downloading everything waits: too little is free on this disk.")
            }
            Some(FilesWait::Unknown) | None => None,
        };
        if let Some(remaining) = still_online(files) {
            let still = format!("{} still online only", are(remaining));
            return (
                "Download when you open them",
                waits.map_or_else(|| still.clone(), |waits| format!("{still}. {waits}")),
                Button::new("Show them", Action::ShowStillOnline),
            );
        }
        let line = waits.map_or_else(
            || {
                format!(
                    "Downloading everything{}",
                    files
                        .left_bytes
                        .map(|left| format!(" · {} left", size(left, Rounding::Up)))
                        .unwrap_or_default()
                )
            },
            ToOwned::to_owned,
        );
        return (
            "Download when you open them",
            line,
            Button::new("Stop", Action::StopEverything).busy(asked),
        );
    }
    if files.changing_to.is_some() {
        return (
            "Everything on this computer",
            "Changing how files are kept…".to_owned(),
            // It stays, and with it the keyboard.
            change("Change…").busy(true),
        );
    }
    match files.files {
        FilesMode::WhenOpened => (
            "Download when you open them",
            here_and_online(files)
                .unwrap_or_else(|| "Working out what is on this computer…".to_owned()),
            change("Change…").busy(asked),
        ),
        FilesMode::Everything if possible(&files.when_opened) => (
            "Everything on this computer",
            "Every file opens without the internet.".to_owned(),
            change("Change…").busy(asked),
        ),
        // One in use now is not in use for ever: the dialog says which programs it is.
        FilesMode::Everything if files.when_opened.result == WhenOpenedResult::FolderInUse => (
            "Everything on this computer",
            "Every file opens without the internet.".to_owned(),
            change("Change…").busy(asked),
        ),
        FilesMode::Everything => (
            "Everything on this computer",
            reason_alone(&files.when_opened),
            Button::default(),
        ),
        FilesMode::Unknown => (
            "In a way this window doesn't know",
            "The background service is newer than this window.".to_owned(),
            Button::default(),
        ),
    }
}

/// How many files could not come, while everything is downloaded; `None` for none.
fn still_online(files: &FilesHere) -> Option<u64> {
    files
        .remaining_files
        .filter(|count| *count > 0 && files.changing_to == Some(FilesMode::Everything))
}

/// The second button of that row: **Stop**, beside **Show them**.
#[must_use]
pub fn stop_beside(files: &FilesHere, asked: bool) -> Button {
    if still_online(files).is_some() {
        Button::new("Stop", Action::StopEverything).busy(asked)
    } else {
        Button::default()
    }
}

/// "3 files are", "1 file is".
fn are(count: u64) -> String {
    counted(count, "file is", "files are")
}

/// The line under **Start Asya Drive when you log in** while that is off (DESIGN §20.2). `names` are the
/// accounts whose files download when they are opened, ready for a sentence.
#[must_use]
pub fn without_login(names: &[String]) -> String {
    let whose = match names {
        [] => return String::new(),
        [name] => name.clone(),
        more => format!("{} accounts", more.len()),
    };
    if HERE.file_manager.is_empty() {
        format!(
            "The {} of {whose} {} empty until you open Asya Drive.",
            if names.len() == 1 {
                "folder"
            } else {
                "folders"
            },
            if names.len() == 1 { "stays" } else { "stay" }
        )
    } else {
        format!("Online-only files of {whose} can't be opened until you open Asya Drive.")
    }
}

/// What is added about quitting (DESIGN §20.7).
pub const QUITTING: &str = "Until then, files that are online only can't be opened.";

/// What the page **Asya Drive stopped** adds (DESIGN §20.7).
#[must_use]
pub fn stopped() -> &'static str {
    if HERE.file_manager.is_empty() {
        "Until it runs again, folders whose files download when you open them look empty. Nothing was \
         deleted."
    } else {
        "Until it runs again, online-only files can't be opened."
    }
}

/// What signing out does to files that are online only, after the dialog's sentence; empty when there are none.
/// `files` is `None` while nobody can say how they are kept, and `old` says that they are figures of before.
#[must_use]
pub fn signing_out(files: Option<&FilesHere>, old: bool, place: &str, service: Service) -> String {
    let count = match files {
        // That there are none is worth nothing once it is old.
        Some(files) if when_opened(Some(files)) => {
            files.online_files.filter(|count| *count > 0 || !old)
        }
        // Everything is here for certain: nothing of it leaves.
        Some(files)
            if files.files == FilesMode::Everything && files.changing_to.is_none() && !old =>
        {
            return String::new();
        }
        // Never that nothing leaves, when that is not known.
        _ => None,
    };
    let what = match count {
        Some(0) => return String::new(),
        Some(count) => {
            let size = files
                .and_then(|files| files.online_bytes)
                .map(|bytes| format!(" ({})", size(bytes, Rounding::Nearest)))
                .unwrap_or_default();
            if count == 1 {
                format!(
                    "1 file{size} is online only. It leaves this computer and stays on {service}."
                )
            } else {
                format!(
                    "{}{size} are online only. They leave this computer and stay on {service}.",
                    n_files(count)
                )
            }
        }
        None => format!("Files that are online only leave this computer and stay on {service}."),
    };
    format!("{what} Files that are on this computer stay in {place}.")
}

// ---- Changing it ----------------------------------------------------------------------------------

/// The texts of the dialog that changes how files are kept.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChangeWords {
    /// The title.
    pub title: String,
    /// The body.
    pub body: String,
    /// The line under it.
    pub line: String,
    /// What stands in the way before anything was asked.
    pub trouble: String,
    /// The check box; empty for none.
    pub tick: String,
    /// The line under its words.
    pub tick_text: String,
    /// The action.
    pub action: &'static str,
    /// It can be pressed.
    pub can: bool,
    /// **Choose folders…** helps.
    pub folders: bool,
}

/// The question before `to`, about the folder `place` (DESIGN §20.4).
#[must_use]
pub fn change(to: FilesMode, files: &FilesHere, place: &str, service: Service) -> ChangeWords {
    if to == FilesMode::WhenOpened {
        let by_system = files.when_opened.folder_by_system == Some(true);
        return ChangeWords {
            title: "Download files only when you open them?".to_owned(),
            body: if by_system {
                format!(
                    "macOS keeps these files in a folder of its own, which you find in the sidebar of \
                     Finder. The files in {place} move there. Those that are on this computer now stay on it \
                     until you free up their space."
                )
            } else {
                format!(
                    "New files from {service} show up in {place} and download when you open them. Files \
                     that are on this computer now stay here until you free up their space."
                )
            },
            // What is here is more than what can be freed, so it is no figure for this.
            tick: files.freeable_bytes.filter(|bytes| *bytes > 0).map_or_else(
                || "Free up space now".to_owned(),
                |bytes| format!("Free up {} now", size(bytes, Rounding::Down)),
            ),
            tick_text: format!(
                "Only files that are safely on {service}. They then need the internet to open."
            ),
            action: "Change",
            can: true,
            ..ChangeWords::default()
        };
    }
    let free = files.free_bytes;
    let needed = files.online_bytes;
    let short = matches!((needed, free), (Some(needed), Some(free)) if needed > free);
    let body = match (files.online_files, needed) {
        (Some(count), Some(bytes)) => format!(
            "Asya Drive downloads all files that are online only: {}, {}. After that every file opens \
             without the internet.",
            n_files(count),
            size(bytes, Rounding::Up)
        ),
        _ => format!(
            "Asya Drive downloads all files that are online only. After that every file opens without the \
             internet. Asya Drive is still listing your {}, so the size isn't known yet.",
            service.own
        ),
    };
    ChangeWords {
        title: "Keep everything on this computer?".to_owned(),
        body,
        line: free
            .filter(|_| !short)
            .map(|free| match needed.filter(|needed| *needed > 0) {
                // Of §8.4's two limits this one: how large the disk is, nobody says here.
                Some(needed) if free.saturating_sub(needed) < LITTLE_SPACE => format!(
                    "Downloads {}, which leaves only {} free on this disk.",
                    size(needed, Rounding::Up),
                    size(free.saturating_sub(needed), Rounding::Down)
                ),
                _ => format!("{} is free on this disk.", size(free, Rounding::Down)),
            })
            .unwrap_or_default(),
        trouble: if short {
            no_space(needed, free)
        } else {
            String::new()
        },
        action: "Download everything",
        can: !short,
        folders: short,
        ..ChangeWords::default()
    }
}

/// "Not enough space: 40 GB to download, 12 GB free."
fn no_space(needed: Option<u64>, free: Option<u64>) -> String {
    match (needed, free) {
        (Some(needed), Some(free)) => format!(
            "Not enough space: {} to download, {} free.",
            size(needed, Rounding::Up),
            size(free, Rounding::Down)
        ),
        _ => "Not enough space on this disk. Nothing was changed.".to_owned(),
    }
}

/// Why the change was not made, and whether **Try again** helps; `None` when it was taken.
#[must_use]
pub fn not_changed(answer: &ChangeFilesAnswer) -> Option<(String, bool)> {
    Some(match answer.result {
        ChangeFilesResult::Ok => return None,
        ChangeFilesResult::InUse => (
            programs(answer.programs.as_ref()).map_or_else(
                || {
                    "A program has files of this folder open. Close it first. Nothing was changed."
                        .to_owned()
                },
                |names| {
                    format!(
                        "Close these programs first, they have files of this folder open: {names}. \
                         Nothing was changed."
                    )
                },
            ),
            true,
        ),
        ChangeFilesResult::NotPossible => (
            answer
                .when_opened
                .as_ref()
                .filter(|answer| !possible(answer))
                .map_or_else(|| "This can't be used here.".to_owned(), reason),
            answer
                .when_opened
                .as_ref()
                .is_some_and(|answer| can_retry(answer.result)),
        ),
        // There may be room by the next try, and the background service looks again.
        ChangeFilesResult::NoSpace => (no_space(answer.needed_bytes, answer.free_bytes), true),
        ChangeFilesResult::UploadsWaiting => (
            match answer.uploads_waiting {
                Some(1) => "1 change hasn't been uploaded yet. Try again once it is.".to_owned(),
                Some(count) => format!(
                    "{} changes haven't been uploaded yet. Try again once they are.",
                    thousands(count)
                ),
                None => {
                    "Some changes haven't been uploaded yet. Try again once they are.".to_owned()
                }
            },
            true,
        ),
        // The dialog names the one that is free now.
        ChangeFilesResult::PlaceRefused => (
            "The files can't go there any more. Look at the place and try again. Nothing was changed."
                .to_owned(),
            true,
        ),
        ChangeFilesResult::Failed => (
            "Asya Drive couldn't change this. Your files are as they were.".to_owned(),
            true,
        ),
        ChangeFilesResult::Unknown => (NOT_TOLD.to_owned(), true),
    })
}

/// The same for a toast, which shows no command.
#[must_use]
pub fn not_changed_alone(mut answer: ChangeFilesAnswer) -> Option<String> {
    if let Some(when_opened) = &mut answer.when_opened {
        when_opened.command = None;
    }
    not_changed(&answer).map(|(text, _)| text)
}

/// A change to `to` that was taken ended without holding.
#[must_use]
pub fn change_ended(to: FilesMode, name: &str) -> String {
    if to == FilesMode::Everything {
        format!(
            "Downloading everything ended early. Files of {name} still download when you open them."
        )
    } else {
        format!("Asya Drive couldn't change how files of {name} are kept. They are as they were.")
    }
}

// ---- The page -------------------------------------------------------------------------------------

/// The last part of a path, and the folder it is in.
fn parts(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((folder, name)) => (folder, name),
        None => ("", path),
    }
}

/// The name of `path` in a sentence.
#[must_use]
pub fn name_of(path: &str) -> String {
    isolated(parts(path).1)
}

/// The row of something that is always kept.
#[must_use]
pub fn kept_row(kept: &AlwaysKept) -> KeptRow {
    let (folder, name) = parts(&kept.path);
    let place = if folder.is_empty() {
        "at the top level".to_owned()
    } else {
        format!("in {}", isolated(folder))
    };
    let bytes = kept.bytes.map(|bytes| size(bytes, Rounding::Nearest));
    let state = if let Some(count) = kept.online_only_files.filter(|count| *count > 0) {
        format!(
            "{} in it {} online only",
            n_files(count),
            if count == 1 { "is" } else { "are" }
        )
    } else {
        match (kept.left_bytes, kept.waits_for) {
            (Some(0), _) => "On this computer".to_owned(),
            (_, Some(FilesWait::Space)) => "Waits for space".to_owned(),
            (_, Some(FilesWait::Offline)) => "Waits until you're online".to_owned(),
            (_, Some(FilesWait::Paused)) => "Waits until you resume".to_owned(),
            (_, Some(FilesWait::SignedOut)) => "Waits until you sign in".to_owned(),
            (Some(left), _) => format!("{} left", size(left, Rounding::Up)),
            (None, _) => String::new(),
        }
    };
    let figure = bytes
        .into_iter()
        .chain((!state.is_empty()).then_some(state))
        .collect::<Vec<_>>()
        .join(" · ");
    let title = from_outside(name);
    KeptRow {
        spoken: [isolated(name), place.clone(), figure.clone()]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", "),
        stop: format!("Stop always keeping {}", isolated(name)),
        icon: if kept.folder { "folder" } else { "file" },
        key: kept.path.clone(),
        name: title,
        place,
        figure,
    }
}

/// The sentence under "Everything that isn't always kept", and whether there is anything to free.
#[must_use]
pub fn freeable(files: &FilesHere) -> (String, bool) {
    match files.freeable_bytes {
        Some(0) => ("Nothing to free up".to_owned(), false),
        Some(bytes) => (
            format!("{} can be freed", size(bytes, Rounding::Down)),
            true,
        ),
        // Not known is not nothing.
        None => (String::new(), true),
    }
}

/// The last line of the page: the same can be done in the system's own file manager.
#[must_use]
pub fn elsewhere() -> &'static str {
    match HERE.file_manager {
        "Explorer" => {
            "You can also right-click a file in Explorer and choose Always keep on this device or Free up \
             space."
        }
        "Finder" => "You can also right-click a file in Finder.",
        _ => "",
    }
}

/// What the user wants of files that were chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Wish {
    /// Always keep them.
    Keep,
    /// Free their space.
    Free,
}

/// Why something was not taken. `name` is what the user chose; `place` the account's folder.
fn refused(
    wish: Wish,
    why: PathRefusal,
    covered_by: Option<&str>,
    name: &str,
    place: &str,
) -> String {
    match (why, wish) {
        (PathRefusal::Outside, _) => format!("Choose files inside {place}."),
        (PathRefusal::NotSynced, _) => {
            format!("{name} doesn't sync, so it is always on this computer.")
        }
        (PathRefusal::CoveredBy, Wish::Keep) => format!(
            "{name} is in {}, which is always kept already.",
            covered_by.map_or_else(|| "a folder".to_owned(), name_of)
        ),
        (PathRefusal::CoveredBy, Wish::Free) => format!(
            "{name} is in {}, which is always kept. Stop always keeping it first.",
            covered_by.map_or_else(|| "a folder".to_owned(), name_of)
        ),
        (PathRefusal::AlwaysKept, Wish::Keep) => {
            format!("{name} is always kept on this computer already.")
        }
        (PathRefusal::AlwaysKept, Wish::Free) => {
            format!("{name} is always kept. Stop always keeping it first.")
        }
        (PathRefusal::NotFound, _) => format!("{name} isn't there any more."),
        (PathRefusal::Unknown, _) => format!("Asya Drive can't do that with {name}."),
    }
}

/// What is said of the paths that were not taken; `None` when all were. `names` are those of the call, ready
/// for a sentence, in its order.
#[must_use]
pub fn refusals(wish: Wish, answer: &FilesAnswer, names: &[String], place: &str) -> Option<String> {
    let first = answer.refused.first()?;
    let name = usize::try_from(first.index)
        .ok()
        .and_then(|index| names.get(index))
        .map_or("This", String::as_str);
    let why = refused(wish, first.reason, first.covered_by.as_deref(), name, place);
    let others = answer.refused_count.saturating_sub(1);
    Some(if others == 0 {
        why
    } else {
        format!(
            "{why} {} more {} taken either.",
            thousands(others),
            if others == 1 { "wasn't" } else { "weren't" }
        )
    })
}

/// "{name} is always kept on this computer now". `name` is that of the only one.
#[must_use]
pub fn kept(name: Option<&str>, count: usize, later: bool) -> String {
    let start = if later {
        " Its download starts when you're back online."
    } else {
        ""
    };
    match name {
        Some(name) => format!("{name} is always kept on this computer now.{start}"),
        None => format!(
            "{} items are always kept on this computer now.{}",
            thousands(u64::try_from(count).unwrap_or(u64::MAX)),
            if later {
                " Their download starts when you're back online."
            } else {
                ""
            }
        ),
    }
}

/// That the disk has no room for what is to be kept.
#[must_use]
pub fn no_room(answer: &FilesAnswer) -> String {
    no_space(answer.bytes, answer.free_bytes)
}

/// The toast while space waits to be freed.
#[must_use]
pub fn freeing(bytes: Option<u64>) -> String {
    bytes.map_or_else(
        || "Freeing up space".to_owned(),
        |bytes| format!("Freeing up {}", size(bytes, Rounding::Down)),
    )
}

/// How freeing space ended, and whether **Why?** has something to say; `None` while it hasn't, and when the
/// user took it back.
#[must_use]
pub fn freed(end: &FreedUp, service: Service) -> Option<(String, bool)> {
    let freed = size(end.freed_bytes, Rounding::Down);
    let stayed = format!("{} stayed on this computer.", n_files(end.stayed));
    let why = !end.files.is_empty();
    Some(match end.result {
        FreedUpResult::Waiting | FreedUpResult::UnderWay | FreedUpResult::Cancelled => return None,
        FreedUpResult::Done if end.stayed == 0 && end.freed_bytes == 0 => {
            ("There was nothing to free up.".to_owned(), false)
        }
        FreedUpResult::Done if end.stayed == 0 => (format!("Freed up {freed}"), false),
        FreedUpResult::Done if end.freed_bytes == 0 => {
            (format!("Nothing was freed. {stayed}"), why)
        }
        FreedUpResult::Done => (format!("Freed up {freed}. {stayed}"), why),
        FreedUpResult::Unreachable if end.freed_bytes == 0 => (
            format!(
                "Nothing was freed: Asya Drive first checks that {service} has each file, and can't reach \
                 it now."
            ),
            false,
        ),
        FreedUpResult::Unreachable => (
            format!(
                "Freed up {freed}. The rest stayed: Asya Drive first checks that {service} has each file, \
                 and can't reach it now."
            ),
            false,
        ),
        FreedUpResult::Failed if end.freed_bytes == 0 => (
            "Nothing was freed: something on this computer failed.".to_owned(),
            false,
        ),
        FreedUpResult::Failed => (
            format!(
                "Freed up {freed}. Then something on this computer failed, and the rest stayed."
            ),
            false,
        ),
        FreedUpResult::Unknown => (
            "Asya Drive can't tell how much space was freed.".to_owned(),
            false,
        ),
    })
}

/// A file that stayed, and why.
#[must_use]
pub fn stayed(file: &StayedFile, service: Service) -> StayedRow {
    let why = match file.reason {
        StayedReason::Open => "Open in a program".to_owned(),
        StayedReason::NotUploaded => "Changed, and not uploaded yet".to_owned(),
        StayedReason::AlwaysKept => "Always kept".to_owned(),
        StayedReason::Different => format!("Different from the one on {service}"),
        StayedReason::NotSynced => "Doesn't sync".to_owned(),
        StayedReason::NotProven => {
            format!("{} doesn't say whether it is the same", service.start)
        }
        StayedReason::Unknown => "Asya Drive can't say why".to_owned(),
    };
    StayedRow {
        name: from_outside(&file.path),
        spoken: format!("{}, {why}", isolated(&file.path)),
        why,
    }
}

/// What is online only, on the page "Files on this computer"; empty while only that is not known.
#[must_use]
pub fn online(here: &FilesHere) -> String {
    match here.online_bytes {
        Some(0) => "Nothing is online only.".to_owned(),
        Some(bytes) => format!(
            "{} is online only. That saves this space on your disk.",
            size(bytes, Rounding::Nearest)
        ),
        None if here.here_bytes.is_none() => "Working out what is on this computer…".to_owned(),
        None => String::new(),
    }
}

// ---- Files that could not be opened ---------------------------------------------------------------

/// The banner of the files that could not be opened (DESIGN §20.7); `None` when there are none.
#[must_use]
pub fn not_opened(
    told: &FilesNotOpened,
    account: &str,
    service: Service,
    clock: &dyn Clock,
) -> Option<BannerView> {
    if told.count == 0 {
        return None;
    }
    let company = service.company_start;
    let name = told
        .name
        .as_deref()
        .map_or_else(|| "A file".to_owned(), isolated);
    let reason = told.reason.unwrap_or(NotOpenedReason::Failed);
    let (title, body) = match reason {
        NotOpenedReason::Offline => (
            format!("{name} needs the internet"),
            "It isn't on this computer yet. It opens when you're back online.".to_owned(),
        ),
        NotOpenedReason::NoSpace => (
            format!("Not enough space to open {name}"),
            match (told.size_bytes, told.free_bytes) {
                (Some(needed), Some(free)) => format!(
                    "It needs {}, and {} is free on this disk.",
                    size(needed, Rounding::Up),
                    size(free, Rounding::Down)
                ),
                _ => "Too little is free on this disk.".to_owned(),
            },
        ),
        NotOpenedReason::SignedOut => (
            format!("Sign in to open {name}"),
            format!("It isn't on this computer yet, and Asya Drive isn't signed in to {account}."),
        ),
        NotOpenedReason::PasswordStore => (
            format!("{name} couldn't be opened"),
            format!(
                "Asya Drive can't reach {}, which it needs to download it.",
                HERE.store
            ),
        ),
        NotOpenedReason::Throttled => (
            format!("{name} couldn't be downloaded yet"),
            format!(
                "{company} asked Asya Drive to wait. Try again {}.",
                told.retry_at.map_or_else(
                    || "in a few minutes".to_owned(),
                    |at| when_wait_ends(at, clock)
                )
            ),
        ),
        NotOpenedReason::Failed => (
            format!("{name} couldn't be downloaded"),
            format!(
                "{} didn't answer. The file is still there; try to open it again.",
                service.start
            ),
        ),
        NotOpenedReason::Gone => (
            format!("{name} is no longer on {service}"),
            "It was deleted or moved there. It leaves this folder in a moment.".to_owned(),
        ),
        NotOpenedReason::Changed => (
            format!("{name} was just changed on {service}"),
            "Open it again to get the new version.".to_owned(),
        ),
        NotOpenedReason::NoPermission => (
            format!("You can't download {name}"),
            format!("Its owner doesn't allow it. You can open it on {service}'s website."),
        ),
        NotOpenedReason::Malware => (
            format!("{name} wasn't downloaded"),
            format!("{company} says it holds {}.", service.malware),
        ),
        NotOpenedReason::Incomplete => (
            format!("{name} couldn't be downloaded"),
            format!(
                "What {service} sent isn't the whole file, so Asya Drive didn't keep it. Try again later."
            ),
        ),
        NotOpenedReason::Disk => (
            format!("{name} couldn't be opened"),
            format!("Asya Drive couldn't write to this disk. The file is still on {service}."),
        ),
    };
    let text = if told.count == 1 {
        format!("{title}. {body}")
    } else {
        // The body says "it": the file it is about is named.
        format!(
            "{} couldn't be opened. The last one was {name}. {body}",
            n_files(told.count)
        )
    };
    Some(BannerView {
        tone: Tone::Warning,
        icon: "triangle-exclamation-point",
        text,
        command: String::new(),
        button: Button::new("Dismiss", Action::DismissNotOpened),
        first: match reason {
            NotOpenedReason::NoSpace => Button::new(FREE_UP, Action::ManageFiles),
            NotOpenedReason::SignedOut => Button::new("Sign in", Action::SignIn),
            _ => Button::default(),
        },
    })
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
