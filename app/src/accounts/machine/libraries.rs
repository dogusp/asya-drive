//! `SharePoint` libraries (DESIGN §22): their list, what the sidebar and a library's page have besides an
//! account's, the dialogs about them, and the permissions an account can be given besides.
//!
//! A library has a folder and syncs as an account does, so it is an [`Account`] with a [`Library`] beside it: the
//! pages, the lists and the dialogs about a folder are the same ones, and only the words differ
//! ([`Service::LIBRARY`]). It is in a list of its own, as it has no sign-in, no storage and no name to change.

use asya_drive_ipc::types::{
    Access, AccountKind, AccountStatus, AccountSummary, IssueCount, LibraryDetails, LibrarySummary,
    Permission, PermissionAccess, Writing, codes, is_id,
};

use super::super::{
    libraries::{
        self as shown, AccountLibraries, LibrariesView, Missing, OnlineOnly, ReadOnly, SharedView,
        UploadsView, Wants,
    },
    service::{OF_LIBRARIES, Service},
    view::{AccountView, BannerView, Button, DialogKind, DialogView, ListRow, Mark, Tone},
};
use super::{
    Account, Action, Attempt, Call, CallError, DaemonError, Dialog, Effect, FolderTreeSummary,
    IssueGroup, List, Machine, OTHER_VERSION, Page, Purposes, Reply, SiteAddress, StopChoice,
    details_from_outside, isolated, lists::NOT_DONE, message, words,
};

/// What a library has besides an account.
#[derive(Debug, Clone)]
#[expect(
    clippy::struct_field_names,
    reason = "a library is called so by the daemon too"
)]
pub(super) struct Library {
    /// The account it is synced with.
    pub(super) account: String,
    /// The site's name; absent when Microsoft gave none.
    pub(super) site: Option<String>,
    /// Its own name.
    pub(super) library: String,
    /// Nothing is sent to it.
    read_only: bool,
    /// What only the page and the dialogs need.
    pub(super) details: Option<LibraryDetails>,
    /// Those have answered, even if they could not say.
    pub(super) details_read: bool,
    /// How many files and folders of it sync.
    items: Option<u64>,
}

impl Library {
    fn new(summary: &LibrarySummary) -> Self {
        Self {
            account: summary.account.clone(),
            site: summary.site.clone(),
            library: summary.library.clone(),
            read_only: summary.read_only,
            details: None,
            details_read: false,
            items: None,
        }
    }

    /// The connection ended: only what the list says of it stays.
    pub(super) fn disconnected(self) -> Self {
        Self {
            details: None,
            details_read: false,
            items: None,
            ..self
        }
    }

    /// Nothing was sent to it yet, so nobody knows whether it takes changes.
    pub(super) fn is_untried(&self) -> bool {
        self.details
            .as_ref()
            .is_some_and(|details| details.writing == Writing::NotKnown)
    }

    /// Why nothing is sent to it.
    fn why_read_only(&self) -> Option<ReadOnly> {
        match self.details.as_ref().map(|details| details.writing) {
            Some(Writing::CheckOut) => Some(ReadOnly::CheckOut),
            Some(Writing::RequiredColumns) => Some(ReadOnly::RequiredColumns),
            Some(Writing::Approval) => Some(ReadOnly::Approval),
            Some(Writing::Protected) => Some(ReadOnly::Protected),
            Some(Writing::Refused | Writing::Unknown) => Some(ReadOnly::Other),
            Some(Writing::NotKnown | Writing::Possible) => None,
            None => self.read_only.then_some(ReadOnly::Other),
        }
    }

    /// Its page for the browser.
    fn address(&self) -> Option<SiteAddress> {
        SiteAddress::of(self.details.as_ref()?.address.as_deref()?)
    }
}

impl Account {
    /// The account a library is synced with; `None` for an account.
    pub(super) fn owner(&self) -> Option<&str> {
        Some(self.library.as_ref()?.account.as_str())
    }
}

/// A library that is to be stopped, in its dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StoppingLibrary {
    pub(super) library: String,
    /// What it is called, and where its files are: the list may lose it before the answer comes.
    name: String,
    place: Option<String>,
    /// Its number: for a moment, no click meant for something else answers it.
    question: u32,
    /// The background service was asked.
    pub(super) busy: bool,
    /// Why it did not work.
    failed: Option<String>,
}

impl StoppingLibrary {
    /// What **Show details** opens.
    pub(super) fn details(&self) -> String {
        self.failed.as_deref().map_or_else(String::new, |failed| {
            details_from_outside(&format!("Asya Drive error: library_not_stopped\n{failed}"))
        })
    }
}

/// The title of the dialog that asks Microsoft for a permission.
pub(super) const fn permission_title(permission: Permission) -> &'static str {
    match permission {
        Permission::Uploads => "Allow uploads over 250 MB",
        Permission::Sites | Permission::Unknown => "Let Asya Drive look for sites",
    }
}

/// Whether a permission sign-in that ended with this code was answered: the user, or the organisation, said no, and
/// the card or the group that asked says what helps now.
pub(super) fn is_answer(code: &str) -> bool {
    [
        codes::ADMIN_CONSENT_REQUIRED,
        codes::BLOCKED_BY_POLICY,
        codes::PERMISSIONS_NOT_GRANTED,
        codes::CANCELLED_BY_USER,
    ]
    .contains(&code)
}

/// What is in the way of a permission; `None` when nothing is.
pub(super) const fn missing(access: &PermissionAccess) -> Option<Missing> {
    Some(match access.access {
        Access::Granted => return None,
        Access::ConsentMissing => Missing::Consent,
        Access::AdminApproval => Missing::Administrator,
        Access::NotRegistered if access.own_client => Missing::NotInOwnClient,
        Access::NotRegistered => Missing::NotInBuiltIn,
        Access::Blocked => Missing::Refused,
        Access::Personal | Access::Unknown => Missing::Unknown,
    })
}

/// From how many files and folders on, over all libraries, Microsoft advises against more.
pub(super) const MANY: u64 = 300_000;

/// A sentence begins inside another line: "Checked just now" after a name.
fn continued(text: &str) -> String {
    let first = text.split_whitespace().next().unwrap_or_default();
    if ["Microsoft", "SharePoint", "OneDrive", "Asya"].contains(&first) {
        return text.to_owned();
    }
    let mut letters = text.chars();
    match letters.next() {
        Some(letter) => letter.to_lowercase().chain(letters).collect(),
        None => String::new(),
    }
}

impl Machine {
    // ---- The list -----------------------------------------------------------------------------

    /// Reads the accounts and their libraries: one signal is for both.
    pub(super) fn read_accounts(&mut self) {
        self.read(Call::Accounts);
        if !self.no_libraries {
            self.read(Call::Libraries);
        }
    }

    /// The account that `id` belongs to: that of a library, else itself.
    pub(super) fn owner<'a>(&'a self, id: &'a str) -> &'a str {
        self.libraries
            .iter()
            .find(|library| library.id() == id)
            .and_then(Account::owner)
            .unwrap_or(id)
    }

    pub(super) fn is_library(&self, id: &str) -> bool {
        self.libraries.iter().any(|library| library.id() == id)
    }

    /// The libraries of an account, in the order they were added.
    pub(super) fn libraries_of<'a>(
        &'a self,
        account: &'a str,
    ) -> impl Iterator<Item = &'a Account> {
        self.libraries
            .iter()
            .filter(move |library| library.owner() == Some(account))
    }

    pub(super) fn libraries_read(&mut self, result: Result<Reply, CallError>) {
        match result {
            Ok(Reply::Libraries(read)) => self.take_libraries(read),
            // An older background service: there is nothing about libraries anywhere.
            Err(CallError::Unsupported) => {
                self.no_libraries = true;
                self.take_libraries(Vec::new());
            }
            // The connection's own page says it.
            Err(CallError::Lost) => return,
            // Those there are stay.
            Ok(_) | Err(CallError::Refused(_)) => {}
        }
        if self.list == List::Known {
            self.choose_current(&[]);
            self.close_what_lost_its_account();
        }
    }

    fn take_libraries(&mut self, read: Vec<LibrarySummary>) {
        let mut old = std::mem::take(&mut self.libraries);
        let shown = self
            .current
            .as_ref()
            .and_then(|current| old.iter().find(|library| library.id() == current))
            .and_then(Account::owner)
            .map(ToOwned::to_owned);
        let mut whole = Vec::new();
        let mut states = Vec::new();
        for summary in read {
            if !is_id(&summary.id)
                || !is_id(&summary.account)
                || self.account(&summary.id).is_some()
            {
                continue;
            }
            let known = old
                .iter()
                .position(|known| known.id() == summary.id)
                .map(|index| old.swap_remove(index));
            let is_new = known.is_none();
            let mut library = known.unwrap_or_else(|| Account::new(as_account(&summary)));
            if library.loaded && library.summary.setup_finished != summary.setup_finished {
                whole.push(summary.id.clone());
            } else if is_new || library.summary.state != summary.state {
                // What the sidebar says of it is in its status: also that it waits for its account.
                states.push(summary.id.clone());
            }
            let state = if is_new {
                summary.state
            } else {
                library.take_state(summary.state)
            };
            library.summary = AccountSummary {
                state,
                ..as_account(&summary)
            };
            match &mut library.library {
                Some(known) => {
                    known.site.clone_from(&summary.site);
                    known.library.clone_from(&summary.library);
                    known.account.clone_from(&summary.account);
                    // The reason is in there, and whether it was found out anew: nothing else tells of that.
                    let tells = known.read_only || summary.read_only;
                    known.read_only = summary.read_only;
                    if tells && library.loaded {
                        self.read(Call::LibraryDetails(summary.id.clone()));
                    }
                }
                none => *none = Some(Box::new(Library::new(&summary))),
            }
            if summary.setup_finished
                && library
                    .library
                    .as_ref()
                    .is_some_and(|of| of.items.is_none())
            {
                self.read(Call::Summary(summary.id.clone()));
            }
            self.libraries.push(library);
        }
        self.name_owners();
        // A shortcut in the tree may lead to one of them.
        self.arrange_shortcuts();
        for id in whole {
            self.read_all(&id);
        }
        for id in states {
            self.read(Call::Status(id));
        }
        // The one shown left: its account is the nearest there is.
        if let Some(owner) = shown
            && self
                .current
                .as_ref()
                .is_some_and(|current| self.account(current).is_none())
        {
            self.current = Some(owner);
            if self.on_account() {
                self.page = Page::Account;
            }
        }
    }

    /// A library is synced with the address of its account.
    pub(super) fn name_owners(&mut self) {
        for library in &mut self.libraries {
            let owner = library.library.as_ref().and_then(|of| {
                self.accounts
                    .iter()
                    .find(|account| account.id() == of.account)
            });
            if let Some(owner) = owner {
                library.summary.email.clone_from(&owner.summary.email);
            }
        }
    }

    pub(super) fn library_details_read(&mut self, id: &str, result: Result<Reply, CallError>) {
        let Some(library) = self
            .account_mut(id)
            .and_then(|account| account.library.as_mut())
        else {
            return;
        };
        match result {
            Ok(Reply::LibraryDetails(details)) => {
                library.details_read = true;
                library.details = Some(*details);
            }
            Err(CallError::Lost) => {}
            Ok(_) | Err(_) => library.details_read = true,
        }
    }

    /// Reads them once more, after they could not be read.
    pub(super) fn read_library_details(&mut self, id: &str) {
        if let Some(library) = self
            .account_mut(id)
            .and_then(|account| account.library.as_mut())
        {
            library.details_read = library.details.is_some();
        }
        self.read(Call::LibraryDetails(id.to_owned()));
    }

    /// How much of a library syncs, for the advice about very many files.
    pub(super) fn library_counted(&mut self, id: &str, summary: &FolderTreeSummary) {
        if let Some(library) = self
            .account_mut(id)
            .and_then(|account| account.library.as_mut())
            && let (Some(files), Some(folders)) = (summary.kept_files, summary.kept_folders)
        {
            library.items = Some(files.saturating_add(folders));
        }
    }

    /// How many files and folders of all libraries but `id` sync, as far as it is known.
    pub(super) fn items_beside(&self, id: &str) -> u64 {
        self.libraries
            .iter()
            .filter(|library| library.id() != id && library.summary.setup_finished)
            .filter_map(|library| library.library.as_ref()?.items)
            .fold(0, u64::saturating_add)
    }

    /// Whether the page of `account` says that there are very many: it is the largest library.
    pub(super) fn is_largest_of_many(&self, account: &Account) -> bool {
        let Some(items) = account.library.as_ref().and_then(|library| library.items) else {
            return false;
        };
        let largest = self
            .libraries
            .iter()
            .filter_map(|library| library.library.as_ref()?.items)
            .max();
        largest == Some(items) && items.saturating_add(self.items_beside(account.id())) >= MANY
    }

    // ---- The sidebar --------------------------------------------------------------------------

    /// Whether libraries can be added to an account: a work account whose setup is finished.
    pub(super) fn takes_libraries(&self, account: &Account) -> bool {
        !self.no_libraries
            && account.library.is_none()
            && account.summary.setup_finished
            && account.summary.kind == AccountKind::Work
            && Service::of(&account.summary).is_onedrive
    }

    pub(super) fn libraries_view(&self) -> LibrariesView {
        let of = self
            .accounts
            .iter()
            .filter(|account| self.takes_libraries(account))
            .map(|account| AccountLibraries {
                account: account.id().to_owned(),
                name: account.summary.name.clone(),
                rows: self
                    .libraries_of(account.id())
                    .filter_map(|library| {
                        let of = library.library.as_ref()?;
                        let (state, dot, mark) = self.sidebar_state(library);
                        Some(shown::row(
                            library.id(),
                            (of.site.as_deref().unwrap_or_default(), &of.library),
                            &account.summary.name,
                            &state,
                            (mark, dot),
                        ))
                    })
                    .collect(),
                hidden: self.folded.iter().any(|folded| folded == account.id()),
                troubled: self.sidebar_state(account).2 == Mark::Attention,
            })
            .collect();
        LibrariesView {
            shown: self
                .current
                .clone()
                .filter(|current| self.is_library(current))
                .unwrap_or_default(),
            adding: self
                .finding
                .as_ref()
                .filter(|_| self.page == Page::AddLibrary)
                .map(|finding| finding.account.clone())
                .unwrap_or_default(),
            menu: self
                .current
                .as_deref()
                .map(|current| self.owner(current))
                .filter(|owner| {
                    self.account(owner)
                        .is_some_and(|account| self.takes_libraries(account))
                })
                .map(ToOwned::to_owned)
                .unwrap_or_default(),
            of,
        }
    }

    pub(super) fn fold_libraries(&mut self, account: String, away: bool) {
        // The selected one doesn't vanish among them: its account is shown.
        if away
            && self
                .current
                .as_deref()
                .is_some_and(|current| current != account && self.owner(current) == account)
        {
            self.show_account(&account);
            if self.current.as_ref() != Some(&account) {
                // A question about the page comes first.
                return;
            }
        }
        let before = self.folded.clone();
        self.folded.retain(|folded| *folded != account);
        if away && self.row(&account).is_some() {
            self.folded.push(account);
        }
        if self.folded != before {
            // Those of accounts that left are not remembered any longer.
            let folded = std::mem::take(&mut self.folded);
            self.folded = folded
                .into_iter()
                .filter(|account| self.row(account).is_some())
                .collect();
            self.effects.push(Effect::Fold(self.folded.clone()));
        }
    }

    /// A library that is shown is not hidden.
    pub(super) fn unfold_owner(&mut self, id: &str) {
        let owner = self.owner(id).to_owned();
        if owner != id && self.folded.contains(&owner) {
            self.fold_libraries(owner, false);
        }
    }

    /// What the sidebar says of a library that is held up by its account.
    pub(super) fn waits_for_owner(
        &self,
        library: &Account,
        status: Option<&AccountStatus>,
    ) -> Option<(String, Tone, Mark)> {
        let owner = library.owner()?;
        let status = status?;
        if status.waits_for_account == Some(true) {
            return Some((
                format!("Waits for {}", self.name(owner)),
                Tone::Muted,
                Mark::Waits,
            ));
        }
        (status.paused_with_account == Some(true))
            .then(|| ("Paused".to_owned(), Tone::Muted, Mark::Paused))
    }

    // ---- Its page -----------------------------------------------------------------------------

    /// "SharePoint · Contoso"; with the account's address where that doesn't tell two apart.
    pub(super) fn library_identity(&self, library: &Library, email: &str) -> String {
        let organisation = |library: &Library| {
            library
                .details
                .as_ref()
                .and_then(|details| details.organisation.clone())
        };
        // Two accounts of one organisation: whose it is has to be said, also while it is not known of the other.
        let known = organisation(library).filter(|name| {
            self.accounts
                .iter()
                .filter(|other| other.id() != library.account)
                .filter(|other| self.libraries_of(other.id()).next().is_some())
                .all(|other| {
                    self.libraries_of(other.id())
                        .find_map(|library| organisation(library.library.as_deref()?))
                        .is_some_and(|other| other != *name)
                })
        });
        format!(
            "SharePoint · {}",
            isolated(known.as_deref().unwrap_or(email))
        )
    }

    /// The page of a library begins with its name, and offers the way out of one that can't be reached.
    pub(super) fn name_library(account: &Account, view: &mut AccountView) {
        if account.library.is_none() {
            return;
        }
        view.identity_tip = isolated(&account.summary.email);
        let name = isolated(&account.summary.name);
        if view.detail.is_empty() || view.detail.ends_with('.') {
            view.over = name;
        } else {
            view.detail = format!("{name} · {}", continued(&view.detail));
        }
        let lost = account
            .shown_status()
            .is_some_and(|status| status.out_of_reach.is_some());
        if lost && account.summary.setup_finished {
            view.extra = Button::new("Stop syncing…", Action::StopLibrary);
        }
    }

    pub(super) fn shared_view(account: &Account) -> SharedView {
        let Some(library) = account
            .library
            .as_deref()
            .filter(|_| account.summary.setup_finished)
        else {
            return SharedView::default();
        };
        let address = library.address();
        shown::shared(
            address.as_ref().map(SiteAddress::as_str),
            library.why_read_only(),
        )
    }

    /// "3 libraries", on the page of an account that has some.
    pub(super) fn count_libraries(&self, account: &Account) -> String {
        match self.libraries_of(account.id()).count() {
            0 => String::new(),
            1 => "1 library".to_owned(),
            count => format!("{count} libraries"),
        }
    }

    /// The library whose page, or one that belongs to it, shows.
    fn shown_library(&self) -> Option<&Library> {
        self.account(self.current.as_deref()?)?.library.as_deref()
    }

    /// **Open in the browser**.
    pub(super) fn open_site(&mut self) {
        if !self.on_account() {
            return;
        }
        if let Some(address) = self.shown_library().and_then(Library::address) {
            self.effects.push(Effect::OpenSite(address));
        }
    }

    /// **Show {account}**, on the page of a library that waits for it and on the one that adds a library.
    pub(super) fn show_owner(&mut self) {
        let owner = if self.page == Page::AddLibrary {
            self.finding.as_ref().map(|finding| finding.account.clone())
        } else {
            self.current
                .as_deref()
                .map(|current| self.owner(current).to_owned())
        };
        if let Some(owner) = owner {
            self.show_account(&owner);
        }
    }

    /// **Resume {account}**.
    pub(super) fn resume_owner(&mut self) {
        if self.page != Page::Account || self.dialog.is_some() {
            return;
        }
        let Some(library) = self.shown_library() else {
            return;
        };
        let call = Call::Resume(library.account.clone());
        if !self.calling(&call) {
            self.call(call);
        }
    }

    // ---- Why it is only read here -------------------------------------------------------------

    /// The banner that tells it once, with the words of its link.
    pub(super) fn read_only_news(&self, account: &Account) -> Option<(BannerView, String)> {
        let library = account.library.as_ref()?;
        library.why_read_only()?;
        let news = library
            .details
            .as_ref()
            .is_some_and(|details| details.read_only_news == Some(true));
        news.then(|| shown::only_read_here(&self.name(account.id())))
    }

    /// **Got it** there.
    pub(super) fn dismiss_read_only(&mut self) {
        if let Some(id) = self.leads_on().filter(|id| self.is_library(id)) {
            let call = Call::DismissReadOnly(id);
            if !self.calling(&call) {
                self.call(call);
            }
        }
    }

    pub(super) fn read_only_dismissed(&mut self, id: &str, result: &Result<Reply, CallError>) {
        if let Err(error) = result {
            self.not_done(id, error, NOT_DONE);
            return;
        }
        if let Some(details) = self
            .account_mut(id)
            .and_then(|account| account.library.as_mut()?.details.as_mut())
        {
            details.read_only_news = None;
        }
    }

    pub(super) fn ask_why_read_only(&mut self) {
        if self.page != Page::Account || self.dialog.is_some() {
            return;
        }
        let why = self.shown_library().and_then(Library::why_read_only);
        if let (Some(library), Some(_)) = (self.current.clone(), why) {
            self.dialog = Some(Dialog::WhyReadOnly { library });
        }
    }

    pub(super) fn why_read_only_view(&self, id: &str) -> DialogView {
        let Some(library) = self
            .account(id)
            .and_then(|account| account.library.as_ref())
        else {
            return DialogView::default();
        };
        let tries = Button::new("Try again", Action::TryWriting)
            .busy(self.calling(&Call::TryWriting(id.to_owned())));
        let (primary, other) = if library.address().is_some() {
            (Button::new("Open in the browser", Action::OpenSite), tries)
        } else {
            (tries, Button::default())
        };
        DialogView {
            kind: DialogKind::WhyReadOnly,
            title: format!("Why {} is only read here", self.name(id)),
            // It may be found writable while the dialog is open; the reason it was opened for stays.
            body: shown::why_read_only(library.why_read_only().unwrap_or(ReadOnly::Other)),
            cancel: Button::new("Close", Action::CloseDialog),
            primary,
            other,
            ..DialogView::default()
        }
    }

    /// **Try again** there: the site's settings were changed.
    pub(super) fn try_writing(&mut self) {
        if let Some(Dialog::WhyReadOnly { library }) = &self.dialog {
            let call = Call::TryWriting(library.clone());
            if !self.calling(&call) {
                self.call(call);
            }
        }
    }

    pub(super) fn writing_tried(&mut self, id: &str, result: &Result<Reply, CallError>) {
        let asks = matches!(&self.dialog, Some(Dialog::WhyReadOnly { library }) if library == id);
        match result {
            Err(CallError::Lost) => {}
            Ok(_) => {
                if asks {
                    self.dialog = None;
                }
                self.toast("Asya Drive tries with the next change.".to_owned());
                self.read_accounts();
                self.read_all(id);
            }
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                if asks || self.dialog.is_none() {
                    self.dialog = Some(Dialog::Refused);
                }
            }
            Err(CallError::Refused(DaemonError::Busy(_))) => {
                self.toast(words::STILL_WORKING.to_owned());
            }
            Err(_) => {
                self.toast("Asya Drive couldn't do that. Try again.".to_owned());
                self.read_accounts();
            }
        }
    }

    // ---- Stopping -----------------------------------------------------------------------------

    /// **Stop syncing…** on the page of a library, or on its card in Settings.
    pub(super) fn ask_stop_library(&mut self, id: &str) {
        if self.dialog.is_some() || !self.is_library(id) {
            return;
        }
        let question = self.next_question();
        self.dialog = Some(Dialog::StopLibrary(StoppingLibrary {
            library: id.to_owned(),
            name: self.name(id),
            place: self.place_of_library(id),
            question,
            busy: false,
            failed: None,
        }));
        // What is known may be old, and of a library that was not looked at nothing is known.
        self.load(id);
        self.read_files(id);
        self.read(Call::Progress(id.to_owned()));
    }

    /// **Stop syncing** in that dialog.
    pub(super) fn stop_library(&mut self) {
        let Some(Dialog::StopLibrary(stopping)) = &self.dialog else {
            return;
        };
        if stopping.busy {
            return;
        }
        let call = Call::StopLibrary(stopping.library.clone());
        if self.call(call).is_some()
            && let Some(Dialog::StopLibrary(stopping)) = &mut self.dialog
        {
            stopping.busy = true;
            stopping.failed = None;
        }
    }

    /// **Cancel setup** and **Back** in the setup of a library: it is taken away again. It has no folder yet, so
    /// nothing is asked. `back` returns to the page that finds one.
    pub(super) fn drop_library(&mut self, id: String, back: bool) {
        if !back {
            self.finding = None;
        }
        // It ends only while nobody finished its setup meanwhile.
        let call = Call::CancelLibrary(id);
        if !self.calling(&call) {
            self.call(call);
        }
    }

    /// How that went.
    pub(super) fn library_cancelled(&mut self, id: &str, result: &Result<Reply, CallError>) {
        if !matches!(result, Ok(Reply::Cancelled(false))) {
            self.library_stopped(id, result);
            return;
        }
        // It was set up from somewhere else, and has a folder now: it stays.
        self.finding = None;
        if self.folder.as_ref().is_some_and(|step| step.account == id) {
            self.folder = None;
            self.page = Page::Account;
        }
        self.toast(format!("{} is set up already, so it stays.", self.name(id)));
        self.read_accounts();
        self.read_all(id);
    }

    pub(super) fn library_stopped(&mut self, id: &str, result: &Result<Reply, CallError>) {
        let in_setup = self.folder.as_ref().is_some_and(|step| step.account == id);
        let asks =
            matches!(&self.dialog, Some(Dialog::StopLibrary(stopping)) if stopping.library == id);
        let failed = match result {
            Err(CallError::Lost) => return,
            Ok(_) | Err(CallError::Refused(DaemonError::UnknownAccount(_))) => {
                self.library_left(id, in_setup, asks);
                return;
            }
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                if asks || self.dialog.is_none() {
                    self.dialog = Some(Dialog::Refused);
                }
                return;
            }
            Err(CallError::Refused(DaemonError::Busy(_))) => {
                if asks && let Some(Dialog::StopLibrary(stopping)) = &mut self.dialog {
                    stopping.busy = false;
                }
                self.toast(words::STILL_WORKING.to_owned());
                return;
            }
            Err(CallError::Refused(error)) => message(error.clone()),
            Err(CallError::Unsupported) => OTHER_VERSION.to_owned(),
        };
        if asks && let Some(Dialog::StopLibrary(stopping)) = &mut self.dialog {
            stopping.busy = false;
            stopping.failed = Some(failed);
        } else if in_setup {
            self.toast("Asya Drive couldn't cancel the setup. Try again.".to_owned());
        }
        self.read_accounts();
    }

    /// Where the files of a library are, for a sentence; `None` without a folder.
    fn place_of_library(&self, id: &str) -> Option<String> {
        let library = self
            .account(id)
            .filter(|library| library.summary.setup_finished)?;
        library.folder_path()?;
        Some(library.place(self.home.as_deref()))
    }

    /// The library is not synced any more.
    fn library_left(&mut self, id: &str, in_setup: bool, asks: bool) {
        let (name, place) = match &self.dialog {
            Some(Dialog::StopLibrary(stopping)) if asks => (
                stopping.name.clone(),
                self.place_of_library(id).or_else(|| stopping.place.clone()),
            ),
            _ => (self.name(id), self.place_of_library(id)),
        };
        let owner = self.owner(id).to_owned();
        self.libraries.retain(|library| library.id() != id);
        if asks {
            self.dialog = None;
        }
        // Another question about it has nothing to ask any more.
        self.close_what_lost_its_account();
        if self.current.as_deref() == Some(id) {
            self.current = Some(owner.clone());
        }
        if in_setup {
            self.folder = None;
            self.page = if self.finding.is_some() {
                Page::AddLibrary
            } else {
                Page::Account
            };
            self.toast("Setup cancelled".to_owned());
        } else {
            if self.page == Page::Settings
                && let Some(row) = self.row(&owner)
            {
                self.focus_card.send(row);
            } else if self.on_account() {
                self.page = Page::Account;
            }
            self.toast(place.map_or_else(
                || format!("{name} was removed."),
                |place| format!("{name} no longer syncs. Its files are in {place}."),
            ));
        }
        self.read_accounts();
    }

    pub(super) fn stop_library_view(&self, stopping: &StoppingLibrary) -> DialogView {
        let id = stopping.library.as_str();
        // The list may have lost it before the answer comes: the dialog says what it asked until then.
        let library = self.account(id);
        let name = stopping.name.clone();
        let cancel = Button::new("Cancel", Action::CloseDialog);
        let again = |text: &str| Button::new(text, Action::ConfirmStopLibrary);
        if stopping.failed.is_some() {
            return DialogView {
                kind: DialogKind::StopLibrary,
                question: stopping.question,
                title: format!("Couldn't stop syncing {name}"),
                body: "Nothing was changed: something on this computer failed. Try again; if it happens again, copy \
                       the details and report the problem."
                    .to_owned(),
                cancel,
                primary: again("Try again"),
                careful: true,
                report: true,
                details: stopping.details(),
                ..DialogView::default()
            };
        }
        let path = self.place_of_library(id).or_else(|| stopping.place.clone());
        let online = library.map_or(OnlineOnly::Unknown, Account::online_only);
        let unsent = library
            .and_then(|library| library.syncing.progress.as_ref())
            .map_or(0, |progress| progress.uploading);
        let question = shown::stop_syncing(&name, path.as_deref(), online, unsent);
        DialogView {
            kind: DialogKind::StopLibrary,
            question: stopping.question,
            title: question.title,
            body: question.body,
            note: question.warning,
            cancel: cancel.busy(stopping.busy),
            other: if online != OnlineOnly::None && !stopping.busy && self.can_keep_everything(id) {
                Button::new("Download everything first…", Action::DownloadFirst)
            } else {
                Button::default()
            },
            primary: again(if stopping.busy {
                "Stopping…"
            } else {
                question.action
            })
            .busy(stopping.busy),
            careful: true,
            ..DialogView::default()
        }
    }

    /// What signing out of an account does to its libraries; empty without any.
    pub(super) fn leaving_libraries(&self, account: &str) -> String {
        let (count, online) = self
            .libraries_of(account)
            .fold((0, OnlineOnly::None), |(count, online), library| {
                (count + 1, online.and(library.online_only()))
            });
        shown::sign_out(count, online)
    }

    // ---- Deleting for others ------------------------------------------------------------------

    /// **Delete for everyone** in its dialog.
    pub(super) fn delete_for_everyone(&mut self) {
        if let Some(Dialog::DeleteForEveryone { stop, .. }) = &self.dialog {
            let stop = stop.clone();
            self.dialog = None;
            if !self.give_answer(&stop, StopChoice::ApplyDeletions) {
                self.toast(shown::NOTHING_DELETED.to_owned());
            }
        }
    }

    pub(super) fn delete_for_everyone_view(&self, account: &str, question: u32) -> DialogView {
        let library = self
            .account(account)
            .and_then(|account| account.library.as_ref());
        let (Some(library), Some(stop)) = (library, self.shown_stop()) else {
            return DialogView::default();
        };
        let asked = shown::delete_for_everyone(
            stop.count,
            library.site.as_deref().unwrap_or(&library.library),
        );
        DialogView {
            kind: DialogKind::DeleteForEveryone,
            question,
            title: asked.title,
            body: asked.body,
            note: asked.warning,
            cancel: Button::new("Cancel", Action::CloseDialog),
            primary: Button::new(asked.action, Action::ConfirmDeleteForEveryone),
            danger: true,
            ..DialogView::default()
        }
    }

    // ---- A permission more --------------------------------------------------------------------

    /// The account a permission is asked for on the page that shows.
    fn permission_account(&self, permission: Permission) -> Option<String> {
        if permission == Permission::Sites {
            return self
                .finding
                .as_ref()
                .filter(|_| self.page == Page::AddLibrary)
                .map(|finding| finding.account.clone());
        }
        self.current
            .clone()
            .filter(|current| self.on_account() && !self.is_library(current))
    }

    /// What the background service said of it.
    fn permission_access(
        &self,
        account: &str,
        permission: Permission,
    ) -> Option<&PermissionAccess> {
        if permission == Permission::Sites {
            self.finding.as_ref()?.permission.as_ref()
        } else {
            self.account(account)?.uploads.as_ref()
        }
    }

    /// **Allow in browser**: a sign-in for this one permission.
    pub(super) fn ask_permission(&mut self, permission: Permission) {
        if self.dialog.is_some() || self.attempt.is_some() {
            return;
        }
        let Some(account) = self.permission_account(permission) else {
            return;
        };
        self.dialog = Some(Dialog::Permission {
            account: account.clone(),
            permission,
        });
        self.attempt = Some(Attempt::new(Purposes::Permission {
            account,
            permission,
        }));
        self.start_sign_in();
    }

    pub(super) fn copy_permission_request(&mut self, permission: Permission) {
        let Some(account) = self.permission_account(permission) else {
            return;
        };
        let wants = match permission {
            Permission::Uploads => Wants::Uploads,
            Permission::Sites | Permission::Unknown => Wants::Sites,
        };
        let request = shown::request(
            wants,
            self.account(&account)
                .and_then(|account| account.details.as_ref())
                .map(|details| details.client_id.as_str()),
            self.permission_access(&account, permission)
                .and_then(|access| access.consent_address.as_deref()),
        );
        self.effects.push(Effect::Copy(request));
        self.toast("Request copied".to_owned());
    }

    pub(super) fn copy_permission_details(&mut self, permission: Permission) {
        let details = self
            .permission_account(permission)
            .and_then(|account| {
                self.permission_access(&account, permission)?
                    .details
                    .as_deref()
                    .map(details_from_outside)
            })
            .unwrap_or_default();
        if !details.is_empty() {
            self.effects.push(Effect::Copy(details));
            self.toast("Details copied".to_owned());
        }
    }

    /// The sign-in for a permission ended well.
    pub(super) fn permission_given(&mut self, account: &str, permission: Permission) {
        self.attempt = None;
        self.dialog = None;
        self.alert();
        if permission == Permission::Uploads {
            // They wait for nothing else.
            let call = Call::RetryIssues(account.to_owned(), IssueGroup::UploadPermission);
            if !self.calling(&call) {
                self.call(call);
            }
            self.toast("Large files are being uploaded".to_owned());
        } else {
            self.sites_allowed(account);
        }
        self.read_all(account);
    }

    /// The user or the organisation said no: the card or the group says what helps now.
    pub(super) fn permission_refused(&mut self) {
        let Some(Purposes::Permission {
            account,
            permission,
        }) = self.attempt.take().map(|attempt| attempt.purpose)
        else {
            return;
        };
        self.dialog = None;
        self.alert();
        if permission == Permission::Uploads {
            self.read(Call::Problem(account.clone()));
            self.read(Call::Issues(account));
        } else {
            self.read_sites_access(account, false);
        }
    }

    // ---- Large files --------------------------------------------------------------------------

    /// What the group of large files that need a permission says, once it is known who can do something.
    fn uploads_view(account: &Account) -> Option<UploadsView> {
        if let Some(library) = &account.library {
            let mut view = shown::uploads(Missing::Unknown, true);
            // Without its address the site can't be opened.
            if library.address().is_none() {
                view.primary = std::mem::take(&mut view.other);
            }
            return Some(view);
        }
        let access = account.uploads.as_ref()?;
        let mut view = shown::uploads(missing(access)?, false);
        // Microsoft may have said nothing.
        if view.other.does == Some(Action::CopyUploadsDetails)
            && access.details.as_deref().is_none_or(str::is_empty)
        {
            view.other = shown::Press::default();
        }
        Some(view)
    }

    /// The row of a group; that of large files says who can do something.
    pub(super) fn with_uploads(account: &Account, count: &IssueCount, mut row: ListRow) -> ListRow {
        // A button that opens nothing is not there.
        if account
            .library
            .as_ref()
            .is_none_or(|library| library.address().is_none())
        {
            row.more
                .retain(|button| button.action != Some(Action::OpenSite));
        }
        if count.group != IssueGroup::UploadPermission {
            return row;
        }
        let Some(view) = Self::uploads_view(account) else {
            return row;
        };
        let busy = row.button.busy;
        row.spoken = row.spoken.replace(&row.text, &view.text);
        row.text.clone_from(&view.text);
        let mut buttons = [view.primary, view.other]
            .into_iter()
            .filter(|press| press.does.is_some())
            .map(|press| {
                let sends = press.does == Some(Action::RetryUploads);
                Button::from(press).busy(sends && busy)
            });
        row.button = buttons.next().unwrap_or_default();
        row.more = buttons.collect();
        row
    }

    /// A button of that group; false when it is another one's, or sends the files once more.
    pub(super) fn act_on_uploads(
        &mut self,
        id: &str,
        count: &IssueCount,
        action: Option<Action>,
    ) -> bool {
        if count.group != IssueGroup::UploadPermission {
            return false;
        }
        let Some(view) = self.account(id).and_then(Self::uploads_view) else {
            return false;
        };
        let action = match action {
            None => view.primary.does,
            Some(wanted) => [view.primary.does, view.other.does]
                .into_iter()
                .flatten()
                .find(|does| *does == wanted),
        };
        match action {
            Some(Action::RetryUploads) | None => false,
            Some(action) => {
                self.act(action);
                true
            }
        }
    }

    /// Who can do something about large files is asked for once there are such files.
    pub(super) fn read_uploads(&mut self, id: &str) {
        let waits = self.account(id).is_some_and(|account| {
            account.library.is_none()
                && account.syncing.issues.as_ref().is_some_and(|issues| {
                    issues
                        .groups
                        .iter()
                        .any(|count| count.group == IssueGroup::UploadPermission && count.count > 0)
                })
        });
        if waits {
            self.read(Call::Problem(id.to_owned()));
        }
    }
}

/// A library as an account: its folder, its lists and its dialogs are read and drawn as one.
fn as_account(library: &LibrarySummary) -> AccountSummary {
    AccountSummary {
        id: library.id.clone(),
        name: library.name(),
        provider: OF_LIBRARIES.to_owned(),
        kind: AccountKind::Work,
        email: String::new(),
        state: library.state,
        setup_finished: library.setup_finished,
    }
}
