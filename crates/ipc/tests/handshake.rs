//! The Flatpak's handshake on a private bus: the programs that share a key recognise each other, and every way to pass
//! without it fails. Several connections of this one test stand for several sandboxes: the handshake asks nothing of
//! a process, so it can't tell.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::unused_self,
    reason = "integration tests and their helpers: a panic is how a test fails"
)]

use std::{sync::Arc, time::Duration};

use asya_drive_ipc::{
    About, Activation, BUS_NAME, CallerPolicy, DaemonClient, DaemonError, DaemonInterface, Error,
    Event, HANDSHAKE_INTERFACE, Handshake, HandshakeError, KeyPlace, OBJECT_PATH, OwnerCheck,
    OwnerError, Recognise, Registration, Verification, connect_on, emit, serve,
    testing::FakeBackend,
};
use asya_drive_test_bus::{TestBus, wait_until_unowned};
use futures_util::StreamExt as _;
use tempfile::TempDir;
use tokio::sync::Mutex;
use zbus::{
    Connection, Proxy, interface,
    names::{OwnedUniqueName, WellKnownName},
};

const TIMEOUT: Duration = Duration::from_secs(10);

/// The folder of one Flatpak, and the bus.
struct Flatpak {
    bus: TestBus,
    folder: TempDir,
}

impl Flatpak {
    fn new() -> Self {
        Self {
            bus: TestBus::builder().start_or_fail(),
            folder: tempfile::tempdir().unwrap(),
        }
    }

    fn place(&self) -> KeyPlace {
        KeyPlace::at(self.folder.path())
    }

    fn check(&self) -> OwnerCheck {
        OwnerCheck::handshake(self.place())
    }

    async fn connect(&self) -> Connection {
        self.bus.connect().await.unwrap()
    }

    /// A daemon of this Flatpak, with the key in `place`.
    async fn daemon_with(&self, version: &str, place: KeyPlace) -> (Connection, Registration) {
        let connection = self.connect().await;
        let registration = serve(
            &connection,
            interface_of(version, CallerPolicy::proving(place)),
        )
        .await
        .unwrap();
        (connection, registration)
    }

    async fn daemon(&self, version: &str) -> (Connection, Registration) {
        self.daemon_with(version, self.place()).await
    }

    async fn refused(&self, client: &Connection) -> OwnerError {
        self.check().check(client, None).await.unwrap_err()
    }
}

fn interface_of(version: &str, policy: CallerPolicy) -> DaemonInterface {
    DaemonInterface::new(
        About {
            version: version.to_owned(),
            redirect_uri: "http://localhost".to_owned(),
        },
        Arc::new(FakeBackend::default()),
        policy,
    )
}

/// The handshake of whoever `to` is, called by hand.
async fn by_hand(from: &Connection, to: &OwnedUniqueName) -> Proxy<'static> {
    Proxy::new(from, to.to_owned(), OBJECT_PATH, HANDSHAKE_INTERFACE)
        .await
        .unwrap()
}

fn unique(connection: &Connection) -> OwnedUniqueName {
    connection.unique_name().unwrap().clone()
}

/// The name of the daemon's own error in a reply.
fn daemon_error(error: &zbus::Error) -> Option<DaemonError> {
    match error {
        zbus::Error::MethodError(name, text, _) => {
            DaemonError::from_reply(name.as_str(), text.as_deref().unwrap_or_default())
        }
        _ => None,
    }
}

#[tokio::test]
async fn the_programs_of_one_flatpak_recognise_each_other() {
    let flatpak = Flatpak::new();
    let (daemon, _registration) = flatpak.daemon("1.1.0").await;
    let client = flatpak.connect().await;
    let connected = connect_on(&client, &flatpak.check(), Activation::Never)
        .await
        .unwrap();
    assert_eq!(connected.owner().verification(), Verification::Handshake);
    assert_eq!(
        connected.owner().unique_name(),
        daemon.unique_name().unwrap()
    );
    assert_eq!(connected.version().await.unwrap(), "1.1.0");
    // A call for any admitted caller, and one for our own programs only.
    connected.list_accounts().await.unwrap();
    connected.take_requested_page().await.unwrap();
}

/// `xdg-dbus-proxy` lets a signal for one connection out of the daemon's sandbox only when that connection has a name
/// the application may talk to.
#[tokio::test]
async fn a_caller_takes_a_name_of_the_application_before_it_proves_itself() {
    let flatpak = Flatpak::new();
    let _daemon = flatpak.daemon("1.1.0").await;
    let client = flatpak.connect().await;
    flatpak.check().check(&client, None).await.unwrap();
    let bus = zbus::fdo::DBusProxy::new(&client).await.unwrap();
    let own = unique(&client)
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");
    let name =
        WellKnownName::try_from(format!("io.github.dogusp.AsyaDrive.Client.c{own}")).unwrap();
    assert_eq!(
        bus.get_name_owner(name.into()).await.unwrap(),
        unique(&client)
    );
}

#[tokio::test]
async fn a_caller_that_did_not_prove_itself_is_refused() {
    let flatpak = Flatpak::new();
    let (daemon, _registration) = flatpak.daemon("1.1.0").await;
    let stranger = flatpak.connect().await;
    let calls = Proxy::new(
        &stranger,
        unique(&daemon),
        OBJECT_PATH,
        asya_drive_ipc::INTERFACE,
    )
    .await
    .unwrap();
    for member in ["ListAccounts", "TakeRequestedPage", "Quit"] {
        let error = calls.call_method(member, &()).await.unwrap_err();
        assert!(
            matches!(daemon_error(&error), Some(DaemonError::NotAllowed(_))),
            "{member}: {error:?}"
        );
    }
    // Another connection that did changes nothing for this one.
    let ours = flatpak.connect().await;
    flatpak.check().check(&ours, None).await.unwrap();
    assert!(calls.call_method("ListAccounts", &()).await.is_err());
}

#[tokio::test]
async fn a_program_with_another_key_neither_passes_nor_is_answered() {
    let flatpak = Flatpak::new();
    let elsewhere = tempfile::tempdir().unwrap();
    let _daemon = flatpak
        .daemon_with("squatter", KeyPlace::at(elsewhere.path()))
        .await;
    let client = flatpak.connect().await;
    // This Flatpak has no key yet, and a squatter's `Hello` makes none here.
    assert!(matches!(
        flatpak.refused(&client).await,
        OwnerError::Handshake(HandshakeError::Key(_))
    ));
    // Now it has one.
    let ours = flatpak.connect().await;
    Handshake::new(flatpak.place(), "io.github.dogusp.AsyaDrive")
        .serve(&ours, OBJECT_PATH)
        .await
        .unwrap();
    let error = flatpak.refused(&client).await;
    assert!(
        matches!(error, OwnerError::Handshake(HandshakeError::NotProven)),
        "{error:?}"
    );
}

/// The native daemon, and one from before the handshake: neither serves it.
#[tokio::test]
async fn a_daemon_without_the_handshake_is_named_as_such() {
    let flatpak = Flatpak::new();
    let daemon = flatpak.connect().await;
    let _registration = serve(&daemon, DaemonInterface::for_tests("1.0.0"))
        .await
        .unwrap();
    let client = flatpak.connect().await;
    let result = connect_on(&client, &flatpak.check(), Activation::Never).await;
    assert!(
        matches!(
            result,
            Err(Error::NotOurs(OwnerError::Handshake(
                HandshakeError::Unknown
            )))
        ),
        "{result:?}"
    );
}

/// What a squatter answers `Hello` with, and what it was sent.
struct Squatter {
    /// Passes `Hello` on to this one, when it is given.
    real: Option<(Connection, OwnedUniqueName)>,
    answer: (Vec<u8>, Vec<u8>),
    asked: Arc<Mutex<Vec<&'static str>>>,
}

#[interface(name = "io.github.dogusp.AsyaDrive.Handshake1")]
impl Squatter {
    async fn hello(&self, random: Vec<u8>) -> (Vec<u8>, Vec<u8>) {
        self.asked.lock().await.push("Hello");
        match &self.real {
            None => self.answer.clone(),
            Some((connection, daemon)) => by_hand(connection, daemon)
                .await
                .call("Hello", &(random,))
                .await
                .unwrap(),
        }
    }

    async fn prove(&self, _proof: Vec<u8>) {
        self.asked.lock().await.push("Prove");
    }
}

/// `squatter` on the bus, as the owner of the daemon's name.
async fn squat(connection: &Connection, squatter: Squatter) {
    connection
        .object_server()
        .at(OBJECT_PATH, squatter)
        .await
        .unwrap();
    // zbus takes calls a moment later.
    tokio::time::timeout(TIMEOUT, async {
        while tokio::time::timeout(
            Duration::from_millis(50),
            connection.call_method(
                connection.unique_name(),
                OBJECT_PATH,
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            ),
        )
        .await
        .is_err()
        {}
    })
    .await
    .unwrap();
    connection.request_name(BUS_NAME).await.unwrap();
}

#[tokio::test]
async fn a_squatter_with_made_up_answers_is_sent_nothing_more() {
    for answer in [
        (vec![1; 32], vec![2; 32]),
        (vec![1; 32], Vec::new()),
        (Vec::new(), Vec::new()),
        (vec![1; 4096], vec![2; 4096]),
    ] {
        let flatpak = Flatpak::new();
        // The key is there: this Flatpak's daemon ran before.
        let (_before, registration) = flatpak.daemon("1.1.0").await;
        registration.release().await.unwrap();
        let asked = Arc::new(Mutex::new(Vec::new()));
        let connection = flatpak.connect().await;
        squat(
            &connection,
            Squatter {
                real: None,
                answer,
                asked: Arc::clone(&asked),
            },
        )
        .await;
        let client = flatpak.connect().await;
        let error = flatpak.refused(&client).await;
        assert!(
            matches!(error, OwnerError::Handshake(HandshakeError::NotProven)),
            "{error:?}"
        );
        assert_eq!(
            *asked.lock().await,
            ["Hello"],
            "no proof of ours to a squatter"
        );
    }
}

/// A program between the two passes every message on, and is not believed: the real daemon answers for the name the
/// squatter has, not for the caller's.
#[tokio::test]
async fn a_program_between_the_two_cannot_pass_the_handshake_on() {
    let flatpak = Flatpak::new();
    let (real, registration) = flatpak.daemon("1.1.0").await;
    // The real daemon stays on the bus and gives only its name up, and serves the handshake still.
    registration.release().await.unwrap();
    let handshake = Handshake::new(flatpak.place(), BUS_NAME);
    handshake.serve(&real, OBJECT_PATH).await.unwrap();

    let asked = Arc::new(Mutex::new(Vec::new()));
    let between = flatpak.connect().await;
    let way = flatpak.connect().await;
    squat(
        &between,
        Squatter {
            real: Some((way.clone(), unique(&real))),
            answer: (Vec::new(), Vec::new()),
            asked: Arc::clone(&asked),
        },
    )
    .await;
    let client = flatpak.connect().await;
    let error = flatpak.refused(&client).await;
    assert!(
        matches!(error, OwnerError::Handshake(HandshakeError::NotProven)),
        "{error:?}"
    );
    assert_eq!(*asked.lock().await, ["Hello"]);
    for connection in [&between, &way, &client] {
        assert!(!handshake.is_proven(&unique(connection)));
    }
}

#[tokio::test]
async fn made_up_proofs_and_bad_arguments_are_refused() {
    let flatpak = Flatpak::new();
    let (daemon, _registration) = flatpak.daemon("1.1.0").await;
    let stranger = flatpak.connect().await;
    let calls = by_hand(&stranger, &unique(&daemon)).await;
    let refused = |error: zbus::Error| daemon_error(&error).unwrap();

    let without_hello = calls
        .call::<_, _, ()>("Prove", &(vec![0_u8; 32],))
        .await
        .unwrap_err();
    assert!(matches!(refused(without_hello), DaemonError::NotAllowed(_)));
    for length in [0_usize, 31, 33, 100_000] {
        let error = calls
            .call::<_, _, (Vec<u8>, Vec<u8>)>("Hello", &(vec![0_u8; length],))
            .await
            .unwrap_err();
        assert!(matches!(refused(error), DaemonError::InvalidArgument(_)));
    }
    // The daemon's own proof, sent back to it.
    let (_, theirs): (Vec<u8>, Vec<u8>) = calls.call("Hello", &(vec![0_u8; 32],)).await.unwrap();
    let reflected = calls
        .call::<_, _, ()>("Prove", &(theirs,))
        .await
        .unwrap_err();
    assert!(matches!(refused(reflected), DaemonError::NotAllowed(_)));
}

/// The daemon ends and another one starts: the same connection of the window recognises it, and proves itself again.
#[tokio::test]
async fn a_daemon_that_started_again_is_recognised_again() {
    let flatpak = Flatpak::new();
    let check = flatpak.check();
    let client = flatpak.connect().await;
    let (first, registration) = flatpak.daemon("1.1.0").await;
    let owner = check.check(&client, None).await.unwrap();
    // Known: nothing is asked again.
    assert_eq!(check.check(&client, Some(&owner)).await.unwrap(), owner);

    // The registration has the connection too.
    drop((first, registration));
    wait_until_unowned(&client, BUS_NAME, TIMEOUT)
        .await
        .unwrap();
    assert!(matches!(
        check.check(&client, Some(&owner)).await,
        Err(OwnerError::NotRunning)
    ));

    let (second, _registration) = flatpak.daemon("1.1.1").await;
    let owner = check.check(&client, Some(&owner)).await.unwrap();
    assert_eq!(owner.unique_name(), second.unique_name().unwrap());
    let connected = DaemonClient::new(&client, owner).await.unwrap();
    connected.take_requested_page().await.unwrap();
}

/// A second daemon that finds the name taken leaves the first one's key as it is.
#[tokio::test]
async fn a_second_daemon_does_not_break_the_first() {
    let flatpak = Flatpak::new();
    let _first = flatpak.daemon("1.1.0").await;
    let second = flatpak.connect().await;
    let result = serve(
        &second,
        interface_of("1.1.0", CallerPolicy::proving(flatpak.place())),
    )
    .await;
    assert!(matches!(result, Err(Error::AlreadyRunning)), "{result:?}");
    let client = flatpak.connect().await;
    flatpak.check().check(&client, None).await.unwrap();
}

/// The key's file was deleted while the daemon runs: the next `Hello` makes another.
#[tokio::test]
async fn a_key_that_was_deleted_is_made_again() {
    let flatpak = Flatpak::new();
    let _daemon = flatpak.daemon("1.1.0").await;
    std::fs::remove_file(flatpak.folder.path().join("handshake-key")).unwrap();
    let client = flatpak.connect().await;
    flatpak.check().check(&client, None).await.unwrap();
}

/// No folder for the key: the daemon runs, and says that it can't take part.
#[tokio::test]
async fn a_daemon_that_cannot_have_a_key_still_runs() {
    let flatpak = Flatpak::new();
    let _daemon = flatpak
        .daemon_with("1.1.0", KeyPlace::at(flatpak.folder.path().join("none")))
        .await;
    let client = flatpak.connect().await;
    let error = flatpak.refused(&client).await;
    assert!(
        matches!(error, OwnerError::Handshake(HandshakeError::Refused(_))),
        "{error:?}"
    );
}

/// An owner that takes the call and never answers costs the check's time, once.
#[tokio::test]
async fn an_owner_that_does_not_answer_is_given_up() {
    struct Silent;

    #[interface(name = "io.github.dogusp.AsyaDrive.Handshake1")]
    impl Silent {
        async fn hello(&self, _random: Vec<u8>) -> (Vec<u8>, Vec<u8>) {
            std::future::pending().await
        }
    }

    let flatpak = Flatpak::new();
    let silent = flatpak.connect().await;
    silent
        .object_server()
        .at(OBJECT_PATH, Silent)
        .await
        .unwrap();
    silent.request_name(BUS_NAME).await.unwrap();
    let client = flatpak.connect().await;
    let result = flatpak
        .check()
        .with_timeout(Duration::from_millis(300))
        .check(&client, None)
        .await;
    assert!(matches!(result, Err(OwnerError::TimedOut)), "{result:?}");
}

/// The proof is for one well-known name: a window's handshake says nothing of the daemon.
#[tokio::test]
async fn the_handshake_of_one_service_is_none_of_another() {
    let flatpak = Flatpak::new();
    let window = flatpak.connect().await;
    Handshake::new(flatpak.place(), "io.github.dogusp.AsyaDrive")
        .serve(&window, OBJECT_PATH)
        .await
        .unwrap();
    let client = flatpak.connect().await;
    let owner = unique(&window);
    let ask = |service| Recognise {
        owner: &owner,
        service,
        path: OBJECT_PATH,
    };
    ask("io.github.dogusp.AsyaDrive")
        .check(&client, &flatpak.place())
        .await
        .unwrap();
    assert!(matches!(
        ask(BUS_NAME).check(&client, &flatpak.place()).await,
        Err(HandshakeError::NotProven)
    ));
}

/// The key is in no message: neither in what the daemon and its caller send each other nor in what comes after.
/// In the `AppImage` the daemon asks the program that mounts for a proof too, which serves its object elsewhere.
#[tokio::test]
async fn the_program_that_mounts_is_recognised_at_its_own_place() {
    const NAME: &str = "io.github.dogusp.AsyaDrive.Mount";
    const PATH: &str = "/io/github/dogusp/AsyaDrive/Mount";

    let flatpak = Flatpak::new();
    let check = flatpak.check().of(NAME, PATH, "asya-drive-mount.service");
    let daemon = flatpak.connect().await;
    let nobody = check.check(&daemon, None).await;
    assert!(matches!(nobody, Err(OwnerError::NotRunning)), "{nobody:?}");

    let mount = flatpak.connect().await;
    Handshake::new(flatpak.place(), NAME)
        .serve(&mount, PATH)
        .await
        .unwrap();
    mount.request_name(NAME).await.unwrap();
    let owner = check.check(&daemon, None).await.unwrap();
    assert_eq!(owner.unique_name(), &unique(&mount));
    assert_eq!(owner.verification(), Verification::Handshake);

    // One with another key is none of ours.
    let elsewhere = tempfile::tempdir().unwrap();
    mount.release_name(NAME).await.unwrap();
    let stranger = flatpak.connect().await;
    Handshake::new(KeyPlace::at(elsewhere.path()), NAME)
        .serve(&stranger, PATH)
        .await
        .unwrap();
    stranger.request_name(NAME).await.unwrap();
    let refused = check.check(&daemon, Some(&owner)).await;
    assert!(
        matches!(refused, Err(OwnerError::Handshake(_))),
        "{refused:?}"
    );
}

#[tokio::test]
async fn the_key_does_not_cross_the_bus() {
    let flatpak = Flatpak::new();
    let watcher = flatpak.connect().await;
    zbus::fdo::MonitoringProxy::new(&watcher)
        .await
        .unwrap()
        .become_monitor(&[], 0)
        .await
        .unwrap();
    let mut seen = zbus::MessageStream::from(&watcher);

    let (daemon, _registration) = flatpak.daemon("1.1.0").await;
    let client = flatpak.connect().await;
    flatpak.check().check(&client, None).await.unwrap();
    emit(&daemon, Event::Quitting).await.unwrap();

    let key = std::fs::read(flatpak.folder.path().join("handshake-key")).unwrap();
    let mut handshake = 0;
    loop {
        let message = tokio::time::timeout(TIMEOUT, seen.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            !message
                .data()
                .bytes()
                .windows(key.len())
                .any(|part| part == key),
            "{message:?}"
        );
        let header = message.header();
        handshake += usize::from(
            header
                .interface()
                .is_some_and(|interface| interface.as_str() == HANDSHAKE_INTERFACE),
        );
        if header
            .member()
            .is_some_and(|member| member.as_str() == "Quitting")
        {
            break;
        }
    }
    assert_eq!(handshake, 2, "Hello and Prove were seen");
}
