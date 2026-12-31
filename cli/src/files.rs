//! The commands about files on demand (DESIGN §20.8): what is on this computer and what is online only, how
//! files are kept, what is always kept, downloading once and freeing space; and the choice between the two
//! ways in `setup`.
//!
//! Freeing space removes only what the drive is known to have, which the service checks for each file. While the
//! user is asked nothing waits to be done: a change the service holds is made when its time is over, whether the
//! user has answered by then or not. After the yes the amount is looked at once more (`is_clearly_more`).

use std::{collections::HashSet, fmt::Write as _, time::Duration};

use asya_drive_ipc::{
    DaemonClient, DaemonError, Error as IpcError,
    types::{
        AlwaysKept, AlwaysKeptPage, ChangeFilesAnswer, ChangeFilesResult, ChangeStep, FilesAnswer,
        FilesHere, FilesMode, FilesNotOpened, FilesResult, FolderCheck, FolderCheckResult, FreedUp,
        FreedUpResult, PAGE_MAX, PathRefusal, PathsAre, RefusedPath, StayedFile, StayedReason,
        TellBy, UNDO_HOLD_LIMIT, WhenOpened, WhenOpenedResult,
    },
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    arguments::{FileAction, Files, OnDrive, Setup},
    decide::{consent, refused},
    libraries::places,
    run::{Failure, note, pick, print},
    service::{Place, Service},
    show,
    sync::{account_json, drive_of, heading, tell},
    words::{self, Arrive},
};

/// How often it is asked how far freeing space is.
const FREEING_POLL: Duration = Duration::from_millis(300);

/// What is said when the service's answer is none this version knows.
const UNKNOWN_ANSWER: &str = "the service answered something this version doesn't know; <run files> \
                              shows how it is";

/// What the first way means.
const WHEN_OPENED: &str = "Files download when you open them: you see all of them here, and they take almost \
                           no space until then. Files you haven't opened need the internet.";

/// What the second means.
const EVERYTHING: &str = "Every file is downloaded now and opens without the internet.";

/// Whether files can download when they are opened.
pub(crate) fn is_possible(when_opened: &WhenOpened) -> bool {
    when_opened.result == WhenOpenedResult::Possible
}

/// Why files can't download when they are opened, with what helps (DESIGN §20.2); `None` when they can.
pub(crate) fn why_not(when_opened: &WhenOpened) -> Option<String> {
    let system = when_opened
        .file_system
        .as_deref()
        .map_or_else(|| "its file system".to_owned(), escape);
    let mut text = match when_opened.result {
        WhenOpenedResult::Possible => return None,
        WhenOpenedResult::Flatpak => {
            "The Flatpak of Asya Drive can't do this: Flatpak doesn't let apps show files that aren't \
             downloaded. The .rpm and .deb packages can."
                .to_owned()
        }
        WhenOpenedResult::NoFuse => {
            "It needs the package fuse3, which isn't on this computer.".to_owned()
        }
        WhenOpenedResult::NotAllowed => {
            "This computer doesn't let programs show files that aren't downloaded. Its administrator can \
             allow it."
                .to_owned()
        }
        WhenOpenedResult::FileSystem => format!(
            "This disk ({system}) can't hold files that aren't downloaded. Choose a folder on another disk."
        ),
        WhenOpenedResult::NotNtfs => format!(
            "It works only on a disk with the NTFS file system; this one has {system}. Choose a folder on \
             another disk, such as C:."
        ),
        WhenOpenedResult::WindowsTooOld => {
            "It needs Windows 10, version 1709 or newer.".to_owned()
        }
        WhenOpenedResult::MacBuild => {
            "This version of Asya Drive for the Mac can't do this yet.".to_owned()
        }
        WhenOpenedResult::FolderInUse => in_use(when_opened.programs.as_deref()),
        WhenOpenedResult::Unknown => "This can't be used here.".to_owned(),
    };
    if let Some(command) = &when_opened.command {
        text.push_str(" This command installs it: ");
        text.push_str(&escape(command));
    }
    if let Some(details) = &when_opened.details {
        text.push_str(" (");
        text.push_str(&escape(details));
        text.push(')');
    }
    Some(text)
}

/// That programs have files of the folder open.
fn in_use(programs: Option<&[String]>) -> String {
    match programs {
        None | Some([]) => {
            "A program has files of this folder open. Close it, then try again.".to_owned()
        }
        Some([one]) => format!(
            "{} has files of this folder open. Close it, then try again.",
            escape(one)
        ),
        Some(programs) => {
            let names: Vec<String> = programs.iter().map(|name| escape(name)).collect();
            format!(
                "These programs have files of this folder open: {}. Close them, then try again.",
                names.join(", ")
            )
        }
    }
}

/// How `setup` has the files of an account kept.
pub(crate) struct Keeping {
    /// `None` with a service that doesn't know the choice: it keeps everything.
    pub(crate) files: Option<FilesMode>,
    /// The system keeps the folder, so the one that was checked is of no use.
    pub(crate) by_system: bool,
    /// What that means, for the user.
    pub(crate) said: Option<String>,
}

impl Keeping {
    pub(crate) fn arrive(&self) -> Arrive {
        match self.files {
            Some(FilesMode::WhenOpened) => Arrive::WhenOpened,
            Some(FilesMode::Everything | FilesMode::Unknown) | None => Arrive::Whole,
        }
    }
}

/// How the files are to be kept: as the command line says, else downloaded when they are opened where that can
/// be. A script gets what it asked for or nothing.
pub(crate) fn keeping(asked: &Setup, check: &FolderCheck) -> Result<Keeping, Failure> {
    let when_opened = check.when_opened.as_ref();
    let possible = when_opened.is_some_and(is_possible);
    let by_system = possible && when_opened.is_some_and(|when| when.folder_by_system == Some(true));
    if check.check_token.is_none() && !by_system {
        // The folder itself can't be used, which is said instead.
        return Ok(Keeping {
            files: None,
            by_system: false,
            said: None,
        });
    }
    let everything = |said: String| Keeping {
        files: Some(FilesMode::Everything),
        by_system: false,
        said: Some(said),
    };
    let wants_it = asked.files == Some(FilesMode::WhenOpened);
    let Some(when_opened) = when_opened else {
        return if wants_it {
            Err(refused(
                "nothing was set up: the background service doesn't know --when-opened, as it may be \
                 another version than this program. Log out and back in, then try again",
            ))
        } else {
            Ok(Keeping {
                files: None,
                by_system: false,
                said: None,
            })
        };
    };
    if let Some(why) = why_not(when_opened) {
        return if wants_it {
            Err(refused(format!(
                "nothing was set up: files can't be downloaded when they are opened here. {why}"
            )))
        } else if asked.files.is_none() {
            Ok(everything(format!(
                "{EVERYTHING} Files that download when they are opened can't be had here: {why}"
            )))
        } else {
            Ok(everything(EVERYTHING.to_owned()))
        };
    }
    if by_system && asked.folder.is_some() {
        if wants_it {
            return Err(refused(
                "nothing was set up: macOS keeps files that download when you open them in a folder of its \
                 own; leave FOLDER out",
            ));
        }
        if asked.files.is_none() {
            return Ok(everything(format!(
                "{EVERYTHING} macOS keeps files that download when you open them in a folder of its own; \
                 leave FOLDER out to have that."
            )));
        }
    }
    Ok(if asked.files == Some(FilesMode::Everything) {
        everything(EVERYTHING.to_owned())
    } else {
        Keeping {
            files: Some(FilesMode::WhenOpened),
            by_system,
            said: Some(WHEN_OPENED.to_owned()),
        }
    })
}

/// How the account's files are kept and what of them is here; `None` when it has no folder, or the service is
/// older than the question.
pub(crate) async fn here(
    daemon: &DaemonClient,
    account: &str,
) -> Result<Option<FilesHere>, IpcError> {
    match daemon.files_here(account).await {
        Ok(here) => Ok(Some(here)),
        Err(IpcError::NotSupported(_)) => Ok(None),
        Err(error) if matches!(error.daemon_error(), Some(DaemonError::NoSyncRoot(_))) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The files of the account that could not be opened; `None` as with [`here`].
pub(crate) async fn not_opened(
    daemon: &DaemonClient,
    account: &str,
) -> Result<Option<FilesNotOpened>, IpcError> {
    match daemon.files_not_opened(account).await {
        Ok(files) => Ok(Some(files)),
        Err(IpcError::NotSupported(_)) => Ok(None),
        Err(error) if matches!(error.daemon_error(), Some(DaemonError::NoSyncRoot(_))) => Ok(None),
        Err(error) => Err(error),
    }
}

/// How the files of an account that has a folder come to this computer.
pub(crate) async fn arrive(daemon: &DaemonClient, account: &str) -> Result<Arrive, IpcError> {
    let here = here(daemon, account).await?;
    Ok(here.as_ref().map_or(Arrive::Whole, words::arrive_of))
}

pub(crate) fn when_opened_json(when_opened: &WhenOpened) -> Value {
    json!({
        "result": when_opened.result,
        "command": when_opened.command,
        "programs": when_opened.programs,
        "file_system": when_opened.file_system,
        "folder_by_system": when_opened.folder_by_system,
        "details": when_opened.details,
    })
}

pub(crate) fn here_json(here: &FilesHere) -> Value {
    json!({
        "files": here.files,
        "changing_to": here.changing_to,
        "left_bytes": here.left_bytes,
        "waits_for": here.waits_for,
        "remaining_files": here.remaining_files,
        "when_opened": when_opened_json(&here.when_opened),
        "here_bytes": here.here_bytes,
        "online_bytes": here.online_bytes,
        "online_files": here.online_files,
        "freeable_bytes": here.freeable_bytes,
        "free_bytes": here.free_bytes,
    })
}

/// Shows what is on this computer, or changes how files are kept.
pub(crate) async fn files(daemon: &DaemonClient, asked: &Files) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    let here = daemon.files_here(&account.id).await?;
    let Some(files) = asked.change else {
        return show_files(daemon, account, &here, asked.json).await;
    };
    let result = change(daemon, account, asked, &here, files).await;
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "result": result.as_ref().map_or_else(|failure| ended(failure, "not_changed"), |_| "ok"),
            "files": files,
        })))?;
        return result.map(|_| ());
    }
    print(&result?)?;
    Ok(())
}

/// The word a script gets for `failure`: `not_done`, unless it may have been done all the same.
fn ended(failure: &Failure, not_done: &'static str) -> &'static str {
    if failure.is_unclear() {
        "unknown"
    } else {
        not_done
    }
}

async fn show_files(
    daemon: &DaemonClient,
    account: &Place<'_>,
    here: &FilesHere,
    as_json: bool,
) -> Result<(), Failure> {
    let kept = all_kept(daemon, &account.id).await?;
    if as_json {
        let kept: Vec<Value> = kept.iter().map(kept_json).collect();
        print(&show::json(&json!({
            "account": account_json(account),
            "files": here_json(here),
            "always_kept": kept,
        })))?;
    } else {
        print(&files_text(here, &kept, account.service()))?;
    }
    Ok(())
}

async fn all_kept(daemon: &DaemonClient, account: &str) -> Result<Vec<AlwaysKept>, Failure> {
    let mut kept: Vec<AlwaysKept> = Vec::new();
    let mut asked = HashSet::new();
    let mut after = None;
    loop {
        let page = daemon
            .list_always_kept(account, after.as_deref(), PAGE_MAX)
            .await?;
        after = after_page(&page, &mut asked)?;
        kept.extend(page.kept);
        if after.is_none() {
            return Ok(kept);
        }
    }
}

/// The path to go on after when `page` was not the last; `asked` are those of before. A list that leads back to one
/// of them, or nowhere, would never end.
fn after_page(
    page: &AlwaysKeptPage,
    asked: &mut HashSet<String>,
) -> Result<Option<String>, Failure> {
    if !page.more {
        return Ok(None);
    }
    match page.kept.last() {
        Some(last) if asked.insert(last.path.clone()) => Ok(Some(last.path.clone())),
        _ => Err(refused(
            "what is always kept can't be listed: the service's list doesn't come to an end. Try again",
        )),
    }
}

fn kept_json(kept: &AlwaysKept) -> Value {
    json!({
        "path": format!("/{}", kept.path),
        "folder": kept.folder,
        "bytes": kept.bytes,
        "left_bytes": kept.left_bytes,
        "waits_for": kept.waits_for,
        "online_only_files": kept.online_only_files,
    })
}

fn files_text(here: &FilesHere, kept: &[AlwaysKept], service: Service) -> String {
    let mut lines = vec![
        match here.files {
            FilesMode::WhenOpened => "Files download when you open them.",
            FilesMode::Everything => "Everything is kept on this computer.",
            FilesMode::Unknown => "Files are kept in a way this version doesn't know.",
        }
        .to_owned(),
    ];
    lines.extend(
        words::changing(here, service).map(|text| crate::service::capitalised(&text) + "."),
    );
    if words::arrive_of(here) == Arrive::Whole {
        lines.extend(why_not(&here.when_opened).map(|why| {
            format!("Files that download when they are opened can't be had here: {why}")
        }));
    } else {
        lines.push(
            words::here_and_online(here)
                .unwrap_or_else(|| "What is on this computer isn't known yet.".to_owned()),
        );
        if kept.is_empty() {
            lines.push("Nothing is always kept.".to_owned());
        } else {
            lines.push("Always kept:".to_owned());
            lines.extend(kept.iter().map(|kept| kept_line(kept, service)));
        }
    }
    lines.join("\n") + "\n"
}

fn kept_line(kept: &AlwaysKept, service: Service) -> String {
    let mut about = Vec::new();
    about.extend(kept.bytes.map(show::size));
    if let Some(left) = kept.left_bytes.filter(|left| *left > 0) {
        about.push(format!("{} left", show::size(left)));
        about.extend(
            kept.waits_for
                .map(|wait| format!("waits {}", words::until(wait, service))),
        );
    }
    if let Some(files) = kept.online_only_files.filter(|files| *files > 0) {
        about.push(format!(
            "{} in it online only",
            words::counted(files, "file")
        ));
    }
    let mut line = format!("  {}", words::place("", &kept.path));
    if !about.is_empty() {
        let _ = write!(line, "  ({})", about.join(", "));
    }
    line
}

/// Changes how the files are kept, when the user agrees; what is said then.
async fn change(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Files,
    here: &FilesHere,
    files: FilesMode,
) -> Result<String, Failure> {
    let service = account.service();
    let is_stop = files == FilesMode::WhenOpened && here.changing_to == Some(FilesMode::Everything);
    if here.changing_to == Some(files) {
        return Ok(
            service.say("That change is under way already. <run files> shows how far it is.\n")
        );
    }
    if here.files == files && here.changing_to.is_none() {
        return Ok(match files {
            FilesMode::WhenOpened => service.say(&format!(
                "Files download when you open them already.\n{HOW_TO_FREE}"
            )),
            _ => "Everything is kept on this computer already.\n".to_owned(),
        });
    }
    let place = place(daemon, account, asked, here, files).await?;
    // Stopping takes nothing away, so nobody is asked.
    if !is_stop {
        let (mut lines, question) = if files == FilesMode::WhenOpened {
            (
                when_opened_lines(daemon, account, here).await?,
                "Download files only when you open them?",
            )
        } else {
            (everything_lines(here, service)?, "Download everything?")
        };
        lines.extend(
            place
                .as_ref()
                .map(|place| format!("The files go to {}.", words::here(place))),
        );
        if !asked.json {
            for line in lines {
                tell(asked.yes, &line)?;
            }
        }
        consent(asked.yes, asked.json, question, "--yes").await?;
    }
    let answer = match &place {
        Some(place) => daemon.keep_everything_in(&account.id, place).await?,
        None => daemon.change_files(&account.id, files, false).await?,
    };
    if let Some(why) = not_changed(&answer, service) {
        return Err(if answer.result == ChangeFilesResult::Unknown {
            Failure::Unclear(why)
        } else {
            refused(why)
        });
    }
    Ok(if is_stop {
        "Stopped. Files that were downloaded stay here.\n".to_owned()
    } else if files == FilesMode::WhenOpened {
        service.say(&format!(
            "Files now download when you open them.\n{HOW_TO_FREE}"
        ))
    } else {
        service.say("Everything is being downloaded. <run files> shows how far it is.\n")
    })
}

/// Where the files go when everything is kept and the system had chosen their folder; `None` where that is no question.
async fn place(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Files,
    here: &FilesHere,
    files: FilesMode,
) -> Result<Option<String>, Failure> {
    let by_system = here.when_opened.folder_by_system == Some(true);
    if files != FilesMode::Everything || !by_system {
        return if asked.folder.is_some() {
            Err(refused(
                "nothing was changed: the files stay in the folder of the account, so leave out `--folder`"
                    .to_owned(),
            ))
        } else {
            Ok(None)
        };
    }
    let check = daemon
        .place_for_files(&account.id, asked.folder.as_deref())
        .await?;
    match (check.result, &check.path) {
        (FolderCheckResult::New, Some(path)) => Ok(Some(path.clone())),
        _ => Err(refused(format!(
            "nothing was changed. {}",
            no_place(&check)
        ))),
    }
}

/// Why the files can't go there.
fn no_place(check: &FolderCheck) -> String {
    if check.result == FolderCheckResult::Refused {
        return words::refusal(check);
    }
    let details = check.details.as_deref();
    details.map_or_else(
        || "Asya Drive couldn't look at that folder.".to_owned(),
        |details| {
            format!(
                "Asya Drive couldn't look at that folder: {}",
                escape(details)
            )
        },
    )
}

/// Said when files download as they are opened from now on: those that are here stay. For [`Service::say`].
const HOW_TO_FREE: &str = "Nothing was removed. <run free-up --all> frees up space.\n";

async fn when_opened_lines(
    daemon: &DaemonClient,
    account: &Place<'_>,
    here: &FilesHere,
) -> Result<Vec<String>, Failure> {
    let service = account.service();
    let path = daemon.account_details(&account.id).await?.path;
    let path = path
        .as_deref()
        .map_or_else(|| "the folder".to_owned(), escape);
    Ok(if here.when_opened.folder_by_system == Some(true) {
        vec![
            "macOS keeps these files in a folder of its own, which you find in the sidebar of Finder."
                .to_owned(),
            format!("The files in {path} move there."),
            "Those that are on this computer now stay on it until you free up their space.".to_owned(),
        ]
    } else {
        // The path is from outside: it does not go through the words of the service.
        vec![
            service.say("New files from <drive> show up in ")
                + &path
                + " and download when you open them.",
            "Files that are on this computer now stay here until you free up their space."
                .to_owned(),
        ]
    })
}

/// What downloading everything takes; an error when there is no room for it.
fn everything_lines(here: &FilesHere, service: Service) -> Result<Vec<String>, Failure> {
    let free = here.free_bytes.map(show::size);
    let Some(bytes) = here.online_bytes else {
        let mut lines = vec![
            service.say("Asya Drive is still listing <your drive>, so the size isn't known yet."),
        ];
        lines.extend(free.map(|free| format!("{free} is free on this disk.")));
        return Ok(lines);
    };
    let size = show::size(bytes);
    if let Some(free) = here.free_bytes.filter(|free| *free < bytes) {
        return Err(refused(no_space(Some(bytes), Some(free))));
    }
    let what = match here.online_files {
        Some(files) => format!("{}, {size}", words::counted(files, "file")),
        None => size,
    };
    let mut lines = vec![format!(
        "Asya Drive downloads all files that are online only: {what}. After that every file opens \
         without the internet."
    )];
    lines.extend(free.map(|free| format!("{free} is free on this disk.")));
    Ok(lines)
}

fn no_space(needed: Option<u64>, free: Option<u64>) -> String {
    match (needed.map(show::size), free.map(show::size)) {
        (Some(needed), Some(free)) => {
            format!("nothing was changed: not enough space, {needed} to download and {free} free")
        }
        (Some(needed), None) => {
            format!("nothing was changed: not enough space, {needed} to download")
        }
        (None, _) => "nothing was changed: not enough space on this disk".to_owned(),
    }
}

/// Why the way files are kept was not changed; `None` when it was.
fn not_changed(answer: &ChangeFilesAnswer, service: Service) -> Option<String> {
    let why = match answer.result {
        ChangeFilesResult::Ok => return None,
        ChangeFilesResult::NoSpace => {
            return Some(no_space(answer.needed_bytes, answer.free_bytes));
        }
        ChangeFilesResult::InUse => in_use(answer.programs.as_deref()),
        ChangeFilesResult::NotPossible => answer
            .when_opened
            .as_ref()
            .and_then(why_not)
            .unwrap_or_else(|| "This can't be used here.".to_owned()),
        ChangeFilesResult::UploadsWaiting => match answer.uploads_waiting {
            Some(1) => "1 change hasn't been uploaded yet. Try again once it is.".to_owned(),
            Some(count) => {
                format!("{count} changes haven't been uploaded yet. Try again once they are.")
            }
            None => "Some changes haven't been uploaded yet. Try again once they are.".to_owned(),
        },
        ChangeFilesResult::PlaceRefused => match &answer.place {
            Some(place) if place.result != FolderCheckResult::New => no_place(place),
            _ => "The place for the files was taken meanwhile. Try again.".to_owned(),
        },
        ChangeFilesResult::Failed => answer.details.as_deref().map_or_else(
            || "the log of asya-drived.service says why".to_owned(),
            escape,
        ),
        ChangeFilesResult::Unknown => {
            // Whether it was is not known then.
            return Some(service.say(UNKNOWN_ANSWER));
        }
    };
    Some(format!("nothing was changed. {why}"))
}

/// The paths as they travel.
fn bytes(files: &OnDrive) -> Vec<Vec<u8>> {
    files
        .paths
        .iter()
        .map(|path| path.clone().into_bytes())
        .collect()
}

/// Why `path` was not taken.
fn refusal(path: &str, refused: &RefusedPath, action: FileAction, service: Service) -> String {
    let path = escape(path);
    match refused.reason {
        PathRefusal::Outside => format!("{path} is in no folder of this account"),
        PathRefusal::NotSynced => format!("{path} doesn't sync, so it is always on this computer"),
        PathRefusal::CoveredBy => {
            let folder = refused.covered_by.as_deref().map_or_else(
                || "a folder".to_owned(),
                |folder| words::place("", folder.trim_start_matches('/')),
            );
            match action {
                FileAction::AlwaysKeep | FileAction::Download => {
                    format!("{path} is in {folder}, which is always kept already")
                }
                FileAction::StopKeeping | FileAction::FreeUp => format!(
                    "{path} is in {folder}, which is always kept; stop always keeping that first, with {}",
                    service.say("<run always-keep --stop>")
                ),
            }
        }
        PathRefusal::AlwaysKept => {
            let ends = service.say("<run always-keep --stop> ends that");
            format!("{path} is always kept; {ends}")
        }
        PathRefusal::NotFound => format!("there is no {path}"),
        PathRefusal::Unknown => {
            format!("{path} can't be used, for a reason this version doesn't know")
        }
    }
}

/// Whether what was asked for does not hold for a path refused like this.
fn is_missed(reason: PathRefusal, action: FileAction) -> bool {
    !(matches!(action, FileAction::AlwaysKeep | FileAction::Download)
        && matches!(reason, PathRefusal::CoveredBy | PathRefusal::NotSynced))
}

/// Which paths were not taken, a line each. One the service names by a place that is not in the list is only counted.
fn refused_lines(
    answer: &FilesAnswer,
    files: &OnDrive,
    action: FileAction,
    service: Service,
) -> Vec<String> {
    let mut lines: Vec<String> = answer
        .refused
        .iter()
        .filter_map(|refused| {
            let path = files.paths.get(usize::try_from(refused.index).ok()?)?;
            Some(refusal(path, refused, action, service))
        })
        .collect();
    let named = u64::try_from(lines.len()).unwrap_or(u64::MAX);
    let told = u64::try_from(answer.refused.len()).unwrap_or(u64::MAX);
    let more = answer.refused_count.max(told).saturating_sub(named);
    if more > 0 {
        lines.push(format!("... and {more} more"));
    }
    lines
}

fn note_refused(answer: &FilesAnswer, files: &OnDrive, action: FileAction, service: Service) {
    for line in refused_lines(answer, files, action, service) {
        note(&line);
    }
}

/// Whether the service took the files; what kept it from that otherwise.
fn taken(answer: &FilesAnswer, action: FileAction, service: Service) -> Result<(), Failure> {
    match answer.result {
        FilesResult::EverythingHere if action == FileAction::FreeUp => Err(refused(service.say(
            "nothing was freed: this folder keeps everything on this computer. <run files \
             --when-opened> changes that",
        ))),
        // Everything is here: which is as it was wanted.
        FilesResult::Ok | FilesResult::Later | FilesResult::EverythingHere => Ok(()),
        // How freeing ends is asked for afterwards. The others were to be done at once, and told of here.
        FilesResult::Waiting | FilesResult::Taken if action == FileAction::FreeUp => Ok(()),
        FilesResult::Refused => missed(answer, action),
        FilesResult::NoSpace => Err(refused(no_space(answer.bytes, answer.free_bytes))),
        FilesResult::Waiting | FilesResult::Taken | FilesResult::Unknown => {
            Err(Failure::Unclear(service.say(UNKNOWN_ANSWER)))
        }
    }
}

/// The failure for paths that were not taken, when what was asked for does not hold for them.
fn missed(answer: &FilesAnswer, action: FileAction) -> Result<(), Failure> {
    let all_refused = answer.result == FilesResult::Refused;
    if all_refused && answer.refused.is_empty() {
        return Err(refused(
            "nothing was changed, and the service didn't say why",
        ));
    }
    let told = u64::try_from(answer.refused.len()).unwrap_or(u64::MAX);
    let reasons = || answer.refused.iter().map(|refused| refused.reason);
    if answer.refused_count <= told && !reasons().any(|reason| is_missed(reason, action)) {
        return Ok(());
    }
    let text = if all_refused {
        "nothing was changed"
    } else {
        "what is named above was left as it was"
    };
    Err(
        if all_refused && reasons().all(|reason| reason == PathRefusal::NotFound) {
            Failure::NotFound(text.to_owned())
        } else {
            refused(text)
        },
    )
}

fn refused_json(answer: &FilesAnswer, files: &OnDrive) -> Vec<Value> {
    answer
        .refused
        .iter()
        .map(|refused| {
            let path = usize::try_from(refused.index)
                .ok()
                .and_then(|index| files.paths.get(index));
            json!({
                "path": path,
                "reason": refused.reason,
                "covered_by": refused.covered_by.as_ref().map(|folder| format!("/{folder}")),
            })
        })
        .collect()
}

/// Says what came of keeping or downloading files.
fn tell_taken(
    account: &Place<'_>,
    files: &OnDrive,
    action: FileAction,
    answer: &FilesAnswer,
) -> Result<(), Failure> {
    let service = account.service();
    let result = taken(answer, action, service);
    note_refused(answer, files, action, service);
    if files.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "result": answer.result,
            "bytes": answer.bytes,
            "free_bytes": answer.free_bytes,
            "refused": refused_json(answer, files),
            "refused_count": answer.refused_count,
        })))?;
        result?;
        return missed(answer, action);
    }
    result?;
    match answer.result {
        FilesResult::EverythingHere => {
            note("Nothing to do: this folder keeps everything on this computer.");
        }
        // Each was said, and holds as it is.
        FilesResult::Refused => {}
        _ => print(&taken_text(files, action, answer, service))?,
    }
    missed(answer, action)
}

fn taken_text(
    files: &OnDrive,
    action: FileAction,
    answer: &FilesAnswer,
    service: Service,
) -> String {
    let all = u64::try_from(files.paths.len()).unwrap_or(u64::MAX);
    let count = all.saturating_sub(answer.refused_count);
    let (what, is) = match files.paths.as_slice() {
        [only] => (escape(only), "is"),
        _ if count == 1 => ("1 item".to_owned(), "is"),
        _ => (format!("{count} items"), "are"),
    };
    let mut text = match action {
        FileAction::AlwaysKeep => format!("{what} {is} always kept on this computer now.\n"),
        FileAction::StopKeeping => {
            return format!("{what} {is} no longer always kept. Nothing was removed.\n");
        }
        FileAction::Download | FileAction::FreeUp if answer.bytes == Some(0) => {
            format!("{what} {is} on this computer already.\n")
        }
        FileAction::Download | FileAction::FreeUp => String::new(),
    };
    if answer.bytes == Some(0) {
        return text;
    }
    let size = answer.bytes.map(show::size);
    if answer.result == FilesResult::Later {
        text.push_str(&size.map_or_else(
            || "The download starts when you're back online.\n".to_owned(),
            |size| format!("{size} to download. It starts when you're back online.\n"),
        ));
    } else if action == FileAction::Download || size.is_some() {
        let size = size.map_or_else(String::new, |size| format!(" {size}"));
        text.push_str(&service.say(&format!(
            "Downloading{size}. <run status> shows how it goes.\n"
        )));
    }
    text
}

/// Always keeps the files on this computer, or no longer.
pub(crate) async fn always_keep(
    daemon: &DaemonClient,
    files: &OnDrive,
    kept: bool,
) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, files.account.as_deref())?;
    let paths = bytes(files);
    let answer = daemon
        .set_always_kept(
            Some(&account.id),
            (PathsAre::Drive, &paths),
            (kept, 0),
            TellBy::Answer,
        )
        .await?;
    let action = if kept {
        FileAction::AlwaysKeep
    } else {
        FileAction::StopKeeping
    };
    tell_taken(account, files, action, &answer)
}

/// Downloads the files once.
pub(crate) async fn download(daemon: &DaemonClient, files: &OnDrive) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, files.account.as_deref())?;
    let paths = bytes(files);
    let answer = daemon
        .download_now(Some(&account.id), (PathsAre::Drive, &paths), TellBy::Answer)
        .await?;
    tell_taken(account, files, FileAction::Download, &answer)
}

/// Frees the space of the files, or of everything that isn't always kept.
pub(crate) async fn free_up(
    daemon: &DaemonClient,
    files: &OnDrive,
    yes: bool,
) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, files.account.as_deref())?;
    let service = account.service();
    let freeing = Freeing {
        daemon,
        account,
        files,
        paths: bytes(files),
    };
    let done = freeing.free(yes).await;
    let result = match &done {
        Ok((_, Some(freed))) => not_freed(freed, service).map_or(Ok(()), |why| Err(refused(why))),
        _ => Ok(()),
    };
    if files.json {
        let (answer, freed, not_done) = match &done {
            Ok((answer, freed)) => (Some(answer), freed.as_ref(), "not_done"),
            Err(failure) => (None, None, ended(failure, "not_done")),
        };
        print(&show::json(&json!({
            "account": account_json(account),
            "result": freed.map_or_else(|| json!(not_done), |freed| json!(freed.result)),
            "freed_bytes": freed.map(|freed| freed.freed_bytes),
            "stayed": freed.map(|freed| freed.stayed),
            "files": freed.map(|freed| freed.files.iter().map(stayed_json).collect::<Vec<_>>()),
            "details": freed.and_then(|freed| freed.details.as_ref()),
            "refused": answer.map(|answer| refused_json(answer, files)),
            "refused_count": answer.map(|answer| answer.refused_count),
        })))?;
    }
    let (answer, freed) = done?;
    result?;
    if !files.json {
        match &freed {
            Some(freed) => print(&format!(
                "{}\n{}",
                heading(account),
                freed_text(freed, service)
            ))?,
            None => note(&format!("Nothing to free up in {}.", drive_of(account))),
        }
    }
    missed(&answer, FileAction::FreeUp)
}

/// What a freeing answered, and how it ended; `None` when there was nothing to free.
type Freed = (FilesAnswer, Option<FreedUp>);

/// A freeing of space.
struct Freeing<'a> {
    daemon: &'a DaemonClient,
    account: &'a Place<'a>,
    files: &'a OnDrive,
    /// The paths of `files` as they travel.
    paths: Vec<Vec<u8>>,
}

impl Freeing<'_> {
    /// Asks and frees.
    async fn free(&self, yes: bool) -> Result<Freed, Failure> {
        let service = self.account.service();
        if yes {
            let answer = self.ask_for(0).await?;
            note_refused(&answer, self.files, FileAction::FreeUp, service);
            taken(&answer, FileAction::FreeUp, service)?;
            let Some(change) = &answer.change else {
                return Err(Failure::Unclear(service.say(
                    "the service didn't say how to follow it; <run files> shows how it is",
                )));
            };
            let freed = self.follow(change).await?;
            return Ok((answer, Some(freed)));
        }
        if self.files.json {
            // Refuses: its output is for a program, which nobody answers.
            consent(false, true, "", "--yes").await?;
        }
        // Only to know how much it is.
        let (mut answer, mut waits) = self.hold().await?;
        note_refused(&answer, self.files, FileAction::FreeUp, service);
        while let Some(change) = &waits {
            // Taken back before the question: one that waits is made when its time is over, whatever the user says
            // after that.
            self.take_back(change).await?;
            if answer.bytes == Some(0) {
                break;
            }
            consent(false, false, &self.question(answer.bytes), "--yes").await?;
            let agreed = answer;
            (answer, waits) = self.hold().await?;
            if answer.refused != agreed.refused {
                note_refused(&answer, self.files, FileAction::FreeUp, service);
            }
            let Some(change) = &waits else { break };
            if !is_clearly_more(agreed.bytes, answer.bytes) {
                self.daemon
                    .pending_change(change, ChangeStep::Commit)
                    .await?;
                let freed = self.follow(change).await?;
                return Ok((answer, Some(freed)));
            }
            note("It is more by now than what you agreed to.");
        }
        Ok((answer, None))
    }

    async fn ask_for(&self, grace: u32) -> Result<FilesAnswer, IpcError> {
        self.daemon
            .free_up_space(
                Some(&self.account.id),
                (PathsAre::Drive, &self.paths),
                grace,
                TellBy::Answer,
            )
            .await
    }

    /// Has the freeing wait for this program, and gives its id; `None` when there is nothing to free. An answer that
    /// doesn't say that it waits is an error: then it may be done already, and a question would be a pretence.
    async fn hold(&self) -> Result<(FilesAnswer, Option<String>), Failure> {
        let service = self.account.service();
        let answer = self.ask_for(UNDO_HOLD_LIMIT).await?;
        let waits = held(&answer, service).map(|change| change.map(str::to_owned));
        if !matches!(waits, Ok(Some(_)))
            && let Some(change) = &answer.change
        {
            // To be sure. What comes of it changes nothing of what is said.
            let _ = self.daemon.pending_change(change, ChangeStep::Cancel).await;
        }
        if waits.is_err() {
            note_refused(&answer, self.files, FileAction::FreeUp, service);
        }
        Ok((answer, waits?))
    }

    async fn take_back(&self, change: &str) -> Result<(), Failure> {
        let taken_back = self.daemon.pending_change(change, ChangeStep::Cancel).await;
        taken_back.map_err(|error| match error.daemon_error() {
            Some(DaemonError::UnknownChange(_)) => Failure::Unclear(self.account.service().say(
                "the service freed something before you were asked, or lost the request; \
                 <run files> shows how it is",
            )),
            _ => error.into(),
        })
    }

    fn question(&self, bytes: Option<u64>) -> String {
        let what = match bytes {
            Some(bytes) => show::size(bytes),
            None if self.files.paths.is_empty() => "everything that isn't always kept".to_owned(),
            None => "the space of these files".to_owned(),
        };
        format!(
            "Free up {what} in {}? {}",
            drive_of(self.account),
            self.account
                .service()
                .say("They stay on <drive> and download when opened.")
        )
    }

    /// Waits until the freeing `change` has ended.
    async fn follow(&self, change: &str) -> Result<FreedUp, IpcError> {
        loop {
            let freed = self.daemon.freed_up(&self.account.id, change).await?;
            if !matches!(
                freed.result,
                FreedUpResult::Waiting | FreedUpResult::UnderWay
            ) {
                return Ok(freed);
            }
            tokio::time::sleep(FREEING_POLL).await;
        }
    }
}

/// The id of the freeing that waits after `answer`; `None` when there is nothing to free.
fn held(answer: &FilesAnswer, service: Service) -> Result<Option<&str>, Failure> {
    match (answer.result, answer.change.as_deref()) {
        (FilesResult::Waiting, Some(change)) => Ok(Some(change)),
        (FilesResult::Waiting | FilesResult::Ok, _) if answer.bytes == Some(0) => Ok(None),
        (FilesResult::Refused | FilesResult::NoSpace | FilesResult::EverythingHere, _) => {
            taken(answer, FileAction::FreeUp, service).map(|()| None)
        }
        _ => Err(Failure::Unclear(service.say(
            "the service didn't say that it waits for your answer, so you weren't asked; <run \
             files> shows how it is",
        ))),
    }
}

/// Whether so much more would be freed than the user agreed to that they are asked again: more than a tenth, and
/// more than 10 MB. A little more comes from files that were uploaded or closed meanwhile. An amount that was not known was
/// agreed to as such; one that is not known any more could be any.
fn is_clearly_more(agreed: Option<u64>, now: Option<u64>) -> bool {
    match (agreed, now) {
        (None, _) => false,
        (Some(_), None) => true,
        (Some(agreed), Some(now)) => now.saturating_sub(agreed) > (agreed / 10).max(10 << 20),
    }
}

/// Why nothing was freed, when that is a failure; files that stayed are none.
fn not_freed(freed: &FreedUp, service: Service) -> Option<String> {
    match freed.result {
        FreedUpResult::Done => None,
        FreedUpResult::Unreachable if freed.freed_bytes > 0 => None,
        FreedUpResult::Unreachable => Some(service.say(
            "nothing was freed: Asya Drive first checks that <drive> has each file, and can't reach it now",
        )),
        FreedUpResult::Cancelled => {
            Some("nothing was freed: it was taken back meanwhile".to_owned())
        }
        FreedUpResult::Failed => {
            let why = freed.details.as_deref().map_or_else(
                || "the log of asya-drived.service says why".to_owned(),
                escape,
            );
            let freed = match freed.freed_bytes {
                0 => "nothing was freed".to_owned(),
                bytes => format!("only {} were freed", show::size(bytes)),
            };
            Some(format!("{freed}: {why}"))
        }
        FreedUpResult::Waiting | FreedUpResult::UnderWay | FreedUpResult::Unknown => Some(
            service.say(UNKNOWN_ANSWER),
        ),
    }
}

fn stayed_reason(reason: StayedReason, service: Service) -> String {
    service.say(match reason {
        StayedReason::Open => "open in a program",
        StayedReason::NotUploaded => "changed, and not uploaded yet",
        StayedReason::AlwaysKept => "always kept",
        StayedReason::Different => "different from the one on <drive>",
        StayedReason::NotSynced => "doesn't sync",
        StayedReason::NotProven => "<drive> doesn't say whether it is the same",
        StayedReason::Unknown => "for a reason this version doesn't know",
    })
}

fn stayed_json(stayed: &StayedFile) -> Value {
    json!({ "path": format!("/{}", stayed.path), "reason": stayed.reason })
}

fn freed_text(freed: &FreedUp, service: Service) -> String {
    let mut text = match (freed.freed_bytes, freed.stayed) {
        (0, 0) => return "Nothing to free up.\n".to_owned(),
        (0, _) => "Nothing was freed.\n".to_owned(),
        (bytes, _) => format!("Freed up {}\n", show::size(bytes)),
    };
    if freed.result == FreedUpResult::Unreachable {
        text.push_str(&service.say(
            "The rest stayed: Asya Drive first checks that <drive> has each file, and can't reach it now.\n",
        ));
    }
    if freed.stayed > 0 {
        let _ = writeln!(
            text,
            "{} stayed on this computer:",
            words::counted(freed.stayed, "file")
        );
        for stayed in &freed.files {
            let _ = writeln!(
                text,
                "  {}  ({})",
                words::place("", &stayed.path),
                stayed_reason(stayed.reason, service)
            );
        }
        let told = u64::try_from(freed.files.len()).unwrap_or(u64::MAX);
        if freed.stayed > told {
            let _ = writeln!(text, "  ... and {} more", freed.stayed - told);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONEDRIVE: Service = Service::ONEDRIVE;

    fn setup(folder: Option<&str>, files: Option<FilesMode>) -> Setup {
        Setup {
            account: None,
            folder: folder.map(str::to_owned),
            exclude: Vec::new(),
            signed_in_as: None,
            yes: true,
            both_ways: false,
            files,
            json: false,
        }
    }

    fn check(when_opened: Option<WhenOpened>) -> FolderCheck {
        FolderCheck {
            check_token: Some("c1".to_owned()),
            when_opened,
            ..FolderCheck::new(asya_drive_ipc::types::FolderCheckResult::New)
        }
    }

    const BOTH: [Option<FilesMode>; 2] = [None, Some(FilesMode::Everything)];
    const OPENED: Option<FilesMode> = Some(FilesMode::WhenOpened);

    #[test]
    fn a_setup_takes_what_can_be_and_never_other_than_was_asked_for() {
        let can = check(Some(WhenOpened::new(WhenOpenedResult::Possible)));
        for (asked, files) in [
            (None, OPENED),
            (OPENED, OPENED),
            (Some(FilesMode::Everything), Some(FilesMode::Everything)),
        ] {
            assert_eq!(keeping(&setup(None, asked), &can).unwrap().files, files);
        }
        let cannot = check(Some(WhenOpened {
            command: Some("sudo dnf install fuse3".to_owned()),
            ..WhenOpened::new(WhenOpenedResult::NoFuse)
        }));
        for asked in BOTH {
            let kept = keeping(&setup(None, asked), &cannot).unwrap();
            assert_eq!(kept.files, Some(FilesMode::Everything));
            // The reason is news only for somebody who did not choose this.
            let said = kept.said.unwrap();
            assert_eq!(said.contains("sudo dnf install fuse3"), asked.is_none());
        }
        let refused = keeping(&setup(None, OPENED), &cannot).err().unwrap();
        assert!(refused.to_string().contains("fuse3"), "{refused}");
        // A service that doesn't know it.
        let old = check(None);
        for asked in BOTH {
            assert_eq!(keeping(&setup(None, asked), &old).unwrap().files, None);
        }
        assert!(keeping(&setup(None, OPENED), &old).is_err());
        // A folder that can't be used at all is told of as such.
        let mut unusable = check(None);
        unusable.check_token = None;
        assert!(keeping(&setup(None, OPENED), &unusable).is_ok());
    }

    #[test]
    fn a_folder_of_the_systems_is_not_one_that_was_named() {
        let mut of_system = check(Some(WhenOpened {
            folder_by_system: Some(true),
            ..WhenOpened::new(WhenOpenedResult::Possible)
        }));
        of_system.check_token = None;
        let kept = keeping(&setup(None, None), &of_system).unwrap();
        assert!(kept.by_system && kept.arrive() == Arrive::WhenOpened);
        of_system.check_token = Some("c1".to_owned());
        let named = Some("/Users/ada/Cloud");
        let kept = keeping(&setup(named, None), &of_system).unwrap();
        assert!(!kept.by_system && kept.arrive() == Arrive::Whole);
        assert!(keeping(&setup(named, OPENED), &of_system).is_err());
    }

    #[test]
    fn every_reason_is_said_and_names_are_escaped() {
        for result in [
            WhenOpenedResult::Flatpak,
            WhenOpenedResult::NoFuse,
            WhenOpenedResult::NotAllowed,
            WhenOpenedResult::FileSystem,
            WhenOpenedResult::NotNtfs,
            WhenOpenedResult::WindowsTooOld,
            WhenOpenedResult::MacBuild,
            WhenOpenedResult::FolderInUse,
            WhenOpenedResult::Unknown,
        ] {
            let mut one = WhenOpened::new(result);
            one.details = Some("a\u{202e}b".to_owned());
            let said = why_not(&one).unwrap();
            assert!(said.ends_with(" (a\\u{202e}b)"), "{said}");
        }
        assert_eq!(why_not(&WhenOpened::new(WhenOpenedResult::Possible)), None);
        let programs = ["LibreOffice".to_owned(), "x\u{1b}".to_owned()];
        assert!(in_use(Some(&programs)).contains("open: LibreOffice, x\\u{1b}. Close them"));
        assert!(in_use(Some(&programs[..1])).starts_with("LibreOffice has files"));
        assert!(in_use(None).starts_with("A program has"));
    }

    #[test]
    fn what_is_always_kept_is_listed_with_how_far_it_is() {
        let mut here = FilesHere::new(
            FilesMode::WhenOpened,
            WhenOpened::new(WhenOpenedResult::Possible),
        );
        assert_eq!(
            files_text(&here, &[], ONEDRIVE),
            "Files download when you open them.\nWhat is on this computer isn't known yet.\nNothing is \
             always kept.\n"
        );
        (here.here_bytes, here.online_bytes) = (Some(1 << 30), Some(2 << 30));
        let kept = AlwaysKept {
            path: "Work/a\nb".to_owned(),
            folder: true,
            bytes: Some(4 << 20),
            left_bytes: Some(1 << 20),
            waits_for: Some(asya_drive_ipc::types::FilesWait::Space),
            online_only_files: Some(2),
        };
        assert_eq!(
            files_text(&here, &[kept], ONEDRIVE),
            "Files download when you open them.\n1 GB on this computer, 2 GB online only\nAlways \
             kept:\n  /Work/a\\nb  (4 MB, 1 MB left, waits for space on this disk, 2 files in it online \
             only)\n"
        );
        here.files = FilesMode::Everything;
        here.when_opened = WhenOpened::new(WhenOpenedResult::Flatpak);
        let said = files_text(&here, &[], ONEDRIVE);
        assert!(said.starts_with("Everything is kept on this computer.\n"));
        assert!(
            said.contains("Flatpak") && !said.contains("always kept"),
            "{said}"
        );
    }

    #[test]
    fn everything_is_downloaded_only_where_it_fits() {
        let mut here = FilesHere::new(
            FilesMode::WhenOpened,
            WhenOpened::new(WhenOpenedResult::Possible),
        );
        assert!(everything_lines(&here, ONEDRIVE).unwrap()[0].contains("isn't known yet"));
        (here.online_bytes, here.online_files) = (Some(2048), Some(3));
        here.free_bytes = Some(4096);
        let said = everything_lines(&here, ONEDRIVE).unwrap().join(" ");
        assert!(
            said.contains("3 files, 2 KB") && said.contains("4 KB is free"),
            "{said}"
        );
        here.free_bytes = Some(1024);
        let refused = everything_lines(&here, ONEDRIVE).unwrap_err().to_string();
        assert!(
            refused.contains("2 KB to download and 1 KB free"),
            "{refused}"
        );
    }

    #[test]
    fn what_was_not_changed_says_why() {
        assert_eq!(
            not_changed(&ChangeFilesAnswer::new(ChangeFilesResult::Ok), ONEDRIVE),
            None
        );
        for result in [
            ChangeFilesResult::InUse,
            ChangeFilesResult::NotPossible,
            ChangeFilesResult::NoSpace,
            ChangeFilesResult::UploadsWaiting,
            ChangeFilesResult::PlaceRefused,
            ChangeFilesResult::Failed,
        ] {
            let said = not_changed(&ChangeFilesAnswer::new(result), ONEDRIVE).unwrap();
            assert!(said.starts_with("nothing was changed"), "{said}");
        }
        // Of an answer nobody understands that can't be said.
        let said = not_changed(
            &ChangeFilesAnswer::new(ChangeFilesResult::Unknown),
            ONEDRIVE,
        )
        .unwrap();
        assert!(!said.contains("nothing was changed"), "{said}");
    }

    #[test]
    fn how_freeing_ended_is_told() {
        let mut freed = FreedUp::new(FreedUpResult::Done);
        assert_eq!(freed_text(&freed, ONEDRIVE), "Nothing to free up.\n");
        freed.stayed = 3;
        freed.files = vec![StayedFile {
            path: "Work/a\u{1b}".to_owned(),
            reason: StayedReason::Different,
        }];
        assert_eq!(
            freed_text(&freed, ONEDRIVE),
            "Nothing was freed.\n3 files stayed on this computer:\n  /Work/a\\u{1b}  (different from the \
             one on OneDrive)\n  ... and 2 more\n"
        );
        assert_eq!(not_freed(&freed, ONEDRIVE), None);
        freed.result = FreedUpResult::Unreachable;
        assert!(not_freed(&freed, ONEDRIVE).unwrap().contains("can't reach"));
        freed.freed_bytes = 2048;
        assert_eq!(not_freed(&freed, ONEDRIVE), None);
        assert!(freed_text(&freed, ONEDRIVE).starts_with("Freed up 2 KB\nThe rest stayed"));
        for result in [
            FreedUpResult::Cancelled,
            FreedUpResult::Failed,
            FreedUpResult::Unknown,
        ] {
            assert!(not_freed(&FreedUp::new(result), ONEDRIVE).is_some());
        }
    }

    #[test]
    fn a_path_that_was_not_taken_fails_only_when_it_matters() {
        let refused_as = |result, reason| FilesAnswer {
            refused: vec![RefusedPath {
                index: 0,
                reason,
                covered_by: Some("Work".to_owned()),
            }],
            refused_count: 1,
            ..FilesAnswer::new(result)
        };
        let all = |reason| refused_as(FilesResult::Refused, reason);
        // It is kept with its folder, which is what was wanted; its space is not freed.
        assert!(
            taken(
                &all(PathRefusal::CoveredBy),
                FileAction::AlwaysKeep,
                ONEDRIVE
            )
            .is_ok()
        );
        assert!(taken(&all(PathRefusal::CoveredBy), FileAction::FreeUp, ONEDRIVE).is_err());
        assert!(matches!(
            taken(&all(PathRefusal::NotFound), FileAction::Download, ONEDRIVE),
            Err(Failure::NotFound(_))
        ));
        let some = refused_as(FilesResult::Ok, PathRefusal::NotFound);
        assert!(taken(&some, FileAction::AlwaysKeep, ONEDRIVE).is_ok());
        assert!(matches!(
            missed(&some, FileAction::AlwaysKeep),
            Err(Failure::NotSetUp(_))
        ));
        // One that is not named may be any.
        let mut more = refused_as(FilesResult::Ok, PathRefusal::CoveredBy);
        more.refused_count = 2;
        assert!(missed(&more, FileAction::AlwaysKeep).is_err());
        let said = refusal(
            "/Work/a\u{1b}",
            &all(PathRefusal::CoveredBy).refused[0],
            FileAction::FreeUp,
            ONEDRIVE,
        );
        assert!(said.starts_with("/Work/a\\u{1b} is in /Work, which is always kept; stop"));
    }

    #[test]
    fn keeping_and_downloading_succeed_only_with_an_answer_that_says_so() {
        for action in [
            FileAction::AlwaysKeep,
            FileAction::StopKeeping,
            FileAction::Download,
        ] {
            for result in [
                FilesResult::Waiting,
                FilesResult::Taken,
                FilesResult::Unknown,
            ] {
                let ended = taken(&FilesAnswer::new(result), action, ONEDRIVE);
                assert!(matches!(ended, Err(Failure::Unclear(_))), "{result:?}");
            }
            // Refused, and not said what or why: with a count and without one.
            for count in [0, 2] {
                let mut answer = FilesAnswer::new(FilesResult::Refused);
                answer.refused_count = count;
                let ended = taken(&answer, action, ONEDRIVE);
                assert!(matches!(ended, Err(Failure::NotSetUp(_))), "{count}");
            }
        }
    }

    #[test]
    fn only_a_freeing_that_waits_is_asked_about() {
        let answer = |result, change: Option<&str>, bytes| FilesAnswer {
            change: change.map(str::to_owned),
            bytes,
            ..FilesAnswer::new(result)
        };
        let waits = answer(FilesResult::Waiting, Some("c1"), None);
        assert_eq!(held(&waits, ONEDRIVE).unwrap(), Some("c1"));
        for result in [FilesResult::Waiting, FilesResult::Ok] {
            assert_eq!(
                held(&answer(result, None, Some(0)), ONEDRIVE).unwrap(),
                None
            );
        }
        for unclear in [
            answer(FilesResult::Waiting, None, Some(1)),
            answer(FilesResult::Ok, Some("c1"), Some(1)),
            answer(FilesResult::Later, None, None),
            answer(FilesResult::Taken, None, Some(0)),
            answer(FilesResult::Unknown, Some("c1"), Some(0)),
        ] {
            let said = held(&unclear, ONEDRIVE).unwrap_err();
            assert!(said.is_unclear(), "{said}");
        }
        for result in [
            FilesResult::Refused,
            FilesResult::NoSpace,
            FilesResult::EverythingHere,
        ] {
            let said = held(&answer(result, None, None), ONEDRIVE).unwrap_err();
            assert!(!said.is_unclear(), "{said}");
        }
    }

    #[test]
    fn the_user_is_asked_again_only_for_clearly_more() {
        const MB: u64 = 1 << 20;
        for (agreed, now, again) in [
            (Some(2 * MB), Some(2 * MB), false),
            (Some(2 * MB), Some(MB), false),
            (Some(2 * MB), Some(12 * MB), false),
            (Some(2 * MB), Some(12 * MB + 1), true),
            (Some(1000 * MB), Some(1100 * MB), false),
            (Some(1000 * MB), Some(1101 * MB), true),
            (Some(2 * MB), None, true),
            (None, Some(u64::MAX), false),
            (None, None, false),
            (Some(u64::MAX), Some(u64::MAX), false),
        ] {
            assert_eq!(is_clearly_more(agreed, now), again, "{agreed:?} {now:?}");
        }
    }

    #[test]
    fn a_list_that_does_not_go_on_ends_with_an_error() {
        let page = |paths: &[&str], more| AlwaysKeptPage {
            kept: paths
                .iter()
                .map(|path| AlwaysKept {
                    path: (*path).to_owned(),
                    folder: false,
                    bytes: None,
                    left_bytes: None,
                    waits_for: None,
                    online_only_files: None,
                })
                .collect(),
            more,
        };
        let mut asked = HashSet::new();
        let first = after_page(&page(&["a", "b"], true), &mut asked).unwrap();
        assert_eq!(first.as_deref(), Some("b"));
        let second = after_page(&page(&["c"], true), &mut asked).unwrap();
        assert_eq!(second.as_deref(), Some("c"));
        // The same again, one of before, and nothing at all.
        for paths in [&["c"][..], &["a", "b"], &[]] {
            assert!(after_page(&page(paths, true), &mut asked).is_err());
        }
        assert_eq!(after_page(&page(&["c"], false), &mut asked).unwrap(), None);
    }

    #[test]
    fn a_path_that_is_not_in_the_list_is_only_counted() {
        let refused = |index| RefusedPath {
            index,
            reason: PathRefusal::NotFound,
            covered_by: None,
        };
        let files = OnDrive {
            account: None,
            paths: vec!["/a".to_owned(), "/b".to_owned()],
            json: false,
        };
        let mut answer = FilesAnswer {
            refused: vec![refused(1), refused(2), refused(u32::MAX)],
            refused_count: 3,
            ..FilesAnswer::new(FilesResult::Ok)
        };
        let lines =
            |answer: &FilesAnswer| refused_lines(answer, &files, FileAction::Download, ONEDRIVE);
        assert_eq!(lines(&answer), ["there is no /b", "... and 2 more"]);
        // A count that is too small hides none.
        answer.refused_count = 0;
        assert_eq!(lines(&answer), ["there is no /b", "... and 2 more"]);
        answer.refused.truncate(1);
        answer.refused_count = 1;
        assert_eq!(lines(&answer), ["there is no /b"]);
    }

    #[test]
    fn a_script_is_told_what_is_not_known() {
        assert_eq!(ended(&refused("no"), "not_changed"), "not_changed");
        let unclear = Failure::Unclear(String::new());
        assert_eq!(ended(&unclear, "not_changed"), "unknown");
    }
}
