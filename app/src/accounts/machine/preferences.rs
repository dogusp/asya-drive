//! What holds for the whole of Asya Drive: its settings (DESIGN §9.2, §9.3), the page a
//! notification or the tray asked for (§4.5), and quitting.
//!
//! A switch moves at once and goes back when the daemon could not save it; only starting at login
//! waits where it was, as the desktop has the last word on it. One change of a setting is on its
//! way at a time, so the daemon saves the last one last.

use std::time::Duration;

use asya_drive_ipc::{
    DaemonError,
    types::{
        AccountState, Appearance, LoginAnswer, Page as Wanted, RequestedPage, Settings,
        StartAtLogin,
    },
};

use super::{
    Call, CallError, Dialog, Effect, Machine, OTHER_VERSION, OutStage, Page, Reply, Stage, Timer,
    choosing::Goes, message,
};
use crate::{
    accounts::{
        files,
        preferences::{self, Request},
        view::{Action, Button, SettingsView, Switch, tabs},
    },
    appearance::Choice,
    text::details_from_outside,
};

/// How long the desktop may take to answer before the page says what it waits for.
const SLOW: Duration = Duration::from_secs(2);

/// A page was asked for while an account is being added.
const ADDING: &str = "Finish or cancel adding the account first.";

/// A setting on its way to the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Change<T> {
    /// Sent, and not answered yet.
    sent: Option<T>,
    /// Chosen since then.
    next: Option<T>,
}

impl<T: Copy + PartialEq> Change<T> {
    /// What the user chose last, until the daemon has it.
    fn chosen(&self) -> Option<T> {
        self.next.or(self.sent)
    }

    /// The user chose `value`; gives what to send now.
    fn choose(&mut self, value: T) -> Option<T> {
        if self.sent.is_some() {
            self.next = Some(value);
            None
        } else {
            self.sent = Some(value);
            self.sent
        }
    }

    /// The daemon has saved what was sent; gives what to send now.
    fn saved(&mut self) -> Option<T> {
        let sent = self.sent.take();
        self.sent = self.next.take().filter(|next| Some(*next) != sent);
        self.sent
    }
}

/// The settings, as far as they are known.
#[derive(Debug, Clone, Default)]
pub(super) struct Preferences {
    known: Option<Settings>,
    /// Why the last read gave none, with its details.
    unread: Option<(&'static str, String)>,
    /// The last appearance the daemon gave: it stays when the daemon is gone.
    look: Choice,
    /// What the desktop is being asked about starting at login: by this window, until the daemon
    /// has taken the request.
    login: Option<bool>,
    /// What this window asked for last.
    login_wanted: Option<bool>,
    /// The daemon could not take it, and what it said.
    login_failed: Option<String>,
    /// The desktop takes long to answer.
    login_slow: bool,
    /// Counts the waits for it.
    login_waits: u32,
    tray: Change<bool>,
    metered: Change<bool>,
    appearance: Change<Appearance>,
}

impl Preferences {
    /// Nothing known, with the appearance of last time.
    pub(super) fn looking(look: Choice) -> Self {
        Self {
            look,
            ..Self::default()
        }
    }

    /// The desktop is being asked about starting at login.
    fn asking(&self) -> bool {
        self.login.is_some()
            || self
                .known
                .as_ref()
                .is_some_and(|known| known.start_at_login.answer == Some(LoginAnswer::Asking))
    }

    /// Light, dark or as the desktop is.
    pub(super) fn look(&self) -> Choice {
        self.appearance
            .chosen()
            .and_then(preferences::choice)
            .unwrap_or(self.look)
    }

    /// The details of what went wrong with starting at login, or with reading the settings.
    pub(super) fn details(&self) -> String {
        if let Some((_, details)) = &self.unread {
            return details.clone();
        }
        self.known
            .as_ref()
            .map(|known| preferences::login(&known.start_at_login, self.request()).details)
            .unwrap_or_default()
    }

    fn request(&self) -> Request<'_> {
        Request {
            asking: self.asking(),
            slow: self.login_slow,
            failed: self.login_failed.as_deref(),
        }
    }
}

/// A page the daemon was asked to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Requested {
    page: RequestedPage,
    /// A dialog that works on something was open when it came: it opens after that one.
    waits: bool,
}

impl Machine {
    // ---- The settings ---------------------------------------------------------------------

    /// The daemon is gone: what it keeps is read again, and nothing asked of it is answered.
    pub(super) fn forget_settings(&mut self) {
        self.preferences = Preferences {
            login_waits: self.preferences.login_waits,
            ..Preferences::looking(self.preferences.look)
        };
        // The daemon gives a page once: one that has not opened yet opens when it is back, and no
        // dialog is left to wait for.
        if let Some(requested) = &mut self.requested {
            requested.waits = false;
        }
    }

    pub(super) fn settings_read(&mut self, result: Result<Reply, CallError>) {
        let asked = self.preferences.asking();
        match result {
            Ok(Reply::Settings(settings)) => {
                if let Some(look) = preferences::choice(settings.appearance) {
                    self.preferences.look = look;
                }
                // The state changed: a request that failed before says nothing about it.
                if self
                    .preferences
                    .known
                    .as_ref()
                    .is_some_and(|known| known.start_at_login != settings.start_at_login)
                {
                    self.preferences.login_failed = None;
                }
                self.preferences.known = Some(settings);
                self.preferences.unread = None;
            }
            // The connection's own page says it.
            Err(CallError::Lost) => {}
            Err(CallError::Refused(error)) => self.settings_unread(
                "Asya Drive can't read its settings.",
                &format!("settings_unavailable\n{}", message(error)),
            ),
            Ok(_) | Err(CallError::Unsupported) => self.settings_unread(
                "The background service is another version and has no settings this window can \
                 read. It updates when you log out and back in.",
                &format!("unsupported\n{OTHER_VERSION}"),
            ),
        }
        self.follow_login(asked);
    }

    fn settings_unread(&mut self, trouble: &'static str, details: &str) {
        self.preferences.known = None;
        self.preferences.unread = Some((
            trouble,
            details_from_outside(&format!("Asya Drive error: {details}")),
        ));
    }

    /// Follows how long the desktop is being asked; `asked` is whether it was before.
    fn follow_login(&mut self, asked: bool) {
        let asking = self.preferences.asking();
        if asking && !asked {
            self.preferences.login_waits = self.preferences.login_waits.wrapping_add(1);
            self.effects.push(Effect::Wait(
                Timer::Login(self.preferences.login_waits),
                SLOW,
            ));
        }
        if asking {
            return;
        }
        self.preferences.login_slow = false;
        // Nothing went wrong, so there is nothing to try again: what fails later was asked for by
        // someone else.
        if self.preferences.login_failed.is_none()
            && self
                .preferences
                .known
                .as_ref()
                .is_some_and(|known| known.start_at_login.answer.is_none())
        {
            self.preferences.login_wanted = None;
        }
    }

    /// The desktop has not answered for [`SLOW`].
    pub(super) fn login_takes_long(&mut self, wait: u32) {
        if wait == self.preferences.login_waits && self.preferences.asking() {
            self.preferences.login_slow = true;
        }
    }

    /// A switch of Settings was used.
    pub(super) fn switch(&mut self, switch: Switch, on: bool) {
        if self.page != Page::Settings
            || self.dialog.is_some()
            || !self.online
            || self.preferences.known.is_none()
        {
            return;
        }
        match switch {
            Switch::Login => self.start_at_login(on),
            Switch::Tray => {
                if let Some(on) = self.preferences.tray.choose(on) {
                    self.call(Call::SetTray(on));
                }
            }
            Switch::Metered => {
                if let Some(on) = self.preferences.metered.choose(on) {
                    self.call(Call::SetMetered(on));
                }
            }
        }
    }

    fn start_at_login(&mut self, on: bool) {
        if self.settings_view().login.held || self.preferences.asking() {
            return;
        }
        self.preferences.login = Some(on);
        self.preferences.login_wanted = Some(on);
        self.preferences.login_failed = None;
        self.call(Call::SetLogin(on));
        self.follow_login(false);
    }

    /// **Try again** under starting at login: what was asked for last, or, when that was before
    /// this window opened, the other way than it is.
    pub(super) fn retry_login(&mut self) {
        let on = self
            .preferences
            .known
            .as_ref()
            .and_then(|known| known.start_at_login.on);
        let wanted = self
            .preferences
            .login_wanted
            .unwrap_or(!on.unwrap_or_default());
        self.switch(Switch::Login, wanted);
    }

    /// A row of the Appearance box was chosen; the one it shows changes nothing.
    pub(super) fn choose_appearance(&mut self, choice: Choice) {
        let settings = self.settings_view();
        if self.page != Page::Settings
            || self.dialog.is_some()
            || !self.online
            || !settings.known
            || settings.appearance == Some(choice)
        {
            return;
        }
        let chosen = preferences::appearance(choice);
        if let Some(appearance) = self.preferences.appearance.choose(chosen) {
            self.call(Call::SetAppearance(appearance));
        }
    }

    /// What the daemon said to starting at login.
    pub(super) fn login_answered(&mut self, result: Result<Reply, CallError>) {
        let asked = self.preferences.asking();
        self.preferences.login = None;
        match result {
            Ok(Reply::Login(answer)) => self.login_is(answer),
            Err(CallError::Lost) => {}
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => self.refused(),
            Err(CallError::Refused(error)) => {
                self.preferences.login_failed = Some(message(error));
            }
            Ok(_) | Err(CallError::Unsupported) => {
                self.preferences.login_failed = Some(OTHER_VERSION.to_owned());
            }
        }
        self.follow_login(asked);
    }

    fn login_is(&mut self, answer: StartAtLogin) {
        if let Some(known) = &mut self.preferences.known {
            known.start_at_login = answer;
        }
    }

    /// A setting was saved, or could not be.
    pub(super) fn setting_answered(&mut self, call: &Call, result: &Result<Reply, CallError>) {
        if result.is_ok() {
            self.setting_saved(call);
            return;
        }
        // What was chosen after it goes with it: the page shows what the daemon has.
        match call {
            Call::SetTray(_) => self.preferences.tray = Change::default(),
            Call::SetMetered(_) => self.preferences.metered = Change::default(),
            Call::SetAppearance(_) => self.preferences.appearance = Change::default(),
            _ => {}
        }
        match result {
            Err(CallError::Lost) => {}
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => self.refused(),
            _ => {
                self.toast("Asya Drive couldn't save this setting. Try again.".to_owned());
                self.read(Call::Settings);
            }
        }
    }

    fn setting_saved(&mut self, call: &Call) {
        let preferences = &mut self.preferences;
        // The daemon says so with a signal as well; the switch need not wait for it.
        let next = match *call {
            Call::SetTray(on) => {
                if let Some(known) = &mut preferences.known {
                    known.show_tray = on;
                }
                preferences.tray.saved().map(Call::SetTray)
            }
            Call::SetMetered(on) => {
                if let Some(known) = &mut preferences.known {
                    known.pause_on_metered = on;
                }
                preferences.metered.saved().map(Call::SetMetered)
            }
            Call::SetAppearance(appearance) => {
                if let Some(known) = &mut preferences.known {
                    known.appearance = appearance;
                }
                if let Some(look) = preferences::choice(appearance) {
                    preferences.look = look;
                }
                preferences.appearance.saved().map(Call::SetAppearance)
            }
            _ => None,
        };
        match next {
            Some(call) => {
                self.call(call);
            }
            None => self.read(Call::Settings),
        }
    }

    /// The daemon takes this window for a foreign program.
    pub(super) fn refused(&mut self) {
        if self.dialog.is_none() {
            self.dialog = Some(Dialog::Refused);
        }
    }

    pub(super) fn settings_view(&self) -> SettingsView {
        let preferences = &self.preferences;
        let Some(known) = &preferences.known else {
            let unread = preferences.unread.as_ref();
            return SettingsView {
                trouble: unread.map_or("", |(trouble, _)| *trouble).to_owned(),
                details: unread
                    .map(|(_, details)| details.clone())
                    .unwrap_or_default(),
                retry: if unread.is_some() {
                    Button::new("Try again", Action::ReadSettings)
                        .busy(self.reads.contains_key(&Call::Settings))
                } else {
                    Button::default()
                },
                quit: self.quit_button(),
                ..SettingsView::default()
            };
        };
        let fresh = !self.reads.contains_key(&Call::Settings);
        SettingsView {
            known: true,
            login: preferences::login(&known.start_at_login, preferences.request()),
            tray: preferences::tray(
                known,
                preferences.tray.chosen().unwrap_or(known.show_tray),
                fresh,
            ),
            metered: preferences::metered(
                known,
                preferences
                    .metered
                    .chosen()
                    .unwrap_or(known.pause_on_metered),
            ),
            appearance: preferences::choice(
                preferences.appearance.chosen().unwrap_or(known.appearance),
            ),
            quit: self.quit_button(),
            login_files: if known.start_at_login.on == Some(false) {
                files::without_login(&self.opened_accounts())
            } else {
                String::new()
            },
            quit_files: if self.opened_accounts().is_empty() {
                ""
            } else {
                files::QUITTING
            },
            ..SettingsView::default()
        }
    }

    // ---- Quitting -------------------------------------------------------------------------

    fn quit_button(&self) -> Button {
        Button::new("Quit", Action::Quit).busy(self.calling(&Call::Quit) || self.changes.quits)
    }

    /// **Quit**: the daemon stops, and says so to every window.
    pub(super) fn quit(&mut self) {
        if self.page == Page::Settings
            && self.dialog.is_none()
            && !self.calling(&Call::Quit)
            && !self.changes.quits
            // A choice that waits for its 8 seconds is made first.
            && !self.quits_after_changes()
        {
            self.call(Call::Quit);
        }
    }

    pub(super) fn quit_answered(&mut self, result: &Result<Reply, CallError>) {
        match result {
            // `Quitting` follows, or the daemon is gone already.
            Ok(_) | Err(CallError::Lost) => {}
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => self.refused(),
            Err(_) => self.toast("Asya Drive couldn't quit. Try again.".to_owned()),
        }
    }

    // ---- The page that was asked for ------------------------------------------------------

    /// What `TakeRequestedPage` gave. It gives a page once, so an empty answer changes nothing.
    pub(super) fn page_taken(&mut self, result: Result<Reply, CallError>) {
        if let Ok(Reply::Page(page)) = result
            && (page.page.is_some() || page.account.is_some())
        {
            self.requested = Some(Requested { page, waits: false });
        }
    }

    /// Whether the open dialog works on something that another page would throw away.
    fn dialog_works(&self) -> bool {
        match &self.dialog {
            Some(Dialog::SignIn { .. } | Dialog::ClientId { .. } | Dialog::GoogleClient { .. }) => {
                self.signing_in()
            }
            Some(Dialog::SignOut(out)) => matches!(
                out.stage,
                OutStage::Running | OutStage::Unlock { .. } | OutStage::Checking
            ),
            Some(Dialog::Folder(repair)) => repair.busy,
            _ => false,
        }
    }

    fn signing_in(&self) -> bool {
        self.attempt
            .as_ref()
            .is_some_and(|attempt| attempt.runs() || matches!(attempt.stage, Stage::Finishing(_)))
    }

    /// Whether the page that was asked for opens as soon as enough is known, without the user.
    pub(super) fn opens_requested(&self) -> bool {
        self.requested
            .as_ref()
            .is_some_and(|requested| !requested.waits || self.dialog.is_none())
    }

    /// Opens the page that was asked for, once the accounts are known. It never ends a sign-in,
    /// a sign-out or a change of the folder that is under way: after a dialog it follows, and in
    /// the add-account flow the window says what comes first.
    pub(super) fn open_requested(&mut self) {
        let Some(requested) = &self.requested else {
            return;
        };
        if requested.waits && self.dialog.is_some() {
            return;
        }
        let page = &requested.page;
        let of_account = !matches!(page.page, Some(Wanted::AddAccount | Wanted::Settings));
        let account = page.account.as_ref().or(self.current.as_ref());
        let reads_state = account.is_some_and(|id| {
            [
                Call::Accounts,
                Call::Status(id.clone()),
                Call::Problem(id.clone()),
            ]
            .iter()
            .any(|call| self.reads.contains_key(call))
        });
        if of_account && reads_state {
            // Its setup or its sign-in ended a moment ago: which pages it has is known in the next.
            return;
        }
        if page.sign_in == Some(true)
            && matches!(&self.dialog, Some(Dialog::SignIn { account })
                if page.account.as_ref() == Some(account))
        {
            // It is what the open dialog does.
            self.requested = None;
            return;
        }
        if self.dialog_works() {
            if let Some(requested) = &mut self.requested {
                requested.waits = true;
            }
            return;
        }
        let chooses = page.page == Some(Wanted::ChooseFolders)
            && self.page == Page::Choose
            && page
                .account
                .as_ref()
                .is_none_or(|id| self.current.as_ref() == Some(id));
        if chooses {
            // It is what shows, with what the user chose.
            self.requested = None;
            return;
        }
        if self.page == Page::Choose {
            if self.dialog.is_some() {
                self.close_dialog();
            }
            if self.keeps(Goes::Requested) {
                // It follows the answer: **Keep editing** forgets it.
                if let Some(requested) = &mut self.requested {
                    requested.waits = true;
                }
                return;
            }
        }
        let Some(Requested { page: asked, .. }) = self.requested.take() else {
            return;
        };
        let adding = matches!(self.page, Page::AddAccount { .. });
        if adding && asked.page == Some(Wanted::AddAccount) {
            return;
        }
        if adding && self.signing_in() {
            self.toast(ADDING.to_owned());
            return;
        }
        if self.dialog.is_some() {
            self.close_dialog();
        }
        match asked.page {
            Some(Wanted::AddAccount) => self.add_account(),
            Some(Wanted::Settings) => self.open_settings(tabs::GENERAL),
            page => {
                let here = asked.files_here == Some(true);
                self.open_requested_account(page, asked.account, asked.sign_in, here);
            }
        }
    }

    /// A page of the account with the id `account`, or of the one shown; with `here` that of its files on this computer.
    fn open_requested_account(
        &mut self,
        page: Option<Wanted>,
        account: Option<String>,
        sign_in: Option<bool>,
        here: bool,
    ) {
        let Some(id) = account.or_else(|| self.current.clone()) else {
            return;
        };
        // One that has left since then has no page.
        if self.account(&id).is_none() {
            return;
        }
        let open = match page {
            Some(Wanted::SafetyStop) => matches!(self.page, Page::Stop | Page::StopFiles),
            Some(Wanted::Files) => self.page == Page::Files,
            Some(Wanted::Activity) => self.page == Page::Activity,
            Some(Wanted::Conflicts) => self.page == Page::Conflicts,
            _ => here && self.page == Page::Here,
        };
        // It is the page that shows: opened afresh, it would forget the answers under way and where
        // its list stands.
        if open && self.current.as_ref() == Some(&id) {
            return;
        }
        self.show_account(&id);
        match page {
            Some(Wanted::SafetyStop) => self.review_stop(),
            Some(Wanted::Files) => self.review_files(),
            Some(Wanted::ChooseFolders) => self.choose_folders(),
            Some(Wanted::Activity) => self.show_activity(),
            Some(Wanted::Conflicts) => self.review_conflicts(),
            // One whose files are all kept here by now has no such page.
            _ if here => self.manage_files(),
            // Signed in meanwhile, it needs no dialog.
            _ if sign_in == Some(true)
                && self
                    .account(&id)
                    .is_some_and(|account| account.summary.state == AccountState::SignedOut) =>
            {
                self.sign_in_again(false);
            }
            _ => {}
        }
    }
}
