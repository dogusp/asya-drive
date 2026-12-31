//! The commands about syncing: setting a folder up, how syncing goes, what does not sync, pausing
//! and resuming.
//!
//! What decides about the user's files later on (a safety stop, a replaced drive, a folder that is
//! not where it was) is in `decide`.

use std::{
    collections::HashSet,
    io::{self, IsTerminal as _, Write as _},
};

use asya_drive_ipc::{
    DaemonClient, DaemonError, Error as IpcError,
    types::{
        AbsentFolder, AccountState, AccountSummary, FolderCheck, FolderCheckResult, IssueCount,
        IssueGroup, IssueItem, IssueSection, PAGE_MAX, SetupResult, Space, SyncIssues,
        SyncProgress, SyncRootStatus, TreeProblem,
    },
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    arguments::{Issues, Of, Setup},
    files::{self, Keeping},
    libraries::{self, places},
    run::{Failure, locate, note, now, patiently, pick, print},
    service::{Place, Service, capitalised, is_library},
    show, signin,
    words::{self, Arrive, Untold},
};

/// An account in every command's JSON. The address is there because whose drive it is must not be
/// overlooked, by a script either.
pub(crate) fn account_json(account: &AccountSummary) -> Value {
    json!({ "id": account.id, "name": account.name, "email": account.email })
}

/// The address `account` is signed in as, fit to be shown; its name when the provider gave none.
pub(crate) fn address(account: &AccountSummary) -> String {
    if account.email.is_empty() {
        format!("\"{}\"", escape(&account.name))
    } else {
        escape(&account.email)
    }
}

/// "the OneDrive of ada@example.com": what a question that has files synced names. A library belongs to nobody, so it
/// goes by its own name.
pub(crate) fn drive_of(account: &AccountSummary) -> String {
    if is_library(account) {
        return format!("the library \"{}\"", escape(&account.name));
    }
    Service::of(&account.provider).drive_of(&address(account))
}

/// The line above what is shown of an account or library: whose it is, as one with the same files can be meant too.
pub(crate) fn heading(account: &AccountSummary) -> String {
    format!("{}:", capitalised(&drive_of(account)))
}

/// Says whose drive it is, before anything of the folder: somebody else could have finished the sign-in
/// with an account of their own, and the user's files would go to them (ARCHITECTURE §5). With `as_json` the
/// output is for a program, so what `yes` agrees to is said beside it.
pub(crate) fn tell_who(yes: bool, as_json: bool, account: &AccountSummary) -> Result<(), Failure> {
    if as_json && !yes {
        // Nothing will be done, and the failure says so.
        return Ok(());
    }
    let who = address(account);
    let said = if account.email.is_empty() {
        let service = Service::of(&account.provider);
        let gave_none = service.say("<company> gave no address for it");
        format!("Signed in to the account {who}; {gave_none}.")
    } else {
        format!("Signed in as {who}")
    };
    tell(yes && !as_json, &said)
}

/// Refuses an account that is not signed in as `meant`, the address the command line names: somebody else
/// may have finished the sign-in. Only the case of the English letters may differ.
pub(crate) fn is_meant(account: &AccountSummary, meant: Option<&str>) -> Result<(), Failure> {
    let Some(meant) = meant else {
        return Ok(());
    };
    if !meant.is_empty() && account.email.eq_ignore_ascii_case(meant) {
        return Ok(());
    }
    Err(Failure::NotSetUp(format!(
        "nothing was changed: the account is not signed in as {}, but as {}",
        escape(meant),
        address(account)
    )))
}

/// What was checked of a folder. The token is left out: it is of use to this connection only.
pub(crate) fn check_json(check: &FolderCheck) -> Value {
    let absent = check.absent_folders.as_ref();
    let absent: Option<Vec<&str>> =
        absent.map(|absent| absent.iter().map(|folder| folder.id.as_str()).collect());
    json!({
        "result": check.result,
        "path": check.path,
        "link_to": check.link_to,
        "files": check.files,
        "folders": check.folders,
        "more": check.more,
        "absent_folders": absent,
        "absent_more": check.absent_more,
        "free_bytes": check.free_bytes,
        "disk_bytes": check.disk_bytes,
        "needed_bytes": check.needed_bytes,
        "space": check.space,
        "reason": check.reason,
        "account_name": check.account_name,
        "file_system": check.file_system,
        "command": check.command,
        "details": check.details,
        "when_opened": check.when_opened.as_ref().map(files::when_opened_json),
    })
}

/// The folders to leave out: those chosen before and those of the command line, by id.
async fn excluded(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Setup,
) -> Result<Vec<String>, Failure> {
    let mut excluded = daemon.selection(&account.id).await?.excluded;
    if is_library(account) {
        libraries::leave_out(daemon, account, !asked.exclude.is_empty(), &mut excluded).await?;
    }
    if !asked.exclude.is_empty() {
        let status = daemon.folder_tree_status(&account.id).await?;
        for path in &asked.exclude {
            let id = locate(daemon, account, path, &status).await?;
            if !excluded.contains(&id) {
                excluded.push(id);
            }
        }
    }
    Ok(excluded)
}

/// Prints what a question is about: where the question is asked, also when the output goes to a file.
pub(crate) fn tell(yes: bool, text: &str) -> Result<(), Failure> {
    if yes {
        print(&format!("{text}\n"))?;
    } else {
        note(text);
    }
    Ok(())
}

/// The question of `setup`.
async fn agree(account: &AccountSummary, folder: &str) -> Result<(), Failure> {
    let drive = drive_of(account);
    ask(&format!("Sync {folder} both ways with {drive}?"), "--yes").await
}

/// Asks `question` at the terminal. Without a terminal there is nobody to ask: the failure names the
/// `options` that say yes.
pub(crate) async fn ask(question: &str, options: &str) -> Result<(), Failure> {
    if !io::stdin().is_terminal() {
        return Err(Failure::NotSetUp(format!(
            "nothing was changed; add {options} to go on without being asked"
        )));
    }
    let question = format!("{question} [y/N] ");
    // Reading waits for the user: not on the runtime's thread, which keeps the bus answered.
    let answer = tokio::task::spawn_blocking(move || {
        let mut output = io::stderr().lock();
        output.write_all(question.as_bytes())?;
        output.flush()?;
        let mut answer = String::new();
        io::stdin().read_line(&mut answer)?;
        io::Result::Ok(answer)
    })
    .await
    .map_err(io::Error::other)
    .and_then(|answer| answer)
    .map_err(|error| {
        let why = escape(&error.to_string());
        Failure::NotSetUp(format!(
            "nothing was changed: the answer can't be read ({why})"
        ))
    })?;
    if words::agreed(&answer) {
        Ok(())
    } else {
        Err(Failure::NotSetUp("nothing was changed".to_owned()))
    }
}

/// The folder of an account that has one and only downloads into it; `None` for every other.
async fn only_downloads(
    daemon: &DaemonClient,
    account: &Place<'_>,
) -> Result<Option<String>, Failure> {
    let root = with_folder(daemon.sync_root_status(&account.id).await)?;
    if root.is_none_or(|root| root.two_way) {
        return Ok(None);
    }
    Ok(daemon.account_details(&account.id).await?.path)
}

/// Has the changes made in `folder` reach the drive too, when the user agrees.
async fn both_ways(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Setup,
    folder: &str,
) -> Result<(), Failure> {
    let shown = words::here(folder);
    tell_who(asked.yes, asked.json, account)?;
    if !asked.json {
        tell(asked.yes, &shown)?;
        let both_ways = words::both_ways(account.service());
        for line in [words::ONLY_DOWNLOADS, words::MERGE_FIRST, &both_ways] {
            tell(asked.yes, &format!("  {line}"))?;
        }
    }
    // A script that sets up what is set up already does not mean this.
    let result = if asked.yes && !asked.both_ways {
        Err(Failure::NotSetUp(
            "nothing was changed: the account has a folder and only downloads; add --both-ways to \
             have what is changed here changed on the drive too"
                .to_owned(),
        ))
    } else if asked.yes {
        Ok(())
    } else if asked.json {
        Err(Failure::NotSetUp(
            "nothing was changed; add --yes and --both-ways to sync both ways".to_owned(),
        ))
    } else {
        agree(account, &shown).await
    };
    let result = match result {
        Ok(()) => daemon
            .sync_both_ways(&account.id)
            .await
            .map_err(Failure::from),
        refused => refused,
    };
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "result": if result.is_ok() { "ok" } else { "not_set_up" },
            "two_way": result.is_ok(),
        })))?;
    }
    result?;
    if !asked.json {
        print(
            &account
                .service()
                .say("Changes go both ways now. <run status> shows how syncing goes.\n"),
        )?;
    }
    Ok(())
}

/// Where the folder `id` is on the drive; `None` when it is gone since, or cannot be read now.
async fn path_of(
    daemon: &DaemonClient,
    account: &Place<'_>,
    id: &str,
) -> Result<Option<Vec<String>>, Failure> {
    let page = patiently(async || {
        daemon
            .list_remote_folders(&account.id, Some(id), None, 1)
            .await
    });
    match page.await {
        Ok(page) => Ok(Some(page.path)),
        Err(error) if error.daemon_error().is_some() => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Why the background service does not tell which folders of the drive are not in the checked one.
async fn why_untold(
    daemon: &DaemonClient,
    account: &Place<'_>,
    check: &FolderCheck,
) -> Result<Untold, Failure> {
    // Only the account's folder of before, once it was in step, says what had been left out.
    let is_of_before = check.result == FolderCheckResult::Holds
        && daemon.account_details(&account.id).await?.path == check.path
        && daemon
            .account_status(&account.id)
            .await?
            .last_sync
            .is_some();
    if !is_of_before {
        return Ok(Untold::Lasting);
    }
    let status = daemon.folder_tree_status(&account.id).await?;
    Ok(if status.complete {
        Untold::Perhaps
    } else {
        Untold::Listing
    })
}

/// What to say of the folders that were left out before, when the account is set up again: those of the drive
/// that are not in the checked folder, but for those `excluded` already and what is in these.
async fn left_out_before(
    daemon: &DaemonClient,
    account: &Place<'_>,
    check: &FolderCheck,
    arrive: Arrive,
    excluded: &[String],
) -> Result<Option<String>, Failure> {
    /// How many are named.
    const NAMED: usize = 5;
    if account.state != AccountState::SetupAgain || check.check_token.is_none() {
        return Ok(None);
    }
    let service = account.service();
    let Some(absent) = &check.absent_folders else {
        let why = why_untold(daemon, account, check).await?;
        return Ok(Some(words::cannot_tell(why, arrive, service)));
    };
    let excluded: HashSet<&str> = excluded.iter().map(String::as_str).collect();
    // What is in a folder that is left out already does not come either.
    let comes = |folder: &&AbsentFolder| {
        let mut way = folder.above.iter().chain([&folder.id]);
        !way.any(|id| excluded.contains(id.as_str()))
    };
    let absent: Vec<&AbsentFolder> = absent.iter().filter(comes).collect();
    let mut paths = Vec::new();
    for folder in absent.iter().take(NAMED) {
        let path = path_of(daemon, account, &folder.id).await?;
        paths.extend(path.map(|path| show::path(&path)));
    }
    let more = check.absent_more == Some(true);
    let count = u64::try_from(absent.len()).unwrap_or(u64::MAX);
    Ok(match count {
        0 if more => Some(words::not_all_compared(arrive, service)),
        0 => None,
        count => Some(words::not_there((count, more), &paths, arrive, service)),
    })
}

/// Says where the files are when the system chooses the folder, and what becomes of the one the account had.
async fn tell_of_the_systems(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Setup,
) -> Result<(), Failure> {
    let place = "macOS keeps this folder. You find it in the sidebar of Finder.";
    tell(asked.yes, place)?;
    // The one it had, whose setup is to be confirmed again, is not left behind.
    if let Some(had) = daemon.account_details(&account.id).await?.path {
        let had = escape(&had);
        let goes =
            format!("The folder this account had goes into it, with everything in it: {had}");
        tell(asked.yes, &goes)?;
    }
    Ok(())
}

pub(crate) async fn setup(daemon: &DaemonClient, asked: &Setup) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    is_meant(account, asked.signed_in_as.as_deref())?;
    // Said before anything is asked or looked at; the service refuses it as well.
    if account.setup_finished && account.state != AccountState::SetupAgain {
        if asked.folder.is_none()
            && asked.exclude.is_empty()
            && asked.files.is_none()
            && let Some(folder) = only_downloads(daemon, account).await?
        {
            return both_ways(daemon, account, asked, &folder).await;
        }
        return Err(Failure::NotSetUp(format!(
            "\"{}\" has a sync folder already; {}",
            escape(&account.name),
            account.service().say(if asked.files.is_some() {
                "<run status> shows it, and <run files> changes how its files are kept"
            } else {
                "<run status> shows it"
            })
        )));
    }
    let excluded = excluded(daemon, account, asked).await?;
    let folder = match &asked.folder {
        Some(folder) => folder.clone(),
        None => daemon.proposed_sync_root(&account.id).await?,
    };
    let check = daemon.check_sync_root(&account.id, &folder).await?;
    let keeping = files::keeping(asked, &check)?;
    let shown = words::here(check.path.as_deref().unwrap_or(&folder));
    tell_who(asked.yes, asked.json, account)?;
    if !asked.json {
        if keeping.by_system {
            tell_of_the_systems(daemon, account, asked).await?;
        } else {
            tell(asked.yes, &shown)?;
        }
        describe(daemon, account, asked, &check, &keeping, &excluded).await?;
    }
    let result = settle(
        daemon,
        account,
        asked,
        (&check, &shown),
        &keeping,
        &excluded,
    )
    .await;
    if asked.json {
        // What was found is of use to a script also when nothing came of it.
        let (result, check) = match &result {
            Ok(()) => ("ok", &check),
            Err(NotSettled::Changed(check)) => ("changed", &**check),
            Err(NotSettled::Failure(_)) => ("not_set_up", &check),
        };
        print(&show::json(&json!({
            "account": account_json(account),
            "result": result,
            "folder": check_json(check),
            "excluded": excluded,
            "files": keeping.files,
        })))?;
    }
    match result {
        Ok(()) => {
            if !asked.json {
                let files = if keeping.arrive() == Arrive::WhenOpened {
                    " Your files download when you open them."
                } else {
                    ""
                };
                print(&account.service().say(&format!(
                    "Set up.{files} <run status> shows how syncing goes.\n"
                )))?;
            }
            Ok(())
        }
        Err(NotSettled::Failure(failure)) => Err(failure),
        Err(NotSettled::Changed(check)) => {
            let not_now = check
                .when_opened
                .as_ref()
                .filter(|_| keeping.arrive() == Arrive::WhenOpened)
                .and_then(files::why_not);
            Err(Failure::NotSetUp(match not_now {
                Some(why) => format!(
                    "nothing was set up: files can't be downloaded when they are opened here. {why}"
                ),
                None => {
                    "the folder changed since it was checked, and nothing was set up; try again"
                        .to_owned()
                }
            }))
        }
    }
}

/// Says what was found in the checked folder, and what setting it up means.
async fn describe(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Setup,
    check: &FolderCheck,
    keeping: &Keeping,
    excluded: &[String],
) -> Result<(), Failure> {
    let service = account.service();
    let arrive = keeping.arrive();
    let can_be_used = check.check_token.is_some() || keeping.by_system;
    let mut lines = Vec::new();
    if !keeping.by_system {
        lines.extend(words::found(check, arrive, service));
        lines.extend(left_out_before(daemon, account, check, arrive, excluded).await?);
    }
    if can_be_used {
        lines.extend(keeping.said.clone());
    }
    if !excluded.is_empty() {
        let count = u64::try_from(excluded.len()).unwrap_or(u64::MAX);
        let left_out = words::counted(count, "folder");
        let kept = match arrive {
            Arrive::Whole => "kept",
            Arrive::WhenOpened => "shown",
        };
        lines.push(service.say(&format!(
            "{left_out} of <your drive> won't be {kept} on this computer."
        )));
    }
    if can_be_used {
        lines.push(words::both_ways(service));
    }
    for line in lines {
        tell(asked.yes, &format!("  {line}"))?;
    }
    Ok(())
}

/// Why a folder was not set up.
enum NotSettled {
    /// It is not what was checked any more; what it is now.
    Changed(Box<FolderCheck>),
    Failure(Failure),
}

impl From<Failure> for NotSettled {
    fn from(failure: Failure) -> Self {
        Self::Failure(failure)
    }
}

/// Makes the checked folder the account's, when it can be and the user agrees.
async fn settle(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Setup,
    (check, shown): (&FolderCheck, &str),
    keeping: &Keeping,
    excluded: &[String],
) -> Result<(), NotSettled> {
    let service = account.service();
    let refused = |text: String| NotSettled::Failure(Failure::NotSetUp(text));
    let token = check.check_token.as_deref();
    if token.is_none() && !keeping.by_system {
        let why = if asked.json {
            words::found(check, keeping.arrive(), service).join(" ")
        } else {
            "choose another folder".to_owned()
        };
        return Err(refused(format!("{shown} can't be used: {why}")));
    }
    // How much the folders left out take off is not known before they are compared; then the user
    // has seen the figures, and a disk that runs full only makes syncing wait.
    if check.space == Some(Space::TooSmall)
        && excluded.is_empty()
        && keeping.arrive() == Arrive::Whole
    {
        let or = if check.when_opened.as_ref().is_some_and(files::is_possible) {
            ", or let files download when you open them with --when-opened"
        } else {
            ""
        };
        return Err(refused(service.say(&format!(
            "<your drive> doesn't fit on this disk; choose a folder on a bigger one, or leave \
             folders out with --exclude{or}"
        ))));
    }
    if !asked.yes {
        if asked.json {
            return Err(refused(
                "nothing was changed; add --yes to set the folder up".to_owned(),
            ));
        }
        let folder = if keeping.by_system {
            "a folder in the sidebar of Finder"
        } else {
            shown
        };
        agree(account, folder).await?;
    }
    let ids: Vec<&str> = excluded.iter().map(String::as_str).collect();
    let answer = match (keeping.files, token) {
        (Some(files), _) => {
            daemon
                .finish_setup_as(&account.id, token, &ids, files)
                .await
        }
        // The service is older than this choice, and keeps everything.
        (None, token) => {
            daemon
                .finish_setup(&account.id, token.unwrap_or_default(), &ids)
                .await
        }
    }
    .map_err(Failure::from)?;
    match answer.result {
        SetupResult::Ok => Ok(()),
        SetupResult::Changed => Err(NotSettled::Changed(Box::new(
            answer.check.unwrap_or_else(|| check.clone()),
        ))),
        SetupResult::NotOffered => Err(refused(service.say(
            "the account's drive was replaced; <run use-new-drive> says what syncing with \
             the new one means",
        ))),
        SetupResult::Failed | SetupResult::Unknown => Err(refused(format!(
            "the folder could not be set up: {}",
            answer.details.as_deref().map_or_else(
                || "the log of asya-drived.service says why".to_owned(),
                escape
            )
        ))),
    }
}

/// The answer, or `None` when the account has no folder (any more).
pub(crate) fn with_folder<T>(answer: Result<T, IpcError>) -> Result<Option<T>, IpcError> {
    match answer {
        Ok(answer) => Ok(Some(answer)),
        Err(error) if matches!(error.daemon_error(), Some(DaemonError::NoSyncRoot(_))) => Ok(None),
        Err(error) => Err(error),
    }
}

fn root_json(root: &SyncRootStatus) -> Value {
    json!({
        "free_bytes": root.free_bytes,
        "disk_bytes": root.disk_bytes,
        "low_space": root.low_space,
        "trashed_bytes": root.trashed_bytes,
        "trash_problem": root.trash_problem,
        "trash_waiting": root.trash_waiting,
        "trash_command": root.trash_command,
        "two_way": root.two_way,
    })
}

fn progress_json(progress: &SyncProgress) -> Value {
    let transfers: Vec<Value> = progress
        .transfers
        .iter()
        .map(|transfer| {
            json!({
                "name": transfer.name,
                "folder": transfer.folder,
                "direction": transfer.direction,
                "done": transfer.done,
                "size": transfer.size,
                "queued": transfer.queued,
                "fetch": transfer.fetch,
                "opened_by": transfer.opened_by,
            })
        })
        .collect();
    json!({
        "downloading": progress.downloading,
        "uploading": progress.uploading,
        "bytes_left": progress.bytes_left,
        "applying": progress.applying,
        "confirming": progress.confirming,
        "metered_files": progress.metered_files,
        "metered_bytes": progress.metered_bytes,
        "synced_files": progress.synced_files,
        "total_files": progress.total_files,
        "transfers": transfers,
        "more_transfers": progress.more_transfers,
    })
}

/// What `status` says of `account`: its text, or its JSON.
pub(crate) async fn one_status(
    daemon: &DaemonClient,
    account: &Place<'_>,
    as_json: bool,
) -> Result<(String, Value), IpcError> {
    let status = daemon.account_status(&account.id).await?;
    let path = daemon.account_details(&account.id).await?.path;
    let (root, progress, here, not_opened) = if path.is_some() {
        (
            with_folder(daemon.sync_root_status(&account.id).await)?,
            with_folder(daemon.sync_progress(&account.id).await)?,
            files::here(daemon, &account.id).await?,
            files::not_opened(daemon, &account.id).await?,
        )
    } else {
        (None, None, None, None)
    };
    if !as_json {
        let shown = words::Shown {
            name: &account.name,
            service: account.service(),
            status: &status,
            path: path.as_deref(),
            root: root.as_ref(),
            progress: progress.as_ref(),
            here: here.as_ref(),
            not_opened: not_opened.as_ref(),
        };
        let mut text = words::status_text(&shown, now());
        if status.problem == Some(TreeProblem::ApiNotEnabled)
            && let Some(line) = signin::api_page(daemon, &account.id).await
        {
            text.push_str("  ");
            text.push_str(&line);
            text.push('\n');
        }
        return Ok((text, Value::Null));
    }
    let json = json!({
        "id": account.id,
        "name": account.name,
        "email": status.email,
        "state": status.state,
        "reason": status.reason,
        "sign_in_ends": status.sign_in_ends,
        "expiry": status.expiry,
        "client_problem": status.client_problem,
        "phase": status.phase,
        "folder_problem": status.folder_problem,
        "problem": status.problem,
        "notice": status.notice,
        "waits_for_account": status.waits_for_account,
        "paused_with_account": status.paused_with_account,
        "out_of_reach": status.out_of_reach,
        "retry_at": status.retry_at,
        "last_sync": status.last_sync,
        "files_to_fix": status.files_to_fix,
        "files_to_review": status.files_to_review,
        "files_waiting": status.files_waiting,
        "conflicts": status.conflicts,
        "conflicts_reviewed": status.conflicts_reviewed,
        "folders_leaving": status.folders_leaving,
        "leaving_waits_for": status.leaving_waits_for,
        "folder": path,
        "disk": root.as_ref().map(root_json),
        "progress": progress.as_ref().map(progress_json),
        "files_unavailable": status.files_unavailable,
        "files_command": status.files_command,
        "files": here.as_ref().map(files::here_json),
        "files_not_opened": not_opened.as_ref().map(|files| {
            json!({ "count": files.count, "name": files.name, "reason": files.reason })
        }),
    });
    Ok((String::new(), json))
}

/// Shows how it goes: for all accounts, or the one that is named, each with its libraries below it; or for the library
/// that is named.
pub(crate) async fn status(daemon: &DaemonClient, asked: &Of) -> Result<(), Failure> {
    let accounts = daemon.list_accounts().await?;
    let of = libraries::list(daemon).await?;
    let first = accounts.len();
    let mut places = accounts;
    places.extend(libraries::as_accounts(&of, &places));
    let named = match &asked.account {
        Some(name) => Some(pick(&places, Some(name))?),
        None => None,
    };
    let (accounts, below) = places.split_at(first);
    let (mut text, mut entries, mut of_libraries) = (String::new(), Vec::new(), Vec::new());
    // One that was removed since the list was made is missed only when it is the one that was named.
    let is_gone = |error: &IpcError, id: &str| {
        named.is_none_or(|named| named.id != id)
            && matches!(error.daemon_error(), Some(DaemonError::UnknownAccount(_)))
    };
    for account in accounts {
        if named.is_some_and(|named| !is_library(&named) && named.id != account.id) {
            continue;
        }
        let is_shown = named.is_none_or(|named| named.id == account.id);
        if is_shown {
            match one_status(daemon, &Place::new(account, &places), asked.json).await {
                Ok((lines, json)) => {
                    text.push_str(&lines);
                    entries.push(json);
                }
                Err(error) if is_gone(&error, &account.id) => continue,
                Err(error) => return Err(error.into()),
            }
        }
        let its = of
            .iter()
            .zip(below)
            .filter(|(library, _)| library.account == account.id);
        for (library, place) in its {
            if !is_shown && named.is_none_or(|named| named.id != place.id) {
                continue;
            }
            match libraries::status(daemon, library, &Place::new(place, &places), asked.json).await
            {
                Ok((lines, json)) => {
                    for line in lines.lines() {
                        text.push_str(if is_shown { "  " } else { "" });
                        text.push_str(line);
                        text.push('\n');
                    }
                    of_libraries.push(json);
                }
                Err(error) if is_gone(&error, &place.id) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    if asked.json {
        print(&show::json(&json!({
            "accounts": entries,
            "libraries": of_libraries,
        })))?;
    } else if named.is_none() && accounts.is_empty() {
        note("No accounts yet. Add one with `asya-drive-cli add`, or in the Asya Drive window.");
    } else {
        print(&text)?;
    }
    Ok(())
}

/// All files of a group in a section.
pub(crate) async fn whole_group(
    daemon: &DaemonClient,
    account: &str,
    group: IssueGroup,
    section: IssueSection,
) -> Result<Vec<IssueItem>, IpcError> {
    let mut items: Vec<IssueItem> = Vec::new();
    loop {
        let after = items.last().map(|item| item.id.clone());
        let page = daemon
            .sync_issue_items(account, group, section, after.as_deref(), PAGE_MAX)
            .await?;
        let more = page.more && !page.items.is_empty();
        items.extend(page.items);
        if !more {
            return Ok(items);
        }
    }
}

pub(crate) fn issue_json(item: &IssueItem) -> Value {
    json!({
        "item": item.item,
        "name": item.name,
        "folder": item.folder,
        "reason": item.reason,
        "same_name": item.same_name,
        "detail": item.detail,
        "trashed": item.trashed,
        "local": item.local,
        "since": item.since,
        "retry_at": item.retry_at,
    })
}

/// A group's lines: what is the matter, and its files.
fn group_text(counted: &IssueCount, items: &[IssueItem], service: Service, now: i64) -> String {
    let mut text = format!("  {}", words::group(counted.group, service));
    if let Some(at) = counted.retry_at {
        text.push_str(" Asya Drive tries again ");
        text.push_str(&show::wait(at, now));
        text.push('.');
    }
    text.push('\n');
    for item in items {
        text.push_str("    ");
        text.push_str(&words::place(&item.folder, &item.name));
        if let Some(about) = words::about(item, counted.group, service) {
            text.push_str("  (");
            text.push_str(&about);
            text.push(')');
        }
        text.push('\n');
        for more in item.detail.iter().map(|detail| escape(detail)) {
            text.push_str("      ");
            text.push_str(&more);
            text.push('\n');
        }
        if let Some(path) = &item.trashed {
            text.push_str("      in the trash: ");
            text.push_str(&words::here(path));
            text.push('\n');
        }
    }
    text
}

/// Where a group is listed: files the user chose to leave here need nothing any more, until another
/// joins them.
fn section_of(group: &IssueCount) -> IssueSection {
    if group.group == IssueGroup::OnlyHere && !group.news {
        IssueSection::Info
    } else {
        group.section
    }
}

/// What is said of files that wait for the user while the service does not know of them: it does only once it
/// has synced the account since it started, which it has not while that is paused or signed out. For [`Service::say`].
pub(crate) const NOT_KNOWN: &str = "it isn't known before the account syncs again; <run \
                                    status> shows how it is";

/// What to say below the list of what does not sync, which is `empty` or not, and `known` or not.
fn note_below(known: bool, empty: bool, service: Service) -> Option<String> {
    let said = match (known, empty) {
        (true, true) => Some("Nothing is kept from syncing.".to_owned()),
        (true, false) => None,
        (false, true) => Some(format!("Whether a file is kept from syncing: {NOT_KNOWN}.")),
        (false, false) => Some(format!(
            "Whether more files are kept from syncing: {NOT_KNOWN}."
        )),
    };
    said.map(|said| service.say(&said))
}

/// Lists what does not sync and, when asked to, ends the notices that were listed.
pub(crate) async fn issues(daemon: &DaemonClient, asked: &Issues) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    let service = account.service();
    let SyncIssues { known, mut groups } = daemon.sync_issues(&account.id).await?;
    // By section; the groups of one stay in the service's order.
    groups.sort_by_key(section_of);
    let mut entries = Vec::new();
    let mut section = None;
    // The newest notice of each group that was listed: one that comes meanwhile is not dismissed unread.
    let mut listed: Vec<(IssueGroup, i64)> = Vec::new();
    for group in &groups {
        // One this version does not know has no name to ask for its files by.
        let has_name = group.group != IssueGroup::Unknown && group.section != IssueSection::Unknown;
        let items = if has_name {
            whole_group(daemon, &account.id, group.group, group.section).await?
        } else {
            Vec::new()
        };
        if group.group.is_notice()
            && let Some(newest) = items.iter().map(|item| item.since).max()
        {
            listed.push((group.group, newest));
        }
        if asked.json {
            entries.push(json!({
                "group": group.group,
                "section": group.section,
                "count": group.count,
                "oldest_at": group.oldest_at,
                "newest_at": group.newest_at,
                "news": group.news,
                "retry_at": group.retry_at,
                "files": items.iter().map(issue_json).collect::<Vec<_>>(),
            }));
        } else {
            if section != Some(section_of(group)) {
                section = Some(section_of(group));
                print(&format!("{}\n", words::section(section_of(group))))?;
            }
            print(&group_text(group, &items, service, now()))?;
        }
    }
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            // Without it an empty list says nothing.
            "known": known,
            "groups": entries,
        })))?;
    } else if let Some(said) = note_below(known, groups.is_empty(), service) {
        note(&said);
    }
    // Only now that all of it was printed.
    if asked.dismiss {
        for (group, until) in listed {
            daemon.dismiss_notices(&account.id, group, until).await?;
        }
    }
    Ok(())
}

/// Pauses the account, or goes on with it.
pub(crate) async fn pause(daemon: &DaemonClient, asked: &Of, paused: bool) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    if paused {
        daemon.pause(&account.id).await?;
    } else {
        daemon.resume(&account.id).await?;
    }
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "paused": paused,
        })))?;
    } else {
        let name = escape(&account.name);
        print(&if paused {
            format!("Paused \"{name}\".\n")
        } else {
            format!("Syncing \"{name}\" goes on.\n")
        })?;
    }
    Ok(())
}
