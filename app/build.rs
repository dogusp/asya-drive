//! Builds the window's QML module with cxx-qt: the Rust bridges, the QML files (compiled ahead
//! of time by `qmlcachegen`) and the bundled fonts and icons, all linked into the binary as Qt
//! resources. Qt is found through `qmake6`, or the `QMAKE` variable when several are installed.
//!
//! On Linux the window-system code (`cpp/window_platform_linux.cpp`, DESIGN §4.1, §16) also needs:
//! - Qt Gui's QPA header `qpa/qplatformnativeinterface.h` (Fedora `qt6-qtbase-private-devel`,
//!   Debian `qt6-base-private-dev`), for the window's Wayland surface and the xcb plugin's
//!   startup-id functions. QPA is Qt's semi-private API: it may change in any minor release, and
//!   the code calls its virtual functions, whose layout is part of it. So the program is built
//!   against, and runs only with, the Qt minor version it was built with; the packages pin it
//!   (ARCHITECTURE §9). A Qt Gui built without Wayland or X11 support is refused at compile time;
//! - the xdg-activation-v1 Wayland protocol, generated here by `wayland-scanner` from the copy in
//!   `cpp/protocols/` (wayland-protocols 1.45, MIT), checked against its recorded SHA-256 before
//!   anything is generated from it, and libwayland-client;
//! - libxcb, for the startup-notification message of an already open window on X11.
//!
//! On Windows and macOS the choosers for files (`cpp/file_chooser.cpp`) need Qt Gui's private headers in the same way;
//! there Qt is part of the package, so it is always the one the program was built with.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use cxx_qt_build::{CxxQtBuilder, QmlFile, QmlModule};

/// The QML module's URI; the window loads `App` from it.
const URI: &str = "io.github.dogusp.AsyaDrive";

/// Every QML file of the module. A file whose name starts with a capital letter is a type of
/// the module, named after the file.
const QML: &[&str] = &[
    "qml/App.qml",
    "qml/Main.qml",
    "qml/Controls/ActionButton.qml",
    "qml/Controls/Avatar.qml",
    "qml/Controls/Banner.qml",
    "qml/Controls/Button.qml",
    "qml/Controls/Card.qml",
    "qml/Controls/CheckBox.qml",
    "qml/Controls/CheckMark.qml",
    "qml/Controls/ChoiceRow.qml",
    "qml/Controls/ComboBox.qml",
    "qml/Controls/CommandBox.qml",
    "qml/Controls/DetailsBox.qml",
    "qml/Controls/Dialog.qml",
    "qml/Controls/Expandable.qml",
    "qml/Controls/Expander.qml",
    "qml/Controls/FlowBar.qml",
    "qml/Controls/FocusRing.qml",
    "qml/Controls/Icon.qml",
    "qml/Controls/IconButton.qml",
    "qml/Controls/Label.qml",
    "qml/Controls/LinkButton.qml",
    "qml/Controls/Menu.qml",
    "qml/Controls/MenuItem.qml",
    "qml/Controls/MenuSeparator.qml",
    "qml/Controls/ProgressBar.qml",
    "qml/Controls/ScrollArea.qml",
    "qml/Controls/ScrollBar.qml",
    "qml/Controls/SecretField.qml",
    "qml/Controls/Shadow.qml",
    "qml/Controls/SidebarAction.qml",
    "qml/Controls/SidebarRow.qml",
    "qml/Controls/Spinner.qml",
    "qml/Controls/StatusCircle.qml",
    "qml/Controls/StatusMark.qml",
    "qml/Controls/Switch.qml",
    "qml/Controls/TabBar.qml",
    "qml/Controls/TextField.qml",
    "qml/Controls/TextPreview.qml",
    "qml/Controls/TitleButton.qml",
    "qml/Controls/Toast.qml",
    "qml/Controls/ToolTip.qml",
    "qml/Pages/AboutTab.qml",
    "qml/Pages/AccountCard.qml",
    "qml/Pages/CardRow.qml",
    "qml/Pages/LibraryCard.qml",
    "qml/Pages/LibraryMark.qml",
    "qml/Pages/AccountCards.qml",
    "qml/Pages/AccountDialog.qml",
    "qml/Pages/AccountPage.qml",
    "qml/Pages/AccountsUnavailablePage.qml",
    "qml/Pages/ActivityList.qml",
    "qml/Pages/AddLibraryPage.qml",
    "qml/Pages/AnswerRow.qml",
    "qml/Pages/BannerList.qml",
    "qml/Pages/ChoosePage.qml",
    "qml/Pages/ClientFields.qml",
    "qml/Pages/ClientFile.qml",
    "qml/Pages/ConflictCard.qml",
    "qml/Pages/ConnectingPage.qml",
    "qml/Pages/DetailsSection.qml",
    "qml/Pages/DiagnosticsContent.qml",
    "qml/Pages/EntraSettings.qml",
    "qml/Pages/FilesChoice.qml",
    "qml/Pages/FilesHerePage.qml",
    "qml/Pages/FolderPage.qml",
    "qml/Pages/FolderRow.qml",
    "qml/Pages/FoundLine.qml",
    "qml/Pages/GeneralTab.qml",
    "qml/Pages/GoogleClientPage.qml",
    "qml/Pages/KeptList.qml",
    "qml/Pages/LibraryRow.qml",
    "qml/Pages/ListEntry.qml",
    "qml/Pages/ListPage.qml",
    "qml/Pages/LongerWayList.qml",
    "qml/Pages/MainMenu.qml",
    "qml/Pages/NewVersionCard.qml",
    "qml/Pages/NoBusPage.qml",
    "qml/Pages/NotAnsweringPage.qml",
    "qml/Pages/NotOurServicePage.qml",
    "qml/Pages/PageButtons.qml",
    "qml/Pages/PageHead.qml",
    "qml/Pages/PermissionCard.qml",
    "qml/Pages/ResizeBand.qml",
    "qml/Pages/SafetyPage.qml",
    "qml/Pages/ServicesPage.qml",
    "qml/Pages/SettingRow.qml",
    "qml/Pages/SettingsPage.qml",
    "qml/Pages/SettingsTrouble.qml",
    "qml/Pages/ShortcutList.qml",
    "qml/Pages/Sidebar.qml",
    "qml/Pages/SharedCard.qml",
    "qml/Pages/SignInContent.qml",
    "qml/Pages/SignInPage.qml",
    "qml/Pages/SiteRow.qml",
    "qml/Pages/StatusPage.qml",
    "qml/Pages/StayedList.qml",
    "qml/Pages/StoppedPage.qml",
    "qml/Pages/StorageContent.qml",
    "qml/Pages/SwitchOnPage.qml",
    "qml/Pages/SwitchRow.qml",
    "qml/Pages/SyncTab.qml",
    "qml/Pages/TaskCard.qml",
    "qml/Pages/TitleBar.qml",
    "qml/Pages/TransfersCard.qml",
    "qml/Pages/WelcomePage.qml",
    "qml/Pages/WindowButtons.qml",
    "qml/Pages/Workspace.qml",
];

/// Singletons of the module.
const QML_SINGLETONS: &[&str] = &["qml/Theme.qml"];

/// Files bundled as resources under the module's prefix (`qrc:/qt/qml/io/github/dogusp/AsyaDrive/`).
const RESOURCES: &[&str] = &[
    "resources/fonts/Inter-Regular.ttf",
    "resources/fonts/Inter-SemiBold.ttf",
    "resources/fonts/Inter-Bold.ttf",
    "resources/images/app-icon.png",
];

/// The Rust files that hold cxx-qt or cxx bridges.
const BRIDGES: &[&str] = &[
    "src/bridge/accounts.rs",
    "src/bridge/appearance.rs",
    "src/bridge/daemon_status.rs",
    "src/bridge/desktop.rs",
    "src/bridge/disk_caches.rs",
    "src/bridge/icon_set.rs",
    "src/bridge/network_guard.rs",
    "src/bridge/own_qt.rs",
    "src/bridge/qt_messages.rs",
    "src/bridge/row_list.rs",
    "src/bridge/test_objects.rs",
    "src/bridge/window_memory.rs",
    "src/bridge/window_system.rs",
];

/// The bridges that only Windows and macOS have.
const BRIDGES_SYSTEM: &[&str] = &["src/bridge/file_chooser.rs", "src/bridge/window_frame.rs"];

/// Hand-written C++: the network guard (ARCHITECTURE §10), Qt's messages in the log
/// (ARCHITECTURE §12), Qt's disk caches turned off, no foreign places for Qt's libraries, the clipboard and the clock, the window
/// system's part of single instance and of the remembered size (DESIGN §4.1), and the unit tests'
/// maker of `QObject`s.
const CPP: &[&str] = &[
    "cpp/desktop.cpp",
    "cpp/disk_caches.cpp",
    "cpp/network_guard.cpp",
    "cpp/own_qt.cpp",
    "cpp/qt_messages.cpp",
    "cpp/test_objects.cpp",
    "cpp/window_system.cpp",
];

/// Linux' part: Wayland and X11, and which QML modules are trusted.
const CPP_LINUX: &[&str] = &[
    "cpp/network_guard_linux.cpp",
    "cpp/window_platform_linux.cpp",
];

/// The same on Windows and macOS, and their own dialogs for files.
const CPP_SYSTEM: &[&str] = &[
    "cpp/file_chooser.cpp",
    "cpp/network_guard_system.cpp",
    "cpp/window_platform_system.cpp",
];

/// The system's part of the window's frame (DESIGN §4.6).
const CPP_WINDOWS: &[&str] = &["cpp/window_frame_windows.cpp"];
const CPP_MACOS: &[&str] = &["cpp/window_frame_macos.mm"];

/// The Wayland protocols the window binds itself, in `cpp/protocols/`, each with the SHA-256 of
/// its file as recorded in `cpp/protocols/README.md`.
const PROTOCOLS: &[(&str, &str)] = &[(
    "xdg-activation-v1",
    "d8418be2d5738d50aff788bef1c7574f33f26659aa045447ff2ef9b78c58fe01",
)];

/// The SHA-256 of `bytes` in lower-case hex.
fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    sha2::Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// The `qmake` that cxx-qt uses: `QMAKE`, else `qmake6`, else `qmake`.
fn qmake() -> String {
    println!("cargo::rerun-if-env-changed=QMAKE");
    std::env::var("QMAKE").unwrap_or_else(|_| {
        let works = |name: &str| {
            Command::new(name)
                .arg("-query")
                .arg("QT_VERSION")
                .output()
                .is_ok_and(|output| output.status.success())
        };
        if works("qmake6") { "qmake6" } else { "qmake" }.to_owned()
    })
}

/// A value `qmake -query` gives.
fn qt_query(qmake: &str, name: &str) -> String {
    let output = Command::new(qmake)
        .args(["-query", name])
        .output()
        .unwrap_or_else(|error| panic!("cannot run {qmake}: {error}"));
    assert!(output.status.success(), "{qmake} -query {name} failed");
    String::from_utf8(output.stdout)
        .unwrap_or_else(|_| panic!("{qmake} -query {name} is not UTF-8"))
        .trim()
        .to_owned()
}

/// The folders of Qt's private headers that the C++ here uses: `<headers>/<module>/<version>/<module>`, which holds `qpa`
/// and `private`, and the one above it. On macOS the headers are in the module's framework.
fn private_headers() -> Vec<PathBuf> {
    let qmake = qmake();
    let version = qt_query(&qmake, "QT_VERSION");
    let headers = PathBuf::from(qt_query(&qmake, "QT_INSTALL_HEADERS"));
    let frameworks = PathBuf::from(qt_query(&qmake, "QT_INSTALL_LIBS"));
    let mut folders = Vec::new();
    for (module, needed) in [
        ("QtGui", "qpa/qplatformnativeinterface.h"),
        ("QtCore", "private/qobject_p.h"),
    ] {
        let of = |place: PathBuf| place.join(&version).join(module);
        let folder = [
            of(headers.join(module)),
            of(frameworks.join(format!("{module}.framework/Headers"))),
        ]
        .into_iter()
        .find(|folder| folder.join(needed).is_file())
        .unwrap_or_else(|| {
            panic!(
                "Qt's private headers are missing ({module}'s {needed}, below {}): install Qt's private development \
                 package (Fedora qt6-qtbase-private-devel, Debian qt6-base-private-dev)",
                headers.display()
            )
        });
        folders.extend(folder.parent().map(Path::to_owned));
        folders.push(folder);
    }
    folders
}

/// Generates each Wayland protocol's client header and code into `out` with `wayland-scanner`
/// and compiles the code.
fn wayland_protocols(out: &Path) {
    let mut code = cc::Build::new();
    for (protocol, recorded) in PROTOCOLS {
        let xml = format!("cpp/protocols/{protocol}.xml");
        println!("cargo::rerun-if-changed={xml}");
        let text = std::fs::read(&xml).unwrap_or_else(|error| panic!("cannot read {xml}: {error}"));
        let actual = sha256(&text);
        assert!(
            actual == *recorded,
            "{xml} is not the file recorded in cpp/protocols/README.md: SHA-256 {actual}, \
             recorded {recorded}"
        );
        // For the test that the README records the same hash.
        let variable = protocol.to_uppercase().replace('-', "_");
        println!("cargo::rustc-env=ASYA_DRIVE_PROTOCOL_SHA256_{variable}={recorded}");
        for (kind, file) in [
            ("client-header", format!("{protocol}-client-protocol.h")),
            ("private-code", format!("{protocol}-protocol.c")),
        ] {
            let status = Command::new("wayland-scanner")
                .arg(kind)
                .arg(&xml)
                .arg(out.join(&file))
                .status()
                .unwrap_or_else(|error| {
                    panic!(
                        "cannot run wayland-scanner ({error}): install it (Fedora wayland-devel, \
                         Debian libwayland-bin)"
                    )
                });
            assert!(status.success(), "wayland-scanner {kind} {xml} failed");
        }
        code.file(out.join(format!("{protocol}-protocol.c")));
    }
    code.warnings(true).compile("asya-drive-wayland-protocols");
    println!("cargo::rustc-link-lib=wayland-client");
}

fn main() {
    println!("cargo::rerun-if-changed=cpp/desktop.h");
    println!("cargo::rerun-if-changed=cpp/disk_caches.h");
    println!("cargo::rerun-if-changed=cpp/file_chooser.h");
    println!("cargo::rerun-if-changed=cpp/network_guard.h");
    println!("cargo::rerun-if-changed=cpp/network_guard_platform.h");
    println!("cargo::rerun-if-changed=cpp/own_qt.h");
    println!("cargo::rerun-if-changed=cpp/qt_messages.h");
    println!("cargo::rerun-if-changed=cpp/test_objects.h");
    println!("cargo::rerun-if-changed=cpp/window_frame.h");
    println!("cargo::rerun-if-changed=cpp/window_platform.h");
    println!("cargo::rerun-if-changed=cpp/window_system.h");
    let out = PathBuf::from(
        std::env::var_os("OUT_DIR")
            .unwrap_or_else(|| panic!("cargo sets OUT_DIR for build scripts")),
    );
    let (cpp, frame, bridges) = match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("linux") => {
            wayland_protocols(&out);
            println!("cargo::rustc-link-lib=xcb");
            (CPP_LINUX, &[][..], &[][..])
        }
        Ok("macos") => {
            println!("cargo::rustc-link-lib=framework=AppKit");
            (CPP_SYSTEM, CPP_MACOS, BRIDGES_SYSTEM)
        }
        _ => {
            println!("cargo::rustc-link-lib=dwmapi");
            println!("cargo::rustc-link-lib=user32");
            (CPP_SYSTEM, CPP_WINDOWS, BRIDGES_SYSTEM)
        }
    };
    let private = private_headers();
    let module = QmlModule::new(URI)
        .version(1, 0)
        .qml_files(QML.iter().copied())
        .qml_files(
            QML_SINGLETONS
                .iter()
                .map(|file| QmlFile::from(*file).singleton(true)),
        );

    let builder = CxxQtBuilder::new_qml_module(module)
        .qt_module("Gui")
        .qt_module("Quick")
        .qt_module("Network")
        .cpp_files(CPP.iter().chain(cpp).chain(frame).copied())
        .qrc_resources(RESOURCES.iter().copied())
        .files(BRIDGES.iter().chain(bridges).copied());
    #[allow(
        unsafe_code,
        reason = "`cc_builder` is `unsafe` only because the closure reaches cxx-qt's own compiler \
                  settings; it adds include folders and nothing else"
    )]
    // SAFETY: the closure only adds include folders, which cxx-qt's build does not depend on.
    let builder = unsafe {
        builder.cc_builder(|cc| {
            cc.includes(&private).include(&out);
        })
    };
    builder.build();
}
