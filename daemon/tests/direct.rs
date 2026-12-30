//! The daemon's service in-process on Windows and a Mac, in a place of the test's own and with a password store in
//! memory: how it starts, stops and gives up.

#![cfg(not(target_os = "linux"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests and their helpers: a panic is how a test fails"
)]

use std::{path::PathBuf, sync::Arc, time::Duration};

use asya_drive_core::{MicrosoftOnline, Timing};
use asya_drive_ipc::{
    Activation, CallerPolicy, DaemonClient, Error as IpcError, OwnerCheck, Place, Route,
    connect_on,
    types::{AccountSummary, SecretStoreAvailability},
};
use asya_drive_secrets::InMemory;
use asya_drived::{
    exit::Status,
    machine::Here,
    service::{Limits, RunError, Setup, Stop, run_on},
};
use tempfile::TempDir;
use tokio::{sync::oneshot, task::JoinHandle};

const TIMEOUT: Duration = Duration::from_secs(20);

/// This test program, which stands for the daemon and for its clients.
fn this_program() -> PathBuf {
    std::env::current_exe().unwrap()
}

/// A user with a folder for all that is theirs.
struct User(TempDir);

impl User {
    fn new() -> Self {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("home")).unwrap();
        Self(folder)
    }

    fn place(&self) -> Place {
        Place::for_tests(self.0.path())
    }

    fn state(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    /// Without a desktop: a test shows no icon and no notification. Nothing here signs in, so the services are
    /// never asked.
    fn setup(&self, state: &str) -> Setup {
        Setup {
            limits: Limits::default(),
            state_folder: self.state(state),
            here: Here::with_home(&self.0.path().join("home")),
            callers: CallerPolicy::trusting([this_program()]),
            microsoft: Arc::new(MicrosoftOnline),
            timing: Timing::default(),
            desktop: None,
            store: InMemory::default().store(),
        }
    }

    /// A daemon that runs until the sender says so, or is dropped.
    fn daemon(&self) -> (oneshot::Sender<()>, JoinHandle<Result<Stop, RunError>>) {
        let (stop, stopped) = oneshot::channel::<()>();
        let (place, setup) = (self.place(), self.setup("state"));
        let stopped = async {
            let _ = stopped.await;
            Stop::SessionEnds
        };
        let running = tokio::spawn(async move { run_on(&place, stopped, setup).await });
        (stop, running)
    }

    /// Once the daemon is there.
    async fn client(&self) -> DaemonClient {
        let route = Route::to(self.place(), self.0.path().join("no-such-program"));
        let check = OwnerCheck::trusting(this_program());
        within(async {
            loop {
                if let Ok(client) = connect_on(&route, &check, Activation::Never).await {
                    return client;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
    }
}

async fn within<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(TIMEOUT, what).await.unwrap()
}

#[tokio::test]
async fn it_serves_until_stopped_and_then_leaves_its_place() {
    let user = User::new();
    let (stop, running) = user.daemon();
    let client = user.client().await;
    assert_eq!(client.version().await.unwrap(), asya_drived::VERSION);
    assert_eq!(client.redirect_uri().await.unwrap(), "http://localhost");
    assert_eq!(
        client.list_accounts().await.unwrap(),
        Vec::<AccountSummary>::new()
    );
    let store = client.check_secret_store().await.unwrap();
    assert_eq!(store.state, SecretStoreAvailability::Available);
    assert!(user.state("state").is_dir());
    stop.send(()).unwrap();
    let reason = within(running).await.unwrap().unwrap();
    assert_eq!(reason, Stop::SessionEnds);
    // The place is free for the next one.
    let (_stop, next) = user.daemon();
    let client = user.client().await;
    assert_eq!(client.version().await.unwrap(), asya_drived::VERSION);
    next.abort();
}

#[tokio::test]
async fn it_stops_when_it_is_asked_to_quit() {
    let user = User::new();
    let (_stop, running) = user.daemon();
    user.client().await.quit().await.unwrap();
    assert_eq!(within(running).await.unwrap().unwrap(), Stop::Quit);
}

#[tokio::test]
async fn a_second_one_touches_nothing_and_the_first_stays() {
    let user = User::new();
    let (_stop, running) = user.daemon();
    let client = user.client().await;
    let place = user.place();
    let second = run_on(&place, std::future::pending(), user.setup("another state"));
    let error = within(second).await.unwrap_err();
    assert!(matches!(error, RunError::Ipc(IpcError::AlreadyRunning)));
    assert_eq!(error.exit_status(), Status::AlreadyRunning);
    assert!(!user.state("another state").exists());
    assert_eq!(client.version().await.unwrap(), asya_drived::VERSION);
    running.abort();
}

#[tokio::test]
async fn a_newer_account_file_stops_it_with_its_own_status() {
    let user = User::new();
    std::fs::create_dir(user.state("state")).unwrap();
    let newer = r#"{"version": 99, "accounts": []}"#;
    std::fs::write(user.state("state").join("accounts.json"), newer).unwrap();
    let (_stop, running) = user.daemon();
    let error = within(running).await.unwrap().unwrap_err();
    assert!(matches!(error, RunError::Core(_)), "{error:?}");
    assert_eq!(error.exit_status(), Status::NewerState);
}
