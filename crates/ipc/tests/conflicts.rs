//! Files that changed in two places, over a real bus: the arguments' bounds, what the typed client sends
//! and reads, and choices about them that wait.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

use std::{sync::Arc, time::Duration};

use asya_drive_ipc::{
    BUS_NAME, DaemonInterface, DaemonProxy, serve,
    testing::{FakeAccount, FakeBackend, FakeDecision, FakeState, FakeSyncing},
    types::{
        AccountDetails, AccountKind, AccountState, AccountStatus, AccountStorage, AccountSummary,
        Conflict, ConflictResult, ConflictTrouble, ConflictVersion, KeptVersion, LeavingWait,
        StorageLevel,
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
        status: AccountStatus {
            conflicts: Some(3),
            ..AccountStatus::new(AccountState::UpToDate, "ada@example.com".to_owned())
        },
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

fn generation(id: u64) -> String {
    format!("{id:064x}")
}

fn conflict(id: u64) -> Conflict {
    let version = |name: String| ConflictVersion {
        folder: "Notes".to_owned(),
        name,
        size: id,
        modified_at: 1,
    };
    Conflict {
        id,
        generation: generation(id),
        remote: version(format!("{id}.md")),
        local: version(format!("{id} (conflict).md")),
        uploaded: true,
        happened_at: 2,
        offers: vec![KeptVersion::Remote, KeptVersion::Local],
        under_way: None,
        trouble: None,
    }
}

/// A daemon serving a fake core with three conflicts on a private bus.
async fn daemon() -> (TestBus, Arc<FakeBackend>) {
    let bus = TestBus::builder().start_or_fail();
    let connection = bus.connect().await.unwrap();
    let fake = Arc::new(FakeBackend::new(FakeState {
        accounts: vec![account()],
        syncing: FakeSyncing {
            conflicts: vec![conflict(9), conflict(5), conflict(2)],
            ..FakeSyncing::default()
        },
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

#[tokio::test]
async fn arguments_are_checked_before_the_core_sees_them() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let (good, long) = (generation(9), "a".repeat(129));
    for account in ["", "x", "../../etc"] {
        let calls = [
            refusal(proxy.conflicts(account, 0, 1).await),
            refusal(
                proxy
                    .keep_conflict_version(account, 9, &good, "local", 0)
                    .await,
            ),
            refusal(proxy.review_conflict(account, 9, 0).await),
            refusal(proxy.review_conflicts(account, &[9], 0).await),
        ];
        assert_eq!(calls, ["UnknownAccount"; 4], "{account}");
    }
    let invalid = "InvalidArgument";
    for (before, limit) in [(0, 0), (0, 501), (u64::MAX, 1)] {
        let page = proxy.conflicts(ACCOUNT, before, limit).await;
        assert_eq!(refusal(page), invalid, "{before} {limit}");
    }
    for (id, generation, keep, grace) in [
        (0, good.as_str(), "local", 0),
        (u64::MAX, &good, "local", 0),
        (9, "", "local", 0),
        (9, "a\nb", "local", 0),
        (9, &long, "local", 0),
        (9, &good, "", 0),
        (9, &good, "both", 0),
        (9, &good, "unknown", 0),
        (9, &good, "Local", 0),
        (9, &good, "local", 61),
    ] {
        let kept = proxy.keep_conflict_version(ACCOUNT, id, generation, keep, grace);
        assert_eq!(refusal(kept.await), invalid, "{id} {keep} {grace}");
    }
    for (id, grace) in [(0, 0), (u64::MAX, 0), (9, 61), (9, u32::MAX)] {
        let one = proxy.review_conflict(ACCOUNT, id, grace).await;
        assert_eq!(refusal(one), invalid, "{id} {grace}");
        let all = proxy.review_conflicts(ACCOUNT, &[3, id], grace).await;
        assert_eq!(refusal(all), invalid, "{id} {grace}");
    }
    let nothing = proxy.review_conflicts(ACCOUNT, &[], 0).await;
    assert_eq!(refusal(nothing), invalid);
    assert!(fake.state().calls.is_empty(), "{:?}", fake.state().calls);
}

#[tokio::test]
async fn the_list_comes_in_pages_and_ends() {
    let (bus, fake) = daemon().await;
    fake.state().syncing.conflicts_wait_for = Some(LeavingWait::Paused);
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let status = proxy.account_status(ACCOUNT).await.unwrap();
    assert_eq!(
        (status.conflicts, status.conflicts_reviewed),
        (Some(3), None)
    );
    fake.state().syncing.conflicts_not_found = 1;
    let (mut before, mut seen, mut not_found) = (0, Vec::new(), 0);
    loop {
        let page = proxy.conflicts(ACCOUNT, before, 2).await.unwrap();
        assert_eq!(page.waits_for, Some(LeavingWait::Paused));
        seen.extend(page.conflicts);
        not_found += page.not_found;
        match page.next {
            Some(next) => before = next,
            None => break,
        }
    }
    assert_eq!(seen, [conflict(9), conflict(5), conflict(2)]);
    assert_eq!(not_found, 1);
}

#[tokio::test]
async fn a_choice_waits_and_ends_as_its_maker_says() {
    let (bus, fake) = daemon().await;
    fake.state().syncing.conflicts[0].trouble = Some(ConflictTrouble::Changed);
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let shown = generation(9);
    // Of a state nobody was shown.
    let other = proxy
        .keep_conflict_version(ACCOUNT, 9, &generation(1), "remote", 8)
        .await
        .unwrap();
    assert_eq!(
        (other.result, other.change),
        (ConflictResult::Changed, None)
    );

    let answer = proxy
        .keep_conflict_version(ACCOUNT, 9, &shown, "remote", 60)
        .await
        .unwrap();
    assert_eq!((answer.result, answer.count), (ConflictResult::Waiting, 1));
    let change = answer.change.unwrap();
    proxy.hold_pending_change(&change).await.unwrap();
    proxy.release_pending_change(&change).await.unwrap();
    proxy.cancel_pending_change(&change).await.unwrap();
    let late = proxy.commit_pending_change(&change).await;
    assert_eq!(refusal(late), "UnknownChange");
    let page = proxy.conflicts(ACCOUNT, 0, 1).await.unwrap();
    assert_eq!(page.conflicts[0].under_way, None);

    let at_once = proxy
        .keep_conflict_version(ACCOUNT, 9, &shown, "local", 0)
        .await
        .unwrap();
    assert_eq!(
        (at_once.result, at_once.change),
        (ConflictResult::Applied, None)
    );
    let page = proxy.conflicts(ACCOUNT, 0, 1).await.unwrap();
    let now = &page.conflicts[0];
    assert_eq!(
        (now.under_way, now.trouble),
        (Some(KeptVersion::Local), None)
    );
}

#[tokio::test]
async fn both_versions_are_kept_of_one_or_of_all_there_were() {
    let (bus, fake) = daemon().await;
    let client = bus.connect().await.unwrap();
    let proxy = proxy(&client).await;
    let one = proxy.review_conflict(ACCOUNT, 5, 8).await.unwrap();
    assert_eq!((one.result, one.count), (ConflictResult::Waiting, 1));
    let waiting = fake.state().syncing.conflict_waiting.clone();
    assert_eq!(waiting, Some(FakeDecision::Review(5)));
    let change = one.change.unwrap();
    proxy.commit_pending_change(&change).await.unwrap();
    // Of those that were shown one is gone, and one that was not named stays.
    let all = proxy.review_conflicts(ACCOUNT, &[5, 2], 0).await.unwrap();
    assert_eq!((all.result, all.count), (ConflictResult::Applied, 1));
    let page = proxy.conflicts(ACCOUNT, 0, 10).await.unwrap();
    assert_eq!(page.conflicts, [conflict(9)]);

    fake.state().syncing.conflicts_not_now = Some(ConflictResult::SettingUp);
    let refused = proxy.review_conflicts(ACCOUNT, &[9], 0).await.unwrap();
    assert_eq!(refused.result, ConflictResult::SettingUp);
}

/// A window that leaves while its choice is being taken: the core is told again once it is, so nothing
/// waits for nobody.
#[tokio::test]
async fn a_maker_that_left_during_its_call_is_forgotten() {
    let (bus, fake) = daemon().await;
    let watcher = zbus::fdo::DBusProxy::new(&bus.connect().await.unwrap())
        .await
        .unwrap();
    let release = Arc::new(tokio::sync::Notify::new());
    fake.state().hold = Some(release.clone());
    let shown = generation(9);
    for member in ["KeepConflictVersion", "ReviewConflict", "ReviewConflicts"] {
        fake.state().calls.clear();
        fake.state().callers.clear();
        let client = bus.connect().await.unwrap();
        let caller = client.unique_name().unwrap().to_owned();
        let call = zbus::Message::method_call(asya_drive_ipc::OBJECT_PATH, member)
            .destination(BUS_NAME)
            .interface(asya_drive_ipc::INTERFACE);
        let message = match member {
            "KeepConflictVersion" => call.build(&(ACCOUNT, 9_u64, shown.as_str(), "remote", 8_u32)),
            "ReviewConflicts" => call.build(&(ACCOUNT, [9_u64].as_slice(), 8_u32)),
            _ => call.build(&(ACCOUNT, 9_u64, 8_u32)),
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
