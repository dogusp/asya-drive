//! Windows and macOS: a daemon and its clients over a pipe or a socket of the test's own, both in this test program,
//! which therefore is "our own program" on both sides unless a test says otherwise.

#![cfg(not(target_os = "linux"))]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests and their helpers: a panic is how a test fails"
)]

use std::{fs::File, io::Write as _, path::PathBuf, sync::Arc, time::Duration};

#[cfg(unix)]
use std::os::fd::AsFd as _;
#[cfg(windows)]
use std::os::windows::io::AsHandle as _;

use asya_drive_ipc::{
    About, Activation, CallerPolicy, DaemonClient, DaemonError, DaemonInterface, Error, Event,
    OwnerCheck, OwnerError, Place, Registration, Route, Signals, Verification, connect_on, serve,
    testing::{FakeBackend, FakeState},
    types::{InstallKind, SignInStep},
    watch_owner,
};
use futures_util::StreamExt as _;
use tempfile::TempDir;

const TIMEOUT: Duration = Duration::from_secs(10);

/// A place of the test's own, and the core behind the daemon there.
struct Daemon {
    folder: TempDir,
    core: Arc<FakeBackend>,
}

impl Daemon {
    fn new() -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            core: Arc::new(FakeBackend::default()),
        }
    }

    fn place(&self) -> Place {
        Place::for_tests(self.folder.path())
    }

    async fn serve(&self) -> Registration {
        let daemon = DaemonInterface::with_fake("1.2.3", Arc::clone(&self.core));
        serve(&self.place(), daemon).await.unwrap()
    }

    /// A way of its own, as another program has.
    fn route(&self) -> Route {
        Route::to(self.place(), self.folder.path().join("no-such-program"))
    }

    async fn client(&self) -> DaemonClient {
        connect_on(&self.route(), &check(), Activation::Never)
            .await
            .unwrap()
    }

    async fn until_told(&self, call: &str, times: usize) {
        let told = async {
            while self
                .core
                .state()
                .calls
                .iter()
                .filter(|known| *known == call)
                .count()
                < times
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        within(told).await;
    }
}

fn check() -> OwnerCheck {
    OwnerCheck::trusting(std::env::current_exe().unwrap())
}

async fn within<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(TIMEOUT, what).await.expect("in time")
}

async fn next_member(signals: &mut Signals) -> Option<String> {
    let signal = within(signals.next()).await?;
    Some(signal.header().member().unwrap().to_string())
}

#[tokio::test]
async fn a_client_calls_the_daemon() {
    let daemon = Daemon::new();
    let _registration = daemon.serve().await;
    let client = daemon.client().await;
    assert_eq!(client.version().await.unwrap(), "1.2.3");
    assert_eq!(client.list_accounts().await.unwrap(), []);
    assert_eq!(client.owner().verification(), Verification::Program);
}

/// The calls about SharePoint libraries go the same way, and one of a daemon without them says so.
#[tokio::test]
async fn a_client_asks_about_libraries() {
    let daemon = Daemon::new();
    let _registration = daemon.serve().await;
    let client = daemon.client().await;
    assert_eq!(client.list_libraries().await.unwrap(), []);
    let id = "a".repeat(32);
    let refused = client.sites_access(&id, true).await.unwrap_err();
    assert!(matches!(
        refused.daemon_error(),
        Some(DaemonError::UnknownAccount(_))
    ));
    daemon.core.state().libraries.unsupported = true;
    let refused = client.list_libraries().await;
    assert!(
        matches!(refused, Err(Error::NotSupported(_))),
        "{refused:?}"
    );
}

/// More than a pipe holds at once, both ways at the same time.
#[tokio::test]
async fn long_messages_arrive_whole() {
    let daemon = Daemon::new();
    let address = "a".repeat(1_000_000);
    *daemon.core.state() = FakeState {
        address: address.clone(),
        ..FakeState::default()
    };
    let _registration = daemon.serve().await;
    let client = daemon.client().await;
    let id = daemon.core.state().operation_id.clone();
    let asked = (0..4).map(|_| client.sign_in_address(&id));
    for answer in within(futures_util::future::join_all(asked)).await {
        assert_eq!(answer.unwrap().len(), address.len());
    }
}

#[tokio::test]
async fn nobody_answers_where_no_daemon_is() {
    let daemon = Daemon::new();
    let refused = connect_on(&daemon.route(), &check(), Activation::Never).await;
    assert!(matches!(refused, Err(Error::NotRunning)), "{refused:?}");
    // Nor is there one to start.
    let refused = connect_on(&daemon.route(), &check(), Activation::Allow).await;
    assert!(matches!(refused, Err(Error::NotRunning)), "{refused:?}");
}

#[tokio::test]
async fn one_daemon_at_a_time_has_the_place() {
    let daemon = Daemon::new();
    let first = daemon.serve().await;
    let client = daemon.client().await;
    let second = serve(&daemon.place(), DaemonInterface::for_tests("2")).await;
    assert!(matches!(second, Err(Error::AlreadyRunning)), "{second:?}");
    assert_eq!(client.version().await.unwrap(), "1.2.3");

    // The next has it at once, also while a client of the last still holds on to its connection.
    first.release().await.unwrap();
    let _next = serve(&daemon.place(), DaemonInterface::for_tests("2"))
        .await
        .unwrap();
    let gone = client.version().await;
    assert!(matches!(gone, Err(Error::NotRunning)), "{gone:?}");
    assert_eq!(daemon.client().await.version().await.unwrap(), "2");
}

#[tokio::test]
async fn a_way_leads_to_the_daemon_of_the_moment() {
    let daemon = Daemon::new();
    let route = daemon.route();
    let first = daemon.serve().await;
    let known = check().check(&route, None).await.unwrap();
    assert_eq!(check().check(&route, Some(&known)).await.unwrap(), known);
    first.release().await.unwrap();
    let nobody = within(async {
        loop {
            match check().check(&route, Some(&known)).await {
                Ok(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                Err(error) => break error,
            }
        }
    });
    assert!(matches!(nobody.await, OwnerError::NotRunning));

    let _next = daemon.serve().await;
    let next = check().check(&route, Some(&known)).await.unwrap();
    assert_ne!(next, known);
    assert!(!known.is_on(&route));
    let stale = DaemonClient::new(&route, known).await;
    assert!(matches!(stale, Err(Error::NotOurs(OwnerError::OtherBus))));
}

#[tokio::test]
async fn another_program_in_the_daemons_place_is_not_spoken_to() {
    let daemon = Daemon::new();
    let _registration = daemon.serve().await;
    let other = daemon.folder.path().join("asya-drived");
    std::fs::write(&other, "").unwrap();
    for program in [other, PathBuf::from("no-such-program")] {
        let refused = OwnerCheck::trusting(program)
            .check(&daemon.route(), None)
            .await;
        let Err(OwnerError::OtherProgram { program }) = refused else {
            panic!("{refused:?}");
        };
        let this = std::env::current_exe().unwrap();
        assert_eq!(program.file_name(), this.file_name());
    }
    assert_eq!(daemon.core.state().calls, Vec::<String>::new());
}

#[tokio::test]
async fn another_program_may_not_make_the_calls_of_our_own() {
    let daemon = Daemon::new();
    let about = About {
        version: "1".to_owned(),
        redirect_uri: "http://localhost".to_owned(),
    };
    let policy = CallerPolicy::trusting([daemon.folder.path().join("asya-drive")]);
    let interface = DaemonInterface::new(about, Arc::clone(&daemon.core) as _, policy);
    let _registration = serve(&daemon.place(), interface).await.unwrap();
    let client = daemon.client().await;
    client.list_accounts().await.unwrap();
    let refused = client.quit().await;
    assert!(matches!(refused, Err(Error::NotAllowed(_))), "{refused:?}");
    let refused = client.check_new_version().await;
    assert!(matches!(refused, Err(Error::NotAllowed(_))), "{refused:?}");
    let refused = client.cancel_new_version().await;
    assert!(matches!(refused, Err(Error::NotAllowed(_))), "{refused:?}");
    let refused = client.stop_library(&"a".repeat(32)).await;
    assert!(matches!(refused, Err(Error::NotAllowed(_))), "{refused:?}");
    assert_eq!(client.install_kind().await.unwrap(), InstallKind::Source);
    assert_eq!(client.released_at().await.unwrap(), None);
    assert_eq!(daemon.core.state().calls, ["ListAccounts()"]);
}

#[tokio::test]
async fn events_reach_everybody_and_a_sign_in_only_its_own_client() {
    let daemon = Daemon::new();
    let registration = daemon.serve().await;
    let (one, other) = (daemon.client().await, daemon.client().await);
    let (mut ones, mut others) = (one.signals().await.unwrap(), other.signals().await.unwrap());
    one.begin_sign_in("onedrive", None).await.unwrap();
    let caller = daemon
        .core
        .state()
        .callers
        .last()
        .cloned()
        .unwrap()
        .unwrap();

    let saved = SignInStep::Saved {
        account: "1".to_owned(),
        goes_on: false,
    };
    registration.emit(&Event::SignInProgress {
        to: caller.try_into().unwrap(),
        id: "7".to_owned(),
        step: saved.clone(),
    });
    registration.emit(&Event::AccountsChanged);
    let step = within(ones.next()).await.unwrap();
    assert_eq!(Signals::sign_in_step(&step), Some(("7".to_owned(), saved)));
    assert_eq!(next_member(&mut ones).await.unwrap(), "AccountsChanged");
    assert_eq!(next_member(&mut others).await.unwrap(), "AccountsChanged");
}

#[tokio::test]
async fn the_core_hears_when_a_client_leaves() {
    let daemon = Daemon::new();
    let _registration = daemon.serve().await;
    let (one, other) = (daemon.client().await, daemon.client().await);
    one.begin_sign_in("onedrive", None).await.unwrap();
    let who = daemon.core.state().callers.last().cloned().unwrap();
    drop(one);
    daemon.until_told("CallerLeft()", 1).await;
    assert_eq!(daemon.core.state().callers.last(), Some(&who));
    other.version().await.unwrap();
}

/// A client that reads nothing holds nobody else up, and in the end is let go of.
#[tokio::test]
async fn a_client_that_hangs_holds_nobody_up() {
    let daemon = Daemon::new();
    let registration = daemon.serve().await;
    let client = daemon.client().await;
    let mut signals = client.signals().await.unwrap();
    // This one's queue of signals is never read, so its connection stops reading.
    let stuck = daemon.client().await;
    let _unread = stuck.signals().await.unwrap();
    let account = "a".repeat(32);
    let mut sent = 0;
    within(async {
        while !daemon
            .core
            .state()
            .calls
            .contains(&"CallerLeft()".to_owned())
        {
            for _ in 0..64 {
                registration.emit(&Event::AccountChanged(account.clone()));
            }
            for _ in 0..64 {
                assert_eq!(next_member(&mut signals).await.unwrap(), "AccountChanged");
            }
            sent += 64;
        }
    })
    .await;
    assert!(sent > 0);
    client.version().await.unwrap();
}

#[tokio::test]
async fn the_last_words_arrive() {
    let daemon = Daemon::new();
    let registration = daemon.serve().await;
    let client = daemon.client().await;
    let mut signals = client.signals().await.unwrap();
    registration.emit(&Event::Quitting);
    registration.release().await.unwrap();
    assert_eq!(next_member(&mut signals).await.unwrap(), "Quitting");
    assert_eq!(next_member(&mut signals).await, None);
}

/// An answer that is still being worked on when the daemon stops is given.
#[tokio::test]
async fn an_answer_under_way_arrives_when_the_daemon_stops() {
    let daemon = Daemon::new();
    let hold = Arc::new(tokio::sync::Notify::new());
    daemon.core.state().hold = Some(Arc::clone(&hold));
    let registration = daemon.serve().await;
    let client = daemon.client().await;
    let asked = tokio::spawn(async move { client.begin_sign_in("onedrive", None).await });
    daemon.until_told("BeginSignIn(onedrive, )", 1).await;
    let (released, ()) = tokio::join!(registration.release(), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        hold.notify_one();
    });
    released.unwrap();
    asked.await.unwrap().unwrap();
}

#[tokio::test]
async fn files_are_handed_over() {
    let daemon = Daemon::new();
    let _registration = daemon.serve().await;
    let client = daemon.client().await;

    let path = daemon.folder.path().join("client.json");
    std::fs::write(&path, "made up").unwrap();
    let file = File::open(&path).unwrap();
    #[cfg(unix)]
    client.read_client_file(file.as_fd()).await.unwrap();
    #[cfg(windows)]
    client.read_client_file(file.as_handle()).await.unwrap();

    // A secret comes through a pipe, never from the disk.
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(b"typed").unwrap();
    drop(writer);
    #[cfg(unix)]
    client.check_client("1", reader.as_fd()).await.unwrap();
    #[cfg(windows)]
    client.check_client("1", reader.as_handle()).await.unwrap();
    assert_eq!(daemon.core.state().received, ["made up", "typed"]);
}

/// A number that is no open file of the caller's gives the daemon nothing, whatever it stands for.
#[cfg(windows)]
#[tokio::test]
async fn a_number_that_is_no_file_is_refused() {
    let daemon = Daemon::new();
    let _registration = daemon.serve().await;
    let client = daemon.client().await;
    // The process itself, its thread, nothing, one nobody has, and one too long for a handle.
    for number in [u64::MAX, u64::MAX - 1, 0, 0x00ff_fff0, 1 << 40] {
        let answer = client
            .connection()
            .call_method(
                Some(client.owner().unique_name().to_owned()),
                asya_drive_ipc::OBJECT_PATH,
                Some(asya_drive_ipc::INTERFACE),
                "ReadClientFile",
                &(number,),
            )
            .await;
        let zbus::Error::MethodError(name, ..) = answer.unwrap_err() else {
            panic!("{number}: not the daemon's own answer");
        };
        assert!(name.ends_with(".InvalidArgument"), "{number}: {name}");
    }
    assert_eq!(daemon.core.state().received, Vec::<String>::new());
}

#[tokio::test]
async fn coming_and_going_is_watched() {
    let daemon = Daemon::new();
    let route = daemon.route();
    let mut owners = watch_owner(&route).await.unwrap();
    assert_eq!(within(owners.next()).await.unwrap(), None);

    let registration = daemon.serve().await;
    assert!(within(owners.next()).await.unwrap().is_some());

    // Once connected, the end is told at once and not looked for.
    let known = check().check(&route, None).await.unwrap();
    registration.release().await.unwrap();
    assert_eq!(within(owners.next()).await.unwrap(), None);
    assert!(!known.is_on(&route));

    let _next = daemon.serve().await;
    assert!(within(owners.next()).await.unwrap().is_some());
}
