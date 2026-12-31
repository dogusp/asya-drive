//! Settings › About › "A new version" (DESIGN §21.2).

use asya_drive_ipc::types::RELEASES_PAGE;

use super::*;
use crate::accounts::{format::tests::FixedClock, view::NewVersionView};

const DAY: i64 = 86_400;

/// On the tab, with an account.
fn on_about() -> Daemon {
    let mut daemon = Daemon::with(1);
    daemon.settings(tabs::ABOUT);
    daemon
}

#[expect(clippy::unnecessary_wraps, reason = "an answer as a call gives it")]
fn told(result: NewVersionResult, version: Option<&str>) -> Result<Reply, CallError> {
    let answer = NewVersion {
        version: version.map(ToOwned::to_owned),
        ..NewVersion::new(result)
    };
    Ok(Reply::NewVersion(Box::new(answer), NOW))
}

fn newer() -> Result<Reply, CallError> {
    told(NewVersionResult::Newer, Some("1.2.0"))
}

/// The two calls that have to do with GitHub, in order.
fn asked(daemon: &Daemon) -> Vec<&Call> {
    daemon
        .calls
        .iter()
        .filter(|call| matches!(call, Call::CheckNewVersion | Call::CancelNewVersion))
        .collect()
}

/// The numbers of the checks that wait for an answer, the oldest first.
fn checks(daemon: &Daemon) -> Vec<u64> {
    daemon
        .asked
        .iter()
        .filter(|(_, call)| *call == Call::CheckNewVersion)
        .map(|(request, _)| *request)
        .collect()
}

/// Answers the call with this number.
fn answer_to(daemon: &mut Daemon, request: u64, result: Result<Reply, CallError>) {
    daemon.asked.retain(|(asked, _)| *asked != request);
    daemon.input(Input::Answered(request, result));
}

/// Answers the cancel that waits.
fn cancelled(daemon: &mut Daemon) {
    let request = daemon
        .asked
        .iter()
        .find(|(_, call)| *call == Call::CancelNewVersion)
        .expect("a cancel was sent")
        .0;
    answer_to(daemon, request, Ok(Reply::Done));
}

impl Daemon {
    fn card(&self) -> NewVersionView {
        self.view().new_version
    }

    fn is_looking(&self) -> bool {
        self.card().title == "Asking GitHub…"
    }

    fn is_at_rest(&self) -> bool {
        self.card().title == "Released on 3 December 2026"
    }

    /// The page a browser was asked for last.
    fn page_opened(&self) -> Option<&str> {
        self.effects.iter().rev().find_map(|effect| match effect {
            Effect::OpenPage(page) => Some(page.address()),
            _ => None,
        })
    }
}

#[test]
fn github_is_asked_only_by_the_button() {
    let mut daemon = on_about();
    assert!(daemon.is_at_rest());
    assert_eq!(daemon.view().installed, "Installed as a Flatpak");
    // Every way to the tab, a notification, time, a new connection and another account.
    daemon.input(Input::Tab(tabs::GENERAL));
    daemon.input(Input::Tab(tabs::ABOUT));
    daemon.act(Action::Back);
    daemon.act(Action::OpenAbout);
    daemon.pass(Duration::from_secs(100_000));
    daemon.input(Input::SettingsChanged);
    daemon.input(Input::AccountsChanged);
    daemon.input(Input::Focused(true));
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(asked(&daemon), [] as [&Call; 0]);
    assert_eq!(daemon.card().serial, 0, "nothing to read out");
    daemon.act(Action::CheckVersion);
    assert_eq!(asked(&daemon), [&Call::CheckNewVersion]);
}

#[test]
fn it_is_asked_from_its_tab_alone_and_once_at_a_time() {
    let mut daemon = Daemon::with(1);
    daemon.act(Action::CheckVersion);
    daemon.settings(tabs::GENERAL);
    daemon.act(Action::CheckVersion);
    daemon.act(Action::OpenVersion);
    daemon.act(Action::CancelVersion);
    daemon.input(Input::Tab(tabs::ABOUT));
    daemon.act(Action::Shortcuts);
    daemon.act(Action::CheckVersion);
    assert_eq!(asked(&daemon), [] as [&Call; 0]);
    assert_eq!(daemon.page_opened(), None);
    daemon.act(Action::CloseDialog);
    daemon.act(Action::CheckVersion);
    daemon.act(Action::CheckVersion);
    assert_eq!(asked(&daemon), [&Call::CheckNewVersion]);
}

#[test]
fn a_check_says_what_it_does_and_what_it_found() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    let card = daemon.card();
    assert!(daemon.is_looking());
    assert_eq!((card.serial, card.answers), (1, 0));
    assert_eq!(card.check.action, Some(Action::CancelVersion));
    daemon.answer(told(NewVersionResult::Newest, Some("1.0.0")));
    let card = daemon.card();
    assert_eq!(card.title, "1.0.0 is the newest version");
    assert_eq!(
        card.spoken,
        "1.0.0 is the newest version. Checked just now."
    );
    assert_eq!((card.serial, card.answers), (2, 1));
    // The same again is news again.
    daemon.act(Action::CheckVersion);
    daemon.answer(told(NewVersionResult::Newest, Some("1.0.0")));
    assert_eq!((daemon.card().serial, daemon.card().answers), (4, 2));
}

#[test]
fn cancel_ends_a_check_at_once_and_its_answer_is_dropped() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.act(Action::CancelVersion);
    // Neither call was answered.
    assert!(daemon.is_at_rest());
    assert_eq!(
        asked(&daemon),
        [&Call::CheckNewVersion, &Call::CancelNewVersion]
    );
    let card = daemon.card();
    assert_eq!((card.serial, card.answers), (2, 0));
    // The cancel overtook the check, which goes on in the background service.
    cancelled(&mut daemon);
    daemon.answer(newer());
    assert_eq!(daemon.card(), card);
    // Nothing is left to cancel.
    daemon.act(Action::CancelVersion);
    assert_eq!(asked(&daemon).len(), 2);
}

#[test]
fn escape_ends_a_check_first_and_leaves_second() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Settings);
    assert_eq!(daemon.view().tab, tabs::ABOUT);
    assert!(daemon.is_at_rest());
    assert_eq!(asked(&daemon).last(), Some(&&Call::CancelNewVersion));
    let card = daemon.card();
    daemon.answer_first(newer());
    assert_eq!(daemon.card(), card, "a late answer");
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Account);
}

#[test]
fn leaving_the_tab_ends_a_check_without_a_word() {
    for leave in [
        Input::Tab(tabs::ACCOUNTS),
        Input::Show(id(2)),
        Input::Act(Action::AddAccount),
    ] {
        let mut daemon = Daemon::with(2);
        daemon.settings(tabs::ABOUT);
        daemon.act(Action::CheckVersion);
        let said = daemon.card().serial;
        daemon.input(leave.clone());
        assert!(daemon.is_at_rest(), "{leave:?}");
        assert_eq!(asked(&daemon).last(), Some(&&Call::CancelNewVersion));
        let check = checks(&daemon)[0];
        answer_to(&mut daemon, check, newer());
        cancelled(&mut daemon);
        assert!(daemon.is_at_rest(), "a late answer after {leave:?}");
        assert_eq!(daemon.card().serial, said);
        assert_eq!(asked(&daemon).len(), 2);
    }
}

#[test]
fn an_answer_to_an_ended_check_is_never_one_to_the_next() {
    let ends = [
        vec![Input::Act(Action::CancelVersion)],
        vec![Input::Act(Action::Back)],
        vec![Input::Tab(tabs::GENERAL), Input::Tab(tabs::ABOUT)],
    ];
    for end in ends {
        // The answer to the old one comes before the cancel is answered, or after it.
        for late in [false, true] {
            let mut daemon = on_about();
            daemon.act(Action::CheckVersion);
            let old = checks(&daemon)[0];
            for input in end.clone() {
                daemon.input(input);
            }
            daemon.act(Action::CheckVersion);
            assert!(daemon.is_looking());
            assert_eq!(
                asked(&daemon).len(),
                2,
                "the next one waits for the cancel, which could end it"
            );
            if !late {
                answer_to(&mut daemon, old, newer());
                assert!(daemon.is_looking(), "{end:?}");
            }
            cancelled(&mut daemon);
            assert_eq!(asked(&daemon).last(), Some(&&Call::CheckNewVersion));
            assert!(daemon.is_looking());
            let new = *checks(&daemon).last().expect("the next one");
            assert_ne!(old, new);
            if late {
                answer_to(&mut daemon, old, newer());
                assert!(daemon.is_looking(), "{end:?}");
            }
            answer_to(&mut daemon, new, told(NewVersionResult::Offline, None));
            assert_eq!(daemon.card().title, "You're offline");
            assert_eq!(daemon.card().answers, 1);
        }
    }
}

#[test]
fn a_check_that_still_waits_can_be_ended_too() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.act(Action::CancelVersion);
    daemon.act(Action::CheckVersion);
    daemon.act(Action::CancelVersion);
    assert!(daemon.is_at_rest());
    cancelled(&mut daemon);
    assert!(daemon.is_at_rest());
    assert_eq!(asked(&daemon).len(), 2, "it was never sent");
}

#[test]
fn a_newer_version_stays_until_a_check_says_otherwise() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.answer(newer());
    let card = daemon.card();
    assert!(card.newer);
    assert_eq!(card.title, "Asya Drive 1.2.0 is out");
    assert_eq!(
        card.command,
        "flatpak install --user ./io.github.dogusp.AsyaDrive-*.flatpak"
    );
    // Another tab, another page, another connection, a check that was ended or did not work.
    daemon.input(Input::Tab(tabs::SYNC));
    daemon.act(Action::Back);
    daemon.settings(tabs::ABOUT);
    assert_eq!(daemon.card(), card);
    daemon.input(Input::Disconnected);
    daemon.asked.clear();
    daemon.connect();
    assert_eq!(daemon.card(), card);
    daemon.act(Action::CheckVersion);
    daemon.act(Action::CancelVersion);
    cancelled(&mut daemon);
    assert_eq!(daemon.card().title, card.title);
    daemon.act(Action::CheckVersion);
    daemon.answer(told(NewVersionResult::Failed, None));
    assert_eq!(daemon.card().title, "GitHub didn't answer");
    daemon.input(Input::Tab(tabs::GENERAL));
    daemon.input(Input::Tab(tabs::ABOUT));
    assert_eq!(daemon.card().title, card.title);
    daemon.act(Action::CheckVersion);
    daemon.answer(told(NewVersionResult::Newest, Some("1.0.0")));
    daemon.input(Input::Tab(tabs::GENERAL));
    assert!(daemon.is_at_rest());
}

#[test]
fn what_was_said_of_a_moment_is_over_when_the_tab_opens_again() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.answer(told(NewVersionResult::Newest, Some("1.0.0")));
    let said = daemon.card().serial;
    daemon.input(Input::Tab(tabs::GENERAL));
    daemon.input(Input::Tab(tabs::ABOUT));
    assert!(daemon.is_at_rest(), "it was not checked just now");
    assert_eq!(daemon.card().serial, said);
}

#[test]
fn only_pages_of_the_project_are_opened() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.answer(newer());
    daemon.act(Action::OpenVersion);
    let page = "https://github.com/dogusp/asya-drive/releases/tag/v1.2.0";
    assert_eq!(daemon.page_opened(), Some(page));
    // Without a version it is the list of all.
    daemon.act(Action::CheckVersion);
    daemon.answer(told(NewVersionResult::Newer, Some("../../../evil")));
    assert_eq!(daemon.card().title, "GitHub didn't answer");
    daemon.act(Action::OpenVersion);
    assert_eq!(daemon.page_opened(), Some(RELEASES_PAGE));
    // No browser: the address can be read.
    let Some(Effect::OpenPage(page)) = daemon.effects.pop() else {
        panic!("{:?}", daemon.effects)
    };
    daemon.input(Input::PageNotOpened(page));
    assert_eq!(
        daemon.view().toast.text,
        format!("Asya Drive couldn't open a browser. The address is {RELEASES_PAGE}")
    );
}

#[test]
fn the_command_is_copied() {
    let mut daemon = on_about();
    daemon.act(Action::CopyUpdateCommand);
    assert!(
        !daemon
            .effects
            .iter()
            .any(|effect| matches!(effect, Effect::Copy(_)))
    );
    daemon.act(Action::CheckVersion);
    daemon.answer(newer());
    daemon.act(Action::CopyUpdateCommand);
    let command = daemon.card().command.to_owned();
    assert!(daemon.effects.contains(&Effect::Copy(command)));
    assert_eq!(daemon.view().toast.text, "Command copied");
}

#[test]
fn a_service_of_another_version_says_so() {
    let mut daemon = Daemon::new(vec![summary(1, AccountState::SetupNotFinished)]);
    daemon.build = Err(CallError::Unsupported);
    daemon.connect();
    daemon.settings(tabs::ABOUT);
    let view = daemon.view();
    assert_eq!(view.installed, "", "nothing is guessed");
    assert_eq!(view.new_version.title, "The background service can't check");
    assert_eq!(view.new_version.check, Button::default());
    daemon.act(Action::CheckVersion);
    assert_eq!(asked(&daemon), [] as [&Call; 0]);
    daemon.act(Action::OpenVersion);
    assert_eq!(daemon.page_opened(), Some(RELEASES_PAGE));
    // One that says what it is and still can't.
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.answer(Err(CallError::Unsupported));
    let card = daemon.card();
    assert_eq!(card.title, "The background service can't check");
    assert_eq!(card.answers, 1, "its button takes the focus");
}

/// It compares with its own version, so its answer would be about that one.
#[test]
fn a_service_of_another_version_is_never_asked() {
    let other = || Input::Connected("0.0.1".to_owned());
    let mut daemon = Daemon::new(vec![summary(1, AccountState::SetupNotFinished)]);
    daemon.input(other());
    daemon.settings(tabs::ABOUT);
    let view = daemon.view();
    assert_eq!(view.installed, "Installed as a Flatpak");
    assert_eq!(view.new_version.title, "The background service can't check");
    assert_eq!(view.new_version.check, Button::default());
    daemon.act(Action::CheckVersion);
    assert_eq!(asked(&daemon), [] as [&Call; 0]);
    daemon.act(Action::OpenVersion);
    assert_eq!(daemon.page_opened(), Some(RELEASES_PAGE));

    // Updated while the window stays open: what the one before found is gone, for good.
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.answer(newer());
    assert!(daemon.card().newer);
    daemon.input(Input::Disconnected);
    daemon.input(other());
    assert_eq!(daemon.card().title, "The background service can't check");
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert!(daemon.is_at_rest());
}

#[test]
fn without_the_accounts_no_check_goes_on() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.accounts_error = Some(CallError::Refused(DaemonError::Failed(String::new())));
    daemon.input(Input::AccountsChanged);
    assert_eq!(daemon.screen(), Screen::Unavailable);
    assert!(!daemon.is_looking());
    assert_eq!(
        asked(&daemon),
        [&Call::CheckNewVersion, &Call::CancelNewVersion]
    );
    daemon.accounts_error = None;
    daemon.act(Action::LoadAccounts);
    assert_eq!(daemon.screen(), Screen::Settings);
    assert!(daemon.is_at_rest());
}

#[test]
fn what_depends_on_the_time_is_drawn_again() {
    let mut daemon = on_about();
    assert!(!daemon.machine.follows_time());
    let later = |daemon: &Daemon, seconds| {
        let clock = FixedClock {
            now: NOW + seconds,
            twelve_hour: false,
        };
        daemon.machine.view(&clock).new_version.line
    };
    daemon.act(Action::CheckVersion);
    assert!(!daemon.machine.follows_time());
    daemon.answer(told(NewVersionResult::Newest, Some("1.0.0")));
    assert!(daemon.machine.follows_time());
    assert_eq!(later(&daemon, 59), "Checked just now.");
    assert_eq!(later(&daemon, 180), "Checked 3 minutes ago.");
    daemon.act(Action::CheckVersion);
    let answer = NewVersion {
        retry_at: Some(NOW + 20 * 3600),
        ..NewVersion::new(NewVersionResult::Limited)
    };
    daemon.answer(Ok(Reply::NewVersion(Box::new(answer), NOW)));
    assert!(daemon.machine.follows_time());
    assert!(later(&daemon, 0).contains("again tomorrow at 06:25"));
    assert!(later(&daemon, 14 * 3600).contains("again at 06:25"));
    daemon.input(Input::Tab(tabs::GENERAL));
    assert!(!daemon.machine.follows_time());
}

#[test]
fn an_answer_gets_the_time_it_came_at() {
    let answer = || Box::new(NewVersion::new(NewVersionResult::None));
    assert_eq!(
        Reply::NewVersion(answer(), 0).at(NOW),
        Reply::NewVersion(answer(), NOW)
    );
    assert_eq!(Reply::Done.at(NOW), Reply::Done);
}

#[test]
fn before_the_service_said_what_it_is_nothing_shows() {
    let mut machine = Machine::new(None);
    machine.handle(Input::Connected(crate::VERSION.to_owned()));
    let view = machine.view(&clock());
    assert!(!view.new_version.shown);
    assert_eq!(view.installed, "");
}

#[test]
fn a_check_that_did_not_work_has_details_to_copy() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    let answer = NewVersion {
        details: Some("not valid for <b>name</b>\u{202E}".to_owned()),
        ..NewVersion::new(NewVersionResult::Failed)
    };
    daemon.answer(Ok(Reply::NewVersion(Box::new(answer), NOW)));
    let details = "Asya Drive error: new_version\nnot valid for <b>name</b>\\u{202E}";
    assert_eq!(daemon.card().details, details);
    daemon.act(Action::CopyDetails);
    assert!(daemon.effects.contains(&Effect::Copy(details.to_owned())));
}

#[test]
fn a_refused_check_says_why() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.refuse(DaemonError::Failed("made up".to_owned()));
    let card = daemon.card();
    assert_eq!(card.title, "GitHub didn't answer");
    assert_eq!(card.details, "Asya Drive error: new_version\nmade up");
    daemon.act(Action::CheckVersion);
    daemon.refuse(DaemonError::NotAllowed(String::new()));
    assert!(daemon.is_at_rest());
    assert_ne!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn a_check_somebody_else_ended_is_over() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.answer(told(NewVersionResult::Cancelled, None));
    assert!(daemon.is_at_rest());
    assert_eq!(asked(&daemon).len(), 1, "there is nothing to cancel");
}

#[test]
fn a_check_ends_with_the_connection() {
    let mut daemon = on_about();
    daemon.act(Action::CheckVersion);
    daemon.input(Input::Disconnected);
    assert!(!daemon.card().shown);
    let old = checks(&daemon)[0];
    daemon.asked.clear();
    daemon.connect();
    assert!(daemon.is_at_rest());
    daemon.input(Input::Answered(old, newer()));
    assert!(daemon.is_at_rest());
}

#[test]
fn an_old_version_says_how_old_it_is() {
    let mut daemon = Daemon::new(vec![summary(1, AccountState::SetupNotFinished)]);
    daemon.build = Ok((InstallKind::Deb, Some(NOW - 100 * DAY)));
    daemon.connect();
    let view = daemon.view();
    assert_eq!(view.new_version.title, "This version is 3 months old");
    assert_eq!(view.installed, "Installed from a .deb package");
}

/// Installing it takes the folder away for a moment, where files download when they are opened.
#[test]
fn a_newer_version_asks_to_close_files_where_they_download_when_opened() {
    let asks = "Close files you have open from Asya Drive first.";
    for (here, says) in [(None, false), (Some(super::on_demand::opened()), true)] {
        let mut daemon = Daemon::new(vec![AccountSummary {
            setup_finished: true,
            ..summary(1, AccountState::UpToDate)
        }]);
        daemon.path = Some(FOLDER.to_owned());
        daemon.here = here;
        daemon.connect();
        daemon.settings(tabs::ABOUT);
        daemon.act(Action::CheckVersion);
        let request = checks(&daemon)[0];
        assert!(!daemon.card().line.contains(asks), "nothing is newer yet");
        answer_to(&mut daemon, request, newer());
        let card = daemon.card();
        assert!(card.newer);
        assert_eq!(card.line.ends_with(asks), says, "{}", card.line);
        assert_eq!(card.spoken.ends_with(asks), says, "{}", card.spoken);
    }
}
