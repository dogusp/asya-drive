//! The words of the safety stop (DESIGN §6): what would go and from where, how much of it, the
//! answers, and what is said when an answer did not count. Pure functions, as [`super::words`].
//!
//! A stop has a side, the one the files disappeared on. What an answer does is on the other one:
//! files deleted on this computer would be deleted on the drive, and the other way round. Every
//! sentence and button names it.

use asya_drive_ipc::types::{SafetyStop, StopChoice, StopFile, StopReason, StopSide};

use super::{
    format::{Rounding, size, thousands},
    issues,
    service::Service,
    states::counted,
    system::HERE,
    view::{Action, Button, ListRow, RowKind, StopCard},
};
use crate::text::{from_outside, isolated};

/// The stop on the page is another one than the one before.
pub const CHANGED: &str = "The list changed. Look at it again.";

/// Another stop, after the first was answered.
pub const ONE_MORE: &str = "One more to look at.";

/// The answer could not be carried out.
pub const NOT_DONE: &str = "Nothing was changed. Try again.";

/// The background service does not take this answer any more.
pub const NOT_OFFERED: &str = "This answer isn't possible any more. Nothing was changed.";

/// The background service is newer and answered what this window does not know.
pub const UNCLEAR: &str =
    "Asya Drive can't tell what became of your answer. Look at the list again before you go on.";

/// An answer did not count, and the next stop was answered meanwhile.
pub const EARLIER_NOT_DONE: &str =
    "Your earlier answer wasn't carried out. What is left to decide comes back here.";

/// The same when nobody can say whether it was.
pub const EARLIER_UNCLEAR: &str = "Asya Drive can't tell what became of your earlier answer.";

/// The answer was taken, and what it asks for is not done yet.
pub const UNDER_WAY: &str = "Your answer is being carried out.";

/// The stop left the list without an answer from this window: it has ended, or nothing syncs the account now,
/// as after a pause, and it comes back when something does.
pub const ENDED: &str =
    "Syncing doesn't wait for this answer now. If it is still needed, Asya Drive asks again.";

/// The answers, with the names QML knows them by.
const CHOICES: [(StopChoice, &str); 3] = [
    (StopChoice::BringBack, "bringBack"),
    (StopChoice::KeepHere, "keepHere"),
    (StopChoice::ApplyDeletions, "applyDeletions"),
];

/// The answer QML names.
#[must_use]
pub fn choice_from(name: &str) -> Option<StopChoice> {
    CHOICES
        .iter()
        .find(|(_, known)| *known == name)
        .map(|(choice, _)| *choice)
}

/// Whether the drive answered as if it had been emptied: looking again helps more than an answer.
fn looks_empty(stop: &SafetyStop) -> bool {
    stop.reason == StopReason::LooksEmpty && stop.side != StopSide::Local
}

/// Whether the background service takes `choice`, and this version can say what it does: for that
/// it has to know which side the files are gone from.
#[must_use]
pub fn takes(stop: &SafetyStop, choice: StopChoice) -> bool {
    stop.side != StopSide::Unknown
        && choice != StopChoice::Unknown
        && stop.choices.contains(&choice)
}

fn files(count: u64) -> String {
    counted(count, "file", "files")
}

/// What looks empty, and what is uploaded to: the service, or the library, as a site has several.
fn there(service: Service) -> &'static str {
    if service.is_library {
        service.drive
    } else {
        service.name
    }
}

/// The title of the page.
#[must_use]
pub fn title(stop: &SafetyStop, service: Service) -> String {
    if looks_empty(stop) {
        format!("Syncing stopped: {} suddenly looks empty", there(service))
    } else {
        "Syncing stopped to keep your files safe".to_owned()
    }
}

/// What happened, and that nothing was deleted.
#[must_use]
pub fn body(stop: &SafetyStop, service: Service) -> String {
    if looks_empty(stop) {
        return format!(
            "{} answered as if your files were gone. That is usually a passing fault there, \
             so Asya Drive deleted nothing on this computer and checks again every few minutes.{}",
            service.start,
            online(stop)
        );
    }
    let (from, spared) = match stop.side {
        StopSide::Local => (
            "on this computer".to_owned(),
            format!("nothing on {service}"),
        ),
        StopSide::Remote => (
            format!("from {}", there(service)),
            "nothing on this computer".to_owned(),
        ),
        StopSide::Unknown => ("on one side".to_owned(), "nothing".to_owned()),
    };
    let most = stop
        .main_folder
        .as_deref()
        .filter(|_| stop.count > 1)
        .map(|folder| format!(", most of them from {}", isolated(folder)))
        .unwrap_or_default();
    // The share is rounded down.
    let share = if stop.percent == 0 {
        "less than 1%".to_owned()
    } else {
        format!("{}%", stop.percent)
    };
    if service.is_library {
        let why = match stop.side {
            StopSide::Local => format!(
                "That is {share} of the files in this library's folder. Deleting them in the library would delete \
                 them for everyone who uses this site, so"
            ),
            StopSide::Remote => {
                "Somebody may have deleted them, or you may no longer see them.".to_owned()
            }
            StopSide::Unknown => format!("That is {share} of its files, far more than usual, so"),
        };
        return format!(
            "{} disappeared {from}{most}. {why} Asya Drive deleted {spared} and is waiting for you.{}",
            files(stop.count),
            online(stop)
        );
    }
    format!(
        "{} disappeared {from}{most}. That is {share} of your synced files, far more than usual, so \
         Asya Drive deleted {spared} and is waiting for you.{}",
        files(stop.count),
        online(stop)
    )
}

/// How many of the files this computer has nothing of (DESIGN §20.7), after a space; empty for none, and
/// when nobody can say.
fn online(stop: &SafetyStop) -> String {
    match stop.online_only.unwrap_or(0) {
        0 => String::new(),
        1 => " 1 of them is online only: nothing of it is on this computer.".to_owned(),
        n => format!(
            " {} of them are online only: nothing of them is on this computer.",
            thousands(n)
        ),
    }
}

/// The title and what happened while the answer to the stop is carried out: nothing is asked any more.
#[must_use]
pub fn under_way(stop: &SafetyStop, service: Service) -> [String; 2] {
    let from = match stop.side {
        StopSide::Local => " on this computer".to_owned(),
        StopSide::Remote => format!(" from {}", there(service)),
        StopSide::Unknown => String::new(),
    };
    [
        "Your answer is being carried out".to_owned(),
        format!(
            "It is about the {} that disappeared{from}. If {service} can't be reached now, it goes on as soon \
             as it can.",
            files(stop.count)
        ),
    ]
}

/// The answers the background service takes, the recommended one first.
#[must_use]
pub fn cards(stop: &SafetyStop, answering: Option<StopChoice>, service: Service) -> Vec<StopCard> {
    stop.choices
        .iter()
        .filter(|choice| takes(stop, **choice))
        .filter_map(|choice| CHOICES.iter().find(|(known, _)| known == choice))
        .enumerate()
        .map(|(place, (choice, name))| {
            let [title, text, button] = card(stop, *choice, service);
            StopCard {
                choice: name,
                title,
                text,
                button: issues::named(&button).busy(answering == Some(*choice)),
                // Deleting is never recommended, and for a drive that looks empty looking again is. In a library
                // somebody else's deletion is an ordinary thing: uploading all of it again may be as wrong.
                recommended: place == 0
                    && !(service.is_library && stop.side != StopSide::Local)
                    && *choice != StopChoice::ApplyDeletions
                    && !looks_empty(stop),
            }
        })
        .collect()
}

/// The title, the text and the button of an answer.
fn card(stop: &SafetyStop, choice: StopChoice, service: Service) -> [String; 3] {
    if let Some(card) = library_card(stop, choice, service) {
        return card;
    }
    let n = files(stop.count);
    let one = stop.count == 1;
    let them = if one { "it" } else { "them" };
    let they_were = if one { "it was" } else { "they were" };
    let they_go = if one { "It goes" } else { "They go" };
    match (choice, stop.side) {
        (StopChoice::KeepHere, _) => [
            format!("Keep {them} on this computer"),
            format!(
                "The {n} {} here and no longer {}. Choose this if {they_were} deleted by mistake or \
                 on another device.",
                if one { "stays" } else { "stay" },
                if one { "syncs" } else { "sync" }
            ),
            format!("Keep {n}"),
        ],
        (StopChoice::BringBack, StopSide::Local) => [
            format!("Bring {them} back"),
            format!(
                "Download the {n} from {} into this folder again. Choose this if you did not \
                 mean to delete {them}, or a disk was not mounted.",
                there(service)
            ),
            format!("Download {n}"),
        ],
        (StopChoice::BringBack, _) if looks_empty(stop) => [
            format!("Upload {them} again"),
            format!(
                "Only if you know that {service} was emptied. The {n} on this computer {} uploaded \
                 to {service} again.",
                if one { "is" } else { "are" }
            ),
            format!("Upload {n}"),
        ],
        (StopChoice::BringBack, _) => [
            format!("Bring {them} back"),
            format!(
                "Upload the {n} from this computer to {service} again. Choose this if {they_were} \
                 deleted by mistake or on another device."
            ),
            format!("Upload {n}"),
        ],
        (_, StopSide::Local) => [
            format!("Delete {them} on {service} too"),
            format!(
                "{they_go} to {}, {}. Choose this if you removed {them} on purpose.",
                service.bin,
                stop.retention_days.map_or_else(
                    || "which keeps things for a while".to_owned(),
                    |days| format!(
                        "which keeps things for {}{}",
                        service.keeps,
                        counted(u64::from(days), "day", "days")
                    )
                )
            ),
            service.move_to_bin.to_owned(),
        ],
        (_, _) => [
            format!("Delete {them} on this computer too"),
            format!(
                "{they_go} to {}. Choose this if you removed {them} on purpose.",
                HERE.trash_here
            ),
            service.move_to_trash.to_owned(),
        ],
    }
}

/// The answers that concern everyone who uses a library's site (DESIGN §22.10).
fn library_card(stop: &SafetyStop, choice: StopChoice, service: Service) -> Option<[String; 3]> {
    if !service.is_library {
        return None;
    }
    let n = files(stop.count);
    let (them, begins, if_deleted) = if stop.count == 1 {
        ("it", "It", "it was")
    } else {
        ("them", "They", "they were")
    };
    let goes = if stop.count == 1 { "goes" } else { "go" };
    match (choice, stop.side) {
        (StopChoice::BringBack, StopSide::Local) => None,
        (StopChoice::BringBack, _) => Some([
            format!("Keep {them} and upload {them} again"),
            format!(
                "Everyone who uses this site gets {them} back. Choose this {}.",
                if looks_empty(stop) {
                    "only if you know that the library was emptied by mistake".to_owned()
                } else {
                    format!("if {if_deleted} deleted by mistake")
                }
            ),
            format!("Upload {n}"),
        ]),
        (StopChoice::ApplyDeletions, StopSide::Local) => Some([
            format!("Delete {them} for everyone who uses this site"),
            format!(
                "{begins} {goes} to {}{}. Choose this only if you removed {them} on purpose and nobody needs {them}.",
                service.bin,
                stop.retention_days
                    .map(|days| format!(
                        ", where {} can be restored for {}{}",
                        begins.to_lowercase(),
                        service.keeps,
                        counted(u64::from(days), "day", "days")
                    ))
                    .unwrap_or_default()
            ),
            "Delete for everyone…".to_owned(),
        ]),
        _ => None,
    }
}

/// Whether `choice` deletes what other people use too, so it is asked once more (DESIGN §22.10).
#[must_use]
pub fn deletes_for_others(stop: &SafetyStop, choice: StopChoice, service: Service) -> bool {
    service.is_library && choice == StopChoice::ApplyDeletions && stop.side == StopSide::Local
}

/// What stands over the first files: where they would be deleted.
#[must_use]
pub fn list_title(stop: &SafetyStop, service: Service) -> String {
    match stop.side {
        StopSide::Local if service.is_library => {
            "Files that would be deleted for everyone who uses this site".to_owned()
        }
        StopSide::Local => format!("Files that would be deleted on {service}"),
        StopSide::Remote => "Files that would be deleted on this computer".to_owned(),
        StopSide::Unknown => "Files that would be deleted".to_owned(),
    }
}

/// The sentence over all the files.
#[must_use]
pub fn list_body(stop: &SafetyStop, service: Service) -> String {
    let place = match stop.side {
        StopSide::Local => format!("from {}", there(service)),
        StopSide::Remote => "from this computer".to_owned(),
        StopSide::Unknown => "on the other side".to_owned(),
    };
    format!(
        "{} would be deleted {place}. Nothing is deleted until you decide.",
        files(stop.count)
    )
}

/// The footnote: when Asya Drive stops.
#[must_use]
pub fn foot(stop: &SafetyStop, service: Service) -> String {
    if looks_empty(stop) {
        format!(
            "Asya Drive always stops when {} suddenly looks empty. Esc goes back, nothing \
             changes.",
            there(service)
        )
    } else {
        format!(
            "Asya Drive stops when one sync would delete more than {}% of your synced files or more \
             than {}. Esc goes back, nothing changes.",
            stop.limit_percent,
            files(stop.limit_files)
        )
    }
}

/// **Check again**, where looking again can help: the drive looks empty, or there is no answer this
/// version can give.
#[must_use]
pub fn check(stop: &SafetyStop, checking: bool) -> Button {
    let answers = stop.choices.iter().any(|choice| takes(stop, *choice));
    if answers && !looks_empty(stop) {
        return Button::default();
    }
    let text = if checking {
        "Checking…"
    } else {
        "Check again"
    };
    Button::new(text, Action::CheckNow).busy(checking)
}

/// **Review all**, when the page does not show every file.
#[must_use]
pub fn all(stop: &SafetyStop, shown: usize) -> Button {
    if u64::try_from(shown).is_ok_and(|shown| shown >= stop.count) {
        Button::default()
    } else {
        Button::new(
            &format!("Review all {}", thousands(stop.count)),
            Action::ReviewStopFiles,
        )
    }
}

/// What is said once an answer holds.
#[must_use]
pub fn answered(stop: &SafetyStop, choice: StopChoice, service: Service) -> String {
    let n = files(stop.count);
    let one = stop.count == 1;
    let goes = if one { "goes" } else { "go" };
    match (choice, stop.side) {
        (StopChoice::KeepHere, _) => {
            format!(
                "{n} {} on this computer",
                if one { "stays" } else { "stay" }
            )
        }
        (StopChoice::BringBack, StopSide::Local) => format!("Downloading {n} again"),
        (StopChoice::BringBack, _) => format!("Uploading {n} again"),
        (_, StopSide::Local) => format!("{n} {goes} to {}", service.bin),
        (_, _) => format!("{n} {goes} to {}", service.trash),
    }
}

/// The row of a file that would be deleted.
#[must_use]
pub fn file_row(file: &StopFile) -> ListRow {
    let action = issues::folder(&file.folder);
    let figure = file
        .size
        .map(|bytes| size(bytes, Rounding::Nearest))
        .into_iter()
        .chain((file.online_only == Some(true)).then(|| "online only".to_owned()))
        .collect::<Vec<_>>()
        .join(" · ");
    let mut spoken = format!("{}, {action}", isolated(&file.name));
    if !figure.is_empty() {
        spoken.push_str(", ");
        spoken.push_str(&figure);
    }
    ListRow {
        key: format!("{}/{}", file.folder, file.name),
        kind: RowKind::StopFile,
        title: from_outside(&file.name),
        action,
        figure,
        spoken,
        ..ListRow::default()
    }
}

#[cfg(test)]
#[path = "stops_tests.rs"]
mod tests;
