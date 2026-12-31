//! The daemon on the session bus: starting it, and who owns its name over time.

use std::{
    pin::Pin,
    task::{Context, Poll},
};

use futures_core::Stream;
use zbus::{
    Connection,
    fdo::{self, DBusProxy, NameOwnerChangedStream, StartServiceReply},
    names::{BusName, OwnedUniqueName, WellKnownName},
    proxy::CacheProperties,
};

use super::appimage::offer_services;
use crate::{
    BUS_NAME, Error, Started,
    error::{BUS_ERRORS, error_name},
};

/// The way to the daemon: the session bus.
pub type Route = Connection;

/// The way to this user's daemon.
///
/// # Errors
///
/// [`Error::SessionBus`] when the session bus cannot be reached.
pub async fn open_route() -> Result<Route, Error> {
    Connection::session().await.map_err(Error::SessionBus)
}

/// dbus-daemon's errors for a program it could not start.
const SPAWN_ERRORS: &str = "org.freedesktop.DBus.Error.Spawn.";

/// systemd's errors, which the bus passes on when it starts a service through systemd.
const SYSTEMD_ERRORS: &str = "org.freedesktop.systemd1.";

/// Asks the bus to start the daemon through D-Bus activation (`StartServiceByName`), and waits
/// until its name has an owner. The question goes to the bus alone: nothing is sent to whoever
/// owns the name, which has not been checked yet. In the AppImage the bus is first given what it starts
/// ([`offer_services`]); only here, so that who just looks whether the daemon runs puts nothing back after it was told to quit.
///
/// # Errors
///
/// - [`Error::NotRunning`] when the bus has nothing to start: no daemon is installed as a
///   D-Bus service for this session (`ServiceUnknown`, and the name is not among the bus's
///   activatable names) and nobody owns the name. A name owned without a service file (a daemon
///   started by hand) is [`Started::AlreadyRunning`].
/// - [`Error::ActivationFailed`] when the start failed: dbus-daemon's `Spawn.*`, a
///   `org.freedesktop.systemd1.*` error when systemd starts the service, dbus-broker's
///   `NameHasNoOwner` ("Could not activate remote peer …"), or `ServiceUnknown` for a name the
///   bus lists as activatable (dbus-broker's answer to `StartServiceByName` when the unit
///   fails).
/// - [`Error::Refused`] for the bus's other errors, [`Error::Call`] when the call failed on our
///   side.
pub async fn start_daemon(connection: &Connection) -> Result<Started, Error> {
    if let Err(problem) = offer_services(connection).await {
        // A daemon that runs already is reached all the same, and one that doesn't is said to be missing.
        tracing::warn!(error = ?problem, "the session bus can't start this AppImage's services");
    }
    let bus = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(Error::Proxy)?;
    let name = WellKnownName::from_static_str_unchecked(BUS_NAME);
    match bus.start_service_by_name(name.clone(), 0).await {
        Ok(StartServiceReply::Success) => Ok(Started::Started),
        Ok(StartServiceReply::AlreadyRunning) => Ok(Started::AlreadyRunning),
        Err(error) => {
            let error = zbus::Error::from(error);
            if error_name(&error).is_none_or(|name| name.as_str() != SERVICE_UNKNOWN) {
                return Err(start_error(error));
            }
            // "Unknown" says too little on its own: dbus-daemon looks for a service file before
            // it looks at the name, so a daemon started by hand with none installed is unknown
            // to it; and dbus-broker answers a unit that failed to start the same way.
            let owned = bus
                .name_has_owner(BusName::from(name))
                .await
                .map_err(|error| start_error(error.into()))?;
            let activatable = !owned
                && bus
                    .list_activatable_names()
                    .await
                    .map_err(|error| start_error(error.into()))?
                    .iter()
                    .any(|activatable| activatable.as_str() == BUS_NAME);
            unknown_service(error, owned, activatable)
        }
    }
}

/// The error name of a `StartServiceByName` that found nothing to start, or a start that failed
/// (dbus-broker).
const SERVICE_UNKNOWN: &str = "org.freedesktop.DBus.Error.ServiceUnknown";

/// What a `ServiceUnknown` answer to `StartServiceByName` means, from whether the name has an
/// owner now and whether the bus lists it as activatable: a running owner is
/// [`Started::AlreadyRunning`], an activatable name a failed start, anything else nothing
/// installed.
fn unknown_service(error: zbus::Error, owned: bool, activatable: bool) -> Result<Started, Error> {
    if owned {
        Ok(Started::AlreadyRunning)
    } else if activatable {
        Err(Error::ActivationFailed(error))
    } else {
        Err(Error::NotRunning)
    }
}

/// Maps the error of `StartServiceByName`, which the bus itself answers, by name:
///
/// - `ServiceUnknown`: [`Error::NotRunning`], nothing to start;
/// - `NameHasNoOwner`, `Spawn.*` and `org.freedesktop.systemd1.*`: [`Error::ActivationFailed`];
/// - any other `org.freedesktop.DBus.Error.*`: [`Error::Refused`];
/// - everything else (local failures): [`Error::Call`].
fn start_error(error: zbus::Error) -> Error {
    let Some(name) = error_name(&error) else {
        return Error::Call(error);
    };
    match name.as_str() {
        "org.freedesktop.DBus.Error.ServiceUnknown" => Error::NotRunning,
        "org.freedesktop.DBus.Error.NameHasNoOwner" => Error::ActivationFailed(error),
        name if name.starts_with(SPAWN_ERRORS) || name.starts_with(SYSTEMD_ERRORS) => {
            Error::ActivationFailed(error)
        }
        name if name.starts_with(BUS_ERRORS) => Error::Refused(error),
        _ => Error::Call(error),
    }
}

/// Watches who owns [`BUS_NAME`] on the bus of `connection`: the stream yields the current
/// owner's unique name first (`None` when no daemon runs), then each change, and ends when the
/// connection closes. It never starts the daemon.
///
/// The bus's owner-change signal is subscribed to before the current owner is asked for, so
/// no change between the two is missed; a value equal to the previous one is not repeated.
///
/// # Errors
///
/// [`Error::Watch`] when the subscription or the question to the bus fails.
pub async fn watch_owner(connection: &Connection) -> Result<OwnerStream, Error> {
    let bus = DBusProxy::new(connection).await.map_err(Error::Watch)?;
    let changes = bus
        .receive_name_owner_changed_with_args(&[(0, BUS_NAME)])
        .await
        .map_err(Error::Watch)?;
    let name = BusName::from(WellKnownName::from_static_str_unchecked(BUS_NAME));
    let current = match bus.get_name_owner(name).await {
        Ok(owner) => Some(owner),
        Err(fdo::Error::NameHasNoOwner(_)) => None,
        Err(error) => return Err(Error::Watch(error.into())),
    };
    Ok(OwnerStream {
        first_pending: true,
        last: current,
        changes,
    })
}

/// The owners of [`BUS_NAME`] over time, from [`watch_owner`]: `Some(unique name)` while a
/// daemon owns the name, `None` while none does.
pub struct OwnerStream {
    /// Whether `last` still holds the owner found when the watch started, not yet yielded.
    first_pending: bool,
    /// The owner last yielded (or about to be, see `first_pending`), so repeats are skipped.
    last: Option<OwnedUniqueName>,
    changes: NameOwnerChangedStream,
}

impl std::fmt::Debug for OwnerStream {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("OwnerStream")
            .field("last", &self.last)
            .finish_non_exhaustive()
    }
}

impl Stream for OwnerStream {
    type Item = Option<OwnedUniqueName>;

    fn poll_next(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.first_pending {
            this.first_pending = false;
            return Poll::Ready(Some(this.last.clone()));
        }
        loop {
            let Some(signal) = std::task::ready!(Pin::new(&mut this.changes).poll_next(context))
            else {
                return Poll::Ready(None);
            };
            // The match rule already filters on the name and the bus driver is the sender; a
            // signal whose arguments do not parse cannot come from the bus and is skipped.
            let Ok(arguments) = signal.args() else {
                continue;
            };
            if arguments.name().as_str() != BUS_NAME {
                continue;
            }
            let owner: Option<OwnedUniqueName> = arguments
                .new_owner()
                .as_ref()
                .map(|name| OwnedUniqueName::from(name.to_owned()));
            if this.last == owner {
                continue;
            }
            this.last.clone_from(&owner);
            return Poll::Ready(Some(owner));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{SERVICE_UNKNOWN, start_error, unknown_service};
    use crate::{
        Activation, Error, Started,
        client::connect_on_within,
        error::testing::{keeps_the_message, kind, reply},
    };

    /// Error names `StartServiceByName` is answered with, by dbus-daemon and dbus-broker, and
    /// what they map to.
    const START_CASES: &[(&str, &str)] = &[
        ("org.freedesktop.DBus.Error.ServiceUnknown", "NotRunning"),
        (
            "org.freedesktop.DBus.Error.NameHasNoOwner",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.ChildExited",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.ChildSignaled",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.ExecFailed",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.ServiceNotFound",
            "ActivationFailed",
        ),
        (
            "org.freedesktop.DBus.Error.Spawn.FailedToSetup",
            "ActivationFailed",
        ),
        ("org.freedesktop.systemd1.UnitMasked", "ActivationFailed"),
        ("org.freedesktop.systemd1.NoSuchUnit", "ActivationFailed"),
        (
            "org.freedesktop.systemd1.TransactionIsDestructive",
            "ActivationFailed",
        ),
        ("org.freedesktop.DBus.Error.AccessDenied", "Refused"),
        ("org.freedesktop.DBus.Error.LimitsExceeded", "Refused"),
        ("org.freedesktop.DBus.Error.NoMemory", "Refused"),
        ("org.freedesktop.DBus.Error.TimedOut", "Refused"),
        ("org.freedesktop.DBus.Error.Failed", "Refused"),
        // The bus answers StartServiceByName itself: even these are its own.
        ("org.freedesktop.DBus.Error.UnknownMethod", "Refused"),
        ("org.freedesktop.DBus.Error.InvalidArgs", "Refused"),
        ("io.github.dogusp.AsyaDrive.Error.Failed", "Call"),
    ];

    /// `connect_on` is bounded as a whole: here a system manager that never answers holds the
    /// owner check, whose own bound is set far beyond the connect's.
    #[tokio::test]
    async fn connecting_is_bounded_as_a_whole() {
        use asya_drive_test_bus::{Answer, FakeSystemd, TestBus};

        use crate::{DaemonInterface, OwnerCheck, SystemBus, UnitFiles};

        let bus = TestBus::builder().start_or_fail();
        let system_bus = TestBus::builder().start_or_fail();
        let _user_manager = FakeSystemd::serve(&bus, Answer::NoUnit).await.unwrap();
        let _system_manager = FakeSystemd::serve(&system_bus, Answer::Silent)
            .await
            .unwrap();
        let daemon = bus.connect().await.unwrap();
        let _registration = crate::serve(&daemon, DaemonInterface::for_tests("1.0.0"))
            .await
            .unwrap();
        let client = bus.connect().await.unwrap();
        let check = OwnerCheck::systemd_trusting(
            UnitFiles::trusting([], []),
            SystemBus::at(system_bus.address(), [rustix::process::geteuid().as_raw()]),
        )
        .with_timeout(Duration::from_secs(60));
        let started = std::time::Instant::now();
        let result = connect_on_within(
            &client,
            &check,
            Activation::Never,
            Duration::from_millis(300),
        )
        .await;
        assert!(matches!(result, Err(Error::TimedOut)), "{result:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(crate::CONNECT_TIMEOUT, Duration::from_secs(25));
    }

    /// `ServiceUnknown` is decided by the name's owner and the bus's activatable names: an
    /// owner first (a daemon started by hand), then an activatable name (dbus-broker's answer
    /// for a unit that failed), then nothing installed.
    #[test]
    fn an_unknown_service_is_decided_by_owner_and_activatable_names() {
        let unknown = || reply(SERVICE_UNKNOWN);
        for activatable in [false, true] {
            assert!(matches!(
                unknown_service(unknown(), true, activatable),
                Ok(Started::AlreadyRunning)
            ));
        }
        let failed = unknown_service(unknown(), false, true).unwrap_err();
        assert_eq!(kind(&failed), "ActivationFailed");
        keeps_the_message(SERVICE_UNKNOWN, &failed);
        assert_eq!(
            kind(&unknown_service(unknown(), false, false).unwrap_err()),
            "NotRunning"
        );
    }

    #[test]
    fn start_errors_map_to_typed_errors() {
        for &(name, expected) in START_CASES {
            let mapped = start_error(reply(name));
            assert_eq!(kind(&mapped), expected, "{name}");
            keeps_the_message(name, &mapped);
        }
    }

    #[test]
    fn local_failures_are_call_errors() {
        assert!(matches!(
            start_error(zbus::Error::InputOutput(
                std::io::Error::from(std::io::ErrorKind::TimedOut).into()
            )),
            Error::Call(_)
        ));
    }
}
