//! The AppImage on the session bus (ARCHITECTURE §9, "The AppImage"): how the bus starts its services though nothing is
//! installed.
//!
//! The bus reads the services of a session from the user's runtime folder too (`$XDG_RUNTIME_DIR/dbus-1/services`; dbus-daemon(1),
//! "transient services"), which is gone after the logout. Each program of the AppImage puts its two services there when it
//! starts, and has the bus read them. From then on everything is as in an installed package: the window and the command
//! line have the bus start the daemon, and the daemon the program that mounts.
//!
//! Both services start a link beside the key of the handshake, which leads to the AppImage. So a file that was moved or replaced is
//! right again as soon as it is started, and no path of the user's has to be written in the quoting of a service file.

use std::{
    fs, io,
    os::unix::fs::{DirBuilderExt as _, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

use asya_drive_portable::appimage;
use zbus::{Connection, fdo::DBusProxy, proxy::CacheProperties};

use crate::BUS_NAME;

/// What each service is called on the bus, and the word that starts it. The second one is `MOUNT_NAME` of
/// `asya-drive-vfs`; `packaging/tests/test_appimage.py` compares them, and the words with those of `AppRun`.
const SERVICES: [(&str, &str); 2] = [
    (BUS_NAME, appimage::BACKGROUND_SERVICE),
    ("io.github.dogusp.AsyaDrive.Mount", appimage::MOUNT_SERVICE),
];

/// The link that leads to the AppImage.
const LINK: &str = "program";

/// Why the bus can't start the AppImage's services.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotOffered {
    /// The AppImage's file is not known: its programs were taken out of their folder.
    #[error("the file of this AppImage is not known")]
    NoFile,
    /// `XDG_RUNTIME_DIR` is not set, or not to an absolute path.
    #[error("this session has no folder for running programs (XDG_RUNTIME_DIR)")]
    NoRuntimeFolder,
    /// The runtime folder's path has characters that a service file would have to quote.
    #[error("the path of the folder for running programs has unusual characters")]
    OddRuntimeFolder,
    /// The bus starts the services of another Asya Drive: a package, or the Flatpak.
    #[error("another Asya Drive is installed on this computer")]
    AnotherInstalled,
    /// The files could not be written.
    #[error("the services could not be written into the folder for running programs")]
    Files(#[from] io::Error),
    /// The bus did not say what it can start, or did not read the services.
    #[error("the session bus did not take the services")]
    Bus(#[from] zbus::Error),
}

/// The user's runtime folder; `None` when the session has none.
pub(crate) fn runtime_folder() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|folder| folder.is_absolute())
}

/// The folder in it that is ours: the link, and the key of the handshake.
pub(crate) fn own_folder(runtime: &Path) -> PathBuf {
    runtime.join("asya-drive")
}

/// Makes `folder` for this user alone. That it is there is no error.
pub(crate) fn make_private(folder: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    }
}

/// In the AppImage: has the bus of `connection` start its services from now on. Does nothing in every other package.
///
/// # Errors
///
/// [`NotOffered`]. Nothing can be started then that is not running already.
pub async fn offer_services(connection: &Connection) -> Result<(), NotOffered> {
    if !appimage::is_one() {
        return Ok(());
    }
    let file = appimage::file().ok_or(NotOffered::NoFile)?;
    let runtime = runtime_folder().ok_or(NotOffered::NoRuntimeFolder)?;
    let services = runtime.join("dbus-1/services");
    offer(connection, &file, &own_folder(&runtime), &services).await
}

/// [`offer_services`] for the AppImage `file`, with the link in `own` and the services in `services`.
async fn offer(
    connection: &Connection,
    file: &Path,
    own: &Path,
    services: &Path,
) -> Result<(), NotOffered> {
    let link = own.join(LINK);
    let plain = |character: char| character.is_ascii_alphanumeric() || "/._-".contains(character);
    let program = link
        .to_str()
        .filter(|path| path.chars().all(plain))
        .ok_or(NotOffered::OddRuntimeFolder)?
        .to_owned();
    let bus = DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await?;
    let known = bus
        .list_activatable_names()
        .await
        .map_err(zbus::Error::from)?;
    let is_known = |name: &str| known.iter().any(|known| known.as_str() == name);

    // The runtime folder comes before all others, so ours would take the place of an installed one until the logout.
    if is_known(BUS_NAME) && !service_file(services, BUS_NAME).exists() {
        return Err(NotOffered::AnotherInstalled);
    }
    let (file, services) = (file.to_owned(), services.to_owned());
    let changed = tokio::task::spawn_blocking(move || write(&file, &link, &program, &services))
        .await
        .map_err(io::Error::other)??;
    if changed || SERVICES.iter().any(|(name, _)| !is_known(name)) {
        // dbus-daemon does not watch this folder, and dbus-broker reads it only then.
        bus.reload_config().await.map_err(zbus::Error::from)?;
    }
    Ok(())
}

fn service_file(services: &Path, name: &str) -> PathBuf {
    services.join(format!("{name}.service"))
}

/// Writes the link and the services; whether a service changed. Blocking.
fn write(file: &Path, link: &Path, program: &str, services: &Path) -> io::Result<bool> {
    if let Some(own) = link.parent() {
        make_private(own)?;
    }
    if fs::read_link(link).ok().as_deref() != Some(file) {
        replace(link, |new| symlink(file, new))?;
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(services)?;
    let mut changed = false;
    for (name, word) in SERVICES {
        let text = format!("[D-BUS Service]\nName={name}\nExec={program} {word}\n");
        let place = service_file(services, name);
        if fs::read(&place).ok().as_deref() != Some(text.as_bytes()) {
            replace(&place, |new| fs::write(new, &text))?;
            changed = true;
        }
    }
    Ok(changed)
}

/// Has `make` make something beside `place` and puts it there in one step.
fn replace(place: &Path, make: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    /// How often this program did it.
    static TIMES: AtomicU32 = AtomicU32::new(0);

    let mut name = place.as_os_str().to_owned();
    // Another one for whoever does this at the same time.
    let times = TIMES.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}.{times}", std::process::id()));
    let new = PathBuf::from(name);
    // What a program left that was ended by force, and had this number before.
    let _ = fs::remove_file(&new);
    let done = make(&new).and_then(|()| fs::rename(&new, place));
    if done.is_err() {
        let _ = fs::remove_file(&new);
    }
    done
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::MetadataExt as _;

    use asya_drive_test_bus::TestBus;

    use super::*;
    use crate::{Error, start_daemon};

    /// The bus, and where its services are.
    struct Session {
        bus: TestBus,
        own: PathBuf,
        services: PathBuf,
    }

    impl Session {
        fn new() -> Self {
            Self::on(TestBus::builder().start_or_fail())
        }

        fn on(bus: TestBus) -> Self {
            Self {
                own: own_folder(bus.runtime_dir()),
                services: bus.runtime_dir().join("services"),
                bus,
            }
        }

        async fn offer(&self, connection: &Connection, file: &str) -> Result<(), NotOffered> {
            offer(connection, Path::new(file), &self.own, &self.services).await
        }

        fn text(&self, name: &str) -> String {
            fs::read_to_string(service_file(&self.services, name)).unwrap()
        }
    }

    #[tokio::test]
    async fn the_bus_starts_the_appimage() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::NotRunning)
        ));
        // It stands for the AppImage: a program that ends at once with an error, which the bus tells.
        session.offer(&connection, "/bin/false").await.unwrap();
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::ActivationFailed(_))
        ));
        let program = session.own.join("program");
        for (name, word) in [
            (BUS_NAME, "--background-service"),
            ("io.github.dogusp.AsyaDrive.Mount", "--mount-service"),
        ] {
            assert_eq!(
                session.text(name),
                format!(
                    "[D-BUS Service]\nName={name}\nExec={} {word}\n",
                    program.display()
                )
            );
        }
        assert_eq!(fs::read_link(&program).unwrap(), Path::new("/bin/false"));
        assert_eq!(fs::metadata(&session.own).unwrap().mode() & 0o777, 0o700);
    }

    #[tokio::test]
    async fn a_file_that_was_moved_is_found_again() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        // The path goes into no service file, whatever is in it.
        let odd = "/home/ada/a \"b\" $c\n%d/Asya Drive.AppImage";
        session.offer(&connection, odd).await.unwrap();
        let before = session.text(BUS_NAME);
        assert!(!before.contains("ada"));
        session.offer(&connection, "/bin/false").await.unwrap();
        assert_eq!(session.text(BUS_NAME), before);
        assert_eq!(
            fs::read_link(session.own.join("program")).unwrap(),
            Path::new("/bin/false")
        );
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::ActivationFailed(_))
        ));
        // Nothing is left beside them.
        assert_eq!(fs::read_dir(&session.own).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&session.services).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn a_service_that_was_changed_is_written_again() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        session.offer(&connection, "/bin/false").await.unwrap();
        let right = session.text(BUS_NAME);
        fs::write(service_file(&session.services, BUS_NAME), "broken").unwrap();
        session.offer(&connection, "/bin/false").await.unwrap();
        assert_eq!(session.text(BUS_NAME), right);
    }

    /// An installed package keeps its daemon: ours would come before it until the logout.
    #[tokio::test]
    async fn an_installed_one_is_left_alone() {
        let bus = TestBus::builder()
            .activatable(BUS_NAME, "/bin/false")
            .start_or_fail();
        let mut session = Session::on(bus);
        // The bus's own folder stands for the system's.
        session.services = session.bus.runtime_dir().join("dbus-1/services");
        let connection = session.bus.connect().await.unwrap();
        let refused = session.offer(&connection, "/bin/true").await;
        assert!(
            matches!(refused, Err(NotOffered::AnotherInstalled)),
            "{refused:?}"
        );
        assert!(!session.services.exists());
        assert!(!session.own.exists());
    }

    #[tokio::test]
    async fn an_odd_runtime_folder_is_refused() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        for odd in ["a b", "a\"b", "a$b", "a\\b", "é"] {
            let own = session.bus.runtime_dir().join(odd);
            let refused = offer(&connection, Path::new("/a"), &own, &session.services).await;
            assert!(
                matches!(refused, Err(NotOffered::OddRuntimeFolder)),
                "{odd}: {refused:?}"
            );
            assert!(!own.exists());
        }
    }

    #[tokio::test]
    async fn every_other_package_offers_nothing() {
        if appimage::is_one() {
            return;
        }
        let bus = TestBus::builder().start_or_fail();
        let connection = bus.connect().await.unwrap();
        offer_services(&connection).await.unwrap();
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::NotRunning)
        ));
    }
}
