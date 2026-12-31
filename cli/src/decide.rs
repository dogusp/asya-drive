//! The commands that answer what syncing stopped for: files that would be deleted (a safety stop), a
//! sync folder that is not where it was, and a drive in the place of the account's.
//!
//! Each says what the answer means before it asks, and asks unless `--yes` was given. Without a
//! terminal `--yes` alone is never enough where there is something to choose: the choice has to be on
//! the command line too.

use std::{
    fmt::Write as _,
    io::{self, IsTerminal as _},
};

use asya_drive_ipc::{
    DaemonClient, DaemonError,
    types::{
        AccountState, AdoptResult, DriveAdoption, FolderCheck, FolderCheckResult, FolderProblem,
        PAGE_MAX, SafetyStop, SetupAnswer, SetupResult, StopAnswer, StopChoice, StopFile,
        StopReason, StopSide, StopSort,
    },
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    arguments::{How, Locate, Review, UseNewDrive},
    files,
    libraries::places,
    run::{Failure, note, pick, print},
    service::{Place, Service},
    show,
    sync::{
        account_json, address, ask, check_json, drive_of, heading, is_meant, tell, tell_who,
        with_folder,
    },
    words,
};

/// How many files of a stop are shown beside the question about them.
const FILES_SHOWN: usize = 20;

/// What going on with a drive in the place of the account's means.
const OTHER_DRIVE: &str = "The account has another drive than the one it was set up with. The folder \
                           is merged with that new drive: nothing is deleted on either side, files \
                           that differ are both kept, and with syncing both ways what is only in the \
                           folder is uploaded there.";

/// What becomes of the folders that were left out, when the drive is another one.
const LEFT_OUT_IS_LOST: &str = "If you chose folders not to sync, that choice was for the old drive: \
                                every folder of the new one syncs.";

pub(crate) fn refused(text: impl Into<String>) -> Failure {
    Failure::NotSetUp(text.into())
}

/// The user's word for `question`: given with `--yes`, or asked for. `options` are what says it on the
/// command line.
pub(crate) async fn consent(
    yes: bool,
    as_json: bool,
    question: &str,
    options: &str,
) -> Result<(), Failure> {
    if yes {
        Ok(())
    } else if as_json {
        // Its output is for a program, which nobody answers.
        Err(refused(format!("nothing was changed; add {options}")))
    } else {
        ask(question, options).await
    }
}

/// The option of `review` that gives this answer; `None` for one this version does not know.
fn option(choice: StopChoice) -> Option<&'static str> {
    match choice {
        StopChoice::BringBack => Some("--bring-back"),
        StopChoice::KeepHere => Some("--keep-here"),
        StopChoice::ApplyDeletions => Some("--delete"),
        StopChoice::Unknown => None,
    }
}

/// What happened, as sentences.
fn what_stopped(stop: &SafetyStop) -> String {
    let files = words::counted(stop.count, "file");
    if stop.reason == StopReason::LooksEmpty {
        return format!(
            "The drive suddenly looks empty: it answered as if {files} were gone. That is usually a \
             passing fault of the service, so Asya Drive deleted nothing on this computer and checks \
             again every few minutes."
        );
    }
    let mut text = files;
    text.push_str(match stop.side {
        StopSide::Local => " disappeared on this computer",
        StopSide::Remote => " disappeared from the drive",
        StopSide::Unknown => " disappeared",
    });
    if let Some(folder) = &stop.main_folder {
        text.push_str(", most of them from ");
        text.push_str(&words::place("", folder.trim_matches('/')));
    }
    let share = match stop.percent {
        0 => "less than 1%".to_owned(),
        percent => format!("{percent}%"),
    };
    let _ = write!(
        text,
        ". That is {share} of the synced files. Asya Drive stops when one sync would delete more than \
         {}% of them or more than {}, so it deleted nothing and waits for you.",
        stop.limit_percent,
        words::counted(stop.limit_files, "file"),
    );
    if let Some(online) = stop.online_only.filter(|online| *online > 0) {
        let _ = write!(
            text,
            " {} online only: nothing of {} is on this computer.",
            if online == 1 {
                "1 of them is".to_owned()
            } else {
                format!("{online} of them are")
            },
            if online == 1 { "it" } else { "them" }
        );
    }
    text
}

/// The same for a drive of `service`: in a library a deletion is one for everyone who uses the site (DESIGN §22.10).
fn what_stopped_in(stop: &SafetyStop, service: Service) -> String {
    let text = what_stopped(stop);
    if !service.is_library() || stop.reason == StopReason::LooksEmpty {
        return text;
    }
    let more = match stop.side {
        StopSide::Local => {
            "Deleting them in the library would delete them for everyone who uses this site."
        }
        StopSide::Remote => {
            "Somebody may have deleted them in the library, or you may no longer see them."
        }
        StopSide::Unknown => return text,
    };
    format!("{text} {more}")
}

/// What an answer about a library does to others than the user; `None` when it is [`meaning`]'s like any other.
fn meaning_for_all(stop: &SafetyStop, choice: StopChoice) -> Option<String> {
    let files = words::counted(stop.count, "file");
    match (choice, stop.side) {
        (StopChoice::ApplyDeletions, StopSide::Local) => {
            let days = stop.retention_days.map_or_else(String::new, |days| {
                format!(" for up to {}", words::counted(u64::from(days), "day"))
            });
            Some(format!(
                "Delete {files} for everyone who uses this site. They go to the site's recycle bin, where \
                 they can be restored{days}. Choose this only if you removed them on purpose and nobody needs \
                 them."
            ))
        }
        (StopChoice::BringBack, StopSide::Remote) if stop.reason != StopReason::LooksEmpty => {
            Some(format!(
                "Upload {files} from this computer to the library again: everyone who uses this site gets them \
                 back. Choose this if they were deleted by mistake."
            ))
        }
        _ => None,
    }
}

/// What an answer does, as a sentence.
fn meaning(stop: &SafetyStop, choice: StopChoice, service: Service) -> String {
    if service.is_library()
        && let Some(text) = meaning_for_all(stop, choice)
    {
        return text;
    }
    let files = if stop.count == 1 {
        "the file".to_owned()
    } else {
        format!("the {} files", stop.count)
    };
    match (choice, stop.side) {
        (StopChoice::BringBack, StopSide::Local) => format!(
            "Download {files} from the drive into the folder again. Choose this if you did not mean \
             to delete them, or a disk was not mounted."
        ),
        (StopChoice::BringBack, _) if stop.reason == StopReason::LooksEmpty => format!(
            "Upload {files} on this computer to the drive again. Only if you know that the drive was \
             emptied."
        ),
        (StopChoice::BringBack, _) => format!(
            "Upload {files} from this computer to the drive again. Choose this if they were deleted \
             by mistake or on another device."
        ),
        (StopChoice::KeepHere, _) => format!(
            "Keep {files} on this computer, no longer synced. Choose this if they were deleted by \
             mistake or on another device."
        ),
        (StopChoice::ApplyDeletions, StopSide::Local) => {
            let kept = stop.retention_days.map_or_else(
                || "where they are kept for a while".to_owned(),
                |days| {
                    let days = words::counted(u64::from(days), "day");
                    format!("where they stay for up to {days}")
                },
            );
            service.say(&format!(
                "Delete {files} on the drive too. They go to <bin>, {kept}. Choose this if you \
                 removed them on purpose."
            ))
        }
        (StopChoice::ApplyDeletions, _) => format!(
            "Delete {files} on this computer too. They go to the trash. Choose this if you removed \
             them on purpose."
        ),
        (StopChoice::Unknown, _) => {
            "An answer this version doesn't know; the Asya Drive window may offer it.".to_owned()
        }
    }
}

/// The files of a stop: all of them, or no more than `most`.
async fn stop_files(
    daemon: &DaemonClient,
    account: &str,
    stop: &str,
    most: usize,
) -> Result<Vec<StopFile>, Failure> {
    let mut files: Vec<StopFile> = Vec::new();
    while files.len() < most {
        let offset = u32::try_from(files.len()).unwrap_or(u32::MAX);
        let left = u32::try_from(most - files.len()).unwrap_or(u32::MAX);
        let page = daemon
            .safety_stop_files(account, stop, offset, left.min(PAGE_MAX), StopSort::Folder)
            .await?;
        let more = page.more && !page.files.is_empty();
        files.extend(page.files);
        if !more {
            break;
        }
    }
    Ok(files)
}

/// The lines of a stop's files, with how many are not among them.
fn file_lines(stop: &SafetyStop, files: &[StopFile]) -> String {
    let mut text = String::new();
    for file in files {
        text.push_str("    ");
        text.push_str(&words::place(&file.folder, &file.name));
        let size = file.size.map(show::size);
        let online = (file.online_only == Some(true)).then(|| "online only".to_owned());
        let about: Vec<String> = size.into_iter().chain(online).collect();
        if !about.is_empty() {
            let _ = write!(text, "  ({})", about.join(", "));
        }
        text.push('\n');
    }
    let shown = u64::try_from(files.len()).unwrap_or(u64::MAX);
    if stop.count > shown {
        let _ = writeln!(text, "    ... and {} more", stop.count - shown);
    }
    text
}

fn stop_json(stop: &SafetyStop, files: &[StopFile]) -> Value {
    let files: Vec<Value> = files
        .iter()
        .map(|file| {
            json!({
                "name": file.name,
                "folder": file.folder,
                "size": file.size,
                "online_only": file.online_only,
            })
        })
        .collect();
    json!({
        "id": stop.id,
        "side": stop.side,
        "reason": stop.reason,
        "count": stop.count,
        "percent": stop.percent,
        "online_only": stop.online_only,
        "main_folder": stop.main_folder,
        "limit_percent": stop.limit_percent,
        "limit_files": stop.limit_files,
        "retention_days": stop.retention_days,
        "choices": stop.choices,
        "answered": stop.answered,
        "files": files,
    })
}

/// What is said of a stop that the user has answered.
const CARRIED_OUT: &str = "Your answer is being carried out.";

/// What can be answered to a stop, with the command for it.
fn choice_lines(stop: &SafetyStop, service: Service) -> String {
    if stop.answered {
        return format!("  {CARRIED_OUT}\n");
    }
    let mut text = String::new();
    for &choice in &stop.choices {
        text.push_str("  ");
        if let Some(option) = option(choice) {
            text.push_str(&service.say(&format!("<run review {option}>: ")));
        }
        text.push_str(&meaning(stop, choice, service));
        text.push('\n');
    }
    if text.is_empty() {
        text.push_str("  There is nothing to decide: syncing goes on by itself when it is over.\n");
    } else {
        let _ = writeln!(
            text,
            "  To answer without being asked, add --yes --stop {}",
            escape(&stop.id)
        );
    }
    text
}

/// Shows the safety stops of the account, or answers one.
pub(crate) async fn review(daemon: &DaemonClient, asked: &Review) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    let service = account.service();
    let stops = daemon.safety_stops(&account.id).await?;
    if let Some(choice) = asked.choice {
        return answer(daemon, account, asked, choice, &stops).await;
    }
    let mut entries = Vec::new();
    for stop in &stops {
        let files = stop_files(daemon, &account.id, &stop.id, usize::MAX).await?;
        if asked.json {
            entries.push(stop_json(stop, &files));
        } else {
            print(&format!(
                "{}\n{}\n{}{}",
                heading(account),
                what_stopped_in(stop, service),
                file_lines(stop, &files),
                choice_lines(stop, service)
            ))?;
        }
    }
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "stops": entries,
        })))?;
    } else if stops.is_empty() {
        note(&format!(
            "Nothing waits for a decision about deleted files in {}.",
            drive_of(account)
        ));
    }
    Ok(())
}

/// Answers the stop that was named, else the first, with `choice`.
async fn answer(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Review,
    choice: StopChoice,
    stops: &[SafetyStop],
) -> Result<(), Failure> {
    let result = resolve(daemon, account, asked, choice, stops).await;
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "result": if result.is_ok() { "ok" } else { "not_done" },
            "stop": result.as_ref().ok().map(|stop| &stop.id),
            "choice": choice,
        })))?;
    }
    let stop = result?;
    if !asked.json {
        let service = account.service();
        print(&service.say("Done. <run status> shows how syncing goes.\n"))?;
        if stops
            .iter()
            .any(|other| other.id != stop.id && !other.answered)
        {
            note(
                &service
                    .say("One more to look at: <run review> shows it. Nothing syncs until then."),
            );
        }
    }
    Ok(())
}

async fn resolve<'a>(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Review,
    choice: StopChoice,
    stops: &'a [SafetyStop],
) -> Result<&'a SafetyStop, Failure> {
    const CHANGED: &str = "the files it is about are others by now, and nothing was changed; look at \
                           them again with <run review>";
    let service = account.service();
    let changed = || refused(service.say(CHANGED));
    // Agreed to unseen it could be about any files.
    if asked.yes && asked.stop.is_none() {
        return Err(refused(service.say(
            "nothing was changed; --yes needs --stop with the id <run review> shows, so \
             that the answer is for the files you saw",
        )));
    }
    let stop = match &asked.stop {
        Some(id) => stops
            .iter()
            .find(|stop| stop.id == *id)
            .ok_or_else(changed)?,
        // One that is answered only when there is no other.
        None => stops
            .iter()
            .min_by_key(|stop| stop.answered)
            .ok_or_else(|| refused("nothing waits for a decision about deleted files"))?,
    };
    if stop.answered {
        return Err(refused(format!(
            "nothing was changed: these files have an answer already. {CARRIED_OUT}"
        )));
    }
    if !stop.choices.contains(&choice) {
        return Err(refused(service.say(
            "this answer isn't offered for these files; <run review> shows the choices",
        )));
    }
    if !asked.json {
        let files = stop_files(daemon, &account.id, &stop.id, FILES_SHOWN).await?;
        tell(asked.yes, &heading(account))?;
        tell(asked.yes, &what_stopped_in(stop, service))?;
        tell(asked.yes, file_lines(stop, &files).trim_end_matches('\n'))?;
        tell(asked.yes, &meaning(stop, choice, service))?;
    }
    let options = format!("--yes --stop {}", escape(&stop.id));
    let question = format!("Do this in {}?", drive_of(account));
    consent(asked.yes, asked.json, &question, &options).await?;
    match daemon
        .resolve_safety_stop(&account.id, &stop.id, choice)
        .await?
    {
        StopAnswer::Ok => Ok(stop),
        StopAnswer::Changed => Err(changed()),
        StopAnswer::NotOffered => Err(refused(service.say(
            "Asya Drive can't do this now; try again in a moment, or look again with \
             <run review>",
        ))),
        StopAnswer::Unknown => Err(refused(service.say(
            "the service answered something this version doesn't know; <run status> shows \
             how it is",
        ))),
    }
}

/// How a decision about the folder ended.
struct Ended {
    /// What was found of the folder, for the JSON.
    check: Option<FolderCheck>,
    /// The word for the JSON, and the sentence for the user.
    result: Result<(&'static str, String), Failure>,
}

impl Ended {
    fn failed(failure: impl Into<Failure>) -> Self {
        Self {
            check: None,
            result: Err(failure.into()),
        }
    }
}

/// What came of an answer that sets the folder.
fn settled(answer: SetupAnswer, done: &str, service: Service) -> Ended {
    let result = match answer.result {
        SetupResult::Ok => Ok(("ok", done.to_owned())),
        SetupResult::Changed => Err(refused(
            "what is there changed since it was looked at, and nothing was done; try again",
        )),
        SetupResult::NotOffered => Err(refused(service.say(
            "the account doesn't need this any more, and nothing was done; <run status> \
             shows how it is",
        ))),
        SetupResult::Failed | SetupResult::Unknown => Err(refused(format!(
            "it could not be done: {}",
            answer.details.as_deref().map_or_else(
                || "the log of asya-drived.service says why".to_owned(),
                escape
            )
        ))),
    };
    Ended {
        check: answer.check,
        result,
    }
}

/// Says with which folder syncing goes on, when the account's cannot be used.
pub(crate) async fn locate(daemon: &DaemonClient, asked: &Locate) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    is_meant(account, asked.signed_in_as.as_deref())?;
    let ended = go_on(daemon, account, asked).await;
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "result": ended.result.as_ref().map_or("not_done", |(word, _)| *word),
            "folder": ended.check.as_ref().map(check_json),
        })))?;
    }
    let (_, said) = ended.result?;
    if !asked.json {
        print(&format!("{said}\n"))?;
    }
    Ok(())
}

async fn go_on(daemon: &DaemonClient, account: &Place<'_>, asked: &Locate) -> Ended {
    let found = async {
        let status = daemon.account_status(&account.id).await?;
        let path = daemon.account_details(&account.id).await?.path;
        Ok::<_, Failure>((status, path))
    }
    .await;
    let service = account.service();
    let (status, path) = match found {
        Ok(found) => found,
        Err(failure) => return Ended::failed(failure),
    };
    let problem = match status.state {
        AccountState::FolderProblem => {
            Some(status.folder_problem.unwrap_or(FolderProblem::Unknown))
        }
        AccountState::DriveReplaced => None,
        _ => {
            return Ended::failed(refused(format!(
                "nothing has to be decided about the sync folder of \"{}\"; {}",
                escape(&account.name),
                service.say("<run status> shows how it is")
            )));
        }
    };
    let Some(path) = path else {
        return Ended::failed(refused("the account has no sync folder"));
    };
    // Only for the words: not to know it must not keep anybody from mending the folder.
    let arrive = files::arrive(daemon, &account.id)
        .await
        .unwrap_or(words::Arrive::Whole);
    match (&asked.how, problem) {
        // To the folder alone; that the files go to another drive is something else to agree to.
        (How::Folder(Some(_)), None) if asked.yes && !asked.new_drive => {
            Ended::failed(refused(format!(
                "nothing was changed: {OTHER_DRIVE} {LEFT_OUT_IS_LOST} Add --new-drive to agree to that \
                 too"
            )))
        }
        (How::Folder(Some(folder)), _) => with(daemon, account, asked, problem, folder).await,
        // What is at its place now can only be meant where something else is there, and a script has
        // to name it.
        (How::Folder(None), Some(FolderProblem::Replaced | FolderProblem::OtherTime))
            if !asked.yes =>
        {
            with(daemon, account, asked, problem, &path).await
        }
        (How::Folder(None), _) => Ended::failed(refused(format!(
            "nothing was changed; say which folder to sync with. {}",
            service.say(match problem {
                Some(problem) => words::way_out(problem, arrive).unwrap_or_default(),
                None => "If the folder is where it was, <run use-new-drive> is what you need.",
            })
        ))),
        (How::DownloadAgain, Some(_)) => {
            download_again(daemon, account, asked, (&path, arrive)).await
        }
        (How::SameFolder, Some(FolderProblem::Unmarked)) => {
            same_folder(daemon, account, asked, &path).await
        }
        (How::SameFolder, Some(problem)) => Ended::failed(refused(format!(
            "nothing was changed; --same-folder is only for a folder that lost its file \
             .asya-drive-root. {}",
            service.say(words::way_out(problem, arrive).unwrap_or("<run status> shows how it is"))
        ))),
        (_, None) => Ended::failed(refused(service.say(
            "the account's drive was replaced; <run use-new-drive> says what syncing with \
             the new one means",
        ))),
    }
}

/// Goes on with `folder`: at once when it is the one of before, else as a merge the user agrees to.
async fn with(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Locate,
    problem: Option<FolderProblem>,
    folder: &str,
) -> Ended {
    let check = match daemon.locate_sync_root(&account.id, folder).await {
        Ok(check) => check,
        Err(error) => return Ended::failed(error),
    };
    let shown = words::here(check.path.as_deref().unwrap_or(folder));
    if check.result == FolderCheckResult::Same {
        return Ended {
            check: Some(check),
            result: Ok(("same", format!("Found {shown}. Syncing again."))),
        };
    }
    let mut ended = match merge(daemon, account, asked, problem, &check, &shown).await {
        Ok(answer) => settled(answer, &format!("Syncing with {shown}."), account.service()),
        Err(failure) => Ended::failed(failure),
    };
    // What was found is of use to a script also when nothing came of it.
    ended.check = ended.check.or(Some(check));
    ended
}

async fn merge(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Locate,
    problem: Option<FolderProblem>,
    check: &FolderCheck,
    shown: &str,
) -> Result<SetupAnswer, Failure> {
    let uploads =
        with_folder(daemon.sync_root_status(&account.id).await)?.is_none_or(|root| root.two_way);
    let arrive = files::arrive(daemon, &account.id).await?;
    let found = words::found_for(check, uploads, arrive, account.service());
    let Some(token) = &check.check_token else {
        return Err(refused(format!(
            "{shown} can't be used: {}",
            found.join(" ")
        )));
    };
    tell_who(asked.yes, asked.json, account)?;
    if !asked.json {
        tell(asked.yes, shown)?;
        if problem.is_some() {
            tell(
                asked.yes,
                "  This isn't the folder Asya Drive synced before. It is treated as a new one: \
                 nothing on the drive is deleted, and files deleted since the last sync may come \
                 back.",
            )?;
        } else {
            tell(asked.yes, &format!("  {OTHER_DRIVE}"))?;
            tell(asked.yes, &format!("  {LEFT_OUT_IS_LOST}"))?;
        }
        for line in &found {
            tell(asked.yes, &format!("  {line}"))?;
        }
    }
    let (question, options) = if problem.is_some() {
        (format!("Sync {shown} with {}?", drive_of(account)), "--yes")
    } else {
        (
            format!("Sync {shown} with the new drive of {}?", address(account)),
            "--yes --new-drive",
        )
    };
    consent(asked.yes, asked.json, &question, options).await?;
    Ok(if problem.is_some() {
        daemon.use_sync_root(&account.id, token).await?
    } else {
        daemon.adopt_drive_in_folder(&account.id, token).await?
    })
}

/// Creates the folder again at its own place, and brings its files back the way they are kept.
async fn download_again(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Locate,
    (path, arrive): (&str, words::Arrive),
) -> Ended {
    let shown = words::here(path);
    let answer = async {
        tell_who(asked.yes, asked.json, account)?;
        if !asked.json {
            tell(asked.yes, &shown)?;
            let comes = match arrive {
                words::Arrive::Whole => "downloads your chosen folders into it",
                words::Arrive::WhenOpened => {
                    "shows your chosen folders in it; files download when you open them"
                }
            };
            tell(
                asked.yes,
                &format!(
                    "  Asya Drive creates this folder again and {comes}. If it is on a disk that isn't \
                     connected, connect it instead. Nothing on the drive is deleted."
                ),
            )?;
        }
        let drive = drive_of(account);
        let question = match arrive {
            words::Arrive::Whole => format!("Download {drive} into {shown} again?"),
            words::Arrive::WhenOpened => format!("Create {shown} again for {drive}?"),
        };
        consent(asked.yes, asked.json, &question, "--yes").await?;
        Ok::<_, Failure>(daemon.download_again(&account.id).await?)
    }
    .await;
    match answer {
        Ok(answer) => settled(
            answer,
            &match arrive {
                words::Arrive::Whole => format!("Downloading into {shown} again."),
                words::Arrive::WhenOpened => {
                    format!("Creating {shown} again. Files download when you open them.")
                }
            },
            account.service(),
        ),
        Err(failure) => Ended::failed(failure),
    }
}

/// Goes on with the folder that is there and lost only its marker. What is missing in it counts as
/// deleted, so how many files it holds is said first, and a script has to name that number.
async fn same_folder(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Locate,
    path: &str,
) -> Ended {
    let shown = words::here(path);
    // Without its marker it is looked at as any folder, and nothing is changed.
    let check = match daemon.locate_sync_root(&account.id, path).await {
        Ok(check) => check,
        Err(error) => return Ended::failed(error),
    };
    let done = format!("Syncing with {shown} goes on.");
    if check.result == FolderCheckResult::Same {
        return Ended {
            check: Some(check),
            result: Ok(("same", done)),
        };
    }
    let mut ended = match agree_to_same(daemon, account, asked, &check, &shown).await {
        Ok(answer) => settled(answer, &done, account.service()),
        Err(failure) => Ended::failed(failure),
    };
    ended.check = ended.check.or(Some(check));
    ended
}

async fn agree_to_same(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Locate,
    check: &FolderCheck,
    shown: &str,
) -> Result<SetupAnswer, Failure> {
    let Some(files) = check.files else {
        return Err(refused(format!(
            "{shown} can't be used: {}",
            words::found_for(check, true, words::Arrive::Whole, account.service()).join(" ")
        )));
    };
    let held = words::counted(files, "file");
    let held = if check.more == Some(true) {
        format!("more than {held}")
    } else {
        held
    };
    tell_who(asked.yes, asked.json, account)?;
    if !asked.json {
        tell(asked.yes, shown)?;
        tell(
            asked.yes,
            &format!(
                "  It holds {held}. Go on with this folder only if it is the one you have been \
                 syncing: files that are missing in it count as deleted by you."
            ),
        )?;
    }
    // The count ended early: the same number says nothing of the files after it, so no command line can
    // agree to the folder as it was seen.
    if check.more == Some(true) && (asked.yes || asked.json || !io::stdin().is_terminal()) {
        return Err(refused(format!(
            "nothing was changed; {shown} holds {held}, and no more are counted. Files that are \
             missing in it count as deleted by you. Only you can agree to that: run this at a \
             terminal, without --yes and --json"
        )));
    }
    let options = format!("--yes --files {files}");
    match asked.files {
        Some(named) if named != files => {
            return Err(refused(format!(
                "nothing was changed; {shown} holds {held}, not {named}"
            )));
        }
        None if asked.yes => {
            return Err(refused(format!(
                "nothing was changed; {shown} holds {held}, and files that are missing in it count \
                 as deleted by you. If that is right, add --files {files}"
            )));
        }
        _ => {}
    }
    consent(
        asked.yes,
        asked.json,
        &format!("Go on syncing {shown} with {}?", drive_of(account)),
        &options,
    )
    .await?;
    let more = check.more == Some(true);
    Ok(daemon
        .continue_with_folder(&account.id, files, more)
        .await?)
}

/// Syncs the account's folder with the drive that replaced its own.
pub(crate) async fn use_new_drive(
    daemon: &DaemonClient,
    asked: &UseNewDrive,
) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    is_meant(account, asked.signed_in_as.as_deref())?;
    let mut new = None;
    let result = adopt(daemon, account, asked, &mut new).await;
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "result": if result.is_ok() { "ok" } else { "not_done" },
            // What a script has to name, and what it agrees to.
            "drive": new.as_ref().map(|new| &new.drive),
            "files": new.as_ref().map(|new| new.files),
            "excluded_folders": new.as_ref().map(|new| new.excluded_folders),
        })))?;
    }
    result?;
    if !asked.json {
        print("Syncing with the new drive.\n")?;
    }
    Ok(())
}

/// Asks about the drive and takes it. What was found of it is left in `found`, also when nothing comes of
/// it.
async fn adopt(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &UseNewDrive,
    found: &mut Option<DriveAdoption>,
) -> Result<(), Failure> {
    let service = account.service();
    let path = daemon.account_details(&account.id).await?.path;
    let new = daemon
        .prepare_adopt_drive(&account.id)
        .await
        .map_err(|error| match error.daemon_error() {
            // The folder is not there: the one to use has to be named first.
            Some(DaemonError::Failed(why)) => refused(format!(
                "nothing was changed: {}. {}",
                escape(&why),
                service.say("<run locate FOLDER> names another folder")
            )),
            _ => error.into(),
        })?;
    let new = &*found.insert(new);
    let id = new.drive.as_deref().map(escape);
    match (&asked.drive, &new.drive) {
        (Some(named), Some(there)) if named == there => {}
        (Some(_), _) => {
            return Err(refused(service.say(
                "nothing was changed; the account's drive is another one by now. <run \
                 use-new-drive> shows what syncing with it means",
            )));
        }
        // Agreed to unseen it could be any drive.
        (None, _) if asked.yes => {
            return Err(refused(service.say(
                "nothing was changed; --yes needs --drive with the id <run use-new-drive> \
                 shows, so that the answer is for the drive you were told of",
            )));
        }
        (None, _) => {}
    }
    let shown = path.as_deref().map(escape).unwrap_or_default();
    tell_who(asked.yes, asked.json, account)?;
    if !asked.json {
        let uploads = with_folder(daemon.sync_root_status(&account.id).await)?
            .is_none_or(|root| root.two_way);
        tell(asked.yes, &shown)?;
        tell(
            asked.yes,
            "  Asya Drive will treat this folder as a new one and merge it with the new drive: \
             nothing is deleted on either side, and files that differ are both kept.",
        )?;
        if new.files > 0 {
            let files = words::counted(new.files, "file");
            tell(
                asked.yes,
                &if uploads {
                    format!("  The {files} in it will be uploaded to the new drive.")
                } else {
                    format!(
                        "  The {files} in it stay on this computer; this account only downloads."
                    )
                },
            )?;
        }
        if new.excluded_folders > 0 {
            tell(
                asked.yes,
                "  The folders you chose not to sync were on the old drive, so every folder syncs.",
            )?;
        }
        if let Some(id) = &id {
            tell(
                asked.yes,
                &format!("  To answer without being asked, add --yes --drive {id}"),
            )?;
        }
    }
    let question = format!("Sync {shown} with the new drive of {}?", address(account));
    let options = id.map_or_else(|| "--yes".to_owned(), |id| format!("--yes --drive {id}"));
    consent(asked.yes, asked.json, &question, &options).await?;
    match daemon
        .adopt_replaced_drive(&account.id, &new.drive_token)
        .await?
    {
        AdoptResult::Ok => Ok(()),
        AdoptResult::Changed => Err(refused(service.say(
            "the drive changed once more, and nothing was done; <run status> shows how it is",
        ))),
        AdoptResult::Unknown => Err(refused(service.say(
            "the service answered something this version doesn't know; <run status> shows \
             how it is",
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stop(side: StopSide, reason: StopReason) -> SafetyStop {
        SafetyStop {
            id: "a1".to_owned(),
            side,
            reason,
            count: 120,
            percent: 40,
            online_only: None,
            main_folder: Some("Work/x\u{202e}".to_owned()),
            limit_percent: 10,
            limit_files: 500,
            retention_days: None,
            choices: vec![StopChoice::BringBack, StopChoice::ApplyDeletions],
            answered: false,
        }
    }

    #[test]
    fn a_stop_says_where_the_files_went_and_how_many() {
        let said = what_stopped(&stop(StopSide::Local, StopReason::Limit));
        assert!(
            said.starts_with(
                "120 files disappeared on this computer, most of them from /Work/x\\u{202e}. That is \
                 40% of the synced files."
            ),
            "{said}"
        );
        assert!(
            said.contains("10% of them or more than 500 files"),
            "{said}"
        );
        let few = SafetyStop {
            count: 1,
            percent: 0,
            main_folder: None,
            ..stop(StopSide::Remote, StopReason::Limit)
        };
        let said = what_stopped(&few);
        assert!(said.starts_with("1 file disappeared from the drive. That is less than 1%"));
        let said = what_stopped(&stop(StopSide::Remote, StopReason::LooksEmpty));
        assert!(said.contains("looks empty"), "{said}");
    }

    /// Nobody may agree to the opposite of what they mean: each answer says on which side it acts.
    #[test]
    fn an_answer_says_what_it_does_on_which_side() {
        let local = stop(StopSide::Local, StopReason::Limit);
        let remote = stop(StopSide::Remote, StopReason::Limit);
        let says = |stop, choice, words: &str| {
            let said = meaning(stop, choice, Service::of("google"));
            assert!(said.contains(words), "{said}");
        };
        says(&local, StopChoice::BringBack, "Download the 120 files");
        says(&remote, StopChoice::BringBack, "Upload the 120 files");
        says(&local, StopChoice::ApplyDeletions, "on the drive too");
        says(&local, StopChoice::ApplyDeletions, "for a while");
        says(
            &local,
            StopChoice::ApplyDeletions,
            "the trash on Google Drive",
        );
        says(&remote, StopChoice::ApplyDeletions, "on this computer too");
        says(&remote, StopChoice::KeepHere, "no longer synced");
        let kept = SafetyStop {
            retention_days: Some(30),
            ..local.clone()
        };
        says(&kept, StopChoice::ApplyDeletions, "up to 30 days");
    }

    #[test]
    fn the_choices_are_given_as_commands_with_the_id() {
        let said = choice_lines(
            &stop(StopSide::Local, StopReason::Limit),
            Service::of("onedrive"),
        );
        assert!(
            said.contains("`asya-drive-cli review --bring-back`"),
            "{said}"
        );
        assert!(said.contains("`asya-drive-cli review --delete`"), "{said}");
        assert!(!said.contains("--keep-here"), "{said}");
        assert!(said.ends_with("--yes --stop a1\n"), "{said}");
        let none = SafetyStop {
            choices: Vec::new(),
            ..stop(StopSide::Remote, StopReason::LooksEmpty)
        };
        assert!(choice_lines(&none, Service::of("onedrive")).contains("nothing to decide"));
        let answered = SafetyStop {
            answered: true,
            ..none
        };
        assert_eq!(
            choice_lines(&answered, Service::of("onedrive")),
            "  Your answer is being carried out.\n"
        );
    }

    #[test]
    fn deletions_in_a_library_are_everybodys() {
        let library = Service::SHAREPOINT;
        let mut local = stop(StopSide::Local, StopReason::Limit);
        local.retention_days = Some(93);
        assert!(what_stopped_in(&local, library).ends_with("for everyone who uses this site."));
        assert_eq!(
            what_stopped_in(&local, Service::ONEDRIVE),
            what_stopped(&local)
        );
        let said = meaning(&local, StopChoice::ApplyDeletions, library);
        assert!(said.contains("for everyone who uses this site"), "{said}");
        assert!(
            said.contains("recycle bin") && said.contains("for up to 93 days"),
            "{said}"
        );
        let remote = stop(StopSide::Remote, StopReason::Limit);
        assert!(what_stopped_in(&remote, library).contains("you may no longer see them"));
        assert!(meaning(&remote, StopChoice::BringBack, library).contains("everyone who uses"));
        let empty = stop(StopSide::Remote, StopReason::LooksEmpty);
        assert_eq!(what_stopped_in(&empty, library), what_stopped(&empty));
    }

    #[test]
    fn files_that_are_not_shown_are_counted() {
        let files = [StopFile {
            name: "a\nb".to_owned(),
            folder: "Work".to_owned(),
            size: Some(2048),
            online_only: None,
        }];
        assert_eq!(
            file_lines(&stop(StopSide::Local, StopReason::Limit), &files),
            "    /Work/a\\nb  (2 KB)\n    ... and 119 more\n"
        );
        let [file] = files;
        let online = [StopFile {
            online_only: Some(true),
            ..file
        }];
        let one = SafetyStop {
            count: 1,
            online_only: Some(1),
            ..stop(StopSide::Local, StopReason::Limit)
        };
        assert_eq!(
            file_lines(&one, &online),
            "    /Work/a\\nb  (2 KB, online only)\n"
        );
        let said = what_stopped(&one);
        assert!(said.ends_with("1 of them is online only: nothing of it is on this computer."));
    }
}
