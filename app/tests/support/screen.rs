//! Where the tests that start the window show it: nowhere, or on the owner's desktop, as
//! `ASYA_DRIVE_TEST_SCREEN` says (`docs/DEVELOPMENT.md`, "A visible screen for the tests").
//!
//! - Not set, as in CI: Qt's `offscreen` platform.
//! - `visible`: a nested compositor (`kwin_wayland`), itself one window on the desktop, in which
//!   the test's windows open. One per test program, opened by the first window and shared by all
//!   the others, so tests that run at the same time never fill the desktop.
//! - Anything else, or `visible` where it cannot be had (no Wayland desktop, no `kwin_wayland`):
//!   an error that fails the test. Never a hidden run in its place.
//!
//! **What reaches what.** The nested compositor gets the desktop's socket as an argument and
//! nothing else of the session: its environment is empty but for folders of its own and a bus of
//! its own on which nothing can be started. A window under test gets the nested socket's full path
//! and no other display. So whatever a test types or clicks can only end in the nested display: the
//! test's programs know no other.
//!
//! **What a window under test is told**, hidden or visible. Its environment is made anew: what the
//! test itself set, a few variables it cannot run without ([`KEPT_VARIABLES`]), and a home, XDG
//! folders and a runtime folder of its own ([`Home`]). Everything else stays behind, known or not:
//! input methods, scaling, accessibility, fonts, themes, languages, the session's bus. The owner's
//! settings change no result, and nothing is written into the owner's folders. The system's fonts,
//! and Qt's plugins next to Qt itself, need no variable to be found.
//!
//! **How it ends.** A keeper (a shell, in a process group of its own) starts the compositor and
//! waits for the end of its standard input, a pipe only the test program holds. The kernel closes
//! it however that program ends: normally, by a panic, by Ctrl+C or by `SIGKILL`. Then the keeper
//! stops the compositor, by force after five seconds, and removes the folder with the sockets. It
//! needs nothing it wrote to disk for that, so it also ends when the disk is full.

#![allow(
    dead_code,
    reason = "each test program uses only some of this: most share one screen, the QML tests' \
              runner owns its own, and `tests/screen.rs` takes it apart"
)]

use std::{
    ffi::{OsStr, OsString},
    fmt::Write as _,
    fs,
    io::{self, Read as _, Write as _},
    os::unix::{
        ffi::OsStrExt as _,
        fs::{DirBuilderExt as _, PermissionsExt as _},
        net::UnixStream,
        process::CommandExt as _,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::OnceLock,
    time::{Duration, Instant},
};

/// The switch.
pub(crate) const VARIABLE: &str = "ASYA_DRIVE_TEST_SCREEN";

/// The size of the hidden screen (Qt's `offscreen` platform has one of 800×800), for the tests
/// that check how the window fits its screen.
pub(crate) const HIDDEN_SIZE: Size = Size {
    width: 800,
    height: 800,
};

/// How long the nested compositor may take to answer.
const PATIENCE: Duration = Duration::from_secs(30);

/// How often it is asked meanwhile.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// How much of the compositor's output an error quotes, in characters from its end.
const QUOTED_OUTPUT: usize = 4000;

/// The nested compositor and the program that gives it a bus of its own.
const COMPOSITOR: &str = "kwin_wayland";
const BUS_RUNNER: &str = "dbus-run-session";

/// The nested compositor's socket, in its own runtime folder.
const SOCKET: &str = "wayland-0";

/// All that a window under test takes from the environment the tests were started in. A list of
/// what may pass, not of what may not: a variable nobody thought of stays behind.
pub(crate) const KEPT_VARIABLES: [&str; 8] = [
    // Where programs are, and temporary files.
    "PATH",
    "TMPDIR",
    // A Qt that is not where the system's is: its libraries (cargo adds its own folders to the
    // first), its plugins and its QML modules.
    "LD_LIBRARY_PATH",
    "QT_PLUGIN_PATH",
    "QML_IMPORT_PATH",
    "QML2_IMPORT_PATH",
    // What a panic says, and where a coverage build writes.
    "RUST_BACKTRACE",
    "LLVM_PROFILE_FILE",
];

/// What names a display. A window under test has at most the one it is placed on, whatever the
/// test's own command says.
const DISPLAY_VARIABLES: [&str; 4] = ["DISPLAY", "WAYLAND_DISPLAY", "WAYLAND_SOCKET", "XAUTHORITY"];

/// The keeper. `$1` is the folder, the rest the compositor's command. The files `pid` and `ended`
/// (the exit status) in the folder only tell the test program how the compositor fares: the keeper
/// itself reads neither, as a full disk leaves them empty.
pub(crate) const KEEPER: &str = r#"
folder=$1
shift
# A command in the background gets no standard input unless it is told one.
exec 3<&0
"$@" </dev/null 3<&- &
compositor=$!
echo "$compositor" >"$folder/pid"
(
    read -r _ <&3
    kill -TERM "$compositor"
    tries=0
    while [ "$tries" -lt 50 ]; do
        sleep 0.1
        tries=$((tries + 1))
    done
    kill -KILL "$compositor"
) &
ender=$!
wait "$compositor"
status=$?
# Its number may belong to another process from here on.
kill "$ender"
echo "$status" >"$folder/ended"
read -r _ <&3
rm -rf -- "$folder"
"#;

/// Why the tests have no screen. Each fails the test.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Error {
    /// The switch has a value it does not know.
    #[error(
        "{VARIABLE} is {0:?}: set it to `visible` to show the tests' windows on this desktop, \
         or unset it to keep them hidden"
    )]
    UnknownValue(OsString),

    /// No `WAYLAND_DISPLAY`.
    #[error(
        "{VARIABLE}=visible needs a Wayland desktop, and WAYLAND_DISPLAY is not set: run the \
         tests in a terminal on the desktop, or unset {VARIABLE}"
    )]
    NoDisplay,

    /// `WAYLAND_DISPLAY` is a name, which stands in a folder nobody named.
    #[error("{VARIABLE}=visible: WAYLAND_DISPLAY is a name, but XDG_RUNTIME_DIR is not a folder")]
    NoRuntimeFolder,

    /// Nothing listens on the desktop's socket.
    #[error("{VARIABLE}=visible: no Wayland desktop answers at {}", .path.display())]
    NoDesktop {
        /// The socket.
        path: PathBuf,
        /// Why it could not be reached.
        source: io::Error,
    },

    /// A program the screen needs is not installed.
    #[error("{VARIABLE}=visible needs `{program}`, which is not on PATH: install {package}")]
    Missing {
        /// The program.
        program: &'static str,
        /// The packages that hold it.
        package: &'static str,
    },

    /// The nested compositor's folder, or the home of a window, could not be made.
    #[error("cannot write the test screen's files")]
    Files(#[source] io::Error),

    /// The keeper could not be started.
    #[error("cannot start the test screen")]
    Spawn(#[source] io::Error),

    /// The nested compositor ended at once, or never answered.
    #[error("the test screen did not open ({reason}); its output was: {output}")]
    NotStarted {
        /// What went wrong.
        reason: String,
        /// The end of what it wrote.
        output: String,
    },

    /// The nested compositor is gone, closed by hand or crashed.
    #[error("the test screen is gone (closed by hand, or it crashed); its output was: {output}")]
    Closed {
        /// The end of what it wrote.
        output: String,
    },
}

/// What the switch says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Setting {
    /// No display at all.
    Hidden,
    /// A window on the desktop.
    Visible,
}

impl Setting {
    /// Reads the switch's value; `None` when it is not set.
    pub(crate) fn from_value(value: Option<&OsStr>) -> Result<Self, Error> {
        match value {
            None => Ok(Self::Hidden),
            Some(value) if value == OsStr::new("visible") => Ok(Self::Visible),
            Some(value) => Err(Error::UnknownValue(value.to_os_string())),
        }
    }
}

/// A screen's size in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Size {
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// Where the windows under test open.
#[derive(Debug)]
pub(crate) enum Screen {
    /// Nowhere.
    Hidden,
    /// In a nested compositor on the desktop, until this is dropped.
    Visible(Nested),
}

impl Screen {
    /// The screen the switch asks for; a visible one of `size`.
    pub(crate) fn open(size: Size) -> Result<Self, Error> {
        match Setting::from_value(std::env::var_os(VARIABLE).as_deref())? {
            Setting::Hidden => Ok(Self::Hidden),
            Setting::Visible => {
                let desktop = desktop_socket(
                    std::env::var_os("WAYLAND_DISPLAY").as_deref(),
                    std::env::var_os("XDG_RUNTIME_DIR").as_deref(),
                )?;
                let path = std::env::var_os("PATH").unwrap_or_default();
                let compositor = find(
                    &path,
                    COMPOSITOR,
                    "`kwin` (Fedora) or `kwin-wayland` (Debian, Ubuntu)",
                )?;
                let bus_runner = find(&path, BUS_RUNNER, "`dbus-daemon`")?;
                let mut command = vec![compositor.into_os_string()];
                command.extend(kwin_arguments(&desktop, size));
                Nested::start(&bus_runner, &command, PATIENCE).map(Self::Visible)
            }
        }
    }

    /// Makes the window `command` starts open here, with nothing of the desktop's in its
    /// environment and folders of its own, which last as long as the [`Home`] returned. What the
    /// test set on `command` before stays, but for the display.
    pub(crate) fn place(&self, command: &mut Command) -> Result<Home, Error> {
        if let Self::Visible(nested) = self
            && nested.ended()
        {
            return Err(Error::Closed {
                output: nested.output(),
            });
        }
        let home = Home::make()?;
        isolate(command, &home);
        match self {
            Self::Hidden => {
                command.env("QT_QPA_PLATFORM", "offscreen");
            }
            Self::Visible(nested) => {
                command
                    .env("QT_QPA_PLATFORM", "wayland")
                    .env("WAYLAND_DISPLAY", nested.socket());
            }
        }
        Ok(home)
    }
}

/// The folders of one window under test. Dropping it removes them, so it is kept until the
/// window's program has ended.
#[derive(Debug)]
#[must_use = "dropping it removes the window's folders: keep it until the window has ended"]
pub(crate) struct Home {
    folder: tempfile::TempDir,
}

impl Home {
    fn make() -> Result<Self, Error> {
        let folder = tempfile::Builder::new()
            .prefix("asya-drive-test-home-")
            .tempdir()
            .map_err(Error::Files)?;
        let home = Self { folder };
        for path in [home.path(), home.runtime()] {
            private_folder(&path)?;
        }
        Ok(home)
    }

    /// `HOME`.
    pub(crate) fn path(&self) -> PathBuf {
        self.folder.path().join("home")
    }

    /// `XDG_RUNTIME_DIR`.
    fn runtime(&self) -> PathBuf {
        self.folder.path().join("runtime")
    }
}

/// Makes `path`, the user's alone.
fn private_folder(path: &Path) -> Result<(), Error> {
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .map_err(Error::Files)
}

/// Makes `command`'s environment anew: [`KEPT_VARIABLES`], the folders of `home`, a language that
/// is the same everywhere, no session bus, and over these what the test set on `command` itself
/// (as `TestBus::command` sets its bus and folders).
fn isolate(command: &mut Command, home: &Home) {
    let given: Vec<(OsString, Option<OsString>)> = command
        .get_envs()
        .map(|(name, value)| (name.to_os_string(), value.map(OsStr::to_os_string)))
        .collect();
    command.env_clear();
    for name in KEPT_VARIABLES {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let (folder, runtime) = (home.path(), home.runtime());
    // Said, not left out: without it a program looks for a bus in places of its own. The system's
    // bus is the computer's own as well.
    let no_bus = format!("unix:path={}", address_value(&runtime.join("no-bus")));
    command
        .env("LANG", "C.UTF-8")
        .env("XDG_CONFIG_HOME", folder.join(".config"))
        .env("XDG_CACHE_HOME", folder.join(".cache"))
        .env("XDG_DATA_HOME", folder.join(".local/share"))
        .env("XDG_STATE_HOME", folder.join(".local/state"))
        .env("XDG_RUNTIME_DIR", runtime)
        .env("HOME", folder)
        .env("DBUS_SYSTEM_BUS_ADDRESS", &no_bus)
        .env("DBUS_SESSION_BUS_ADDRESS", no_bus);
    for (name, value) in given {
        match value {
            Some(value) => command.env(name, value),
            None => command.env_remove(name),
        };
    }
    for name in DISPLAY_VARIABLES {
        command.env_remove(name);
    }
}

/// Makes the window `command` starts open on this test program's one screen ([`shared`]), with
/// nothing of the desktop's ([`Screen::place`]). The [`Home`] returned is kept until that program
/// has ended.
///
/// # Panics
///
/// When the screen cannot be opened or is gone: the test fails then, saying why.
#[track_caller]
pub(crate) fn place(command: &mut Command, size: Size) -> Home {
    match shared(size).place(command) {
        Ok(home) => home,
        Err(error) => panic!("{}", asya_drive_test_bus::report(&error)),
    }
}

/// This test program's one screen, which the first call opens, a visible one with `size`.
///
/// # Panics
///
/// When it cannot be opened: every test that asks for it fails then, saying why.
#[track_caller]
pub(crate) fn shared(size: Size) -> &'static Screen {
    // Never dropped, as no static is: the keeper sees this process end.
    static SCREEN: OnceLock<Result<Screen, String>> = OnceLock::new();
    let screen = SCREEN
        .get_or_init(|| Screen::open(size).map_err(|error| asya_drive_test_bus::report(&error)));
    match screen {
        Ok(screen) => screen,
        Err(reason) => panic!("{reason}"),
    }
}

/// The desktop's Wayland socket, from `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR` as libwayland
/// reads them (a full path, or a name in the runtime folder), once something listens there.
pub(crate) fn desktop_socket(
    display: Option<&OsStr>,
    runtime_folder: Option<&OsStr>,
) -> Result<PathBuf, Error> {
    let display = display
        .filter(|display| !display.is_empty())
        .map(Path::new)
        .ok_or(Error::NoDisplay)?;
    let path = if display.is_absolute() {
        display.to_path_buf()
    } else {
        runtime_folder
            .map(Path::new)
            .filter(|folder| folder.is_absolute())
            .ok_or(Error::NoRuntimeFolder)?
            .join(display)
    };
    match UnixStream::connect(&path) {
        Ok(_) => Ok(path),
        Err(source) => Err(Error::NoDesktop { path, source }),
    }
}

/// The executable file `program` in the folders of `path` (a `PATH`).
pub(crate) fn find(
    path: &OsStr,
    program: &'static str,
    package: &'static str,
) -> Result<PathBuf, Error> {
    std::env::split_paths(path)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(program))
        .find(|file| {
            fs::metadata(file)
                .is_ok_and(|found| found.is_file() && found.permissions().mode() & 0o111 != 0)
        })
        .ok_or(Error::Missing { program, package })
}

/// `kwin_wayland` as one window of `size` on the desktop at `desktop`. Without the lock screen, global
/// shortcuts and activities, which belong to a session, not to a test.
pub(crate) fn kwin_arguments(desktop: &Path, size: Size) -> Vec<OsString> {
    let (width, height) = (size.width.to_string(), size.height.to_string());
    let mut arguments: Vec<OsString> = vec!["--wayland-display".into(), desktop.into()];
    arguments.extend(
        [
            "--socket",
            SOCKET,
            "--width",
            &width,
            "--height",
            &height,
            "--no-lockscreen",
            "--no-global-shortcuts",
            "--no-kactivities",
        ]
        .map(OsString::from),
    );
    arguments
}

/// The compositor's settings (`kwinrc`): a window that asks for the focus gets it (the tests'
/// windows have no click of a user's to show for it), and a pointer in the corner opens nothing.
const KWIN_SETTINGS: &str = "[Windows]
FocusStealingPreventionLevel=0

[Effect-overview]
BorderActivate=9
";

/// A nested compositor. Dropping it stops the compositor and removes its folder.
#[derive(Debug)]
pub(crate) struct Nested {
    /// Holds the pipe whose end tells the keeper to finish.
    keeper: Child,
    /// Everything of the compositor's: its sockets, settings, bus and output. The keeper's to
    /// remove.
    folder: PathBuf,
}

impl Nested {
    /// Starts `compositor` (a command that serves Wayland at `$XDG_RUNTIME_DIR/wayland-0`) on a
    /// bus of its own through `bus_runner` (`dbus-run-session`), and waits until it answers.
    pub(crate) fn start(
        bus_runner: &Path,
        compositor: &[OsString],
        patience: Duration,
    ) -> Result<Self, Error> {
        let folder = tempfile::Builder::new()
            .prefix("asya-drive-test-screen-")
            .tempdir()
            .map_err(Error::Files)?;
        let runtime = folder.path().join("runtime");
        let home = folder.path().join("home");
        let settings = home.join(".config");
        for path in [&runtime, &home, &settings] {
            private_folder(path)?;
        }
        fs::write(settings.join("kwinrc"), KWIN_SETTINGS).map_err(Error::Files)?;
        let bus = folder.path().join("bus.conf");
        fs::write(&bus, bus_configuration(&folder.path().join("bus"))).map_err(Error::Files)?;
        let log = fs::File::create(folder.path().join("log")).map_err(Error::Files)?;

        let mut bus_option = OsString::from("--config-file=");
        bus_option.push(&bus);
        let keeper = Command::new(bus_runner)
            .arg(bus_option)
            .args(["--", "/bin/sh", "-c", KEEPER, "asya-drive-test-screen"])
            .arg(folder.path())
            .args(compositor)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("LANG", "C.UTF-8")
            .env("HOME", &home)
            .env("XDG_RUNTIME_DIR", &runtime)
            // Qt writes to the journal when it is not on a terminal; this belongs in the log.
            .env("QT_FORCE_STDERR_LOGGING", "1")
            // No crash dialog on the desktop: the test says what happened.
            .env("KDE_DEBUG", "1")
            .stdin(Stdio::piped())
            .stdout(log.try_clone().map_err(Error::Files)?)
            .stderr(log)
            // Ctrl+C in the terminal ends the test program; the keeper then ends the rest.
            .process_group(0)
            .spawn()
            .map_err(Error::Spawn)?;
        let mut nested = Self {
            keeper,
            folder: folder.keep(),
        };
        // An error drops `nested`, which ends and removes all of it.
        nested.wait_until_it_answers(patience)?;
        Ok(nested)
    }

    fn wait_until_it_answers(&mut self, patience: Duration) -> Result<(), Error> {
        let deadline = Instant::now() + patience;
        let reason = loop {
            if let Ok(status) = fs::read_to_string(self.folder.join("ended"))
                && !status.is_empty()
            {
                break format!("it exited with status {}", status.trim());
            }
            if let Ok(Some(status)) = self.keeper.try_wait() {
                break format!("`{BUS_RUNNER}` ended: {status}");
            }
            if answers(&self.socket()).unwrap_or(false) {
                return Ok(());
            }
            if Instant::now() >= deadline {
                break format!("it did not answer within {patience:?}");
            }
            std::thread::sleep(POLL_INTERVAL);
        };
        Err(Error::NotStarted {
            reason,
            output: self.output(),
        })
    }

    /// The full path of its socket: a program that has it needs no `XDG_RUNTIME_DIR` to find it.
    pub(crate) fn socket(&self) -> PathBuf {
        self.folder.join("runtime").join(SOCKET)
    }

    /// Everything it has on disk.
    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    /// The compositor's process.
    pub(crate) fn pid(&self) -> io::Result<u32> {
        fs::read_to_string(self.folder.join("pid"))?
            .trim()
            .parse()
            .map_err(io::Error::other)
    }

    /// Whether the compositor is gone although the test still needs it. Its socket tells too,
    /// where the keeper could not write that it ended.
    pub(crate) fn ended(&self) -> bool {
        self.folder.join("ended").exists() || UnixStream::connect(self.socket()).is_err()
    }

    /// The end of what the compositor wrote.
    fn output(&self) -> String {
        let log = fs::read(self.folder.join("log")).unwrap_or_default();
        let text = String::from_utf8_lossy(&log);
        let skipped = text.chars().count().saturating_sub(QUOTED_OUTPUT);
        text.chars().skip(skipped).collect()
    }
}

impl Drop for Nested {
    fn drop(&mut self) {
        // Closes the keeper's standard input first: that is what tells it to finish.
        let _ = self.keeper.wait();
        // Already gone, unless the keeper itself never ran.
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// Whether a compositor answers at `socket`: Wayland's smallest exchange, `wl_display.sync`
/// (object 1, request 0) for a callback of id 2, answered by that callback's `done` (event 0).
/// A socket alone proves nothing: `kwin_wayland` makes it before it has a display.
pub(crate) fn answers(socket: &Path) -> io::Result<bool> {
    const LENGTH: u32 = 12;
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(Duration::from_secs(1)))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    let mut request = Vec::new();
    for word in [1, LENGTH << 16, 2] {
        request.extend(u32::to_ne_bytes(word));
    }
    stream.write_all(&request)?;
    let mut answer = [0; 8];
    stream.read_exact(&mut answer)?;
    let mut done = Vec::new();
    for word in [2, LENGTH << 16] {
        done.extend(u32::to_ne_bytes(word));
    }
    Ok(answer == done[..])
}

/// A session bus at `socket` that can start no service, so the compositor finds nothing of the
/// desktop's on it and brings nothing up.
pub(crate) fn bus_configuration(socket: &Path) -> String {
    format!(
        r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
        address_value(socket)
    )
}

/// `path` as a value in a D-Bus address: every byte the specification does not list as plain is
/// written `%XX`, which also leaves nothing XML would read.
fn address_value(path: &Path) -> String {
    let mut value = String::new();
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"-_/.".contains(&byte) {
            value.push(char::from(byte));
        } else {
            let _ = write!(value, "%{byte:02x}");
        }
    }
    value
}
