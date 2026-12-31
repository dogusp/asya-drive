//! The mounting program on the session bus, and how the daemon asks it.
//!
//! The daemon runs with `NoNewPrivileges=yes`, below which the setuid `fusermount3` has no rights. So a small program in
//! a unit of its own mounts for it and hands it the open `/dev/fuse`. It serves nobody but the daemon: who asks has to
//! be the process that `asya_drive_ipc::OwnerCheck` finds to be the user's genuine `asya-drived`.

use std::{
    collections::BTreeMap,
    os::{
        fd::OwnedFd,
        unix::ffi::{OsStrExt as _, OsStringExt as _},
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_ipc::{BUS_NAME, OwnerCheck, OwnerError};
use futures_util::StreamExt as _;
use rustix::fs::{FileType, major, minor};
use tokio::sync::{Mutex, MutexGuard};
use zbus::{
    Connection,
    fdo::{DBusProxy, RequestNameFlags},
    message::Header,
    names::{BusName, OwnedUniqueName, UniqueName, WellKnownName},
};

use crate::{
    mounting::{MountProblem, is_mounted, mount, unmount, unmount_all_of},
    mounts::{MountId, mount_of, mounted_at, places_of},
    place::PlaceProblem,
};

/// The mounting program's name on the session bus.
pub const MOUNT_NAME: &str = "io.github.dogusp.AsyaDrive.Mount";
/// Where its object is.
pub const MOUNT_PATH: &str = "/io/github/dogusp/AsyaDrive/Mount";
/// The unit it runs in. Nothing else is believed to be it.
pub const MOUNT_UNIT: &str = "asya-drive-mount.service";
/// The object's interface: `Mount(ay place) -> h`, `Unmount(ay place)`, and `UnmountNumber(u major, u minor)` for a mount
/// whose place may have another name by now.
pub const MOUNT_INTERFACE: &str = "io.github.dogusp.AsyaDrive.Mount1";

/// How long the daemon waits for an answer: starting the program, checking the daemon and mounting have their own
/// limits, which are shorter together.
const PATIENCE: Duration = Duration::from_secs(90);

/// How often the daemon asks again when the program ended in the moment it was asked, and how long it waits before.
const TRIES: usize = 10;
const PAUSE: Duration = Duration::from_millis(200);

/// What the mounting program answers when it does not mount.
#[derive(Debug, Clone, PartialEq, Eq, zbus::DBusError)]
#[zbus(prefix = "io.github.dogusp.AsyaDrive.Mount1.Error")]
#[non_exhaustive]
pub enum MountRefused {
    /// Who asks is not the user's daemon.
    NotTheDaemon(String),
    /// It is just ending. The next one can be asked.
    Ending(String),
    /// `fusermount3` is not installed.
    NoFuse(String),
    /// The place is not an empty folder that was prepared for a mount.
    NotThePlace(String),
    /// `fusermount3` refused.
    NotAllowed(String),
    /// The system reported an error.
    Failed(String),
}

impl From<MountProblem> for MountRefused {
    fn from(problem: MountProblem) -> Self {
        let text = asya_drive_log::chain(&problem);
        match problem {
            MountProblem::NoFuse => Self::NoFuse(text),
            MountProblem::Place(PlaceProblem::Prepare(_)) | MountProblem::System(_) => {
                Self::Failed(text)
            }
            MountProblem::Place(_) => Self::NotThePlace(text),
            MountProblem::Refused(_) => Self::NotAllowed(text),
        }
    }
}

/// What is mounted, and for whom.
struct Work {
    /// Each mount, with the place it was made at. A folder above that can be renamed since.
    mounts: BTreeMap<MountId, PathBuf>,
    daemon: Option<OwnedUniqueName>,
    last: Instant,
    /// Nothing is mounted any more.
    ending: bool,
}

impl Work {
    fn new() -> Self {
        Self {
            mounts: BTreeMap::new(),
            daemon: None,
            last: Instant::now(),
            ending: false,
        }
    }

    /// Unmounts everything, and mounts nothing any more.
    async fn end(&mut self) {
        self.ending = true;
        self.daemon = None;
        for id in std::mem::take(&mut self.mounts).into_keys() {
            if let Err(problem) = aside(move || unmount_all_of(id)).await {
                tracing::warn!(error = %problem, "a folder of a daemon that is gone stays mounted");
            }
        }
    }

    /// Forgets what is not mounted any more, whoever ended that.
    async fn tidy(&mut self) {
        let known: Vec<MountId> = self.mounts.keys().copied().collect();
        let left = aside(move || {
            let mut left = Vec::new();
            for id in known {
                if !places_of(id)?.is_empty() {
                    left.push(id);
                }
            }
            Ok(left)
        });
        // Not known: they are looked for again at the end.
        if let Ok(left) = left.await {
            self.mounts.retain(|id, _| left.contains(id));
        }
    }
}

/// Who owns the daemon's name at this moment.
async fn daemon_now(bus: &DBusProxy<'_>) -> Option<OwnedUniqueName> {
    let name = BusName::try_from(BUS_NAME).ok()?;
    bus.get_name_owner(name).await.ok()
}

struct Service {
    check: OwnerCheck,
    work: Arc<Mutex<Work>>,
}

/// Runs what waits for the disk or for another program where it may wait.
async fn aside<T: Send + 'static>(
    what: impl FnOnce() -> Result<T, MountProblem> + Send + 'static,
) -> Result<T, MountRefused> {
    match tokio::task::spawn_blocking(what).await {
        Ok(done) => Ok(done?),
        Err(problem) => Err(MountRefused::Failed(problem.to_string())),
    }
}

impl Service {
    /// Whether the caller has the daemon's name. It says nothing about who that is, but it is asked before the work is
    /// held, so that no other program can hold up the daemon with its calls.
    async fn has_the_name(header: &Header<'_>, connection: &Connection) -> bool {
        let Ok(bus) = DBusProxy::new(connection).await else {
            return false;
        };
        let daemon = daemon_now(&bus).await;
        daemon.is_some_and(|daemon| {
            (header.sender()).is_some_and(|sender| sender.as_str() == daemon.as_str())
        })
    }

    /// Holds the work for the daemon, and refuses everybody else.
    async fn begin(
        &self,
        header: &Header<'_>,
        connection: &Connection,
    ) -> Result<(MutexGuard<'_, Work>, OwnedUniqueName), MountRefused> {
        if !Self::has_the_name(header, connection).await {
            tracing::warn!("a mount is refused: the caller is not the daemon");
            return Err(MountRefused::NotTheDaemon("only the daemon may ask".into()));
        }
        // The daemon is checked while the work is held: if it ends after this, its places are found by who sees that.
        let work = self.work.lock().await;
        let daemon = self.admit(header, connection).await?;
        if work.ending {
            return Err(MountRefused::Ending(
                "the mounting program is ending".into(),
            ));
        }
        Ok((work, daemon))
    }

    async fn admit(
        &self,
        header: &Header<'_>,
        connection: &Connection,
    ) -> Result<OwnedUniqueName, MountRefused> {
        let owner = self
            .check
            .check(connection, None)
            .await
            .map_err(|problem| {
                tracing::warn!(
                    error = asya_drive_log::chain(&problem),
                    "a mount is refused"
                );
                MountRefused::NotTheDaemon(problem.to_string())
            })?;
        let daemon = owner.unique_name();
        if header
            .sender()
            .is_none_or(|sender| sender.as_str() != daemon.as_str())
        {
            tracing::warn!("a mount is refused: the caller is not the daemon");
            return Err(MountRefused::NotTheDaemon("only the daemon may ask".into()));
        }
        Ok(daemon.clone().into())
    }
}

#[zbus::interface(name = "io.github.dogusp.AsyaDrive.Mount1")]
impl Service {
    async fn mount(
        &self,
        place: Vec<u8>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> Result<zbus::OwnedFd, MountRefused> {
        let (mut work, daemon) = self.begin(&header, connection).await?;
        let place = PathBuf::from(std::ffi::OsString::from_vec(place));
        let at = place.clone();
        let device = aside(move || {
            let device = mount(&at)?;
            // Whatever is renamed, already now, it is found by its number. Only an older kernel has to be asked by the path.
            let id = match mount_of(&device) {
                Some(id) => Some(id),
                None => mounted_at(&at)?,
            };
            Ok((device, id))
        });
        let device = device.await;
        work.last = Instant::now();
        let (device, id) =
            device.inspect_err(|problem| tracing::warn!(error = %problem, "nothing is mounted"))?;
        let Some(id) = id else {
            return Err(MountRefused::Failed("the folder was moved".into()));
        };
        work.mounts.insert(id, place);
        work.daemon = Some(daemon);
        Ok(device.into())
    }

    async fn unmount(
        &self,
        place: Vec<u8>,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> Result<(), MountRefused> {
        let (mut work, _) = self.begin(&header, connection).await?;
        let place = PathBuf::from(std::ffi::OsString::from_vec(place));
        let done = aside(move || unmount(&place)).await;
        work.last = Instant::now();
        done?;
        work.tidy().await;
        Ok(())
    }

    async fn unmount_number(
        &self,
        major: u32,
        minor: u32,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
    ) -> Result<(), MountRefused> {
        let (mut work, _) = self.begin(&header, connection).await?;
        let done = aside(move || unmount_all_of(MountId::new(major, minor))).await;
        work.last = Instant::now();
        done?;
        work.tidy().await;
        Ok(())
    }
}

/// What the mounting program is asked.
enum Question {
    Mount(Vec<u8>),
    Unmount(Vec<u8>),
    UnmountNumber(u32, u32),
}

impl Question {
    fn bytes(place: &Path) -> Vec<u8> {
        place.as_os_str().as_bytes().to_vec()
    }
}

/// Mounts for the daemon on this bus. It ends when nothing is mounted and nobody asked for `idle`, when the daemon that asked
/// is gone, when `stop` is ready (the system wants the program to end), or with the bus.
///
/// What a daemon that is gone had mounted is unmounted first: the folder then says that Asya Drive isn't running,
/// instead of giving an error for everything. It ends after that, so that after an upgrade the next daemon gets the new
/// program. For a daemon that still runs, everything stays mounted.
///
/// # Errors
///
/// What the bus says, also when another one runs already.
pub async fn serve_mounts(
    connection: &Connection,
    check: OwnerCheck,
    idle: Duration,
    stop: impl Future<Output = ()>,
) -> zbus::Result<()> {
    let work = Arc::new(Mutex::new(Work::new()));
    let bus = DBusProxy::new(connection).await?;
    let mut owners = (bus.receive_name_owner_changed_with_args(&[(0, BUS_NAME)])).await?;
    let service = Service {
        check,
        work: Arc::clone(&work),
    };
    connection.object_server().at(MOUNT_PATH, service).await?;
    (connection.request_name_with_flags(MOUNT_NAME, RequestNameFlags::DO_NOT_QUEUE)).await?;
    let mut stop = std::pin::pin!(stop);
    loop {
        tokio::select! {
            change = owners.next() => {
                let mut work = work.lock().await;
                // Asked now: while this waited for the work, another daemon may have come and mounted.
                let ours = work.daemon.is_some();
                if change.is_none() || (ours && work.daemon != daemon_now(&bus).await) {
                    work.end().await;
                    break;
                }
            }
            () = &mut stop => {
                let mut work = work.lock().await;
                if work.daemon.is_some() && work.daemon == daemon_now(&bus).await {
                    // It still answers for its folders.
                    work.ending = true;
                } else {
                    work.end().await;
                }
                break;
            }
            () = tokio::time::sleep(idle) => {
                // Locked: somebody asks right now.
                if let Ok(mut work) = work.try_lock()
                    && work.mounts.is_empty()
                    && work.last.elapsed() >= idle
                {
                    work.ending = true;
                    break;
                }
            }
        }
    }
    // With the bus gone there is no name to give back.
    if let Err(problem) = connection.release_name(MOUNT_NAME).await {
        tracing::debug!(error = %problem, "the name is not given back");
    }
    Ok(())
}

/// Why the daemon got no mount.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MountFailed {
    /// The mounting program or `fusermount3` is not installed (`no_fuse` in DESIGN §20.7).
    #[error("this computer can't show files on demand: {0}")]
    NoFuse(String),
    /// The system does not let the user mount (`not_allowed`).
    #[error("the system refused the mount: {0}")]
    NotAllowed(String),
    /// Something else is at the place (`place_taken`).
    #[error("the folder's place can't be used: {0}")]
    PlaceTaken(String),
    /// Anything else (`system`).
    #[error("the folder could not be mounted: {0}")]
    System(String),
}

/// Asks the mounting program. The connection has to be the one that owns the daemon's name.
#[derive(Debug, Clone)]
pub struct Mounter {
    connection: Connection,
    check: OwnerCheck,
}

/// Why one attempt brought nothing.
enum Attempt {
    /// The program ended meanwhile. The next one may do it.
    Again(MountFailed),
    Failed(MountFailed),
}

impl Mounter {
    /// Through the daemon's own connection to the session bus. `check` is how this program checks who owns a name:
    /// [`OwnerCheck::for_this_program`]. What comes back from the mounting program is served by the daemon, so nobody else
    /// may be asked: it has to be the main process of its own unit, [`MOUNT_UNIT`], or prove in the `AppImage` that it is of the
    /// same one.
    #[must_use]
    pub fn new(connection: &Connection, check: OwnerCheck) -> Self {
        Self {
            connection: connection.clone(),
            check: check.of(MOUNT_NAME, MOUNT_PATH, MOUNT_UNIT),
        }
    }

    /// Mounts at a place that was prepared ([`prepare`](crate::prepare)) and returns the open device. Nothing may ask
    /// anything of the folder before the device is served: it would wait.
    ///
    /// # Errors
    ///
    /// [`MountFailed`]. Nothing is mounted then.
    pub async fn mount(&self, place: &Path) -> Result<OwnedFd, MountFailed> {
        let reply = self.call(&Question::Mount(Question::bytes(place))).await?;
        let system = |problem: &dyn std::fmt::Display| MountFailed::System(problem.to_string());
        let body = reply.body();
        let device: Result<zbus::OwnedFd, _> = body.deserialize();
        let device = (device.map(OwnedFd::from)).map_err(|problem| system(&problem));
        let at = place.to_owned();
        let id = device.as_ref().ok().and_then(mount_of);
        let there = tokio::task::spawn_blocking(move || match id {
            Some(id) => mounted_at(&at).map(|found| found == Some(id)),
            None => is_mounted(&at),
        });
        let there = there.await;
        let device = device.and_then(|device| match there {
            _ if !is_fuse(&device) => Err(system(&"what came is not a mount's device")),
            Ok(Ok(true)) => Ok(device),
            Ok(Ok(false)) => Err(system(&"nothing is mounted at the place")),
            Ok(Err(problem)) => Err(system(&problem)),
            Err(problem) => Err(system(&problem)),
        });
        if device.is_err() {
            let gone = match id {
                Some(id) => self.unmount_all_of(id).await,
                None => self.unmount(place).await,
            };
            if let Err(problem) = gone {
                tracing::warn!(error = %problem, "a folder that is not served stays mounted");
            }
        }
        device
    }

    /// Unmounts what is at the place, if anything is. Files that are still open stay usable while they are served.
    ///
    /// # Errors
    ///
    /// [`MountFailed`] when it is still mounted.
    pub async fn unmount(&self, place: &Path) -> Result<(), MountFailed> {
        let question = Question::Unmount(Question::bytes(place));
        self.call(&question).await.map(|_| ())
    }

    /// Unmounts the mount `id`, wherever it is now: a folder above it can have another name by now. Nothing happens
    /// when it is not mounted any more.
    ///
    /// # Errors
    ///
    /// [`MountFailed`] when it is still mounted.
    pub async fn unmount_all_of(&self, id: MountId) -> Result<(), MountFailed> {
        let places = tokio::task::spawn_blocking(move || places_of(id)).await;
        if matches!(&places, Ok(Ok(places)) if places.is_empty()) {
            // The program is not started for nothing.
            return Ok(());
        }
        let (major, minor) = id.numbers();
        let question = Question::UnmountNumber(major, minor);
        self.call(&question).await.map(|_| ())
    }

    async fn call(&self, question: &Question) -> Result<zbus::Message, MountFailed> {
        let silent = || MountFailed::System("the mounting program does not answer".into());
        let mut last = silent();
        for _ in 0..TRIES {
            let attempt = tokio::time::timeout(PATIENCE, self.attempt(question));
            match attempt.await {
                Ok(Ok(reply)) => return Ok(reply),
                Ok(Err(Attempt::Failed(problem))) => return Err(problem),
                Ok(Err(Attempt::Again(problem))) => last = problem,
                Err(_) => return Err(silent()),
            }
            tokio::time::sleep(PAUSE).await;
        }
        Err(last)
    }

    async fn attempt(&self, question: &Question) -> Result<zbus::Message, Attempt> {
        // By its unique name: another program cannot get the call by taking the well-known one now.
        let to = Some(self.program().await?);
        let (bus, on) = (&self.connection, Some(MOUNT_INTERFACE));
        let answer = match question {
            Question::Mount(place) => bus.call_method(to, MOUNT_PATH, on, "Mount", place).await,
            Question::Unmount(place) => bus.call_method(to, MOUNT_PATH, on, "Unmount", place).await,
            Question::UnmountNumber(major, minor) => {
                let number = &(*major, *minor);
                (bus.call_method(to, MOUNT_PATH, on, "UnmountNumber", number)).await
            }
        };
        answer.map_err(|problem| {
            let name = error_name(&problem);
            let failed = failed(name.as_deref(), problem.to_string());
            match name.as_deref() {
                Some(
                    "io.github.dogusp.AsyaDrive.Mount1.Error.Ending"
                    | "org.freedesktop.DBus.Error.NoReply"
                    // Its unique name is gone.
                    | "org.freedesktop.DBus.Error.ServiceUnknown"
                    | "org.freedesktop.DBus.Error.NameHasNoOwner",
                ) => Attempt::Again(MountFailed::System(problem.to_string())),
                _ => Attempt::Failed(failed),
            }
        })
    }

    /// Starts the program if it does not run, and checks that it is the installed one.
    async fn program(&self) -> Result<UniqueName<'static>, Attempt> {
        let bus = |problem: zbus::Error| {
            let name = error_name(&problem);
            Attempt::Failed(failed(name.as_deref(), problem.to_string()))
        };
        let proxy = DBusProxy::new(&self.connection).await.map_err(bus)?;
        let name = WellKnownName::from_static_str(MOUNT_NAME).map_err(bus)?;
        let runs = proxy.name_has_owner(name.clone().into()).await;
        if !runs.map_err(|problem| bus(problem.into()))? {
            (proxy.start_service_by_name(name, 0).await).map_err(|problem| bus(problem.into()))?;
        }
        match self.check.check(&self.connection, None).await {
            Ok(owner) => Ok(owner.unique_name().clone()),
            Err(problem) => {
                let text = MountFailed::System(asya_drive_log::chain(&problem));
                Err(match problem {
                    OwnerError::NotRunning => Attempt::Again(text),
                    _ => Attempt::Failed(text),
                })
            }
        }
    }
}

/// Whether this is an open `/dev/fuse` and nothing that only talks like it.
fn is_fuse(device: &OwnedFd) -> bool {
    rustix::fs::fstat(device).is_ok_and(|stat| {
        FileType::from_raw_mode(stat.st_mode) == FileType::CharacterDevice
            && (major(stat.st_rdev), minor(stat.st_rdev)) == (10, 229)
    })
}

fn error_name(problem: &zbus::Error) -> Option<String> {
    match problem {
        zbus::Error::MethodError(name, _, _) => Some(name.to_string()),
        zbus::Error::FDO(problem) => Some(zbus::DBusError::name(&**problem).to_string()),
        _ => None,
    }
}

fn failed(name: Option<&str>, text: String) -> MountFailed {
    let ours = name.and_then(|name| name.strip_prefix("io.github.dogusp.AsyaDrive.Mount1.Error."));
    match (ours, name) {
        (Some("NoFuse"), _) | (_, Some("org.freedesktop.DBus.Error.ServiceUnknown")) => {
            MountFailed::NoFuse(text)
        }
        (Some("NotAllowed"), _) => MountFailed::NotAllowed(text),
        (Some("NotThePlace"), _) => MountFailed::PlaceTaken(text),
        _ => MountFailed::System(text),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn only_the_real_device_is_taken() {
        let (socket, _other) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(!is_fuse(&socket.into()));
        for (path, right) in [("/dev/null", false), ("/dev/fuse", true)] {
            // Where there is no `/dev/fuse`, the tests with a mount say so.
            if let Ok(file) = std::fs::File::open(path) {
                assert_eq!(is_fuse(&file.into()), right, "{path}");
            }
        }
    }

    #[test]
    fn every_refusal_arrives_as_what_it_was() {
        let sent = |refused: MountRefused| {
            let name = zbus::DBusError::name(&refused).to_string();
            failed(Some(&name), "why".into())
        };
        assert!(matches!(
            sent(MountProblem::NoFuse.into()),
            MountFailed::NoFuse(_)
        ));
        assert!(matches!(
            sent(MountProblem::Place(PlaceProblem::Taken).into()),
            MountFailed::PlaceTaken(_)
        ));
        assert!(matches!(
            sent(MountProblem::Refused("no".into()).into()),
            MountFailed::NotAllowed(_)
        ));
        let problem = std::io::Error::other("x");
        assert!(matches!(
            sent(MountProblem::System(problem).into()),
            MountFailed::System(_)
        ));
        assert!(matches!(
            sent(MountRefused::NotTheDaemon("x".into())),
            MountFailed::System(_)
        ));
        let not_installed = failed(
            Some("org.freedesktop.DBus.Error.ServiceUnknown"),
            "x".into(),
        );
        assert!(matches!(not_installed, MountFailed::NoFuse(_)));
    }
}
