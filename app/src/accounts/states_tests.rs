use proptest::prelude::*;

use super::*;
use crate::accounts::format::tests::{NOW, clock};
use crate::accounts::system::as_here;

const MB: u64 = 1 << 20;

fn status(state: AccountState) -> AccountStatus {
    AccountStatus::new(state, "ada@example.com".to_owned())
}

fn shown(status: &AccountStatus) -> Header {
    with(status, None, None)
}

fn with(
    status: &AccountStatus,
    root: Option<&SyncRootStatus>,
    progress: Option<&SyncProgress>,
) -> Header {
    header(Facts {
        library: None,
        status,
        service: Service::ONEDRIVE,
        kind: AccountKind::Personal,
        path: Some("~/OneDrive"),
        root,
        progress,
        files: None,
        clock: &clock(),
    })
    .expect("a state of the folder")
}

fn texts(header: &Header) -> (&str, &str, &str) {
    (&header.title, &header.secondary.text, &header.primary.text)
}

#[test]
fn a_path_in_the_home_folder_starts_with_a_tilde() {
    let home = Some("/home/ada");
    for (path, short) in [
        ("/home/ada/OneDrive", "~/OneDrive"),
        ("/home/ada/a/b", "~/a/b"),
        ("/home/adam/OneDrive", "/home/adam/OneDrive"),
        // The daemon takes no bare `~`.
        ("/home/ada", "/home/ada"),
        ("/mnt/disk", "/mnt/disk"),
    ] {
        assert_eq!(tilde(path, home), short);
    }
    assert_eq!(tilde("/home/ada/x", None), "/home/ada/x");
    assert_eq!(tilde("/x", Some("/")), "/x");
}

/// DESIGN §5.6, "The folder on this computer".
#[test]
#[allow(clippy::too_many_lines, reason = "the table of DESIGN §5.6")]
fn every_problem_of_the_folder_has_its_row() {
    for (problem, tone, title, secondary, primary) in [
        (
            Some(FolderProblem::Missing),
            Tone::Warning,
            "Your OneDrive folder is missing",
            "Download again",
            "Locate folder…",
        ),
        (
            Some(FolderProblem::DiskNotConnected),
            Tone::Muted,
            "The disk with your OneDrive folder isn't connected",
            "Locate folder…",
            "Check again",
        ),
        (
            Some(FolderProblem::Replaced),
            Tone::Warning,
            "Another folder is in its place",
            "Use this folder…",
            "Locate folder…",
        ),
        (
            Some(FolderProblem::OtherTime),
            Tone::Warning,
            "Your folder and Asya Drive's record don't match",
            "Locate folder…",
            "Use this folder…",
        ),
        (
            Some(FolderProblem::Emptied),
            Tone::Warning,
            "Your OneDrive folder is empty",
            "Open folder",
            "Download again",
        ),
        (
            Some(FolderProblem::Unmarked),
            Tone::Warning,
            "Is this still your OneDrive folder?",
            "Locate folder…",
            "Go on with this folder…",
        ),
        (
            Some(FolderProblem::OthersCanWrite),
            Tone::Warning,
            "Other people can change your OneDrive folder",
            "Open folder",
            "Check again",
        ),
        (
            Some(FolderProblem::Unreadable),
            Tone::Warning,
            "Asya Drive can't open your OneDrive folder",
            "",
            "Check again",
        ),
        (
            Some(FolderProblem::ReadOnly),
            Tone::Warning,
            "Your OneDrive folder can't be changed",
            "Open folder",
            "Check again",
        ),
        (
            Some(FolderProblem::Unknown),
            Tone::Warning,
            "Asya Drive can't use your OneDrive folder",
            "Open folder",
            "Check again",
        ),
        (
            None,
            Tone::Warning,
            "Asya Drive can't use your OneDrive folder",
            "Open folder",
            "Check again",
        ),
    ] {
        let status = AccountStatus {
            folder_problem: problem,
            ..status(AccountState::FolderProblem)
        };
        let header = shown(&status);
        assert_eq!(texts(&header), (title, secondary, primary), "{problem:?}");
        assert_eq!(header.tone, tone, "{problem:?}");
        let (text, dot) = sidebar(
            AccountState::FolderProblem,
            Some(&status),
            None,
            Service::ONEDRIVE,
        );
        assert_eq!(dot, tone, "{problem:?}");
        assert_eq!(
            text,
            if tone == Tone::Muted {
                "Disk not connected"
            } else {
                "Needs attention"
            }
        );
        // A disk that is not there is never filled anew.
        if problem == Some(FolderProblem::DiskNotConnected) {
            assert!(!format!("{header:?}").contains("DownloadAgain"));
        }
    }
}

/// DESIGN §5.6, "OneDrive and Asya Drive's record of it".
#[test]
fn every_problem_with_onedrive_has_its_row() {
    let problem = |problem, retry_at| AccountStatus {
        problem,
        retry_at,
        ..status(AccountState::Waiting)
    };
    let at = Some(NOW + 3600);
    let header = shown(&problem(Some(TreeProblem::ChangesUnreadable), at));
    assert_eq!(
        texts(&header),
        (
            "Waiting to check OneDrive again",
            "Open folder",
            "Check now"
        )
    );
    assert!(
        header.detail.contains("again, at 11:25."),
        "{}",
        header.detail
    );
    let header = shown(&problem(Some(TreeProblem::ListedTooOften), None));
    assert!(header.detail.contains("does, for a few hours."));
    let header = shown(&problem(Some(TreeProblem::Throttled), None));
    assert_eq!(texts(&header), ("Waiting for Microsoft", "", "Open folder"));
    assert!(header.detail.ends_with("by itself in a few minutes."));
    let header = shown(&problem(Some(TreeProblem::Provider), None));
    assert_eq!(
        texts(&header),
        ("Waiting for Microsoft", "Open folder", "Check again")
    );
    let header = shown(&problem(Some(TreeProblem::DriveNotFound), None));
    assert_eq!(header.tone, Tone::Warning);
    assert!(header.detail.contains("it may have been closed"));
    // Asking again would not help, and before there is a folder neither would choosing one.
    let mut refused = problem(Some(TreeProblem::ProviderNotOffered), None);
    let header = shown(&refused);
    let refused_title = "This version of Asya Drive can't sync OneDrive";
    assert_eq!(header.title, refused_title);
    assert!(header.detail.contains("are kept as they are"));
    assert_eq!(header.secondary, Button::default());
    assert_ne!(header.primary.action, Some(Action::CheckNow));
    refused.state = AccountState::SetupNotFinished;
    assert_eq!(shown(&refused).title, header.title);
    refused.state = AccountState::SignedOut;
    let header = shown(&refused);
    assert_eq!(texts(&header), (refused_title, "", "Open folder"));
    assert!(!header.detail.contains("sign-in"));
    for other in [None, Some(TreeProblem::Unknown)] {
        assert_eq!(shown(&problem(other, None)).title, "Syncing is waiting");
    }
    for (what, text, dot) in [
        (
            Some(TreeProblem::ListedTooOften),
            "Waiting to check again",
            Tone::Muted,
        ),
        (
            Some(TreeProblem::Throttled),
            "Waiting for Microsoft",
            Tone::Muted,
        ),
        (
            Some(TreeProblem::DriveNotFound),
            "Needs attention",
            Tone::Warning,
        ),
        (None, "Needs attention", Tone::Warning),
    ] {
        assert_eq!(
            sidebar(
                AccountState::Waiting,
                Some(&problem(what, None)),
                None,
                Service::ONEDRIVE
            ),
            (text.to_owned(), dot)
        );
    }
    assert_eq!(
        sidebar(AccountState::Waiting, None, None, Service::ONEDRIVE).0,
        "Waiting",
        "nothing is claimed of a status that was not read"
    );
}

#[test]
#[allow(clippy::too_many_lines, reason = "the table of DESIGN §5.2")]
fn the_other_states_have_their_rows() {
    for (state, title, secondary, primary, text) in [
        (
            AccountState::SetupNotFinished,
            "Finish setting up",
            "",
            "Continue setup",
            "Setup not finished",
        ),
        (
            AccountState::SetupAgain,
            "Check your folder to go on",
            "",
            "Continue setup",
            "Needs attention",
        ),
        (
            AccountState::SafetyStop,
            "Syncing stopped to keep your files safe",
            "Open folder",
            "Review",
            "Needs attention",
        ),
        (
            AccountState::DiskFull,
            "Not enough disk space",
            "Choose folders…",
            "Check again",
            "Needs attention",
        ),
        (
            AccountState::Database,
            "Asya Drive can't use its record of your files",
            "Open folder",
            "Try again",
            "Needs attention",
        ),
        (
            AccountState::DatabaseNewer,
            "This account needs a newer Asya Drive",
            "",
            "Open folder",
            "Needs attention",
        ),
        (
            AccountState::Paused,
            "Paused",
            "Open folder",
            "Resume",
            "Paused",
        ),
        (
            AccountState::Metered,
            "Waiting for an unmetered network",
            "Sync anyway",
            "Open folder",
            "Large files wait",
        ),
        (
            AccountState::Offline,
            "Offline",
            "",
            "Open folder",
            "Offline",
        ),
        (
            AccountState::GettingReady,
            "Getting ready",
            "Pause",
            "Open folder",
            "Getting ready",
        ),
        (
            AccountState::Syncing,
            "Syncing",
            "Pause",
            "Open folder",
            "Syncing",
        ),
        (
            AccountState::UpToDate,
            "Up to date",
            "Pause",
            "Open folder",
            "Up to date",
        ),
    ] {
        let status = status(state);
        let header = shown(&status);
        assert_eq!(texts(&header), (title, secondary, primary), "{state:?}");
        assert_eq!(header.icon.is_empty(), header.spinner, "{state:?}");
        assert!(!header.detail.is_empty(), "{state:?}");
        assert_eq!(
            sidebar(state, Some(&status), None, Service::ONEDRIVE).0,
            text,
            "{state:?}"
        );
        assert!(
            header.icon.is_empty() || crate::icons::path_data(header.icon).is_some(),
            "{} is not bundled",
            header.icon
        );
    }
    for state in [
        AccountState::SignedOut,
        AccountState::KeyringLocked,
        AccountState::SecretStoreMissing,
        AccountState::NoDefaultKeyring,
        AccountState::DriveReplaced,
        AccountState::Unknown,
    ] {
        let status = status(state);
        let facts = Facts {
            library: None,
            status: &status,
            service: Service::ONEDRIVE,
            kind: AccountKind::Work,
            path: None,
            root: None,
            progress: None,
            files: None,
            clock: &clock(),
        };
        assert_eq!(header(facts), None, "{state:?}");
    }
}

#[test]
fn the_trash_is_named_when_emptying_it_helps() {
    let status = status(AccountState::DiskFull);
    let root = |trashed_bytes| SyncRootStatus {
        trashed_bytes,
        ..SyncRootStatus::default()
    };
    let detail = |bytes| with(&status, Some(&root(bytes)), None).detail;
    assert!(detail(Some(300 * MB)).ends_with(&as_here(
        "300 MB is in the trash from Asya Drive; emptying the trash frees it."
    )));
    for bytes in [Some(99 * MB), None] {
        assert!(detail(bytes).ends_with("Nothing was deleted."), "{bytes:?}");
    }
    assert_eq!(trashed(Some(&root(Some(0)))), "", "nothing to empty");
    assert_eq!(trashed(Some(&root(None))), "", "nobody knows");
    assert_eq!(trashed(Some(&root(Some(MB)))), "About 1 MB");
    assert_eq!(trashed(None), "");
}

#[test]
fn the_detail_while_syncing_counts_what_is_known() {
    let status = status(AccountState::Syncing);
    let detail = |progress: SyncProgress| with(&status, None, Some(&progress)).detail;
    let none = SyncProgress::default();
    assert_eq!(
        detail(SyncProgress {
            downloading: 1,
            bytes_left: 48 * MB,
            ..none.clone()
        }),
        "1 file downloading · 48 MB left"
    );
    assert_eq!(
        detail(SyncProgress {
            downloading: 1200,
            uploading: 2,
            ..none.clone()
        }),
        "1,200 downloading, 2 uploading"
    );
    // A drive that is being added: a few files on their way, and thousands of changes.
    assert_eq!(
        detail(SyncProgress {
            downloading: 8,
            bytes_left: 20 << 10,
            applying: 5385,
            ..none.clone()
        }),
        "8 files downloading · 20 KB left · 5,385 changes to apply"
    );
    // The daemon counts a file of unknown size as nothing.
    let on_their_way = |sizes: [Option<u64>; 2], queued| SyncProgress {
        downloading: 2,
        bytes_left: 20 << 10,
        transfers: sizes.map(|size| file("a", 0, size, queued)).to_vec(),
        ..none.clone()
    };
    assert_eq!(
        detail(on_their_way([Some(20 << 10), None], false)),
        "2 files downloading"
    );
    assert_eq!(
        detail(on_their_way([Some(1), Some(1)], false)),
        "2 files downloading · 20 KB left"
    );
    assert_eq!(
        detail(SyncProgress {
            confirming: 60,
            applying: 3,
            ..none.clone()
        }),
        "Checking with OneDrive whether 60 files were really deleted"
    );
    assert_eq!(
        detail(SyncProgress {
            applying: 1,
            ..none.clone()
        }),
        "Applying 1 change"
    );
    assert!(!detail(none).contains('0'), "no 0 is told as a fact");
    let three = SyncProgress {
        downloading: 3,
        ..SyncProgress::default()
    };
    assert_eq!(
        sidebar(
            AccountState::Syncing,
            Some(&status),
            Some(&three),
            Service::ONEDRIVE
        )
        .0,
        "Syncing 3 files"
    );
}

#[test]
fn up_to_date_says_when_and_what_is_left() {
    let mut status = AccountStatus {
        last_sync: Some(NOW - 120),
        files_waiting: Some(2),
        files_to_fix: Some(0),
        ..status(AccountState::UpToDate)
    };
    assert_eq!(
        shown(&status).detail,
        "Checked 2 minutes ago · 2 files wait"
    );
    assert_eq!(
        sidebar(
            AccountState::UpToDate,
            Some(&status),
            None,
            Service::ONEDRIVE
        ),
        ("Up to date".to_owned(), Tone::Success)
    );
    status.files_to_fix = Some(1);
    assert_eq!(
        shown(&status).detail,
        "Checked 2 minutes ago · 1 file can't sync · 2 files wait"
    );
    assert_eq!(
        sidebar(
            AccountState::UpToDate,
            Some(&status),
            None,
            Service::ONEDRIVE
        ),
        ("1 file can't sync".to_owned(), Tone::Warning)
    );
    // Those that only want to be looked at come after it, and never hide behind a green dot.
    status.files_to_review = Some(2);
    assert_eq!(
        shown(&status).detail,
        "Checked 2 minutes ago · 1 file can't sync · 2 files to review · 2 files wait"
    );
    let side = |status: &AccountStatus| {
        sidebar(
            AccountState::UpToDate,
            Some(status),
            None,
            Service::GOOGLE_DRIVE,
        )
    };
    assert_eq!(side(&status).0, "1 file can't sync");
    status.files_to_fix = Some(0);
    assert_eq!(
        side(&status),
        ("2 files to review".to_owned(), Tone::Warning)
    );
    status.files_to_review = Some(0);
    assert_eq!(side(&status), ("Up to date".to_owned(), Tone::Success));
}

/// A number that is absent is not 0.
#[test]
fn what_is_not_known_is_not_said_to_be_in_step() {
    let mut status = status(AccountState::UpToDate);
    let side = |status: &AccountStatus| {
        sidebar(
            AccountState::UpToDate,
            Some(status),
            None,
            Service::ONEDRIVE,
        )
    };
    assert_eq!(
        shown(&status).detail,
        "Files that can't sync aren't known yet"
    );
    assert_eq!(side(&status), ("Up to date".to_owned(), Tone::Muted));
    status.last_sync = Some(NOW - 120);
    assert_eq!(
        shown(&status).detail,
        "Checked 2 minutes ago · Files that can't sync aren't known yet"
    );
    assert_eq!(side(&status).1, Tone::Muted);
    status.files_to_fix = Some(0);
    assert_eq!(shown(&status).detail, "Checked 2 minutes ago");
    assert_eq!(side(&status).1, Tone::Success);
    status.last_sync = None;
    assert_eq!(
        shown(&status).detail,
        "Your folder and your OneDrive are in step."
    );
}

#[test]
fn the_folder_card_counts_only_until_everything_is_there() {
    let of = |synced_files, total_files| SyncProgress {
        synced_files,
        total_files,
        ..SyncProgress::default()
    };
    let line = |progress: SyncProgress| folder_card("~/OneDrive", Some(&progress), None, None).line;
    assert_eq!(
        line(of(Some(1000), Some(4000))),
        "1,000 of 4,000 files are on this computer"
    );
    assert_eq!(line(of(Some(4), Some(4))), "");
    assert_eq!(line(of(Some(4), None)), "");
    assert_eq!(
        folder_card("~/a\u{202E}b", None, None, None).path,
        "~/a\\u{202E}b"
    );
}

fn file(name: &str, done: u64, size: Option<u64>, queued: bool) -> Transfer {
    Transfer {
        name: name.to_owned(),
        folder: "Docs".to_owned(),
        direction: Direction::Download,
        done,
        size,
        queued,
        fetch: None,
        opened_by: None,
    }
}

#[test]
fn the_transfers_card_shows_three_and_counts_the_rest() {
    let view = transfers(&SyncProgress {
        transfers: vec![
            file("a.pdf", MB, Some(4 * MB), false),
            file("b", 512, None, false),
            file("c", 0, Some(1), true),
            file("d", 0, Some(1), true),
        ],
        more_transfers: 1996,
        ..SyncProgress::default()
    });
    assert_eq!(view.rows.len(), 3);
    assert_eq!(view.more, "and 1,997 more");
    assert_eq!(view.rows[0].figure, "1 MB of 4 MB");
    assert_eq!(view.rows[0].spoken, "a.pdf, downloading, 25 percent");
    assert_eq!(view.rows[1].figure, "512 bytes");
    assert_eq!(view.rows[2].figure, "queued");
    let one = transfers(&SyncProgress {
        transfers: vec![file("a", 0, Some(0), false)],
        ..SyncProgress::default()
    });
    assert_eq!(one.more, "");
}

fn entry(kind: ActivityKind, name: Option<&str>, folder: &str, count: u64) -> ActivityEntry {
    ActivityEntry {
        id: 7,
        kind,
        name: name.map(ToOwned::to_owned),
        folder: folder.to_owned(),
        count,
        at: NOW - 60,
        moved_from: None,
        other_name: None,
        opened_by: None,
    }
}

#[test]
fn the_activity_says_what_happened_where_and_when() {
    let row = |entry: &ActivityEntry| {
        activity(
            std::slice::from_ref(entry),
            0,
            Service::GOOGLE_DRIVE,
            &clock(),
        )
        .rows
        .remove(0)
    };
    let one = row(&entry(ActivityKind::Downloaded, Some("a.pdf"), "Docs", 1));
    assert_eq!(
        (
            one.name.as_str(),
            one.place.as_str(),
            one.action.as_str(),
            one.time.as_str()
        ),
        ("a.pdf", "Docs", "Downloaded", "1 minute ago")
    );
    assert!(one.shows);
    assert_eq!(one.id, "7");
    let many = row(&entry(ActivityKind::Downloaded, None, "", 1200));
    assert_eq!(many.name, "1,200 files");
    assert_eq!(many.place, "Top level");
    assert!(!many.shows);
    let moved = row(&ActivityEntry {
        moved_from: Some("Old/a.pdf".to_owned()),
        ..entry(ActivityKind::Moved, Some("a.pdf"), "New", 1)
    });
    assert_eq!(
        moved.place,
        "\u{2068}New\u{2069} · was \u{2068}Old/a.pdf\u{2069}"
    );
    let kept = row(&ActivityEntry {
        other_name: Some("a (kept).pdf".to_owned()),
        ..entry(ActivityKind::KeptBoth, Some("a.pdf"), "", 1)
    });
    assert!(kept.place.contains("also as \u{2068}a (kept).pdf\u{2069}"));
    for kind in [
        ActivityKind::Downloaded,
        ActivityKind::Updated,
        ActivityKind::KeptBoth,
        ActivityKind::FolderAdded,
        ActivityKind::Moved,
        ActivityKind::Trashed,
        ActivityKind::OnlineOnlyRemoved,
        ActivityKind::Uploaded,
        ActivityKind::UpdatedThere,
        ActivityKind::FolderAddedThere,
        ActivityKind::MovedThere,
        ActivityKind::Recycled,
        ActivityKind::Kept,
        ActivityKind::RemovedHere,
        ActivityKind::Unknown,
    ] {
        let row = row(&entry(kind, None, "", 2));
        assert!(crate::icons::path_data(row.icon).is_some(), "{}", row.icon);
        assert_eq!(row.action == "Changed", kind == ActivityKind::Unknown);
        assert!(!row.action.contains(['{', '}']) && !row.action.contains("OneDrive"));
    }
}

#[test]
fn what_was_done_on_the_drive_says_where() {
    let row = |entry: &ActivityEntry| activity_row(entry, Service::ONEDRIVE, &clock());
    let moved = row(&ActivityEntry {
        moved_from: Some("Old/a.pdf".to_owned()),
        ..entry(ActivityKind::MovedThere, Some("a.pdf"), "New", 1)
    });
    assert_eq!(moved.action, "Moved on OneDrive");
    assert!(moved.shows && moved.place.contains("was \u{2068}Old/a.pdf\u{2069}"));
    let folders = row(&entry(ActivityKind::FolderAddedThere, None, "", 3));
    assert_eq!(folders.name, "3 folders");
    let gone = row(&entry(ActivityKind::Recycled, Some("a.pdf"), "New", 1));
    assert!(!gone.shows, "it is not here any more");
    assert_eq!(gone.action, "Moved to recycle bin");
    let google = |kind| {
        let entry = entry(kind, Some("a.pdf"), "New", 1);
        activity_row(&entry, Service::GOOGLE_DRIVE, &clock()).action
    };
    assert_eq!(google(ActivityKind::Recycled), "Trashed on Google Drive");
    assert_eq!(
        google(ActivityKind::Trashed),
        as_here("Trashed on this computer")
    );
}

#[test]
fn a_folder_that_was_left_out_says_what_became_of_it() {
    let left = |count| {
        let entry = entry(ActivityKind::RemovedHere, Some("Photos"), "", count);
        activity_row(&entry, Service::ONEDRIVE, &clock())
    };
    let gone = left(0);
    assert_eq!(
        gone.action,
        as_here("Removed from this computer (in the trash)")
    );
    assert!(!gone.shows && !gone.stayed, "it is not here any more");
    let partly = left(1200);
    assert_eq!(partly.action, "Partly removed; 1,200 files stayed");
    assert!(partly.shows && partly.stayed, "it leads to what stayed");
}

#[test]
fn an_account_that_only_downloads_says_so_and_offers_more() {
    let card = |root: Option<&SyncRootStatus>| folder_card("~/OneDrive", None, None, root);
    assert_eq!(card(None).note, "", "not known");
    let root = |two_way| SyncRootStatus {
        two_way,
        ..SyncRootStatus::default()
    };
    let one_way = card(Some(&root(false)));
    assert!(one_way.note.contains("stays on this computer"));
    assert_eq!(one_way.both_ways.action, Some(Action::SyncBothWays));
    let both = card(Some(&root(true)));
    assert_eq!((both.note, both.both_ways), ("", Button::default()));
}

#[test]
fn only_what_is_there_can_be_shown() {
    let path = |kind, name, folder, count| activity_path(&entry(kind, name, folder, count));
    assert_eq!(
        path(ActivityKind::Moved, Some("b"), "a", 1).as_deref(),
        Some("a/b")
    );
    assert_eq!(
        path(ActivityKind::Updated, Some("b"), "", 1).as_deref(),
        Some("b")
    );
    assert_eq!(path(ActivityKind::Trashed, Some("b"), "a", 1), None);
    assert_eq!(path(ActivityKind::Downloaded, None, "a", 12), None);
    assert_eq!(path(ActivityKind::Downloaded, Some(".."), "a", 1), None);
}

#[test]
fn a_file_manager_that_shows_nothing_is_told() {
    let said = |result, own| not_shown(result, "a.pdf", "~/OneDrive", own);
    assert_eq!(said(ShowResult::Shown, false), None);
    assert_eq!(said(ShowResult::Cancelled, false), None);
    assert_eq!(said(ShowResult::Gone, true), None, "the page says it");
    assert_eq!(
        said(ShowResult::Gone, false).map(|said| said.0).as_deref(),
        Some("\u{2068}a.pdf\u{2069} isn't there any more.")
    );
    assert_eq!(
        said(ShowResult::Failed, true)
            .and_then(|said| said.1)
            .as_deref(),
        Some("~/OneDrive")
    );
}

proptest! {
    /// Whatever the daemon says, a bar is filled between nothing and all of it, and no character
    /// that could turn the text around reaches the window.
    #[test]
    fn a_transfer_never_leaves_its_bar(
        done in any::<u64>(),
        size in any::<Option<u64>>(),
        name in "[ab\u{202E}\n]{1,8}",
    ) {
        let view = transfers(&SyncProgress {
            transfers: vec![file(&name, done, size, false)],
            ..SyncProgress::default()
        });
        prop_assert!((0.0..=1.0).contains(&view.rows[0].filled));
        // Not inside the macro, which takes the text of its condition for a format.
        let raw = ['\u{202E}', '\n'];
        prop_assert!(!view.rows[0].name.contains(raw));
        prop_assert!(!view.rows[0].spoken.contains(raw));
    }
}

// ---- Files on demand (DESIGN §20.6, §20.7) --------------------------------------------------------

/// Files that download when they are opened, of which enough can be freed.
fn on_demand() -> FilesHere {
    FilesHere {
        freeable_bytes: Some(3 << 30),
        ..FilesHere::new(
            asya_drive_ipc::types::FilesMode::WhenOpened,
            asya_drive_ipc::types::WhenOpened::new(
                asya_drive_ipc::types::WhenOpenedResult::Possible,
            ),
        )
    }
}

fn with_files(state: AccountState, files: &FilesHere) -> Header {
    let status = status(state);
    header(Facts {
        library: None,
        status: &status,
        service: Service::ONEDRIVE,
        kind: AccountKind::Personal,
        path: Some("~/OneDrive"),
        root: None,
        progress: None,
        files: Some(files),
        clock: &clock(),
    })
    .expect("a state of the folder")
}

fn fetched(name: &str, program: Option<&str>) -> Transfer {
    Transfer {
        name: name.to_owned(),
        folder: "Work".to_owned(),
        direction: Direction::Download,
        done: MB,
        size: Some(4 * MB),
        queued: false,
        fetch: Some(7),
        opened_by: program.map(ToOwned::to_owned),
    }
}

#[test]
fn files_that_cannot_be_shown_say_that_nothing_was_deleted() {
    for (why, title, helps) in [
        (
            Some(FilesUnavailable::NoFuse),
            "Your files can't be shown",
            "Install it, and ~/OneDrive is back",
        ),
        (
            Some(FilesUnavailable::NotAllowed),
            "Your files can't be shown",
            "doesn't let Asya Drive show files",
        ),
        (
            Some(FilesUnavailable::PlaceTaken),
            "Something is in the place of your folder",
            "Move them elsewhere",
        ),
        (
            Some(FilesUnavailable::TurnedOff),
            "Turn on your folder in Finder",
            "choose Enable",
        ),
        (
            Some(FilesUnavailable::System),
            "Your files can't be shown",
            "reported an error",
        ),
        (None, "Your files can't be shown", "reported an error"),
    ] {
        let status = AccountStatus {
            files_unavailable: why,
            ..status(AccountState::FilesUnavailable)
        };
        let header = shown(&status);
        assert_eq!(header.title, title);
        assert!(plain(&header.detail).contains(helps), "{}", header.detail);
        assert!(
            header.detail.to_lowercase().contains("nothing was deleted"),
            "{}",
            header.detail
        );
        let (secondary, primary) = match why {
            Some(FilesUnavailable::PlaceTaken) => (Some(Action::OpenFolder), Action::CheckNow),
            // It is turned on there.
            Some(FilesUnavailable::TurnedOff) => (Some(Action::CheckNow), Action::OpenFolder),
            _ => (None, Action::CheckNow),
        };
        assert_eq!(header.primary.action, Some(primary));
        assert_eq!(header.secondary.action, secondary);
    }
    let moving = shown(&status(AccountState::MovingFiles));
    assert!(moving.spinner && moving.detail.ends_with("Nothing is deleted."));
}

#[test]
fn a_full_disk_offers_what_brings_space_at_once() {
    let mut files = on_demand();
    let header = with_files(AccountState::DiskFull, &files);
    assert_eq!(header.secondary.action, Some(Action::ManageFiles));
    assert_eq!(header.secondary.text, "Free up space");
    files.freeable_bytes = Some(0);
    let header = with_files(AccountState::DiskFull, &files);
    assert_eq!(header.secondary.action, Some(Action::ChooseFolders));
    let offline = with_files(AccountState::Offline, &files);
    assert!(offline.detail.contains("online only open when"));
}

#[test]
fn a_file_that_was_opened_is_what_the_user_waits_for() {
    let progress = |transfers: Vec<Transfer>| SyncProgress {
        downloading: 5,
        transfers,
        ..SyncProgress::default()
    };
    let detail =
        |state, progress: &SyncProgress| plain(&with(&status(state), None, Some(progress)).detail);
    let one = progress(vec![fetched("Plan.odt", Some("Writer"))]);
    assert_eq!(
        detail(AccountState::Syncing, &one),
        "Downloading Plan.odt for Writer"
    );
    assert_eq!(
        detail(AccountState::Paused, &one),
        "Nothing syncs until you resume. Downloading Plan.odt, because it was opened."
    );
    let two = progress(vec![fetched("a", None), fetched("b", None)]);
    assert_eq!(
        detail(AccountState::Syncing, &two),
        "Downloading 2 opened files · 6 MB left"
    );
    assert!(detail(AccountState::Paused, &two).ends_with("because they were opened."));

    // It comes first, whatever the daemon's order is, and only it can be stopped.
    let other = Transfer {
        fetch: None,
        ..fetched("other", None)
    };
    let view = transfers(&progress(vec![
        other,
        fetched("Plan.odt", Some("Wri\nter")),
    ]));
    assert_eq!(view.rows[0].fetch, "7");
    assert!(
        plain(&view.rows[0].by).starts_with("Opened by Wri") && !view.rows[0].by.contains('\n')
    );
    assert!(view.rows[1].fetch.is_empty() && view.rows[1].stop.is_empty());
}

fn plain(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

#[test]
fn the_activity_of_files_on_demand() {
    let row = |entry: &ActivityEntry| activity_row(entry, Service::ONEDRIVE, &clock());
    let freed = row(&entry(ActivityKind::FreedUp, None, "", 12));
    assert_eq!((&*freed.action, &*freed.name), ("Freed up", "12 files"));
    let kept = row(&entry(ActivityKind::AlwaysKept, Some("Music"), "", 1));
    assert_eq!((&*kept.action, &*kept.name), ("Always kept", "Music"));
    let opened = row(&ActivityEntry {
        opened_by: Some("Wri\u{202E}ter".to_owned()),
        ..entry(ActivityKind::Downloaded, Some("a.pdf"), "Work", 1)
    });
    assert!(plain(&opened.place).starts_with("Work · opened by Wri"));
    assert!(!opened.place.contains('\u{202E}') && opened.spoken.contains("opened by"));
}

#[test]
fn no_state_is_told_by_colour_alone() {
    for (state, tone, wanted) in [
        (AccountState::UpToDate, Tone::Success, Mark::Done),
        (AccountState::Syncing, Tone::Accent, Mark::Working),
        (AccountState::GettingReady, Tone::Accent, Mark::Working),
        (AccountState::Paused, Tone::Muted, Mark::Paused),
        (AccountState::Offline, Tone::Muted, Mark::Waits),
        (AccountState::SignedOut, Tone::Warning, Mark::Attention),
        // Files that never arrive, and an answer about them that did not come.
        (AccountState::UpToDate, Tone::Warning, Mark::Attention),
        (AccountState::UpToDate, Tone::Muted, Mark::Waits),
        (AccountState::Unknown, Tone::Muted, Mark::Waits),
    ] {
        assert_eq!(mark(state, tone), wanted, "{state:?}, {tone:?}");
    }
}
