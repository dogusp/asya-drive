//! Serving the daemon's interface on the session bus until it is told to stop: the core
//! (`asya-drive-core`) behind the interface, its events sent out as signals, and the callers that
//! leave the bus told to it.
//!
//! Nothing of the user's is read before the daemon owns its name: a second daemon that finds the
//! name taken exits without having opened the account file or asked the password store.

use std::{
    future::Future,
    os::fd::{AsFd as _, AsRawFd as _, BorrowedFd},
    path::PathBuf,
    pin::pin,
    sync::Arc,
    time::Duration,
};

use asya_drive_core::{
    Core, Desktop, DesktopBrowser, Environment, FileError, GoogleOnline, Microsoft,
    MicrosoftOnline, SessionBus, StartError, Timing,
};
use asya_drive_desktop::{Browser, Surroundings, tray::TrayBus};
use asya_drive_ipc::{
    About, BUS_NAME, CallerPolicy, DaemonInterface, Error as IpcError, Event, Registration, emit,
    serve,
};
use asya_drive_log::chain;
use asya_drive_onedrive::REDIRECT_URI;
use asya_drive_secrets::SecretStore;
use futures_util::StreamExt as _;
use tokio::{
    signal::unix::{SignalKind, signal},
    sync::{Notify, mpsc},
    task::JoinHandle,
};
use tracing::{debug, info, warn};
use zbus::{
    Connection,
    fdo::{DBusProxy, NameOwnerChangedStream},
    names::{BusName, OwnedUniqueName, WellKnownName},
};

use crate::{VERSION, exit::Status, machine::Here};

/// The window's program, beside the daemon's own.
const WINDOW: &str = "asya-drive";

/// How long connecting to the system bus may take. Without it the daemon does not follow the network and
/// the computer's sleep.
const SYSTEM_BUS_TIMEOUT: Duration = Duration::from_secs(5);

/// How long releasing the name may take at shutdown before the daemon exits anyway; the bus
/// releases the name itself when the connection closes.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

/// Time limits on the daemon's own work on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How long connecting to the bus and claiming the name may take before the daemon gives
    /// up and exits with a failure.
    pub start_up: Duration,
    /// How long a call the daemon makes on the bus may wait for its reply. It is set on the
    /// connection, so it covers every call made on that connection for as long as it lives,
    /// not only those of starting up.
    pub method_call: Duration,
}

impl Default for Limits {
    /// 25 seconds for both: the activation timeout of the D-Bus reference implementation. A
    /// daemon that has not claimed its name by then has already failed the call that started
    /// it, and a bus that answers no call for that long is not working.
    fn default() -> Self {
        Self {
            start_up: Duration::from_secs(25),
            method_call: Duration::from_secs(25),
        }
    }
}

/// What of the desktop the daemon uses, besides its session bus.
pub struct DesktopSetup {
    /// The system bus; `None`: there is none to use.
    pub system: Option<zbus::connection::Builder<'static>>,
    /// The bus the tray icon connects to.
    pub tray: TrayBus,
    /// The window's program.
    pub window: PathBuf,
    /// Whether the daemon runs in the Flatpak.
    pub surroundings: Surroundings,
}

impl std::fmt::Debug for DesktopSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopSetup")
            .field("tray", &self.tray)
            .field("window", &self.window)
            .field("surroundings", &self.surroundings)
            .finish_non_exhaustive()
    }
}

impl DesktopSetup {
    /// What the core may use, with `session` as the session bus. A system bus that cannot be reached is
    /// none: a container or a small server may have none.
    async fn connect(self, session: Connection) -> Desktop {
        let system = match self.system {
            None => None,
            Some(system) => match tokio::time::timeout(SYSTEM_BUS_TIMEOUT, system.build()).await {
                Ok(Ok(system)) => Some(system),
                Ok(Err(error)) => {
                    info!(error = %chain(&error), "there is no system bus; the network and the computer's sleep are not followed");
                    None
                }
                Err(_) => {
                    warn!(
                        "the system bus does not answer; the network and the computer's sleep are not followed"
                    );
                    None
                }
            },
        };
        Desktop {
            session: Some(SessionBus {
                connection: session,
                tray: self.tray,
                surroundings: self.surroundings,
                window: self.window,
            }),
            system,
        }
    }
}

/// What the daemon runs with, besides its bus.
pub struct Setup {
    /// Time limits on its work on the bus.
    pub limits: Limits,
    /// Where it keeps its account file (`$XDG_STATE_HOME/asya-drive`).
    pub state_folder: PathBuf,
    /// The computer: the user's home folder and what else the sync folders depend on.
    pub here: Here,
    /// Which callers count as its own window and command-line tool (ARCHITECTURE §4).
    pub callers: CallerPolicy,
    /// Microsoft's endpoints.
    pub microsoft: Arc<dyn Microsoft>,
    /// How often accounts are checked, and the waits after failures.
    pub timing: Timing,
    /// The desktop: the tray, the notifications, starting at login, the network and sleep. `None` uses
    /// nothing of it.
    pub desktop: Option<DesktopSetup>,
}

impl std::fmt::Debug for Setup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Setup")
            .field("limits", &self.limits)
            .field("state_folder", &self.state_folder)
            .field("here", &self.here)
            .field("callers", &self.callers)
            .field("timing", &self.timing)
            .field("desktop", &self.desktop)
            .finish_non_exhaustive()
    }
}

impl Setup {
    /// The installed daemon's setup: the state folder from the environment, the window and the
    /// command-line tool beside the daemon's own executable, Microsoft's real endpoints, and
    /// the default limits and timing.
    ///
    /// # Errors
    ///
    /// [`RunError::NoStateFolder`] when neither `XDG_STATE_HOME` nor `HOME` is an absolute
    /// path; [`RunError::NoHome`] when the user has no home folder;
    /// [`RunError::OwnPrograms`] when the daemon's own executable cannot be found.
    pub fn installed() -> Result<Self, RunError> {
        let own = std::env::current_exe().map_err(RunError::OwnPrograms)?;
        Ok(Self {
            limits: Limits::default(),
            state_folder: asya_drive_core::state_folder().ok_or(RunError::NoStateFolder)?,
            here: Here::installed().ok_or(RunError::NoHome)?,
            callers: CallerPolicy::installed().map_err(RunError::OwnPrograms)?,
            microsoft: Arc::new(MicrosoftOnline),
            timing: Timing::default(),
            desktop: Some(DesktopSetup {
                system: Some(zbus::connection::Builder::system()),
                tray: TrayBus::Session,
                window: own.with_file_name(WINDOW),
                surroundings: Surroundings::detect(),
            }),
        })
    }
}

/// Why the daemon stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// `SIGTERM`: systemd, `kill`, or the session ending.
    Terminate,
    /// `SIGINT`: Ctrl+C at a terminal.
    Interrupt,
    /// The connection to the session bus closed: the bus is gone, and the session with it.
    BusClosed,
    /// The user quit Asya Drive, in the window, in the tray or with the command-line tool.
    Quit,
}

/// Why the daemon could not run.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RunError {
    /// The handlers for `SIGTERM` and `SIGINT` could not be installed.
    #[error("cannot install the signal handlers")]
    Signals(#[source] std::io::Error),
    /// Connecting to the bus or claiming the daemon's name failed, or another daemon runs.
    #[error(transparent)]
    Ipc(#[from] IpcError),
    /// Connecting to the bus and claiming the name took longer than [`Limits::start_up`].
    #[error(
        "the session bus did not let the daemon start within {0:?}: connecting or claiming the \
         name got no answer"
    )]
    StartUpTimeout(Duration),
    /// Neither `XDG_STATE_HOME` nor `HOME` is an absolute path.
    #[error("there is no state folder: neither XDG_STATE_HOME nor HOME is an absolute path")]
    NoStateFolder,
    /// Neither `HOME` nor the system's list of users gives an absolute path.
    #[error("there is no home folder: neither HOME nor the list of users has an absolute path")]
    NoHome,
    /// The daemon's own executable, beside which the window and the command-line tool are,
    /// cannot be found.
    #[error("cannot find the daemon's own executable")]
    OwnPrograms(#[source] std::io::Error),
    /// The core could not start: the account file is of a newer Asya Drive, or the state folder
    /// cannot be used.
    #[error("cannot start")]
    Core(#[from] StartError),
}

impl RunError {
    /// The exit status this error ends the daemon with.
    #[must_use]
    pub fn exit_status(&self) -> Status {
        match self {
            Self::Ipc(IpcError::AlreadyRunning) => Status::AlreadyRunning,
            Self::Core(StartError::File(FileError::Newer { .. })) => Status::NewerState,
            Self::Signals(_)
            | Self::Ipc(_)
            | Self::StartUpTimeout(_)
            | Self::NoStateFolder
            | Self::NoHome
            | Self::OwnPrograms(_)
            | Self::Core(_) => Status::Failure,
        }
    }
}

/// Runs the daemon on the session bus until `SIGTERM`, `SIGINT` or the end of the session,
/// with the installed [`Setup`].
///
/// The signal handlers are installed before anything else, and a signal stops the daemon at
/// any point, starting up included.
///
/// # Errors
///
/// [`RunError::Signals`] when the handlers cannot be installed, the errors of
/// [`Setup::installed`] and those of [`run_on`].
pub async fn run() -> Result<Stop, RunError> {
    let mut terminate = signal(SignalKind::terminate()).map_err(RunError::Signals)?;
    let mut interrupt = signal(SignalKind::interrupt()).map_err(RunError::Signals)?;
    let stop = async move {
        tokio::select! {
            _ = terminate.recv() => Stop::Terminate,
            _ = interrupt.recv() => Stop::Interrupt,
        }
    };
    run_on(
        zbus::connection::Builder::session(),
        stop,
        Setup::installed()?,
    )
    .await
}

/// Runs the daemon on the bus `bus` connects to until `stop` completes or the connection
/// closes, then stops the core and gives the name up.
///
/// `stop` is watched from the start: if it completes while the daemon is still connecting or
/// claiming its name, the daemon stops at once and returns its reason. Starting up is bounded
/// by [`Limits::start_up`], and every call the daemon makes by [`Limits::method_call`].
///
/// The core starts once the name is the daemon's, so a daemon that finds it taken has touched
/// nothing; when another daemon owns the name, its unique name, process id and control group
/// are logged before the error is returned.
///
/// # Errors
///
/// [`RunError::Ipc`] with [`IpcError::SessionBus`] when the bus cannot be reached,
/// [`IpcError::AlreadyRunning`] when another daemon owns the name, or another error of
/// claiming it; [`RunError::StartUpTimeout`] when starting up takes longer than
/// [`Limits::start_up`]; [`RunError::Core`] when the core cannot start.
pub async fn run_on(
    bus: zbus::connection::Builder<'_>,
    stop: impl Future<Output = Stop>,
    setup: Setup,
) -> Result<Stop, RunError> {
    let mut stop = pin!(stop);
    let limits = setup.limits;
    debug!("connecting to the session bus");
    let start = async {
        let connection = bus
            .method_timeout(limits.method_call)
            .build()
            .await
            .map_err(IpcError::SessionBus)?;
        let mut machine = setup.here.machine(&connection).await;
        if let Some(desktop) = setup.desktop {
            machine.desktop = desktop.connect(connection.clone()).await;
        }
        let (core, events) = Core::with_google(
            Environment {
                store: SecretStore::new(connection.clone()),
                browser: Arc::new(DesktopBrowser::new(Browser::new(connection.clone()))),
                microsoft: setup.microsoft,
                state_folder: setup.state_folder,
                machine,
                timing: setup.timing,
            },
            Arc::new(GoogleOnline),
        );
        // Watched before the interface is served, so no caller leaves unseen.
        let leaving = watch_departures(&connection)
            .await
            .map_err(IpcError::SessionBus)?;
        let interface = DaemonInterface::new(
            About {
                version: VERSION.to_owned(),
                redirect_uri: REDIRECT_URI.to_owned(),
            },
            Arc::new(core.clone()),
            setup.callers,
        );
        let registration = match serve(&connection, interface).await {
            Ok(registration) => registration,
            Err(IpcError::AlreadyRunning) => {
                log_owner(&connection).await;
                return Err(RunError::Ipc(IpcError::AlreadyRunning));
            }
            Err(error) => return Err(RunError::Ipc(error)),
        };
        Ok((connection, registration, core, events, leaving))
    };
    let (connection, registration, core, events, leaving) = tokio::select! {
        reason = &mut stop => {
            info!(?reason, "stopping while starting up");
            return Ok(reason);
        }
        started = tokio::time::timeout(limits.start_up, start) => {
            started.map_err(|_| RunError::StartUpTimeout(limits.start_up))??
        }
    };
    info!(
        version = VERSION,
        "serving on the session bus as {BUS_NAME}"
    );

    let quit = Arc::new(Notify::new());
    let signals = forward_events(connection.clone(), events, Arc::clone(&quit));
    let departures = forward_departures(core.clone(), leaving);

    let running = async {
        core.start().await.map_err(RunError::Core)?;
        tokio::select! {
            reason = &mut stop => Ok(reason),
            () = connection.closed() => Ok(Stop::BusClosed),
            () = quit.notified() => Ok(Stop::Quit),
        }
    };
    let reason: Result<Stop, RunError> = tokio::select! {
        reason = running => reason,
        () = connection.closed() => Ok(Stop::BusClosed),
    };
    // The core stops before the name is released, so a daemon started next never works on the
    // same accounts at the same time.
    core.shutdown().await;
    departures.abort();
    signals.abort();
    let reason = reason?;
    if reason == Stop::BusClosed {
        info!("the session bus closed; stopping");
        return Ok(reason);
    }
    info!(?reason, "stopping");
    release(registration).await;
    Ok(reason)
}

/// Sends the core's events out as signals, in order. Once the news that Asya Drive quits is out, `quit`
/// is told: the window has heard it before the daemon goes.
fn forward_events(
    connection: Connection,
    mut events: mpsc::UnboundedReceiver<Event>,
    quit: Arc<Notify>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            let quits = event == Event::Quitting;
            if let Err(error) = emit(&connection, event).await {
                debug!(error = %chain(&error), "cannot send a signal");
            }
            if quits {
                quit.notify_one();
            }
        }
    })
}

/// Tells the core of each connection that leaves the bus: its sign-ins go with it.
fn forward_departures(core: Core, mut leaving: NameOwnerChangedStream) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(change) = leaving.next().await {
            let Ok(args) = change.args() else {
                continue;
            };
            if let BusName::Unique(name) = args.name()
                && args.new_owner().is_none()
            {
                core.connection_closed(&OwnedUniqueName::from(name.to_owned()));
            }
        }
    })
}

/// Gives the daemon's name up, waiting at most [`RELEASE_TIMEOUT`].
async fn release(registration: Registration) {
    match tokio::time::timeout(RELEASE_TIMEOUT, registration.release()).await {
        Ok(Ok(())) => info!("released {BUS_NAME}"),
        Ok(Err(IpcError::NotOwner)) => {
            warn!("{BUS_NAME} was no longer ours when we released it; nothing to release");
        }
        Ok(Err(error)) => warn!(
            error = %chain(&error),
            "cannot release {BUS_NAME}; the bus frees it when we exit"
        ),
        Err(_) => warn!(
            "releasing {BUS_NAME} took longer than {RELEASE_TIMEOUT:?}; the bus frees it when \
             we exit"
        ),
    }
}

/// The stream of names changing owner on the bus, from which callers leaving it are told.
async fn watch_departures(connection: &Connection) -> zbus::Result<NameOwnerChangedStream> {
    DBusProxy::new(connection)
        .await?
        .receive_name_owner_changed()
        .await
}

/// Logs who owns the daemon's name: its unique name and, when the bus pins its process with a
/// pidfd, its process id and control group (which names its systemd unit or scope). Every
/// value is escaped by the log formatter.
async fn log_owner(connection: &Connection) {
    let Ok(bus) = DBusProxy::new(connection).await else {
        warn!("another process owns {BUS_NAME}; the bus did not say which");
        return;
    };
    let name = BusName::from(WellKnownName::from_static_str_unchecked(BUS_NAME));
    let Ok(owner) = bus.get_name_owner(name).await else {
        warn!("another process owns {BUS_NAME}; the bus did not say which");
        return;
    };
    let process = match bus
        .get_connection_credentials(BusName::from(owner.as_ref()))
        .await
    {
        Ok(credentials) => match credentials.into_process_fd() {
            Some(pidfd) => process_of(pidfd.as_fd()).await,
            None => None,
        },
        Err(_) => None,
    };
    let (pid, cgroup) = process.map_or_else(
        || ("unknown".to_owned(), "unknown".to_owned()),
        |process| (process.pid.to_string(), process.cgroup),
    );
    warn!(owner = %owner, pid, cgroup, "another process owns {BUS_NAME}");
}

/// A process, as named by a pidfd.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Process {
    pid: i32,
    /// `/proc/<pid>/cgroup`, trimmed: `0::/…` on the unified hierarchy (cgroup v2), one
    /// `N:controllers:/…` line per hierarchy on v1.
    cgroup: String,
}

/// The process `pidfd` pins, with its control group; `None` when it has ended or `/proc` does
/// not tell.
///
/// A bare process id can name another program once its process has ended and the id is reused
/// (ARCHITECTURE §4), so the id is taken from the pidfd, the control group read, and the pidfd
/// asked again: its id reads `-1` once the process is reaped, and an id is reused only after
/// that, so a process that still has the same id afterwards is the one the control group came
/// from.
async fn process_of(pidfd: BorrowedFd<'_>) -> Option<Process> {
    let fdinfo = format!("/proc/self/fdinfo/{}", pidfd.as_raw_fd());
    let pid = pidfd_pid(&tokio::fs::read(&fdinfo).await.ok()?)?;
    // Read as bytes: a control group's name is chosen by whoever created it and need not be
    // UTF-8.
    let cgroup = tokio::fs::read(format!("/proc/{pid}/cgroup")).await.ok()?;
    if pidfd_pid(&tokio::fs::read(&fdinfo).await.ok()?)? != pid {
        return None;
    }
    Some(Process {
        pid,
        cgroup: String::from_utf8_lossy(&cgroup).trim().to_owned(),
    })
}

/// The process id in a pidfd's `/proc/self/fdinfo` text (its `Pid:` line), or `None` when it
/// has none or the process is gone (`-1`, or `0` when it is outside our pid namespace).
fn pidfd_pid(fdinfo: &[u8]) -> Option<i32> {
    fdinfo
        .split(|&byte| byte == b'\n')
        .find_map(|line| line.strip_prefix(b"Pid:"))
        .and_then(|value| std::str::from_utf8(value).ok())
        .and_then(|value| value.trim().parse::<i32>().ok())
        .filter(|&pid| pid > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn already_running_has_its_own_exit_status() {
        let error = RunError::Ipc(IpcError::AlreadyRunning);
        assert_eq!(error.exit_status(), Status::AlreadyRunning);
        assert_eq!(
            error.to_string(),
            "the Asya Drive daemon is already running in this session"
        );
    }

    #[test]
    fn a_newer_account_file_has_its_own_exit_status() {
        let error = RunError::Core(StartError::File(FileError::Newer {
            path: std::path::PathBuf::from("/state/asya-drive/accounts.json"),
            found: 2,
        }));
        assert_eq!(error.exit_status(), Status::NewerState);
        let error = RunError::Core(StartError::Started);
        assert_eq!(error.exit_status(), Status::Failure);
    }

    #[test]
    fn other_errors_are_failures() {
        let error = RunError::Signals(std::io::Error::other("no signals"));
        assert_eq!(error.exit_status(), Status::Failure);
        let error = RunError::Ipc(IpcError::SessionBus(zbus::Error::InvalidReply));
        assert_eq!(error.exit_status(), Status::Failure);
        let error = RunError::StartUpTimeout(Duration::from_secs(25));
        assert_eq!(error.exit_status(), Status::Failure);
        assert_eq!(
            error.to_string(),
            "the session bus did not let the daemon start within 25s: connecting or claiming \
             the name got no answer"
        );
    }

    #[test]
    fn the_pid_is_read_from_the_fdinfo_of_a_pidfd() {
        let fdinfo =
            b"pos:\t0\nflags:\t02000002\nmnt_id:\t15\nino:\t1057\nPid:\t4242\nNSpid:\t4242\n";
        assert_eq!(pidfd_pid(fdinfo), Some(4242));
        assert_eq!(pidfd_pid(b"Pid:\t-1\nNSpid:\t-1\n"), None);
        assert_eq!(pidfd_pid(b"Pid:\t0\n"), None);
        assert_eq!(pidfd_pid(b"pos:\t0\n"), None);
        assert_eq!(pidfd_pid(b"Pid:\tx\n"), None);
        assert_eq!(pidfd_pid(b"NSpid:\t7\nPid:\t9"), Some(9));
        assert_eq!(pidfd_pid(b""), None);
    }

    proptest::proptest! {
        #[test]
        fn any_fdinfo_text_gives_a_positive_pid_or_none(text in proptest::collection::vec(proptest::num::u8::ANY, 0..256)) {
            if let Some(pid) = pidfd_pid(&text) {
                proptest::prop_assert!(pid > 0);
            }
        }
    }

    #[tokio::test]
    async fn a_live_process_is_named_and_a_reaped_one_is_not() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let pidfd = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap();

        let process = process_of(pidfd.as_fd()).await.unwrap();
        assert_eq!(process.pid, pid.as_raw_nonzero().get());
        assert_eq!(
            process.cgroup,
            std::fs::read_to_string(format!("/proc/{}/cgroup", child.id()))
                .unwrap()
                .trim()
        );
        assert!(process.cgroup.contains(":/"), "{process:?}");

        child.kill().unwrap();
        child.wait().unwrap();
        // Reaped: its id may now belong to anyone, so the pidfd names nothing.
        assert_eq!(process_of(pidfd.as_fd()).await, None);
    }

    #[test]
    fn the_default_limits_follow_the_bus_activation_timeout() {
        let limits = Limits::default();
        assert_eq!(limits.start_up, Duration::from_secs(25));
        assert_eq!(limits.method_call, Duration::from_secs(25));
    }
}
