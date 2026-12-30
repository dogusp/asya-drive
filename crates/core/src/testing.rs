//! What the tests of this crate do in each system's own way.
#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use std::path::Path;

use asya_drive_secrets::SecretStore;

/// The session a core of a test runs in: on Linux a bus of its own, where nobody keeps passwords; on the other
/// systems nothing but a password store in memory.
pub(crate) struct Session {
    #[cfg(target_os = "linux")]
    bus: asya_drive_test_bus::TestBus,
    #[cfg(not(target_os = "linux"))]
    passwords: asya_drive_secrets::InMemory,
}

#[cfg(target_os = "linux")]
impl Session {
    pub(crate) fn start() -> Self {
        Self {
            bus: asya_drive_test_bus::TestBus::builder().start_or_fail(),
        }
    }

    pub(crate) async fn connect(&self) -> zbus::Connection {
        self.bus.connect().await.unwrap()
    }

    pub(crate) async fn store(&self) -> SecretStore {
        SecretStore::new(self.connect().await)
    }

    /// Starting at login, where nobody answers.
    pub(crate) async fn autostart(&self) -> asya_drive_desktop::autostart::Autostart {
        // The Flatpak's way asks nothing of systemd.
        let surroundings = asya_drive_desktop::Surroundings::Flatpak;
        asya_drive_desktop::autostart::Autostart::new(self.connect().await, surroundings)
    }

    /// A window whose program is `program`.
    pub(crate) async fn window(&self, program: &Path) -> asya_drive_desktop::window::Window {
        let surroundings = asya_drive_desktop::Surroundings::Native;
        asya_drive_desktop::window::Window::new(self.connect().await, program.into(), surroundings)
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    clippy::unused_self,
    reason = "Linux' waits for the bus"
)]
impl Session {
    pub(crate) fn start() -> Self {
        Self {
            passwords: asya_drive_secrets::InMemory::default(),
        }
    }

    pub(crate) async fn store(&self) -> SecretStore {
        self.passwords.store()
    }

    /// Starting at login, of a program that is not installed.
    pub(crate) async fn autostart(&self) -> asya_drive_desktop::autostart::Autostart {
        #[cfg(windows)]
        return asya_drive_desktop::autostart::Autostart::new(None);
        #[cfg(target_os = "macos")]
        return asya_drive_desktop::autostart::Autostart::new(None, "/nowhere".into());
    }

    /// A window whose program is `program`.
    pub(crate) async fn window(&self, program: &Path) -> asya_drive_desktop::window::Window {
        asya_drive_desktop::window::Window::new(program.into())
    }
}

/// `path`, a whole path as Unix writes one, as this system does.
pub(crate) fn place(path: &str) -> String {
    if cfg!(windows) && path.starts_with('/') {
        format!("C:{}", path.replace('/', r"\"))
    } else {
        path.to_owned()
    }
}

/// The path of what is there, free of links, as the path of a sync folder is written.
pub(crate) fn resolved(path: &Path) -> std::path::PathBuf {
    asya_drive_local::real_path(path).unwrap()
}

/// A folder where the system keeps temporary ones, by its whole path: the system may lead there through a link
/// or a short name.
pub(crate) fn temporary_folder() -> tempfile::TempDir {
    tempfile::tempdir_in(resolved(&std::env::temp_dir())).unwrap()
}

/// Makes a link at `at` to what is at `to`; where nothing is, one to a file.
pub(crate) fn link(to: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    if to.is_dir() {
        std::os::windows::fs::symlink_dir(to, at).unwrap();
    } else {
        std::os::windows::fs::symlink_file(to, at).unwrap();
    }
}

/// Makes a folder, and those above it, that nobody but the user can change, whatever the usual permissions are
/// here.
pub(crate) fn private_folder(path: &Path) {
    let mut folder = std::fs::DirBuilder::new();
    folder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut folder, 0o700);
    folder.create(path).unwrap();
}

/// Fails when anybody but the user may read what is at `path`, a file or a folder of ours.
pub(crate) fn assert_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let about = std::fs::metadata(path).unwrap();
        let expected = if about.is_dir() { 0o700 } else { 0o600 };
        assert_eq!(about.permissions().mode() & 0o7777, expected, "{path:?}");
    }
    #[cfg(windows)]
    {
        use std::os::windows::{fs::OpenOptionsExt as _, io::AsHandle as _};

        use asya_drive_portable::windows::{access, user};

        // `READ_CONTROL`, and `FILE_FLAG_BACKUP_SEMANTICS`, without which no folder opens.
        let item = std::fs::OpenOptions::new()
            .access_mode(0x0002_0000)
            .custom_flags(0x0200_0000)
            .open(path)
            .unwrap();
        let entries = access(item.as_handle()).unwrap().entries.unwrap();
        // The user, Windows itself, the administrators, and whoever makes a file for that file.
        let may = [&user().unwrap(), "S-1-5-18", "S-1-5-32-544", "S-1-3-0"];
        assert_ne!(entries.len(), 0, "{path:?}");
        for entry in entries {
            assert!(may.contains(&entry.who.as_str()), "{path:?}: {entry:?}");
        }
    }
}
