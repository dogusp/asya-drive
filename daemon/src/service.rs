//! Serving the daemon's interface until it is told to stop: the core (`asya-drive-core`) behind the
//! interface, its events told to the clients, and the clients that leave told to it. Where that is, is each
//! system's own: the session bus on Linux (`linux`), a pipe or a socket on Windows and a Mac (`direct`).
//!
//! Nothing of the user's is read before the daemon has its place: a second daemon that finds it
//! taken exits without having opened the account file or asked the password store.

use std::{future::Future, path::PathBuf, pin::pin, sync::Arc, time::Duration};

use asya_drive_core::{Core, FileError, Microsoft, StartError, Timing};
use asya_drive_ipc::{About, CallerPolicy, DaemonInterface, Error as IpcError, Event};
use asya_drive_onedrive::REDIRECT_URI;
use tokio::{
    sync::{Notify, mpsc},
    task::JoinHandle,
};
use tracing::{info, warn};

use crate::{VERSION, exit::Status, machine::Here};

#[cfg(not(target_os = "linux"))]
mod direct;
#[cfg(target_os = "linux")]
mod linux;
pub(crate) mod signals;

#[cfg(not(target_os = "linux"))]
use direct as sys;
#[cfg(target_os = "linux")]
use linux as sys;

pub use sys::{DesktopSetup, run_on};

/// The window's program, beside the daemon's own.
const WINDOW: &str = if cfg!(windows) {
    "asya-drive.exe"
} else {
    "asya-drive"
};

/// How long a daemon that was asked to quit waits for the window to close. The window itself waits two
/// seconds at most for what it saves.
const LAST_WINDOW: Duration = Duration::from_secs(3);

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

/// What the daemon runs with, besides its bus.
pub struct Setup {
    /// Time limits on its work on the bus.
    pub limits: Limits,
    /// Where it keeps its account file ([`asya_drive_core::state_folder`]).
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
    /// The password store.
    #[cfg(not(target_os = "linux"))]
    pub store: asya_drive_secrets::SecretStore,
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

/// Why the daemon stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// `SIGTERM`: systemd, `kill`, or the session ending.
    Terminate,
    /// `SIGINT`: Ctrl+C at a terminal.
    Interrupt,
    /// The connection to the session bus closed: the bus is gone, and the session with it.
    BusClosed,
    /// The user logs out or shuts the computer down, or an installer needs the program to end; Windows and
    /// macOS say so.
    SessionEnds,
    /// The user quit Asya Drive, in the window, in the tray or with the command-line tool.
    Quit,
}

/// Which variables would say where the state folder is.
const NO_STATE_FOLDER: &str = if cfg!(target_os = "linux") {
    "neither XDG_STATE_HOME nor HOME is an absolute path"
} else if cfg!(windows) {
    "neither LOCALAPPDATA nor USERPROFILE is an absolute path"
} else {
    "HOME is not an absolute path"
};

/// What a start that takes too long waits for.
const NO_START: &str = if cfg!(target_os = "linux") {
    "the session bus did not answer"
} else {
    "the system did not give it its place"
};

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
    #[error("{0:?} were not enough for the daemon to start: {NO_START}")]
    StartUpTimeout(Duration),
    /// No variable of the environment says where the state folder is.
    #[error("there is no state folder: {NO_STATE_FOLDER}")]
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

/// The interface that `core` answers.
fn interface(core: &Core, callers: CallerPolicy) -> DaemonInterface {
    let about = About {
        version: VERSION.to_owned(),
        redirect_uri: REDIRECT_URI.to_owned(),
    };
    DaemonInterface::new(about, Arc::new(core.clone()), callers)
}

/// Runs the installed daemon ([`Setup::installed`]) until it is told to stop: by a signal, by the user, by the
/// end of the session, or when `session_ends` completes.
///
/// The signal handlers are installed before anything else, and each of these stops the daemon at
/// any point, starting up included.
///
/// # Errors
///
/// [`RunError::Signals`] when the handlers cannot be installed, the errors of
/// [`Setup::installed`] and those of [`run_on`].
pub async fn run(session_ends: impl Future<Output = ()>) -> Result<Stop, RunError> {
    let signal = signals::watch().map_err(RunError::Signals)?;
    let stop = async move {
        tokio::select! {
            stop = signal => stop,
            () = session_ends => Stop::SessionEnds,
        }
    };
    sys::run_here(stop, Setup::installed()?).await
}

/// A daemon that has its place; its core has not begun.
struct Started {
    core: Core,
    events: mpsc::UnboundedReceiver<Event>,
    service: sys::Service,
}

/// Runs what `start` gives until `stop` completes, then stops the core and gives the place up.
async fn run_with(
    stop: impl Future<Output = Stop>,
    limits: Limits,
    start: impl Future<Output = Result<Started, RunError>>,
) -> Result<Stop, RunError> {
    let mut stop = pin!(stop);
    let started = tokio::select! {
        reason = &mut stop => {
            info!(?reason, "stopping while starting up");
            return Ok(reason);
        }
        started = tokio::time::timeout(limits.start_up, start) => {
            started.map_err(|_| RunError::StartUpTimeout(limits.start_up))??
        }
    };
    let Started {
        core,
        events,
        service,
    } = started;
    info!(version = VERSION, place = sys::PLACE, "serving");

    let service = Arc::new(service);
    let quit = Arc::new(Notify::new());
    let telling = forward_events(Arc::clone(&service), events, Arc::clone(&quit));
    let running = async {
        core.start().await.map_err(RunError::Core)?;
        tokio::select! {
            reason = &mut stop => return Ok(reason),
            () = quit.notified() => {}
        }
        // The window closes now, and saves what was typed last.
        tokio::select! {
            reason = &mut stop => Ok(reason),
            closed = tokio::time::timeout(LAST_WINDOW, core.windows_closed()) => {
                if closed.is_err() {
                    warn!("quitting, though the window did not close");
                }
                Ok(Stop::Quit)
            }
        }
    };
    let reason: Result<Stop, RunError> = tokio::select! {
        reason = running => reason,
        () = service.closed() => Ok(Stop::BusClosed),
    };
    // The core stops before the place is given up, so a daemon started next never works on the
    // same accounts at the same time.
    core.shutdown().await;
    telling.abort();
    let _ = telling.await;
    let reason = reason?;
    if reason == Stop::BusClosed {
        info!("the session bus closed; stopping");
        return Ok(reason);
    }
    info!(?reason, "stopping");
    if let Some(service) = Arc::into_inner(service) {
        #[cfg(target_os = "linux")]
        if reason == Stop::Quit {
            // Before the name is free: who waits for that, to remove Asya Drive, finds nothing of it then.
            service.withdraw_services().await;
        }
        service.release().await;
    }
    Ok(reason)
}

/// Tells the clients of the core's events, in order. Once the news that Asya Drive quits is out, `quit`
/// is told: the window has heard it before the daemon goes.
fn forward_events(
    service: Arc<sys::Service>,
    mut events: mpsc::UnboundedReceiver<Event>,
    quit: Arc<Notify>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            let quits = event == Event::Quitting;
            service.emit(event).await;
            if quits {
                quit.notify_one();
            }
        }
    })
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
        let error = RunError::StartUpTimeout(Duration::from_secs(25));
        assert_eq!(error.exit_status(), Status::Failure);
    }

    #[test]
    fn the_default_limits_follow_the_bus_activation_timeout() {
        let limits = Limits::default();
        assert_eq!(limits.start_up, Duration::from_secs(25));
        assert_eq!(limits.method_call, Duration::from_secs(25));
    }
}
