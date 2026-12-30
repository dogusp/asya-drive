//! Files on demand: the choice in the setup, "Files on this computer", and changing how files are kept.

use asya_drive_ipc::types::{
    FilesUnavailable, FilesWait, NotOpenedReason, PathRefusal, RefusedPath, WhenOpened,
    WhenOpenedResult,
};

use super::*;

const GIB: u64 = 1 << 30;

/// `text` without the marks around names.
fn plain(text: &str) -> String {
    text.replace(['\u{2068}', '\u{2069}'], "")
}

/// An account whose files download when they are opened.
pub(super) fn opened() -> FilesHere {
    FilesHere {
        here_bytes: Some(12 * GIB),
        online_bytes: Some(36 * GIB),
        online_files: Some(1200),
        freeable_bytes: Some(3 * GIB),
        free_bytes: Some(40 * GIB),
        ..FilesHere::new(
            FilesMode::WhenOpened,
            WhenOpened::new(WhenOpenedResult::Possible),
        )
    }
}

/// One that keeps everything, and could do it otherwise.
fn everything() -> FilesHere {
    FilesHere {
        files: FilesMode::Everything,
        online_bytes: Some(0),
        online_files: Some(0),
        ..opened()
    }
}

/// One of a few ways to keep files, for tests of any order of events.
pub(super) fn any_here(how: u32) -> Option<FilesHere> {
    match how {
        0 => None,
        1 => Some(everything()),
        2 => Some(FilesHere {
            changing_to: Some(FilesMode::Everything),
            ..opened()
        }),
        3 => Some(FilesHere {
            free_bytes: Some(GIB),
            ..opened()
        }),
        _ => Some(opened()),
    }
}

pub(super) fn kept(path: &str) -> AlwaysKept {
    AlwaysKept {
        path: path.to_owned(),
        folder: true,
        bytes: Some(GIB),
        left_bytes: Some(0),
        waits_for: None,
        online_only_files: None,
    }
}

/// Connected, with an account that has a folder and keeps its files so.
fn keeps(here: FilesHere) -> Daemon {
    let mut daemon = Daemon::new(vec![AccountSummary {
        setup_finished: true,
        ..summary(1, AccountState::UpToDate)
    }]);
    daemon.path = Some(FOLDER.to_owned());
    daemon.here = Some(here);
    daemon.connect();
    daemon
}

/// The same, on "Files on this computer".
fn on_page() -> Daemon {
    let mut daemon = keeps(opened());
    daemon.kept = vec![kept("Music"), kept("Work")];
    daemon.act(Action::ManageFiles);
    assert_eq!(daemon.screen(), Screen::FilesHere);
    daemon
}

#[expect(clippy::unnecessary_wraps, reason = "an answer as a call gives it")]
fn files(answer: FilesAnswer) -> Result<Reply, CallError> {
    Ok(Reply::Files(Box::new(answer)))
}

fn waiting(n: u32) -> Result<Reply, CallError> {
    files(FilesAnswer {
        change: Some(id(n)),
        bytes: Some(3 * GIB),
        ..FilesAnswer::new(FilesResult::Waiting)
    })
}

#[expect(clippy::unnecessary_wraps, reason = "an answer as a call gives it")]
fn freed(end: FreedUp) -> Result<Reply, CallError> {
    Ok(Reply::Freed(Box::new(end)))
}

#[expect(clippy::unnecessary_wraps, reason = "an answer as a call gives it")]
fn changed(answer: ChangeFilesAnswer) -> Result<Reply, CallError> {
    Ok(Reply::FilesChanged(Box::new(answer)))
}

fn finishes(daemon: &mut Daemon, n: u32, result: ChangeResult) {
    daemon.input(Input::ChangeFinished(
        id(n),
        ChangeOutcome {
            result,
            details: None,
        },
    ));
}

fn toast(daemon: &Daemon) -> String {
    plain(&daemon.view().toast.text)
}

/// The whole list of calls left to the test, taken from it.
fn asked(daemon: &mut Daemon) -> Vec<Call> {
    mem::take(&mut daemon.asked)
        .into_iter()
        .map(|(_, call)| call)
        .collect()
}

// ---- A background service of before ---------------------------------------------------------------

#[test]
fn a_service_without_it_looks_as_before_and_is_asked_once() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    let view = daemon.view();
    assert_eq!(view.folder.here, "");
    assert_eq!(view.folder.manage, Button::default());
    assert_eq!(view.rows[0].files, "");
    assert_eq!(view.stopped_note, "");
    daemon.act(Action::ManageFiles);
    assert_eq!(daemon.screen(), Screen::Account);
    daemon.input(Input::AccountChanged(id(1)));
    daemon.input(Input::FilesHereChanged(id(1)));
    daemon.settings(tabs::ACCOUNTS);
    assert_eq!(daemon.count(&Call::FilesHere(id(1))), 1);
    // In the setup the choice is not there, and the setup ends as it did.
    let mut daemon = Daemon::choosing();
    assert!(!daemon.view().setup.files.shows);
    daemon.act(Action::DownloadWhenOpened);
    daemon.act(Action::ToFolders);
    daemon.act(Action::StartSyncing);
    assert_eq!(
        daemon.last(),
        &Call::FinishSetup(id(1), TOKEN.to_owned(), Vec::new())
    );
}

/// Also when something changes before it said that it does not know the question.
#[test]
fn a_service_without_it_is_not_asked_again_by_a_change_before_its_answer() {
    let mut daemon = Daemon::new(vec![AccountSummary {
        setup_finished: true,
        ..summary(1, AccountState::UpToDate)
    }]);
    daemon.path = Some(FOLDER.to_owned());
    daemon.here_waits = true;
    daemon.connect();
    daemon.becomes(AccountState::Paused);
    let asks = |(_, call): &(u64, Call)| *call == Call::FilesHere(id(1));
    let at = daemon.asked.iter().position(asks).unwrap();
    let (request, _) = daemon.asked.remove(at);
    daemon.input(Input::Answered(request, Err(CallError::Unsupported)));
    assert!(!daemon.asked.iter().any(asks));
    assert_eq!(daemon.count(&Call::FilesHere(id(1))), 1);
}

// ---- The choice in the setup ----------------------------------------------------------------------

/// Connected, on the Folder step, where files on demand are answered so.
fn choosing_with(answer: WhenOpened) -> Daemon {
    let mut daemon = Daemon::with(1);
    daemon.check = Some(FolderCheck {
        when_opened: Some(answer),
        ..usable(FolderCheckResult::New)
    });
    daemon.act(Action::ContinueSetup);
    daemon
}

#[test]
fn downloading_when_opened_is_chosen_where_it_can_work() {
    let mut daemon = choosing_with(WhenOpened::new(WhenOpenedResult::Possible));
    let setup = daemon.view().setup;
    assert!(setup.files.shows && setup.files.when_opened.selected);
    assert_eq!(setup.about, "Your OneDrive shows up in this folder.");
    assert_eq!(
        setup.space.text,
        "Takes almost no space now · 200 GB free on this disk"
    );
    daemon.act(Action::ToFolders);
    let choose = daemon.view().choose;
    assert_eq!(choose.title, "Choose which folders to show");
    assert!(choose.body.contains("don't appear on this computer"));
    assert_eq!(
        choose.summary.text,
        "Checked folders are shown · files download when you open them"
    );
    daemon.act(Action::StartSyncing);
    assert_eq!(
        daemon.last(),
        &Call::FinishSetupAs(
            id(1),
            Some(TOKEN.to_owned()),
            Vec::new(),
            FilesMode::WhenOpened
        )
    );
    daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::Ok)))));
    assert_eq!(
        toast(&daemon),
        "Account 1 is ready. Files in ~/OneDrive download when you open them."
    );
}

#[test]
fn keeping_everything_is_a_click_away_and_says_what_it_needs() {
    let mut daemon = choosing_with(WhenOpened::new(WhenOpenedResult::Possible));
    daemon.act(Action::KeepEverything);
    let setup = daemon.view().setup;
    assert!(setup.files.everything.selected && !setup.files.when_opened.selected);
    assert!(setup.files.everything.text.ends_with("Needs 12 GB."));
    assert!(setup.about.contains("keeps a copy"));
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.view().choose.title, "Choose what to download");
    daemon.act(Action::StartSyncing);
    assert!(matches!(
        daemon.last(),
        Call::FinishSetupAs(_, Some(_), _, FilesMode::Everything)
    ));
    daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::Ok)))));
    assert!(toast(&daemon).contains("Your files are downloading to"));
}

#[test]
fn where_it_cannot_work_everything_is_kept_and_the_reason_shows() {
    let mut daemon = choosing_with(WhenOpened {
        command: Some("sudo dnf install fuse3".to_owned()),
        details: Some("no /dev/fuse".to_owned()),
        ..WhenOpened::new(WhenOpenedResult::NoFuse)
    });
    let setup = daemon.view().setup;
    assert!(!setup.files.when_opened.enabled && setup.files.everything.selected);
    assert!(setup.files.when_opened.text.contains("fuse3"));
    assert!(setup.can_start);
    assert_eq!(setup.details, "", "they stand under the choice");
    // It can't be chosen.
    daemon.act(Action::DownloadWhenOpened);
    assert!(daemon.view().setup.files.everything.selected);
    daemon.act(Action::CopyFilesCommand);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::Copy("sudo dnf install fuse3".to_owned()))
    );
    daemon.act(Action::CopyDetails);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::Copy("no /dev/fuse".to_owned()))
    );
    // Installed meanwhile: what was only preselected is so again.
    daemon.check = Some(FolderCheck {
        when_opened: Some(WhenOpened::new(WhenOpenedResult::Possible)),
        ..usable(FolderCheckResult::New)
    });
    daemon.act(Action::CheckFolder);
    assert!(daemon.view().setup.files.when_opened.selected);
}

#[test]
fn a_click_of_the_user_comes_back_with_a_folder_where_it_works() {
    let mut daemon = choosing_with(WhenOpened::new(WhenOpenedResult::Possible));
    daemon.act(Action::KeepEverything);
    daemon.check = Some(FolderCheck {
        when_opened: Some(WhenOpened::new(WhenOpenedResult::FileSystem)),
        ..usable(FolderCheckResult::New)
    });
    daemon.act(Action::CheckFolder);
    daemon.check = Some(FolderCheck {
        when_opened: Some(WhenOpened::new(WhenOpenedResult::Possible)),
        ..usable(FolderCheckResult::New)
    });
    daemon.act(Action::CheckFolder);
    assert!(daemon.view().setup.files.everything.selected);
}

#[test]
fn a_drive_larger_than_the_disk_is_no_obstacle_when_files_download_later() {
    let mut daemon = Daemon::with(1);
    let small = FolderCheck {
        when_opened: Some(WhenOpened::new(WhenOpenedResult::Possible)),
        free_bytes: Some(2 << 30),
        space: Some(Space::TooSmall),
        ..usable(FolderCheckResult::New)
    };
    daemon.check = Some(small);
    daemon.preview = Some(SelectionPreview {
        space: Some(Space::TooSmall),
        ..SelectionPreview::default()
    });
    daemon.act(Action::ContinueSetup);
    assert_eq!(daemon.view().setup.space.look, Look::Plain);
    daemon.act(Action::KeepEverything);
    let space = daemon.view().setup.space.text;
    assert!(
        space.ends_with("Or let files download when you open them."),
        "{space}"
    );
    daemon.act(Action::DownloadWhenOpened);
    daemon.act(Action::ToFolders);
    assert!(daemon.view().choose.can_apply);
}

#[test]
fn where_the_system_chooses_the_folder_none_is_named() {
    let mut daemon = Daemon::with(1);
    // The folder in the field can't be used, which is no matter then.
    daemon.check = Some(FolderCheck {
        when_opened: Some(WhenOpened {
            folder_by_system: Some(true),
            ..WhenOpened::new(WhenOpenedResult::Possible)
        }),
        ..FolderCheck::refused(FolderRefusal::Home)
    });
    daemon.act(Action::ContinueSetup);
    let setup = daemon.view().setup;
    assert!(!setup.files.system_folder.is_empty() && setup.can_start);
    assert_eq!(setup.result.text, "");
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.screen(), Screen::Choose);
    daemon.act(Action::StartSyncing);
    assert_eq!(
        daemon.last(),
        &Call::FinishSetupAs(id(1), None, Vec::new(), FilesMode::WhenOpened)
    );
    daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::Ok)))));
    assert!(toast(&daemon).contains("in the sidebar of Finder"));

    // With everything kept the folder counts again.
    let mut daemon = Daemon::with(1);
    daemon.check = Some(FolderCheck {
        when_opened: Some(WhenOpened {
            folder_by_system: Some(true),
            ..WhenOpened::new(WhenOpenedResult::Possible)
        }),
        ..FolderCheck::refused(FolderRefusal::Home)
    });
    daemon.act(Action::ContinueSetup);
    daemon.act(Action::KeepEverything);
    let setup = daemon.view().setup;
    assert!(!setup.can_start && setup.files.system_folder.is_empty());
    assert_ne!(setup.result.text, "");
}

// ---- The account's page ----------------------------------------------------------------------------

/// A notification about these files leads to their page, and does not begin it anew when it shows.
#[test]
fn a_requested_page_of_the_files_opens() {
    let asked = || RequestedPage {
        files_here: Some(true),
        ..wants(ReportedPage::Account, 1)
    };
    let mut daemon = keeps(opened());
    daemon.kept = vec![kept("Music")];
    daemon.request(asked());
    assert_eq!(daemon.screen(), Screen::FilesHere);
    assert_eq!(daemon.view().files.kept.len(), 1);
    daemon.request(asked());
    let view = daemon.view();
    assert_eq!((view.screen, view.files.kept.len()), (Screen::FilesHere, 1));
    let last = daemon.calls.iter().rev().find_map(|call| match call {
        Call::Report(shown) => Some(shown.page),
        _ => None,
    });
    assert_eq!(last, Some(ReportedPage::FilesHere));

    // It keeps every file here by now: there is no such page.
    let mut daemon = keeps(everything());
    daemon.request(asked());
    assert_eq!(daemon.screen(), Screen::Account);
}

#[test]
fn the_folder_card_says_how_much_is_here_and_leads_to_the_page() {
    let mut daemon = keeps(opened());
    let folder = daemon.view().folder;
    assert_eq!(folder.here, "12 GB on this computer · 36 GB online only");
    assert_eq!(folder.manage.action, Some(Action::ManageFiles));
    daemon.act(Action::ManageFiles);
    let view = daemon.view();
    assert_eq!(view.screen, Screen::FilesHere);
    assert_eq!(plain(&view.files.caption), "Account 1 · ~/OneDrive");
    assert_eq!(view.files.here, "12 GB on this computer");
    assert_eq!(view.files.share_text, "25 percent of 48 GB");
    assert!(view.files.kept_known && view.files.kept.is_empty());
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Account);

    let mut daemon = keeps(everything());
    assert_eq!(daemon.view().folder.here, "");
    daemon.act(Action::ManageFiles);
    assert_eq!(daemon.screen(), Screen::Account, "it is not offered");
}

#[test]
fn a_signal_reads_the_page_anew() {
    let mut daemon = on_page();
    daemon.kept.push(kept("Zoo"));
    daemon.here = Some(FilesHere {
        here_bytes: Some(20 * GIB),
        ..opened()
    });
    daemon.input(Input::FilesHereChanged(id(1)));
    let files = daemon.view().files;
    assert_eq!(files.here, "20 GB on this computer");
    assert_eq!(files.kept.len(), 3);
    // It keeps everything now: the page has nothing to say any more.
    daemon.here = Some(everything());
    daemon.input(Input::FilesHereChanged(id(1)));
    assert_eq!(daemon.screen(), Screen::Account);
}

#[test]
fn a_long_list_is_read_in_pages() {
    let mut daemon = keeps(opened());
    daemon.kept = (0..150).map(|n| kept(&format!("Folder {n:03}"))).collect();
    daemon.act(Action::ManageFiles);
    let files = daemon.view().files;
    assert_eq!(files.kept.len(), 100);
    assert_eq!(files.more.action, Some(Action::MoreKept));
    daemon.act(Action::MoreKept);
    let files = daemon.view().files;
    assert_eq!(files.kept.len(), 150);
    assert_eq!(files.more, Button::default());
    // Read again, all that shows stays.
    daemon.input(Input::FilesHereChanged(id(1)));
    assert_eq!(daemon.view().files.kept.len(), 150);
}

// ---- Always keeping --------------------------------------------------------------------------------

#[test]
fn what_is_chosen_is_kept_and_an_empty_choice_is_never_everything() {
    let mut daemon = on_page();
    daemon.act(Action::KeepFolder);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::ChooseFiles {
            folders: true,
            from: Some(FOLDER.to_owned()),
        })
    );
    assert!(daemon.view().files.keep_folder.busy);
    // Another chooser does not open beside it, and the answer of another kind is none of its.
    daemon.act(Action::FreeFiles);
    daemon.input(Input::FolderChosen(Choice::Cancelled));
    assert!(daemon.view().files.keep_folder.busy);
    let path = b"/home/alex/OneDrive/Plans\xFF".to_vec();
    daemon.input(Input::FilesChosen(Chosen::Files {
        paths: vec![path.clone()],
        elsewhere: false,
    }));
    let named = Named {
        on_drive: false,
        paths: Arc::new(vec![path]),
    };
    assert_eq!(daemon.last(), &Call::SetKept(id(1), named, true));
    daemon.answer(files(FilesAnswer::new(FilesResult::Ok)));
    assert!(toast(&daemon).ends_with("is always kept on this computer now."));

    for action in [Action::KeepFiles, Action::FreeFiles, Action::FreeFolder] {
        let mut daemon = on_page();
        for chosen in [
            Chosen::Cancelled,
            Chosen::Files {
                paths: Vec::new(),
                elsewhere: true,
            },
            Chosen::Unavailable,
        ] {
            daemon.act(action);
            daemon.input(Input::FilesChosen(chosen));
        }
        assert_eq!(daemon.asked, [], "an empty list would mean all of it");
        assert_ne!(daemon.view().toast.text, "");
    }
}

#[test]
fn files_that_were_not_taken_are_named() {
    let mut daemon = on_page();
    daemon.act(Action::KeepFiles);
    daemon.input(Input::FilesChosen(Chosen::Files {
        paths: vec![
            b"/srv/a.txt".to_vec(),
            b"/home/alex/OneDrive/b.txt".to_vec(),
        ],
        elsewhere: false,
    }));
    daemon.answer(files(FilesAnswer {
        refused: vec![RefusedPath {
            index: 0,
            reason: PathRefusal::Outside,
            covered_by: None,
        }],
        refused_count: 1,
        ..FilesAnswer::new(FilesResult::Ok)
    }));
    assert_eq!(toast(&daemon), "b.txt is always kept on this computer now.");
    let shown = daemon.view().toast.serial;
    daemon.input(Input::ToastShown(shown));
    assert_eq!(toast(&daemon), "Choose files inside ~/OneDrive.");
}

#[test]
fn without_room_nothing_is_kept_and_the_sizes_are_said() {
    let mut daemon = on_page();
    daemon.act(Action::KeepFolder);
    daemon.input(Input::FilesChosen(Chosen::Files {
        paths: vec![b"/home/alex/OneDrive/Videos".to_vec()],
        elsewhere: false,
    }));
    daemon.answer(files(FilesAnswer {
        bytes: Some(50 * GIB),
        free_bytes: Some(40 * GIB),
        ..FilesAnswer::new(FilesResult::NoSpace)
    }));
    assert_eq!(
        toast(&daemon),
        "Not enough space: 50 GB to download, 40 GB free."
    );
}

#[test]
fn a_row_goes_at_once_and_undo_brings_it_back() {
    let mut daemon = on_page();
    daemon.input(Input::StopKeeping("gone".to_owned()));
    assert_eq!(daemon.asked, [], "it is not on the page");
    daemon.input(Input::StopKeeping("Work".to_owned()));
    daemon.input(Input::StopKeeping("Work".to_owned()));
    assert_eq!(daemon.asked.len(), 1, "asked once");
    let named = Named {
        on_drive: true,
        paths: Arc::new(vec![b"/Work".to_vec()]),
    };
    assert_eq!(daemon.last(), &Call::SetKept(id(1), named, false));
    daemon.answer(waiting(7));
    let view = daemon.view();
    assert_eq!(plain(&view.toast.text), "Work is no longer always kept");
    assert_eq!(view.toast.button.action, Some(Action::Undo));
    let kept: Vec<&str> = view.files.kept.iter().map(|row| row.key.as_str()).collect();
    assert_eq!(kept, ["Music"]);
    daemon.act(Action::Undo);
    assert!(
        asked(&mut daemon).iter().any(
            |call| matches!(call, Call::Change(change, ChangeStep::Cancel) if *change == id(7))
        )
    );
    finishes(&mut daemon, 7, ChangeResult::Cancelled);
    assert_eq!(daemon.view().files.kept.len(), 2);
}

// ---- Freeing space ---------------------------------------------------------------------------------

#[test]
fn space_is_freed_after_the_time_to_undo_and_its_end_is_asked_for() {
    let mut daemon = on_page();
    daemon.act(Action::FreeAll);
    let all = Named {
        on_drive: true,
        paths: Arc::default(),
    };
    assert_eq!(daemon.last(), &Call::FreeUp(id(1), all));
    daemon.act(Action::FreeAll);
    assert_eq!(daemon.asked.len(), 1);
    daemon.answer(waiting(7));
    let view = daemon.view();
    assert_eq!(view.toast.text, "Freeing up 3 GB");
    assert_eq!(view.toast.button.action, Some(Action::Undo));
    assert!(view.files.free_all.busy && !view.files.can_free);

    finishes(&mut daemon, 7, ChangeResult::Applied);
    assert_eq!(daemon.last(), &Call::FreedUp(id(1), id(7)));
    daemon.answer(freed(FreedUp::new(FreedUpResult::UnderWay)));
    assert!(daemon.view().files.free_all.busy, "it is not over");
    daemon.pass(Duration::from_secs(2));
    assert_eq!(daemon.last(), &Call::FreedUp(id(1), id(7)));
    daemon.answer(freed(FreedUp {
        freed_bytes: 2 * GIB,
        stayed: 600,
        files: vec![stayed_file()],
        ..FreedUp::new(FreedUpResult::Done)
    }));
    let view = daemon.view();
    assert!(!view.files.free_all.busy);
    assert_eq!(
        view.toast.text,
        "Freed up 2 GB. 600 files stayed on this computer."
    );
    assert_eq!(view.toast.button.action, Some(Action::WhyStayed));
    daemon.act(Action::WhyStayed);
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::Stayed);
    assert_eq!(dialog.body, "These are the first 1 of 600.");
    assert_eq!(dialog.stayed[0].why, "Open in a program");
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn freeing_that_was_taken_back_is_not_followed() {
    let mut daemon = on_page();
    daemon.act(Action::FreeAll);
    daemon.answer(waiting(7));
    daemon.act(Action::Undo);
    daemon.asked.clear();
    finishes(&mut daemon, 7, ChangeResult::Cancelled);
    assert_eq!(daemon.count(&Call::FreedUp(id(1), id(7))), 0);
    assert_eq!(toast(&daemon), "Nothing was changed.");
    assert!(daemon.view().files.can_free);
}

#[test]
fn with_nothing_to_free_nothing_is_asked() {
    let mut daemon = keeps(FilesHere {
        freeable_bytes: Some(0),
        ..opened()
    });
    daemon.act(Action::ManageFiles);
    daemon.act(Action::FreeAll);
    assert_eq!(daemon.asked, []);
    assert!(!daemon.view().files.can_free);
}

#[test]
fn a_service_that_goes_away_leaves_no_claim_about_freed_space() {
    let mut daemon = on_page();
    daemon.act(Action::FreeAll);
    daemon.answer(waiting(7));
    daemon.input(Input::Disconnected);
    daemon.asked.clear();
    assert_ne!(daemon.view().stopped_note, "");
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.stopped_note, "");
    assert_eq!(
        view.toast.text,
        "Asya Drive can't tell how much space was freed."
    );
}

// ---- Files that were opened -------------------------------------------------------------------------

#[test]
fn a_file_that_was_opened_comes_first_and_can_be_stopped() {
    let mut daemon = keeps(opened());
    daemon.accounts[0].state = AccountState::Paused;
    daemon.progress = SyncProgress {
        transfers: vec![Transfer {
            name: "Plan.odt".to_owned(),
            folder: String::new(),
            direction: Direction::Download,
            done: 1 << 20,
            size: Some(4 << 20),
            queued: false,
            fetch: Some(7),
            opened_by: Some("Writer".to_owned()),
        }],
        ..SyncProgress::default()
    };
    daemon.input(Input::AccountChanged(id(1)));
    let transfers = daemon.view().transfers;
    assert_eq!(transfers.rows.len(), 1, "also while syncing is paused");
    assert_eq!(plain(&transfers.rows[0].by), "Opened by Writer");
    assert!(plain(&transfers.rows[0].stop).contains("Plan.odt"));
    daemon.input(Input::StopFetch("not a number".to_owned()));
    assert_eq!(daemon.asked, []);
    daemon.input(Input::StopFetch(transfers.rows[0].fetch.clone()));
    assert_eq!(daemon.last(), &Call::StopFetch(id(1), 7));
    daemon.refuse(DaemonError::Failed(String::new()));
    assert!(toast(&daemon).contains("couldn't stop this download"));
}

#[test]
fn a_file_that_could_not_be_opened_has_a_banner_until_it_is_dismissed() {
    let mut daemon = keeps(opened());
    daemon.not_opened = FilesNotOpened {
        count: 1,
        name: Some("Plan.odt".to_owned()),
        reason: Some(NotOpenedReason::NoSpace),
        ..FilesNotOpened::default()
    };
    daemon.input(Input::FilesHereChanged(id(1)));
    let banner = daemon.view().banners.rows[0].clone();
    assert!(plain(&banner.text).starts_with("Not enough space to open Plan.odt."));
    assert_eq!(banner.first.action, Some(Action::ManageFiles));
    daemon.act(Action::DismissNotOpened);
    assert_eq!(daemon.last(), &Call::DismissNotOpened(id(1)));
    assert!(daemon.view().banners.rows[0].button.busy);
    daemon.not_opened = FilesNotOpened::default();
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.view().banners.rows, []);
}

// ---- Changing how files are kept ----------------------------------------------------------------------

/// Settings › Accounts, with the question before a change.
fn asks(here: FilesHere) -> Daemon {
    let mut daemon = keeps(here);
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::ActOnAccount(id(1), Action::ChangeFiles));
    assert_eq!(daemon.dialog().kind, DialogKind::ChangeFiles);
    daemon
}

#[test]
fn the_page_leads_to_the_row_in_settings() {
    let mut daemon = on_page();
    daemon.act(Action::ChangeHow);
    let view = daemon.view();
    assert_eq!((view.screen, view.tab), (Screen::Settings, tabs::ACCOUNTS));
    assert_eq!((view.focus_files.serial, view.focus_files.value), (1, 0));
    assert_eq!(view.rows[0].files, "Download when you open them");
}

#[test]
fn changing_to_download_when_opened_frees_nothing_unless_it_is_ticked() {
    let mut daemon = asks(everything());
    let dialog = daemon.dialog();
    assert_eq!(dialog.tick, "Free up 3 GB now");
    assert!(!dialog.ticked && !dialog.blocked);
    daemon.act(Action::ConfirmChangeFiles);
    assert_eq!(
        daemon.last(),
        &Call::ChangeFiles(id(1), FilesMode::WhenOpened, false)
    );
    let dialog = daemon.dialog();
    assert_eq!(dialog.primary.text, "Changing…");
    assert_eq!(dialog.cancel.text, "Close");
    daemon.input(Input::FreeUpNow(true));
    assert!(!daemon.dialog().ticked, "it was asked without");
    daemon.here = Some(FilesHere {
        changing_to: Some(FilesMode::WhenOpened),
        ..everything()
    });
    daemon.answer(changed(ChangeFilesAnswer::new(ChangeFilesResult::Ok)));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert_eq!(daemon.view().toast.serial, 0, "not before it holds");
    daemon.here = Some(opened());
    daemon.input(Input::FilesHereChanged(id(1)));
    assert_eq!(
        toast(&daemon),
        "Files of Account 1 now download when you open them"
    );

    let mut daemon = asks(everything());
    daemon.input(Input::FreeUpNow(true));
    assert!(daemon.dialog().ticked);
    daemon.act(Action::ConfirmChangeFiles);
    assert_eq!(
        daemon.last(),
        &Call::ChangeFiles(id(1), FilesMode::WhenOpened, true)
    );
}

#[test]
fn open_files_keep_the_question_with_what_helps() {
    let mut daemon = asks(everything());
    daemon.act(Action::ConfirmChangeFiles);
    daemon.answer(changed(ChangeFilesAnswer {
        programs: Some(vec!["Writer".to_owned()]),
        ..ChangeFilesAnswer::new(ChangeFilesResult::InUse)
    }));
    let dialog = daemon.dialog();
    assert!(plain(&dialog.trouble).contains("Writer"));
    assert_eq!(dialog.primary.text, "Try again");
    assert!(!dialog.blocked && !dialog.primary.busy);
    daemon.act(Action::ConfirmChangeFiles);
    assert_eq!(daemon.asked.len(), 1);
    assert_eq!(daemon.dialog().trouble, "");
    // Closing it doesn't stop it; how it ends is said then.
    daemon.act(Action::CloseDialog);
    daemon.answer(changed(ChangeFilesAnswer::new(ChangeFilesResult::Failed)));
    assert!(toast(&daemon).contains("Your files are as they were"));
}

/// As on a Mac, where the folder with the files is the system's and goes with it.
fn by_system(here: FilesHere) -> FilesHere {
    FilesHere {
        when_opened: WhenOpened {
            folder_by_system: Some(true),
            ..here.when_opened
        },
        ..here
    }
}

fn place(path: &str) -> FolderCheck {
    FolderCheck {
        path: Some(path.to_owned()),
        ..FolderCheck::new(FolderCheckResult::New)
    }
}

#[test]
fn where_the_files_go_is_shown_before_everything_is_kept_on_a_mac() {
    let mut daemon = asks(by_system(opened()));
    assert_eq!(daemon.last(), &Call::PlaceForFiles(id(1), None));
    let dialog = daemon.dialog();
    assert!(dialog.blocked && dialog.place.is_empty() && dialog.trouble.is_empty());
    daemon.answer(Ok(Reply::Check(Box::new(place("/home/alex/OneDrive (2)")))));
    let dialog = daemon.dialog();
    assert_eq!(plain(&dialog.place), "The files go to ~/OneDrive (2).");
    assert!(!dialog.blocked);
    assert_eq!(dialog.link.action, Some(Action::ChoosePlace));

    // Another folder, which can't be used, and then one that can.
    let choose = |daemon: &mut Daemon, path: &str| {
        daemon.act(Action::ChoosePlace);
        daemon.input(Input::FolderChosen(Choice::Folder(path.to_owned())));
        assert_eq!(
            daemon.last(),
            &Call::PlaceForFiles(id(1), Some(path.to_owned()))
        );
        assert!(daemon.dialog().blocked);
    };
    choose(&mut daemon, "/Volumes/Stick");
    let refused = FolderCheck::refused(FolderRefusal::AnotherDisk);
    daemon.answer(Ok(Reply::Check(Box::new(refused))));
    let dialog = daemon.dialog();
    assert!(dialog.blocked && dialog.trouble.contains("another disk"));
    daemon.act(Action::ConfirmChangeFiles);
    assert_eq!(daemon.asked, []);
    choose(&mut daemon, "/home/alex/Documents");
    let there = "/home/alex/Documents/OneDrive";
    daemon.answer(Ok(Reply::Check(Box::new(place(there)))));

    // By the time it is confirmed something else has the name.
    daemon.act(Action::ConfirmChangeFiles);
    assert_eq!(
        daemon.last(),
        &Call::KeepEverythingIn(id(1), there.to_owned())
    );
    assert_eq!(daemon.dialog().link, Button::default());
    let next = "/home/alex/Documents/OneDrive (2)";
    daemon.answer(changed(ChangeFilesAnswer {
        place: Some(place(next)),
        ..ChangeFilesAnswer::new(ChangeFilesResult::PlaceRefused)
    }));
    let dialog = daemon.dialog();
    assert!(plain(&dialog.place).ends_with("OneDrive (2)."));
    assert!(!dialog.trouble.is_empty() && !dialog.blocked);
    daemon.act(Action::ConfirmChangeFiles);
    assert_eq!(
        daemon.last(),
        &Call::KeepEverythingIn(id(1), next.to_owned())
    );
    daemon.answer(changed(ChangeFilesAnswer::new(ChangeFilesResult::Ok)));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn a_place_that_comes_too_late_is_not_taken_for_the_one_that_was_chosen() {
    let mut daemon = asks(by_system(opened()));
    daemon.act(Action::ChoosePlace);
    let chosen = "/home/alex/Documents".to_owned();
    daemon.input(Input::FolderChosen(Choice::Folder(chosen)));
    daemon.answer_first(Ok(Reply::Check(Box::new(place("/home/alex/OneDrive")))));
    let dialog = daemon.dialog();
    assert!(dialog.blocked && dialog.place.is_empty());
    // Nothing is changed on a word nobody could read.
    daemon.answer(Err(CallError::Lost));
    let dialog = daemon.dialog();
    assert!(dialog.blocked && !dialog.trouble.is_empty());
    assert_eq!(dialog.link.action, Some(Action::ChoosePlace));
}

#[test]
fn everything_that_does_not_fit_can_not_be_asked_for() {
    let mut daemon = asks(FilesHere {
        free_bytes: Some(GIB),
        ..opened()
    });
    let dialog = daemon.dialog();
    assert!(dialog.blocked && dialog.trouble.contains("Not enough space"));
    daemon.act(Action::ConfirmChangeFiles);
    assert_eq!(daemon.asked, []);
    assert_eq!(dialog.link.action, Some(Action::ChooseInstead));
    daemon.act(Action::ChooseInstead);
    assert_eq!(daemon.screen(), Screen::Choose);
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn downloading_everything_can_be_stopped_and_keeps_what_has_come() {
    let mut daemon = keeps(FilesHere {
        changing_to: Some(FilesMode::Everything),
        left_bytes: Some(GIB),
        ..opened()
    });
    daemon.settings(tabs::ACCOUNTS);
    assert_eq!(
        daemon.view().rows[0].files_button.action,
        Some(Action::StopEverything)
    );
    // What the row doesn't offer does nothing.
    daemon.input(Input::ActOnAccount(id(1), Action::ChangeFiles));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    daemon.input(Input::ActOnAccount(id(1), Action::StopEverything));
    assert_eq!(
        daemon.last(),
        &Call::ChangeFiles(id(1), FilesMode::WhenOpened, false)
    );
    daemon.answer(changed(ChangeFilesAnswer::new(ChangeFilesResult::Ok)));
    assert_eq!(
        toast(&daemon),
        "Stopped. Files that were downloaded stay here."
    );
}

#[test]
fn files_that_did_not_come_are_shown() {
    let mut daemon = keeps(FilesHere {
        changing_to: Some(FilesMode::Everything),
        remaining_files: Some(3),
        waits_for: Some(FilesWait::Space),
        ..opened()
    });
    daemon.settings(tabs::ACCOUNTS);
    let row = daemon.view().rows[0].clone();
    assert!(
        row.files_line
            .starts_with("3 files are still online only. ")
    );
    assert_eq!(row.files_stop.action, Some(Action::StopEverything));
    daemon.input(Input::ActOnAccount(id(1), Action::ShowStillOnline));
    assert_eq!(daemon.screen(), Screen::Files);
}

#[test]
fn signing_out_says_what_leaves_and_offers_to_download_it_first() {
    let mut daemon = keeps(opened());
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::AskSignOut(id(1)));
    let dialog = daemon.dialog();
    assert!(dialog.body.contains("1,200 files (36 GB) are online only."));
    assert_eq!(dialog.other.action, Some(Action::DownloadFirst));
    daemon.act(Action::DownloadFirst);
    let dialog = daemon.dialog();
    assert_eq!(dialog.kind, DialogKind::ChangeFiles);
    assert_eq!(dialog.primary.text, "Download everything");

    let mut daemon = keeps(everything());
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::AskSignOut(id(1)));
    let dialog = daemon.dialog();
    assert!(!dialog.body.contains("online only"));
    assert_eq!(dialog.other, Button::default());
}

#[test]
fn quitting_and_a_start_that_is_off_say_what_they_mean_for_the_files() {
    let mut daemon = keeps(opened());
    daemon.preferences.start_at_login.on = Some(false);
    daemon.input(Input::SettingsChanged);
    daemon.settings(tabs::GENERAL);
    let settings = daemon.view().settings;
    assert!(!settings.login_files.is_empty() && !settings.quit_files.is_empty());
    daemon.preferences.start_at_login.on = Some(true);
    daemon.input(Input::SettingsChanged);
    assert_eq!(daemon.view().settings.login_files, "");
}

#[test]
fn a_folder_that_can_not_be_shown_says_what_to_install() {
    let mut daemon = keeps(opened());
    daemon.facts.files_unavailable = Some(FilesUnavailable::NoFuse);
    daemon.facts.files_command = Some("sudo dnf install fuse3".to_owned());
    daemon.becomes(AccountState::FilesUnavailable);
    let account = daemon.view().account;
    assert_eq!(account.title, "Your files can't be shown");
    assert!(account.detail.contains("Nothing was deleted"));
    assert_eq!(account.command, "sudo dnf install fuse3");
    daemon.act(Action::CopyFilesCommand);
    assert_eq!(
        daemon.effects.last(),
        Some(&Effect::Copy("sudo dnf install fuse3".to_owned()))
    );
}

// ---- Which folders are shown ----------------------------------------------------------------------------

#[test]
fn folders_that_are_always_kept_say_so_and_what_ends_is_told() {
    let mut daemon = keeps(opened());
    daemon.kept = vec![kept("top0"), kept("top1/sub1")];
    daemon.folders = Some(tree_of(3));
    daemon.preview = Some(SelectionPreview {
        remove_folders: 2,
        ..SelectionPreview::default()
    });
    daemon.act(Action::ChooseFolders);
    let view = daemon.view();
    assert!(view.choose.body.contains("download when you open them"));
    let text = |view: &View, key: &str| {
        view.list_rows
            .iter()
            .find(|row| row.key == key)
            .map(|row| row.text.clone())
            .unwrap_or_default()
    };
    assert_eq!(text(&view, "folder top0"), "Always kept on this computer");
    assert_eq!(text(&view, "folder top1"), "Some of it always kept");
    assert_eq!(text(&view, "folder top2"), "");

    daemon.input(Input::TurnRow("folder top0".to_owned()));
    daemon.pass(PATIENCE);
    let view = daemon.view();
    assert_eq!(text(&view, "folder top0"), "", "it is to go");
    assert_eq!(
        view.choose.summary.text,
        "Removes 2 folders from this computer"
    );
    let more: Vec<String> = view
        .choose
        .more
        .iter()
        .map(|line| plain(&line.text))
        .collect();
    assert!(
        more.contains(&"top0 is no longer always kept.".to_owned()),
        "{more:?}"
    );
    assert!(
        more.iter()
            .any(|line| line.ends_with("Nothing in them is on this computer.")),
        "{more:?}"
    );
}

// ---- What is not known ----------------------------------------------------------------------------------

/// Settings, with the question before signing out.
fn signs_out(daemon: &mut Daemon) -> DialogView {
    daemon.settings(tabs::ACCOUNTS);
    daemon.input(Input::AskSignOut(id(1)));
    daemon.dialog()
}

const LEAVES: &str = "Files that are online only leave this computer and stay on OneDrive.";

#[test]
fn signing_out_never_says_that_nothing_leaves_while_nobody_knows() {
    let unread = || {
        let mut daemon = Daemon::new(vec![AccountSummary {
            setup_finished: true,
            ..summary(1, AccountState::UpToDate)
        }]);
        daemon.path = Some(FOLDER.to_owned());
        daemon.here = Some(opened());
        daemon
    };
    // It could not be read, or its answer.
    for answer in [
        Err(CallError::Refused(DaemonError::Failed(String::new()))),
        Ok(Reply::Unreadable),
    ] {
        let mut daemon = unread();
        daemon.here_answer = Some(answer);
        daemon.connect();
        let dialog = signs_out(&mut daemon);
        assert!(dialog.body.contains(LEAVES), "{}", dialog.body);
        assert!(!dialog.body.contains("nothing is deleted"));
        assert_eq!(dialog.other, Button::default());
    }
    // It was not read yet, and is while the dialog is open.
    let mut daemon = unread();
    daemon.here_waits = true;
    daemon.connect();
    assert!(signs_out(&mut daemon).body.contains(LEAVES));
    daemon.answer(Ok(Reply::FilesHere(Box::new(opened()))));
    let dialog = daemon.dialog();
    assert!(dialog.body.contains("1,200 files (36 GB) are online only."));
    assert_eq!(dialog.other.action, Some(Action::DownloadFirst));
    // A background service of before has none: that is certain.
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    assert!(signs_out(&mut daemon).body.contains("nothing is deleted"));
}

#[test]
fn a_look_that_fails_keeps_the_figures_of_before() {
    let mut daemon = on_page();
    daemon.here_answer = Some(Err(CallError::Refused(DaemonError::Failed(String::new()))));
    daemon.input(Input::FilesHereChanged(id(1)));
    let files = daemon.view().files;
    assert!(files.known && !files.trouble.is_empty());
    assert_eq!(files.retry.action, Some(Action::ReadFiles));
    assert_eq!(files.here, "12 GB on this computer");
    let dialog = signs_out(&mut daemon);
    assert!(dialog.body.contains("1,200 files (36 GB) are online only."));
    daemon.act(Action::CloseDialog);
    daemon.act(Action::Back);
    daemon.act(Action::ManageFiles);
    daemon.here_answer = None;
    daemon.act(Action::ReadFiles);
    assert_eq!(daemon.view().files.trouble, "");
}

#[test]
fn an_answer_that_can_not_be_read_is_never_called_nothing() {
    let told = "Asya Drive can't tell whether that worked.";
    let chosen = || {
        Input::FilesChosen(Chosen::Files {
            paths: vec![b"/home/alex/OneDrive/Plans".to_vec()],
            elsewhere: false,
        })
    };
    let mut daemon = on_page();
    daemon.act(Action::KeepFolder);
    daemon.input(chosen());
    daemon.answer(Ok(Reply::Unreadable));
    assert_eq!(toast(&daemon), told);

    let mut daemon = on_page();
    daemon.act(Action::FreeAll);
    daemon.answer(Ok(Reply::Unreadable));
    assert_eq!(
        toast(&daemon),
        "Asya Drive can't tell how much space was freed."
    );

    for answer in [
        Ok(Reply::Unreadable),
        changed(ChangeFilesAnswer::new(ChangeFilesResult::Unknown)),
    ] {
        let mut daemon = asks(everything());
        daemon.act(Action::ConfirmChangeFiles);
        daemon.answer(answer.clone());
        assert_eq!(daemon.dialog().trouble, told);
        // With the dialog closed it is a toast.
        daemon.act(Action::ConfirmChangeFiles);
        daemon.act(Action::CloseDialog);
        daemon.answer(answer);
        assert_eq!(toast(&daemon), told);
    }
    // One that doesn't know the call did nothing.
    let mut daemon = on_page();
    daemon.act(Action::KeepFolder);
    daemon.input(chosen());
    daemon.answer(Err(CallError::Unsupported));
    assert_eq!(toast(&daemon), "Nothing was changed. Try again.");
}

/// Also when the time for the answer was over before the connection ended.
#[test]
fn what_was_on_its_way_when_the_service_left_is_told() {
    type Way<'a> = (&'a dyn Fn(&mut Daemon), &'a str);

    let keeps = |daemon: &mut Daemon| {
        daemon.act(Action::KeepFolder);
        daemon.input(Input::FilesChosen(Chosen::Files {
            paths: vec![b"/home/alex/OneDrive/Plans".to_vec()],
            elsewhere: false,
        }));
    };
    let stops = |daemon: &mut Daemon| daemon.input(Input::StopKeeping("Work".to_owned()));
    let frees = |daemon: &mut Daemon| daemon.act(Action::FreeAll);
    let changes = |daemon: &mut Daemon| {
        daemon.settings(tabs::ACCOUNTS);
        daemon.input(Input::ActOnAccount(id(1), Action::ChangeFiles));
        daemon.act(Action::ConfirmChangeFiles);
    };
    let ways: [Way<'_>; 4] = [
        (
            &keeps,
            "Asya Drive can't tell whether Plans is always kept now.",
        ),
        (
            &stops,
            "Asya Drive can't tell whether Work is still always kept.",
        ),
        (&frees, "Asya Drive can't tell how much space was freed."),
        (
            &changes,
            "Asya Drive can't tell whether how files of Account 1 are kept was changed. Settings shows it.",
        ),
    ];
    for (asks, says) in ways {
        for silent in [false, true] {
            let mut daemon = on_page();
            asks(&mut daemon);
            assert_eq!(daemon.asked.len(), 1, "{says}");
            if silent {
                daemon.answer(Err(CallError::Lost));
            }
            daemon.input(Input::Disconnected);
            daemon.asked.clear();
            daemon.connect();
            assert_eq!(toast(&daemon), says);
            // Once.
            let shown = daemon.view().toast.serial;
            daemon.input(Input::ToastShown(shown));
            assert_eq!(toast(&daemon), "");
        }
    }
}

#[test]
fn a_change_that_was_taken_and_does_not_hold_is_told() {
    let mut daemon = asks(everything());
    daemon.act(Action::ConfirmChangeFiles);
    daemon.here = Some(FilesHere {
        changing_to: Some(FilesMode::WhenOpened),
        ..everything()
    });
    daemon.answer(changed(ChangeFilesAnswer::new(ChangeFilesResult::Ok)));
    daemon.here = Some(everything());
    daemon.input(Input::FilesHereChanged(id(1)));
    assert_eq!(
        toast(&daemon),
        "Asya Drive couldn't change how files of Account 1 are kept. They are as they were."
    );

    // A look that began before the change was taken is of before.
    let mut daemon = asks(everything());
    daemon.act(Action::ConfirmChangeFiles);
    daemon.here_waits = true;
    daemon.input(Input::FilesHereChanged(id(1)));
    daemon.answer_first(changed(ChangeFilesAnswer::new(ChangeFilesResult::Ok)));
    daemon.answer(Ok(Reply::FilesHere(Box::new(everything()))));
    assert_eq!(daemon.view().toast.serial, 0);
    daemon.answer(Ok(Reply::FilesHere(Box::new(opened()))));
    assert!(toast(&daemon).ends_with("now download when you open them"));

    // The other way: a few files, and then it ends.
    let mut daemon = asks(opened());
    daemon.act(Action::ConfirmChangeFiles);
    daemon.here = Some(FilesHere {
        changing_to: Some(FilesMode::Everything),
        ..opened()
    });
    daemon.answer(changed(ChangeFilesAnswer::new(ChangeFilesResult::Ok)));
    daemon.here = Some(opened());
    daemon.input(Input::FilesHereChanged(id(1)));
    assert!(toast(&daemon).starts_with("Downloading everything ended early."));
}

#[test]
fn changes_that_have_to_go_up_first_can_be_waited_for() {
    let mut daemon = asks(everything());
    daemon.act(Action::ConfirmChangeFiles);
    daemon.answer(changed(ChangeFilesAnswer {
        uploads_waiting: Some(2),
        ..ChangeFilesAnswer::new(ChangeFilesResult::UploadsWaiting)
    }));
    let dialog = daemon.dialog();
    assert!(dialog.trouble.ends_with("Try again once they are.") && !dialog.blocked);
    daemon.act(Action::ConfirmChangeFiles);
    assert!(matches!(daemon.last(), Call::ChangeFiles(..)));
    assert_eq!(daemon.dialog().trouble, "");
}

/// The chooser was open while space began to be freed: what was chosen in it is not dropped without a word.
#[test]
fn what_is_chosen_while_space_is_freed_is_answered() {
    let mut daemon = on_page();
    daemon.act(Action::FreeFiles);
    daemon.act(Action::FreeAll);
    daemon.input(Input::FilesChosen(Chosen::Files {
        paths: vec![b"/home/alex/OneDrive/a.txt".to_vec()],
        elsewhere: false,
    }));
    assert_eq!(daemon.asked.len(), 1);
    assert_eq!(
        toast(&daemon),
        "Asya Drive is still freeing up space. Try again when it's done."
    );
}

#[test]
fn a_command_is_copied_as_it_is_shown() {
    let mut daemon = keeps(opened());
    daemon.facts.files_unavailable = Some(FilesUnavailable::NoFuse);
    daemon.facts.files_command = Some("sudo dnf\u{202E} install fuse3".to_owned());
    daemon.becomes(AccountState::FilesUnavailable);
    let shown = daemon.view().account.command;
    assert!(!shown.contains('\u{202E}'));
    daemon.act(Action::CopyFilesCommand);
    assert_eq!(daemon.effects.last(), Some(&Effect::Copy(shown)));

    let mut daemon = choosing_with(WhenOpened {
        command: Some("sudo dnf\u{202E} install fuse3".to_owned()),
        ..WhenOpened::new(WhenOpenedResult::NoFuse)
    });
    let shown = daemon.view().setup.files.command;
    daemon.act(Action::CopyFilesCommand);
    assert_eq!(daemon.effects.last(), Some(&Effect::Copy(shown)));
}

/// Files would be kept in another way than the folders' page says: the page before it shows, with the reason.
#[test]
fn the_folders_are_left_when_files_can_no_longer_download_when_opened() {
    let possible = || WhenOpened::new(WhenOpenedResult::Possible);
    let on_folders = || {
        let mut daemon = choosing_with(possible());
        daemon.act(Action::ToFolders);
        assert_eq!(daemon.screen(), Screen::Choose);
        daemon
    };
    let forgets = |daemon: &mut Daemon| {
        daemon.act(Action::StartSyncing);
        daemon.refuse(DaemonError::UnknownCheck(String::new()));
    };
    let restarts = |daemon: &mut Daemon| {
        daemon.input(Input::Disconnected);
        daemon.connect();
    };
    let ways: [&dyn Fn(&mut Daemon); 2] = [&forgets, &restarts];
    for happens in ways {
        let mut daemon = on_folders();
        happens(&mut daemon);
        assert_eq!(daemon.screen(), Screen::Choose, "nothing is different");
        assert_eq!(daemon.view().choose.title, "Choose which folders to show");

        let mut daemon = on_folders();
        daemon.check = Some(FolderCheck {
            when_opened: Some(WhenOpened::new(WhenOpenedResult::NoFuse)),
            ..usable(FolderCheckResult::New)
        });
        happens(&mut daemon);
        let view = daemon.view();
        assert_ne!(view.screen, Screen::Choose);
        assert!(view.setup.files.everything.selected);
        assert!(view.setup.files.when_opened.text.contains("fuse3"));
        // The user goes on, knowing it.
        daemon.act(Action::ToFolders);
        assert_eq!(daemon.screen(), Screen::Choose);
        assert_eq!(daemon.view().choose.title, "Choose what to download");
    }
}
