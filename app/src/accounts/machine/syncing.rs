//! An account with a sync folder: what is read for its page, the changes that are shown calmly
//! (DESIGN §5.7), its folder in the file manager (§5.8), pausing, and the ways out when something
//! is wrong with the folder (§5.2, §5.6).
//!
//! None of these ways deletes a file: each merges the folder with the drive, or fills it again,
//! and the daemon repeats every check before it does.

use std::time::Duration;

use asya_drive_ipc::{
    DaemonError,
    types::{
        AccountState, AccountStatus, ActivityPage, AdoptResult, DriveAdoption, FolderCheck,
        FolderCheckResult, FolderProblem, IssueGroup, SetupResult, ShowResult, SyncIssues,
        SyncProgress, SyncRootStatus, TreeProblem,
    },
};

use super::{
    Account, Call, CallError, Chooses, Dialog, Effect, Machine, OTHER_VERSION, Offer, Page, Reply,
    Timer, message,
    on_demand::OnDemand,
    setup::{answer, failed},
};
use crate::accounts::{
    files, folders,
    format::Clock,
    issues, places,
    service::Service,
    states::{self, tilde},
    view::{Action, ActivityView, BannersView, Button, DialogView, FolderCard, TransfersView},
    words,
};

/// How long the states of an account that is well ([`is_calm`]) wait for each other, so none
/// flashes by.
const CALM: Duration = Duration::from_secs(1);
/// How long syncing lasts before the Transfers card takes the place of the others.
const TRANSFERS_AFTER: Duration = Duration::from_secs(3);
/// How long **Open folder** is busy at most.
const OPENING: Duration = Duration::from_secs(2);
/// How long **Check now** may take to change something before the rest is explained.
const REST_ANSWER: Duration = Duration::from_secs(3);

/// The entries of the account page's recent activity (DESIGN §5.1).
pub(super) const RECENT: u32 = 6;

/// What is known of an account's folder and its syncing.
#[derive(Debug, Clone, Default)]
pub(super) struct Syncing {
    pub(super) root: Option<SyncRootStatus>,
    pub(super) progress: Option<SyncProgress>,
    activity: Option<ActivityPage>,
    /// How many files do not sync, and why.
    pub(super) issues: Option<SyncIssues>,
    /// The last read of that failed.
    pub(super) issues_unread: bool,
    /// What stays on screen for [`CALM`] while the status goes between two such states.
    held: Option<AccountStatus>,
    /// Counts those changes, so a timer of an earlier one does nothing.
    change: u32,
    /// The Transfers card shows.
    transfers: bool,
    /// Counts the times the folder was asked to be opened.
    opened: u32,
    /// It is being opened, and the button is busy.
    opening: bool,
    /// How its files are kept, and what could not be opened.
    pub(super) on_demand: OnDemand,
}

/// A question about the folder of an account, or why it cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Repair {
    pub(super) account: String,
    pub(super) step: RepairStep,
    /// The number of this question; what is asked after it has another one.
    pub(super) question: u32,
    /// The user said yes, and the daemon works on it.
    pub(super) busy: bool,
    /// Whether the account syncs both ways, as it was when the question was asked: its words stay
    /// what the user reads.
    pub(super) two_way: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RepairStep {
    /// **Use this folder instead?**
    Use(Box<FolderCheck>),
    /// It cannot be used.
    Refused(Box<FolderCheck>),
    /// **Download again into …?**
    Download { emptied: bool },
    /// **Sync with the new {service}?**
    Adopt(DriveAdoption),
    /// The folder can't be taken for the new drive; the details.
    Stuck(String),
    /// **Sync this folder with the new …?**
    AdoptIn(Box<FolderCheck>),
    /// **Go on with …?**, with what was counted in it; `again` when it was asked with another number
    /// before.
    GoOn {
        check: Box<FolderCheck>,
        again: bool,
    },
    /// **Sync both ways?**
    BothWays,
    /// The daemon was busy and did nothing.
    Busy,
    /// Something failed; the details.
    Failed(String),
}

impl Syncing {
    /// The status can't be read: nothing is on its way to the screen any more.
    pub(super) fn forget_change(&mut self) {
        self.held = None;
        self.transfers = false;
        self.change = self.change.wrapping_add(1);
    }
}

/// Whether the state may be back in a moment: small changes sync on a metered network too.
fn is_calm(before: AccountState, after: AccountState) -> bool {
    matches!(
        (before, after),
        (
            AccountState::Syncing,
            AccountState::UpToDate | AccountState::Metered
        ) | (
            AccountState::UpToDate | AccountState::Metered,
            AccountState::Syncing
        )
    )
}

impl Account {
    /// The status on screen.
    pub(super) fn shown_status(&self) -> Option<&AccountStatus> {
        self.syncing.held.as_ref().or(self.status.as_ref())
    }

    /// How many files changed in two places and wait for a look.
    pub(super) fn conflicts(&self) -> u64 {
        self.status
            .as_ref()
            .and_then(|status| status.conflicts)
            .unwrap_or(0)
    }

    /// The state on screen.
    pub(super) fn shown_state(&self) -> AccountState {
        self.syncing
            .held
            .as_ref()
            .map_or(self.summary.state, |status| status.state)
    }

    /// Takes the state a list gave; between two that are [calm](is_calm), the status that
    /// follows brings it.
    pub(super) fn take_state(&self, state: AccountState) -> AccountState {
        if self.loaded && self.status.is_some() && is_calm(self.summary.state, state) {
            self.summary.state
        } else {
            state
        }
    }

    /// The path of its folder in a sentence.
    pub(super) fn place(&self, home: Option<&str>) -> String {
        self.folder_path().map_or_else(
            || Service::of(&self.summary).its_folder(&self.summary.name),
            |path| places::place(path, home),
        )
    }

    /// The path of its folder.
    pub(super) fn folder_path(&self) -> Option<&str> {
        self.details.as_ref()?.path.as_deref()
    }

    fn folder_problem(&self) -> Option<FolderProblem> {
        self.status.as_ref()?.folder_problem
    }
}

impl Machine {
    /// Reads what the page of an account with a folder shows besides its status.
    pub(super) fn read_syncing(&mut self, id: &str) {
        if self
            .account(id)
            .is_some_and(|account| account.summary.setup_finished)
        {
            self.read(Call::Folder(id.to_owned()));
            self.read(Call::Progress(id.to_owned()));
            self.read(Call::Activity(id.to_owned()));
            self.read(Call::Issues(id.to_owned()));
            self.follow_stops(id);
            self.read_files(id);
        }
    }

    /// A signal about `id` that `call` reads the news of, when they are on screen.
    pub(super) fn news(&mut self, id: String, call: fn(String) -> Call) {
        if self
            .account(&id)
            .is_some_and(|account| account.loaded && account.summary.setup_finished)
        {
            self.read(call(id));
        }
    }

    /// Takes in what one of these reads gave. One that failed leaves what was known: the status
    /// says what is wrong.
    pub(super) fn syncing_read(&mut self, id: &str, reply: Reply) {
        let Some(account) = self.account_mut(id) else {
            return;
        };
        match reply {
            Reply::Folder(root) => account.syncing.root = Some(root),
            Reply::Progress(progress) => account.syncing.progress = Some(progress),
            Reply::Activity(page) => account.syncing.activity = Some(page),
            _ => {}
        }
    }

    /// `status` is the account's now: it shows at once, except between two that are
    /// [calm](is_calm).
    pub(super) fn take_status(&mut self, id: &str, status: AccountStatus) {
        let Some(account) = self.account_mut(id) else {
            return;
        };
        let syncs = status.state == AccountState::Syncing;
        let before = account.status.replace(status);
        account.status_unread = None;
        let Some(before) = before else {
            // Seen for the first time: there is nothing on screen it could flash after.
            account.syncing.held = None;
            account.syncing.transfers = syncs;
            return;
        };
        let after = account.summary.state;
        if before.state == after {
            return;
        }
        account.syncing.change = account.syncing.change.wrapping_add(1);
        let change = account.syncing.change;
        if !is_calm(before.state, after) {
            account.syncing.held = None;
            if !syncs {
                account.syncing.transfers = false;
            }
        } else if account
            .syncing
            .held
            .as_ref()
            .is_some_and(|held| held.state == after)
        {
            // Back before it showed.
            account.syncing.held = None;
        } else {
            account.syncing.held = Some(before);
            self.effects
                .push(Effect::Wait(Timer::Calm(id.to_owned(), change), CALM));
        }
        if syncs {
            self.effects.push(Effect::Wait(
                Timer::Transfers(id.to_owned(), change),
                TRANSFERS_AFTER,
            ));
        }
    }

    pub(super) fn elapsed(&mut self, timer: Timer) {
        match timer {
            Timer::CheckFolder(typed) => self.typing_stopped(typed),
            Timer::Calm(id, change) => {
                if let Some(account) = self.account_mut(&id)
                    && account.syncing.change == change
                {
                    account.syncing.held = None;
                    if account.summary.state != AccountState::Syncing {
                        account.syncing.transfers = false;
                    }
                }
            }
            Timer::Transfers(id, change) => {
                if let Some(account) = self.account_mut(&id)
                    && account.syncing.change == change
                    && account.summary.state == AccountState::Syncing
                {
                    account.syncing.transfers = true;
                }
            }
            Timer::Opening(id, opened) => {
                if let Some(account) = self.account_mut(&id)
                    && account.syncing.opened == opened
                {
                    account.syncing.opening = false;
                }
            }
            Timer::Rest(id, retry_at) => self.explain_rest(&id, retry_at),
            Timer::Login(wait) => self.login_takes_long(wait),
            timer @ (Timer::SlowFolder(_) | Timer::LateFolder(_) | Timer::AskFolder(_)) => {
                self.folder_timer(&timer);
            }
            Timer::TreeRest => self.tree_rested(),
            Timer::Second => self.ticked(),
            Timer::Weigh(clicks) => self.weigh_now(clicks),
            Timer::Overdue(change) => self.change_overdue(&change),
            Timer::StopRest => self.look_at_answer(),
            Timer::Freeing(id, change) => self.ask_freed(&id, &change),
            Timer::FindAgain(waits) => self.find_later(waits),
            Timer::FindStart => self.look_for_start(),
        }
    }

    // ---- The folder in the file manager ---------------------------------------------------

    /// **Open folder** and Ctrl+O on the account's page.
    pub(super) fn open_current_folder(&mut self) {
        if self.on_account()
            && self.dialog.is_none()
            && let Some(id) = self.current.clone()
        {
            self.open_folder(&id);
        }
    }

    /// **Open** in Settings, too.
    pub(super) fn open_folder(&mut self, id: &str) {
        let Some(account) = self.account_mut(id) else {
            return;
        };
        if !account.summary.setup_finished || account.syncing.opening {
            return;
        }
        account.syncing.opening = true;
        account.syncing.opened = account.syncing.opened.wrapping_add(1);
        let timer = Timer::Opening(id.to_owned(), account.syncing.opened);
        self.call(Call::OpenFolder(id.to_owned()));
        self.effects.push(Effect::Wait(timer, OPENING));
    }

    /// An entry of the recent activity of `id` was chosen: its file is shown in its folder, or the files
    /// that stayed on the page of what does not sync. The
    /// numbers of the entries are the account's own, so nothing is shown of another one's.
    pub(super) fn show_file(&mut self, id: &str, entry: &str) {
        let Some(account) = self
            .account(id)
            .filter(|_| self.current.as_deref() == Some(id))
        else {
            return;
        };
        let entry = account
            .syncing
            .activity
            .iter()
            .flat_map(|page| &page.entries)
            .find(|known| known.id.to_string() == entry);
        let conflicts = account.conflicts();
        let Some(entry) = entry.filter(|_| self.page == Page::Account && self.dialog.is_none())
        else {
            return;
        };
        if states::leads_to_conflicts(entry, conflicts) {
            self.open_conflicts(id.to_owned());
            return;
        }
        let stayed = states::stayed(entry);
        let Some(path) = states::activity_path(entry) else {
            return;
        };
        if stayed {
            self.show_stayed(id.to_owned(), path);
        } else {
            self.show_path(id.to_owned(), path);
        }
    }

    /// The desktop was asked to show the folder, or the file at `file` in it.
    pub(super) fn folder_shown(
        &mut self,
        id: &str,
        file: Option<&str>,
        result: &Result<Reply, CallError>,
    ) {
        let home = self.home.clone();
        let Some(account) = self.account_mut(id) else {
            return;
        };
        if file.is_none() {
            account.syncing.opening = false;
        }
        let shown = match result {
            Ok(Reply::Shown(shown)) => *shown,
            Err(CallError::Lost) => return,
            // There is no folder any more, or no account: the page says so.
            Err(CallError::Refused(
                DaemonError::NoSyncRoot(_) | DaemonError::UnknownAccount(_),
            )) => {
                self.read_accounts();
                return;
            }
            Ok(_) | Err(_) => ShowResult::Failed,
        };
        let Some(root) = account.folder_path().map(ToOwned::to_owned) else {
            return;
        };
        // The folder to copy is the one the file is in.
        let folder = match file.and_then(|file| file.rsplit_once('/')) {
            Some((inside, _)) => format!("{root}/{inside}"),
            None => root.clone(),
        };
        let name = match file {
            Some(file) => file.rsplit('/').next().unwrap_or(file).to_owned(),
            None => tilde(&root, home.as_deref()),
        };
        if let Some((text, copies)) = states::not_shown(shown, &name, &folder, file.is_none()) {
            self.say(text, copies.map(Offer::Copy), None);
        }
    }

    // ---- Pausing and checking -------------------------------------------------------------

    pub(super) fn pause(&mut self, call: fn(String) -> Call) {
        if self.page != Page::Account || self.dialog.is_some() {
            return;
        }
        if let Some(id) = self.current.clone()
            && !self.calling(&call(id.clone()))
        {
            self.call(call(id));
        }
    }

    /// **Sync anyway**. It can't be taken back, so it is only for an account whose page offers it: a
    /// notification may have brought up another one just before the click.
    pub(super) fn sync_anyway(&mut self) {
        let offered = self
            .current
            .as_deref()
            .and_then(|id| self.account(id))
            .is_some_and(|account| account.shown_state() == AccountState::Metered);
        if offered {
            self.pause(Call::SyncAnyway);
        }
    }

    pub(super) fn paused(&mut self, id: &str, result: &Result<Reply, CallError>) {
        match result {
            // The daemon says so with a signal as well; the page need not wait for it.
            Ok(_) => self.read(Call::Status(id.to_owned())),
            Err(CallError::Lost) => {}
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::Refused);
                }
            }
            Err(CallError::Refused(DaemonError::Busy(_))) => {
                self.toast(words::STILL_WORKING.to_owned());
            }
            Err(_) => {
                self.toast(format!(
                    "Asya Drive couldn't change whether {} syncs. Try again.",
                    self.name(id)
                ));
                self.read_accounts();
                self.read(Call::Status(id.to_owned()));
            }
        }
    }

    /// **Check now** while Asya Drive rests on purpose: if that changes nothing, why is said.
    pub(super) fn follow_rest(&mut self, id: &str) {
        if let Some(retry_at) = self.rest(id) {
            self.effects.push(Effect::Wait(
                Timer::Rest(id.to_owned(), retry_at),
                REST_ANSWER,
            ));
        }
    }

    /// When the rest of `id` ends, if it rests.
    fn rest(&self, id: &str) -> Option<i64> {
        let status = self.account(id)?.status.as_ref()?;
        matches!(
            status.problem,
            Some(TreeProblem::ChangesUnreadable | TreeProblem::ListedTooOften)
        )
        .then_some(status.retry_at)
        .flatten()
    }

    fn explain_rest(&mut self, id: &str, retry_at: i64) {
        if self.rest(id) == Some(retry_at) && self.current.as_deref() == Some(id) {
            self.say(
                "Asya Drive checked a few minutes ago.".to_owned(),
                None,
                Some(retry_at),
            );
        }
    }

    // ---- The folder is not what it was ----------------------------------------------------

    /// The account on its page, when a question about its folder can be asked.
    fn repairs(&self) -> Option<String> {
        (self.page == Page::Account && self.dialog.is_none() && self.choosing.is_none())
            .then(|| self.current.clone())
            .flatten()
            .filter(|id| !self.repairing(id))
    }

    /// Whether the daemon works on the folder of `id`.
    pub(super) fn repairing(&self, id: &str) -> bool {
        self.calls.values().any(|call| match call {
            Call::LocateFolder(account, _)
            | Call::UseFolder(account, _)
            | Call::DownloadAgain(account)
            | Call::CountFolder(account, _)
            | Call::GoOnWithFolder(account, ..)
            | Call::PrepareAdopt(account)
            | Call::AdoptDrive(account, _)
            | Call::CheckForDrive(account, _)
            | Call::AdoptIn(account, _)
            | Call::SyncBothWays(account) => account == id,
            _ => false,
        })
    }

    /// **Locate folder…**, and **Choose another…** in the dialog that refused one.
    pub(super) fn find_folder(&mut self) {
        if let Some(Dialog::Folder(Repair {
            step: RepairStep::Refused(_) | RepairStep::Stuck(_),
            ..
        })) = &self.dialog
        {
            self.dialog = None;
        }
        if let Some(id) = self.repairs() {
            let from = self
                .account(&id)
                .and_then(Account::folder_path)
                .and_then(|path| path.rsplit_once('/'))
                .map(|(parent, _)| parent.to_owned())
                .filter(|parent| !parent.is_empty());
            self.choosing = Some(Chooses::Found(id));
            self.effects.push(Effect::ChooseFolder(from));
        }
    }

    /// **Use this folder…**: the one at the path of before.
    pub(super) fn use_folder_there(&mut self) {
        if let Some(id) = self.repairs()
            && let Some(path) = self
                .account(&id)
                .and_then(Account::folder_path)
                .map(ToOwned::to_owned)
        {
            self.locate(id, path);
        }
    }

    pub(super) fn locate(&mut self, id: String, path: String) {
        let Some(account) = self.account(&id) else {
            return;
        };
        // With another drive than the folder's, no folder is the one of before.
        let call = if account.summary.state == AccountState::DriveReplaced {
            Call::CheckForDrive(id, path)
        } else {
            Call::LocateFolder(id, path)
        };
        self.call(call);
    }

    pub(super) fn ask_download_again(&mut self) {
        if let Some(id) = self.repairs() {
            let emptied =
                self.account(&id).and_then(Account::folder_problem) == Some(FolderProblem::Emptied);
            self.ask_about_folder(&id, RepairStep::Download { emptied });
        }
    }

    /// **Go on with this folder…**: the daemon counts what is in it before the user agrees.
    pub(super) fn go_on_with_folder(&mut self) {
        if let Some(id) = self.repairs()
            && let Some(path) = self
                .account(&id)
                .and_then(Account::folder_path)
                .map(ToOwned::to_owned)
        {
            self.call(Call::CountFolder(id, path));
        }
    }

    /// What is in the folder that lost its marker.
    pub(super) fn folder_counted(&mut self, id: &str, result: Result<Reply, CallError>) {
        match result {
            Ok(Reply::Check(check)) if check.result == FolderCheckResult::Holds => {
                self.ask_about_folder(
                    id,
                    RepairStep::GoOn {
                        check,
                        again: false,
                    },
                );
            }
            // It was emptied meanwhile, or is gone: the page says which.
            Ok(Reply::Check(check))
                if matches!(
                    check.result,
                    FolderCheckResult::New | FolderCheckResult::Empty | FolderCheckResult::Unknown
                ) =>
            {
                self.read_all(id);
            }
            result => self.folder_located(id, result),
        }
    }

    /// **Sync both ways…** in the Folder card.
    pub(super) fn ask_both_ways(&mut self) {
        if let Some(id) = self.repairs()
            && self
                .account(&id)
                .and_then(|account| account.syncing.root.as_ref())
                .is_some_and(|root| !root.two_way)
        {
            self.ask_about_folder(&id, RepairStep::BothWays);
        }
    }

    pub(super) fn ask_adopt(&mut self) {
        if let Some(id) = self.repairs() {
            self.call(Call::PrepareAdopt(id));
        }
    }

    fn ask_about_folder(&mut self, id: &str, step: RepairStep) {
        // A dialog the user opened meanwhile keeps its place, and so does a page they went to:
        // the button is still there.
        let own = matches!(&self.dialog, Some(Dialog::Folder(repair)) if repair.account == id);
        let free = self.dialog.is_none()
            && self.page == Page::Account
            && self.current.as_deref() == Some(id);
        if own || free {
            // While it is not known, what changes more is said.
            let two_way = self
                .account(id)
                .and_then(|account| account.syncing.root.as_ref())
                .is_none_or(|root| root.two_way);
            // 0 is for the dialogs that ask about no folder.
            let question = self.next_question();
            self.dialog = Some(Dialog::Folder(Repair {
                account: id.to_owned(),
                step,
                question,
                busy: false,
                two_way,
            }));
        }
    }

    /// The action of the dialog, as an answer to `question`: another one that stands there by now
    /// was not read.
    pub(super) fn answer_folder(&mut self, question: u32) {
        let Some(Dialog::Folder(repair)) = &self.dialog else {
            return;
        };
        if repair.busy || repair.question != question {
            return;
        }
        let id = repair.account.clone();
        let call = match &repair.step {
            RepairStep::Use(check) => match &check.check_token {
                Some(token) => Call::UseFolder(id, token.clone()),
                None => return,
            },
            RepairStep::Download { .. } => Call::DownloadAgain(id),
            RepairStep::Adopt(adoption) => Call::AdoptDrive(id, adoption.drive_token.clone()),
            RepairStep::AdoptIn(check) => match &check.check_token {
                Some(token) => Call::AdoptIn(id, token.clone()),
                None => return,
            },
            RepairStep::GoOn { check, .. } => {
                Call::GoOnWithFolder(id, check.files.unwrap_or(0), check.more == Some(true))
            }
            RepairStep::BothWays => Call::SyncBothWays(id),
            RepairStep::Refused(_)
            | RepairStep::Stuck(_)
            | RepairStep::Busy
            | RepairStep::Failed(_) => return,
        };
        if self.call(call).is_some()
            && let Some(Dialog::Folder(repair)) = &mut self.dialog
        {
            repair.busy = true;
        }
    }

    /// Closes the dialog about the folder of `id`, if it shows.
    fn close_repair(&mut self, id: &str) {
        if matches!(&self.dialog, Some(Dialog::Folder(repair)) if repair.account == id) {
            self.dialog = None;
        }
    }

    /// Shows what a check of another folder for `id` found.
    pub(super) fn show_check(&mut self, id: &str, check: FolderCheck) {
        self.show_check_for(id, check, RepairStep::Use);
    }

    fn show_check_for(
        &mut self,
        id: &str,
        check: FolderCheck,
        ask: fn(Box<FolderCheck>) -> RepairStep,
    ) {
        let usable = check.check_token.is_some()
            && matches!(
                check.result,
                FolderCheckResult::New | FolderCheckResult::Empty | FolderCheckResult::Holds
            );
        let check = Box::new(check);
        self.ask_about_folder(
            id,
            if usable {
                ask(check)
            } else {
                RepairStep::Refused(check)
            },
        );
    }

    /// What a folder for the drive that replaced the account's is like.
    pub(super) fn checked_for_drive(&mut self, id: &str, result: Result<Reply, CallError>) {
        match result {
            Ok(Reply::Check(check)) => self.show_check_for(id, *check, RepairStep::AdoptIn),
            Ok(_) => self.repair_failed(id, CallError::Unsupported),
            Err(error) => self.repair_failed(id, error),
        }
    }

    /// How **Sync both ways** went.
    pub(super) fn both_ways_answered(&mut self, id: &str, result: Result<Reply, CallError>) {
        match result {
            Ok(_) => {
                self.close_repair(id);
                self.toast("Syncing both ways".to_owned());
                self.read_all(id);
            }
            Err(error) => self.repair_failed(id, error),
        }
    }

    pub(super) fn folder_located(&mut self, id: &str, result: Result<Reply, CallError>) {
        match result {
            Ok(Reply::Check(check)) if check.result == FolderCheckResult::Same => {
                let place = check.path.as_deref().map_or_else(
                    || self.its_folder(id),
                    |path| places::place(path, self.home.as_deref()),
                );
                self.toast(format!("Found {place}. Syncing again."));
                self.read_all(id);
            }
            Ok(Reply::Check(check)) => self.show_check(id, *check),
            Ok(_) => self.repair_failed(id, CallError::Unsupported),
            Err(error) => self.repair_failed(id, error),
        }
    }

    /// The daemon did not do what a way out asks for.
    fn repair_failed(&mut self, id: &str, error: CallError) {
        match error {
            CallError::Lost => {}
            CallError::Refused(DaemonError::NotAllowed(_)) => {
                self.close_repair(id);
                if self.dialog.is_none() {
                    self.dialog = Some(Dialog::Refused);
                }
            }
            // It is not in the state that offers this any more: its page says which it is.
            CallError::Refused(
                DaemonError::NoSyncRoot(_)
                | DaemonError::NotReplaced(_)
                | DaemonError::UnknownAccount(_),
            ) => {
                self.close_repair(id);
                self.read_accounts();
                self.read_all(id);
            }
            CallError::Refused(DaemonError::Busy(_)) => {
                self.ask_about_folder(id, RepairStep::Busy);
            }
            CallError::Refused(error) => {
                self.ask_about_folder(id, RepairStep::Failed(message(error)));
            }
            CallError::Unsupported => {
                self.ask_about_folder(id, RepairStep::Failed(OTHER_VERSION.to_owned()));
            }
        }
    }

    /// How **Use this folder**, **Download again** or **Go on with this folder** went.
    pub(super) fn folder_answered(&mut self, call: &Call, result: Result<Reply, CallError>) {
        let (Call::UseFolder(id, _)
        | Call::AdoptIn(id, _)
        | Call::DownloadAgain(id)
        | Call::GoOnWithFolder(id, ..)) = call
        else {
            return;
        };
        let answer = match result {
            Ok(Reply::Setup(answer)) => *answer,
            // The token is not the daemon's any more; the way out is still on the page.
            Err(CallError::Refused(DaemonError::UnknownCheck(_))) => answer(SetupResult::Changed),
            Ok(_) => failed(OTHER_VERSION.to_owned()),
            Err(error) => {
                self.repair_failed(id, error);
                return;
            }
        };
        match (answer.result, answer.check) {
            (SetupResult::Ok, _) => {
                self.close_repair(id);
                let place = self
                    .account(id)
                    .map(|account| account.place(self.home.as_deref()))
                    .unwrap_or_default();
                match call {
                    Call::DownloadAgain(_) => {
                        self.toast(format!("Your files are downloading to {place} again."));
                    }
                    Call::UseFolder(..) | Call::AdoptIn(..) => {
                        self.toast("Syncing with the folder you chose.".to_owned());
                    }
                    _ => {}
                }
                self.read_accounts();
                self.read_all(id);
            }
            (SetupResult::Changed, Some(check)) => match call {
                Call::AdoptIn(..) => self.show_check_for(id, check, RepairStep::AdoptIn),
                Call::GoOnWithFolder(..) if check.result == FolderCheckResult::Holds => {
                    let check = Box::new(check);
                    self.ask_about_folder(id, RepairStep::GoOn { check, again: true });
                }
                _ => self.show_check(id, check),
            },
            (SetupResult::Changed, None) | (SetupResult::NotOffered, _) => {
                self.close_repair(id);
                if answer.result == SetupResult::NotOffered {
                    self.toast(words::NOT_OFFERED.to_owned());
                }
                self.read_all(id);
            }
            (SetupResult::Failed | SetupResult::Unknown, _) => {
                let details = answer.details.unwrap_or_default();
                self.ask_about_folder(id, RepairStep::Failed(details));
                self.read_all(id);
            }
        }
    }

    pub(super) fn adoption_prepared(&mut self, id: &str, result: Result<Reply, CallError>) {
        match result {
            Ok(Reply::Adoption(adoption)) => {
                self.ask_about_folder(id, RepairStep::Adopt(adoption));
            }
            Ok(_) => self.repair_failed(id, CallError::Unsupported),
            Err(error) => self.adoption_failed(id, error),
        }
    }

    /// The new drive could not be taken. That the daemon failed here means that it does not take
    /// the folder for the one of before: it was moved, copied or restored.
    fn adoption_failed(&mut self, id: &str, error: CallError) {
        match error {
            CallError::Refused(DaemonError::Failed(details)) => {
                self.ask_about_folder(id, RepairStep::Stuck(details));
            }
            error => self.repair_failed(id, error),
        }
    }

    pub(super) fn drive_adopted(&mut self, id: &str, result: Result<Reply, CallError>) {
        match result {
            Ok(Reply::Adopted(result)) => {
                self.close_repair(id);
                if result == AdoptResult::Ok {
                    let service = self.service_of(id);
                    self.toast(format!("Syncing with the new {}", service.own));
                }
                self.read_all(id);
            }
            // The token is not the daemon's any more: the page offers it again.
            Err(CallError::Refused(DaemonError::UnknownCheck(_))) => {
                self.close_repair(id);
                self.read_all(id);
            }
            Ok(_) => self.repair_failed(id, CallError::Unsupported),
            Err(error) => self.adoption_failed(id, error),
        }
    }

    pub(super) fn repair_view(&self, repair: &Repair) -> DialogView {
        let home = self.home.as_deref();
        let account = self.account(&repair.account);
        let place = account
            .map(|account| account.place(home))
            .unwrap_or_default();
        let service = self.service_of(&repair.account);
        let two_way = repair.two_way;
        let mut view = match &repair.step {
            RepairStep::Use(check) => places::use_folder(check, service, two_way),
            RepairStep::Refused(check) => places::refused_folder(check, home, service),
            RepairStep::Download { emptied } => places::download_again(&place, *emptied, service),
            RepairStep::Adopt(adoption) => places::adopt_drive(adoption, &place, service, two_way),
            RepairStep::Stuck(details) => places::stuck(&place, service, details),
            RepairStep::AdoptIn(check) => places::adopt_in_folder(check, home, service, two_way),
            RepairStep::GoOn { check, again } => {
                places::go_on(check, &place, service, two_way, *again)
            }
            RepairStep::BothWays => places::ask_both_ways(&place, service),
            RepairStep::Busy => places::busy(service),
            RepairStep::Failed(details) => places::failed(details, service),
        };
        view.question = repair.question;
        if repair.busy {
            view.cancel.busy = true;
            view.primary.busy = true;
        }
        view
    }

    // ---- The cards ------------------------------------------------------------------------

    /// Whether `button` of the header of `account` waits for its work.
    pub(super) fn folder_button_busy(&self, account: &Account, button: &Button) -> bool {
        let id = || account.id().to_owned();
        match button.action {
            Some(Action::OpenFolder) => account.syncing.opening,
            Some(Action::Pause) => self.calling(&Call::Pause(id())),
            Some(Action::Resume) => self.calling(&Call::Resume(id())),
            Some(Action::SyncAnyway) => self.calling(&Call::SyncAnyway(id())),
            Some(Action::LocateFolder) => {
                self.choosing.as_ref() == Some(&Chooses::Found(id())) || self.repairing(&id())
            }
            Some(
                Action::UseFolder
                | Action::DownloadAgain
                | Action::GoOnWithFolder
                | Action::AdoptDrive,
            ) => self.repairing(&id()),
            _ => false,
        }
    }

    pub(super) fn folder_card(&self, account: &Account) -> FolderCard {
        match account.folder_path() {
            Some(path) if account.summary.setup_finished => FolderCard {
                leaving: folders::leaving(account.status.as_ref(), Service::of(&account.summary)),
                choose: Button::new("Choose folders", Action::ChooseFolders),
                here: files::card_line(account.files()),
                manage: if account.downloads_when_opened() {
                    Button::new("Manage", Action::ManageFiles)
                } else {
                    Button::default()
                },
                libraries: self.count_libraries(account),
                ..states::folder_card(
                    &tilde(path, self.home.as_deref()),
                    account.syncing.progress.as_ref(),
                    account.syncing.issues.as_ref(),
                    account.syncing.root.as_ref(),
                )
            },
            _ => FolderCard::default(),
        }
    }

    /// The banners; none while the header can't say how the account is.
    pub(super) fn banners_view(&self, account: &Account, clock: &dyn Clock) -> BannersView {
        if !account.summary.setup_finished
            || account.status_unread.is_some()
            || account.shown_status().is_none()
        {
            return BannersView::default();
        }
        let mut view = issues::banners(
            account.shown_state(),
            account.syncing.root.as_ref(),
            account.syncing.issues.as_ref(),
            account.conflicts(),
            account
                .status
                .as_ref()
                .and_then(|status| words::google::ends(status, clock)),
            Service::of(&account.summary),
            issues::OnDemand {
                worth_freeing: files::worth_freeing(account.files()),
                not_opened: self.not_opened_view(account, clock),
                has_page: account.downloads_when_opened(),
            },
        );
        // News and advice: what is in the way comes first, and there is room for two.
        if issues::goes_on(account.shown_state()) {
            if let Some((banner, link)) = self.read_only_news(account) {
                if view.rows.len() < 2 {
                    view.rows.push(banner);
                } else {
                    // Not dismissed before it was read.
                    view.also.push(Button::new(&link, Action::WhyReadOnly));
                }
            }
            if self.is_largest_of_many(account) && view.rows.len() < 2 {
                view.rows.push(super::super::libraries::very_many());
            }
        }
        for banner in &mut view.rows {
            let id = || account.id().to_owned();
            let busy = match banner.button.action {
                Some(Action::CheckNow) => self.calling(&Call::CheckNow(id())),
                Some(Action::DismissPhotos) => {
                    self.calling(&Call::DismissIssues(id(), IssueGroup::LivePhoto))
                }
                Some(Action::DismissReadOnly) => self.calling(&Call::DismissReadOnly(id())),
                Some(Action::DismissDocuments) => {
                    self.calling(&Call::DismissIssues(id(), IssueGroup::Documents))
                }
                _ => false,
            };
            if busy {
                banner.button = states::checking(std::mem::take(&mut banner.button)).busy(true);
            }
        }
        view
    }

    /// The Transfers card; empty while the other two show.
    pub(super) fn transfers_view(account: &Account) -> TransfersView {
        account
            .syncing
            .progress
            .as_ref()
            .filter(|progress| {
                // A file that was opened downloads in every state, paused too.
                account.syncing.transfers
                    || account.shown_state() != AccountState::Syncing
                        && progress
                            .transfers
                            .iter()
                            .any(|transfer| transfer.fetch.is_some())
            })
            .map(states::transfers)
            .unwrap_or_default()
    }

    pub(super) fn activity_view(account: &Account, clock: &dyn Clock) -> ActivityView {
        account
            .syncing
            .activity
            .as_ref()
            .filter(|_| account.summary.setup_finished)
            .map(|page| {
                states::activity(
                    &page.entries,
                    account.conflicts(),
                    Service::of(&account.summary),
                    clock,
                )
            })
            .unwrap_or_default()
    }

    /// Whether the page of an account says how long ago something was.
    pub(super) fn tells_time(account: &Account) -> bool {
        account
            .status
            .as_ref()
            .is_some_and(|status| status.last_sync.is_some())
            || account
                .syncing
                .activity
                .as_ref()
                .is_some_and(|page| !page.entries.is_empty())
    }
}
