//! Files on demand, over a real bus: the arguments' bounds, odd and many paths, freeing that waits, and a daemon
//! that has none of it.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

use std::{sync::Arc, time::Duration};

use asya_drive_ipc::{
    BUS_NAME, DaemonInterface, DaemonProxy, serve,
    testing::{FakeAccount, FakeBackend, FakeFiles, FakeState, FakeSyncing},
    types::{
        AccountDetails, AccountKind, AccountState, AccountStatus, AccountStorage, AccountSummary,
        AlwaysKept, ChangeFilesAnswer, ChangeFilesResult, FOLDER_PATH_MAX, FilesAnswer, FilesHere,
        FilesMode, FilesNotOpened, FilesResult, FolderCheck, FolderRefusal, FreedUp, FreedUpResult,
        NotOpenedReason, PATHS_MAX, PathRefusal, RefusedPath, StayedFile, StayedReason,
        StorageLevel, WhenOpened, WhenOpenedResult,
    },
};
use asya_drive_test_bus::TestBus;

const ACCOUNT: &str = "0123456789abcdef0123456789abcdef";
const TIMEOUT: Duration = Duration::from_secs(10);

fn account() -> FakeAccount {
    FakeAccount {
        summary: AccountSummary {
            id: ACCOUNT.to_owned(),
            name: "Personal".to_owned(),
            provider: "onedrive".to_owned(),
            kind: AccountKind::Personal,
            email: "ada@example.com".to_owned(),
            state: AccountState::UpToDate,
            setup_finished: true,
        },
        status: AccountStatus::new(AccountState::UpToDate, "ada@example.com".to_owned()),
        storage: AccountStorage {
            used: None,
            total: None,
            level: StorageLevel::Normal,
            updated_at: None,
            checking: false,
            last_error: None,
            used_in_drive: None,
            used_in_trash: None,
        },
        details: AccountDetails {
            client_id: "ad35f57e-0000-0000-0000-000000000000".to_owned(),
            builtin_client_id: true,
            path: None,
        },
    }
}

/// A daemon serving a fake core on a private bus.
async fn daemon() -> (TestBus, Arc<FakeBackend>) {
    let bus = TestBus::builder().start_or_fail();
    let connection = bus.connect().await.unwrap();
    let fake = Arc::new(FakeBackend::new(FakeState {
        accounts: vec![account()],
        ..FakeState::default()
    }));
    let registration = serve(&connection, DaemonInterface::with_fake("1", fake.clone()))
        .await
        .unwrap();
    std::mem::forget(registration);
    (bus, fake)
}

async fn proxy(client: &zbus::Connection) -> DaemonProxy<'static> {
    #[expect(
        clippy::disallowed_methods,
        reason = "tests the daemon's own interface, on a private bus"
    )]
    let proxy = DaemonProxy::new(client, BUS_NAME).await.unwrap();
    proxy
}

/// The name the daemon refused a call under, without the common beginning.
fn refusal<T: std::fmt::Debug>(result: zbus::Result<T>) -> String {
    match result {
        Err(zbus::Error::MethodError(name, _, _)) => {
            let name = name.to_string();
            let own = name.strip_prefix(asya_drive_ipc::ERROR_PREFIX);
            own.unwrap_or_else(|| panic!("{name}")).to_owned()
        }
        other => panic!("{other:?}"),
    }
}

fn paths(paths: &[&[u8]]) -> Vec<Vec<u8>> {
    paths.iter().map(|path| path.to_vec()).collect()
}

/// What each of the three calls about paths is refused with.
async fn refusals(
    proxy: &DaemonProxy<'_>,
    account: &str,
    are: &str,
    paths: &[Vec<u8>],
    tell: &str,
) -> [String; 3] {
    [
        refusal(
            proxy
                .set_always_kept(account, are, paths, true, 0, tell)
                .await,
        ),
        refusal(proxy.free_up_space(account, are, paths, 0, tell).await),
        refusal(proxy.download_now(account, are, paths, tell).await),
    ]
}

#[tokio::test]
async fn arguments_are_checked_before_the_core_sees_them() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let (drive, local) = (paths(&[b"/a"]), paths(&[b"/home/ada/a"]));
    let invalid = "InvalidArgument";
    for account in ["x", "../../etc"] {
        for (are, named) in [("drive", &drive), ("local", &local)] {
            let refused = refusals(&proxy, account, are, named, "answer").await;
            assert_eq!(refused, ["UnknownAccount"; 3], "{account} {are}");
        }
        let calls = [
            refusal(proxy.files_here(account).await),
            refusal(proxy.change_files(account, "everything", false).await),
            refusal(proxy.place_for_files(account, "").await),
            refusal(proxy.keep_everything_in(account, "/a").await),
            refusal(proxy.list_always_kept(account, "", 1).await),
            refusal(proxy.freed_up(account, FakeFiles::CHANGE).await),
            refusal(proxy.stop_fetch(account, 1).await),
            refusal(proxy.files_not_opened(account).await),
            refusal(proxy.dismiss_files_not_opened(account).await),
        ];
        assert_eq!(calls, ["UnknownAccount"; 9], "{account}");
    }
    // Which account a path on a drive belongs to cannot be found out.
    let refused = refusals(&proxy, "", "drive", &drive, "answer").await;
    assert_eq!(refused, ["UnknownAccount"; 3]);
    for (are, named, tell) in [
        ("", &drive, "answer"),
        ("unknown", &drive, "answer"),
        ("Drive", &drive, "answer"),
        ("drive", &drive, ""),
        ("drive", &drive, "unknown"),
        ("drive", &paths(&[b"a"]), "answer"),
        ("drive", &paths(&[b"/a", b"/../b"]), "answer"),
        ("drive", &paths(&[b"/a\xff"]), "answer"),
        ("local", &paths(&[b"--stop"]), "answer"),
        ("local", &paths(&[b"/home/ada/../../etc/passwd"]), "answer"),
        ("local", &paths(&[b"/a\0b"]), "answer"),
        ("local", &vec![b"/a".to_vec(); PATHS_MAX + 1], "answer"),
        // Nothing named by a file manager is never everything.
        ("local", &Vec::new(), "notification"),
    ] {
        let refused = refusals(&proxy, ACCOUNT, are, named, tell).await;
        assert_eq!(refused, [invalid; 3], "{are} {tell} {}", named.len());
    }
    let none: &[Vec<u8>] = &[];
    let nothing = [
        refusal(proxy.free_up_space("", "local", none, 0, "answer").await),
        refusal(
            proxy
                .set_always_kept(ACCOUNT, "drive", none, true, 0, "answer")
                .await,
        ),
        refusal(proxy.download_now(ACCOUNT, "drive", none, "answer").await),
    ];
    assert_eq!(nothing, [invalid; 3]);
    // How it ends could not be asked for.
    let no_account = proxy.free_up_space("", "local", &local, 0, "answer").await;
    assert_eq!(refusal(no_account), invalid);
    let waiting = [
        proxy
            .free_up_space(ACCOUNT, "drive", &drive, 61, "answer")
            .await,
        proxy
            .free_up_space(ACCOUNT, "drive", &drive, 8, "notification")
            .await,
        proxy
            .set_always_kept(ACCOUNT, "drive", &drive, false, 61, "answer")
            .await,
        proxy
            .set_always_kept(ACCOUNT, "drive", &drive, true, 8, "answer")
            .await,
    ];
    assert_eq!(waiting.map(refusal), [invalid; 4]);
    for (files, free_up) in [("", false), ("unknown", false), ("everything", true)] {
        let changed = proxy.change_files(ACCOUNT, files, free_up).await;
        assert_eq!(refusal(changed), invalid, "{files}");
    }
    let long = format!("/{}", "a".repeat(FOLDER_PATH_MAX));
    for path in ["", &long] {
        let kept = proxy.keep_everything_in(ACCOUNT, path).await;
        assert_eq!(refusal(kept), invalid, "{}", path.len());
    }
    let place = proxy.place_for_files(ACCOUNT, &long).await.unwrap();
    assert_eq!(place.reason, Some(FolderRefusal::UnusablePath));
    for (after, limit) in [("", 0), ("", 501), ("../a", 1), ("/a", 1)] {
        let page = proxy.list_always_kept(ACCOUNT, after, limit).await;
        assert_eq!(refusal(page), invalid, "{after} {limit}");
    }
    assert_eq!(refusal(proxy.freed_up(ACCOUNT, "x").await), "UnknownChange");
    let token = FakeSyncing::TOKEN;
    for (given, files, expected) in [
        ("", "everything", "UnknownCheck"),
        ("x", "when_opened", "UnknownCheck"),
        (token, "unknown", invalid),
    ] {
        let setup = proxy.finish_setup_as(ACCOUNT, given, &[], files).await;
        assert_eq!(refusal(setup), expected, "{given} {files}");
    }
    assert!(fake.state().calls.is_empty(), "{:?}", fake.state().calls);
}

#[tokio::test]
async fn a_setup_says_how_files_are_kept() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let token = FakeSyncing::TOKEN;
    let here = proxy.files_here(ACCOUNT).await.unwrap();
    assert_eq!((here.files, here.here_bytes), (FilesMode::Everything, None));
    proxy
        .finish_setup_as(ACCOUNT, token, &["A!2"], "when_opened")
        .await
        .unwrap();
    let here = proxy.files_here(ACCOUNT).await.unwrap();
    assert_eq!(here.files, FilesMode::WhenOpened);
    // Where the system chooses the folder there is none to check.
    proxy
        .finish_setup_as(ACCOUNT, "", &[], "when_opened")
        .await
        .unwrap();
    assert_eq!(
        fake.state().calls,
        [
            format!("FilesHere({ACCOUNT})"),
            format!("FinishSetupAs({ACCOUNT}, {token}, A!2, WhenOpened)"),
            format!("FilesHere({ACCOUNT})"),
            format!("FinishSetupAs({ACCOUNT}, , , WhenOpened)"),
        ]
    );
}

/// Where the system chose the folder, the user says where the files go.
#[tokio::test]
async fn everything_is_kept_in_the_place_that_was_shown() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    fake.state().files.here.files = FilesMode::WhenOpened;
    let proposed = proxy.place_for_files(ACCOUNT, "").await.unwrap();
    assert_eq!(proposed.path.as_deref(), Some("/home/ada/Files"));
    let chosen = proxy.place_for_files(ACCOUNT, "/srv/ada").await.unwrap();
    let path = chosen.path.unwrap();
    let refused = ChangeFilesAnswer {
        place: Some(FolderCheck::refused(FolderRefusal::AnotherDisk)),
        ..ChangeFilesAnswer::new(ChangeFilesResult::PlaceRefused)
    };
    fake.state().files.not_changed = Some(refused.clone());
    let answer = proxy.keep_everything_in(ACCOUNT, &path).await.unwrap();
    assert_eq!(answer, refused);
    fake.state().files.not_changed = None;
    let answer = proxy.keep_everything_in(ACCOUNT, &path).await.unwrap();
    assert_eq!(answer.result, ChangeFilesResult::Ok);
    let here = proxy.files_here(ACCOUNT).await.unwrap();
    assert_eq!(here.files, FilesMode::Everything);
    let kept = format!("KeepEverythingIn({ACCOUNT}, /srv/ada/Files)");
    assert_eq!(
        fake.state().calls,
        [
            format!("PlaceForFiles({ACCOUNT}, )"),
            format!("PlaceForFiles({ACCOUNT}, /srv/ada)"),
            kept.clone(),
            kept,
            format!("FilesHere({ACCOUNT})"),
        ]
    );
}

/// A name can hold anything but a slash and a NUL, and paths of several accounts come in one call.
#[tokio::test]
async fn odd_and_many_paths_arrive_as_they_are() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let odd = paths(&[
        b"/home/ada/OneDrive/--stop",
        b"/home/ada/OneDrive/two\nlines",
        b"/home/ada/Google/$(x) \xff\xfe",
    ]);
    for (kept, call) in [(true, "true"), (false, "false")] {
        fake.state().calls.clear();
        let answer = proxy
            .set_always_kept("", "local", &odd, kept, 0, "notification")
            .await
            .unwrap();
        assert_eq!(answer.result, FilesResult::Taken);
        let state = fake.state();
        assert_eq!(state.files.named, odd);
        assert_eq!(
            state.calls,
            [format!(
                "SetAlwaysKept(, Local, /home/ada/OneDrive/--stop /home/ada/OneDrive/two\\nlines \
                 /home/ada/Google/$(x) \\xff\\xfe, {call}, 0, Notification)"
            )]
        );
    }
    // 3 MB of them.
    let many: Vec<Vec<u8>> = (0..10_000)
        .map(|n| format!("/home/ada/OneDrive/{n:0>280}").into_bytes())
        .collect();
    assert!(many.iter().map(Vec::len).sum::<usize>() > 2_900_000);
    let answer = proxy
        .download_now("", "local", &many, "notification")
        .await
        .unwrap();
    assert_eq!(answer.result, FilesResult::Taken);
    assert_eq!(fake.state().files.named, many);
}

#[tokio::test]
async fn what_was_not_taken_is_named_by_its_place() {
    let (bus, fake) = daemon().await;
    let expected = FilesAnswer {
        refused: vec![RefusedPath {
            index: 1,
            reason: PathRefusal::CoveredBy,
            covered_by: Some("Work".to_owned()),
        }],
        refused_count: 1,
        ..FilesAnswer::new(FilesResult::Ok)
    };
    fake.state().files.answer = Some(expected.clone());
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let answer = proxy
        .free_up_space(ACCOUNT, "drive", &paths(&[b"/a", b"/Work/b"]), 0, "answer")
        .await
        .unwrap();
    assert_eq!(answer.result, expected.result);
    assert_eq!(answer.refused, expected.refused);
    assert_eq!(answer.refused_count, 1);
}

#[tokio::test]
async fn what_is_always_kept_comes_in_pages() {
    let (bus, fake) = daemon().await;
    let kept = |path: &str| AlwaysKept {
        path: path.to_owned(),
        folder: true,
        bytes: Some(1),
        left_bytes: None,
        waits_for: None,
        online_only_files: None,
    };
    fake.state().files.kept = vec![kept("a"), kept("b"), kept("c")];
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let first = proxy.list_always_kept(ACCOUNT, "", 2).await.unwrap();
    assert_eq!((first.kept, first.more), (vec![kept("a"), kept("b")], true));
    let last = proxy.list_always_kept(ACCOUNT, "b", 2).await.unwrap();
    assert_eq!((last.kept, last.more), (vec![kept("c")], false));
}

#[tokio::test]
async fn freeing_waits_and_ends_as_its_maker_says() {
    let (bus, fake) = daemon().await;
    let freed = FreedUp {
        freed_bytes: 7,
        stayed: 1,
        files: vec![StayedFile {
            path: "a.txt".to_owned(),
            reason: StayedReason::Open,
        }],
        ..FreedUp::new(FreedUpResult::Done)
    };
    fake.state().files.will_free = freed.clone();
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let none: &[Vec<u8>] = &[];
    let ended = async |change: &str| proxy.freed_up(ACCOUNT, change).await.unwrap();

    let answer = proxy
        .free_up_space(ACCOUNT, "drive", none, 60, "answer")
        .await
        .unwrap();
    assert_eq!(
        (answer.result, answer.bytes),
        (FilesResult::Waiting, Some(7))
    );
    let change = answer.change.unwrap();
    assert_eq!(ended(&change).await.result, FreedUpResult::Waiting);
    proxy.cancel_pending_change(&change).await.unwrap();
    assert_eq!(ended(&change).await, FreedUp::new(FreedUpResult::Cancelled));
    let late = proxy.commit_pending_change(&change).await;
    assert_eq!(refusal(late), "UnknownChange");

    let again = proxy
        .free_up_space(ACCOUNT, "drive", none, 60, "answer")
        .await
        .unwrap();
    proxy
        .commit_pending_change(&again.change.unwrap())
        .await
        .unwrap();
    assert_eq!(ended(FakeFiles::CHANGE).await, freed);

    fake.state().files.under_way = 1;
    let at_once = proxy
        .free_up_space(ACCOUNT, "drive", none, 0, "answer")
        .await
        .unwrap();
    assert_eq!(at_once.result, FilesResult::Ok);
    let change = at_once.change.unwrap();
    assert_eq!(ended(&change).await.result, FreedUpResult::UnderWay);
    assert_eq!(ended(&change).await, freed);
}

#[tokio::test]
async fn files_that_could_not_be_opened_are_told_until_they_were_read() {
    let (bus, fake) = daemon().await;
    let told = FilesNotOpened {
        count: 2,
        name: Some("a.txt".to_owned()),
        reason: Some(NotOpenedReason::Offline),
        ..FilesNotOpened::default()
    };
    fake.state().files.not_opened = told.clone();
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    assert_eq!(proxy.files_not_opened(ACCOUNT).await.unwrap(), told);
    proxy.dismiss_files_not_opened(ACCOUNT).await.unwrap();
    assert_eq!(
        proxy.files_not_opened(ACCOUNT).await.unwrap(),
        FilesNotOpened::default()
    );
}

/// The rest of the daemon goes on answering.
#[tokio::test]
async fn a_daemon_without_files_on_demand_says_so() {
    let (bus, fake) = daemon().await;
    fake.state().files.unsupported = true;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    assert_eq!(refusal(proxy.files_here(ACCOUNT).await), "NotSupported");
    let refused = refusals(&proxy, ACCOUNT, "drive", &paths(&[b"/a"]), "answer").await;
    assert_eq!(refused, ["NotSupported"; 3]);
    proxy.account_status(ACCOUNT).await.unwrap();
    fake.state().files.unsupported = false;
    fake.state().files.here = FilesHere {
        online_files: Some(3),
        ..FilesHere::new(
            FilesMode::WhenOpened,
            WhenOpened::new(WhenOpenedResult::Possible),
        )
    };
    let here = proxy.files_here(ACCOUNT).await.unwrap();
    assert_eq!((here.online_files, here.online_bytes), (Some(3), None));
}

/// A window that leaves while its choice is being taken: the core is told again once it is, so nothing waits
/// for nobody.
#[tokio::test]
async fn a_maker_that_left_during_its_call_is_forgotten() {
    let (bus, fake) = daemon().await;
    let watcher = zbus::fdo::DBusProxy::new(&bus.connect().await.unwrap())
        .await
        .unwrap();
    let release = Arc::new(tokio::sync::Notify::new());
    fake.state().hold = Some(release.clone());
    for member in ["SetAlwaysKept", "FreeUpSpace"] {
        fake.state().calls.clear();
        fake.state().callers.clear();
        let client = bus.connect().await.unwrap();
        let caller = client.unique_name().unwrap().to_owned();
        let call = zbus::Message::method_call(asya_drive_ipc::OBJECT_PATH, member)
            .destination(BUS_NAME)
            .interface(asya_drive_ipc::INTERFACE);
        let named = paths(&[b"/a"]);
        let named = named.as_slice();
        let message = if member == "FreeUpSpace" {
            call.build(&(ACCOUNT, "drive", named, 8_u32, "answer"))
        } else {
            call.build(&(ACCOUNT, "drive", named, false, 8_u32, "answer"))
        };
        client.send(&message.unwrap()).await.unwrap();
        until(|| fake.state().calls.len() == 1).await;
        client.close().await.unwrap();
        let name = zbus::names::BusName::from(caller.as_ref());
        while watcher.name_has_owner(name.clone()).await.unwrap() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        release.notify_one();
        until(|| fake.state().calls.len() == 2).await;
        let state = fake.state();
        assert_eq!(state.calls[1], "CallerLeft()", "{member}");
        assert_eq!(state.callers[1], Some(caller.to_string()));
    }
}

/// Waits until `check` holds.
async fn until(mut check: impl FnMut() -> bool) {
    tokio::time::timeout(TIMEOUT, async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("it did not happen in time");
}

/// The client sends nothing the daemon would refuse for its shape.
#[cfg(all(debug_assertions, feature = "dev-unchecked-daemon"))]
#[tokio::test]
async fn paths_are_checked_before_they_are_sent() {
    use asya_drive_ipc::{
        DaemonClient, Error, OwnerCheck,
        types::{PathsAre, PathsError, TellBy},
    };

    let (bus, fake) = daemon().await;
    let connection = bus.connect().await.unwrap();
    let owner = OwnerCheck::unchecked_for_development()
        .check(&connection, None)
        .await
        .unwrap();
    let client = DaemonClient::new(&connection, owner).await.unwrap();
    let account = Some(ACCOUNT);
    for (are, named, expected) in [
        (
            PathsAre::Drive,
            paths(&[b"/a", b"/../b"]),
            PathsError::Path(1),
        ),
        (PathsAre::Local, paths(&[b"--stop"]), PathsError::Path(0)),
        (PathsAre::Unknown, paths(&[b"/a"]), PathsError::Kind),
        (
            PathsAre::Local,
            vec![b"/a".to_vec(); PATHS_MAX + 1],
            PathsError::TooMany,
        ),
    ] {
        let named = (are, named.as_slice());
        for refused in [
            client
                .set_always_kept(account, named, (true, 0), TellBy::Answer)
                .await,
            client
                .free_up_space(account, named, 0, TellBy::Answer)
                .await,
            client.download_now(account, named, TellBy::Answer).await,
        ] {
            assert!(
                matches!(&refused, Err(Error::Paths(why)) if *why == expected),
                "{refused:?}"
            );
        }
    }
    assert_eq!(fake.state().calls, [""; 0]);
    let good = paths(&[b"/a"]);
    let taken = client
        .download_now(account, (PathsAre::Drive, &good), TellBy::Answer)
        .await
        .unwrap();
    assert_eq!(taken.result, FilesResult::Ok);
}
