//! The settings, the requested page and quitting over a private bus: what any program of the user may
//! ask, what only our own may, and the signals that tell of them.
#![cfg(target_os = "linux")]
#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use std::{io::Write as _, sync::Arc, time::Duration};

use asya_drive_ipc::{
    BUS_NAME, DaemonInterface, DaemonProxy, Event, NOT_ALLOWED, Registration, emit, serve,
    testing::FakeBackend,
    types::{
        Appearance, DiagnosticsFile, DiagnosticsPreview, LoginAnswer, Page, RequestedPage,
        StartAtLogin,
    },
};
use asya_drive_test_bus::TestBus;
use futures_util::StreamExt as _;

const TIMEOUT: Duration = Duration::from_secs(20);
/// Tells this binary to run as a caller.
const CHILD: &str = "ASYA_DRIVE_LIFE_TEST_CHILD";

struct Daemon {
    connection: zbus::Connection,
    fake: Arc<FakeBackend>,
    _name: Registration,
}

async fn daemon(bus: &TestBus) -> Daemon {
    let connection = bus.connect().await.unwrap();
    let fake = Arc::new(FakeBackend::default());
    let name = serve(&connection, DaemonInterface::with_fake("1", fake.clone()))
        .await
        .unwrap();
    Daemon {
        connection,
        fake,
        _name: name,
    }
}

#[expect(
    clippy::disallowed_methods,
    reason = "tests the daemon's own interface, on a private bus"
)]
async fn proxy(connection: &zbus::Connection) -> DaemonProxy<'static> {
    DaemonProxy::new(connection, BUS_NAME).await.unwrap()
}

fn error<T: std::fmt::Debug>(result: zbus::Result<T>) -> String {
    match result {
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn settings_are_read_and_changed() {
    let bus = TestBus::builder().start_or_fail();
    let daemon = daemon(&bus).await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;

    proxy.set_show_tray(false).await.unwrap();
    proxy.set_pause_on_metered(false).await.unwrap();
    proxy.set_appearance("dark").await.unwrap();
    let settings = proxy.settings().await.unwrap();
    assert!(!settings.show_tray && !settings.pause_on_metered);
    assert_eq!(settings.appearance, Appearance::Dark);
    let on = proxy.set_start_at_login(true).await.unwrap();
    assert_eq!((on.on, on.answer), (Some(true), None));
    daemon.fake.state().login = Some(StartAtLogin {
        on: None,
        answer: Some(LoginAnswer::Asking),
        details: None,
    });
    let asked = proxy.set_start_at_login(false).await.unwrap();
    assert_eq!((asked.on, asked.answer), (None, Some(LoginAnswer::Asking)));

    daemon.fake.state().calls.clear();
    for bad in ["", "Dark", "unknown", "blue", &"x".repeat(1000)] {
        assert_eq!(
            error(proxy.set_appearance(bad).await),
            "io.github.dogusp.AsyaDrive.Error.InvalidArgument",
            "{bad:?}"
        );
    }
    assert_eq!(
        error(proxy.sync_anyway("../x").await),
        "io.github.dogusp.AsyaDrive.Error.UnknownAccount"
    );
    assert_eq!(daemon.fake.state().calls, Vec::<String>::new());
}

#[tokio::test]
async fn a_requested_page_is_given_once() {
    let bus = TestBus::builder().start_or_fail();
    let daemon = daemon(&bus).await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let page = RequestedPage {
        page: Some(Page::Files),
        account: Some("0123456789abcdef0123456789abcdef".to_owned()),
        sign_in: None,
    };
    daemon.fake.state().requested = page.clone();
    assert_eq!(proxy.take_requested_page().await.unwrap(), page);
    assert_eq!(
        proxy.take_requested_page().await.unwrap(),
        RequestedPage::default()
    );
}

#[tokio::test]
async fn the_signals_carry_nothing() {
    let bus = TestBus::builder().start_or_fail();
    let daemon = daemon(&bus).await;
    let other = bus.connect().await.unwrap();
    let proxy = proxy(&other).await;
    let mut signals = proxy.inner().receive_all_signals().await.unwrap();
    for (event, member) in [
        (Event::SettingsChanged, "SettingsChanged"),
        (Event::PageRequested, "PageRequested"),
        (Event::Quitting, "Quitting"),
    ] {
        emit(&daemon.connection, event).await.unwrap();
        let signal = tokio::time::timeout(TIMEOUT, signals.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(signal.header().member().unwrap().as_str(), member);
        assert_eq!(signal.body().signature().to_string(), "");
    }
}

/// A report is saved by the connection that prepared it, into the very file it gave.
#[tokio::test]
async fn a_report_is_prepared_and_saved() {
    let bus = TestBus::builder().start_or_fail();
    let daemon = daemon(&bus).await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let preview = DiagnosticsPreview {
        id: "0123456789abcdef0123456789abcdef".to_owned(),
        files: vec![DiagnosticsFile {
            name: "log.txt".to_owned(),
            size: 7,
            text: "a line\n".to_owned(),
        }],
    };
    daemon.fake.state().diagnostics = preview.clone();
    assert_eq!(proxy.prepare_diagnostics(true).await.unwrap(), preview);
    let file = tempfile::NamedTempFile::new().unwrap();
    let unknown = "io.github.dogusp.AsyaDrive.Error.UnknownCheck";
    for bad in ["", "../x", "ffffffffffffffffffffffffffffffff"] {
        let saved = proxy.save_diagnostics(bad, zbus::Fd::from(file.as_file()));
        assert_eq!(error(saved.await), unknown, "{bad:?}");
    }
    let saved = proxy.save_diagnostics(&preview.id, zbus::Fd::from(file.as_file()));
    saved.await.unwrap();
    assert_eq!(std::fs::read_to_string(file.path()).unwrap(), "a line\n");
    assert_eq!(
        daemon.fake.state().calls,
        [
            "PrepareDiagnostics(true)".to_owned(),
            "SaveDiagnostics(ffffffffffffffffffffffffffffffff)".to_owned(),
            format!("SaveDiagnostics({})", preview.id),
        ]
    );
}

/// Another program of the user may change a setting, as it could change the desktop's own; it may not
/// stop the daemon, nor take the page meant for the window, nor read a report.
#[tokio::test]
async fn another_program_may_neither_quit_nor_take_the_page() {
    const NAME: &str = "another_program_may_neither_quit_nor_take_the_page";
    if std::env::var_os(CHILD).is_some() {
        let connection = zbus::Connection::session().await.unwrap();
        let proxy = proxy(&connection).await;
        let outcome = |result: zbus::Result<()>| match result {
            Ok(()) => "ok".to_owned(),
            Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
            Err(other) => other.to_string(),
        };
        for (call, result) in [
            ("Quit", outcome(proxy.quit().await)),
            (
                "TakeRequestedPage",
                outcome(proxy.take_requested_page().await.map(drop)),
            ),
            (
                "PrepareDiagnostics",
                outcome(proxy.prepare_diagnostics(false).await.map(drop)),
            ),
            (
                "SaveDiagnostics",
                outcome(
                    proxy
                        .save_diagnostics(CHILD, zbus::Fd::from(&std::io::stdin()))
                        .await,
                ),
            ),
            ("Settings", outcome(proxy.settings().await.map(drop))),
            ("SetShowTray", outcome(proxy.set_show_tray(true).await)),
        ] {
            writeln!(std::io::stdout().lock(), "\nCALL {call} = {result}").unwrap();
        }
        return;
    }
    let bus = TestBus::builder().start_or_fail();
    let daemon = daemon(&bus).await;
    let folder = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let other = folder.path().join("another-program");
    let this = std::env::current_exe().unwrap();
    if std::fs::hard_link(&this, &other).is_err() {
        std::fs::copy(&this, &other).unwrap();
    }
    let mut command = bus.command(&other);
    command
        .args(["--exact", NAME, "--nocapture", "--test-threads=1"])
        .env(CHILD, "1");
    let output = tokio::time::timeout(TIMEOUT, tokio::process::Command::from(command).output())
        .await
        .unwrap()
        .unwrap();
    let said = String::from_utf8_lossy(&output.stdout);
    for (call, result) in [
        ("Quit", NOT_ALLOWED),
        ("TakeRequestedPage", NOT_ALLOWED),
        ("PrepareDiagnostics", NOT_ALLOWED),
        ("SaveDiagnostics", NOT_ALLOWED),
        ("Settings", "ok"),
        ("SetShowTray", "ok"),
    ] {
        assert!(said.contains(&format!("CALL {call} = {result}")), "{said}");
    }
    assert_eq!(
        daemon.fake.state().calls,
        ["Settings()", "SetShowTray(true)"]
    );
}
