//! What is said about syncing, in DESIGN's words (§5.6, §7.4, §10.5), shortened where a terminal has
//! no button to name. Nothing here is escaped but what comes from outside, which always is.

use std::fmt::Write as _;

use asya_drive_ipc::types::{
    AccountState, AccountStatus, FilesHere, FilesMode, FilesNotOpened, FilesUnavailable, FilesWait,
    FolderCheck, FolderCheckResult, FolderProblem, FolderRefusal, IssueGroup, IssueItem,
    IssueReason, IssueSection, LeavingWait, NotOpenedReason, OutOfReach, Phase, Space,
    SyncProgress, SyncRootStatus, TrashProblem, TreeNotice, TreeProblem, Writing,
};
use asya_drive_log::escape;

use crate::{
    reasons,
    service::{Service, capitalised},
    show::{problem, size, state, wait},
};

/// What syncing both ways means, for [`Service::say`]: said before every question that agrees to it ([`both_ways`]).
const BOTH_WAYS: &str = "Changes go both ways: what you add, change or delete in this \
     folder is changed on <your drive> too, and the other way round. Deleted files go to the trash \
     here and to <bin>.";

/// The same for a library, where nobody but the user knows that others lose what they delete (DESIGN §22.5).
const BOTH_WAYS_LIBRARY: &str = "Changes go both ways: what you change or delete in this folder is changed or \
     deleted for everyone who uses this site. What is deleted here goes to the site's recycle bin; what is \
     deleted there goes to the trash on this computer.";

/// What syncing both ways means for a drive of `service`.
pub(crate) fn both_ways(service: Service) -> String {
    if service.is_library() {
        BOTH_WAYS_LIBRARY.to_owned()
    } else {
        service.say(BOTH_WAYS)
    }
}

/// `path` on this computer, safe for a terminal ([`escape`]). On Windows its `\` are what stands between names, which
/// no name can have in it, so they are shown as they are: a path that was copied has to work.
pub(crate) fn here(path: &str) -> String {
    let shown = escape(path);
    if cfg!(windows) {
        shown.replace(r"\\", r"\")
    } else {
        shown
    }
}

/// Said of an account whose user has not agreed to that yet.
pub(crate) const ONLY_DOWNLOADS: &str = "Asya Drive only downloads for this account: what you change in the \
     folder stays on this computer.";

/// What happens first when it begins to upload.
pub(crate) const MERGE_FIRST: &str = "Both sides are merged first: files that differ are both kept, \
     what is only in the folder is uploaded, and nothing is deleted.";

/// Where a sync folder can be, for somebody whose disk is not of that kind.
const GOOD_DISK: &str = if cfg!(windows) {
    "a disk with NTFS"
} else if cfg!(target_os = "macos") {
    "a disk with APFS"
} else {
    "a Linux disk (ext4, Btrfs or XFS)"
};

/// `count` things, such as "1 file" and "3 files".
pub(crate) fn counted(count: u64, thing: &str) -> String {
    if count == 1 {
        format!("1 {thing}")
    } else {
        format!("{count} {thing}s")
    }
}

/// How the files of the drive come to this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrive {
    /// All of them are downloaded.
    Whole,
    /// They are shown, and downloaded when they are opened.
    WhenOpened,
}

impl Arrive {
    /// What happens to a folder that is not left out: "It is …".
    fn done(self) -> &'static str {
        match self {
            Self::Whole => "downloaded",
            Self::WhenOpened => "shown here",
        }
    }
}

/// How long ago `at` was, seen from `now`, both in seconds since 1970.
pub(crate) fn ago(at: i64, now: i64) -> String {
    let minutes = now.saturating_sub(at).max(0) / 60;
    let count = |number: i64, thing| {
        let number = u64::try_from(number).unwrap_or_default();
        format!("{} ago", counted(number, thing))
    };
    match minutes {
        0 => "just now".to_owned(),
        1..60 => count(minutes, "minute"),
        60..1440 => count(minutes / 60, "hour"),
        _ => count(minutes / 1440, "day"),
    }
}

/// What is wrong with the sync folder.
fn folder_problem(problem: FolderProblem, service: Service) -> String {
    service.say(match problem {
        FolderProblem::Missing => {
            "The folder isn't there. If it's on a disk that isn't connected, connect it. Nothing \
             was deleted on <drive>."
        }
        FolderProblem::DiskNotConnected => {
            "The disk with the folder isn't connected. Syncing goes on by itself when it is."
        }
        FolderProblem::Replaced => {
            "What is there isn't the folder Asya Drive synced. Nothing was changed in it or on \
             <drive>."
        }
        FolderProblem::OtherTime => {
            "The folder and Asya Drive's record of it are from different times, as after restoring \
             a backup. Syncing stopped so that nothing is deleted by mistake."
        }
        FolderProblem::Emptied => {
            "Everything in the folder is gone, so syncing stopped. Asya Drive deleted nothing on \
             <drive>."
        }
        FolderProblem::Unmarked => {
            "The file Asya Drive knows the folder by, .asya-drive-root, was deleted. Nothing was \
             changed."
        }
        FolderProblem::OthersCanWrite => {
            "Other users of this computer can write to the folder, and what they put there would \
             be uploaded as yours. Let only you change it."
        }
        FolderProblem::Unreadable => {
            "Asya Drive can't open the folder. Syncing waits, and nothing was deleted."
        }
        FolderProblem::ReadOnly => {
            if cfg!(target_os = "linux") {
                "The disk with the folder is read-only at the moment; Linux does that after a disk \
                 error, for example. Syncing waits."
            } else {
                "The disk with the folder is read-only at the moment. Syncing waits."
            }
        }
        FolderProblem::Unknown => {
            "The folder can't be used, for a reason this version doesn't know."
        }
    })
}

/// What the user can do about it here, for [`Service::say`]; `None` when it has to be mended elsewhere.
pub(crate) fn way_out(problem: FolderProblem, arrive: Arrive) -> Option<&'static str> {
    match problem {
        FolderProblem::Missing => Some(match arrive {
            Arrive::Whole => {
                "If it was moved, <run locate FOLDER> says where it is now. <run \
                 locate --download-again> creates it again and downloads everything."
            }
            Arrive::WhenOpened => {
                "If it was moved, <run locate FOLDER> says where it is now. <run \
                 locate --download-again> creates it again with your files in it, which download when you \
                 open them."
            }
        }),
        FolderProblem::DiskNotConnected => {
            Some("If the folder was moved, <run locate FOLDER> says where it is now.")
        }
        FolderProblem::Replaced | FolderProblem::OtherTime => Some(
            "<run locate FOLDER> says which folder to sync with; without FOLDER it asks \
             about the one that is there.",
        ),
        FolderProblem::Emptied => Some(match arrive {
            Arrive::Whole => "<run locate --download-again> downloads everything again.",
            Arrive::WhenOpened => {
                "<run locate --download-again> brings your files back into it. They download \
                 when you open them."
            }
        }),
        FolderProblem::Unmarked => Some(
            "If it is the folder you have been syncing, <run locate --same-folder> goes \
             on with it.",
        ),
        FolderProblem::OthersCanWrite
        | FolderProblem::Unreadable
        | FolderProblem::ReadOnly
        | FolderProblem::Unknown => None,
    }
}

/// Why the files of an account whose files download when they are opened can't be shown, and what helps.
fn files_unavailable(status: &AccountStatus) -> Vec<String> {
    let reason = status.files_unavailable.unwrap_or(FilesUnavailable::System);
    let mut lines = vec![
        match reason {
            FilesUnavailable::NoFuse => {
                "The package fuse3 is missing on this computer. Install it, and the folder is back. \
                 Nothing was deleted."
            }
            FilesUnavailable::NotAllowed => {
                "This computer doesn't let Asya Drive show files that aren't downloaded. Its \
                 administrator can allow it. Nothing was deleted."
            }
            FilesUnavailable::PlaceTaken => {
                "The folder holds files that Asya Drive didn't put there. Move them elsewhere. Nothing \
                 was deleted."
            }
            FilesUnavailable::TurnedOff => {
                "macOS asks you once before it shows a cloud folder. Open the folder in Finder and choose Enable at \
                 the top of its window. Syncing then starts by itself. Nothing was deleted."
            }
            FilesUnavailable::System => {
                "The system reported an error. Syncing waits, and nothing was deleted. The log of \
                 asya-drived.service says more."
            }
        }
        .to_owned(),
    ];
    if let Some(command) = &status.files_command {
        lines.push(format!("This command installs it: {}", escape(command)));
    }
    lines
}

/// What a download, or a change of how files are kept, waits for, as the end of a sentence.
pub(crate) fn until(wait: FilesWait, service: Service) -> String {
    service.say(match wait {
        FilesWait::Offline => "until <drive> can be reached",
        FilesWait::Paused => "until syncing is resumed",
        FilesWait::SignedOut => "until you sign in again",
        FilesWait::Space => "for space on this disk",
        FilesWait::Unknown => "for a reason this version doesn't know",
    })
}

/// How much is on this computer and how much is online only; `None` while neither is known.
pub(crate) fn here_and_online(here: &FilesHere) -> Option<String> {
    let parts: Vec<String> = [
        (here.here_bytes, "on this computer"),
        (here.online_bytes, "online only"),
    ]
    .into_iter()
    .filter_map(|(bytes, place)| bytes.map(|bytes| format!("{} {place}", size(bytes))))
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// How many files could not be opened, with the last of them and why; `None` when there is none.
fn not_opened(files: &FilesNotOpened, service: Service) -> Option<String> {
    let mut text = match (files.count, &files.name) {
        (0, _) => return None,
        (1, Some(name)) => format!("{} couldn't be opened", escape(name)),
        (count, name) => {
            let mut text = format!("{} couldn't be opened", counted(count, "file"));
            if let Some(name) = name {
                text.push_str("; the last was ");
                text.push_str(&escape(name));
            }
            text
        }
    };
    if let Some(reason) = files.reason {
        text.push_str(": ");
        text.push_str(&service.say(match reason {
            NotOpenedReason::Offline => "<drive> couldn't be reached",
            NotOpenedReason::NoSpace => "there was no space for it on this disk",
            NotOpenedReason::SignedOut => "you are signed out",
            NotOpenedReason::PasswordStore => "the password store couldn't be reached",
            NotOpenedReason::Throttled => "<drive> asked Asya Drive to wait",
            NotOpenedReason::Gone => "it is no longer on <drive>",
            NotOpenedReason::Changed => "it had just changed on <drive>",
            NotOpenedReason::NoPermission => "its owner doesn't allow downloading it",
            NotOpenedReason::Malware => "<drive> says that it holds malware",
            NotOpenedReason::Incomplete => "it didn't arrive whole",
            NotOpenedReason::Disk => "this disk couldn't be written to",
            NotOpenedReason::Failed => "it couldn't be downloaded",
        }));
    }
    Some(text)
}

/// Why the folder has to be set up again.
fn again(notice: Option<TreeNotice>) -> &'static str {
    match notice {
        Some(TreeNotice::Replaced) => {
            "Asya Drive's record of this account couldn't be read, so it was set aside and a new \
             one was started."
        }
        Some(TreeNotice::Exchanged) => {
            "Asya Drive's record of this account was replaced by another, such as an old copy from \
             a backup."
        }
        _ => "Asya Drive's record of this account was gone, so a new one was started.",
    }
}

/// Whether a library stands still because of its account's sign-in, or of where that is kept.
fn is_held_by_account(status: &AccountStatus) -> bool {
    status.waits_for_account == Some(true)
        && matches!(
            status.state,
            AccountState::SignedOut
                | AccountState::KeyringLocked
                | AccountState::SecretStoreMissing
                | AccountState::NoDefaultKeyring
        )
}

/// The state in a few words, as [`state`] has it for an account.
fn in_short(status: &AccountStatus, service: Service) -> String {
    let said = match (status.state, status.out_of_reach) {
        _ if is_held_by_account(status) => "waiting for its account",
        (AccountState::Waiting, Some(OutOfReach::NoAccess)) => {
            "you can't open this library any more"
        }
        (AccountState::Waiting, Some(OutOfReach::NotFound)) => "this library can't be found",
        _ => return state(status.state, status.reason, service),
    };
    said.to_owned()
}

/// Why a library can't be reached, and that nothing was lost by it (DESIGN §22.7).
fn out_of_reach(why: OutOfReach, email: &str) -> String {
    let who = escape(email);
    let why = match why {
        OutOfReach::NoAccess => {
            format!("The site no longer lets {who} in. Ask somebody who runs the site.")
        }
        OutOfReach::NotFound => format!(
            "The library was deleted or moved, or {who} may no longer see it; SharePoint doesn't say which."
        ),
        OutOfReach::Unknown => "The library can't be reached.".to_owned(),
    };
    format!("{why} Your files here stay as they are, and Asya Drive keeps checking.")
}

/// That files of a library are only read here, and why (DESIGN §22.8); `None` for one that takes changes as far as
/// anybody knows.
pub(crate) fn read_only(writing: Writing) -> Option<String> {
    let why = match writing {
        Writing::NotKnown | Writing::Possible => return None,
        Writing::CheckOut => {
            "This library wants every file checked out before it is changed, and checked in after it. \
             Asya Drive can't do that."
        }
        Writing::RequiredColumns => {
            "This library wants details filled in for every file, and Asya Drive can't ask you for them."
        }
        Writing::Approval => {
            "In this library somebody has to approve each change before others see it. Asya Drive can't \
             hand in changes for that."
        }
        Writing::Protected => {
            "This library protects its files for each person, so what Asya Drive gets can't be sent back."
        }
        Writing::Refused | Writing::Unknown => {
            "SharePoint doesn't take changes from Asya Drive in this library."
        }
    };
    Some(format!(
        "Files are only read here: what you change stays on this computer. {why}"
    ))
}

/// What the account waits for or is doing, as sentences; empty when its state says it all.
fn explanation(status: &AccountStatus, arrive: Arrive, service: Service, now: i64) -> Vec<String> {
    let mut lines = Vec::new();
    if is_held_by_account(status) {
        // What that needs is said there, once.
        lines.push(
            "What its account needs is shown with that. After that this library goes on by itself. Nothing \
             was deleted."
                .to_owned(),
        );
        return lines;
    }
    match status.state {
        AccountState::FolderProblem => {
            let problem = status.folder_problem.unwrap_or(FolderProblem::Unknown);
            lines.push(folder_problem(problem, service));
            lines.extend(way_out(problem, arrive).map(|way| service.say(way)));
        }
        AccountState::SetupAgain => lines.push(service.say(&format!(
            "{} Your files here and on <drive> were not touched. Check the folder, and which \
             folders you want, with <run setup>, and syncing goes on.",
            again(status.notice)
        ))),
        AccountState::FilesUnavailable => lines.extend(files_unavailable(status)),
        AccountState::MovingFiles => {
            lines.push("The folder is away for a moment. Nothing is deleted.".to_owned());
        }
        AccountState::SafetyStop => lines.push(service.say(
            "Nothing syncs until you decide what happens to them: <run review> shows them \
             and the choices.",
        )),
        AccountState::DriveReplaced => lines.push(service.say(
            "Nothing syncs until you decide whether to use the new one: <run \
             use-new-drive> says what that means.",
        )),
        AccountState::DiskFull => lines.push(
            "Asya Drive leaves the last of the disk to other programs. Syncing goes on by itself \
             when there is space."
                .to_owned(),
        ),
        AccountState::GettingReady => lines.push(
            service.say(match status.phase {
                Some(Phase::Listing) => "Listing the files on <drive>.",
                Some(Phase::Scanning) => "Looking through the folder on this computer.",
                Some(Phase::Comparing) => "Comparing both sides.",
                Some(Phase::Unknown) | None => "Preparing to sync.",
            }),
        ),
        AccountState::SetupNotFinished => lines.push(service.say(
            "Choose the folder to sync with: <run setup> does it here.",
        )),
        AccountState::Metered => lines.push(service.say(
            "Small changes still sync; large files wait. <run sync-anyway> syncs them now.",
        )),
        AccountState::Paused if status.paused_with_account == Some(true) => lines.push(
            "Syncing of its account and that account's libraries is paused. It goes on when the account is \
             resumed."
                .to_owned(),
        ),
        AccountState::Paused => {
            lines.push(service.say("<run resume> goes on syncing."));
        }
        AccountState::SignedOut => {
            lines.extend(reasons::signed_out(status, service));
            // With a service this version doesn't work with, that wouldn't help; the problem says so.
            if status.problem != Some(TreeProblem::ProviderNotOffered) {
                lines.push(service.say("<run sign-in> signs in again."));
            }
        }
        _ => {}
    }
    // A library's sign-in is its account's, where it is said already.
    if let Some(at) = status.sign_in_ends
        && !service.is_library()
        && status.state != AccountState::SignedOut
    {
        lines.push(reasons::will_end(status.expiry, at, now, service));
    }
    if let Some(why) = status.out_of_reach {
        lines.push(out_of_reach(why, &status.email));
    }
    if let Some(why) = status.problem
        && (status.out_of_reach.is_none() || why != TreeProblem::DriveNotFound)
    {
        lines.push(problem(why, service));
    }
    if let Some(at) = status.retry_at {
        lines.push(format!("Asya Drive tries again {}.", wait(at, now)));
    }
    lines
}

/// What is on its way, in one line; `None` when nothing is.
fn progress(progress: &SyncProgress, service: Service) -> Option<String> {
    let mut parts = Vec::new();
    if progress.downloading > 0 {
        parts.push(format!(
            "downloading {}",
            counted(progress.downloading, "file")
        ));
    }
    if progress.uploading > 0 {
        parts.push(format!("uploading {}", counted(progress.uploading, "file")));
    }
    if !parts.is_empty() {
        // The daemon counts a file whose size is not known as nothing: then nobody knows what is left.
        let unknown = progress.transfers.iter();
        let unknown = (unknown.filter(|file| !file.queued)).any(|file| file.size.is_none());
        if progress.bytes_left > 0 && !unknown {
            parts.push(format!("{} left", size(progress.bytes_left)));
        }
    }
    if progress.applying > 0 {
        parts.push(format!("applying {}", counted(progress.applying, "change")));
    }
    if progress.confirming > 0 {
        parts.push(service.say(&format!(
            "asking <drive> about {}",
            counted(progress.confirming, "file")
        )));
    }
    if progress.metered_files > 0 {
        parts.push(format!(
            "{} over 10 MB {} for an unmetered network ({})",
            counted(progress.metered_files, "file"),
            if progress.metered_files == 1 {
                "waits"
            } else {
                "wait"
            },
            size(progress.metered_bytes)
        ));
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// What the disk or the trash of the folder needs, as sentences.
fn disk(root: &SyncRootStatus) -> Vec<String> {
    let mut lines = Vec::new();
    if root.low_space
        && let Some(free) = root.free_bytes
    {
        lines.push(format!("Only {} is free on the folder's disk.", size(free)));
    }
    if let Some(problem) = root.trash_problem {
        let why = match problem {
            TrashProblem::NoTrash => "the folder's disk has no trash Asya Drive can use.",
            TrashProblem::OutOfReach => {
                "files can't be moved to the trash from the folder's Btrfs subvolume."
            }
            TrashProblem::Failed => "the trash didn't take what was to be removed.",
            TrashProblem::Unknown => "the trash can't be used.",
        };
        lines.push(match root.trash_waiting {
            0 => capitalised(why),
            1 => format!("1 change waits: {why}"),
            waiting => format!("{} wait: {why}", counted(waiting, "change")),
        });
        if let Some(command) = &root.trash_command {
            lines.push(format!("This command makes one: {}", escape(command)));
        }
    }
    lines
}

/// Until when something waits while an answered safety stop is not done, as the end of a sentence.
pub(crate) const AFTER_THE_ANSWER: &str = ", once your answer to the safety stop is carried out";

/// The folders that were left out and are still here, and what they wait for.
fn leaving(status: &AccountStatus, service: Service) -> Option<String> {
    let count = status.folders_leaving.filter(|count| *count > 0)?;
    let folders = counted(count, "folder");
    let wait = match status.leaving_waits_for {
        Some(LeavingWait::Offline) => ", once <drive> can be reached",
        Some(LeavingWait::Paused) => ", once syncing is resumed",
        Some(LeavingWait::Quota) => {
            ", once <your drive> has room: new and changed files in them are uploaded first"
        }
        Some(LeavingWait::SignedOut) => ", once you have signed in again",
        Some(LeavingWait::Trash) => ", once the trash takes them",
        Some(LeavingWait::StopAnswer) => AFTER_THE_ANSWER,
        Some(LeavingWait::Unknown) | None => "",
    };
    Some(format!(
        "{folders} you left out will go to the trash here{}",
        service.say(wait)
    ))
}

/// What `status` says of an account.
pub(crate) struct Shown<'a> {
    pub(crate) name: &'a str,
    /// What its provider's things are called.
    pub(crate) service: Service,
    pub(crate) status: &'a AccountStatus,
    /// The sync folder's path.
    pub(crate) path: Option<&'a str>,
    pub(crate) root: Option<&'a SyncRootStatus>,
    pub(crate) progress: Option<&'a SyncProgress>,
    /// What is on this computer, when the service tells.
    pub(crate) here: Option<&'a FilesHere>,
    /// The files that could not be opened, when it tells.
    pub(crate) not_opened: Option<&'a FilesNotOpened>,
}

/// The lines of `status` for an account.
pub(crate) fn status_text(shown: &Shown<'_>, now: i64) -> String {
    let status = shown.status;
    let say = |text: &str| shown.service.say(text);
    let mut lines = vec![format!(
        "{}, {}",
        escape(&status.email),
        in_short(status, shown.service)
    )];
    if let Some(path) = shown.path {
        lines.push(format!("folder {}", here(path)));
    }
    if let Some(at) = status.last_sync {
        lines.push(format!("last in step {}", ago(at, now)));
    }
    if let Some(here) = shown.here
        && arrive_of(here) == Arrive::WhenOpened
    {
        lines.extend(here_and_online(here));
        lines.extend(changing(here, shown.service));
    }
    lines.extend(
        shown
            .not_opened
            .and_then(|files| not_opened(files, shown.service)),
    );
    let moving = shown
        .progress
        .and_then(|moving| progress(moving, shown.service));
    // Nobody shall wait for files that do not move without a word on why.
    if status.state == AccountState::Syncing && shown.progress.is_some() && moving.is_none() {
        lines.push(
            "nothing is moving now: changes wait for a program that still writes, or for news from \
             the drive"
                .to_owned(),
        );
    }
    lines.extend(moving);
    let fix = status.files_to_fix.unwrap_or_default();
    let review = status.files_to_review.unwrap_or_default();
    let waiting = status.files_waiting.unwrap_or_default();
    if fix > 0 {
        let fix = counted(fix, "file");
        lines.push(say(&format!(
            "{fix} for you to fix; <run issues> lists them"
        )));
    }
    if review > 0 {
        let review = counted(review, "file");
        lines.push(say(&format!(
            "{review} to review, with nothing left to sync; <run issues> lists them"
        )));
    }
    if waiting > 0 {
        lines.push(format!("{} tried again later", counted(waiting, "file")));
    }
    if let Some(count) = status.conflicts.filter(|count| *count > 0) {
        let count = counted(count, "file");
        lines.push(say(&format!(
            "{count} changed in two places, with both versions here; <run conflicts> lists them"
        )));
    }
    lines.extend(leaving(status, shown.service));
    let arrive = shown.here.map_or(Arrive::Whole, arrive_of);
    lines.extend(explanation(status, arrive, shown.service, now));
    if shown.root.is_some_and(|root| !root.two_way) {
        lines.push(say(&format!("{ONLY_DOWNLOADS} <run setup> changes that.")));
    }
    lines.extend(shown.root.map(disk).unwrap_or_default());
    let mut text = format!("{}\n", escape(shown.name));
    for line in lines {
        text.push_str("  ");
        text.push_str(&line);
        text.push('\n');
    }
    text
}

/// How the files of an account come that are kept like this. While everything is being downloaded, the rest
/// still comes when it is opened.
pub(crate) fn arrive_of(here: &FilesHere) -> Arrive {
    if here.files == FilesMode::WhenOpened || here.changing_to == Some(FilesMode::Everything) {
        Arrive::WhenOpened
    } else {
        Arrive::Whole
    }
}

/// How far a change of how files are kept is; `None` when none is under way.
pub(crate) fn changing(here: &FilesHere, service: Service) -> Option<String> {
    let mut text = match here.changing_to? {
        FilesMode::Everything => "downloading everything".to_owned(),
        FilesMode::WhenOpened => "changing to files that download when they are opened".to_owned(),
        FilesMode::Unknown => "changing how files are kept".to_owned(),
    };
    if let Some(left) = here.left_bytes {
        // Writing to a string cannot fail.
        let _ = write!(text, ", {} left", size(left));
    }
    if let Some(wait) = here.waits_for {
        text.push_str("; it waits ");
        text.push_str(&until(wait, service));
    }
    if let Some(files) = here.remaining_files.filter(|files| *files > 0) {
        let _ = write!(
            text,
            "; {} still online only",
            if files == 1 {
                "1 file is".to_owned()
            } else {
                format!("{files} files are")
            }
        );
    }
    Some(text)
}

/// What a checked folder is and what will be done with it, as sentences.
pub(crate) fn found(check: &FolderCheck, arrive: Arrive, service: Service) -> Vec<String> {
    found_for(check, true, arrive, service)
}

/// That `count` folders of the drive, or `more`, are not in the folder that is set up again; `paths` are the
/// first of them. Here nothing is left out that the command line does not name.
pub(crate) fn not_there(
    (count, more): (u64, bool),
    paths: &[String],
    arrive: Arrive,
    service: Service,
) -> String {
    let least = if more { "At least " } else { "" };
    let folders = counted(count, "folder");
    let (are, they_are, them) = if count == 1 && !more {
        ("isn't", "It is", "it")
    } else {
        ("aren't", "They are", "them")
    };
    let others = count.saturating_sub(u64::try_from(paths.len()).unwrap_or(u64::MAX));
    let named = match (paths, others) {
        ([], _) => String::new(),
        (paths, 0) => format!(": {}", paths.join(", ")),
        (paths, others) => format!(": {} and {others} more", paths.join(", ")),
    };
    let said = format!("{least}{folders} of <your drive> {are} in this folder");
    service.say(&said)
        + &named
        + &format!(
            ". {they_are} {}, unless you leave {them} out with --exclude.",
            arrive.done()
        )
}

/// That none is named which is not in the folder, but not all could be compared.
pub(crate) fn not_all_compared(arrive: Arrive, service: Service) -> String {
    service.say(&format!(
        "Asya Drive couldn't compare all folders of <your drive> with this folder. Others that aren't in it \
         are {}, unless you leave them out with --exclude.",
        arrive.done()
    ))
}

/// Why nobody can tell which folders were left out before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Untold {
    /// The drive is still being listed.
    Listing,
    /// Perhaps only for the moment: the drive changed just then, or the disk was slow.
    Perhaps,
    /// For good: of this folder nothing is known.
    Lasting,
}

/// That nobody can tell which folders were left out before.
pub(crate) fn cannot_tell(why: Untold, arrive: Arrive, service: Service) -> String {
    let done = arrive.done();
    service.say(&match why {
        Untold::Lasting => format!(
            "Asya Drive can't tell which folders you had left out. All of <your drive> is {done}, unless \
             you leave folders out with --exclude."
        ),
        Untold::Perhaps => format!(
            "Asya Drive can't tell which folders you had left out. All of <your drive> is {done}, unless \
             you leave folders out with --exclude. Or try again in a moment."
        ),
        Untold::Listing => format!(
            "Asya Drive can't tell yet which folders you had left out: <your drive> is still being listed. \
             All of it is {done}, unless you leave folders out with --exclude. Or try again when \
             <run folders> shows it whole."
        ),
    })
}

/// The same for an account whose changes are uploaded, or not.
pub(crate) fn found_for(
    check: &FolderCheck,
    uploads: bool,
    arrive: Arrive,
    service: Service,
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(target) = &check.link_to {
        let target = escape(target);
        lines.push(format!(
            "This is a link to {target}; Asya Drive will use {target}."
        ));
    }
    match check.result {
        FolderCheckResult::New => {
            lines.push("Asya Drive will create this folder, readable only by you.".to_owned());
        }
        FolderCheckResult::Empty => lines.push("This folder is empty and ready.".to_owned()),
        FolderCheckResult::Holds | FolderCheckResult::Same => {
            let files = check.files.unwrap_or_default();
            let held = if check.more == Some(true) {
                format!("more than {}", counted(files, "file"))
            } else if files == 0 {
                "folders but no files".to_owned()
            } else {
                counted(files, "file")
            };
            let alone = if uploads && service.is_library() {
                "is uploaded, where everyone who uses this site can see it"
            } else if uploads {
                "is uploaded"
            } else {
                "stays on this computer"
            };
            lines.push(service.say(&format!(
                "This folder already holds {held}. What is in it will be merged with \
                 <your drive>: files that exist in both places and differ are both kept, what is only \
                 in the folder {alone}, and nothing is overwritten."
            )));
            if arrive == Arrive::WhenOpened {
                lines.push("Files that are in it already stay on this computer.".to_owned());
            }
        }
        FolderCheckResult::Refused => lines.push(refusal(check)),
        FolderCheckResult::Failed => {
            lines.push("Asya Drive couldn't look at this folder.".to_owned());
            lines.extend(check.details.as_deref().map(escape));
        }
        FolderCheckResult::Unknown => {
            lines.push("Asya Drive found something this version doesn't know.".to_owned());
        }
    }
    if check.check_token.is_some()
        && let Some(free) = check.free_bytes.map(size)
    {
        if arrive == Arrive::WhenOpened {
            lines.push(format!(
                "Takes almost no space now; {free} free on this disk."
            ));
            return lines;
        }
        let needed = size(check.needed_bytes.unwrap_or_default());
        lines.push(service.say(&match check.space {
            Some(Space::Fits) => format!("Downloads at most {needed}; {free} free on this disk."),
            Some(Space::Tight) => {
                format!(
                    "Downloads up to {needed}, which leaves little of the {free} free on this disk."
                )
            }
            Some(Space::TooSmall) => {
                format!("<Your drive> needs {needed} and only {free} is free on this disk.")
            }
            Some(Space::Unknown) | None => format!(
                "Asya Drive is still listing <your drive>, so its size isn't known yet. {free} is \
                 free on this disk."
            ),
        }));
    }
    lines
}

/// Why a folder can't be the sync folder, with the command that changes it when there is one.
pub(crate) fn refusal(check: &FolderCheck) -> String {
    let account = check
        .account_name
        .as_deref()
        .map_or_else(|| "another account".to_owned(), escape);
    let system = check
        .file_system
        .as_deref()
        .map_or_else(|| "an unknown file system".to_owned(), escape);
    let text = match check.reason.unwrap_or(FolderRefusal::Unknown) {
        FolderRefusal::AlreadySynced => {
            format!("This folder is already synced for {account}.")
        }
        FolderRefusal::InsideOther => {
            format!("This folder is inside the folder of {account}.")
        }
        FolderRefusal::ContainsOther => {
            format!("This folder contains the folder of {account}.")
        }
        FolderRefusal::RemoteFileSystem => {
            format!(
                "This folder is on a network or virtual drive ({system}). Asya Drive can't see \
                 changes made to it from elsewhere, so it couldn't keep it safely in step."
            )
        }
        FolderRefusal::UnsuitableFileSystem => {
            format!(
                "This disk uses {system}, where Asya Drive can't sync safely. Choose a folder on \
                 {GOOD_DISK}."
            )
        }
        reason => unfit(reason).to_owned(),
    };
    match &check.command {
        Some(command) => format!(
            "{text} To use this place, run this command, then try again: {}",
            escape(command)
        ),
        None => text,
    }
}

/// Why a folder can't be the sync folder, for the reasons that name nothing else.
fn unfit(reason: FolderRefusal) -> &'static str {
    match reason {
        FolderRefusal::NotFullPath => "Give a full path, such as ~/Cloud.",
        FolderRefusal::UnusablePath => {
            "Asya Drive can't use this path: its name isn't valid text, or it is too long."
        }
        FolderRefusal::OutsideSandbox => "Asya Drive can reach only your home folder.",
        FolderRefusal::Home => {
            "This is your home folder. Choose a folder inside it, such as ~/Cloud."
        }
        FolderRefusal::ContainsHome => "This folder contains your home folder.",
        FolderRefusal::OwnData => "Asya Drive keeps its own data here.",
        FolderRefusal::Keys => {
            "This folder holds your private keys. They would be uploaded, and files from the cloud \
             could replace them."
        }
        FolderRefusal::Trash => "This is a trash folder.",
        FolderRefusal::Settings => {
            "This folder holds settings and programs. Files from the cloud placed here could \
             change what runs when you log in."
        }
        FolderRefusal::Programs => {
            "This folder holds programs you can run by name. Files from the cloud placed here \
             could run in their place."
        }
        FolderRefusal::Hidden => {
            "This is a hidden folder, where settings and programs live. Files from the cloud \
             placed here could change what runs on your computer."
        }
        FolderRefusal::Temporary => "This is a temporary folder that the system empties.",
        FolderRefusal::AFile => "This is a file, not a folder.",
        FolderRefusal::NotYours => "This folder belongs to another user.",
        FolderRefusal::OthersAbove => {
            "Other users can change a folder above this one, so they could swap it for another."
        }
        FolderRefusal::OthersCanWrite => {
            "Other users of this computer can write to this folder, and what they put there would \
             be uploaded as yours."
        }
        FolderRefusal::AnotherDisk => {
            "This folder is on another disk. The files are moved, not copied, so choose a folder on the \
             same disk as your home folder."
        }
        FolderRefusal::NotWritable => "You can't write to this folder.",
        FolderRefusal::NoTrash => {
            "Asya Drive removes and replaces files only through the trash, and this disk has none \
             it can use."
        }
        FolderRefusal::TrashOutOfReach if cfg!(target_os = "linux") => {
            "Asya Drive removes and replaces files only through the trash, and files in this place \
             (a Btrfs subvolume) can't be moved there."
        }
        FolderRefusal::TrashOutOfReach => {
            "Asya Drive removes and replaces files only through the trash, and files in this place \
             can't be moved there."
        }
        FolderRefusal::DeadLink => "This is a link to a place that isn't there.",
        FolderRefusal::ForeignMarker => {
            "This folder holds a file named .asya-drive-root that Asya Drive can't read, and it \
             needs that name."
        }
        FolderRefusal::AlreadySynced
        | FolderRefusal::InsideOther
        | FolderRefusal::ContainsOther => "This folder is synced for an account already.",
        FolderRefusal::RemoteFileSystem | FolderRefusal::UnsuitableFileSystem => {
            "Asya Drive can't sync safely on this folder's file system."
        }
        FolderRefusal::Unknown => "Asya Drive can't use this folder.",
    }
}

/// The heading of a part of `issues`.
pub(crate) fn section(section: IssueSection) -> &'static str {
    match section {
        IssueSection::Fix => "To fix",
        IssueSection::Waiting => "Waiting; Asya Drive tries again by itself",
        IssueSection::Info => "Good to know",
        IssueSection::Unknown => "Other files",
    }
}

/// What is the matter with the files of a group that only a Google account has; `None` for the others.
fn of_google(group: IssueGroup) -> Option<&'static str> {
    Some(match group {
        IssueGroup::Overtaken => {
            "They changed in two places at the same moment. Your version from this computer is in \
             place. The other one is in the file's version history on <drive>, which usually keeps it \
             for 30 days."
        }
        IssueGroup::TookAlong => {
            "They went to the trash with their folder: someone added them while it was being deleted. \
             They are in the trash on <drive> for 30 days; restore them there if you need them."
        }
        IssueGroup::LinkDeleted => {
            "Links to these documents were deleted here. The documents are still on <drive>. Nothing of \
             them is on this computer, so Asya Drive asks before it moves them to the trash there, \
             where they stay for 30 days: see <run documents>."
        }
        IssueGroup::LinkInTrash => {
            "These links open documents that are in the trash on <drive>, which deletes them for good \
             after 30 days. Restore a document with <run documents --restore> to keep it. If \
             you don't need it any more, delete the link."
        }
        IssueGroup::LeftDrive => {
            "They are no longer in your Drive. Your copies stay here and no longer sync."
        }
        IssueGroup::MaybeOvertaken => {
            "They may have changed in two places at the same moment. Your version is in place. If \
             something is missing in one, look at its version history on <drive>."
        }
        IssueGroup::NotOffered => {
            "They can't be downloaded: their owners don't allow it. You can open them on <drive>."
        }
        IssueGroup::HiddenContents => {
            "You don't have access to what is in these folders. Asya Drive leaves them alone."
        }
        IssueGroup::SeveralFolders => {
            "They are in several folders on <drive>. Each is shown in one folder here. An edit counts \
             in all of them. To move or delete one, use <drive>; if you do it here, Asya Drive puts it \
             back."
        }
        IssueGroup::LinkCopy => {
            "These links are copies. They open the same document as the first link. Renaming, moving or \
             deleting a copy changes nothing on <drive>."
        }
        IssueGroup::Documents => {
            "Google documents open in the browser. They have no file to download, so this folder holds a \
             link to each. You can move and rename a link. If you delete one, Asya Drive asks before the \
             document goes to the trash on <drive>."
        }
        IssueGroup::Encrypted => {
            "Your organisation encrypts them, and only Google's website can open them. This folder holds \
             a link to each."
        }
        _ => return None,
    })
}

/// What is the matter with the files of a group that came with the libraries; `None` for the others.
fn of_sites(group: IssueGroup) -> Option<&'static str> {
    Some(match group {
        IssueGroup::NoAccess => {
            "<Drive> no longer shows them to you. Your copies stay here and no longer sync."
        }
        IssueGroup::ReadOnlyHere => {
            "You changed them, but this library can only be read here, so your changes stay on this computer. \
             Where the library has a newer version, it is beside yours. Upload yours on the site to hand it in."
        }
        IssueGroup::CheckedOutThere => {
            "They were uploaded, but are still checked out on the site: nobody else sees them before they \
             are checked in. Open the library and check them in."
        }
        _ => return None,
    })
}

/// What is the matter with the files of a group in a library, where another drive's words would be wrong; `None` for
/// the others.
fn of_library(group: IssueGroup) -> Option<&'static str> {
    Some(match group {
        IssueGroup::Quota => {
            "The storage of this site is full. They are safe on this computer, and are uploaded when there \
             is space. Somebody who runs the site can free it up; its recycle bin counts too."
        }
        IssueGroup::UploadPermission => {
            "Asya Drive can't upload files over 250 MB to this library yet. Upload them on the site. Your \
             changes to them are only on this computer."
        }
        IssueGroup::NoPermission => {
            "You can't change these files in this library. Your versions stay on this computer."
        }
        _ => return None,
    })
}

/// What is the matter with the files of a group.
pub(crate) fn group(group: IssueGroup, service: Service) -> String {
    if service.is_library()
        && let Some(text) = of_library(group)
    {
        return text.to_owned();
    }
    if let Some(text) = of_google(group).or_else(|| of_sites(group)) {
        return service.say(text);
    }
    service.say(match group {
        IssueGroup::RenameHere => {
            "<Drive> can't take these names, or has something else there with the same name. They \
             are only on this computer. Rename them, and they sync."
        }
        IssueGroup::LikeUnsynced => {
            "They are named like a folder you chose not to sync, so they are only on this computer. \
             Rename them, or sync that folder."
        }
        IssueGroup::OnlyHere => {
            "They are in a folder you chose not to sync, so they are only on this computer."
        }
        IssueGroup::StaysHere => {
            "They stayed in folders you chose not to sync. Changes only come from <drive>, so they weren't \
             uploaded and are only on this computer. Move them elsewhere if you need them."
        }
        IssueGroup::NotCompared => {
            "They are in folders you chose not to sync. <Drive> has a file of the same name but doesn't \
             say whether it is the same, so they weren't removed. Delete them yourself if you don't need \
             them."
        }
        IssueGroup::OnlineUnknown => {
            "They look like files that are online only, but Asya Drive doesn't know of which files on \
             <drive>, such as copies made by another program. They hold no content and aren't uploaded. \
             Delete them if you don't need them."
        }
        IssueGroup::OnlineGone => {
            "They are online only, and what is in them can't be downloaded any more: they were deleted on \
             <drive>, or moved there into a folder you chose not to sync. Restore them from <bin>, or \
             move them back, and they open again. If you don't need them, delete them here."
        }
        IssueGroup::TooLarge => {
            "They are larger than <drive> takes, so they are only on this computer."
        }
        IssueGroup::NoPermission => {
            "You don't have permission to change them on <drive>. Your changes are only on this \
             computer."
        }
        IssueGroup::UploadPermission => {
            "Files larger than 250 MB need a permission Asya Drive doesn't have. \
             Your changes to them are only on this computer."
        }
        IssueGroup::Refused => {
            "<Drive> refused them. What it didn't take is only on this computer, and what it doesn't give \
             isn't downloaded."
        }
        IssueGroup::Locked => "Somebody has them open or checked out on <drive>.",
        IssueGroup::Quota => {
            "<Your drive> is full. They are safe on this computer, and are uploaded when there is \
             space."
        }
        IssueGroup::Links => "Links aren't synced. What they point to isn't either.",
        IssueGroup::Special => "They aren't files or folders, such as sockets and pipes.",
        IssueGroup::RenameThere => {
            "This computer can't take these names. Rename them on <drive>, and they sync."
        }
        IssueGroup::NameTakenHere => {
            "Something that doesn't sync, such as a link, is in their place. Move it away, and \
             they come."
        }
        IssueGroup::Unreadable => {
            "They can't be read: you don't have permission, or the disk reported an error."
        }
        IssueGroup::NotAsListed => {
            "What <drive> sends isn't the file it lists, so Asya Drive didn't keep it."
        }
        IssueGroup::StillHere => "They couldn't be removed or replaced, and were left in place.",
        IssueGroup::ChangedInTrash => {
            "They were changed as they went to the trash. Your last change to them may be only in \
             the trash. Restore them from there if you need them."
        }
        IssueGroup::InUse => "They are open in another program.",
        IssueGroup::TryLater => "They aren't ready on <drive>.",
        IssueGroup::LivePhoto => "Only the still picture of these Live Photos is here.",
        IssueGroup::AsServed => "They differ from what <drive> stores.",
        IssueGroup::NotSupported if service.is_google() => {
            "Asya Drive doesn't follow shortcuts. What they point to isn't affected."
        }
        IssueGroup::NotSupported => "Shared folders and notebooks aren't synced yet.",
        IssueGroup::NoPlace => "<Drive> lists them without saying where they belong.",
        IssueGroup::OtherDisk => "Another disk begins there, so Asya Drive leaves them alone.",
        // The groups above are all there are but for one of a newer daemon.
        _ => "They don't sync, for a reason this version doesn't know.",
    })
}

/// Why one file of a group doesn't sync, to follow its path; `same_name` is how many items of its folder
/// have its name.
pub(crate) fn reason(reason: IssueReason, same_name: Option<u64>, service: Service) -> String {
    if let (IssueReason::SameName, Some(count)) = (reason, same_name) {
        return format!("{count} items in this folder have this name");
    }
    service.say(match reason {
        IssueReason::Name if cfg!(windows) => {
            "Windows doesn't take the name: it has one of \\ : * ? \" < > | in it or a dot or a space at its \
             end, or Windows keeps it for a device"
        }
        IssueReason::Name => "the name can't be used on this computer",
        IssueReason::SameName => "another item in this folder has the same name",
        IssueReason::PathTooLong => "the whole path is too long",
        IssueReason::TrashRefused => "the trash didn't take it",
        IssueReason::HoldsUnsynced => "it holds files that don't sync",
        IssueReason::Folder => "<Drive> doesn't say which folder it is in",
        IssueReason::FolderMissing => "<Drive> never listed its folder, or that was deleted",
        IssueReason::Loop => "the folders above it contain each other",
        IssueReason::TooDeep => "it is too many folders deep",
        IssueReason::OtherDrive => "<Drive> says it is in another drive",
        IssueReason::Slash => if cfg!(windows) {
            "the name has a /, which separates folders on Windows"
        } else if cfg!(target_os = "macos") {
            "the name has a /, which separates folders on a Mac"
        } else {
            "the name has a /, which separates folders on Linux"
        },
        IssueReason::Empty => "the name is empty",
        IssueReason::Dots => "the system uses this name for folders",
        IssueReason::Nul => "the name has a character no file can have",
        IssueReason::TooLong => "the name is too long for this computer",
        IssueReason::SameNameAsLink => "the link to a document of the same name is called this too",
        IssueReason::Gone => "it was deleted there for good, or you no longer have access to it",
        IssueReason::NotRestored => {
            "<drive> didn't restore the document. Open its trash and restore it there"
        }
        IssueReason::MalwareThere => {
            "<drive> says it holds malware or spam, and doesn't let it be downloaded"
        }
        IssueReason::MalwareHere => {
            "<drive> says it holds malware or spam, and didn't take it: your last change is only on this \
             computer"
        }
        IssueReason::Unknown => "for a reason this version doesn't know",
    })
}

/// What `item` of `group` says of itself, to follow its path.
pub(crate) fn about(item: &IssueItem, group: IssueGroup, service: Service) -> Option<String> {
    match item.reason {
        Some(why) => Some(reason(why, item.same_name, service)),
        // The heading is for those that are gone too.
        None if group == IssueGroup::LeftDrive => {
            Some(service.say("it is still on <drive>, but not under My Drive"))
        }
        None => None,
    }
}

/// Where an item is, as one path from the sync folder.
pub(crate) fn place(folder: &str, name: &str) -> String {
    let folder = folder.trim_matches('/');
    if folder.is_empty() {
        format!("/{}", escape(name))
    } else {
        format!("/{}/{}", escape(folder), escape(name))
    }
}

/// Whether the answer to a question with "no" as its default is yes.
pub(crate) fn agreed(answer: &str) -> bool {
    matches!(answer.trim().to_lowercase().as_str(), "y" | "yes")
}

#[cfg(test)]
mod tests {
    use asya_drive_log::must_escape;
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_path_on_this_computer_can_be_copied() {
        let (path, shown) = if cfg!(windows) {
            ("C:\\Users\\ada\\a\u{202e}b", r"C:\Users\ada\a\u{202e}b")
        } else {
            ("/home/ada/a\\b\u{202e}c", r"/home/ada/a\\b\u{202e}c")
        };
        assert_eq!(here(path), shown);
    }

    const ONEDRIVE: Service = Service::ONEDRIVE;

    fn status(state: AccountState) -> AccountStatus {
        AccountStatus::new(state, "ada@example.com".to_owned())
    }

    fn text(status: &AccountStatus) -> String {
        let shown = Shown {
            name: "Personal",
            service: ONEDRIVE,
            status,
            path: Some("/home/ada/One\nDrive"),
            root: None,
            progress: None,
            here: None,
            not_opened: None,
        };
        status_text(&shown, 10_000)
    }

    #[test]
    fn times_are_told_roughly() {
        for (seconds, said) in [
            (-5, "just now"),
            (59, "just now"),
            (60, "1 minute ago"),
            (3599, "59 minutes ago"),
            (7200, "2 hours ago"),
            (90_000, "1 day ago"),
        ] {
            assert_eq!(ago(0, seconds), said, "{seconds}");
        }
        // Clocks that jumped do no harm.
        assert_eq!(ago(i64::MAX, i64::MIN), "just now");
        assert!(ago(i64::MIN, i64::MAX).ends_with(" days ago"));
    }

    #[test]
    fn an_account_in_step_says_only_that() {
        let mut one = status(AccountState::UpToDate);
        one.last_sync = Some(9_700);
        assert_eq!(
            text(&one),
            "Personal\n  ada@example.com, up to date\n  folder /home/ada/One\\nDrive\n  \
             last in step 5 minutes ago\n"
        );
    }

    #[test]
    fn files_that_changed_in_two_places_are_told_of_until_they_are_reviewed() {
        let mut one = status(AccountState::UpToDate);
        (one.conflicts, one.conflicts_reviewed) = (None, Some(2));
        assert!(!text(&one).contains("two places"));
        one.conflicts = Some(3);
        let said = text(&one);
        assert!(
            said.contains("\n  3 files changed in two places") && said.contains("cli conflicts`"),
            "{said}"
        );
    }

    #[test]
    fn a_librarys_files_belong_to_everybody() {
        let library = Service::SHAREPOINT;
        assert!(both_ways(library).contains("everyone who uses this site"));
        assert_eq!(both_ways(ONEDRIVE), ONEDRIVE.say(BOTH_WAYS));
        for one in [
            IssueGroup::NoAccess,
            IssueGroup::ReadOnlyHere,
            IssueGroup::CheckedOutThere,
        ] {
            let said = group(one, library);
            assert!(!said.contains("doesn't know"), "{one:?}: {said}");
        }
        assert!(group(IssueGroup::Quota, library).contains("storage of this site"));
        assert!(!group(IssueGroup::Quota, ONEDRIVE).contains("this site"));
        assert_eq!(read_only(Writing::NotKnown), None);
        assert_eq!(read_only(Writing::Possible), None);
        assert!(read_only(Writing::Unknown).is_some());
    }

    #[test]
    fn folders_that_are_to_leave_say_what_they_wait_for() {
        let mut one = status(AccountState::Paused);
        one.folders_leaving = Some(0);
        assert!(!text(&one).contains("left out"));
        one.folders_leaving = Some(1);
        assert!(text(&one).contains("\n  1 folder you left out will go to the trash here\n"));
        one.folders_leaving = Some(2);
        for (wait, said) in [
            (LeavingWait::Offline, "once OneDrive can be reached"),
            (LeavingWait::Paused, "once syncing is resumed"),
            (LeavingWait::Quota, "has room"),
            (LeavingWait::SignedOut, "signed in again"),
            (LeavingWait::Trash, "once the trash takes them"),
            (
                LeavingWait::StopAnswer,
                "once your answer to the safety stop",
            ),
        ] {
            one.leaving_waits_for = Some(wait);
            let shown = text(&one);
            assert!(shown.contains("2 folders you left out"), "{shown}");
            assert!(shown.contains(said), "{said}: {shown}");
        }
    }

    #[test]
    fn a_state_that_needs_the_user_says_what_to_do() {
        let mut one = status(AccountState::SetupAgain);
        one.notice = Some(TreeNotice::Lost);
        assert!(text(&one).contains("`asya-drive-cli setup`"));
        let mut one = status(AccountState::FolderProblem);
        one.folder_problem = Some(FolderProblem::Missing);
        one.retry_at = Some(10_060);
        let said = text(&one);
        assert!(said.contains("isn't there"), "{said}");
        assert!(said.contains("tries again in a minute"), "{said}");
        let mut one = status(AccountState::Syncing);
        one.files_to_fix = Some(1);
        one.files_waiting = Some(2);
        assert!(!text(&one).contains("to review"));
        one.files_to_review = Some(3);
        let said = text(&one);
        assert!(said.contains("  1 file for you to fix"), "{said}");
        assert!(said.contains("  3 files to review"), "{said}");
        assert!(said.contains("  2 files tried again later"), "{said}");
        // Only what asks or tells: no file is said to need fixing.
        let mut one = status(AccountState::UpToDate);
        (one.files_to_fix, one.files_to_review) = (Some(0), Some(1));
        let said = text(&one);
        assert!(said.contains("  1 file to review"), "{said}");
        assert!(!said.contains("to fix"), "{said}");
        let mut one = status(AccountState::SignedOut);
        assert!(text(&one).contains("`asya-drive-cli sign-in`"));
        // Where signing in would not help, it is not named.
        one.problem = Some(TreeProblem::ProviderNotOffered);
        let said = text(&one);
        assert!(said.contains("doesn't work with OneDrive"), "{said}");
        assert!(!said.contains("sign-in`"), "{said}");
    }

    /// Nobody may think that their changes are safe on the drive when they are not, or that a deletion
    /// stays here when it does not.
    #[test]
    fn an_account_that_only_downloads_says_so() {
        let one = status(AccountState::UpToDate);
        let said = |two_way| {
            let root = SyncRootStatus {
                two_way,
                ..SyncRootStatus::default()
            };
            let shown = Shown {
                name: "Personal",
                service: ONEDRIVE,
                status: &one,
                path: Some("/home/ada/OneDrive"),
                root: Some(&root),
                progress: None,
                here: None,
                not_opened: None,
            };
            status_text(&shown, 10_000)
        };
        assert!(said(false).contains("only downloads"), "{}", said(false));
        assert!(said(false).contains("`asya-drive-cli setup`"));
        assert!(!said(true).contains("only downloads"), "{}", said(true));
        // Nothing is known of an account without a folder.
        assert!(!text(&one).contains("only downloads"));
        assert!(ONEDRIVE.say(BOTH_WAYS).contains("recycle bin"));
    }

    #[test]
    fn what_is_on_its_way_fits_one_line() {
        assert_eq!(progress(&SyncProgress::default(), ONEDRIVE), None);
        let one = SyncProgress {
            downloading: 3,
            bytes_left: 1_258_291,
            applying: 1,
            ..SyncProgress::default()
        };
        assert_eq!(
            progress(&one, ONEDRIVE).as_deref(),
            Some("downloading 3 files, 1.2 MB left, applying 1 change")
        );
        let unknown = SyncProgress {
            transfers: vec![asya_drive_ipc::types::Transfer {
                name: "a".to_owned(),
                folder: String::new(),
                direction: asya_drive_ipc::types::Direction::Download,
                done: 5,
                size: None,
                queued: false,
                fetch: None,
                opened_by: None,
            }],
            ..one.clone()
        };
        for one in [
            unknown,
            SyncProgress {
                bytes_left: 0,
                ..one
            },
        ] {
            assert_eq!(
                progress(&one, ONEDRIVE).as_deref(),
                Some("downloading 3 files, applying 1 change")
            );
        }
    }

    /// What only one provider has is not said of an account of the other.
    #[test]
    fn a_google_account_never_hears_of_onedrive() {
        let google = Service::GOOGLE;
        let mut said = vec![google.say(BOTH_WAYS)];
        for problem in [
            FolderProblem::Missing,
            FolderProblem::Replaced,
            FolderProblem::Emptied,
        ] {
            said.push(folder_problem(problem, google));
        }
        for of in [
            IssueGroup::RenameHere,
            IssueGroup::StaysHere,
            IssueGroup::NotCompared,
            IssueGroup::OnlineUnknown,
            IssueGroup::OnlineGone,
            IssueGroup::TooLarge,
            IssueGroup::NoPermission,
            IssueGroup::Refused,
            IssueGroup::Quota,
            IssueGroup::NotAsListed,
            IssueGroup::NotSupported,
            IssueGroup::Overtaken,
            IssueGroup::TookAlong,
            IssueGroup::LinkDeleted,
            IssueGroup::LinkInTrash,
            IssueGroup::LeftDrive,
            IssueGroup::MaybeOvertaken,
            IssueGroup::NotOffered,
            IssueGroup::HiddenContents,
            IssueGroup::SeveralFolders,
            IssueGroup::LinkCopy,
            IssueGroup::Documents,
            IssueGroup::Encrypted,
        ] {
            let text = group(of, google);
            assert!(!text.contains("this version doesn't know"), "{of:?}");
            said.push(text);
        }
        for of in [
            IssueReason::Folder,
            IssueReason::OtherDrive,
            IssueReason::MalwareThere,
            IssueReason::MalwareHere,
        ] {
            said.push(reason(of, None, google));
        }
        let check = FolderCheck {
            check_token: Some("c1".to_owned()),
            free_bytes: Some(1),
            ..FolderCheck::new(FolderCheckResult::Holds)
        };
        for arrive in [Arrive::Whole, Arrive::WhenOpened] {
            said.extend(found(&check, arrive, google));
        }
        for text in &said {
            assert!(
                !text.contains("OneDrive") && !text.contains(['<', '>']),
                "{text}"
            );
        }
        assert!(said.concat().contains("Your Google Drive is full"));
        assert_eq!(
            reason(IssueReason::SameName, Some(3), google),
            "3 items in this folder have this name"
        );
    }

    #[test]
    fn what_is_not_in_the_folder_is_named() {
        let paths =
            |names: &[&str]| -> Vec<String> { names.iter().map(|&name| name.to_owned()).collect() };
        assert_eq!(
            not_there((1, false), &paths(&["/Old"]), Arrive::Whole, ONEDRIVE),
            "1 folder of your OneDrive isn't in this folder: /Old. It is downloaded, unless you leave it \
             out with --exclude."
        );
        assert_eq!(
            not_there(
                (3, true),
                &paths(&["/<drive>", "/B"]),
                Arrive::Whole,
                ONEDRIVE
            ),
            "At least 3 folders of your OneDrive aren't in this folder: /<drive>, /B and 1 more. They are \
             downloaded, unless you leave them out with --exclude."
        );
        let shown = not_there((1, false), &paths(&["/Old"]), Arrive::WhenOpened, ONEDRIVE);
        assert!(shown.contains("/Old. It is shown here, unless"), "{shown}");
        let unnamed = not_there((2, false), &[], Arrive::Whole, ONEDRIVE);
        assert!(unnamed.contains("aren't in this folder. They"), "{unnamed}");
        let more = not_all_compared(Arrive::Whole, Service::of("google"));
        assert!(more.contains("your Google Drive") && more.contains("--exclude"));
        for why in [Untold::Listing, Untold::Perhaps, Untold::Lasting] {
            let said = cannot_tell(why, Arrive::Whole, Service::of("google"));
            assert!(
                said.contains("your Google Drive") && !said.contains('<'),
                "{said}"
            );
            assert_eq!(said.contains("yet"), why == Untold::Listing);
            let again = said.ends_with("Or try again in a moment.");
            assert_eq!(again, why == Untold::Perhaps);
        }
    }

    #[test]
    fn what_waits_for_an_unmetered_network_is_told() {
        let waits = |files| SyncProgress {
            metered_files: files,
            metered_bytes: 30 << 20,
            ..SyncProgress::default()
        };
        assert_eq!(
            progress(&waits(1), ONEDRIVE).as_deref(),
            Some("1 file over 10 MB waits for an unmetered network (30 MB)")
        );
        assert!(
            progress(&waits(2), ONEDRIVE)
                .unwrap()
                .starts_with("2 files over 10 MB wait ")
        );
        let said = text(&status(AccountState::Metered));
        assert!(said.contains("waiting for an unmetered network"), "{said}");
        assert!(said.contains("`asya-drive-cli sync-anyway`"), "{said}");
    }

    #[test]
    fn what_is_here_and_what_is_online_is_told() {
        use asya_drive_ipc::types::{WhenOpened, WhenOpenedResult};

        let mut here = FilesHere::new(
            FilesMode::WhenOpened,
            WhenOpened::new(WhenOpenedResult::Possible),
        );
        let said = |here: &FilesHere| {
            let one = status(AccountState::UpToDate);
            let shown = Shown {
                name: "Personal",
                service: ONEDRIVE,
                status: &one,
                path: Some("/home/ada/OneDrive"),
                root: None,
                progress: None,
                here: Some(here),
                not_opened: None,
            };
            status_text(&shown, 10_000)
        };
        // What is not known is left out, never 0.
        assert!(!said(&here).contains("online only"), "{}", said(&here));
        (here.here_bytes, here.online_bytes) = (Some(2 << 30), Some(9 << 30));
        let line = "\n  2 GB on this computer, 9 GB online only\n";
        assert!(said(&here).contains(line), "{}", said(&here));
        here.files = FilesMode::Everything;
        assert!(!said(&here).contains("online only"), "{}", said(&here));

        here.changing_to = Some(FilesMode::Everything);
        here.left_bytes = Some(3 << 20);
        here.waits_for = Some(FilesWait::Offline);
        here.remaining_files = Some(1);
        assert_eq!(
            changing(&here, ONEDRIVE).as_deref(),
            Some(
                "downloading everything, 3 MB left; it waits until OneDrive can be reached; 1 file is \
                 still online only"
            )
        );
        assert!(said(&here).contains(line), "{}", said(&here));
    }

    #[test]
    fn files_that_cannot_be_shown_say_why_and_that_nothing_was_deleted() {
        for why in [
            None,
            Some(FilesUnavailable::NoFuse),
            Some(FilesUnavailable::NotAllowed),
            Some(FilesUnavailable::PlaceTaken),
            Some(FilesUnavailable::TurnedOff),
            Some(FilesUnavailable::System),
        ] {
            let mut one = status(AccountState::FilesUnavailable);
            one.files_unavailable = why;
            let said = text(&one);
            assert!(said.contains("its files can't be shown"), "{said}");
            assert!(
                said.to_lowercase().contains("nothing was deleted"),
                "{said}"
            );
        }
        let mut one = status(AccountState::FilesUnavailable);
        one.files_unavailable = Some(FilesUnavailable::NoFuse);
        one.files_command = Some("sudo dnf install fuse3\u{202e}".to_owned());
        let said = text(&one);
        assert!(
            said.contains("installs it: sudo dnf install fuse3\\u{202e}\n"),
            "{said}"
        );
        assert!(text(&status(AccountState::MovingFiles)).contains("Nothing is deleted."));
    }

    #[test]
    fn syncing_with_nothing_moving_says_what_it_waits_for() {
        let said = |state, moving: &SyncProgress| {
            let one = status(state);
            let shown = Shown {
                name: "Personal",
                service: ONEDRIVE,
                status: &one,
                path: Some("/home/ada/OneDrive"),
                root: None,
                progress: Some(moving),
                here: None,
                not_opened: None,
            };
            status_text(&shown, 10_000)
        };
        let still = SyncProgress::default();
        let moves = SyncProgress {
            uploading: 1,
            ..SyncProgress::default()
        };
        assert!(said(AccountState::Syncing, &still).contains("nothing is moving now"));
        assert!(!said(AccountState::Syncing, &moves).contains("nothing is moving now"));
        assert!(!said(AccountState::UpToDate, &still).contains("nothing is moving now"));
    }

    #[test]
    fn files_that_could_not_be_opened_are_counted() {
        let mut files = FilesNotOpened::default();
        assert_eq!(not_opened(&files, ONEDRIVE), None);
        files.count = 1;
        let said = |files: &FilesNotOpened| not_opened(files, ONEDRIVE).unwrap();
        assert_eq!(said(&files), "1 file couldn't be opened");
        files.name = Some("<drive>\u{1b}.odt".to_owned());
        files.reason = Some(NotOpenedReason::Offline);
        assert_eq!(
            said(&files),
            "<drive>\\u{1b}.odt couldn't be opened: OneDrive couldn't be reached"
        );
        files.count = 3;
        assert_eq!(
            said(&files),
            "3 files couldn't be opened; the last was <drive>\\u{1b}.odt: OneDrive couldn't be reached"
        );
    }

    #[test]
    fn creating_a_folder_again_downloads_everything_only_where_everything_is_kept() {
        for problem in [FolderProblem::Missing, FolderProblem::Emptied] {
            let whole = way_out(problem, Arrive::Whole).unwrap();
            assert!(whole.contains("downloads everything"), "{whole}");
            let opened = way_out(problem, Arrive::WhenOpened).unwrap();
            assert!(opened.contains("--download-again"), "{opened}");
            assert!(!opened.contains("everything"), "{opened}");
        }
    }

    #[test]
    fn every_stop_the_user_can_end_names_the_command() {
        for (problem, command) in [
            (FolderProblem::Missing, "locate --download-again"),
            (FolderProblem::Replaced, "locate FOLDER"),
            (FolderProblem::Unmarked, "locate --same-folder"),
        ] {
            let mut one = status(AccountState::FolderProblem);
            one.folder_problem = Some(problem);
            assert!(text(&one).contains(command), "{}", text(&one));
        }
        assert!(text(&status(AccountState::SafetyStop)).contains("`asya-drive-cli review`"));
        let said = text(&status(AccountState::DriveReplaced));
        assert!(said.contains("use-new-drive"), "{said}");
    }

    #[test]
    fn a_trash_that_fails_and_a_full_disk_are_told() {
        let root = SyncRootStatus {
            free_bytes: Some(1 << 30),
            low_space: true,
            trash_problem: Some(TrashProblem::NoTrash),
            trash_waiting: 2,
            trash_command: Some("make one".to_owned()),
            ..SyncRootStatus::default()
        };
        assert_eq!(
            disk(&root),
            [
                "Only 1 GB is free on the folder's disk.",
                "2 changes wait: the folder's disk has no trash Asya Drive can use.",
                "This command makes one: make one",
            ]
        );
        assert_eq!(disk(&SyncRootStatus::default()), Vec::<String>::new());
        let said = |waiting| {
            let root = SyncRootStatus {
                trash_problem: Some(TrashProblem::Failed),
                trash_waiting: waiting,
                ..SyncRootStatus::default()
            };
            disk(&root).join(" ")
        };
        // Known before anything had to go there.
        assert_eq!(said(0), "The trash didn't take what was to be removed.");
        assert_eq!(
            said(1),
            "1 change waits: the trash didn't take what was to be removed."
        );
    }

    #[test]
    fn a_checked_folder_is_described_with_its_space() {
        let mut check = FolderCheck {
            files: Some(12),
            free_bytes: Some(10 << 30),
            needed_bytes: Some(2 << 30),
            space: Some(Space::Fits),
            check_token: Some("c1".to_owned()),
            ..FolderCheck::new(FolderCheckResult::Holds)
        };
        let said = found(&check, Arrive::WhenOpened, ONEDRIVE).join("\n");
        assert!(said.contains("already stay on this computer"), "{said}");
        assert!(said.contains("almost no space now; 10 GB free"), "{said}");
        assert!(!said.contains("2 GB"), "{said}");
        let said = found(&check, Arrive::Whole, ONEDRIVE).join("\n");
        assert!(said.contains("holds 12 files"), "{said}");
        assert!(
            said.contains("what is only in the folder is uploaded"),
            "{said}"
        );
        assert!(said.contains("at most 2 GB; 10 GB free"), "{said}");
        check.space = None;
        assert!(
            found(&check, Arrive::Whole, ONEDRIVE)
                .join("\n")
                .contains("isn't known yet")
        );

        let mut check = FolderCheck::refused(FolderRefusal::AlreadySynced);
        check.account_name = Some("Work\u{202e}".to_owned());
        assert_eq!(
            found(&check, Arrive::Whole, ONEDRIVE),
            ["This folder is already synced for Work\\u{202e}."]
        );
        let mut check = FolderCheck::refused(FolderRefusal::NoTrash);
        check.command = Some("sudo install".to_owned());
        assert!(
            found(&check, Arrive::Whole, ONEDRIVE)[0].ends_with("then try again: sudo install")
        );
    }

    #[test]
    fn only_a_clear_yes_is_one() {
        for yes in ["y\n", " Yes ", "YES"] {
            assert!(agreed(yes), "{yes}");
        }
        for no in ["", "\n", "n", "yeah", "no"] {
            assert!(!agreed(no), "{no}");
        }
    }

    proptest! {
        #[test]
        fn a_place_stays_on_its_line(folder in any::<String>(), name in any::<String>()) {
            let shown = place(&folder, &name);
            prop_assert!(shown.starts_with('/'));
            prop_assert!(!shown.chars().any(must_escape));
        }
    }
}
