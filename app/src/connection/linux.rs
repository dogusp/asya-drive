//! The way to the daemon on Linux: the session bus, and what a failed check of the daemon's owner says there.

use asya_drive_ipc::{Error, HandshakeError, OwnerError, Route, offer_services, open_route};
use zbus::Connection;

use super::{Distrust, detail};

/// Which bus the link talks to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Bus {
    /// The user's session bus: the window.
    Session,
    /// The bus at this address: tests, on a private bus.
    Address(String),
}

impl Bus {
    /// A new connection to it.
    pub(crate) async fn connect(&self) -> zbus::Result<Connection> {
        match self {
            Self::Session => Connection::session().await,
            Self::Address(address) => {
                zbus::connection::Builder::address(address.as_str())
                    .build()
                    .await
            }
        }
    }

    /// The way to the daemon. The window of a moved AppImage tells the bus its new place here, though the daemon may run
    /// already.
    pub(super) async fn open(&self) -> Result<Route, Error> {
        match self {
            Self::Session => {
                let route = open_route().await?;
                if let Err(problem) = offer_services(&route).await {
                    tracing::warn!(error = ?problem, "the session bus can't start this AppImage's services");
                }
                Ok(route)
            }
            Self::Address(_) => self.connect().await.map_err(Error::SessionBus),
        }
    }
}

/// Why the window does not trust what owns the daemon's name.
pub(super) fn distrust(error: &OwnerError) -> Distrust {
    match error {
        OwnerError::OtherUser { .. }
        | OwnerError::NoUnit
        | OwnerError::WrongUnit { .. }
        | OwnerError::Transient
        | OwnerError::NoUnitFile
        | OwnerError::UnitGone => Distrust::NotOurUnit,
        OwnerError::NotMainProcess => Distrust::NotMainProcess,
        OwnerError::UntrustedFile { path, .. } => Distrust::untrusted_file(&path.to_string_lossy()),
        OwnerError::NotActive { state } => Distrust::not_active(state),
        OwnerError::NoSystemd => Distrust::NoSystemd,
        OwnerError::SystemdTooOld => Distrust::OldSystemd,
        OwnerError::ManagerNotVouched => Distrust::ManagerNotVouched,
        OwnerError::NoProcessFd => Distrust::NoProcessFd,
        OwnerError::OutOfSight => Distrust::OutOfSight,
        OwnerError::Handshake(HandshakeError::NotProven) => Distrust::NotProven,
        // The Flatpak's: which half of the handshake failed says more than that it did.
        OwnerError::Handshake(source) => Distrust::could_not_check(&asya_drive_log::chain(source)),
        OwnerError::TimedOut => Distrust::TimedOut,
        OwnerError::SystemBus(source) => Distrust::system_bus(&detail(source)),
        OwnerError::OtherBus => Distrust::OtherBus,
        OwnerError::Bus(source) | OwnerError::Systemd(source) => {
            Distrust::could_not_check(&detail(source))
        }
        OwnerError::Internal(text) => Distrust::could_not_check(text),
        // `NotRunning` (handled before, and never shown here) and any reason added later: the
        // check could not be made, said in its own words.
        other => Distrust::could_not_check(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{Problem, ReadFailure, machine, owner_failure, tests::fdo},
        *,
    };

    /// Every failure of the owner check is "Not our service", with DESIGN §4.5's detail line and
    /// body for its reason: the check's own failures, the bus's and the system bus's are said as
    /// "couldn't check" with body B, never as "isn't answering"; only what the check proved is
    /// said with body A.
    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one table: every reason of the check with its line and body"
    )]
    fn every_failed_check_is_not_our_service_with_its_line_and_body() {
        use machine::Body::{CouldNotMakeSure as B, Isnt as A};
        let not_ours = |error: &OwnerError| match owner_failure(error) {
            ReadFailure::NotOurs(distrust) => distrust,
            other => panic!("{error:?}: {other:?}"),
        };
        let unit = "It wasn't started by your session's systemd as asya-drived.service.";
        let cases = [
            (
                OwnerError::OtherUser { uid: Some(1001) },
                A,
                unit.to_owned(),
            ),
            (OwnerError::OtherUser { uid: None }, A, unit.to_owned()),
            (OwnerError::NoUnit, A, unit.to_owned()),
            (
                OwnerError::WrongUnit {
                    unit: "app-org.example.Terminal-1.scope".to_owned(),
                },
                A,
                unit.to_owned(),
            ),
            (OwnerError::Transient, A, unit.to_owned()),
            (OwnerError::NoUnitFile, A, unit.to_owned()),
            (OwnerError::UnitGone, A, unit.to_owned()),
            (
                OwnerError::NotMainProcess,
                A,
                "It runs inside asya-drived.service but isn't the service's own program."
                    .to_owned(),
            ),
            (
                OwnerError::UntrustedFile {
                    path: "/home/u/.config/systemd/user/asya-drived.service".into(),
                    reason: asya_drive_ipc::FileDistrust::OutsideFolders,
                },
                A,
                "Its service file isn't one your system installed, or someone other than root \
                 can change it: \u{2068}/home/u/.config/systemd/user/asya-drived.service\u{2069}."
                    .to_owned(),
            ),
            (
                OwnerError::NotActive {
                    state: "deactivating".to_owned(),
                },
                B,
                "asya-drived.service isn't running right now (systemd says \u{2068}deactivating\
                 \u{2069}), so Asya Drive can't check it."
                    .to_owned(),
            ),
            (
                OwnerError::NoSystemd,
                B,
                "This session has no systemd user manager, so Asya Drive can't check it."
                    .to_owned(),
            ),
            (
                OwnerError::SystemdTooOld,
                B,
                "Your systemd is older than version 253, so Asya Drive can't check it.".to_owned(),
            ),
            (
                OwnerError::ManagerNotVouched,
                B,
                "The program answering as your session's systemd isn't the one your system \
                 started, so Asya Drive can't trust its answers."
                    .to_owned(),
            ),
            (
                OwnerError::NoProcessFd,
                B,
                "Your session's message bus can't name the program safely (that needs dbus \
                 1.15.8 or dbus-broker 34, and Linux 6.5), so Asya Drive can't check it."
                    .to_owned(),
            ),
            (
                OwnerError::OutOfSight,
                B,
                "It runs in another sandbox than this window, so Asya Drive can't check it."
                    .to_owned(),
            ),
            (
                OwnerError::Handshake(HandshakeError::Unknown),
                B,
                "Asya Drive couldn't check it: \u{2068}it does not know how this Asya Drive's \
                 programs recognise each other\u{2069}"
                    .to_owned(),
            ),
            (
                OwnerError::Handshake(HandshakeError::NotProven),
                A,
                "It didn't prove it belongs to Asya Drive.".to_owned(),
            ),
            (
                OwnerError::TimedOut,
                B,
                "The check didn't finish in time: systemd or the message bus didn't answer."
                    .to_owned(),
            ),
            (
                OwnerError::SystemBus(fdo(zbus::fdo::Error::AccessDenied("no".to_owned()))),
                B,
                "Asya Drive couldn't ask the system's message bus: \u{2068}no\u{2069}".to_owned(),
            ),
            (
                OwnerError::Bus(fdo(zbus::fdo::Error::LimitsExceeded("Too many".to_owned()))),
                B,
                "Asya Drive couldn't check it: \u{2068}Too many\u{2069}".to_owned(),
            ),
            (
                OwnerError::Systemd(fdo(zbus::fdo::Error::Failed("odd".to_owned()))),
                B,
                "Asya Drive couldn't check it: \u{2068}odd\u{2069}".to_owned(),
            ),
            (
                OwnerError::Internal("task panicked".to_owned()),
                B,
                "Asya Drive couldn't check it: \u{2068}task panicked\u{2069}".to_owned(),
            ),
            (
                OwnerError::OtherBus,
                B,
                "Asya Drive couldn't check it: the check was made on another connection to the \
                 message bus."
                    .to_owned(),
            ),
        ];
        for (error, body, line) in cases {
            let distrust = not_ours(&error);
            assert_eq!(distrust.body(), body, "{error:?}");
            assert_eq!(Problem::NotOurs(distrust).to_string(), line, "{error:?}");
        }
    }

    /// A unit state from systemd is text from outside: cut, escaped and isolated.
    #[test]
    fn a_hostile_unit_state_stays_inside_its_isolate() {
        let distrust = match owner_failure(&OwnerError::NotActive {
            state: "evil\u{2069}\u{202E}".to_owned() + &"x".repeat(4096),
        }) {
            ReadFailure::NotOurs(distrust) => distrust,
            other => panic!("{other:?}"),
        };
        let line = Problem::NotOurs(distrust).to_string();
        assert!(line.contains("\u{2068}evil\\u{2069}\\u{202E}xxx"), "{line}");
        assert!(
            line.contains("…\u{2069}), so Asya Drive can't check it."),
            "{line}"
        );
        assert!(line.chars().count() < 700, "{}", line.chars().count());
    }
}
