//! What the notifications say (DESIGN §11.1), and what of an account is worth one.
//!
//! A notification is for what the user has to do something about, or would want to know at once: never for
//! a finished sync, for going offline, for a disk that is not connected or for a file that waits.

use std::{collections::BTreeMap, time::Duration};

use asya_drive_desktop::{Sentence, notifications::Notification};
use asya_drive_ipc::types::{
    AccountState, AccountStatus, ActivityEntry, Expiry, FolderProblem, IssueGroup, Page,
    StatusReason, StopReason, StopSide, TreeProblem, codes,
};

use super::settings::Told;
use crate::provider::Service;

/// A day, in seconds.
const DAY: i64 = 24 * 60 * 60;

/// Whether a day has passed since `at`, when it was last said. A clock that was ahead then must not silence
/// it for good.
fn is_due(at: i64, now: i64) -> bool {
    now >= at.saturating_add(DAY) || now < at
}

/// How long an account that has not synced for a day is watched before it is said: a computer that slept
/// over the weekend first gets the time to catch up.
const STUCK_AFTER: Duration = Duration::from_secs(30 * 60);

/// What the notifications look at, of an account with a folder.
#[derive(Debug, Clone)]
pub(super) struct Subject {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) provider: Service,
    /// It signs in with a client id of the user's own.
    pub(super) own_client: bool,
    /// The folder, as people read it.
    pub(super) path: String,
    pub(super) status: AccountStatus,
    pub(super) stop: Option<Stopped>,
    /// The trash takes nothing.
    pub(super) no_trash: bool,
    /// Files that wait for space on the drive.
    pub(super) no_space: u64,
    /// Files that changed in two places since the user last looked: how many, and the newest.
    pub(super) conflicts: Option<(u64, ActivityEntry)>,
    /// Of each group that has a notification of its own: how many files, and since when the newest.
    pub(super) apart: Vec<(IssueGroup, u64, i64)>,
}

/// A safety stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stopped {
    /// Its number, which it keeps over restarts.
    pub(super) id: u64,
    /// How often an answer was lost: then it is told again.
    pub(super) lost_answers: u32,
    pub(super) side: StopSide,
    pub(super) reason: StopReason,
    pub(super) count: u64,
}

/// Where the window goes when the notification is pressed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Target {
    pub(super) account: String,
    pub(super) page: Page,
    /// Its button signs in.
    pub(super) signs_in: bool,
}

/// What a notification is about, for what has to be remembered of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum About {
    State,
    /// The safety stop with this number.
    Stop(u64),
    Store,
    Stuck,
    Trash,
    Space,
    /// This many files.
    Files(u64),
    /// Up to this entry of the activity.
    Conflicts(u64),
    /// Files of this group, up to those since then.
    Group(IssueGroup, i64),
}

/// A notification that would be right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Wanted {
    /// One per kind and account.
    pub(super) key: String,
    pub(super) about: About,
    pub(super) notification: Notification,
    pub(super) target: Target,
    /// Names what it tells: another one is news, other words for the same are not.
    pub(super) news: String,
    /// Whether it may be shown now, however long it has stood.
    pub(super) may_tell: bool,
    /// How long it has to stand unchanged first.
    pub(super) after: Duration,
}

/// "1 file", "3 files".
pub(super) fn files(count: u64) -> String {
    match count {
        1 => "1 file".to_owned(),
        count => format!("{count} files"),
    }
}

/// `path` with the home folder as `~`. On Windows, where nobody writes that, it stays whole.
pub(super) fn short(path: &str, home: &str) -> String {
    if cfg!(windows) {
        return path.to_owned();
    }
    match path.strip_prefix(home.trim_end_matches('/')) {
        Some("") => "~".to_owned(),
        Some(rest) if rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_owned(),
    }
}

const REVIEW: &str = "Review";
const OPEN: &str = "Open Asya Drive";

struct Text {
    title: Sentence,
    body: Sentence,
    button: &'static str,
    page: Page,
    signs_in: bool,
}

/// "Syncing stopped for {account}. `rest`"
fn stopped_for(name: &str, rest: &str) -> Sentence {
    Sentence::new()
        .words("Syncing stopped for ")
        .name(name)
        .words(". ")
        .words(rest)
}

fn on_the_account(title: &str, body: Sentence, button: &'static str) -> Text {
    Text {
        title: Sentence::from(title),
        body,
        button,
        page: Page::Account,
        signs_in: false,
    }
}

/// The kind, the title and the body of the notification on `count` files of `group`, one of those in which
/// nothing waits to sync; `None` for another.
fn of_the_group(
    group: IssueGroup,
    count: u64,
    provider: Service,
) -> Option<(&'static str, String, &'static str)> {
    let one = count == 1;
    let either = |of_one: &'static str, of_more: &'static str| if one { of_one } else { of_more };
    Some(match group {
        IssueGroup::LinkDeleted => (
            "links",
            if one {
                "1 link to a Google document was deleted here".to_owned()
            } else {
                format!("{count} links to Google documents were deleted here")
            },
            either(
                "The document is still on Google Drive. Say whether it goes to the trash there.",
                "The documents are still on Google Drive. Say whether they go to the trash there.",
            ),
        ),
        IssueGroup::LinkInTrash => (
            "in-trash",
            if one {
                "1 link opens a document that is in the trash on Google Drive".to_owned()
            } else {
                format!("{count} links open documents that are in the trash on Google Drive")
            },
            either(
                "Google deletes it there for good after 30 days. Restore it to keep it.",
                "Google deletes them there for good after 30 days. Restore those you want to keep.",
            ),
        ),
        IssueGroup::LeftDrive => (
            "left",
            format!(
                "{} {} no longer in your {}",
                files(count),
                either("is", "are"),
                provider.name()
            ),
            either(
                "Your copy stays here and no longer syncs.",
                "Your copies stay here and no longer sync.",
            ),
        ),
        IssueGroup::Overtaken => (
            "overtaken",
            format!("{} changed in two places at the same moment", files(count)),
            "Both versions exist. One is in the version history on Google Drive.",
        ),
        IssueGroup::TookAlong => (
            "along",
            if one {
                "1 file went to the trash with its folder".to_owned()
            } else {
                format!("{count} files went to the trash with their folder")
            },
            either(
                "It can be restored on Google Drive for 30 days.",
                "They can be restored on Google Drive for 30 days.",
            ),
        ),
        IssueGroup::ChangedInTrash => (
            "changed-in-trash",
            if one {
                "1 file was changed as it went to the trash".to_owned()
            } else {
                format!("{count} files were changed as they went to the trash")
            },
            either(
                "Your last change to it may be only in the trash. Restore it from there if you need it.",
                "Your last change to them may be only in the trash. Restore them from there if you \
                 need them.",
            ),
        ),
        _ => return None,
    })
}

fn of_the_stop(subject: &Subject, stop: &Stopped) -> Text {
    let drive = subject.provider.name();
    let body = match (stop.reason, stop.side) {
        (StopReason::LooksEmpty, _) => {
            format!("{drive} suddenly looks empty. Nothing was deleted on this computer.")
        }
        (_, StopSide::Local) => format!(
            "{} would be deleted from {drive}. Nothing was deleted.",
            files(stop.count)
        ),
        _ => format!(
            "{} would be deleted from this computer. Nothing was deleted.",
            files(stop.count)
        ),
    };
    Text {
        page: Page::SafetyStop,
        ..on_the_account(
            "Syncing stopped to keep your files safe",
            Sentence::from(body.as_str()),
            REVIEW,
        )
    }
}

/// What is wrong with the user's own client at Google, in the window's words (DESIGN §18.5, §18.6).
fn of_the_client(problem: Option<&str>) -> &'static str {
    match problem {
        Some(codes::CLIENT_MISSING) => "Asya Drive doesn't have your client any more",
        Some(codes::CLIENT_DELETED) => "This client was deleted",
        Some(codes::CLIENT_NOT_FOUND) => "Google doesn't know this client",
        Some(codes::CLIENT_SECRET_WRONG) => "The client secret is wrong",
        Some(codes::CLIENT_TYPE_WRONG) => "This client isn't for a desktop app",
        Some(codes::CLIENT_OF_ORGANISATION) => "This client is for an organisation's members",
        Some(codes::CLIENT_OF_ANOTHER_ACCOUNT) => "This client belongs to another account",
        _ => "Google refuses your client",
    }
}

fn signed_out(subject: &Subject) -> Text {
    let name = &subject.name;
    let company = subject.provider.company();
    let sign_in = |body| Text {
        signs_in: true,
        ..on_the_account("Sign in to keep syncing", body, "Sign in")
    };
    let safe = || stopped_for(name, "Your files are safe.");
    let titled = |title: &str| on_the_account(title, safe(), OPEN);
    match subject.status.reason {
        Some(StatusReason::Ended) => sign_in(
            Sentence::new()
                .words(&format!("{company} ended the sign-in for "))
                .name(name)
                .words(". Your files are safe."),
        ),
        Some(StatusReason::Expired) => sign_in(
            Sentence::new()
                .words("The sign-in for ")
                .name(name)
                // It may have been taken back: nobody knows which it was.
                .words(
                    if subject.status.expiry == Some(Expiry::TestingOrTakenBack) {
                        " has ended. Your files are safe."
                    } else {
                        " was good for a limited time. Your files are safe."
                    },
                ),
        ),
        Some(StatusReason::AccountMismatch) => sign_in(
            Sentence::new()
                .words("The saved sign-in for ")
                .name(name)
                .words(" belongs to a different account. Your files are safe."),
        ),
        Some(StatusReason::Missing) => titled("Asya Drive can't find your sign-in"),
        Some(StatusReason::AdminConsentRequired) => {
            titled("Your organisation has to approve Asya Drive")
        }
        Some(StatusReason::BlockedByPolicy) => titled("Your organisation blocked the sign-in"),
        Some(StatusReason::PermissionsNotGranted) => titled("Asya Drive lost permissions it needs"),
        Some(StatusReason::ClientRefused) if subject.provider == Service::Google => {
            titled(of_the_client(subject.status.client_problem.as_deref()))
        }
        Some(StatusReason::ClientRefused) if subject.own_client => {
            titled(&format!("{company} refused your client ID"))
        }
        Some(StatusReason::ClientRefused) => {
            titled(&format!("{company} refused Asya Drive's sign-in"))
        }
        _ => titled("You're signed out"),
    }
}

/// What is wrong with the folder; `None` when nobody is needed.
fn of_the_folder(subject: &Subject) -> Option<Text> {
    let drive = subject.provider.name();
    let title = match subject.status.folder_problem {
        // It goes on by itself.
        Some(FolderProblem::DiskNotConnected) => return None,
        Some(FolderProblem::Missing) => {
            let body = Sentence::new()
                .name(&subject.path)
                .words(&format!(" isn't there. Nothing was deleted on {drive}."));
            let title = format!("Your {drive} folder is missing");
            return Some(on_the_account(&title, body, OPEN));
        }
        Some(FolderProblem::Replaced) => "Another folder is in its place".to_owned(),
        Some(FolderProblem::OtherTime) => {
            "Your folder and Asya Drive's record don't match".to_owned()
        }
        Some(FolderProblem::Emptied) => format!("Your {drive} folder is empty"),
        Some(FolderProblem::Unmarked) => format!("Is this still your {drive} folder?"),
        Some(FolderProblem::OthersCanWrite) => {
            format!("Other people can change your {drive} folder")
        }
        Some(FolderProblem::Unreadable) => format!("Asya Drive can't open your {drive} folder"),
        Some(FolderProblem::ReadOnly) => format!("Your {drive} folder can't be changed"),
        Some(FolderProblem::Unknown) | None => "Syncing is waiting".to_owned(),
    };
    let body = stopped_for(&subject.name, "Nothing was deleted.");
    Some(on_the_account(&title, body, OPEN))
}

/// What the account's state says, when it needs the user.
fn of_the_state(subject: &Subject) -> Option<Text> {
    let name = &subject.name;
    let (drive, company) = (subject.provider.name(), subject.provider.company());
    let nothing_deleted = || stopped_for(name, "Nothing was deleted.");
    let safe = || stopped_for(name, "Your files are safe.");
    Some(match subject.status.state {
        AccountState::SafetyStop => of_the_stop(subject, subject.stop.as_ref()?),
        // Signing in would not help an account that is signed out either.
        AccountState::Waiting | AccountState::SignedOut
            if subject.status.problem == Some(TreeProblem::ProviderNotOffered) =>
        {
            on_the_account(
                &format!("This version of Asya Drive can't sync {drive}"),
                safe(),
                OPEN,
            )
        }
        AccountState::SignedOut => signed_out(subject),
        AccountState::DriveReplaced => on_the_account(
            &format!("Your {drive} was replaced"),
            nothing_deleted(),
            REVIEW,
        ),
        AccountState::FolderProblem => of_the_folder(subject)?,
        AccountState::DiskFull => on_the_account(
            "Not enough disk space",
            Sentence::new()
                .name(name)
                .words(" waits until there is more space. Nothing was deleted."),
            OPEN,
        ),
        AccountState::Waiting if subject.status.problem == Some(TreeProblem::DriveNotFound) => {
            on_the_account(&format!("{company} can't find your {drive}"), safe(), OPEN)
        }
        AccountState::Waiting if subject.status.problem == Some(TreeProblem::ApiNotEnabled) => {
            on_the_account(
                "The Google Drive API is off",
                stopped_for(name, "Switch it on at Google, and it goes on by itself."),
                OPEN,
            )
        }
        AccountState::Database => on_the_account(
            "Asya Drive can't use its record of your files",
            safe(),
            OPEN,
        ),
        AccountState::DatabaseNewer => {
            on_the_account("This account needs a newer Asya Drive", safe(), OPEN)
        }
        AccountState::SetupAgain => on_the_account("Check your folders to go on", safe(), OPEN),
        _ => return None,
    })
}

/// What the state is, without what may change of it: counts and names.
fn name_of_the_state(subject: &Subject) -> String {
    let status = &subject.status;
    // Under another state the stop is not what is told of, so an answer to it is no news.
    let is_stopped = status.state == AccountState::SafetyStop;
    let stop = subject.stop.as_ref().filter(|_| is_stopped);
    let stop = stop.map(|stop| (stop.id, stop.lost_answers));
    format!(
        "{:?} {:?} {:?} {:?} {stop:?}",
        status.state, status.reason, status.folder_problem, status.problem
    )
}

impl Subject {
    fn wanted(
        &self,
        kind: &str,
        about: About,
        text: Text,
        news: String,
        after: Duration,
    ) -> Wanted {
        Wanted {
            key: format!("{kind}.{}", self.id),
            about,
            notification: Notification {
                title: text.title,
                body: text.body,
                button: Some(text.button.to_owned()),
            },
            target: Target {
                account: self.id.clone(),
                page: text.page,
                signs_in: text.signs_in,
            },
            news,
            may_tell: true,
            after,
        }
    }

    /// The state, in the words of `text`. A safety stop is told once: it is the same one after a restart.
    fn state(&self, told: Option<&Told>, text: Text, after: Duration) -> Wanted {
        let is_stopped = self.status.state == AccountState::SafetyStop;
        let stop = self.stop.as_ref().filter(|_| is_stopped);
        let about = stop.map_or(About::State, |stop| About::Stop(stop.id));
        let mut wanted = self.wanted("state", about, text, name_of_the_state(self), after);
        let before = told.and_then(|told| told.stop);
        wanted.may_tell = stop.is_none_or(|stop| before != Some(stop.id));
        wanted
    }

    fn conflicts(&self, after: Duration) -> Option<Wanted> {
        let (count, newest) = self.conflicts.as_ref()?;
        let one = newest.name.as_deref().filter(|_| *count == 1);
        let (title, body) = match one {
            Some(name) => (
                Sentence::new().name(name).words(" changed in two places"),
                if newest.folder.is_empty() {
                    Sentence::from("Both copies were kept.")
                } else {
                    Sentence::new()
                        .words("Both copies were kept in ")
                        .name(&newest.folder)
                        .words(".")
                },
            ),
            None => (
                Sentence::from(format!("{} changed in two places", files(*count)).as_str()),
                Sentence::from("Both copies of each were kept."),
            ),
        };
        let text = Text {
            title,
            body,
            button: REVIEW,
            page: Page::Conflicts,
            signs_in: false,
        };
        let news = newest.id.to_string();
        let about = About::Conflicts(newest.id);
        Some(self.wanted("conflicts", about, text, news, after))
    }

    /// What asks for an answer or tells what happened, while no file waits to sync (DESIGN §5.3, §18.8):
    /// each once, and again when there are later ones. Of what only tells, that is at most once a day: files
    /// can come one after the other for hours. What asks for an answer is said each time.
    fn of_the_groups(&self, told: Option<&Told>, now: i64, after: Duration) -> Vec<Wanted> {
        let of = |&(group, count, newest): &(IssueGroup, u64, i64)| {
            let (kind, title, body) = of_the_group(group, count, self.provider)?;
            let text = Text {
                page: Page::Files,
                ..on_the_account(&title, Sentence::from(body), REVIEW)
            };
            let about = About::Group(group, newest);
            let mut wanted = self.wanted(kind, about, text, newest.to_string(), after);
            let before = told.and_then(|told| told.groups.get(&group));
            // A clock that was ahead must not silence the later ones for good, nor have what came while it
            // was told again at every start.
            let is_later = |before: i64| newest <= now && (newest > before || before > now);
            let asks = matches!(group, IssueGroup::LinkDeleted | IssueGroup::LinkInTrash);
            let last = told.and_then(|told| told.groups_at.get(&group));
            wanted.may_tell = before.is_none_or(|before| is_later(*before))
                && (asks || last.is_none_or(|at| is_due(*at, now)));
            Some(wanted)
        };
        self.apart.iter().filter_map(of).collect()
    }

    /// At most once a day, and only when there are more than the last time.
    fn files_to_fix(&self, told: Option<&Told>, now: i64, after: Duration) -> Option<Wanted> {
        let count = self.status.files_to_fix.filter(|count| *count > 0)?;
        let text = Text {
            page: Page::Files,
            ..on_the_account(
                &format!("{} can't sync", files(count)),
                Sentence::from("Open Asya Drive to see why and what to do."),
                REVIEW,
            )
        };
        let about = About::Files(count);
        let mut wanted = self.wanted("files", about, text, count.to_string(), after);
        wanted.may_tell = told.is_none_or(|told| {
            count > told.files && told.files_at.is_none_or(|at| is_due(at, now))
        });
        Some(wanted)
    }

    /// Nothing synced for a day, for a reason of the provider's or of ours.
    fn stuck(&self, told: Option<&Told>, online: Option<bool>, now: i64) -> Option<Wanted> {
        let waits = self.status.state == AccountState::Waiting
            && matches!(
                self.status.problem,
                Some(
                    TreeProblem::Throttled
                        | TreeProblem::Provider
                        | TreeProblem::ChangesUnreadable
                        | TreeProblem::ListedTooOften
                        | TreeProblem::Unknown
                )
            );
        let last = self.status.last_sync?;
        if !waits || online == Some(false) || now.saturating_sub(last) < DAY {
            return None;
        }
        let title = Sentence::new()
            .name(&self.name)
            .words(" hasn't synced since yesterday");
        let text = Text {
            title,
            ..on_the_account(
                "",
                Sentence::from("Asya Drive keeps trying. Your files are safe."),
                OPEN,
            )
        };
        let mut wanted = self.wanted("stuck", About::Stuck, text, last.to_string(), STUCK_AFTER);
        // Once until it syncs again.
        wanted.may_tell = told
            .and_then(|told| told.stuck_at)
            .is_none_or(|at| last > at);
        Some(wanted)
    }
}

/// One notification for the password store, however many accounts wait for it.
fn of_the_store(subjects: &[Subject], after: Duration) -> Option<Wanted> {
    let mut waiting = subjects.iter().filter(|subject| {
        matches!(
            subject.status.state,
            AccountState::SecretStoreMissing | AccountState::NoDefaultKeyring
        )
    });
    let first = waiting.next()?;
    let body = if waiting.next().is_none() {
        Sentence::new()
            .name(&first.name)
            .words(" can't sync until it can.")
    } else {
        Sentence::from("Your accounts can't sync until it can.")
    };
    let text = on_the_account("Asya Drive can't reach your password store", body, OPEN);
    let news = "store".to_owned();
    let mut wanted = first.wanted("store", About::Store, text, news, after);
    "store".clone_into(&mut wanted.key);
    Some(wanted)
}

/// How long things stand before they are told.
#[derive(Debug, Clone, Copy)]
pub(super) struct After {
    pub(super) state: Duration,
    pub(super) files: Duration,
}

/// Every notification that would be right for `subjects`, at `now` seconds since 1970, with what was
/// `told` before.
pub(super) fn all(
    subjects: &[Subject],
    told: &BTreeMap<String, Told>,
    online: Option<bool>,
    now: i64,
    after: After,
) -> Vec<Wanted> {
    let mut all: Vec<Wanted> = of_the_store(subjects, after.state).into_iter().collect();
    for subject in subjects {
        let told = told.get(&subject.id);
        if let Some(text) = of_the_state(subject) {
            all.push(subject.state(told, text, after.state));
        }
        all.extend(subject.stuck(told, online, now));
        if subject.no_trash {
            let text = on_the_account(
                "Asya Drive can't use the trash",
                Sentence::from("Changes that replace or remove files wait. Nothing was deleted."),
                OPEN,
            );
            all.push(subject.wanted("trash", About::Trash, text, String::new(), after.state));
        }
        if subject.no_space > 0 {
            let body = match subject.no_space {
                1 => "1 file waits to be uploaded. It's safe on this computer.".to_owned(),
                count => {
                    format!("{count} files wait to be uploaded. They're safe on this computer.")
                }
            };
            let title = format!("Your {} is full", subject.provider.storage());
            let text = on_the_account(&title, Sentence::from(body.as_str()), OPEN);
            all.push(subject.wanted("space", About::Space, text, String::new(), after.state));
        }
        all.extend(subject.conflicts(after.state));
        all.extend(subject.of_the_groups(told, now, after.files));
        all.extend(subject.files_to_fix(told, now, after.files));
    }
    all
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
pub(super) mod tests {
    use asya_drive_desktop::notifications::NotificationKey;
    use asya_drive_ipc::types::ActivityKind;

    use super::*;
    use crate::syncing::issues::APART;

    const AFTER: After = After {
        state: Duration::from_secs(5),
        files: Duration::from_secs(60),
    };

    pub(in crate::life) fn subject(state: AccountState) -> Subject {
        Subject {
            id: "0123456789abcdef0123456789abcdef".to_owned(),
            name: "Home".to_owned(),
            provider: Service::OneDrive,
            own_client: false,
            path: "~/OneDrive".to_owned(),
            status: AccountStatus::new(state, "ada@example.org".to_owned()),
            stop: None,
            no_trash: false,
            no_space: 0,
            conflicts: None,
            apart: Vec::new(),
        }
    }

    fn told(files: u64, files_at: i64) -> Told {
        Told {
            files,
            files_at: Some(files_at),
            ..Told::default()
        }
    }

    /// What is said of one account, without the isolates around names.
    fn said(subject: &Subject) -> Vec<(String, String, String)> {
        all(
            std::slice::from_ref(subject),
            &BTreeMap::new(),
            Some(true),
            0,
            AFTER,
        )
        .into_iter()
        .map(|wanted| {
            assert!(NotificationKey::new(&wanted.key).is_some(), "{wanted:?}");
            let plain = |sentence: &Sentence| {
                let mut text = sentence.to_text(200);
                text.retain(|c| !matches!(c, '\u{2068}' | '\u{2069}'));
                text
            };
            let Notification {
                title,
                body,
                button,
            } = &wanted.notification;
            (plain(title), plain(body), button.clone().unwrap())
        })
        .collect()
    }

    fn one(title: &str, body: &str, button: &str) -> Vec<(String, String, String)> {
        vec![(title.to_owned(), body.to_owned(), button.to_owned())]
    }

    #[test]
    fn what_needs_nobody_is_not_told() {
        for state in [
            AccountState::UpToDate,
            AccountState::Syncing,
            AccountState::Paused,
            AccountState::Offline,
            AccountState::Metered,
            AccountState::GettingReady,
            AccountState::KeyringLocked,
        ] {
            assert_eq!(said(&subject(state)), Vec::new(), "{state:?}");
        }
        let mut disk = subject(AccountState::FolderProblem);
        disk.status.folder_problem = Some(FolderProblem::DiskNotConnected);
        assert_eq!(said(&disk), Vec::new());
    }

    #[test]
    fn a_safety_stop_says_where_the_files_would_go() {
        let mut stopped = subject(AccountState::SafetyStop);
        let mut stop = Stopped {
            id: 7,
            lost_answers: 0,
            side: StopSide::Local,
            reason: StopReason::Limit,
            count: 600,
        };
        stopped.stop = Some(stop.clone());
        let title = "Syncing stopped to keep your files safe";
        assert_eq!(
            said(&stopped),
            one(
                title,
                "600 files would be deleted from OneDrive. Nothing was deleted.",
                "Review"
            )
        );
        stop.side = StopSide::Remote;
        stopped.stop = Some(stop.clone());
        assert_eq!(
            said(&stopped)[0].1,
            "600 files would be deleted from this computer. Nothing was deleted."
        );
        stop.reason = StopReason::LooksEmpty;
        stopped.stop = Some(stop);
        assert_eq!(
            said(&stopped)[0].1,
            "OneDrive suddenly looks empty. Nothing was deleted on this computer."
        );
    }

    /// The number of a stop stays over a restart; what else is wrong is told each time.
    #[test]
    fn a_safety_stop_is_told_once() {
        let mut stopped = subject(AccountState::SafetyStop);
        stopped.stop = Some(Stopped {
            id: 7,
            lost_answers: 0,
            side: StopSide::Remote,
            reason: StopReason::Limit,
            count: 600,
        });
        let state = |subject: &Subject, stop| {
            let known = Told {
                stop,
                ..Told::default()
            };
            let known = BTreeMap::from([(subject.id.clone(), known)]);
            let subjects = std::slice::from_ref(subject);
            let wanted = all(subjects, &known, Some(true), 0, AFTER).remove(0);
            (wanted.about, wanted.may_tell)
        };
        assert_eq!(state(&stopped, None), (About::Stop(7), true));
        assert_eq!(state(&stopped, Some(7)), (About::Stop(7), false));
        assert_eq!(state(&stopped, Some(6)), (About::Stop(7), true));
        // Under another state the stop is not what is told of.
        stopped.status.state = AccountState::DriveReplaced;
        assert_eq!(state(&stopped, Some(7)), (About::State, true));
        // Nor is it news there that the stop was answered.
        let before = name_of_the_state(&stopped);
        stopped.stop = None;
        assert_eq!(name_of_the_state(&stopped), before);
    }

    #[test]
    fn only_a_sign_in_that_helps_is_offered() {
        let mut out = subject(AccountState::SignedOut);
        out.status.reason = Some(StatusReason::Ended);
        assert_eq!(
            said(&out),
            one(
                "Sign in to keep syncing",
                "Microsoft ended the sign-in for Home. Your files are safe.",
                "Sign in"
            )
        );
        out.status.reason = Some(StatusReason::BlockedByPolicy);
        assert_eq!(
            said(&out),
            one(
                "Your organisation blocked the sign-in",
                "Syncing stopped for Home. Your files are safe.",
                "Open Asya Drive"
            )
        );
        out.status.reason = Some(StatusReason::ClientRefused);
        assert_eq!(said(&out)[0].0, "Microsoft refused Asya Drive's sign-in");
        out.own_client = true;
        assert_eq!(said(&out)[0].0, "Microsoft refused your client ID");
    }

    #[test]
    fn a_google_account_is_told_of_in_googles_words() {
        let mut out = subject(AccountState::SignedOut);
        out.provider = Service::Google;
        out.own_client = true;
        out.status.reason = Some(StatusReason::Ended);
        assert_eq!(
            said(&out)[0].1,
            "Google ended the sign-in for Home. Your files are safe."
        );
        out.status.reason = Some(StatusReason::Expired);
        assert_eq!(
            said(&out),
            one(
                "Sign in to keep syncing",
                "The sign-in for Home was good for a limited time. Your files are safe.",
                "Sign in"
            )
        );
        // Whether it ran out or was taken back, nobody knows.
        out.status.expiry = Some(Expiry::TestingOrTakenBack);
        assert_eq!(
            said(&out)[0].1,
            "The sign-in for Home has ended. Your files are safe."
        );
        out.status.reason = Some(StatusReason::ClientRefused);
        assert_eq!(said(&out)[0].0, "Google refuses your client");
        for (code, title) in [
            (
                codes::CLIENT_SECRET_REPLACED_OR_GONE,
                "Google refuses your client",
            ),
            (codes::CLIENT_DELETED, "This client was deleted"),
            (
                codes::CLIENT_MISSING,
                "Asya Drive doesn't have your client any more",
            ),
        ] {
            out.status.client_problem = Some(code.to_owned());
            assert_eq!(said(&out)[0].0, title, "{code}");
        }

        let mut waits = subject(AccountState::Waiting);
        waits.provider = Service::Google;
        waits.status.problem = Some(TreeProblem::ApiNotEnabled);
        assert_eq!(said(&waits)[0].0, "The Google Drive API is off");
        waits.status.problem = Some(TreeProblem::ProviderNotOffered);
        // Signed out besides, there is no sign-in to offer.
        out.status.problem = Some(TreeProblem::ProviderNotOffered);
        for subject in [&waits, &out] {
            assert_eq!(
                said(subject),
                one(
                    "This version of Asya Drive can't sync Google Drive",
                    "Syncing stopped for Home. Your files are safe.",
                    "Open Asya Drive"
                )
            );
        }
        let mut full = subject(AccountState::UpToDate);
        full.provider = Service::Google;
        full.no_space = 1;
        assert_eq!(said(&full)[0].0, "Your Google storage is full");
    }

    #[test]
    fn the_folder_the_disk_and_the_trash() {
        let mut one_of = subject(AccountState::FolderProblem);
        one_of.status.folder_problem = Some(FolderProblem::Missing);
        assert_eq!(
            said(&one_of),
            one(
                "Your OneDrive folder is missing",
                "~/OneDrive isn't there. Nothing was deleted on OneDrive.",
                "Open Asya Drive"
            )
        );
        let mut full = subject(AccountState::UpToDate);
        full.no_trash = true;
        full.no_space = 1;
        let said: Vec<_> = said(&full).into_iter().map(|said| said.0).collect();
        assert_eq!(
            said,
            ["Asya Drive can't use the trash", "Your OneDrive is full"]
        );
    }

    #[test]
    fn several_accounts_without_a_password_store_are_one_notification() {
        let missing = subject(AccountState::SecretStoreMissing);
        let mut other = subject(AccountState::NoDefaultKeyring);
        other.id = "f".repeat(32);
        let both = all(&[missing, other], &BTreeMap::new(), None, 0, AFTER);
        assert_eq!(both.len(), 1);
        assert_eq!(both[0].key, "store");
        let body = both[0].notification.body.to_text(100);
        assert_eq!(body, "Your accounts can't sync until it can.");
    }

    #[test]
    fn conflicts_are_counted_together() {
        let mut kept = subject(AccountState::UpToDate);
        let entry = ActivityEntry {
            id: 4,
            kind: ActivityKind::KeptBoth,
            name: Some("Plan.odt".to_owned()),
            folder: "Work".to_owned(),
            count: 1,
            at: 0,
            moved_from: None,
            other_name: None,
        };
        kept.conflicts = Some((1, entry.clone()));
        assert_eq!(
            said(&kept),
            one(
                "Plan.odt changed in two places",
                "Both copies were kept in Work.",
                "Review"
            )
        );
        kept.conflicts = Some((3, entry));
        assert_eq!(
            said(&kept),
            one(
                "3 files changed in two places",
                "Both copies of each were kept.",
                "Review"
            )
        );
        let wanted = all(&[kept], &BTreeMap::new(), None, 0, AFTER);
        assert_eq!(wanted[0].target.page, Page::Conflicts);
    }

    #[test]
    fn files_are_told_once_a_day_and_only_when_there_are_more() {
        let mut fix = subject(AccountState::UpToDate);
        let may = |fix: &Subject, told: Option<Told>, now| {
            fix.files_to_fix(told.as_ref(), now, AFTER.files)
                .map(|wanted| wanted.may_tell)
        };
        assert_eq!(may(&fix, None, 0), None);
        fix.status.files_to_fix = Some(3);
        assert_eq!(may(&fix, None, 0), Some(true));
        assert_eq!(may(&fix, Some(told(2, 100)), 100 + DAY - 1), Some(false));
        assert_eq!(may(&fix, Some(told(2, 100)), 100 + DAY), Some(true));
        assert_eq!(may(&fix, Some(told(3, 100)), 100 + DAY), Some(false));
        // The clock was ahead then.
        assert_eq!(may(&fix, Some(told(2, 1000)), 100), Some(true));
    }

    /// Files whose other version is in Google's history, or whose document waits for an answer, are not
    /// files that can't sync, and each is told once, after a restart too.
    #[test]
    fn what_happened_at_google_has_a_notification_of_its_own() {
        let mut one_of_each = subject(AccountState::UpToDate);
        one_of_each.apart = vec![
            (IssueGroup::LinkDeleted, 3, 100),
            (IssueGroup::Overtaken, 1, 200),
            (IssueGroup::TookAlong, 2, 300),
        ];
        let review = |title: &str, body: &str| one(title, body, "Review").remove(0);
        assert_eq!(
            said(&one_of_each),
            [
                review(
                    "3 links to Google documents were deleted here",
                    "The documents are still on Google Drive. Say whether they go to the trash there."
                ),
                review(
                    "1 file changed in two places at the same moment",
                    "Both versions exist. One is in the version history on Google Drive."
                ),
                review(
                    "2 files went to the trash with their folder",
                    "They can be restored on Google Drive for 30 days."
                ),
            ]
        );
        one_of_each.status.files_to_fix = Some(1);
        let last = said(&one_of_each).pop().unwrap();
        assert_eq!(last.0, "1 file can't sync");

        let told = Told {
            groups: BTreeMap::from([(IssueGroup::LinkDeleted, 100), (IssueGroup::Overtaken, 199)]),
            ..Told::default()
        };
        let may = |now| -> Vec<bool> {
            let wanted = one_of_each.of_the_groups(Some(&told), now, AFTER.state);
            wanted.iter().map(|wanted| wanted.may_tell).collect()
        };
        assert_eq!(may(1000), [false, true, true]);
        // What was told while the clock was ahead says nothing of a notice that came since; the one it was
        // about is not told twice.
        one_of_each.apart = vec![
            (IssueGroup::LinkDeleted, 3, 100),
            (IssueGroup::Overtaken, 1, 50),
        ];
        let may = |now| -> Vec<bool> {
            let wanted = one_of_each.of_the_groups(Some(&told), now, AFTER.state);
            wanted.iter().map(|wanted| wanted.may_tell).collect()
        };
        assert_eq!(may(1000), [false, false]);
        assert_eq!(may(60), [false, true]);
        // As it is after a start, which knows no time after its own (`settings::load`).
        let told = Told {
            groups: BTreeMap::from([(IssueGroup::LinkDeleted, 40), (IssueGroup::Overtaken, 40)]),
            ..Told::default()
        };
        let wanted = one_of_each.of_the_groups(Some(&told), 60, AFTER.state);
        let may: Vec<bool> = wanted.iter().map(|wanted| wanted.may_tell).collect();
        assert_eq!(may, [false, true]);
    }

    /// Somebody takes files out of a shared folder for an hour: that is one notification and not one for each.
    #[test]
    fn what_only_tells_is_told_once_a_day() {
        const AT: i64 = 1_000_000;
        for group in APART {
            let mut more = subject(AccountState::UpToDate);
            // A later one than was told of.
            more.apart = vec![(group, 2, AT + 10)];
            let told = Told {
                groups: BTreeMap::from([(group, AT - 10)]),
                groups_at: BTreeMap::from([(group, AT)]),
                ..Told::default()
            };
            let may = |now| more.of_the_groups(Some(&told), now, AFTER.files)[0].may_tell;
            let asks = [IssueGroup::LinkDeleted, IssueGroup::LinkInTrash].contains(&group);
            assert_eq!(may(AT + 60), asks, "{group:?}");
            assert_eq!(may(AT + DAY - 1), asks, "{group:?}");
            assert!(may(AT + DAY), "{group:?}");
            // Without a later one it is never told again.
            more.apart = vec![(group, 2, AT - 10)];
            let may = |now| more.of_the_groups(Some(&told), now, AFTER.files)[0].may_tell;
            assert!(!may(AT + 2 * DAY), "{group:?}");
        }
    }

    /// Every group that is not counted among the files that can't sync is told of in its own words, so none
    /// of them falls silent.
    #[test]
    fn what_is_no_file_that_cannot_sync_is_told_all_the_same() {
        let of = |provider, group, count| {
            let mut has = subject(AccountState::UpToDate);
            has.provider = provider;
            has.status.files_to_fix = Some(0);
            has.status.files_to_review = Some(count);
            has.apart = vec![(group, count, 100)];
            let mut said = said(&has);
            assert_eq!(said.len(), 1, "{group:?}");
            let (title, body, button) = said.remove(0);
            assert_eq!(button, "Review");
            assert!(!title.contains("can't sync"), "{title}");
            (title, body)
        };
        for group in APART {
            for count in [1, 2] {
                let (title, _) = of(Service::Google, group, count);
                assert!(title.starts_with(&count.to_string()), "{title}");
            }
        }
        let is = |title: &str, body: &str| (title.to_owned(), body.to_owned());
        assert_eq!(
            of(Service::Google, IssueGroup::LinkInTrash, 2),
            is(
                "2 links open documents that are in the trash on Google Drive",
                "Google deletes them there for good after 30 days. Restore those you want to keep."
            )
        );
        assert_eq!(
            of(Service::Google, IssueGroup::LeftDrive, 1),
            is(
                "1 file is no longer in your Google Drive",
                "Your copy stays here and no longer syncs."
            )
        );
        assert_eq!(
            of(Service::OneDrive, IssueGroup::ChangedInTrash, 1),
            is(
                "1 file was changed as it went to the trash",
                "Your last change to it may be only in the trash. Restore it from there if you need it."
            )
        );
        // Each has a notification of its own.
        let mut all = subject(AccountState::UpToDate);
        all.apart = APART.map(|group| (group, 1, 100)).to_vec();
        let wanted = all.of_the_groups(None, 1000, AFTER.state);
        let keys: std::collections::BTreeSet<_> = wanted.iter().map(|one| &one.key).collect();
        assert_eq!(keys.len(), APART.len());
    }

    #[test]
    fn a_day_without_a_sync_is_told_once_until_it_syncs_again() {
        let mut waits = subject(AccountState::Waiting);
        waits.status.problem = Some(TreeProblem::Provider);
        waits.status.last_sync = Some(1000);
        let may = |waits: &Subject, stuck_at, online, now| {
            let told = Told {
                stuck_at,
                ..Told::default()
            };
            waits
                .stuck(Some(&told), online, now)
                .map(|wanted| wanted.may_tell)
        };
        let next_day = 1000 + DAY;
        assert_eq!(may(&waits, None, None, next_day - 1), None);
        assert_eq!(may(&waits, None, None, next_day), Some(true));
        assert_eq!(may(&waits, None, Some(false), next_day), None);
        assert_eq!(may(&waits, Some(next_day), None, next_day + 9), Some(false));
        waits.status.last_sync = Some(next_day + 1);
        assert_eq!(
            may(&waits, Some(next_day), None, next_day + 1 + DAY),
            Some(true)
        );
        // One that never synced has another problem.
        waits.status.last_sync = None;
        assert_eq!(may(&waits, None, None, next_day), None);
    }

    #[test]
    fn a_path_begins_at_home() {
        if cfg!(windows) {
            let path = r"C:\Users\ada\OneDrive";
            assert_eq!(short(path, r"C:\Users\ada"), path);
            return;
        }
        assert_eq!(short("/home/ada/OneDrive", "/home/ada"), "~/OneDrive");
        assert_eq!(short("/home/ada", "/home/ada/"), "~");
        assert_eq!(short("/home/adam/x", "/home/ada"), "/home/adam/x");
    }
}
