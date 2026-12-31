//! What the notifications say (DESIGN §11.1), and what of an account is worth one.
//!
//! A notification is for what the user has to do something about, or would want to know at once: never for
//! a finished sync, for going offline, for a disk that is not connected or for a file that waits.

use std::{collections::BTreeMap, time::Duration};

use asya_drive_desktop::{Sentence, notifications::Notification};
use asya_drive_ipc::types::{
    AccountState, AccountStatus, ActivityEntry, Expiry, FilesUnavailable, FilesWait, FolderProblem,
    IssueGroup, NotOpenedReason, OutOfReach, Page, StatusReason, StopReason, StopSide, TreeProblem,
    codes,
};

use super::settings::Told;
use crate::{
    file::{LostFolder, LostKind},
    provider::{DriveWords, Service},
    syncing::{
        files::{News, Told as NotAllDone},
        opening::{LongDownload, Telling},
    },
};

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
#[expect(clippy::struct_excessive_bools, reason = "each is a fact of its own")]
pub(super) struct Subject {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) provider: Service,
    /// It is a library of a site, of an account with that `provider`.
    pub(super) is_library: bool,
    /// Since when it is a library that takes no changes, until the user has read it in the window.
    pub(super) read_only_since: Option<i64>,
    /// Libraries with a folder are below it, and wait when it does.
    pub(super) has_libraries: bool,
    /// It signs in with a client id of the user's own.
    pub(super) own_client: bool,
    /// The folder, as people read it.
    pub(super) path: String,
    pub(super) status: AccountStatus,
    pub(super) stop: Option<Stopped>,
    /// How the last call from a file manager ended that could not be done whole.
    pub(super) news: Option<News>,
    /// Online-only files that programs could not open.
    pub(super) not_opened: Option<Telling>,
    /// A download that a program has waited for long enough to say so.
    pub(super) long: Option<LongDownload>,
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
    /// Its button stops the download with this number, and opens nothing.
    pub(super) stops: Option<u64>,
    /// The window does not say it anywhere: who looks at that page has not read it.
    pub(super) only_here: bool,
}

/// What a notification is about, for what has to be remembered of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum About {
    State,
    /// The safety stop with this number.
    Stop(u64),
    Store,
    Stuck,
    /// The library has taken no changes since then.
    ReadOnly(i64),
    Trash,
    Space,
    /// This many files.
    Files(u64),
    /// Up to this entry of the activity.
    Conflicts(u64),
    /// Something a file manager was asked for.
    Asked,
    /// Files that programs could not open.
    NotOpened,
    /// A download that takes long.
    Download,
    /// Files that could not be moved back.
    Lost,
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

/// What the keys of notifications begin with that tell of a [`LostFolder`].
pub(super) fn key_of(kind: LostKind) -> &'static str {
    match kind {
        LostKind::Gone => "lost",
        LostKind::Kept => "kept",
        LostKind::Waits => "waits",
    }
}

/// The files of a folder with files on demand were to be moved back to it, and are not where they were kept. It is the
/// only place that anybody knows, so it is said in full. The same for files that the system kept, and for those that
/// cannot be moved yet.
pub(super) fn of_the_lost(lost: &LostFolder, home: &str) -> Wanted {
    let place = short(&lost.storage, home);
    let kind = lost.kind();
    let (title, body) = match kind {
        LostKind::Kept if lost.unsure => {
            let body = Sentence::new()
                .words("Files of ")
                .name(&lost.name)
                .words(" that were changed and never synced may still be on this Mac. Look in ")
                .name(&place)
                .words(" and beside it, and copy what you need from there.");
            ("macOS may have kept files that didn't sync", body)
        }
        LostKind::Kept => {
            let body = Sentence::new()
                .words("Files of ")
                .name(&lost.name)
                .words(" were changed and never synced. They are in ")
                .name(&place)
                .words(". Copy what you need from there.");
            ("macOS kept files that didn't sync", body)
        }
        LostKind::Waits => {
            let body = Sentence::new()
                .words("The files of ")
                .name(&lost.name)
                .words(" are in ")
                .name(&place)
                .words(". Asya Drive tries again by itself. What stands in the way: ")
                .name(lost.waits.as_deref().unwrap_or_default());
            ("A folder's files can't go back to their place yet", body)
        }
        LostKind::Gone => {
            let body = Sentence::new()
                .words("They were kept for ")
                .name(&lost.name)
                .words(" in ")
                .name(&place)
                .words(
                    ". Asya Drive deleted nothing. If you moved that folder, your files are in it.",
                );
            ("Asya Drive can't find the files of a folder", body)
        }
    };
    Wanted {
        // It ends with the folder's marker.
        key: format!("{}.{}", key_of(kind), lost.marker),
        about: About::Lost,
        notification: Notification {
            title: Sentence::from(title),
            body,
            button: Some(OPEN.to_owned()),
            quiet: false,
        },
        target: Target {
            account: lost.account.clone(),
            page: Page::Account,
            signs_in: false,
            stops: None,
            only_here: true,
        },
        news: lost.storage.clone(),
        may_tell: true,
        after: Duration::ZERO,
    }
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
const WHY: &str = "Why?";
const SIGN_IN: &str = "Sign in";
const FREE_UP: &str = "Free up space";

/// How long what a file manager was asked for is worth a notification, in seconds.
const NEWS_FOR: i64 = 60 * 60;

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
    titled(Sentence::from(title), body, button)
}

fn titled(title: Sentence, body: Sentence, button: &'static str) -> Text {
    Text {
        title,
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
        IssueGroup::NoAccess => (
            "no-access",
            format!("{} you can't open any more", files(count)),
            either(
                "SharePoint no longer shows it to you. Your copy stays here and no longer syncs.",
                "SharePoint no longer shows them to you. Your copies stay here and no longer sync.",
            ),
        ),
        IssueGroup::CheckedOutThere => (
            "checked-out",
            format!(
                "{} {} still checked out on the site",
                files(count),
                either("is", "are")
            ),
            either(
                "It was uploaded, but nobody else sees it before it is checked in.",
                "They were uploaded, but nobody else sees them before they are checked in.",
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
    let count = files(stop.count);
    let body = match (stop.reason, stop.side) {
        (StopReason::LooksEmpty, _) => {
            let what = if subject.is_library {
                "The library"
            } else {
                drive
            };
            let body =
                format!("{what} suddenly looks empty. Nothing was deleted on this computer.");
            Sentence::from(body.as_str())
        }
        (_, StopSide::Local) if subject.is_library => Sentence::new()
            .words(&format!("{count} of "))
            .name(&subject.name)
            .words(" would be deleted for everyone who uses the site. Nothing was deleted."),
        (_, StopSide::Local) => {
            let body = format!("{count} would be deleted from {drive}. Nothing was deleted.");
            Sentence::from(body.as_str())
        }
        _ => {
            let body = format!("{count} would be deleted from this computer. Nothing was deleted.");
            Sentence::from(body.as_str())
        }
    };
    Text {
        page: Page::SafetyStop,
        ..on_the_account("Syncing stopped to keep your files safe", body, REVIEW)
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
        ..on_the_account("Sign in to keep syncing", body, SIGN_IN)
    };
    // Its libraries stop with it, and say nothing themselves.
    let start = || {
        if subject.has_libraries {
            Sentence::new()
                .words("Syncing stopped for ")
                .name(name)
                .words(" and its libraries. ")
        } else {
            Sentence::new()
        }
    };
    let safe = || {
        if subject.has_libraries {
            start().words("Your files are safe.")
        } else {
            stopped_for(name, "Your files are safe.")
        }
    };
    let titled = |title: &str| on_the_account(title, safe(), OPEN);
    match subject.status.reason {
        Some(StatusReason::Ended) => sign_in(
            start()
                .words(&format!("{company} ended the sign-in for "))
                .name(name)
                .words(". Your files are safe."),
        ),
        Some(StatusReason::Expired) => sign_in(
            start()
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
            start()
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
    let named = |before: &str, after: &str| {
        let sentence = Sentence::new();
        if subject.is_library {
            let sentence = sentence.words(before).words("the folder of ");
            sentence.name(&subject.name).words(after)
        } else {
            sentence.words(&format!("{before}your {drive} folder{after}"))
        }
    };
    let starting = |after: &str| {
        if subject.is_library {
            let sentence = Sentence::new().words("The folder of ");
            sentence.name(&subject.name).words(after)
        } else {
            Sentence::from(format!("Your {drive} folder{after}").as_str())
        }
    };
    let title = match subject.status.folder_problem {
        // It goes on by itself.
        Some(FolderProblem::DiskNotConnected) => return None,
        Some(FolderProblem::Missing) => {
            let service = subject.words().service;
            let body = Sentence::new()
                .name(&subject.path)
                .words(&format!(" isn't there. Nothing was deleted on {service}."));
            return Some(titled(starting(" is missing"), body, OPEN));
        }
        Some(FolderProblem::Replaced) => Sentence::from("Another folder is in its place"),
        Some(FolderProblem::OtherTime) => {
            Sentence::from("Your folder and Asya Drive's record don't match")
        }
        Some(FolderProblem::Emptied) => starting(" is empty"),
        Some(FolderProblem::Unmarked) => named("Is this still ", "?"),
        Some(FolderProblem::OthersCanWrite) => named("Other people can change ", ""),
        Some(FolderProblem::Unreadable) => named("Asya Drive can't open ", ""),
        Some(FolderProblem::ReadOnly) => starting(" can't be changed"),
        Some(FolderProblem::Unknown) | None => Sentence::from("Syncing is waiting"),
    };
    let body = stopped_for(&subject.name, "Nothing was deleted.");
    Some(titled(title, body, OPEN))
}

/// The files cannot be shown (DESIGN §20.7).
fn of_the_place(subject: &Subject) -> Text {
    let title = match subject.status.files_unavailable {
        Some(FilesUnavailable::PlaceTaken) => "Something is in the place of your folder",
        Some(FilesUnavailable::TurnedOff) => "Turn on your folder in Finder",
        _ => "Your files can't be shown",
    };
    on_the_account(
        title,
        stopped_for(&subject.name, "Nothing was deleted."),
        OPEN,
    )
}

/// Bytes as the window writes them (DESIGN §14), to the nearest: "512 bytes", "1.2 MB", "312 GB".
fn size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1024 {
        return format!("{bytes} bytes");
    }
    let bytes = u128::from(bytes);
    let mut unit = 0;
    while unit + 1 < UNITS.len() && bytes >> (10 * (unit + 2)) > 0 {
        unit += 1;
    }
    let one = 1_u128 << (10 * (unit + 1));
    let tenths = (bytes * 10 + one / 2) / one;
    if tenths < 100 {
        let (whole, tenth) = (tenths / 10, tenths % 10);
        return if tenth == 0 {
            format!("{whole} {}", UNITS[unit])
        } else {
            format!("{whole}.{tenth} {}", UNITS[unit])
        };
    }
    let whole = (bytes + one / 2) / one;
    if whole >= 1024 && unit + 1 < UNITS.len() {
        return format!("1 {}", UNITS[unit + 1]);
    }
    format!("{whole} {}", UNITS[unit])
}

/// On the page of the files on this computer (DESIGN §20.5).
fn on_the_files(title: Sentence, body: Sentence, button: &'static str) -> Text {
    Text {
        title,
        body,
        button,
        page: Page::FilesHere,
        signs_in: false,
    }
}

/// When to try again, `seconds` from when it is said. In words, as this program does not know the user's time zone, and
/// what is on the screen does not count down.
fn again_in(seconds: Option<i64>) -> String {
    let minutes = seconds.map_or(5, |seconds| seconds.max(0).saturating_add(59) / 60);
    match minutes {
        0..=1 => "in a minute".to_owned(),
        2..=10 => "in a few minutes".to_owned(),
        11..=50 => format!("in {minutes} minutes"),
        51..=90 => "in an hour".to_owned(),
        _ => format!("in {} hours", minutes.saturating_add(30) / 60),
    }
}

/// Files that programs could not open (DESIGN §20.7): the last one's reason, and its name while it is the only one.
#[allow(
    clippy::too_many_lines,
    reason = "it is a table with an entry for each reason"
)]
fn of_the_not_opened(subject: &Subject, telling: &Telling) -> Option<Text> {
    use NotOpenedReason as Reason;

    let files = &telling.files;
    let (service, company) = (subject.words().service, subject.provider.company());
    let name = files.name.as_deref().unwrap_or("A file");
    let named = |before: &str, after: &str| Sentence::new().words(before).name(name).words(after);
    let nothing_to_do = "";
    let (title, body, button) = match files.reason? {
        Reason::Offline => (
            named("", " needs the internet"),
            "It isn't on this computer yet. It opens when you're back online.".to_owned(),
            nothing_to_do,
        ),
        Reason::NoSpace => (
            named("Not enough space to open ", ""),
            match (files.size_bytes, files.free_bytes) {
                (Some(needed), Some(free)) => format!(
                    "It needs {}, and {} is free on this disk.",
                    size(needed),
                    size(free)
                ),
                _ => "It needs more space than is free on this disk.".to_owned(),
            },
            FREE_UP,
        ),
        Reason::SignedOut => {
            let body = Sentence::new()
                .words("It isn't on this computer yet, and Asya Drive isn't signed in to ")
                .name(&subject.name)
                .words(".");
            let text = Text {
                signs_in: true,
                ..on_the_files(named("Sign in to open ", ""), body, SIGN_IN)
            };
            return Some(of_all_of_them(files.count, text));
        }
        Reason::PasswordStore => (
            named("", " couldn't be opened"),
            "Asya Drive can't reach your password store, which it needs to download it.".to_owned(),
            OPEN,
        ),
        Reason::Throttled => (
            named("", " couldn't be downloaded yet"),
            format!(
                "{company} asked Asya Drive to wait. Try again {}.",
                again_in(telling.retry_in)
            ),
            nothing_to_do,
        ),
        Reason::Failed => (
            named("", " couldn't be downloaded"),
            format!("{service} didn't answer. The file is still there; try to open it again."),
            OPEN,
        ),
        Reason::Gone => (
            named("", &format!(" is no longer on {service}")),
            "It was deleted or moved there. It leaves this folder in a moment.".to_owned(),
            nothing_to_do,
        ),
        Reason::Changed => (
            named("", &format!(" was just changed on {service}")),
            "Open it again to get the new version.".to_owned(),
            nothing_to_do,
        ),
        Reason::NoPermission => (
            named("You can't download ", ""),
            format!("Its owner doesn't allow it. You can open it on {service}'s website."),
            nothing_to_do,
        ),
        Reason::Malware => (
            named("", " wasn't downloaded"),
            format!("{company} says it holds malware."),
            nothing_to_do,
        ),
        Reason::Incomplete => (
            named("", " couldn't be downloaded"),
            format!(
                "What {service} sent isn't the whole file, so Asya Drive didn't keep it. Try again later."
            ),
            OPEN,
        ),
        Reason::Disk => (
            named("", " couldn't be opened"),
            format!("Asya Drive couldn't write to this disk. The file is still on {service}."),
            OPEN,
        ),
    };
    let text = on_the_files(title, Sentence::from(body.as_str()), button);
    Some(of_all_of_them(files.count, text))
}

/// `text` of the last of `count` files that could not be opened, under the title that counts them.
fn of_all_of_them(count: u64, text: Text) -> Text {
    // The banner that says the same is on the account's page.
    let page = if text.button == FREE_UP {
        text.page
    } else {
        Page::Account
    };
    let title = if count > 1 {
        Sentence::from(format!("{} couldn't be opened", files(count)).as_str())
    } else {
        text.title
    };
    Text {
        title,
        page,
        ..text
    }
}

/// What of a file manager's call was not done (DESIGN §20.12), and the button.
fn of_the_news(subject: &Subject, what: &NotAllDone) -> Text {
    let service = subject.words().service;
    let none = |title: &str, body: &str| on_the_account(title, Sentence::from(body), "");
    let stayed = |files: u64| format!("{} stayed on this computer.", self::files(files));
    match what {
        NotAllDone::Stayed { bytes: 0, files } => on_the_files(
            Sentence::from("Nothing was freed"),
            Sentence::from(stayed(*files).as_str()),
            WHY,
        ),
        NotAllDone::Stayed { bytes, files } => on_the_files(
            Sentence::from(format!("Freed up {}", size(*bytes)).as_str()),
            Sentence::from(stayed(*files).as_str()),
            WHY,
        ),
        NotAllDone::Unreachable(waits) => {
            let why = match waits {
                Some(FilesWait::Paused) => "syncing is paused now",
                Some(FilesWait::SignedOut) => "the account is signed out",
                _ => "can't reach it now",
            };
            none(
                "Nothing was freed",
                &format!("Asya Drive first checks that {service} has each file, and {why}."),
            )
        }
        NotAllDone::NoRoom { needed, free } => {
            let body = match (needed, free) {
                (Some(needed), Some(free)) => format!(
                    "{} to download, {} free. Nothing was changed.",
                    size(*needed),
                    size(*free)
                ),
                _ => "Nothing was changed.".to_owned(),
            };
            on_the_files(
                Sentence::from("Not enough space on this disk"),
                Sentence::from(body.as_str()),
                FREE_UP,
            )
        }
        NotAllDone::Later(waits) => none(
            "It downloads later",
            match waits {
                Some(FilesWait::Paused) => "It starts when you resume syncing.",
                Some(FilesWait::SignedOut) => "It starts when you sign in again.",
                Some(FilesWait::Space) => "It starts when there is space on this disk.",
                _ => "It starts when you're back online.",
            },
        ),
        NotAllDone::Failed(why) => on_the_account(
            "Asya Drive couldn't do that",
            Sentence::from(why.as_str()),
            OPEN,
        ),
    }
}

/// The library `name` of a site cannot be reached, for `why`.
fn of_the_library(name: &str, why: OutOfReach) -> Text {
    let title = match why {
        OutOfReach::NoAccess => "You can't open this library any more",
        _ => "Asya Drive can't find this library",
    };
    let body = Sentence::new()
        .name(name)
        .words(" doesn't sync now. Nothing was deleted.");
    on_the_account(title, body, OPEN)
}

/// What the account's state says, when it needs the user.
fn of_the_state(subject: &Subject) -> Option<Text> {
    let name = &subject.name;
    let (drive, company) = (subject.provider.name(), subject.provider.company());
    let nothing_deleted = || stopped_for(name, "Nothing was deleted.");
    let safe = || stopped_for(name, "Your files are safe.");
    // A library that waits for its account: that is told once, for the account.
    if subject.status.waits_for_account == Some(true)
        && matches!(
            subject.status.state,
            AccountState::Waiting | AccountState::SignedOut
        )
    {
        return None;
    }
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
        AccountState::FilesUnavailable => of_the_place(subject),
        AccountState::DiskFull => on_the_account(
            "Not enough disk space",
            Sentence::new()
                .name(name)
                .words(" waits until there is more space. Nothing was deleted."),
            OPEN,
        ),
        AccountState::Waiting if subject.status.problem == Some(TreeProblem::DriveNotFound) => {
            match subject.status.out_of_reach {
                Some(why) => of_the_library(name, why),
                None => on_the_account(&format!("{company} can't find your {drive}"), safe(), OPEN),
            }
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
        "{:?} {:?} {:?} {:?} {:?} {stop:?}",
        status.state,
        status.reason,
        status.folder_problem,
        status.problem,
        status.files_unavailable
    )
}

impl Subject {
    fn words(&self) -> DriveWords {
        self.provider.words(self.is_library)
    }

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
                button: Some(text.button)
                    .filter(|button| !button.is_empty())
                    .map(str::to_owned),
                quiet: false,
            },
            target: Target {
                account: self.id.clone(),
                page: text.page,
                signs_in: text.signs_in,
                stops: None,
                only_here: false,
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

    /// What a file manager was asked for and could not be done whole, for an hour. The user just asked: it is told
    /// at once.
    fn news(&self, now: i64) -> Option<Wanted> {
        let news = self.news.as_ref()?;
        if now.saturating_sub(news.at) >= NEWS_FOR {
            return None;
        }
        let text = of_the_news(self, &news.what);
        let number = news.number.to_string();
        Some(self.wanted("asked", About::Asked, text, number, Duration::ZERO))
    }

    /// Files that programs could not open. The user waits for them: it is told at once.
    fn not_opened(&self) -> Option<Wanted> {
        let telling = self.not_opened.as_ref()?;
        let text = of_the_not_opened(self, telling)?;
        let number = telling.number.to_string();
        Some(self.wanted("opened", About::NotOpened, text, number, Duration::ZERO))
    }

    /// A program waits for a file that takes long. It has waited long enough already.
    fn long(&self) -> Option<Wanted> {
        let long = self.long.as_ref()?;
        let text = Text {
            title: Sentence::new().words("Downloading ").name(&long.name),
            body: (Sentence::new().name(&long.program))
                .words(&format!(" opened it. {} left.", size(long.left))),
            button: "Stop",
            page: Page::Account,
            signs_in: false,
        };
        let number = long.number.to_string();
        let mut wanted = self.wanted("download", About::Download, text, number, Duration::ZERO);
        wanted.notification.quiet = true;
        wanted.target.stops = Some(long.number);
        Some(wanted)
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

    /// A library was found out to take no changes (DESIGN §22.8): once, and again when that is found out anew.
    fn read_only(&self, told: Option<&Told>, after: Duration) -> Option<Wanted> {
        let since = self.read_only_since?;
        let text = titled(
            Sentence::new()
                .name(&self.name)
                .words(" can only be read here"),
            Sentence::from("What you change in its folder stays on this computer."),
            REVIEW,
        );
        let about = About::ReadOnly(since);
        let mut wanted = self.wanted("read-only", about, text, since.to_string(), after);
        wanted.may_tell = told.is_none_or(|told| told.read_only != Some(since));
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
        // A library waits for its account's.
        !subject.is_library
            && matches!(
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
        all.extend(subject.read_only(told, after.state));
        all.extend(subject.news(now));
        all.extend(subject.not_opened());
        all.extend(subject.long());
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
            let text = on_the_account(subject.words().full, Sentence::from(body.as_str()), OPEN);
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

    use asya_drive_ipc::types::FilesNotOpened;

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
            is_library: false,
            read_only_since: None,
            has_libraries: false,
            own_client: false,
            path: "~/OneDrive".to_owned(),
            status: AccountStatus::new(state, "ada@example.org".to_owned()),
            stop: None,
            news: None,
            not_opened: None,
            long: None,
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
    /// Without the signs that keep names in other scripts apart.
    fn plain(sentence: &Sentence) -> String {
        let mut text = sentence.to_text(200);
        text.retain(|c| !matches!(c, '\u{2068}' | '\u{2069}'));
        text
    }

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
            let Notification {
                title,
                body,
                button,
                ..
            } = &wanted.notification;
            let button = button.clone().unwrap_or_default();
            (plain(title), plain(body), button)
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
            opened_by: None,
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

    /// A library that was taken away says so in its own words, and one that waits for its account says nothing: the
    /// account does.
    #[test]
    fn a_library_tells_what_only_it_has() {
        let mut library = subject(AccountState::Waiting);
        library.name = "Plans - Documents".to_owned();
        library.status.problem = Some(TreeProblem::DriveNotFound);
        for (why, title) in [
            (OutOfReach::NoAccess, "You can't open this library any more"),
            (OutOfReach::NotFound, "Asya Drive can't find this library"),
        ] {
            library.status.out_of_reach = Some(why);
            let body = "Plans - Documents doesn't sync now. Nothing was deleted.";
            assert_eq!(said(&library), one(title, body, OPEN));
        }
        let mut waits = subject(AccountState::SignedOut);
        assert!(of_the_state(&waits).is_some());
        waits.status.waits_for_account = Some(true);
        assert!(of_the_state(&waits).is_none());

        // The store that nobody reaches is told for the account alone.
        let mut store = [
            subject(AccountState::SecretStoreMissing),
            subject(AccountState::SecretStoreMissing),
        ];
        store[1].is_library = true;
        let told = of_the_store(&store, AFTER.state).unwrap();
        let body = plain(&told.notification.body);
        assert!(body.contains("Home"), "{body}");

        // An account says that its libraries wait too.
        let mut account = subject(AccountState::SignedOut);
        account.has_libraries = true;
        account.status.reason = Some(StatusReason::Missing);
        let body = "Syncing stopped for Home and its libraries. Your files are safe.";
        assert_eq!(
            said(&account),
            one("Asya Drive can't find your sign-in", body, OPEN)
        );
        account.status.reason = Some(StatusReason::Ended);
        let body = "Syncing stopped for Home and its libraries. Microsoft ended the sign-in for Home. Your files are safe.";
        assert_eq!(
            said(&account),
            one("Sign in to keep syncing", body, SIGN_IN)
        );
    }

    /// "Your OneDrive" would be wrong for what belongs to a site (DESIGN §22.13).
    #[test]
    fn a_library_is_nobodys_own_drive() {
        let mut library = subject(AccountState::FolderProblem);
        library.is_library = true;
        library.name = "Plans - Documents".to_owned();
        library.path = "~/Contoso/Plans - Documents".to_owned();
        for (problem, title) in [
            (
                FolderProblem::Missing,
                "The folder of Plans - Documents is missing",
            ),
            (
                FolderProblem::Emptied,
                "The folder of Plans - Documents is empty",
            ),
            (
                FolderProblem::Unmarked,
                "Is this still the folder of Plans - Documents?",
            ),
            (
                FolderProblem::OthersCanWrite,
                "Other people can change the folder of Plans - Documents",
            ),
            (
                FolderProblem::Unreadable,
                "Asya Drive can't open the folder of Plans - Documents",
            ),
            (
                FolderProblem::ReadOnly,
                "The folder of Plans - Documents can't be changed",
            ),
        ] {
            library.status.folder_problem = Some(problem);
            let (told, body, _) = said(&library).remove(0);
            assert_eq!(told, title);
            assert!(!body.contains("OneDrive"), "{body}");
            assert_eq!(
                body.contains("on SharePoint"),
                problem == FolderProblem::Missing
            );
        }
        library.status = subject(AccountState::UpToDate).status;
        library.no_space = 1;
        assert_eq!(said(&library)[0].0, "The storage of this site is full");
        library.no_space = 0;
        library.status = subject(AccountState::SafetyStop).status;
        library.stop = Some(Stopped {
            id: 1,
            lost_answers: 0,
            side: StopSide::Local,
            reason: StopReason::Limit,
            count: 40,
        });
        let body = "40 files of Plans - Documents would be deleted for everyone who uses the site. Nothing was deleted.";
        assert_eq!(said(&library)[0].1, body);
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
    fn files_that_cannot_be_shown_need_the_user() {
        let mut away = subject(AccountState::FilesUnavailable);
        for (why, title) in [
            (FilesUnavailable::NoFuse, "Your files can't be shown"),
            (
                FilesUnavailable::PlaceTaken,
                "Something is in the place of your folder",
            ),
            (FilesUnavailable::TurnedOff, "Turn on your folder in Finder"),
        ] {
            away.status.files_unavailable = Some(why);
            let said = said(&away);
            assert_eq!(said.len(), 1);
            assert!(said[0].0.contains(title), "{said:?}");
            assert!(said[0].1.contains("Nothing was deleted."), "{said:?}");
        }
    }

    #[test]
    fn files_that_the_system_kept_are_told_with_their_place() {
        let kept = LostFolder {
            account: "a".to_owned(),
            name: "Work".to_owned(),
            marker: "0".repeat(32),
            storage: "/Users/ada/Asya Drive (kept)".to_owned(),
            at: 0,
            kept: true,
            unsure: false,
            waits: None,
        };
        let wanted = of_the_lost(&kept, "/Users/ada");
        assert_eq!(wanted.key, format!("kept.{}", kept.marker));
        assert_eq!(
            wanted.notification.title,
            Sentence::from("macOS kept files that didn't sync")
        );
        assert!(format!("{:?}", wanted.notification.body).contains("Asya Drive (kept)"));
        let maybe = LostFolder {
            unsure: true,
            ..kept.clone()
        };
        let maybe = of_the_lost(&maybe, "/Users/ada");
        assert_eq!(maybe.key, wanted.key);
        assert!(format!("{:?}", maybe.notification.title).contains("may have kept"));
        // More than one can be true of a folder, and each is told.
        let gone = LostFolder {
            kept: false,
            ..kept.clone()
        };
        assert_ne!(of_the_lost(&gone, "/Users/ada").key, wanted.key);
        let waits = LostFolder {
            waits: Some("a program holds it".to_owned()),
            ..gone
        };
        let waits = of_the_lost(&waits, "/Users/ada");
        assert_eq!(waits.key, format!("waits.{}", kept.marker));
        let body = format!("{:?}", waits.notification.body);
        assert!(body.contains("a program holds it") && body.contains("Asya Drive (kept)"));
    }

    #[test]
    fn what_a_file_manager_asked_for_is_told_for_an_hour() {
        let mut asked = subject(AccountState::UpToDate);
        let mut say = |what: NotAllDone, now| {
            asked.news = Some(News {
                number: 1,
                at: 1000,
                what,
            });
            let wanted = asked.news(now)?;
            assert_eq!(wanted.after, Duration::ZERO);
            Some((
                wanted.notification.title,
                wanted.notification.button.is_some(),
            ))
        };
        let stayed = NotAllDone::Stayed {
            bytes: 3 << 30,
            files: 2,
        };
        let title = |title: &str, has_button| Some((Sentence::from(title), has_button));
        assert_eq!(say(stayed.clone(), 1000), title("Freed up 3 GB", true));
        assert_eq!(say(stayed, 1000 + NEWS_FOR), None);
        let nothing = title("Nothing was freed", false);
        assert_eq!(say(NotAllDone::Unreachable(None), 1000), nothing);
        let later = title("It downloads later", false);
        assert_eq!(say(NotAllDone::Later(Some(FilesWait::Paused)), 1000), later);
    }

    fn telling(reason: NotOpenedReason, count: u64) -> Telling {
        Telling {
            files: FilesNotOpened {
                count,
                name: Some("Plan.odt".to_owned()),
                reason: Some(reason),
                size_bytes: Some(4 << 30),
                free_bytes: Some(1 << 30),
                retry_at: None,
            },
            number: 7,
            retry_in: Some(61),
        }
    }

    #[test]
    fn why_a_program_did_not_get_a_file_is_told_for_each_reason() {
        use NotOpenedReason as Reason;

        for (reason, title, body, button) in [
            (
                Reason::Offline,
                "Plan.odt needs the internet",
                "back online",
                "",
            ),
            (
                Reason::NoSpace,
                "Not enough space to open Plan.odt",
                "It needs 4 GB, and 1 GB is free on this disk.",
                FREE_UP,
            ),
            (
                Reason::SignedOut,
                "Sign in to open Plan.odt",
                "signed in to Home.",
                SIGN_IN,
            ),
            (
                Reason::PasswordStore,
                "Plan.odt couldn't be opened",
                "password store",
                OPEN,
            ),
            (
                Reason::Throttled,
                "Plan.odt couldn't be downloaded yet",
                "Microsoft asked Asya Drive to wait. Try again in a few minutes.",
                "",
            ),
            (
                Reason::Failed,
                "Plan.odt couldn't be downloaded",
                "OneDrive didn't answer",
                OPEN,
            ),
            (
                Reason::Gone,
                "Plan.odt is no longer on OneDrive",
                "deleted or moved",
                "",
            ),
            (
                Reason::Changed,
                "Plan.odt was just changed on OneDrive",
                "Open it again",
                "",
            ),
            (
                Reason::NoPermission,
                "You can't download Plan.odt",
                "OneDrive's website",
                "",
            ),
            (
                Reason::Malware,
                "Plan.odt wasn't downloaded",
                "Microsoft says it holds malware.",
                "",
            ),
            (
                Reason::Incomplete,
                "Plan.odt couldn't be downloaded",
                "isn't the whole file",
                OPEN,
            ),
            (
                Reason::Disk,
                "Plan.odt couldn't be opened",
                "still on OneDrive",
                OPEN,
            ),
        ] {
            let mut account = subject(AccountState::UpToDate);
            account.not_opened = Some(telling(reason, 1));
            let one = said(&account).remove(0);
            assert_eq!((one.0.as_str(), one.2.as_str()), (title, button));
            assert!(one.1.contains(body), "{reason:?}: {}", one.1);
            // Together they have one title, and the last one's reason.
            account.not_opened = Some(telling(reason, 3));
            let wanted = account.not_opened().unwrap();
            let title = plain(&wanted.notification.title);
            assert_eq!(title, "3 files couldn't be opened");
            assert_eq!(plain(&wanted.notification.body), one.1);
            assert!(!wanted.notification.quiet);
            assert_eq!(wanted.target.signs_in, reason == Reason::SignedOut);
            let page = if reason == Reason::NoSpace {
                Page::FilesHere
            } else {
                Page::Account
            };
            assert_eq!((wanted.target.page, wanted.news.as_str()), (page, "7"));
        }
    }

    #[test]
    fn a_wait_is_told_in_words() {
        for (seconds, text) in [
            (None, "in a few minutes"),
            (Some(-5), "in a minute"),
            (Some(60), "in a minute"),
            (Some(61), "in a few minutes"),
            (Some(15 * 60), "in 15 minutes"),
            (Some(60 * 60), "in an hour"),
            (Some(3 * 60 * 60), "in 3 hours"),
            (Some(i64::MAX), "in 2562047788015216 hours"),
        ] {
            assert_eq!(again_in(seconds), text, "{seconds:?}");
        }
    }

    #[test]
    fn a_long_download_can_be_stopped_and_makes_no_noise() {
        let mut account = subject(AccountState::Paused);
        account.long = Some(LongDownload {
            number: 5,
            name: "film.mp4".to_owned(),
            program: "player".to_owned(),
            left: 3 << 30,
        });
        let wanted = account.long().unwrap();
        let notification = &wanted.notification;
        assert_eq!(plain(&notification.title), "Downloading film.mp4");
        let body = plain(&notification.body);
        assert_eq!(body, "player opened it. 3 GB left.");
        assert_eq!(notification.button.as_deref(), Some("Stop"));
        assert!(notification.quiet);
        assert_eq!((wanted.target.stops, wanted.news.as_str()), (Some(5), "5"));
    }

    #[test]
    fn sizes_read_as_in_the_window() {
        for (bytes, text) in [
            (0, "0 bytes"),
            (1024, "1 KB"),
            (1_258_291, "1.2 MB"),
            (312 << 30, "312 GB"),
            (10 * (1 << 20) - 1, "10 MB"),
            ((1 << 40) - 1, "1 TB"),
        ] {
            assert_eq!(size(bytes), text, "{bytes}");
        }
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

    /// Once for each time it is found out, also after a restart, and not at all once the user has read it in the window.
    #[test]
    fn a_library_that_is_only_read_is_told_once() {
        let mut library = subject(AccountState::UpToDate);
        library.is_library = true;
        library.name = "Team - Plans".to_owned();
        assert_eq!(said(&library), []);
        library.read_only_since = Some(100);
        let expected = (
            "Team - Plans can only be read here".to_owned(),
            "What you change in its folder stays on this computer.".to_owned(),
            "Review".to_owned(),
        );
        assert_eq!(said(&library), [expected]);
        let may_tell = |library: &Subject, before: Option<i64>| {
            let told = Told {
                read_only: before,
                ..Told::default()
            };
            let wanted = library.read_only(Some(&told), AFTER.state).unwrap();
            assert_eq!(wanted.target.page, Page::Account);
            wanted.may_tell
        };
        assert!(may_tell(&library, None));
        assert!(!may_tell(&library, Some(100)));
        library.read_only_since = Some(200);
        assert!(may_tell(&library, Some(100)));
    }
}
