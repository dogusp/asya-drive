//! Choosing folders: the setup's last step, the page, and the 8 seconds afterwards.

use asya_drive_ipc::types::{AbsentFolder, FolderContents};

use super::*;
use crate::accounts::{
    tree::Mark,
    view::{ChooseView, Line},
};

const CHANGE: &str = "c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0";
const CLICK: Duration = Duration::from_millis(300);

fn folder(parent: &str, id: &str, name: &str, has_subfolders: bool) -> (String, RemoteSubfolder) {
    let folder = RemoteSubfolder {
        id: id.to_owned(),
        name: name.to_owned(),
        has_subfolders,
        contents: Some(FolderContents {
            folders: 0,
            files: 4,
            bytes: 1 << 30,
        }),
        ..RemoteSubfolder::default()
    };
    (parent.to_owned(), folder)
}

fn drive() -> Vec<(String, RemoteSubfolder)> {
    vec![
        folder(TOP, "docs", "Documents", true),
        folder("docs", "letters", "Letters", false),
        folder("docs", "taxes", "Taxes", false),
        folder(TOP, "photos", "Photos", false),
        folder(TOP, "work", "Work", false),
    ]
}

fn removes(folders: u64) -> SelectionPreview {
    SelectionPreview {
        download_bytes: Some(0),
        remove_folders: folders,
        remove_bytes: 1 << 30,
        unuploaded: Some(Vec::new()),
        local_only: Some(Vec::new()),
        two_way: true,
        free_bytes: Some(100 << 30),
        disk_bytes: Some(500 << 30),
        space: Some(Space::Fits),
        ..SelectionPreview::default()
    }
}

#[allow(clippy::unnecessary_wraps, reason = "an answer as the daemon gives it")]
fn applied(result: SelectionResult) -> Result<Reply, CallError> {
    Ok(Reply::Applied(SelectionAnswer {
        change: (result == SelectionResult::Waiting).then(|| CHANGE.to_owned()),
        result,
    }))
}

impl Daemon {
    /// The page of an account that syncs, with a few folders.
    fn on_folders() -> Self {
        let mut daemon = Self::syncing(AccountState::UpToDate);
        daemon.folders = Some(drive());
        daemon.preview = Some(removes(1));
        daemon.act(Action::ChooseFolders);
        assert_eq!(daemon.screen(), Screen::Choose);
        daemon
    }

    fn choose(&self) -> ChooseView {
        self.view().choose
    }

    fn turn(&mut self, id: &str) {
        self.input(Input::TurnRow(format!("folder {id}")));
    }

    fn open(&mut self, id: &str) {
        self.input(Input::OpenRow(format!("folder {id}")));
    }

    /// The box of the folder with this id, as its row has it.
    fn mark(&self, id: &str) -> Option<Mark> {
        let key = format!("folder {id}");
        let view = self.view();
        let row = view.list_rows.iter().find(|row| row.key == key);
        row.expect("the folder has a row").tree.mark
    }

    fn titles(&self) -> Vec<String> {
        let rows = self.view().list_rows;
        rows.iter().map(|row| row.title.clone()).collect()
    }

    /// Leaves `id` out and applies it: the change waits, on the account's page.
    fn leaves_out(id: &str) -> Self {
        let mut daemon = Self::on_folders();
        daemon.turn(id);
        daemon.pass(CLICK);
        daemon.act(Action::ApplyFolders);
        daemon.answer(applied(SelectionResult::Waiting));
        daemon
    }

    fn ends(&mut self, result: ChangeResult) {
        self.input(Input::ChangeFinished(
            CHANGE.to_owned(),
            ChangeOutcome {
                result,
                details: (result == ChangeResult::Failed).then(|| "disk full".to_owned()),
            },
        ));
    }

    /// The steps the daemon was told of the change.
    fn told(&self) -> Vec<ChangeStep> {
        let steps = self.calls.iter().filter_map(|call| match call {
            Call::Change(change, step) => {
                assert_eq!(change, CHANGE);
                Some(*step)
            }
            _ => None,
        });
        steps.collect()
    }

    /// How often the folder was read from its start.
    fn listed(&self, folder: &str) -> usize {
        let calls = self.calls.iter().filter(|call| {
            matches!(call, Call::Level(_, ask)
                if ask.folder == folder && ask.after.is_none() && !ask.others)
        });
        calls.count()
    }
}

// ---- The setup -------------------------------------------------------------------------------------

#[test]
fn the_setup_s_last_step_leaves_folders_out() {
    let mut daemon = Daemon::with(1);
    daemon.folders = Some(drive());
    daemon.preview = Some(SelectionPreview {
        download_bytes: Some(3 << 30),
        ..removes(0)
    });
    daemon.act(Action::ContinueSetup);
    daemon.act(Action::ToFolders);
    let choose = daemon.choose();
    assert_eq!(
        (choose.step, choose.title),
        ("Step 3 of 3", "Choose what to download")
    );
    assert_eq!(choose.primary.action, Some(Action::StartSyncing));
    assert_eq!(choose.back.action, Some(Action::Back));
    assert_eq!(
        choose.summary.text,
        "Downloads 3 GB · 100 GB free on this disk"
    );
    assert!(choose.can_apply, "everything is a choice too");
    let first = Call::Weigh(id(1), Arc::new(Selected::default()), Some(TOKEN.to_owned()));
    assert_eq!(
        daemon.count(&first),
        1,
        "at once, with the token of the check"
    );
    assert_eq!(
        daemon.titles(),
        ["Files outside folders", "Documents", "Photos", "Work"]
    );
    assert!(
        !daemon.calls.contains(&Call::Selection(id(1))),
        "nothing holds yet"
    );

    // Back and on again keeps it.
    daemon.turn("photos");
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Folder);
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Folder, "no further");
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
    daemon.act(Action::StartSyncing);
    assert_eq!(
        daemon.last(),
        &Call::FinishSetup(id(1), TOKEN.to_owned(), vec!["photos".to_owned()])
    );
    assert!(daemon.choose().held);
    daemon.turn("work");
    assert_eq!(daemon.mark("work"), Some(Mark::Checked), "it is on its way");
}

#[test]
fn a_folder_that_is_another_by_now_keeps_the_choice() {
    let mut daemon = Daemon::with(1);
    daemon.folders = Some(drive());
    daemon.act(Action::ContinueSetup);
    daemon.act(Action::ToFolders);
    daemon.turn("work");
    daemon.act(Action::StartSyncing);
    daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
        check: Some(usable(FolderCheckResult::Holds)),
        ..answer(SetupResult::Changed)
    }))));
    assert_eq!(daemon.screen(), Screen::Folder);
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.mark("work"), Some(Mark::Unchecked));
}

#[test]
fn a_setup_starts_with_folders_nobody_saw_only_when_that_is_said() {
    let mut daemon = Daemon::with(1);
    daemon.folders = None;
    daemon.act(Action::ContinueSetup);
    daemon.act(Action::ToFolders);
    let choose = daemon.choose();
    assert!(choose.place.loading && !choose.can_apply, "they may come");
    daemon.act(Action::StartSyncing);
    let started = |daemon: &Daemon| {
        let mut calls = daemon.calls.iter();
        calls.any(|call| matches!(call, Call::FinishSetup(..)))
    };
    assert!(!started(&daemon));

    // They don't: the page says what starting does, and there is a way to try again.
    daemon.pass(PATIENCE);
    let choose = daemon.choose();
    assert_eq!(choose.place.title, "Couldn't load your folders");
    assert_eq!(choose.place.button.action, Some(Action::CheckNow));
    assert_eq!(choose.note.look, Look::Warning);
    assert!(
        choose
            .note
            .text
            .contains("everything in your OneDrive is downloaded")
    );
    assert!(choose.can_apply);
    daemon.act(Action::StartSyncing);
    assert!(started(&daemon));

    // Trying again brings them, and the line goes.
    let mut daemon = Daemon::with(1);
    daemon.folders = None;
    daemon.act(Action::ContinueSetup);
    daemon.act(Action::ToFolders);
    daemon.pass(PATIENCE);
    daemon.folders = Some(drive());
    daemon.act(Action::CheckNow);
    assert_eq!(daemon.titles().len(), 4);
    assert_eq!(daemon.choose().note, Line::default());
    assert!(daemon.choose().can_apply);

    // Asya Drive's own record cannot be read: nothing can start.
    let mut daemon = Daemon::with(1);
    daemon.folders = None;
    daemon.tree_problem = Some(TreeProblem::Database);
    daemon.act(Action::ContinueSetup);
    daemon.act(Action::ToFolders);
    assert!(!daemon.choose().can_apply);
    assert_eq!(daemon.choose().note, Line::default());
}

#[test]
fn an_older_note_does_not_hide_why_the_setup_failed() {
    let mut daemon = Daemon::with(1);
    daemon.folders = Some(drive());
    daemon.act(Action::ContinueSetup);
    daemon.act(Action::ToFolders);
    daemon.preview = None;
    daemon.turn("work");
    daemon.pass(CLICK);
    daemon.refuse(DaemonError::UnknownFolder(String::new()));
    assert!(
        daemon
            .choose()
            .note
            .text
            .starts_with("A folder you changed")
    );
    daemon.asked.clear();
    daemon.act(Action::StartSyncing);
    assert_eq!(daemon.choose().note, Line::default());
    daemon.refuse(DaemonError::Failed("disk full".to_owned()));
    let choose = daemon.choose();
    assert!(
        choose
            .note
            .text
            .starts_with("Asya Drive couldn't finish the setup")
    );
    assert_eq!(choose.details, "Asya Drive error: local_failure\ndisk full");
}

// ---- Setting up again ------------------------------------------------------------------------------

const UNCHECKED: &str = "Folders that aren't on this computer are unchecked. One you renamed, moved or added \
                         on OneDrive lately can be among them. Check the ones you want.";

/// What a look at the folder of before finds, without the drive's folders `absent`.
fn without(absent: &[&str], more: bool) -> FolderCheck {
    let absent_folder = |id: &&str| AbsentFolder {
        id: (*id).to_owned(),
        above: if matches!(*id, "letters" | "taxes") {
            vec!["docs".to_owned()]
        } else {
            Vec::new()
        },
    };
    FolderCheck {
        absent_folders: Some(absent.iter().map(absent_folder).collect()),
        absent_more: Some(more),
        ..holding(12, false)
    }
}

/// On the folders of an account that is set up again.
fn again(check: FolderCheck) -> Daemon {
    let mut daemon = Daemon::syncing(AccountState::SetupAgain);
    daemon.folders = Some(drive());
    daemon.check = Some(check);
    daemon.act(Action::ContinueSetup);
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.screen(), Screen::Choose);
    daemon
}

fn more(daemon: &Daemon) -> Vec<String> {
    let lines = daemon.choose().more;
    lines.into_iter().map(|line| line.text).collect()
}

/// The choice of the last question what a choice does.
fn last_weighed(daemon: &Daemon) -> Vec<String> {
    let mut calls = daemon.calls.iter().rev();
    calls
        .find_map(|call| match call {
            Call::Weigh(_, selected, _) => Some(selected.excluded.clone()),
            _ => None,
        })
        .expect("it was asked what the choice does")
}

#[test]
fn folders_that_are_not_here_start_unchecked() {
    let mut daemon = again(without(&["photos", "taxes"], false));
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
    assert_eq!(daemon.mark("work"), Some(Mark::Checked));
    // One of them is further down: its folder says so at once, without being read.
    assert_eq!(daemon.mark("docs"), Some(Mark::Partly));
    assert_eq!(daemon.listed("docs"), 0);
    assert!(more(&daemon).contains(&UNCHECKED.to_owned()));
    assert_eq!(last_weighed(&daemon), ["photos", "taxes"]);
    daemon.turn("photos");
    daemon.act(Action::StartSyncing);
    assert_eq!(
        daemon.last(),
        &Call::FinishSetup(id(1), TOKEN.to_owned(), vec!["taxes".to_owned()])
    );

    // Not all of them were found: what stays checked is downloaded, and that is said.
    let daemon = again(without(&["photos"], true));
    let lines = more(&daemon);
    assert_eq!(lines[0], UNCHECKED);
    assert!(lines[1].ends_with("Those that are still checked are downloaded."));

    // Nothing is missing, or nobody can tell.
    for check in [without(&[], false), holding(12, false)] {
        let daemon = again(check);
        assert_eq!(daemon.mark("photos"), Some(Mark::Checked));
        assert!(!more(&daemon).contains(&UNCHECKED.to_owned()));
    }
}

/// A click on the folder above brings the missing one back, though it was never read.
#[test]
fn checking_a_folder_brings_back_what_is_missing_in_it() {
    let mut daemon = again(without(&["photos", "taxes"], false));
    daemon.turn("docs");
    assert_eq!(daemon.mark("docs"), Some(Mark::Checked));
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
    daemon.act(Action::StartSyncing);
    assert_eq!(
        daemon.last(),
        &Call::FinishSetup(id(1), TOKEN.to_owned(), vec!["photos".to_owned()])
    );
}

/// What only the first folder did not have comes back for the second; what the user turned stays.
#[test]
fn another_folder_forgets_what_only_the_first_did_not_have() {
    let mut daemon = again(without(&["photos", "taxes"], false));
    daemon.turn("work");
    daemon.act(Action::Back);
    daemon.check = Some(FolderCheck {
        path: Some("/srv/other".to_owned()),
        ..without(&[], false)
    });
    daemon.input(Input::TypeFolder("/srv/other".to_owned()));
    daemon.pass(CLICK);
    daemon.act(Action::ToFolders);
    for (folder, mark) in [
        ("photos", Mark::Checked),
        ("docs", Mark::Checked),
        ("work", Mark::Unchecked),
    ] {
        assert_eq!(daemon.mark(folder), Some(mark), "{folder}");
    }
}

#[test]
fn folders_that_are_not_here_are_asked_for_until_they_are_known() {
    let mut daemon = again(holding(12, false));
    let checks = daemon.checked().len();
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.checked().len(), checks + 1);
    assert_eq!(daemon.mark("photos"), Some(Mark::Checked));
    daemon.check = Some(without(&["photos"], false));
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
    assert_eq!(last_weighed(&daemon), ["photos"]);
    let checks = daemon.checked().len();
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.checked().len(), checks, "they are known");

    // The answer that the folder is another never has them.
    daemon.act(Action::StartSyncing);
    daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
        check: Some(holding(13, false)),
        ..answer(SetupResult::Changed)
    }))));
    assert_eq!(daemon.checked().len(), checks + 1);
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
}

#[test]
fn what_the_user_clicked_is_not_overwritten_by_what_is_not_here() {
    let mut daemon = again(holding(12, false));
    // A click and one back: that is a choice too.
    daemon.turn("photos");
    daemon.turn("photos");
    daemon.turn("work");
    daemon.check = Some(without(&["photos"], false));
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.mark("photos"), Some(Mark::Checked));
    assert_eq!(daemon.mark("work"), Some(Mark::Unchecked));
    let choose = daemon.choose();
    assert_eq!(
        choose.note.text,
        "Some of the checked folders aren't on this computer and would be downloaded."
    );
    assert_eq!(choose.note_button.text, "Uncheck them");
    assert!(!more(&daemon).contains(&UNCHECKED.to_owned()));
    // It stays for the next click, and does what it says beside what was chosen.
    daemon.turn("docs");
    assert_eq!(daemon.choose().note, choose.note);
    daemon.act(choose.note_button.action.unwrap());
    for folder in ["photos", "work", "docs"] {
        assert_eq!(daemon.mark(folder), Some(Mark::Unchecked), "{folder}");
    }
    assert_eq!(daemon.choose().note, Line::default());
    assert!(more(&daemon).contains(&UNCHECKED.to_owned()));
}

#[test]
fn another_folder_has_other_folders_missing() {
    let mut daemon = again(without(&["photos"], false));
    daemon.act(Action::Back);
    daemon.check = Some(FolderCheck {
        path: Some("/srv/other".to_owned()),
        ..without(&["work"], false)
    });
    daemon.input(Input::TypeFolder("/srv/other".to_owned()));
    daemon.pass(CLICK);
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.mark("photos"), Some(Mark::Checked));
    assert_eq!(daemon.mark("work"), Some(Mark::Unchecked));

    // An empty one: everything is downloaded into it.
    daemon.act(Action::Back);
    daemon.check = Some(FolderCheck {
        path: Some("/srv/empty".to_owned()),
        ..usable(FolderCheckResult::Empty)
    });
    daemon.input(Input::TypeFolder("/srv/empty".to_owned()));
    daemon.pass(CLICK);
    daemon.act(Action::ToFolders);
    assert_eq!(daemon.mark("work"), Some(Mark::Checked));
    assert!(!more(&daemon).contains(&UNCHECKED.to_owned()));
}

// ---- The page --------------------------------------------------------------------------------------

#[test]
fn a_click_is_weighed_once_the_clicks_rest_and_applied_with_its_grace() {
    let mut daemon = Daemon::on_folders();
    let choose = daemon.choose();
    assert_eq!((choose.step, choose.title), ("", "Choose folders"));
    assert_eq!(choose.summary.text, "No changes");
    assert!(!choose.can_apply);
    daemon.act(Action::ApplyFolders);
    assert_eq!(daemon.asked, []);

    daemon.turn("photos");
    let news = daemon.choose().news;
    assert_eq!(news.value, "\u{2068}Photos\u{2069}, not checked");
    daemon.turn("work");
    let choose = daemon.choose();
    assert_eq!(choose.summary.text, "Working out the sizes…");
    assert!(choose.can_apply, "nobody has to wait for the sizes");
    assert_eq!(choose.news.serial, news.serial + 1);
    daemon.pass(CLICK);
    let weighed: Vec<&Call> = daemon
        .calls
        .iter()
        .filter(|call| matches!(call, Call::Weigh(..)))
        .collect();
    let choice = Selected {
        excluded: vec!["photos".to_owned(), "work".to_owned()],
        include: Vec::new(),
    };
    assert_eq!(
        weighed,
        [&Call::Weigh(id(1), Arc::new(choice.clone()), None)]
    );
    assert_eq!(
        daemon.choose().summary.text,
        "Removes 1 folder (1 GB) from this computer"
    );
    daemon.act(Action::ApplyFolders);
    daemon.act(Action::ApplyFolders);
    assert_eq!(daemon.asked.len(), 1, "once");
    assert_eq!(daemon.last(), &Call::Apply(id(1), Arc::new(choice), 8));
    assert!(daemon.choose().primary.busy);
    daemon.answer(applied(SelectionResult::Waiting));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Account);
    assert_eq!(view.toast.text, "Removing 1 folder from this computer");
    assert!(view.toast.stays);
    assert_eq!(view.toast.button.action, Some(Action::Undo));
}

#[test]
fn a_choice_that_removes_nothing_is_made_at_once() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.folders = Some(drive());
    daemon.excluded = vec!["photos".to_owned()];
    daemon.preview = Some(SelectionPreview {
        download_bytes: Some(1 << 30),
        ..removes(0)
    });
    daemon.act(Action::ChooseFolders);
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
    daemon.turn("photos");
    daemon.pass(CLICK);
    daemon.act(Action::ApplyFolders);
    assert!(matches!(daemon.last(), Call::Apply(_, _, 0)));
    daemon.answer(applied(SelectionResult::Applied));
    let view = daemon.view();
    assert_eq!(view.screen, Screen::Account);
    assert_eq!(view.toast.text, "Downloading 1 GB");
    assert!(!view.toast.stays);
}

/// The files may have come since the daemon was asked what goes.
#[test]
fn a_folder_left_out_from_now_on_can_always_be_taken_back() {
    let mut daemon = Daemon::on_folders();
    daemon.becomes(AccountState::Syncing);
    daemon.preview = Some(removes(0));
    daemon.turn("photos");
    daemon.pass(CLICK);
    assert_eq!(
        daemon.choose().summary.text,
        "Nothing on this computer has to change"
    );
    daemon.act(Action::ApplyFolders);
    assert!(matches!(daemon.last(), Call::Apply(_, _, 8)));
    daemon.answer(applied(SelectionResult::Waiting));
    let toast = daemon.view().toast;
    assert_eq!(toast.text, "Your folder choice takes effect in a moment");
    assert_eq!(toast.button.action, Some(Action::Undo));
}

/// More folders than one answer has: those not read yet are left out too.
#[test]
fn clear_takes_in_folders_that_are_not_read_yet() {
    let count = usize::try_from(tree::PAGE).unwrap() + 1;
    let many: Vec<_> = (0..count)
        .map(|n| folder(TOP, &format!("f{n:04}"), &format!("{n:04}"), false))
        .collect();
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.folders = Some(many.clone());
    daemon.preview = Some(removes(1));
    daemon.act(Action::ChooseFolders);
    daemon.folders = None;
    daemon.act(Action::ClearAll);
    let choose = daemon.choose();
    assert_eq!(
        choose.progress.text,
        "Loading all your folders to clear them…"
    );
    assert!(!choose.can_apply);
    assert_eq!(daemon.mark("f0000"), Some(Mark::Checked), "not in part");
    daemon.refuse(DaemonError::Failed(String::new()));
    let choose = daemon.choose();
    assert!(
        choose
            .note
            .text
            .starts_with("Couldn't load all the folders")
    );
    assert_eq!(choose.progress, Line::default());

    daemon.folders = Some(many);
    daemon.act(Action::ClearAll);
    let choose = daemon.choose();
    assert_eq!(choose.news.value, "No folder checked");
    assert_eq!(choose.note, Line::default());
    daemon.pass(CLICK);
    assert_eq!(last_weighed(&daemon).len(), count);
}

#[test]
fn one_timer_counts_the_seconds_however_often_the_daemon_speaks() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.folders = None;
    daemon.tree_problem = Some(TreeProblem::Throttled);
    daemon.retry_at = Some(NOW + 30);
    daemon.act(Action::ChooseFolders);
    let running = |daemon: &Daemon| {
        let effects = daemon.effects.iter();
        effects
            .filter(|effect| matches!(effect, Effect::Wait(Timer::Second, _)))
            .count()
    };
    assert_eq!(running(&daemon), 1);
    for _ in 0..3 {
        daemon.input(Input::TreeChanged(id(1)));
    }
    assert_eq!(running(&daemon), 1);
    daemon.pass(Duration::from_secs(1));
    assert_eq!(running(&daemon), 1, "and the next second");

    // Its timers end with the connection, and it counts again after it.
    daemon.effects.clear();
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(running(&daemon), 1);
}

/// The daemon ends the older question with an error when a newer one comes.
#[test]
fn only_the_newest_question_s_answer_counts() {
    let mut daemon = Daemon::on_folders();
    daemon.preview = None;
    daemon.turn("photos");
    daemon.pass(CLICK);
    let (first, _) = daemon.asked.pop().unwrap();
    daemon.turn("work");
    daemon.pass(CLICK);
    let (second, _) = daemon.asked.pop().unwrap();
    let ended = CallError::Refused(DaemonError::Failed("a newer preview".to_owned()));
    daemon.input(Input::Answered(first, Err(ended)));
    assert_eq!(daemon.choose().summary.text, "Working out the sizes…");
    daemon.input(Input::Answered(
        second,
        Ok(Reply::Preview(Box::new(removes(2)))),
    ));
    let text = daemon.choose().summary.text;
    assert!(text.starts_with("Removes 2 folders"), "{text}");
    // One that comes later still changes nothing.
    daemon.input(Input::Answered(
        first,
        Ok(Reply::Preview(Box::new(removes(7)))),
    ));
    assert_eq!(daemon.choose().summary.text, text);
}

#[test]
fn a_daemon_that_is_at_work_is_asked_again() {
    let mut daemon = Daemon::on_folders();
    daemon.preview = None;
    daemon.turn("photos");
    daemon.pass(CLICK);
    daemon.refuse(DaemonError::Busy(String::new()));
    assert_eq!(daemon.choose().summary.look, Look::Checking);
    daemon.preview = Some(removes(1));
    daemon.pass(Duration::from_secs(1));
    assert!(daemon.choose().summary.text.starts_with("Removes 1 folder"));

    // Applying says it, since the user waits for it, and offers to try once more.
    daemon.act(Action::ApplyFolders);
    daemon.refuse(DaemonError::Busy(String::new()));
    let choose = daemon.choose();
    assert!(choose.note.text.ends_with("Try again in a moment."));
    assert_eq!(choose.note_button.action, Some(Action::ApplyFolders));
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
    daemon.act(Action::ApplyFolders);
    assert!(matches!(daemon.last(), Call::Apply(..)));
    assert_eq!(daemon.choose().note, Line::default());
}

#[test]
fn a_folder_the_daemon_does_not_know_leaves_the_choice() {
    let mut daemon = Daemon::on_folders();
    daemon.turn("photos");
    daemon.turn("work");
    daemon.pass(CLICK);
    daemon.act(Action::ApplyFolders);
    let folders = daemon.folders.as_mut().unwrap();
    folders.retain(|(_, folder)| folder.id != "photos");
    daemon.refuse(DaemonError::UnknownFolder(String::new()));
    let choose = daemon.choose();
    assert!(
        choose
            .note
            .text
            .starts_with("A folder you changed isn't on OneDrive any more.")
    );
    assert!(!daemon.titles().contains(&"Photos".to_owned()));
    daemon.pass(CLICK);
    daemon.act(Action::ApplyFolders);
    let Call::Apply(_, choice, _) = daemon.last() else {
        panic!("it can be applied without it: {:?}", daemon.last());
    };
    assert_eq!(choice.excluded, ["work"]);
}

#[test]
fn what_stands_in_the_way_disables_apply_and_says_so() {
    for (state, result) in [
        (AccountState::FolderProblem, SelectionResult::FolderProblem),
        (AccountState::SafetyStop, SelectionResult::SafetyStop),
        (AccountState::SetupAgain, SelectionResult::SettingUp),
        (AccountState::DriveReplaced, SelectionResult::DriveReplaced),
    ] {
        // Known before, by the state of the account.
        let mut daemon = Daemon::on_folders();
        daemon.turn("photos");
        daemon.pass(CLICK);
        assert!(daemon.choose().can_apply);
        daemon.becomes(state);
        let choose = daemon.choose();
        assert!(!choose.can_apply, "{state:?}");
        assert_eq!(choose.note.look, Look::Error);
        daemon.becomes(AccountState::Paused);
        assert!(daemon.choose().can_apply, "that one only waits");

        // Learned from the answer.
        daemon.act(Action::ApplyFolders);
        daemon.answer(applied(result));
        assert_eq!(daemon.screen(), Screen::Choose);
        assert_eq!(daemon.choose().note, choose.note);
        assert_eq!(
            daemon.mark("photos"),
            Some(Mark::Unchecked),
            "nothing is lost"
        );
    }
}

#[test]
fn what_was_chosen_is_not_left_without_a_question() {
    let mut daemon = Daemon::on_folders();
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Account, "nothing was changed");

    for (leave, to) in [
        (Input::Act(Action::Back), Screen::Account),
        (Input::Act(Action::OpenSettings), Screen::Settings),
        (Input::Act(Action::OpenAbout), Screen::Settings),
        (Input::Act(Action::AddAccount), Screen::AddAccount),
    ] {
        let mut daemon = Daemon::on_folders();
        daemon.turn("photos");
        daemon.input(leave.clone());
        let dialog = daemon.dialog();
        assert_eq!(dialog.kind, DialogKind::Discard);
        assert_eq!(dialog.title, "Discard your folder changes?");
        daemon.act(Action::CloseDialog);
        assert_eq!(daemon.screen(), Screen::Choose);
        assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
        daemon.input(leave);
        daemon.act(Action::DiscardChoice);
        assert_eq!(daemon.screen(), to);
        assert_eq!(daemon.dialog().kind, DialogKind::None);
        assert!(
            !daemon
                .calls
                .iter()
                .any(|call| matches!(call, Call::Apply(..)))
        );
    }
}

#[test]
fn a_notification_waits_for_the_answer_about_the_choice() {
    let asks = |daemon: &mut Daemon| {
        daemon.page.set(RequestedPage {
            page: Some(ReportedPage::Settings),
            ..RequestedPage::default()
        });
        daemon.input(Input::PageRequested);
    };
    let mut daemon = Daemon::on_folders();
    daemon.turn("photos");
    asks(&mut daemon);
    assert_eq!(daemon.dialog().kind, DialogKind::Discard);
    daemon.act(Action::DiscardChoice);
    assert_eq!(daemon.screen(), Screen::Settings);

    let mut daemon = Daemon::on_folders();
    daemon.turn("photos");
    asks(&mut daemon);
    daemon.act(Action::CloseDialog);
    assert_eq!(daemon.screen(), Screen::Choose);
    daemon.act(Action::ClearAll);
    assert_eq!(
        daemon.dialog().kind,
        DialogKind::None,
        "it is not asked again"
    );
}

// ---- The folders come and change ---------------------------------------------------------------------

#[test]
fn slow_folders_say_so_and_late_ones_can_be_tried_again() {
    let mut daemon = Daemon::on_folders();
    daemon.folders = None;
    daemon.open("docs");
    assert_eq!(daemon.titles().len(), 4, "for a moment nothing is said");
    daemon.pass(CLICK);
    assert_eq!(daemon.titles()[2], "Loading…");
    daemon.pass(Duration::from_secs(10));
    let row = daemon.view().list_rows[2].clone();
    assert_eq!(
        (row.kind, row.title.as_str()),
        (RowKind::Failed, "Couldn't load this folder")
    );
    assert_eq!(
        daemon.mark("photos"),
        Some(Mark::Checked),
        "the rest is usable"
    );
    daemon.folders = Some(drive());
    daemon.input(Input::PressRow(row.key));
    assert_eq!(daemon.titles()[2..4], ["Letters", "Taxes"]);
}

/// The names show at once. The sizes come with a signal that has no other revision.
#[test]
fn the_question_about_the_choice_outlives_the_connection() {
    let mut daemon = Daemon::on_folders();
    daemon.turn("photos");
    daemon.page.set(RequestedPage {
        page: Some(ReportedPage::Settings),
        ..RequestedPage::default()
    });
    daemon.input(Input::PageRequested);
    assert_eq!(daemon.dialog().kind, DialogKind::Discard);

    // The page behind the question comes back, and the question with it: nothing waits in silence.
    daemon.input(Input::Disconnected);
    assert_eq!(daemon.screen(), Screen::Loading);
    daemon.connect();
    assert_eq!(daemon.screen(), Screen::Choose);
    assert_eq!(daemon.dialog().kind, DialogKind::Discard);
    daemon.act(Action::DiscardChoice);
    assert_eq!(daemon.screen(), Screen::Settings);
}

#[test]
fn sizes_that_come_later_are_asked_for_with_the_signal() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    let mut late = drive();
    for (_, folder) in &mut late {
        folder.contents = None;
    }
    daemon.folders = Some(late);
    daemon.act(Action::ChooseFolders);
    daemon.open("docs");
    let sizes = |daemon: &Daemon| -> Vec<String> {
        let rows = daemon.view().list_rows;
        rows.iter().skip(1).map(|row| row.figure.clone()).collect()
    };
    assert_eq!(sizes(&daemon), ["…"; 5]);
    daemon.folders = Some(drive());
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(sizes(&daemon), ["1 GB"; 5], "of every open folder");
}

/// A signal during a listing means "ask again after the reply": the reply may be of before it.
#[test]
fn a_signal_during_a_listing_makes_another_after_it() {
    let mut daemon = Daemon::on_folders();
    daemon.folders = None;
    daemon.revision = 2;
    daemon.input(Input::TreeChanged(id(1)));
    let answers = |daemon: &mut Daemon, folders: &[(String, RemoteSubfolder)]| {
        while let Some(place) = daemon
            .asked
            .iter()
            .position(|(_, call)| matches!(call, Call::Level(..)))
        {
            let (request, call) = daemon.asked.remove(place);
            let Call::Level(_, ask) = call else {
                unreachable!("it was looked for");
            };
            daemon.input(Input::Answered(request, Ok(level(&ask, folders, &[]))));
        }
    };
    let before = daemon.listed(TOP);
    // While it is under way: it is not cut short, and nothing else is asked yet.
    daemon.revision = 3;
    daemon.input(Input::TreeChanged(id(1)));
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.listed(TOP), before);
    answers(&mut daemon, &drive());
    assert_eq!(daemon.titles().len(), 4);
    let mut now = drive();
    now.push(folder(TOP, "new", "Zoo", false));
    daemon.folders = Some(now);
    daemon.pass(Duration::from_secs(2));
    assert_eq!(daemon.listed(TOP), before + 1, "one for both signals");
    assert_eq!(daemon.titles().last().unwrap(), "Zoo");
    daemon.pass(Duration::from_secs(2));
    assert_eq!(daemon.listed(TOP), before + 1, "and then no more");
}

#[test]
fn several_signals_close_together_make_one_new_listing() {
    let mut daemon = Daemon::on_folders();
    let before = daemon.listed(TOP);
    for revision in 2..9 {
        daemon.revision = revision;
        daemon.input(Input::TreeChanged(id(1)));
    }
    assert_eq!(daemon.listed(TOP), before + 1, "the first at once");
    daemon.pass(Duration::from_secs(2));
    assert_eq!(daemon.listed(TOP), before + 2, "one for all the others");
    daemon.pass(Duration::from_secs(2));
    assert_eq!(daemon.listed(TOP), before + 2);
}

#[test]
fn a_folder_with_another_name_keeps_its_choice() {
    let mut daemon = Daemon::on_folders();
    daemon.turn("photos");
    let folders = daemon.folders.as_mut().unwrap();
    folders[3].1.name = "Aunt's photos".to_owned();
    daemon.revision = 2;
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.titles()[1], "Aunt's photos");
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
}

#[test]
fn a_choice_made_elsewhere_is_told_and_can_be_taken() {
    let mut daemon = Daemon::on_folders();
    daemon.excluded = vec!["work".to_owned()];
    daemon.revision = 2;
    daemon.input(Input::TreeChanged(id(1)));
    assert_eq!(daemon.mark("work"), Some(Mark::Unchecked));
    assert_eq!(
        daemon.choose().note,
        Line::default(),
        "nothing was chosen here"
    );
    daemon.turn("photos");
    daemon.excluded = Vec::new();
    daemon.input(Input::TreeChanged(id(1)));
    let choose = daemon.choose();
    assert_eq!(choose.note.text, "The folders were changed somewhere else.");
    assert_eq!(
        daemon.mark("work"),
        Some(Mark::Unchecked),
        "the choice here stays"
    );
    daemon.act(Action::ShowStoredFolders);
    assert_eq!(daemon.mark("work"), Some(Mark::Checked));
    assert_eq!(daemon.mark("photos"), Some(Mark::Checked));
    assert_eq!(daemon.choose().note, Line::default());
}

#[test]
fn what_cannot_be_read_stands_in_place_of_the_tree() {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.folders = None;
    daemon.act(Action::ChooseFolders);
    let view = daemon.view();
    assert!(view.choose.place.loading && view.list_rows.is_empty());
    let selection = daemon
        .asked
        .iter()
        .position(|(_, call)| matches!(call, Call::Selection(_)))
        .unwrap();
    let (request, _) = daemon.asked.remove(selection);
    let refused = CallError::Refused(DaemonError::Failed("disk".to_owned()));
    daemon.input(Input::Answered(request, Err(refused)));
    let choose = daemon.choose();
    assert_eq!(choose.place.title, "Couldn't load your folders");
    assert_eq!(choose.details, "Asya Drive error: folder_choice\ndisk");
    daemon.act(Action::CopyDetails);
    assert_eq!(daemon.effects.last(), Some(&Effect::Copy(choose.details)));
    daemon.folders = Some(Vec::new());
    daemon.asked.clear();
    daemon.input(Input::Disconnected);
    daemon.connect();
    let view = daemon.view();
    assert_eq!(
        view.screen,
        Screen::Choose,
        "the page comes back with the daemon"
    );
    assert_eq!(view.choose.place.title, "Your OneDrive has no folders yet");
    assert!(view.list_rows.is_empty(), "nothing is under the sentence");
}

// ---- The 8 seconds ----------------------------------------------------------------------------------

#[test]
fn undo_takes_the_whole_choice_back() {
    let mut daemon = Daemon::leaves_out("photos");
    let serial = daemon.view().toast.serial;
    daemon.input(Input::ToastShown(serial));
    assert_eq!(
        daemon.view().toast.serial,
        serial,
        "it goes when the daemon says so"
    );
    daemon.act(Action::Undo);
    daemon.act(Action::Undo);
    assert_eq!(daemon.told(), [ChangeStep::Cancel]);
    assert!(daemon.view().toast.button.busy);
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.view().toast.text, "Nothing was changed.");
    // The signal says it once more.
    daemon.ends(ChangeResult::Cancelled);
    let toast = daemon.view().toast;
    assert_eq!(
        (toast.text.as_str(), toast.waiting),
        ("Nothing was changed.", false)
    );
    daemon.act(Action::ChooseFolders);
    assert_eq!(daemon.mark("photos"), Some(Mark::Checked));
}

#[test]
fn the_toast_goes_with_every_end_of_the_change() {
    for (result, text) in [
        (ChangeResult::Applied, ""),
        (ChangeResult::Cancelled, ""),
        (ChangeResult::Unknown, ""),
        (
            ChangeResult::Failed,
            "Your folder choice couldn't be saved. Nothing was removed.",
        ),
    ] {
        let mut daemon = Daemon::leaves_out("photos");
        daemon.ends(result);
        let toast = daemon.view().toast;
        assert_eq!(toast.text, text, "{result:?}");
        if result == ChangeResult::Failed {
            daemon.act(Action::ReviewChoice);
            assert_eq!(daemon.screen(), Screen::Choose);
            assert_eq!(daemon.view().toast.serial, 0);
        }
    }
    // Too late.
    let mut daemon = Daemon::leaves_out("photos");
    daemon.act(Action::Undo);
    daemon.refuse(DaemonError::UnknownChange(String::new()));
    daemon.ends(ChangeResult::Applied);
    assert!(
        daemon
            .view()
            .toast
            .text
            .starts_with("It was too late to undo")
    );
}

#[test]
fn an_end_that_comes_before_the_answer_counts() {
    let mut daemon = Daemon::on_folders();
    daemon.turn("photos");
    daemon.pass(CLICK);
    daemon.act(Action::ApplyFolders);
    daemon.ends(ChangeResult::Applied);
    daemon.answer(applied(SelectionResult::Waiting));
    let view = daemon.view();
    assert_eq!((view.screen, view.toast.serial), (Screen::Account, 0));
}

#[test]
fn somebody_at_the_toast_holds_the_change() {
    let mut daemon = Daemon::leaves_out("photos");
    let serial = daemon.view().toast.serial;
    daemon.input(Input::ToastHeld(serial, true));
    assert_eq!(
        daemon.last(),
        &Call::Change(CHANGE.to_owned(), ChangeStep::Hold)
    );
    // Gone and back before the daemon answered: it hears the last word only.
    daemon.input(Input::ToastHeld(serial, false));
    assert_eq!(daemon.told().len(), 1);
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.told(), [ChangeStep::Hold, ChangeStep::Release]);
    daemon.input(Input::ToastHeld(serial, true));
    daemon.input(Input::ToastHeld(serial, false));
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.told().len(), 2, "nothing is another by now");
    // Another toast's.
    daemon.input(Input::ToastHeld(serial + 1, true));
    assert_eq!(daemon.told().len(), 2);
}

#[test]
fn the_page_shows_a_choice_that_waits_and_another_replaces_it() {
    let mut daemon = Daemon::leaves_out("photos");
    let first = daemon.view().toast.serial;
    daemon.act(Action::ChooseFolders);
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
    assert!(!daemon.choose().can_apply, "it is what was applied");
    daemon.act(Action::Back);
    assert_eq!(daemon.screen(), Screen::Account, "without a question");
    assert_eq!(daemon.view().toast.serial, first);

    daemon.act(Action::ChooseFolders);
    daemon.turn("work");
    daemon.pass(CLICK);
    daemon.act(Action::ApplyFolders);
    assert!(matches!(daemon.last(), Call::Apply(_, choice, 8)
        if choice.excluded == ["photos", "work"]));
    let other = "0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d".to_owned();
    // The daemon ends the first when the second takes its place.
    daemon.ends(ChangeResult::Cancelled);
    daemon.answer(Ok(Reply::Applied(SelectionAnswer {
        result: SelectionResult::Waiting,
        change: Some(other.clone()),
    })));
    let toast = daemon.view().toast;
    assert!(toast.stays && toast.serial != first);
    assert!(!toast.waiting, "the first one is gone");
    daemon.act(Action::Undo);
    assert_eq!(daemon.last(), &Call::Change(other, ChangeStep::Cancel));
}

#[test]
fn the_window_s_end_and_quitting_make_the_change_first() {
    let mut daemon = Daemon::leaves_out("photos");
    daemon.input(Input::Closing);
    assert_eq!(daemon.told(), [ChangeStep::Commit]);
    assert!(daemon.machine.saving(), "the window waits for the answer");
    daemon.answer(Ok(Reply::Done));
    assert!(!daemon.machine.saving());

    let mut daemon = Daemon::leaves_out("photos");
    daemon.settings(tabs::GENERAL);
    daemon.act(Action::Quit);
    assert_eq!(daemon.told(), [ChangeStep::Commit]);
    assert!(!daemon.calls.contains(&Call::Quit));
    daemon.answer(Ok(Reply::Done));
    assert_eq!(daemon.last(), &Call::Quit);

    // Applied, and the window closed before the daemon answered.
    let mut daemon = Daemon::on_folders();
    daemon.turn("photos");
    daemon.pass(CLICK);
    daemon.act(Action::ApplyFolders);
    daemon.input(Input::Closing);
    assert!(daemon.machine.saving());
    daemon.answer(applied(SelectionResult::Waiting));
    assert_eq!(daemon.told(), [ChangeStep::Commit]);
}

#[test]
fn a_daemon_that_goes_away_leaves_nobody_in_the_dark() {
    let mut waits = Daemon::leaves_out("photos");
    let mut sent = Daemon::on_folders();
    sent.turn("photos");
    sent.pass(CLICK);
    sent.act(Action::ApplyFolders);
    for daemon in [&mut waits, &mut sent] {
        daemon.input(Input::Disconnected);
        daemon.asked.clear();
        daemon.connect();
        let toast = daemon.view().toast;
        assert_eq!(
            toast.text,
            "Asya Drive can't tell whether your folder choice was saved."
        );
        assert!(!toast.stays);
        daemon.act(Action::ReviewChoice);
        assert_eq!(daemon.screen(), Screen::Choose);
    }

    // One that was not sent stays on the page.
    let mut daemon = Daemon::on_folders();
    daemon.turn("photos");
    daemon.input(Input::Disconnected);
    daemon.connect();
    assert_eq!(daemon.screen(), Screen::Choose);
    assert_eq!(daemon.mark("photos"), Some(Mark::Unchecked));
    assert_eq!(daemon.view().toast.serial, 0);
}

#[test]
fn a_change_the_daemon_never_speaks_of_again_does_not_stay_for_ever() {
    let mut daemon = Daemon::leaves_out("photos");
    daemon.pass(Duration::from_secs(60));
    assert!(daemon.view().toast.stays, "it can be held that long");
    daemon.pass(Duration::from_secs(70));
    assert_eq!(daemon.view().toast.serial, 0);
}

// ---- Going on with a folder that lost its marker ------------------------------------------------------

fn unmarked() -> Daemon {
    let mut daemon = Daemon::syncing(AccountState::UpToDate);
    daemon.facts.folder_problem = Some(FolderProblem::Unmarked);
    daemon.becomes(AccountState::FolderProblem);
    daemon
}

fn holding(files: u64, more: bool) -> FolderCheck {
    FolderCheck {
        files: Some(files),
        more: Some(more),
        ..usable(FolderCheckResult::Holds)
    }
}

#[test]
fn going_on_with_a_folder_names_what_is_in_it_first() {
    let mut daemon = unmarked();
    daemon.act(Action::GoOnWithFolder);
    assert_eq!(daemon.last(), &Call::CountFolder(id(1), FOLDER.to_owned()));
    daemon.answer(Ok(Reply::Check(Box::new(holding(1204, false)))));
    let dialog = daemon.dialog();
    assert_eq!(dialog.title, "Go on with \u{2068}~/OneDrive\u{2069}?");
    assert!(
        dialog.body.starts_with("It holds 1,204 files now."),
        "{}",
        dialog.body
    );
    daemon.confirm();
    assert_eq!(daemon.last(), &Call::GoOnWithFolder(id(1), 1204, false));

    // It is another number by then: that one is asked about.
    daemon.answer(Ok(Reply::Setup(Box::new(SetupAnswer {
        check: Some(holding(100_000, true)),
        ..answer(SetupResult::Changed)
    }))));
    let dialog = daemon.dialog();
    assert!(
        dialog.body.contains("it holds more than 100,000 files now"),
        "{}",
        dialog.body
    );
    daemon.confirm();
    assert_eq!(daemon.last(), &Call::GoOnWithFolder(id(1), 100_000, true));
    daemon.facts.folder_problem = None;
    daemon.accounts[0].state = AccountState::Syncing;
    daemon.answer(Ok(Reply::Setup(Box::new(answer(SetupResult::Ok)))));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
}

#[test]
fn a_folder_that_was_emptied_meanwhile_is_not_gone_on_with() {
    let mut daemon = unmarked();
    daemon.act(Action::GoOnWithFolder);
    daemon.answer(Ok(Reply::Check(Box::new(usable(FolderCheckResult::Empty)))));
    assert_eq!(daemon.dialog().kind, DialogKind::None);
    assert!(
        !daemon
            .calls
            .iter()
            .any(|call| matches!(call, Call::GoOnWithFolder(..)))
    );
}
