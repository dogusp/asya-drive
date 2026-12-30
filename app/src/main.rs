//! `asya-drive`: the window. Starts logging, makes sure it is the only window of the session (a
//! second start asks the open window to show itself and exits, DESIGN §4.1), starts Qt, guards
//! the QML engine against network requests, loads `App.qml` from the window's QML module and runs
//! until the window is closed (or `SIGTERM` or `SIGINT` closes it), then gives the application id
//! up and remembers its size. Closing the window never stops the daemon (DESIGN §2).

#![cfg_attr(
    windows,
    windows_subsystem = "windows" // No terminal of its own.
)]

use std::{
    io::{self, Write as _},
    process::ExitCode,
};

#[cfg(unix)]
use asya_drive::signals;
use asya_drive::{
    APP_ID, APP_QML, VERSION, cache, connection, disk_caches, launch, network_guard, own_qt,
    qt_messages, runtime,
    single_instance::{self, Claim},
    window_state, window_system,
};
use cxx_qt::casting::Upcast as _;
use cxx_qt_lib::{QGuiApplication, QQmlApplicationEngine, QQmlEngine, QString, QUrl};
use tracing::{error, info, warn};

/// The exit status when the window could not be shown.
const FAILURE: u8 = 1;

fn main() -> ExitCode {
    // First, while the process has one thread: Qt reads nothing back from its cache folder.
    disk_caches::disable();
    // And no library from anywhere but the package, where that brings Qt.
    if own_qt::is_in_the_package() {
        own_qt::forget_foreign_places();
        if own_qt::names_foreign_place(std::env::args_os()) {
            let _ = writeln!(
                io::stderr().lock(),
                "Asya Drive: -platformpluginpath is not taken: this program uses the Qt it came with"
            );
            return ExitCode::from(FAILURE);
        }
    }
    if let Err(problem) = asya_drive_log::init(asya_drive_log::Options::default()) {
        // Only possible if something set a logger before `main`; the window runs on without
        // its own, and says so where it still can.
        let _ = writeln!(io::stderr().lock(), "Asya Drive: {problem}");
    }
    // Before anything is started from here.
    #[cfg(windows)]
    if let Err(problem) = asya_drive_portable::windows::leave_this_folder() {
        warn!(error = %problem, "cannot leave the folder this was started in; an update may find it in use");
    }
    // Still with one thread: the launch ids leave the environment (`launch`), before Qt or any
    // thread could read them.
    #[cfg(target_os = "linux")]
    #[allow(
        unsafe_code,
        reason = "the environment changes while the process has one thread: nothing has started one yet"
    )]
    // SAFETY: nothing before this line starts a thread (logging writes on this one), and
    // `take` checks it again.
    let launch = unsafe { launch::take() };
    #[cfg(not(target_os = "linux"))]
    let launch = launch::LaunchIds::default();
    // Qt's own messages go to the same log, escaped and capped like every other line.
    qt_messages::install();
    // How the daemon's owner is checked is read from the environment now, at start, and a
    // development build that skips the check says so in the log (ARCHITECTURE §4).
    let _ = connection::owner_check();
    // Before Qt writes there: the cache folder is the user's alone.
    if let Err(problem) = cache::prepare() {
        warn!(error = %asya_drive_log::chain(&problem), "the cache folder is not private");
    }
    // One window per session: a second start hands over to the open window and shows nothing.
    // The name, when ours, is held until the process ends.
    let instance = match runtime::handle() {
        Ok(runtime) => match runtime.block_on(single_instance::claim(
            &connection::Bus::Session,
            &launch,
            single_instance::ANSWER_TIMEOUT,
            window_system::deliver,
        )) {
            Claim::HandedOver => return ExitCode::SUCCESS,
            Claim::Primary(primary) => Some(primary),
            Claim::Alone(_) => None,
        },
        // The window still opens, and its link shows the same failure on its page.
        Err(problem) => {
            warn!(error = %asya_drive_log::chain(&problem), "cannot check for an open window");
            None
        }
    };
    // Registers the QML module and the bridge's types, which live in the library.
    cxx_qt::init_crate!(asya_drive);

    // The Wayland app id and the desktop file's name, so the desktop shows our icon and name.
    // Before the application: Qt registers it with the portal (host Registry) as it creates its
    // platform services, and the portal takes it only before the connection's first call.
    QGuiApplication::set_desktop_file_name(&QString::from(APP_ID));
    let mut app = QGuiApplication::new();
    let Some(mut app_ref) = app.as_mut() else {
        error!("cannot create the Qt application");
        return ExitCode::from(FAILURE);
    };
    app_ref
        .as_mut()
        .set_application_name(&QString::from("asya-drive"));
    app_ref
        .as_mut()
        .set_application_version(&QString::from(VERSION));

    let mut engine = QQmlApplicationEngine::new();
    let Some(mut engine_ref) = engine.as_mut() else {
        error!("cannot create the QML engine");
        return ExitCode::from(FAILURE);
    };
    // Before anything loads: the engine makes its network managers through the guard.
    network_guard::install(engine_ref.as_mut().upcast_pin());
    // Before the window is first shown: on X11, the startup id it was launched with.
    window_system::give_startup_id(&launch);
    engine_ref
        .as_mut()
        .on_object_creation_failed(|engine, url| {
            error!(url = %url.to_qstring(), "the window's QML could not be loaded");
            // Queued by Qt: the event loop ends with this status as soon as it starts.
            let engine: std::pin::Pin<&mut QQmlEngine> = engine.upcast_pin();
            engine.exit(i32::from(FAILURE));
        })
        .release();
    engine_ref.as_mut().load(&QUrl::from(APP_QML));
    // The window is shown: on Wayland it is activated with its launch token, and from now on
    // later starts reach it.
    window_system::attach(engine_ref.as_mut().upcast_pin(), &launch);

    #[cfg(unix)]
    // From now on `SIGTERM` and `SIGINT` close the window the normal way, or end it when it
    // hangs.
    if let Err(problem) = signals::quit_on_signals(window_system::post_quit) {
        warn!(error = %problem, "SIGTERM and SIGINT end the window without saving its size");
    }
    info!(
        version = VERSION,
        app_id = %QGuiApplication::desktop_file_name(),
        "window started"
    );
    let status = app_ref.as_mut().exec();
    // First: a later start no longer reaches this window, and opens its own. A start that asks
    // now gets an error and does that too.
    window_system::detach();
    if let (Some(primary), Ok(runtime)) = (&instance, runtime::handle()) {
        runtime.block_on(primary.release());
    }
    info!(status, "window closed");
    window_state::save_current();
    ExitCode::from(u8::try_from(status).unwrap_or(FAILURE))
}
