//! How the programs of one Flatpak, and those of one AppImage, recognise each other (ARCHITECTURE §4, "The Flatpak
//! handshake", and §9, "The AppImage").
//!
//! Every `flatpak run` is a sandbox of its own, with its own process ids and its own `xdg-dbus-proxy`, whose
//! credentials the bus gives in place of the program's. So neither systemd nor `/proc` can say who owns a name or who
//! calls, and a key takes their place: a file in `/run/user/<uid>/app/<app id>`, which Flatpak gives to the sandboxes
//! of this application and to no other. Two programs that both hold the key belong together.
//!
//! Each start of an AppImage mounts it anew, so its programs are in no common folder and in no unit of systemd either. Their key is in
//! `$XDG_RUNTIME_DIR/asya-drive`, which is given to no sandbox.
//!
//! The key never crosses the bus. The caller sends 32 random bytes (`Hello`); the owner answers with 32 of its own and
//! with an HMAC-SHA256 under the key, and the caller answers that with one of its own (`Prove`). Each covers both
//! random values, both unique names, the well-known name it is about and which side made it, every part with its
//! length before it. So nothing one connection saw is worth anything on another one, or at another time, and a program
//! between the two cannot pass their messages on: the names it has are not those they counted in.
//!
//! What a caller proves holds for its connection, whose unique name the bus never gives out twice. An owner checked
//! this way was sent random bytes before it was checked, and nothing else.
//!
//! The proxy has one more consequence. The daemon's lets a signal for one connection through only when that connection
//! owns, or owned, a name the application may talk to. A caller therefore takes a name below
//! `io.github.dogusp.AsyaDrive.Client` before it proves itself; without it the daemon's answers to a sign-in or a
//! sign-out would be dropped without a word.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read as _, Write as _},
    os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use hmac::{Hmac, KeyInit as _, Mac as _};
use rustix::fs::{Mode, OFlags};
use sha2::Sha256;
use zbus::{
    Connection, Proxy,
    fdo::{DBusProxy, RequestNameFlags, RequestNameReply},
    interface,
    message::Header,
    names::{OwnedUniqueName, UniqueName, WellKnownName},
    proxy::{CacheProperties, MethodFlags},
};
use zeroize::Zeroizing;

use super::{
    appimage::{make_private, own_folder, runtime_folder},
    serve::is_there,
};
use crate::{DaemonError, error::error_name};

/// The interface of the handshake. It is served beside the object it is about, only in the Flatpak and the
/// AppImage.
pub const HANDSHAKE_INTERFACE: &str = "io.github.dogusp.AsyaDrive.Handshake1";

/// The Flatpak's id, whose folder holds the key.
const APPLICATION_ID: &str = "io.github.dogusp.AsyaDrive";

/// What the names of callers begin with; see the module's documentation.
const CALLER_NAME: &str = "io.github.dogusp.AsyaDrive.Client.c";

/// The file every Flatpak sandbox has at its root, where nothing in the sandbox can write.
const SANDBOX_FILE: &str = "/.flatpak-info";

/// The key's file.
const KEY_FILE: &str = "handshake-key";

/// The length of the key and of the two random values.
const LENGTH: usize = 32;

/// How long a caller has between `Hello` and `Prove`.
const PROVE_WITHIN: Duration = Duration::from_secs(30);

/// How many callers may be between the two at once.
const WAITING_MOST: usize = 64;

/// What the first part of every HMAC says: the protocol and its version.
const PROTOCOL: &[u8] = b"Asya Drive handshake 1";

type Key = Zeroizing<[u8; LENGTH]>;

/// The folder with the key that the programs of one Flatpak or AppImage share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPlace {
    folder: PathBuf,
}

impl KeyPlace {
    /// The Flatpak's, when this program runs in one; `None` everywhere else.
    ///
    /// Flatpak puts the user's runtime folder at `/run/user/<uid>` in every sandbox, wherever it is outside, so the
    /// environment is not asked.
    #[must_use]
    pub fn in_flatpak() -> Option<Self> {
        Path::new(SANDBOX_FILE).exists().then(|| Self {
            folder: usual_runtime_folder().join("app").join(APPLICATION_ID),
        })
    }

    /// The AppImage's, when this program is in it ([`asya_drive_portable::appimage`]): our folder in the user's runtime folder, made when it
    /// is not there. No sandbox of another application is given that folder.
    #[must_use]
    pub fn in_appimage() -> Option<Self> {
        if !asya_drive_portable::appimage::is_one() {
            return None;
        }
        let runtime = runtime_folder().unwrap_or_else(usual_runtime_folder);
        let folder = own_folder(&runtime);
        if let Err(error) = make_private(&folder) {
            tracing::warn!(%error, "cannot make the folder for the key");
        }
        Some(Self { folder })
    }

    /// The place of this program's package: the Flatpak's or the AppImage's; `None` in every other one, where systemd and `/proc`
    /// say who is who.
    #[must_use]
    pub fn of_this_program() -> Option<Self> {
        Self::in_flatpak().or_else(Self::in_appimage)
    }

    /// `folder` as the place of the key. For tests.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn at(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
        }
    }

    fn file(&self) -> PathBuf {
        self.folder.join(KEY_FILE)
    }

    /// The key. A file that anybody else could have written or read is none. Blocking.
    fn read(&self) -> io::Result<Key> {
        // `NONBLOCK`: a pipe in the file's place does not hold this up. It changes nothing for a file.
        let file = rustix::fs::open(
            self.file(),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let mut file = File::from(file);
        let facts = file.metadata()?;
        let ours = facts.is_file()
            && facts.uid() == rustix::process::geteuid().as_raw()
            && facts.mode() & 0o077 == 0
            && usize::try_from(facts.len()) == Ok(LENGTH);
        if !ours {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the key's file is not one that only this user's Asya Drive can have made",
            ));
        }
        let mut key = Key::default();
        file.read_exact(key.as_mut_slice())?;
        Ok(key)
    }

    /// The key, made when there is none yet. Two that make one at the same time end up with the same. Blocking.
    fn read_or_make(&self) -> io::Result<Key> {
        match self.read() {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => return result,
        }
        let mut key = Key::default();
        fill(key.as_mut_slice())?;
        let mut mark = [0_u8; 8];
        fill(&mut mark)?;
        let unfinished = self
            .folder
            .join(format!("{KEY_FILE}.{:016x}", u64::from_ne_bytes(mark)));
        let linked = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&unfinished)
            .and_then(|mut file| file.write_all(key.as_slice()))
            // A link never replaces a file, so the first key stays, and it is there whole or not at all.
            .and_then(|()| std::fs::hard_link(&unfinished, self.file()));
        // Not there when it could not be created; anything else left behind is a file nobody reads.
        let _ = std::fs::remove_file(&unfinished);
        match linked {
            Err(error) if error.kind() != io::ErrorKind::AlreadyExists => Err(error),
            _ => self.read(),
        }
    }
}

/// Where systemd and elogind have the runtime folder of this user.
fn usual_runtime_folder() -> PathBuf {
    PathBuf::from(format!("/run/user/{}", rustix::process::geteuid().as_raw()))
}

fn fill(bytes: &mut [u8]) -> io::Result<()> {
    getrandom::fill(bytes).map_err(|error| io::Error::other(error.to_string()))
}

/// [`KeyPlace::read`] or [`KeyPlace::read_or_make`] away from the runtime's threads.
async fn key_of(place: &KeyPlace, read: fn(&KeyPlace) -> io::Result<Key>) -> io::Result<Key> {
    let place = place.clone();
    tokio::task::spawn_blocking(move || read(&place))
        .await
        .map_err(|_| io::Error::other("the reading of the key was stopped"))?
}

/// Who made an HMAC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    /// The one that has the well-known name.
    Owner,
    /// The one that calls it.
    Caller,
}

/// What an HMAC covers, besides who made it.
#[derive(Debug, Clone, Copy)]
struct Exchange<'a> {
    /// The well-known name it is about.
    service: &'a str,
    /// The two unique names.
    caller: &'a str,
    owner: &'a str,
    /// The two random values.
    from_caller: &'a [u8],
    from_owner: &'a [u8],
}

impl Exchange<'_> {
    fn mac(&self, key: &Key, side: Side) -> Hmac<Sha256> {
        // HMAC takes a key of any length (RFC 2104), so this never fails.
        #[expect(clippy::expect_used, reason = "the comment above")]
        let mut mac =
            Hmac::<Sha256>::new_from_slice(key.as_slice()).expect("HMAC takes a key of any length");
        let side: &[u8] = match side {
            Side::Owner => b"owner",
            Side::Caller => b"caller",
        };
        for part in [
            PROTOCOL,
            side,
            self.service.as_bytes(),
            self.caller.as_bytes(),
            self.owner.as_bytes(),
            self.from_caller,
            self.from_owner,
        ] {
            // A `usize` has at most 64 bits on every system there is.
            mac.update(&(part.len() as u64).to_be_bytes());
            mac.update(part);
        }
        mac
    }
}

/// The owner's half: who proved that it belongs to this Asya Drive.
///
/// It is shared by the object that callers talk to and by the policy that asks whether one of them did
/// ([`crate::CallerPolicy`]).
#[derive(Clone)]
pub struct Handshake {
    place: KeyPlace,
    service: &'static str,
    callers: Arc<Mutex<Callers>>,
}

#[derive(Default)]
struct Callers {
    /// Those that said `Hello`, with what they have to answer.
    waiting: HashMap<OwnedUniqueName, Waiting>,
    /// Those that proved it.
    proven: HashSet<OwnedUniqueName>,
}

struct Waiting {
    /// The HMAC that only a holder of the key can send.
    expected: Hmac<Sha256>,
    since: Instant,
}

impl std::fmt::Debug for Handshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let callers = self.callers();
        f.debug_struct("Handshake")
            .field("place", &self.place)
            .field("service", &self.service)
            .field("waiting", &callers.waiting.len())
            .field("proven", &callers.proven)
            .finish()
    }
}

impl Handshake {
    /// For the owner of the well-known name `service`, with the key in `place`.
    #[must_use]
    pub fn new(place: KeyPlace, service: &'static str) -> Self {
        Self {
            place,
            service,
            callers: Arc::default(),
        }
    }

    fn callers(&self) -> MutexGuard<'_, Callers> {
        self.callers.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether `caller` proved that it holds the key.
    #[must_use]
    pub fn is_proven(&self, caller: &UniqueName<'_>) -> bool {
        self.callers()
            .proven
            .iter()
            .any(|proven| proven.as_str() == caller.as_str())
    }

    /// Serves [`HANDSHAKE_INTERFACE`] at `path` on `connection`, and makes the key when there is none.
    ///
    /// A key that can't be made is no error here: it is tried again with every `Hello`, and the daemon goes on syncing
    /// meanwhile.
    ///
    /// # Errors
    ///
    /// When the interface cannot be registered, or is there already.
    pub async fn serve(&self, connection: &Connection, path: &'static str) -> zbus::Result<()> {
        if let Err(error) = key_of(&self.place, KeyPlace::read_or_make).await {
            tracing::warn!(
                %error,
                "cannot make the key by which this Asya Drive's programs recognise each other"
            );
        }
        let refused = connection
            .object_server()
            .at(path, Service(self.clone()))
            .await?;
        if refused.is_some() {
            return Err(zbus::Error::InterfaceExists(
                <Service as zbus::object_server::Interface>::name(),
                // `path` is one: `at` above has just parsed it.
                zbus::ObjectPath::from_static_str_unchecked(path),
            ));
        }
        Ok(())
    }

    /// Stops serving it. That it was not there is no error.
    pub(crate) async fn withdraw(connection: &Connection, path: &'static str) {
        let _ = connection.object_server().remove::<Service, _>(path).await;
    }

    /// The answer to `Hello`: our random value and our HMAC.
    fn hello(
        &self,
        key: &Key,
        caller: &OwnedUniqueName,
        owner: &str,
        from_caller: &[u8],
        now: Instant,
    ) -> Result<(Vec<u8>, Vec<u8>), DaemonError> {
        let mut from_owner = [0_u8; LENGTH];
        fill(&mut from_owner).map_err(|error| DaemonError::Failed(error.to_string()))?;
        let exchange = Exchange {
            service: self.service,
            caller: caller.as_str(),
            owner,
            from_caller,
            from_owner: &from_owner,
        };
        let proof = exchange.mac(key, Side::Owner).finalize().into_bytes();
        let mut callers = self.callers();
        callers
            .waiting
            .retain(|_, waiting| now.saturating_duration_since(waiting.since) < PROVE_WITHIN);
        // A caller that begins again starts from there.
        callers.waiting.remove(caller);
        if callers.waiting.len() >= WAITING_MOST {
            return Err(DaemonError::Busy(
                "too many programs introduce themselves at once".to_owned(),
            ));
        }
        callers.waiting.insert(
            caller.clone(),
            Waiting {
                expected: exchange.mac(key, Side::Caller),
                since: now,
            },
        );
        Ok((from_owner.to_vec(), proof.to_vec()))
    }

    /// Takes the answer to our half. Each `Hello` is good for one try.
    fn prove(
        &self,
        caller: &OwnedUniqueName,
        proof: &[u8],
        now: Instant,
    ) -> Result<(), DaemonError> {
        let mut callers = self.callers();
        let right = callers.waiting.remove(caller).is_some_and(|waiting| {
            now.saturating_duration_since(waiting.since) < PROVE_WITHIN
                // In the same time wherever the first difference is.
                && waiting.expected.verify_slice(proof).is_ok()
        });
        if !right {
            return Err(DaemonError::NotAllowed(
                "this program did not prove that it belongs to this Asya Drive".to_owned(),
            ));
        }
        callers.proven.insert(caller.clone());
        Ok(())
    }

    /// Forgets the callers that left the bus, `new` aside. Their names never come back; this only frees the memory.
    async fn forget_the_gone(&self, connection: &Connection, new: &OwnedUniqueName) {
        let others: Vec<_> = self
            .callers()
            .proven
            .iter()
            .filter(|caller| *caller != new)
            .cloned()
            .collect();
        for caller in others {
            if !is_there(connection, &caller).await {
                self.callers().proven.remove(&caller);
            }
        }
    }
}

/// The object callers talk to.
struct Service(Handshake);

impl Service {
    /// The connection a message came from, which the bus fills in.
    fn caller(header: &Header<'_>) -> Result<OwnedUniqueName, DaemonError> {
        header
            .sender()
            .map(|sender| sender.to_owned().into())
            .ok_or_else(|| {
                DaemonError::NotAllowed("nobody vouches for who makes this call".to_owned())
            })
    }
}

#[interface(name = "io.github.dogusp.AsyaDrive.Handshake1")]
impl Service {
    /// Begins: the caller's random value for ours and our HMAC.
    async fn hello(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        random: Vec<u8>,
    ) -> Result<(Vec<u8>, Vec<u8>), DaemonError> {
        let caller = Self::caller(&header)?;
        if random.len() != LENGTH {
            return Err(DaemonError::InvalidArgument(format!(
                "the random value has to have {LENGTH} bytes"
            )));
        }
        let owner = connection
            .unique_name()
            .ok_or_else(|| DaemonError::Failed("this connection has no name".to_owned()))?;
        let key = key_of(&self.0.place, KeyPlace::read_or_make)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "cannot read the key of this Asya Drive");
                DaemonError::Failed("the key of this Asya Drive cannot be read".to_owned())
            })?;
        self.0
            .hello(&key, &caller, owner.as_str(), &random, Instant::now())
    }

    /// Ends: the caller's HMAC.
    async fn prove(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        proof: Vec<u8>,
    ) -> Result<(), DaemonError> {
        let caller = Self::caller(&header)?;
        if let Err(error) = self.0.prove(&caller, &proof, Instant::now()) {
            tracing::debug!(caller = %caller, "a program did not prove that it belongs to this Asya Drive");
            return Err(error);
        }
        tracing::debug!(caller = %caller, "a program proved that it belongs to this Asya Drive");
        self.0.forget_the_gone(connection, &caller).await;
        Ok(())
    }
}

/// Why the owner of a name was not recognised, or did not recognise us.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum HandshakeError {
    /// The owner left the bus meanwhile.
    #[error("it is not there any more")]
    Gone,
    /// The owner does not know the handshake: a version from before it, one that was not started as this one, or
    /// another program.
    #[error("it does not know how this Asya Drive's programs recognise each other")]
    Unknown,
    /// The key is not there or cannot be used.
    #[error("the key of this Asya Drive cannot be read")]
    Key(#[source] io::Error),
    /// The owner's answer is not one of a holder of the key.
    #[error("it did not prove that it belongs to this Asya Drive")]
    NotProven,
    /// The owner proved itself, and then did not take our proof, or it could not begin.
    #[error("it did not take this program for one of this Asya Drive")]
    Refused(#[source] zbus::Error),
    /// The bus or the connection failed.
    #[error("the session bus did not pass the handshake on")]
    Bus(#[source] zbus::Error),
}

/// Whom to recognise.
#[derive(Debug, Clone, Copy)]
pub struct Recognise<'a> {
    /// The unique name that owns `service`.
    pub owner: &'a OwnedUniqueName,
    /// The well-known name.
    pub service: &'static str,
    /// Where the owner serves its object, and the handshake beside it.
    pub path: &'static str,
}

impl Recognise<'_> {
    /// Makes sure that the owner holds the key in `place`. It learns nothing but a random value and our unique name.
    ///
    /// The caller limits the time.
    ///
    /// # Errors
    ///
    /// [`HandshakeError`]; nothing may be sent to the owner then.
    pub async fn check(
        &self,
        connection: &Connection,
        place: &KeyPlace,
    ) -> Result<(), HandshakeError> {
        self.begin(connection, place).await.map(drop)
    }

    /// [`Recognise::check`], and then the other way round: the owner takes this connection for one of ours from then
    /// on, and its signals for this connection alone come through.
    ///
    /// # Errors
    ///
    /// As [`Recognise::check`]; [`HandshakeError::Refused`] when the owner does not take our proof.
    pub async fn introduce(
        &self,
        connection: &Connection,
        place: &KeyPlace,
    ) -> Result<(), HandshakeError> {
        let (proxy, proof) = self.begin(connection, place).await?;
        take_name(connection).await.map_err(HandshakeError::Bus)?;
        proxy
            .call_with_flags::<_, _, ()>("Prove", MethodFlags::NO_AUTO_START, &(proof,))
            .await
            .map(drop)
            .map_err(failed)
    }

    /// Asks the owner for its proof, looks at it, and gives ours.
    async fn begin(
        &self,
        connection: &Connection,
        place: &KeyPlace,
    ) -> Result<(Proxy<'static>, Vec<u8>), HandshakeError> {
        let us = connection
            .unique_name()
            .ok_or(HandshakeError::Bus(zbus::Error::InvalidReply))?;
        let proxy = zbus::proxy::Builder::<Proxy<'static>>::new(connection)
            .destination(self.owner.to_owned())
            .path(self.path)
            .interface(HANDSHAKE_INTERFACE)
            .cache_properties(CacheProperties::No)
            .build()
            .await
            .map_err(HandshakeError::Bus)?;
        let mut from_caller = [0_u8; LENGTH];
        fill(&mut from_caller).map_err(HandshakeError::Key)?;
        let (from_owner, proof): (Vec<u8>, Vec<u8>) = proxy
            .call_with_flags(
                "Hello",
                MethodFlags::NO_AUTO_START,
                &(from_caller.to_vec(),),
            )
            .await
            .map_err(failed)?
            // `None` only for `NO_REPLY_EXPECTED`, which is not set.
            .ok_or(HandshakeError::NotProven)?;
        // Read after `Hello`, which makes the key when there was none.
        let key = key_of(place, KeyPlace::read)
            .await
            .map_err(HandshakeError::Key)?;
        if from_owner.len() != LENGTH {
            return Err(HandshakeError::NotProven);
        }
        let exchange = Exchange {
            service: self.service,
            caller: us.as_str(),
            owner: self.owner.as_str(),
            from_caller: &from_caller,
            from_owner: &from_owner,
        };
        exchange
            .mac(&key, Side::Owner)
            .verify_slice(&proof)
            .map_err(|_| HandshakeError::NotProven)?;
        let ours = exchange.mac(&key, Side::Caller).finalize().into_bytes();
        Ok((proxy, ours.to_vec()))
    }
}

/// What a failed call of the handshake says of the owner.
fn failed(error: zbus::Error) -> HandshakeError {
    match error_name(&error).as_deref() {
        // The bus: nobody has this unique name (any more), or it left without an answer.
        Some(
            "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NoReply",
        ) => HandshakeError::Gone,
        Some(
            "org.freedesktop.DBus.Error.UnknownInterface"
            | "org.freedesktop.DBus.Error.UnknownMethod"
            | "org.freedesktop.DBus.Error.UnknownObject",
        ) => HandshakeError::Unknown,
        Some(name) if name.starts_with(crate::ERROR_PREFIX) => HandshakeError::Refused(error),
        Some(_) => HandshakeError::Bus(error),
        None if matches!(error, zbus::Error::InputOutput(_)) => HandshakeError::Bus(error),
        // An answer of another shape.
        None => HandshakeError::NotProven,
    }
}

/// The name a caller takes, made from its unique name so that the same connection always takes the same.
fn caller_name(unique: &str) -> String {
    let own: String = unique
        .chars()
        .filter(|character| *character != ':')
        .map(|character| if character == '.' { '_' } else { character })
        .collect();
    format!("{CALLER_NAME}{own}")
}

/// Takes that name for `connection`; see the module's documentation.
async fn take_name(connection: &Connection) -> zbus::Result<()> {
    let unique = connection.unique_name().ok_or(zbus::Error::InvalidReply)?;
    let name = WellKnownName::try_from(caller_name(unique.as_str()))?;
    // Not `Connection::request_name`: it warns when nothing is served, and nothing is.
    let reply = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?
        .request_name(name, RequestNameFlags::DO_NOT_QUEUE)
        .await?;
    match reply {
        RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => Ok(()),
        RequestNameReply::InQueue | RequestNameReply::Exists => Err(zbus::Error::NameTaken),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use proptest::prelude::*;

    use super::*;

    const SERVICE: &str = "io.github.dogusp.AsyaDrive.Daemon";

    fn key(byte: u8) -> Key {
        Zeroizing::new([byte; LENGTH])
    }

    fn name(text: &str) -> OwnedUniqueName {
        OwnedUniqueName::try_from(text).unwrap()
    }

    fn place() -> (tempfile::TempDir, KeyPlace) {
        let folder = tempfile::tempdir().unwrap();
        let place = KeyPlace::at(folder.path());
        (folder, place)
    }

    fn owner() -> Handshake {
        // The place is not used: these tests give the key.
        Handshake::new(KeyPlace::at("/nonexistent"), SERVICE)
    }

    fn answer(key: &Key, caller: &str, from_caller: &[u8], from_owner: &[u8]) -> Vec<u8> {
        Exchange {
            service: SERVICE,
            caller,
            owner: ":1.1",
            from_caller,
            from_owner,
        }
        .mac(key, Side::Caller)
        .finalize()
        .into_bytes()
        .to_vec()
    }

    #[test]
    fn the_key_is_made_once_and_only_its_user_can_read_it() {
        let (folder, place) = place();
        assert_eq!(
            place.read().unwrap_err().kind(),
            io::ErrorKind::NotFound,
            "reading makes none"
        );
        let first = place.read_or_make().unwrap();
        assert_ne!(*first, [0; LENGTH]);
        assert_eq!(place.read_or_make().unwrap(), first);
        assert_eq!(place.read().unwrap(), first);
        let mode = std::fs::metadata(folder.path().join(KEY_FILE)).unwrap();
        assert_eq!(mode.permissions().mode() & 0o777, 0o600);
        assert_eq!(
            std::fs::read_dir(folder.path()).unwrap().count(),
            1,
            "nothing unfinished stays"
        );
    }

    #[test]
    fn many_that_make_the_key_at_once_get_the_same() {
        let (_folder, place) = place();
        let keys: Vec<_> = std::thread::scope(|scope| {
            let makers: Vec<_> = (0..16)
                .map(|_| scope.spawn(|| place.read_or_make().unwrap()))
                .collect();
            makers
                .into_iter()
                .map(|maker| maker.join().unwrap())
                .collect()
        });
        assert!(keys.iter().all(|key| *key == keys[0]));
    }

    #[test]
    fn a_file_others_can_read_or_of_another_kind_is_no_key() {
        let (folder, place) = place();
        let file = folder.path().join(KEY_FILE);
        let refused = |why: &str| {
            for result in [place.read(), place.read_or_make()] {
                assert!(result.is_err(), "{why}");
            }
        };
        place.read_or_make().unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        refused("the group can read it");

        std::fs::remove_file(&file).unwrap();
        std::fs::write(&file, [1; LENGTH - 1]).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        refused("too short");

        let elsewhere = folder.path().join("elsewhere");
        std::fs::rename(&file, &elsewhere).unwrap();
        std::fs::write(&elsewhere, [1; LENGTH]).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &file).unwrap();
        refused("a link");

        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        refused("a folder");
    }

    #[test]
    fn a_folder_that_is_not_there_is_an_error_and_no_key() {
        let place = KeyPlace::at("/nonexistent/asya-drive");
        assert!(place.read_or_make().is_err());
    }

    /// The layout is the protocol: another version of Asya Drive has to come to the same bytes.
    #[test]
    fn the_hmac_covers_every_part_with_its_length() {
        let from_caller = [1_u8; LENGTH];
        let from_owner = [2_u8; LENGTH];
        let exchange = Exchange {
            service: SERVICE,
            caller: ":1.7",
            owner: ":1.1",
            from_caller: &from_caller,
            from_owner: &from_owner,
        };
        let mut text = Vec::new();
        for part in [
            b"Asya Drive handshake 1".as_slice(),
            b"caller",
            SERVICE.as_bytes(),
            b":1.7",
            b":1.1",
            &from_caller,
            &from_owner,
        ] {
            text.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, u8::try_from(part.len()).unwrap()]);
            text.extend_from_slice(part);
        }
        let mut expected = Hmac::<Sha256>::new_from_slice(&[9; LENGTH]).unwrap();
        expected.update(&text);
        assert_eq!(
            exchange.mac(&key(9), Side::Caller).finalize().into_bytes(),
            expected.finalize().into_bytes()
        );
    }

    #[test]
    fn a_caller_with_the_key_is_proven_and_nobody_else() {
        let owner = owner();
        let caller = name(":1.7");
        let now = Instant::now();
        assert!(!owner.is_proven(&caller));
        let (from_owner, _) = owner
            .hello(&key(9), &caller, ":1.1", &[1; LENGTH], now)
            .unwrap();
        assert!(!owner.is_proven(&caller), "Hello proves nothing");
        let proof = answer(&key(9), ":1.7", &[1; LENGTH], &from_owner);
        owner.prove(&caller, &proof, now).unwrap();
        assert!(owner.is_proven(&caller));
        assert!(!owner.is_proven(&name(":1.70")));
    }

    #[test]
    fn each_hello_is_good_for_one_try() {
        let owner = owner();
        let caller = name(":1.7");
        let now = Instant::now();
        let (from_owner, _) = owner
            .hello(&key(9), &caller, ":1.1", &[1; LENGTH], now)
            .unwrap();
        let proof = answer(&key(9), ":1.7", &[1; LENGTH], &from_owner);
        assert!(owner.prove(&caller, &[0; LENGTH], now).is_err());
        assert!(
            owner.prove(&caller, &proof, now).is_err(),
            "the right one after a wrong one"
        );
        // The same proof after another Hello, with the same value of the caller's.
        owner
            .hello(&key(9), &caller, ":1.1", &[1; LENGTH], now)
            .unwrap();
        assert!(owner.prove(&caller, &proof, now).is_err(), "a replay");
        assert!(!owner.is_proven(&caller));
    }

    #[test]
    fn a_proof_is_worth_nothing_to_another_caller_or_too_late() {
        let owner = owner();
        let (ours, other) = (name(":1.7"), name(":1.8"));
        let now = Instant::now();
        let (from_owner, _) = owner
            .hello(&key(9), &ours, ":1.1", &[1; LENGTH], now)
            .unwrap();
        let proof = answer(&key(9), ":1.7", &[1; LENGTH], &from_owner);
        assert!(owner.prove(&other, &proof, now).is_err(), "without a Hello");
        owner
            .hello(&key(9), &other, ":1.1", &[1; LENGTH], now)
            .unwrap();
        assert!(owner.prove(&other, &proof, now).is_err());
        assert!(owner.prove(&ours, &proof, now + PROVE_WITHIN).is_err());
        assert!(!owner.is_proven(&ours) && !owner.is_proven(&other));
    }

    #[test]
    fn those_that_wait_are_bounded_and_make_room_with_time() {
        let owner = owner();
        let now = Instant::now();
        let hello = |number: usize, now| {
            owner.hello(
                &key(9),
                &name(&format!(":1.{number}")),
                ":1.1",
                &[1; LENGTH],
                now,
            )
        };
        for number in 0..WAITING_MOST {
            hello(number, now).unwrap();
        }
        assert!(matches!(
            hello(WAITING_MOST, now),
            Err(DaemonError::Busy(_))
        ));
        hello(0, now).expect("one that waits already may begin again");
        hello(WAITING_MOST, now + PROVE_WITHIN).unwrap();
    }

    #[test]
    fn a_callers_name_is_a_name_on_the_bus() {
        assert_eq!(
            caller_name(":1.42"),
            "io.github.dogusp.AsyaDrive.Client.c1_42"
        );
        assert!(WellKnownName::try_from(caller_name(":1.42")).is_ok());
    }

    #[test]
    fn what_is_written_for_the_log_has_no_key() {
        let (_folder, place) = place();
        place.read_or_make().unwrap();
        let text = format!("{:?}", Handshake::new(place, SERVICE));
        assert!(text.contains("waiting: 0"), "{text}");
    }

    proptest! {
        /// Any other key, side, name or random value gives another HMAC.
        #[test]
        fn whatever_changes_the_hmac_changes(
            other in any::<u8>().prop_filter("another key", |byte| *byte != 9),
            caller in ":1\\.[0-9]{1,6}",
            random in any::<[u8; LENGTH]>(),
        ) {
            prop_assume!(caller != ":1.7" && random != [1; LENGTH]);
            let base = Exchange {
                service: SERVICE,
                caller: ":1.7",
                owner: ":1.1",
                from_caller: &[1; LENGTH],
                from_owner: &[2; LENGTH],
            };
            let proof = base.mac(&key(9), Side::Caller).finalize().into_bytes();
            let changed = [
                base.mac(&key(other), Side::Caller),
                base.mac(&key(9), Side::Owner),
                Exchange { service: "io.github.dogusp.AsyaDrive", ..base }.mac(&key(9), Side::Caller),
                Exchange { caller: &caller, ..base }.mac(&key(9), Side::Caller),
                Exchange { owner: &caller, ..base }.mac(&key(9), Side::Caller),
                Exchange { caller: ":1.1", owner: ":1.7", ..base }.mac(&key(9), Side::Caller),
                Exchange { from_caller: &random, ..base }.mac(&key(9), Side::Caller),
                Exchange { from_owner: &random, ..base }.mac(&key(9), Side::Caller),
            ];
            for mac in changed {
                prop_assert!(mac.verify_slice(&proof).is_err());
            }
        }

        /// No answer proves anything but the right one, whatever its length.
        #[test]
        fn a_made_up_proof_is_refused(proof in proptest::collection::vec(any::<u8>(), 0..80)) {
            let owner = owner();
            let caller = name(":1.7");
            let now = Instant::now();
            owner.hello(&key(9), &caller, ":1.1", &[1; LENGTH], now).unwrap();
            prop_assert!(owner.prove(&caller, &proof, now).is_err());
            prop_assert!(!owner.is_proven(&caller));
        }
    }
}
