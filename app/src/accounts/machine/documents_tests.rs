//! The documents on the page "Files that can't sync" (DESIGN §18.8), and the way there from what was done.

use super::*;

const DELETED: &str = "group LinkDeleted Fix";
const IN_TRASH: &str = "group LinkInTrash Fix";

/// On the page of a Google account, with one group of so many documents, which is open.
fn on_page(group: IssueGroup, items: u32, two_way: bool) -> Daemon {
    let mut daemon = of_provider("google");
    daemon.two_way = two_way;
    daemon.input(Input::AccountChanged(id(1)));
    daemon.issues = vec![counted_in(group, IssueSection::Fix, items.into())];
    daemon.items = (0..items).map(document).collect();
    daemon.input(Input::IssuesChanged(id(1)));
    daemon.act(Action::ReviewFiles);
    assert_eq!(daemon.screen(), Screen::Files);
    daemon
}

fn act_on(daemon: &mut Daemon, key: &str, action: Action) {
    daemon.input(Input::ActOnRow(key.to_owned(), action));
}

fn file(n: u32) -> String {
    format!("file {}", id(n))
}

#[allow(clippy::unnecessary_wraps, reason = "an answer as the daemon gives it")]
fn some_of(numbers: std::ops::Range<u32>, more: bool) -> Result<Reply, CallError> {
    Ok(Reply::IssueItems(IssuePage {
        items: numbers.map(document).collect(),
        more,
    }))
}

fn names(numbers: std::ops::Range<u32>) -> Vec<String> {
    numbers.map(|n| format!("made-up-{n}")).collect()
}

/// The documents are gone from the page, as the daemon has taken the wish.
fn all_gone(daemon: &mut Daemon) {
    daemon.issues.clear();
    daemon.items.clear();
}

#[test]
fn one_link_comes_back_and_only_its_row_is_busy() {
    let mut daemon = on_page(IssueGroup::LinkDeleted, 2, true);
    daemon.input(Input::PressRow(file(1)));
    let bring_back = Call::AnswerLinks(id(1), LinkAnswer::BringBack, names(1..2));
    assert_eq!(daemon.last(), &bring_back);
    // Neither button is pressed a second time meanwhile.
    daemon.input(Input::PressRow(file(1)));
    act_on(&mut daemon, &file(1), Action::BinDocument);
    assert_eq!(daemon.asked.len(), 1);
    let view = daemon.view();
    let busy: Vec<bool> = files_of(&view).iter().map(|row| row.button.busy).collect();
    assert_eq!(busy, [false, true]);
    // The other can be decided at the same time, the whole group not.
    act_on(&mut daemon, &file(0), Action::BinDocument);
    assert_eq!(
        daemon.last(),
        &Call::AnswerLinks(id(1), LinkAnswer::Trash, names(0..1))
    );
    assert!(daemon.view().list_rows[1].button.busy);
    act_on(&mut daemon, DELETED, Action::BinDocuments);
    assert_eq!(daemon.asked.len(), 2);

    all_gone(&mut daemon);
    daemon.answer(Ok(Reply::Taken(1)));
    let toast = daemon.view().toast;
    assert_eq!(
        toast.text,
        "1 document goes to the trash on Google Drive with the next sync."
    );
    daemon.input(Input::ToastShown(toast.serial));
    daemon.answer(Ok(Reply::Taken(1)));
    assert_eq!(
        daemon.view().toast.text,
        "1 link comes back with the next sync."
    );
    assert_eq!(daemon.view().list.empty_title, "Everything syncs");
}

/// The button for all means those that are there now, however many pages they fill.
#[test]
fn all_links_come_back_and_what_was_taken_is_said() {
    let mut daemon = on_page(IssueGroup::LinkDeleted, 3, true);
    daemon.input(Input::PressRow(DELETED.to_owned()));
    let read = |after: Option<String>| {
        Call::IssueIds(id(1), IssueGroup::LinkDeleted, IssueSection::Fix, after)
    };
    assert_eq!(daemon.last(), &read(None));
    assert!(daemon.view().list_rows[1].button.busy);
    // Nothing else begins on these rows meanwhile.
    daemon.input(Input::PressRow(DELETED.to_owned()));
    daemon.input(Input::PressRow(file(0)));
    assert_eq!(daemon.asked.len(), 1);

    daemon.answer(some_of(0..2, true));
    assert_eq!(daemon.last(), &read(Some(id(1))));
    // One moved to the next page while they were read: it is sent once.
    daemon.answer(some_of(1..3, false));
    assert_eq!(
        daemon.last(),
        &Call::AnswerLinks(id(1), LinkAnswer::BringBack, names(0..3))
    );
    assert!(daemon.view().list_rows[1].button.busy);
    all_gone(&mut daemon);
    daemon.answer(Ok(Reply::Taken(2)));
    let view = daemon.view();
    assert_eq!(view.toast.text, "2 links come back with the next sync.");
    assert_eq!(view.list.empty_title, "Everything syncs");
}

#[test]
fn moving_all_to_the_trash_asks_with_the_number_first() {
    let mut daemon = on_page(IssueGroup::LinkDeleted, 2, true);
    act_on(&mut daemon, DELETED, Action::BinDocuments);
    daemon.answer(some_of(0..2, false));
    assert!(daemon.asked.is_empty(), "nothing is sent before the answer");
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::Documents);
    assert_eq!(
        dialog.title,
        "Move 2 documents to the trash on Google Drive?"
    );
    assert!(dialog.danger && dialog.body.contains("30 days"));
    assert!(dialog.question > 0, "for a moment no click answers it");
    assert_eq!(dialog.cancel.action, Some(Action::CloseDialog));
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.dialog(), DialogView::default());
    daemon.act(Action::ConfirmBin);
    assert!(
        daemon.asked.is_empty(),
        "without its question it is nothing"
    );
    assert!(!daemon.view().list_rows[1].button.busy);

    act_on(&mut daemon, DELETED, Action::BinDocuments);
    daemon.answer(some_of(0..2, false));
    assert!(
        daemon.dialog().question > dialog.question,
        "it is asked anew"
    );
    daemon.act(Action::ConfirmBin);
    assert_eq!(
        daemon.last(),
        &Call::AnswerLinks(id(1), LinkAnswer::Trash, names(0..2))
    );
    assert_eq!(daemon.dialog(), DialogView::default());
    all_gone(&mut daemon);
    daemon.answer(Ok(Reply::Taken(2)));
    assert_eq!(
        daemon.view().toast.text,
        "2 documents go to the trash on Google Drive with the next sync."
    );
}

/// Nobody is asked about a page they have left, and a question does not outlive its connection.
#[test]
fn the_question_belongs_to_its_page() {
    let mut daemon = on_page(IssueGroup::LinkDeleted, 2, true);
    act_on(&mut daemon, DELETED, Action::BinDocuments);
    daemon.act(Action::Back);
    daemon.answer(some_of(0..2, false));
    assert_eq!(daemon.dialog(), DialogView::default());
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );

    daemon.act(Action::ReviewFiles);
    act_on(&mut daemon, DELETED, Action::BinDocuments);
    daemon.answer(some_of(0..2, false));
    assert_eq!(daemon.dialog().kind, DialogKind::Documents);
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(daemon.dialog(), DialogView::default());
    assert_eq!(daemon.screen(), Screen::Files);

    // Its account left.
    act_on(&mut daemon, DELETED, Action::BinDocuments);
    daemon.answer(some_of(0..2, false));
    daemon.accounts.clear();
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.dialog(), DialogView::default());
}

/// More than one call takes are sent one after the other, and what was taken before a failure is said.
#[test]
fn many_documents_go_in_several_calls() {
    let most = u32::try_from(asya_drive_ipc::types::DOCUMENTS_MAX).unwrap();
    let all = most + 1;
    let mut daemon = on_page(IssueGroup::LinkInTrash, 3, true);
    let start = |daemon: &mut Daemon| {
        daemon.input(Input::PressRow(IN_TRASH.to_owned()));
        daemon.answer(some_of(0..all, false));
        assert_eq!(
            daemon.last(),
            &Call::RestoreDocuments(id(1), names(0..most))
        );
        daemon.answer(Ok(Reply::Taken(most)));
        assert_eq!(
            daemon.last(),
            &Call::RestoreDocuments(id(1), names(most..all))
        );
    };
    start(&mut daemon);
    daemon.answer(Ok(Reply::Taken(1)));
    let toast = daemon.view().toast;
    assert_eq!(
        toast.text,
        "Asya Drive asks Google Drive to restore 10,001 documents with the next sync."
    );
    daemon.input(Input::ToastShown(toast.serial));

    start(&mut daemon);
    daemon.refuse(DaemonError::Failed(String::new()));
    let toast = daemon.view().toast;
    assert!(toast.text.contains("10,000 documents"), "{}", toast.text);
    daemon.input(Input::ToastShown(toast.serial));
    assert_eq!(
        daemon.view().toast.text,
        "Asya Drive couldn't do that. Try again."
    );
    assert!(!daemon.view().list_rows[1].button.busy);
}

#[test]
fn a_wish_that_cannot_be_read_or_changes_nothing_is_said() {
    let mut daemon = on_page(IssueGroup::LinkDeleted, 2, true);
    let read = |daemon: &mut Daemon| {
        let toast = daemon.view().toast;
        daemon.input(Input::ToastShown(toast.serial));
        toast.text
    };
    daemon.input(Input::PressRow(DELETED.to_owned()));
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(read(&mut daemon), "Asya Drive couldn't do that. Try again.");
    assert!(!daemon.view().list_rows[1].button.busy);

    // They were decided elsewhere meanwhile.
    daemon.input(Input::PressRow(DELETED.to_owned()));
    daemon.answer(some_of(0..0, false));
    assert!(read(&mut daemon).starts_with("Nothing was changed: "));
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    daemon.input(Input::PressRow(file(0)));
    daemon.answer(Ok(Reply::Taken(0)));
    assert!(read(&mut daemon).starts_with("Nothing was changed: "));

    daemon.input(Input::PressRow(file(0)));
    daemon.refuse(DaemonError::Busy(String::new()));
    assert_eq!(read(&mut daemon), STILL_WORKING);
}

const PAUSED: &str =
    "Asya Drive can't do this while syncing is paused. Resume syncing, then try again.";

/// Nobody works for a paused account: that is said before anything is asked, for one document as for all.
#[test]
fn a_paused_account_says_that_it_is_paused() {
    let mut daemon = on_page(IssueGroup::LinkDeleted, 2, true);
    daemon.becomes(AccountState::Paused);
    let read = |daemon: &mut Daemon| {
        let toast = daemon.view().toast;
        daemon.input(Input::ToastShown(toast.serial));
        toast.text
    };
    let asked = daemon.asked.len();
    daemon.input(Input::PressRow(file(0)));
    assert_eq!(read(&mut daemon), PAUSED);
    daemon.input(Input::PressRow(DELETED.to_owned()));
    assert_eq!(read(&mut daemon), PAUSED);
    act_on(&mut daemon, DELETED, Action::BinDocuments);
    assert_eq!(read(&mut daemon), PAUSED);
    assert_eq!(daemon.asked.len(), asked);
    assert_eq!(daemon.dialog(), DialogView::default());

    let mut daemon = reviewing(
        vec![counted_in(IssueGroup::TryLater, IssueSection::Fix, 2)],
        2,
    );
    daemon.becomes(AccountState::Paused);
    let asked = daemon.asked.len();
    daemon.input(Input::PressRow("group TryLater Fix".to_owned()));
    assert_eq!(daemon.view().toast.text, PAUSED);
    assert_eq!(daemon.asked.len(), asked);
}

/// The window did not know it yet: the daemon says so, and no reason is made up.
#[test]
fn nothing_is_claimed_when_nobody_syncs_the_account() {
    let not_syncing = || DaemonError::NotSyncing(String::new());
    let mut daemon = on_page(IssueGroup::LinkDeleted, 2, true);
    daemon.input(Input::PressRow(file(0)));
    daemon.refuse(not_syncing());
    let unknown = "This account isn't syncing now, so Asya Drive can't do this yet.";
    let toast = daemon.view().toast;
    assert_eq!(toast.text, unknown);
    daemon.input(Input::ToastShown(toast.serial));
    daemon.input(Input::PressRow(DELETED.to_owned()));
    daemon.answer(some_of(0..2, false));
    daemon.refuse(not_syncing());
    assert_eq!(daemon.view().toast.text, unknown);
    assert!(!daemon.view().list_rows[1].button.busy);

    // **Try again** hears the same.
    let mut daemon = reviewing(
        vec![counted_in(IssueGroup::TryLater, IssueSection::Fix, 2)],
        2,
    );
    daemon.input(Input::PressRow("group TryLater Fix".to_owned()));
    daemon.refuse(not_syncing());
    assert_eq!(daemon.view().toast.text, unknown);
}

/// The mode changed under the page: the way that is left is the drive's own trash.
#[test]
fn an_account_that_only_downloads_restores_nothing() {
    let mut daemon = on_page(IssueGroup::LinkInTrash, 1, true);
    daemon.input(Input::PressRow(file(0)));
    daemon.refuse(DaemonError::OnlyDownloads(String::new()));
    let toast = daemon.view().toast;
    assert_eq!(
        toast.text,
        "This account only downloads, so Asya Drive can't restore documents on Google Drive. Restore them \
         in its trash."
    );
    assert_eq!(toast.button.text, "Open Google Drive's trash");
    daemon.act(toast.button.action.unwrap());
    assert_eq!(daemon.last(), &Call::WebPage(id(1), None));
    assert_eq!(daemon.view().toast.serial, 0);
    // Without its toast it does nothing.
    let asked = daemon.asked.len();
    daemon.act(Action::SeeWebTrash);
    assert_eq!(daemon.asked.len(), asked);
}

/// A row that was read again under the pointer does only what it offers.
#[test]
fn a_row_does_nothing_it_does_not_offer() {
    let mut daemon = on_page(IssueGroup::LinkDeleted, 2, false);
    act_on(&mut daemon, DELETED, Action::BinDocuments);
    act_on(&mut daemon, &file(0), Action::BinDocument);
    act_on(&mut daemon, &file(0), Action::RestoreDocument);
    act_on(&mut daemon, &file(7), Action::BringBackLink);
    act_on(&mut daemon, DELETED, Action::SeeWebTrash);
    act_on(&mut daemon, &file(0), Action::Quit);
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    // As actions of the page they mean nothing.
    for action in [
        Action::BringBackLink,
        Action::BinDocument,
        Action::BinDocuments,
        Action::ConfirmBin,
        Action::SeeOnWeb,
    ] {
        daemon.act(action);
    }
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );

    let mut daemon = on_page(IssueGroup::LinkInTrash, 1, false);
    daemon.input(Input::PressRow(IN_TRASH.to_owned()));
    daemon.input(Input::PressRow(file(0)));
    assert!(daemon.asked.is_empty(), "nothing is restored one way");
    assert_eq!(daemon.view().list_rows[1].button, Button::default());
}

#[test]
fn a_document_and_the_trash_open_in_the_browser() {
    let mut daemon = on_page(IssueGroup::LinkInTrash, 1, true);
    act_on(&mut daemon, &file(0), Action::SeeOnWeb);
    act_on(&mut daemon, &file(0), Action::SeeOnWeb);
    assert_eq!(daemon.asked.len(), 1, "a double click asks once");
    assert_eq!(
        daemon.last(),
        &Call::WebPage(id(1), Some("made-up-0".to_owned()))
    );
    let page = GoogleAddress::of_item("https://drive.google.com/open?id=made-up-0").unwrap();
    daemon.answer(Ok(Reply::GooglePage(page.clone())));
    assert_eq!(daemon.effects.last(), Some(&Effect::OpenGoogle(page)));
    act_on(&mut daemon, IN_TRASH, Action::SeeWebTrash);
    assert_eq!(daemon.last(), &Call::WebPage(id(1), None));
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(
        daemon.view().toast.text,
        "Asya Drive couldn't get the address of this page. Try again."
    );
}

/// "Leave them here" of files that left the drive is a notice that was read, all of the group; that of files
/// in a folder that is left out is not.
#[test]
fn files_that_left_the_drive_are_left_here_as_far_as_they_were_shown() {
    let mut daemon = on_page(IssueGroup::LeftDrive, 3, true);
    daemon.input(Input::RowsSeen("section To fix".to_owned(), file(1)));
    daemon.input(Input::PressRow("group LeftDrive Fix".to_owned()));
    assert_eq!(
        daemon.last(),
        &Call::DismissNotices(id(1), IssueGroup::LeftDrive, NOW)
    );
}

#[test]
fn the_first_links_to_documents_are_read_once() {
    let mut daemon = of_provider("google");
    daemon.issues = vec![IssueCount {
        news: true,
        ..counted_in(IssueGroup::Documents, IssueSection::Info, 4)
    }];
    daemon.input(Input::IssuesChanged(id(1)));
    daemon.act(Action::DismissDocuments);
    daemon.act(Action::DismissDocuments);
    assert_eq!(daemon.asked.len(), 1);
    assert_eq!(
        daemon.last(),
        &Call::DismissIssues(id(1), IssueGroup::Documents)
    );
    assert!(daemon.view().banners.rows[0].button.busy);
}

/// A folder that was removed here but for three files.
fn partly_removed() -> ActivityEntry {
    ActivityEntry {
        id: 9,
        at: NOW - 60,
        kind: ActivityKind::RemovedHere,
        count: 3,
        name: Some("Old".to_owned()),
        folder: "Work".to_owned(),
        moved_from: None,
        other_name: None,
        opened_by: None,
    }
}

#[test]
fn partly_removed_opens_the_group_of_the_files_that_stayed() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.activity = vec![partly_removed()];
    daemon.input(Input::ActivityChanged(id(1)));
    daemon.issues = vec![
        counted_in(IssueGroup::Unreadable, IssueSection::Fix, 1),
        counted_in(IssueGroup::OnlyHere, IssueSection::Fix, 2),
        counted_in(IssueGroup::NotCompared, IssueSection::Fix, 1),
    ];
    daemon.items = (0..2).map(issue).collect();
    daemon.input(Input::IssuesChanged(id(1)));
    let opened = |daemon: &Daemon| {
        let view = daemon.view();
        assert_eq!(view.screen, Screen::Files);
        let start = view.list.start.expect("the page starts at the group");
        assert_eq!(view.list_rows[start].key, "group OnlyHere Fix");
        assert!(view.list_rows[start].opened);
        assert_eq!(files_of(&view).len(), 2);
    };
    // From the account's page.
    daemon.input(Input::ShowFile(id(1), "9".to_owned()));
    opened(&daemon);
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Account);
    // From the list of all that was done.
    daemon.act(Action::ShowActivity);
    daemon.input(Input::ShowRow("9".to_owned()));
    opened(&daemon);
    daemon.act(Action::Back);
    // Opened by itself, the page starts at its top.
    daemon.act(Action::ReviewFiles);
    assert_eq!(daemon.view().list.start, None);
    daemon.act(Action::Back);

    // Nothing is left of them: the folder itself is shown.
    daemon.issues.clear();
    daemon.input(Input::IssuesChanged(id(1)));
    daemon.input(Input::ShowFile(id(1), "9".to_owned()));
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.last(), &Call::ShowFile(id(1), "Work/Old".to_owned()));
}
