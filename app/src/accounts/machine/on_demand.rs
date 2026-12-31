//! Files on demand (DESIGN §20.4 to §20.7): how an account's files are kept, the page "Files on this computer",
//! what the user frees, and files that could not be opened.
//!
//! - **A background service without files on demand answers that it has none.** It is asked once for each
//!   account, and the window then looks and works as before.
//! - **Nothing is freed before its time is over**, and how it ended is asked of the background service, which
//!   checks every file. What nobody can tell is said so.
//! - **A figure that is not known is left out**, never shown as 0.

use std::{path::Path, sync::Arc, time::Duration};

use asya_drive_ipc::{
    DaemonError,
    types::{
        AlwaysKept, ChangeFilesAnswer, ChangeFilesResult, ChangeOutcome, ChangeResult, FilesHere,
        FilesMode, FilesNotOpened, FilesResult, FolderCheck, FolderCheckResult, FolderRefusal,
        FreedUp, FreedUpResult, StayedFile,
    },
};

use super::{
    Account, Call, CallError, Chooses, Dialog, Effect, Machine, OTHER_VERSION, Offer, Page, Reply,
    Timer, choosing::About, message,
};
use crate::{
    accounts::{
        files::{self, NOT_TOLD, Wish},
        format::{Clock, Rounding, size, thousands},
        libraries::OnlineOnly,
        places,
        service::Service,
        states,
        view::{Action, BannerView, Button, DialogKind, DialogView, FilesView, Row, tabs},
    },
    text::{details_from_outside, from_outside, isolated},
};

/// How many rows of what is always kept are read at first, and with **Show more**.
const KEPT: u32 = 100;
/// The most rows one call gives.
const KEPT_MAX: u32 = asya_drive_ipc::types::PAGE_MAX;
/// How often it is asked how far freeing space is.
const FREEING: Duration = Duration::from_secs(2);

/// Space is asked to be freed while some is being freed.
const STILL_FREEING: &str = "Asya Drive is still freeing up space. Try again when it's done.";

/// Nobody can say how freeing space ended.
const FREEING_LOST: &str = "Asya Drive can't tell how much space was freed.";

/// The figures of the page can't be read.
const UNREAD: &str = "Couldn't read what is on this computer.";

/// What is known of how the files of an account are kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) enum Here {
    /// It was not read yet.
    #[default]
    Unread,
    /// The background service has no files on demand.
    Old,
    /// This.
    Known(Box<FilesHere>),
    /// It could never be read.
    Failed,
}

/// Files on demand of one account.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct OnDemand {
    here: Here,
    /// The last look failed: what is known is of before.
    old: bool,
    /// The files that could not be opened.
    not_opened: Option<FilesNotOpened>,
    /// A change to this was taken: it is said once it holds, or ended without.
    changes: Option<FilesMode>,
    /// **Stop** of downloading everything is on its way.
    stops: bool,
}

/// Files and folders a call is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Named {
    /// They are paths on the drive, else on this computer.
    pub on_drive: bool,
    /// Their paths, as bytes: a name on Linux need not be text.
    pub paths: Arc<Vec<Vec<u8>>>,
}

impl Named {
    /// All of the account.
    fn all() -> Self {
        Self {
            on_drive: true,
            paths: Arc::default(),
        }
    }

    /// Their names, ready for a sentence.
    pub(super) fn names(&self) -> Vec<String> {
        self.paths.iter().map(|path| name_in(path)).collect()
    }
}

/// The name at the end of `path`, ready for a sentence.
fn name_in(path: &[u8]) -> String {
    let divides = |byte: &u8| *byte == b'/' || cfg!(windows) && *byte == b'\\';
    let name = path
        .rsplit(divides)
        .find(|name| !name.is_empty())
        .unwrap_or(path);
    isolated(&String::from_utf8_lossy(name))
}

/// What the user chose in the desktop's file chooser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Chosen {
    /// These paths; `elsewhere`: something that is not on this computer was chosen too.
    Files {
        /// Full paths, as bytes.
        paths: Vec<Vec<u8>>,
        /// Not all of it is on this computer.
        elsewhere: bool,
    },
    /// Nothing: the user closed it.
    Cancelled,
    /// Nothing: the desktop has none.
    Unavailable,
}

/// The page "Files on this computer".
#[derive(Debug, Clone)]
pub(super) struct FilesPage {
    account: String,
    kept: Vec<AlwaysKept>,
    /// The list was read.
    known: bool,
    more: bool,
    failed: bool,
}

/// What waits to be done with files, for its toast and its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum FilesWish {
    /// The one with this path is no longer always kept.
    Stop { path: String, name: String },
    /// Space is freed.
    Free,
}

/// What was on its way with files when the background service went away.
#[derive(Debug, Default)]
pub(super) struct LostFiles {
    /// Space was being freed.
    pub(super) freeing: bool,
    /// The names of what was no longer to be always kept.
    pub(super) stopped: Vec<String>,
    /// What was to be always kept.
    pub(super) kept: Vec<Named>,
    /// The accounts whose files were to be kept in another way.
    pub(super) changed: Vec<String>,
}

/// The dialog that changes how files are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Changing {
    pub(super) account: String,
    to: FilesMode,
    /// The figures it was opened with, or newer ones.
    here: Box<FilesHere>,
    free_up: bool,
    busy: bool,
    /// Why it was not changed.
    answer: Option<ChangeFilesAnswer>,
    place: Place,
}

/// Where the files go when everything is kept and the system had chosen their folder (a Mac).
#[derive(Debug, Clone, PartialEq, Eq)]
enum Place {
    /// To the folder they are shown in.
    Own,
    /// It is asked for, in this folder or without one.
    Asked(Option<String>),
    /// This one, or why it can't be.
    Is(Box<FolderCheck>),
}

impl Place {
    /// Its path, once the files can go there.
    fn path(&self) -> Option<&str> {
        match self {
            Self::Is(check) if check.result == FolderCheckResult::New => check.path.as_deref(),
            _ => None,
        }
    }

    /// Why the files can't go there.
    fn trouble(&self, service: Service) -> Option<String> {
        match self {
            Self::Is(check) if check.result == FolderCheckResult::Refused => {
                Some(places::refusal(check, service))
            }
            Self::Is(_) if self.path().is_none() => {
                Some("Asya Drive couldn't look at this folder. Choose another one.".to_owned())
            }
            _ => None,
        }
    }
}

/// The files that stayed when space was freed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stayed {
    pub(super) account: String,
    count: u64,
    files: Vec<StayedFile>,
}

/// An answer that says only that it failed.
fn failed(details: String) -> ChangeFilesAnswer {
    ChangeFilesAnswer {
        details: Some(details).filter(|details| !details.is_empty()),
        ..ChangeFilesAnswer::new(ChangeFilesResult::Failed)
    }
}

impl Account {
    /// How its files are kept, when that is known.
    pub(super) fn files(&self) -> Option<&FilesHere> {
        match &self.syncing.on_demand.here {
            Here::Known(here) => Some(here),
            Here::Unread | Here::Old | Here::Failed => None,
        }
    }

    /// Its files that are online only, for a question about what stays on this computer.
    pub(super) fn online_only(&self) -> OnlineOnly {
        let known = &self.syncing.on_demand;
        // Without a folder there are none, and a background service of before keeps everything here.
        if !self.summary.setup_finished || known.here == Here::Old {
            return OnlineOnly::None;
        }
        match self.files().filter(|_| !known.old) {
            Some(files) if files::when_opened(Some(files)) => match files.online_files {
                Some(0) => OnlineOnly::None,
                Some(count) => OnlineOnly::Files(count, files.online_bytes),
                None => OnlineOnly::Unknown,
            },
            Some(files) if files.files == FilesMode::Everything && files.changing_to.is_none() => {
                OnlineOnly::None
            }
            _ => OnlineOnly::Unknown,
        }
    }

    /// Its files download when they are opened.
    pub(super) fn downloads_when_opened(&self) -> bool {
        files::when_opened(self.files())
    }
}

impl Machine {
    // ---- Reading --------------------------------------------------------------------------

    /// How the files of `id` are kept, and which could not be opened.
    pub(super) fn read_files(&mut self, id: &str) {
        let asks = self.account(id).is_some_and(|account| {
            account.summary.setup_finished && account.syncing.on_demand.here != Here::Old
        });
        if asks {
            self.read(Call::FilesHere(id.to_owned()));
            self.read(Call::NotOpened(id.to_owned()));
        }
        if asks && self.shows_files_of(id) {
            self.read_kept();
        }
        if asks {
            self.read_kept_marks(id);
        }
    }

    /// `FilesHereChanged`.
    pub(super) fn files_changed(&mut self, id: &str) {
        let follows = self
            .account(id)
            .is_some_and(|account| account.loaded || account.files().is_some());
        if follows {
            self.read_files(id);
        }
    }

    pub(super) fn files_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        let here = match result {
            Ok(Reply::FilesHere(here)) => Here::Known(here),
            Err(CallError::Unsupported) => Here::Old,
            // The connection's page says it.
            Err(CallError::Lost) => return,
            Err(CallError::Refused(
                DaemonError::NoSyncRoot(_) | DaemonError::UnknownAccount(_),
            )) => {
                self.read_accounts();
                Here::Failed
            }
            Ok(_) | Err(CallError::Refused(_)) => Here::Failed,
        };
        // A look that began before the change was taken says nothing of it, and another follows.
        let follows = self.reads.contains_key(&Call::FilesHere(id.to_owned()));
        let Some(account) = self.account_mut(id) else {
            return;
        };
        let known = &mut account.syncing.on_demand;
        let ended = match &here {
            Here::Known(here) if here.changing_to.is_none() && !follows => {
                known.changes.take().map(|to| (to, here.files == to))
            }
            _ => None,
        };
        known.old = here == Here::Failed;
        // What was known stays, as figures of before.
        if !(known.old && matches!(known.here, Here::Known(_))) {
            known.here = here.clone();
        }
        match ended {
            Some((FilesMode::WhenOpened, true)) => {
                let name = self.name(id);
                self.toast(format!("Files of {name} now download when you open them"));
            }
            Some((to, false)) => self.toast(files::change_ended(to, &self.name(id))),
            Some((_, true)) | None => {}
        }
        self.refresh_sign_out(id);
        if let (Some(Dialog::ChangeFiles(changing)), Here::Known(here)) = (&mut self.dialog, here)
            && changing.account == id
        {
            changing.here = here;
        }
    }

    pub(super) fn not_opened_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        if let (Some(account), Ok(Reply::NotOpened(told))) = (self.account_mut(id), result) {
            account.syncing.on_demand.not_opened = Some(*told);
        }
    }

    /// What signing out of `id` does to its files that are online only, and whether they can be downloaded
    /// before. Never empty while nobody can say that there are none.
    pub(super) fn leaves_with(&self, id: &str) -> (String, bool) {
        let Some(account) = self
            .account(id)
            .filter(|account| account.summary.setup_finished)
        else {
            return (String::new(), false);
        };
        let known = &account.syncing.on_demand;
        // A background service of before keeps everything here.
        if known.here == Here::Old {
            return (String::new(), false);
        }
        let text = files::signing_out(
            account.files(),
            known.old,
            &account.place(self.home.as_deref()),
            Service::of(&account.summary),
        );
        (text, self.can_keep_everything(id))
    }

    /// The sign-out dialog says what is known by now.
    fn refresh_sign_out(&mut self, id: &str) {
        // Or of one of the account's libraries.
        let account = self.owner(id).to_owned();
        let (online, first) = self.leaves_with(&account);
        let libraries = self.leaving_libraries(&account);
        if let Some(Dialog::SignOut(out)) = &mut self.dialog
            && out.account == account
        {
            out.online = online;
            out.libraries = libraries;
            out.first = first;
        }
    }

    /// Settings says of every account how its files are kept, also of those whose card was not seen yet.
    pub(super) fn settle_files(&mut self) {
        if self.page == Page::Settings {
            let unread: Vec<String> = self
                .accounts
                .iter()
                .chain(&self.libraries)
                .filter(|account| {
                    account.summary.setup_finished
                        && account.syncing.on_demand.here == Here::Unread
                        && !self
                            .reads
                            .contains_key(&Call::FilesHere(account.id().to_owned()))
                })
                .map(|account| account.id().to_owned())
                .collect();
            for id in unread {
                self.read(Call::FilesHere(id));
            }
        }
        // The page of an account that left, or that keeps everything now.
        let stays = self.page == Page::Here
            && self.files_page.as_ref().is_some_and(|page| {
                self.current.as_ref() == Some(&page.account)
                    && self.account(&page.account).is_some_and(|account| {
                        account.summary.setup_finished
                            && account
                                .files()
                                .is_none_or(|files| files.files != FilesMode::Everything)
                            && account.syncing.on_demand.here != Here::Old
                    })
            });
        if !stays {
            self.files_page = None;
            if self.page == Page::Here {
                self.page = Page::Account;
            }
        }
    }

    /// The files of an account download when they are opened, as far as the window knew before the connection
    /// ended.
    pub(super) fn remember_files(&mut self) {
        if self.online {
            self.looks_empty = self
                .accounts
                .iter()
                .chain(&self.libraries)
                .any(Account::downloads_when_opened);
        }
    }

    // ---- The page -------------------------------------------------------------------------

    /// **Manage** and **Free up space** on the account's page.
    pub(super) fn manage_files(&mut self) {
        let Some(id) = self.leads_on() else { return };
        let offered = self
            .account(&id)
            .is_some_and(Account::downloads_when_opened);
        if offered {
            self.files_page = Some(FilesPage {
                account: id.clone(),
                kept: Vec::new(),
                known: false,
                more: false,
                failed: false,
            });
            self.page = Page::Here;
            self.read_files(&id);
        }
    }

    fn shows_files_of(&self, id: &str) -> bool {
        self.page == Page::Here
            && self
                .files_page
                .as_ref()
                .is_some_and(|page| page.account == id)
    }

    /// The account of the page, when something can be done on it.
    fn files_account(&self) -> Option<String> {
        self.files_page
            .as_ref()
            .filter(|_| self.page == Page::Here && self.dialog.is_none())
            .map(|page| page.account.clone())
    }

    /// What is always kept, as many rows as show.
    fn read_kept(&mut self) {
        let Some(page) = &self.files_page else { return };
        let shown = u32::try_from(page.kept.len()).unwrap_or(KEPT_MAX);
        let call = Call::Kept(page.account.clone(), None, shown.clamp(KEPT, KEPT_MAX));
        self.read(call);
    }

    /// **Show more** under it.
    pub(super) fn more_kept(&mut self) {
        let Some(page) = &self.files_page else { return };
        let Some(last) = page.kept.last().filter(|_| page.more) else {
            return;
        };
        let call = Call::Kept(page.account.clone(), Some(last.path.clone()), KEPT);
        if !self.calling(&call) {
            self.call(call);
        }
    }

    pub(super) fn kept_read(
        &mut self,
        id: &str,
        after: Option<&str>,
        result: Result<Reply, CallError>,
    ) {
        let Some(page) = self.files_page.as_mut().filter(|page| page.account == id) else {
            if let Ok(Reply::Kept(answer)) = result {
                self.kept_marks_read(id, after, answer);
            }
            return;
        };
        match result {
            Ok(Reply::Kept(answer)) => {
                match after {
                    None => page.kept = answer.kept,
                    Some(after) if page.kept.last().is_some_and(|last| last.path == after) => {
                        page.kept.extend(answer.kept);
                    }
                    // The list was read anew meanwhile.
                    Some(_) => return,
                }
                page.more = answer.more && !page.kept.is_empty();
                page.known = true;
                page.failed = false;
            }
            Err(CallError::Lost) => {}
            Ok(_) | Err(_) => page.failed = true,
        }
    }

    /// **Try again** on the page.
    pub(super) fn read_files_again(&mut self) {
        if let Some(id) = self.files_account() {
            self.read_files(&id);
        }
    }

    /// **Change how files are kept**: Settings, at the row of this account.
    pub(super) fn change_how(&mut self) {
        let Some(row) = self.files_account().and_then(|id| self.row(&id)) else {
            return;
        };
        self.page = Page::Settings;
        self.tab = tabs::ACCOUNTS;
        self.focus_files.send(row);
    }

    // ---- Choosing files -------------------------------------------------------------------

    /// **Add folder…**, **Add files…**, **Choose folder…** and **Choose files…**.
    pub(super) fn choose_files(&mut self, wish: Wish, folders: bool) {
        let Some(id) = self.files_account().filter(|_| self.choosing.is_none()) else {
            return;
        };
        let from = self
            .account(&id)
            .and_then(Account::folder_path)
            .map(ToOwned::to_owned);
        self.choosing = Some(Chooses::Files {
            account: id,
            wish,
            folders,
        });
        self.effects.push(Effect::ChooseFiles { folders, from });
    }

    /// The chooser closed.
    pub(super) fn files_chosen(&mut self, chosen: Chosen) {
        let Some(Chooses::Files { account, wish, .. }) = self.choosing.clone() else {
            return;
        };
        self.choosing = None;
        let (paths, elsewhere) = match chosen {
            Chosen::Cancelled => return,
            Chosen::Unavailable => {
                self.toast(
                    match wish {
                        Wish::Keep => files::NO_CHOOSER,
                        Wish::Free => files::NO_CHOOSER_FREE,
                    }
                    .to_owned(),
                );
                return;
            }
            Chosen::Files { paths, elsewhere } => (paths, elsewhere),
        };
        if elsewhere {
            let place = self.place_of(&account);
            self.toast(format!("Choose files inside {place}."));
        }
        // No path at all would mean everything.
        if paths.is_empty() {
            return;
        }
        let named = Named {
            on_drive: false,
            paths: Arc::new(paths),
        };
        match wish {
            Wish::Keep => {
                self.call(Call::SetKept(account, named, true));
            }
            Wish::Free => self.free(account, named),
        }
    }

    fn place_of(&self, id: &str) -> String {
        self.account(id)
            .map(|account| account.place(self.home.as_deref()))
            .unwrap_or_default()
    }

    /// **Free up space** of everything that isn't always kept.
    pub(super) fn free_all(&mut self) {
        let Some(id) = self.files_account() else {
            return;
        };
        let nothing = self
            .account(&id)
            .and_then(Account::files)
            .is_some_and(|files| files.freeable_bytes == Some(0));
        if !nothing {
            self.free(id, Named::all());
        }
    }

    fn free(&mut self, id: String, named: Named) {
        if self.frees(&id) {
            self.toast(STILL_FREEING.to_owned());
        } else {
            self.call(Call::FreeUp(id, named));
        }
    }

    /// Space of `id` is being freed, or waits to be.
    fn frees(&self, id: &str) -> bool {
        self.calls
            .values()
            .any(|call| matches!(call, Call::FreeUp(account, _) if account == id))
            || self.waiting_wishes(id).any(|wish| *wish == FilesWish::Free)
            || self.freeing.iter().any(|(account, _)| account == id)
    }

    /// The button `x` of a row: the one with this path is no longer always kept.
    pub(super) fn stop_keeping(&mut self, path: &str) {
        let Some(id) = self.files_account() else {
            return;
        };
        let shown = self
            .files_page
            .as_ref()
            .is_some_and(|page| page.kept.iter().any(|kept| kept.path == path));
        let stopping = self
            .waiting_wishes(&id)
            .any(|wish| matches!(wish, FilesWish::Stop { path: waiting, .. } if waiting == path));
        // A path on the drive starts with a slash.
        let named = Named {
            on_drive: true,
            paths: Arc::new(vec![format!("/{path}").into_bytes()]),
        };
        let call = Call::SetKept(id, named, false);
        if shown && !stopping && !self.calling(&call) {
            self.call(call);
        }
    }

    /// What came of keeping files, or of keeping one no longer.
    pub(super) fn kept_answered(
        &mut self,
        id: &str,
        what: &Named,
        kept: bool,
        result: Result<Reply, CallError>,
    ) {
        let Some(answer) = self.files_answer(id, NOT_TOLD, result) else {
            return;
        };
        let names = what.names();
        let place = self.place_of(id);
        let refused = files::refusals(Wish::Keep, &answer, &names, &place);
        match answer.result {
            FilesResult::Ok | FilesResult::Later if kept => {
                let taken = names
                    .len()
                    .saturating_sub(usize::try_from(answer.refused_count).unwrap_or(usize::MAX));
                if taken > 0 {
                    // The only one of them, which may not be the first of the list.
                    let only = names.iter().enumerate().find(|(index, _)| {
                        taken == 1
                            && !answer
                                .refused
                                .iter()
                                .any(|refused| usize::try_from(refused.index) == Ok(*index))
                    });
                    let text = files::kept(
                        only.map(|(_, name)| name.as_str()),
                        taken,
                        answer.result == FilesResult::Later,
                    );
                    self.toast(text);
                }
                self.say_all(refused);
            }
            FilesResult::Ok | FilesResult::Later => {
                self.toast(no_longer(&first(&names)));
            }
            FilesResult::Waiting if !kept && answer.change.is_some() => {
                let name = first(&names);
                let text = no_longer(&name);
                let path = what
                    .paths
                    .first()
                    .map(|path| String::from_utf8_lossy(path))
                    .map(|path| path.trim_start_matches('/').to_owned())
                    .unwrap_or_default();
                self.files_wait(
                    id,
                    answer.change.as_deref().unwrap_or_default(),
                    FilesWish::Stop { path, name },
                    text,
                );
            }
            // It left the list already, from somewhere else.
            FilesResult::Refused if !kept => {}
            _ => self.not_taken(id, &answer, refused),
        }
        self.read_files(id);
    }

    /// What came of freeing space.
    pub(super) fn free_answered(
        &mut self,
        id: &str,
        named: &Named,
        result: Result<Reply, CallError>,
    ) {
        let Some(answer) = self.files_answer(id, FREEING_LOST, result) else {
            return;
        };
        let place = self.place_of(id);
        let refused = files::refusals(Wish::Free, &answer, &named.names(), &place);
        match (answer.result, answer.change.as_deref()) {
            (FilesResult::Waiting, Some(change)) => {
                self.files_wait(id, change, FilesWish::Free, files::freeing(answer.bytes));
                self.say_all(refused);
            }
            (FilesResult::Ok | FilesResult::Later, Some(change)) => {
                self.follow_freeing(id, change);
                self.say_all(refused);
            }
            (FilesResult::Ok | FilesResult::Later, None) => self.say_all(refused),
            _ => self.not_taken(id, &answer, refused),
        }
        self.read_files(id);
    }

    fn say_all(&mut self, text: Option<String>) {
        if let Some(text) = text {
            self.toast(text);
        }
    }

    /// The answer about files, or none when the call failed, which is said here; with `not_told` when nobody
    /// can read what came of it.
    fn files_answer(
        &mut self,
        id: &str,
        not_told: &str,
        result: Result<Reply, CallError>,
    ) -> Option<asya_drive_ipc::types::FilesAnswer> {
        match result {
            Ok(Reply::Files(answer)) => return Some(*answer),
            Err(CallError::Refused(DaemonError::InvalidArgument(_))) => {
                self.toast(
                    "Asya Drive couldn't take these files: there are too many, or a name is too long. \
                     Choose fewer."
                        .to_owned(),
                );
            }
            Err(error) => {
                self.not_done(id, &error, files::NOT_DONE);
            }
            Ok(_) => {
                self.toast(not_told.to_owned());
                self.read_files(id);
            }
        }
        None
    }

    /// Nothing was changed, and why.
    fn not_taken(
        &mut self,
        id: &str,
        answer: &asya_drive_ipc::types::FilesAnswer,
        refused: Option<String>,
    ) {
        let text = match answer.result {
            FilesResult::NoSpace => files::no_room(answer),
            FilesResult::EverythingHere => {
                format!("{} keeps everything on this computer.", self.name(id))
            }
            FilesResult::Refused => refused.unwrap_or_else(|| files::NOT_DONE.to_owned()),
            // It was taken, as far as anybody can tell.
            _ => NOT_TOLD.to_owned(),
        };
        self.toast(text);
    }

    // ---- What waits, and how it ends --------------------------------------------------------

    /// How what waited ended; `undoing`: the user wanted it back.
    pub(super) fn files_ended(
        &mut self,
        id: &str,
        change: &str,
        wish: &FilesWish,
        undoing: bool,
        outcome: &ChangeOutcome,
    ) {
        match (wish, outcome.result) {
            (_, ChangeResult::Cancelled) => {
                if undoing {
                    self.toast("Nothing was changed.".to_owned());
                }
            }
            (FilesWish::Free, _) => {
                if undoing {
                    self.toast("It was too late to undo: the space is being freed.".to_owned());
                }
                // What was freed and what stayed is not in the signal.
                self.follow_freeing(id, change);
            }
            (FilesWish::Stop { name, .. }, ChangeResult::Applied) => {
                if undoing {
                    self.toast(format!(
                        "It was too late to undo: {name} is no longer always kept."
                    ));
                }
            }
            (FilesWish::Stop { .. }, ChangeResult::Unknown) => self.toast(NOT_TOLD.to_owned()),
            (FilesWish::Stop { name, .. }, _) => {
                self.toast(format!(
                    "That couldn't be saved. {name} is still always kept."
                ));
            }
        }
        self.read_files(id);
    }

    /// Asks how freeing space ends.
    fn follow_freeing(&mut self, id: &str, change: &str) {
        let known = (id.to_owned(), change.to_owned());
        if !self.freeing.contains(&known) {
            self.freeing.push(known);
            self.ask_freed(id, change);
        }
    }

    /// Asks it again.
    pub(super) fn ask_freed(&mut self, id: &str, change: &str) {
        let known = self
            .freeing
            .iter()
            .any(|(account, freeing)| account == id && freeing == change);
        let call = Call::FreedUp(id.to_owned(), change.to_owned());
        if known && !self.calling(&call) {
            self.call(call);
        }
    }

    pub(super) fn freed_read(&mut self, id: &str, change: &str, result: Result<Reply, CallError>) {
        let end = match result {
            Ok(Reply::Freed(end)) => Some(*end),
            Err(CallError::Lost) => return,
            Ok(_) | Err(_) => None,
        };
        if end.as_ref().is_some_and(|end| {
            matches!(end.result, FreedUpResult::Waiting | FreedUpResult::UnderWay)
        }) {
            self.effects.push(Effect::Wait(
                Timer::Freeing(id.to_owned(), change.to_owned()),
                FREEING,
            ));
            return;
        }
        self.freeing
            .retain(|(account, freeing)| account != id || freeing != change);
        if self.freeing.is_empty() {
            // It waited behind another sentence, and is no longer true.
            self.toasts.retain(|said| said.text != STILL_FREEING);
        }
        match end {
            Some(end) => self.say_freed(id, end),
            None => self.toast(FREEING_LOST.to_owned()),
        }
        self.read_files(id);
    }

    fn say_freed(&mut self, id: &str, end: FreedUp) {
        let Some((text, why)) = files::freed(&end, self.service_of(id)) else {
            return;
        };
        let offer = why.then(|| {
            Offer::Stayed(Stayed {
                account: id.to_owned(),
                count: end.stayed,
                files: end.files,
            })
        });
        self.say(text, offer, None);
    }

    /// The background service went away: nobody can tell what became of space that was being freed, and of the
    /// rest that was on its way.
    pub(super) fn lose_files(&mut self, lost: LostFiles) {
        if lost.freeing || !self.freeing.is_empty() {
            self.toast(FREEING_LOST.to_owned());
        }
        self.freeing.clear();
        for name in lost.stopped {
            self.toast(format!(
                "Asya Drive can't tell whether {name} is still always kept."
            ));
        }
        for named in lost.kept {
            let names = named.names();
            self.toast(match names.as_slice() {
                [name] => format!("Asya Drive can't tell whether {name} is always kept now."),
                names => format!(
                    "Asya Drive can't tell whether the {} items you chose are always kept now.",
                    thousands(u64::try_from(names.len()).unwrap_or(u64::MAX))
                ),
            });
        }
        for id in lost.changed {
            let name = self.name(&id);
            self.toast(format!(
                "Asya Drive can't tell whether how files of {name} are kept was changed. Settings shows it."
            ));
        }
    }

    /// **Why?** in the toast on screen.
    pub(super) fn why_stayed(&mut self) {
        if self.dialog.is_some() {
            return;
        }
        if let Some(Offer::Stayed(stayed)) = self.toasts.front().and_then(|said| said.offer.clone())
        {
            self.toasts.pop_front();
            self.dialog = Some(Dialog::Stayed(stayed));
        }
    }

    // ---- Files that were opened -------------------------------------------------------------

    /// The button `x` of a file that downloads because it was opened.
    pub(super) fn stop_fetch(&mut self, fetch: &str) {
        let Some(id) = self.current.clone().filter(|_| self.on_account()) else {
            return;
        };
        let Ok(fetch) = fetch.parse() else { return };
        let call = Call::StopFetch(id, fetch);
        if !self.calling(&call) {
            self.call(call);
        }
    }

    pub(super) fn fetch_stopped(&mut self, id: &str, result: &Result<Reply, CallError>) {
        if let Err(error) = result {
            self.not_done(
                id,
                error,
                "Asya Drive couldn't stop this download. Try again.",
            );
        }
        self.read(Call::Progress(id.to_owned()));
    }

    /// **Dismiss** on the banner about files that could not be opened.
    pub(super) fn dismiss_not_opened(&mut self) {
        if let Some(id) = self.leads_on() {
            let call = Call::DismissNotOpened(id);
            if !self.calling(&call) {
                self.call(call);
            }
        }
    }

    pub(super) fn not_opened_dismissed(&mut self, id: &str, result: &Result<Reply, CallError>) {
        if let Err(error) = result {
            self.not_done(id, error, files::NOT_DONE);
        }
        self.read(Call::NotOpened(id.to_owned()));
    }

    pub(super) fn not_opened_view(
        &self,
        account: &Account,
        clock: &dyn Clock,
    ) -> Option<BannerView> {
        let mut banner = files::not_opened(
            account.syncing.on_demand.not_opened.as_ref()?,
            &isolated(&account.summary.name),
            Service::of(&account.summary),
            clock,
        )?;
        banner.button.busy = self.calling(&Call::DismissNotOpened(account.id().to_owned()));
        // Its page is there only for an account whose files download when they are opened.
        if banner.first.action == Some(Action::ManageFiles) && !account.downloads_when_opened() {
            banner.first = Button::default();
        }
        Some(banner)
    }

    // ---- Changing how files are kept ---------------------------------------------------------

    /// A button of the row "Files" of the account with this id, in Settings.
    pub(super) fn act_on_account(&mut self, id: &str, action: Action) {
        if self.dialog.is_some() || self.page != Page::Settings {
            return;
        }
        if action == Action::StopLibrary {
            self.ask_stop_library(id);
            return;
        }
        let Some(files) = self.account(id).and_then(Account::files) else {
            return;
        };
        match action {
            Action::ChangeFiles if files.changing_to.is_none() => {
                let to = if files.files == FilesMode::WhenOpened {
                    FilesMode::Everything
                } else {
                    FilesMode::WhenOpened
                };
                self.ask_change(id, to);
            }
            Action::StopEverything if files.changing_to == Some(FilesMode::Everything) => {
                let call = Call::ChangeFiles(id.to_owned(), FilesMode::WhenOpened, false);
                if !self.calls_change(id)
                    && self.call(call).is_some()
                    && let Some(account) = self.account_mut(id)
                {
                    account.syncing.on_demand.stops = true;
                }
            }
            Action::ShowStillOnline => {
                self.show_account(id);
                self.review_files();
            }
            _ => {}
        }
    }

    /// Asks before how the files of `id` are kept is changed.
    fn ask_change(&mut self, id: &str, to: FilesMode) {
        let Some(here) = self.account(id).and_then(Account::files).cloned() else {
            return;
        };
        if self.calls_change(id) {
            return;
        }
        // On a Mac the way back needs a folder, which is shown before anything is changed (DESIGN §20.4).
        let needs_place = to == FilesMode::Everything
            && here.files == FilesMode::WhenOpened
            && here.when_opened.folder_by_system == Some(true);
        self.dialog = Some(Dialog::ChangeFiles(Box::new(Changing {
            account: id.to_owned(),
            to,
            here: Box::new(here),
            free_up: false,
            busy: false,
            answer: None,
            place: Place::Own,
        })));
        // The figures may be old.
        self.read_files(id);
        if needs_place {
            self.read_place(id, None);
        }
    }

    /// Asks where the files would go, in the folder `within` or by themselves.
    fn read_place(&mut self, id: &str, within: Option<String>) {
        if let Some(Dialog::ChangeFiles(changing)) = &mut self.dialog {
            changing.place = Place::Asked(within.clone());
            changing.answer = None;
        }
        if self
            .call(Call::PlaceForFiles(id.to_owned(), within))
            .is_none()
        {
            self.show_place(id, FolderCheck::new(FolderCheckResult::Failed));
        }
    }

    fn show_place(&mut self, id: &str, check: FolderCheck) {
        if let Some(Dialog::ChangeFiles(changing)) = &mut self.dialog
            && changing.account == id
        {
            changing.place = Place::Is(Box::new(check));
        }
    }

    pub(super) fn place_read(
        &mut self,
        id: &str,
        within: Option<&str>,
        result: Result<Reply, CallError>,
    ) {
        // Another folder was chosen meanwhile, or the dialog was closed.
        let waits = matches!(&self.dialog, Some(Dialog::ChangeFiles(changing))
            if changing.account == id
                && matches!(&changing.place, Place::Asked(asked) if asked.as_deref() == within));
        if !waits {
            return;
        }
        let check = match result {
            Ok(Reply::Check(check)) => *check,
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                self.dialog = None;
                self.refused();
                return;
            }
            Err(CallError::Refused(error)) => FolderCheck {
                details: Some(message(error)),
                ..FolderCheck::new(FolderCheckResult::Failed)
            },
            Ok(_) | Err(CallError::Lost | CallError::Unsupported) => {
                FolderCheck::new(FolderCheckResult::Failed)
            }
        };
        self.show_place(id, check);
    }

    /// **Choose folder…** in the dialog: where the files go.
    pub(super) fn choose_place(&mut self) {
        let Some(Dialog::ChangeFiles(changing)) = &self.dialog else {
            return;
        };
        if changing.busy || changing.place == Place::Own || self.choosing.is_some() {
            return;
        }
        let from = changing
            .place
            .path()
            .and_then(|path| Path::new(path).parent());
        let from = from.and_then(Path::to_str).map(ToOwned::to_owned);
        self.choosing = Some(Chooses::Place(changing.account.clone()));
        self.effects.push(Effect::ChooseFolder(from));
    }

    /// The files of `id` are to go into this folder; `None` when its path is no text.
    pub(super) fn place_chosen(&mut self, id: &str, within: Option<String>) {
        let asks = matches!(&self.dialog, Some(Dialog::ChangeFiles(changing))
            if changing.account == id && !changing.busy && changing.place != Place::Own);
        if !asks {
            return;
        }
        if within.is_some() {
            self.read_place(id, within);
        } else {
            self.show_place(id, FolderCheck::refused(FolderRefusal::UnusablePath));
        }
    }

    fn calls_change(&self, id: &str) -> bool {
        self.calls
            .values()
            .any(|call| matches!(call, Call::ChangeFiles(account, ..) | Call::KeepEverythingIn(account, _) if account == id))
    }

    /// **Free up {size} now** was ticked or cleared.
    pub(super) fn set_free_up(&mut self, on: bool) {
        if let Some(Dialog::ChangeFiles(changing)) = &mut self.dialog
            && !changing.busy
            && changing.to == FilesMode::WhenOpened
        {
            changing.free_up = on;
        }
    }

    /// **Change**, **Download everything** and **Try again**.
    pub(super) fn confirm_change_files(&mut self) {
        let Some(Dialog::ChangeFiles(changing)) = &self.dialog else {
            return;
        };
        let view = self.change_view(changing);
        if view.blocked || changing.busy {
            return;
        }
        let id = changing.account.clone();
        let call = match changing.place.path() {
            Some(path) => Call::KeepEverythingIn(id, path.to_owned()),
            None => Call::ChangeFiles(id, changing.to, changing.free_up),
        };
        if self.call(call).is_some()
            && let Some(Dialog::ChangeFiles(changing)) = &mut self.dialog
        {
            changing.busy = true;
            changing.answer = None;
        }
    }

    pub(super) fn files_mode_answered(
        &mut self,
        id: &str,
        to: FilesMode,
        result: Result<Reply, CallError>,
    ) {
        let stops = self
            .account_mut(id)
            .is_some_and(|account| std::mem::take(&mut account.syncing.on_demand.stops));
        let asks = matches!(&self.dialog, Some(Dialog::ChangeFiles(changing))
            if changing.account == id && changing.busy);
        let answer = match result {
            Ok(Reply::FilesChanged(answer)) => *answer,
            Err(CallError::Lost) => return,
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                if asks {
                    self.dialog = None;
                }
                self.refused();
                return;
            }
            Err(CallError::Refused(
                DaemonError::NoSyncRoot(_) | DaemonError::UnknownAccount(_),
            )) => {
                if asks {
                    self.dialog = None;
                }
                self.read_accounts();
                return;
            }
            Err(CallError::Refused(error)) => failed(message(error)),
            // It was heard, and what came of it can't be read.
            Ok(_) => ChangeFilesAnswer::new(ChangeFilesResult::Unknown),
            Err(CallError::Unsupported) => failed(OTHER_VERSION.to_owned()),
        };
        match files::not_changed(&answer) {
            None => {
                if asks {
                    self.dialog = None;
                }
                if let Some(account) = self.account_mut(id) {
                    // It is said once it holds: the background service finishes what is under way first.
                    account.syncing.on_demand.changes = (!stops).then_some(to);
                }
                if stops {
                    self.toast("Stopped. Files that were downloaded stay here.".to_owned());
                }
            }
            Some(_) if asks => {
                if let Some(Dialog::ChangeFiles(changing)) = &mut self.dialog {
                    changing.busy = false;
                    if let Some(place) = &answer.place {
                        changing.place = Place::Is(Box::new(place.clone()));
                    }
                    changing.answer = Some(answer);
                }
            }
            // The dialog was closed meanwhile.
            Some(_) => self.say_all(files::not_changed_alone(answer)),
        }
        self.read_files(id);
        self.read(Call::Status(id.to_owned()));
    }

    /// **Choose folders…** where everything doesn't fit.
    pub(super) fn choose_instead(&mut self) {
        if let Some(Dialog::ChangeFiles(changing)) = &self.dialog
            && !changing.busy
        {
            let id = changing.account.clone();
            self.dialog = None;
            self.choose_folders_of(&id);
        }
    }

    /// **Download everything first…** in the sign-out dialog and in the one that stops a library.
    pub(super) fn download_first(&mut self) {
        let account = match &self.dialog {
            Some(Dialog::SignOut(out)) if out.can_download_first() => out.account.clone(),
            Some(Dialog::StopLibrary(stopping))
                if !stopping.busy && self.can_keep_everything(&stopping.library) =>
            {
                stopping.library.clone()
            }
            _ => return,
        };
        self.dialog = None;
        self.ask_change(&account, FilesMode::Everything);
    }

    /// Whether everything can be downloaded before signing out.
    pub(super) fn can_keep_everything(&self, id: &str) -> bool {
        self.account(id)
            .and_then(Account::files)
            .is_some_and(|files| {
                files.files == FilesMode::WhenOpened && files.changing_to.is_none()
            })
    }

    // ---- What is drawn ------------------------------------------------------------------------

    pub(super) fn change_view(&self, changing: &Changing) -> DialogView {
        let words = files::change(
            changing.to,
            &changing.here,
            &self.place_of(&changing.account),
            self.service_of(&changing.account),
        );
        let answered = changing.answer.as_ref().and_then(files::not_changed);
        let again = answered.as_ref().is_some_and(|(_, again)| *again);
        let folders = words.folders
            || changing
                .answer
                .as_ref()
                .is_some_and(|answer| answer.result == ChangeFilesResult::NoSpace);
        // Room comes first: without it no place helps.
        let place = &changing.place;
        let refused = place
            .trouble(self.service_of(&changing.account))
            .filter(|_| words.can);
        let blocked = !words.can
            || answered.is_some() && !again
            || *place != Place::Own && place.path().is_none();
        let place_details = match place {
            Place::Is(check) => check.details.as_deref(),
            Place::Own | Place::Asked(_) => None,
        };
        DialogView {
            kind: DialogKind::ChangeFiles,
            title: words.title,
            body: words.body,
            note: words.line,
            trouble: refused
                .or(answered.map(|(text, _)| text))
                .unwrap_or(words.trouble),
            place: place
                .path()
                .map(|path| {
                    let path = states::tilde(path, self.home.as_deref());
                    format!("The files go to {}.", isolated(&path))
                })
                .unwrap_or_default(),
            command: changing
                .answer
                .as_ref()
                .and_then(|answer| answer.when_opened.as_ref()?.command.as_deref())
                .map(from_outside)
                .unwrap_or_default(),
            tick: words.tick,
            tick_text: words.tick_text,
            ticked: changing.free_up,
            blocked,
            link: if folders {
                Button::new("Choose folders…", Action::ChooseInstead)
            } else if *place != Place::Own && !changing.busy {
                Button::new("Choose folder…", Action::ChoosePlace)
            } else {
                Button::default()
            },
            details: changing
                .answer
                .as_ref()
                .and_then(|answer| answer.details.as_deref())
                .or(place_details)
                .map(details_from_outside)
                .unwrap_or_default(),
            // Closing doesn't stop it.
            cancel: Button::new(
                if changing.busy { "Close" } else { "Cancel" },
                Action::CloseDialog,
            ),
            primary: Button::new(
                match (changing.busy, again) {
                    (true, _) if changing.to == FilesMode::WhenOpened => "Changing…",
                    (_, true) => "Try again",
                    _ => words.action,
                },
                Action::ConfirmChangeFiles,
            )
            .busy(changing.busy),
            ..DialogView::default()
        }
    }

    pub(super) fn stayed_view(&self, stayed: &Stayed) -> DialogView {
        let service = self.service_of(&stayed.account);
        let listed = u64::try_from(stayed.files.len()).unwrap_or(u64::MAX);
        DialogView {
            kind: DialogKind::Stayed,
            title: "Files that stayed on this computer".to_owned(),
            body: if stayed.count > listed {
                format!(
                    "These are the first {} of {}.",
                    thousands(listed),
                    thousands(stayed.count)
                )
            } else {
                String::new()
            },
            stayed: stayed
                .files
                .iter()
                .map(|file| files::stayed(file, service))
                .collect(),
            primary: Button::new("Close", Action::CloseDialog),
            ..DialogView::default()
        }
    }

    /// The row "Files" in Settings.
    pub(super) fn with_files(&self, account: &Account, mut row: Row) -> Row {
        if let Some(files) = account.files().filter(|_| account.summary.setup_finished) {
            (row.files, row.files_line, row.files_button) =
                files::settings_row(files, self.calls_change(account.id()));
            row.files_stop = files::stop_beside(files, self.calls_change(account.id()));
        }
        row
    }

    /// The accounts whose files download when they are opened, ready for a sentence.
    pub(super) fn opened_accounts(&self) -> Vec<String> {
        self.accounts
            .iter()
            .chain(&self.libraries)
            .filter(|account| account.downloads_when_opened())
            .map(|account| isolated(&account.summary.name))
            .collect()
    }

    /// What the page of the service that stopped says of folders that look empty meanwhile.
    pub(super) fn stopped_note(&self) -> &'static str {
        if self.looks_empty && !self.online {
            files::stopped()
        } else {
            ""
        }
    }

    /// The page while its figures are not there: they are being read, or can't be.
    fn unread_view(caption: String, failed: bool, retry: Button) -> FilesView {
        if failed {
            FilesView {
                caption,
                trouble: UNREAD.to_owned(),
                retry,
                ..FilesView::default()
            }
        } else {
            FilesView {
                caption,
                loading: true,
                ..FilesView::default()
            }
        }
    }

    /// The page "Files on this computer".
    pub(super) fn here_view(&self) -> FilesView {
        let Some(page) = self.files_page.as_ref().filter(|_| self.page == Page::Here) else {
            return FilesView::default();
        };
        let Some(account) = self.account(&page.account) else {
            return FilesView::default();
        };
        let service = Service::of(&account.summary);
        let caption = match account.folder_path() {
            Some(_) => format!(
                "{} · {}",
                isolated(&account.summary.name),
                account.place(self.home.as_deref())
            ),
            None => from_outside(&account.summary.name),
        };
        let reading = self
            .reads
            .contains_key(&Call::FilesHere(page.account.clone()));
        let retry = Button::new("Try again", Action::ReadFiles).busy(reading);
        let old = account.syncing.on_demand.old;
        let Some(here) = account.files() else {
            let failed = account.syncing.on_demand.here == Here::Failed;
            return Self::unread_view(caption, failed, retry);
        };
        let (freeable, can_free) = files::freeable(here);
        let share = files::share(here);
        let chooses = |wish: Wish, folders: bool| {
            matches!(&self.choosing, Some(Chooses::Files { wish: open, folders: which, .. })
                if *open == wish && *which == folders)
        };
        let keeping = self
            .calls
            .values()
            .any(|call| matches!(call, Call::SetKept(id, _, true) if *id == page.account));
        let frees = self.frees(&page.account);
        let stopping: Vec<&str> = self
            .waiting_wishes(&page.account)
            .filter_map(|wish| match wish {
                FilesWish::Stop { path, .. } => Some(path.as_str()),
                FilesWish::Free => None,
            })
            .collect();
        FilesView {
            caption,
            here: here
                .here_bytes
                .map(|bytes| format!("{} on this computer", size(bytes, Rounding::Down)))
                .unwrap_or_default(),
            share_text: share
                .as_ref()
                .map(|(_, text)| text.clone())
                .unwrap_or_default(),
            share: share.map(|(share, _)| share),
            online: files::online(here),
            free: here
                .free_bytes
                .map(|bytes| format!("{} free on this disk", size(bytes, Rounding::Down)))
                .unwrap_or_default(),
            kept: page
                .kept
                .iter()
                .filter(|kept| !stopping.contains(&kept.path.as_str()))
                .map(files::kept_row)
                .collect(),
            kept_known: page.known,
            kept_trouble: if page.failed {
                "Couldn't read what is always kept."
            } else {
                ""
            },
            trouble: if old { UNREAD } else { "" }.to_owned(),
            known: true,
            retry,
            more: if page.more {
                Button::new("Show more", Action::MoreKept).busy(
                    self.calls.values().any(
                        |call| matches!(call, Call::Kept(id, Some(_), _) if *id == page.account),
                    ),
                )
            } else {
                Button::default()
            },
            keep_folder: Button::new("Add folder…", Action::KeepFolder)
                .busy(keeping || chooses(Wish::Keep, true)),
            keep_files: Button::new("Add files…", Action::KeepFiles)
                .busy(keeping || chooses(Wish::Keep, false)),
            freeable,
            can_free: can_free && !frees,
            free_all: Button::new(files::FREE_UP, Action::FreeAll).busy(frees),
            free_folder: Button::new("Choose folder…", Action::FreeFolder)
                .busy(frees || chooses(Wish::Free, true)),
            free_files: Button::new("Choose files…", Action::FreeFiles)
                .busy(frees || chooses(Wish::Free, false)),
            elsewhere: files::elsewhere(),
            about_freeing: format!(
                "Removes files from this computer that are safely on {service}. They stay visible and \
                 download again when you open them. They don't go to the trash."
            ),
            ..FilesView::default()
        }
    }

    /// What waits to be done with files of `id`.
    fn waiting_wishes(&self, id: &str) -> impl Iterator<Item = &FilesWish> {
        self.waiting_abouts(id).filter_map(|about| match about {
            About::Files(wish) => Some(wish),
            About::Folders(_) | About::Conflicts(_) => None,
        })
    }
}

/// The first of `names`, which there always is.
fn first(names: &[String]) -> String {
    names.first().cloned().unwrap_or_default()
}

fn no_longer(name: &str) -> String {
    format!("{name} is no longer always kept")
}
