//! D-Bus's errors, sorted into the store's own.

use super::crypto::CryptoError;
use crate::Error;

/// A failure of the session's cryptography, without detail that could help an attacker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(transparent)]
pub struct CryptoFailure(#[from] pub(crate) CryptoError);

impl From<CryptoError> for Error {
    fn from(error: CryptoError) -> Self {
        Self::Crypto(CryptoFailure(error))
    }
}

/// The D-Bus error name of `error`, when it is an error reply.
pub(crate) fn error_name(error: &zbus::Error) -> Option<String> {
    match error {
        zbus::Error::FDO(fdo_error) => Some(zbus::DBusError::name(&**fdo_error).to_string()),
        zbus::Error::MethodError(name, _, _) => Some(name.to_string()),
        _ => None,
    }
}

/// The bus's answers for a name nobody owns and nobody could start.
const NOT_RUNNING: &[&str] = &[
    "org.freedesktop.DBus.Error.ServiceUnknown",
    "org.freedesktop.DBus.Error.NameHasNoOwner",
];

/// dbus-daemon's errors for a service it could not start, and systemd's when it starts it.
const START_FAILURES: &[&str] = &[
    "org.freedesktop.DBus.Error.Spawn.",
    "org.freedesktop.systemd1.",
];

/// The bus's answer when the service disconnected during the call or did not answer in time.
const NO_REPLY: &str = "org.freedesktop.DBus.Error.NoReply";

/// The answers for an object that went away between two calls: the Secret Service's own, and
/// those of the D-Bus libraries for a path or interface no longer there (older
/// releases of GNOME's D-Bus library answer `UnknownMethod`).
const GONE: &[&str] = &[
    "org.freedesktop.Secret.Error.NoSuchObject",
    "org.freedesktop.DBus.Error.UnknownObject",
    "org.freedesktop.DBus.Error.UnknownInterface",
    "org.freedesktop.DBus.Error.UnknownMethod",
];

/// Whether `error` says the object the call went to no longer exists.
pub(crate) fn is_gone(error: &Error) -> bool {
    matches!(error, Error::Refused(error)
        if error_name(error).is_some_and(|name| GONE.contains(&name.as_str())))
}

/// Where a call was sent, which decides what "nobody owns the name" means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Target<'a> {
    /// `org.freedesktop.secrets`, which the bus may start: nobody there means no service.
    WellKnown,
    /// The unique name of the service that answered the operation's first call: nobody there
    /// means it went away in the middle.
    Owner(&'a zbus::names::OwnedUniqueName),
}

/// Maps the error of a call to the Secret Service.
pub(crate) fn classify(error: zbus::Error, target: Target<'_>) -> Error {
    // Our own connection failed: the bus, not the service.
    if let zbus::Error::InputOutput(_) = &error {
        return Error::BusClosed(Some(error));
    }
    let Some(name) = error_name(&error) else {
        return Error::Bus(error);
    };
    let name = name.as_str();
    if NOT_RUNNING.contains(&name) {
        return match target {
            Target::WellKnown => Error::NoService(error),
            Target::Owner(_) => Error::ServiceVanished(Some(error)),
        };
    }
    if START_FAILURES.iter().any(|prefix| name.starts_with(prefix)) {
        return Error::NoService(error);
    }
    if name == NO_REPLY {
        return Error::ServiceVanished(Some(error));
    }
    if name == "org.freedesktop.Secret.Error.IsLocked" {
        return Error::Locked;
    }
    Error::Refused(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn method_error(name: &str) -> zbus::Error {
        zbus::Error::MethodError(
            zbus::names::OwnedErrorName::try_from(name).unwrap(),
            Some("message".to_owned()),
            zbus::message::Message::method_call("/", "Ping")
                .build(&())
                .unwrap(),
        )
    }

    #[test]
    fn bus_answers_are_sorted_by_who_gave_them() {
        let owner = zbus::names::OwnedUniqueName::try_from(":1.42").unwrap();
        let unknown = "org.freedesktop.DBus.Error.ServiceUnknown";
        assert!(matches!(
            classify(method_error(unknown), Target::WellKnown),
            Error::NoService(_)
        ));
        assert!(matches!(
            classify(method_error(unknown), Target::Owner(&owner)),
            Error::ServiceVanished(Some(_))
        ));
        assert!(matches!(
            classify(
                method_error("org.freedesktop.DBus.Error.Spawn.ExecFailed"),
                Target::WellKnown
            ),
            Error::NoService(_)
        ));
        assert!(matches!(
            classify(
                method_error("org.freedesktop.systemd1.UnitMasked"),
                Target::WellKnown
            ),
            Error::NoService(_)
        ));
        assert!(matches!(
            classify(method_error(NO_REPLY), Target::Owner(&owner)),
            Error::ServiceVanished(Some(_))
        ));
        assert!(matches!(
            classify(
                method_error("org.freedesktop.Secret.Error.IsLocked"),
                Target::Owner(&owner)
            ),
            Error::Locked
        ));
        assert!(matches!(
            classify(
                method_error("org.freedesktop.Secret.Error.NoSuchObject"),
                Target::Owner(&owner)
            ),
            Error::Refused(_)
        ));
        assert!(matches!(
            classify(zbus::Error::InvalidReply, Target::Owner(&owner)),
            Error::Bus(_)
        ));
        let broken = std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        assert!(matches!(
            classify(
                zbus::Error::InputOutput(broken.into()),
                Target::Owner(&owner)
            ),
            Error::BusClosed(Some(_))
        ));
    }

    #[test]
    fn objects_that_went_away_are_told_from_other_refusals() {
        let owner = zbus::names::OwnedUniqueName::try_from(":1.42").unwrap();
        for name in GONE {
            assert!(
                is_gone(&classify(method_error(name), Target::Owner(&owner))),
                "{name}"
            );
        }
        for other in [
            "org.freedesktop.DBus.Error.AccessDenied",
            "org.freedesktop.DBus.Error.InvalidArgs",
        ] {
            assert!(
                !is_gone(&classify(method_error(other), Target::Owner(&owner))),
                "{other}"
            );
        }
        assert!(!is_gone(&Error::Locked));
    }
}
