//! Serving the interface on the session bus: the object, and the name that is the lock.

use std::{sync::Arc, time::Duration};

use zbus::{
    Connection,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
    names::{BusName, OwnedUniqueName},
    object_server::Interface as _,
    proxy::CacheProperties,
};

use super::handshake::Handshake;
use crate::{BUS_NAME, DaemonInterface, Error, OBJECT_PATH};

/// Whether `caller` is still on the bus. The bus answers `NameHasOwner` in order with its
/// `NameOwnerChanged`, so who is still there now leaves with a signal.
pub(crate) async fn is_there(connection: &Connection, caller: &OwnedUniqueName) -> bool {
    let present = async {
        DBusProxy::builder(connection)
            .cache_properties(CacheProperties::No)
            .build()
            .await?
            .name_has_owner(BusName::from(caller.as_ref()))
            .await
            .map_err(zbus::Error::from)
    };
    present.await.unwrap_or_else(|error| {
        // Fail closed: what cannot be confirmed alive is treated as gone.
        tracing::debug!(caller = %caller, %error, "cannot tell whether the caller is still on the bus");
        false
    })
}

/// The daemon's hold on the bus: its object is served and it owns [`BUS_NAME`].
///
/// Dropping it keeps both until the connection closes; [`Registration::release`] gives them up
/// before that, so a new daemon can start at once.
#[derive(Debug)]
#[must_use = "the name is held until the connection closes or `release` is called"]
pub struct Registration {
    connection: Connection,
}

impl Registration {
    /// Gives up [`BUS_NAME`] and stops serving the object, in that order, so no call reaches a
    /// half-removed daemon.
    ///
    /// # Errors
    ///
    /// [`Error::Release`] when the bus does not answer the request or the object cannot be
    /// removed; the bus releases the name anyway when the connection closes.
    /// [`Error::NotOwner`] when this connection no longer owned the name, so this release did
    /// not free it. The object is removed in both cases where the call got that far.
    pub async fn release(self) -> Result<(), Error> {
        let released = self
            .connection
            .release_name(BUS_NAME)
            .await
            .map_err(Error::Release)?;
        self.connection
            .object_server()
            .remove::<DaemonInterface, _>(OBJECT_PATH)
            .await
            .map_err(Error::Release)?;
        Handshake::withdraw(&self.connection, OBJECT_PATH).await;
        if released {
            Ok(())
        } else {
            Err(Error::NotOwner)
        }
    }
}

/// Serves `daemon` at [`OBJECT_PATH`] on `connection`, then claims [`BUS_NAME`].
///
/// The object is registered first, so a call that started the daemon through D-Bus activation,
/// which the bus delivers as soon as the name has an owner, always finds it; and the name is
/// asked for only once a call to this connection was answered, because zbus begins to take calls
/// in the background and never answers one that comes before. The name is asked for without queueing and without allowing replacement: owning it is the lock that keeps one
/// daemon per session, and no other program can take it over.
///
/// In the Flatpak and the AppImage [`crate::HANDSHAKE_INTERFACE`] is served beside it, before the name is asked for.
///
/// # Errors
///
/// [`Error::AlreadyRunning`] when another connection owns the name (the object is removed again
/// before returning), [`Error::Register`] when the object cannot be registered, this connection
/// already serves one or it takes no calls within 20 seconds, [`Error::RequestName`] when the bus fails the request.
pub async fn serve(
    connection: &Connection,
    daemon: DaemonInterface,
) -> Result<Registration, Error> {
    let handshake = daemon.policy().handshake().cloned();
    let objects = connection.object_server();
    let refused = objects
        .at(OBJECT_PATH, daemon)
        .await
        .map_err(Error::Register)?;
    if refused.is_some() {
        return Err(Error::Register(zbus::Error::InterfaceExists(
            DaemonInterface::name(),
            // `OBJECT_PATH` is a valid object path: `at` above has just parsed it.
            zbus::ObjectPath::from_static_str_unchecked(OBJECT_PATH),
        )));
    }
    if let Err(error) = takes_calls(connection).await {
        remove_object(connection).await;
        return Err(Error::Register(error));
    }

    if let Some(handshake) = handshake
        && let Err(error) = handshake.serve(connection, OBJECT_PATH).await
    {
        remove_object(connection).await;
        return Err(Error::Register(error));
    }

    match connection
        .request_name_with_flags(BUS_NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await
    {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok(Registration {
            connection: connection.clone(),
        }),
        // Without `DO_NOT_QUEUE` the bus would queue us; with it, a taken name is `NameTaken`.
        // Should a bus queue us anyway, leave the queue: waiting would make a second daemon.
        Ok(RequestNameReply::InQueue) => {
            let _ = connection.release_name(BUS_NAME).await;
            remove_object(connection).await;
            Err(Error::AlreadyRunning)
        }
        // zbus turns the bus's `Exists` reply into `Err(NameTaken)`, so `Ok(Exists)` cannot
        // happen; it is matched with it so that a zbus that returned it would still be right.
        Err(zbus::Error::NameTaken) | Ok(RequestNameReply::Exists) => {
            remove_object(connection).await;
            Err(Error::AlreadyRunning)
        }
        Err(error) => {
            remove_object(connection).await;
            Err(Error::RequestName(error))
        }
    }
}

/// How long [`serve`] waits for the connection to take calls. It is a matter of milliseconds,
/// on a machine so busy that it is not, of seconds.
const TAKES_CALLS_WITHIN: Duration = Duration::from_secs(20);

/// How long one `Ping` of [`takes_calls`] is waited for before the next: one that came too early
/// gets no answer at all.
const PING_AGAIN_AFTER: Duration = Duration::from_millis(50);

/// Waits until calls to `connection` are answered, by calling itself through the bus. A direct
/// connection (without a bus, and so without a name to wait for) is not looked at.
async fn takes_calls(connection: &Connection) -> zbus::Result<()> {
    let Some(this) = connection.unique_name().filter(|_| connection.is_bus()) else {
        return Ok(());
    };
    let answered = async {
        loop {
            let ping = connection.call_method(
                Some(this),
                OBJECT_PATH,
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            );
            if let Ok(answer) = tokio::time::timeout(PING_AGAIN_AFTER, ping).await {
                return answer.map(drop);
            }
        }
    };
    tokio::time::timeout(TAKES_CALLS_WITHIN, answered)
        .await
        .unwrap_or_else(|_| {
            let late = std::io::Error::from(std::io::ErrorKind::TimedOut);
            Err(zbus::Error::InputOutput(Arc::new(late)))
        })
}

/// Removes the object [`serve`] registered, when serving failed. A failure here is not
/// reported: the caller already gets the error that matters, and a daemon that cannot claim the
/// name exits right after.
async fn remove_object(connection: &Connection) {
    let _ = connection
        .object_server()
        .remove::<DaemonInterface, _>(OBJECT_PATH)
        .await;
    Handshake::withdraw(connection, OBJECT_PATH).await;
}
