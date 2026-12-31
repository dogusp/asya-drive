use std::collections::HashSet;

use super::*;
use crate::accounts::format::tests::{NOW, clock};
use crate::accounts::system::as_here;

fn counted_in(group: IssueGroup, section: IssueSection, count: u64) -> IssueCount {
    IssueCount {
        group,
        section,
        count,
        oldest_at: None,
        newest_at: None,
        retry_at: None,
        news: false,
    }
}

fn item(name: &str, folder: &str) -> IssueItem {
    IssueItem {
        id: "1".to_owned(),
        item: None,
        name: name.to_owned(),
        folder: folder.to_owned(),
        reason: None,
        same_name: None,
        detail: None,
        trashed: None,
        local: true,
        since: NOW,
        retry_at: None,
    }
}

/// A document of a Google account.
fn document(reason: Option<IssueReason>) -> IssueItem {
    IssueItem {
        item: Some("made-up-1".to_owned()),
        reason,
        ..item("Plan.desktop", "Work")
    }
}

/// Nothing is open or under way, and changes go both ways.
const BOTH_WAYS: Stands = Stands {
    opened: false,
    busy: false,
    two_way: true,
};

const ONE_WAY: Stands = Stands {
    opened: false,
    busy: false,
    two_way: false,
};

/// What the buttons of a file ask for.
fn asks(row: &ListRow) -> Vec<Action> {
    std::iter::once(&row.button)
        .chain(&row.more)
        .filter_map(|button| button.action)
        .collect()
}

fn all(groups: Vec<IssueCount>) -> SyncIssues {
    SyncIssues {
        known: true,
        groups,
    }
}

fn shown(root: &SyncRootStatus, issues: &SyncIssues) -> BannersView {
    banners(
        AccountState::UpToDate,
        Some(root),
        Some(issues),
        0,
        None,
        Service::ONEDRIVE,
        OnDemand::default(),
    )
}

#[test]
fn every_group_has_its_words_and_names_the_service() {
    for service in [Service::ONEDRIVE, Service::GOOGLE_DRIVE, Service::UNKNOWN] {
        let mut titles = HashSet::new();
        for known in GROUPS {
            for count in [1, 2] {
                let count = counted_in(known.of, IssueSection::Fix, count);
                let title = title(&count, service);
                let text = sentence(&count, service, &clock());
                assert!(titles.insert(title.clone()), "{title} twice");
                assert_ne!(text, "");
                for text in [&title, &text] {
                    assert!(!text.contains(['{', '}']), "{text}");
                    assert!(service.is_onedrive || !text.contains("OneDrive"), "{text}");
                }
                assert!(
                    text.starts_with(|first: char| first.is_uppercase()),
                    "{text}"
                );
            }
        }
    }
    let unknown = counted_in(IssueGroup::Unknown, IssueSection::Fix, 3);
    assert_eq!(title(&unknown, Service::ONEDRIVE), "3 files don't sync");
    assert!(!opens(&unknown), "the daemon takes no name it did not give");
}

#[test]
fn a_reason_has_one_row_and_no_place_left_open() {
    let mut reasons = HashSet::new();
    for (reason, _) in REASONS {
        let item = IssueItem {
            reason: Some(*reason),
            ..item("a", "")
        };
        let text = super::reason(IssueGroup::RenameThere, &item, Service::GOOGLE_DRIVE);
        assert!(!text.contains(['{', '}']) && !text.contains("OneDrive"));
        assert!(reasons.insert(text));
    }
}

#[test]
fn what_waited_for_a_day_can_be_tried_again() {
    let mut count = counted_in(IssueGroup::TryLater, IssueSection::Waiting, 2);
    count.retry_at = Some(NOW + 3600);
    assert!(sentence(&count, Service::ONEDRIVE, &clock()).ends_with("tries again at 11:25."));
    assert_eq!(button(&count, true), None);
    count.section = IssueSection::Fix;
    assert!(sentence(&count, Service::ONEDRIVE, &clock()).starts_with("For more than a day now. "));
    assert_eq!(button(&count, false), Some(GroupButton::Retry));
    count.retry_at = None;
    assert!(sentence(&count, Service::ONEDRIVE, &clock()).ends_with("tries again by itself."));
    let stands = Stands {
        opened: true,
        busy: true,
        two_way: true,
    };
    let row = group_row(&count, stands, Service::ONEDRIVE, &clock());
    assert!(row.opens && row.opened && row.button.busy);
    assert_eq!(row.button.text, "Try again");
}

#[test]
fn a_file_changed_in_the_trash_says_where_it_is_and_is_not_shown() {
    let count = counted_in(IssueGroup::ChangedInTrash, IssueSection::Fix, 2);
    assert_eq!(
        title(&count, Service::ONEDRIVE),
        as_here("2 files were changed as they went to the trash")
    );
    assert_eq!(button(&count, true), Some(GroupButton::Read));
    let mut item = item("plan.txt", "Notes");
    item.trashed = Some("/home/ada/.local/share/Trash/files/plan\u{202E}.txt".to_owned());
    let row = file_row(
        IssueGroup::ChangedInTrash,
        &item,
        ONE_WAY,
        Service::ONEDRIVE,
    );
    assert_eq!(row.reason, as_here("In the trash:"));
    assert!(row.path.ends_with("plan\\u{202E}.txt"));
    assert!(!row.shows, "another file may be at its old place");
    item.trashed = None;
    let row = file_row(
        IssueGroup::ChangedInTrash,
        &item,
        ONE_WAY,
        Service::ONEDRIVE,
    );
    assert_eq!(
        row.reason,
        as_here("It couldn't be looked at in the trash.")
    );
    assert_eq!(row.path, "");
    // Google Drive has a trash too.
    let row = file_row(
        IssueGroup::ChangedInTrash,
        &item,
        ONE_WAY,
        Service::GOOGLE_DRIVE,
    );
    assert!(
        row.reason
            .ends_with(&as_here("in the trash on this computer."))
    );
    assert_eq!(
        title(&count, Service::GOOGLE_DRIVE),
        as_here("2 files were changed as they went to the trash on this computer")
    );
}

#[test]
fn a_file_is_shown_only_when_it_is_here_and_its_path_is_safe() {
    let path = |item: &IssueItem| file_path(IssueGroup::Unreadable, item);
    assert_eq!(path(&item("a", "b/c")).as_deref(), Some("b/c/a"));
    assert_eq!(path(&item("a", "")).as_deref(), Some("a"));
    assert_eq!(path(&item("..", "b")), None);
    let there = IssueItem {
        local: false,
        ..item("a", "b")
    };
    assert_eq!(path(&there), None);
}

#[test]
fn details_show_only_when_they_are_open() {
    let mut item = item("a\u{202E}b", "");
    item.detail = Some("status 403".to_owned());
    let closed = file_row(IssueGroup::NotAsListed, &item, ONE_WAY, Service::ONEDRIVE);
    assert!(closed.opens && closed.details.is_empty());
    assert_eq!(closed.title, "a\\u{202E}b");
    assert_eq!(closed.text, "Top level");
    let opened = Stands {
        opened: true,
        ..ONE_WAY
    };
    let open = file_row(IssueGroup::NotAsListed, &item, opened, Service::ONEDRIVE);
    assert_eq!(open.details, "status 403");
    item.detail = Some("  ".to_owned());
    assert!(!file_row(IssueGroup::NotAsListed, &item, opened, Service::ONEDRIVE).opens);
}

#[test]
fn at_most_two_banners_show_and_the_rest_are_links() {
    let root = SyncRootStatus {
        trash_problem: Some(TrashProblem::NoTrash),
        trash_waiting: 3,
        trash_command: Some("sudo true".to_owned()),
        free_bytes: Some(1 << 30),
        low_space: true,
        ..SyncRootStatus::default()
    };
    let mut photos = counted_in(IssueGroup::LivePhoto, IssueSection::Info, 5);
    photos.news = true;
    let issues = all(vec![
        counted_in(IssueGroup::RenameThere, IssueSection::Fix, 2),
        counted_in(IssueGroup::Unreadable, IssueSection::Fix, 1),
        counted_in(IssueGroup::ChangedInTrash, IssueSection::Fix, 1),
        counted_in(IssueGroup::InUse, IssueSection::Waiting, 9),
        photos,
    ]);
    let view = shown(&root, &issues);
    assert_eq!(view.rows.len(), 2);
    assert!(view.rows[0].text.contains("3 changes from OneDrive"));
    assert_eq!(view.rows[0].command, "sudo true");
    assert!(view.rows[1].text.starts_with("Only 1 GB is left"));
    let links: Vec<&str> = view.also.iter().map(|link| link.text.as_str()).collect();
    assert_eq!(
        links,
        [
            "3 files can't sync",
            &as_here("1 file was changed as it went to the trash"),
            "5 Live Photos with only the still picture",
        ]
    );

    let view = shown(&SyncRootStatus::default(), &issues);
    assert_eq!(view.rows[0].text, "3 files can't sync.");
    assert_eq!(view.rows[0].button.action, Some(Action::ReviewFiles));
    assert_eq!(view.also.len(), 1);
}

#[test]
fn a_full_drive_comes_first_and_pushes_the_disk_to_the_links() {
    let root = SyncRootStatus {
        trash_problem: Some(TrashProblem::NoTrash),
        free_bytes: Some(1 << 30),
        low_space: true,
        ..SyncRootStatus::default()
    };
    let issues = all(vec![counted_in(
        IssueGroup::Quota,
        IssueSection::Waiting,
        12,
    )]);
    let view = shown(&root, &issues);
    assert!(
        view.rows[0]
            .text
            .contains("no space left on OneDrive, so 12 files wait")
    );
    assert_eq!(view.also.len(), 1);
    assert_eq!(view.also[0].text, "Little space on this disk");
    assert_eq!(view.also[0].action, Some(Action::CheckNow));
}

#[test]
fn a_file_the_drive_refused_can_be_tried_again() {
    for group in [IssueGroup::Refused, IssueGroup::UploadPermission] {
        let count = counted_in(group, IssueSection::Fix, 1);
        assert_eq!(button(&count, true), Some(GroupButton::Retry));
        assert!(!sentence(&count, Service::ONEDRIVE, &clock()).contains("more than a day"));
    }
}

#[test]
fn a_figure_that_is_not_known_is_not_said() {
    let root = SyncRootStatus {
        trash_problem: Some(TrashProblem::Failed),
        ..SyncRootStatus::default()
    };
    let text = &shown(&root, &all(Vec::new())).rows[0].text;
    assert!(text.contains("so changes from OneDrive") && !text.contains('0'));
    // Low space without a figure, or a small trash, is not worth a sentence.
    let root = SyncRootStatus {
        low_space: true,
        ..SyncRootStatus::default()
    };
    assert_eq!(shown(&root, &all(Vec::new())), BannersView::default());
    for trashed_bytes in [Some(1 << 20), Some(0), None] {
        let root = SyncRootStatus {
            low_space: true,
            free_bytes: Some(5 << 20),
            trashed_bytes,
            ..SyncRootStatus::default()
        };
        assert_eq!(
            shown(&root, &all(Vec::new())).rows[0].text,
            "Only 5 MB is left on this disk."
        );
    }
}

#[test]
fn a_state_with_a_header_of_its_own_has_no_banners() {
    let issues = all(vec![counted_in(
        IssueGroup::Unreadable,
        IssueSection::Fix,
        1,
    )]);
    for state in [
        AccountState::SafetyStop,
        AccountState::SignedOut,
        AccountState::FolderProblem,
        AccountState::DiskFull,
    ] {
        assert_eq!(
            banners(
                state,
                None,
                Some(&issues),
                0,
                None,
                Service::ONEDRIVE,
                OnDemand::default()
            ),
            BannersView::default(),
            "{state:?}"
        );
    }
    assert_eq!(
        banners(
            AccountState::Paused,
            None,
            Some(&issues),
            0,
            None,
            Service::ONEDRIVE,
            OnDemand::default()
        )
        .rows
        .len(),
        1
    );
}

#[test]
fn the_link_is_there_for_what_only_waits_too() {
    assert_eq!(link(None), Button::default());
    assert_eq!(link(Some(&all(Vec::new()))), Button::default());
    let waiting = all(vec![counted_in(
        IssueGroup::InUse,
        IssueSection::Waiting,
        1,
    )]);
    assert_eq!(link(Some(&waiting)).action, Some(Action::ReviewFiles));
}

#[test]
fn a_full_google_storage_says_what_counts_in_it() {
    let quota = all(vec![counted_in(
        IssueGroup::Quota,
        IssueSection::Waiting,
        3,
    )]);
    let view = banners(
        AccountState::UpToDate,
        None,
        Some(&quota),
        0,
        None,
        Service::GOOGLE_DRIVE,
        OnDemand::default(),
    );
    assert_eq!(
        view.rows[0].text,
        "Your Google storage is full, so 3 files wait to be uploaded. They are safe on this \
         computer, and downloads go on. Free up space in Drive, Gmail or Photos (the trash on Google \
         Drive counts too) or get more from Google."
    );
}

#[test]
fn the_end_of_a_sign_in_stands_after_the_disk_and_before_the_files() {
    let ends = || {
        let banner = BannerView {
            text: "This sign-in ends on 12 Dec.".to_owned(),
            button: Button::new("Sign in", Action::SignIn),
            ..BannerView::default()
        };
        Some((banner, "Your sign-in ends soon".to_owned()))
    };
    let broken = all(vec![counted_in(
        IssueGroup::Unreadable,
        IssueSection::Fix,
        2,
    )]);
    let view = banners(
        AccountState::UpToDate,
        None,
        Some(&broken),
        0,
        ends(),
        Service::GOOGLE_DRIVE,
        OnDemand::default(),
    );
    assert_eq!(view.rows[0].button.action, Some(Action::SignIn));
    assert_eq!(view.rows[1].button.action, Some(Action::ReviewFiles));
    // Without room it is a link that still leads to signing in.
    let full = SyncRootStatus {
        free_bytes: Some(1 << 20),
        low_space: true,
        ..SyncRootStatus::default()
    };
    let quota = all(vec![counted_in(
        IssueGroup::Quota,
        IssueSection::Waiting,
        3,
    )]);
    let view = banners(
        AccountState::UpToDate,
        Some(&full),
        Some(&quota),
        0,
        ends(),
        Service::GOOGLE_DRIVE,
        OnDemand::default(),
    );
    assert_eq!(view.also[0].text, "Your sign-in ends soon");
    assert_eq!(view.also[0].action, Some(Action::SignIn));
    // Signed out already, the header says it.
    let gone = banners(
        AccountState::SignedOut,
        None,
        None,
        0,
        ends(),
        Service::GOOGLE_DRIVE,
        OnDemand::default(),
    );
    assert_eq!(gone, BannersView::default());
}

#[test]
fn a_group_says_something_else_where_google_drive_means_something_else() {
    for own in GOOGLES {
        let count = counted_in(own.of, IssueSection::Waiting, 2);
        let title = title(&count, Service::GOOGLE_DRIVE);
        assert_ne!(title, super::title(&count, Service::ONEDRIVE));
        let text = sentence(&count, Service::GOOGLE_DRIVE, &clock());
        assert!(
            !text.contains(['{', '}']) && !text.contains("notebook"),
            "{text}"
        );
        assert!(GROUPS.iter().any(|known| known.of == own.of));
    }
}

#[test]
fn what_is_told_until_it_is_read_can_be_read() {
    for known in GROUPS.iter().chain(LIBRARIES) {
        let count = counted_in(known.of, IssueSection::Fix, 1);
        let closes = matches!(
            button(&count, true),
            Some(GroupButton::Read | GroupButton::Leave)
        );
        // What the user leaves here is told of again only when another joins.
        assert_eq!(
            closes
                && ![
                    IssueGroup::OnlyHere,
                    IssueGroup::NoAccess,
                    IssueGroup::ReadOnlyHere
                ]
                .contains(&known.of),
            known.of.is_notice(),
            "{:?}",
            known.of
        );
    }
}

/// It is not the user's own drive (DESIGN §22.13).
#[test]
fn no_group_of_a_library_says_your_onedrive() {
    let service = Service::LIBRARY;
    for known in GROUPS.iter().chain(LIBRARIES) {
        let mut count = counted_in(known.of, IssueSection::Fix, 2);
        count.news = true;
        let row = group_row(&count, BOTH_WAYS, service, &clock());
        let page = banners(
            AccountState::UpToDate,
            None,
            Some(&all(vec![count.clone()])),
            0,
            None,
            service,
            OnDemand::default(),
        );
        let said = format!("{row:?}{page:?}");
        for wrong in ["your OneDrive", "Your OneDrive", "your library"] {
            assert!(!said.contains(wrong), "{:?}: {said}", known.of);
        }
        assert!(!sentence(&count, service, &clock()).contains(['{', '}']));
    }
}

#[test]
fn what_a_library_refused_leads_to_its_page() {
    for group in [IssueGroup::ReadOnlyHere, IssueGroup::CheckedOutThere] {
        let count = counted_in(group, IssueSection::Fix, 2);
        let row = group_row(&count, BOTH_WAYS, Service::LIBRARY, &clock());
        assert!(asks(&row).contains(&Action::OpenSite), "{group:?}");
    }
}

#[test]
fn a_deleted_link_can_always_come_back_and_its_document_goes_only_both_ways() {
    let count = counted_in(IssueGroup::LinkDeleted, IssueSection::Fix, 3);
    let google = Service::GOOGLE_DRIVE;
    let both = group_row(&count, BOTH_WAYS, google, &clock());
    assert_eq!(both.button.text, "Bring back all links");
    assert_eq!(asks(&both), [Action::BinDocuments]);
    let one = group_row(&count, ONE_WAY, google, &clock());
    assert_eq!(one.button.text, "Bring back all links");
    assert_eq!(one.more, [] as [crate::accounts::view::Button; 0]);

    let row = file_row(IssueGroup::LinkDeleted, &document(None), BOTH_WAYS, google);
    assert_eq!(
        asks(&row),
        [Action::BringBackLink, Action::BinDocument, Action::SeeOnWeb]
    );
    let row = file_row(IssueGroup::LinkDeleted, &document(None), ONE_WAY, google);
    assert_eq!(asks(&row), [Action::BringBackLink, Action::SeeOnWeb]);
    // While one is being done, the browser can still show it.
    let busy = Stands {
        busy: true,
        ..BOTH_WAYS
    };
    let row = file_row(IssueGroup::LinkDeleted, &document(None), busy, google);
    assert!(row.button.busy && row.more[0].busy && !row.more[1].busy);
}

#[test]
fn a_document_in_the_trash_is_restored_unless_the_drive_did_not() {
    let google = Service::GOOGLE_DRIVE;
    let count = counted_in(IssueGroup::LinkInTrash, IssueSection::Fix, 1);
    let group = group_row(&count, BOTH_WAYS, google, &clock());
    assert_eq!(group.button.text, "Restore all");
    assert_eq!(group.more[0].text, "Open Google Drive's trash");
    let group = group_row(&count, ONE_WAY, google, &clock());
    assert_eq!(group.button, Button::default());
    assert_eq!(asks(&group), [Action::SeeWebTrash]);

    let row = |reason, stands| file_row(IssueGroup::LinkInTrash, &document(reason), stands, google);
    assert_eq!(
        asks(&row(None, BOTH_WAYS)),
        [Action::RestoreDocument, Action::SeeOnWeb]
    );
    assert_eq!(asks(&row(None, ONE_WAY)), [Action::SeeOnWeb]);
    let refused = row(Some(IssueReason::NotRestored), BOTH_WAYS);
    assert_eq!(asks(&refused), [Action::SeeOnWeb]);
    assert!(refused.reason.starts_with("Google Drive didn't restore"));
}

#[test]
fn nothing_is_asked_of_the_drive_for_a_file_it_does_not_have() {
    let google = Service::GOOGLE_DRIVE;
    for known in GROUPS {
        let row = file_row(known.of, &item("a", ""), BOTH_WAYS, google);
        assert!(asks(&row).is_empty(), "{:?}", known.of);
        // Another service has no such pages.
        let row = file_row(known.of, &document(None), BOTH_WAYS, Service::ONEDRIVE);
        assert!(!asks(&row).contains(&Action::SeeOnWeb));
        let row = file_row(
            known.of,
            &document(Some(IssueReason::Gone)),
            BOTH_WAYS,
            google,
        );
        assert!(!asks(&row).contains(&Action::SeeOnWeb), "it is gone there");
    }
}

/// A heading is true for all its files, and what differs among them stands in their rows.
#[test]
fn a_flagged_file_that_never_came_is_not_said_to_be_only_here() {
    let google = Service::GOOGLE_DRIVE;
    let count = counted_in(IssueGroup::Refused, IssueSection::Fix, 2);
    assert_eq!(title(&count, google), "2 files Google Drive won't sync");
    assert!(!sentence(&count, google, &clock()).contains("only on this computer"));
    let why = |reason| reason_of(IssueGroup::Refused, reason);
    let there = why(Some(IssueReason::MalwareThere));
    assert!(there.contains("wasn't downloaded") && !there.contains("only on this computer"));
    assert!(why(Some(IssueReason::MalwareHere)).contains("only on this computer"));
    assert!(why(None).contains("only on this computer"));

    let left = |reason| reason_of(IssueGroup::LeftDrive, reason);
    assert!(left(None).starts_with("It still exists on Google Drive"));
    assert!(left(Some(IssueReason::Gone)).starts_with("It was deleted there for good"));
    let count = counted_in(IssueGroup::LeftDrive, IssueSection::Fix, 1);
    assert_eq!(
        title(&count, google),
        "1 file is no longer in your Google Drive"
    );
}

fn reason_of(group: IssueGroup, reason: Option<IssueReason>) -> String {
    super::reason(group, &document(reason), Service::GOOGLE_DRIVE)
}

#[test]
fn items_of_one_name_are_counted_where_that_is_known() {
    let named = |same_name| {
        let item = IssueItem {
            same_name,
            ..document(Some(IssueReason::SameName))
        };
        super::reason(IssueGroup::RenameThere, &item, Service::GOOGLE_DRIVE)
    };
    assert!(named(Some(3)).starts_with("3 items in this folder have this name."));
    assert!(named(None).starts_with("Another item in this folder"));
    assert!(named(Some(1)).starts_with("Another item in this folder"));
}

#[test]
fn what_waits_for_nothing_has_a_banner_of_its_own_and_is_no_file_that_cannot_sync() {
    let issues = all(TOLD
        .iter()
        // Some are told of only while they are news.
        .map(|(group, _)| IssueCount {
            news: true,
            ..counted_in(*group, IssueSection::Fix, 1)
        })
        .collect());
    let view = banners(
        AccountState::UpToDate,
        None,
        Some(&issues),
        0,
        None,
        Service::GOOGLE_DRIVE,
        OnDemand::default(),
    );
    let said: Vec<&str> = view
        .rows
        .iter()
        .map(|banner| banner.text.as_str())
        .chain(view.also.iter().map(|link| link.text.as_str()))
        .collect();
    assert_eq!(said.len(), TOLD.len());
    assert!(
        !said
            .iter()
            .any(|text| text.contains("can't sync") || text.contains('{'))
    );
    assert_eq!(
        said[1],
        "1 link to a Google document was deleted here. The documents are still on Google Drive."
    );
}

#[test]
fn the_first_links_to_documents_are_told_of_once() {
    let documents = |news| IssueCount {
        news,
        ..counted_in(IssueGroup::Documents, IssueSection::Info, 4)
    };
    let told = |news| {
        banners(
            AccountState::UpToDate,
            None,
            Some(&all(vec![documents(news)])),
            0,
            None,
            Service::GOOGLE_DRIVE,
            OnDemand::default(),
        )
        .rows
    };
    let banner = told(true).remove(0);
    assert_eq!(
        banner.text,
        "4 Google documents open in the browser. This folder holds a link to each."
    );
    assert_eq!(banner.button.action, Some(Action::DismissDocuments));
    assert_eq!(told(false), [] as [crate::accounts::view::BannerView; 0]);
}

#[test]
fn files_that_are_online_only_have_their_groups() {
    for group in [IssueGroup::OnlineUnknown, IssueGroup::OnlineGone] {
        let count = counted_in(group, IssueSection::Fix, 2);
        assert!(title(&count, Service::ONEDRIVE).starts_with("2 online-only files "));
        assert_ne!(sentence(&count, Service::ONEDRIVE, &clock()), "");
        assert!(opens(&count));
    }
}

/// A full disk offers to free space only where that brings something, and a file that couldn't be opened is
/// said with the rest.
#[test]
fn the_banners_of_files_on_demand() {
    let root = SyncRootStatus {
        free_bytes: Some(1 << 30),
        low_space: true,
        ..SyncRootStatus::default()
    };
    let told = BannerView {
        text: "Plan.odt needs the internet.".to_owned(),
        button: Button::new("Dismiss", Action::DismissNotOpened),
        ..BannerView::default()
    };
    let with = |worth_freeing, not_opened, has_page| {
        banners(
            AccountState::UpToDate,
            Some(&root),
            Some(&all(Vec::new())),
            0,
            None,
            Service::ONEDRIVE,
            OnDemand {
                worth_freeing,
                not_opened,
                has_page,
            },
        )
    };
    let first = with(true, Some(told.clone()), false).rows.remove(0);
    assert_eq!(
        first.button.action,
        Some(Action::DismissNotOpened),
        "without its page it is never only a link"
    );
    let rows = with(true, Some(told), true).rows;
    assert_eq!(rows.len(), 2);
    assert!(
        rows.iter()
            .any(|row| row.button.action == Some(Action::ManageFiles))
    );
    assert!(
        rows.iter()
            .any(|row| row.button.action == Some(Action::DismissNotOpened))
    );
    assert_eq!(
        with(false, None, true).rows[0].button.action,
        Some(Action::CheckNow)
    );
}
