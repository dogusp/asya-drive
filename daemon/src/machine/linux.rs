//! Linux: `/proc`, the environment and the user's systemd.

use std::{
    ffi::{OsStr, OsString},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use asya_drive_core::{Desktop, DesktopFiles, Machine, OnDemand};
use asya_drive_desktop::{FileManager, Surroundings, system::System};
use asya_drive_local::{Disks, Places, Sandbox};
use asya_drive_log::chain;
use tracing::debug;
use zbus::{
    Connection, OwnedVariant, Proxy,
    proxy::{CacheProperties, MethodFlags},
};

use super::{Here, device};

/// How long the user's systemd may take to tell its environment. It answers from memory; without
/// an answer the daemon's own `PATH` is all that is known.
const SYSTEMD_TIMEOUT: Duration = Duration::from_secs(2);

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

    /// The machine the core works with, reached over `session`, the session bus. Its desktop is absent, and files
    /// on demand are too: whoever runs the daemon says what of it may be used.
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
            on_demand: OnDemand::none(),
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
    use std::path::Path;

    use asya_drive_test_bus::{Answer, FakeSystemd, FakeUnit, TestBus};

    use super::{super::NAMELESS, *};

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
