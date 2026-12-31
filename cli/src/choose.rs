//! The command that chooses which folders of the drive are kept on this computer once an account is set
//! up: `choose`.
//!
//! It says first what the choice does here, and asks. With `--yes` the answer has to name the preview the
//! user saw: agreed to unseen, it could be about any folders and any files in them.

use std::collections::HashMap;

use asya_drive_ipc::{
    DaemonClient, DaemonError,
    types::{FolderFiles, SelectionPreview, SelectionResult, Space},
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    arguments::Choose,
    decide::{consent, refused},
    libraries::places,
    run::{Failure, locate, patiently, pick, print},
    service::{Place, Service},
    show,
    sync::{account_json, drive_of, is_meant, tell, tell_who},
    words,
};

/// The choice as the background service takes it: ids.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Choice {
    excluded: Vec<String>,
    include: Vec<String>,
}

/// A folder of the command line, on the drive.
struct Named {
    id: String,
    path: Vec<String>,
}

/// Whether `path` is at or below one of `folders`.
fn is_within(path: &[String], folders: &[Named]) -> bool {
    folders.iter().any(|folder| path.starts_with(&folder.path))
}

/// Finds the folders at `paths`, with the names the drive has for them.
async fn named(
    daemon: &DaemonClient,
    account: &Place<'_>,
    paths: &[Vec<String>],
) -> Result<Vec<Named>, Failure> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    let status = daemon.folder_tree_status(&account.id).await?;
    let mut found = Vec::with_capacity(paths.len());
    for path in paths {
        let id = locate(daemon, account, path, &status).await?;
        // Typed in any letter case, it is compared with others below.
        let page = patiently(async || {
            daemon
                .list_remote_folders(&account.id, Some(&id), None, 1)
                .await
        });
        let path = page.await?.path;
        found.push(Named { id, path });
    }
    Ok(found)
}

/// The paths of the folders left out now, by their ids; without those the drive does not have any more.
async fn paths_of(
    daemon: &DaemonClient,
    account: &Place<'_>,
    ids: &[String],
) -> Result<HashMap<String, Vec<String>>, Failure> {
    let mut paths = HashMap::new();
    for id in ids {
        let page = patiently(async || {
            daemon
                .list_remote_folders(&account.id, Some(id), None, 1)
                .await
        });
        match page.await {
            Ok(page) => {
                paths.insert(id.clone(), page.path);
            }
            Err(error) if matches!(error.daemon_error(), Some(DaemonError::UnknownFolder(_))) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(paths)
}

/// The choice there is, changed as the command line says.
async fn choice(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Choose,
) -> Result<Choice, Failure> {
    let include = named(daemon, account, &asked.include).await?;
    let exclude = named(daemon, account, &asked.exclude).await?;
    if let Some(both) = exclude
        .iter()
        .find(|out| include.iter().any(|folder| folder.id == out.id))
    {
        return Err(Failure::Usage(format!(
            "{} cannot be both kept and left out",
            show::path(&both.path)
        )));
    }
    let mut excluded = daemon.selection(&account.id).await?.excluded;
    if !include.is_empty() {
        let paths = paths_of(daemon, account, &excluded).await?;
        // A folder in one that is left out does not come by itself: what else is in that one?
        let above = include.iter().find_map(|folder| {
            paths.values().find(|out| {
                out.len() < folder.path.len()
                    && folder.path.starts_with(out)
                    && !is_within(out, &include)
            })
        });
        if let Some(above) = above {
            let above = show::path(above);
            return Err(refused(format!(
                "nothing was changed: {above} is left out with all that is in it. Name that one with \
                 --include instead, and leave out what you don't want of it with --exclude"
            )));
        }
        // What the user leaves out of a folder they keep is said anew by the command line.
        excluded.retain(|id| paths.get(id).is_none_or(|path| !is_within(path, &include)));
    }
    for folder in &exclude {
        if !excluded.contains(&folder.id) {
            excluded.push(folder.id.clone());
        }
    }
    // The service takes away what is left out below these, also what came in between.
    let include = include
        .into_iter()
        .filter(|folder| !exclude.iter().any(|out| out.path.starts_with(&folder.path)))
        .map(|folder| folder.id)
        .collect();
    Ok(Choice { excluded, include })
}

fn texts(ids: &[String]) -> Vec<&str> {
    ids.iter().map(String::as_str).collect()
}

/// "12 files in /Work, 1 file in /Old".
fn files_in(folders: &[FolderFiles]) -> String {
    let folders: Vec<String> = folders
        .iter()
        .map(|folder| {
            let files = words::counted(folder.count, "file");
            format!(
                "{files} in {}",
                words::place("", folder.folder.trim_matches('/'))
            )
        })
        .collect();
    folders.join(", ")
}

/// What the choice does, as lines.
fn told(preview: &SelectionPreview, service: Service) -> Vec<String> {
    let mut lines = Vec::new();
    if preview.remove_folders > 0 {
        let folders = words::counted(preview.remove_folders, "folder");
        let bytes = show::size(preview.remove_bytes);
        lines.push(service.say(&format!(
            "{folders} ({bytes}) will be moved to the trash on this computer. Nothing is deleted on \
             <drive>."
        )));
        let some =
            |files: Option<&[FolderFiles]>| files.filter(|files| !files.is_empty()).map(files_in);
        if let Some(files) = some(preview.unuploaded.as_deref()) {
            lines.push(format!(
                "Uploaded first, because they are new or were changed here: {files}."
            ));
        }
        if let Some(files) = some(preview.local_only.as_deref()) {
            let why = if preview.two_way {
                "<Drive> doesn't get them as they are"
            } else {
                "This account only downloads"
            };
            lines.push(format!(
                "{}, so they stay here and no longer sync: {files}.",
                service.say(why)
            ));
        }
        if preview.unuploaded.is_none() || preview.local_only.is_none() {
            lines.push(service.say(if preview.two_way {
                "The folders couldn't be looked through in time. New and changed files are uploaded \
                 first, and what <drive> doesn't take stays here."
            } else {
                "The folders couldn't be looked through in time. This account only downloads, so new \
                 and changed files stay here."
            }));
        }
    }
    match preview.download_bytes {
        Some(0) => {}
        Some(bytes) => {
            let bytes = show::size(bytes);
            let mut line = format!("Downloads {bytes}");
            if let Some(free) = preview.free_bytes {
                line.push_str("; ");
                line.push_str(&show::size(free));
                line.push_str(" free on this disk");
            }
            line.push('.');
            line.push_str(match preview.space {
                Some(Space::TooSmall) => {
                    " That does not fit: syncing stops when the disk is full, and what is here stays."
                }
                Some(Space::Tight) => " The disk will be almost full.",
                _ => "",
            });
            lines.push(line);
        }
        None => lines.push("How much will be downloaded isn't known yet.".to_owned()),
    }
    if lines.is_empty() {
        lines.push("Nothing is removed from this computer, and nothing is downloaded.".to_owned());
    }
    lines
}

/// Why a choice was not taken.
fn not_taken(result: SelectionResult, service: Service) -> Option<String> {
    let why = match result {
        SelectionResult::Applied => None,
        SelectionResult::FolderProblem => {
            Some("nothing was changed: the sync folder can't be used. <run status> says why")
        }
        SelectionResult::SafetyStop => Some(
            "nothing was changed: syncing stopped because many files would be deleted. \
             <run review> shows them",
        ),
        SelectionResult::SettingUp => Some(
            "nothing was changed: the setup isn't finished. <run setup> takes the folders to \
             leave out with --exclude",
        ),
        SelectionResult::DriveReplaced => Some(
            "nothing was changed: the account has another drive now. <run use-new-drive> \
             shows what that means",
        ),
        // One of a time that was not asked for, or of a newer service.
        SelectionResult::Waiting | SelectionResult::Unknown => Some(
            "the service answered something this version doesn't know; <run folders> shows \
             what is left out",
        ),
    };
    why.map(|why| service.say(why))
}

fn preview_json(preview: Option<&SelectionPreview>) -> Value {
    let files = |files: Option<&[FolderFiles]>| {
        files.map(|files| {
            let files = files.iter();
            files
                .map(|one| json!({ "folder": one.folder, "count": one.count }))
                .collect::<Vec<_>>()
        })
    };
    preview.map_or(Value::Null, |preview| {
        json!({
            // What a script has to name, and what it agrees to.
            "id": preview.id,
            "download_bytes": preview.download_bytes,
            "remove_folders": preview.remove_folders,
            "remove_bytes": preview.remove_bytes,
            "unuploaded": files(preview.unuploaded.as_deref()),
            "local_only": files(preview.local_only.as_deref()),
            "two_way": preview.two_way,
            "free_bytes": preview.free_bytes,
            "disk_bytes": preview.disk_bytes,
            "space": preview.space,
        })
    })
}

pub(crate) async fn choose(daemon: &DaemonClient, asked: &Choose) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    is_meant(account, asked.signed_in_as.as_deref())?;
    let mut preview = None;
    let result = apply(daemon, account, asked, &mut preview).await;
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "result": if result.is_ok() { "ok" } else { "not_done" },
            "preview": preview_json(preview.as_ref()),
        })))?;
    }
    result?;
    if !asked.json {
        print(
            &account
                .service()
                .say("Done. <run status> shows how syncing goes.\n"),
        )?;
    }
    Ok(())
}

/// Asks about the choice and has it made. What it does is left in `found`, also when nothing comes of it.
async fn apply(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Choose,
    found: &mut Option<SelectionPreview>,
) -> Result<(), Failure> {
    let chosen = choice(daemon, account, asked).await?;
    let (excluded, include) = (texts(&chosen.excluded), texts(&chosen.include));
    let preview = patiently(async || {
        daemon
            .preview_selection(&account.id, &excluded, &include, None)
            .await
    })
    .await?;
    let preview = &*found.insert(preview);
    match &asked.preview {
        Some(named) if *named == preview.id => {}
        Some(_) => {
            return Err(refused(
                "nothing was changed; the folders or the files in them are others by now. The same \
                 command without --yes and --preview shows what it does",
            ));
        }
        None if asked.yes => {
            return Err(refused(
                "nothing was changed; --yes needs --preview with the id the same command shows without \
                 it, so that the answer is for the folders and files you were told of",
            ));
        }
        None => {}
    }
    tell_who(asked.yes, asked.json, account)?;
    if !asked.json {
        for line in told(preview, account.service()) {
            tell(asked.yes, &line)?;
        }
    }
    let options = format!("--yes --preview {}", escape(&preview.id));
    let question = format!("Do this for {}?", drive_of(account));
    consent(asked.yes, asked.json, &question, &options).await?;
    // An answer can take its time. What somebody chose in the window meanwhile would be undone by this.
    if choice(daemon, account, asked).await? != chosen {
        return Err(refused(
            "nothing was changed; other folders were chosen meanwhile. The same command again shows what \
             it does now",
        ));
    }
    let answer = daemon
        .apply_selection(&account.id, &excluded, &include, 0)
        .await?;
    match not_taken(answer.result, account.service()) {
        None => Ok(()),
        Some(why) => Err(refused(why)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(folder: &str, count: u64) -> Vec<FolderFiles> {
        vec![FolderFiles {
            folder: folder.to_owned(),
            count,
        }]
    }

    fn text(preview: &SelectionPreview) -> String {
        told(preview, Service::of("onedrive")).join("\n")
    }

    #[test]
    fn a_choice_that_moves_nothing_says_so() {
        let preview = SelectionPreview {
            download_bytes: Some(0),
            ..SelectionPreview::default()
        };
        assert_eq!(
            text(&preview),
            "Nothing is removed from this computer, and nothing is downloaded."
        );
        assert!(text(&SelectionPreview::default()).contains("isn't known yet"));
    }

    #[test]
    fn what_becomes_of_the_files_is_told_before_the_question() {
        let mut preview = SelectionPreview {
            download_bytes: Some(0),
            remove_folders: 2,
            remove_bytes: 2048,
            unuploaded: Some(files("Work", 1)),
            local_only: Some(files("Old\n/x", 3)),
            two_way: true,
            ..SelectionPreview::default()
        };
        let shown = text(&preview);
        for part in [
            "2 folders (2 KB) will be moved to the trash",
            "Nothing is deleted on OneDrive.",
            "new or were changed here: 1 file in /Work.",
            // A name never breaks the line.
            "OneDrive doesn't get them as they are, so they stay here and no longer sync: 3 files in /Old\\n/x.",
        ] {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(!shown.contains("Downloads"), "{shown}");
        preview.local_only = None;
        let shown = text(&preview);
        assert!(shown.contains("couldn't be looked through"), "{shown}");
        assert!(shown.contains("are uploaded first"), "{shown}");
    }

    #[test]
    fn an_account_that_only_downloads_uploads_nothing_first() {
        let mut preview = SelectionPreview {
            download_bytes: Some(0),
            remove_folders: 1,
            unuploaded: Some(Vec::new()),
            local_only: Some(files("Work", 3)),
            ..SelectionPreview::default()
        };
        let shown = text(&preview);
        assert!(
            shown.contains(
                "This account only downloads, so they stay here and no longer sync: 3 files in /Work."
            ),
            "{shown}"
        );
        (preview.unuploaded, preview.local_only) = (None, None);
        let shown = text(&preview);
        assert!(shown.contains("new and changed files stay here"), "{shown}");
        assert!(!shown.contains("uploaded"), "{shown}");
    }

    #[test]
    fn a_disk_that_is_too_small_is_told() {
        let mut preview = SelectionPreview {
            download_bytes: Some(4096),
            free_bytes: Some(1024),
            space: Some(Space::TooSmall),
            ..SelectionPreview::default()
        };
        assert!(
            text(&preview).starts_with("Downloads 4 KB; 1 KB free on this disk. That does not")
        );
        preview.space = Some(Space::Tight);
        assert!(text(&preview).contains("almost full"));
        preview.space = Some(Space::Fits);
        assert!(text(&preview).ends_with("free on this disk."));
    }

    #[test]
    fn only_a_choice_that_holds_is_no_failure() {
        assert_eq!(not_taken(SelectionResult::Applied, Service::ONEDRIVE), None);
        for (result, command) in [
            (SelectionResult::FolderProblem, "status"),
            (SelectionResult::SafetyStop, "review"),
            (SelectionResult::SettingUp, "setup"),
            (SelectionResult::DriveReplaced, "use-new-drive"),
            (SelectionResult::Waiting, "folders"),
            (SelectionResult::Unknown, "folders"),
        ] {
            let why = not_taken(result, Service::ONEDRIVE).unwrap_or_default();
            assert!(
                why.contains(&format!("`asya-drive-cli {command}`")),
                "{why}"
            );
        }
    }
}
