//! Settings › About › "A new version" (DESIGN §21.2): GitHub is asked only when the user presses the button.
//!
//! What this version is, is read once for each connection; it stays in the computer. A check has the number of
//! its call, and only the answer to the newest one counts: the window ends one by itself, at once, since a
//! cancel can overtake the check it is meant for, which the background service then finishes. A new check
//! waits until the cancel before it was answered, so that the cancel cannot end it.

use std::mem;

use asya_drive_ipc::{DaemonError, types::InstallKind};

use super::{Call, CallError, Clock, Effect, List, Machine, Page, ProjectPage, Reply, message};
use crate::accounts::{
    new_version::{self, Answer, Release, ReleaseAddress, Shown, Told},
    view::{NewVersionView, tabs},
};

/// What the background service says this version is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Build {
    /// Nothing yet.
    #[default]
    Unread,
    /// It is of another version, which can't check for this window: it knows no check, or compares with its
    /// own version. The package it came in, if it says so.
    Other(Option<InstallKind>),
    /// The package it came in, and when it was released, if it was.
    Known(InstallKind, Option<i64>),
}

/// How far a check is.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Stage {
    /// None runs.
    #[default]
    Rest,
    /// One is asked for as soon as the cancel before it was answered.
    Waiting,
    /// One runs: the call with this number.
    Asking(u64),
    /// One ended without a newer version.
    Told(Told),
}

/// The card, as far as it is a state.
#[derive(Debug, Clone, Default)]
pub(super) struct Version {
    build: Build,
    stage: Stage,
    /// A newer version. It stays while the window is open, or until a check says otherwise.
    found: Option<Release>,
    /// Counts what is read out.
    said: u32,
    /// Counts the checks that ended with an answer.
    answers: u32,
}

impl Version {
    /// The connection ended, and with it every call.
    pub(super) fn disconnected(&mut self) {
        self.build = Build::Unread;
        self.stage = Stage::Rest;
    }

    fn is_looking(&self) -> bool {
        matches!(self.stage, Stage::Waiting | Stage::Asking(_))
    }

    fn shown(&self) -> Shown<'_> {
        match (&self.stage, self.build, &self.found) {
            (Stage::Waiting | Stage::Asking(_), ..) => Shown::Asking,
            (_, Build::Unread, _) => Shown::Unread,
            (_, Build::Other(_), _) => Shown::Older,
            (Stage::Told(told), ..) => Shown::Told(told),
            (Stage::Rest, Build::Known(kind, _), Some(release)) => Shown::Newer(release, kind),
            (Stage::Rest, Build::Known(kind, released_at), None) => {
                Shown::Resting(kind, released_at)
            }
        }
    }

    /// The service turned out to be of another version: what a check found says nothing about this one.
    fn is_other(&mut self, kind: Option<InstallKind>) {
        self.build = Build::Other(kind);
        self.found = None;
    }

    fn say(&mut self) {
        self.said = self.said.wrapping_add(1).max(1);
    }

    /// A check ended with an answer.
    fn end(&mut self, stage: Stage) {
        self.stage = stage;
        self.answers = self.answers.wrapping_add(1).max(1);
        self.say();
    }
}

impl Machine {
    /// Whether the card is on screen, under a dialog or not.
    fn on_about(&self) -> bool {
        self.list == List::Known && self.page == Page::Settings && self.tab == tabs::ABOUT
    }

    /// Whether the card's words change as time passes.
    pub(super) fn version_tells_time(&self) -> bool {
        matches!(self.version.shown(), Shown::Told(told) if told.tells_time())
    }

    /// What this version is.
    pub(super) fn build_read(&mut self, result: &Result<Reply, CallError>) {
        let is_other = self.service.is_some();
        let version = &mut self.version;
        match result {
            Ok(Reply::Installed(kind, _)) if is_other => version.is_other(Some(*kind)),
            Ok(Reply::Installed(kind, released_at)) => {
                version.build = Build::Known(*kind, *released_at);
            }
            // The connection says so.
            Err(CallError::Lost) => {}
            Ok(_) | Err(CallError::Refused(_) | CallError::Unsupported) => version.is_other(None),
        }
    }

    /// **Check for a new version** and **Check again**.
    pub(super) fn check_version(&mut self) {
        let offered = matches!(self.version.build, Build::Known(..)) && !self.version.is_looking();
        if !self.on_about() || self.dialog.is_some() || !offered {
            return;
        }
        if self.calling(&Call::CancelNewVersion) {
            self.version.stage = Stage::Waiting;
        } else {
            self.ask_version();
        }
        if self.version.is_looking() {
            self.version.say();
        }
    }

    fn ask_version(&mut self) {
        self.version.stage = self
            .call(Call::CheckNewVersion)
            .map_or(Stage::Rest, Stage::Asking);
    }

    /// Ends a running check in the window, whatever the background service makes of it: whether one ran.
    fn end_check(&mut self) -> bool {
        match mem::take(&mut self.version.stage) {
            Stage::Asking(_) => {
                self.call(Call::CancelNewVersion);
                true
            }
            // Nothing was asked.
            Stage::Waiting => true,
            stage @ (Stage::Rest | Stage::Told(_)) => {
                self.version.stage = stage;
                false
            }
        }
    }

    /// **Cancel**, and Esc on this tab: whether a check ran.
    pub(super) fn cancel_version(&mut self) -> bool {
        let ran = self.on_about() && self.end_check();
        if ran {
            self.version.say();
        }
        ran
    }

    /// After every input: without its tab on screen no check runs, and what one said is over, as it was said
    /// of that moment. Nothing is read out.
    pub(super) fn settle_version(&mut self) {
        if !self.on_about() && !self.end_check() {
            self.version.stage = Stage::Rest;
        }
    }

    /// The cancel was answered: a check that waited for it is asked for.
    pub(super) fn version_cancelled(&mut self, result: &Result<Reply, CallError>) {
        if self.version.stage != Stage::Waiting {
            return;
        }
        if matches!(result, Err(CallError::Lost)) {
            self.version.stage = Stage::Rest;
        } else {
            self.ask_version();
        }
    }

    /// The check with this number ended.
    pub(super) fn version_told(&mut self, request: u64, result: Result<Reply, CallError>) {
        if self.version.stage != Stage::Asking(request) {
            // The user ended it, or it is one before this.
            return;
        }
        let version = &mut self.version;
        match result {
            Ok(Reply::NewVersion(answer, now)) => match Answer::read(*answer, now) {
                Answer::Newer(release) => {
                    version.found = Some(release);
                    version.end(Stage::Rest);
                }
                Answer::Told(told) => {
                    if matches!(told, Told::Newest(..) | Told::Ahead(_) | Told::Nothing) {
                        version.found = None;
                    }
                    version.end(Stage::Told(told));
                }
                Answer::Cancelled => {
                    version.stage = Stage::Rest;
                    version.say();
                }
            },
            Ok(_) => version.end(Stage::Told(Told::failed(None))),
            Err(CallError::Unsupported) => {
                let kind = match version.build {
                    Build::Known(kind, _) => Some(kind),
                    Build::Other(kind) => kind,
                    Build::Unread => None,
                };
                version.is_other(kind);
                version.end(Stage::Rest);
            }
            // The connection says so.
            Err(CallError::Lost) => version.stage = Stage::Rest,
            Err(CallError::Refused(DaemonError::NotAllowed(_))) => {
                version.stage = Stage::Rest;
                self.refused();
            }
            Err(CallError::Refused(error)) => {
                version.end(Stage::Told(Told::failed(Some(&message(error)))));
            }
        }
    }

    /// **Open its page** and **Open the page**: that of the newer version on the card, else the list of all.
    pub(super) fn open_version(&mut self) {
        if !self.on_about() || self.dialog.is_some() {
            return;
        }
        let page = match self.version.shown() {
            Shown::Newer(release, _) => release.page.clone(),
            _ => ReleaseAddress::all(),
        };
        self.effects
            .push(Effect::OpenPage(ProjectPage::Release(page)));
    }

    /// **Copy** beside the command on the card.
    pub(super) fn copy_update_command(&mut self) {
        let Shown::Newer(_, kind) = self.version.shown() else {
            return;
        };
        if let Some(command) = kind.update_command().filter(|_| self.on_about()) {
            self.effects.push(Effect::Copy(command.to_owned()));
            self.toast("Command copied".to_owned());
        }
    }

    /// The details on the card, while it shows some.
    pub(super) fn version_details(&self) -> Option<&str> {
        match self.version.shown() {
            Shown::Told(Told::Failed(details)) if self.on_about() && !details.is_empty() => {
                Some(details)
            }
            _ => None,
        }
    }

    pub(super) fn version_view(&self, clock: &dyn Clock) -> NewVersionView {
        let mut view = new_version::view(self.version.shown(), clock);
        // Installing it takes the folder away for a moment, and what programs have open in it (DESIGN §21.2).
        if view.newer && !self.opened_accounts().is_empty() {
            for text in [&mut view.line, &mut view.spoken] {
                text.push_str(" Close files you have open from Asya Drive first.");
            }
        }
        NewVersionView {
            serial: self.version.said,
            answers: self.version.answers,
            ..view
        }
    }

    /// The caption that names the package.
    pub(super) fn installed(&self) -> &'static str {
        match self.version.build {
            Build::Known(kind, _) | Build::Other(Some(kind)) => new_version::installed(kind),
            Build::Unread | Build::Other(None) => "",
        }
    }
}
