//! `Window` on a private bus: an open window is raised, and otherwise the program is started, in a unit
//! of its own or as a child.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod support;

use std::{collections::HashMap, os::unix::fs::PermissionsExt as _, path::PathBuf, time::Duration};

use asya_drive_desktop::{
    APPLICATION_ID, ActivationToken, FallbackFailure, Surroundings, Unavailable,
    window::{NoWindow, Raised, Window},
};
use asya_drive_test_bus::TestBus;
use support::{Answer, Fake, eventually, member, refuse, reply, text};
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

const TIMEOUT: Duration = Duration::from_secs(5);
const SYSTEMD: &str = "org.freedesktop.systemd1";

/// The properties of a unit, and of those that would come with it.
type Properties = Vec<(String, OwnedVariant)>;
type Auxiliary = Vec<(String, Properties)>;

/// A program that writes the variables it was given into the file beside it.
fn program(folder: &std::path::Path) -> (PathBuf, PathBuf) {
    let (program, told) = (folder.join("asya-drive"), folder.join("told"));
    let script = format!(
        "#!/bin/sh\necho \"$XDG_ACTIVATION_TOKEN|$DESKTOP_STARTUP_ID\" > '{0}.new'\nmv '{0}.new' '{0}'\n",
        told.display()
    );
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    (program, told)
}

async fn window(bus: &TestBus, program: PathBuf, grace: Duration) -> Window {
    let session = bus.connect().await.unwrap();
    Window::new(session, program, Surroundings::Native).with_timeouts(TIMEOUT, grace)
}

#[tokio::test]
async fn an_open_window_is_raised_with_the_token() {
    let bus = TestBus::builder().start_or_fail();
    let open = Fake::start(&bus, APPLICATION_ID, |call| reply(call, &())).await;
    let window = window(&bus, "/nowhere/asya-drive".into(), TIMEOUT).await;
    let token = ActivationToken::new("kwin-7");
    assert_eq!(window.raise(token.as_ref()).await.unwrap(), Raised::Open);
    assert_eq!(window.raise(None).await.unwrap(), Raised::Open);
    let calls = open.called("Activate", 2).await;
    let (data,): (HashMap<String, OwnedVariant>,) = calls[0].body().deserialize().unwrap();
    assert_eq!(text(&data, "activation-token"), "kwin-7");
    assert_eq!(text(&data, "desktop-startup-id"), "kwin-7");
    let (data,): (HashMap<String, OwnedVariant>,) = calls[1].body().deserialize().unwrap();
    assert!(data.is_empty());
}

/// Its process is there: a second one would only hand over to it, or stand beside it.
#[tokio::test]
async fn a_window_that_does_not_answer_is_not_started_again() {
    let bus = TestBus::builder().start_or_fail();
    let folder = tempfile::tempdir().unwrap();
    let (program, told) = program(folder.path());
    let _open = Fake::start(&bus, APPLICATION_ID, |_| Answer::Silence).await;
    let session = bus.connect().await.unwrap();
    let window = Window::new(session, program, Surroundings::Native)
        .with_timeouts(Duration::from_millis(100), TIMEOUT);
    assert!(matches!(
        window.raise(None).await,
        Err(NoWindow::NotRaised(Unavailable::NotAnswering { .. }))
    ));
    assert!(!told.exists());
}

#[tokio::test]
async fn without_a_window_the_program_is_started() {
    let bus = TestBus::builder().start_or_fail();
    let folder = tempfile::tempdir().unwrap();
    let (program, told) = program(folder.path());
    let window = window(&bus, program, TIMEOUT).await;
    let token = ActivationToken::new("a $b %h");
    assert_eq!(window.raise(token.as_ref()).await.unwrap(), Raised::Started);
    eventually(|| told.exists()).await;
    assert_eq!(std::fs::read_to_string(&told).unwrap(), "a $b %h|a $b %h\n");
}

/// A machine with only the daemon.
#[tokio::test]
async fn without_a_program_there_is_no_window() {
    let bus = TestBus::builder().start_or_fail();
    let window = window(&bus, "/nowhere/asya-drive".into(), TIMEOUT).await;
    assert!(matches!(
        window.raise(None).await,
        Err(NoWindow::NotStarted(FallbackFailure::NotInstalled))
    ));
}

#[tokio::test]
async fn systemd_starts_it_in_a_unit_of_its_own() {
    let bus = TestBus::builder().start_or_fail();
    let folder = tempfile::tempdir().unwrap();
    let (program, told) = program(folder.path());
    let unit = OwnedObjectPath::try_from("/org/freedesktop/systemd1/unit/window").unwrap();
    let systemd = Fake::start(&bus, SYSTEMD, move |call| match member(call).as_str() {
        "StartTransientUnit" | "GetUnit" => reply(call, &unit),
        // It runs.
        "Get" => reply(call, &Variant::from(0_i32)),
        "Unref" => reply(call, &()),
        _ => refuse(call, "org.freedesktop.DBus.Error.UnknownMethod"),
    })
    .await;
    let window = window(&bus, program.clone(), Duration::from_millis(50)).await;
    let token = ActivationToken::new("t");
    assert_eq!(window.raise(token.as_ref()).await.unwrap(), Raised::Started);
    let calls = systemd.called("StartTransientUnit", 1).await;
    let (name, mode, properties, _): (String, String, Properties, Auxiliary) =
        calls[0].body().deserialize().unwrap();
    assert!(
        name.starts_with("app-io.github.dogusp.AsyaDrive@") && name.ends_with(".service"),
        "{name}"
    );
    assert_eq!(mode, "fail");
    let of = |wanted: &str| {
        let (_, value) = properties.iter().find(|(name, _)| name == wanted).unwrap();
        format!("{value:?}")
    };
    assert!(of("ExecStartEx").contains(&program.display().to_string()));
    let environment = of("Environment");
    assert!(
        environment.contains("XDG_ACTIVATION_TOKEN=t")
            && environment.contains("DESKTOP_STARTUP_ID=t"),
        "{environment}"
    );
    // The daemon itself started nothing.
    assert!(!told.exists());
}
