//! One window per session on Linux (DESIGN §4.1, §15.9; ARCHITECTURE §4): the window owns the
//! application id [`crate::APP_ID`] on the session bus and serves `org.freedesktop.Application`
//! at [`OBJECT_PATH`]; a second start finds the name taken, asks the running window to show
//! itself (`Activate`, passing on its launch ids) and exits.
//!
//! [`claim`] does both halves, all of it within one deadline ([`ANSWER_TIMEOUT`]):
//!
//! 1. It connects to the bus, serves the object and waits until a call to its own connection is
//!    answered, then asks for the name without queueing and without allowing replacement. So an
//!    `Activate` that arrives the moment the name is ours is answered: zbus drops calls that
//!    come before its task that takes them has begun.
//! 2. Name ours: [`Claim::Primary`], whose connection must live as long as the window. Every
//!    `Activate` hands its checked launch ids ([`LaunchIds::from_platform_data`]) to the
//!    `activated` callback, on the bus's thread, and is answered once the window has taken them
//!    to show itself ([`Answer`]); once the window is closing, or when it closes first, it is
//!    refused ([`Closing`]) and `Activate` answers with an error, so the caller opens a window
//!    of its own instead of exiting on a promise nobody keeps. How often the window shows
//!    itself for other starts is limited ([`SHOW_BURST`], [`SHOW_SPACING`]).
//! 3. Name taken: the owner is **checked** before anything is sent to it
//!    ([`check_owner`]): it must be this very program (the same executable file), run by the
//!    same user, unsandboxed, outside any container, under the same security label. A launch
//!    token lets its holder take the focus, so it goes only to our own window. In the Flatpak,
//!    where neither can see the other's process, the owner proves with the Flatpak's handshake
//!    that it belongs to it ([`Handshake`]), which every window there serves; one that says nothing for
//!    [`PROOF_TIMEOUT`] is not ours. Then `Activate`
//!    on the owner's unique name (so a new owner cannot slip in between), with this start's
//!    launch ids, not allowing the bus to start anything. An answer is [`Claim::HandedOver`]:
//!    the caller exits with status 0 and shows nothing.
//! 4. An owner that is ours and answers with an error is closing: it refuses requests a moment
//!    before it gives the name up. This start watches the name's owner (`NameOwnerChanged`,
//!    subscribed to before it asks for the name again, so no release falls in between) and asks
//!    on every change until the deadline. The name may go to another start that waited too: that
//!    one is asked to show itself like any other. One that does not answer is given up on
//!    [`SECOND_REQUEST`] before the deadline, and that time goes to the same: the name is asked
//!    for again, and on every change.
//! 5. An owner that is **not ours** gets one immediate second request (it may just have quit,
//!    or its connection been gone when it was checked) and no waiting, so a program squatting
//!    on the name cannot delay a start. An owner that came in its place is looked at once, too.
//! 6. The name still taken: [`Claim::Alone`]: the caller opens its own window and the log names
//!    the reason.
//!
//! Without a session bus, or when the bus does not answer, the result is [`Claim::Alone`] too:
//! the window opens and its own link shows the No session bus page.
//!
//! `Open` and `ActivateAction` answer `org.freedesktop.DBus.Error.NotSupported`: the window
//! opens no files and has no actions (its desktop entry lists none and has no `MimeType`).

use std::{
    collections::HashMap,
    io,
    os::fd::{AsFd as _, AsRawFd as _, OwnedFd},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use asya_drive_ipc::{CallerPolicy, Handshake, KeyPlace, Recognise};
use futures_util::StreamExt as _;
use tokio::time::timeout_at;
use tracing::{debug, info, warn};
use zbus::{
    Connection, OwnedVariant, Proxy, fdo,
    fdo::{DBusProxy, NameOwnerChangedStream, RequestNameFlags, RequestNameReply},
    interface,
    names::{BusName, OwnedUniqueName, WellKnownName},
    proxy::{CacheProperties, MethodFlags},
};

use crate::{
    APP_ID,
    connection::Bus,
    launch::{Dropped, LaunchIds},
};

use super::{Activated, Alone, Answer, Claim, Closing, LogSpacing, RELEASE_TIMEOUT};

/// Where the window serves `org.freedesktop.Application`: the application id as a path, as the
/// specification asks.
pub const OBJECT_PATH: &str = "/io/github/dogusp/AsyaDrive";

/// The interface the window serves.
pub const INTERFACE: &str = "org.freedesktop.Application";

/// How much of the claim's time is kept back from an owner that does not answer, for asking for
/// the name again.
pub const SECOND_REQUEST: Duration = Duration::from_millis(500);

/// How long an owner may take to prove that it is ours, in the Flatpak and the AppImage. The window answers on the bus's
/// thread, whatever it is doing: it takes milliseconds.
pub(super) const PROOF_TIMEOUT: Duration = Duration::from_secs(1);

/// How many owners that are not this window a start looks at before it opens its own: the one
/// that held the name, and one that took its place meanwhile.
const FOREIGN_OWNERS: u32 = 2;

/// The connection that holds the name and serves the object.
#[derive(Debug)]
pub struct Primary {
    connection: Connection,
}

impl Primary {
    /// The connection that holds the name.
    #[must_use]
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Gives the name up, so a start from now on opens its own window instead of asking this
    /// one; waits at most [`RELEASE_TIMEOUT`]. The object stays served, refusing every
    /// `Activate` that still reaches the connection by its unique name.
    pub async fn release(&self) {
        match tokio::time::timeout(RELEASE_TIMEOUT, self.connection.release_name(APP_ID)).await {
            Ok(Ok(_)) => debug!("the window gave its application id up"),
            Ok(Err(error)) => warn!(%error, "cannot give the application id up"),
            Err(_) => warn!("the bus did not answer the release of the application id"),
        }
    }
}

/// The object a running window serves.
struct Application {
    activated: Activated,
    log: Mutex<LogSpacing>,
}

impl Application {
    fn new(activated: Activated) -> Self {
        Self {
            activated,
            log: Mutex::new(LogSpacing::new()),
        }
    }
}

#[allow(
    clippy::unused_self,
    clippy::needless_pass_by_value,
    reason = "zbus calls the methods of an interface on its object, with owned arguments"
)]
#[interface(name = "org.freedesktop.Application")]
impl Application {
    /// Shows the window and asks for the focus with the launch ids received; answers once the
    /// window has taken them. Answers `org.freedesktop.DBus.Error.Failed` when the window is
    /// closing, or closes before it takes them.
    async fn activate(&self, platform_data: HashMap<String, OwnedVariant>) -> fdo::Result<()> {
        let (ids, dropped) = LaunchIds::from_platform_data(&platform_data);
        let (token, startup_id) = (ids.activation_token.is_some(), ids.startup_id.is_some());
        let line = self
            .log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .line(Instant::now());
        if let Some(skipped) = line {
            info!(
                activation_token = token,
                startup_id,
                earlier_not_logged = skipped,
                "another start asked to show the window"
            );
            dropped.iter().for_each(Dropped::warn);
        } else {
            debug!(
                activation_token = token,
                startup_id, "another start asked to show the window"
            );
            dropped.iter().for_each(Dropped::debug);
        }
        let refused = |closing: Closing| fdo::Error::Failed(closing.to_string());
        (self.activated)(ids)
            .map_err(refused)?
            .wait()
            .await
            .map_err(refused)
    }

    /// The window opens no files.
    fn open(
        &self,
        uris: Vec<String>,
        platform_data: HashMap<String, OwnedVariant>,
    ) -> fdo::Result<()> {
        let _ = (uris, platform_data);
        Err(fdo::Error::NotSupported(
            "Asya Drive opens no files".to_owned(),
        ))
    }

    /// The window has no actions.
    fn activate_action(
        &self,
        action_name: String,
        parameter: Vec<OwnedVariant>,
        platform_data: HashMap<String, OwnedVariant>,
    ) -> fdo::Result<()> {
        let _ = (action_name, parameter, platform_data);
        Err(fdo::Error::NotSupported(
            "Asya Drive has no actions".to_owned(),
        ))
    }
}

/// Claims the window's application id on `bus`, or hands this start over to the window that
/// holds it (see the module's documentation). `ids` are this start's launch ids, passed on to a
/// running window that passed [`check_owner`]; `activated` is called with the launch ids of
/// every later start while this one holds the name. Everything happens within `timeout` from
/// the call (`ANSWER_TIMEOUT` for the window).
pub async fn claim<F>(bus: &Bus, ids: &LaunchIds, timeout: Duration, activated: F) -> Claim
where
    F: Fn(LaunchIds) -> Result<Answer, Closing> + Send + Sync + 'static,
{
    let deadline = tokio::time::Instant::now() + timeout;
    let claim = claim_on(bus, ids, deadline, Arc::new(activated)).await;
    match &claim {
        Claim::Primary(_) => info!("the window holds its application id"),
        Claim::HandedOver => info!("the window that is already open was asked to show itself"),
        Claim::Alone(reason) => warn!(
            reason = %reason,
            "opening a window of this start's own, without the application id"
        ),
    }
    claim
}

fn late() -> Alone {
    Alone::NoBus("no answer in time".to_owned())
}

async fn claim_on(
    bus: &Bus,
    ids: &LaunchIds,
    deadline: tokio::time::Instant,
    activated: Activated,
) -> Claim {
    let connection = match timeout_at(deadline, bus.connect()).await {
        Ok(Ok(connection)) => connection,
        Ok(Err(error)) => return Claim::Alone(Alone::NoBus(error.to_string())),
        Err(_) => return Claim::Alone(late()),
    };
    claim_with(connection, ids, deadline, activated).await
}

/// [`claim_on`], once connected.
async fn claim_with(
    connection: Connection,
    ids: &LaunchIds,
    deadline: tokio::time::Instant,
    activated: Activated,
) -> Claim {
    let serving = connection
        .object_server()
        .at(OBJECT_PATH, Application::new(activated));
    match timeout_at(deadline, serving).await {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => return Claim::Alone(Alone::Refused(error.to_string())),
        Err(_) => return Claim::Alone(late()),
    }
    if let Some(place) = KeyPlace::of_this_program() {
        match timeout_at(deadline, serve_handshake(&connection, place)).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Claim::Alone(Alone::Refused(error.to_string())),
            Err(_) => return Claim::Alone(late()),
        }
    }
    match timeout_at(deadline, takes_calls(&connection)).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => return Claim::Alone(Alone::Refused(error.to_string())),
        Err(_) => return Claim::Alone(late()),
    }
    match take_or_hand_over(&connection, ids, deadline).await {
        Ok(Settled::Ours) => Claim::Primary(Primary { connection }),
        Ok(Settled::HandedOver) => Claim::HandedOver,
        Err(reason) => Claim::Alone(reason),
    }
}

/// Serves the Flatpak's handshake for the application id beside the window's object.
async fn serve_handshake(connection: &Connection, place: KeyPlace) -> zbus::Result<()> {
    Handshake::new(place, APP_ID)
        .serve(connection, OBJECT_PATH)
        .await
}

/// How long one `Ping` of [`takes_calls`] is waited for before the next: one that came too early
/// gets no answer at all.
const PING_AGAIN_AFTER: Duration = Duration::from_millis(50);

/// Waits until calls to `connection` are answered, by calling itself through the bus: zbus takes
/// calls in a task of its own and drops those that arrive before it has begun, so the name is
/// asked for only after this (as `asya_drive_ipc::serve` does for the daemon). The caller limits
/// the time.
async fn takes_calls(connection: &Connection) -> zbus::Result<()> {
    let Some(this) = connection.unique_name() else {
        return Ok(());
    };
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
}

/// How the claim was settled, when it was.
enum Settled {
    /// The name is this start's.
    Ours,
    /// The window that holds the name shows itself.
    HandedOver,
}

/// Asks for the name, or its owner to show itself, until one of them works or nothing more can
/// be done before `deadline` (points 2 to 6 of the module's documentation).
async fn take_or_hand_over(
    connection: &Connection,
    ids: &LaunchIds,
    deadline: tokio::time::Instant,
) -> Result<Settled, Alone> {
    let answer_by = deadline.checked_sub(SECOND_REQUEST).unwrap_or(deadline);
    // The last owner asked, and what came of it.
    let mut failed: Option<(OwnedUniqueName, Alone)> = None;
    let mut foreign = 0;
    // The changes of the name's owner; subscribed to once an owner of ours failed.
    let mut releases: Option<NameOwnerChangedStream> = None;
    loop {
        // What to say when the bus fails from here on: why the owner failed, if one did.
        let because = |reason: Alone, failed: Option<(OwnedUniqueName, Alone)>| {
            failed.map_or(reason, |(_, earlier)| earlier)
        };
        match request_name(connection, deadline).await {
            Ok(true) => return Ok(Settled::Ours),
            Ok(false) => {}
            Err(reason) => return Err(because(reason, failed)),
        }
        let owner = match timeout_at(deadline, current_owner(connection)).await {
            Ok(Ok(Some(owner))) => owner,
            // Given up since the request: ask again.
            Ok(Ok(None)) => continue,
            Ok(Err(error)) => return Err(because(Alone::Refused(error.to_string()), failed)),
            Err(_) => return Err(because(late(), failed)),
        };
        if let Some((earlier, reason)) = &failed {
            match after_failure(reason, *earlier == owner, foreign) {
                AfterFailure::GiveUp => return Err(reason.clone()),
                AfterFailure::Wait => {
                    let change = match &mut releases {
                        Some(releases) => timeout_at(deadline, releases.next()).await,
                        None => Ok(None),
                    };
                    if !matches!(change, Ok(Some(_))) {
                        return Err(reason.clone());
                    }
                    continue;
                }
                AfterFailure::Ask => {}
            }
        }
        // An owner that came within the last moments has all that is left.
        let answer_by = if tokio::time::Instant::now() < answer_by {
            answer_by
        } else {
            deadline
        };
        let Err(reason) = hand_over(connection, &owner, ids, answer_by).await else {
            return Ok(Settled::HandedOver);
        };
        if matches!(reason, Alone::NotOurs(_)) {
            foreign += 1;
        } else {
            debug!(%reason, "waiting for the window that holds the application id to give it up");
            if releases.is_none() {
                // Before the name is asked for again, so that a release after that is seen.
                releases = watch_owner(connection, deadline).await;
            }
        }
        failed = Some((owner, reason));
    }
}

/// What a start does about the owner it finds after an earlier one failed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AfterFailure {
    /// Asks it to show itself: it is another one.
    Ask,
    /// Waits for it to give the name up: it is the same one, and ours.
    Wait,
    /// Opens its own window.
    GiveUp,
}

/// See [`AfterFailure`]: the last owner asked failed for `reason`; the owner now is the `same`
/// one or not; `foreign` owners so far were not ours.
fn after_failure(reason: &Alone, same: bool, foreign: u32) -> AfterFailure {
    let not_ours = matches!(reason, Alone::NotOurs(_));
    if not_ours && (same || foreign >= FOREIGN_OWNERS) {
        AfterFailure::GiveUp
    } else if same {
        AfterFailure::Wait
    } else {
        AfterFailure::Ask
    }
}

/// The changes of the application id's owner from now on; `None`, logged, when the bus does not
/// allow it or does not answer.
async fn watch_owner(
    connection: &Connection,
    deadline: tokio::time::Instant,
) -> Option<NameOwnerChangedStream> {
    let subscribing = async {
        DBusProxy::builder(connection)
            .cache_properties(CacheProperties::No)
            .build()
            .await?
            .receive_name_owner_changed_with_args(&[(0, APP_ID)])
            .await
    };
    match timeout_at(deadline, subscribing).await {
        Ok(Ok(changes)) => Some(changes),
        Ok(Err(error)) => {
            warn!(%error, "cannot watch the owner of the application id");
            None
        }
        Err(_) => {
            warn!("the bus did not answer watching the owner of the application id");
            None
        }
    }
}

/// Asks for the application id without queueing: `Ok(true)` when it is ours, `Ok(false)` when
/// another connection holds it.
async fn request_name(
    connection: &Connection,
    deadline: tokio::time::Instant,
) -> Result<bool, Alone> {
    let request = connection.request_name_with_flags(APP_ID, RequestNameFlags::DO_NOT_QUEUE);
    match timeout_at(deadline, request).await {
        Ok(Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner)) => Ok(true),
        // zbus turns the bus's `Exists` into `Err(NameTaken)`; both mean taken.
        Ok(Err(zbus::Error::NameTaken) | Ok(RequestNameReply::Exists)) => Ok(false),
        // With `DO_NOT_QUEUE` the bus never queues; should one do it anyway, leave the queue
        // (within the same deadline), or this start would take the name when the window closes,
        // without a window of its own.
        Ok(Ok(RequestNameReply::InQueue)) => {
            if timeout_at(deadline, connection.release_name(APP_ID))
                .await
                .is_err()
            {
                warn!("the bus did not answer leaving the queue for the application id");
            }
            Ok(false)
        }
        Ok(Err(error)) => Err(Alone::Refused(error.to_string())),
        Err(_) => Err(late()),
    }
}

/// Checks the name's `owner`, then calls `Activate` on it, all of it before `deadline`.
async fn hand_over(
    connection: &Connection,
    owner: &OwnedUniqueName,
    ids: &LaunchIds,
    deadline: tokio::time::Instant,
) -> Result<(), Alone> {
    match timeout_at(deadline, check_owner(connection, owner)).await {
        Ok(Ok(())) => {}
        Ok(Err(refusal)) => {
            warn!(
                owner = %refusal.owner,
                pid = refusal.pid,
                cgroup = refusal.cgroup.as_deref().unwrap_or(""),
                reason = %refusal.reason,
                "the application id is held by a program that is not Asya Drive's window; \
                 nothing is sent to it"
            );
            return Err(Alone::NotOurs(refusal.reason));
        }
        Err(_) => return Err(late()),
    }
    let call = async {
        // No property cache: the interface has none, and filling one would call the owner.
        let proxy = zbus::proxy::Builder::<Proxy<'_>>::new(connection)
            .destination(owner.clone())
            .path(OBJECT_PATH)
            .interface(INTERFACE)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        proxy
            .call_with_flags::<_, _, ()>(
                "Activate",
                MethodFlags::NO_AUTO_START,
                &(ids.platform_data(),),
            )
            .await
            .map(|_| ())
    };
    match timeout_at(deadline, call).await {
        Ok(Ok(())) => Ok(()),
        Ok(Err(error)) => Err(Alone::Failed(error.to_string())),
        Err(_) => Err(Alone::NoAnswer),
    }
}

/// The unique name that owns the application id now, if any.
async fn current_owner(connection: &Connection) -> Result<Option<OwnedUniqueName>, zbus::Error> {
    let bus = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let name = BusName::from(WellKnownName::from_static_str_unchecked(APP_ID));
    match bus.get_name_owner(name).await {
        Ok(owner) => Ok(Some(owner)),
        Err(fdo::Error::NameHasNoOwner(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Why the owner of the name is not this window, with what identifies it for the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotOurWindow {
    /// The owner's unique name.
    pub owner: String,
    /// Its process id, when the bus gave a pidfd for it.
    pub pid: Option<u32>,
    /// Its control group (`/proc/<pid>/cgroup`), when readable.
    pub cgroup: Option<String>,
    /// Why it is refused.
    pub reason: String,
}

/// Checks the owner `owner` of the application id before anything is sent to it: the daemon's
/// own check of its callers ([`CallerPolicy`]: the same user, a pidfd from the bus, the same
/// security label, the same pid, mount and user namespaces, no `/.flatpak-info`), and then that
/// its executable is the very file this start runs (`/proc/<pid>/exe` and `/proc/self/exe` on
/// the same device with the same inode). Everything that cannot be read refuses. In the Flatpak
/// the owner proves that it belongs to it instead.
///
/// # Errors
///
/// [`NotOurWindow`] says why, with the owner's pid and control group where they are known.
pub async fn check_owner(
    connection: &Connection,
    owner: &OwnedUniqueName,
) -> Result<(), NotOurWindow> {
    let refuse = |pid, cgroup, reason: String| NotOurWindow {
        owner: owner.to_string(),
        pid,
        cgroup,
        reason,
    };
    if let Some(place) = KeyPlace::of_this_program() {
        return check_by_key(connection, owner, &place)
            .await
            .map_err(|reason| refuse(None, None, reason));
    }
    let pidfd = match process_fd(connection, owner).await {
        Ok(pidfd) => pidfd,
        Err(reason) => return Err(refuse(None, None, reason)),
    };
    let facts = tokio::task::spawn_blocking(move || executable_facts(&pidfd))
        .await
        .unwrap_or_else(|_| Err("the check was stopped".to_owned()));
    let facts = match facts {
        Ok(facts) => facts,
        Err(reason) => return Err(refuse(None, None, reason)),
    };
    let policy = CallerPolicy::installed()
        .map_err(|error| refuse(Some(facts.pid), facts.cgroup.clone(), error.to_string()))?;
    if let Err(refusal) = policy.check(connection, &owner.as_ref()).await {
        return Err(refuse(
            Some(facts.pid),
            facts.cgroup,
            asya_drive_log::chain(&refusal),
        ));
    }
    if !facts.same_executable {
        return Err(refuse(
            Some(facts.pid),
            facts.cgroup,
            "its executable is another file than this program's".to_owned(),
        ));
    }
    Ok(())
}

/// Has `owner` prove with the key in `place` that it is a window of this Asya Drive. One that has not within [`PROOF_TIMEOUT`] is
/// none.
async fn check_by_key(
    connection: &Connection,
    owner: &OwnedUniqueName,
    place: &KeyPlace,
) -> Result<(), String> {
    let owner = Recognise {
        owner,
        service: APP_ID,
        path: OBJECT_PATH,
    };
    match tokio::time::timeout(PROOF_TIMEOUT, owner.check(connection, place)).await {
        Ok(checked) => checked.map_err(|error| asya_drive_log::chain(&error)),
        Err(_) => Err(format!(
            "it did not prove within {PROOF_TIMEOUT:?} that it belongs to this Asya Drive"
        )),
    }
}

/// The pidfd the bus gives for `owner`.
async fn process_fd(connection: &Connection, owner: &OwnedUniqueName) -> Result<OwnedFd, String> {
    let bus = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await
        .map_err(|error| error.to_string())?;
    let credentials = bus
        .get_connection_credentials(BusName::from(owner.as_ref()))
        .await
        .map_err(|error| error.to_string())?;
    credentials
        .into_process_fd()
        .map(OwnedFd::from)
        .ok_or_else(|| "the bus gives no pidfd for it".to_owned())
}

/// What [`check_owner`] reads about the owner's process.
#[derive(Debug)]
struct ExecutableFacts {
    pid: u32,
    cgroup: Option<String>,
    same_executable: bool,
}

/// Reads the process `pidfd` pins: its pid, control group and whether its executable is this
/// program's file; then makes sure the pid still names that process. Blocking.
fn executable_facts(pidfd: &OwnedFd) -> Result<ExecutableFacts, String> {
    let fdinfo = format!("/proc/self/fdinfo/{}", pidfd.as_fd().as_raw_fd());
    let pid = pid_of(&fdinfo)?;
    let identity = |path: &str| {
        std::fs::metadata(path).map(|metadata| {
            use std::os::unix::fs::MetadataExt as _;
            (metadata.dev(), metadata.ino())
        })
    };
    let unreadable = |error: io::Error| format!("its executable cannot be read: {error}");
    let theirs = Executable {
        identity: identity(&format!("/proc/{pid}/exe")).map_err(unreadable)?,
        path: std::fs::read_link(format!("/proc/{pid}/exe")).map_err(unreadable)?,
    };
    let unreadable =
        |error: io::Error| format!("this program's executable cannot be read: {error}");
    let ours = Executable {
        identity: identity("/proc/self/exe").map_err(unreadable)?,
        path: std::fs::read_link("/proc/self/exe").map_err(unreadable)?,
    };
    let cgroup = std::fs::read_to_string(format!("/proc/{pid}/cgroup"))
        .ok()
        .map(|text| text.trim().chars().take(512).collect());
    if pid_of(&fdinfo)? != pid {
        return Err("its process ended while it was checked".to_owned());
    }
    Ok(ExecutableFacts {
        pid,
        cgroup,
        same_executable: same_program(&theirs, &ours),
    })
}

/// An executable as `/proc/<pid>/exe` shows it: the file's (device, inode) and the link's text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Executable {
    identity: (u64, u64),
    path: std::path::PathBuf,
}

/// Whether the owner's executable `theirs` is this program `ours`: the same file (device and
/// inode); or, after an upgrade replaced the file while the window ran, the file that was at
/// this program's own path (the kernel shows the replaced file as `<path> (deleted)`, and only a
/// process that ran the file at that path shows that text).
fn same_program(theirs: &Executable, ours: &Executable) -> bool {
    if theirs.identity == ours.identity {
        return true;
    }
    theirs
        .path
        .to_str()
        .and_then(|path| path.strip_suffix(" (deleted)"))
        .is_some_and(|path| std::path::Path::new(path) == ours.path)
}

/// The `Pid:` of a pidfd's fdinfo.
fn pid_of(fdinfo: &str) -> Result<u32, String> {
    let text = std::fs::read_to_string(fdinfo)
        .map_err(|error| format!("its process cannot be read: {error}"))?;
    text.lines()
        .find_map(|line| line.strip_prefix("Pid:"))
        .and_then(|value| value.trim().parse::<i64>().ok())
        .filter(|&pid| pid > 0)
        .and_then(|pid| u32::try_from(pid).ok())
        .ok_or_else(|| {
            io::Error::other("its process ended, or is outside this pid namespace").to_string()
        })
}

#[cfg(test)]
#[path = "../../tests/support/late_object_server.rs"]
mod late_object_server;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        super::{ANSWER_TIMEOUT, Deliveries, Next, WindowSystem, deliveries::tests::token},
        *,
    };

    /// What a test's log collected.
    #[derive(Clone, Default)]
    struct Collected(Arc<Mutex<Vec<u8>>>);

    impl io::Write for Collected {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// 500 requests with unusable ids write one warning, not 500: it shares the spacing of the
    /// line about the request. Runs in a child process of its own (`--exact`): a test on another
    /// thread that logs from the same line first, without a subscriber, would switch it off for
    /// the whole process (`tracing` caches that while there is one subscriber).
    #[tokio::test]
    async fn dropped_ids_of_a_flood_are_warned_about_once() {
        const CHILD: &str = "ASYA_DRIVE_DROPPED_IDS_TEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "single_instance::bus::tests::dropped_ids_of_a_flood_are_warned_about_once",
                    "--test-threads=1",
                ])
                .env(CHILD, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        let log = Collected::default();
        let writer = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::INFO)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let _collecting = tracing::subscriber::set_default(subscriber);
        let application = Application::new(Arc::new(|_| Ok(Answer::now())));
        for _ in 0..500 {
            let text = zbus::Variant::from("caf\u{e9}").try_to_owned().unwrap();
            let data = HashMap::from([(crate::launch::ACTIVATION_TOKEN_KEY.to_owned(), text)]);
            application.activate(data).await.unwrap();
        }
        let text = String::from_utf8(log.0.lock().unwrap().clone()).unwrap();
        let count = |needle: &str| text.lines().filter(|line| line.contains(needle)).count();
        assert_eq!(count("dropped a launch id"), 1, "{text}");
        assert_eq!(count("another start asked"), 1, "{text}");
        assert!(!text.contains("caf"), "{text}");
    }

    #[test]
    fn the_object_answers_open_and_actions_with_not_supported() {
        let application = Application::new(Arc::new(|_| Ok(Answer::now())));
        assert!(matches!(
            application.open(vec!["file:///x".to_owned()], HashMap::new()),
            Err(fdo::Error::NotSupported(_))
        ));
        assert!(matches!(
            application.activate_action("quit".to_owned(), Vec::new(), HashMap::new()),
            Err(fdo::Error::NotSupported(_))
        ));
    }

    #[tokio::test]
    async fn a_closing_window_answers_activate_with_an_error() {
        let application = Application::new(Arc::new(|_| Err(Closing)));
        assert!(matches!(
            application.activate(HashMap::new()).await,
            Err(fdo::Error::Failed(message)) if message == "the window is closing"
        ));
        let open = Application::new(Arc::new(|_| Ok(Answer::now())));
        assert!(open.activate(HashMap::new()).await.is_ok());
        // Closed before it took the request.
        let deliveries = Arc::new(Deliveries::new());
        deliveries.open(WindowSystem::Other, || {});
        let closes = {
            let deliveries = Arc::clone(&deliveries);
            Application::new(Arc::new(move |ids| {
                let answer = deliveries.deliver(ids, Instant::now(), || {});
                deliveries.close();
                answer
            }))
        };
        assert!(matches!(
            closes.activate(HashMap::new()).await,
            Err(fdo::Error::Failed(message)) if message == "the window is closing"
        ));
    }

    /// In the Flatpak a window that serves the handshake is recognised, by those with the same key only, and one
    /// that doesn't is not.
    #[tokio::test]
    async fn a_window_with_the_same_key_is_recognised() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let folder = tempfile::tempdir().unwrap();
        let place = KeyPlace::at(folder.path());
        let window = bus.connect().await.unwrap();
        let without = bus.connect().await.unwrap();
        serve_handshake(&window, place.clone()).await.unwrap();
        let start = bus.connect().await.unwrap();
        let name = |connection: &Connection| connection.unique_name().unwrap().clone();

        check_by_key(&start, &name(&window), &place).await.unwrap();
        // An object server, so that the call is answered at all.
        without
            .object_server()
            .at(OBJECT_PATH, Application::new(Arc::new(|_| Err(Closing))))
            .await
            .unwrap();
        takes_calls(&without).await.unwrap();
        assert!(check_by_key(&start, &name(&without), &place).await.is_err());
        let elsewhere = tempfile::tempdir().unwrap();
        let other = KeyPlace::at(elsewhere.path());
        serve_handshake(&without, other.clone()).await.unwrap();
        assert!(check_by_key(&start, &name(&without), &place).await.is_err());
        check_by_key(&start, &name(&without), &other).await.unwrap();
    }

    /// A program that takes the name and never answers is not ours after a second, long before the start's own limit.
    #[tokio::test]
    async fn an_owner_that_never_proves_itself_is_not_ours() {
        struct Silent;

        #[interface(name = "io.github.dogusp.AsyaDrive.Handshake1")]
        impl Silent {
            async fn hello(&self, random: Vec<u8>) -> (Vec<u8>, Vec<u8>) {
                drop(random);
                std::future::pending().await
            }
        }

        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let folder = tempfile::tempdir().unwrap();
        let silent = bus.connect().await.unwrap();
        silent
            .object_server()
            .at(OBJECT_PATH, Silent)
            .await
            .unwrap();
        takes_calls(&silent).await.unwrap();
        let start = bus.connect().await.unwrap();
        let owner = silent.unique_name().unwrap().clone();
        let begun = Instant::now();
        let refused = check_by_key(&start, &owner, &KeyPlace::at(folder.path())).await;
        assert!(refused.unwrap_err().contains("did not prove"));
        assert!(begun.elapsed() >= PROOF_TIMEOUT);
        assert!(
            begun.elapsed()
                < super::super::ANSWER_TIMEOUT
                    .checked_sub(SECOND_REQUEST)
                    .unwrap()
        );
        // As every owner that is not ours: nothing waits for it.
        assert_eq!(
            after_failure(&Alone::NotOurs(String::new()), true, 1),
            AfterFailure::GiveUp
        );
    }

    #[test]
    fn this_process_is_its_own_executable() {
        let pidfd = rustix::process::pidfd_open(
            rustix::process::getpid(),
            rustix::process::PidfdFlags::empty(),
        )
        .unwrap();
        let facts = executable_facts(&pidfd).unwrap();
        assert!(facts.same_executable);
        assert_eq!(
            facts.pid,
            u32::try_from(rustix::process::getpid().as_raw_nonzero().get()).unwrap()
        );
        assert!(facts.cgroup.is_some());
    }

    #[test]
    fn another_program_is_not_this_executable() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = rustix::process::Pid::from_raw(i32::try_from(child.id()).unwrap()).unwrap();
        let pidfd = rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).unwrap();
        let facts = executable_facts(&pidfd);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!facts.unwrap().same_executable);
        // Reaped: refused.
        assert!(executable_facts(&pidfd).is_err());
    }

    #[test]
    fn the_same_file_or_the_file_an_upgrade_replaced_is_this_program() {
        let ours = Executable {
            identity: (1, 10),
            path: "/usr/bin/asya-drive".into(),
        };
        let same = |identity, path: &str| Executable {
            identity,
            path: path.into(),
        };
        assert!(same_program(&same((1, 10), "/usr/bin/asya-drive"), &ours));
        // Hard link elsewhere: the same file.
        assert!(same_program(&same((1, 10), "/opt/x"), &ours));
        // Replaced by an upgrade while running.
        assert!(same_program(
            &same((1, 9), "/usr/bin/asya-drive (deleted)"),
            &ours
        ));
        // Another file, at our path or elsewhere, deleted or not.
        assert!(!same_program(&same((1, 9), "/usr/bin/asya-drive"), &ours));
        assert!(!same_program(&same((2, 10), "/tmp/asya-drive"), &ours));
        assert!(!same_program(
            &same((1, 9), "/tmp/asya-drive (deleted)"),
            &ours
        ));
        assert!(!same_program(
            &same((1, 9), "/usr/bin/asya-drive-cli (deleted)"),
            &ours
        ));
    }

    /// What an owner served by this very process does with `Activate`; the owner check passes,
    /// since it is the same program.
    #[derive(Clone, Copy)]
    enum Owner {
        /// The real object, handing the ids on.
        Answers,
        /// The real object of a window that is closing.
        Closing,
        /// Never answers.
        Silent,
    }

    struct SilentWindow;

    #[interface(name = "org.freedesktop.Application")]
    impl SilentWindow {
        async fn activate(&self, platform_data: HashMap<String, OwnedVariant>) -> fdo::Result<()> {
            let _ = platform_data;
            std::future::pending().await
        }
    }

    /// An owner of the application id on `bus`, and the ids it received.
    async fn owner(
        bus: &asya_drive_test_bus::TestBus,
        behaviour: Owner,
    ) -> (Connection, Arc<Mutex<Vec<LaunchIds>>>) {
        let received = Arc::new(Mutex::new(Vec::new()));
        let builder = zbus::connection::Builder::address(bus.address());
        let builder = match behaviour {
            Owner::Answers | Owner::Closing => {
                let received = Arc::clone(&received);
                let closing = matches!(behaviour, Owner::Closing);
                builder.serve_at(
                    OBJECT_PATH,
                    Application::new(Arc::new(move |ids| {
                        if closing {
                            return Err(Closing);
                        }
                        received.lock().unwrap().push(ids);
                        Ok(Answer::now())
                    })),
                )
            }
            Owner::Silent => builder.serve_at(OBJECT_PATH, SilentWindow),
        };
        let connection = builder.name(APP_ID).build().await.unwrap();
        (connection, received)
    }

    fn address(bus: &asya_drive_test_bus::TestBus) -> Bus {
        Bus::Address(bus.address().to_owned())
    }

    /// A start's token and startup id as raw bytes, and what the window should receive.
    type Case<'a> = (Option<&'a [u8]>, Option<&'a [u8]>, LaunchIds);

    /// A second start may ask the moment the name is taken, before zbus's task that takes the
    /// calls has begun on a busy machine; its call must still be answered.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_that_asks_the_moment_the_name_is_taken_is_answered() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let connection = zbus::connection::Builder::address(bus.address())
            .runtime(late_object_server::LateObjectServer)
            .build()
            .await
            .unwrap();
        let client = bus.connect().await.unwrap();
        let ids = LaunchIds::default();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        let claiming = claim_with(connection, &ids, deadline, Arc::new(|_| Err(Closing)));
        let call = async {
            asya_drive_test_bus::wait_for_owner(&client, APP_ID, Duration::from_secs(10))
                .await
                .unwrap();
            let nothing: (HashMap<&str, zbus::Variant<'_>>,) = (HashMap::new(),);
            let activate = client.call_method(
                Some(APP_ID),
                OBJECT_PATH,
                Some(INTERFACE),
                "Activate",
                &nothing,
            );
            tokio::time::timeout(Duration::from_secs(5), activate)
                .await
                .expect("the first call got no answer")
        };
        let (claim, answer) = tokio::join!(claiming, call);
        assert!(matches!(claim, Claim::Primary(_)), "{claim:?}");
        // This window refuses everyone: an answer all the same.
        assert!(
            matches!(&answer, Err(zbus::Error::FDO(error))
                if matches!(**error, fdo::Error::Failed(_))),
            "{answer:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_hands_its_usable_ids_to_the_window_it_checked() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let (_owner, received) = owner(&bus, Owner::Answers).await;
        let longest = "t".repeat(crate::launch::LIMIT);
        let too_long = "t".repeat(crate::launch::LIMIT + 1);
        let cases: [Case<'_>; 4] = [
            (
                Some(longest.as_bytes()),
                Some(b"a b_TIME1"),
                LaunchIds {
                    activation_token: Some(longest.clone()),
                    startup_id: Some("a b_TIME1".to_owned()),
                },
            ),
            (Some(too_long.as_bytes()), None, LaunchIds::default()),
            (Some(b"tab\there"), Some(b"new\nline"), LaunchIds::default()),
            (
                Some(b""),
                Some("caf\u{e9}".as_bytes()),
                LaunchIds::default(),
            ),
        ];
        for (token, startup_id, expected) in cases {
            let ids = LaunchIds::from_environment(token, startup_id);
            let claim = claim(&address(&bus), &ids, ANSWER_TIMEOUT, |_| Ok(Answer::now())).await;
            assert!(matches!(claim, Claim::HandedOver), "{claim:?}");
            assert_eq!(received.lock().unwrap().pop(), Some(expected));
        }
    }

    /// `Activate` is addressed to the unique name that was checked, not to the application id,
    /// which another program could own by the time the call arrives.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_request_goes_to_the_checked_connection_by_its_unique_name() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let (owner, _) = owner(&bus, Owner::Answers).await;
        let mut incoming = zbus::MessageStream::from(&owner);
        let handed = claim(
            &address(&bus),
            &LaunchIds::default(),
            ANSWER_TIMEOUT,
            |_| Ok(Answer::now()),
        )
        .await;
        assert!(matches!(handed, Claim::HandedOver), "{handed:?}");
        let sent_to = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let message = incoming.next().await.unwrap().unwrap();
                let header = message.header();
                if header.member().is_some_and(|member| member == "Activate") {
                    return header.destination().unwrap().to_string();
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(sent_to, owner.unique_name().unwrap().to_string());
    }

    #[test]
    fn only_an_owner_of_ours_is_waited_for() {
        let foreign = Alone::NotOurs("x".to_owned());
        for ours in [Alone::NoAnswer, Alone::Failed("closing".to_owned()), late()] {
            assert_eq!(after_failure(&ours, true, 0), AfterFailure::Wait);
            assert_eq!(after_failure(&ours, false, 1), AfterFailure::Ask);
        }
        // The same program that is not ours: nothing more, at once.
        assert_eq!(after_failure(&foreign, true, 1), AfterFailure::GiveUp);
        // Another in its place is looked at, but only one.
        assert_eq!(after_failure(&foreign, false, 1), AfterFailure::Ask);
        assert_eq!(
            after_failure(&foreign, false, FOREIGN_OWNERS),
            AfterFailure::GiveUp
        );
    }

    /// A window refuses requests some time before it gives the name up: the start waits for
    /// that and holds the name then, instead of living on without it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_waits_for_a_closing_window_to_give_the_name_up() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let (owner, _) = owner(&bus, Owner::Closing).await;
        let releases = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            assert!(owner.release_name(APP_ID).await.unwrap());
            owner
        });
        let started = Instant::now();
        let claim = claim(
            &address(&bus),
            &LaunchIds::default(),
            ANSWER_TIMEOUT,
            |_| Ok(Answer::now()),
        )
        .await;
        assert!(matches!(claim, Claim::Primary(_)), "{claim:?}");
        assert!(started.elapsed() < ANSWER_TIMEOUT);
        drop(releases.await.unwrap());
    }

    /// The name a closing window gives up goes to another start that waited too: that one is
    /// asked to show itself.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_start_hands_over_to_the_one_that_took_the_name_first() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let (closing, _) = owner(&bus, Owner::Closing).await;
        // In the bus's queue for the name: it has it the moment it is given up.
        let received = Arc::new(Mutex::new(Vec::new()));
        let next = zbus::connection::Builder::address(bus.address())
            .serve_at(OBJECT_PATH, {
                let received = Arc::clone(&received);
                Application::new(Arc::new(move |ids| {
                    received.lock().unwrap().push(ids);
                    Ok(Answer::now())
                }))
            })
            .build()
            .await
            .unwrap();
        let queued = next
            .request_name_with_flags(APP_ID, RequestNameFlags::empty())
            .await
            .unwrap();
        assert!(matches!(queued, RequestNameReply::InQueue), "{queued:?}");
        let releases = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert!(closing.release_name(APP_ID).await.unwrap());
            closing
        });
        let ids = token("t");
        let claim = claim(&address(&bus), &ids, ANSWER_TIMEOUT, |_| Ok(Answer::now())).await;
        assert!(matches!(claim, Claim::HandedOver), "{claim:?}");
        assert_eq!(*received.lock().unwrap(), [ids]);
        drop(releases.await.unwrap());
    }

    /// An owner that never answers and gives the name up, before or after the start stops
    /// waiting for its answer: the second request, sent within the time kept back for it, or
    /// the one after the release, gets the name.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_name_is_asked_for_again_after_an_owner_that_does_not_answer() {
        for before_the_deadline in [SECOND_REQUEST * 2, SECOND_REQUEST / 2] {
            let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
            let (owner, _) = owner(&bus, Owner::Silent).await;
            let deadline = Duration::from_secs(2);
            let releases = tokio::spawn(async move {
                tokio::time::sleep(deadline.saturating_sub(before_the_deadline)).await;
                assert!(owner.release_name(APP_ID).await.unwrap());
                owner
            });
            let claim = claim(&address(&bus), &LaunchIds::default(), deadline, |_| {
                Ok(Answer::now())
            })
            .await;
            assert!(
                matches!(claim, Claim::Primary(_)),
                "released {before_the_deadline:?} before the deadline: {claim:?}"
            );
            drop(releases.await.unwrap());
        }
    }

    /// A closing window that never gives the name up costs the claim's one deadline.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_closing_window_is_not_handed_over_to() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let (owner, _) = owner(&bus, Owner::Closing).await;
        let deadline = Duration::from_millis(1500);
        let started = Instant::now();
        let claim = claim(&address(&bus), &LaunchIds::default(), deadline, |_| {
            Ok(Answer::now())
        })
        .await;
        let took = started.elapsed();
        assert!(
            matches!(&claim, Claim::Alone(Alone::Failed(message)) if message.contains("the window is closing")),
            "{claim:?}"
        );
        assert!(
            took >= deadline && took < deadline + Duration::from_millis(500),
            "{took:?}"
        );
        drop(owner);
    }

    /// The whole claim takes at most its one deadline, however the time is spent.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_owner_costs_one_deadline_in_all() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let (_owner, _) = owner(&bus, Owner::Silent).await;
        let deadline = Duration::from_millis(1500);
        let started = Instant::now();
        let claim = claim(&address(&bus), &LaunchIds::default(), deadline, |_| {
            Ok(Answer::now())
        })
        .await;
        let took = started.elapsed();
        assert!(matches!(claim, Claim::Alone(Alone::NoAnswer)), "{claim:?}");
        assert!(
            took >= deadline && took < deadline + Duration::from_millis(500),
            "{took:?}"
        );
    }

    /// A window that holds the name answers until it closes, then refuses; once it gives the
    /// name up, the next start holds it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_window_refuses_once_closed_and_gives_the_name_up() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let deliveries = Arc::new(Deliveries::new());
        deliveries.open(WindowSystem::Other, || {});
        let first = {
            let deliveries = Arc::clone(&deliveries);
            claim(
                &address(&bus),
                &LaunchIds::default(),
                ANSWER_TIMEOUT,
                move |ids| deliveries.deliver(ids, Instant::now(), || {}),
            )
            .await
        };
        let Claim::Primary(primary) = first else {
            panic!("{first:?}");
        };
        let ids = LaunchIds::from_environment(Some(b"t"), None);
        // The window's Qt thread, taking the request to show itself.
        let shows = {
            let deliveries = Arc::clone(&deliveries);
            std::thread::spawn(move || {
                loop {
                    if let Next::Show(taken) = deliveries.take(Instant::now()) {
                        return taken;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
        };
        let second = claim(&address(&bus), &ids, ANSWER_TIMEOUT, |_| Ok(Answer::now())).await;
        assert!(matches!(second, Claim::HandedOver), "{second:?}");
        assert_eq!(shows.join().unwrap(), ids);
        deliveries.close();
        let short = Duration::from_secs(1);
        let third = claim(&address(&bus), &ids, short, |_| Ok(Answer::now())).await;
        assert!(matches!(third, Claim::Alone(Alone::Failed(_))), "{third:?}");
        primary.release().await;
        let fourth = claim(&address(&bus), &ids, ANSWER_TIMEOUT, |_| Ok(Answer::now())).await;
        assert!(matches!(fourth, Claim::Primary(_)), "{fourth:?}");
    }
}
