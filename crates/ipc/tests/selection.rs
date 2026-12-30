//! Choosing folders and changes that wait, over a real bus: the arguments' bounds, what the typed client
//! sends and reads, and who hears how a change ended.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

use std::{sync::Arc, time::Duration};

use asya_drive_ipc::{
    BUS_NAME, DaemonInterface, DaemonProxy, Event, emit, serve,
    testing::{FakeAccount, FakeBackend, FakeState, FakeTree},
    types::{
        AccountDetails, AccountKind, AccountState, AccountStatus, AccountStorage, AccountSummary,
        ChangeOutcome, ChangeResult, FolderFiles, NameTrouble, OtherKind, RemoteOther,
        SelectionPreview, SelectionResult, Space, StorageLevel,
    },
};
use asya_drive_test_bus::TestBus;
use futures_util::StreamExt;

const ACCOUNT: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "000000000000000000000000000000c1";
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

fn other(id: &str, name: &str, kind: OtherKind) -> RemoteOther {
    RemoteOther {
        id: id.to_owned(),
        name: name.to_owned(),
        kind,
        name_problem: (kind == OtherKind::Name).then_some(NameTrouble::Slash),
    }
}

/// A daemon serving a fake core on a private bus.
async fn daemon() -> (TestBus, zbus::Connection, Arc<FakeBackend>) {
    let bus = TestBus::builder().start_or_fail();
    let connection = bus.connect().await.unwrap();
    let fake = Arc::new(FakeBackend::new(FakeState {
        accounts: vec![account()],
        tree: FakeTree {
            others: vec![
                // Nobody could tell its name.
                other("A!7", "", OtherKind::Unknown),
                other("A!8", "", OtherKind::Unknown),
                other("A!9", "a/b", OtherKind::Name),
            ],
            preview: SelectionPreview {
                id: TOKEN.to_owned(),
                remove_folders: 1,
                unuploaded: Some(vec![FolderFiles {
                    folder: "Work".to_owned(),
                    count: 2,
                }]),
                space: Some(Space::Fits),
                ..SelectionPreview::default()
            },
            ..FakeTree::default()
        },
        ..FakeState::default()
    }));
    let registration = serve(&connection, DaemonInterface::with_fake("1", fake.clone()))
        .await
        .unwrap();
    std::mem::forget(registration);
    (bus, connection, fake)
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

#[tokio::test]
async fn arguments_are_checked_before_the_core_sees_them() {
    let (bus, _daemon, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let many = vec!["A!1"; 10_001];
    let bad: &[&str] = &["A!1", "a\nb"];
    let good: &[&str] = &["A!1"];
    let none: &[&str] = &[];

    for (excluded, include, expected) in [
        (many.as_slice(), none, "InvalidArgument"),
        (none, many.as_slice(), "InvalidArgument"),
        (bad, none, "UnknownFolder"),
        (none, bad, "UnknownFolder"),
    ] {
        let preview = proxy.preview_selection(ACCOUNT, excluded, include, "");
        assert_eq!(refusal(preview.await), expected);
        let apply = proxy.apply_selection(ACCOUNT, excluded, include, 0);
        assert_eq!(refusal(apply.await), expected);
    }
    for unknown in ["", "x", "../../etc"] {
        let preview = proxy.preview_selection(unknown, good, none, "");
        assert_eq!(refusal(preview.await), "UnknownAccount");
        let apply = proxy.apply_selection(unknown, good, none, 0);
        assert_eq!(refusal(apply.await), "UnknownAccount");
        let pending = proxy.pending_selection(unknown);
        assert_eq!(refusal(pending.await), "UnknownAccount");
        for step in [
            proxy.hold_pending_change(unknown).await,
            proxy.release_pending_change(unknown).await,
            proxy.commit_pending_change(unknown).await,
            proxy.cancel_pending_change(unknown).await,
        ] {
            assert_eq!(refusal(step), "UnknownChange");
        }
    }
    let preview = proxy.preview_selection(ACCOUNT, good, none, "/home/ada");
    assert_eq!(refusal(preview.await), "UnknownCheck");
    for grace in [61, u32::MAX] {
        let apply = proxy.apply_selection(ACCOUNT, good, none, grace);
        assert_eq!(refusal(apply.await), "InvalidArgument");
    }
    for (folder, name, id, limit, expected) in [
        ("", "", "", 0, "InvalidArgument"),
        ("", "", "", 501, "InvalidArgument"),
        ("a b", "", "", 1, "UnknownFolder"),
        ("", "a", "", 1, "InvalidArgument"),
        ("", &*"x".repeat(2049), "A!1", 1, "InvalidArgument"),
    ] {
        let page = proxy.list_remote_others(ACCOUNT, folder, name, id, limit);
        assert_eq!(refusal(page.await), expected, "{folder} {limit}");
    }
    assert!(fake.state().calls.is_empty(), "{:?}", fake.state().calls);
}

#[tokio::test]
async fn a_choice_waits_and_ends_as_its_maker_says() {
    let (bus, _daemon, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let preview = proxy.preview_selection(ACCOUNT, &["A!1"], &["A!2"], TOKEN);
    assert_eq!(preview.await.unwrap(), fake.state().tree.preview);

    let nothing = proxy.pending_selection(ACCOUNT).await.unwrap();
    assert_eq!((nothing.change, nothing.excluded), (None, Vec::new()));
    // The longest there is.
    let answer = proxy.apply_selection(ACCOUNT, &["A!1"], &[], 60);
    let answer = answer.await.unwrap();
    assert_eq!(answer.result, SelectionResult::Waiting);
    let change = answer.change.unwrap();
    let waiting = proxy.pending_selection(ACCOUNT).await.unwrap();
    assert_eq!(waiting.change.as_deref(), Some(change.as_str()));
    assert_eq!(waiting.excluded, ["A!1"]);
    proxy.hold_pending_change(&change).await.unwrap();
    proxy.release_pending_change(&change).await.unwrap();
    proxy.cancel_pending_change(&change).await.unwrap();
    let late = proxy.commit_pending_change(&change).await;
    assert_eq!(refusal(late), "UnknownChange");
    assert_eq!(
        proxy.selection(ACCOUNT).await.unwrap().excluded,
        [] as [String; 0]
    );

    let at_once = proxy.apply_selection(ACCOUNT, &["A!3"], &[], 0);
    let at_once = at_once.await.unwrap();
    assert_eq!(
        (at_once.result, at_once.change),
        (SelectionResult::Applied, None)
    );
    assert_eq!(proxy.selection(ACCOUNT).await.unwrap().excluded, ["A!3"]);
    fake.state().tree.not_now = Some(SelectionResult::SafetyStop);
    let refused = proxy.apply_selection(ACCOUNT, &[], &[], 0).await.unwrap();
    assert_eq!(refused.result, SelectionResult::SafetyStop);

    let calls = fake.state().calls.clone();
    let expected = format!("PreviewSelection({ACCOUNT}, A!1, A!2, {TOKEN})");
    assert_eq!(calls[0], expected);
    let expected = format!("ApplySelection({ACCOUNT}, A!1, , 60)");
    assert!(calls.contains(&expected), "{calls:?}");
    let expected = format!("PendingChange({change}, Hold)");
    assert!(calls.contains(&expected), "{calls:?}");
}

/// What has no name is passed by its id, and the pages end.
#[tokio::test]
async fn what_cannot_be_chosen_comes_in_pages() {
    let (bus, _daemon, _fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let mut after = (String::new(), String::new());
    let mut seen = Vec::new();
    loop {
        let page = proxy.list_remote_others(ACCOUNT, "", &after.0, &after.1, 1);
        let page = page.await.unwrap();
        let last = page.others.last().unwrap().clone();
        after = (last.name.clone(), last.id.clone());
        seen.push(last);
        if !page.more {
            break;
        }
    }
    let ids: Vec<&str> = seen.iter().map(|other| other.id.as_str()).collect();
    assert_eq!(ids, ["A!7", "A!8", "A!9"]);
    assert_eq!(seen[2].name_problem, Some(NameTrouble::Slash));
}

#[tokio::test]
async fn only_the_maker_hears_how_its_change_ended() {
    let (bus, daemon, _fake) = daemon().await;
    let mine = bus.connect().await.unwrap();
    let other = bus.connect().await.unwrap();
    let (my_proxy, other_proxy) = (proxy(&mine).await, proxy(&other).await);
    let mut my_ends = my_proxy.receive_pending_change_finished().await.unwrap();
    let mut other_ends = other_proxy.receive_pending_change_finished().await.unwrap();
    let mut other_changes = other_proxy.receive_account_changed().await.unwrap();
    let outcome = ChangeOutcome {
        result: ChangeResult::Failed,
        details: Some("the folders were chosen anew".to_owned()),
    };
    let ended = Event::PendingChangeFinished {
        to: mine.unique_name().unwrap().to_owned(),
        id: FakeTree::CHANGE.to_owned(),
        outcome: outcome.clone(),
    };
    emit(&daemon, ended).await.unwrap();
    emit(&daemon, Event::AccountChanged(ACCOUNT.to_owned()))
        .await
        .unwrap();
    let signal = tokio::time::timeout(TIMEOUT, my_ends.next())
        .await
        .unwrap()
        .unwrap();
    let args = signal.args().unwrap();
    assert_eq!(args.id, FakeTree::CHANGE);
    assert_eq!(args.outcome, outcome);
    // Sent after it: had the other connection got it, it would have come first.
    tokio::time::timeout(TIMEOUT, other_changes.next())
        .await
        .unwrap()
        .unwrap();
    let heard = tokio::time::timeout(Duration::from_millis(200), other_ends.next());
    assert!(heard.await.is_err());
}

/// A window that leaves while its choice is being taken: the core is told again once it is, so nothing
/// waits for nobody.
#[tokio::test]
async fn a_maker_that_left_during_its_call_is_forgotten() {
    let (bus, _daemon, fake) = daemon().await;
    let watcher = zbus::fdo::DBusProxy::new(&bus.connect().await.unwrap())
        .await
        .unwrap();
    let release = Arc::new(tokio::sync::Notify::new());
    fake.state().hold = Some(release.clone());
    let client = bus.connect().await.unwrap();
    let caller = client.unique_name().unwrap().to_owned();
    let none: &[&str] = &[];
    let message = zbus::Message::method_call(asya_drive_ipc::OBJECT_PATH, "ApplySelection")
        .destination(BUS_NAME)
        .interface(asya_drive_ipc::INTERFACE)
        .build(&(ACCOUNT, none, none, 8_u32))
        .unwrap();
    client.send(&message).await.unwrap();
    until(|| fake.state().calls.len() == 1).await;
    client.close().await.unwrap();
    let name = zbus::names::BusName::from(caller.as_ref());
    while watcher.name_has_owner(name.clone()).await.unwrap() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    release.notify_one();
    until(|| fake.state().calls.len() == 2).await;
    let state = fake.state();
    assert_eq!(state.calls[1], "CallerLeft()");
    assert_eq!(state.callers[1], Some(caller.to_string()));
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
