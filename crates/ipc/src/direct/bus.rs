//! The way to the daemon: finding it, starting it, and whether it is there over time.

use std::{
    io,
    path::PathBuf,
    pin::Pin,
    process::Stdio,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use futures_core::Stream;
use tokio::{
    process::Command,
    sync::{Mutex, mpsc, watch},
    task::JoinHandle,
};
use zbus::{
    connection::AuthMechanism,
    names::{OwnedUniqueName, UniqueName},
};

use super::{
    DAEMON_PROGRAM, beside_this,
    owner::{CheckedOwner, OwnerCheck, OwnerError},
    sys::place::{Place, connection_over},
};
use crate::{Error, Started};

/// How often it is looked whether a daemon that is being started is there.
const STARTING_POLL: Duration = Duration::from_millis(50);

/// How often it is looked whether a daemon came or went that this program has no connection to. With a connection
/// nothing is asked: its end is told.
const PRESENCE_POLL: Duration = Duration::from_secs(1);

/// The way to the daemon: where it answers, and the one connection this program has to it.
#[derive(Debug, Clone)]
pub struct Route(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    place: Place,
    /// What starts the daemon.
    program: Option<PathBuf>,
    /// One at a time connects.
    connecting: Mutex<()>,
    held: watch::Sender<Option<CheckedOwner>>,
}

/// The folder whose name gives the place where a developer's or a test's own daemon answers
/// ([`Place::for_tests`]), instead of the user's. Only a debug build made with the `dev-unchecked-daemon` feature
/// reads it.
#[cfg(all(debug_assertions, feature = "dev-unchecked-daemon"))]
pub const PLACE_VARIABLE: &str = "ASYA_DRIVE_DEV_PLACE";

/// The way to this user's daemon.
///
/// # Errors
///
/// [`Error::SessionBus`] when the system does not say who the user is.
pub async fn open_route() -> Result<Route, Error> {
    #[cfg(all(debug_assertions, feature = "dev-unchecked-daemon"))]
    if let Some(folder) = std::env::var_os(PLACE_VARIABLE) {
        tracing::warn!(
            variable = PLACE_VARIABLE,
            "development build: not the user's own daemon"
        );
        // Nobody starts one there.
        return Ok(Route::new(Place::for_tests(folder.as_ref()), None));
    }
    let place = Place::of_this_user().map_err(|error| Error::SessionBus(error.into()))?;
    Ok(Route::new(place, beside_this(DAEMON_PROGRAM).ok()))
}

impl Route {
    fn new(place: Place, program: Option<PathBuf>) -> Self {
        Self(Arc::new(Inner {
            place,
            program,
            connecting: Mutex::new(()),
            held: watch::Sender::new(None),
        }))
    }

    /// The way to a daemon at `place`, which `program` starts. For tests.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn to(place: Place, program: PathBuf) -> Self {
        Self::new(place, Some(program))
    }

    /// The connection there is, while it is one.
    fn held(&self) -> Option<CheckedOwner> {
        let held = self.0.held.borrow().clone();
        held.filter(|owner| !owner.connection.is_closed())
    }

    pub(super) fn holds(&self, owner: &CheckedOwner) -> bool {
        self.held().is_some_and(|held| held.name == owner.name)
    }

    /// The daemon, checked and connected to.
    pub(super) async fn reach(&self, check: &OwnerCheck) -> Result<CheckedOwner, OwnerError> {
        let _one = self.0.connecting.lock().await;
        if let Some(held) = self.held() {
            return Ok(held);
        }
        let (stream, process) = self
            .0
            .place
            .open()
            .await
            .map_err(OwnerError::Unreachable)?
            .ok_or(OwnerError::NotRunning)?;
        // Before a word is said.
        let verification = check.judge(&process.map_err(OwnerError::Unreadable)?)?;
        let connection = connection_over(stream)
            .p2p()
            .auth_mechanism(AuthMechanism::Anonymous)
            .build()
            .await
            .map_err(OwnerError::Connection)?;
        let owner = CheckedOwner {
            name: daemon_name(connection.server_guid().as_str()),
            verification,
            connection,
        };
        self.0.held.send_replace(Some(owner.clone()));
        Ok(owner)
    }
}

/// The name of the daemon with this id, in the shape that names have on a bus.
fn daemon_name(id: &str) -> OwnedUniqueName {
    // 32 hexadecimal digits: every such name is valid.
    UniqueName::from_string_unchecked(format!(":1.{id}")).into()
}

/// Starts the daemon, and waits until it answers. Whether what answers is our daemon is for
/// [`OwnerCheck::check`] to say.
///
/// # Errors
///
/// [`Error::NotRunning`] when there is no daemon to start; [`Error::ActivationFailed`] when it could not be started
/// or ended before it answered; [`Error::Call`] when its place cannot be looked at. It has no bound of its own.
pub async fn start_daemon(route: &Route) -> Result<Started, Error> {
    let there = || match route.held() {
        Some(_) => Ok(true),
        None => (route.0.place.is_taken()).map_err(|error| Error::Call(error.into())),
    };
    if there()? {
        return Ok(Started::AlreadyRunning);
    }
    let program = route.0.program.as_ref().ok_or(Error::NotRunning)?;
    let failed = |error: io::Error| Error::ActivationFailed(error.into());
    let mut command = Command::new(program);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(folder) = program.parent() {
        // It must not keep the folder this program happens to be in.
        command.current_dir(folder);
    }
    let mut daemon = match super::sys::process::start_on_its_own(&mut command) {
        Ok(daemon) => daemon,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(Error::NotRunning),
        Err(error) => return Err(failed(error)),
    };
    loop {
        if there()? {
            return Ok(Started::Started);
        }
        if let Some(status) = daemon.try_wait().map_err(failed)? {
            // Another one may have been faster.
            if there()? {
                return Ok(Started::AlreadyRunning);
            }
            return Err(failed(io::Error::other(format!(
                "it ended at once ({status})"
            ))));
        }
        tokio::time::sleep(STARTING_POLL).await;
    }
}

/// Watches whether a daemon answers where `route` leads: the stream yields a name first (`None` when nobody
/// answers), then each change. One that this program has not connected to yet has no name of its own. It never
/// starts the daemon, and never ends.
///
/// # Errors
///
/// [`Error::Watch`] when the place cannot be looked at.
pub async fn watch_owner(route: &Route) -> Result<OwnerStream, Error> {
    let now = present(route).map_err(|error| Error::Watch(error.into()))?;
    let (sender, changes) = mpsc::unbounded_channel();
    let route = route.clone();
    let task = tokio::spawn(async move {
        let mut now = now;
        let mut held = route.0.held.subscribe();
        while sender.send(now.clone()).is_ok() {
            now = loop {
                let connected = route.held();
                match &connected {
                    // The end of the connection is the end of the daemon.
                    Some(owner) if now.is_some() => {
                        owner.connection.closed().await;
                        break None;
                    }
                    Some(owner) => break Some(owner.name.clone()),
                    None => {}
                }
                tokio::select! {
                    () = tokio::time::sleep(PRESENCE_POLL) => {}
                    // Somebody connected meanwhile.
                    _ = held.changed() => continue,
                }
                match present(&route) {
                    Ok(then) if then.is_some() != now.is_some() => break then,
                    Ok(_) => {}
                    Err(error) => tracing::debug!(%error, "cannot look for the daemon"),
                }
            };
        }
    });
    Ok(OwnerStream { changes, task })
}

/// Who answers now.
fn present(route: &Route) -> io::Result<Option<OwnedUniqueName>> {
    if let Some(held) = route.held() {
        return Ok(Some(held.name));
    }
    let taken = route.0.place.is_taken()?;
    Ok(taken.then(|| UniqueName::from_static_str_unchecked(":0.0").into()))
}

/// Whether the daemon answers over time, from [`watch_owner`].
#[derive(Debug)]
pub struct OwnerStream {
    changes: mpsc::UnboundedReceiver<Option<OwnedUniqueName>>,
    task: JoinHandle<()>,
}

impl Drop for OwnerStream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Stream for OwnerStream {
    type Item = Option<OwnedUniqueName>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().changes.poll_recv(context)
    }
}
