//! The command about files that changed in two places: the list of them, keeping one version, and keeping
//! both (DESIGN §10).
//!
//! No version goes to the trash unless both were shown as they are: the service is told which state of the
//! two is meant, and `--yes` has to name it. "Both" is said of conflicts by their ids, and of many at once only
//! of those that can be listed, which are shown: none leaves the list unseen.

use asya_drive_ipc::{
    DaemonClient,
    types::{
        CONFLICTS_MAX, Conflict, ConflictAnswer, ConflictResult, ConflictTrouble, ConflictVersion,
        KeptVersion, LeavingWait, PAGE_MAX,
    },
};
use serde_json::{Value, json};

use crate::{
    arguments::{ConflictChoice, Conflicts},
    decide::{consent, refused},
    libraries::places,
    run::{Failure, note, now, pick, print},
    service::{Place, Service},
    show,
    sync::{account_json, drive_of, heading, tell},
    words,
};

/// The conflicts of an account that are not reviewed.
#[derive(Debug, Default)]
struct Listed {
    /// The newest first.
    conflicts: Vec<Conflict>,
    /// How many more there are whose files are not where they were.
    not_found: u64,
    /// What a decision waits for.
    waits_for: Option<LeavingWait>,
}

/// The conflicts of `account`.
async fn all_of(daemon: &DaemonClient, account: &Place<'_>) -> Result<Listed, Failure> {
    let mut page = daemon.conflicts(&account.id, None, PAGE_MAX).await?;
    let mut conflicts = page.conflicts;
    let mut not_found = page.not_found;
    while let Some(before) = page.next {
        page = daemon
            .conflicts(&account.id, Some(before), PAGE_MAX)
            .await?;
        conflicts.append(&mut page.conflicts);
        not_found = not_found.saturating_add(page.not_found);
    }
    Ok(Listed {
        conflicts,
        not_found,
        waits_for: page.waits_for,
    })
}

/// What there is to say of the conflicts that cannot be listed now, if there are any.
fn unlisted(listed: &Listed, service: Service) -> Option<String> {
    let thing = if listed.conflicts.is_empty() {
        "file"
    } else {
        "more file"
    };
    let files = words::counted(listed.not_found, thing);
    let wait = wait(listed.waits_for, service);
    match listed.not_found {
        0 => None,
        1 => Some(format!(
            "{files} changed in two places and can't be listed now: one of its versions isn't where it was.\n\
             It is listed when Asya Drive finds it again{wait}."
        )),
        _ => Some(format!(
            "{files} changed in two places and can't be listed now: versions of them aren't where they\n\
             were. They are listed when Asya Drive finds them again{wait}."
        )),
    }
}

/// What becomes of the files that do not stay when `version` does. `verb` is "goes" or "would go".
fn goes(version: KeptVersion, uploaded: bool, verb: &str) -> String {
    let (file, copy) = match version {
        KeptVersion::Local => ("The file it replaces here", "the uploaded copy"),
        KeptVersion::Remote | KeptVersion::Unknown => ("This computer's copy", "its uploaded copy"),
    };
    let there = if uploaded {
        format!(", and {copy} to <bin>")
    } else {
        String::new()
    };
    format!("{file} {verb} to the trash{there}")
}

/// Which version would stay, and what would become of the other: for the user to agree to.
fn proposal(conflict: &Conflict, version: KeptVersion) -> String {
    let stays = match version {
        KeptVersion::Local => {
            "Only the version of this computer would stay, under the name of the original and as a new version \
             of the file on <drive>"
        }
        KeptVersion::Remote | KeptVersion::Unknown => "Only the version on <drive> would stay",
    };
    format!("{stays}. {}", goes(version, conflict.uploaded, "would go"))
}

/// The word of the command line for a version; `None` for one this version does not know.
fn option(version: KeptVersion) -> Option<&'static str> {
    match version {
        KeptVersion::Remote => Some("drive"),
        KeptVersion::Local => Some("computer"),
        KeptVersion::Unknown => None,
    }
}

/// What a decision waits for, as the end of a sentence.
fn wait(waits_for: Option<LeavingWait>, service: Service) -> String {
    service.say(match waits_for {
        Some(LeavingWait::Offline) => ", once <drive> can be reached",
        Some(LeavingWait::Paused) => ", once syncing is resumed",
        Some(LeavingWait::SignedOut) => ", once you have signed in again",
        Some(LeavingWait::Quota) => ", once <your drive> has room",
        Some(LeavingWait::Trash) => ", once the trash takes it",
        Some(LeavingWait::StopAnswer) => words::AFTER_THE_ANSWER,
        Some(LeavingWait::Unknown) | None => "",
    })
}

/// Both versions of `conflict`, a line for each.
fn versions(conflict: &Conflict, service: Service, now: i64) -> String {
    let line = |from: String, version: &ConflictVersion| {
        format!(
            "    {from}: {}  ({}, changed {})\n",
            words::place(&version.folder, &version.name),
            show::size(version.size),
            words::ago(version.modified_at, now)
        )
    };
    let drive = service.say("on <drive>, by someone else or on another device");
    format!(
        "{}{}",
        line(drive, &conflict.remote),
        line("on this computer".to_owned(), &conflict.local)
    )
}

/// What there is to say of `conflict` besides its versions.
fn remark(conflict: &Conflict, waits_for: Option<LeavingWait>, service: Service) -> Option<String> {
    let keeps = match conflict.under_way {
        Some(KeptVersion::Remote) => Some("on <drive>"),
        Some(KeptVersion::Local) => Some("of this computer"),
        Some(KeptVersion::Unknown) | None => None,
    };
    if let Some(keeps) = keeps {
        let keeps = service.say(keeps);
        return Some(format!(
            "only the version {keeps} is to stay{}",
            wait(waits_for, service)
        ));
    }
    let said = match conflict.trouble? {
        ConflictTrouble::Changed => {
            "both were left as they are: one of them changed after you chose"
        }
        ConflictTrouble::TrashRefused => {
            "both were left as they are: the trash didn't take the other one"
        }
        ConflictTrouble::Unknown => "both were left as they are",
    };
    Some(said.to_owned())
}

/// How one version is kept, of those that some conflict offers, for [`Service::say`].
fn choices(conflicts: &[Conflict]) -> &'static str {
    let is_offered = |version| conflicts.iter().any(|one| one.offers.contains(&version));
    match (
        is_offered(KeptVersion::Remote),
        is_offered(KeptVersion::Local),
    ) {
        (true, true) => {
            "\n<run conflicts --conflict ID --keep drive> or `--keep computer` keeps only that\n\
             version. The other one goes to the trash, and to <bin> where it is there.\n"
        }
        // The account only downloads: just a copy that was never uploaded can go.
        (true, false) => {
            "\n<run conflicts --conflict ID --keep drive> keeps only the version on <drive>, when the\n\
             other one is only on this computer. That one goes to the trash.\n"
        }
        (false, true) => {
            "\n<run conflicts --conflict ID --keep computer> keeps only the version of this computer.\n\
             The file it replaces goes to the trash.\n"
        }
        (false, false) => {
            "\nThe account only downloads, so nothing may change on <drive>: both versions stay.\n"
        }
    }
}

/// The list, with what can be done.
fn text(listed: &Listed, service: Service, now: i64) -> String {
    let (conflicts, waits_for) = (&listed.conflicts, listed.waits_for);
    let entry = |conflict: &Conflict| {
        let place = words::place(&conflict.remote.folder, &conflict.remote.name);
        let when = words::ago(conflict.happened_at, now);
        let remark = remark(conflict, waits_for, service)
            .map_or_else(String::new, |remark| format!("    {remark}\n"));
        format!(
            "{}  {place}, {when}\n{}{remark}",
            conflict.id,
            versions(conflict, service, now)
        )
    };
    let mut text: String = conflicts.iter().map(entry).collect();
    text.push_str(&service.say(choices(conflicts)));
    // The first is the newest.
    let all = conflicts.first().map(|newest| {
        format!(
            "<run conflicts --up-to {} --keep both> keeps both versions of all of these and\n\
             takes them off this list.\n",
            newest.id
        )
    });
    text.push_str(&service.say(&all.unwrap_or_default()));
    if let Some(more) = unlisted(listed, service) {
        text.push('\n');
        text.push_str(&more);
        text.push('\n');
    }
    text
}

fn version_json(version: &ConflictVersion) -> Value {
    json!({
        "folder": version.folder,
        "name": version.name,
        "size": version.size,
        "modified_at": version.modified_at,
    })
}

fn conflict_json(conflict: &Conflict) -> Value {
    json!({
        "id": conflict.id,
        "as_shown": conflict.generation,
        "drive": version_json(&conflict.remote),
        "computer": version_json(&conflict.local),
        "uploaded": conflict.uploaded,
        "happened_at": conflict.happened_at,
        "can_keep": conflict.offers.iter().filter_map(|&one| option(one)).collect::<Vec<_>>(),
        "keeping": conflict.under_way.and_then(option),
        "trouble": conflict.trouble,
    })
}

/// Keeps both versions of the conflict `until` and of the older ones, of those that can be listed; gives what
/// was marked. The service is told each of them, and so marks none that is not shown.
async fn keep_both_up_to(
    daemon: &DaemonClient,
    account: &Place<'_>,
    until: u64,
) -> Result<(ConflictAnswer, Listed), Failure> {
    let mut listed = all_of(daemon, account).await?;
    // Of the others one version is to stay, and "both" said of all doesn't change that.
    listed
        .conflicts
        .retain(|one| one.id <= until && one.under_way.is_none());
    let mut all = ConflictAnswer {
        result: ConflictResult::Applied,
        change: None,
        count: 0,
        waits_for: None,
    };
    let ids: Vec<u64> = listed.conflicts.iter().map(|one| one.id).collect();
    for ids in ids.chunks(CONFLICTS_MAX) {
        let answer = daemon.review_conflicts(&account.id, ids, 0).await?;
        all.count = all.count.saturating_add(answer.count);
        all.result = answer.result;
        if answer.result != ConflictResult::Applied {
            break;
        }
    }
    Ok((all, listed))
}

/// Lists the conflicts, or does what the user chose.
pub(crate) async fn conflicts(daemon: &DaemonClient, asked: &Conflicts) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    let service = account.service();
    let Some(choice) = asked.choice else {
        let listed = all_of(daemon, account).await?;
        if asked.json {
            print(&show::json(&json!({
                "account": account_json(account),
                "waits_for": listed.waits_for,
                "not_found": listed.not_found,
                "conflicts": listed.conflicts.iter().map(conflict_json).collect::<Vec<_>>(),
            })))?;
        } else if listed.conflicts.is_empty() {
            let none = || {
                format!(
                    "No file changed in two places waits for you in {}.",
                    drive_of(account)
                )
            };
            note(&unlisted(&listed, service).unwrap_or_else(none));
        } else {
            print(&format!(
                "{}\n{}",
                heading(account),
                text(&listed, service, now())
            ))?;
        }
        return Ok(());
    };
    let mut marked = Listed::default();
    // Which version is kept, and whether this computer's is on the drive too.
    let (kept, answer) = match choice {
        ConflictChoice::Drive(id) => {
            let version = KeptVersion::Remote;
            let (answer, uploaded) = keep_one(daemon, account, asked, (id, version)).await?;
            (Some((version, uploaded)), answer)
        }
        ConflictChoice::Computer(id) => {
            let version = KeptVersion::Local;
            let (answer, uploaded) = keep_one(daemon, account, asked, (id, version)).await?;
            (Some((version, uploaded)), answer)
        }
        ConflictChoice::Both(id) => (None, daemon.review_conflict(&account.id, id, 0).await?),
        ConflictChoice::BothUpTo(id) => {
            let (answer, listed) = keep_both_up_to(daemon, account, id).await?;
            marked = listed;
            (None, answer)
        }
    };
    let is_done = matches!(
        answer.result,
        ConflictResult::Applied | ConflictResult::Waiting
    );
    if asked.json {
        let mut shown = json!({
            "account": account_json(account),
            "result": answer.result,
            "keep": kept.map_or(Some("both"), |(version, _)| option(version)),
            "count": answer.count,
            "waits_for": answer.waits_for,
        });
        if matches!(choice, ConflictChoice::BothUpTo(_)) {
            let named: Vec<u64> = marked.conflicts.iter().map(|one| one.id).collect();
            shown["conflicts"] = json!(named);
            shown["not_found"] = json!(marked.not_found);
        }
        print(&show::json(&shown))?;
    }
    if !is_done {
        return Err(refused(service.say(why_not(answer.result))));
    }
    if !asked.json {
        let done = match kept {
            None => both_stay(&answer, &marked, service, now()),
            Some(kept) => one_stays(kept, answer.waits_for, service),
        };
        print(&format!("{}\n{done}\n", heading(account)))?;
    }
    Ok(())
}

/// Keeps `version` of the conflict `id`, once the user agreed to what becomes of the other. And whether this
/// computer's version is on the drive too.
async fn keep_one(
    daemon: &DaemonClient,
    account: &Place<'_>,
    asked: &Conflicts,
    (id, version): (u64, KeptVersion),
) -> Result<(ConflictAnswer, bool), Failure> {
    // Agreed to unseen it could be about any content.
    if asked.yes && asked.as_shown.is_none() {
        return Err(refused(
            "nothing was changed; --yes needs --as-shown with the id that is shown without --yes, so that \
             the answer is for the versions you saw",
        ));
    }
    let service = account.service();
    let listed = all_of(daemon, account).await?;
    let conflict = listed.conflicts.iter().find(|conflict| conflict.id == id);
    let conflict = conflict.ok_or_else(|| {
        let more = unlisted(&listed, service).map_or_else(String::new, |more| format!("\n{more}"));
        let shows = service.say("<run conflicts> shows those that are.");
        Failure::NotFound(format!(
            "nothing was changed: no conflict {id} is listed; {shows}{more}"
        ))
    })?;
    let now_is = |result| {
        let answer = ConflictAnswer {
            result,
            change: None,
            count: 0,
            waits_for: None,
        };
        (answer, conflict.uploaded)
    };
    if asked
        .as_shown
        .as_ref()
        .is_some_and(|shown| *shown != conflict.generation)
    {
        return Ok(now_is(ConflictResult::Changed));
    }
    if !conflict.offers.contains(&version) {
        return Ok(now_is(ConflictResult::NotOffered));
    }
    if !asked.json {
        let said = service.say(&proposal(conflict, version));
        let versions = versions(conflict, service, now());
        let said = format!("{said}{}:\n{versions}", wait(listed.waits_for, service));
        tell(asked.yes, &heading(account))?;
        tell(asked.yes, said.trim_end_matches('\n'))?;
    }
    let options = format!("--yes --as-shown {}", conflict.generation);
    let question = format!("Keep only that one in {}?", drive_of(account));
    consent(asked.yes, asked.json, &question, &options).await?;
    let shown = (id, conflict.generation.as_str());
    let answer = daemon.keep_conflict_version(&account.id, shown, version, 0);
    Ok((answer.await?, conflict.uploaded))
}

/// What is said once both versions stay: of which files when it was about many (`marked`), and whether there are
/// more that could not be listed.
fn both_stay(answer: &ConflictAnswer, marked: &Listed, service: Service, now: i64) -> String {
    let mut said = if answer.count == 0 {
        "Nothing was left to mark: both versions stay.".to_owned()
    } else {
        let files = words::counted(answer.count, "file");
        let entry = |conflict: &Conflict| {
            let place = words::place(&conflict.remote.folder, &conflict.remote.name);
            let when = words::ago(conflict.happened_at, now);
            format!("\n{}  {place}, {when}", conflict.id)
        };
        let which: Vec<String> = marked.conflicts.iter().map(entry).collect();
        let end = if which.is_empty() { "." } else { ":" };
        format!(
            "Both versions of {files} stay, and are not listed any more{end}{}",
            which.concat()
        )
    };
    if let Some(more) = unlisted(marked, service) {
        said.push('\n');
        said.push_str(&more);
    }
    said
}

/// What is said once only `version` is to stay.
fn one_stays(
    (version, uploaded): (KeptVersion, bool),
    waits_for: Option<LeavingWait>,
    service: Service,
) -> String {
    format!(
        "{}{}. {}",
        service.say(&goes(version, uploaded, "goes")),
        wait(waits_for, service),
        service.say("<run conflicts> shows what is left.")
    )
}

/// Why nothing was changed, for [`Service::say`].
fn why_not(result: ConflictResult) -> &'static str {
    match result {
        ConflictResult::Changed => {
            "nothing was changed: one of the versions is another one by now; look at them again with \
             <run conflicts>"
        }
        ConflictResult::NotOffered => {
            "nothing was changed: the account only downloads, and this would change <your drive>. \
             <run setup --both-ways> changes that"
        }
        ConflictResult::UnderWay => {
            "nothing was changed: the version you chose before is already being kept, so this can't be \
             changed any more"
        }
        ConflictResult::FolderProblem => {
            "nothing was changed: the sync folder can't be used now; <run status> shows why"
        }
        ConflictResult::SafetyStop => {
            "nothing was changed: syncing stopped because many files would be deleted; answer that \
             first with <run review>"
        }
        ConflictResult::SettingUp => {
            "nothing was changed: the sync folder has to be set up first; see <run status>"
        }
        ConflictResult::DriveReplaced => {
            "nothing was changed: the account has another drive now; see <run status>"
        }
        ConflictResult::Applied | ConflictResult::Waiting | ConflictResult::Unknown => {
            "nothing was changed; <run status> shows how it is"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conflict(id: u64) -> Conflict {
        let version = |name: &str| ConflictVersion {
            folder: "Work".to_owned(),
            name: name.to_owned(),
            size: 2048,
            modified_at: 0,
        };
        Conflict {
            id,
            generation: "abc1".to_owned(),
            remote: version("Pl\u{1b}an.md"),
            local: version("Plan (conflict).md"),
            uploaded: true,
            happened_at: 0,
            offers: vec![KeptVersion::Remote, KeptVersion::Local],
            under_way: None,
            trouble: None,
        }
    }

    const ONE: Service = Service::ONEDRIVE;

    fn listed(conflicts: Vec<Conflict>) -> Listed {
        Listed {
            conflicts,
            ..Listed::default()
        }
    }

    #[test]
    fn the_list_has_both_versions_and_the_commands() {
        let said = text(&listed(vec![conflict(7), conflict(3)]), ONE, 60);
        assert!(
            said.starts_with("7  /Work/Pl\\u{1b}an.md, 1 minute ago\n"),
            "{said}"
        );
        for part in [
            "on OneDrive, by someone else or on another device: /Work/Pl\\u{1b}an.md  (2 KB, ",
            "on this computer: /Work/Plan (conflict).md  (2 KB, changed 1 minute ago)",
            "\n3  /Work/",
            "--keep computer",
            // All that were shown, and none that comes later.
            "--up-to 7 --keep both",
            "to the recycle bin on OneDrive where it is there",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        assert!(!said.contains("can't be listed"), "{said}");
    }

    #[test]
    fn what_cannot_be_kept_is_not_proposed() {
        let mut one = conflict(7);
        one.offers.clear();
        let said = text(&listed(vec![one.clone()]), ONE, 60);
        assert!(!said.contains("--keep computer"), "{said}");
        assert!(said.contains("only downloads") && said.contains("--keep both"));
        // A copy that is only here, in an account that only downloads.
        one.uploaded = false;
        one.offers = vec![KeptVersion::Remote];
        let only_drive = text(&listed(vec![one.clone()]), ONE, 60);
        assert!(only_drive.contains("--keep drive"), "{only_drive}");
        assert!(!only_drive.contains("--keep computer"), "{only_drive}");
        // Another one offers it.
        let both = text(&listed(vec![one, conflict(3)]), ONE, 60);
        assert!(both.contains("--keep computer"), "{both}");
    }

    #[test]
    fn what_goes_is_said_with_every_place_it_goes_from() {
        let mut one = conflict(7);
        assert_eq!(
            ONE.say(&proposal(&one, KeptVersion::Remote)),
            "Only the version on OneDrive would stay. This computer's copy would go to the trash, and its \
             uploaded copy to the recycle bin on OneDrive"
        );
        assert_eq!(
            Service::GOOGLE.say(&proposal(&one, KeptVersion::Local)),
            "Only the version of this computer would stay, under the name of the original and as a new \
             version of the file on Google Drive. The file it replaces here would go to the trash, and the \
             uploaded copy to the trash on Google Drive"
        );
        one.uploaded = false;
        for version in [KeptVersion::Remote, KeptVersion::Local] {
            let said = ONE.say(&proposal(&one, version));
            assert!(!said.contains("recycle bin"), "{said}");
        }
        assert_eq!(
            one_stays((KeptVersion::Remote, true), Some(LeavingWait::Paused), ONE),
            "This computer's copy goes to the trash, and its uploaded copy to the recycle bin on OneDrive, \
             once syncing is resumed. `asya-drive-cli conflicts` shows what is left."
        );
        let local = one_stays((KeptVersion::Local, false), None, ONE);
        assert!(local.starts_with("The file it replaces here goes to the trash. "));
    }

    #[test]
    fn what_cannot_be_listed_is_said() {
        let with = |conflicts, not_found, waits_for| Listed {
            conflicts,
            not_found,
            waits_for,
        };
        assert_eq!(unlisted(&with(Vec::new(), 0, None), ONE), None);
        let one = unlisted(&with(Vec::new(), 1, Some(LeavingWait::Paused)), ONE).unwrap();
        assert!(one.starts_with("1 file changed in two places and"), "{one}");
        assert!(one.ends_with("finds it again, once syncing is resumed."));
        let more = with(vec![conflict(7)], 2, None);
        let said = text(&more, ONE, 60);
        assert!(
            said.contains("\n2 more files changed in two places"),
            "{said}"
        );

        // What was marked is shown, and what was not is said.
        let answer = ConflictAnswer {
            result: ConflictResult::Applied,
            change: None,
            count: 1,
            waits_for: None,
        };
        let many = both_stay(&answer, &more, ONE, 60);
        assert!(
            many.contains("any more:\n7  /Work/Pl\\u{1b}an.md, 1 minute ago\n2 more files"),
            "{many}"
        );
        assert_eq!(
            both_stay(&answer, &Listed::default(), ONE, 60),
            "Both versions of 1 file stay, and are not listed any more."
        );
    }

    #[test]
    fn a_decision_says_what_it_waits_for_and_why_it_was_not_done() {
        let mut one = conflict(7);
        one.under_way = Some(KeptVersion::Remote);
        let said = remark(&one, Some(LeavingWait::Paused), ONE).unwrap();
        assert_eq!(
            said,
            "only the version on OneDrive is to stay, once syncing is resumed"
        );
        one.under_way = None;
        assert_eq!(remark(&one, None, ONE), None);
        for (trouble, part) in [
            (ConflictTrouble::Changed, "changed after you chose"),
            (ConflictTrouble::TrashRefused, "the trash didn't take"),
            (ConflictTrouble::Unknown, "left as they are"),
        ] {
            one.trouble = Some(trouble);
            assert!(
                remark(&one, None, ONE).unwrap().contains(part),
                "{trouble:?}"
            );
        }
    }

    #[test]
    fn every_reason_says_that_nothing_was_changed() {
        for result in [
            ConflictResult::Changed,
            ConflictResult::NotOffered,
            ConflictResult::UnderWay,
            ConflictResult::FolderProblem,
            ConflictResult::SafetyStop,
            ConflictResult::SettingUp,
            ConflictResult::DriveReplaced,
            ConflictResult::Unknown,
        ] {
            assert!(why_not(result).starts_with("nothing was changed"));
        }
    }
}
