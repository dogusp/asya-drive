//! The words of the files that changed in two places: the page of conflicts (DESIGN §10), its banner
//! (§5.3), and what is said once the user has chosen. Pure functions, as [`super::words`].

use asya_drive_ipc::types::{
    Conflict, ConflictResult, ConflictTrouble, ConflictVersion, KeptVersion, LeavingWait,
};

use super::{
    format::{Clock, Rounding, moment, size, thousands},
    service::Service,
    states::counted,
    system::HERE,
    view::{
        Action, BannerView, Button, ConflictView, Line, ListRow, Look, RowKind, Tone, VersionView,
    },
};
use crate::text::{from_outside, isolated};

/// What is said of a choice that is about versions the user did not see.
const CHANGED: &str = "This file changed since it was listed. Look at it again.";

/// How a conflict stands besides what the background service says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Stands {
    /// The user can choose.
    #[default]
    Open,
    /// This button was pressed, and the background service has not answered.
    Sending(Action),
    /// This version is to be kept alone, unless the user takes that back.
    Keeps(KeptVersion),
    /// **Keep both for all** is being done: no choice on a single card until then.
    Held,
}

/// "2 files changed in two places".
fn changed_twice(count: u64) -> String {
    format!("{} changed in two places", counted(count, "file", "files"))
}

/// The banner of the account's page, and the words of its link.
#[must_use]
pub fn banner(count: u64) -> (BannerView, String) {
    let text = changed_twice(count);
    let banner = BannerView {
        tone: Tone::Accent,
        icon: "files",
        text: format!("{text}. Both copies were kept."),
        command: String::new(),
        button: Button::new("Review", Action::ReviewConflicts),
        first: Button::default(),
    };
    (banner, text)
}

/// Until when something waits, as the end of a sentence.
const fn until(waits_for: Option<LeavingWait>) -> &'static str {
    match waits_for {
        Some(LeavingWait::Offline) => " once you're back online",
        Some(LeavingWait::Paused) => " once you resume",
        Some(LeavingWait::SignedOut) => " once you sign in",
        Some(LeavingWait::Quota) => " once there is space again",
        Some(LeavingWait::Trash) => " once the trash can be used",
        Some(LeavingWait::StopAnswer) => " once your answer to the safety stop is carried out",
        Some(LeavingWait::Unknown) | None => "",
    }
}

/// The sentence under the page's title. `waits_for` is what keeps a choice from being done at once.
#[must_use]
pub fn body(waits_for: Option<LeavingWait>) -> String {
    let text = "These files changed in two places. Both copies were kept; choose one only if you want \
                to.";
    match until(waits_for) {
        "" => text.to_owned(),
        until => format!("{text} What you choose is done{until}."),
    }
}

/// One of the versions inside a sentence.
fn the_version(kept: KeptVersion, service: Service) -> String {
    match kept {
        KeptVersion::Local => "this computer's version".to_owned(),
        // The name of a service this window does not know is no name of a version.
        _ if !service.is_known => format!("the version on {service}"),
        KeptVersion::Remote | KeptVersion::Unknown => format!("the {service} version"),
    }
}

/// Where the version that is not kept goes. One that was uploaded is on the drive as well.
fn goes_to(uploaded: bool, service: Service) -> String {
    if uploaded {
        format!("{} and {}", service.trash, service.bin)
    } else {
        service.trash.to_owned()
    }
}

/// "The other copy is going to the trash."
fn other_copy(uploaded: bool, waits_for: Option<LeavingWait>, service: Service) -> String {
    let place = goes_to(uploaded, service);
    match until(waits_for) {
        "" => format!("The other copy is going to {place}."),
        until => format!("The other copy goes to {place}{until}."),
    }
}

/// Where the other version goes when `keep` is the one that stays.
fn other_goes(
    keep: KeptVersion,
    uploaded: bool,
    waits_for: Option<LeavingWait>,
    service: Service,
) -> String {
    if keep != KeptVersion::Local || !uploaded {
        return other_copy(uploaded, waits_for, service);
    }
    // What goes to the bin of the drive is the second copy of the version that stays. The drive's own is an
    // earlier version of the file there: nobody finds it in the bin.
    let drives = match the_version(KeptVersion::Remote, service).strip_prefix("the ") {
        Some(version) => format!("The {version}"),
        None => "The other version".to_owned(),
    };
    let trash = service.trash;
    match until(waits_for) {
        "" => format!(
            "{drives} is going to {trash}, and stays on {service} as an earlier version of the file."
        ),
        until => format!(
            "{drives} goes to {trash}{until}, and stays on {service} as an earlier version of the file."
        ),
    }
}

/// The toast of **Keep only this**.
#[must_use]
pub fn kept(
    keep: KeptVersion,
    uploaded: bool,
    waits_for: Option<LeavingWait>,
    service: Service,
) -> String {
    let name = if keep == KeptVersion::Local {
        " under the original name"
    } else {
        ""
    };
    format!(
        "Kept {}{name}. {}",
        the_version(keep, service),
        other_goes(keep, uploaded, waits_for, service)
    )
}

/// The toast of **Keep both**.
#[must_use]
pub fn kept_both(name: &str) -> String {
    format!("Kept both copies of {}.", isolated(name))
}

/// The toast of **Keep both for all**, for as many as the background service says.
#[must_use]
pub fn marked(count: u64) -> String {
    if count == 0 {
        return "Nothing was left to mark: both copies of every file are kept.".to_owned();
    }
    format!(
        "Marked {} as reviewed.",
        counted(count, "conflict", "conflicts")
    )
}

/// **Keep both for all** was given up while the list was still being read.
pub const NOT_MARKED: &str = "Keep both for all wasn't finished, so nothing was marked as reviewed. Both \
                              copies of every file are kept.";

/// Why nothing was done, when that is not said on the card.
#[must_use]
pub fn refused(result: ConflictResult, service: Service) -> String {
    match result {
        ConflictResult::Changed => format!("{CHANGED} Nothing was changed."),
        ConflictResult::NotOffered => format!(
            "Nothing was changed: this {} only downloads, and this would change {}.",
            service.unit, service.drive
        ),
        ConflictResult::UnderWay => {
            "The version you chose before is already being kept, so this can't be \
                                     changed any more."
                .to_owned()
        }
        ConflictResult::FolderProblem => {
            format!(
                "Nothing was changed: the {}'s folder can't be used now. Its page says why.",
                service.unit
            )
        }
        ConflictResult::SafetyStop => {
            "Nothing was changed: syncing stopped because many files would be deleted. Review that \
             first."
                .to_owned()
        }
        ConflictResult::SettingUp => {
            format!(
                "Nothing was changed: finish the setup of the {}'s folder first.",
                service.unit
            )
        }
        ConflictResult::DriveReplaced => {
            format!(
                "Nothing was changed: the account has another {} now.",
                service.own
            )
        }
        ConflictResult::Applied | ConflictResult::Waiting | ConflictResult::Unknown => {
            "Nothing was changed: Asya Drive can't do this now.".to_owned()
        }
    }
}

/// What is said of a version: "Changed 15 Dec 2026, 10:24 on OneDrive".
fn version(
    version: &ConflictVersion,
    side: KeptVersion,
    keep: Button,
    service: Service,
    clock: &dyn Clock,
) -> VersionView {
    let when = moment(version.modified_at, clock);
    let here = side == KeptVersion::Local;
    let words = the_version(side, service);
    VersionView {
        label: match side {
            KeptVersion::Local => "This computer's version".to_owned(),
            _ if !service.is_known => "The version on your cloud drive".to_owned(),
            KeptVersion::Remote | KeptVersion::Unknown => format!("{service} version"),
        },
        name: from_outside(&version.name),
        changed: if here {
            format!("Changed {when} on this computer")
        } else {
            // Nobody knows who: often it was the user, on another device.
            format!("Changed {when} on {service}")
        },
        size: size(version.size, Rounding::Nearest),
        show: Button::new(
            "Show in folder",
            if here {
                Action::ShowHereVersion
            } else {
                Action::ShowDriveVersion
            },
        ),
        show_name: format!("Show {words} in its folder"),
        keep,
        keep_name: format!("Keep only {words}"),
    }
}

/// What becomes of a conflict, or why nothing did. `is_refused`: the last choice was about versions that
/// were other ones by then.
fn line(
    conflict: &Conflict,
    stands: Stands,
    is_refused: bool,
    waits_for: Option<LeavingWait>,
    service: Service,
) -> Line {
    if let Stands::Keeps(keep) = stands {
        return Line::new(
            Look::Plain,
            format!("Keeping only {}.", the_version(keep, service)),
        );
    }
    if let Some(keep) = conflict.under_way {
        // It can take a while when a program has the file open: nothing here promises a time.
        let look = if until(waits_for).is_empty() {
            Look::Checking
        } else {
            Look::Plain
        };
        return Line::new(
            look,
            format!(
                "Keeping only {}. {}",
                the_version(keep, service),
                other_goes(keep, conflict.uploaded, waits_for, service)
            ),
        );
    }
    let text = match conflict.trouble {
        Some(ConflictTrouble::Changed) => CHANGED,
        Some(ConflictTrouble::TrashRefused) => {
            return Line::new(
                Look::Warning,
                format!(
                    "The other copy couldn't be moved to {}, so both are still here.",
                    HERE.trash
                ),
            );
        }
        Some(ConflictTrouble::Unknown) => "That couldn't be done, so both copies are still here.",
        None if is_refused => CHANGED,
        None => return Line::default(),
    };
    Line::new(Look::Warning, text)
}

/// The card of a conflict.
#[must_use]
pub fn row(
    conflict: &Conflict,
    stands: Stands,
    is_refused: bool,
    waits_for: Option<LeavingWait>,
    service: Service,
    clock: &dyn Clock,
) -> ListRow {
    // While the seconds run, **Undo** is the way back.
    let is_kept = matches!(stands, Stands::Keeps(_));
    let button = |text: &str, action: Action| {
        if is_kept {
            Button::default()
        } else {
            Button::new(text, action).busy(stands == Stands::Sending(action))
        }
    };
    let keep = |side: KeptVersion, action: Action| {
        if conflict.offers.contains(&side) && conflict.under_way.is_none() {
            button("Keep only this", action)
        } else {
            Button::default()
        }
    };
    let name = from_outside(&conflict.remote.name);
    let place = if conflict.remote.folder.is_empty() {
        "at the top level".to_owned()
    } else {
        format!("in {}", isolated(&conflict.remote.folder))
    };
    ListRow {
        key: conflict.id.to_string(),
        kind: RowKind::Conflict,
        icon: "file",
        spoken: format!("Conflict: {} {place}", isolated(&name)),
        title: name,
        text: place,
        conflict: Some(Box::new(ConflictView {
            stamp: conflict.generation.clone(),
            drive: version(
                &conflict.remote,
                KeptVersion::Remote,
                keep(KeptVersion::Remote, Action::KeepDriveVersion),
                service,
                clock,
            ),
            here: version(
                &conflict.local,
                KeptVersion::Local,
                keep(KeptVersion::Local, Action::KeepHereVersion),
                service,
                clock,
            ),
            line: line(conflict, stands, is_refused, waits_for, service),
            held: stands == Stands::Held,
            // It takes back what was chosen before, as long as nothing of that was begun.
            both: button("Keep both", Action::KeepBoth),
        })),
        ..ListRow::default()
    }
}

/// That `count` conflicts can't be listed, as their files were not found. `more`: others are.
#[must_use]
pub fn missing(count: u64, more: bool, waits_for: Option<LeavingWait>) -> String {
    let more = if more { "more " } else { "" };
    let until = match until(waits_for) {
        "" => String::new(),
        until => format!(",{until}"),
    };
    if count == 1 {
        format!(
            "1 {more}file changed in two places and can't be listed now: one of its versions isn't where \
             it was. It is listed when Asya Drive finds it again{until}."
        )
    } else {
        format!(
            "{} {more}files changed in two places and can't be listed now: versions of them aren't where \
             they were. They are listed when Asya Drive finds them again{until}.",
            thousands(count)
        )
    }
}

/// A row that says something about the list.
#[must_use]
pub fn note(key: &str, text: String) -> ListRow {
    ListRow {
        key: key.to_owned(),
        kind: RowKind::Note,
        title: text.clone(),
        spoken: text,
        ..ListRow::default()
    }
}

#[cfg(test)]
#[path = "conflicts_tests.rs"]
mod tests;
