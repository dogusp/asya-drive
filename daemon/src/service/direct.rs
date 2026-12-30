//! On Windows and a Mac: a pipe or a socket of the user's own, without a bus.

use std::{future::Future, sync::Arc};

#[cfg(any(windows, target_os = "macos"))]
use asya_drive_core::OnDemand;
use asya_drive_core::{
    Core, DesktopBrowser, Environment, GoogleOnline, MicrosoftOnline, Session, Timing,
};
use asya_drive_desktop::Browser;
use asya_drive_ipc::{CallerPolicy, Error as IpcError, Event, Place, Registration, serve};
use asya_drive_secrets::SecretStore;
use tracing::debug;

use super::{Limits, RunError, Setup, Started, Stop, WINDOW, interface, run_with};
use crate::machine::Here;

/// What of the desktop the daemon uses.
pub use asya_drive_core::Desktop as DesktopSetup;

/// Where the daemon is found.
pub(super) const PLACE: &str = if cfg!(windows) {
    "the user's pipe"
} else {
    "the user's socket"
};

impl Setup {
    /// The installed daemon's setup: the state folder of this user, the window and the command-line
    /// tool beside the daemon's own executable, the services' real endpoints, and the default limits
    /// and timing.
    ///
    /// # Errors
    ///
    /// [`RunError::NoStateFolder`] when the environment does not say where that folder is;
    /// [`RunError::NoHome`] when the user has no home folder; [`RunError::OwnPrograms`] when the
    /// daemon's own executable cannot be found.
    pub fn installed() -> Result<Self, RunError> {
        let own = std::env::current_exe().map_err(RunError::OwnPrograms)?;
        let here = Here::installed().ok_or(RunError::NoHome)?;
        let session = Session {
            window: own.with_file_name(WINDOW),
            // A program from a developer's own build folder is not installed: it is not started at login.
            daemon: (!cfg!(debug_assertions)).then_some(own),
            #[cfg(target_os = "macos")]
            agents: here.home.join("Library/LaunchAgents"),
        };
        Ok(Self {
            limits: Limits::default(),
            state_folder: asya_drive_core::state_folder().ok_or(RunError::NoStateFolder)?,
            here,
            callers: CallerPolicy::installed().map_err(RunError::OwnPrograms)?,
            microsoft: Arc::new(MicrosoftOnline),
            timing: Timing::default(),
            desktop: Some(DesktopSetup {
                session: Some(session),
            }),
            store: SecretStore::new(),
        })
    }
}

/// Runs the daemon in `place` until `stop` completes, then stops the core and gives the place up.
///
/// `stop` is watched from the start. The core starts once the place is the daemon's, so a daemon that finds
/// it taken has touched nothing.
///
/// # Errors
///
/// [`RunError::Ipc`] with [`IpcError::AlreadyRunning`] when another daemon has the place, or when it cannot be
/// had; [`RunError::StartUpTimeout`] when starting up takes longer than [`Limits::start_up`];
/// [`RunError::Core`] when the core cannot start.
pub async fn run_on(
    place: &Place,
    stop: impl Future<Output = Stop>,
    setup: Setup,
) -> Result<Stop, RunError> {
    let limits = setup.limits;
    run_with(stop, limits, Box::pin(start(place, setup))).await
}

/// Runs the daemon where the installed one is.
pub(super) async fn run_here(
    stop: impl Future<Output = Stop>,
    setup: Setup,
) -> Result<Stop, RunError> {
    let place = Place::of_this_user().map_err(|error| IpcError::RequestName(error.into()))?;
    run_on(&place, stop, setup).await
}

async fn start(place: &Place, setup: Setup) -> Result<Started, RunError> {
    debug!("taking {PLACE}");
    let mut machine = setup.here.machine();
    #[cfg(windows)]
    if setup.desktop.is_some() {
        // No folder is touched before the core starts, which is after the pipe below is the daemon's.
        machine.on_demand = OnDemand::cloud_files(setup.state_folder.join("downloads"));
    }
    #[cfg(target_os = "macos")]
    if setup.desktop.is_some() {
        machine.on_demand = OnDemand::file_provider(machine.device.clone());
    }
    machine.desktop = setup.desktop.unwrap_or_default();
    let (core, events) = Core::with_google(
        Environment {
            store: setup.store,
            browser: Arc::new(DesktopBrowser::new(Browser::new())),
            microsoft: setup.microsoft,
            state_folder: setup.state_folder,
            machine,
            timing: setup.timing,
        },
        Arc::new(GoogleOnline),
    );
    // It tells the core itself of a client that leaves.
    let registration = serve(place, interface(&core, setup.callers)).await?;
    Ok(Started {
        core,
        events,
        service: Service(registration),
    })
}

/// The daemon's place.
pub(super) struct Service(Registration);

impl Service {
    /// Tells the clients of `event`.
    #[allow(
        clippy::unused_async,
        clippy::unused_async_trait_impl,
        clippy::needless_pass_by_value,
        reason = "Linux' waits for the bus, which takes it"
    )]
    pub(super) async fn emit(&self, event: Event) {
        self.0.emit(&event);
    }

    /// Never returns: there is nothing in between that could go.
    #[allow(clippy::unused_self, reason = "Linux' has a bus")]
    pub(super) async fn closed(&self) {
        std::future::pending::<()>().await;
    }

    /// Gives the place up, once the clients have heard what was told last.
    pub(super) async fn release(self) {
        // It cannot fail here.
        let _ = self.0.release().await;
    }
}
