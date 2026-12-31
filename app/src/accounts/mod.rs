//! The account screens (DESIGN §15): the accounts in the sidebar and their pages, adding an
//! account, signing in again and out, and Settings.
//!
//! A [`machine::Machine`] decides what the window shows and asks for; [`Link`] runs it on the
//! Tokio runtime against the [`Session`] the window's connection publishes
//! ([`crate::connection`]). Nothing here waits on the Qt thread: the bridge sends what the user
//! does with [`Link::send`] and draws every [`Report`] it gets back.
//!
//! For each session the link subscribes to the daemon's signals **before** it asks anything, so
//! no change and no step of a sign-in is missed, and reads all of them from one stream, so they
//! are taken in the order the daemon sent them. When the session ends, every call under way is
//! dropped with it; the signals of the same owner on the same connection are followed on, since a
//! sign-in goes on in the daemon when only one call was not answered.
//!
//! - [`view`]: what the window draws, as plain values.
//! - [`rows`]: a list as a model's changes.
//! - [`paged`]: a long list, read page by page.
//! - [`words`]: the texts of every state, reason, error and result.
//! - [`mod@format`]: sizes and times.
//! - [`states`]: the texts of an account that has a sync folder.
//! - [`issues`]: the texts of what does not sync.
//! - [`libraries`]: the texts of `SharePoint` libraries, and what their pages draw.
//! - [`stops`]: the texts of the safety stop.
//! - [`files`]: the texts of files that download when they are opened.
//! - [`places`]: the texts of choosing a folder.
//! - [`new_version`]: the texts about a newer version, and the address of its page.
//! - [`preferences`]: the texts of the settings of Asya Drive itself.
//! - [`tree`] and [`folders`]: the folders of a drive and which of them sync, and their words.
//! - [`choose`]: the desktop's choosers of a folder, a file, and the place of a report.
//! - [`open`]: the browser: a sign-in's page once more, Google's pages, and the project's own; and the
//!   file manager, for a saved report.
//! - [`sealed`]: the secret of a Google client on its way to the daemon.
//!
//! A sign-in's address is taken from the daemon only when it is Microsoft's or Google's sign-in page
//! ([`SignInAddress`]), whose `Debug` leaves out its secrets; it is never logged.

pub mod choose;
pub mod conflicts;
pub mod files;
pub mod folders;
pub mod format;
pub mod issues;
pub mod libraries;
pub mod machine;
pub mod new_version;
pub mod open;
pub mod paged;
pub mod places;
pub mod preferences;
pub mod rows;
pub mod sealed;
pub mod service;
pub mod states;
pub mod stops;
pub mod system;
pub mod tree;
pub mod view;
pub mod words;

use std::{
    sync::{Arc, mpsc as blocking},
    time::Duration,
};

use asya_drive_desktop::SignInAddress;
use asya_drive_ipc::{
    DaemonClient, DaemonError, Error,
    types::{
        ChangeOutcome, ChangeStep, PAGE_MAX, PROVIDER_GOOGLE, PROVIDER_ONEDRIVE, PathsAre,
        SignInStep, SignOutData, SignOutStep, StartFolder, StepData, StopSort, TellBy,
    },
};
use futures_util::StreamExt as _;
use tokio::{
    runtime::Handle,
    sync::{mpsc, watch},
    task::{AbortHandle, JoinHandle, JoinSet},
};
use tracing::{debug, warn};
use zbus::Message;

use crate::{appearance::Choice, connection::Session};
use asya_drive_log::chain;
use format::Clock;
use machine::{Call, CallError, Decision, Effect, Input, Machine, Named, ProjectPage, Reply};
use open::GoogleAddress;
use paged::{Cursor, PAGE};
use tree::TOP;
use view::View;

/// How long the window's end waits for a name on its way to the daemon. Shorter than the time
/// after which a signal to quit ends a window that hangs (`crate::signals::PATIENCE`).
const LAST_WORDS: Duration = Duration::from_secs(2);

/// How often a line that says how long ago something was is drawn anew.
const TICK: Duration = Duration::from_secs(30);

/// How long a call may take before the window says the daemon isn't answering. Every method
/// answers at once and does its work afterwards (its progress comes as signals), except the ones
/// that write the daemon's files or look through a folder, and the ones that wait for the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Calls that only read.
    pub read: Duration,
    /// Calls that start or change something.
    pub change: Duration,
    /// Calls that show something in the file manager, or ask the desktop to start Asya Drive at
    /// login: the daemon waits for the desktop, which may ask the user first. And writing a report
    /// where the user wants it.
    pub desktop: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            read: Duration::from_secs(10),
            change: Duration::from_secs(30),
            desktop: Duration::from_secs(90),
        }
    }
}

/// What the link tells the window.
#[derive(Debug, Clone, PartialEq)]
pub enum Report {
    /// The window shows this now.
    View(Box<View>),
    /// This text goes on the clipboard.
    Copy(String),
    /// This address goes on the clipboard, marked as a secret for clipboard managers.
    CopyAddress(SignInAddress),
    /// The window asks for the desktop's attention.
    Alert,
    /// The account to remember.
    Remember(Option<String>),
    /// The accounts whose libraries are hidden in the sidebar, to be remembered.
    Fold(Vec<String>),
    /// Asya Drive quits: the window closes.
    Quit,
}

/// What the window remembers from last time.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Remembered {
    /// The account shown last.
    pub account: Option<String>,
    /// The accounts whose libraries are hidden in the sidebar.
    pub folded: Vec<String>,
    /// Light, dark or as the desktop is.
    pub look: Choice,
}

/// The running account screens. Dropping it stops them, and every call under way.
#[derive(Debug)]
pub struct Link {
    inputs: mpsc::UnboundedSender<Told>,
    task: JoinHandle<()>,
}

/// What the window tells its link.
#[derive(Debug)]
enum Told {
    /// Something the user did.
    Input(Box<Input>),
    /// The window is closing; the answer says that nothing is left to save.
    Closing(blocking::Sender<()>),
}

impl Link {
    /// Starts on `runtime`, following `sessions`; `remembered` is from last time.
    /// `report` is called with every [`Report`], on the runtime's thread.
    pub fn spawn<F>(
        runtime: &Handle,
        sessions: watch::Receiver<Option<Session>>,
        clock: Arc<dyn Clock>,
        limits: Limits,
        remembered: Remembered,
        report: F,
    ) -> Self
    where
        F: Fn(Report) + Send + Sync + 'static,
    {
        let (inputs, received) = mpsc::unbounded_channel();
        let screens = Screens {
            machine: Machine::new(remembered.account)
                .with_home(home())
                .with_look(remembered.look)
                .with_folded(remembered.folded),
            clock,
            limits,
            shown: View::default(),
            session: None,
            signals: None,
            closing: None,
            work: JoinSet::new(),
            chooser: None,
            report,
        };
        let task = runtime.spawn(screens.run(sessions, received));
        Self { inputs, task }
    }

    /// Something the user did. Never blocks.
    pub fn send(&self, input: Input) {
        // The task ends only when the link is dropped.
        let _ = self.inputs.send(Told::Input(Box::new(input)));
    }

    /// The end of the window: saves what was typed, and waits until the daemon has it, two seconds
    /// at most. Blocks, so it is for the moment after the window has left the screen.
    pub fn finish(&self) {
        let (done, saved) = blocking::channel();
        if self.inputs.send(Told::Closing(done)).is_ok()
            && saved.recv_timeout(LAST_WORDS) == Err(blocking::RecvTimeoutError::Timeout)
        {
            warn!("the daemon did not take a name in time as the window closed");
        }
    }
}

/// The user's home folder, when it is text.
fn home() -> Option<String> {
    std::env::home_dir()?.into_os_string().into_string().ok()
}

impl Drop for Link {
    fn drop(&mut self) {
        self.task.abort();
    }
}

struct Screens<F> {
    machine: Machine,
    clock: Arc<dyn Clock>,
    limits: Limits,
    /// The last view reported.
    shown: View,
    session: Option<Session>,
    /// The daemon's signals, still followed after the session has ended.
    signals: Option<Signals>,
    /// Who waits for the last name to be saved.
    closing: Option<blocking::Sender<()>>,
    /// The calls under way, each giving the input its answer is.
    work: JoinSet<Option<Input>>,
    /// The one that waits for the desktop's save dialog. The dialog closes with it.
    chooser: Option<AbortHandle>,
    report: F,
}

impl<F: Fn(Report) + Send + Sync + 'static> Screens<F> {
    async fn run(
        mut self,
        mut sessions: watch::Receiver<Option<Session>>,
        mut received: mpsc::UnboundedReceiver<Told>,
    ) {
        let first = sessions.borrow_and_update().clone();
        self.open(first).await;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            if !self.machine.saving()
                && let Some(closing) = self.closing.take()
            {
                // Nobody waits any more when this fails.
                let _ = closing.send(());
            }
            tokio::select! {
                // The session first: an answer or a signal of one that has ended is dropped.
                biased;
                changed = sessions.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let session = sessions.borrow_and_update().clone();
                    self.open(session).await;
                }
                signal = next(&mut self.signals) => match signal {
                    Some(message) => {
                        if let Some(input) = read_signal(&message) {
                            self.handle(input);
                        }
                    }
                    // The connection closed; its own watch says so, and the session ends.
                    None => self.signals = None,
                },
                Some(done) = self.work.join_next() => match done {
                    Ok(Some(input)) => self.handle(input),
                    Ok(None) => {}
                    Err(error) if error.is_cancelled() => {}
                    Err(error) => {
                        warn!(error = %chain(&error), "a call of the account screens failed to finish");
                        if let Some(session) = &self.session {
                            session.timed_out();
                        }
                    }
                },
                input = received.recv() => match input {
                    Some(Told::Input(input)) => self.handle(*input),
                    Some(Told::Closing(closing)) => {
                        self.handle(Input::Closing);
                        self.closing = Some(closing);
                    }
                    None => return,
                },
                _ = tick.tick(), if self.machine.follows_time() => self.draw(),
            }
        }
    }

    /// Ends the session before and starts `session`: listens first, asks second.
    async fn open(&mut self, session: Option<Session>) {
        self.work.abort_all();
        // Finished calls that were not taken yet are dropped too: they answered the old session.
        while self.work.join_next().await.is_some() {}
        self.session = None;
        self.handle(Input::Disconnected);
        let Some(session) = session else { return };
        let from = Source::of(session.client());
        // The same daemon on the same connection: what it said since the session before is still
        // to be read, and nothing of it may be read twice.
        if self
            .signals
            .as_ref()
            .is_none_or(|signals| signals.from != from)
        {
            self.signals = None;
            let listening =
                tokio::time::timeout(self.limits.read, session.client().signals()).await;
            let stream = match listening {
                Ok(Ok(stream)) => stream,
                Ok(Err(error)) => {
                    warn!(error = %chain(&error), "cannot listen to the daemon's signals");
                    session.failed(&error);
                    return;
                }
                Err(_) => {
                    session.timed_out();
                    return;
                }
            };
            self.signals = Some(Signals { from, stream });
        }
        let version = session.version().to_owned();
        self.session = Some(session);
        self.handle(Input::Connected(version));
    }

    fn handle(&mut self, input: Input) {
        debug!(kind = input_kind(&input), "account screens input");
        for effect in self.machine.handle(input) {
            self.carry_out(effect);
        }
        self.draw();
    }

    fn draw(&mut self) {
        let view = self.machine.view(self.clock.as_ref());
        if view != self.shown {
            self.shown = view.clone();
            (self.report)(Report::View(Box::new(view)));
        }
    }

    #[allow(clippy::too_many_lines, reason = "one table: how each effect is done")]
    fn carry_out(&mut self, effect: Effect) {
        let Some(session) = &self.session else {
            // Nothing is asked without a session; what needs none is still done.
            match effect {
                Effect::Copy(text) => (self.report)(Report::Copy(text)),
                Effect::Remember(account) => (self.report)(Report::Remember(account)),
                Effect::Fold(accounts) => (self.report)(Report::Fold(accounts)),
                // The daemon may be gone before its last signal is read.
                Effect::Quit => (self.report)(Report::Quit),
                _ => {}
            }
            return;
        };
        match effect {
            Effect::Call(request, call) => {
                let session = session.clone();
                let limits = self.limits;
                let clock = Arc::clone(&self.clock);
                self.work.spawn(async move {
                    let result = answer(&session, call, limits)
                        .await
                        .map(|reply| reply.at(clock.now()));
                    Some(Input::Answered(request, result))
                });
            }
            Effect::Copy(text) => (self.report)(Report::Copy(text)),
            Effect::CopyAddress(address) => (self.report)(Report::CopyAddress(address)),
            Effect::OpenAddress(id, address) => {
                let connection = session.client().connection().clone();
                self.work.spawn(async move {
                    open::sign_in(connection, &address)
                        .await
                        .map(|opened| Input::AddressOpened(id, opened))
                });
            }
            Effect::OpenPage(page) => self.open_page(page),
            Effect::OpenGoogle(address) => {
                let connection = session.client().connection().clone();
                self.work.spawn(async move {
                    (!open::google(&connection, &address).await)
                        .then_some(Input::GoogleNotOpened(address))
                });
            }
            Effect::OpenSite(address) => {
                let connection = session.client().connection().clone();
                self.work.spawn(async move {
                    (!open::site(&connection, &address).await)
                        .then_some(Input::SiteNotOpened(address))
                });
            }
            Effect::ChooseClientFile => {
                let connection = session.client().connection().clone();
                self.work.spawn(async move {
                    Some(Input::ClientFile(choose::client_file(&connection).await))
                });
            }
            Effect::OpenDropped(address) => {
                self.work
                    .spawn(async move { Some(Input::ClientFile(choose::opened(address).await)) });
            }
            Effect::ChooseReportPlace(question) => {
                let connection = session.client().connection().clone();
                let name = format::report_name(self.clock.as_ref());
                self.chooser = Some(self.work.spawn(async move {
                    let place = choose::report_place(connection, name).await;
                    Some(Input::ReportPlace(question, place))
                }));
            }
            Effect::CloseReportPlace => {
                if let Some(chooser) = self.chooser.take() {
                    chooser.abort();
                }
            }
            Effect::OpenReportFile(question, address) => {
                self.work.spawn(async move {
                    Some(Input::ReportFile(
                        question,
                        choose::report_file(address).await,
                    ))
                });
            }
            Effect::ShowReport(file) => {
                let connection = session.client().connection().clone();
                self.work.spawn(async move {
                    let shown = open::report(connection, &file).await;
                    Some(Input::ReportShown(file, shown))
                });
            }
            Effect::Alert => (self.report)(Report::Alert),
            Effect::Remember(account) => (self.report)(Report::Remember(account)),
            Effect::Fold(accounts) => (self.report)(Report::Fold(accounts)),
            Effect::Quit => (self.report)(Report::Quit),
            Effect::Wait(timer, time) => {
                self.work.spawn(async move {
                    tokio::time::sleep(time).await;
                    Some(Input::Elapsed(timer))
                });
            }
            Effect::ChooseFiles { folders, from } => {
                let connection = session.client().connection().clone();
                self.work.spawn(async move {
                    let chosen = choose::several(&connection, folders, from).await;
                    Some(Input::FilesChosen(chosen))
                });
            }
            Effect::ChooseFolder(from) => {
                let connection = session.client().connection().clone();
                self.work.spawn(async move {
                    let choice = choose::folder(&connection, from.as_deref()).await;
                    Some(Input::FolderChosen(choice))
                });
            }
        }
    }

    fn open_page(&mut self, page: ProjectPage) {
        let Some(session) = &self.session else { return };
        let connection = session.client().connection().clone();
        self.work.spawn(async move {
            (!open::project(&connection, &page).await).then_some(Input::PageNotOpened(page))
        });
    }
}

/// The daemon's signals, and whose they are.
struct Signals {
    from: Source,
    stream: asya_drive_ipc::Signals,
}

/// A daemon as one connection of the window sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Source {
    /// The window's connection.
    connection: Option<String>,
    /// The daemon's.
    owner: String,
}

impl Source {
    fn of(client: &DaemonClient) -> Self {
        Self {
            connection: client.connection().unique_name().map(ToString::to_string),
            owner: client.owner().unique_name().to_string(),
        }
    }
}

/// The next signal; never ready without a stream.
async fn next(signals: &mut Option<Signals>) -> Option<Message> {
    match signals {
        Some(signals) => signals.stream.next().await,
        None => std::future::pending().await,
    }
}

/// What a signal says; `None` for one this version does not know, or whose arguments it cannot
/// read.
fn read_signal(message: &Message) -> Option<Input> {
    let header = message.header();
    let member = header.member()?.as_str();
    let body = message.body();
    let input = match member {
        "AccountsChanged" => Ok(Input::AccountsChanged),
        "AccountChanged" => body.deserialize::<String>().map(Input::AccountChanged),
        "PendingChangeFinished" => body
            .deserialize::<(String, ChangeOutcome)>()
            .map(|(change, outcome)| Input::ChangeFinished(change, outcome)),
        "FolderTreeChanged" => body.deserialize::<String>().map(Input::TreeChanged),
        "SyncProgressChanged" => body.deserialize::<String>().map(Input::ProgressChanged),
        "ConflictsChanged" => body.deserialize::<String>().map(Input::ConflictsChanged),
        "ActivityChanged" => body.deserialize::<String>().map(Input::ActivityChanged),
        "SyncIssuesChanged" => body.deserialize::<String>().map(Input::IssuesChanged),
        "FilesHereChanged" => body.deserialize::<String>().map(Input::FilesHereChanged),
        "SettingsChanged" => Ok(Input::SettingsChanged),
        "PageRequested" => Ok(Input::PageRequested),
        "Quitting" => Ok(Input::Quitting),
        "SignInProgress" => body
            .deserialize::<(String, String, StepData)>()
            .map(|(id, step, data)| Input::SignIn(id, SignInStep::from_wire(&step, data))),
        "SignOutProgress" => body
            .deserialize::<(String, String, SignOutData)>()
            .map(|(id, step, data)| Input::SignOut(id, SignOutStep::from_wire(&step, data))),
        _ => return None,
    };
    input
        .inspect_err(|error| warn!(member, %error, "a signal of the daemon cannot be read"))
        .ok()
}

/// How long the answer to `call` may take.
const fn limit(call: &Call, limits: Limits) -> Duration {
    match call {
        Call::Accounts
        | Call::RedirectUri
        | Call::Status(_)
        | Call::Problem(_)
        | Call::Storage(_)
        | Call::Details(_)
        | Call::Tree(_)
        | Call::Selection(_)
        | Call::Summary(_)
        | Call::Change(_, ChangeStep::Hold | ChangeStep::Release)
        | Call::Folder(_)
        | Call::Progress(_)
        | Call::Activity(_)
        | Call::Entries(..)
        | Call::Issues(_)
        | Call::IssueItems(..)
        | Call::IssueIds(..)
        | Call::WebPage(..)
        | Call::Stops(_)
        | Call::StopPreview(..)
        | Call::StopFiles(..)
        | Call::FilesHere(_)
        | Call::Kept(..)
        | Call::FreedUp(..)
        | Call::StopFetch(..)
        | Call::NotOpened(_)
        | Call::DismissNotOpened(_)
        | Call::DismissReadOnly(_)
        | Call::Settings
        | Call::TakePage
        | Call::Providers
        | Call::Installed
        | Call::Libraries
        | Call::LibraryDetails(_)
        | Call::FindFolder(..)
        | Call::CancelNewVersion
        | Call::CheckClient(..)
        | Call::GooglePage(..)
        | Call::CopyAddress(_)
        | Call::OpenAddress(_) => limits.read,
        // A report may go to a server, which is as slow.
        Call::OpenFolder(_)
        | Call::ShowFile(..)
        | Call::SetLogin(_)
        | Call::SaveDiagnostics(..) => limits.desktop,
        // Also `Level`, though it reads: its row offers to try again long before, and one folder that is
        // slow doesn't take the window away. And `Conflicts`, for which the background service looks at the
        // disk, which can be slow by itself. And `CheckNewVersion`, which waits for GitHub 15 seconds at most. And
        // what asks Microsoft about sites and libraries.
        _ => limits.change,
    }
}

/// Calls the daemon and says what it answered; a call without an answer is told to the
/// connection, whose page takes the window over.
async fn answer(session: &Session, call: Call, limits: Limits) -> Result<Reply, CallError> {
    let limit = limit(&call, limits);
    let member = member(&call);
    let files = is_about_files(&call);
    let outcome = tokio::time::timeout(limit, ask(session.client(), call)).await;
    match outcome {
        Ok(Ok(reply)) => Ok(reply),
        Ok(Err(error)) => {
            let sorted = sort(&error);
            if files && is_unreadable(&error, &sorted) {
                warn!(member, error = %chain(&error), "what the daemon answered can't be read");
                return Ok(Reply::Unreadable);
            }
            // Every message of the daemon's own is written for its user; what Microsoft said
            // stays out of the log (it is in the details).
            match &sorted {
                CallError::Refused(_) => debug!(member, "the daemon refused a call"),
                CallError::Unsupported if matches!(error, Error::NotSupported(_)) => {
                    debug!(member, "the daemon doesn't have this");
                }
                CallError::Unsupported => {
                    warn!(member, error = %chain(&error), "the daemon does not know a call");
                }
                CallError::Lost if gone(&error) => {}
                CallError::Lost => {
                    warn!(member, error = %chain(&error), "a call to the daemon failed");
                    session.failed(&error);
                }
            }
            Err(sorted)
        }
        Err(_) => {
            warn!(member, "the daemon did not answer a call in time");
            session.timed_out();
            Err(CallError::Lost)
        }
    }
}

/// The calls about files on demand whose answer matters even when it can't be read: that they were heard says
/// that something may have been changed, and that the daemon has files on demand.
const fn is_about_files(call: &Call) -> bool {
    matches!(
        call,
        Call::FilesHere(_)
            | Call::ChangeFiles(..)
            | Call::PlaceForFiles(..)
            | Call::KeepEverythingIn(..)
            | Call::Kept(..)
            | Call::SetKept(..)
            | Call::FreeUp(..)
            | Call::FreedUp(..)
            | Call::NotOpened(_)
    )
}

/// The daemon knows the call and did not refuse it, so it is not known what came of it. Only
/// [`Error::NotSupported`] says that nothing did.
fn is_unreadable(error: &Error, sorted: &CallError) -> bool {
    *sorted == CallError::Unsupported && !matches!(error, Error::NotSupported(_))
}

/// The daemon left the bus during the call: the watch on its name says so, better.
fn gone(error: &Error) -> bool {
    matches!(error, Error::NotRunning)
        || matches!(error, Error::Call(zbus::Error::FDO(fdo))
            if matches!(**fdo, zbus::fdo::Error::NoReply(_)))
        || matches!(error, Error::Call(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.NoReply")
}

/// Whose failure it is: the daemon's own answer, a daemon of another version, or no answer.
fn sort(error: &Error) -> CallError {
    match error {
        // Files on demand, which this daemon has not. It says so with an error of its own, or doesn't know the
        // call at all.
        Error::NotSupported(_) => return CallError::Unsupported,
        // Refused before it was sent, for the same reason the daemon would have given.
        Error::Paths(error) => {
            return CallError::Refused(DaemonError::InvalidArgument(error.to_string()));
        }
        _ => {}
    }
    if let Some(refused) = error.daemon_error() {
        return CallError::Refused(refused);
    }
    if gone(error) {
        return CallError::Lost;
    }
    match error {
        // Error replies the client counts as the service's (an unknown method), and answers of
        // another type than this version's.
        Error::Call(
            zbus::Error::MethodError(..)
            | zbus::Error::FDO(_)
            | zbus::Error::IncorrectType
            | zbus::Error::SignatureMismatch(..)
            | zbus::Error::MissingField
            | zbus::Error::InvalidReply
            // What the values' own readers say of a field they cannot take.
            | zbus::Error::Failure(_),
        ) => CallError::Unsupported,
        _ => CallError::Lost,
    }
}

async fn ask(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    Ok(match call {
        Call::Accounts => Reply::Accounts(client.list_accounts().await?),
        Call::RedirectUri => Reply::RedirectUri(client.redirect_uri().await?),
        Call::Status(id) => Reply::Status(client.account_status(&id).await?),
        Call::Problem(id) => Reply::Problem(client.account_problem(&id).await?),
        Call::Storage(id) => Reply::Storage(client.account_storage(&id).await?),
        Call::Details(id) => Reply::Details(client.account_details(&id).await?),
        Call::CheckNow(id) => {
            client.check_now(&id).await?;
            Reply::Done
        }
        Call::Unlock => {
            client.unlock_keyring().await?;
            Reply::Done
        }
        Call::BeginSignIn(client_id) => Reply::Started(
            client
                .begin_sign_in(PROVIDER_ONEDRIVE, client_id.as_deref())
                .await?,
        ),
        Call::SignInAgain(id) => Reply::Started(client.reauthenticate_account(&id).await?),
        Call::SetClientId(id, client_id) => {
            Reply::Started(client.set_client_id(&id, client_id.as_deref()).await?)
        }
        Call::CancelSignIn(id) => {
            client.cancel_sign_in(&id).await?;
            Reply::Done
        }
        Call::CopyAddress(id) | Call::OpenAddress(id) => {
            let address = client.sign_in_address(&id).await?;
            // Why it was refused is said, never the address.
            SignInAddress::new(&address)
                .map(Reply::Address)
                .map_err(|error| {
                    warn!(%error, "the daemon's sign-in address is not used");
                    Error::Call(zbus::Error::InvalidReply)
                })?
        }
        Call::Rename(id, name) => Reply::Renamed(client.rename_account(&id, &name).await?),
        Call::SignOut(id, defer) => {
            Reply::Started(client.sign_out(&id, Call::when_unreachable(defer)).await?)
        }
        Call::CancelSignOut(id) => {
            client.cancel_sign_out(&id).await?;
            Reply::Done
        }
        Call::Report(shown) => {
            client
                .report_view(shown.account.as_deref(), shown.page, shown.focused)
                .await?;
            Reply::Done
        }
        call => ask_syncing(client, call).await?,
    })
}

/// The calls about an account's sync folder.
async fn ask_syncing(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    let setup = |answer| Reply::Setup(Box::new(answer));
    let check = |check| Reply::Check(Box::new(check));
    Ok(match call {
        Call::ProposedFolder(id) => Reply::Path(client.proposed_sync_root(&id).await?),
        Call::CheckFolder(id, path) | Call::CheckForDrive(id, path) => {
            check(client.check_sync_root(&id, &path).await?)
        }
        Call::FinishSetup(id, token, excluded) => {
            setup(client.finish_setup(&id, &token, &texts(&excluded)).await?)
        }
        Call::Tree(id) => Reply::Tree(client.folder_tree_status(&id).await?),
        Call::LocateFolder(id, path) | Call::CountFolder(id, path) => {
            check(client.locate_sync_root(&id, &path).await?)
        }
        Call::UseFolder(id, token) => setup(client.use_sync_root(&id, &token).await?),
        Call::DownloadAgain(id) => setup(client.download_again(&id).await?),
        Call::GoOnWithFolder(id, files, more) => {
            setup(client.continue_with_folder(&id, files, more).await?)
        }
        Call::PrepareAdopt(id) => Reply::Adoption(client.prepare_adopt_drive(&id).await?),
        Call::AdoptDrive(id, token) => {
            Reply::Adopted(client.adopt_replaced_drive(&id, &token).await?)
        }
        Call::AdoptIn(id, token) => setup(client.adopt_drive_in_folder(&id, &token).await?),
        Call::SyncBothWays(id) => {
            client.sync_both_ways(&id).await?;
            Reply::Done
        }
        Call::Folder(id) => Reply::Folder(client.sync_root_status(&id).await?),
        Call::Progress(id) => Reply::Progress(client.sync_progress(&id).await?),
        Call::Activity(id) => Reply::Activity(client.activity(&id, None, Call::RECENT).await?),
        // The window has no activation token to pass on: Qt gives none for a click.
        Call::OpenFolder(id) => Reply::Shown(client.open_sync_root(&id, None).await?),
        Call::ShowFile(id, path) => Reply::Shown(client.show_in_folder(&id, &path, None).await?),
        Call::Pause(id) => {
            client.pause(&id).await?;
            Reply::Done
        }
        Call::Resume(id) => {
            client.resume(&id).await?;
            Reply::Done
        }
        call => ask_files(client, call).await?,
    })
}

/// The calls about files on demand.
async fn ask_files(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    let named = |named: &Named| {
        if named.on_drive {
            PathsAre::Drive
        } else {
            PathsAre::Local
        }
    };
    Ok(match call {
        Call::FinishSetupAs(id, token, excluded, files) => Reply::Setup(Box::new(
            client
                .finish_setup_as(&id, token.as_deref(), &texts(&excluded), files)
                .await?,
        )),
        Call::FilesHere(id) => Reply::FilesHere(Box::new(client.files_here(&id).await?)),
        Call::ChangeFiles(id, files, free_up) => {
            Reply::FilesChanged(Box::new(client.change_files(&id, files, free_up).await?))
        }
        Call::PlaceForFiles(id, within) => Reply::Check(Box::new(
            client.place_for_files(&id, within.as_deref()).await?,
        )),
        Call::KeepEverythingIn(id, path) => {
            Reply::FilesChanged(Box::new(client.keep_everything_in(&id, &path).await?))
        }
        Call::Kept(id, after, limit) => Reply::Kept(
            client
                .list_always_kept(&id, after.as_deref(), limit)
                .await?,
        ),
        Call::SetKept(id, files, kept) => {
            // Only what ends something can be taken back.
            let grace = if kept { 0 } else { Call::GRACE };
            let paths = (named(&files), files.paths.as_slice());
            Reply::Files(Box::new(
                client
                    .set_always_kept(Some(&id), paths, (kept, grace), TellBy::Answer)
                    .await?,
            ))
        }
        Call::FreeUp(id, files) => {
            let paths = (named(&files), files.paths.as_slice());
            Reply::Files(Box::new(
                client
                    .free_up_space(Some(&id), paths, Call::GRACE, TellBy::Answer)
                    .await?,
            ))
        }
        Call::FreedUp(id, change) => Reply::Freed(Box::new(client.freed_up(&id, &change).await?)),
        Call::StopFetch(id, fetch) => {
            client.stop_fetch(&id, fetch).await?;
            Reply::Done
        }
        Call::NotOpened(id) => Reply::NotOpened(Box::new(client.files_not_opened(&id).await?)),
        Call::DismissNotOpened(id) => {
            client.dismiss_files_not_opened(&id).await?;
            Reply::Done
        }
        call => ask_folders(client, call).await?,
    })
}

/// The ids as the client takes them.
fn texts(ids: &[String]) -> Vec<&str> {
    ids.iter().map(String::as_str).collect()
}

/// The calls about the folders of the drive, and which of them sync.
async fn ask_folders(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    Ok(match call {
        Call::Level(id, ask) => {
            let folder = Some(ask.folder.as_str()).filter(|folder| *folder != TOP);
            let after = ask
                .after
                .as_ref()
                .map(|(name, id)| (name.as_str(), id.as_str()));
            if ask.others {
                let page = client
                    .list_remote_others(&id, folder, after, tree::PAGE)
                    .await?;
                Reply::Others(page)
            } else {
                let page = client
                    .list_remote_folders(&id, folder, after, tree::PAGE)
                    .await?;
                Reply::Folders(Box::new(page))
            }
        }
        Call::Selection(id) => Reply::Selection(client.selection(&id).await?.excluded),
        Call::Summary(id) => Reply::Summary(client.folder_tree_summary(&id).await?),
        Call::Weigh(id, choice, token) => Reply::Preview(Box::new(
            client
                .preview_selection(
                    &id,
                    &texts(&choice.excluded),
                    &texts(&choice.include),
                    token.as_deref(),
                )
                .await?,
        )),
        Call::Apply(id, choice, grace) => Reply::Applied(
            client
                .apply_selection(
                    &id,
                    &texts(&choice.excluded),
                    &texts(&choice.include),
                    grace,
                )
                .await?,
        ),
        Call::Change(change, step) => {
            client.pending_change(&change, step).await?;
            Reply::Done
        }
        call => ask_lists(client, call).await?,
    })
}

/// The calls about what does not sync, what was done, and the safety stop.
async fn ask_lists(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    Ok(match call {
        Call::Issues(id) => Reply::Issues(client.sync_issues(&id).await?),
        Call::IssueItems(id, group, section, cursor) => {
            let after = match &cursor {
                Cursor::After(item) => Some(item.as_str()),
                _ => None,
            };
            Reply::IssueItems(
                client
                    .sync_issue_items(&id, group, section, after, PAGE)
                    .await?,
            )
        }
        Call::RetryIssues(id, group) => {
            client.retry_sync_issues(&id, group).await?;
            Reply::Done
        }
        Call::DismissIssues(id, group) => {
            client.dismiss_sync_issues(&id, group).await?;
            Reply::Done
        }
        Call::DismissNotices(id, group, until) => {
            client.dismiss_notices(&id, group, until).await?;
            Reply::Done
        }
        Call::Entries(id, cursor) => {
            let before = match cursor {
                Cursor::Before(entry) => Some(entry),
                _ => None,
            };
            Reply::Activity(client.activity(&id, before, PAGE).await?)
        }
        Call::Stops(id) => Reply::Stops(client.safety_stops(&id).await?),
        Call::StopPreview(id, stop) => Reply::StopFiles(
            client
                .safety_stop_files(&id, &stop, 0, Call::PREVIEW, StopSort::Name)
                .await?,
        ),
        Call::StopFiles(id, stop, sort, cursor) => {
            let offset = match cursor {
                Cursor::Offset(rows) => rows,
                _ => 0,
            };
            Reply::StopFiles(
                client
                    .safety_stop_files(&id, &stop, offset, PAGE, sort)
                    .await?,
            )
        }
        Call::AnswerStop(id, stop, choice) => {
            Reply::StopAnswer(client.resolve_safety_stop(&id, &stop, choice).await?)
        }
        call => ask_documents(client, call).await?,
    })
}

/// The calls about the documents of a Google account that have a link here.
async fn ask_documents(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    Ok(match call {
        Call::IssueIds(id, group, section, after) => Reply::IssueItems(
            client
                .sync_issue_items(&id, group, section, after.as_deref(), PAGE_MAX)
                .await?,
        ),
        Call::AnswerLinks(id, answer, items) => Reply::Taken(
            client
                .answer_deleted_links(&id, &texts(&items), answer)
                .await?,
        ),
        Call::RestoreDocuments(id, items) => {
            Reply::Taken(client.restore_documents(&id, &texts(&items)).await?)
        }
        Call::WebPage(id, item) => {
            let address = client.web_page(&id, item.as_deref()).await?;
            let checked = if item.is_some() {
                GoogleAddress::of_item(&address)
            } else {
                GoogleAddress::of_trash(&address)
            };
            Reply::GooglePage(checked.ok_or_else(|| {
                warn!("the daemon's address of a page of Google Drive is not used");
                Error::Call(zbus::Error::InvalidReply)
            })?)
        }
        call => ask_conflicts(client, call).await?,
    })
}

/// The calls about files that changed in two places.
async fn ask_conflicts(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    Ok(match call {
        Call::Conflicts(id, cursor) => {
            let before = match cursor {
                Cursor::Before(conflict) => Some(conflict),
                _ => None,
            };
            Reply::Conflicts(client.conflicts(&id, before, PAGE).await?)
        }
        Call::ConflictIds(id, before) => {
            Reply::Conflicts(client.conflicts(&id, Some(before), PAGE_MAX).await?)
        }
        Call::Decide(id, decided) => Reply::Decided(match decided.decision {
            Decision::Keep {
                conflict,
                generation,
                keep,
            } => {
                let shown = (conflict, generation.as_str());
                client
                    .keep_conflict_version(&id, shown, keep, Call::GRACE)
                    .await?
            }
            Decision::Both(conflict) => client.review_conflict(&id, conflict, Call::GRACE).await?,
            Decision::All(ids) => client.review_conflicts(&id, &ids, Call::GRACE).await?,
        }),
        call => ask_daemon(client, call).await?,
    })
}

/// The calls about Asya Drive itself, and the network an account syncs on.
async fn ask_daemon(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    Ok(match call {
        Call::Settings => Reply::Settings(client.settings().await?),
        Call::SetLogin(on) => Reply::Login(client.set_start_at_login(on).await?),
        Call::SetTray(shown) => {
            client.set_show_tray(shown).await?;
            Reply::Done
        }
        Call::SetMetered(on) => {
            client.set_pause_on_metered(on).await?;
            Reply::Done
        }
        Call::SetAppearance(appearance) => {
            client.set_appearance(appearance).await?;
            Reply::Done
        }
        Call::TakePage => Reply::Page(client.take_requested_page().await?),
        Call::Installed => {
            let kind = client.install_kind().await?;
            Reply::Installed(kind, client.released_at().await?)
        }
        Call::CheckNewVersion => {
            // When that was is set where the clock is.
            Reply::NewVersion(Box::new(client.check_new_version().await?), 0)
        }
        Call::CancelNewVersion => {
            client.cancel_new_version().await?;
            Reply::Done
        }
        Call::PrepareDiagnostics(names) => {
            Reply::Diagnostics(Box::new(client.prepare_diagnostics(names).await?))
        }
        Call::SaveDiagnostics(id, file) => {
            client.save_diagnostics(&id, file.file.file()).await?;
            Reply::Done
        }
        Call::Quit => {
            client.quit().await?;
            Reply::Done
        }
        Call::SyncAnyway(id) => {
            client.sync_anyway(&id).await?;
            Reply::Done
        }
        call => ask_google(client, call).await?,
    })
}

/// The calls about what accounts can be added of, and a Google account's client.
async fn ask_google(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    Ok(match call {
        Call::Providers => Reply::Providers(client.providers().await?),
        Call::ReadClientFile(file) => {
            Reply::Client(Box::new(client.read_client_file(file.file()).await?))
        }
        Call::CheckClient(id, secret) => {
            Reply::ClientChecked(client.check_client(&id, secret.file()).await?)
        }
        Call::UseClientOf(id) => Reply::Client(Box::new(client.use_client_of(&id).await?)),
        Call::DropClient(draft) => {
            client.drop_client(&draft).await?;
            Reply::Done
        }
        Call::BeginWithClient(draft) => Reply::Started(
            client
                .begin_sign_in_with_client(PROVIDER_GOOGLE, &draft)
                .await?,
        ),
        Call::SetClient(id, draft) => Reply::Started(client.set_client(&id, &draft).await?),
        Call::GooglePage(id, draft, page, _) => {
            let address = client
                .google_page(id.as_deref(), draft.as_deref(), page)
                .await?;
            Reply::GooglePage(GoogleAddress::of(page, &address).ok_or_else(|| {
                warn!(
                    ?page,
                    "the daemon's address of a page of Google's is not used"
                );
                Error::Call(zbus::Error::InvalidReply)
            })?)
        }
        call => ask_libraries(client, call).await?,
    })
}

/// The calls about `SharePoint` libraries, and the permissions an account can be given besides.
async fn ask_libraries(client: &DaemonClient, call: Call) -> Result<Reply, Error> {
    Ok(match call {
        Call::Libraries => Reply::Libraries(client.list_libraries().await?),
        Call::LibraryDetails(id) => {
            Reply::LibraryDetails(Box::new(client.library_details(&id).await?))
        }
        Call::SitesAccess(id, again) => {
            Reply::SitesAccess(Box::new(client.sites_access(&id, again).await?))
        }
        Call::BeginPermission(id, permission) => {
            Reply::Started(client.begin_permission(&id, permission).await?)
        }
        Call::FindSites(id, words, next) => Reply::Sites(Box::new(
            client.find_sites(&id, &words, next.as_deref()).await?,
        )),
        Call::SiteLibraries(id, site, next) => Reply::SiteLibraries(Box::new(
            client.site_libraries(&id, &site, next.as_deref()).await?,
        )),
        Call::LookAtAddress(id, address) => {
            Reply::AddressAt(Box::new(client.look_at_address(&id, &address).await?))
        }
        Call::Shortcuts(id) => Reply::Shortcuts(Box::new(client.library_shortcuts(&id).await?)),
        Call::AddLibrary(id, drive, folder) => {
            let folder = folder.map(|(id, name)| StartFolder { id, name });
            Reply::LibraryAdded(Box::new(
                client.add_library(&id, &drive, folder.as_ref()).await?,
            ))
        }
        Call::StopLibrary(id) => {
            client.stop_library(&id).await?;
            Reply::Done
        }
        Call::CancelLibrary(id) => Reply::Cancelled(client.cancel_library(&id).await?),
        Call::DismissReadOnly(id) => {
            client.dismiss_read_only(&id).await?;
            Reply::Done
        }
        Call::TryWriting(id) => {
            client.try_writing_again(&id).await?;
            Reply::Done
        }
        // Where the folder is: what is in it is read with the tree.
        Call::FindFolder(id, folder) => Reply::Folders(Box::new(
            client
                .list_remote_folders(&id, Some(&folder), None, 1)
                .await?,
        )),
        // Every other call is taken by the functions before.
        _ => Reply::Done,
    })
}

/// The member a call goes to, for the log: arguments can hold names.
#[expect(clippy::too_many_lines, reason = "one arm for each call")]
fn member(call: &Call) -> &'static str {
    match call {
        Call::Accounts => "ListAccounts",
        Call::RedirectUri => "RedirectUri",
        Call::Status(_) => "AccountStatus",
        Call::Problem(_) => "AccountProblem",
        Call::Storage(_) => "AccountStorage",
        Call::Details(_) => "AccountDetails",
        Call::CheckNow(_) => "CheckNow",
        Call::Unlock => "UnlockKeyring",
        Call::BeginSignIn(_) => "BeginSignIn",
        Call::SignInAgain(_) => "ReauthenticateAccount",
        Call::SetClientId(..) => "SetClientId",
        Call::CancelSignIn(_) => "CancelSignIn",
        Call::CopyAddress(_) | Call::OpenAddress(_) => "SignInAddress",
        Call::Rename(..) => "RenameAccount",
        Call::SignOut(..) => "SignOut",
        Call::CancelSignOut(_) => "CancelSignOut",
        Call::Report(_) => "ReportView",
        Call::ProposedFolder(_) => "ProposedSyncRoot",
        Call::CheckFolder(..) | Call::CheckForDrive(..) => "CheckSyncRoot",
        Call::AdoptIn(..) => "AdoptDriveInFolder",
        Call::SyncBothWays(_) => "SyncBothWays",
        Call::FinishSetup(..) => "FinishSetup",
        Call::FinishSetupAs(..) => "FinishSetupAs",
        Call::FilesHere(_) => "FilesHere",
        Call::ChangeFiles(..) => "ChangeFiles",
        Call::PlaceForFiles(..) => "PlaceForFiles",
        Call::KeepEverythingIn(..) => "KeepEverythingIn",
        Call::Kept(..) => "ListAlwaysKept",
        Call::SetKept(..) => "SetAlwaysKept",
        Call::FreeUp(..) => "FreeUpSpace",
        Call::FreedUp(..) => "FreedUp",
        Call::StopFetch(..) => "StopFetch",
        Call::NotOpened(_) => "FilesNotOpened",
        Call::DismissNotOpened(_) => "DismissFilesNotOpened",
        Call::Tree(_) => "FolderTreeStatus",
        Call::LocateFolder(..) | Call::CountFolder(..) => "LocateSyncRoot",
        Call::UseFolder(..) => "UseSyncRoot",
        Call::DownloadAgain(_) => "DownloadAgain",
        Call::GoOnWithFolder(..) => "ContinueWithFolder",
        Call::Level(_, ask) if ask.others => "ListRemoteOthers",
        Call::Level(..) | Call::FindFolder(..) => "ListRemoteFolders",
        Call::Selection(_) => "Selection",
        Call::Summary(_) => "FolderTreeSummary",
        Call::Libraries => "ListLibraries",
        Call::LibraryDetails(_) => "LibraryDetails",
        Call::SitesAccess(..) => "SitesAccess",
        Call::BeginPermission(..) => "BeginPermission",
        Call::FindSites(..) => "FindSites",
        Call::SiteLibraries(..) => "SiteLibraries",
        Call::LookAtAddress(..) => "LookAtAddress",
        Call::Shortcuts(_) => "LibraryShortcuts",
        Call::AddLibrary(..) => "AddLibrary",
        Call::StopLibrary(_) => "StopLibrary",
        Call::CancelLibrary(_) => "CancelLibrary",
        Call::DismissReadOnly(_) => "DismissReadOnly",
        Call::TryWriting(_) => "TryWritingAgain",
        Call::Weigh(..) => "PreviewSelection",
        Call::Apply(..) => "ApplySelection",
        Call::Change(_, ChangeStep::Hold) => "HoldPendingChange",
        Call::Change(_, ChangeStep::Release) => "ReleasePendingChange",
        Call::Change(_, ChangeStep::Commit) => "CommitPendingChange",
        Call::Change(_, ChangeStep::Cancel) => "CancelPendingChange",
        Call::PrepareAdopt(_) => "PrepareAdoptDrive",
        Call::AdoptDrive(..) => "AdoptReplacedDrive",
        Call::Folder(_) => "SyncRootStatus",
        Call::Progress(_) => "SyncProgress",
        Call::Activity(_) | Call::Entries(..) => "Activity",
        Call::OpenFolder(_) => "OpenSyncRoot",
        Call::ShowFile(..) => "ShowInFolder",
        Call::Pause(_) => "Pause",
        Call::Resume(_) => "Resume",
        Call::Issues(_) => "SyncIssues",
        Call::IssueItems(..) | Call::IssueIds(..) => "SyncIssueItems",
        Call::RetryIssues(..) => "RetrySyncIssues",
        Call::DismissIssues(..) => "DismissSyncIssues",
        Call::DismissNotices(..) => "DismissNotices",
        Call::AnswerLinks(..) => "AnswerDeletedLinks",
        Call::RestoreDocuments(..) => "RestoreDocuments",
        Call::WebPage(..) => "WebPage",
        Call::Conflicts(..) | Call::ConflictIds(..) => "Conflicts",
        Call::Decide(_, decided) => match decided.decision {
            Decision::Keep { .. } => "KeepConflictVersion",
            Decision::Both(_) => "ReviewConflict",
            Decision::All(_) => "ReviewConflicts",
        },
        Call::Stops(_) => "SafetyStops",
        Call::StopPreview(..) | Call::StopFiles(..) => "SafetyStopFiles",
        Call::AnswerStop(..) => "ResolveSafetyStop",
        Call::SyncAnyway(_) => "SyncAnyway",
        Call::Settings => "Settings",
        Call::SetLogin(_) => "SetStartAtLogin",
        Call::SetTray(_) => "SetShowTray",
        Call::SetMetered(_) => "SetPauseOnMetered",
        Call::SetAppearance(_) => "SetAppearance",
        Call::TakePage => "TakeRequestedPage",
        Call::Providers => "Providers",
        Call::Installed => "InstallKind",
        Call::CheckNewVersion => "CheckNewVersion",
        Call::CancelNewVersion => "CancelNewVersion",
        Call::ReadClientFile(_) => "ReadClientFile",
        Call::CheckClient(..) => "CheckClient",
        Call::UseClientOf(_) => "UseClientOf",
        Call::DropClient(_) => "DropClient",
        Call::BeginWithClient(_) => "BeginSignInWithClient",
        Call::SetClient(..) => "SetClient",
        Call::GooglePage(..) => "GooglePage",
        Call::PrepareDiagnostics(_) => "PrepareDiagnostics",
        Call::SaveDiagnostics(..) => "SaveDiagnostics",
        Call::Quit => "Quit",
    }
}

/// An input for the log: its kind only, since names, addresses and typed text are private.
fn input_kind(input: &Input) -> &'static str {
    match input {
        Input::Connected(_) => "connected",
        Input::Disconnected => "disconnected",
        Input::Answered(_, Ok(_)) => "answered",
        Input::Answered(_, Err(_)) => "refused",
        Input::AccountsChanged => "accounts changed",
        Input::AccountChanged(_) => "account changed",
        Input::SignIn(..) => "sign-in step",
        Input::SignOut(..) => "sign-out step",
        Input::AddressOpened(..) => "address opened",
        Input::PageNotOpened(_) | Input::GoogleNotOpened(_) | Input::SiteNotOpened(_) => {
            "page not opened"
        }
        Input::Focused(_) => "focus",
        Input::TreeChanged(_) => "folder tree changed",
        Input::ChangeFinished(..) => "change finished",
        Input::ProgressChanged(_) => "progress changed",
        Input::ActivityChanged(_) => "activity changed",
        Input::ConflictsChanged(_) => "conflicts changed",
        Input::IssuesChanged(_) => "issues changed",
        Input::SettingsChanged => "settings changed",
        Input::FilesHereChanged(_) => "files here changed",
        Input::FilesChosen(_) => "file chooser closed",
        Input::PageRequested => "page requested",
        Input::Quitting => "quitting",
        Input::Elapsed(_) => "time passed",
        Input::FolderChosen(_) => "folder chooser closed",
        Input::ClientFile(_) => "client file",
        Input::ReportPlace(..) => "save dialog closed",
        Input::ReportFile(..) => "report file",
        Input::ReportShown(..) => "report shown",
        _ => "user",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The row of a folder that is slow says so while the rest of the window can be used.
    #[test]
    fn a_folder_has_longer_than_its_row_waits() {
        let ask = tree::Ask {
            folder: String::new(),
            after: None,
            others: false,
        };
        let limits = Limits::default();
        let level = limit(&Call::Level(String::new(), ask), limits);
        assert!(level > machine::PATIENCE, "{level:?}");
        assert_eq!(limit(&Call::Accounts, limits), limits.read);
    }

    /// The background service gives up after 15 seconds, and says so.
    #[test]
    fn a_check_for_a_new_version_is_never_taken_for_a_silent_service() {
        let limit = limit(&Call::CheckNewVersion, Limits::default());
        assert!(limit > Duration::from_secs(20), "{limit:?}");
    }

    /// Its own answer for that is no refusal of a wish, and never ends the connection.
    #[test]
    fn a_service_without_files_on_demand_is_no_failure() {
        for name in [
            "io.github.dogusp.AsyaDrive.Error.NotSupported",
            "org.freedesktop.DBus.Error.UnknownMethod",
        ] {
            let call = Message::method_call("/", "FilesHere").build(&()).unwrap();
            let reply = Message::error(&call.header(), name)
                .build(&("made up",))
                .unwrap();
            let error = Error::NotSupported(zbus::Error::from(reply));
            assert_eq!(sort(&error), CallError::Unsupported, "{name}");
        }
        let error = Error::Paths(asya_drive_ipc::types::PathsError::TooMany);
        assert!(matches!(
            sort(&error),
            CallError::Refused(DaemonError::InvalidArgument(_))
        ));
    }

    /// It was heard, so nobody may say that nothing was changed, or that the service has no files on demand.
    #[test]
    fn an_answer_about_files_that_can_not_be_read_is_no_refusal() {
        let unreadable = |error: Error| is_unreadable(&error, &sort(&error));
        assert!(unreadable(Error::Call(zbus::Error::MissingField)));
        assert!(unreadable(Error::Call(zbus::Error::IncorrectType)));
        assert!(unreadable(Error::Call(zbus::Error::InvalidReply)));
        assert!(unreadable(Error::Call(zbus::Error::Failure(
            "made up".to_owned()
        ))));
        assert!(!unreadable(Error::NotSupported(zbus::Error::Unsupported)));
        assert!(!unreadable(Error::NotRunning));
        assert!(is_about_files(&Call::FilesHere(String::new())));
        assert!(!is_about_files(&Call::Accounts));
    }

    /// One that was not updated yet knows none of this.
    #[test]
    fn what_an_older_service_does_not_know_is_unsupported() {
        for error in [
            zbus::fdo::Error::UnknownMethod("CheckNewVersion".to_owned()),
            zbus::fdo::Error::UnknownProperty("InstallKind".to_owned()),
        ] {
            let error = Error::Call(zbus::Error::FDO(Box::new(error)));
            assert_eq!(sort(&error), CallError::Unsupported, "{error:?}");
        }
    }
}
