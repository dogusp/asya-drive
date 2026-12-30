//! On Linux an open window is brought to the front through `org.freedesktop.Application`, which it serves under
//! the application's id (DESIGN §15.9); without one the program is started.
//!
//! The window is no bus-activated service, so it is started as the application menu does it, by
//! running the program: in a transient unit of the user's systemd, as the browser is ([`crate::browser`]),
//! and where there is none, or in the Flatpak, as a child in a process group of its own.

use std::{collections::HashMap, path::PathBuf, time::Duration};

use zbus::{Connection, Variant};

use crate::{
    APPLICATION_ID, ActivationToken, Browser, FallbackFailure, Surroundings, Unavailable,
    browser::{Unit, resolve},
    bus::Service,
};

/// How long the open window may take to answer, by default.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(5);

/// How the window came up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Raised {
    /// It was open.
    Open,
    /// It was started.
    Started,
}

/// Why no window came up.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NoWindow {
    /// The open window did not take the request. It is there, so no second one is started.
    #[error("the open window did not come to the front")]
    NotRaised(#[source] Unavailable),
    /// None was open, and none could be started. On a machine with only the daemon there is no
    /// window at all.
    #[error("the window could not be started")]
    NotStarted(#[source] FallbackFailure),
}

/// Opens the window.
#[derive(Debug)]
pub struct Window {
    application: Service,
    starter: Browser,
    program: PathBuf,
    surroundings: Surroundings,
}

impl Window {
    /// The window of `program` (an absolute path) over `session`, the session bus.
    #[must_use]
    pub fn new(session: Connection, program: PathBuf, surroundings: Surroundings) -> Self {
        Self {
            application: Service {
                connection: session.clone(),
                name: APPLICATION_ID,
                path: "/io/github/dogusp/AsyaDrive",
                interface: "org.freedesktop.Application",
                timeout: CALL_TIMEOUT,
            },
            starter: Browser::new(session),
            program,
            surroundings,
        }
    }

    /// Changes how long the open window may take to answer, and how long a started one is watched for
    /// an early failure.
    #[must_use]
    pub fn with_timeouts(mut self, call: Duration, grace: Duration) -> Self {
        self.application.timeout = call;
        self.starter = self
            .starter
            .with_call_timeout(call)
            .with_launch_grace(grace);
        self
    }

    /// Brings the window to the front, starting it if there is none, with the `token` a click gave.
    ///
    /// # Errors
    ///
    /// [`NoWindow`].
    pub async fn raise(&self, token: Option<&ActivationToken>) -> Result<Raised, NoWindow> {
        let mut data: HashMap<&str, Variant<'_>> = HashMap::new();
        if let Some(token) = token {
            data.insert("activation-token", Variant::from(token.as_str()));
            data.insert("desktop-startup-id", Variant::from(token.as_str()));
        }
        // Nothing can start a program of this name over the bus, so a call to it is one to an open
        // window or none.
        match self.application.call("Activate", &(data,)).await {
            Ok(_) => return Ok(Raised::Open),
            Err(Unavailable::Missing { .. }) => {}
            Err(reason) => return Err(NoWindow::NotRaised(reason)),
        }
        self.start(token).await.map_err(NoWindow::NotStarted)?;
        Ok(Raised::Started)
    }

    /// Waits until the system asks this program for the window: only macOS does.
    pub async fn asked_for(&self) {
        std::future::pending::<()>().await;
    }

    async fn start(&self, token: Option<&ActivationToken>) -> Result<(), FallbackFailure> {
        let program = resolve(&self.program).ok_or(FallbackFailure::NotInstalled)?;
        let token = token.map_or_else(Vec::new, |token| {
            // Wayland's, and X11's.
            ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"]
                .map(|name| format!("{name}={}", token.as_str()))
                .to_vec()
        });
        if self.surroundings == Surroundings::Native && self.starter.systemd_present().await {
            let mut environment = self.starter.environment.clone();
            environment.extend(token);
            let unit = Unit {
                name: "app-io.github.dogusp.AsyaDrive",
                description: "Asya Drive",
                environment: &environment,
            };
            return self.starter.run_in_unit(unit, &program, Vec::new()).await;
        }
        let mut command = tokio::process::Command::new(program);
        command.envs(token.iter().filter_map(|variable| variable.split_once('=')));
        self.starter.run_as_child(command).await
    }
}
