//! On Linux: the session bus, whose name the daemon owns, and the system bus for the network and sleep.

use std::{
    future::Future,
    os::fd::{AsFd as _, AsRawFd as _, BorrowedFd},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use asya_drive_core::{
    Core, Desktop, DesktopBrowser, Environment, GoogleOnline, MicrosoftOnline, OnDemand,
    SessionBus, Timing,
};
use asya_drive_desktop::{Browser, Surroundings, tray::TrayBus};
use asya_drive_ipc::{
    BUS_NAME, CallerPolicy, Error as IpcError, Event, OwnerCheck, Registration, emit,
    offer_services, serve, withdraw_services,
};
use asya_drive_log::chain;
use asya_drive_portable::appimage;
use asya_drive_secrets::SecretStore;
use futures_util::StreamExt as _;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};
use zbus::{
    Connection,
    fdo::{DBusProxy, NameOwnerChangedStream},
    names::{BusName, OwnedUniqueName, WellKnownName},
};

use super::{Limits, RunError, Setup, Started, Stop, WINDOW, interface, run_with};
use crate::machine::Here;

/// Where the daemon is found.
pub(super) const PLACE: &str = "the session bus, as io.github.dogusp.AsyaDrive.Daemon";

/// How long connecting to the system bus may take. Without it the daemon does not follow the network and
/// the computer's sleep.
const SYSTEM_BUS_TIMEOUT: Duration = Duration::from_secs(5);

/// How long releasing the name may take at shutdown before the daemon exits anyway; the bus
/// releases the name itself when the connection closes.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(5);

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
                // The AppImage's file, not the window in it: that one is gone when this daemon ends, and the window with it.
                window: appimage::file().unwrap_or_else(|| own.with_file_name(WINDOW)),
                surroundings: Surroundings::detect(),
            }),
        })
    }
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
    let limits = setup.limits;
    run_with(stop, limits, Box::pin(start(bus, setup))).await
}

/// Runs the daemon where the installed one is.
pub(super) async fn run_here(
    stop: impl Future<Output = Stop>,
    setup: Setup,
) -> Result<Stop, RunError> {
    run_on(zbus::connection::Builder::session(), stop, setup).await
}

async fn start(bus: zbus::connection::Builder<'_>, setup: Setup) -> Result<Started, RunError> {
    debug!("connecting to the session bus");
    let connection = bus
        .method_timeout(setup.limits.method_call)
        .build()
        .await
        .map_err(IpcError::SessionBus)?;
    // It may have been started at login, before any window: the program that mounts is started by the bus too.
    if let Err(problem) = offer_services(&connection).await {
        warn!(error = %chain(&problem), "the session bus can't start this AppImage's services");
    }
    let mut machine = setup.here.machine(&connection).await;
    if let Some(desktop) = setup.desktop {
        // Nothing is mounted before the core starts, which is after the name below is the daemon's.
        machine.on_demand = match desktop.surroundings {
            Surroundings::Native => {
                OnDemand::mounted(&connection, &machine.system, OwnerCheck::for_this_program())
            }
            Surroundings::Flatpak => OnDemand::in_flatpak(),
        };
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
    let registration = match serve(&connection, interface(&core, setup.callers)).await {
        Ok(registration) => registration,
        Err(IpcError::AlreadyRunning) => {
            log_owner(&connection).await;
            return Err(RunError::Ipc(IpcError::AlreadyRunning));
        }
        Err(error) => return Err(RunError::Ipc(error)),
    };
    let service = Service {
        connection,
        registration,
        _departures: Departures(forward_departures(core.clone(), leaving)),
    };
    Ok(Started {
        core,
        events,
        service,
    })
}

/// The daemon's place on the bus.
pub(super) struct Service {
    connection: Connection,
    registration: Registration,
    _departures: Departures,
}

impl Service {
    /// Sends `event` out as a signal.
    pub(super) async fn emit(&self, event: Event) {
        if let Err(error) = emit(&self.connection, event).await {
            debug!(error = %chain(&error), "cannot send a signal");
        }
    }

    /// Returns once the bus is gone.
    pub(super) async fn closed(&self) {
        self.connection.closed().await;
    }

    /// In the AppImage: the bus can't start it any more, until one of its programs is opened again. Waits at most [`RELEASE_TIMEOUT`].
    pub(super) async fn withdraw_services(&self) {
        match tokio::time::timeout(RELEASE_TIMEOUT, withdraw_services(&self.connection)).await {
            Ok(Ok(())) => {}
            Ok(Err(problem)) => {
                warn!(error = %chain(&problem), "cannot take this AppImage's services away");
            }
            Err(_) => warn!("the session bus did not take this AppImage's services away in time"),
        }
    }

    /// Gives the daemon's name up, waiting at most [`RELEASE_TIMEOUT`].
    pub(super) async fn release(self) {
        match tokio::time::timeout(RELEASE_TIMEOUT, self.registration.release()).await {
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
}

/// Ends with this.
struct Departures(JoinHandle<()>);

impl Drop for Departures {
    fn drop(&mut self) {
        self.0.abort();
    }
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
    use crate::exit::Status;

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
    fn a_bus_that_fails_is_a_failure() {
        let error = RunError::Ipc(IpcError::SessionBus(zbus::Error::InvalidReply));
        assert_eq!(error.exit_status(), Status::Failure);
        assert_eq!(
            RunError::StartUpTimeout(Duration::from_secs(25)).to_string(),
            "25s were not enough for the daemon to start: the session bus did not answer"
        );
    }
}
