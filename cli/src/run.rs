//! What the commands do: ask the daemon, print the answers.

use std::{
    io::{self, Write as _},
    sync::Arc,
    time::Duration,
};

use asya_drive_ipc::{
    Activation, DaemonClient, DaemonError, Error as IpcError, OwnerCheck, connect,
    types::{
        AccountSummary, FindResult, FolderContents, FolderTreeStatus, PAGE_MAX, RemoteFolderPage,
        RemoteSubfolder,
    },
};
use asya_drive_log::{chain, escape};
use serde_json::{Value, json};

use crate::{
    arguments::{Command, Folders},
    choose, conflicts, decide, documents,
    exit::Status,
    file_manager, files, libraries, life, removal,
    service::{Place, Service, is_library},
    show, signin, sync, version,
};

/// How often a folder that cannot be read during a write is asked for again, and the wait between.
const BUSY_TRIES: u32 = 10;
const BUSY_WAIT: Duration = Duration::from_secs(1);

/// What is said of a service that does not know a call.
pub(crate) const OTHER_VERSION: &str = "the background service doesn't know this: it may be another version \
                                        than this program. Log out and back in, then try again";

/// Why a command failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Failure {
    /// The daemon could not be reached, or did not do as asked.
    #[error(transparent)]
    Daemon(#[from] IpcError),
    /// There is no such account or folder, in a sentence.
    #[error("{0}")]
    NotFound(String),
    /// The command line does not fit what there is, in a sentence.
    #[error("{0}")]
    Usage(String),
    /// Several accounts, and none was named.
    #[error("there are several accounts; name one of them: {0}")]
    WhichAccount(String),
    /// Nothing of the drive was read yet, and why.
    #[error("nothing of this drive was read yet. {0}")]
    NotReady(String),
    /// What was asked was not done, and why, in a sentence.
    #[error("{0}")]
    NotSetUp(String),
    /// Whether what was asked was done is not known, and why, in a sentence.
    #[error("{0}")]
    Unclear(String),
    /// As the one in it, which the user was told of in another way.
    #[error("{0}")]
    Told(Box<Failure>),
    /// As the one in it, of which nobody but standard error could be told.
    #[error("{0}")]
    NotTold(Box<Failure>),
    /// Files are online only, and that they leave their folders was not confirmed. Without a sentence that was asked for
    /// alone, and the answer is printed.
    #[error("{}", .0.as_deref().unwrap_or_default())]
    OnlineOnly(Option<String>),
    /// The folders are ordinary ones, but the service did not end after that.
    #[error(
        "every folder is an ordinary one, but Asya Drive still runs. End it before you remove its programs"
    )]
    StillRuns,
    /// Standard output did not take the text.
    #[error("cannot write the output")]
    Output(#[from] io::Error),
}

/// Whether a call that ended with `error` may have been carried out all the same: the service got it, and no answer
/// of its own came back.
pub(crate) fn is_lost(error: &IpcError) -> bool {
    matches!(error, IpcError::Call(_)) && error.daemon_error().is_none()
}

impl Failure {
    /// Whether what was asked may have been done all the same.
    pub(crate) fn is_unclear(&self) -> bool {
        match self {
            Self::Unclear(_) => true,
            Self::Daemon(error) => is_lost(error),
            _ => false,
        }
    }

    /// The program's exit status.
    pub(crate) fn status(&self) -> Status {
        match self {
            Self::Daemon(error) => match error {
                IpcError::Call(_) | IpcError::NotAllowed(_) | IpcError::Refused(_) => {
                    match error.daemon_error() {
                        Some(DaemonError::UnknownAccount(_) | DaemonError::UnknownFolder(_)) => {
                            Status::NotFound
                        }
                        Some(DaemonError::TreeNotReady(_)) => Status::NotReady,
                        _ => Status::Failure,
                    }
                }
                // It is there, and does not know the call.
                IpcError::NotSupported(_) | IpcError::Paths(_) => Status::Failure,
                _ => Status::NoDaemon,
            },
            Self::Told(failure) => failure.status(),
            Self::NotTold(_) => Status::NotTold,
            Self::OnlineOnly(_) => Status::OnlineOnly,
            Self::StillRuns => Status::StillRuns,
            Self::NotFound(_) => Status::NotFound,
            Self::WhichAccount(_) | Self::Usage(_) => Status::Usage,
            Self::NotReady(_) => Status::NotReady,
            // Whoever read the output has seen enough (`asya-drive-cli folders | head`).
            Self::Output(error) if error.kind() == io::ErrorKind::BrokenPipe => Status::Success,
            Self::NotSetUp(_) | Self::Unclear(_) | Self::Output(_) => Status::Failure,
        }
    }

    /// What to print; `None` when there is nothing to say.
    pub(crate) fn message(&self) -> Option<String> {
        if matches!(self.status(), Status::Success) {
            return None;
        }
        let text = match self {
            Self::Told(_) | Self::OnlineOnly(None) => return None,
            Self::NotTold(failure) => return failure.message(),
            Self::Daemon(IpcError::NotSupported(_)) => OTHER_VERSION.to_owned(),
            // An error's text can hold an answer from the bus.
            Self::Daemon(error) => match error.daemon_error() {
                Some(
                    DaemonError::UnknownAccount(text)
                    | DaemonError::UnknownFolder(text)
                    | DaemonError::TreeNotReady(text)
                    | DaemonError::Busy(text)
                    | DaemonError::Failed(text)
                    | DaemonError::NotAllowed(text)
                    | DaemonError::NoSyncRoot(text)
                    | DaemonError::HasSyncRoot(text)
                    | DaemonError::UnknownCheck(text)
                    | DaemonError::UnknownStop(text)
                    | DaemonError::UnknownChange(text)
                    | DaemonError::NotReplaced(text)
                    | DaemonError::NotSyncing(text)
                    | DaemonError::OnlyDownloads(text)
                    | DaemonError::InvalidArgument(text),
                ) => escape(&text),
                _ => escape(&chain(error)),
            },
            // Their parts were escaped where they were put in.
            Self::NotFound(_)
            | Self::WhichAccount(_)
            | Self::Usage(_)
            | Self::NotReady(_)
            | Self::NotSetUp(_)
            | Self::OnlineOnly(Some(_))
            | Self::StillRuns
            | Self::Unclear(_) => self.to_string(),
            Self::Output(_) => escape(&chain(self)),
        };
        Some(text)
    }
}

/// Runs `command`, which is one that asks the daemon.
pub(crate) async fn run(command: &Command) -> Result<(), Failure> {
    // The one command that never starts it.
    if let Command::Quit { json } = command {
        return life::quit(*json).await;
    }
    if let Command::FromFileManager(action) = command {
        return file_manager::run(*action).await;
    }
    // The daemon is started when it is not running, and checked before anything is asked of it.
    let daemon = connect(&OwnerCheck::for_this_program(), Activation::Allow).await?;
    if let Command::BeforeRemoval(asked) = command {
        return removal::before_removal(daemon, asked).await;
    }
    match command {
        Command::Add(asked) => signin::add(&daemon, asked).await,
        Command::SignIn(asked) => signin::sign_in(&daemon, asked).await,
        Command::Accounts { json } => accounts(&daemon, *json).await,
        Command::Sites(asked) => libraries::sites(&daemon, asked).await,
        Command::Libraries(asked) => libraries::libraries(&daemon, asked).await,
        Command::AddLibrary(asked) => libraries::add(&daemon, asked).await,
        Command::StopLibrary(asked) => libraries::stop(&daemon, asked).await,
        Command::Folders(folders) => show_folders(&daemon, folders).await,
        Command::Setup(setup) => sync::setup(&daemon, setup).await,
        Command::Choose(asked) => choose::choose(&daemon, asked).await,
        Command::Files(asked) => files::files(&daemon, asked).await,
        Command::AlwaysKeep { files, kept } => files::always_keep(&daemon, files, *kept).await,
        Command::Download(files) => files::download(&daemon, files).await,
        Command::FreeUp { files, yes } => files::free_up(&daemon, files, *yes).await,
        Command::Status(of) => sync::status(&daemon, of).await,
        Command::Issues(of) => sync::issues(&daemon, of).await,
        Command::Conflicts(asked) => conflicts::conflicts(&daemon, asked).await,
        Command::Documents(asked) => documents::documents(&daemon, asked).await,
        Command::WebPage(asked) => documents::web_page(&daemon, asked).await,
        Command::Pause(of) => sync::pause(&daemon, of, true).await,
        Command::Resume(of) => sync::pause(&daemon, of, false).await,
        Command::Review(review) => decide::review(&daemon, review).await,
        Command::Locate(locate) => decide::locate(&daemon, locate).await,
        Command::UseNewDrive(new) => decide::use_new_drive(&daemon, new).await,
        Command::SyncAnyway(of) => life::sync_anyway(&daemon, of).await,
        Command::Settings(settings) => life::settings(&daemon, settings).await,
        Command::NewVersion { json } => version::new_version(&daemon, *json).await,
        Command::Help
        | Command::Version
        | Command::Quit { .. }
        | Command::BeforeRemoval(_)
        | Command::FromFileManager(_) => Ok(()),
    }
}

pub(crate) fn print(text: &str) -> io::Result<()> {
    let mut output = io::stdout().lock();
    output.write_all(text.as_bytes())?;
    output.flush()
}

pub(crate) fn note(text: &str) {
    // Nothing useful is left to do if standard error is closed.
    let _ = writeln!(io::stderr().lock(), "{text}");
}

async fn accounts(daemon: &DaemonClient, as_json: bool) -> Result<(), Failure> {
    let accounts = daemon.list_accounts().await?;
    let mut entries = Vec::new();
    let mut text = String::new();
    for account in &accounts {
        let reason = match daemon.account_status(&account.id).await {
            Ok(status) => status.reason,
            // Removed since the list was made.
            Err(error) if matches!(error.daemon_error(), Some(DaemonError::UnknownAccount(_))) => {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        if as_json {
            entries.push(json!({
                "id": account.id,
                "name": account.name,
                "provider": account.provider,
                "kind": account.kind,
                "email": account.email,
                "state": account.state,
                "reason": reason,
            }));
        } else {
            text.push_str(&show::account_lines(account, reason));
        }
    }
    if as_json {
        print(&show::json(&json!({ "accounts": entries })))?;
    } else if accounts.is_empty() {
        note("No accounts yet. Add one with `asya-drive-cli add`, or in the Asya Drive window.");
    } else {
        print(&text)?;
    }
    Ok(())
}

/// The account or library `wanted` names: by its id, else by its name or an account's e-mail address, whatever the
/// case. Without a name it is the only account: a library is never meant unless it is named.
pub(crate) fn pick<'a>(
    accounts: &'a [AccountSummary],
    wanted: Option<&str>,
) -> Result<Place<'a>, Failure> {
    let place = |account: &'a AccountSummary| Place::new(account, accounts);
    let names = |accounts: &[&AccountSummary]| {
        accounts
            .iter()
            .map(|account| {
                format!(
                    "\"{}\" ({}, id {})",
                    escape(&account.name),
                    escape(&account.email),
                    escape(&account.id)
                )
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let Some(wanted) = wanted else {
        let accounts: Vec<&AccountSummary> =
            accounts.iter().filter(|one| !is_library(one)).collect();
        return match accounts.as_slice() {
            [] => Err(Failure::NotFound(
                "there are no accounts yet; add one with `asya-drive-cli add`, or in the Asya \
                 Drive window"
                    .to_owned(),
            )),
            [only] => Ok(place(only)),
            several => Err(Failure::WhichAccount(names(several))),
        };
    };
    if let Some(account) = accounts.iter().find(|account| account.id == wanted) {
        return Ok(place(account));
    }
    let same = |text: &str| text.to_lowercase() == wanted.to_lowercase();
    // Two libraries of one name have their accounts' before it. Who gives the name alone can mean each of them, also when
    // something else is called just that.
    let end = format!("/{}", wanted.to_lowercase());
    let is_one_of =
        |one: &AccountSummary| is_library(one) && one.name.to_lowercase().ends_with(&end);
    let found: Vec<&AccountSummary> = accounts
        .iter()
        // A library has the address of its account, which is meant by it.
        .filter(|one| same(&one.name) || (same(&one.email) && !is_library(one)) || is_one_of(one))
        .collect();
    match found.as_slice() {
        [] if accounts.iter().any(is_library) => Err(Failure::NotFound(format!(
            "no account or library is called \"{}\"; `asya-drive-cli accounts` and `asya-drive-cli libraries` \
             list them",
            escape(wanted)
        ))),
        [] => Err(Failure::NotFound(format!(
            "no account is called \"{}\"; `asya-drive-cli accounts` lists them",
            escape(wanted)
        ))),
        [one] if !is_one_of(one) || same(&one.name) => Ok(place(one)),
        several => Err(Failure::Usage(format!(
            "\"{}\" can be each of these; name one by its id: {}",
            escape(wanted),
            names(several)
        ))),
    }
}

/// Runs a read of the tree until it is not in the way of a write any more.
pub(crate) async fn patiently<T>(
    read: impl AsyncFn() -> Result<T, IpcError>,
) -> Result<T, IpcError> {
    let mut tries = 1;
    loop {
        match read().await {
            Err(error)
                if tries < BUSY_TRIES
                    && matches!(error.daemon_error(), Some(DaemonError::Busy(_))) =>
            {
                tries += 1;
                tokio::time::sleep(BUSY_WAIT).await;
            }
            result => return result,
        }
    }
}

/// `folder` with all of its subfolders.
pub(crate) async fn whole_folder(
    daemon: &DaemonClient,
    account: &str,
    folder: &str,
) -> Result<RemoteFolderPage, IpcError> {
    let page = async |after: Option<(&str, &str)>| {
        patiently(async || {
            daemon
                .list_remote_folders(account, Some(folder), after, PAGE_MAX)
                .await
        })
        .await
    };
    let mut whole = page(None).await?;
    if whole.contents.is_none() {
        // The daemon doesn't keep the names waiting for the sizes; the summary comes when they are known.
        let summary = patiently(async || daemon.folder_tree_summary(account).await).await?;
        if summary.files.is_some() {
            whole = page(None).await?;
        }
    }
    while whole.more {
        let Some(last) = whole.subfolders.last() else {
            break;
        };
        let next = page(Some((&last.name, &last.id))).await?;
        whole.more = next.more && !next.subfolders.is_empty();
        whole.subfolders.extend(next.subfolders);
    }
    Ok(whole)
}

/// Nothing was read yet: with what the daemon knows of why.
fn not_ready(status: &FolderTreeStatus, service: Service) -> Failure {
    Failure::NotReady(match status.problem {
        Some(problem) => show::problem(problem, service),
        None => "It is being read now; try again in a moment.".to_owned(),
    })
}

fn contents_json(contents: Option<FolderContents>) -> Value {
    contents.map_or(Value::Null, |contents| {
        json!({
            "folders": contents.folders,
            "files": contents.files,
            "bytes": contents.bytes,
        })
    })
}

fn status_json(status: &FolderTreeStatus) -> Value {
    json!({
        "complete": status.complete,
        "up_to_date": status.up_to_date,
        "reading": status.reading,
        "checked_at": status.checked_at,
        "problem": status.problem,
        "retry_at": status.retry_at,
        "notice": status.notice,
        "notice_at": status.notice_at,
        "revision": status.revision,
    })
}

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|since| i64::try_from(since.as_secs()).ok())
        .unwrap_or(0)
}

/// The id of the folder at `path` on the account's drive.
pub(crate) async fn locate(
    daemon: &DaemonClient,
    account: &Place<'_>,
    path: &[String],
    status: &FolderTreeStatus,
) -> Result<String, Failure> {
    let service = account.service();
    let names: Vec<&str> = path.iter().map(String::as_str).collect();
    let found = patiently(async || daemon.find_remote_folder(&account.id, &names).await)
        .await
        .map_err(|error| match error.daemon_error() {
            Some(DaemonError::TreeNotReady(_)) => not_ready(status, service),
            _ => Failure::Daemon(error),
        })?;
    let shown = show::path(path);
    Err(Failure::NotFound(match (found.result, found.id) {
        (FindResult::Found, Some(id)) => return Ok(id),
        (FindResult::NotAFolder, _) => format!("{shown} is not a folder"),
        (FindResult::Ambiguous, _) => {
            let there = service.say("write the name exactly as it is on <drive>");
            format!("several folders match {shown}; {there}")
        }
        _ if status.complete => format!("there is no folder {shown}"),
        _ => format!("there is no folder {shown} in what was read so far"),
    }))
}

/// A folder still to show.
struct Waiting {
    folder: RemoteSubfolder,
    /// The path of the folder it is in.
    parent: Arc<Vec<String>>,
    /// Its level below the folder asked for.
    level: u32,
}

/// Puts the subfolders of `folder` on `left`, the first one last.
fn queue(left: &mut Vec<Waiting>, folder: RemoteFolderPage, level: u32) {
    let parent = Arc::new(folder.path);
    left.extend(folder.subfolders.into_iter().rev().map(|folder| Waiting {
        folder,
        parent: Arc::clone(&parent),
        level,
    }));
}

async fn show_folders(daemon: &DaemonClient, asked: &Folders) -> Result<(), Failure> {
    let accounts = libraries::places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    let status = daemon.folder_tree_status(&account.id).await?;
    let id = locate(daemon, account, &asked.path, &status).await?;
    let top = whole_folder(daemon, &account.id, &id).await?;
    let top_json = json!({
        "id": top.id,
        "path": top.path,
        "excluded": top.excluded,
        "files": top.files,
        "file_bytes": top.file_bytes,
        "contents": contents_json(top.contents),
    });
    if !asked.json {
        for text in show::notes(&status, account.service(), now()) {
            note(&text);
        }
        print(show::HEADING)?;
        let name = show::path(&top.path);
        print(&show::folder_line(top.contents, 0, &name, top.excluded))?;
    }
    let mut entries = Vec::new();
    // The folders still to show, the next one last: no recursion, so a drive made to be deep
    // cannot exhaust the stack.
    let mut left = Vec::new();
    queue(&mut left, top, 1);
    while let Some(Waiting {
        folder,
        parent,
        level,
    }) = left.pop()
    {
        if asked.json {
            let mut path = parent.to_vec();
            path.push(folder.name.clone());
            entries.push(json!({
                "id": folder.id,
                "path": path,
                "has_subfolders": folder.has_subfolders,
                "excluded": folder.excluded,
                "partly": folder.partly,
                "leaving": folder.leaving,
                "contents": contents_json(folder.contents),
            }));
        } else {
            let indent = usize::try_from(level).unwrap_or(usize::MAX);
            let name = escape(&folder.name);
            print(&show::folder_line(
                folder.contents,
                indent,
                &name,
                folder.excluded,
            ))?;
        }
        if level < asked.depth && folder.has_subfolders {
            match whole_folder(daemon, &account.id, &folder.id).await {
                Ok(inside) => queue(&mut left, inside, level + 1),
                // Deleted or moved since its line was read.
                Err(error)
                    if matches!(error.daemon_error(), Some(DaemonError::UnknownFolder(_))) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    if asked.json {
        print(&show::json(&json!({
            "account": { "id": account.id, "name": account.name },
            "status": status_json(&status),
            "folder": top_json,
            "folders": entries,
        })))?;
    }
    Ok(())
}
