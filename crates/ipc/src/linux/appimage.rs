//! The AppImage on the session bus (ARCHITECTURE §9, "The AppImage"): how the bus starts its services though nothing is
//! installed.
//!
//! The bus reads the services of a session from the user's runtime folder too (`$XDG_RUNTIME_DIR/dbus-1/services`; dbus-daemon(1),
//! "transient services"). Who starts one of them puts both there first and has the bus read them: the window and the command line
//! before they start the daemon, and the daemon when it begins. From then on everything is as in an installed package: the window and the command
//! line have the bus start the daemon, and the daemon the program that mounts.
//!
//! Both services start a link beside the key of the handshake, which leads to the AppImage. So a file that was moved or replaced is
//! right again as soon as it is started, and no path of the user's has to be written in the quoting of a service file.
//!
//! That folder comes before all others, and it outlives the AppImage: it goes only at the last logout, and not even then
//! for a user whose programs stay (`loginctl enable-linger`). So the daemon takes the services away when it was told to quit, which
//! is also how `before-removal` ends it, and whoever finds a package installed takes them away in its favour.

use std::{
    ffi::OsString,
    fs, io,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, symlink},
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
    /// The files could not be written or removed, or a folder of theirs is not this user's alone.
    #[error("the services could not be changed in the folder for running programs")]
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

/// Makes `folder` for this user alone. One that is there has to be so already ([`look_at_private`]). Blocking.
pub(crate) fn make_private(folder: &Path) -> io::Result<()> {
    match fs::DirBuilder::new().mode(0o700).create(folder) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => look_at_private(folder),
        result => result,
    }
}

/// Fails unless `folder` is a real folder of this user that nobody else can use: what is in any other one, somebody else may
/// have put there. Blocking.
pub(crate) fn look_at_private(folder: &Path) -> io::Result<()> {
    // Not through a link.
    let facts = fs::symlink_metadata(folder)?;
    let why = if !facts.is_dir() {
        "is no folder"
    } else if facts.uid() != rustix::process::geteuid().as_raw() {
        "belongs to another user"
    } else if facts.mode() & 0o077 != 0 {
        "can be used by other users"
    } else {
        return Ok(());
    };
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        format!("{} {why}", folder.display()),
    ))
}

/// Where everything is.
#[derive(Debug, Clone)]
struct Places {
    /// The user's runtime folder.
    runtime: PathBuf,
    /// The folder with the link.
    own: PathBuf,
    /// The bus's services of this session.
    services: PathBuf,
    /// Where the packages have theirs.
    installed: Vec<PathBuf>,
}

impl Places {
    fn here() -> Result<Self, NotOffered> {
        let runtime = runtime_folder().ok_or(NotOffered::NoRuntimeFolder)?;
        Ok(Self {
            own: own_folder(&runtime),
            services: runtime.join("dbus-1/services"),
            installed: installed_services(|name| std::env::var_os(name)),
            runtime,
        })
    }
}

/// The folders with the services of what is installed, for the variables that `variable` gives (XDG Base Directory
/// Specification). Those of Flatpak and of the packages are among them even where the variables don't name them, as the bus may have
/// others than this program.
fn installed_services(variable: impl Fn(&str) -> Option<OsString>) -> Vec<PathBuf> {
    let folder = |name: &str| variable(name).map(PathBuf::from);
    let user = folder("XDG_DATA_HOME")
        .filter(|data| data.is_absolute())
        .or_else(|| folder("HOME").map(|home| home.join(".local/share")));
    let mut data = Vec::new();
    if let Some(user) = user {
        data.push(user.join("flatpak/exports/share"));
        data.push(user);
    }
    if let Some(folders) = variable("XDG_DATA_DIRS") {
        data.extend(std::env::split_paths(&folders));
    }
    data.extend(
        [
            "/var/lib/flatpak/exports/share",
            "/usr/local/share",
            "/usr/share",
        ]
        .map(PathBuf::from),
    );
    data.into_iter()
        .filter(|data| data.is_absolute())
        .map(|data| data.join("dbus-1/services"))
        .collect()
}

/// In the AppImage: has the bus of `connection` start its services from now on. Does nothing in every other package.
///
/// # Errors
///
/// [`NotOffered`]. Nothing of the AppImage can be started then that is not running already. With
/// [`NotOffered::AnotherInstalled`] services of ours that were there are gone, so that the bus starts the installed ones.
pub async fn offer_services(connection: &Connection) -> Result<(), NotOffered> {
    if !appimage::is_one() {
        return Ok(());
    }
    let file = appimage::file().ok_or(NotOffered::NoFile)?;
    offer(connection, &file, Places::here()?).await
}

/// In the AppImage: takes its services away again. The next program of it that needs them puts them back
/// ([`offer_services`]). Does nothing in every other package.
///
/// # Errors
///
/// [`NotOffered`], when something of them may still be there.
pub async fn withdraw_services(connection: &Connection) -> Result<(), NotOffered> {
    if !appimage::is_one() {
        return Ok(());
    }
    withdraw(connection, appimage::file(), Places::here()?).await
}

/// The bus's own object.
async fn bus_of(connection: &Connection) -> zbus::Result<DBusProxy<'_>> {
    DBusProxy::builder(connection)
        .cache_properties(CacheProperties::No)
        .build()
        .await
}

/// Has the bus read its services again: dbus-daemon does not watch this folder, and dbus-broker reads it only then.
async fn read_again(connection: &Connection) -> zbus::Result<()> {
    bus_of(connection).await?.reload_config().await?;
    Ok(())
}

/// [`offer_services`] for the AppImage `file`.
async fn offer(connection: &Connection, file: &Path, places: Places) -> Result<(), NotOffered> {
    let program = program_text(&places).ok_or(NotOffered::OddRuntimeFolder)?;
    let known = bus_of(connection)
        .await?
        .list_activatable_names()
        .await
        .map_err(zbus::Error::from)?;
    let is_known = |name: &str| known.iter().any(|known| known.as_str() == name);
    let known_bus_name = is_known(BUS_NAME);

    let file = file.to_owned();
    let done = tokio::task::spawn_blocking(move || {
        look_at_private(&places.runtime)?;
        // The runtime folder comes before all others, so ours would take the place of an installed one.
        let another = places
            .installed
            .iter()
            .any(|folder| service_file(folder, BUS_NAME).is_file())
            || (known_bus_name && !service_file(&places.services, BUS_NAME).exists());
        if another {
            remove(Some(&file), &places, &program).map(Done::Another)
        } else {
            write(&file, &places, &program).map(Done::Ours)
        }
    });
    match done.await.map_err(io::Error::other)?? {
        Done::Another(changed) => {
            if changed {
                read_again(connection).await?;
            }
            Err(NotOffered::AnotherInstalled)
        }
        Done::Ours(changed) => {
            if changed || SERVICES.iter().any(|(name, _)| !is_known(name)) {
                read_again(connection).await?;
            }
            Ok(())
        }
    }
}

/// What [`offer`] did, and whether a service changed.
enum Done {
    /// Another Asya Drive is installed, and ours is not there any more.
    Another(bool),
    /// Ours is there.
    Ours(bool),
}

/// [`withdraw_services`] for the AppImage `file`, when it is known.
async fn withdraw(
    connection: &Connection,
    file: Option<PathBuf>,
    places: Places,
) -> Result<(), NotOffered> {
    let program = program_text(&places).ok_or(NotOffered::OddRuntimeFolder)?;
    let changed = tokio::task::spawn_blocking(move || {
        look_at_private(&places.runtime)?;
        remove(file.as_deref(), &places, &program)
    });
    if changed.await.map_err(io::Error::other)?? {
        read_again(connection).await?;
    }
    Ok(())
}

/// The link as the services name it; `None` when it would have to be quoted there.
fn program_text(places: &Places) -> Option<String> {
    let plain = |character: char| character.is_ascii_alphanumeric() || "/._-".contains(character);
    places
        .own
        .join(LINK)
        .to_str()
        .filter(|path| path.chars().all(plain))
        .map(str::to_owned)
}

fn service_file(services: &Path, name: &str) -> PathBuf {
    services.join(format!("{name}.service"))
}

/// The service `name`, which starts `program` with `word`.
fn service_text(name: &str, program: &str, word: &str) -> String {
    format!("[D-BUS Service]\nName={name}\nExec={program} {word}\n")
}

/// Writes the link and the services; whether a service changed. Blocking.
fn write(file: &Path, places: &Places, program: &str) -> io::Result<bool> {
    make_private(&places.own)?;
    let link = places.own.join(LINK);
    if fs::read_link(&link).ok().as_deref() != Some(file) {
        replace(&link, |new| symlink(file, new))?;
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&places.services)?;
    let mut changed = false;
    for (name, word) in SERVICES {
        let text = service_text(name, program, word);
        let place = service_file(&places.services, name);
        if fs::read(&place).ok().as_deref() != Some(text.as_bytes()) {
            replace(&place, |new| fs::write(new, &text))?;
            changed = true;
        }
    }
    Ok(changed)
}

/// Removes the services that say what ours say, and the link when it leads to `file`; whether a service went. Everything else
/// stays as it is. Blocking.
fn remove(file: Option<&Path>, places: &Places, program: &str) -> io::Result<bool> {
    let mut changed = false;
    for (name, word) in SERVICES {
        let place = service_file(&places.services, name);
        if fs::read(&place).is_ok_and(|text| text == service_text(name, program, word).as_bytes()) {
            changed |= remove_file(&place)?;
        }
    }
    let link = places.own.join(LINK);
    if file.is_some() && fs::read_link(&link).ok().as_deref() == file {
        remove_file(&link)?;
    }
    Ok(changed)
}

/// Whether it was there. Another program may do the same at the same time.
fn remove_file(place: &Path) -> io::Result<bool> {
    match fs::remove_file(place) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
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
    use std::os::unix::fs::PermissionsExt as _;

    use asya_drive_test_bus::TestBus;

    use super::*;
    use crate::{Error, start_daemon};

    /// The bus, and where its services are.
    struct Session {
        bus: TestBus,
        places: Places,
    }

    impl Session {
        fn new() -> Self {
            Self::on(TestBus::builder().start_or_fail())
        }

        fn on(bus: TestBus) -> Self {
            let runtime = bus.runtime_dir().to_owned();
            Self {
                places: Places {
                    own: own_folder(&runtime),
                    services: runtime.join("services"),
                    installed: vec![runtime.join("installed")],
                    runtime,
                },
                bus,
            }
        }

        async fn offer(&self, connection: &Connection, file: &str) -> Result<(), NotOffered> {
            offer(connection, Path::new(file), self.places.clone()).await
        }

        async fn withdraw(&self, connection: &Connection, file: &str) {
            withdraw(connection, Some(file.into()), self.places.clone())
                .await
                .unwrap();
        }

        /// As a package does.
        fn install(&self) {
            let folder = &self.places.installed[0];
            fs::create_dir(folder).unwrap();
            fs::write(service_file(folder, BUS_NAME), "of the package").unwrap();
        }

        fn link(&self) -> Option<PathBuf> {
            fs::read_link(self.places.own.join(LINK)).ok()
        }

        fn text(&self, name: &str) -> String {
            fs::read_to_string(service_file(&self.places.services, name)).unwrap()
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
        let program = session.places.own.join("program");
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
        assert_eq!(
            fs::metadata(&session.places.own).unwrap().mode() & 0o777,
            0o700
        );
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
            fs::read_link(session.places.own.join("program")).unwrap(),
            Path::new("/bin/false")
        );
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::ActivationFailed(_))
        ));
        // Nothing is left beside them.
        assert_eq!(fs::read_dir(&session.places.own).unwrap().count(), 1);
        assert_eq!(fs::read_dir(&session.places.services).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn a_service_that_was_changed_is_written_again() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        session.offer(&connection, "/bin/false").await.unwrap();
        let right = session.text(BUS_NAME);
        fs::write(service_file(&session.places.services, BUS_NAME), "broken").unwrap();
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
        session.places.services = session.bus.runtime_dir().join("dbus-1/services");
        let connection = session.bus.connect().await.unwrap();
        let refused = session.offer(&connection, "/bin/true").await;
        assert!(
            matches!(refused, Err(NotOffered::AnotherInstalled)),
            "{refused:?}"
        );
        assert!(!session.places.services.exists());
        assert!(!session.places.own.exists());
    }

    /// A package that came while our services were there: they go, and the bus knows it.
    #[tokio::test]
    async fn one_that_was_installed_later_takes_our_place() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        session.offer(&connection, "/bin/false").await.unwrap();
        session.install();
        let refused = session.offer(&connection, "/bin/false").await;
        assert!(
            matches!(refused, Err(NotOffered::AnotherInstalled)),
            "{refused:?}"
        );
        assert_eq!(fs::read_dir(&session.places.services).unwrap().count(), 0);
        assert_eq!(session.link(), None);
        // The bus of this test does not read the package's folder.
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::NotRunning)
        ));
    }

    #[tokio::test]
    async fn what_was_offered_is_taken_away_and_offered_again() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        // Nothing there yet is no error.
        session.withdraw(&connection, "/bin/false").await;
        session.offer(&connection, "/bin/false").await.unwrap();
        session.withdraw(&connection, "/bin/false").await;
        assert_eq!(fs::read_dir(&session.places.services).unwrap().count(), 0);
        assert_eq!(session.link(), None);
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::NotRunning)
        ));
        session.offer(&connection, "/bin/false").await.unwrap();
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::ActivationFailed(_))
        ));
    }

    #[tokio::test]
    async fn only_what_is_ours_is_taken_away() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        session.offer(&connection, "/bin/false").await.unwrap();
        let theirs = "[D-BUS Service]\nName=another\nExec=/bin/true\n";
        fs::write(service_file(&session.places.services, BUS_NAME), theirs).unwrap();
        // The link leads to another file by now.
        session.withdraw(&connection, "/home/ada/old").await;
        assert_eq!(session.text(BUS_NAME), theirs);
        assert_eq!(fs::read_dir(&session.places.services).unwrap().count(), 1);
        assert_eq!(session.link().as_deref(), Some(Path::new("/bin/false")));
    }

    #[test]
    fn only_a_real_folder_of_this_user_alone_is_private() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path().join("own");
        make_private(&own).unwrap();
        assert_eq!(fs::metadata(&own).unwrap().mode() & 0o777, 0o700);
        make_private(&own).unwrap();
        for mode in [0o710, 0o701, 0o750, 0o777, 0o1777] {
            fs::set_permissions(&own, fs::Permissions::from_mode(mode)).unwrap();
            let refused = make_private(&own).unwrap_err();
            assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied, "{mode:o}");
        }
        fs::set_permissions(&own, fs::Permissions::from_mode(0o700)).unwrap();

        let link = folder.path().join("link");
        symlink(&own, &link).unwrap();
        assert!(make_private(&link).is_err());
        let file = folder.path().join("file");
        fs::write(&file, "").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        assert!(make_private(&file).is_err());
        assert!(look_at_private(&folder.path().join("none")).is_err());
        // Another user's: root's, unless root runs this.
        if !rustix::process::geteuid().is_root() {
            assert!(look_at_private(Path::new("/")).is_err());
        }
    }

    /// Neither in a runtime folder that others can use, nor beside a link in the place of our folder.
    #[tokio::test]
    async fn nothing_is_written_where_others_can_write() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        symlink(elsewhere.path(), &session.places.own).unwrap();
        let refused = session.offer(&connection, "/bin/false").await;
        assert!(matches!(refused, Err(NotOffered::Files(_))), "{refused:?}");
        assert_eq!(fs::read_dir(elsewhere.path()).unwrap().count(), 0);
        fs::remove_file(&session.places.own).unwrap();

        let runtime = session.bus.runtime_dir();
        fs::set_permissions(runtime, fs::Permissions::from_mode(0o770)).unwrap();
        let refused = session.offer(&connection, "/bin/false").await;
        assert!(matches!(refused, Err(NotOffered::Files(_))), "{refused:?}");
        assert!(!session.places.own.exists());
        assert_eq!(fs::read_dir(&session.places.services).unwrap().count(), 0);
    }

    #[test]
    fn the_packages_are_looked_for_where_the_bus_finds_them() {
        let of = |variables: &'static [(&str, &str)]| {
            installed_services(|name| {
                let found = variables.iter().find(|(variable, _)| *variable == name);
                found.map(|(_, value)| OsString::from(value))
            })
        };
        let usual = [
            "/var/lib/flatpak/exports/share/dbus-1/services",
            "/usr/local/share/dbus-1/services",
            "/usr/share/dbus-1/services",
        ]
        .map(PathBuf::from);
        assert_eq!(of(&[]), usual);
        let mut all = vec![
            PathBuf::from("/home/ada/.local/share/flatpak/exports/share/dbus-1/services"),
            PathBuf::from("/home/ada/.local/share/dbus-1/services"),
            PathBuf::from("/opt/share/dbus-1/services"),
        ];
        all.extend(usual);
        assert_eq!(
            of(&[
                ("HOME", "/home/ada"),
                ("XDG_DATA_HOME", "not/absolute"),
                ("XDG_DATA_DIRS", "/opt/share:here")
            ]),
            all
        );
        assert_eq!(
            of(&[("HOME", "/home/ada"), ("XDG_DATA_HOME", "/data")])[1],
            Path::new("/data/dbus-1/services")
        );
    }

    #[tokio::test]
    async fn an_odd_runtime_folder_is_refused() {
        let session = Session::new();
        let connection = session.bus.connect().await.unwrap();
        for odd in ["a b", "a\"b", "a$b", "a\\b", "é"] {
            let own = session.bus.runtime_dir().join(odd);
            let places = Places {
                own: own.clone(),
                ..session.places.clone()
            };
            let refused = offer(&connection, Path::new("/a"), places).await;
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
        withdraw_services(&connection).await.unwrap();
        assert!(matches!(
            start_daemon(&connection).await,
            Err(Error::NotRunning)
        ));
    }
}
