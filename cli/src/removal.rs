//! `before-removal`: the folders become ordinary ones before the programs are removed. The packages call it, and act on
//! its exit status, so what it prints and how it ends is a contract (ARCHITECTURE §9).

use std::{
    fmt::Write as _,
    io::{self, IsTerminal as _},
    time::{Duration, Instant},
};

use asya_drive_ipc::{
    Activation, DaemonClient, Error as IpcError, OwnerCheck, connect,
    types::{Removal, RemovalFolder},
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    arguments::BeforeRemoval,
    run::{Failure, note, print},
    show, sync, words,
};

/// How long the daemon is waited for once it was told to end: more than it takes at most.
const END: Duration = Duration::from_secs(60);

/// Between two looks at whether it has ended.
const LOOK: Duration = Duration::from_millis(100);

pub(crate) async fn before_removal(
    daemon: DaemonClient,
    asked: &BeforeRemoval,
) -> Result<(), Failure> {
    let found = daemon.before_removal().await?;
    let online = online_only(&found);
    if asked.json {
        print(&show::json(&as_json(&found)))?;
    } else {
        print(&told(&found))?;
    }
    if asked.check {
        return if online == 0 {
            Ok(())
        } else {
            Err(Failure::OnlineOnly(None))
        };
    }
    let agreed = if asked.yes {
        asked.online_only.unwrap_or(0)
    } else {
        confirm(online, asked.json).await?;
        online
    };
    if online > agreed {
        return Err(more(online));
    }
    let done = daemon.make_ready_for_removal(agreed).await?;
    if !done.done {
        // Files came or were freed since they were counted.
        return Err(more(online_only(&done)));
    }
    drop(daemon);
    ended().await?;
    if !asked.json {
        note(
            "Every folder is an ordinary one, and Asya Drive has ended. It can be removed now. Accounts and sign-ins \
             are kept.",
        );
    }
    Ok(())
}

fn online_only(found: &Removal) -> u64 {
    let files = found.folders.iter().map(|folder| folder.online_only_files);
    files.fold(0, u64::saturating_add)
}

/// Their size, when it is known of all of them.
fn bytes(folders: &[RemovalFolder]) -> Option<u64> {
    folders.iter().try_fold(0_u64, |all, folder| {
        let known = folder.online_only_bytes;
        let bytes = known.or((folder.online_only_files == 0).then_some(0))?;
        Some(all.saturating_add(bytes))
    })
}

fn more(online: u64) -> Failure {
    Failure::OnlineOnly(Some(format!(
        "nothing was changed: {} online only. To go on without being asked, add --yes --online-only {online}",
        are(online)
    )))
}

fn are(files: u64) -> String {
    let verb = if files == 1 { "is" } else { "are" };
    format!("{} {verb}", words::counted(files, "file"))
}

/// Asks at the terminal. Nobody there is the same as no.
async fn confirm(online: u64, as_json: bool) -> Result<(), Failure> {
    // Its output is for a program, which nobody answers.
    if as_json || !io::stdin().is_terminal() {
        if online > 0 {
            return Err(more(online));
        }
        return Err(Failure::OnlineOnly(Some(
            "nothing was changed; add --yes to go on without being asked".to_owned(),
        )));
    }
    let question = "Go on, and end Asya Drive?";
    let answered = sync::ask(question, "--yes").await;
    answered.map_err(|failure| Failure::OnlineOnly(Some(failure.to_string())))
}

/// What happens, for a person.
fn told(found: &Removal) -> String {
    if found.folders.is_empty() {
        return "No folder has files that download when they are opened. Every file stays where it is.\n".to_owned();
    }
    let mut text = "Before Asya Drive is removed, these folders become ordinary ones:\n".to_owned();
    for folder in &found.folders {
        let size = folder.online_only_bytes.filter(|bytes| *bytes > 0);
        let size = size.map_or_else(String::new, |bytes| format!(" ({})", show::size(bytes)));
        let _ = writeln!(
            text,
            "  {}  {}: {} online only{size}",
            escape(&folder.name),
            crate::words::here(&folder.path),
            are(folder.online_only_files)
        );
        if folder.unreadable_folders > 0 {
            let _ = writeln!(
                text,
                "    {} in it can't be read. An online-only file in there stays, as an empty file.",
                words::counted(folder.unreadable_folders, "folder")
            );
        }
        if let Some(kept) = &folder.gone_from {
            let _ = writeln!(
                text,
                "    Its files are not where they were kept: {}. Asya Drive deleted nothing. If you moved that folder, \
                 your files are in it.",
                escape(kept)
            );
        }
    }
    text.push_str(match online_only(found) {
        0 => "Every file is on this computer and stays in its folder.\n",
        _ => {
            "Files that are online only leave the folder and stay on the drive. Files on this computer stay.\n"
        }
    });
    text
}

fn as_json(found: &Removal) -> Value {
    let folders: Vec<Value> = found
        .folders
        .iter()
        .map(|folder| {
            json!({
                "account": folder.account,
                "name": folder.name,
                "path": folder.path,
                "online_only_files": folder.online_only_files,
                "online_only_bytes": folder.online_only_bytes,
                "unreadable_folders": folder.unreadable_folders,
                "gone_from": folder.gone_from,
            })
        })
        .collect();
    json!({
        "online_only_files": online_only(found),
        "online_only_bytes": bytes(&found.folders),
        "folders": folders,
    })
}

/// Waits until the daemon has ended: its programs are removed right after this.
async fn ended() -> Result<(), Failure> {
    let since = Instant::now();
    loop {
        match connect(&OwnerCheck::for_this_program(), Activation::Never).await {
            Err(IpcError::NotRunning) => return Ok(()),
            // One that is just ending may answer in any way.
            _ if since.elapsed() < END => tokio::time::sleep(LOOK).await,
            _ => return Err(Failure::StillRuns),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit::Status;

    fn folder(files: u64, bytes: Option<u64>) -> RemovalFolder {
        RemovalFolder {
            account: "a1".to_owned(),
            name: "Per\u{1b}sonal".to_owned(),
            path: "/home/ada/OneDrive".to_owned(),
            online_only_files: files,
            online_only_bytes: bytes,
            unreadable_folders: 0,
            gone_from: None,
        }
    }

    fn removal(folders: Vec<RemovalFolder>) -> Removal {
        Removal {
            done: false,
            folders,
        }
    }

    #[test]
    fn a_person_reads_what_leaves_each_folder() {
        let text = told(&removal(vec![folder(1, Some(2048)), folder(0, Some(0))]));
        assert!(text.contains("1 file is online only (2 KB)\n"), "{text}");
        assert!(text.contains("0 files are online only\n"), "{text}");
        assert!(text.contains("stay on the drive"), "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
        assert!(told(&removal(vec![folder(0, None)])).contains("Every file is on this computer"));
        assert!(told(&removal(Vec::new())).starts_with("No folder"));
    }

    #[test]
    fn what_cannot_be_looked_at_or_found_is_told() {
        let odd = RemovalFolder {
            unreadable_folders: 2,
            gone_from: Some("/home/ada/.OneDrive (Asya Drive)".to_owned()),
            ..folder(0, Some(0))
        };
        let text = told(&removal(vec![odd.clone()]));
        assert!(text.contains("2 folders in it can't be read"), "{text}");
        assert!(
            text.contains("kept: /home/ada/.OneDrive (Asya Drive)."),
            "{text}"
        );
        let shown = as_json(&removal(vec![odd]));
        assert_eq!(shown["folders"][0]["unreadable_folders"], 2);
        assert!(shown["folders"][0]["gone_from"].is_string());
    }

    /// Whoever removes the programs has to know that the folders are done: 1 would say that nothing has changed.
    #[test]
    fn a_service_that_does_not_end_is_no_failure_of_the_folders() {
        assert_eq!(Failure::StillRuns.status(), Status::StillRuns);
        let said = Failure::StillRuns.message().unwrap();
        assert!(said.contains("every folder is an ordinary one"), "{said}");
    }

    #[test]
    fn a_size_is_told_only_when_all_of_it_is_known() {
        let all = [folder(1, Some(5)), folder(0, None)];
        assert_eq!(bytes(&all), Some(5));
        let one_unknown = [folder(1, Some(5)), folder(2, None)];
        assert_eq!(bytes(&one_unknown), None);
        let shown = as_json(&removal(one_unknown.to_vec()));
        assert_eq!(shown["online_only_files"], 3);
        assert_eq!(shown["online_only_bytes"], Value::Null);
        assert_eq!(shown["folders"][0]["path"], "/home/ada/OneDrive");
    }
}
