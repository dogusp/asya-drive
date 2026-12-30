//! Serving the interface without a bus: a connection for each client, and what the daemon tells them all.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use tokio::{
    sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc},
    task::{JoinHandle, JoinSet},
};
use zbus::{
    Connection, OwnedGuid,
    connection::AuthMechanism,
    names::{OwnedUniqueName, UniqueName},
};

use super::sys::{
    place::{Listener, Place, Stream, connection_over},
    process::Process,
};
use crate::{DaemonInterface, Error, Event, OBJECT_PATH, emit};

/// How many clients there may be at a time: far more than a window and some command lines.
const CLIENTS_MAX: usize = 64;

/// How long a client may take for the first words.
const GREETING_TIMEOUT: Duration = Duration::from_secs(10);

/// How many events wait for a client that reads slowly. One that has missed any is disconnected: it connects again
/// and reads everything anew, which is right, while going on would not be.
const EVENTS_MAX: usize = 4096;

/// How long one event may take to be written: a client that takes nothing for so long hangs.
const EVENT_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a client is given to hear the last events and answers when the daemon stops.
const LAST_WORDS_TIMEOUT: Duration = Duration::from_secs(1);

/// The wait after a client could not be let in: a failure that stays does not keep a processor busy.
const AGAIN_AFTER: Duration = Duration::from_millis(100);

/// Whether `caller`, whose connection this is, is still there.
pub(crate) async fn is_there(connection: &Connection, _: &OwnedUniqueName) -> bool {
    !connection.is_closed()
}

/// The daemon's hold on its place: as long as it is there no other daemon can be.
#[derive(Debug)]
#[must_use = "dropping it ends the service"]
pub struct Registration {
    clients: Arc<Clients>,
    listening: JoinHandle<()>,
}

/// Those who are connected.
#[derive(Debug)]
struct Clients {
    /// What each is still to be told; `None` once the daemon stops.
    events: Mutex<Option<Senders>>,
    last: AtomicU64,
    stop: Notify,
}

type Senders = HashMap<OwnedUniqueName, Told>;

/// The way to tell a client.
#[derive(Debug)]
struct Told {
    events: mpsc::Sender<Event>,
    /// Notified when it has missed something.
    behind: Arc<Notify>,
}

impl Told {
    /// Whether it can still be told: not when too much waits for it already.
    fn tell(&self, event: &Event) -> bool {
        let told = self.events.try_send(event.clone()).is_ok();
        if !told {
            self.behind.notify_one();
        }
        told
    }
}

impl Clients {
    fn events(&self) -> MutexGuard<'_, Option<Senders>> {
        self.events.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A name for a client that comes: none is used twice.
    fn name(&self) -> OwnedUniqueName {
        let number = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        UniqueName::from_string_unchecked(format!(":1.{number}")).into()
    }

    /// From now on `name` is told every event; `None` when the daemon stops.
    fn join(&self, name: &OwnedUniqueName) -> Option<(mpsc::Receiver<Event>, Arc<Notify>)> {
        let (sender, events) = mpsc::channel(EVENTS_MAX);
        let behind = Arc::new(Notify::new());
        let told = Told {
            events: sender,
            behind: Arc::clone(&behind),
        };
        self.events().as_mut()?.insert(name.clone(), told);
        Some((events, behind))
    }

    /// Nobody new, and nothing more to tell; what was told already is still sent.
    fn stop(&self) {
        *self.events() = None;
        self.stop.notify_one();
    }
}

/// A client's place among the [`Clients`]: however its connection ends, the core hears of it.
struct Joined {
    /// It has a connection; until then the core cannot have heard of it.
    greeted: bool,
    clients: Arc<Clients>,
    daemon: Arc<DaemonInterface>,
    name: OwnedUniqueName,
}

impl Drop for Joined {
    fn drop(&mut self) {
        if let Some(senders) = self.clients.events().as_mut() {
            senders.remove(&self.name);
        }
        if self.greeted {
            self.daemon.caller_left(&self.name);
        }
    }
}

impl Registration {
    /// Tells the clients of `event`: all of them, or the one it is for. It waits for nobody.
    pub fn emit(&self, event: &Event) {
        let mut clients = self.clients.events();
        let Some(clients) = clients.as_mut() else {
            return;
        };
        match event.to() {
            Some(name) => {
                if clients.get(name).is_some_and(|client| !client.tell(event)) {
                    clients.remove(name);
                }
            }
            None => clients.retain(|_, client| client.tell(event)),
        }
    }

    /// Ends the service: nobody new is let in, and those who are there hear what was told already and get the answers
    /// they wait for, if both come within a second. The place is then free for another
    /// daemon, on Windows only once an answer that took longer is done or this process has ended.
    ///
    /// # Errors
    ///
    /// None here; on Linux the bus may fail.
    pub async fn release(mut self) -> Result<(), Error> {
        self.clients.stop();
        // Each client is given its time by itself; this one is only for what nobody foresaw.
        if tokio::time::timeout(3 * LAST_WORDS_TIMEOUT, &mut self.listening)
            .await
            .is_err()
        {
            self.listening.abort();
            let _ = (&mut self.listening).await;
        }
        Ok(())
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.listening.abort();
    }
}

/// Takes `place` for `daemon` and serves it there.
///
/// # Errors
///
/// [`Error::AlreadyRunning`] when a daemon has the place; [`Error::RequestName`] when it cannot be had.
pub async fn serve(place: &Place, daemon: DaemonInterface) -> Result<Registration, Error> {
    let listener = Listener::claim(place)
        .await
        .map_err(|error| Error::RequestName(error.into()))?
        .ok_or(Error::AlreadyRunning)?;
    let clients = Arc::new(Clients {
        events: Mutex::new(Some(HashMap::new())),
        last: AtomicU64::new(0),
        stop: Notify::new(),
    });
    let listening = tokio::spawn(listen(listener, Arc::new(daemon), Arc::clone(&clients)));
    Ok(Registration { clients, listening })
}

/// Lets clients in until the [`Registration`] is released, and then waits for those who are there.
async fn listen(mut listener: Listener, daemon: Arc<DaemonInterface>, clients: Arc<Clients>) {
    let id = OwnedGuid::from(zbus::Guid::generate());
    let room = Arc::new(Semaphore::new(CLIENTS_MAX));
    let mut serving = JoinSet::new();
    loop {
        let came = tokio::select! {
            came = listener.accept() => came,
            () = clients.stop.notified() => break,
            // Those that ended are taken out as they do.
            Some(_) = serving.join_next() => continue,
        };
        let (stream, process) = match came {
            Ok(came) => came,
            Err(error) => {
                tracing::warn!(%error, "a client could not be let in");
                tokio::time::sleep(AGAIN_AFTER).await;
                continue;
            }
        };
        let process = match process {
            Ok(process) if process.is_ours() => process,
            Ok(_) => {
                tracing::warn!("refused a program of another user");
                continue;
            }
            // One that only looked whether the daemon is there is gone by now.
            Err(error) => {
                tracing::debug!(%error, "refused a program that the system does not name");
                continue;
            }
        };
        let Ok(permit) = Arc::clone(&room).try_acquire_owned() else {
            tracing::warn!(most = CLIENTS_MAX, "too many clients; refused another");
            continue;
        };
        let joined = Joined {
            greeted: false,
            name: clients.name(),
            clients: Arc::clone(&clients),
            daemon: Arc::clone(&daemon),
        };
        serving.spawn(client(stream, process, id.clone(), joined, permit));
    }
    drop(listener);
    while serving.join_next().await.is_some() {}
}

/// Serves one client until it goes, hangs or the daemon stops.
async fn client(
    stream: Stream,
    process: Process,
    id: OwnedGuid,
    mut joined: Joined,
    _room: OwnedSemaphorePermit,
) {
    let name = joined.name.clone();
    // Before the first word, so that nothing that happens after the client's first question is missed.
    let Some((mut events, behind)) = joined.clients.join(&name) else {
        return;
    };
    let policy = joined.daemon.policy().for_caller(name.clone(), process);
    let greeting = connection_over(stream)
        .p2p()
        .server(id)
        .auth_mechanism(AuthMechanism::Anonymous)
        .serve_at(OBJECT_PATH, joined.daemon.for_caller(policy))
        .build();
    let connection = match tokio::time::timeout(GREETING_TIMEOUT, greeting).await {
        Ok(Ok(connection)) => connection,
        Ok(Err(error)) => {
            tracing::debug!(%error, "a client went before it said anything");
            return;
        }
        Err(_) => {
            tracing::debug!("a client said nothing");
            return;
        }
    };
    // It can have asked for something already; nothing awaits between the two.
    joined.greeted = true;
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            () = connection.closed() => return,
        };
        let Some(event) = event else { break };
        let told = tokio::select! {
            told = emit(&connection, event) => Some(told),
            () = behind.notified() => None,
            () = tokio::time::sleep(EVENT_TIMEOUT) => None,
        };
        match told {
            Some(Ok(())) => {}
            Some(Err(error)) => {
                tracing::debug!(client = %name, %error, "a client cannot be told");
                break;
            }
            None => {
                tracing::warn!(client = %name, "a client takes nothing any more: disconnected");
                let _ = connection.close().await;
                return;
            }
        }
    }
    // The answers under way first: the one to "quit" is among them.
    let end = connection.graceful_shutdown();
    if tokio::time::timeout(LAST_WORDS_TIMEOUT, end).await.is_err() {
        tracing::debug!(client = %name, "a client did not get every answer before the end");
    }
}
