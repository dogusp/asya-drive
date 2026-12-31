//! The errors of this crate's own functions. Calls made through the generated
//! [`crate::DaemonProxy`] return [`zbus::Error`] instead, as zbus generates them.

/// What can go wrong when connecting to the daemon or serving its interface.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The D-Bus session bus could not be reached: `DBUS_SESSION_BUS_ADDRESS` is unset or wrong,
    /// or no bus runs in this session.
    #[error("cannot connect to the D-Bus session bus")]
    SessionBus(#[source] zbus::Error),

    /// The proxy for the daemon's interface could not be created on the connection.
    #[error("cannot create a proxy for the Asya Drive daemon")]
    Proxy(#[source] zbus::Error),

    /// Another process already owns [`crate::BUS_NAME`]: a daemon already runs in this session.
    #[error("the Asya Drive daemon is already running in this session")]
    AlreadyRunning,

    /// The daemon's object could not be registered at [`crate::OBJECT_PATH`].
    #[error("cannot register the daemon's D-Bus object")]
    Register(#[source] zbus::Error),

    /// The bus refused or failed the request for [`crate::BUS_NAME`] for a reason other than
    /// another owner.
    #[error("cannot request the daemon's bus name")]
    RequestName(#[source] zbus::Error),

    /// Releasing [`crate::BUS_NAME`] or removing the daemon's object failed.
    #[error("cannot release the daemon's bus name")]
    Release(#[source] zbus::Error),

    /// The bus says this connection did not own [`crate::BUS_NAME`] when it released it: the
    /// name was lost or released earlier, so it was not this release that freed it.
    #[error("the daemon's bus name was not owned by this connection when it was released")]
    NotOwner,

    /// No daemon runs and the bus did not start one: nobody owns [`crate::BUS_NAME`] (or the
    /// checked owner is gone), or [`crate::start_daemon`] was answered
    /// `org.freedesktop.DBus.Error.ServiceUnknown`: no daemon is installed as a D-Bus service
    /// (the bus has no service file for the name).
    #[error("the Asya Drive daemon is not running")]
    NotRunning,

    /// [`crate::start_daemon`] asked the bus to start the daemon and the start failed: the
    /// program could not be executed, or it exited or crashed before taking its name. The
    /// source is the bus's answer, with its message: dbus-daemon's
    /// `org.freedesktop.DBus.Error.Spawn.*`, a `org.freedesktop.systemd1.*` error when systemd
    /// starts the service, or dbus-broker's `org.freedesktop.DBus.Error.NameHasNoOwner`
    /// ("Could not activate remote peer …"), which is how it reports every failed activation.
    #[error("the bus could not start the Asya Drive daemon")]
    ActivationFailed(#[source] zbus::Error),

    /// The daemon refused a call that only our own window and CLI may make
    /// ([`crate::NOT_ALLOWED`]): it did not take the caller for ours (ARCHITECTURE §4, "Who may
    /// call"). The window says so in a dialog (DESIGN §4.5); the source carries the daemon's
    /// message.
    #[error("the Asya Drive daemon accepts this call only from its own window and CLI")]
    NotAllowed(#[source] zbus::Error),

    /// The owner of [`crate::BUS_NAME`] did not pass the [`crate::OwnerCheck`]: nothing is
    /// sent to it.
    #[error("the program that owns the daemon's name is not taken for the Asya Drive daemon")]
    NotOurs(#[source] crate::OwnerError),

    /// The bus refused or failed the call before the daemon saw it: an
    /// `org.freedesktop.DBus.Error.*` answer such as `AccessDenied` (its policy),
    /// `LimitsExceeded`, `NoMemory`, `TimedOut` or `Failed`. The answers a service's object
    /// server gives to a call it does not understand (`UnknownMethod`, `UnknownObject`,
    /// `UnknownInterface`, `UnknownProperty`, `PropertyReadOnly`, `InvalidArgs`,
    /// `InvalidSignature`, `NotSupported`) and `NoReply`, the bus's answer when the daemon
    /// disconnected during the call or did not answer in time, are [`Error::Call`] instead.
    #[error("the session bus refused the call to the Asya Drive daemon")]
    Refused(#[source] zbus::Error),

    /// The call reached the daemon and failed there, or failed on our side: the daemon's own
    /// error (named under [`crate::ERROR_PREFIX`]), an answer it gives to a call it does not
    /// understand (a daemon older than the client), the bus's `NoReply` (the daemon
    /// disconnected during the call or did not answer in time), a reply that does not match,
    /// the connection's method timeout, or the connection closing.
    #[error("a call to the Asya Drive daemon failed")]
    Call(#[source] zbus::Error),

    /// The daemon does not know this call, as one that is older than this program and still runs, or it cannot
    /// do what it is about. Only the calls about files on demand and about SharePoint libraries end so; everything
    /// else goes on working.
    #[error("the Asya Drive daemon that is running does not support this")]
    NotSupported(#[source] zbus::Error),

    /// [`crate::connect`] or [`crate::connect_on`] did not finish within their 25 seconds: the
    /// bus or the daemon did not answer.
    #[error("connecting to the Asya Drive daemon took too long")]
    TimedOut,

    /// The paths of a call are none the daemon would take, so it was not sent.
    #[error("the files of a call to the Asya Drive daemon can't be named like this")]
    Paths(#[from] crate::types::PathsError),

    /// Watching who owns [`crate::BUS_NAME`] could not be set up.
    #[error("cannot watch the daemon's bus name")]
    Watch(#[source] zbus::Error),
}

/// The daemon's own answers to calls it refuses or cannot carry out, each named under
/// [`crate::ERROR_PREFIX`] (`io.github.dogusp.AsyaDrive.Error.<variant>`). The text is for logs
/// and people; clients decide by the name.
#[derive(Debug, Clone, PartialEq, Eq, zbus::DBusError)]
#[zbus(prefix = "io.github.dogusp.AsyaDrive.Error")]
#[non_exhaustive]
pub enum DaemonError {
    /// The caller is not admitted (another user, a sandbox or container, a process the daemon
    /// cannot read), or the call is one only our own window and CLI may make and the caller is
    /// not one of them (ARCHITECTURE §4, "Who may call"). [`crate::NOT_ALLOWED`].
    NotAllowed(String),
    /// No account has this id (or the id does not have an id's shape).
    UnknownAccount(String),
    /// No sign-in has this id, or it belongs to another connection.
    UnknownSignIn(String),
    /// No client is kept under this id for this connection (`BeginSignInWithClient`, `SetClient`,
    /// `GooglePage`): it was used, dropped, or never given.
    UnknownClient(String),
    /// No sign-out has this id, or it belongs to another connection.
    UnknownSignOut(String),
    /// An argument is out of its bounds: a malformed client id, an unknown provider, page or
    /// choice, a text too long. Also a library where only an account can be meant (its sign-in, storage and
    /// name), and an account where only a library can.
    InvalidArgument(String),
    /// The account is signing in or signing out already; or the sign-in's page is not ready
    /// yet (`SignInAddress`); or the folder tree is being written on a disk that does not let it
    /// be read meanwhile (a home folder on a network): ask again in a moment.
    Busy(String),
    /// `BeginSignIn`: Asya Drive keeps as many accounts as it can (1,000); one has to be removed
    /// first (DESIGN §7.3). `AddLibrary`: the same of the libraries.
    TooManyAccounts(String),
    /// `BeginSignIn`, `ReauthenticateAccount`, `SetClientId`: as many sign-ins run at once as
    /// Asya Drive allows (4), for all windows and the command line together; one has to end first
    /// (DESIGN §7.3).
    TooManySignIns(String),
    /// The account's tree has no folder with this id: it was deleted, it is not a folder, or it
    /// never existed.
    UnknownFolder(String),
    /// Nothing of the account's folder tree was read yet: `FolderTreeStatus` says why.
    TreeNotReady(String),
    /// The account has no sync folder, and the call is about one.
    NoSyncRoot(String),
    /// `FinishSetup`: the account has a sync folder, and nothing asks for another setup.
    HasSyncRoot(String),
    /// `FinishSetup`, `UseSyncRoot`, `AdoptReplacedDrive`, `AdoptDriveInFolder`: no check gave this
    /// token to this connection, or it was used or is too old. Check again. `SaveDiagnostics`: no
    /// report was prepared under this id for this connection. Prepare it again.
    UnknownCheck(String),
    /// `SafetyStopFiles`: the account has no such safety stop any more.
    UnknownStop(String),
    /// `HoldPendingChange` and its like: no change of this connection waits under this id. It was made
    /// already, taken back, or never was.
    UnknownChange(String),
    /// `PrepareAdoptDrive`, `AdoptReplacedDrive`, `AdoptDriveInFolder`: the account's drive was not
    /// replaced.
    NotReplaced(String),
    /// `AnswerDeletedLinks`, `RestoreDocuments`, `RetrySyncIssues`: nothing syncs the account at the moment,
    /// so nobody could take the call: it is paused or signed out, its setup is not finished, or its folder can't be
    /// used. For the first two also while it is not known what waits ([`SyncIssues::known`]). Nothing was
    /// done; `AccountStatus` says why.
    ///
    /// [`SyncIssues::known`]: crate::types::SyncIssues::known
    NotSyncing(String),
    /// `RestoreDocuments`: the account only downloads, so nothing is changed on its drive, and the documents
    /// stay in the trash there. `SyncBothWays` changes that.
    OnlyDownloads(String),
    /// The calls about files on demand and about SharePoint libraries: this daemon does not have them. [`Error::NotSupported`] on the client's
    /// side.
    NotSupported(String),
    /// Something on the daemon's side failed (its account list could not be written).
    Failed(String),
}

impl DaemonError {
    /// The daemon's error a reply carries, read from its name and message; `None` for any other
    /// reply.
    #[must_use]
    pub fn from_reply(name: &str, message: &str) -> Option<Self> {
        let message = message.to_owned();
        let variant = name.strip_prefix(crate::ERROR_PREFIX)?;
        Some(match variant {
            "NotAllowed" => Self::NotAllowed(message),
            "UnknownAccount" => Self::UnknownAccount(message),
            "UnknownSignIn" => Self::UnknownSignIn(message),
            "UnknownClient" => Self::UnknownClient(message),
            "UnknownSignOut" => Self::UnknownSignOut(message),
            "InvalidArgument" => Self::InvalidArgument(message),
            "Busy" => Self::Busy(message),
            "TooManyAccounts" => Self::TooManyAccounts(message),
            "TooManySignIns" => Self::TooManySignIns(message),
            "UnknownFolder" => Self::UnknownFolder(message),
            "TreeNotReady" => Self::TreeNotReady(message),
            "NoSyncRoot" => Self::NoSyncRoot(message),
            "HasSyncRoot" => Self::HasSyncRoot(message),
            "UnknownCheck" => Self::UnknownCheck(message),
            "UnknownStop" => Self::UnknownStop(message),
            "UnknownChange" => Self::UnknownChange(message),
            "NotReplaced" => Self::NotReplaced(message),
            "NotSyncing" => Self::NotSyncing(message),
            "OnlyDownloads" => Self::OnlyDownloads(message),
            "NotSupported" => Self::NotSupported(message),
            "Failed" => Self::Failed(message),
            _ => return None,
        })
    }
}

impl Error {
    /// The daemon's own error behind [`Error::Call`], [`Error::NotAllowed`] or [`Error::NotSupported`], when the
    /// daemon answered with one of [`DaemonError`]'s names.
    #[must_use]
    pub fn daemon_error(&self) -> Option<DaemonError> {
        let (Self::Call(error) | Self::NotAllowed(error) | Self::NotSupported(error)) = self else {
            return None;
        };
        let zbus::Error::MethodError(name, message, _) = error else {
            return None;
        };
        DaemonError::from_reply(name.as_str(), message.as_deref().unwrap_or_default())
    }
}

/// The `org.freedesktop.DBus.Error.*` answers a service's own object server gives to a call it
/// does not understand: they come from the daemon, not the bus.
pub(crate) const SERVICE_ANSWERS: &[&str] = &[
    "org.freedesktop.DBus.Error.UnknownMethod",
    "org.freedesktop.DBus.Error.UnknownObject",
    "org.freedesktop.DBus.Error.UnknownInterface",
    "org.freedesktop.DBus.Error.UnknownProperty",
    "org.freedesktop.DBus.Error.PropertyReadOnly",
    "org.freedesktop.DBus.Error.InvalidArgs",
    "org.freedesktop.DBus.Error.InvalidSignature",
    "org.freedesktop.DBus.Error.NotSupported",
];

/// The bus's error names, all under this prefix.
pub(crate) const BUS_ERRORS: &str = "org.freedesktop.DBus.Error.";

/// The D-Bus error name of `error`, when it is an error reply.
pub(crate) fn error_name(error: &zbus::Error) -> Option<String> {
    match error {
        zbus::Error::FDO(fdo_error) => Some(zbus::DBusError::name(&**fdo_error).to_string()),
        zbus::Error::MethodError(name, _, _) => Some(name.to_string()),
        _ => None,
    }
}

/// What the tests of the mappings share.
#[cfg(test)]
pub(crate) mod testing {
    use super::Error;

    /// An error reply with `name`, as zbus gives it to a caller.
    pub(crate) fn reply(name: &str) -> zbus::Error {
        let call = zbus::message::Message::method_call("/", "Get")
            .destination("io.github.dogusp.AsyaDrive.Daemon")
            .build(&())
            .unwrap();
        let reply = zbus::message::Message::error(&call.header(), name)
            .build(&("a message from the bus",))
            .unwrap();
        zbus::Error::from(reply)
    }

    pub(crate) fn kind(error: &Error) -> &'static str {
        match error {
            Error::NotRunning => "NotRunning",
            Error::ActivationFailed(_) => "ActivationFailed",
            Error::Refused(_) => "Refused",
            Error::Call(_) => "Call",
            Error::NotAllowed(_) => "NotAllowed",
            Error::NotSupported(_) => "NotSupported",
            other => panic!("{other:?}"),
        }
    }

    /// The bus's own message stays with the error.
    pub(crate) fn keeps_the_message(name: &str, error: &Error) {
        if let Error::ActivationFailed(source)
        | Error::Refused(source)
        | Error::Call(source)
        | Error::NotAllowed(source)
        | Error::NotSupported(source) = error
        {
            assert!(
                source.to_string().contains("a message from the bus"),
                "{name}: {source}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DaemonError, Error};
    use std::error::Error as _;

    /// Each of the daemon's errors goes out under its own name and is read back as itself.
    #[test]
    fn every_daemon_error_has_a_name_of_its_own() {
        let text = || "why".to_owned();
        let errors = [
            DaemonError::NotAllowed(text()),
            DaemonError::UnknownAccount(text()),
            DaemonError::UnknownSignIn(text()),
            DaemonError::UnknownClient(text()),
            DaemonError::UnknownSignOut(text()),
            DaemonError::InvalidArgument(text()),
            DaemonError::Busy(text()),
            DaemonError::TooManyAccounts(text()),
            DaemonError::TooManySignIns(text()),
            DaemonError::UnknownFolder(text()),
            DaemonError::TreeNotReady(text()),
            DaemonError::NoSyncRoot(text()),
            DaemonError::HasSyncRoot(text()),
            DaemonError::UnknownCheck(text()),
            DaemonError::UnknownStop(text()),
            DaemonError::UnknownChange(text()),
            DaemonError::NotReplaced(text()),
            DaemonError::NotSyncing(text()),
            DaemonError::OnlyDownloads(text()),
            DaemonError::NotSupported(text()),
            DaemonError::Failed(text()),
        ];
        let mut names = std::collections::HashSet::new();
        for error in errors {
            let name = zbus::DBusError::name(&error).to_string();
            assert!(name.starts_with(crate::ERROR_PREFIX), "{name}");
            assert_eq!(DaemonError::from_reply(&name, "why"), Some(error));
            assert!(names.insert(name));
        }
        assert_eq!(
            DaemonError::from_reply("io.github.dogusp.AsyaDrive.Error.FromTheFuture", ""),
            None
        );
    }

    #[test]
    fn messages_name_the_failure_and_keep_the_cause() {
        let error = Error::SessionBus(zbus::Error::InvalidReply);
        assert_eq!(error.to_string(), "cannot connect to the D-Bus session bus");
        assert!(error.source().is_some());

        let error = Error::AlreadyRunning;
        assert_eq!(
            error.to_string(),
            "the Asya Drive daemon is already running in this session"
        );
        assert!(error.source().is_none());

        let error = Error::Refused(zbus::Error::InvalidReply);
        assert_eq!(
            error.to_string(),
            "the session bus refused the call to the Asya Drive daemon"
        );
        assert!(error.source().is_some());

        let error = Error::ActivationFailed(zbus::Error::InvalidReply);
        assert_eq!(
            error.to_string(),
            "the bus could not start the Asya Drive daemon"
        );
        assert!(error.source().is_some());
    }
}
