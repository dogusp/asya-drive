//! The words of an account with a sync folder: its header in every state of DESIGN §5.2, §5.6 and
//! §5.7 that has to do with syncing, the sidebar's second line, the Folder and Transfers cards and
//! the activity list. Pure functions, as [`super::words`].

use std::path::Path;

use asya_drive_ipc::types::{
    AccountKind, AccountState, AccountStatus, ActivityEntry, ActivityKind, Direction, FilesHere,
    FilesUnavailable, FolderProblem, OutOfReach, Phase, ShowResult, SyncIssues, SyncProgress,
    SyncRootStatus, Transfer, TreeNotice, TreeProblem, is_relative_path,
};

use super::{
    files,
    format::{Clock, Rounding, ago, size, thousands, wait_end},
    issues,
    service::{Service, Words},
    system::HERE,
    view::{
        Action, ActivityRow, ActivityView, Button, FolderCard, Mark, Tone, TransferRow,
        TransfersView,
    },
};
use crate::text::{from_outside, isolated};

const TRY_AGAIN: &str = "Try again";
const CHECK_AGAIN: &str = "Check again";
const CHECK_NOW: &str = "Check now";

const CLOCK: &str = "clock";
const CLOUD: &str = "cloud";
const CLOUD_OFF: &str = "cloud-off";
const DISK: &str = "hard-drive";
const FOLDER: &str = "folder";
const FOLDER_X: &str = "folder-x";
const SHIELD: &str = "shield-exclamation-point";
const TRIANGLE: &str = "triangle-exclamation-point";

/// From how many bytes in the trash a full disk names them (DESIGN §5.6).
pub(super) const TRASH_WORTH_NAMING: u64 = 100 << 20;
/// From how many Settings names them (DESIGN §9.4).
const TRASH_SHOWN: u64 = 1 << 20;

/// Of an account whose user has not agreed that changes here reach the drive.
const ONLY_DOWNLOADS: &str =
    "This account only downloads. What you change here stays on this computer.";

/// The rows the Transfers card has room for (DESIGN §5.1).
const TRANSFER_ROWS: usize = 3;

/// `path` as people write it: `~` for the home folder, except for the home folder itself. Not
/// made safe for display: the folder field shows and gives back exactly this.
#[must_use]
pub fn tilde(path: &str, home: Option<&str>) -> String {
    home.filter(|home| home.starts_with('/') && home.len() > 1)
        .and_then(|home| Path::new(path).strip_prefix(home).ok())
        .and_then(Path::to_str)
        .filter(|rest| !rest.is_empty())
        .map_or_else(|| path.to_owned(), |rest| format!("~/{rest}"))
}

/// "1 file", "1,204 files".
#[must_use]
pub fn counted(count: u64, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        thousands(count),
        if count == 1 { one } else { many }
    )
}

fn n_files(count: u64) -> String {
    counted(count, "file", "files")
}

/// "Checking…" on the buttons that ask the daemon to look again.
#[must_use]
pub fn checking(button: Button) -> Button {
    if button.text == CHECK_AGAIN || button.text == CHECK_NOW {
        Button {
            text: "Checking…".to_owned(),
            ..button
        }
    } else {
        button
    }
}

/// What only the header of a library is made from (DESIGN §22.7). The names are text from outside.
#[derive(Debug, Clone, Copy)]
pub struct OfLibrary<'a> {
    /// "{site} - {library}".
    pub name: &'a str,
    /// The site's name; the library's where that is not known.
    pub site: &'a str,
    /// The name of its account.
    pub account: &'a str,
    /// The title of its account's page: what is in the way there. Safe to show; empty when it is not known.
    pub in_the_way: &'a str,
    /// Nothing was sent to it yet, so nobody knows whether it takes changes.
    pub untried: bool,
}

/// What the header of an account with a folder is made from.
#[derive(Debug, Clone, Copy)]
pub struct Facts<'a> {
    /// What only a library has; absent for an account.
    pub library: Option<OfLibrary<'a>>,
    /// Its status.
    pub status: &'a AccountStatus,
    /// What its service is called.
    pub service: Service,
    /// Personal or work or school.
    pub kind: AccountKind,
    /// The path of its folder, `~` for the home folder, when it is known.
    pub path: Option<&'a str>,
    /// The disk and the trash of the folder.
    pub root: Option<&'a SyncRootStatus>,
    /// What syncs.
    pub progress: Option<&'a SyncProgress>,
    /// How its files are kept, when the background service can say.
    pub files: Option<&'a FilesHere>,
    /// What time it is.
    pub clock: &'a dyn Clock,
}

impl<'a> Facts<'a> {
    /// The name of a library, which its folder is called by in a sentence.
    fn name(&self) -> &'a str {
        self.library.map_or("", |library| library.name)
    }
}

/// The circle, the texts and the buttons of a header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    /// The circle's icon.
    pub icon: &'static str,
    /// A spinner in its place.
    pub spinner: bool,
    /// The circle's tone.
    pub tone: Tone,
    /// The title.
    pub title: String,
    /// The detail line.
    pub detail: String,
    /// The secondary button.
    pub secondary: Button,
    /// The primary button.
    pub primary: Button,
}

fn open() -> Button {
    Button::new("Open folder", Action::OpenFolder)
}

fn check_again() -> Button {
    Button::new(CHECK_AGAIN, Action::CheckNow)
}

fn pause() -> Button {
    Button::new("Pause", Action::Pause)
}

fn row(
    icon: &'static str,
    tone: Tone,
    title: &str,
    detail: impl Into<String>,
    secondary: Button,
    primary: Button,
) -> Header {
    Header {
        icon,
        spinner: false,
        tone,
        title: title.to_owned(),
        detail: detail.into(),
        secondary,
        primary,
    }
}

/// The header of a state that is about the folder or about syncing; `None` for the states of the
/// sign-in, which [`super::words`] has.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept complete so it can be compared with DESIGN"
)]
pub fn header(facts: Facts<'_>) -> Option<Header> {
    let status = facts.status;
    let service = facts.service;
    let path = facts
        .path
        .map_or_else(|| service.its_folder(facts.name()), isolated);
    if let Some(header) = facts
        .library
        .and_then(|library| of_library(facts, library, &path))
    {
        return Some(header);
    }
    Some(match status.state {
        // Before there is a folder it stands in the way of choosing one, and signed out nobody could
        // sign in.
        AccountState::SetupNotFinished | AccountState::Waiting | AccountState::SignedOut
            if status.problem == Some(TreeProblem::ProviderNotOffered) =>
        {
            row(
                "cloud-exclamation-point",
                Tone::Warning,
                &not_offered(service),
                if status.state == AccountState::SignedOut {
                    "The account and your files are kept as they are, for a version of Asya Drive \
                     that can."
                } else {
                    KEPT_AS_IT_IS
                },
                Button::default(),
                if facts.path.is_some() {
                    open()
                } else {
                    Button::default()
                },
            )
        }
        AccountState::SetupNotFinished => row(
            CLOUD,
            Tone::Muted,
            "Finish setting up",
            "Choose where your files go.",
            Button::default(),
            Button::new("Continue setup", Action::ContinueSetup),
        ),
        AccountState::SetupAgain => row(
            FOLDER,
            Tone::Warning,
            "Check your folder to go on",
            format!(
                "Asya Drive's record of this {} {} Your files here and on {service} were not touched. \
                 Check your folder, and syncing goes on.",
                service.unit,
                match status.notice {
                    Some(TreeNotice::Replaced) =>
                        "couldn't be read, so it was set aside and a new one was started.",
                    Some(TreeNotice::Exchanged) =>
                        "was replaced by another, such as an old copy from a backup.",
                    Some(TreeNotice::Lost | TreeNotice::Unknown) | None =>
                        "was gone, so a new one was started.",
                }
            ),
            Button::default(),
            Button::new("Continue setup", Action::ContinueSetup),
        ),
        AccountState::SafetyStop => row(
            SHIELD,
            Tone::Warning,
            "Syncing stopped to keep your files safe",
            "Far more files than usual would be deleted. Nothing was deleted.",
            open(),
            Button::new("Review", Action::ReviewStop),
        ),
        AccountState::FolderProblem => {
            folder_problem(status.folder_problem, &path, service, facts.name())
        }
        AccountState::DiskFull => row(
            DISK,
            Tone::Warning,
            "Not enough disk space",
            disk_full(&path, facts.root, service),
            // What brings space at once comes before what only asks for less.
            if files::worth_freeing(facts.files) {
                Button::new(files::FREE_UP, Action::ManageFiles)
            } else {
                Button::new("Choose folders…", Action::ChooseFolders)
            },
            check_again(),
        ),
        AccountState::FilesUnavailable => files_unavailable(status.files_unavailable, &path),
        AccountState::MovingFiles => Header {
            spinner: true,
            ..row(
                "",
                Tone::Accent,
                "Changing how files are kept",
                format!("{path} is away for a moment. Nothing is deleted."),
                Button::default(),
                Button::default(),
            )
        },
        AccountState::DatabaseNewer => row(
            TRIANGLE,
            Tone::Warning,
            &format!("This {} needs a newer Asya Drive", service.unit),
            "A newer version of Asya Drive has synced it, and this one can't read what it left. \
             Update Asya Drive to go on. Nothing was changed.",
            Button::default(),
            open(),
        ),
        AccountState::Database => row(
            TRIANGLE,
            Tone::Warning,
            "Asya Drive can't use its record of your files",
            "It is a file on this computer; the disk may be full, or its folder not writable. \
             Nothing syncs until Asya Drive can use it, and your files stay as they are.",
            open(),
            Button::new(TRY_AGAIN, Action::CheckNow),
        ),
        AccountState::Waiting => waiting(facts),
        AccountState::Paused => row(
            "pause",
            Tone::Muted,
            "Paused",
            paused(facts.progress),
            open(),
            Button::new("Resume", Action::Resume),
        ),
        AccountState::Metered => row(
            CLOCK,
            Tone::Muted,
            "Waiting for an unmetered network",
            "Small changes still sync; large files wait.",
            Button::new("Sync anyway", Action::SyncAnyway),
            open(),
        ),
        AccountState::Offline => row(
            CLOUD_OFF,
            Tone::Muted,
            "Offline",
            if files::when_opened(facts.files) {
                "Changes will sync when you're back online. Files that are online only open when \
                 you're back online."
            } else {
                "Changes will sync when you're back online."
            },
            Button::default(),
            open(),
        ),
        AccountState::GettingReady => Header {
            spinner: true,
            ..row(
                "",
                Tone::Accent,
                "Getting ready",
                match status.phase {
                    Some(Phase::Listing) => {
                        format!(
                            "Listing what's in {}. A large one can take a few minutes.",
                            service.drive
                        )
                    }
                    Some(Phase::Scanning) => "Looking through the files in your folder.".to_owned(),
                    Some(Phase::Comparing) => {
                        format!("Comparing the files in your folder with {service}.")
                    }
                    Some(Phase::Unknown) | None => {
                        "Asya Drive is about to sync your files.".to_owned()
                    }
                },
                pause(),
                open(),
            )
        },
        AccountState::Syncing => row(
            "refresh-cw",
            Tone::Accent,
            "Syncing",
            tried_first(facts).unwrap_or_else(|| syncing(facts.progress, service)),
            pause(),
            open(),
        ),
        AccountState::UpToDate => row(
            "cloud-check",
            Tone::Success,
            "Up to date",
            up_to_date(status, facts.clock, service),
            pause(),
            open(),
        ),
        AccountState::SignedOut
        | AccountState::KeyringLocked
        | AccountState::SecretStoreMissing
        | AccountState::NoDefaultKeyring
        | AccountState::DriveReplaced
        | AccountState::Unknown => return None,
    })
}

/// What only a library has (DESIGN §22.7): its account stands in its way, or it cannot be reached though the
/// account can. In none of these is anything deleted. `folder` is its path, or what it is called.
fn of_library(facts: Facts<'_>, library: OfLibrary<'_>, folder: &str) -> Option<Header> {
    let status = facts.status;
    let account = isolated(library.account);
    let opens = || {
        if facts.path.is_some() {
            open()
        } else {
            Button::default()
        }
    };
    if status.waits_for_account == Some(true) {
        let why = match library.in_the_way {
            "" => "The account needs you first.".to_owned(),
            title => format!("{title}."),
        };
        return Some(row(
            CLOCK,
            Tone::Muted,
            &format!("Waiting for {account}"),
            format!("{why} After that this library goes on by itself. Nothing was deleted."),
            opens(),
            Button::new(&format!("Show {account}"), Action::ShowOwner),
        ));
    }
    if status.state == AccountState::Paused && status.paused_with_account == Some(true) {
        return Some(row(
            "pause",
            Tone::Muted,
            "Paused",
            format!("Syncing of {account} and its libraries is paused."),
            opens(),
            Button::new(&format!("Resume {account}"), Action::ResumeOwner),
        ));
    }
    if status.state != AccountState::Waiting || status.problem != Some(TreeProblem::DriveNotFound) {
        return None;
    }
    let email = isolated(&status.email);
    let kept = if facts.path.is_some() {
        format!("Your files in {folder} stay as they are, and Asya Drive keeps checking.")
    } else {
        "Asya Drive keeps checking.".to_owned()
    };
    Some(match status.out_of_reach {
        Some(OutOfReach::NoAccess) => row(
            SHIELD,
            Tone::Warning,
            "You can't open this library any more",
            format!(
                "{} no longer lets {email} in. Ask somebody who runs the site. {kept}",
                isolated(library.site)
            ),
            opens(),
            check_again(),
        ),
        Some(OutOfReach::NotFound | OutOfReach::Unknown) | None => row(
            "cloud-exclamation-point",
            Tone::Warning,
            "Asya Drive can't find this library",
            format!(
                "It was deleted or moved, or {email} may no longer see it; SharePoint doesn't say which. {kept}"
            ),
            opens(),
            check_again(),
        ),
    })
}

/// The first upload to a library goes alone: SharePoint tells of no library beforehand whether it takes changes.
fn tried_first(facts: Facts<'_>) -> Option<String> {
    if !facts.library.is_some_and(|library| library.untried) {
        return None;
    }
    let progress = facts.progress?;
    let first = progress
        .transfers
        .iter()
        .find(|file| !file.queued && file.direction == Direction::Upload)?;
    Some(format!(
        "Uploading {} first, to see whether this library takes changes",
        isolated(&first.name)
    ))
}

/// The files of an account that downloads them when they are opened cannot be shown (DESIGN §20.7). In none
/// of these was anything deleted, and each says so.
fn files_unavailable(why: Option<FilesUnavailable>, path: &str) -> Header {
    let again = || Button::new(TRY_AGAIN, Action::CheckNow);
    let (title, detail) = match why {
        Some(FilesUnavailable::NoFuse) => (
            "Your files can't be shown",
            format!(
                "The package fuse3 is missing on this computer. Install it, and {path} is back. \
                 Nothing was deleted."
            ),
        ),
        Some(FilesUnavailable::NotAllowed) => (
            "Your files can't be shown",
            "This computer doesn't let Asya Drive show files that aren't downloaded. Nothing was \
             deleted."
                .to_owned(),
        ),
        Some(FilesUnavailable::PlaceTaken) => (
            "Something is in the place of your folder",
            format!(
                "{path} holds files that Asya Drive didn't put there. Move them elsewhere, then try \
                 again. Nothing was deleted."
            ),
        ),
        Some(FilesUnavailable::TurnedOff) => (
            "Turn on your folder in Finder",
            "macOS asks you once before it shows a cloud folder. Open the folder and choose Enable at the \
             top of its window. Syncing then starts by itself. Nothing was deleted."
                .to_owned(),
        ),
        Some(FilesUnavailable::System) | None => (
            "Your files can't be shown",
            format!(
                "{} reported an error. Syncing waits, and nothing was deleted.",
                HERE.reports
            ),
        ),
    };
    let (secondary, primary) = match why {
        Some(FilesUnavailable::PlaceTaken) => (open(), again()),
        // It goes on by itself once that is done.
        Some(FilesUnavailable::TurnedOff) => (again(), open()),
        _ => (Button::default(), again()),
    };
    row(FOLDER_X, Tone::Warning, title, detail, secondary, primary)
}

/// The folder on this computer (DESIGN §5.6). In none of these was anything deleted.
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept in the order of DESIGN §5.6 so the two can be compared"
)]
fn folder_problem(
    problem: Option<FolderProblem>,
    path: &str,
    service: Service,
    name: &str,
) -> Header {
    let (folder, start) = (service.its_folder(name), service.its_folder_start(name));
    let locate = || Button::new("Locate folder…", Action::LocateFolder);
    let use_this = || Button::new("Use this folder…", Action::UseFolder);
    let again = || Button::new("Download again", Action::DownloadAgain);
    match problem {
        Some(FolderProblem::Missing) => row(
            FOLDER_X,
            Tone::Warning,
            &format!("{start} is missing"),
            format!(
                "{path} isn't there. If it's on a disk that isn't connected, connect it. Nothing \
                 was deleted on {service}."
            ),
            again(),
            locate(),
        ),
        Some(FolderProblem::DiskNotConnected) => row(
            DISK,
            Tone::Muted,
            &format!("The disk with {folder} isn't connected"),
            format!(
                "Syncing goes on by itself when you connect it. Nothing was deleted on {service}."
            ),
            locate(),
            check_again(),
        ),
        Some(FolderProblem::Replaced) => row(
            FOLDER_X,
            Tone::Warning,
            "Another folder is in its place",
            format!(
                "What is at {path} isn't the folder Asya Drive synced. A disk may not be \
                 connected, or the folder may come from a backup. Nothing was changed in it or on \
                 {service}."
            ),
            use_this(),
            locate(),
        ),
        Some(FolderProblem::OtherTime) => row(
            FOLDER_X,
            Tone::Warning,
            "Your folder and Asya Drive's record don't match",
            format!(
                "{path} and what Asya Drive remembers of it are from different times, as after \
                 restoring a backup. Syncing stopped so that nothing is deleted by mistake."
            ),
            locate(),
            use_this(),
        ),
        Some(FolderProblem::Emptied) => row(
            FOLDER_X,
            Tone::Warning,
            &format!("{start} is empty"),
            format!(
                "Everything in {path} is gone, so syncing stopped. Asya Drive deleted nothing on \
                 {service}."
            ),
            open(),
            again(),
        ),
        Some(FolderProblem::Unmarked) => row(
            FOLDER_X,
            Tone::Warning,
            &format!("Is this still {folder}?"),
            format!(
                "The file Asya Drive knows {path} by, .asya-drive-root, was deleted. If this is \
                 the folder you have been syncing, go on with it. Nothing was changed."
            ),
            locate(),
            Button::new("Go on with this folder…", Action::GoOnWithFolder),
        ),
        Some(FolderProblem::OthersCanWrite) => row(
            SHIELD,
            Tone::Warning,
            &format!("Other people can change {folder}"),
            format!(
                "Other users of this computer can write to {path}, so Asya Drive doesn't sync \
                 into it. In your file manager, open the folder's properties and let only you \
                 change it."
            ),
            open(),
            check_again(),
        ),
        Some(FolderProblem::Unreadable) => row(
            FOLDER_X,
            Tone::Warning,
            &format!("Asya Drive can't open {folder}"),
            format!(
                "The system didn't let Asya Drive open {path}: you may have no permission, or the \
                 disk reported an error. Syncing waits, and nothing was deleted."
            ),
            Button::default(),
            check_again(),
        ),
        Some(FolderProblem::ReadOnly) => row(
            DISK,
            Tone::Warning,
            &format!("{start} can't be changed"),
            format!(
                "The disk with {path} is read-only at the moment{}. Syncing waits.",
                HERE.read_only_after
            ),
            open(),
            check_again(),
        ),
        Some(FolderProblem::Unknown) | None => row(
            FOLDER_X,
            Tone::Warning,
            &format!("Asya Drive can't use {folder}"),
            format!(
                "Something is wrong with {path} that this window can't describe. Syncing waits, \
                 and nothing was deleted."
            ),
            open(),
            check_again(),
        ),
    }
}

/// The title about an account whose service this version of Asya Drive has not, or has switched off
/// (DESIGN §18.6).
pub(super) fn not_offered(service: Service) -> String {
    format!("This version of Asya Drive can't sync {service}")
}

/// What becomes of it. Nothing on this page could help, so it has no button for that.
pub(super) const KEPT_AS_IT_IS: &str = "The account, its sign-in and your files are kept as they are, \
                                        for a version of Asya Drive that can.";

fn disk_full(path: &str, root: Option<&SyncRootStatus>, service: Service) -> String {
    let trashed = root
        .and_then(|root| root.trashed_bytes)
        .filter(|bytes| *bytes >= TRASH_WORTH_NAMING)
        .map(|bytes| {
            format!(
                " {} is in {trash} from Asya Drive; emptying {trash} frees it.",
                size(bytes, Rounding::Down),
                trash = service.trash
            )
        })
        .unwrap_or_default();
    format!(
        "Syncing waits: too little is free on the disk with {path}, and Asya Drive leaves the last \
         of it to other programs. Nothing was deleted.{trashed}"
    )
}

/// The service cannot be asked now (DESIGN §5.6, "OneDrive and Asya Drive's record of it").
#[allow(
    clippy::too_many_lines,
    reason = "one table, kept complete so it can be compared with DESIGN"
)]
fn waiting(facts: Facts<'_>) -> Header {
    let status = facts.status;
    let service = facts.service;
    let Words {
        start,
        own,
        drive,
        company,
        company_start,
        ..
    } = *service;
    let time = status.retry_at.map(|at| wait_end(at, facts.clock));
    let check_now = || Button::new(CHECK_NOW, Action::CheckNow);
    match status.problem {
        Some(TreeProblem::ChangesUnreadable) => row(
            CLOCK,
            Tone::Muted,
            &format!("Waiting to check {service} again"),
            format!(
                "Asya Drive couldn't read {company}'s list of changes to its end several times, \
                 so it waits before it asks again, {}. Your files stay as they are; changes sync \
                 after that.",
                time.map_or_else(|| "in a few hours".to_owned(), |time| format!("at {time}"))
            ),
            open(),
            check_now(),
        ),
        Some(TreeProblem::ListedTooOften) => row(
            CLOCK,
            Tone::Muted,
            &format!("Waiting to check {service} again"),
            format!(
                "{start} kept asking Asya Drive to list all your files from the start, so it \
                 waits before it does, {}. Your files stay as they are; changes sync after that.",
                time.map_or_else(
                    || "for a few hours".to_owned(),
                    |time| format!("until {time}")
                )
            ),
            open(),
            check_now(),
        ),
        Some(TreeProblem::Throttled) => row(
            CLOCK,
            Tone::Muted,
            &format!("Waiting for {company}"),
            format!(
                "{company_start} asked Asya Drive to slow down. Syncing goes on by itself {}.",
                time.map_or_else(
                    || "in a few minutes".to_owned(),
                    |time| format!("at {time}")
                )
            ),
            Button::default(),
            open(),
        ),
        Some(TreeProblem::Provider) => row(
            CLOUD_OFF,
            Tone::Muted,
            &format!("Waiting for {company}"),
            format!(
                "{company_start} keeps answering with an error. Asya Drive tries again by itself; \
                 your files stay as they are."
            ),
            open(),
            check_again(),
        ),
        Some(TreeProblem::DriveNotFound) => row(
            "cloud-exclamation-point",
            Tone::Warning,
            &format!("{company_start} can't find {drive}"),
            format!(
                "{company_start} says the {own} of {} isn't there. That can pass; if it doesn't, \
                 {}. Asya Drive deleted nothing on this computer and keeps checking.",
                isolated(&status.email),
                match facts.kind {
                    AccountKind::Work => "your organisation may have removed it",
                    AccountKind::Personal | AccountKind::Unknown => "it may have been closed",
                }
            ),
            open(),
            check_again(),
        ),
        _ => row(
            TRIANGLE,
            Tone::Warning,
            "Syncing is waiting",
            "Asya Drive ran into a problem it can't describe here. Your files stay as they are.",
            open(),
            check_again(),
        ),
    }
}

/// The downloads that run because their files were opened.
fn opened(progress: Option<&SyncProgress>) -> impl Iterator<Item = &Transfer> {
    progress
        .into_iter()
        .flat_map(|progress| &progress.transfers)
        .filter(|transfer| transfer.fetch.is_some())
}

/// The detail of a paused account: a file the user opens is downloaded all the same (DESIGN §20.6).
fn paused(progress: Option<&SyncProgress>) -> String {
    const PAUSED: &str = "Nothing syncs until you resume.";
    let mut opened = opened(progress);
    match (opened.next(), opened.count()) {
        (None, _) => PAUSED.to_owned(),
        (Some(one), 0) => format!(
            "{PAUSED} Downloading {}, because it was opened.",
            isolated(&one.name)
        ),
        (Some(_), more) => format!(
            "{PAUSED} Downloading {}, because they were opened.",
            n_files(u64::try_from(more).unwrap_or(u64::MAX).saturating_add(1))
        ),
    }
}

/// The detail while files come because they were opened: the user waits for those.
fn fetching(progress: &SyncProgress) -> Option<String> {
    let all: Vec<&Transfer> = opened(Some(progress)).collect();
    match all[..] {
        [] => None,
        [one] => Some(match &one.opened_by {
            Some(program) => format!(
                "Downloading {} for {}",
                isolated(&one.name),
                isolated(program)
            ),
            None => format!("Downloading {}, because it was opened", isolated(&one.name)),
        }),
        _ => {
            // What is not known of one is not known of all.
            let left = all
                .iter()
                .map(|file| file.size.map(|size| size.saturating_sub(file.done)))
                .try_fold(0_u64, |sum, left| Some(sum.saturating_add(left?)))
                .filter(|left| *left > 0)
                .map(|left| format!(" · {} left", size(left, Rounding::Up)))
                .unwrap_or_default();
            Some(format!(
                "Downloading {}{left}",
                counted(
                    u64::try_from(all.len()).unwrap_or(u64::MAX),
                    "opened file",
                    "opened files"
                )
            ))
        }
    }
}

/// The detail while files move (DESIGN §5.7). A figure the daemon gives as 0 is not written: it
/// may only not know it.
fn syncing(progress: Option<&SyncProgress>, service: Service) -> String {
    let Some(progress) = progress else {
        return "Bringing your files up to date.".to_owned();
    };
    if let Some(fetching) = fetching(progress) {
        return fetching;
    }
    let left = left(progress);
    match (progress.downloading, progress.uploading) {
        (0, 0) if progress.confirming > 0 => format!(
            "Checking with {service} whether {} really deleted",
            counted(progress.confirming, "file was", "files were")
        ),
        (0, 0) if progress.applying > 0 => {
            format!(
                "Applying {}",
                counted(progress.applying, "change", "changes")
            )
        }
        (0, 0) => "Bringing your files up to date.".to_owned(),
        (down, 0) => format!("{} downloading{left}{}", n_files(down), beside(progress)),
        (0, up) => format!("{} uploading{left}{}", n_files(up), beside(progress)),
        (down, up) => format!(
            "{} downloading, {} uploading{left}{}",
            thousands(down),
            thousands(up),
            beside(progress)
        ),
    }
}

/// " · 48 MB left". Nothing while the size of a file on its way is not known: the daemon counts that one as
/// nothing, and what is not known of one is not known of all.
fn left(progress: &SyncProgress) -> String {
    let unknown = progress
        .transfers
        .iter()
        .any(|file| !file.queued && file.size.is_none());
    if unknown || progress.bytes_left == 0 {
        String::new()
    } else {
        format!(" · {} left", size(progress.bytes_left, Rounding::Up))
    }
}

/// " · 5,385 changes to apply", beside files on their way: a few small ones are not all there is to do.
fn beside(progress: &SyncProgress) -> String {
    if progress.applying == 0 {
        return String::new();
    }
    format!(
        " · {} to apply",
        counted(progress.applying, "change", "changes")
    )
}

/// "2 files to review": they are looked at, though nothing of them is left to sync.
fn to_review(count: u64) -> String {
    format!("{} to review", n_files(count))
}

fn up_to_date(status: &AccountStatus, clock: &dyn Clock, service: Service) -> String {
    let checked = status
        .last_sync
        .map(|then| format!("Checked {}", ago(then, clock)));
    let fix = status
        .files_to_fix
        .filter(|count| *count > 0)
        .map(|count| format!("{} can't sync", n_files(count)));
    let review = status
        .files_to_review
        .filter(|count| *count > 0)
        .map(to_review);
    let wait = status
        .files_waiting
        .filter(|count| *count > 0)
        .map(|count| counted(count, "file waits", "files wait"));
    // A number that is absent is not 0.
    let unknown = status
        .files_to_fix
        .is_none()
        .then(|| "Files that can't sync aren't known yet".to_owned());
    let parts: Vec<String> = [checked, fix, unknown, review, wait]
        .into_iter()
        .flatten()
        .collect();
    if parts.is_empty() {
        format!("Your folder and {} are in step.", service.drive)
    } else {
        parts.join(" · ")
    }
}

/// The sidebar's second line and the dot (DESIGN §5.2, §5.6). `status` is absent for an account
/// whose status was not read yet.
#[must_use]
pub fn sidebar(
    state: AccountState,
    status: Option<&AccountStatus>,
    progress: Option<&SyncProgress>,
    service: Service,
) -> (String, Tone) {
    let attention = ("Needs attention", Tone::Warning);
    let (text, tone) = match state {
        AccountState::SetupNotFinished => ("Setup not finished", Tone::Muted),
        AccountState::KeyringLocked => (HERE.waiting_shortly, Tone::Muted),
        AccountState::SignedOut
        | AccountState::SecretStoreMissing
        | AccountState::NoDefaultKeyring
        | AccountState::DriveReplaced
        | AccountState::SafetyStop
        | AccountState::DatabaseNewer
        | AccountState::Database
        | AccountState::SetupAgain
        | AccountState::FilesUnavailable
        | AccountState::DiskFull => attention,
        AccountState::MovingFiles => ("Changing…", Tone::Accent),
        AccountState::FolderProblem => match status.and_then(|status| status.folder_problem) {
            Some(FolderProblem::DiskNotConnected) => ("Disk not connected", Tone::Muted),
            _ => attention,
        },
        AccountState::Waiting => match status.map(|status| status.problem) {
            Some(Some(TreeProblem::ChangesUnreadable | TreeProblem::ListedTooOften)) => {
                ("Waiting to check again", Tone::Muted)
            }
            Some(Some(TreeProblem::Throttled | TreeProblem::Provider)) => {
                return (format!("Waiting for {}", service.company), Tone::Muted);
            }
            Some(_) => attention,
            None => ("Waiting", Tone::Muted),
        },
        AccountState::Paused => ("Paused", Tone::Muted),
        AccountState::Offline => ("Offline", Tone::Muted),
        AccountState::Metered => ("Large files wait", Tone::Muted),
        AccountState::GettingReady => ("Getting ready", Tone::Accent),
        AccountState::Syncing => {
            let moving = progress.map_or(0, |progress| {
                progress.downloading.saturating_add(progress.uploading)
            });
            if moving > 0 {
                return (format!("Syncing {}", n_files(moving)), Tone::Accent);
            }
            ("Syncing", Tone::Accent)
        }
        AccountState::UpToDate => {
            let fix = status.and_then(|status| status.files_to_fix).unwrap_or(0);
            if fix > 0 {
                // A green dot would hide that a file never arrives.
                return (format!("{} can't sync", n_files(fix)), Tone::Warning);
            }
            let review = status
                .and_then(|status| status.files_to_review)
                .unwrap_or(0);
            if review > 0 {
                return (to_review(review), Tone::Warning);
            }
            if status.is_some_and(|status| status.files_to_fix.is_none()) {
                // Green would say that every file arrives.
                return ("Up to date".to_owned(), Tone::Muted);
            }
            ("Up to date", Tone::Success)
        }
        AccountState::Unknown => ("", Tone::Muted),
    };
    (text.to_owned(), tone)
}

/// The shape of the mark beside those words, whose tone [`sidebar`] gives.
#[must_use]
pub fn mark(state: AccountState, tone: Tone) -> Mark {
    match tone {
        Tone::Success => Mark::Done,
        Tone::Accent => Mark::Working,
        Tone::Warning | Tone::Danger => Mark::Attention,
        Tone::Muted if state == AccountState::Paused => Mark::Paused,
        Tone::Muted => Mark::Waits,
    }
}

/// Whether a state comes and goes by itself as files change: its details are not read out, and
/// neither is a change to another of these (DESIGN §5.7).
#[must_use]
pub fn is_quiet(state: AccountState) -> bool {
    matches!(
        state,
        AccountState::GettingReady
            | AccountState::Syncing
            | AccountState::Metered
            | AccountState::UpToDate
    )
}

/// Whether the sidebar's words for `state` need the account's status.
#[must_use]
pub fn sidebar_needs_status(state: AccountState) -> bool {
    matches!(
        state,
        AccountState::FolderProblem | AccountState::Waiting | AccountState::UpToDate
    )
}

/// The Folder card (DESIGN §5.1, §5.7).
#[must_use]
pub fn folder_card(
    path: &str,
    progress: Option<&SyncProgress>,
    issues: Option<&SyncIssues>,
    root: Option<&SyncRootStatus>,
) -> FolderCard {
    // Nothing is said before it is known.
    let one_way = root.is_some_and(|root| !root.two_way);
    let line = progress
        .and_then(|progress| Some((progress.synced_files?, progress.total_files?)))
        .filter(|(done, total)| done < total)
        .map(|(done, total)| {
            format!(
                "{} of {} on this computer",
                thousands(done),
                counted(total, "file is", "files are")
            )
        })
        .unwrap_or_default();
    FolderCard {
        path: from_outside(path),
        line,
        note: if one_way { ONLY_DOWNLOADS } else { "" },
        both_ways: if one_way {
            Button::new("Sync both ways…", Action::SyncBothWays)
        } else {
            Button::default()
        },
        files: issues::link(issues),
        ..FolderCard::default()
    }
}

/// "About 340 MB", for Settings; empty where the figure says nothing or is not known.
#[must_use]
pub fn trashed(root: Option<&SyncRootStatus>) -> String {
    root.and_then(|root| root.trashed_bytes)
        .filter(|bytes| *bytes >= TRASH_SHOWN)
        .map(|bytes| format!("About {}", size(bytes, Rounding::Nearest)))
        .unwrap_or_default()
}

/// The Transfers card (DESIGN §5.7): the first files, then how many more there are.
#[must_use]
pub fn transfers(progress: &SyncProgress) -> TransfersView {
    let listed = u64::try_from(progress.transfers.len()).unwrap_or(u64::MAX);
    // Those the user waits for first; the daemon's order holds for the rest.
    let rows: Vec<TransferRow> = opened(Some(progress))
        .chain(
            progress
                .transfers
                .iter()
                .filter(|transfer| transfer.fetch.is_none()),
        )
        .take(TRANSFER_ROWS)
        .map(transfer)
        .collect();
    let shown = u64::try_from(rows.len()).unwrap_or(u64::MAX);
    let more = listed
        .saturating_add(progress.more_transfers)
        .saturating_sub(shown);
    TransfersView {
        rows,
        more: if more == 0 {
            String::new()
        } else {
            format!("and {} more", thousands(more))
        },
    }
}

/// A file on its way; one that was opened says by which program, and can be stopped (DESIGN §20.6).
fn transfer(transfer: &Transfer) -> TransferRow {
    let row = on_its_way(transfer);
    let Some(fetch) = transfer.fetch else {
        return row;
    };
    let by = transfer.opened_by.as_deref().map_or_else(
        || "Opened just now".to_owned(),
        |program| format!("Opened by {}", isolated(program)),
    );
    TransferRow {
        fetch: fetch.to_string(),
        stop: format!("Stop downloading {}", isolated(&transfer.name)),
        spoken: format!("{}, {by}", row.spoken),
        by,
        ..row
    }
}

fn on_its_way(transfer: &Transfer) -> TransferRow {
    let name = from_outside(&transfer.name);
    let icon = match transfer.direction {
        Direction::Upload => "arrow-up",
        Direction::Download => "arrow-down",
        Direction::Unknown => "file",
    };
    if transfer.queued {
        return TransferRow {
            icon,
            figure: "queued".to_owned(),
            filled: 0.0,
            spoken: format!("{name}, queued"),
            name,
            ..TransferRow::default()
        };
    }
    let done = size(transfer.done, Rounding::Down);
    let Some(total) = transfer.size.filter(|size| *size > 0) else {
        return TransferRow {
            icon,
            spoken: format!("{name}, {done}"),
            figure: done,
            filled: 0.0,
            name,
            ..TransferRow::default()
        };
    };
    let share = u128::from(transfer.done.min(total)) * 1000 / u128::from(total);
    let share = u32::try_from(share).unwrap_or(1000);
    TransferRow {
        icon,
        figure: format!("{done} of {}", size(total, Rounding::Nearest)),
        filled: f64::from(share) / 1000.0,
        spoken: format!(
            "{name}, {}, {} percent",
            match transfer.direction {
                Direction::Upload => "uploading",
                Direction::Download | Direction::Unknown => "downloading",
            },
            share / 10
        ),
        name,
        ..TransferRow::default()
    }
}

/// Whether an entry tells of a folder that was left out and of files that stayed in it.
#[must_use]
pub fn stayed(entry: &ActivityEntry) -> bool {
    entry.kind == ActivityKind::RemovedHere && entry.count > 0
}

/// The path an entry of the activity can be shown at, inside the sync folder. One about several
/// files, or about what went to the trash, has none.
#[must_use]
pub fn activity_path(entry: &ActivityEntry) -> Option<String> {
    let there = if entry.kind == ActivityKind::RemovedHere {
        // It counts the files that stayed, and the folder with them.
        stayed(entry)
    } else {
        what_was_done(entry.kind).there && entry.count <= 1
    };
    let name = entry.name.as_ref().filter(|_| there)?;
    let path = if entry.folder.is_empty() {
        name.clone()
    } else {
        format!("{}/{name}", entry.folder)
    };
    is_relative_path(&path).then_some(path)
}

/// Whether an entry leads to the page of conflicts: there are some, and it is about one that both versions
/// were kept of. One the user has decided about leads to its file, as there is nothing left to choose.
#[must_use]
pub fn leads_to_conflicts(entry: &ActivityEntry, conflicts: u64) -> bool {
    entry.kind == ActivityKind::KeptBoth && conflicts > 0
}

/// The rows of the activity list, newest first (DESIGN §5.1, §5.7).
#[must_use]
pub fn activity(
    entries: &[ActivityEntry],
    conflicts: u64,
    service: Service,
    clock: &dyn Clock,
) -> ActivityView {
    ActivityView {
        shows: true,
        rows: entries
            .iter()
            .map(|entry| {
                let conflict = leads_to_conflicts(entry, conflicts);
                let row = activity_row(entry, service, clock);
                ActivityRow {
                    shows: row.shows || conflict,
                    conflict,
                    ..row
                }
            })
            .collect(),
    }
}

/// What was done to a file.
struct Done {
    kind: ActivityKind,
    icon: &'static str,
    /// With places [`Service::fill`] fills.
    words: &'static str,
    /// It is where the entry says, so the file manager can show it.
    there: bool,
}

const fn done(kind: ActivityKind, icon: &'static str, words: &'static str) -> Done {
    Done {
        kind,
        icon,
        words,
        there: true,
    }
}

/// Every kind of entry: one the background service learns to tell is one more row here.
const DONE: &[Done] = &[
    done(ActivityKind::Downloaded, "arrow-down", "Downloaded"),
    done(ActivityKind::Updated, "refresh-cw", "Updated"),
    done(ActivityKind::KeptBoth, "files", "Conflict · both kept"),
    done(
        ActivityKind::KeptRemote,
        "check",
        "Conflict · kept the version of {service}",
    ),
    done(
        ActivityKind::KeptLocal,
        "check",
        "Conflict · kept this computer's version",
    ),
    done(ActivityKind::FolderAdded, FOLDER, "Folder added"),
    done(ActivityKind::Moved, "file", "Moved"),
    done(ActivityKind::Uploaded, "arrow-up", "Uploaded"),
    done(
        ActivityKind::UpdatedThere,
        "refresh-cw",
        "Updated on {service}",
    ),
    done(
        ActivityKind::FolderAddedThere,
        FOLDER,
        "Folder added on {service}",
    ),
    done(ActivityKind::MovedThere, "file", "Moved on {service}"),
    Done {
        there: false,
        ..done(ActivityKind::Recycled, "trash", "{binned}")
    },
    Done {
        there: false,
        ..done(ActivityKind::Trashed, "trash", "{trashed}")
    },
    Done {
        there: false,
        ..done(
            ActivityKind::OnlineOnlyRemoved,
            "trash",
            "Deleted on {service}",
        )
    },
    done(ActivityKind::Kept, FOLDER, "Kept: something new was in it"),
    done(ActivityKind::FreedUp, CLOUD, "Freed up"),
    done(ActivityKind::AlwaysKept, "check", "Always kept"),
    Done {
        there: false,
        ..done(
            ActivityKind::RemovedHere,
            "trash",
            "Removed from this computer (in {here})",
        )
    },
];

/// One a newer background service tells of.
const CHANGED: Done = Done {
    there: false,
    ..done(ActivityKind::Unknown, "file", "Changed")
};

fn what_was_done(kind: ActivityKind) -> &'static Done {
    DONE.iter()
        .find(|done| done.kind == kind)
        .unwrap_or(&CHANGED)
}

/// A row of the activity.
#[must_use]
pub fn activity_row(entry: &ActivityEntry, service: Service, clock: &dyn Clock) -> ActivityRow {
    let done = what_was_done(entry.kind);
    let icon = done.icon;
    let stayed = stayed(entry);
    let action = if stayed {
        format!("Partly removed; {} stayed", n_files(entry.count))
    } else {
        service.fill(done.words)
    };
    let name = match &entry.name {
        Some(name) => from_outside(name),
        None if matches!(
            entry.kind,
            ActivityKind::FolderAdded | ActivityKind::FolderAddedThere
        ) =>
        {
            counted(entry.count, "folder", "folders")
        }
        None => n_files(entry.count),
    };
    let folder = if entry.folder.is_empty() {
        "Top level".to_owned()
    } else {
        from_outside(&entry.folder)
    };
    let place = match (entry.kind, &entry.moved_from, &entry.other_name) {
        (ActivityKind::Moved | ActivityKind::MovedThere, Some(from), _) => {
            format!("{} · was {}", isolated(&folder), isolated(from))
        }
        (ActivityKind::KeptBoth, _, Some(other)) => {
            format!("{} · also as {}", isolated(&folder), isolated(other))
        }
        (ActivityKind::Downloaded, ..) if entry.opened_by.is_some() => format!(
            "{} · opened by {}",
            isolated(&folder),
            isolated(entry.opened_by.as_deref().unwrap_or_default())
        ),
        _ => folder,
    };
    let time = ago(entry.at, clock);
    ActivityRow {
        id: entry.id.to_string(),
        icon,
        spoken: format!("{action}: {}, {place}, {time}", isolated(&name)),
        shows: stayed || activity_path(entry).is_some(),
        stayed,
        conflict: false,
        name,
        place,
        action,
        time,
    }
}

/// What a toast says when something could not be shown in the file manager (DESIGN §5.8), and the
/// path it offers to copy; `None` when there is nothing to say. `name` is what was to be shown,
/// `path` the folder it is in; `own` when that is the account's folder itself.
#[must_use]
pub fn not_shown(
    result: ShowResult,
    name: &str,
    path: &str,
    own: bool,
) -> Option<(String, Option<String>)> {
    let name = isolated(name);
    let said = |text: String| Some((text, None));
    match result {
        ShowResult::Shown | ShowResult::Cancelled => None,
        // The page shows what is wrong with the folder.
        ShowResult::Gone | ShowResult::NotAFolder if own => None,
        ShowResult::Gone | ShowResult::NotAFolder => said(format!("{name} isn't there any more.")),
        ShowResult::Unreadable => said(format!("You don't have permission to open {name}.")),
        ShowResult::TimedOut => said(
            "Your desktop hasn't opened the folder yet. If nothing appears, try again.".to_owned(),
        ),
        ShowResult::Failed | ShowResult::Unknown => Some((
            format!(
                "Asya Drive couldn't open a file manager. The folder is {}.",
                isolated(path)
            ),
            Some(path.to_owned()),
        )),
    }
}

#[cfg(test)]
#[path = "states_tests.rs"]
mod tests;
