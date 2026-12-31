//! The page of the files that changed in two places (DESIGN §10): what is shown, what a choice sends, and the
//! 8 seconds afterwards.

use asya_drive_ipc::types::{ConflictTrouble, ConflictVersion};

use super::*;
use crate::accounts::system::as_here;
use crate::accounts::{
    conflicts::NOT_MARKED,
    view::{ConflictView, Tone},
};

const CHANGE: &str = "e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2e2";
const CHANGED: &str = "This file changed since it was listed. Look at it again.";

/// Conflict number `n`: the bigger, the newer.
pub(super) fn conflict(n: u64) -> Conflict {
    let version = |name: String| ConflictVersion {
        folder: "Notes".to_owned(),
        name,
        size: 1 << 10,
        modified_at: NOW - 100,
    };
    Conflict {
        id: n,
        generation: format!("g{n}"),
        remote: version(format!("{n}.md")),
        local: version(format!("{n} (conflict, laptop, 2026-12-15).md")),
        uploaded: true,
        happened_at: NOW,
        offers: vec![KeptVersion::Remote, KeptVersion::Local],
        under_way: None,
        trouble: None,
    }
}

/// What the daemon answers to a choice about `count` conflicts.
pub(super) fn decided(result: ConflictResult, change: Option<String>, count: u64) -> Reply {
    Reply::Decided(ConflictAnswer {
        result,
        change,
        count,
        waits_for: None,
    })
}

#[allow(clippy::unnecessary_wraps, reason = "an answer as the daemon gives it")]
fn answers(result: ConflictResult, count: u64) -> Result<Reply, CallError> {
    let change = (result == ConflictResult::Waiting).then(|| CHANGE.to_owned());
    Ok(decided(result, change, count))
}

/// On the page of an account that has the conflicts `numbers`, the newest first.
fn on_page(provider: &str, numbers: impl Iterator<Item = u64>) -> Daemon {
    let mut daemon = of_provider(provider);
    daemon.conflicts = numbers.map(conflict).collect();
    daemon.facts.conflicts = Some(u64::try_from(daemon.conflicts.len()).unwrap());
    changed(&mut daemon);
    daemon.act(Action::ReviewConflicts);
    assert_eq!(daemon.screen(), Screen::Conflicts);
    daemon
}

fn changed(daemon: &mut Daemon) {
    daemon.input(Input::ConflictsChanged(id(1)));
}

fn act_on(daemon: &mut Daemon, n: u64, action: Action) {
    daemon.input(Input::ActOnConflict(n.to_string(), format!("g{n}"), action));
}

fn ends(daemon: &mut Daemon, result: ChangeResult) {
    daemon.input(Input::ChangeFinished(
        CHANGE.to_owned(),
        ChangeOutcome {
            result,
            details: None,
        },
    ));
}

fn card(daemon: &Daemon, n: u64) -> ConflictView {
    let key = n.to_string();
    let rows = daemon.view().list_rows;
    let row = rows.iter().find(|row| row.key == key);
    *row.and_then(|row| row.conflict.clone())
        .expect("it has a card")
}

/// The toast's words, which then go.
fn read(daemon: &mut Daemon) -> String {
    let toast = daemon.view().toast;
    daemon.input(Input::ToastShown(toast.serial));
    toast.text
}

fn keep(n: u64, keep: KeptVersion) -> Decision {
    Decision::Keep {
        conflict: n,
        generation: format!("g{n}"),
        keep,
    }
}

/// What the last call left to the test wants.
fn wanted(daemon: &Daemon) -> Decision {
    match daemon.last() {
        Call::Decide(account, decided) => {
            assert_eq!(account, &id(1));
            decided.decision.clone()
        }
        call => panic!("not a choice: {call:?}"),
    }
}

#[test]
fn the_page_lists_them_and_the_way_there_is_the_banner() {
    for (provider, label) in [
        ("onedrive", "OneDrive version"),
        ("google", "Google Drive version"),
    ] {
        let mut daemon = of_provider(provider);
        assert_eq!(
            daemon.view().banners.rows,
            [] as [crate::accounts::view::BannerView; 0]
        );
        daemon.conflicts = vec![conflict(2), conflict(1)];
        daemon.facts.conflicts = Some(2);
        changed(&mut daemon);
        let banner = daemon.view().banners.rows.remove(0);
        assert_eq!(
            banner.text,
            "2 files changed in two places. Both copies were kept."
        );
        assert_eq!(banner.tone, Tone::Accent);
        daemon.act(banner.button.action.unwrap());
        let view = daemon.view();
        assert_eq!(view.screen, Screen::Conflicts);
        assert_eq!(view.list.title, "Conflicts");
        assert!(
            view.list
                .body
                .starts_with("These files changed in two places.")
        );
        assert_eq!(keys(&view), ["2", "1"]);
        assert_eq!(view.list.newest, "2");
        assert_eq!(view.list.all.text, "Keep both for all");
        assert_eq!(card(&daemon, 2).drive.label, label);
        daemon.act(Action::Back);
        assert_eq!(daemon.screen(), Screen::Account);
    }
}

#[test]
fn a_list_without_any_says_so() {
    let mut daemon = on_page("onedrive", 0..0);
    let list = daemon.view().list;
    assert_eq!(list.empty_title, "No conflicts");
    assert!(list.empty_text.contains("keeps both copies"));
    assert_eq!(
        (list.body.as_str(), list.all, list.newest.as_str()),
        ("", Button::default(), "")
    );

    // Its files are not found: an empty page would be a lie.
    daemon.not_found = 1;
    changed(&mut daemon);
    let list = daemon.view().list;
    assert_eq!(list.empty_title, "No conflicts to show");
    assert!(list.empty_text.starts_with("1 file changed in two places"));
    assert!(daemon.view().list_rows.is_empty());

    daemon.conflicts = vec![conflict(1)];
    daemon.not_found = 2;
    daemon.waits_for = Some(LeavingWait::Paused);
    changed(&mut daemon);
    let view = daemon.view();
    assert_eq!(keys(&view), ["1", "not found"]);
    let note = &view.list_rows[1];
    assert_eq!(note.kind, RowKind::Note);
    assert!(note.title.starts_with("2 more files changed"));
    assert!(note.title.ends_with(", once you resume."));
    assert!(view.list.body.ends_with("is done once you resume."));
}

#[test]
fn a_list_that_cannot_be_read_offers_to_try_again() {
    let mut daemon = of_provider("onedrive");
    daemon.list_error = Some(CallError::Refused(DaemonError::Failed(String::new())));
    daemon.act(Action::ReviewConflicts);
    let list = daemon.view().list;
    assert_eq!(list.empty_title, "Couldn't read the list of conflicts");
    daemon.list_error = None;
    daemon.conflicts = vec![conflict(1)];
    daemon.act(list.empty_button.action.unwrap());
    assert_eq!(keys(&daemon.view()), ["1"]);
}

/// Thousands: the pages around the reader are held, the others read as they come.
#[test]
fn a_long_list_is_read_as_the_user_comes_to_it() {
    let mut daemon = on_page("onedrive", (1..=2_000).rev());
    let view = daemon.view();
    assert_eq!(view.list_rows.len(), PAGE as usize + 1);
    assert_eq!(view.list_rows.last().unwrap().kind, RowKind::Reading);
    for _ in 0..30 {
        let view = daemon.view();
        let keys = keys(&view);
        let last = keys.len() - 1;
        let (first, last) = (keys[last - 3].to_owned(), keys[last].to_owned());
        daemon.input(Input::RowsSeen(first, last));
    }
    let view = daemon.view();
    assert_eq!(keys(&view).last(), Some(&"1"));
    assert!(view.list_rows.len() < 10 * PAGE as usize);
}

#[test]
fn a_choice_can_be_taken_back_for_8_seconds() {
    let mut daemon = on_page("onedrive", (1..=2).rev());
    act_on(&mut daemon, 2, Action::KeepHereVersion);
    assert_eq!(wanted(&daemon), keep(2, KeptVersion::Local));
    assert!(card(&daemon, 2).here.keep.busy);
    // A second click, and another choice about the same one, are none.
    act_on(&mut daemon, 2, Action::KeepHereVersion);
    act_on(&mut daemon, 2, Action::KeepBoth);
    assert_eq!(daemon.asked.len(), 1);
    daemon.answer(answers(ConflictResult::Waiting, 1));
    let toast = daemon.view().toast;
    assert_eq!(
        toast.text,
        as_here(
            "Kept this computer's version under the original name. The OneDrive version is going to the \
         trash, and stays on OneDrive as an earlier version of the file."
        )
    );
    assert_eq!(toast.button.action, Some(Action::Undo));
    assert!(toast.stays);
    let waiting = card(&daemon, 2);
    assert_eq!(waiting.line.text, "Keeping only this computer's version.");
    assert_eq!(waiting.both, Button::default());
    act_on(&mut daemon, 2, Action::KeepBoth);
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );

    daemon.act(Action::Undo);
    assert_eq!(
        daemon.last(),
        &Call::Change(CHANGE.to_owned(), ChangeStep::Cancel)
    );
    daemon.answer(Ok(Reply::Done));
    ends(&mut daemon, ChangeResult::Cancelled);
    assert_eq!(read(&mut daemon), "Nothing was changed.");
    assert_eq!(card(&daemon, 2), card_of(2));
}

/// The card of a conflict of which nothing was chosen.
fn card_of(n: u64) -> ConflictView {
    card(&on_page("onedrive", n..=n), n)
}

#[test]
fn keep_both_takes_the_card_away_and_undo_brings_it_back() {
    let mut daemon = on_page("google", (1..=2).rev());
    act_on(&mut daemon, 2, Action::KeepBoth);
    assert_eq!(wanted(&daemon), Decision::Both(2));
    daemon.answer(answers(ConflictResult::Waiting, 1));
    let view = daemon.view();
    assert_eq!(view.toast.text, "Kept both copies of \u{2068}2.md\u{2069}.");
    assert_eq!(keys(&view), ["1"]);
    daemon.act(Action::Undo);
    daemon.answer(Ok(Reply::Done));
    ends(&mut daemon, ChangeResult::Cancelled);
    assert_eq!(keys(&daemon.view()), ["2", "1"]);

    let mut daemon = on_page("google", (1..=2).rev());
    act_on(&mut daemon, 2, Action::KeepBoth);
    daemon.answer(answers(ConflictResult::Waiting, 1));
    daemon.conflicts.remove(0);
    ends(&mut daemon, ChangeResult::Applied);
    assert_eq!(keys(&daemon.view()), ["1"]);
}

/// The choice is about the versions the user saw, not about those that came since.
#[test]
fn a_choice_carries_what_was_on_screen() {
    let mut daemon = on_page("onedrive", 1..=1);
    daemon.conflicts[0].generation = "newer".to_owned();
    changed(&mut daemon);
    act_on(&mut daemon, 1, Action::KeepDriveVersion);
    assert_eq!(wanted(&daemon), keep(1, KeptVersion::Remote));
    daemon.answer(answers(ConflictResult::Changed, 0));
    let card = card(&daemon, 1);
    assert_eq!(card.line.text, CHANGED);
    assert_eq!(card.stamp, "newer");
    let view = daemon.view();
    assert_eq!(view.toast.serial, 0, "the card says it");
    assert!(view.list.news.value.starts_with(CHANGED));
    // The next choice begins anew.
    daemon.input(Input::ActOnConflict(
        "1".to_owned(),
        card.stamp,
        Action::KeepDriveVersion,
    ));
    assert_eq!(self::card(&daemon, 1).line.text, "");
}

#[test]
fn only_what_is_offered_is_sent() {
    let mut daemon = on_page("onedrive", (1..=2).rev());
    daemon.conflicts[0].offers = vec![KeptVersion::Remote];
    daemon.conflicts[1].under_way = Some(KeptVersion::Remote);
    changed(&mut daemon);
    act_on(&mut daemon, 2, Action::KeepHereVersion);
    act_on(&mut daemon, 1, Action::KeepDriveVersion);
    daemon.input(Input::ActOnConflict(
        "not a number".to_owned(),
        String::new(),
        Action::KeepBoth,
    ));
    act_on(&mut daemon, 2, Action::Quit);
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    // As actions of the page they mean nothing.
    for action in [
        Action::KeepBoth,
        Action::KeepAllBoth,
        Action::KeepHereVersion,
    ] {
        daemon.act(action);
    }
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    // Both can be wanted while one is on its way: the daemon knows whether it is too late.
    act_on(&mut daemon, 1, Action::KeepBoth);
    assert_eq!(wanted(&daemon), Decision::Both(1));
    daemon.answer(answers(ConflictResult::UnderWay, 1));
    assert_eq!(
        read(&mut daemon),
        "The version you chose before is already being kept, so this can't be changed any more."
    );
}

#[test]
fn a_version_is_shown_in_its_folder() {
    let mut daemon = on_page("onedrive", 1..=1);
    act_on(&mut daemon, 1, Action::ShowDriveVersion);
    assert_eq!(
        daemon.last(),
        &Call::ShowFile(id(1), "Notes/1.md".to_owned())
    );
    daemon.answer(Ok(Reply::Shown(ShowResult::Shown)));
    daemon.conflicts[0].local.folder = String::new();
    changed(&mut daemon);
    act_on(&mut daemon, 1, Action::ShowHereVersion);
    assert_eq!(
        daemon.last(),
        &Call::ShowFile(id(1), "1 (conflict, laptop, 2026-12-15).md".to_owned())
    );
}

/// "All" are those up to the newest one that was shown, however many pages they fill. One that came since
/// stays, and so does one whose version is chosen.
#[test]
fn keep_both_for_all_ends_at_the_newest_one_shown() {
    let mut daemon = on_page("onedrive", (1..=5).rev());
    let shown = daemon.view().list.newest;
    daemon.conflicts.insert(0, conflict(6));
    changed(&mut daemon);
    daemon.input(Input::ActOnConflict(
        shown,
        String::new(),
        Action::KeepAllBoth,
    ));
    assert_eq!(daemon.last(), &Call::ConflictIds(id(1), 6));
    assert!(daemon.view().list.all.busy);
    act_on(&mut daemon, 5, Action::KeepAllBoth);
    assert_eq!(daemon.asked.len(), 1, "once");
    let page = |numbers: &[u64], next| {
        Ok(Reply::Conflicts(ConflictPage {
            conflicts: numbers.iter().copied().map(conflict).collect(),
            next,
            ..ConflictPage::default()
        }))
    };
    daemon.answer(page(&[5, 4], Some(4)));
    // A page can be empty with more after it.
    daemon.answer(page(&[], Some(3)));
    assert_eq!(daemon.last(), &Call::ConflictIds(id(1), 3));
    let mut on_its_way = conflict(2);
    on_its_way.under_way = Some(KeptVersion::Remote);
    daemon.answer(Ok(Reply::Conflicts(ConflictPage {
        conflicts: vec![on_its_way, conflict(1)],
        ..ConflictPage::default()
    })));
    assert_eq!(wanted(&daemon), Decision::All(vec![5, 4, 1]));
    assert!(daemon.view().list.all.busy);
    daemon.answer(answers(ConflictResult::Waiting, 3));
    let view = daemon.view();
    assert_eq!(view.toast.text, "Marked 3 conflicts as reviewed.");
    assert_eq!(keys(&view), ["6", "3", "2"]);
    assert!(!view.list.all.busy);
}

/// The first pages of a long list are let go as the user goes on. What they had was shown all the same.
#[test]
fn keep_both_for_all_begins_above_the_pages_that_are_held() {
    let mut daemon = on_page("onedrive", (1..=2_000).rev());
    for _ in 0..30 {
        let view = daemon.view();
        let keys = keys(&view);
        let last = keys.len() - 1;
        let (first, last) = (keys[last - 3].to_owned(), keys[last].to_owned());
        daemon.input(Input::RowsSeen(first, last));
    }
    // One that came meanwhile was never shown.
    daemon.conflicts.insert(0, conflict(2_001));
    changed(&mut daemon);
    let view = daemon.view();
    assert!(!keys(&view).contains(&"2000"), "its page is let go");
    assert_eq!(view.list.newest, "2000");
    daemon.input(Input::ActOnConflict(
        view.list.newest,
        String::new(),
        Action::KeepAllBoth,
    ));
    assert_eq!(daemon.last(), &Call::ConflictIds(id(1), 2_001));
}

#[test]
fn keep_both_for_all_can_fail_or_find_nothing() {
    let mut daemon = on_page("onedrive", 1..=1);
    act_on(&mut daemon, 1, Action::KeepAllBoth);
    daemon.refuse(DaemonError::Failed(String::new()));
    assert_eq!(read(&mut daemon), "Asya Drive couldn't do that. Try again.");
    assert!(!daemon.view().list.all.busy);
    act_on(&mut daemon, 1, Action::KeepAllBoth);
    daemon.answer(Ok(Reply::Conflicts(ConflictPage::default())));
    assert!(read(&mut daemon).starts_with("Nothing was left to mark"));
    // The daemon goes away meanwhile.
    act_on(&mut daemon, 1, Action::KeepAllBoth);
    daemon.input(Input::Disconnected);
    daemon.asked.clear();
    daemon.connect();
    assert_eq!(read(&mut daemon), NOT_MARKED);
    assert!(!daemon.view().list.all.busy);
    // Leaving the page gives it up, and that is said.
    act_on(&mut daemon, 1, Action::KeepAllBoth);
    daemon.act(Action::Back);
    daemon.answer(Ok(Reply::Conflicts(ConflictPage {
        conflicts: vec![conflict(1)],
        ..ConflictPage::default()
    })));
    assert_eq!(
        daemon.asked,
        [] as [(u64, crate::accounts::machine::Call); 0]
    );
    let toast = daemon.view().toast;
    assert_eq!(toast.text, NOT_MARKED);
    assert_eq!(toast.button.text, "Review");
}

/// Given up and wanted again before the first answer came: only what became of the second is said.
#[test]
fn a_newer_all_is_not_said_to_be_unfinished() {
    let mut daemon = on_page("onedrive", 1..=1);
    act_on(&mut daemon, 1, Action::KeepAllBoth);
    daemon.act(Action::Back);
    daemon.act(Action::ReviewConflicts);
    act_on(&mut daemon, 1, Action::KeepAllBoth);
    let page = || {
        Ok(Reply::Conflicts(ConflictPage {
            conflicts: vec![conflict(1)],
            ..ConflictPage::default()
        }))
    };
    daemon.answer_first(page());
    assert_eq!(daemon.view().toast.text, "");
    daemon.answer(page());
    assert_eq!(wanted(&daemon), Decision::All(vec![1]));
    daemon.answer(answers(ConflictResult::Waiting, 1));
    assert_eq!(daemon.view().toast.text, "Marked 1 conflict as reviewed.");
}

/// A choice on a card would lose its seconds to "all", or be made twice.
#[test]
fn no_card_takes_a_choice_while_all_are_marked() {
    let mut daemon = on_page("onedrive", (1..=3).rev());
    // One was decided just before, and has not been answered.
    act_on(&mut daemon, 3, Action::KeepDriveVersion);
    act_on(&mut daemon, 3, Action::KeepAllBoth);
    assert!(card(&daemon, 2).held);
    assert!(!card(&daemon, 3).held, "its own choice shows");
    let asked = daemon.asked.len();
    for action in [
        Action::KeepBoth,
        Action::KeepHereVersion,
        Action::KeepDriveVersion,
    ] {
        act_on(&mut daemon, 2, action);
    }
    assert_eq!(daemon.asked.len(), asked);
    daemon.answer(Ok(Reply::Conflicts(ConflictPage {
        conflicts: vec![conflict(3), conflict(2), conflict(1)],
        ..ConflictPage::default()
    })));
    assert_eq!(wanted(&daemon), Decision::All(vec![2, 1]));
    act_on(&mut daemon, 1, Action::KeepBoth);
    assert_eq!(wanted(&daemon), Decision::All(vec![2, 1]));
    daemon.refuse(DaemonError::Failed(String::new()));
    assert!(!card(&daemon, 1).held);
    act_on(&mut daemon, 1, Action::KeepBoth);
    assert_eq!(wanted(&daemon), Decision::Both(1));
}

/// All cards are gone during the seconds, but **Undo** may bring them back: the page says no more than that.
#[test]
fn all_can_be_taken_back_too() {
    let mut daemon = on_page("onedrive", (1..=2).rev());
    act_on(&mut daemon, 2, Action::KeepAllBoth);
    daemon.answer(Ok(Reply::Conflicts(ConflictPage {
        conflicts: vec![conflict(2), conflict(1)],
        ..ConflictPage::default()
    })));
    daemon.answer(answers(ConflictResult::Waiting, 2));
    let view = daemon.view();
    assert!(view.list_rows.is_empty());
    assert_eq!(view.list.empty_title, "No conflicts");
    assert_eq!(view.list.all, Button::default());
    daemon.act(Action::Undo);
    daemon.answer(Ok(Reply::Done));
    ends(&mut daemon, ChangeResult::Cancelled);
    assert_eq!(keys(&daemon.view()), ["2", "1"]);
}

#[test]
fn how_the_seconds_ended_is_said_where_the_user_is() {
    // The card is there: it says so.
    let mut daemon = on_page("onedrive", 1..=1);
    act_on(&mut daemon, 1, Action::KeepDriveVersion);
    daemon.answer(answers(ConflictResult::Waiting, 1));
    ends(&mut daemon, ChangeResult::Changed);
    assert_eq!(card(&daemon, 1).line.text, CHANGED);

    // The user went on: the toast leads back.
    let mut daemon = on_page("onedrive", 1..=1);
    act_on(&mut daemon, 1, Action::KeepDriveVersion);
    daemon.answer(answers(ConflictResult::Waiting, 1));
    daemon.act(Action::Back);
    ends(&mut daemon, ChangeResult::UnderWay);
    let toast = daemon.view().toast;
    assert!(toast.text.starts_with("The version you chose before"));
    assert_eq!(toast.button.text, "Review");
    daemon.act(toast.button.action.unwrap());
    assert_eq!(daemon.screen(), Screen::Conflicts);
    assert_eq!(daemon.view().toast.serial, 0);

    // It holds: the card says how far it is before the list is read again.
    let mut daemon = on_page("onedrive", 1..=1);
    act_on(&mut daemon, 1, Action::KeepDriveVersion);
    daemon.answer(answers(ConflictResult::Waiting, 1));
    daemon.conflicts[0].under_way = Some(KeptVersion::Remote);
    ends(&mut daemon, ChangeResult::Applied);
    let line = card(&daemon, 1).line;
    assert_eq!(line.look, Look::Checking);
    // It could not be done: the daemon's word stands on the card.
    daemon.conflicts[0].under_way = None;
    daemon.conflicts[0].trouble = Some(ConflictTrouble::TrashRefused);
    changed(&mut daemon);
    assert!(
        card(&daemon, 1)
            .line
            .text
            .contains(&as_here("couldn't be moved to the trash"))
    );
}

#[test]
fn undo_that_came_too_late_says_what_is() {
    for (action, text) in [
        (
            Action::KeepDriveVersion,
            "It was too late to undo: the other copy is going to the trash.",
        ),
        (
            Action::KeepBoth,
            "It was too late to undo. Both copies are kept.",
        ),
    ] {
        let mut daemon = on_page("onedrive", 1..=1);
        act_on(&mut daemon, 1, action);
        daemon.answer(answers(ConflictResult::Waiting, 1));
        daemon.act(Action::Undo);
        daemon.refuse(DaemonError::UnknownChange(String::new()));
        ends(&mut daemon, ChangeResult::Applied);
        assert_eq!(read(&mut daemon), as_here(text));
    }
}

/// The newer choice takes the toast; the older one is made then, not lost.
#[test]
fn a_second_choice_makes_the_first() {
    let mut daemon = on_page("onedrive", (1..=2).rev());
    act_on(&mut daemon, 2, Action::KeepBoth);
    daemon.answer(answers(ConflictResult::Waiting, 1));
    act_on(&mut daemon, 1, Action::KeepBoth);
    let asked: Vec<&Call> = daemon.asked.iter().map(|(_, call)| call).collect();
    assert_eq!(
        asked[0],
        &Call::Change(CHANGE.to_owned(), ChangeStep::Commit)
    );
    assert_eq!(wanted(&daemon), Decision::Both(1));
}

#[test]
fn a_lost_connection_says_that_the_choice_may_be_lost() {
    let mut daemon = on_page("onedrive", 1..=1);
    act_on(&mut daemon, 1, Action::KeepBoth);
    daemon.answer(answers(ConflictResult::Waiting, 1));
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert!(read(&mut daemon).starts_with("Asya Drive can't tell whether your choice about files"),);
    assert_eq!(keys(&daemon.view()), ["1"], "as the daemon says");
}

/// "Conflict · both kept" in the list of what was done leads to the page, while there is one.
#[test]
fn what_was_done_leads_to_the_page() {
    let kept = |kind| ActivityEntry {
        id: 9,
        at: NOW - 60,
        kind,
        count: 1,
        name: Some("1.md".to_owned()),
        folder: "Notes".to_owned(),
        moved_from: None,
        other_name: None,
        opened_by: None,
    };
    let mut daemon = of_provider("google");
    daemon.activity = vec![kept(ActivityKind::KeptBoth)];
    daemon.conflicts = vec![conflict(1)];
    daemon.facts.conflicts = Some(1);
    changed(&mut daemon);
    daemon.act(Action::ShowActivity);
    daemon.input(Input::ShowRow("9".to_owned()));
    assert_eq!(daemon.screen(), Screen::Conflicts);

    for (kind, words) in [
        (
            ActivityKind::KeptRemote,
            "Conflict · kept the version of Google Drive",
        ),
        (
            ActivityKind::KeptLocal,
            "Conflict · kept this computer's version",
        ),
    ] {
        let mut daemon = of_provider("google");
        daemon.activity = vec![kept(kind)];
        daemon.act(Action::ShowActivity);
        assert_eq!(daemon.view().list_rows[0].action, words);
    }
}
