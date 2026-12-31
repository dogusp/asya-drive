//! The Folder step (DESIGN §7.4): the one before the folders in adding an account, and what an account whose
//! setup was not finished goes on with.
//!
//! - **The field is the user's.** Rust puts a path into it when the daemon proposes one or the
//!   user chose one, never while they type.
//! - **One check at a time.** Typing asks for one a moment after it stops. An answer about
//!   another path than the one in the field changes nothing; the one in the field is checked
//!   next.
//! - **Only a checked folder starts.** The daemon's check gives a token, which finishing the setup
//!   sends back; a folder that changed meanwhile is shown as it is now.
//! - **Nothing here deletes a file.** Giving the setup up removes the account and its sign-in, no
//!   folder.

use std::{path::Path, time::Duration};

use asya_drive_ipc::{
    DaemonError,
    types::{
        AbsentFolder, AccountState, FilesMode, FolderCheck, FolderCheckResult, FolderRefusal,
        FolderTreeStatus, SetupAnswer, SetupResult, WhenOpened,
    },
};

use super::{
    Attempt, Call, CallError, Choice, Chooses, Dialog, Effect, List, Machine, OTHER_VERSION, Page,
    Purposes, Reply, SigningOut, Timer, message,
};
use crate::{
    accounts::{
        files,
        format::Clock,
        places,
        service::Service,
        states,
        view::{Action, Button, ChoiceView, FolderView, Line, Look, Once},
        words,
    },
    text::isolated,
};

/// How long after the last key a typed path is checked (`checkDelay` of DESIGN §3).
const CHECK_DELAY: Duration = Duration::from_millis(300);

/// What is known of the path in the field.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Checked {
    /// Nothing, and a check is due.
    Due,
    /// Nothing: no path is there.
    Empty,
    /// It is being checked, or will be once typing stops.
    Waiting,
    /// The daemon's answer.
    Done(Box<FolderCheck>),
}

/// The Folder step.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about the field or the setup, not a step of one state"
)]
pub(super) struct FolderStep {
    pub(super) account: String,
    /// The account had a folder, and its record was lost: it is never removed from here.
    pub(super) again: bool,
    /// The text the field was given last.
    given: Once<String>,
    /// The text in the field.
    text: String,
    /// The text is a path as the daemon or the chooser gave it, so it is not trimmed.
    exact: bool,
    /// The daemon's proposal came, or cannot.
    proposed: bool,
    checked: Checked,
    /// Counts what was typed, so only the last pause asks.
    typed: u32,
    /// The path in the field is to be checked once the check under way has answered.
    next: bool,
    /// The path was checked once more because the drive was listed whole: not again for that.
    sized: bool,
    /// Counts the answers about folders.
    pub(super) answers: u32,
    /// The setup is being finished.
    starting: bool,
    /// Finishing it failed: the details.
    failed: Option<String>,
    /// Finishing it did not begin: the daemon was busy.
    busy: bool,
    /// The next step shows, where folders are left out ([`super::choosing`]).
    pub(super) choosing: bool,
    /// Google's page for the API that is off was opened from the page before the step.
    pub(super) switched: bool,
    /// How the user wants files to be kept; `None` while they didn't say.
    wanted: Option<FilesMode>,
    /// The background service has files on demand: its last check said whether they work there.
    offered: bool,
    /// It chooses the folder for files that download when they are opened (macOS).
    by_system: bool,
    /// Files were to download when they are opened, or not, as the next step was opened.
    entered: bool,
}

impl FolderStep {
    fn new(account: String, again: bool) -> Self {
        Self {
            account,
            again,
            given: Once::default(),
            text: String::new(),
            exact: false,
            proposed: false,
            checked: Checked::Due,
            typed: 0,
            next: false,
            sized: false,
            answers: 0,
            starting: false,
            failed: None,
            busy: false,
            choosing: false,
            switched: false,
            wanted: None,
            offered: false,
            by_system: false,
            entered: false,
        }
    }

    /// Another page can stand before the step: the setup is a first one, and is not being finished.
    pub(super) const fn can_leave(&self) -> bool {
        !self.again && !self.starting
    }

    /// The setup is being finished.
    pub(super) const fn is_starting(&self) -> bool {
        self.starting
    }

    /// `text`, the number of a step, in a first setup.
    pub(super) const fn number(&self, text: &'static str) -> &'static str {
        if self.again { "" } else { text }
    }

    /// The folder was checked and can be used.
    pub(super) fn can_go_on(&self) -> bool {
        !self.starting && (self.system_folder() || self.check().is_some_and(places::usable))
    }

    /// Whether files can download when they are opened, in the folder that was checked.
    fn answer(&self) -> Option<&WhenOpened> {
        self.check()?.when_opened.as_ref()
    }

    /// How files are to be kept; `None` for a background service that keeps them all here.
    ///
    /// What the user chose holds wherever it can work, and comes back with a folder where it does.
    fn mode(&self) -> Option<FilesMode> {
        self.offered.then(|| {
            if self.answer().is_none_or(files::possible) {
                self.wanted.unwrap_or(FilesMode::WhenOpened)
            } else {
                FilesMode::Everything
            }
        })
    }

    /// The next step shows, for files that are kept as they are to be now.
    pub(super) fn go_to_folders(&mut self) {
        self.choosing = true;
        self.entered = self.when_opened();
    }

    /// Files are to download when they are opened.
    pub(super) fn when_opened(&self) -> bool {
        self.mode() == Some(FilesMode::WhenOpened)
    }

    /// The system chooses the folder for them, so none has to be named.
    fn system_folder(&self) -> bool {
        self.by_system && self.when_opened()
    }

    /// The command that installs what files on demand need.
    pub(super) fn files_command(&self) -> Option<&str> {
        self.answer()
            .filter(|answer| !files::possible(answer))?
            .command
            .as_deref()
    }

    /// What the check gave for a folder that can be used.
    pub(super) fn token(&self) -> Option<&str> {
        self.check()
            .filter(|check| places::usable(check))?
            .check_token
            .as_deref()
    }

    /// Something is in the folder already.
    pub(super) fn holds_files(&self) -> bool {
        !self.system_folder() && self.check().is_some_and(places::holds_files)
    }

    /// The folder, as it was checked.
    pub(super) fn place(&self) -> Option<&str> {
        self.check()
            .filter(|_| !self.system_folder())?
            .path
            .as_deref()
    }

    /// The drive's folders that are not in it, and whether there may be more; `None` when that cannot be
    /// told.
    pub(super) fn absent(&self) -> Option<(&[AbsentFolder], bool)> {
        let check = self
            .check()
            .filter(|check| places::usable(check) && !self.system_folder())?;
        let folders = check.absent_folders.as_deref()?;
        Some((folders, check.absent_more.unwrap_or(false)))
    }

    /// Its check does not count any more.
    pub(super) fn check_once_more(&mut self) {
        if !self.starting {
            self.checked = Checked::Due;
        }
    }

    /// Why finishing the setup did not work.
    pub(super) fn trouble(&self) -> Line {
        if self.failed.is_some() {
            Line::new(
                Look::Error,
                "Asya Drive couldn't finish the setup: something on this computer failed. Your files \
                 are as they were. Try again; if it happens again, copy the details and report the \
                 problem.",
            )
        } else if self.busy {
            Line::new(Look::Error, words::STILL_WORKING)
        } else {
            Line::default()
        }
    }

    /// The details of that.
    pub(super) fn failure(&self) -> String {
        self.failed
            .as_deref()
            .map(places::failure_details)
            .unwrap_or_default()
    }

    /// The path that is checked and used.
    fn path(&self) -> &str {
        if self.exact {
            &self.text
        } else {
            self.text.trim()
        }
    }

    fn give(&mut self, path: String) {
        self.text.clone_from(&path);
        self.given.send(path);
        self.exact = true;
        self.sized = false;
        self.checked = Checked::Due;
        self.failed = None;
        self.busy = false;
    }

    fn check(&self) -> Option<&FolderCheck> {
        match &self.checked {
            Checked::Done(check) => Some(check),
            _ => None,
        }
    }

    /// The folder can be used, and what only a drive that was listed whole can tell is not known: how
    /// much there is to download, or, when it is set up again, which folders are not there.
    fn waits_for_tree(&self, account: &str) -> bool {
        self.account == account
            && !self.starting
            && self
                .check()
                .is_some_and(|check| check.check_token.is_some() && self.lacks(check))
    }

    fn lacks(&self, check: &FolderCheck) -> bool {
        check.needed_bytes.is_none()
            || self.again && places::holds_files(check) && check.absent_folders.is_none()
    }

    fn was_checked(&mut self, check: Box<FolderCheck>) {
        self.answers = self.answers.wrapping_add(1);
        if let Some(answer) = &check.when_opened {
            self.offered = true;
            self.by_system = answer.folder_by_system == Some(true);
        } else if places::usable(&check) {
            self.offered = false;
        }
        self.checked = Checked::Done(check);
        // Files would be kept in another way than the next step says: this one shows it, with its reason.
        if self.when_opened() != self.entered {
            self.choosing = false;
        }
    }

    /// The daemon went away: its check, its token and what it was asked went with it. The text
    /// stays.
    pub(super) fn disconnected(&mut self) {
        // The page is drawn anew when the daemon is back, with what was typed.
        let text = self.text.clone();
        self.given.send(text);
        self.checked = Checked::Due;
        self.next = false;
        self.starting = false;
        self.failed = None;
        self.busy = false;
        // It may be another version when it is back.
        self.offered = false;
        if self.text.is_empty() {
            self.proposed = false;
        }
    }

    /// What **Show details** opens.
    pub(super) fn details(&self) -> String {
        match (&self.failed, self.check()) {
            (Some(details), _) => places::failure_details(details),
            (None, Some(check)) if check.result == FolderCheckResult::Failed => {
                places::check_details(check)
            }
            // Of the choice, whose own expander shows them.
            (None, Some(_)) => self
                .answer()
                .filter(|answer| !files::possible(answer))
                .and_then(|answer| answer.details.as_deref())
                .map(crate::text::details_from_outside)
                .unwrap_or_default(),
            (None, None) => String::new(),
        }
    }

    /// The command that would make the folder usable.
    pub(super) fn command(&self) -> Option<&str> {
        self.check()?.command.as_deref()
    }
}

impl Machine {
    /// **Continue setup** on the account's page.
    pub(super) fn continue_setup(&mut self) {
        if self.page != Page::Account || self.dialog.is_some() {
            return;
        }
        if let Some(id) = self.current.clone() {
            self.open_folder_step(id, false);
        }
    }

    /// Shows the Folder step of `account`; `from_settings` is where the flow goes back to.
    pub(super) fn open_folder_step(&mut self, account: String, from_settings: bool) {
        let Some(state) = self.account(&account).map(|known| known.summary.state) else {
            return;
        };
        self.attempt = None;
        self.typed.clear();
        self.forget_presses();
        self.unfold_owner(&account);
        self.current = Some(account.clone());
        self.page = Page::Folder { from_settings };
        self.folder = Some(FolderStep::new(account, state == AccountState::SetupAgain));
    }

    /// Whether the step waits for its account: it is being removed.
    fn leaving_folder_step(&self) -> bool {
        // A library can be gone from the list before the answer that says so.
        let dropped = self
            .folder
            .as_ref()
            .is_some_and(|step| self.calling(&Call::CancelLibrary(step.account.clone())));
        dropped || matches!(&self.dialog, Some(Dialog::SignOut(_)))
    }

    /// What follows from the step's state: a proposal to ask for, a path to check, or an account
    /// that is gone or was set up elsewhere.
    pub(super) fn settle_folder_step(&mut self) {
        let Some(step) = &self.folder else { return };
        let id = step.account.clone();
        let finished = match self.account(&id) {
            None => true,
            Some(account) => !step.again && account.summary.setup_finished,
        };
        if finished && !step.starting && !self.leaving_folder_step() {
            self.leave_flow();
            return;
        }
        // A folder that cannot be used after all is chosen again; what was left out stays.
        if let Some(step) = &mut self.folder
            && !step.system_folder()
            && step.check().is_some_and(|check| !places::usable(check))
        {
            step.choosing = false;
        }
        // The page before this one shows, or it is not known yet whether it has to.
        if self.needs_switch() || self.may_need_switch(&id) {
            return;
        }
        let Some(step) = &mut self.folder else { return };
        if step.checked != Checked::Due {
            return;
        }
        if !step.path().is_empty() {
            step.checked = Checked::Waiting;
            self.check_folder();
        } else if step.proposed {
            step.checked = Checked::Empty;
        } else {
            self.read(Call::ProposedFolder(id));
        }
    }

    /// Asks the daemon about the path in the field, now or once it has answered about another.
    fn check_folder(&mut self) {
        let checking = self
            .calls
            .values()
            .any(|call| matches!(call, Call::CheckFolder(..)));
        let Some(step) = &mut self.folder else { return };
        step.next = checking;
        if !checking {
            let call = Call::CheckFolder(step.account.clone(), step.path().to_owned());
            self.call(call);
        }
    }

    pub(super) fn folder_proposed(&mut self, id: &str, result: Result<Reply, CallError>) {
        let home = self.home.clone();
        let Some(step) = self.folder.as_mut().filter(|step| step.account == id) else {
            return;
        };
        match result {
            Ok(Reply::Path(path)) if step.text.is_empty() && !step.proposed => {
                step.give(states::tilde(&path, home.as_deref()));
            }
            Err(CallError::Refused(
                DaemonError::HasSyncRoot(_) | DaemonError::UnknownAccount(_),
            )) => {
                self.folder_step_is_old();
                return;
            }
            Err(CallError::Lost) => return,
            // The field stays empty; a path can be typed or chosen.
            _ => {}
        }
        step.proposed = true;
    }

    /// The text in the field changed.
    pub(super) fn type_folder(&mut self, text: String) {
        let Some(step) = &mut self.folder else { return };
        // The field also says so of the text it was given.
        if step.text == text || step.starting {
            return;
        }
        step.text = text;
        step.exact = false;
        step.proposed = true;
        step.failed = None;
        step.busy = false;
        step.next = false;
        step.sized = false;
        step.typed = step.typed.wrapping_add(1);
        if step.path().is_empty() {
            step.checked = Checked::Empty;
        } else {
            step.checked = Checked::Waiting;
            self.effects
                .push(Effect::Wait(Timer::CheckFolder(step.typed), CHECK_DELAY));
        }
    }

    pub(super) fn typing_stopped(&mut self, typed: u32) {
        let waits = self
            .folder
            .as_ref()
            .is_some_and(|step| step.typed == typed && step.checked == Checked::Waiting);
        if waits {
            self.check_folder();
        }
    }

    /// A click on one of the two ways to keep files.
    pub(super) fn keep_files_as(&mut self, files: FilesMode) {
        if self.dialog.is_some() || self.chooses() {
            return;
        }
        if let Some(step) = &mut self.folder
            && step.offered
            && !step.starting
            // The one that can't work stays unchosen.
            && (files == FilesMode::Everything || step.answer().is_none_or(files::possible))
        {
            step.wanted = Some(files);
        }
    }

    /// **Try again** under the field.
    pub(super) fn check_folder_again(&mut self) {
        if let Some(step) = &mut self.folder
            && !step.starting
            && matches!(step.checked, Checked::Done(_))
        {
            step.checked = Checked::Due;
            step.failed = None;
            step.busy = false;
        }
    }

    pub(super) fn folder_checked(
        &mut self,
        id: &str,
        path: &str,
        result: Result<Reply, CallError>,
    ) {
        let Some(step) = self.folder.as_mut().filter(|step| step.account == id) else {
            return;
        };
        let next = std::mem::take(&mut step.next);
        // The path in the field is another by now, or the setup is being finished with the
        // answer before.
        if step.path() != path || step.starting {
            if next {
                self.check_folder();
            }
            return;
        }
        let check = match result {
            Ok(Reply::Check(check)) => check,
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                step.checked = Checked::Empty;
                self.dialog = Some(Dialog::Refused);
                return;
            }
            Err(CallError::Refused(
                DaemonError::HasSyncRoot(_) | DaemonError::UnknownAccount(_),
            )) => {
                self.folder_step_is_old();
                return;
            }
            Err(CallError::Refused(DaemonError::InvalidArgument(_))) => {
                Box::new(FolderCheck::refused(FolderRefusal::UnusablePath))
            }
            Err(CallError::Refused(error)) => failed_check(message(error)),
            Ok(_) | Err(CallError::Unsupported) => failed_check(OTHER_VERSION.to_owned()),
            // The connection's page says it.
            Err(CallError::Lost) => return,
        };
        let missing = !step.sized && check.check_token.is_some() && step.lacks(&check);
        step.was_checked(check);
        if missing {
            // It may have been listed whole since the check.
            self.read(Call::Tree(id.to_owned()));
        }
    }

    /// `FolderTreeChanged`: the size of the drive may be known now, and which folders are not there.
    pub(super) fn tree_changed(&mut self, id: &str) {
        if let Some(step) = self.folder.as_mut().filter(|step| step.waits_for_tree(id)) {
            step.sized = false;
            self.read(Call::Tree(id.to_owned()));
        }
    }

    pub(super) fn tree_read(&mut self, id: &str, tree: &FolderTreeStatus) {
        if !tree.complete {
            return;
        }
        if let Some(step) = self
            .folder
            .as_mut()
            .filter(|step| step.waits_for_tree(id) && !step.sized)
        {
            step.sized = true;
            // What is on screen stays until the answer: only its space line changes.
            self.check_folder();
        }
    }

    /// **Choose…**.
    pub(super) fn choose_folder(&mut self) {
        let Some(step) = &self.folder else { return };
        if self.choosing.is_some() || step.starting || self.dialog.is_some() {
            return;
        }
        // The chooser opens where the folder in the field would be.
        let from = absolute(step.path(), self.home.as_deref())
            .and_then(|path| Path::new(&path).parent().map(Path::to_path_buf))
            .and_then(|path| path.to_str().map(ToOwned::to_owned));
        self.choosing = Some(Chooses::Setup);
        self.effects.push(Effect::ChooseFolder(from));
    }

    /// The desktop's folder chooser closed.
    pub(super) fn folder_chosen(&mut self, choice: Choice) {
        // The chooser of several files answers with `FilesChosen`, and stays open.
        if matches!(self.choosing, Some(Chooses::Files { .. })) {
            return;
        }
        let Some(purpose) = self.choosing.take() else {
            return;
        };
        match (purpose, choice) {
            (Chooses::Files { .. }, _) | (_, Choice::Cancelled) => {}
            (Chooses::Setup, Choice::Unavailable) => self.toast(
                "Asya Drive couldn't open your desktop's folder chooser. Type the path instead."
                    .to_owned(),
            ),
            (Chooses::Found(_) | Chooses::Place(_), Choice::Unavailable) => {
                self.toast("Asya Drive couldn't open your desktop's folder chooser.".to_owned());
            }
            (Chooses::Setup, Choice::Folder(path)) => {
                let home = self.home.clone();
                if let Some(step) = self.folder.as_mut().filter(|step| !step.starting) {
                    step.typed = step.typed.wrapping_add(1);
                    step.proposed = true;
                    step.give(states::tilde(&path, home.as_deref()));
                }
            }
            (Chooses::Setup, Choice::NotText) => {
                if let Some(step) = self.folder.as_mut().filter(|step| !step.starting) {
                    step.typed = step.typed.wrapping_add(1);
                    step.proposed = true;
                    step.give(String::new());
                    step.checked =
                        Checked::Done(Box::new(FolderCheck::refused(FolderRefusal::UnusablePath)));
                }
            }
            (Chooses::Place(id), Choice::Folder(path)) => self.place_chosen(&id, Some(path)),
            (Chooses::Place(id), Choice::NotText) => self.place_chosen(&id, None),
            (Chooses::Found(id), Choice::Folder(path)) => self.locate(id, path),
            (Chooses::Found(id), Choice::NotText) => {
                self.show_check(&id, FolderCheck::refused(FolderRefusal::UnusablePath));
            }
        }
    }

    /// **Start syncing**, on the page with the folders.
    pub(super) fn start_syncing(&mut self) {
        if self.dialog.is_some() {
            return;
        }
        let Some(excluded) = self.starts_without() else {
            return;
        };
        let Some(step) = &self.folder else { return };
        let id = step.account.clone();
        let call = match (step.mode(), step.token().map(ToOwned::to_owned)) {
            // The system chooses the folder: the one in the field is none of it.
            (Some(files), _) if step.system_folder() => {
                Call::FinishSetupAs(id, None, excluded, files)
            }
            (Some(files), Some(token)) => Call::FinishSetupAs(id, Some(token), excluded, files),
            (None, Some(token)) => Call::FinishSetup(id, token, excluded),
            (_, None) => return,
        };
        if self.call(call).is_some()
            && let Some(step) = &mut self.folder
        {
            step.starting = true;
            step.failed = None;
            step.busy = false;
            // What was said of the choice before would hide what comes of this.
            self.forget_note();
        }
    }

    /// How finishing the setup went; `files` is how they are kept, when the user could choose.
    pub(super) fn setup_finished(
        &mut self,
        id: &str,
        files: Option<FilesMode>,
        result: Result<Reply, CallError>,
    ) {
        // Nothing is said of the folder then: it is looked at again, and only one that cannot be used any
        // more leads back to its page.
        let forgot = matches!(
            &result,
            Err(CallError::Refused(DaemonError::UnknownCheck(_)))
        );
        let answer = match result {
            Ok(Reply::Setup(answer)) => *answer,
            Err(CallError::Lost) => return,
            // The token is not the daemon's any more: the folder is looked at again.
            Err(CallError::Refused(DaemonError::UnknownCheck(_))) => answer(SetupResult::Changed),
            Err(CallError::Refused(
                DaemonError::HasSyncRoot(_) | DaemonError::UnknownAccount(_),
            )) => answer(SetupResult::NotOffered),
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                if let Some(step) = self.folder.as_mut().filter(|step| step.account == id) {
                    step.starting = false;
                }
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::Refused);
                }
                return;
            }
            // It did not begin: the check still holds, and so does the button.
            Err(CallError::Refused(DaemonError::Busy(_))) => {
                if let Some(step) = self.folder.as_mut().filter(|step| step.account == id) {
                    step.starting = false;
                    step.busy = true;
                }
                return;
            }
            Err(CallError::Refused(error)) => failed(message(error)),
            Ok(_) | Err(CallError::Unsupported) => failed(OTHER_VERSION.to_owned()),
        };
        let step = self.folder.as_mut().filter(|step| step.account == id);
        match answer.result {
            SetupResult::Ok => {
                let path = step
                    .as_ref()
                    .and_then(|step| step.check())
                    .and_then(|check| check.path.clone());
                let here = step.is_some();
                let by_system = step.as_ref().is_some_and(|step| step.system_folder());
                let opened = files == Some(FilesMode::WhenOpened);
                self.set_up(id, path.as_deref(), here, opened.then_some(by_system));
            }
            SetupResult::Changed => {
                if let Some(step) = step {
                    step.starting = false;
                    // Its page shows what the folder is now; what was left out stays.
                    step.choosing &= forgot;
                    match answer.check {
                        Some(check) => step.was_checked(Box::new(check)),
                        None => step.checked = Checked::Due,
                    }
                    // This answer never says which folders are not there; another check does.
                    let asks = step.again && step.waits_for_tree(id);
                    if asks {
                        step.sized = false;
                        self.read(Call::Tree(id.to_owned()));
                    }
                }
            }
            SetupResult::NotOffered => {
                // The step of another account may be open by now, and stays.
                if step.is_some() {
                    self.toast(words::NOT_OFFERED.to_owned());
                    self.folder_step_is_old();
                } else {
                    self.read_accounts();
                }
            }
            SetupResult::Failed | SetupResult::Unknown => {
                if let Some(step) = step {
                    step.starting = false;
                    step.checked = Checked::Due;
                    step.failed = Some(answer.details.unwrap_or_default());
                }
                // It says whether something was done after all.
                self.read_accounts();
            }
        }
    }

    /// The account syncs from now on. `opened`: its files download when they are opened, and whether the system
    /// chose their folder.
    fn set_up(&mut self, id: &str, path: Option<&str>, here: bool, opened: Option<bool>) {
        if here {
            self.folder = None;
            self.page = Page::Account;
            self.current = Some(id.to_owned());
        }
        if let Some(account) = self.account_mut(id) {
            // The list that says so is on its way.
            account.summary.setup_finished = true;
            // The header of before would ask to finish the setup.
            account.status = None;
        }
        let place = path.map_or_else(
            || self.its_folder(id),
            |path| places::place(path, self.home.as_deref()),
        );
        let name = self.name(id);
        let whose = if self.is_library(id) { "Its" } else { "Your" };
        self.toast(opened.map_or_else(
            || format!("{name} is ready. {whose} files are downloading to {place}."),
            |by_system| files::set_up(&name, &place, by_system),
        ));
        self.read_accounts();
        self.read_all(id);
    }

    /// The account is not what the step is for any more: its page says what it is.
    fn folder_step_is_old(&mut self) {
        let Some(step) = &self.folder else { return };
        let id = step.account.clone();
        self.folder = None;
        self.page = Page::Account;
        self.read_accounts();
        self.read_all(&id);
    }

    /// **Cancel setup** and **Use another account**: the account and its sign-in are removed. It
    /// has no folder yet, so nothing is asked.
    pub(super) fn give_up_setup(&mut self, purpose: Leaves) {
        let Some(step) = &self.folder else { return };
        if step.starting || self.dialog.is_some() {
            return;
        }
        if step.again {
            // It had a folder. It stays, with its setup to be finished.
            if purpose == Leaves::Cancel {
                self.leave_flow();
            }
            return;
        }
        let id = step.account.clone();
        if self.is_library(&id) {
            self.drop_library(id, purpose != Leaves::Cancel);
            return;
        }
        let Some(row) = self.row(&id) else { return };
        let name = self.name(&id);
        let service = self.service_of(&id);
        self.dialog = Some(Dialog::SignOut(SigningOut {
            purpose,
            ..SigningOut::new(id, name, row, service)
        }));
        self.sign_out(false);
    }

    /// The account of the Folder step was removed.
    pub(super) fn setup_given_up(&mut self, purpose: Leaves) {
        let Page::Folder { from_settings } = self.page else {
            return;
        };
        self.folder = None;
        if let Leaves::Another { google } = purpose {
            self.page = Page::AddAccount { from_settings };
            // The same service: the page before it is one step back.
            self.attempt = Some(Attempt::new(if google {
                Purposes::AddGoogle
            } else {
                Purposes::Add
            }));
        } else {
            self.page = if from_settings && !self.accounts.is_empty() {
                Page::Settings
            } else {
                Page::Account
            };
            self.toast("Setup cancelled".to_owned());
        }
    }

    /// **Cancel setup**, or **Not now** when a setup is done again.
    pub(super) fn cancel_setup(&self, step: &FolderStep) -> Button {
        if step.again {
            return Button::new("Not now", Action::CancelSetup);
        }
        let leaving = self.calling(&Call::CancelLibrary(step.account.clone()))
            || matches!(&self.dialog, Some(Dialog::SignOut(out)) if out.purpose == Leaves::Cancel);
        Button::new("Cancel setup", Action::CancelSetup).busy(leaving)
    }

    #[expect(clippy::too_many_lines, reason = "one field after another")]
    pub(super) fn folder_view(&self, clock: &dyn Clock) -> FolderView {
        let Some(step) = &self.folder else {
            return FolderView::default();
        };
        let account = (self.list == List::Known)
            .then(|| self.account(&step.account))
            .flatten();
        let summary = account.map(|account| &account.summary);
        let service = summary.map_or(Service::UNKNOWN, Service::of);
        let leaving = match &self.dialog {
            Some(Dialog::SignOut(out)) => Some(out.purpose),
            _ => None,
        };
        let home = self.home.as_deref();
        let check = step.check();
        let failed = check.is_some_and(|check| check.result == FolderCheckResult::Failed);
        let command = step.command().map(crate::text::from_outside);
        let library = account.is_some_and(|account| account.library.is_some());
        let dropped = self.calling(&Call::CancelLibrary(step.account.clone()));
        let held = step.starting || leaving.is_some() || dropped;
        let opened = step.when_opened();
        let system = step.system_folder();
        FolderView {
            step: step.number(if library {
                "Step 1 of 2"
            } else {
                "Step 2 of 3"
            }),
            title: if library {
                "Where should the files of this library go?"
            } else {
                "Where should your files go?"
            },
            library: account
                .filter(|_| library)
                .map(|account| isolated(&account.summary.name))
                .unwrap_or_default(),
            initial: summary.map_or_else(String::new, |summary| {
                words::initial(&crate::text::from_outside(&summary.name))
            }),
            who: summary.map_or_else(String::new, |summary| {
                let email = isolated(&summary.email);
                if library {
                    format!("With {email}")
                } else {
                    format!("Signed in as {email}")
                }
            }),
            kind: summary
                .filter(|_| !library)
                .and_then(|summary| {
                    if self.has_several() {
                        words::service_and_kind(summary)
                    } else {
                        words::kind(summary).map(ToOwned::to_owned)
                    }
                })
                .unwrap_or_default(),
            path: step.given.clone(),
            notice: account
                .and_then(|account| account.status.as_ref())
                .and_then(|status| words::google::will_end(status, clock))
                .unwrap_or_default(),
            result: match (&step.checked, check) {
                // The field is not there.
                _ if system => Line::default(),
                (_, Some(check)) => places::result(check, home, opened, service),
                (Checked::Empty, _) => Line::default(),
                _ => Line::new(Look::Checking, "Checking…"),
            },
            space: check
                .filter(|_| !system)
                .map(|check| places::space(check, step.mode(), service))
                .unwrap_or_default(),
            files: step
                .mode()
                .map(|mode| {
                    files::choice(
                        step.answer(),
                        mode,
                        check.and_then(|check| check.needed_bytes),
                        held,
                    )
                })
                .map(|choice| ChoiceView {
                    // Known from the check of before while another folder is looked at.
                    system_folder: match (system, step.again) {
                        (false, _) => "",
                        (true, false) => files::SYSTEM_FOLDER,
                        (true, true) => files::SYSTEM_FOLDER_AGAIN,
                    },
                    ..choice
                })
                .unwrap_or_default(),
            retry: if failed || command.is_some() {
                Button::new("Try again", Action::CheckFolder)
            } else {
                Button::default()
            },
            command: command.unwrap_or_default(),
            trouble: step.trouble(),
            // Those of the choice stand under it.
            details: if failed || step.failed.is_some() {
                step.details()
            } else {
                String::new()
            },
            about: places::about(service, opened),
            note: places::both_ways(service),
            choosing: self.choosing == Some(Chooses::Setup),
            held,
            cancel: self.cancel_setup(step),
            another: if step.again || library && self.finding.is_none() {
                Button::default()
            } else if library {
                // To the page that found it, with what was typed.
                Button::new("Back", Action::UseAnotherAccount)
            } else {
                Button::new("Use another account", Action::UseAnotherAccount)
                    .busy(matches!(leaving, Some(Leaves::Another { .. })))
            },
            start: Button::new("Continue", Action::ToFolders),
            can_start: !held && step.can_go_on(),
        }
    }
}

/// Why an account is being removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Leaves {
    /// **Sign out** in Settings.
    SignOut,
    /// **Cancel setup** on the Folder step.
    Cancel,
    /// **Use another account** there, and whether it is one of Google's.
    Another { google: bool },
}

fn failed_check(details: String) -> Box<FolderCheck> {
    Box::new(FolderCheck {
        details: Some(details),
        ..FolderCheck::new(FolderCheckResult::Failed)
    })
}

/// An answer that says only `result`.
pub(super) fn answer(result: SetupResult) -> SetupAnswer {
    SetupAnswer {
        result,
        check: None,
        details: None,
    }
}

/// Something failed, as `details` say.
pub(super) fn failed(details: String) -> SetupAnswer {
    SetupAnswer {
        details: Some(details),
        ..answer(SetupResult::Failed)
    }
}

/// The full path of what the user typed; `None` when it is none.
fn absolute(text: &str, home: Option<&str>) -> Option<String> {
    match (text.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => Some(format!("{home}/{rest}")),
        _ => text.starts_with('/').then(|| text.to_owned()),
    }
}
