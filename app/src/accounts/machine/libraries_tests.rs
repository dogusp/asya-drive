//! `SharePoint` libraries (DESIGN §22): the list, a library's page, the page that finds one, its setup, and the
//! dialogs about it.

use asya_drive_ipc::types::{
    Access, AddLibraryAnswer, AddResult, AddressAnswer, AddressFolder, AddressLeadsTo,
    EXCLUDED_MAX, FolderContents, FoundLibrary, FoundSite, LibraryHere, LibraryShortcut,
    LibraryShortcuts, LibrarySummary, OtherKind, PermissionAccess, SiteLibraryPage, SitePage,
    SitesAccessAnswer, SitesReason, SitesTrouble, StartFolder,
};

use super::*;
use crate::accounts::libraries::{self as shown_words, SiteEntry};

/// The number of the first library; the accounts begin at 1.
const FIRST: u32 = 50;

fn library(n: u32, account: u32, state: AccountState) -> LibrarySummary {
    LibrarySummary {
        id: id(n),
        account: id(account),
        site: Some("Marketing".to_owned()),
        library: "Documents".to_owned(),
        state,
        setup_finished: state != AccountState::SetupNotFinished,
        read_only: false,
    }
}

fn work(n: u32) -> AccountSummary {
    AccountSummary {
        kind: AccountKind::Work,
        name: format!("Work {n}"),
        setup_finished: true,
        ..summary(n, AccountState::UpToDate)
    }
}

/// Connected, with one work account and these libraries.
fn with(libraries: Vec<LibrarySummary>) -> Daemon {
    let mut daemon = Daemon::new(vec![work(1)]);
    daemon.path = Some(FOLDER.to_owned());
    daemon.libraries = Some(libraries);
    daemon.connect();
    daemon
}

/// On the page of the one library, which is in `state`.
fn shown(state: AccountState) -> Daemon {
    let mut daemon = with(vec![library(FIRST, 1, state)]);
    daemon.input(Input::Show(id(FIRST)));
    daemon
}

/// On the page that finds a library.
fn finding() -> Daemon {
    let mut daemon = with(Vec::new());
    daemon.input(Input::AddLibrary(id(1)));
    daemon
}

fn found(drive: &str, name: &str) -> FoundLibrary {
    FoundLibrary {
        drive: drive.to_owned(),
        name: name.to_owned(),
        address: None,
        added: None,
        also_with: None,
    }
}

fn site(id: &str, name: &str) -> FoundSite {
    FoundSite {
        id: id.to_owned(),
        name: name.to_owned(),
        address: Some(format!("https://contoso.sharepoint.com/sites/{id}")),
    }
}

fn sites(sites: Vec<FoundSite>) -> Result<Reply, CallError> {
    Ok(Reply::Sites(Box::new(SitePage {
        sites,
        ..SitePage::default()
    })))
}

fn troubled(reason: SitesReason) -> Result<Reply, CallError> {
    Ok(Reply::Sites(Box::new(SitePage {
        trouble: Some(SitesTrouble::new(reason)),
        ..SitePage::default()
    })))
}

fn refused(access: Access) -> Result<Reply, CallError> {
    Ok(Reply::Sites(Box::new(SitePage {
        trouble: Some(SitesTrouble {
            permission: Some(allowed(access)),
            ..SitesTrouble::new(SitesReason::Permission)
        }),
        ..SitePage::default()
    })))
}

fn allowed(access: Access) -> PermissionAccess {
    PermissionAccess {
        access,
        own_client: false,
        consent_address: None,
        details: None,
    }
}

fn libraries(libraries: Vec<FoundLibrary>) -> Result<Reply, CallError> {
    Ok(Reply::SiteLibraries(Box::new(SiteLibraryPage {
        libraries,
        ..SiteLibraryPage::default()
    })))
}

impl Daemon {
    /// Answers the call `wanted` that was left to the test.
    fn answer_call(&mut self, wanted: impl Fn(&Call) -> bool, result: Result<Reply, CallError>) {
        let place = self
            .asked
            .iter()
            .position(|(_, call)| wanted(call))
            .unwrap_or_else(|| panic!("not asked: {:?}", self.asked));
        let (request, _) = self.asked.remove(place);
        self.input(Input::Answered(request, result));
    }

    fn answer_sites(&mut self, result: Result<Reply, CallError>) {
        self.answer_call(|call| matches!(call, Call::FindSites(..)), result);
    }

    fn waits_for(&self, wanted: impl Fn(&Call) -> bool) -> usize {
        self.asked.iter().filter(|(_, call)| wanted(call)).count()
    }

    fn entries(&self) -> Vec<SiteEntry> {
        self.view()
            .list_rows
            .iter()
            .filter_map(|row| row.site.as_deref().cloned())
            .collect()
    }

    fn entry(&self, key: &str) -> SiteEntry {
        self.entries()
            .into_iter()
            .find(|entry| entry.key == key)
            .unwrap_or_else(|| panic!("no row {key}"))
    }

    fn toast(&self) -> String {
        self.view().toast.text
    }
}

// ---- The list ------------------------------------------------------------------------------

#[test]
fn a_library_is_below_its_account_and_has_a_page() {
    let mut daemon = with(vec![library(FIRST, 1, AccountState::UpToDate)]);
    let view = daemon.view();
    assert_eq!(view.rows.len(), 1, "a library is no account");
    assert_eq!(view.libraries.of.len(), 1);
    let below = &view.libraries.of[0];
    assert_eq!((below.account.as_str(), below.rows.len()), (&*id(1), 1));
    assert_eq!(below.rows[0].id, id(FIRST));
    assert_eq!(view.libraries.shown, "");

    daemon.input(Input::Show(id(FIRST)));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Account);
    assert_eq!(view.libraries.shown, id(FIRST));
    assert_eq!(view.current, Some(0), "its account's row leads to it");
    assert!(view.account.identity.contains("Contoso"));
    assert!(view.account.identity_tip.contains("user1@example.com"));
    assert_eq!(view.shared.title, "For everyone on this site");
    assert_eq!(
        daemon.count(&Call::Storage(id(FIRST))),
        0,
        "nobody can say how much a site has left"
    );
}

#[test]
fn a_daemon_that_knows_no_libraries_offers_none() {
    let mut daemon = Daemon::new(vec![work(1)]);
    daemon.connect();
    assert!(daemon.view().libraries.of.is_empty());
    daemon.input(Input::AddLibrary(id(1)));
    assert_eq!(daemon.screen(), Screen::Account);
    let asked = daemon.count(&Call::Libraries);
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.count(&Call::Libraries), asked, "it is asked once");
}

#[test]
fn only_a_work_account_that_is_set_up_takes_libraries() {
    let unfinished = AccountSummary {
        setup_finished: false,
        ..work(2)
    };
    let mut daemon = Daemon::new(vec![
        summary(1, AccountState::UpToDate),
        unfinished,
        work(3),
    ]);
    daemon.libraries = Some(Vec::new());
    daemon.connect();
    let of: Vec<String> = daemon
        .view()
        .libraries
        .of
        .into_iter()
        .map(|of| of.account)
        .collect();
    assert_eq!(of, [id(3)]);
    for n in [1, 2] {
        daemon.input(Input::AddLibrary(id(n)));
        assert_eq!(daemon.screen(), Screen::Account);
    }
}

#[test]
fn the_library_shown_last_is_shown_again() {
    let mut daemon = with(Vec::new());
    daemon.machine = Machine::new(Some(id(FIRST))).with_home(Some(HOME.to_owned()));
    daemon.libraries = Some(vec![library(FIRST, 1, AccountState::UpToDate)]);
    daemon.connect();
    assert_eq!(daemon.view().libraries.shown, id(FIRST));
}

#[test]
fn a_library_that_left_leads_to_its_account() {
    let mut daemon = shown(AccountState::UpToDate);
    daemon.libraries = Some(Vec::new());
    daemon.input(Input::AccountsChanged);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Account);
    assert_eq!(view.libraries.shown, "");
    assert_eq!(view.account.id, id(1));
}

#[test]
fn a_library_waits_for_its_account_and_leads_there() {
    let mut daemon = with(vec![library(FIRST, 1, AccountState::UpToDate)]);
    daemon.waits_for_account = true;
    daemon.accounts[0].state = AccountState::SignedOut;
    daemon.reason = Some(StatusReason::Ended);
    daemon.input(Input::AccountsChanged);
    daemon.input(Input::AccountChanged(id(1)));
    daemon.input(Input::Show(id(FIRST)));
    daemon.input(Input::AccountChanged(id(FIRST)));
    assert_eq!(daemon.view().libraries.of[0].rows[0].mark, Mark::Waits);
    daemon.act(Action::ShowOwner);
    assert_eq!(daemon.view().account.id, id(1));
}

#[test]
fn hidden_libraries_are_remembered() {
    let mut daemon = with(vec![library(FIRST, 1, AccountState::UpToDate)]);
    daemon.input(Input::FoldLibraries(id(1), true));
    assert!(daemon.view().libraries.of[0].hidden);
    assert!(
        daemon
            .effects
            .iter()
            .any(|effect| *effect == Effect::Fold(vec![id(1)]))
    );
    daemon.input(Input::FoldLibraries(id(1), false));
    assert!(!daemon.view().libraries.of[0].hidden);
}

// ---- Finding one ---------------------------------------------------------------------------

#[test]
fn the_followed_sites_show_and_tell_what_they_have() {
    let mut daemon = finding();
    assert_eq!(daemon.screen(), Screen::AddLibrary);
    assert!(daemon.view().sites.in_place.spinner);
    daemon.answer_sites(sites(vec![site("m", "Marketing"), site("x", "Project X")]));
    let keys: Vec<String> = daemon
        .entries()
        .into_iter()
        .map(|entry| entry.key)
        .collect();
    assert_eq!(keys, ["heading Sites you follow", "site m", "site x"]);
    daemon.input(Input::RowsSeen(keys[0].clone(), keys[2].clone()));
    daemon.answer_call(
        |call| matches!(call, Call::SiteLibraries(_, site, _) if site == "m"),
        libraries(vec![found("d1", "Documents")]),
    );
    daemon.answer_call(
        |call| matches!(call, Call::SiteLibraries(_, site, _) if site == "x"),
        libraries(vec![found("d2", "Plans"), found("d3", "Drawings")]),
    );
    assert_eq!(daemon.entry("site m").button, "Add");
    assert_eq!(daemon.entry("site x").button, "Choose…");
    daemon.input(Input::PressRow("site x".to_owned()));
    assert!(daemon.entry("library d2").child);
    daemon.input(Input::PressRow("site x".to_owned()));
    assert!(!daemon.entry("site x").opened);
}

#[test]
fn at_most_three_sites_are_asked_at_once() {
    let mut daemon = finding();
    let many = (0..20)
        .map(|n| site(&format!("s{n}"), &format!("Site {n}")))
        .collect();
    daemon.answer_sites(sites(many));
    daemon.input(Input::RowsSeen("site s0".to_owned(), "site s9".to_owned()));
    let asked = |call: &Call| matches!(call, Call::SiteLibraries(..));
    assert_eq!(daemon.waits_for(asked), 3);
    daemon.answer_call(asked, libraries(Vec::new()));
    assert_eq!(daemon.waits_for(asked), 3, "the next one follows");
}

#[test]
fn a_newer_question_drops_the_older_answer() {
    let mut daemon = finding();
    daemon.answer_sites(sites(vec![site("m", "Marketing")]));
    daemon.input(Input::TypeSite("p".to_owned(), false));
    assert_eq!(
        daemon.waits_for(|call| matches!(call, Call::FindSites(..))),
        0,
        "one letter waits for another, or for Enter"
    );
    daemon.input(Input::TypeSite("pro".to_owned(), false));
    assert!(daemon.view().sites.dimmed);
    assert!(daemon.view().sites.searching);
    daemon.input(Input::TypeSite("project".to_owned(), false));
    daemon.answer_call(
        |call| matches!(call, Call::FindSites(_, words, _) if words == "pro"),
        sites(vec![site("old", "Old")]),
    );
    assert!(daemon.entries().iter().all(|entry| entry.key != "site old"));
    daemon.answer_call(
        |call| matches!(call, Call::FindSites(_, words, _) if words == "project"),
        sites(Vec::new()),
    );
    let view = daemon.view().sites;
    assert!(!view.dimmed);
    assert!(
        view.in_place.title.contains("project"),
        "{:?}",
        view.in_place
    );
}

#[test]
fn without_the_permission_a_card_stands_and_an_address_still_works() {
    let mut daemon = finding();
    daemon.answer_sites(refused(Access::ConsentMissing));
    let view = daemon.view().sites;
    assert_eq!(view.permission.title, "Let Asya Drive look for your sites");
    assert_eq!(view.permission.primary.does, Some(Action::AllowSites));

    daemon.input(Input::TypeSite(
        "https://contoso.sharepoint.com/sites/m/Documents".to_owned(),
        true,
    ));
    daemon.answer_call(
        |call| matches!(call, Call::LookAtAddress(..)),
        Ok(Reply::AddressAt(Box::new(AddressAnswer {
            library: Some(found("d1", "Documents")),
            site_name: Some("Marketing".to_owned()),
            folder: Some(AddressFolder {
                id: "f1".to_owned(),
                name: Some("Plans".to_owned()),
                path: None,
            }),
            ..AddressAnswer::new(AddressLeadsTo::Library)
        }))),
    );
    assert_eq!(daemon.view().sites.permission.title, "");
    assert_eq!(daemon.entry("library d1").title, "Marketing");
    daemon.input(Input::PressRow("library d1".to_owned()));
    assert_eq!(
        daemon.last(),
        &Call::AddLibrary(
            id(1),
            "d1".to_owned(),
            Some(("f1".to_owned(), Some("Plans".to_owned())))
        )
    );
}

#[test]
fn check_again_asks_microsoft_and_the_sites_follow() {
    let mut daemon = finding();
    daemon.answer_sites(refused(Access::AdminApproval));
    daemon.act(Action::CopySitesRequest);
    assert_eq!(daemon.toast(), "Request copied");
    daemon.act(Action::CheckSitesAgain);
    assert_eq!(daemon.last(), &Call::SitesAccess(id(1), true));
    daemon.answer(Ok(Reply::SitesAccess(Box::new(SitesAccessAnswer {
        access: Some(allowed(Access::Granted)),
        trouble: None,
    }))));
    assert_eq!(daemon.last(), &Call::FindSites(id(1), String::new(), None));
    assert_eq!(daemon.view().sites.permission.title, "");
}

#[test]
fn a_permission_that_was_refused_is_told_by_the_card() {
    let mut daemon = finding();
    daemon.answer_sites(refused(Access::ConsentMissing));
    daemon.act(Action::AllowSites);
    assert_eq!(daemon.dialog().kind, DialogKind::Permission);
    assert_eq!(
        daemon.last(),
        &Call::BeginPermission(id(1), Permission::Sites)
    );
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(SignInStep::Failed(SignInError {
        code: codes::ADMIN_CONSENT_REQUIRED.to_owned(),
        ..SignInError::default()
    }));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.last(), &Call::SitesAccess(id(1), false));
}

#[test]
fn a_wait_counts_down_and_asks_again() {
    let mut daemon = finding();
    let answer = Reply::Sites(Box::new(SitePage {
        trouble: Some(SitesTrouble {
            retry_at: Some(NOW + 3),
            ..SitesTrouble::new(SitesReason::Throttled)
        }),
        ..SitePage::default()
    }))
    .at(NOW);
    daemon.answer_sites(Ok(answer));
    let second = Duration::from_secs(1);
    assert!(daemon.view().sites.in_place.text.contains("3 seconds"));
    daemon.pass(second);
    assert!(daemon.view().sites.in_place.text.contains("2 seconds"));
    daemon.pass(second);
    assert!(daemon.view().sites.in_place.text.contains("1 second."));
    daemon.pass(second);
    assert_eq!(
        daemon.waits_for(|call| matches!(call, Call::FindSites(..))),
        1
    );
}

#[test]
fn a_signed_out_account_is_said_and_led_to() {
    let mut daemon = finding();
    daemon.answer_sites(troubled(SitesReason::NotSignedIn));
    let view = daemon.view().sites;
    assert!(!view.usable);
    daemon.act(Action::ShowOwner);
    assert_eq!(daemon.screen(), Screen::Account);
}

// ---- Adding and the setup ------------------------------------------------------------------

/// Finds a library, adds it, and is on the first page of its setup.
fn setting_up(starts_with: Option<StartFolder>) -> Daemon {
    set_up(finding(), starts_with)
}

fn set_up(mut daemon: Daemon, starts_with: Option<StartFolder>) -> Daemon {
    daemon.library.starts_with = starts_with;
    daemon.input(Input::TypeSite("marketing".to_owned(), true));
    daemon.answer_call(
        |call| matches!(call, Call::FindSites(_, words, _) if words == "marketing"),
        sites(vec![site("m", "Marketing")]),
    );
    daemon.answer_call(
        |call| matches!(call, Call::SiteLibraries(..)),
        libraries(vec![found("d1", "Documents")]),
    );
    daemon.input(Input::PressRow("site m".to_owned()));
    assert!(daemon.entry("site m").busy);
    daemon.libraries = Some(vec![library(FIRST, 1, AccountState::SetupNotFinished)]);
    daemon.answer_call(|call| matches!(call, Call::AddLibrary(..)), added());
    daemon
}

fn added() -> Result<Reply, CallError> {
    Ok(Reply::LibraryAdded(Box::new(AddLibraryAnswer {
        result: Some(AddResult::Added),
        library: Some(id(FIRST)),
        trouble: None,
    })))
}

/// A press that waited for the libraries of its site is not done for somebody else.
#[test]
fn a_press_that_waited_is_forgotten_once_the_page_is_left() {
    let mut daemon = finding();
    daemon.answer_sites(sites(vec![site("a", "Alpha"), site("b", "Beta")]));
    let of = |site: &'static str| move |call: &Call| matches!(call, Call::SiteLibraries(_, asked, _) if asked == site);
    daemon.input(Input::PressRow("site a".to_owned()));
    daemon.input(Input::PressRow("site b".to_owned()));
    daemon.answer_call(of("b"), libraries(vec![found("d2", "Documents")]));
    daemon.libraries = Some(vec![library(FIRST, 1, AccountState::SetupNotFinished)]);
    daemon.answer_call(|call| matches!(call, Call::AddLibrary(..)), added());
    assert_eq!(daemon.view().setup.step, "Step 1 of 2");
    daemon.answer_call(of("a"), libraries(vec![found("d1", "Documents")]));
    assert_eq!(
        daemon.waits_for(|call| matches!(call, Call::AddLibrary(..))),
        0
    );
}

#[test]
fn adding_leads_to_the_two_pages_of_the_setup() {
    let mut daemon = setting_up(None);
    let view = daemon.view();
    assert_eq!(view.setup.step, "Step 1 of 2");
    assert!(view.setup.library.contains("Marketing"));
    assert!(view.setup.who.contains("user1@example.com"));
    assert_eq!(view.setup.another.text, "Back");
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.view().choose.step, "Step 2 of 2");
}

#[test]
fn back_takes_the_library_away_and_returns_to_what_was_typed() {
    let mut daemon = setting_up(None);
    daemon.act(Action::UseAnotherAccount);
    assert_eq!(daemon.last(), &Call::CancelLibrary(id(FIRST)));
    daemon.libraries = Some(Vec::new());
    daemon.answer(Ok(Reply::Cancelled(true)));
    assert_eq!(daemon.screen(), Screen::AddLibrary);
    assert_eq!(daemon.view().sites.typed, "marketing");
    assert_eq!(daemon.entry("site m").button, "Add");
}

#[test]
fn cancel_takes_the_library_away_and_shows_the_account() {
    let mut daemon = setting_up(None);
    daemon.act(Action::CancelSetup);
    daemon.libraries = Some(Vec::new());
    daemon.answer(Ok(Reply::Cancelled(true)));
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.view().account.id, id(1));
    assert_eq!(daemon.toast(), "Setup cancelled");
}

/// The command line, say, finished it before the button was pressed: it has files by now.
#[test]
fn a_library_that_was_set_up_meanwhile_is_not_cancelled() {
    let mut daemon = setting_up(None);
    daemon.act(Action::CancelSetup);
    daemon.libraries = Some(vec![library(FIRST, 1, AccountState::UpToDate)]);
    daemon.answer(Ok(Reply::Cancelled(false)));
    assert_eq!(daemon.screen(), Screen::Account);
    assert_eq!(daemon.view().libraries.shown, id(FIRST));
    assert!(daemon.toast().contains("so it stays"));
    assert!(
        !daemon
            .calls
            .iter()
            .any(|call| matches!(call, Call::StopLibrary(_)))
    );
}

#[test]
fn nothing_starts_while_the_setup_is_being_cancelled() {
    let mut daemon = starting_with_a_folder();
    daemon.act(Action::SelectAll);
    assert!(daemon.view().choose.can_apply);
    daemon.act(Action::CancelSetup);
    let view = daemon.view().choose;
    assert!(view.held && !view.can_apply);
    daemon.act(Action::StartSyncing);
    assert!(!starts(&daemon));
}

/// Two folders at the top, of which `Plans` has one in it.
fn plans() -> Vec<(String, RemoteSubfolder)> {
    let folder = |id: &str, name: &str, has_subfolders| RemoteSubfolder {
        id: id.to_owned(),
        name: name.to_owned(),
        has_subfolders,
        contents: Some(FolderContents::default()),
        ..RemoteSubfolder::default()
    };
    vec![
        (TOP.to_owned(), folder("plans", "Plans", true)),
        ("plans".to_owned(), folder("next", "Next year", false)),
        (TOP.to_owned(), folder("other", "Other", false)),
    ]
}

/// In the folders of a library whose setup starts with the folder `next`.
fn starting_with_a_folder() -> Daemon {
    let mut daemon = setting_up(Some(StartFolder {
        id: "next".to_owned(),
        name: Some("Next year".to_owned()),
    }));
    daemon.folders = Some(plans());
    daemon.act(Action::ToFolders);
    daemon
}

#[test]
fn only_the_folder_somebody_came_from_is_checked() {
    let mut daemon = starting_with_a_folder();
    let looking = daemon.view().choose;
    assert!(!looking.can_apply, "nobody gets the whole library instead");
    assert!(looking.more[0].text.starts_with("Looking for"));
    daemon.answer_call(
        |call| matches!(call, Call::FindFolder(..)),
        Ok(Reply::Folders(Box::new(RemoteFolderPage {
            id: "next".to_owned(),
            path: vec!["Plans".to_owned(), "Next year".to_owned()],
            ..RemoteFolderPage::default()
        }))),
    );
    let view = daemon.view();
    assert!(view.choose.more[0].text.starts_with("Only "));
    let marks: Vec<(String, Option<tree::Mark>)> = view
        .list_rows
        .iter()
        .filter(|row| row.kind == RowKind::Folder)
        .map(|row| (row.key.clone(), row.tree.mark))
        .collect();
    assert_eq!(
        marks,
        [
            ("folder other".to_owned(), Some(tree::Mark::Unchecked)),
            ("folder plans".to_owned(), Some(tree::Mark::Partly)),
            ("folder next".to_owned(), Some(tree::Mark::Checked)),
        ]
    );
}

#[test]
fn a_folder_that_is_gone_leaves_everything_unchecked() {
    let mut daemon = starting_with_a_folder();
    daemon.answer_call(
        |call| matches!(call, Call::FindFolder(..)),
        Err(CallError::Refused(
            DaemonError::UnknownFolder(String::new()),
        )),
    );
    let view = daemon.view();
    assert!(view.choose.more[0].text.contains("isn't in this library"));
    assert!(
        view.list_rows
            .iter()
            .filter(|row| row.kind == RowKind::Folder)
            .all(|row| row.tree.mark == Some(tree::Mark::Unchecked))
    );
}

fn starts(daemon: &Daemon) -> bool {
    daemon
        .calls
        .iter()
        .any(|call| matches!(call, Call::FinishSetup(..) | Call::FinishSetupAs(..)))
}

/// Nobody gets the whole library instead of one folder.
#[test]
fn details_that_cannot_be_read_start_nothing() {
    let mut daemon = finding();
    daemon.library_unread = true;
    let mut daemon = set_up(
        daemon,
        Some(StartFolder {
            id: "next".to_owned(),
            name: None,
        }),
    );
    daemon.folders = Some(plans());
    daemon.act(Action::ToFolders);
    let view = daemon.view().choose;
    assert!(!view.can_apply);
    assert!(
        view.note.text.contains("couldn't read"),
        "{}",
        view.note.text
    );
    assert_eq!(view.note_button.text, "Try again");
    daemon.act(Action::StartSyncing);
    assert!(!starts(&daemon));

    // The boxes wait; who wants all or nothing can say so.
    daemon.input(Input::TurnRow("folder other".to_owned()));
    assert!(!daemon.view().choose.can_apply);
    assert!(view.can_select && view.can_clear);

    daemon.library_unread = false;
    daemon.act(Action::CheckNow);
    let view = daemon.view().choose;
    assert_eq!(view.note.text, "");
    assert!(!view.can_apply, "the folder is looked for now");
    assert_eq!(
        daemon.waits_for(|call| matches!(call, Call::FindFolder(_, folder) if folder == "next")),
        1
    );
}

#[test]
fn details_that_cannot_be_read_can_be_chosen_past() {
    let mut daemon = finding();
    daemon.library_unread = true;
    let mut daemon = set_up(daemon, None);
    daemon.folders = Some(plans());
    daemon.act(Action::ToFolders);
    daemon.act(Action::SelectAll);
    let view = daemon.view().choose;
    assert_eq!(view.note.text, "");
    assert!(view.can_apply);
}

/// More folders at the top than can be left out one by one.
#[test]
fn too_many_folders_start_nothing_before_the_user_chose() {
    let mut daemon = setting_up(Some(StartFolder {
        id: "next".to_owned(),
        name: None,
    }));
    let mut folders = plans();
    folders.extend((0..=EXCLUDED_MAX).map(|n| {
        let folder = RemoteSubfolder {
            id: format!("many{n}"),
            name: format!("Many {n:05}"),
            contents: Some(FolderContents::default()),
            ..RemoteSubfolder::default()
        };
        (TOP.to_owned(), folder)
    }));
    daemon.folders = Some(folders);
    daemon.act(Action::ToFolders);
    daemon.answer_call(
        |call| matches!(call, Call::FindFolder(..)),
        Ok(Reply::Folders(Box::new(RemoteFolderPage {
            id: "next".to_owned(),
            path: vec!["Plans".to_owned(), "Next year".to_owned()],
            ..RemoteFolderPage::default()
        }))),
    );
    let view = daemon.view().choose;
    assert!(!view.can_apply);
    assert!(
        view.note.text.contains("Press Select all"),
        "{}",
        view.note.text
    );
    daemon.act(Action::StartSyncing);
    assert!(!starts(&daemon));
    // Clear can't do it either, and everything is still checked.
    daemon.act(Action::ClearAll);
    assert!(!daemon.view().choose.can_apply);
    daemon.act(Action::SelectAll);
    assert!(daemon.view().choose.can_apply);
}

#[test]
fn very_many_files_are_advised_against_and_not_forbidden() {
    let mut daemon = setting_up(None);
    let mut folders = plans();
    folders[0].1.contents = Some(FolderContents {
        folders: 10,
        files: 300_000,
        bytes: 0,
    });
    daemon.folders = Some(folders);
    daemon.act(Action::ToFolders);
    let advised = |daemon: &Daemon| {
        daemon
            .view()
            .choose
            .more
            .iter()
            .any(|line| line.text.contains("300,000"))
    };
    assert!(advised(&daemon));
    assert!(daemon.view().choose.can_apply);
    daemon.input(Input::TurnRow("folder plans".to_owned()));
    assert!(!advised(&daemon));
}

#[test]
fn the_page_of_the_largest_library_says_that_there_are_very_many() {
    let banner = |files| {
        let mut daemon = with(vec![library(FIRST, 1, AccountState::UpToDate)]);
        daemon.counted = FolderTreeSummary {
            kept_files: Some(files),
            kept_folders: Some(0),
            ..FolderTreeSummary::default()
        };
        daemon.input(Input::AccountsChanged);
        daemon.input(Input::Show(id(FIRST)));
        daemon
            .view()
            .banners
            .rows
            .iter()
            .any(|banner| banner.button.action == Some(Action::ChooseFolders))
    };
    assert!(banner(300_000));
    assert!(!banner(299_999));
}

// ---- A shortcut in the tree ----------------------------------------------------------------

#[test]
fn a_shortcut_to_a_library_has_a_way_on() {
    let mut daemon = with(Vec::new());
    daemon.others = vec![(
        TOP.to_owned(),
        RemoteOther {
            id: "short".to_owned(),
            name: "Plans".to_owned(),
            kind: OtherKind::SharedFolder,
            name_problem: None,
        },
    )];
    daemon.act(Action::ChooseFolders);
    daemon.answer_call(
        |call| matches!(call, Call::Shortcuts(_)),
        Ok(Reply::Shortcuts(Box::new(LibraryShortcuts {
            shortcuts: vec![LibraryShortcut {
                item: "short".to_owned(),
                name: "Plans".to_owned(),
                library: found("d1", "Documents"),
                site: Some("Marketing".to_owned()),
                folder: "f1".to_owned(),
            }],
            trouble: None,
        }))),
    );
    let view = daemon.view();
    let row = view
        .list_rows
        .iter()
        .find(|row| row.key == "folder short")
        .expect("its row");
    assert_eq!(row.text, "In a SharePoint library");
    assert_eq!(row.button.text, "Sync this library…");
    daemon.input(Input::PressRow("folder short".to_owned()));
    assert!(matches!(
        daemon.last(),
        Call::AddLibrary(_, drive, Some((folder, _))) if drive == "d1" && folder == "f1"
    ));
    // Its row waits, and takes no second press.
    let button = |daemon: &Daemon| {
        daemon
            .view()
            .list_rows
            .iter()
            .find(|row| row.key == "folder short")
            .map(|row| row.button.clone())
            .expect("its row")
    };
    assert!(button(&daemon).busy);
    daemon.input(Input::PressRow("folder short".to_owned()));
    assert_eq!(
        daemon.waits_for(|call| matches!(call, Call::AddLibrary(..))),
        1
    );
    daemon.refuse(DaemonError::Failed("made up".to_owned()));
    assert!(!button(&daemon).busy);
    assert!(daemon.toast().starts_with("Couldn't add this library."));
}

fn short() -> LibraryShortcut {
    LibraryShortcut {
        item: "short".to_owned(),
        name: "Plans".to_owned(),
        library: found("d1", "Documents"),
        site: Some("Marketing".to_owned()),
        folder: "f1".to_owned(),
    }
}

fn shortcuts(shortcuts: Vec<LibraryShortcut>) -> Result<Reply, CallError> {
    Ok(Reply::Shortcuts(Box::new(LibraryShortcuts {
        shortcuts,
        trouble: None,
    })))
}

fn is_shortcuts(call: &Call) -> bool {
    matches!(call, Call::Shortcuts(_))
}

/// On "Files that can't sync" of the account, whose one file is that shortcut.
fn among_the_files(shortcut: LibraryShortcut, libraries: Vec<LibrarySummary>) -> Daemon {
    let mut daemon = with(libraries);
    daemon.issues = vec![counted_in(IssueGroup::NotSupported, IssueSection::Fix, 1)];
    daemon.items = vec![IssueItem {
        item: Some("short".to_owned()),
        ..issue(1)
    }];
    daemon.input(Input::IssuesChanged(id(1)));
    daemon.act(Action::ReviewFiles);
    daemon.answer_call(is_shortcuts, shortcuts(vec![shortcut]));
    daemon
}

fn file(daemon: &Daemon) -> ListRow {
    daemon
        .view()
        .list_rows
        .iter()
        .find(|row| row.kind == RowKind::File)
        .cloned()
        .expect("the file")
}

#[test]
fn a_shortcut_among_the_files_that_cannot_sync_has_a_way_on() {
    let mut daemon = among_the_files(short(), Vec::new());
    let row = file(&daemon);
    assert_eq!(row.reason, "In a SharePoint library");
    assert_eq!(row.button.text, "Sync this library…");
    daemon.input(Input::PressRow(row.key));
    assert!(matches!(
        daemon.last(),
        Call::AddLibrary(account, drive, _) if *account == id(1) && drive == "d1"
    ));
    assert!(file(&daemon).button.busy);
    daemon.libraries = Some(vec![library(FIRST, 1, AccountState::SetupNotFinished)]);
    daemon.answer(added());
    assert_eq!(daemon.view().setup.step, "Step 1 of 2");
}

/// The way leads to the folder, not to the top of the library.
#[test]
fn a_shortcut_to_a_library_that_is_here_shows_its_folder() {
    let here = LibraryShortcut {
        library: FoundLibrary {
            added: Some(LibraryHere {
                library: id(FIRST),
                path: Some(LIBRARY_FOLDER.to_owned()),
            }),
            ..found("d1", "Documents")
        },
        folder: "next".to_owned(),
        ..short()
    };
    let mut daemon = among_the_files(here, vec![library(FIRST, 1, AccountState::UpToDate)]);
    let row = file(&daemon);
    assert_eq!(row.button.text, "Show");
    daemon.folders = Some(plans());
    daemon.input(Input::PressRow(row.key));
    assert_eq!(daemon.view().libraries.shown, id(FIRST));
    daemon.answer_call(
        |call| matches!(call, Call::FindFolder(_, folder) if folder == "next"),
        Ok(Reply::Folders(Box::new(RemoteFolderPage {
            id: "next".to_owned(),
            path: vec!["Plans".to_owned(), "Next year".to_owned()],
            ..RemoteFolderPage::default()
        }))),
    );
    let view = daemon.view();
    assert_eq!(view.choose.reached.value, "folder next");
    assert!(view.list_rows.iter().any(|row| row.key == "folder next"));
    assert!(!view.choose.can_apply, "nothing was chosen by that");
}

/// Who changed the choice meanwhile loses nothing.
#[test]
fn a_library_that_arrives_waits_while_folders_are_being_chosen() {
    let mut daemon = with(Vec::new());
    daemon.folders = Some(plans());
    daemon.others = vec![(
        TOP.to_owned(),
        RemoteOther {
            id: "short".to_owned(),
            name: "Team".to_owned(),
            kind: OtherKind::SharedFolder,
            name_problem: None,
        },
    )];
    daemon.act(Action::ChooseFolders);
    daemon.answer_call(is_shortcuts, shortcuts(vec![short()]));
    daemon.input(Input::PressRow("folder short".to_owned()));
    daemon.input(Input::TurnRow("folder other".to_owned()));
    daemon.libraries = Some(vec![library(FIRST, 1, AccountState::SetupNotFinished)]);
    daemon.answer_call(|call| matches!(call, Call::AddLibrary(..)), added());
    assert_eq!(daemon.screen(), Screen::Choose);
    assert!(daemon.view().choose.can_apply, "the choice is still there");
    assert_eq!(daemon.view().libraries.of[0].rows.len(), 1);
}

// ---- Stopping, and what is only read here --------------------------------------------------

#[test]
fn stopping_asks_and_says_where_the_files_are() {
    let mut daemon = shown(AccountState::UpToDate);
    daemon.act(Action::StopLibrary);
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::StopLibrary);
    assert!(dialog.body.contains("~/Contoso"), "{}", dialog.body);
    assert!(dialog.careful && !dialog.danger);
    daemon.act(Action::ConfirmStopLibrary);
    assert_eq!(daemon.last(), &Call::StopLibrary(id(FIRST)));
    assert!(daemon.dialog().primary.busy);
    daemon.libraries = Some(Vec::new());
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.view().account.id, id(1));
    assert!(daemon.toast().contains("no longer syncs"));
}

/// The signal that the list changed can come before the answer.
#[test]
fn a_library_gone_from_the_list_before_the_answer_is_still_named() {
    let mut daemon = shown(AccountState::UpToDate);
    daemon.act(Action::StopLibrary);
    daemon.act(Action::ConfirmStopLibrary);
    daemon.libraries = Some(Vec::new());
    daemon.input(Input::AccountsChanged);
    let waiting = daemon.dialog();
    assert_eq!(
        waiting.kind,
        DialogKind::StopLibrary,
        "a dialog without words would lock the window"
    );
    assert!(waiting.title.contains("Marketing - Documents"));
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert!(daemon.toast().contains("Marketing - Documents"));

    let mut daemon = setting_up(None);
    daemon.act(Action::UseAnotherAccount);
    daemon.libraries = Some(Vec::new());
    daemon.input(Input::AccountsChanged);
    daemon.answer(Ok(Reply::Cancelled(true)));
    assert_eq!(daemon.screen(), Screen::AddLibrary);
}

#[test]
fn a_stop_that_failed_says_that_nothing_changed() {
    let mut daemon = shown(AccountState::UpToDate);
    daemon.act(Action::StopLibrary);
    daemon.act(Action::ConfirmStopLibrary);
    daemon.refuse(DaemonError::Failed("disk".to_owned()));
    let dialog = daemon.dialog();
    assert!(dialog.title.starts_with("Couldn't stop syncing"));
    assert!(dialog.body.starts_with("Nothing was changed"));
    assert_eq!(dialog.primary.text, "Try again");
    assert_eq!(daemon.view().libraries.shown, id(FIRST));
}

#[test]
fn signing_out_says_what_becomes_of_the_libraries() {
    let mut daemon = with(vec![
        library(FIRST, 1, AccountState::UpToDate),
        library(FIRST + 1, 1, AccountState::UpToDate),
    ]);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::AskSignOut(id(1)));
    assert!(daemon.dialog().note.starts_with("Its 2 libraries stop"));
}

#[test]
fn a_read_only_library_says_why_and_can_be_tried() {
    let mut daemon = with(vec![LibrarySummary {
        read_only: true,
        ..library(FIRST, 1, AccountState::UpToDate)
    }]);
    daemon.library.writing = Writing::CheckOut;
    daemon.input(Input::Show(id(FIRST)));
    assert_eq!(daemon.view().shared.why.does, Some(Action::WhyReadOnly));
    daemon.act(Action::WhyReadOnly);
    assert_eq!(daemon.dialog().kind, DialogKind::WhyReadOnly);
    daemon.act(Action::OpenSite);
    assert!(
        daemon
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::OpenSite(_)))
    );
    daemon.act(Action::TryWriting);
    assert_eq!(daemon.last(), &Call::TryWriting(id(FIRST)));
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn what_is_only_read_here_is_told_until_it_was_read() {
    let mut daemon = with(vec![LibrarySummary {
        read_only: true,
        ..library(FIRST, 1, AccountState::UpToDate)
    }]);
    daemon.library.writing = Writing::CheckOut;
    daemon.library.read_only_news = Some(true);
    daemon.input(Input::Show(id(FIRST)));
    let told = |daemon: &Daemon| {
        daemon
            .view()
            .banners
            .rows
            .iter()
            .any(|banner| banner.text.contains("can only be read here"))
    };
    assert!(told(&daemon));
    daemon.act(Action::DismissReadOnly);
    assert_eq!(daemon.last(), &Call::DismissReadOnly(id(FIRST)));
    // It could not be kept: it stays news.
    daemon.refuse(DaemonError::Failed("made up".to_owned()));
    assert!(told(&daemon));
    daemon.act(Action::DismissReadOnly);
    daemon.library.read_only_news = None;
    daemon.answer(Ok(Reply::Done));
    assert!(!told(&daemon));
    // Found out anew, which only the list's signal tells.
    daemon.library.read_only_news = Some(true);
    daemon.input(Input::AccountsChanged);
    assert!(told(&daemon));
}

// ---- Deleting for everyone -----------------------------------------------------------------

/// On the safety page of the library, asked whether to delete for everyone.
fn asked_to_delete() -> Daemon {
    let mut daemon = shown(AccountState::SafetyStop);
    daemon.stops = vec![stop(1, StopSide::Local)];
    daemon.act(Action::ReviewStop);
    assert_eq!(daemon.screen(), Screen::Stop);
    give(&mut daemon, 1, "applyDeletions");
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::DeleteForEveryone);
    assert!(dialog.danger && dialog.question > 0);
    assert_eq!(dialog.title, "Delete 250 files for everyone?");
    daemon
}

fn answers(daemon: &Daemon) -> Vec<&Call> {
    daemon
        .calls
        .iter()
        .filter(|call| matches!(call, Call::AnswerStop(..)))
        .collect()
}

#[test]
fn deleting_for_everyone_is_asked_and_sent_for_that_stop_only() {
    let mut daemon = asked_to_delete();
    assert!(answers(&daemon).is_empty());
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert!(answers(&daemon).is_empty(), "Cancel sends nothing");

    give(&mut daemon, 1, "applyDeletions");
    daemon.act(Action::ConfirmDeleteForEveryone);
    assert_eq!(
        answers(&daemon),
        [&Call::AnswerStop(
            id(FIRST),
            id(1),
            StopChoice::ApplyDeletions
        )]
    );
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn what_deletes_only_here_is_not_asked_twice() {
    let mut daemon = shown(AccountState::SafetyStop);
    daemon.stops = vec![stop(1, StopSide::Remote)];
    daemon.act(Action::ReviewStop);
    give(&mut daemon, 1, "applyDeletions");
    assert_eq!(answers(&daemon).len(), 1);
}

/// The question never outlives its stop: a dialog without words would lock the window.
#[test]
fn the_question_closes_with_its_stop() {
    let changes: [fn(&mut Daemon); 4] = [
        |daemon| daemon.stops.clear(),
        |daemon| daemon.stops = vec![stop(2, StopSide::Local)],
        |daemon| daemon.stops[0].answered = true,
        |daemon| daemon.list_error = Some(CallError::Unsupported),
    ];
    for (n, change) in changes.into_iter().enumerate() {
        let mut daemon = asked_to_delete();
        change(&mut daemon);
        daemon.input(Input::AccountChanged(id(FIRST)));
        assert_eq!(daemon.dialog().kind, DialogKind::None, "{n}");
        // The window takes what is asked of it again, and a late press deletes nothing.
        daemon.act(Action::ConfirmDeleteForEveryone);
        assert!(answers(&daemon).is_empty(), "{n}");
        daemon.act(Action::OpenSettings);
        assert_eq!(daemon.screen(), Screen::Settings, "{n}");
        while daemon.toast() != shown_words::NOTHING_DELETED {
            assert_ne!(daemon.toast(), "", "{n}: it is said");
            let serial = daemon.view().toast.serial;
            daemon.input(Input::ToastShown(serial));
        }
    }
}

// ---- Large files ---------------------------------------------------------------------------

/// On the list of the account, which has large files that need a permission.
fn large_files(access: PermissionAccess) -> Daemon {
    let mut daemon = with(Vec::new());
    daemon.issues = vec![counted_in(
        IssueGroup::UploadPermission,
        IssueSection::Fix,
        2,
    )];
    daemon.problem.uploads = Some(access);
    daemon.input(Input::IssuesChanged(id(1)));
    daemon.act(Action::ReviewFiles);
    daemon
}

fn group(daemon: &Daemon) -> ListRow {
    daemon
        .view()
        .list_rows
        .iter()
        .find(|row| row.key == "group UploadPermission Fix")
        .cloned()
        .expect("the group")
}

#[test]
fn who_can_allow_large_files_is_sent_to_the_browser_once() {
    let mut daemon = large_files(allowed(Access::ConsentMissing));
    let row = group(&daemon);
    assert_eq!(row.button.text, "Allow in browser");
    daemon.input(Input::PressRow(row.key));
    assert_eq!(daemon.dialog().kind, DialogKind::Permission);
    assert_eq!(daemon.dialog().title, "Allow uploads over 250 MB");
    assert_eq!(
        daemon.last(),
        &Call::BeginPermission(id(1), Permission::Uploads)
    );
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(SignInStep::Succeeded { account: id(1) });
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.toast(), "Large files are being uploaded");
    assert_eq!(
        daemon.last(),
        &Call::RetryIssues(id(1), IssueGroup::UploadPermission)
    );
}

#[test]
fn an_administrator_gets_a_request_and_the_files_are_tried_again() {
    let mut daemon = large_files(allowed(Access::AdminApproval));
    let row = group(&daemon);
    assert_eq!(row.button.text, "Copy a request for your administrator");
    daemon.input(Input::PressRow(row.key.clone()));
    assert!(
        daemon
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::Copy(text) if text.contains("MyFiles.Write")))
    );
    assert_eq!(row.more[0].text, "Try again");
    daemon.input(Input::ActOnRow(row.key, Action::RetryUploads));
    assert_eq!(
        daemon.last(),
        &Call::RetryIssues(id(1), IssueGroup::UploadPermission)
    );
}

#[test]
fn details_are_offered_only_where_there_are_some() {
    let blocked = |details: Option<&str>| {
        large_files(PermissionAccess {
            details: details.map(ToOwned::to_owned),
            ..allowed(Access::Blocked)
        })
    };
    assert!(group(&blocked(None)).more.is_empty());
    let mut daemon = blocked(Some("AADSTS00000: made up"));
    let row = group(&daemon);
    assert_eq!(row.button.text, "Try again");
    assert_eq!(row.more[0].text, "Copy details");
    daemon.input(Input::ActOnRow(row.key, Action::CopyUploadsDetails));
    assert!(
        daemon
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::Copy(text) if text.contains("made up")))
    );
}

#[test]
fn sites_that_were_allowed_are_looked_for_at_once() {
    let mut daemon = finding();
    daemon.answer_sites(refused(Access::ConsentMissing));
    daemon.act(Action::AllowSites);
    daemon.answer(Ok(Reply::Started(id(100))));
    daemon.step(SignInStep::Succeeded { account: id(1) });
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.screen(), Screen::AddLibrary);
    assert_eq!(daemon.view().sites.permission.title, "");
    assert_eq!(
        daemon.waits_for(|call| matches!(call, Call::FindSites(..))),
        1
    );
}

// ---- The sidebar and the owner -------------------------------------------------------------

#[test]
fn hiding_the_selected_library_shows_its_account() {
    let mut daemon = shown(AccountState::UpToDate);
    daemon.input(Input::FoldLibraries(id(1), true));
    let view = daemon.view();
    assert_eq!(view.account.id, id(1));
    assert_eq!(view.libraries.shown, "");
    assert!(view.libraries.of[0].hidden);
    // One that is shown is not hidden.
    daemon.input(Input::Show(id(FIRST)));
    assert!(!daemon.view().libraries.of[0].hidden);
}

/// The page says what is wrong with the account, which nobody looked at yet.
#[test]
fn the_account_a_library_waits_for_is_read() {
    let mut daemon = Daemon::new(vec![work(2), work(1)]);
    daemon.path = Some(FOLDER.to_owned());
    daemon.libraries = Some(vec![library(FIRST, 1, AccountState::Waiting)]);
    daemon.waits_for_account = true;
    daemon.connect();
    assert_eq!(daemon.count(&Call::Details(id(1))), 0);
    daemon.input(Input::Show(id(FIRST)));
    assert_eq!(daemon.count(&Call::Details(id(1))), 1);
}

/// Two accounts of one organisation: the address says whose library it is, also before both were looked at.
#[test]
fn two_accounts_of_one_organisation_are_told_apart() {
    let mut daemon = shown(AccountState::UpToDate);
    assert!(daemon.view().account.identity.contains("Contoso"));

    daemon = Daemon::new(vec![work(1), work(2)]);
    daemon.path = Some(FOLDER.to_owned());
    daemon.libraries = Some(vec![
        library(FIRST, 1, AccountState::UpToDate),
        library(FIRST + 1, 2, AccountState::UpToDate),
    ]);
    daemon.connect();
    daemon.input(Input::Show(id(FIRST)));
    assert!(daemon.view().account.identity.contains("user1@example.com"));
}

/// What nobody knows is never "nothing leaves".
#[test]
fn files_that_leave_are_told_of_while_their_number_is_not_known() {
    let mut daemon = with(vec![library(FIRST, 1, AccountState::UpToDate)]);
    daemon.here_waits = true;
    daemon.input(Input::Show(id(FIRST)));
    daemon.act(Action::StopLibrary);
    assert!(
        daemon
            .dialog()
            .body
            .contains("Files that are online only leave this computer")
    );
    daemon.act(Action::CloseDialog);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::AskSignOut(id(1)));
    assert!(
        daemon
            .dialog()
            .note
            .contains("Files that are online only leave this computer and stay in the library.")
    );
}

/// An answer for one library says nothing about the question that is open for another.
#[test]
fn busy_is_only_about_the_library_that_was_asked() {
    let mut daemon = with(vec![
        library(FIRST, 1, AccountState::UpToDate),
        library(FIRST + 1, 1, AccountState::UpToDate),
    ]);
    daemon.input(Input::Show(id(FIRST)));
    daemon.act(Action::StopLibrary);
    daemon.act(Action::ConfirmStopLibrary);
    daemon.answer_call(
        |call| *call == Call::StopLibrary(id(FIRST)),
        Err(CallError::Refused(DaemonError::Busy(String::new()))),
    );
    assert!(!daemon.dialog().primary.busy);
    daemon.act(Action::CloseDialog);
    daemon.input(Input::Show(id(FIRST + 1)));
    daemon.act(Action::StopLibrary);
    daemon.act(Action::ConfirmStopLibrary);
    daemon.machine.library_stopped(
        &id(FIRST),
        &Err(CallError::Refused(DaemonError::Busy(String::new()))),
    );
    assert!(daemon.dialog().primary.busy);
}

// ---- The words -----------------------------------------------------------------------------

/// Everything a page of a library can say of `state`.
fn said(state: AccountState) -> String {
    let mut daemon = shown(state);
    let page = format!("{:?}", daemon.view());
    daemon.act(Action::ChooseFolders);
    format!("{page}{:?}", daemon.view().choose)
}

/// It is not the user's own drive, and what is in it is not only theirs.
#[test]
fn no_text_of_a_library_says_your_onedrive() {
    for state in [
        AccountState::UpToDate,
        AccountState::Syncing,
        AccountState::Paused,
        AccountState::Offline,
        AccountState::SignedOut,
        AccountState::FolderProblem,
        AccountState::SafetyStop,
        AccountState::FilesUnavailable,
        AccountState::SetupNotFinished,
        AccountState::SetupAgain,
    ] {
        let mut said = said(state);
        if state == AccountState::SafetyStop {
            for side in [StopSide::Local, StopSide::Remote] {
                let mut daemon = shown(state);
                daemon.stops = vec![stop(1, side)];
                daemon.stop_files = 250;
                daemon.act(Action::ReviewStop);
                said += &format!("{:?}", daemon.view());
                give(&mut daemon, 1, "applyDeletions");
                said += &format!("{:?}", daemon.view());
                let mut daemon = shown(state);
                daemon.stops = vec![stop(1, side)];
                daemon.stop_files = 250;
                daemon.act(Action::ReviewStop);
                daemon.act(Action::ReviewStopFiles);
                said += &format!("{:?}", daemon.view());
            }
        }
        if state == AccountState::UpToDate {
            let mut daemon = shown(state);
            daemon.act(Action::StopLibrary);
            said += &format!("{:?}", daemon.dialog());
            daemon.act(Action::CloseDialog);
            daemon.issues = vec![counted_in(
                IssueGroup::UploadPermission,
                IssueSection::Fix,
                2,
            )];
            daemon.input(Input::IssuesChanged(id(FIRST)));
            daemon.act(Action::ReviewFiles);
            said += &format!("{:?}", daemon.view());
        }
        for wrong in [
            "your OneDrive",
            "Your OneDrive",
            "your library",
            "Your library",
        ] {
            assert!(!said.contains(wrong), "{state:?}: {wrong}");
        }
    }
}

/// A library that is here can be told from one that isn't.
#[test]
fn a_library_that_is_here_is_added() {
    let mut daemon = with(vec![library(FIRST, 1, AccountState::UpToDate)]);
    daemon.input(Input::AddLibrary(id(1)));
    daemon.answer_sites(sites(vec![site("m", "Marketing")]));
    daemon.answer_call(
        |call| matches!(call, Call::SiteLibraries(..)),
        libraries(vec![FoundLibrary {
            added: Some(LibraryHere {
                library: id(FIRST),
                path: Some(LIBRARY_FOLDER.to_owned()),
            }),
            ..found("d1", "Documents")
        }]),
    );
    let entry = daemon.entry("site m");
    assert!(entry.added);
    assert_eq!(entry.button, "");
}
