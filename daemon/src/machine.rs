//! This computer, as the sync folders need to know it: where the user's own places are, which are
//! never synced, where the trash is, what the computer is called in the names of conflict copies,
//! and the file manager.
//!
//! Everything read from the environment, `/proc` and systemd is read here, once, at start; the
//! core is given the result.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use asya_drive_core::{Desktop, DesktopFiles, Disks, Machine};
use asya_drive_desktop::{FileManager, Surroundings, system::System};
use asya_drive_local::{Places, Sandbox};
use asya_drive_log::chain;
use tracing::debug;
use zbus::{
    Connection, OwnedVariant, Proxy,
    proxy::{CacheProperties, MethodFlags},
};

/// How long the user's systemd may take to tell its environment. It answers from memory; without
/// an answer the daemon's own `PATH` is all that is known.
const SYSTEMD_TIMEOUT: Duration = Duration::from_secs(2);

/// The longest name of a computer in the name of a conflict copy: a label of a host name has at
/// most 63 characters.
const DEVICE_MAX: usize = 63;

/// The computer's name when it has none that can be used.
const NAMELESS: &str = "Linux";

/// What the daemon knows of the computer before it is on the bus.
#[derive(Debug, Clone)]
pub struct Here {
    /// The user's home folder.
    pub home: PathBuf,
    /// The environment variables that name folders (`XDG_CONFIG_HOME` and the like) and `PATH`.
    pub variables: HashMap<String, OsString>,
    /// The Flatpak the daemon runs in; `None` outside of one.
    pub sandbox: Option<Sandbox>,
    /// The computer's name in the names of conflict copies.
    pub device: String,
    /// Its whole host name.
    pub host: String,
    /// Where the kernel tells of the disks.
    pub disks: Disks,
    /// What a problem report says of it.
    pub system: System,
}

impl Here {
    /// The computer the daemon runs on. `None` when the user has no home folder.
    #[must_use]
    pub fn installed() -> Option<Self> {
        let host = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
        Some(Self {
            home: std::env::home_dir().filter(|home| home.is_absolute())?,
            variables: std::env::vars_os()
                .filter_map(|(name, value)| Some((name.into_string().ok()?, value)))
                .filter(|(name, _)| {
                    name == "PATH" || name.starts_with("XDG_") || name.starts_with("HOST_XDG_")
                })
                .collect(),
            sandbox: std::fs::read_to_string("/.flatpak-info")
                .ok()
                .and_then(|info| Sandbox::from_flatpak_info(&info)),
            device: device(&host),
            host: host.trim().to_owned(),
            disks: Disks::default(),
            system: System::detect(Surroundings::detect()),
        })
    }

    /// A made-up computer whose user has the home folder `home` and changed nothing.
    #[must_use]
    pub fn with_home(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
            variables: HashMap::new(),
            sandbox: None,
            device: NAMELESS.to_owned(),
            host: NAMELESS.to_owned(),
            disks: Disks::default(),
            system: System::default(),
        }
    }

    /// The machine the core works with, reached over `session`, the session bus. Its desktop is absent:
    /// whoever runs the daemon says what of it may be used.
    pub async fn machine(self, session: &Connection) -> Machine {
        let paths = login_path(
            self.variables.get("PATH").map(OsString::as_os_str),
            systemd_path(session).await.as_deref(),
        );
        let mut places = Places::new(&self.home, |name| self.folder(name), &paths);
        let data_home = self
            .folder("XDG_DATA_HOME")
            .map(PathBuf::from)
            // The XDG base directory rules: a relative path is ignored.
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| self.home.join(".local/share"));
        places.sandbox = self.sandbox;
        Machine {
            places,
            data_home,
            trash_at_top: true,
            device: self.device,
            host: self.host,
            files: Arc::new(DesktopFiles::new(FileManager::new(
                session.clone(),
                Surroundings::detect(),
            ))),
            disks: self.disks,
            desktop: Desktop::default(),
            system: self.system,
        }
    }

    /// The user's folder the variable `name` gives. In a Flatpak `XDG_*` name the app's own
    /// folders, and `HOST_XDG_*` the user's where they are not the usual ones.
    fn folder(&self, name: &str) -> Option<OsString> {
        if self.sandbox.is_some() {
            self.variables.get(&format!("HOST_{name}")).cloned()
        } else {
            self.variables.get(name).cloned()
        }
    }
}

/// The first label of the host name `name`, with only what a file name holds everywhere.
fn device(name: &str) -> String {
    let label: String = name
        .trim()
        .split('.')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|letter| letter.is_alphanumeric() || matches!(letter, '-' | '_'))
        .take(DEVICE_MAX)
        .collect();
    if label.is_empty() {
        NAMELESS.to_owned()
    } else {
        label
    }
}

/// The folders of both, for [`Places`]. A daemon started by systemd or the bus may have another
/// `PATH` than the user's programs, and a folder on either runs what is put into it.
fn login_path(own: Option<&OsStr>, systemd: Option<&str>) -> OsString {
    let mut paths = own.unwrap_or_default().to_owned();
    if let Some(more) = systemd {
        if !paths.is_empty() {
            paths.push(":");
        }
        paths.push(more);
    }
    paths
}

/// `PATH` in the environment of the user's systemd, which desktops give their own to at login.
/// `None` without systemd on the bus (it is never started for this) or an answer in time.
async fn systemd_path(session: &Connection) -> Option<String> {
    let asked = async {
        let properties = zbus::proxy::Builder::<Proxy<'static>>::new(session)
            .destination("org.freedesktop.systemd1")
            .path("/org/freedesktop/systemd1")
            .interface("org.freedesktop.DBus.Properties")
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        let value: Option<OwnedVariant> = properties
            .call_with_flags(
                "Get",
                MethodFlags::NO_AUTO_START,
                &("org.freedesktop.systemd1.Manager", "Environment"),
            )
            .await?;
        value.map(Vec::<String>::try_from).transpose()
    };
    match tokio::time::timeout(SYSTEMD_TIMEOUT, asked).await {
        Ok(Ok(variables)) => variables?
            .iter()
            .find_map(|variable| variable.strip_prefix("PATH=").map(str::to_owned)),
        Ok(Err(error)) => {
            debug!(error = %chain(&error), "systemd does not tell its environment");
            None
        }
        Err(_) => {
            debug!("systemd does not answer; its environment is not known");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use asya_drive_test_bus::{Answer, FakeSystemd, FakeUnit, TestBus};
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_computer_is_called_by_the_first_label_of_its_host_name() {
        for (host, name) in [
            ("laptop\n", "laptop"),
            ("work-pc.example.org\n", "work-pc"),
            ("", NAMELESS),
            (".example.org", NAMELESS),
            ("a/b\u{202e}:c d", "abcd"),
        ] {
            assert_eq!(device(host), name, "{host:?}");
        }
    }

    proptest! {
        #[test]
        fn any_host_name_gives_a_name_for_files(host in any::<String>()) {
            let name = device(&host);
            prop_assert!(!name.is_empty() && name.chars().count() <= DEVICE_MAX);
            prop_assert!(name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_'));
        }
    }

    #[test]
    fn both_paths_count() {
        assert_eq!(login_path(None, None), "");
        assert_eq!(login_path(Some(OsStr::new("/a")), None), "/a");
        assert_eq!(login_path(None, Some("/b")), "/b");
        assert_eq!(
            login_path(Some(OsStr::new("/a")), Some("/b:/c")),
            "/a:/b:/c"
        );
    }

    #[test]
    fn a_flatpak_uses_the_folders_of_the_user_not_its_own() {
        let mut here = Here::with_home(Path::new("/home/ada"));
        here.variables.insert(
            "XDG_DATA_HOME".to_owned(),
            "/home/ada/.var/app/x/data".into(),
        );
        here.sandbox = Some(Sandbox {
            app_id: "x".to_owned(),
            granted: Vec::new(),
        });
        assert_eq!(here.folder("XDG_DATA_HOME"), None);
        here.variables
            .insert("HOST_XDG_DATA_HOME".to_owned(), "/data".into());
        assert_eq!(here.folder("XDG_DATA_HOME"), Some("/data".into()));
    }

    #[tokio::test]
    async fn the_login_path_of_systemd_is_never_synced() {
        let bus = TestBus::builder().start_or_fail();
        let systemd = FakeSystemd::serve(&bus, Answer::Unit(FakeUnit::daemon("")))
            .await
            .unwrap();
        systemd.set_environment(["LANG=C", "PATH=/home/ada/tools:/usr/bin"]);
        let session = bus.connect().await.unwrap();
        let mut here = Here::with_home(Path::new("/home/ada"));
        here.variables.insert("PATH".to_owned(), "/opt/own".into());
        here.variables
            .insert("XDG_DATA_HOME".to_owned(), "/home/ada/data".into());
        let machine = here.machine(&session).await;
        for folder in ["/home/ada/tools", "/opt/own", "/usr/bin"] {
            assert!(
                machine.places.programs.contains(&PathBuf::from(folder)),
                "{folder}"
            );
        }
        assert_eq!(machine.data_home, Path::new("/home/ada/data"));
    }

    #[tokio::test]
    async fn without_systemd_its_own_path_is_used() {
        let bus = TestBus::builder().start_or_fail();
        let session = bus.connect().await.unwrap();
        let mut here = Here::with_home(Path::new("/home/ada"));
        here.variables.insert("PATH".to_owned(), "/opt/own".into());
        // A relative path is no place at all.
        here.variables
            .insert("XDG_DATA_HOME".to_owned(), "data".into());
        let machine = here.machine(&session).await;
        assert!(machine.places.programs.contains(&PathBuf::from("/opt/own")));
        assert_eq!(machine.data_home, Path::new("/home/ada/.local/share"));
        assert_eq!(machine.device, NAMELESS);
    }
}
