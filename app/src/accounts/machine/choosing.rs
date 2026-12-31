//! Choosing folders (DESIGN §7.5, §8, §19): the last step of the setup, the page an account has for it,
//! and the choice that can be taken back for 8 seconds afterwards (§4.5).
//!
//! - **The newest question counts.** Every click makes the question what the choice would do another
//!   one; the answer to an older one, an error too, changes nothing.
//! - **A choice is never lost in silence.** It goes with the page only when the user says so, stays when
//!   the daemon goes away, and what became of one that was sent is said, also that nobody can tell.
//! - **The daemon keeps the time.** The window says that somebody is at the toast, and takes it away when
//!   the daemon says that the change was made, taken back or failed.

use std::{
    collections::{BTreeSet, HashMap},
    sync::Arc,
    time::Duration,
};

use asya_drive_ipc::{
    DaemonError,
    types::{
        AccountKind, AlwaysKeptPage, ChangeOutcome, ChangeResult, ChangeStep, FolderTreeStatus,
        FolderTreeSummary, LibraryShortcut, PAGE_MAX, SelectionAnswer, SelectionResult,
        TreeProblem, UNDO_HOLD_LIMIT,
    },
};

use super::{
    Call, CallError, Decided, Dialog, Effect, FolderStep, Machine, OTHER_VERSION, Offer, Page,
    Reply, Said, Timer,
    libraries::MANY,
    message,
    on_demand::{FilesWish, LostFiles},
};
use crate::{
    accounts::{
        folders::{self, Absent, InPlace, Note, ShortcutTo, Weighed},
        format::Clock,
        libraries::{Here, VERY_MANY},
        service::Service,
        tree::{Sought, TOP, Tree, Turned, Way},
        view::{Action, Button, ChooseView, Line, ListRow, Look, Once, tabs},
    },
    text::{details_from_outside, from_outside, isolated},
};

/// How long after the last click the daemon is asked what the choice does.
const WEIGH_DELAY: Duration = Duration::from_millis(300);
/// How long nothing is said of a folder being read.
const QUIET: Duration = Duration::from_millis(300);
/// How long a folder is waited for before its row offers to try again. The call itself has longer: at
/// its end the whole window says that nobody answers.
pub(in crate::accounts) const PATIENCE: Duration = Duration::from_secs(10);
/// How long after a busy daemon it is asked again, and how often a countdown is drawn.
const SECOND: Duration = Duration::from_secs(1);
/// How often the open folders are read again at most.
const REST: Duration = Duration::from_secs(2);
/// How many seconds a choice that removes something can be taken back (`undoGrace` of DESIGN §3).
pub(super) const GRACE: u32 = 8;
/// When the daemon has to have said what became of a change.
const OVERDUE: Duration = SECOND.saturating_mul(UNDO_HOLD_LIMIT + 10);
const ALL_CHECKED: &str = "All folders checked";
const NONE_CHECKED: &str = "No folder checked";
/// How many ends of changes are kept until the answer that names them.
const EARLY: usize = 8;

/// Where the user wants to go from the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Goes {
    /// To the account's page.
    Back,
    /// To the page of this account.
    Account(String),
    /// To Settings.
    Settings,
    /// To Settings › About.
    About,
    /// To adding an account.
    AddAccount,
    /// To adding a library to this account.
    AddLibrary(String),
    /// To the library this shortcut leads to.
    Shortcut(Box<LibraryShortcut>),
    /// To the page a notification asked for.
    Requested,
}

/// The folder of a library its setup starts with: only that one is checked at first (DESIGN §22.5).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Start {
    folder: String,
    name: Option<String>,
    /// Where it is, one name per level, once the daemon said so.
    path: Option<Vec<String>>,
    stage: StartStage,
}

/// How far looking for it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartStage {
    Looking,
    Found,
    Gone,
    /// More folders are beside it than can be left out one by one.
    Crowded,
    /// It is there, and can't be chosen.
    Unusable,
}

/// In a setup, what is checked that nobody asked for: everything, until all of it could be unchecked once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Uncleared {
    /// It is unchecked as soon as the folders are known.
    Due,
    /// The same, but some could not be read.
    Stuck,
    /// There are too many at the top to leave all of them out.
    TooMany,
}

/// The folder a shortcut led to: the row of it gets the keyboard once it is there.
#[derive(Debug, Clone)]
struct Goal {
    folder: String,
    path: Option<Vec<String>>,
}

/// The folder tree on screen.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a fact of its own about what was asked and answered, not a step of one state"
)]
pub(super) struct Choosing {
    account: String,
    /// The account has no folder yet: it is the last step of the setup.
    setup: bool,
    tree: Tree,
    /// What is left out is known, so the boxes can show.
    known: bool,
    /// It was asked for since the daemon answers.
    begun: bool,
    /// The top level was asked for since then.
    loading: bool,
    status: Option<FolderTreeStatus>,
    summary: Option<FolderTreeSummary>,
    /// What the daemon said when the choice that holds could not be read.
    unread: Option<String>,
    weighed: Weighed,
    /// The question whose answer counts.
    asked: Option<u64>,
    /// Counts the choices, so only the last pause asks.
    clicks: u32,
    /// The token of the folder's check the question was asked with.
    token: Option<String>,
    /// The daemon did not know a folder of the choice: they are looked for.
    looking: bool,
    /// That was done for this choice, or its token renewed: it is not done twice.
    looked: bool,
    note: Option<Note>,
    /// The choice is on its way.
    applying: bool,
    /// The next answer to what is left out has this window's own choice in it.
    own: bool,
    /// The user turned a box: what is found out later about the folder doesn't change the choice.
    touched: bool,
    /// The folder of the setup the choice was begun for.
    place: Option<String>,
    /// The folders that are not in it, once the daemon said which.
    absent: Option<Absent>,
    /// The answer about the folder that was looked at last.
    answer: u32,
    /// The folders were read again a moment ago; whether they are to be once more.
    rests: Option<bool>,
    /// The rows, made when something changed.
    rows: Arc<Vec<ListRow>>,
    /// The paths of what is always kept, as far as they were read.
    kept: BTreeSet<String>,
    stale: bool,
    news: Once<String>,
    /// The shortcuts to libraries among the rows.
    shortcuts: Vec<LibraryShortcut>,
    /// Whether the setup starts with one folder is known.
    start_known: bool,
    start: Option<Start>,
    /// What is checked is not what was asked for, so nothing starts and no box turns.
    uncleared: Option<Uncleared>,
    /// The folder the page was opened for.
    goal: Option<Goal>,
    /// The key of its row.
    reached: Once<String>,
}

impl Choosing {
    fn new(account: String, setup: bool) -> Self {
        Self {
            account,
            setup,
            tree: Tree::default(),
            // In the setup nothing is left out at first.
            known: setup,
            begun: false,
            loading: false,
            status: None,
            summary: None,
            unread: None,
            weighed: Weighed::Asking,
            asked: None,
            clicks: 0,
            token: None,
            looking: false,
            looked: false,
            note: None,
            applying: false,
            own: false,
            touched: false,
            place: None,
            absent: None,
            answer: 0,
            rests: None,
            rows: Arc::default(),
            kept: BTreeSet::new(),
            stale: true,
            news: Once::default(),
            shortcuts: Vec::new(),
            start_known: false,
            start: None,
            uncleared: None,
            goal: None,
            reached: Once::default(),
        }
    }

    /// Whether the setup starts with one folder is not known yet, or what nobody asked for is still checked.
    fn waits_for_start(&self) -> bool {
        self.setup && !self.start_known || self.uncleared.is_some()
    }

    /// The drive was listed whole, and the folders were read since the daemon said so, or are about to be.
    fn is_listed(&self) -> bool {
        self.rests != Some(true) && self.status.as_ref().is_some_and(|status| status.complete)
    }

    /// The daemon went away. What was chosen stays; the rest is asked for again.
    fn disconnected(&mut self) {
        self.tree.disconnected();
        self.begun = false;
        self.loading = false;
        self.status = None;
        self.asked = None;
        self.token = None;
        self.looking = false;
        self.applying = false;
        self.rests = None;
        self.stale = true;
        if matches!(self.note, Some(Note::Busy | Note::Not(_))) {
            self.note = None;
        }
    }

    /// The folders left out, for the end of the setup.
    pub(super) fn excluded(&self) -> Vec<String> {
        self.tree.selected().excluded
    }

    /// What **Show details** opens.
    pub(super) fn details(&self) -> String {
        match (&self.note, &self.unread) {
            (Some(Note::Failed(details)), _) | (_, Some(details)) if !details.is_empty() => {
                details_from_outside(&format!("Asya Drive error: folder_choice\n{details}"))
            }
            _ => String::new(),
        }
    }

    /// The seconds until the service is asked again show.
    fn counts_down(&self) -> bool {
        !self.tree.is_known()
            && self.status.as_ref().is_some_and(|status| {
                status.retry_at.is_some() && status.problem == Some(TreeProblem::Throttled)
            })
    }
}

/// What a choice is about.
#[derive(Debug, Clone)]
pub(super) enum About {
    /// Which folders are on this computer.
    Folders(Box<Tree>),
    /// The versions of files that changed in two places.
    Conflicts(Decided),
    /// What of the files is on this computer.
    Files(FilesWish),
}

/// A choice the daemon makes in a moment, unless it is taken back.
#[derive(Debug, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "what the user wants of it and what the daemon was told are told apart"
)]
struct Waiting {
    account: String,
    change: String,
    /// Its toast.
    serial: u32,
    about: About,
    /// Somebody is at the toast.
    wanted: bool,
    /// The daemon was told so.
    held: bool,
    /// **Undo** was pressed.
    undoing: bool,
    /// It is to be made now: the window closes, or another change came.
    committed: bool,
}

/// The choices that were sent.
#[derive(Debug, Clone, Default)]
pub(super) struct Changes {
    waiting: Vec<Waiting>,
    /// The ends of changes whose ids have not arrived yet.
    early: Vec<(String, ChangeOutcome)>,
    /// The window closes: what waits is made at once.
    closing: bool,
    /// Asya Drive quits once they are made.
    pub(super) quits: bool,
}

impl Machine {
    // ---- Coming and going -----------------------------------------------------------------

    /// **Continue** on the Folder step.
    pub(super) fn go_to_folders(&mut self) {
        if self.dialog.is_some() {
            return;
        }
        let Some(step) = self.folder.as_mut().filter(|step| step.can_go_on()) else {
            return;
        };
        step.go_to_folders();
        let account = step.account.clone();
        let place = step.place().map(ToOwned::to_owned);
        match &mut self.choice {
            // The way back kept what was chosen.
            Some(choice) if choice.setup && choice.account == account => {
                if choice.place != place {
                    // What is not in the other folder says nothing of this one.
                    choice.place = place;
                    choice.absent = None;
                    choice.answer = 0;
                    choice.tree.not_here(&[], choice.touched);
                    choice.note = None;
                    choice.weighed = Weighed::Asking;
                    choice.asked = None;
                    choice.token = None;
                    choice.stale = true;
                } else if choice.note != Some(Note::Absent) {
                    choice.note = None;
                }
            }
            choice => {
                let mut new = Choosing::new(account, true);
                new.place = place;
                *choice = Some(new);
            }
        }
    }

    /// In the setup of an account that had a folder: the folders that are not in it start unchecked, or,
    /// when the user has chosen already, are offered to be.
    fn leave_out_absent(&mut self) {
        let (Some(choice), Some(step)) = (&mut self.choice, &self.folder) else {
            return;
        };
        if !choice.setup
            || choice.answer == step.answers
            || step.is_starting()
            || step.account != choice.account
            || step.place() != choice.place.as_deref()
        {
            return;
        }
        // Until the daemon can tell, what it said before holds.
        let Some((folders, more)) = step.absent() else {
            return;
        };
        choice.answer = step.answers;
        let news = choice.tree.not_here(folders, choice.touched);
        if let Some(absent) = &mut choice.absent
            && !news
        {
            absent.more = more;
            return;
        }
        choice.stale = true;
        let taken = choice.tree.leaves_out_stored();
        choice.absent = Some(Absent {
            count: folders.len(),
            more,
            taken: taken && !choice.touched,
        });
        if !taken {
            choice.note = Some(Note::Absent);
        } else if choice.note == Some(Note::Absent) {
            choice.note = None;
        }
        if !choice.touched {
            // The question of before was about everything.
            choice.weighed = Weighed::Asking;
            choice.asked = None;
            choice.token = None;
        }
    }

    /// What was said over the bar is not said any more.
    pub(super) fn forget_note(&mut self) {
        if let Some(choice) = &mut self.choice {
            choice.note = None;
        }
    }

    /// **Choose folders**.
    pub(super) fn choose_folders(&mut self) {
        let Some(id) = self.leads_on() else { return };
        // One that waits is what the user chose.
        let waiting = self.waiting_tree(&id).cloned();
        let mut choice = Choosing::new(id, false);
        if let Some(mut tree) = waiting {
            tree.disconnected();
            choice.tree = tree;
            choice.known = true;
        }
        let account = choice.account.clone();
        self.choice = Some(choice);
        self.page = Page::Choose;
        self.read_kept_marks(&account);
    }

    /// **Choose folders** in the toast on screen.
    pub(super) fn review_choice(&mut self) {
        let Some(Offer::Choose(id)) = self.toasts.front().and_then(|said| said.offer.clone())
        else {
            return;
        };
        if self.dialog.is_some() {
            return;
        }
        if self.page != Page::Choose || self.current.as_ref() != Some(&id) {
            self.choose_folders_of(&id);
            if self.page != Page::Choose {
                return;
            }
        }
        self.toasts.pop_front();
    }

    /// **Choose folders** beside an account in Settings.
    pub(super) fn choose_folders_of(&mut self, id: &str) {
        self.show_account(id);
        if self.page == Page::Account && self.current.as_deref() == Some(id) {
            self.choose_folders();
        }
    }

    /// Whether the folder tree is on screen.
    pub(super) fn chooses(&self) -> bool {
        self.choice.is_some()
            && match self.page {
                Page::Choose => true,
                Page::Folder { .. } => {
                    !self.needs_switch() && self.folder.as_ref().is_some_and(|step| step.choosing)
                }
                _ => false,
            }
    }

    /// Whether the page with the folders shows, with a choice that would be lost.
    pub(super) fn has_changed_folders(&self) -> bool {
        self.page == Page::Choose
            && self
                .choice
                .as_ref()
                .is_some_and(|choice| self.is_touched(choice))
    }

    /// The choice on screen is another one than the one that holds, or is about to.
    fn is_touched(&self, choice: &Choosing) -> bool {
        self.waiting_tree(&choice.account).map_or_else(
            || choice.tree.is_changed(),
            |tree| !choice.tree.chooses_as(tree),
        )
    }

    /// Whether the page keeps the user from going there: it asks first, or its choice is on its way.
    pub(super) fn keeps(&mut self, goes: Goes) -> bool {
        if self.page != Page::Choose {
            return false;
        }
        let Some(choice) = &self.choice else {
            return false;
        };
        if choice.applying {
            return true;
        }
        if !self.is_touched(choice) {
            return false;
        }
        self.dialog = Some(Dialog::Discard(goes));
        true
    }

    /// **Discard**: the page goes, and the user gets where they wanted.
    pub(super) fn discard_choice(&mut self) {
        let Some(Dialog::Discard(goes)) = &self.dialog else {
            return;
        };
        let goes = goes.clone();
        self.dialog = None;
        let account = self.choice.take().map(|choice| choice.account);
        self.page = Page::Account;
        match goes {
            // The page that was asked for opens by itself now.
            Goes::Back | Goes::Requested => {}
            Goes::Account(id) => self.show_account(&id),
            Goes::Settings => self.open_settings(tabs::GENERAL),
            Goes::About => self.open_settings(tabs::ABOUT),
            Goes::AddAccount => self.add_account(),
            Goes::AddLibrary(id) => self.add_library(&id),
            Goes::Shortcut(shortcut) => {
                if let Some(account) = account {
                    self.follow_shortcut(&account, &shortcut);
                }
            }
        }
    }

    /// Esc, Back and Cancel after the setup.
    pub(super) fn leave_choice(&mut self) {
        if !self.keeps(Goes::Back) {
            self.page = Page::Account;
        }
    }

    // ---- What follows ---------------------------------------------------------------------

    /// What is due for the page: its account may have left, folders are to be read, and the daemon
    /// asked what the choice does.
    pub(super) fn settle_choice(&mut self) {
        let Some(choice) = &self.choice else {
            if self.page == Page::Choose {
                self.page = Page::Account;
            }
            return;
        };
        let id = choice.account.clone();
        let stays = if choice.setup {
            self.folder.as_ref().is_some_and(|step| step.account == id)
        } else {
            self.page == Page::Choose
                && self.current.as_ref() == Some(&id)
                && self
                    .account(&id)
                    .is_some_and(|account| account.summary.setup_finished)
        };
        if !stays {
            self.choice = None;
            if self.page == Page::Choose {
                self.page = Page::Account;
            }
            if matches!(self.dialog, Some(Dialog::Discard(_))) {
                self.dialog = None;
            }
            return;
        }
        if !choice.begun {
            self.begin_choice(&id);
        }
        self.leave_out_absent();
        self.weigh_for_token();
        self.settle_start(&id);
        self.go_to_goal();
        self.read_folders();
        let service = self.service_of(&id);
        let shortcuts = self.shortcut_captions();
        if let Some(choice) = &mut self.choice
            && choice.stale
        {
            choice.stale = false;
            choice.rows = if choice.known {
                let mut rows = folders::rows(&choice.tree, service);
                folders::mark_kept(&mut rows, &choice.tree, &choice.kept);
                folders::mark_shortcuts(&mut rows, &shortcuts);
                Arc::new(rows)
            } else {
                Arc::default()
            };
        }
    }

    /// Asya Drive quits once no change is on its way any more.
    pub(super) fn settle_changes(&mut self) {
        if self.changes.quits && !self.sends_a_choice() {
            self.changes.quits = false;
            self.call(Call::Quit);
        }
    }

    /// What is always kept of `id` is read, for the captions of its folders.
    pub(super) fn read_kept_marks(&mut self, id: &str) {
        let shows = self.page == Page::Choose
            && self.choice.as_ref().is_some_and(|choice| {
                choice.account == id && !choice.setup && self.shows_only(choice)
            });
        if shows {
            self.read(Call::Kept(id.to_owned(), None, PAGE_MAX));
        }
    }

    /// A page of it came. One that failed leaves the captions as they are: they only remind.
    pub(super) fn kept_marks_read(&mut self, id: &str, after: Option<&str>, page: AlwaysKeptPage) {
        let Some(choice) = self
            .choice
            .as_mut()
            .filter(|choice| choice.account == id && !choice.setup)
        else {
            return;
        };
        if after.is_none() {
            choice.kept.clear();
        }
        let last = page.kept.last().map(|kept| kept.path.clone());
        choice
            .kept
            .extend(page.kept.into_iter().map(|kept| kept.path));
        choice.stale = true;
        // One that stays at the same place would go on for ever.
        if page.more
            && let Some(last) = last.filter(|last| after.is_none_or(|after| last.as_str() > after))
        {
            self.read(Call::Kept(id.to_owned(), Some(last), PAGE_MAX));
        }
    }

    fn begin_choice(&mut self, id: &str) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        choice.begun = true;
        let setup = choice.setup;
        let changed = choice.tree.is_changed();
        if !self.no_libraries
            && self.account(id).is_some_and(|account| {
                account.library.is_none()
                    && account.summary.kind == AccountKind::Work
                    && Service::of(&account.summary).is_onedrive
            })
        {
            self.read(Call::Shortcuts(id.to_owned()));
        }
        // The folders follow the answer: what changes after it is told of.
        self.read(Call::Tree(id.to_owned()));
        self.look_for_start();
        if !setup {
            self.read(Call::Selection(id.to_owned()));
            self.read(Call::Summary(id.to_owned()));
            if changed {
                self.weigh(WEIGH_DELAY);
            }
        }
    }

    // ---- Libraries (DESIGN §22) ------------------------------------------------------------

    /// The shortcuts to libraries in `id`'s drive are known.
    pub(super) fn shortcuts_of_tree(&mut self, id: &str, shortcuts: &[LibraryShortcut]) {
        if let Some(choice) = self.choice.as_mut().filter(|choice| choice.account == id) {
            choice.shortcuts = shortcuts.to_vec();
            choice.stale = true;
        }
    }

    /// The libraries are others by now.
    pub(super) fn arrange_shortcuts(&mut self) {
        if let Some(choice) = self
            .choice
            .as_mut()
            .filter(|choice| !choice.shortcuts.is_empty())
        {
            choice.stale = true;
        }
    }

    fn shortcut_captions(&self) -> Vec<(String, ShortcutTo)> {
        let Some(choice) = self.choice.as_ref().filter(|choice| choice.stale) else {
            return Vec::new();
        };
        choice
            .shortcuts
            .iter()
            .map(|shortcut| {
                let to = if choice.setup {
                    ShortcutTo::Later
                } else {
                    self.leads_to(shortcut)
                };
                (shortcut.item.clone(), to)
            })
            .collect()
    }

    /// Where a shortcut leads, outside a setup.
    pub(super) fn leads_to(&self, shortcut: &LibraryShortcut) -> ShortcutTo {
        match self.here(&shortcut.library) {
            Here::Added(path) => ShortcutTo::Here(path),
            Here::Adding => ShortcutTo::Adding,
            Here::No | Here::Unfinished | Here::Elsewhere(_) => ShortcutTo::Library,
        }
    }

    /// **Sync this library…** and **Show** in the row of a shortcut.
    /// `account` has the shortcut.
    pub(super) fn follow_shortcut(&mut self, account: &str, shortcut: &LibraryShortcut) {
        if matches!(self.here(&shortcut.library), Here::Added(_)) {
            if let Some(added) = &shortcut.library.added {
                let id = added.library.clone();
                self.choose_folders_of(&id);
                if self.page == Page::Choose
                    && let Some(choice) = self.choice.as_mut().filter(|choice| choice.account == id)
                {
                    choice.goal = Some(Goal {
                        folder: shortcut.folder.clone(),
                        path: None,
                    });
                    self.look_for_start();
                }
            }
        } else {
            self.take_shortcut(account, shortcut);
        }
    }

    /// What is due for the folder that a library's setup starts with.
    fn settle_start(&mut self, id: &str) {
        let Some(choice) = &self.choice else { return };
        if !choice.setup {
            return;
        }
        if !choice.start_known {
            // An account has none, and a setup that is done again keeps what was chosen.
            let again = self.folder.as_ref().is_some_and(|step| step.again);
            let starts = match self
                .account(id)
                .and_then(|account| account.library.as_ref())
            {
                Some(library) if !again => match &library.details {
                    Some(details) => details.starts_with.clone(),
                    // Not read yet, or not readable: that is said, and nothing starts.
                    None => return,
                },
                _ => None,
            };
            if let Some(choice) = &mut self.choice {
                choice.start_known = true;
                choice.uncleared = starts.is_some().then_some(Uncleared::Due);
                choice.start = starts.map(|starts| Start {
                    folder: starts.id,
                    name: starts.name,
                    path: None,
                    stage: StartStage::Looking,
                });
            }
            self.look_for_start();
        }
        self.uncheck_unasked();
    }

    /// It could not be read whether the setup starts with one folder.
    fn start_is_unread(&self, choice: &Choosing) -> bool {
        choice.setup
            && !choice.start_known
            && self
                .account(&choice.account)
                .and_then(|account| account.library.as_ref())
                .is_some_and(|library| library.details_read && library.details.is_none())
    }

    /// Asks where the folder is, while nobody said so.
    pub(super) fn look_for_start(&mut self) {
        let due = self.choice.as_ref().and_then(|choice| {
            let start = choice
                .start
                .as_ref()
                .filter(|start| start.stage == StartStage::Looking && start.path.is_none())
                .map(|start| &start.folder);
            let goal = choice
                .goal
                .as_ref()
                .filter(|goal| goal.path.is_none())
                .map(|goal| &goal.folder);
            Some(Call::FindFolder(
                choice.account.clone(),
                start.or(goal)?.clone(),
            ))
        });
        if let Some(call) = due
            && !self.calling(&call)
        {
            self.call(call);
        }
    }

    pub(super) fn folder_found(
        &mut self,
        id: &str,
        folder: &str,
        result: Result<Reply, CallError>,
    ) {
        let Some(choice) = self.choice.as_mut().filter(|choice| choice.account == id) else {
            return;
        };
        let complete = choice
            .status
            .as_ref()
            .is_some_and(|status| status.up_to_date);
        if let Some(goal) = choice
            .goal
            .as_mut()
            .filter(|goal| goal.folder == folder && goal.path.is_none())
        {
            match result {
                Err(CallError::Lost) => {}
                Ok(Reply::Folders(page)) => {
                    goal.path = Some(page.path);
                    self.go_to_goal();
                }
                Err(CallError::Refused(DaemonError::UnknownFolder(_))) if complete => {
                    choice.goal = None;
                }
                Ok(_) | Err(_) => self.effects.push(Effect::Wait(Timer::FindStart, SECOND)),
            }
            return;
        }
        let Some(start) = choice.start.as_mut().filter(|start| {
            start.stage == StartStage::Looking && start.folder == folder && start.path.is_none()
        }) else {
            return;
        };
        match result {
            Err(CallError::Lost) => {}
            Ok(Reply::Folders(page)) => {
                start.path = Some(page.path);
                self.uncheck_unasked();
            }
            // Nothing is missing in the listing, and it isn't in there.
            Err(CallError::Refused(DaemonError::UnknownFolder(_))) if complete => {
                self.start_is_gone();
            }
            Ok(_) | Err(_) => self.effects.push(Effect::Wait(Timer::FindStart, SECOND)),
        }
    }

    /// Unchecks everything that nobody asked for, and checks the folder to start with, once all of the folders around
    /// it are known. Until then, and whatever goes wrong on the way, **Start syncing** waits (DESIGN §22.5).
    fn uncheck_unasked(&mut self) {
        let Some(choice) = self.choice.as_mut().filter(|choice| {
            matches!(choice.uncleared, Some(Uncleared::Due | Uncleared::Stuck))
                && !choice.tree.is_waiting()
        }) else {
            return;
        };
        let path = match &choice.start {
            // Where it is has to be said first.
            Some(Start {
                stage: StartStage::Looking,
                path: None,
                ..
            }) => return,
            // The whole library was asked for.
            Some(Start {
                stage: StartStage::Looking,
                path: Some(path),
                ..
            }) if path.is_empty() => {
                choice.start = None;
                choice.uncleared = None;
                choice.stale = true;
                return;
            }
            Some(Start {
                stage: StartStage::Looking,
                path: Some(path),
                ..
            }) => path.clone(),
            // It is gone, or **Clear** was pressed and could not be done yet.
            _ => Vec::new(),
        };
        choice.stale = true;
        let way = choice.tree.way(&path);
        choice.uncleared = Some(if way == Way::Failed {
            Uncleared::Stuck
        } else {
            Uncleared::Due
        });
        // While the library is listed for the first time, folders that come later would come checked.
        if choice.start.is_some() && !choice.is_listed() {
            return;
        }
        match way {
            Way::Reading | Way::Failed => {}
            Way::Gone => self.start_is_gone(),
            Way::Read(id) => match choice.tree.select_none() {
                // The top level is there, so neither happens.
                Turned::Nothing | Turned::Waits => {}
                Turned::Done if path.is_empty() => self.cleared(Turned::Done),
                Turned::Done => self.check_start(&id),
                Turned::Full => {
                    choice.start = None;
                    self.cleared(Turned::Full);
                }
            },
        }
    }

    /// Everything is unchecked: the folder to start with is checked.
    fn check_start(&mut self, id: &str) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        let stage = match choice.tree.turn(id) {
            Turned::Done => StartStage::Found,
            // Still looked for: it is called again when what it waits for was read.
            Turned::Waits => return,
            Turned::Full => StartStage::Crowded,
            Turned::Nothing => StartStage::Unusable,
        };
        if let Some(start) = &mut choice.start {
            start.stage = stage;
        }
        choice.uncleared = None;
        choice.tree.keep_left_out();
        self.turned(Turned::Done, None);
    }

    /// The row of the folder a shortcut led to is looked for in the tree, which opens down to it.
    fn go_to_goal(&mut self) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        let Some(path) = choice.goal.as_ref().and_then(|goal| goal.path.clone()) else {
            return;
        };
        choice.stale = true;
        match choice.tree.seek(&path) {
            Sought::Reading => {}
            // It is the library itself, or not there any more.
            Sought::Gone => choice.goal = None,
            Sought::Found(id) => {
                choice.goal = None;
                choice.reached.send(folders::key(&id));
            }
        }
    }

    /// It is not in the library any more: nothing is to be checked, and the user chooses.
    fn start_is_gone(&mut self) {
        if let Some(choice) = &mut self.choice
            && let Some(start) = &mut choice.start
        {
            start.stage = StartStage::Gone;
            choice.stale = true;
            self.uncheck_unasked();
        }
    }

    /// What is said of it above the tree.
    fn start_line(choice: &Choosing) -> Option<Line> {
        let start = choice.start.as_ref()?;
        let name = start
            .name
            .as_deref()
            .or_else(|| start.path.as_ref()?.last().map(String::as_str))
            .map(isolated);
        let named = |other: &str| name.clone().unwrap_or_else(|| other.to_owned());
        Some(match start.stage {
            _ if choice.uncleared.is_some() => Line::new(
                Look::Checking,
                format!("Looking for {}…", named("the folder")),
            ),
            StartStage::Crowded => Line::new(
                Look::Warning,
                format!(
                    "More than 10,000 folders are beside {}, too many to leave them all out, so nothing is checked. \
                     Choose the folders you want.",
                    named("that folder")
                ),
            ),
            StartStage::Unusable => Line::new(
                Look::Warning,
                format!(
                    "{} can't be synced. Choose the folders you want.",
                    named("That folder")
                ),
            ),
            StartStage::Looking | StartStage::Found => Line::new(
                Look::Plain,
                format!(
                    "Only {} is checked, because that is where you came from. Check more if you need them.",
                    named("one folder")
                ),
            ),
            StartStage::Gone => Line::new(
                Look::Plain,
                format!(
                    "{} isn't in this library any more. Choose the folders you want.",
                    named("That folder")
                ),
            ),
        })
    }

    /// Whether what is checked, with the other libraries here, is more than Microsoft advises.
    fn is_very_many(&self, choice: &Choosing) -> bool {
        self.is_library(&choice.account)
            && choice.tree.checked_items().is_some_and(|items| {
                items.saturating_add(self.items_beside(&choice.account)) >= MANY
            })
    }

    /// Asks for the folders that are due.
    fn read_folders(&mut self) {
        loop {
            let running = self
                .calls
                .values()
                .filter(|call| matches!(call, Call::Level(..)))
                .count();
            let Some(choice) = self.choice.as_mut().filter(|choice| choice.loading) else {
                return;
            };
            let Some(ask) = choice.tree.next_ask(running) else {
                break;
            };
            let id = choice.account.clone();
            let request = self.call(Call::Level(id, ask.clone()));
            let Some(choice) = &mut self.choice else {
                return;
            };
            let Some(request) = request else {
                choice.tree.not_asked(ask);
                return;
            };
            if choice.tree.asked(&ask, request) {
                self.effects
                    .push(Effect::Wait(Timer::SlowFolder(ask.folder), QUIET));
            }
            self.effects
                .push(Effect::Wait(Timer::LateFolder(request), PATIENCE));
        }
        self.look_again();
    }

    /// Once the folders the choice is about were read again, what is gone goes from it.
    fn look_again(&mut self) {
        if let Some(choice) = &mut self.choice
            && choice.looking
            && !choice.tree.is_reading()
        {
            choice.looking = false;
            choice.looked = true;
            choice.stale = true;
            choice.tree.forget_lost();
            self.weigh(WEIGH_DELAY);
        }
    }

    // ---- The folders ------------------------------------------------------------------------

    /// The daemon said how far the tree is; `None` when it could not.
    pub(super) fn tree_status(&mut self, id: &str, status: Option<FolderTreeStatus>) {
        let Some(choice) = self.choice.as_mut().filter(|choice| choice.account == id) else {
            return;
        };
        let first = !std::mem::replace(&mut choice.loading, true);
        let before = choice.status.as_ref().map(|status| status.revision);
        let moved = status.as_ref().is_some_and(|status| {
            before.is_some_and(|before| before != status.revision)
                // Sizes come without another revision; and what is being listed now may be of before.
                || choice.tree.lacks_sizes()
                || choice.tree.is_reading()
        });
        if status.is_some() {
            choice.status = status;
        }
        if first {
            choice.tree.read_again();
        } else if moved {
            self.folders_moved();
        }
        self.count_down();
    }

    /// The folders are others by now: they are read again, not more often than every two seconds, and
    /// not before a listing under way has ended. That one is never cut short, or folders that keep
    /// changing would never be listed.
    fn folders_moved(&mut self) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        if let Some(again) = &mut choice.rests {
            *again = true;
            return;
        }
        let reading = choice.tree.is_reading();
        choice.rests = Some(reading);
        if !reading {
            choice.tree.read_again();
        }
        self.effects.push(Effect::Wait(Timer::TreeRest, REST));
        // What the choice does may be different now.
        if !reading && !self.waits_to_weigh() {
            self.ask_weight();
        }
    }

    /// The rest is over.
    pub(super) fn tree_rested(&mut self) {
        if let Some(choice) = &mut self.choice
            && choice.rests.take() == Some(true)
        {
            self.folders_moved();
        }
    }

    /// Draws the seconds until the service is asked again, while nothing else is there. One timer runs
    /// for all that is said meanwhile.
    fn count_down(&mut self) {
        if !self.ticks && self.choice.as_ref().is_some_and(Choosing::counts_down) {
            self.ticks = true;
            self.effects.push(Effect::Wait(Timer::Second, SECOND));
        }
    }

    /// A second is over.
    pub(super) fn ticked(&mut self) {
        self.ticks = false;
        self.count_down();
    }

    /// `FolderTreeChanged`: of the tree, how far it is, or the choice.
    pub(super) fn choice_changed(&mut self, id: &str) {
        let setup = match &self.choice {
            Some(choice) if choice.account == id => choice.setup,
            _ => return,
        };
        self.read(Call::Tree(id.to_owned()));
        if !setup {
            self.read(Call::Selection(id.to_owned()));
            self.read(Call::Summary(id.to_owned()));
        }
    }

    pub(super) fn selection_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        let Some(choice) = self
            .choice
            .as_mut()
            .filter(|choice| choice.account == id && !choice.setup)
        else {
            return;
        };
        match result {
            Ok(Reply::Selection(excluded)) => {
                choice.unread = None;
                choice.stale = true;
                let first = !std::mem::replace(&mut choice.known, true);
                let own = std::mem::take(&mut choice.own);
                let elsewhere = choice.tree.store(excluded);
                if first || own {
                    return;
                }
                if elsewhere {
                    choice.note = Some(Note::Elsewhere);
                } else if !choice.tree.is_changed() && choice.note == Some(Note::Elsewhere) {
                    choice.note = None;
                }
            }
            Ok(_) | Err(CallError::Lost) => {}
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                self.page = Page::Account;
                self.refused();
            }
            Err(CallError::Refused(DaemonError::UnknownAccount(_))) => self.read_accounts(),
            // Without it no box can be drawn; what was read before still holds.
            Err(error) => {
                if !choice.known {
                    choice.unread = Some(match error {
                        CallError::Refused(error) => message(error),
                        _ => OTHER_VERSION.to_owned(),
                    });
                }
            }
        }
    }

    pub(super) fn summary_read(&mut self, id: &str, summary: FolderTreeSummary) {
        if let Some(choice) = self.choice.as_mut().filter(|choice| choice.account == id) {
            choice.summary = Some(summary);
        }
    }

    pub(super) fn level_read(&mut self, id: &str, request: u64, result: Result<Reply, CallError>) {
        let Some(choice) = self.choice.as_mut().filter(|choice| choice.account == id) else {
            return;
        };
        choice.stale = true;
        match result {
            Ok(Reply::Folders(page)) => choice.tree.folders_read(request, *page),
            Ok(Reply::Others(page)) => choice.tree.others_read(request, page),
            Err(CallError::Lost) => return,
            Err(CallError::Refused(
                ref error @ (DaemonError::Busy(_) | DaemonError::TreeNotReady(_)),
            )) => {
                let nothing_yet = matches!(error, DaemonError::TreeNotReady(_));
                if let Some(folder) = choice.tree.was_busy(request, nothing_yet) {
                    self.effects
                        .push(Effect::Wait(Timer::AskFolder(folder), SECOND));
                }
                return;
            }
            Err(CallError::Refused(DaemonError::UnknownFolder(_))) => choice.tree.is_gone(request),
            Err(CallError::Refused(DaemonError::UnknownAccount(_))) => {
                self.read_accounts();
                return;
            }
            Ok(_) | Err(_) => {
                choice.tree.failed(request);
            }
        }
        self.turn_waiting();
    }

    /// A folder has been awaited for a moment, or too long; or it is time to ask for it again.
    pub(super) fn folder_timer(&mut self, timer: &Timer) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        choice.stale = true;
        match timer {
            Timer::SlowFolder(folder) => {
                choice.tree.is_slow(folder);
            }
            Timer::LateFolder(request) => {
                if choice.tree.failed(*request) {
                    self.turn_waiting();
                }
            }
            Timer::AskFolder(folder) => choice.tree.ask_again(folder),
            _ => {}
        }
    }

    // ---- The choice -------------------------------------------------------------------------

    /// Whether a box can be turned.
    fn can_choose(&self) -> bool {
        self.chooses()
            && self.dialog.is_none()
            && self
                .choice
                .as_ref()
                .is_some_and(|choice| choice.known && !self.choice_is_held(choice))
    }

    /// The choice is on its way, or the setup is being finished or given up.
    fn choice_is_held(&self, choice: &Choosing) -> bool {
        choice.applying
            || choice.setup
                && (matches!(self.dialog, Some(Dialog::SignOut(_)))
                    || self.calling(&Call::CancelLibrary(choice.account.clone()))
                    || self.folder.as_ref().is_none_or(FolderStep::is_starting))
    }

    /// Whether **Select all** and **Clear** do something: not in the moment before it is known whether a library
    /// starts with one folder, unless that can't be read.
    fn can_choose_all(&self, choice: &Choosing) -> bool {
        !choice.setup || choice.start_known || self.start_is_unread(choice)
    }

    /// A click on the box of the row with this key.
    pub(super) fn turn_row(&mut self, key: &str) {
        if self.can_choose()
            && let Some(id) = folders::id(key)
            && let Some(choice) = &mut self.choice
            && !choice.waits_for_start()
        {
            // Who works in the tree is not taken elsewhere.
            choice.goal = None;
            let turned = choice.tree.turn(id);
            self.turned(turned, Some(id));
        }
    }

    /// What a box waited for may be there.
    fn turn_waiting(&mut self) {
        let Some(choice) = self
            .choice
            .as_mut()
            .filter(|choice| choice.tree.is_waiting())
        else {
            return;
        };
        let clears = choice.tree.is_clearing();
        match choice.tree.turn_waiting() {
            Some(turned) => {
                if clears && turned == Turned::Done {
                    choice.news.send(NONE_CHECKED.to_owned());
                }
                if clears {
                    self.cleared(turned);
                } else {
                    self.turned(turned, None);
                }
            }
            // It is done later, and what is in the way is said.
            None if choice.uncleared.is_some() => {}
            None => choice.note = Some(Note::Beside),
        }
    }

    fn turned(&mut self, turned: Turned, id: Option<&str>) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        choice.stale = true;
        // What was said of the choice before does not hold for this one.
        if !matches!(choice.note, Some(Note::Elsewhere | Note::Absent)) && turned != Turned::Nothing
        {
            choice.note = None;
        }
        match turned {
            Turned::Nothing | Turned::Waits => return,
            Turned::Full => {
                choice.note = Some(Note::Full);
                return;
            }
            Turned::Done => {}
        }
        choice.looked = false;
        choice.touched = true;
        if choice.note == Some(Note::Absent) && choice.tree.leaves_out_stored() {
            choice.note = None;
        }
        if let Some(id) = id
            && let Some(node) = choice.tree.node(id)
        {
            let state = folders::said(choice.tree.mark_of(id));
            choice
                .news
                .send(format!("{}, {state}", isolated(&node.name)));
        }
        self.weigh(WEIGH_DELAY);
    }

    /// **Select all** and **Clear**.
    pub(super) fn choose_all(&mut self, all: bool) {
        if !self.can_choose()
            || !self
                .choice
                .as_ref()
                .is_some_and(|choice| self.can_choose_all(choice))
        {
            return;
        }
        let Some(choice) = &mut self.choice else {
            return;
        };
        // Who wants all or nothing waits for no folder.
        choice.start = None;
        choice.start_known = true;
        // Who presses Clear doesn't get everything because it could not be done.
        choice.uncleared = (choice.setup && !all).then_some(Uncleared::Due);
        let turned = if all {
            choice.tree.select_all();
            Turned::Done
        } else {
            choice.tree.select_none()
        };
        if turned == Turned::Done {
            choice
                .news
                .send(if all { ALL_CHECKED } else { NONE_CHECKED }.to_owned());
        }
        if all {
            self.turned(turned, None);
        } else {
            self.cleared(turned);
        }
    }

    /// What became of leaving out every folder. Where that is not possible everything is still checked, and a setup
    /// doesn't start with it before the user has chosen.
    fn cleared(&mut self, turned: Turned) {
        self.turned(turned, None);
        let Some(choice) = &mut self.choice else {
            return;
        };
        match turned {
            Turned::Done => choice.uncleared = None,
            Turned::Full if choice.setup => {
                choice.uncleared = Some(Uncleared::TooMany);
                choice.note = None;
            }
            Turned::Full => choice.note = Some(Note::FullTop),
            Turned::Nothing | Turned::Waits => {}
        }
    }

    /// **Show them**: the folders as they were chosen somewhere else. In the setup, **Uncheck them**:
    /// those that are not on this computer, beside what the user left out.
    pub(super) fn show_stored(&mut self) {
        if !self.can_choose() {
            return;
        }
        let Some(choice) = &mut self.choice else {
            return;
        };
        choice.note = None;
        choice.stale = true;
        choice.touched = true;
        if choice.setup {
            if choice.tree.leave_out_stored() == Turned::Full {
                choice.note = Some(Note::Full);
                return;
            }
            if let Some(absent) = &mut choice.absent {
                absent.taken = true;
            }
        } else {
            choice.tree.restore();
        }
        self.weigh(WEIGH_DELAY);
    }

    /// A row was opened or closed.
    pub(super) fn open_folder_row(&mut self, key: &str) {
        if let Some(choice) = &mut self.choice {
            if let Some(id) = folders::id(key) {
                choice.stale |= choice.tree.toggle(id);
            } else {
                self.press_folder_row(key);
            }
        }
    }

    /// The asterisk: the folders beside this one open too.
    pub(super) fn open_beside(&mut self, key: &str) {
        if self.chooses()
            && let Some(choice) = &mut self.choice
            && let Some(id) = folders::id(key)
        {
            choice.tree.open_beside(id);
            choice.stale = true;
        }
    }

    /// **Try again** in the row of a folder that could not be read.
    pub(super) fn press_folder_row(&mut self, key: &str) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        if let Some(folder) = folders::read_by(key) {
            choice.tree.try_again(folder);
            choice.stale = true;
            return;
        }
        let shortcut = folders::id(key)
            .and_then(|id| choice.shortcuts.iter().find(|shortcut| shortcut.item == id));
        let account = choice.account.clone();
        if let Some(shortcut) = shortcut.cloned()
            && self.dialog.is_none()
            && self.page == Page::Choose
            && self.leads_to(&shortcut) != ShortcutTo::Adding
            && !self.keeps(Goes::Shortcut(Box::new(shortcut.clone())))
        {
            self.follow_shortcut(&account, &shortcut);
        }
    }

    /// The rows with these keys are the first and the last on screen: a folder shown in part is read on
    /// when its end comes.
    pub(super) fn folder_rows_seen(&mut self, first: &str, last: &str) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        let place = |key: &str| choice.rows.iter().position(|row| row.key == key);
        let (Some(from), Some(to)) = (place(first), place(last)) else {
            return;
        };
        let ends: Vec<String> = choice
            .rows
            .iter()
            .take(to + 1)
            .skip(from)
            .filter_map(|row| folders::read_by(&row.key))
            .map(ToOwned::to_owned)
            .collect();
        for folder in ends {
            choice.tree.read_on(&folder);
        }
    }

    /// **Try again** in place of the tree, and F5.
    pub(super) fn check_choice(&mut self) {
        let unread = self
            .choice
            .as_ref()
            .is_some_and(|choice| self.start_is_unread(choice));
        let Some(choice) = &mut self.choice else {
            return;
        };
        let id = choice.account.clone();
        choice.unread = None;
        choice.tree.try_again(TOP);
        if choice.uncleared.is_some() {
            choice.tree.try_all_again();
        }
        choice.stale = true;
        if choice.weighed == Weighed::Failed {
            choice.looked = false;
            self.weigh(Duration::ZERO);
        }
        if unread {
            self.read_library_details(&id);
        }
        self.choice_changed(&id);
        self.check(&id);
    }

    // ---- What it would do ---------------------------------------------------------------------

    /// The choice is another one: what it does is asked once the clicks rest.
    fn weigh(&mut self, delay: Duration) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        choice.clicks = choice.clicks.wrapping_add(1);
        choice.asked = None;
        choice.weighed = Weighed::Asking;
        let timer = Timer::Weigh(choice.clicks);
        self.effects.push(Effect::Wait(timer, delay));
    }

    /// The clicks rest.
    pub(super) fn weigh_now(&mut self, clicks: u32) {
        if self.waits_to_weigh()
            && self
                .choice
                .as_ref()
                .is_some_and(|choice| choice.clicks == clicks)
        {
            self.ask_weight();
        }
    }

    /// Nothing is known of the choice, and nothing was asked yet.
    fn waits_to_weigh(&self) -> bool {
        self.choice
            .as_ref()
            .is_some_and(|choice| choice.asked.is_none() && choice.weighed == Weighed::Asking)
    }

    /// Asks what the choice does. What is known of it stays until the answer.
    fn ask_weight(&mut self) {
        let Some(choice) = &self.choice else { return };
        if choice.looking || !choice.setup && !choice.tree.is_changed() {
            return;
        }
        let token = if choice.setup {
            match self.folder.as_ref().and_then(FolderStep::token) {
                Some(token) => Some(token.to_owned()),
                // It is asked once the folder was checked again.
                None => return,
            }
        } else {
            None
        };
        let call = Call::Weigh(
            choice.account.clone(),
            Arc::new(choice.tree.selected()),
            token.clone(),
        );
        let asked = self.call(call);
        if let Some(choice) = &mut self.choice {
            choice.asked = asked;
            choice.token = token;
        }
    }

    /// In the setup, the first question, and another one when the folder was checked once more.
    fn weigh_for_token(&mut self) {
        let token = self.folder.as_ref().and_then(FolderStep::token);
        let due = self.choice.as_ref().is_some_and(|choice| {
            choice.setup && token.is_some() && choice.token.as_deref() != token
        });
        if due && self.chooses() {
            self.ask_weight();
        }
    }

    pub(super) fn weighed(&mut self, id: &str, request: u64, result: Result<Reply, CallError>) {
        let Some(choice) = self
            .choice
            .as_mut()
            .filter(|choice| choice.account == id && choice.asked == Some(request))
        else {
            return;
        };
        choice.asked = None;
        match result {
            Ok(Reply::Preview(preview)) => {
                choice.looked = false;
                choice.weighed = Weighed::Known(preview);
            }
            Err(CallError::Lost) => {}
            Err(CallError::Refused(DaemonError::Busy(_) | DaemonError::TreeNotReady(_))) => {
                self.weigh(SECOND);
            }
            Err(CallError::Refused(DaemonError::UnknownFolder(_))) if !choice.looked => {
                choice.weighed = Weighed::Asking;
                self.look_for_lost();
            }
            // The token is not the daemon's any more.
            Err(CallError::Refused(DaemonError::UnknownCheck(_)))
                if choice.setup && !choice.looked =>
            {
                choice.looked = true;
                choice.weighed = Weighed::Asking;
                if let Some(step) = &mut self.folder {
                    step.check_once_more();
                }
            }
            Ok(_) | Err(_) => choice.weighed = Weighed::Failed,
        }
    }

    /// The daemon does not know a folder of the choice.
    fn look_for_lost(&mut self) {
        let Some(choice) = &mut self.choice else {
            return;
        };
        choice.note = Some(Note::Gone);
        choice.looking = true;
        choice.asked = None;
        choice.tree.look_for_lost();
        choice.stale = true;
        if !choice.setup {
            let id = choice.account.clone();
            self.read(Call::Selection(id));
        }
    }

    // ---- Applying -----------------------------------------------------------------------------

    fn facts<'page>(&self, choice: &'page Choosing) -> folders::Facts<'page> {
        folders::Facts {
            service: self.service_of(&choice.account),
            setup: choice.setup,
            holds: choice.setup && self.folder.as_ref().is_some_and(FolderStep::holds_files),
            changed: choice.setup || self.is_touched(choice),
            weighed: &choice.weighed,
            opened: self.shows_only(choice),
            summary: choice.summary.as_ref(),
        }
    }

    /// The files of the account download when they are opened, so a checked folder is only shown.
    fn shows_only(&self, choice: &Choosing) -> bool {
        if choice.setup {
            self.folder.as_ref().is_some_and(FolderStep::when_opened)
        } else {
            self.account(&choice.account)
                .is_some_and(super::Account::downloads_when_opened)
        }
    }

    /// What the state of the account says against a choice.
    fn against(&self, choice: &Choosing) -> Option<SelectionResult> {
        if choice.setup {
            return None;
        }
        folders::against(self.account(&choice.account)?.summary.state)
    }

    /// The folders of the setup cannot be shown: it can be started all the same, and the page says what
    /// that does.
    fn is_unseen(choice: &Choosing) -> bool {
        choice.setup && folders::cannot_load(&choice.tree, choice.status.as_ref())
    }

    fn can_apply(&self, choice: &Choosing) -> bool {
        let unreadable = choice.status.as_ref().is_some_and(|status| {
            matches!(
                status.problem,
                Some(TreeProblem::Database | TreeProblem::DatabaseNewer)
            )
        });
        let another = if choice.setup {
            // Nobody starts without having seen the folders, or that they cannot be shown.
            self.folder.as_ref().is_some_and(FolderStep::can_go_on)
                && (choice.tree.is_known() || Self::is_unseen(choice))
        } else {
            self.is_touched(choice)
        };
        choice.known
            && another
            && !unreadable
            && !choice.looking
            && !choice.waits_for_start()
            && !choice.tree.is_waiting()
            && !self.choice_is_held(choice)
            && self.against(choice).is_none()
            && folders::fits(self.facts(choice))
    }

    /// The folders to leave out from the start, when **Start syncing** can be pressed.
    pub(super) fn starts_without(&self) -> Option<Vec<String>> {
        self.choice
            .as_ref()
            .filter(|choice| choice.setup && self.chooses() && self.can_apply(choice))
            .map(Choosing::excluded)
    }

    /// **Apply**.
    pub(super) fn apply_folders(&mut self) {
        if self.page != Page::Choose || self.dialog.is_some() {
            return;
        }
        let Some(choice) = self.choice.as_ref().filter(|choice| self.can_apply(choice)) else {
            return;
        };
        // A folder left out from now on may have come since the daemon was asked what goes.
        let removes = choice.tree.leaves_out_more()
            || choice
                .weighed
                .known()
                .is_some_and(|preview| preview.remove_folders > 0);
        let id = choice.account.clone();
        let call = Call::Apply(
            id.clone(),
            Arc::new(choice.tree.selected()),
            if removes { GRACE } else { 0 },
        );
        // The newer change takes the toast, and with it the way back of another account's.
        self.commit_changes(Some(&id));
        if self.call(call).is_some()
            && let Some(choice) = &mut self.choice
        {
            choice.applying = true;
            choice.note = None;
        }
    }

    pub(super) fn applied(&mut self, id: &str, result: Result<Reply, CallError>) {
        let here = self
            .choice
            .as_mut()
            .filter(|choice| choice.account == id && !choice.setup);
        let (tree, preview) = here.map_or_else(Default::default, |choice| {
            choice.applying = false;
            (choice.tree.clone(), choice.weighed.known().cloned())
        });
        let note = match result {
            Ok(Reply::Applied(SelectionAnswer {
                result: SelectionResult::Applied,
                ..
            })) => {
                self.drop_change(id);
                let opened = self
                    .account(id)
                    .is_some_and(super::Account::downloads_when_opened);
                self.toast(folders::applied(preview.as_ref(), opened));
                self.choice_went(id);
                self.read_all(id);
                return;
            }
            Ok(Reply::Applied(SelectionAnswer {
                result: SelectionResult::Waiting,
                change: Some(change),
            })) => {
                self.drop_change(id);
                self.choice_went(id);
                let opened = self
                    .account(id)
                    .is_some_and(super::Account::downloads_when_opened);
                let text = folders::removing(preview.as_ref(), opened);
                self.now_waits(id, &change, About::Folders(Box::new(tree)), text);
                return;
            }
            Ok(Reply::Applied(answer)) => Note::Not(answer.result),
            Ok(_) | Err(CallError::Unsupported) => Note::Failed(OTHER_VERSION.to_owned()),
            // The end of the connection says it.
            Err(CallError::Lost) => return,
            Err(CallError::Refused(error)) => match error {
                DaemonError::NotAllowed(_) => {
                    self.refused();
                    return;
                }
                DaemonError::UnknownAccount(_) | DaemonError::NoSyncRoot(_) => {
                    self.read_accounts();
                    return;
                }
                DaemonError::UnknownFolder(_) => {
                    self.look_for_lost();
                    return;
                }
                DaemonError::Busy(_) | DaemonError::TreeNotReady(_) => Note::Busy,
                error => Note::Failed(message(error)),
            },
        };
        if let Some(choice) = self.choice.as_mut().filter(|choice| choice.account == id) {
            choice.note = Some(note);
        }
    }

    /// The choice was sent: the account's page shows again.
    fn choice_went(&mut self, id: &str) {
        let here = self.page == Page::Choose
            && self
                .choice
                .as_ref()
                .is_some_and(|choice| choice.account == id);
        if here {
            self.choice = None;
            self.page = Page::Account;
        }
    }

    // ---- The 8 seconds ------------------------------------------------------------------------

    /// The choice of folders of `id` that waits.
    fn waiting_tree(&self, id: &str) -> Option<&Tree> {
        self.changes
            .waiting
            .iter()
            .find_map(|waiting| match &waiting.about {
                About::Folders(tree) if waiting.account == id => Some(tree.as_ref()),
                _ => None,
            })
    }

    /// The choices about conflicts of `id` that wait.
    pub(super) fn waiting_conflicts(&self, id: &str) -> impl Iterator<Item = &Decided> {
        self.changes
            .waiting
            .iter()
            .filter(move |waiting| waiting.account == id)
            .filter_map(|waiting| match &waiting.about {
                About::Conflicts(decided) => Some(decided),
                About::Folders(_) | About::Files(_) => None,
            })
    }

    /// Everything of `id` that waits.
    pub(super) fn waiting_abouts(&self, id: &str) -> impl Iterator<Item = &About> {
        self.changes
            .waiting
            .iter()
            .filter(move |waiting| waiting.account == id)
            .map(|waiting| &waiting.about)
    }

    /// The wish about files of `id` waits from now on, and the toast `text` says so.
    pub(super) fn files_wait(&mut self, id: &str, change: &str, wish: FilesWish, text: String) {
        self.now_waits(id, change, About::Files(wish), text);
    }

    /// The choice about conflicts of `id` waits from now on, and the toast `text` says so.
    pub(super) fn conflict_waits(
        &mut self,
        id: &str,
        change: &str,
        decided: Decided,
        text: String,
    ) {
        self.now_waits(id, change, About::Conflicts(decided), text);
    }

    fn waiting_mut(&mut self, change: &str) -> Option<&mut Waiting> {
        self.changes
            .waiting
            .iter_mut()
            .find(|waiting| waiting.change == change)
    }

    /// The change of `id` waits from now on, and its toast says so.
    fn now_waits(&mut self, id: &str, change: &str, about: About, text: String) {
        self.toast_serial = self.toast_serial.wrapping_add(1).max(1);
        // Before what else is to be said: it has only so long.
        self.toasts.push_front(Said {
            serial: self.toast_serial,
            text,
            offer: Some(Offer::Undo),
            until: None,
        });
        self.changes.waiting.push(Waiting {
            account: id.to_owned(),
            change: change.to_owned(),
            serial: self.toast_serial,
            about,
            wanted: false,
            held: false,
            undoing: false,
            committed: false,
        });
        self.effects
            .push(Effect::Wait(Timer::Overdue(change.to_owned()), OVERDUE));
        let early = std::mem::take(&mut self.changes.early)
            .into_iter()
            .find(|(known, _)| *known == change);
        if let Some((_, outcome)) = early {
            self.change_finished(change, outcome);
        } else if self.changes.closing || self.changes.quits {
            self.commit_changes(None);
        }
    }

    /// Takes the change with this id out, and its toast with it.
    fn take_change(&mut self, change: &str) -> Option<Waiting> {
        let place = self
            .changes
            .waiting
            .iter()
            .position(|waiting| waiting.change == change)?;
        let waiting = self.changes.waiting.remove(place);
        self.toasts.retain(|said| said.serial != waiting.serial);
        Some(waiting)
    }

    /// The choice of folders of `id` was replaced by another.
    fn drop_change(&mut self, id: &str) {
        let replaced = self
            .changes
            .waiting
            .iter()
            .find(|waiting| waiting.account == id && matches!(waiting.about, About::Folders(_)))
            .map(|waiting| waiting.change.clone());
        if let Some(change) = replaced {
            self.take_change(&change);
        }
    }

    /// Has the changes that wait made at once, but for the choice of folders of the account `but`, whose
    /// place a newer one takes.
    pub(super) fn commit_changes(&mut self, but: Option<&str>) {
        let changes: Vec<String> = self
            .changes
            .waiting
            .iter_mut()
            .filter(|waiting| {
                Some(waiting.account.as_str()) != but || !matches!(waiting.about, About::Folders(_))
            })
            .filter(|waiting| !waiting.undoing && !waiting.committed)
            .map(|waiting| {
                waiting.committed = true;
                waiting.change.clone()
            })
            .collect();
        for change in changes {
            self.call(Call::Change(change, ChangeStep::Commit));
        }
    }

    /// The window closes: the user pressed the button, so it is done.
    pub(super) fn close_changes(&mut self) {
        self.changes.closing = true;
        self.commit_changes(None);
    }

    /// Whether a choice, or what is to become of one, is on its way to the daemon.
    pub(super) fn sends_a_choice(&self) -> bool {
        self.calls.values().any(|call| {
            matches!(
                call,
                Call::Apply(..)
                    | Call::Decide(..)
                    | Call::SetKept(..)
                    | Call::FreeUp(..)
                    | Call::Change(_, ChangeStep::Commit | ChangeStep::Cancel)
            )
        })
    }

    /// Asya Drive quits: true when changes have to be made before.
    pub(super) fn quits_after_changes(&mut self) -> bool {
        self.commit_changes(None);
        self.changes.quits = self.sends_a_choice();
        self.changes.quits
    }

    /// The pointer or the focus came to the toast with this number, or left it.
    pub(super) fn toast_held(&mut self, serial: u32, held: bool) {
        let change = self
            .changes
            .waiting
            .iter_mut()
            .find(|waiting| waiting.serial == serial)
            .map(|waiting| {
                waiting.wanted = held;
                waiting.change.clone()
            });
        if let Some(change) = change {
            self.tell_held(&change);
        }
    }

    /// Tells the daemon, one step at a time so that it hears them in order.
    fn tell_held(&mut self, change: &str) {
        let telling = self.calls.values().any(|call| {
            matches!(call, Call::Change(running, ChangeStep::Hold | ChangeStep::Release)
                if running == change)
        });
        let Some(waiting) = self.waiting_mut(change) else {
            return;
        };
        if telling || waiting.wanted == waiting.held || waiting.undoing || waiting.committed {
            return;
        }
        waiting.held = waiting.wanted;
        let step = if waiting.held {
            ChangeStep::Hold
        } else {
            ChangeStep::Release
        };
        self.call(Call::Change(change.to_owned(), step));
    }

    /// Whether the toast with this number is about a change that waits.
    pub(super) fn is_waiting(&self, serial: u32) -> bool {
        self.changes
            .waiting
            .iter()
            .any(|waiting| waiting.serial == serial)
    }

    /// Whether that change is being taken back.
    pub(super) fn is_undoing(&self, serial: u32) -> bool {
        self.changes
            .waiting
            .iter()
            .any(|waiting| waiting.serial == serial && waiting.undoing)
    }

    /// **Undo**, and Ctrl+Z.
    pub(super) fn undo(&mut self) {
        let front = self.toasts.front().map(|said| said.serial);
        let waiting = &mut self.changes.waiting;
        let place = waiting
            .iter()
            .position(|waiting| Some(waiting.serial) == front)
            .or_else(|| waiting.len().checked_sub(1));
        let Some(waiting) = place
            .and_then(|place| waiting.get_mut(place))
            .filter(|waiting| !waiting.undoing && !waiting.committed)
        else {
            return;
        };
        waiting.undoing = true;
        let change = waiting.change.clone();
        self.call(Call::Change(change, ChangeStep::Cancel));
    }

    pub(super) fn change_answered(
        &mut self,
        change: &str,
        step: ChangeStep,
        result: Result<Reply, CallError>,
    ) {
        match (step, result) {
            // How it ended is on its way, or was said; of a change that is made the signal says it.
            (_, Err(CallError::Lost))
            | (ChangeStep::Cancel, Err(CallError::Refused(DaemonError::UnknownChange(_))))
            | (ChangeStep::Commit, _) => {}
            (ChangeStep::Cancel, Ok(_)) => {
                self.change_finished(change, ended(ChangeResult::Cancelled));
            }
            (ChangeStep::Cancel, Err(_)) => {
                if let Some(waiting) = self.waiting_mut(change) {
                    waiting.undoing = false;
                    self.toast("Asya Drive couldn't undo that. Try again.".to_owned());
                }
            }
            (ChangeStep::Hold | ChangeStep::Release, _) => self.tell_held(change),
        }
    }

    /// `PendingChangeFinished`.
    pub(super) fn change_finished(&mut self, change: &str, outcome: ChangeOutcome) {
        let Some(waiting) = self.take_change(change) else {
            // The answer that names it may still be on its way.
            let sending = self.calls.values().any(|call| {
                matches!(
                    call,
                    Call::Apply(..) | Call::Decide(..) | Call::SetKept(..) | Call::FreeUp(..)
                )
            });
            if sending && self.changes.early.len() < EARLY {
                self.changes.early.push((change.to_owned(), outcome));
            }
            return;
        };
        let id = waiting.account;
        match waiting.about {
            About::Folders(tree) => self.folders_ended(&id, &tree, waiting.undoing, outcome),
            About::Conflicts(decided) => {
                self.decision_ended(&id, &decided, waiting.undoing, outcome.result);
            }
            About::Files(wish) => {
                self.files_ended(&id, change, &wish, waiting.undoing, &outcome);
            }
        }
    }

    /// What became of the choice of folders `tree`. `undoing`: the user wanted it back.
    fn folders_ended(&mut self, id: &str, tree: &Tree, undoing: bool, outcome: ChangeOutcome) {
        let here = self
            .choice
            .as_mut()
            .filter(|choice| choice.account == id && !choice.setup);
        match outcome.result {
            ChangeResult::Applied | ChangeResult::Unknown => {
                if let Some(choice) = here {
                    choice.tree.now_holds(tree);
                    choice.own = true;
                    choice.stale = true;
                }
                if undoing && outcome.result == ChangeResult::Applied {
                    self.say(
                        "It was too late to undo: the folders are being removed from this computer."
                            .to_owned(),
                        Some(Offer::Choose(id.to_owned())),
                        None,
                    );
                }
            }
            ChangeResult::Cancelled => {
                if undoing {
                    if let Some(choice) = here
                        && choice.tree.chooses_as(tree)
                    {
                        choice.tree.restore();
                        choice.note = None;
                        choice.stale = true;
                        self.weigh(WEIGH_DELAY);
                    }
                    self.toast("Nothing was changed.".to_owned());
                }
            }
            // All but the first are the ends of other changes, never of a choice of folders. If one comes all
            // the same, it was not made.
            ChangeResult::Failed
            | ChangeResult::Changed
            | ChangeResult::NotOffered
            | ChangeResult::UnderWay => {
                if let Some(choice) = here {
                    choice.note = Some(Note::Failed(outcome.details.unwrap_or_default()));
                } else {
                    self.say(
                        "Your folder choice couldn't be saved. Nothing was removed.".to_owned(),
                        Some(Offer::Choose(id.to_owned())),
                        None,
                    );
                }
            }
        }
        self.choice_changed(id);
        self.read_all(id);
    }

    /// The daemon has said nothing of the change for longer than one can wait.
    pub(super) fn change_overdue(&mut self, change: &str) {
        if self.waiting_mut(change).is_some() {
            self.change_finished(change, ended(ChangeResult::Unknown));
        }
    }

    /// The daemon went away with `calls` unanswered: nobody can tell what became of a choice that was on
    /// its way or waited.
    ///
    /// A call whose time was over is not among them any more: it is in `lost`.
    pub(super) fn lose_changes(&mut self, calls: &HashMap<u64, Call>) {
        let lost = std::mem::take(&mut self.lost);
        let mut accounts: Vec<String> = Vec::new();
        // The same for the choices about conflicts.
        let mut conflicts: Vec<String> = Vec::new();
        // And for what of the files is here.
        let mut files = LostFiles::default();
        for call in calls.values().chain(&lost) {
            match call {
                Call::Apply(id, ..) => accounts.push(id.clone()),
                Call::Decide(id, _) => conflicts.push(id.clone()),
                Call::FreeUp(..) => files.freeing = true,
                Call::SetKept(_, named, false) => files.stopped.extend(named.names()),
                Call::SetKept(_, named, true) => files.kept.push(named.clone()),
                Call::ChangeFiles(id, ..) | Call::KeepEverythingIn(id, _) => {
                    files.changed.push(id.clone());
                }
                _ => {}
            }
        }
        let closing = self.changes.closing;
        let waiting = std::mem::take(&mut self.changes).waiting;
        self.changes.closing = closing;
        self.toasts
            .retain(|said| waiting.iter().all(|waiting| waiting.serial != said.serial));
        for waiting in waiting {
            match waiting.about {
                About::Folders(_) => accounts.push(waiting.account),
                About::Conflicts(_) => conflicts.push(waiting.account),
                About::Files(FilesWish::Free) => files.freeing = true,
                About::Files(FilesWish::Stop { name, .. }) => files.stopped.push(name),
            }
        }
        accounts.sort_unstable();
        accounts.dedup();
        for id in accounts {
            self.say(
                "Asya Drive can't tell whether your folder choice was saved.".to_owned(),
                Some(Offer::Choose(id)),
                None,
            );
        }
        self.lose_decisions(conflicts);
        self.lose_files(files);
        if let Some(choice) = &mut self.choice {
            choice.disconnected();
        }
    }

    // ---- What is drawn --------------------------------------------------------------------------

    /// The rows of the tree, while its page shows; none while something stands in their place.
    pub(super) fn tree_rows(&self, clock: &dyn Clock) -> Option<Arc<Vec<ListRow>>> {
        let choice = self.choice.as_ref().filter(|_| self.chooses())?;
        Some(if self.in_place(choice, clock).title.is_empty() {
            Arc::clone(&choice.rows)
        } else {
            Arc::default()
        })
    }

    /// What stands in place of the tree.
    fn in_place(&self, choice: &Choosing, clock: &dyn Clock) -> InPlace {
        let lost = choice.unread.is_some();
        if choice.known || lost {
            folders::in_place(
                &choice.tree,
                choice.status.as_ref(),
                lost,
                self.service_of(&choice.account),
                clock,
            )
        } else {
            folders::loading()
        }
    }

    /// The lines over the bar: what stands in the way, with what can be done, and its details.
    fn choice_note(&self, choice: &Choosing, service: Service) -> (Line, Button, String) {
        let step = self.folder.as_ref().filter(|_| choice.setup);
        // What the state says against it comes before what was answered to the last one.
        let note = self.against(choice).map(Note::Not);
        let details = choice.details();
        if self.start_is_unread(choice) {
            let (line, button) = folders::start_unread();
            return (line, button, details);
        }
        match choice.uncleared {
            Some(Uncleared::TooMany) => {
                let (line, button) = folders::note(&Note::FullTop, choice.setup, service);
                return (line, button, details);
            }
            // Before the first folders are there, their place says it and has the button.
            Some(Uncleared::Stuck) if choice.tree.is_known() => {
                let (line, button) = folders::not_cleared();
                return (line, button, details);
            }
            _ => {}
        }
        match note.as_ref().or(choice.note.as_ref()) {
            Some(note) => {
                let (line, button) = folders::note(note, choice.setup, service);
                (line, button, details)
            }
            None => (
                step.map(FolderStep::trouble)
                    .filter(|line| !line.text.is_empty())
                    .or_else(|| {
                        (Self::is_unseen(choice) && self.can_apply(choice))
                            .then(|| folders::unseen(!choice.excluded().is_empty(), service))
                    })
                    .unwrap_or_default(),
                Button::default(),
                if details.is_empty() {
                    step.map(FolderStep::failure).unwrap_or_default()
                } else {
                    details
                },
            ),
        }
    }

    pub(super) fn choose_view(&self, clock: &dyn Clock) -> ChooseView {
        let Some(choice) = self.choice.as_ref().filter(|_| self.chooses()) else {
            return ChooseView::default();
        };
        let service = self.service_of(&choice.account);
        let status = choice.status.as_ref();
        let place = self.in_place(choice, clock);
        let (summary, weighed) = folders::summary(self.facts(choice));
        let ends = if choice.kept.is_empty() || !choice.tree.is_changed() {
            Vec::new()
        } else {
            folders::no_longer_kept(&choice.tree, &choice.excluded(), &choice.kept)
        };
        let more = Self::start_line(choice)
            .into_iter()
            .chain(absent_lines(choice, service))
            .chain(weighed)
            .chain(
                self.is_very_many(choice)
                    .then(|| Line::new(Look::Warning, VERY_MANY)),
            )
            .chain(ends)
            .collect();
        let (note, note_button, details) = self.choice_note(choice, service);
        let held = self.choice_is_held(choice);
        let shows = place.title.is_empty();
        let step = self.folder.as_ref().filter(|_| choice.setup);
        let view = ChooseView {
            body: folders::body(choice.setup, self.shows_only(choice), service),
            progress: if shows && choice.tree.is_clearing() {
                Line::new(Look::Checking, "Loading all your folders to clear them…")
            } else if shows {
                folders::progress(status, service, clock)
            } else {
                Line::default()
            },
            can_select: shows && !held && self.can_choose_all(choice),
            can_clear: shows && !held && self.can_choose_all(choice),
            place,
            foot: folders::foot(service),
            summary,
            more,
            note,
            note_button,
            details,
            can_apply: self.can_apply(choice),
            held,
            news: choice.news.clone(),
            reached: choice.reached.clone(),
            ..ChooseView::default()
        };
        match step {
            Some(step) => ChooseView {
                step: step.number(if self.is_library(&choice.account) {
                    "Step 2 of 2"
                } else {
                    "Step 3 of 3"
                }),
                title: if step.when_opened() {
                    "Choose which folders to show"
                } else {
                    "Choose what to download"
                },
                cancel: self.cancel_setup(step),
                back: Button::new("Back", Action::Back),
                primary: Button::new("Start syncing", Action::StartSyncing)
                    .busy(step.is_starting()),
                ..view
            },
            None => ChooseView {
                caption: self
                    .account(&choice.account)
                    .map(|account| from_outside(&account.summary.name))
                    .unwrap_or_default(),
                title: "Choose folders",
                cancel: Button::new("Cancel", Action::Back),
                primary: Button::new("Apply", Action::ApplyFolders).busy(choice.applying),
                ..view
            },
        }
    }

    /// Whether the page says how long ago something was.
    pub(super) fn choice_tells_time(&self) -> bool {
        self.choice.as_ref().is_some_and(|choice| {
            choice
                .status
                .as_ref()
                .is_some_and(|status| !status.up_to_date && status.checked_at.is_some())
        })
    }
}

/// What is said of the folders that are not on this computer, once the tree shows.
fn absent_lines(choice: &Choosing, service: Service) -> Vec<Line> {
    choice
        .absent
        .filter(|_| choice.tree.is_known())
        .map(|absent| folders::absent(absent, service))
        .unwrap_or_default()
}

/// An end of which nothing else is known.
const fn ended(result: ChangeResult) -> ChangeOutcome {
    ChangeOutcome {
        result,
        details: None,
    }
}
