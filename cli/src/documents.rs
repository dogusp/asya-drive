//! The commands about what only Google Drive has: documents whose link was deleted here or that are in
//! its trash, and the address a file has there (DESIGN §18.8).
//!
//! Nothing here goes to a trash unless exactly the documents that were shown are meant: they are named to
//! the service by their ids, and `--yes` needs the id of the list.

use std::{
    collections::BTreeSet,
    hash::{DefaultHasher, Hash as _, Hasher as _},
};

use asya_drive_ipc::{
    DaemonClient, DaemonError, Error as IpcError,
    types::{
        AccountState, DOCUMENTS_MAX, IssueGroup, IssueItem, IssueSection, LinkAnswer,
        PROVIDER_GOOGLE,
    },
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    arguments::{DocumentChoice, Documents, WebPage, levels},
    decide::{consent, refused},
    libraries::places,
    run::{Failure, note, pick, print},
    service::{Place, Service},
    show,
    sync::{NOT_KNOWN, account_json, drive_of, heading, issue_json, tell, whole_group},
    words,
};

/// The files of `group` that can be named to the service, and whether it is known which there are: without
/// that, no files say nothing.
async fn all_of(
    daemon: &DaemonClient,
    account: &Place<'_>,
    group: IssueGroup,
) -> Result<(Vec<IssueItem>, bool), Failure> {
    let issues = daemon.sync_issues(&account.id).await?;
    let mut items = Vec::new();
    for of in issues.groups.iter().filter(|of| of.group == group) {
        items.extend(whole_group(daemon, &account.id, group, of.section).await?);
    }
    items.retain(|item| item.item.is_some());
    Ok((items, issues.known))
}

/// The names on the way to `item`, one per level.
fn way(item: &IssueItem) -> Vec<String> {
    let mut way = levels(&item.folder);
    way.push(item.name.clone());
    way
}

/// The ids of `items`, each once, in their own order.
fn ids(items: &[IssueItem]) -> Vec<&str> {
    let ids: BTreeSet<&str> = items
        .iter()
        .filter_map(|item| item.item.as_deref())
        .collect();
    ids.into_iter().collect()
}

/// The id of a list of documents: another one as soon as one joins or leaves it.
fn list_id(items: &[IssueItem]) -> String {
    let mut hasher = DefaultHasher::new();
    ids(items).hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Those of `items` that `only` names; all of them when it names none.
fn chosen(
    items: Vec<IssueItem>,
    only: &[Vec<String>],
    service: Service,
) -> Result<Vec<IssueItem>, Failure> {
    if only.is_empty() {
        return Ok(items);
    }
    let missing = only
        .iter()
        .find(|path| !items.iter().any(|item| way(item) == **path));
    if let Some(path) = missing {
        return Err(Failure::NotFound(format!(
            "nothing was changed: no such link is waiting at /{}; {}",
            escape(&path.join("/")),
            service.say("<run documents> lists them")
        )));
    }
    let is_named = |item: &IssueItem| only.contains(&way(item));
    Ok(items.into_iter().filter(is_named).collect())
}

fn lines(items: &[IssueItem], group: IssueGroup, service: Service) -> String {
    let line = |item: &IssueItem| {
        let place = words::place(&item.folder, &item.name);
        match words::about(item, group, service) {
            Some(about) => format!("    {place}  ({about})\n"),
            None => format!("    {place}\n"),
        }
    };
    items.iter().map(line).collect()
}

/// What there is to do about documents, and how.
fn text(deleted: &[IssueItem], trashed: &[IssueItem], service: Service) -> String {
    let mut text = String::new();
    if !deleted.is_empty() {
        text.push_str(&words::group(IssueGroup::LinkDeleted, service));
        text.push('\n');
        text.push_str(&lines(deleted, IssueGroup::LinkDeleted, service));
        text.push_str(&service.say(
            "  <run documents --bring-back> makes the links again, and\n  \
             <run documents --trash> moves the documents to the trash there.\n",
        ));
    }
    if !trashed.is_empty() {
        text.push_str(&words::group(IssueGroup::LinkInTrash, service));
        text.push('\n');
        text.push_str(&lines(trashed, IssueGroup::LinkInTrash, service));
        text.push_str(&service.say("  <run documents --restore> takes the documents out of it.\n"));
    }
    text
}

fn list_json(items: &[IssueItem]) -> Value {
    json!({
        "list": list_id(items),
        "files": items.iter().map(issue_json).collect::<Vec<_>>(),
    })
}

/// Shows the documents that wait for the user, or does what they chose for them.
pub(crate) async fn documents(daemon: &DaemonClient, asked: &Documents) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    let service = account.service();
    let Some(choice) = asked.choice else {
        let (deleted, of_deleted) = all_of(daemon, account, IssueGroup::LinkDeleted).await?;
        let (trashed, of_trashed) = all_of(daemon, account, IssueGroup::LinkInTrash).await?;
        let known = of_deleted && of_trashed;
        if asked.json {
            print(&show::json(&json!({
                "account": account_json(account),
                // Without it an empty list says nothing.
                "known": known,
                "deleted_links": list_json(&deleted),
                "in_trash": list_json(&trashed),
            })))?;
        } else if deleted.is_empty() && trashed.is_empty() {
            note(&if known {
                "No document waits for you.".to_owned()
            } else {
                service.say(&format!("Whether a document waits for you: {NOT_KNOWN}."))
            });
        } else {
            print(&format!(
                "{}\n{}",
                heading(account),
                text(&deleted, &trashed, service)
            ))?;
        }
        return Ok(());
    };
    let result = act(daemon, account, asked, choice).await;
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "result": if result.is_ok() { "ok" } else { "not_done" },
            "choice": choice.name(),
            "documents": result.as_ref().ok(),
        })))?;
    }
    let count = result?;
    if !asked.json {
        print(&format!("{}\n", done(choice, count, service)))?;
    }
    Ok(())
}

fn done(choice: DocumentChoice, count: u64, service: Service) -> String {
    let (one, many) = match choice {
        DocumentChoice::BringBack => ("1 link comes back", "links come back"),
        DocumentChoice::Trash => (
            "1 document goes to the trash on Google Drive",
            "documents go to the trash on Google Drive",
        ),
        DocumentChoice::Restore => (
            "Google Drive is asked to restore 1 document",
            "documents: Google Drive is asked to restore them",
        ),
    };
    let what = if count == 1 {
        one.to_owned()
    } else {
        format!("{count} {many}")
    };
    service.say(&format!("{what}. <run documents> shows what is left."))
}

/// Why the service did not take the rest, after it took `taken` documents.
async fn not_taken(
    daemon: &DaemonClient,
    account: &Place<'_>,
    taken: u64,
    error: IpcError,
) -> Failure {
    match error.daemon_error() {
        Some(DaemonError::NotSyncing(_)) => {}
        Some(DaemonError::OnlyDownloads(_)) => {
            return refused(account.service().say(
                "nothing was changed: the account only downloads, and this would change your Google \
                 Drive. <run setup --both-ways> changes that, or restore the document in the \
                 trash there: <run web-page> prints its address",
            ));
        }
        _ => return error.into(),
    }
    let status = daemon.account_status(&account.id).await;
    let is_paused = status.is_ok_and(|status| status.state == AccountState::Paused);
    refused(not_syncing(taken, is_paused, account.service()))
}

fn not_syncing(taken: u64, is_paused: bool, service: Service) -> String {
    let done = match taken {
        0 => "nothing was changed".to_owned(),
        1 => "only 1 document was done".to_owned(),
        taken => format!("only {} were done", words::counted(taken, "document")),
    };
    let why = if is_paused {
        "syncing is paused. <run resume> goes on with it, then try again"
    } else {
        "the account doesn't sync now, or only begins to; <run status> shows how it is"
    };
    service.say(&format!("{done}: {why}"))
}

/// Does `choice` for the documents that are meant; for how many the service took it.
async fn act(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Documents,
    choice: DocumentChoice,
) -> Result<u64, Failure> {
    let group = match choice {
        DocumentChoice::BringBack | DocumentChoice::Trash => IssueGroup::LinkDeleted,
        DocumentChoice::Restore => IssueGroup::LinkInTrash,
    };
    let to_trash = choice == DocumentChoice::Trash;
    // Agreed to unseen it could be about any documents.
    if to_trash && asked.yes && asked.list.is_none() {
        return Err(refused(
            "nothing was changed; --yes needs --list with the id that is shown without --yes, so that \
             the answer is for the documents you saw",
        ));
    }
    let (waiting, known) = all_of(daemon, account, group).await?;
    if waiting.is_empty() && !known {
        return Err(refused(account.service().say(&format!(
            "nothing was changed. Whether a document waits for you: {NOT_KNOWN}"
        ))));
    }
    let items = chosen(waiting, &asked.only, account.service())?;
    if items.is_empty() {
        return Err(refused(
            "nothing was changed: no such document waits for you",
        ));
    }
    let list = list_id(&items);
    if asked.list.as_ref().is_some_and(|wanted| *wanted != list) {
        return Err(refused(account.service().say(
            "the documents are others by now, and nothing was changed; look at them again with \
             <run documents>",
        )));
    }
    if to_trash {
        if !asked.json {
            let count = u64::try_from(items.len()).unwrap_or(u64::MAX);
            let what = words::counted(count, "document");
            let question = format!(
                "{}\n{what} would go to the trash on Google Drive, which deletes for good after 30 \
                 days:\n{}",
                heading(account),
                lines(&items, group, account.service())
            );
            tell(asked.yes, question.trim_end_matches('\n'))?;
        }
        let options = format!("--yes --list {list}");
        let question = format!("Move to the trash in {}?", drive_of(account));
        consent(asked.yes, asked.json, &question, &options).await?;
    } else if choice == DocumentChoice::Restore && !asked.json {
        note(
            "Where the folder of a document went to the trash too, it is restored with everything that \
             went there with it.",
        );
    }
    let mut taken = 0;
    for some in ids(&items).chunks(DOCUMENTS_MAX) {
        let count = match choice {
            DocumentChoice::BringBack => {
                let answer = LinkAnswer::BringBack;
                daemon.answer_deleted_links(&account.id, some, answer).await
            }
            DocumentChoice::Trash => {
                let answer = LinkAnswer::Trash;
                daemon.answer_deleted_links(&account.id, some, answer).await
            }
            DocumentChoice::Restore => daemon.restore_documents(&account.id, some).await,
        };
        taken += match count {
            Ok(count) => u64::from(count),
            Err(error) => return Err(not_taken(daemon, account, taken, error).await),
        };
    }
    if taken == 0 {
        return Err(refused(account.service().say(
            "nothing was changed: the documents don't wait any more; <run documents> shows \
             what does",
        )));
    }
    Ok(taken)
}

/// Prints the address where a file that does not sync is seen in a browser, or the drive's trash.
pub(crate) async fn web_page(daemon: &DaemonClient, asked: &WebPage) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    if account.provider != PROVIDER_GOOGLE {
        return Err(refused("only a Google account has these addresses"));
    }
    let item = match &asked.path {
        None => None,
        Some(path) => Some(find(daemon, account, path).await?),
    };
    let address = daemon.web_page(&account.id, item.as_deref()).await?;
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "address": address,
        })))?;
    } else {
        print(&format!("{}\n", escape(&address)))?;
    }
    Ok(())
}

/// The id of the file at `path` that does not sync. The path is compared as `issues` shows it, as a name
/// that is the matter can hold a slash, or be empty; only where that finds nothing, by its levels.
async fn find(daemon: &DaemonClient, account: &Place<'_>, path: &str) -> Result<String, Failure> {
    let wanted = path.trim_start_matches('/');
    let mut by_levels = None;
    let issues = daemon.sync_issues(&account.id).await?;
    for of in issues.groups {
        // One this version does not know has no name to ask for its files by.
        if of.group == IssueGroup::Unknown || of.section == IssueSection::Unknown {
            continue;
        }
        let items = whole_group(daemon, &account.id, of.group, of.section).await?;
        for item in items {
            let at = format!("{}/{}", item.folder.trim_matches('/'), item.name);
            let Some(id) = item.item else {
                continue;
            };
            if at.trim_start_matches('/') == wanted {
                return Ok(id);
            }
            if by_levels.is_none() && levels(&at) == levels(wanted) {
                by_levels = Some(id);
            }
        }
    }
    if let Some(id) = by_levels {
        return Ok(id);
    }
    let shown = escape(wanted);
    let service = account.service();
    Err(Failure::NotFound(if issues.known {
        let lists = service.say("<run issues> lists them");
        format!("no file that is told of is at /{shown}; {lists}")
    } else {
        let not_known = service.say(NOT_KNOWN);
        format!("whether a file at /{shown} is told of: {not_known}")
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(id: Option<&str>, folder: &str, name: &str) -> IssueItem {
        IssueItem {
            id: name.to_owned(),
            item: id.map(str::to_owned),
            name: name.to_owned(),
            folder: folder.to_owned(),
            reason: None,
            same_name: None,
            detail: None,
            trashed: None,
            local: false,
            since: 0,
            retry_at: None,
        }
    }

    #[test]
    fn a_list_has_another_id_when_its_documents_are_others() {
        let (one, two) = (link(Some("A"), "", "a"), link(Some("B"), "", "b"));
        let both = list_id(&[one.clone(), two.clone()]);
        assert_eq!(both, list_id(&[two.clone(), one.clone()]));
        assert_ne!(both, list_id(std::slice::from_ref(&one)));
        assert_ne!(list_id(&[one]), list_id(&[two]));
    }

    #[test]
    fn a_link_is_chosen_by_its_whole_path() {
        let all = || vec![link(Some("A"), "Work", "a"), link(Some("B"), "", "a")];
        assert_eq!(chosen(all(), &[], Service::GOOGLE).unwrap().len(), 2);
        let only = chosen(all(), &[levels("/Work/a")], Service::GOOGLE).unwrap();
        assert_eq!(ids(&only), ["A"]);
        // One that is not there: nothing is done for the others either.
        let wrong = chosen(all(), &[levels("/a"), levels("/Work")], Service::GOOGLE);
        assert!(matches!(wrong, Err(Failure::NotFound(_))));
    }

    #[test]
    fn what_waits_is_said_with_the_commands() {
        let deleted = [link(Some("A"), "Work", "Pl\u{1b}an.html")];
        let said = text(&deleted, &[], Service::GOOGLE);
        assert!(said.contains("    /Work/Pl\\u{1b}an.html\n"), "{said}");
        assert!(said.contains("--bring-back") && said.contains("--trash"));
        assert!(!said.contains("--restore"), "{said}");
        let said = text(&[], &deleted, Service::GOOGLE);
        assert!(
            said.contains("--restore") && !said.contains("--bring-back"),
            "{said}"
        );
    }

    #[test]
    fn an_account_that_does_not_sync_is_not_one_without_documents() {
        let paused = not_syncing(0, true, Service::GOOGLE);
        assert!(paused.starts_with("nothing was changed: syncing is paused"));
        assert!(paused.contains("`asya-drive-cli resume`"), "{paused}");
        let other = not_syncing(0, false, Service::GOOGLE);
        assert!(other.contains("`asya-drive-cli status`"), "{other}");
        assert!(!other.contains("resume"), "{other}");
        // It stopped between two parts of a long list.
        let part = not_syncing(10_000, true, Service::GOOGLE);
        assert!(part.starts_with("only 10000 documents were done"), "{part}");
        assert!(!part.contains("nothing"), "{part}");
    }

    #[test]
    fn what_was_done_is_said_with_its_number() {
        for choice in DocumentChoice::ALL {
            assert!(done(choice, 1, Service::GOOGLE).contains('1'), "{choice:?}");
            assert!(
                done(choice, 12, Service::GOOGLE).starts_with("12 "),
                "{choice:?}"
            );
        }
    }
}
