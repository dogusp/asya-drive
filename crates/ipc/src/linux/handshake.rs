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
//! random values, both unique names, the well-known name it is about, the id of the bus and which side made it, every part
//! with its length before it. So nothing one connection saw is worth anything on another one, on another bus or at another
//! time, and a program between the two cannot pass their messages on: the names it has are not those they counted in.
//!
//! The owner keeps nothing of a `Hello`, so nobody can fill anything up by saying it again and again, and one of ours gets
//! in meanwhile. What it needs to know again is in its random value, sealed with a secret of its own: when it was made, and
//! for whom. `Prove` brings both values back.
//!
//! What a caller proves holds for its connection, whose unique name the bus never gives out twice. An owner checked
//! this way was sent random bytes before it was checked, and nothing else.
//!
//! The proxy has one more consequence. The daemon's lets a signal for one connection through only when that connection
//! owns, or owned, a name the application may talk to. A caller therefore takes a name below
//! `io.github.dogusp.AsyaDrive.Client` before it proves itself; without it the daemon's answers to a sign-in or a
//! sign-out would be dropped without a word. The end of that name comes from the key, so nobody can take it before. The
//! AppImage has no proxy, and its callers take no name.

use std::{
    collections::{HashSet, VecDeque},
    fmt::Write as _,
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
    appimage::{look_at_private, make_private, own_folder, runtime_folder},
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

/// How many answered values the owner remembers, so that each is good for one `Prove`. Dropping the oldest gives nothing
/// away: a right proof has made its caller one of ours already, and a wrong one says nothing of the right one.
const SPENT_MOST: usize = 1024;

/// What the first part of every proof says: the protocol and its version.
const PROTOCOL: &[u8] = b"Asya Drive handshake 1";

/// The same for the seal in the owner's random value.
const SEAL: &[u8] = b"Asya Drive handshake 1, the owner's value";

/// The same for the end of a caller's name.
const NAMING: &[u8] = b"Asya Drive handshake 1, the caller's name";

/// What the owner's random value begins with: the milliseconds since its start, big-endian, and then as many random
/// bytes. The seal is the rest.
const STAMP: usize = 8;

type Key = Zeroizing<[u8; LENGTH]>;

/// The folder with the key that the programs of one Flatpak or AppImage share.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPlace {
    folder: PathBuf,
    /// Whether an `xdg-dbus-proxy` stands between each program and the bus.
    proxied: bool,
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
            proxied: true,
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
        if let Err(error) = look_at_private(&runtime).and_then(|()| make_private(&folder)) {
            // `read` looks at the folder too, so no key is taken from it then.
            tracing::warn!(%error, "the folder for the key cannot be used");
        }
        Some(Self {
            folder,
            proxied: false,
        })
    }

    /// The place of this program's package: the Flatpak's or the AppImage's; `None` in every other one, where systemd and `/proc`
    /// say who is who.
    #[must_use]
    pub fn of_this_program() -> Option<Self> {
        Self::in_flatpak().or_else(Self::in_appimage)
    }

    /// `folder` as the place of a Flatpak's key. For tests.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn at(folder: impl Into<PathBuf>) -> Self {
        Self {
            folder: folder.into(),
            proxied: true,
        }
    }

    /// The same place as an AppImage's, where no proxy is. For tests.
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn without_proxy(mut self) -> Self {
        self.proxied = false;
        self
    }

    fn file(&self) -> PathBuf {
        self.folder.join(KEY_FILE)
    }

    /// The key. A file that anybody else could have written or read is none. Blocking.
    fn read(&self) -> io::Result<Key> {
        // Flatpak makes its folder and gives it to nobody else; this one could have been made by anybody.
        if !self.proxied {
            if let Some(runtime) = self.folder.parent() {
                look_at_private(runtime)?;
            }
            look_at_private(&self.folder)?;
        }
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
            && facts.mode().trailing_zeros() >= 6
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

/// Who meets, where and about what.
#[derive(Debug, Clone, Copy)]
struct Ends<'a> {
    /// The id of the bus both are on. The proxy passes the question for it on (`GetId`), so both get the same.
    bus: &'a str,
    /// The well-known name it is about.
    service: &'a str,
    /// The two unique names.
    caller: &'a OwnedUniqueName,
    owner: &'a OwnedUniqueName,
}

/// What a proof covers, besides who made it.
#[derive(Debug, Clone, Copy)]
struct Exchange<'a> {
    ends: Ends<'a>,
    /// The two random values.
    from_caller: &'a [u8],
    from_owner: &'a [u8],
}

impl Exchange<'_> {
    fn mac(&self, key: &Key, side: Side) -> Hmac<Sha256> {
        let side: &[u8] = match side {
            Side::Owner => b"owner",
            Side::Caller => b"caller",
        };
        mac_of(
            key,
            &[
                PROTOCOL,
                side,
                self.ends.bus.as_bytes(),
                self.ends.service.as_bytes(),
                self.ends.caller.as_str().as_bytes(),
                self.ends.owner.as_str().as_bytes(),
                self.from_caller,
                self.from_owner,
            ],
        )
    }
}

/// The HMAC over `parts`, each after its length.
fn mac_of(key: &Key, parts: &[&[u8]]) -> Hmac<Sha256> {
    // HMAC takes a key of any length (RFC 2104), so this never fails.
    #[expect(clippy::expect_used, reason = "the comment above")]
    let mut mac =
        Hmac::<Sha256>::new_from_slice(key.as_slice()).expect("HMAC takes a key of any length");
    for part in parts {
        // A `usize` has at most 64 bits on every system there is.
        mac.update(&(part.len() as u64).to_be_bytes());
        mac.update(part);
    }
    mac
}

/// The seal of the owner's random value that begins with `begin`, for one caller's `Hello`.
fn seal(secret: &Key, ends: Ends<'_>, from_caller: &[u8], begin: &[u8]) -> Hmac<Sha256> {
    mac_of(
        secret,
        &[
            SEAL,
            ends.bus.as_bytes(),
            ends.service.as_bytes(),
            ends.caller.as_str().as_bytes(),
            ends.owner.as_str().as_bytes(),
            from_caller,
            begin,
        ],
    )
}

/// The id of the bus `connection` is on: the same for all who are on it, whichever of its sockets they came by.
async fn bus_id(connection: &Connection) -> zbus::Result<String> {
    let id = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?
        .get_id()
        .await?;
    Ok(id.to_string())
}

/// The owner's half: who proved that it belongs to this Asya Drive.
///
/// It is shared by the object that callers talk to and by the policy that asks whether one of them did
/// ([`crate::CallerPolicy`]).
#[derive(Clone)]
pub struct Handshake {
    place: KeyPlace,
    service: &'static str,
    /// What the times in our random values count from.
    started: Instant,
    callers: Arc<Mutex<Callers>>,
}

#[derive(Default)]
struct Callers {
    /// What seals our random values; made with the first one, and gone with this program.
    secret: Option<Key>,
    /// The latest of our values that were answered. Only those we made come in here.
    spent: VecDeque<Vec<u8>>,
    /// Those that proved it.
    proven: HashSet<OwnedUniqueName>,
}

impl std::fmt::Debug for Handshake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let callers = self.callers();
        f.debug_struct("Handshake")
            .field("place", &self.place)
            .field("service", &self.service)
            .field("proven", &callers.proven)
            .finish_non_exhaustive()
    }
}

impl Handshake {
    /// For the owner of the well-known name `service`, with the key in `place`.
    #[must_use]
    pub fn new(place: KeyPlace, service: &'static str) -> Self {
        Self {
            place,
            service,
            started: Instant::now(),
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
    /// When the bus does not say its id, or the interface cannot be registered or is there already.
    pub async fn serve(&self, connection: &Connection, path: &'static str) -> zbus::Result<()> {
        if let Err(error) = key_of(&self.place, KeyPlace::read_or_make).await {
            tracing::warn!(
                %error,
                "cannot make the key by which this Asya Drive's programs recognise each other"
            );
        }
        let service = Service {
            handshake: self.clone(),
            bus: bus_id(connection).await?,
        };
        let refused = connection.object_server().at(path, service).await?;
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

    /// The secret that seals our values.
    fn secret(&self) -> io::Result<Key> {
        let mut callers = self.callers();
        if let Some(secret) = &callers.secret {
            return Ok(secret.clone());
        }
        let mut secret = Key::default();
        fill(secret.as_mut_slice())?;
        callers.secret = Some(secret.clone());
        Ok(secret)
    }

    /// How many milliseconds after our start `now` is.
    fn stamp(&self, now: Instant) -> u64 {
        u64::try_from(now.saturating_duration_since(self.started).as_millis()).unwrap_or(u64::MAX)
    }

    /// The answer to `Hello`: our random value and our HMAC. Nothing is kept of it.
    fn hello(
        &self,
        key: &Key,
        ends: Ends<'_>,
        from_caller: &[u8],
        now: Instant,
    ) -> io::Result<(Vec<u8>, Vec<u8>)> {
        let mut chance = [0_u8; STAMP];
        fill(&mut chance)?;
        let mut from_owner = self.stamp(now).to_be_bytes().to_vec();
        from_owner.extend_from_slice(&chance);
        let sealed = seal(&self.secret()?, ends, from_caller, &from_owner)
            .finalize()
            .into_bytes();
        from_owner.extend(sealed.iter().take(LENGTH - from_owner.len()));
        let exchange = Exchange {
            ends,
            from_caller,
            from_owner: &from_owner,
        };
        let proof = exchange.mac(key, Side::Owner).finalize().into_bytes();
        Ok((from_owner, proof.to_vec()))
    }

    /// Takes the answer to our half. Each `Hello` is good for one try.
    fn prove(
        &self,
        key: &Key,
        exchange: Exchange<'_>,
        proof: &[u8],
        now: Instant,
    ) -> Result<(), DaemonError> {
        if !self.spend(exchange, now)
            // In the same time wherever the first difference is.
            || exchange.mac(key, Side::Caller).verify_slice(proof).is_err()
        {
            return Err(DaemonError::NotAllowed(
                "this program did not prove that it belongs to this Asya Drive".to_owned(),
            ));
        }
        self.callers().proven.insert(exchange.ends.caller.clone());
        Ok(())
    }

    /// Whether our value in `exchange` is one that we made for this caller's `Hello`, not too long ago, and that was not
    /// answered yet. It is from then on.
    fn spend(&self, exchange: Exchange<'_>, now: Instant) -> bool {
        if exchange.from_owner.len() != LENGTH {
            return false;
        }
        let (begin, sealed) = exchange.from_owner.split_at(2 * STAMP);
        let Some(made) = begin
            .first_chunk::<STAMP>()
            .copied()
            .map(u64::from_be_bytes)
        else {
            return false;
        };
        let mut callers = self.callers();
        // None: we made no value yet.
        let Some(secret) = &callers.secret else {
            return false;
        };
        let ours = seal(secret, exchange.ends, exchange.from_caller, begin)
            .verify_truncated_left(sealed)
            .is_ok();
        let in_time = self
            .stamp(now)
            .checked_sub(made)
            .is_some_and(|age| Duration::from_millis(age) < PROVE_WITHIN);
        if !ours
            || !in_time
            || callers
                .spent
                .iter()
                .any(|spent| spent == exchange.from_owner)
        {
            return false;
        }
        if callers.spent.len() >= SPENT_MOST {
            callers.spent.pop_front();
        }
        callers.spent.push_back(exchange.from_owner.to_vec());
        true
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
struct Service {
    handshake: Handshake,
    /// The id of the bus it is on.
    bus: String,
}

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

    /// `caller` and this connection.
    fn ends<'a>(
        &'a self,
        connection: &'a Connection,
        caller: &'a OwnedUniqueName,
    ) -> Result<Ends<'a>, DaemonError> {
        Ok(Ends {
            bus: &self.bus,
            service: self.handshake.service,
            caller,
            owner: connection
                .unique_name()
                .ok_or_else(|| DaemonError::Failed("this connection has no name".to_owned()))?,
        })
    }

    async fn key(&self) -> Result<Key, DaemonError> {
        key_of(&self.handshake.place, KeyPlace::read_or_make)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "cannot read the key of this Asya Drive");
                DaemonError::Failed("the key of this Asya Drive cannot be read".to_owned())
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
        let ends = self.ends(connection, &caller)?;
        let key = self.key().await?;
        self.handshake
            .hello(&key, ends, &random, Instant::now())
            .map_err(|error| DaemonError::Failed(error.to_string()))
    }

    /// Ends: the two random values of the `Hello` it answers, and the caller's HMAC.
    async fn prove(
        &self,
        #[zbus(connection)] connection: &Connection,
        #[zbus(header)] header: Header<'_>,
        random: Vec<u8>,
        answered: Vec<u8>,
        proof: Vec<u8>,
    ) -> Result<(), DaemonError> {
        let caller = Self::caller(&header)?;
        let exchange = Exchange {
            ends: self.ends(connection, &caller)?,
            from_caller: &random,
            from_owner: &answered,
        };
        let key = self.key().await?;
        if let Err(error) = self.handshake.prove(&key, exchange, &proof, Instant::now()) {
            tracing::debug!(caller = %caller, "a program did not prove that it belongs to this Asya Drive");
            return Err(error);
        }
        tracing::debug!(caller = %caller, "a program proved that it belongs to this Asya Drive");
        self.handshake.forget_the_gone(connection, &caller).await;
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
        let begun = self.begin(connection, place).await?;
        if place.proxied {
            take_name(connection, &begun.key, &begun.bus)
                .await
                .map_err(HandshakeError::Bus)?;
        }
        begun
            .proxy
            .call_with_flags::<_, _, ()>(
                "Prove",
                MethodFlags::NO_AUTO_START,
                &(begun.from_caller, begun.from_owner, begun.proof),
            )
            .await
            .map(drop)
            .map_err(failed)
    }

    /// Asks the owner for its proof, looks at it, and gives ours.
    async fn begin(
        &self,
        connection: &Connection,
        place: &KeyPlace,
    ) -> Result<Begun, HandshakeError> {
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
        let bus = bus_id(connection).await.map_err(HandshakeError::Bus)?;
        let mut from_caller = vec![0_u8; LENGTH];
        fill(&mut from_caller).map_err(HandshakeError::Key)?;
        let (from_owner, proof): (Vec<u8>, Vec<u8>) = proxy
            .call_with_flags("Hello", MethodFlags::NO_AUTO_START, &(&from_caller,))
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
            ends: Ends {
                bus: &bus,
                service: self.service,
                caller: us,
                owner: self.owner,
            },
            from_caller: &from_caller,
            from_owner: &from_owner,
        };
        exchange
            .mac(&key, Side::Owner)
            .verify_slice(&proof)
            .map_err(|_| HandshakeError::NotProven)?;
        let ours = exchange.mac(&key, Side::Caller).finalize().into_bytes();
        Ok(Begun {
            proof: ours.to_vec(),
            proxy,
            key,
            bus,
            from_caller,
            from_owner,
        })
    }
}

/// An owner that proved itself, and what we answer it with.
struct Begun {
    proxy: Proxy<'static>,
    key: Key,
    /// The id of the bus.
    bus: String,
    from_caller: Vec<u8>,
    from_owner: Vec<u8>,
    /// Our proof.
    proof: Vec<u8>,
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

/// The name a caller takes. Its end comes from the key: the same connection takes the same name each time, and nobody
/// else can know it, and take it, before. `other` gives another one.
fn caller_name(key: &Key, bus: &str, unique: &str, other: u8) -> String {
    let own: String = unique
        .chars()
        .filter(|character| *character != ':')
        .map(|character| if character == '.' { '_' } else { character })
        .collect();
    let end = mac_of(key, &[NAMING, bus.as_bytes(), unique.as_bytes(), &[other]])
        .finalize()
        .into_bytes();
    let mut name = format!("{CALLER_NAME}{own}_");
    for byte in end.iter().take(8) {
        // Writing to a `String` never fails.
        let _ = write!(name, "{byte:02x}");
    }
    name
}

/// Takes that name for `connection`, and the other one where somebody has it all the same; see the module's
/// documentation.
async fn take_name(connection: &Connection, key: &Key, bus: &str) -> zbus::Result<()> {
    let unique = connection.unique_name().ok_or(zbus::Error::InvalidReply)?;
    // Not `Connection::request_name`: it warns when nothing is served, and nothing is.
    let names = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    for other in 0..2 {
        let name = WellKnownName::try_from(caller_name(key, bus, unique.as_str(), other))?;
        match names
            .request_name(name, RequestNameFlags::DO_NOT_QUEUE)
            .await?
        {
            RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => return Ok(()),
            RequestNameReply::InQueue | RequestNameReply::Exists => {}
        }
    }
    Err(zbus::Error::NameTaken)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt as _;

    use proptest::prelude::*;

    use super::*;

    const SERVICE: &str = "io.github.dogusp.AsyaDrive.Daemon";

    /// A bus's id.
    const BUS: &str = "0123456789abcdef0123456789abcdef";

    fn key(byte: u8) -> Key {
        Zeroizing::new([byte; LENGTH])
    }

    fn name(text: &str) -> OwnedUniqueName {
        OwnedUniqueName::try_from(text).unwrap()
    }

    /// A folder for this user alone, whatever the umask is.
    fn private_folder() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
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

    /// The two of a test, on a bus of theirs.
    struct Pair {
        caller: OwnedUniqueName,
        owner: OwnedUniqueName,
    }

    impl Pair {
        fn of(caller: &str) -> Self {
            Self {
                caller: name(caller),
                owner: name(":1.1"),
            }
        }

        fn ends(&self) -> Ends<'_> {
            Ends {
                bus: BUS,
                service: SERVICE,
                caller: &self.caller,
                owner: &self.owner,
            }
        }

        /// The caller's `Hello` with `[1; 32]`: the owner's value.
        fn hello(&self, owner: &Handshake, now: Instant) -> Vec<u8> {
            owner
                .hello(&key(9), self.ends(), &[1; LENGTH], now)
                .unwrap()
                .0
        }

        fn exchange<'a>(&'a self, from_owner: &'a [u8]) -> Exchange<'a> {
            Exchange {
                ends: self.ends(),
                from_caller: &[1; LENGTH],
                from_owner,
            }
        }

        /// The right proof.
        fn proof(&self, from_owner: &[u8]) -> Vec<u8> {
            self.exchange(from_owner)
                .mac(&key(9), Side::Caller)
                .finalize()
                .into_bytes()
                .to_vec()
        }

        fn prove(
            &self,
            owner: &Handshake,
            from_owner: &[u8],
            proof: &[u8],
            now: Instant,
        ) -> Result<(), DaemonError> {
            owner.prove(&key(9), self.exchange(from_owner), proof, now)
        }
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
        let pair = Pair::of(":1.7");
        let exchange = pair.exchange(&from_owner);
        let mut text = Vec::new();
        for part in [
            b"Asya Drive handshake 1".as_slice(),
            b"caller",
            BUS.as_bytes(),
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
        let pair = Pair::of(":1.7");
        let now = Instant::now();
        assert!(!owner.is_proven(&pair.caller));
        let from_owner = pair.hello(&owner, now);
        assert_eq!(from_owner.len(), LENGTH);
        assert!(!owner.is_proven(&pair.caller), "Hello proves nothing");
        pair.prove(&owner, &from_owner, &pair.proof(&from_owner), now)
            .unwrap();
        assert!(owner.is_proven(&pair.caller));
        assert!(!owner.is_proven(&name(":1.70")));
    }

    #[test]
    fn each_hello_is_good_for_one_try() {
        let owner = owner();
        let pair = Pair::of(":1.7");
        let now = Instant::now();
        let first = pair.hello(&owner, now);
        let proof = pair.proof(&first);
        assert!(pair.prove(&owner, &first, &[0; LENGTH], now).is_err());
        assert!(
            pair.prove(&owner, &first, &proof, now).is_err(),
            "the right one after a wrong one"
        );
        // The same proof after another Hello, with the same value of the caller's.
        let second = pair.hello(&owner, now);
        assert_ne!(first, second);
        assert!(
            pair.prove(&owner, &second, &proof, now).is_err(),
            "a replay"
        );
        assert!(!owner.is_proven(&pair.caller));

        let third = pair.hello(&owner, now);
        let proof = pair.proof(&third);
        pair.prove(&owner, &third, &proof, now).unwrap();
        assert!(pair.prove(&owner, &third, &proof, now).is_err());
    }

    #[test]
    fn a_proof_is_worth_nothing_to_another_caller_or_too_late() {
        let owner = owner();
        let (ours, other) = (Pair::of(":1.7"), Pair::of(":1.8"));
        let now = Instant::now();
        let from_owner = ours.hello(&owner, now);
        let proof = ours.proof(&from_owner);
        assert!(
            other.prove(&owner, &from_owner, &proof, now).is_err(),
            "without a Hello"
        );
        other.hello(&owner, now);
        assert!(other.prove(&owner, &from_owner, &proof, now).is_err());
        // Even a proof of its own is none for a value that another one was given.
        assert!(
            other
                .prove(&owner, &from_owner, &other.proof(&from_owner), now)
                .is_err()
        );
        assert!(
            ours.prove(&owner, &from_owner, &proof, now + PROVE_WITHIN)
                .is_err()
        );
        assert!(!owner.is_proven(&ours.caller) && !owner.is_proven(&other.caller));
        // None of these used it up.
        ours.prove(&owner, &from_owner, &proof, now).unwrap();
    }

    /// The owner believes only values it made itself, in this run: not those of a daemon before it.
    #[test]
    fn a_value_the_owner_did_not_make_is_refused() {
        let pair = Pair::of(":1.7");
        let now = Instant::now();
        let before = pair.hello(&owner(), now);
        let owner = owner();
        for made in [false, true] {
            if made {
                pair.hello(&owner, now);
            }
            for value in [before.clone(), vec![0; LENGTH], Vec::new(), vec![0; 16]] {
                let refused = pair.prove(&owner, &value, &pair.proof(&value), now);
                assert!(refused.is_err(), "{value:?}");
            }
        }
        // Nor one whose time was changed.
        let mut later = pair.hello(&owner, now);
        later[STAMP - 1] ^= 1;
        assert!(
            pair.prove(&owner, &later, &pair.proof(&later), now)
                .is_err()
        );
        assert!(!owner.is_proven(&pair.caller));
    }

    #[test]
    fn strangers_that_only_say_hello_keep_nobody_out_and_nothing_of_them_is_kept() {
        let owner = owner();
        let ours = Pair::of(":1.7");
        let now = Instant::now();
        let from_owner = ours.hello(&owner, now);
        for number in 100..10_000 {
            let stranger = Pair::of(&format!(":1.{number}"));
            let value = stranger.hello(&owner, now);
            // Some of them guess too.
            if number % 2 == 0 {
                assert!(stranger.prove(&owner, &value, &[0; LENGTH], now).is_err());
            }
        }
        ours.prove(&owner, &from_owner, &ours.proof(&from_owner), now)
            .unwrap();
        let callers = owner.callers();
        assert_eq!(callers.proven.len(), 1);
        assert_eq!(callers.spent.len(), SPENT_MOST);
    }

    #[test]
    fn a_callers_name_is_a_name_on_the_bus_that_only_the_key_gives() {
        let first = caller_name(&key(9), BUS, ":1.42", 0);
        assert!(
            first.starts_with("io.github.dogusp.AsyaDrive.Client.c1_42_"),
            "{first}"
        );
        assert!(WellKnownName::try_from(first.clone()).is_ok());
        assert_eq!(caller_name(&key(9), BUS, ":1.42", 0), first);
        for other in [
            caller_name(&key(8), BUS, ":1.42", 0),
            caller_name(&key(9), "another", ":1.42", 0),
            caller_name(&key(9), BUS, ":1.43", 0),
            caller_name(&key(9), BUS, ":1.42", 1),
        ] {
            assert_ne!(other[other.len() - 16..], first[first.len() - 16..]);
        }
    }

    #[tokio::test]
    async fn a_caller_whose_name_is_taken_tries_another_one_once() {
        let bus = asya_drive_test_bus::TestBus::builder().start_or_fail();
        let (ours, stranger) = (bus.connect().await.unwrap(), bus.connect().await.unwrap());
        let id = bus_id(&ours).await.unwrap();
        assert_eq!(bus_id(&stranger).await.unwrap(), id);
        let unique = ours.unique_name().unwrap().clone();
        let named = |other| caller_name(&key(9), &id, unique.as_str(), other);

        stranger.request_name(named(0)).await.unwrap();
        take_name(&ours, &key(9), &id).await.unwrap();
        let bus_itself = DBusProxy::new(&ours).await.unwrap();
        let second = WellKnownName::try_from(named(1)).unwrap();
        assert_eq!(
            bus_itself.get_name_owner(second.into()).await.unwrap(),
            unique
        );
        // Again, as after a new start of the daemon: it has it.
        take_name(&ours, &key(9), &id).await.unwrap();

        // Not `Connection::release_name`: it knows only the names it took itself.
        let second = WellKnownName::try_from(named(1)).unwrap();
        bus_itself.release_name(second).await.unwrap();
        stranger.request_name(named(1)).await.unwrap();
        assert!(matches!(
            take_name(&ours, &key(9), &id).await,
            Err(zbus::Error::NameTaken)
        ));
    }

    #[test]
    fn what_is_written_for_the_log_has_no_key() {
        let (_folder, place) = place();
        let shared = place.read_or_make().unwrap();
        let owner = Handshake::new(place, SERVICE);
        Pair::of(":1.7").hello(&owner, Instant::now());
        let secret = owner.secret().unwrap();
        let written = [format!("{owner:?}"), format!("{owner:#?}")];
        for hidden in [shared, secret] {
            // Its first bytes, in every way that bytes are written.
            let part = &hidden[..4];
            let decimal: Vec<_> = part.iter().map(u8::to_string).collect();
            let hex: Vec<_> = part.iter().map(|byte| format!("{byte:02x}")).collect();
            for text in &written {
                // `{:#?}` puts each byte on a line of its own.
                let text: String = text.split_whitespace().collect::<String>().to_lowercase();
                assert!(!text.contains(&decimal.join(",")), "{text}");
                assert!(!text.contains(&hex.concat()), "{text}");
                assert!(!text.contains(&hex.join(",")), "{text}");
            }
        }
    }

    /// In the AppImage the key counts only in a folder that nobody else can have filled.
    #[test]
    fn a_folder_others_can_use_gives_the_appimage_no_key() {
        let runtime = private_folder();
        let own = runtime.path().join("asya-drive");
        make_private(&own).unwrap();
        let place = KeyPlace::at(&own).without_proxy();
        let key = place.read_or_make().unwrap();
        for folder in [own.as_path(), runtime.path()] {
            let allow = |mode| {
                std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
            };
            allow(0o750);
            assert!(place.read().is_err());
            assert!(place.read_or_make().is_err());
            allow(0o700);
        }
        assert_eq!(place.read().unwrap(), key);
    }

    proptest! {
        /// Any other key, side, name or random value gives another HMAC.
        #[test]
        fn whatever_changes_the_hmac_changes(
            other in any::<u8>().prop_filter("another key", |byte| *byte != 9),
            caller in ":1\\.[0-9]{1,6}",
            random in any::<[u8; LENGTH]>(),
        ) {
            // Those of `base` itself, on either side.
            prop_assume!(caller != ":1.7" && caller != ":1.1");
            prop_assume!(random != [1; LENGTH] && random != [2; LENGTH]);
            let pair = Pair::of(":1.7");
            let ends = pair.ends();
            let base = pair.exchange(&[2; LENGTH]);
            let another = name(&caller);
            let proof = base.mac(&key(9), Side::Caller).finalize().into_bytes();
            let with = |ends| Exchange { ends, ..base }.mac(&key(9), Side::Caller);
            let changed = [
                base.mac(&key(other), Side::Caller),
                base.mac(&key(9), Side::Owner),
                with(Ends { bus: "0123456789abcdef0123456789abcdee", ..ends }),
                with(Ends { service: "io.github.dogusp.AsyaDrive", ..ends }),
                with(Ends { caller: &another, ..ends }),
                with(Ends { owner: &another, ..ends }),
                with(Ends { caller: &pair.owner, owner: &pair.caller, ..ends }),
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
            let pair = Pair::of(":1.7");
            let now = Instant::now();
            let from_owner = pair.hello(&owner, now);
            prop_assume!(proof != pair.proof(&from_owner));
            prop_assert!(pair.prove(&owner, &from_owner, &proof, now).is_err());
            prop_assert!(!owner.is_proven(&pair.caller));
        }

        /// Nor does a value the owner did not make, whatever its length.
        #[test]
        fn a_made_up_value_is_refused(value in proptest::collection::vec(any::<u8>(), 0..80)) {
            let owner = owner();
            let pair = Pair::of(":1.7");
            let now = Instant::now();
            pair.hello(&owner, now);
            prop_assert!(pair.prove(&owner, &value, &pair.proof(&value), now).is_err());
        }
    }
}
