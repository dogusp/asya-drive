//! The tests' own screen (`support/screen.rs`): what `ASYA_DRIVE_TEST_SCREEN` may say, that a
//! visible screen that cannot be had is an error and never a hidden one, that nothing of the
//! desktop's reaches a window under test and every test uses the helper that sees to it, and that
//! the nested compositor, its sockets and its folder are gone however the test program ends, with a
//! full disk too.
//!
//! None of these tests needs a display or opens one: a program that only answers Wayland's
//! smallest question, this one started again, plays the compositor.

#![cfg(target_os = "linux")] // The window on a display of the test's own.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]
#![allow(
    clippy::print_stdout,
    reason = "the two programs this one plays talk to their test through standard output"
)]

#[path = "support/screen.rs"]
mod screen;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::{OsStr, OsString},
    io::{BufRead as _, BufReader, Read as _, Write as _},
    os::unix::{fs::PermissionsExt as _, net::UnixListener},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use screen::{Error, Nested, Screen, Setting, Size};

/// Set for the program that plays the compositor.
const FAKE: &str = "ASYA_DRIVE_TEST_SCREEN_FAKE_COMPOSITOR";

/// Set for the program that opens a screen and is killed with it open.
const HOLDER: &str = "ASYA_DRIVE_TEST_SCREEN_HOLDER";

/// Set for the program that places a window and has it tell its environment: the file to write.
const TELLER: &str = "ASYA_DRIVE_TEST_SCREEN_TELLER";

/// With [`TELLER`]: the window is on a nested display, not hidden.
const TELLER_VISIBLE: &str = "ASYA_DRIVE_TEST_SCREEN_TELLER_VISIBLE";

/// How [`HOLDER`] says where its screen is.
const FOLDER_LINE: &str = "the screen's folder: ";

const TIMEOUT: Duration = Duration::from_secs(30);

fn bus_runner() -> PathBuf {
    screen::find(
        &std::env::var_os("PATH").unwrap(),
        "dbus-run-session",
        "`dbus-daemon`",
    )
    .unwrap()
}

/// This program as the compositor ([`plays_the_compositor`]).
fn fake_compositor() -> Vec<OsString> {
    vec![
        "env".into(),
        format!("{FAKE}=1").into(),
        std::env::current_exe().unwrap().into(),
        "--exact".into(),
        "plays_the_compositor".into(),
        "--nocapture".into(),
    ]
}

fn shell(script: &str) -> Vec<OsString> {
    ["/bin/sh", "-c", script].map(OsString::from).to_vec()
}

fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn runs(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).exists()
}

/// Answers every `wl_display.sync` on the socket a compositor would serve. Not a test of its own:
/// without [`FAKE`] it does nothing.
#[test]
fn plays_the_compositor() {
    if std::env::var_os(FAKE).is_none() {
        return;
    }
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap());
    // What this process was given of the desktop: nothing.
    for variable in ["WAYLAND_DISPLAY", "DISPLAY", "XDG_CURRENT_DESKTOP"] {
        assert!(std::env::var_os(variable).is_none(), "{variable}");
    }
    let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap();
    assert!(
        bus.contains("asya-drive-test-screen-"),
        "not a bus of its own: {bus}"
    );
    println!("the fake compositor listens");
    let listener = UnixListener::bind(runtime.join("wayland-0")).unwrap();
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let mut request = [0; 12];
        // A connection that says nothing is only looking whether anybody is there.
        if stream.read_exact(&mut request).is_ok() {
            let answer: Vec<u8> = [2, 12 << 16, 1]
                .into_iter()
                .flat_map(u32::to_ne_bytes)
                .collect();
            let _ = stream.write_all(&answer);
        }
    }
}

/// Opens a screen, says where it is and waits to be killed. Not a test of its own: without
/// [`HOLDER`] it does nothing.
#[test]
fn holds_a_screen_until_it_is_killed() {
    if std::env::var_os(HOLDER).is_none() {
        return;
    }
    let nested = Nested::start(&bus_runner(), &fake_compositor(), TIMEOUT).unwrap();
    println!("{FOLDER_LINE}{}", nested.folder().display());
    std::thread::sleep(TIMEOUT);
}

/// Places a window, for which `env` stands in, and writes the environment it got to the file
/// [`TELLER`] names. Not a test of its own: without that it does nothing.
#[test]
fn tells_a_windows_environment() {
    let Some(file) = std::env::var_os(TELLER) else {
        return;
    };
    let screen = if std::env::var_os(TELLER_VISIBLE).is_some() {
        Screen::Visible(Nested::start(&bus_runner(), &fake_compositor(), TIMEOUT).unwrap())
    } else {
        Screen::Hidden
    };
    let mut window = Command::new("env");
    window
        .arg("--null")
        .stdout(std::fs::File::create(file).unwrap());
    let home = screen.place(&mut window).unwrap();
    assert!(window.status().unwrap().success());
    let folder = home.path();
    assert!(folder.is_dir());
    drop(home);
    assert!(!folder.exists());
}

#[test]
fn the_switch_is_unset_or_visible_and_nothing_else() {
    assert_eq!(Setting::from_value(None).unwrap(), Setting::Hidden);
    assert_eq!(
        Setting::from_value(Some(OsStr::new("visible"))).unwrap(),
        Setting::Visible
    );
    for value in ["", "Visible", "visible ", "hidden", "offscreen", "0", "1"] {
        let error = Setting::from_value(Some(OsStr::new(value))).unwrap_err();
        assert!(matches!(&error, Error::UnknownValue(given) if given == value));
        let text = error.to_string();
        assert!(text.contains(screen::VARIABLE), "{text}");
        assert!(text.contains(&format!("{value:?}")), "{text}");
    }
}

#[test]
fn the_desktops_socket_is_found_as_libwayland_finds_it() {
    let runtime = tempfile::tempdir().unwrap();
    let socket = runtime.path().join("wayland-7");
    let _listener = UnixListener::bind(&socket).unwrap();
    // A name is in the runtime folder; a full path needs none.
    let found = screen::desktop_socket(
        Some(OsStr::new("wayland-7")),
        Some(runtime.path().as_os_str()),
    );
    assert_eq!(found.unwrap(), socket);
    let found = screen::desktop_socket(Some(socket.as_os_str()), None);
    assert_eq!(found.unwrap(), socket);
}

#[test]
fn a_visible_screen_without_a_desktop_is_an_error() {
    let runtime = tempfile::tempdir().unwrap();
    let folder = Some(runtime.path().as_os_str());
    for display in [None, Some(OsStr::new(""))] {
        let error = screen::desktop_socket(display, folder).unwrap_err();
        assert!(matches!(error, Error::NoDisplay), "{error:?}");
    }
    for folder in [None, Some(OsStr::new("")), Some(OsStr::new("relative"))] {
        let error = screen::desktop_socket(Some(OsStr::new("wayland-0")), folder).unwrap_err();
        assert!(matches!(error, Error::NoRuntimeFolder), "{error:?}");
    }
    // No such socket, and one whose compositor is gone.
    let missing = screen::desktop_socket(Some(OsStr::new("wayland-0")), folder).unwrap_err();
    assert!(matches!(missing, Error::NoDesktop { .. }), "{missing:?}");
    let socket = runtime.path().join("wayland-1");
    drop(UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    // A program that another test starts in this moment has the listener too, until it runs.
    let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let dead = loop {
        match screen::desktop_socket(Some(OsStr::new("wayland-1")), folder) {
            Err(dead) => break dead,
            Ok(_) => assert!(std::time::Instant::now() < until, "somebody listens"),
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    assert!(matches!(&dead, Error::NoDesktop { path, .. } if *path == socket));
    assert!(dead.to_string().contains("wayland-1"), "{dead}");
}

#[test]
fn a_missing_compositor_is_an_error_naming_its_package() {
    let (first, second) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let path = std::env::join_paths([first.path(), second.path()]).unwrap();
    // A file nobody may run is not the program, nor is a folder of its name.
    std::fs::write(first.path().join("kwin_wayland"), "").unwrap();
    let error = screen::find(&path, "kwin_wayland", "`kwin`").unwrap_err();
    assert!(matches!(error, Error::Missing { .. }), "{error:?}");
    let text = error.to_string();
    assert!(text.contains("`kwin_wayland`"), "{text}");
    assert!(text.contains("install `kwin`"), "{text}");
    std::fs::create_dir(second.path().join("dbus-run-session")).unwrap();
    assert!(screen::find(&path, "dbus-run-session", "`dbus-daemon`").is_err());

    let program = second.path().join("kwin_wayland");
    std::fs::write(&program, "").unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let found = screen::find(&path, "kwin_wayland", "`kwin`").unwrap();
    assert_eq!(found, program);
}

#[test]
fn the_compositor_is_a_window_on_the_desktop() {
    let size = Size {
        width: 1280,
        height: 720,
    };
    let arguments = screen::kwin_arguments(Path::new("/run/user/1000/wayland-1"), size);
    let after = |option: &str| {
        let at = arguments.iter().position(|argument| argument == option);
        arguments[at.unwrap() + 1].to_str().unwrap()
    };
    assert_eq!(after("--wayland-display"), "/run/user/1000/wayland-1");
    assert_eq!(after("--socket"), "wayland-0");
    assert_eq!(after("--width"), "1280");
    assert_eq!(after("--height"), "720");
    assert!(!arguments.iter().any(|argument| argument == "--virtual"));
}

/// What `command` changes in its environment: a value set, or `None` for one removed.
fn changes(command: &Command) -> HashMap<&OsStr, Option<&OsStr>> {
    command.get_envs().collect()
}

/// What a desktop sets, or its user, that would change what a window does or lead it back there.
const OF_THE_DESKTOP: [&str; 51] = [
    // Displays and the session.
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "WAYLAND_SOCKET",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "DBUS_SYSTEM_BUS_ADDRESS",
    "DESKTOP_SESSION",
    "DESKTOP_STARTUP_ID",
    "JOURNAL_STREAM",
    "KDE_FULL_SESSION",
    "KDE_SESSION_VERSION",
    "SESSION_MANAGER",
    "XDG_ACTIVATION_TOKEN",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_DESKTOP",
    "XDG_SESSION_TYPE",
    // Its user's folders and settings.
    "HOME",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_DIRS",
    "XDG_CONFIG_HOME",
    "XDG_DATA_DIRS",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
    // Input.
    "GTK_IM_MODULE",
    "QT_IM_MODULE",
    "QT_IM_MODULES",
    "XKB_DEFAULT_LAYOUT",
    "XMODIFIERS",
    // Scaling.
    "GDK_SCALE",
    "QT_AUTO_SCREEN_SCALE_FACTOR",
    "QT_ENABLE_HIGHDPI_SCALING",
    "QT_FONT_DPI",
    "QT_SCALE_FACTOR",
    "QT_SCALE_FACTOR_ROUNDING_POLICY",
    "QT_SCREEN_SCALE_FACTORS",
    // Accessibility.
    "AT_SPI_BUS_ADDRESS",
    "QT_ACCESSIBILITY",
    "QT_LINUX_ACCESSIBILITY_ALWAYS_ON",
    // Fonts, language and looks.
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
    "LANGUAGE",
    "LC_ALL",
    "LC_TIME",
    "QT_QPA_PLATFORMTHEME",
    "QT_QUICK_BACKEND",
    "QT_QUICK_CONTROLS_STYLE",
    "QT_STYLE_OVERRIDE",
    "QT_WAYLAND_DECORATION",
    "QT_WAYLAND_RECONNECT",
    // One that nobody thought of.
    "QT_A_VARIABLE_OF_NEXT_YEAR",
];

/// A window's whole environment, read from a real process started where every variable of
/// [`OF_THE_DESKTOP`] is set: nothing but what it needs, all of its folders its own, and what
/// finds a Qt in an unusual place.
#[test]
fn nothing_of_the_desktop_reaches_a_window() {
    const MARK: &str = "/of-the-desktop";
    for visible in [false, true] {
        let file = tempfile::NamedTempFile::new().unwrap();
        let mut teller = Command::new(std::env::current_exe().unwrap());
        teller.args(["--exact", "tells_a_windows_environment"]);
        for name in OF_THE_DESKTOP {
            teller.env(name, MARK);
        }
        teller
            .env("QT_PLUGIN_PATH", "/opt/qt/plugins")
            .env(TELLER, file.path());
        if visible {
            teller.env(TELLER_VISIBLE, "1");
        }
        let output = teller.output().unwrap();
        assert!(output.status.success(), "{output:?}");

        let told = std::fs::read_to_string(file.path()).unwrap();
        let environment: BTreeMap<&str, &str> = told
            .split_terminator('\0')
            .map(|entry| entry.split_once('=').unwrap())
            .collect();
        assert!(!told.contains(MARK), "{environment:#?}");

        let mut expected: BTreeSet<&str> = [
            "DBUS_SESSION_BUS_ADDRESS",
            "DBUS_SYSTEM_BUS_ADDRESS",
            "HOME",
            "LANG",
            "PATH",
            "QT_PLUGIN_PATH",
            "QT_QPA_PLATFORM",
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_RUNTIME_DIR",
            "XDG_STATE_HOME",
        ]
        .into();
        if visible {
            expected.insert("WAYLAND_DISPLAY");
        }
        // What this very run was given of them: cargo's own, or a coverage build's.
        let given = screen::KEPT_VARIABLES
            .into_iter()
            .filter(|name| std::env::var_os(name).is_some());
        expected.extend(given);
        let names: BTreeSet<&str> = environment.keys().copied().collect();
        assert_eq!(names, expected);

        assert_eq!(environment["QT_PLUGIN_PATH"], "/opt/qt/plugins");
        assert_eq!(environment["LANG"], "C.UTF-8");
        let platform = if visible { "wayland" } else { "offscreen" };
        assert_eq!(environment["QT_QPA_PLATFORM"], platform);

        let home = Path::new(environment["HOME"]);
        let folder = home.parent().unwrap();
        assert_eq!(folder.parent().unwrap(), std::env::temp_dir());
        for name in [
            "XDG_CACHE_HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
        ] {
            let path = Path::new(environment[name]);
            assert!(path.starts_with(home), "{name}: {}", path.display());
        }
        assert!(Path::new(environment["XDG_RUNTIME_DIR"]).starts_with(folder));
        for name in ["DBUS_SESSION_BUS_ADDRESS", "DBUS_SYSTEM_BUS_ADDRESS"] {
            assert!(environment[name].ends_with("/runtime/no-bus"), "{name}");
        }
    }
}

/// What a test says itself holds, as the folders and the bus of a `TestBus`; but for the display.
#[test]
fn a_windows_own_settings_stay_and_its_folders_are_private() {
    let mut command = Command::new("asya-drive");
    command
        .env("XDG_RUNTIME_DIR", "/the/bus")
        .env("XDG_STATE_HOME", "/the/bus/state")
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/the/bus/bus")
        .env("PATH", "/nothing/here")
        .env("QT_SCALE_FACTOR", "2")
        .env("DISPLAY", ":0")
        .env("WAYLAND_DISPLAY", "wayland-0")
        .env("QT_QPA_PLATFORM", "xcb")
        .env_remove("LANG");
    let home = Screen::Hidden.place(&mut command).unwrap();
    let changes = changes(&command);
    for (name, value) in [
        ("XDG_RUNTIME_DIR", "/the/bus"),
        ("XDG_STATE_HOME", "/the/bus/state"),
        ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/the/bus/bus"),
        ("PATH", "/nothing/here"),
        ("QT_SCALE_FACTOR", "2"),
        ("QT_QPA_PLATFORM", "offscreen"),
    ] {
        assert_eq!(changes[OsStr::new(name)], Some(OsStr::new(value)), "{name}");
    }
    for name in ["LANG", "DISPLAY", "WAYLAND_DISPLAY"] {
        let value = changes.get(OsStr::new(name)).copied().flatten();
        assert_eq!(value, None, "{name}");
    }
    assert_eq!(changes[OsStr::new("HOME")], Some(home.path().as_os_str()));
    let runtime = home.path().with_file_name("runtime");
    for folder in [home.path(), runtime] {
        let mode = std::fs::metadata(&folder).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700, "{}", folder.display());
    }
    // Two windows share nothing.
    let other = Screen::Hidden
        .place(&mut Command::new("asya-drive"))
        .unwrap();
    assert_ne!(other.path(), home.path());
}

/// Every test file that starts the window's program, or a Qt of its own with a display, places it
/// with the helper; and none names a platform itself.
#[test]
fn every_test_with_a_window_places_it_on_the_screen() {
    let app = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut placing = BTreeSet::new();
    for folder in ["tests", "tests/support", "qml-tests/tests"] {
        for entry in std::fs::read_dir(app.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_str().unwrap().to_owned();
            // The helper, and this file.
            if name == "screen.rs" || path.extension() != Some(OsStr::new("rs")) {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap();
            let opens = [
                "CARGO_BIN_EXE_asya-drive\"",
                "QGuiApplication::new",
                "asya_drive_qml_tests::run(",
            ]
            .iter()
            .any(|start| text.contains(start));
            let places = text.contains("screen::place(") || text.contains(".place(");
            assert!(
                !opens || places,
                "{name} opens a window without `screen::place`"
            );
            assert!(
                !text.contains("QT_QPA_PLATFORM\""),
                "{name} chooses Qt's platform itself: `screen::place` does"
            );
            if opens {
                placing.insert(name);
            }
        }
    }
    // The search finds the ones there are.
    let known = [
        "qml.rs",
        "qt_messages.rs",
        "single_instance.rs",
        "window.rs",
    ];
    for name in known {
        assert!(placing.contains(name), "{name}: {placing:?}");
    }
}

/// The nested display from its start to its end: it answers, a window placed on it is told its
/// full path and no other display, and once dropped nothing of it is left.
#[test]
fn a_window_is_placed_on_the_nested_display_only_and_nothing_is_left_after() {
    let nested = Nested::start(&bus_runner(), &fake_compositor(), TIMEOUT).unwrap();
    let (folder, socket, pid) = (
        nested.folder().to_path_buf(),
        nested.socket(),
        nested.pid().unwrap(),
    );
    assert!(screen::answers(&socket).unwrap());
    assert!(runs(pid));
    let private = std::fs::metadata(socket.parent().unwrap()).unwrap();
    assert_eq!(private.permissions().mode() & 0o777, 0o700);
    let settings = std::fs::read_to_string(folder.join("home/.config/kwinrc")).unwrap();
    assert!(settings.contains("FocusStealingPreventionLevel=0"));

    let screen = Screen::Visible(nested);
    let mut command = Command::new("asya-drive");
    command
        .env("WAYLAND_DISPLAY", "wayland-of-the-desktop")
        .env("DISPLAY", ":0");
    let _home = screen.place(&mut command).unwrap();
    let changes = changes(&command);
    assert_eq!(
        changes[OsStr::new("QT_QPA_PLATFORM")],
        Some(OsStr::new("wayland"))
    );
    assert!(socket.is_absolute());
    assert_eq!(
        changes[OsStr::new("WAYLAND_DISPLAY")],
        Some(socket.as_os_str())
    );
    let other = changes.get(OsStr::new("DISPLAY")).copied().flatten();
    assert_eq!(other, None);

    drop(screen);
    assert!(!folder.exists());
    assert!(!runs(pid));
}

/// The owner closes the test screen, or it crashes: the next window is refused, never shown on
/// the desktop itself or hidden.
#[test]
fn a_screen_that_is_gone_takes_no_more_windows() {
    let nested = Nested::start(&bus_runner(), &fake_compositor(), TIMEOUT).unwrap();
    let pid = i32::try_from(nested.pid().unwrap()).unwrap();
    rustix::process::kill_process(
        rustix::process::Pid::from_raw(pid).unwrap(),
        rustix::process::Signal::KILL,
    )
    .unwrap();
    wait_until("the end is noticed", || nested.ended());
    let mut command = Command::new("asya-drive");
    let error = Screen::Visible(nested).place(&mut command).unwrap_err();
    assert!(matches!(error, Error::Closed { .. }), "{error:?}");
    assert!(
        error.to_string().contains("the fake compositor listens"),
        "{error}"
    );
    assert!(changes(&command).is_empty());
}

#[test]
fn a_compositor_that_exits_at_once_is_an_error_with_its_output() {
    let started = Instant::now();
    let error = Nested::start(
        &bus_runner(),
        &shell("echo no render device >&2; exit 3"),
        TIMEOUT,
    )
    .unwrap_err();
    assert!(started.elapsed() < TIMEOUT / 2, "{:?}", started.elapsed());
    let Error::NotStarted { reason, output } = &error else {
        panic!("{error:?}");
    };
    assert_eq!(reason, "it exited with status 3");
    assert!(output.contains("no render device"), "{output}");
}

/// One that neither answers nor stops when asked to: given up on in its time, then ended by
/// force, its folder removed.
#[test]
fn a_compositor_that_hangs_is_an_error_and_is_ended_by_force() {
    // What it is told apart by: a file it makes in its folder, named by its own environment.
    let note = tempfile::NamedTempFile::new().unwrap();
    let script = format!(
        "trap '' TERM; echo \"$$ $XDG_RUNTIME_DIR\" >'{}'; exec sleep 60",
        note.path().display()
    );
    // Long enough for a busy machine to get as far as the note.
    let error = Nested::start(&bus_runner(), &shell(&script), Duration::from_secs(5)).unwrap_err();
    let Error::NotStarted { reason, .. } = &error else {
        panic!("{error:?}");
    };
    assert!(reason.contains("did not answer within 5s"), "{reason}");
    let noted = std::fs::read_to_string(note.path()).unwrap();
    let (pid, runtime) = noted.trim().split_once(' ').unwrap();
    assert!(!runs(pid.parse().unwrap()));
    assert!(!Path::new(runtime).parent().unwrap().exists());
}

/// A test program that dies without a chance to clean up, by `SIGKILL` here, leaves nothing
/// running and nothing on disk: the case of every test program whose screen is shared.
#[test]
fn nothing_is_left_when_the_test_program_is_killed() {
    let mut holder = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "holds_a_screen_until_it_is_killed",
            "--nocapture",
        ])
        .env(HOLDER, "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = BufReader::new(holder.stdout.take().unwrap()).lines();
    // libtest may have written the test's name on the same line.
    let folder = lines
        .map_while(Result::ok)
        .find_map(|line| {
            line.split_once(FOLDER_LINE)
                .map(|(_, folder)| PathBuf::from(folder))
        })
        .expect("the program ended without a screen");
    let pid: u32 = std::fs::read_to_string(folder.join("pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(runs(pid));
    holder.kill().unwrap();
    holder.wait().unwrap();
    wait_until("the folder is removed", || !folder.exists());
    assert!(!runs(pid));
}

/// With a full disk the keeper's own files stay empty (here they lead to `/dev/full`): it still
/// ends the compositor, by force where that is needed, and removes the folder.
#[test]
fn the_keeper_ends_when_the_disk_is_full() {
    assert!(std::fs::write("/dev/full", "x").is_err());
    for (first, last, ends_itself) in [
        ("", "exec sleep 60", false),
        ("trap '' TERM", "exec sleep 60", false),
        ("", "exit 0", true),
    ] {
        let folder = tempfile::tempdir().unwrap();
        for name in ["pid", "ended"] {
            std::os::unix::fs::symlink("/dev/full", folder.path().join(name)).unwrap();
        }
        let note = tempfile::NamedTempFile::new().unwrap();
        let script = format!("{first}\necho \"$$\" >'{}'\n{last}", note.path().display());
        let mut keeper = Command::new("/bin/sh")
            .args(["-c", screen::KEEPER, "keeper"])
            .arg(folder.path())
            .args(shell(&script))
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut noted = String::new();
        wait_until("the compositor runs", || {
            noted = std::fs::read_to_string(note.path()).unwrap();
            noted.ends_with('\n')
        });
        let pid: u32 = noted.trim().parse().unwrap();
        if ends_itself {
            wait_until("the compositor has ended", || !runs(pid));
        }
        // It waits for the test program, whatever the compositor does.
        assert!(keeper.try_wait().unwrap().is_none(), "{script}");
        drop(keeper.stdin.take());
        wait_until("the keeper ends", || keeper.try_wait().unwrap().is_some());
        assert!(!runs(pid), "{script}");
        assert!(!folder.path().exists(), "{script}");
    }
}

/// A compositor that is gone is noticed by its socket as well, where the keeper could not write
/// that it ended.
#[test]
fn a_compositor_is_gone_when_its_socket_is_silent() {
    let nested = Nested::start(&bus_runner(), &fake_compositor(), TIMEOUT).unwrap();
    assert!(!nested.ended());
    std::fs::remove_file(nested.socket()).unwrap();
    assert!(!nested.folder().join("ended").exists());
    assert!(nested.ended());
}

#[test]
fn only_an_answer_counts_as_a_compositor() {
    let folder = tempfile::tempdir().unwrap();
    let socket = folder.path().join("wayland-0");
    assert!(screen::answers(&socket).is_err());
    let listener = UnixListener::bind(&socket).unwrap();
    let server = std::thread::spawn(move || {
        // `wl_display.error` (object 1) instead of the callback's `done`; then a hang-up.
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 12];
        stream.read_exact(&mut request).unwrap();
        // All at once: who asks hangs up as soon as it has read enough.
        let answer = [1, 12 << 16, 0].map(u32::to_ne_bytes);
        stream.write_all(answer.as_flattened()).unwrap();
        drop(listener.accept().unwrap());
        request
    });
    assert!(!screen::answers(&socket).unwrap());
    assert!(screen::answers(&socket).is_err());
    let request = server.join().unwrap();
    let words: Vec<u32> = request
        .as_chunks::<4>()
        .0
        .iter()
        .map(|word| u32::from_ne_bytes(*word))
        .collect();
    assert_eq!(words, [1, 12 << 16, 2]);
}

/// The compositor's bus starts nothing, and a folder's name cannot change its configuration.
#[test]
fn the_compositors_bus_can_start_no_service() {
    let text = screen::bus_configuration(Path::new("/tmp/a b&<c>;d,é/bus"));
    assert!(
        text.contains("<listen>unix:path=/tmp/a%20b%26%3cc%3e%3bd%2c%c3%a9/bus</listen>"),
        "{text}"
    );
    for service in ["servicedir", "standard_session_servicedirs", "include"] {
        assert!(!text.contains(service), "{service}");
    }
}
