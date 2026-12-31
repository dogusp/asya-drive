//! What the core's tests do in each system's own way. On Linux a core runs on a bus of its own with a real GNOME
//! Keyring; on Windows and a Mac there is no bus, and its passwords are in memory, never in the user's store.

use std::{
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
};

use asya_drive_secrets::SecretStore;

use super::World;

#[cfg(target_os = "linux")]
pub use asya_drive_test_bus::{
    TestBus,
    keyring::{KeyringState, TestKeyring},
};

/// How the password store is when the test begins. The others Linux has need a dialog.
#[cfg(not(target_os = "linux"))]
#[derive(Debug, Clone, Copy)]
pub enum KeyringState {
    Unlocked,
}

/// Where a core of a test keeps its sign-ins, and what else it finds of a session.
pub struct Session {
    #[cfg(target_os = "linux")]
    pub bus: TestBus,
    #[cfg(target_os = "linux")]
    pub keyring: Option<TestKeyring>,
    #[cfg(not(target_os = "linux"))]
    passwords: asya_drive_secrets::InMemory,
}

#[cfg(target_os = "linux")]
impl Session {
    pub async fn new(state: Option<KeyringState>) -> Self {
        let bus = TestBus::builder().start_or_fail();
        let keyring = match state {
            Some(state) => Some(TestKeyring::start_or_fail(&bus, state).await),
            None => None,
        };
        Self { bus, keyring }
    }

    pub async fn store(&self) -> SecretStore {
        SecretStore::new(self.bus.connect().await.unwrap())
    }
}

#[cfg(not(target_os = "linux"))]
#[allow(
    clippy::unused_async,
    clippy::unused_async_trait_impl,
    reason = "Linux' waits for the bus"
)]
impl Session {
    pub async fn new(_state: Option<KeyringState>) -> Self {
        Self {
            passwords: asya_drive_secrets::InMemory::default(),
        }
    }

    pub async fn store(&self) -> SecretStore {
        self.passwords.store()
    }
}

/// The label and the text of every sign-in that is stored, by account id.
#[cfg(target_os = "linux")]
pub async fn stored_sign_ins(world: &World) -> HashMap<String, (String, String)> {
    let keyring = world.keyring();
    let (unlocked, locked) = keyring
        .search(&HashMap::from([("application", "asya-drive")]))
        .await
        .unwrap();
    assert!(locked.is_empty(), "the test keyring is unlocked");
    let mut found = HashMap::new();
    for item in unlocked {
        // An item deleted between the search and these reads is gone: skip it.
        let (Ok(attributes), Ok(label), Ok(secret)) = (
            keyring.attributes(&item).await,
            keyring.label(&item).await,
            keyring.secret(&item).await,
        ) else {
            continue;
        };
        found.insert(
            attributes["account"].clone(),
            (label, String::from_utf8(secret).unwrap()),
        );
    }
    found
}

/// The label and the text of every sign-in that is stored, by account id.
#[cfg(not(target_os = "linux"))]
#[allow(clippy::unused_async, reason = "Linux' waits for the bus")]
pub async fn stored_sign_ins(world: &World) -> HashMap<String, (String, String)> {
    world.session.passwords.sign_ins()
}

/// Makes a folder that nobody but the user can change, whatever the usual permissions are here.
pub fn private_folder(path: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut std::fs::DirBuilder::new(), 0o700)
        .create(path)
        .unwrap();
    #[cfg(windows)]
    std::fs::create_dir(path).unwrap();
}

/// Makes a link at `at` to what is at `to`; where nothing is, one to a file.
pub fn link(to: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    if to.is_dir() {
        std::os::windows::fs::symlink_dir(to, at).unwrap();
    } else {
        std::os::windows::fs::symlink_file(to, at).unwrap();
    }
}

/// The path of what is there, free of links, as the path of a sync folder is written.
pub fn resolved(path: &Path) -> PathBuf {
    asya_drive_local::real_path(path).unwrap()
}

/// Where the open file is.
pub fn path_of(file: &File) -> PathBuf {
    #[cfg(target_os = "linux")]
    {
        let number = std::os::fd::AsRawFd::as_raw_fd(file);
        std::fs::read_link(format!("/proc/self/fd/{number}")).unwrap()
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStringExt as _;

        let path = rustix::fs::getpath(file).unwrap();
        std::ffi::OsString::from_vec(path.into_bytes()).into()
    }
    #[cfg(windows)]
    {
        let path = asya_drive_portable::windows::path_of(file).unwrap();
        asya_drive_portable::windows::plain(&path).unwrap_or(path)
    }
}

/// Lets nobody read what is in the file, or lets the user again.
pub fn let_read(file: &Path, may: bool) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let mode = if may { 0o600 } else { 0o000 };
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(windows)]
    {
        // Everybody, by the number that is the same in every language.
        let what: &[&str] = if may {
            &["/remove:d", "*S-1-1-0"]
        } else {
            &["/deny", "*S-1-1-0:(RD)"]
        };
        let done = std::process::Command::new("icacls")
            .arg(file)
            .args(what)
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
}

/// Until this is dropped, every write of the account file is refused; the open databases go on.
///
/// On Linux and a Mac a link is in place of the state folder, and the daemon follows none. Both changes are one
/// step for the daemon, which makes a state folder that is not there. Windows moves no folder in which something is
/// open: there a program has the file open that lets nobody replace it.
#[cfg(unix)]
pub struct Unwritable {
    folder: PathBuf,
    /// Where the state folder is meanwhile.
    pub moved: PathBuf,
}

#[cfg(unix)]
impl Unwritable {
    pub fn new(world: &World) -> Self {
        let folder = world.state_folder();
        let moved = folder.with_file_name("moved");
        link(&moved, &moved);
        exchange(&folder, &moved);
        Self { folder, moved }
    }
}

#[cfg(unix)]
impl Drop for Unwritable {
    fn drop(&mut self) {
        exchange(&self.folder, &self.moved);
        std::fs::remove_file(&self.moved).unwrap();
    }
}

/// What the two names stand for changes places, in one step.
#[cfg(unix)]
fn exchange(one: &Path, other: &Path) {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, one, CWD, other, RenameFlags::EXCHANGE).unwrap();
}

/// Until this is dropped, every write of the account file is refused; the open databases go on.
#[cfg(windows)]
pub struct Unwritable(#[allow(dead_code, reason = "it is open")] File);

#[cfg(windows)]
impl Unwritable {
    pub fn new(world: &World) -> Self {
        use std::os::windows::fs::OpenOptionsExt as _;
        /// `ERROR_SHARING_VIOLATION`.
        const IN_USE: i32 = 32;
        let until = std::time::Instant::now() + super::WAIT;
        // The core may have just written it, and a scanner for viruses may look at it: neither for long.
        let file = loop {
            // `FILE_SHARE_READ` alone.
            let mut alone = std::fs::OpenOptions::new();
            match alone.read(true).share_mode(1).open(world.account_file()) {
                Err(error)
                    if error.raw_os_error() == Some(IN_USE)
                        && std::time::Instant::now() < until =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                file => break file,
            }
        };
        Self(file.unwrap())
    }
}
