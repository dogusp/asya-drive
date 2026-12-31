//! What a program does that keeps its memory private, as the daemon does: in a test binary of its own, as that is so for
//! the whole process.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod support;

use std::{collections::HashMap, fs::File, path::PathBuf, time::Duration};

use asya_drive_desktop::{
    Browser, FallbackFailure, Launcher, NoBrowser, NotOpened, Opened, PortalFailure, SignInAddress,
    Surroundings, Unavailable,
    files::{FileManager, NoFileManager, NotShown, ShownBy},
};
use asya_drive_test_bus::TestBus;
use rustix::process::{DumpableBehavior, set_dumpable_behavior};
use support::{Fake, Options, reply, respond};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const MANAGER: &str = "org.freedesktop.FileManager1";
const TIMEOUT: Duration = Duration::from_secs(5);

fn keep_memory_private() {
    set_dumpable_behavior(DumpableBehavior::NotDumpable).unwrap();
}

/// A portal that does whatever it is asked, so a test sees whether it was.
async fn portal(bus: &TestBus) -> Fake {
    Fake::start(bus, PORTAL, |call| {
        let body = call.body();
        let options = if call.header().member().unwrap().as_str() == "OpenURI" {
            body.deserialize::<(String, String, Options)>().unwrap().2
        } else {
            let asked = body.deserialize::<(String, zbus::OwnedFd, Options)>();
            asked.unwrap().2
        };
        respond(call, &options, 0, HashMap::<&str, zbus::Variant<'_>>::new())
    })
    .await
}

fn address() -> SignInAddress {
    SignInAddress::new("https://login.microsoftonline.com/common/oauth2/v2.0/authorize?state=s")
        .unwrap()
}

/// `xdg-open`, which ends with `status`.
fn xdg_open(status: u8) -> Launcher {
    Launcher {
        program: PathBuf::from("/bin/sh"),
        arguments: vec!["-c".into(), format!("exit {status}").into()],
    }
}

async fn browser(bus: &TestBus, fallback: Option<Launcher>) -> Browser {
    Browser::new(bus.connect().await.unwrap())
        .with_fallback(fallback)
        .with_portal_timeout(TIMEOUT)
        .with_call_timeout(TIMEOUT)
        .with_unit_environment(Vec::new())
}

#[tokio::test]
async fn a_page_is_opened_without_asking_the_portal() {
    keep_memory_private();
    let bus = TestBus::builder().start_or_fail();
    let portal = portal(&bus).await;
    let native = browser(&bus, Some(xdg_open(0))).await;
    let opened = native.open(&address()).await.unwrap();
    assert_eq!(opened, Opened::XdgOpenProcess);

    let failing = browser(&bus, Some(xdg_open(3))).await;
    let result = failing.open(&address()).await;
    assert!(
        matches!(
            result,
            Err(NotOpened::Failed(NoBrowser {
                portal: PortalFailure::NotForUs,
                fallback: Some(FallbackFailure::Exited(3)),
            }))
        ),
        "{result:?}"
    );
    assert!(portal.calls("OpenURI").is_empty());

    // In the Flatpak the portal sees the sandbox, and is the only way.
    let sandboxed = browser(&bus, None).await;
    assert_eq!(sandboxed.open(&address()).await.unwrap(), Opened::Portal);
    assert_eq!(portal.calls("OpenURI").len(), 1);
}

#[tokio::test]
async fn a_folder_is_shown_without_asking_the_portal() {
    keep_memory_private();
    let bus = TestBus::builder().start_or_fail();
    let portal = portal(&bus).await;
    let folder = tempfile::tempdir().unwrap();
    let open = || File::open(folder.path()).unwrap();
    let native = FileManager::new(bus.connect().await.unwrap(), Surroundings::Native)
        .with_timeouts(TIMEOUT, TIMEOUT);

    let result = native.open_folder(open(), None).await;
    assert!(
        matches!(
            result,
            Err(NotShown::Failed(NoFileManager {
                portal: PortalFailure::NotForUs,
                file_manager: Some(Unavailable::Missing { .. }),
            }))
        ),
        "{result:?}"
    );
    let manager = Fake::start(&bus, MANAGER, |call| reply(call, &())).await;
    let shown = native.open_folder(open(), None).await.unwrap();
    assert_eq!(shown, ShownBy::FileManager);
    let shown = native.show_in_folder(open(), open(), None).await.unwrap();
    assert_eq!(shown, ShownBy::FileManager);
    assert_eq!(manager.calls("ShowFolders").len(), 1);
    assert_eq!(manager.calls("ShowItems").len(), 1);
    assert!(portal.calls("OpenFile").is_empty() && portal.calls("OpenDirectory").is_empty());

    let sandboxed = FileManager::new(bus.connect().await.unwrap(), Surroundings::Flatpak)
        .with_timeouts(TIMEOUT, TIMEOUT);
    let shown = sandboxed.open_folder(open(), None).await.unwrap();
    assert_eq!(shown, ShownBy::Portal);
}
