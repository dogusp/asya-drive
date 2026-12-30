//! The daemon's life on the desktop, against fake services on a private bus: what a metered network and
//! a notification do to an account with a real folder, a real engine and a fake Graph.

#![cfg(target_os = "linux")]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a panic is how a test fails"
)]

mod common;
#[path = "../../desktop/tests/support/mod.rs"]
mod support;

use std::{
    collections::HashMap,
    fs,
    io::{PipeReader, Read as _},
    os::fd::OwnedFd,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use asya_drive_core::{Core, Desktop, SessionBus};
use asya_drive_desktop::{APPLICATION_ID, Surroundings, autostart::UNIT, tray::TrayBus};
use asya_drive_ipc::{
    Backend as _, Event,
    types::{
        AccountState, AccountStatus, FolderProblem, LoginAnswer, Page, RequestedPage, SetupResult,
        StatusReason,
    },
};
use asya_drive_test_bus::TestBus;
use common::{
    Account, Daemon, DeltaReply, KeyringState, World, caller,
    google::{FakeGoogle, add, edit_account},
    root,
};
use support::{Fake, member, refuse, reply};
use zbus::{Variant, message::Message};

const NM: &str = "org.freedesktop.NetworkManager";
const SERVER: &str = "org.freedesktop.Notifications";
const SERVER_PATH: &str = "/org/freedesktop/Notifications";

/// A little more than what still goes on a metered network.
const LARGE: usize = 10 * 1024 * 1024 + 1;

/// What `Notify` is called with.
type Notify = (
    String,
    u32,
    String,
    String,
    String,
    Vec<String>,
    support::Options,
    i32,
);

/// `NetworkManager` with a full connection that is metered as `metered` says: 0 nobody knows, 1 yes, 2 no.
async fn network_manager(bus: &TestBus, metered: &Arc<AtomicU32>) -> Fake {
    let metered = Arc::clone(metered);
    Fake::start(bus, NM, move |call| {
        let (_, name): (String, String) = call.body().deserialize().unwrap();
        let value = if name == "Metered" {
            metered.load(Ordering::SeqCst)
        } else {
            4
        };
        reply(call, &Variant::from(value))
    })
    .await
}

/// Has the network's new state read.
async fn network_changed(from: &Fake) {
    let changes = HashMap::from([("Metered", Variant::from(0_u32))]);
    from.connection
        .emit_signal(
            None::<&str>,
            "/org/freedesktop/NetworkManager",
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(NM, changes, Vec::<String>::new()),
        )
        .await
        .unwrap();
}

/// A server that shows every notification, under the number 7.
async fn notification_server(bus: &TestBus) -> Fake {
    Fake::start(bus, SERVER, |call| match member(call).as_str() {
        "GetCapabilities" => reply(call, &vec!["actions", "body"]),
        "Notify" => reply(call, &7_u32),
        _ => reply(call, &()),
    })
    .await
}

async fn world() -> World {
    let mut world = World::new(Some(KeyringState::Unlocked)).await;
    world.timing.check_now_gap = Duration::ZERO;
    world.timing.notice_after = Duration::from_millis(100);
    world
}

/// Waits until the account's status is as `accept` wants, having everything looked at meanwhile.
async fn until(core: &Core, id: &str, accept: impl Fn(&AccountStatus) -> bool) -> AccountStatus {
    let deadline = Instant::now() + common::WAIT;
    loop {
        let status = core.account_status(id.to_owned()).await.unwrap();
        if accept(&status) {
            return status;
        }
        assert!(Instant::now() < deadline, "still {status:?}");
        core.check_now(id.to_owned()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn until_state(core: &Core, id: &str, state: AccountState) -> AccountStatus {
    until(core, id, |status| status.state == state).await
}

/// Signs an account in and gives it a folder.
async fn set_up(world: &World, daemon: &mut Daemon) -> (String, PathBuf) {
    world
        .microsoft
        .script(|script| script.sign_in_as = Account::Personal);
    let core = daemon.core.clone();
    let sign_in = core
        .begin_sign_in(caller(1), "onedrive".to_owned(), None)
        .await
        .unwrap();
    let id = daemon.events.sign_in(&sign_in).await.1.unwrap();
    let folder = world.home().join("OneDrive");
    let path = folder.to_str().unwrap().to_owned();
    let check = core
        .check_sync_root(caller(1), id.clone(), path)
        .await
        .unwrap();
    let answer = core
        .finish_setup(
            caller(1),
            id.clone(),
            check.check_token.unwrap(),
            Vec::new(),
        )
        .await
        .unwrap();
    assert_eq!(answer.result, SetupResult::Ok, "{answer:?}");
    (id, folder)
}

/// The desktop of a session on the world's bus, without a window that could be started.
async fn session(world: &World) -> Desktop {
    Desktop {
        session: Some(SessionBus {
            connection: world.bus().connect().await.unwrap(),
            tray: TrayBus::Address(world.bus().address().to_owned()),
            surroundings: Surroundings::Native,
            window: "/nowhere/asya-drive".into(),
        }),
        system: None,
    }
}

/// The user's systemd, with the daemon's unit in the state `unit`.
async fn systemd(bus: &TestBus, unit: &Arc<Mutex<String>>) -> Fake {
    let unit = Arc::clone(unit);
    Fake::start(bus, "org.freedesktop.systemd1", move |call| {
        let changes: Vec<(String, String, String)> = Vec::new();
        let mut unit = unit.lock().unwrap();
        match member(call).as_str() {
            "GetUnitFileState" => {
                assert_eq!(call.body().deserialize::<String>().unwrap(), UNIT);
                reply(call, &unit.as_str())
            }
            "EnableUnitFiles" => {
                "enabled".clone_into(&mut unit);
                reply(call, &(true, changes))
            }
            "DisableUnitFiles" => {
                "disabled".clone_into(&mut unit);
                reply(call, &changes)
            }
            "Reload" => reply(call, &()),
            _ => refuse(call, "org.freedesktop.DBus.Error.AccessDenied"),
        }
    })
    .await
}

/// Waits until the settings say of starting at login that it is `on`, with nothing in the way.
async fn until_login(core: &Core, on: bool) {
    common::eventually(|| async {
        let login = core.settings().await.unwrap().start_at_login;
        login.on == Some(on) && login.answer.is_none()
    })
    .await;
}

/// The first account that syncs turns starting at login on, once: what the user says of it holds, over
/// restarts, and also when the settings that say so cannot be read any more.
#[tokio::test(flavor = "multi_thread")]
async fn starting_at_login_is_turned_on_once() {
    let mut world = world().await;
    let unit = Arc::new(Mutex::new("disabled".to_owned()));
    let systemd = systemd(world.bus(), &unit).await;
    world.desktop = session(&world).await;
    let mut daemon = world.core().await;
    // Not without an account.
    until_login(&daemon.core, false).await;
    support::settle().await;
    assert!(systemd.calls("EnableUnitFiles").is_empty());

    let (id, _) = set_up(&world, &mut daemon).await;
    systemd.called("EnableUnitFiles", 1).await;
    until_login(&daemon.core, true).await;
    daemon.core.set_start_at_login(false).await.unwrap();
    until_login(&daemon.core, false).await;
    daemon.stop().await;

    let file = world.state_folder().join("settings.json");
    for text in [
        None,
        Some(r#"{"version": 1, "login": {"on": fal"#),
        Some(r#"{"version": 9}"#),
    ] {
        if let Some(text) = text {
            fs::write(&file, text).unwrap();
        }
        let daemon = world.core().await;
        until_state(&daemon.core, &id, AccountState::UpToDate).await;
        until_login(&daemon.core, false).await;
        support::settle().await;
        assert_eq!(*unit.lock().unwrap(), "disabled", "{text:?}");
        assert_eq!(systemd.calls("EnableUnitFiles").len(), 1, "{text:?}");
        daemon.stop().await;
    }
}

/// A daemon that is not installed, as on a Mac's disk image, can't turn it on, and leaves that to the one that is
/// installed later.
#[tokio::test(flavor = "multi_thread")]
async fn starting_at_login_is_turned_on_once_it_is_installed() {
    let mut world = world().await;
    let unit = Arc::new(Mutex::new("not-found".to_owned()));
    let systemd = systemd(world.bus(), &unit).await;
    world.desktop = session(&world).await;
    let mut daemon = world.core().await;
    let (id, _) = set_up(&world, &mut daemon).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    support::settle().await;
    let login = daemon.core.settings().await.unwrap().start_at_login;
    assert_eq!(login.on, Some(false));
    assert_eq!(login.answer, Some(LoginAnswer::NotInstalled));
    assert!(systemd.calls("EnableUnitFiles").is_empty());
    daemon.stop().await;

    "disabled".clone_into(&mut unit.lock().unwrap());
    let daemon = world.core().await;
    systemd.called("EnableUnitFiles", 1).await;
    until_login(&daemon.core, true).await;
    daemon.stop().await;
}

/// Whoever said no before there was an account is not overruled by it.
#[tokio::test(flavor = "multi_thread")]
async fn a_no_before_the_first_account_holds() {
    let mut world = world().await;
    let unit = Arc::new(Mutex::new("disabled".to_owned()));
    let systemd = systemd(world.bus(), &unit).await;
    world.desktop = session(&world).await;
    let mut daemon = world.core().await;
    daemon.core.set_start_at_login(false).await.unwrap();
    until_login(&daemon.core, false).await;
    let (id, _) = set_up(&world, &mut daemon).await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    support::settle().await;
    assert!(systemd.calls("EnableUnitFiles").is_empty());
    daemon.stop().await;
}

/// Two changes at once end as the last one was meant, whichever comes to systemd first.
#[tokio::test(flavor = "multi_thread")]
async fn the_last_wish_about_starting_at_login_counts() {
    let mut world = world().await;
    let unit = Arc::new(Mutex::new("disabled".to_owned()));
    let _systemd = systemd(world.bus(), &unit).await;
    world.desktop = session(&world).await;
    let daemon = world.core().await;
    let core = &daemon.core;
    until_login(core, false).await;
    for round in 0..10 {
        for last in [false, true] {
            let state = if last { "enabled" } else { "disabled" };
            // As it is wanted already: only the first of the two would change it.
            state.clone_into(&mut unit.lock().unwrap());
            // Polled in this order.
            let (first, second) = tokio::join!(
                biased;
                core.set_start_at_login(!last),
                core.set_start_at_login(last),
            );
            first.unwrap();
            second.unwrap();
            until_login(core, last).await;
            assert_eq!(*unit.lock().unwrap(), state, "round {round}");
        }
    }
    daemon.stop().await;
}

/// Large files wait on a metered network and small ones do not; "Sync anyway" holds until they are
/// done, and the next one waits again until the network is another.
#[tokio::test(flavor = "multi_thread")]
async fn large_files_wait_for_an_unmetered_network() {
    let mut world = world().await;
    let large = "x".repeat(LARGE);
    world.microsoft.script(|script| {
        let files = vec![
            root(),
            script.put("F1", "ROOT", "small.txt", "alpha"),
            script.put("F2", "ROOT", "large.bin", &large),
        ];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let metered = Arc::new(AtomicU32::new(1));
    let network = network_manager(world.bus(), &metered).await;
    world.desktop.system = Some(world.bus().connect().await.unwrap());
    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    common::eventually(|| async { core.settings().await.unwrap().metered == Some(true) }).await;

    let (id, folder) = set_up(&world, &mut daemon).await;
    until(&core, &id, |status| {
        status.state == AccountState::Metered && folder.join("small.txt").exists()
    })
    .await;
    assert!(!folder.join("large.bin").exists());
    let progress = core.sync_progress(id.clone()).await.unwrap();
    assert_eq!(
        (progress.metered_files, progress.metered_bytes),
        (1, u64::try_from(LARGE).unwrap())
    );

    core.sync_anyway(id.clone()).await.unwrap();
    until_state(&core, &id, AccountState::UpToDate).await;
    let size = |name: &str| fs::metadata(folder.join(name)).unwrap().len();
    assert_eq!(size("large.bin"), u64::try_from(LARGE).unwrap());

    // That was about those files. It is over a moment after they are done, which nobody is told: so there
    // are new files until one waits.
    let mut waits = None;
    for (n, links) in ["first", "second", "third", "fourth", "fifth", "sixth"]
        .windows(2)
        .enumerate()
    {
        let name = format!("later {n}.bin");
        world.microsoft.script(|script| {
            let more = vec![script.put(&format!("L{n}"), "ROOT", &name, &large)];
            script
                .delta
                .insert(links[0], DeltaReply::Last(more, links[1]));
        });
        let status = until(&core, &id, |status| {
            status.state == AccountState::Metered
                || status.state == AccountState::UpToDate && folder.join(&name).exists()
        })
        .await;
        if status.state == AccountState::Metered {
            waits = Some(name);
            break;
        }
        support::settle().await;
    }
    let later = waits.expect("\"Sync anyway\" does not end");
    assert!(!folder.join(&later).exists());

    metered.store(2, Ordering::SeqCst);
    network_changed(&network).await;
    until(&core, &id, |status| {
        status.state == AccountState::UpToDate && folder.join(&later).exists()
    })
    .await;
    assert_eq!(core.settings().await.unwrap().metered, Some(false));
    daemon.stop().await;
}

/// Between two hotspots nobody knows for a while whether the network is metered. What was allowed on the
/// first is not allowed on the second.
#[tokio::test(flavor = "multi_thread")]
async fn sync_anyway_does_not_reach_the_next_metered_network() {
    let mut world = world().await;
    let large = "x".repeat(LARGE);
    world.microsoft.script(|script| {
        let files = vec![root(), script.put("F1", "ROOT", "large.bin", &large)];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let metered = Arc::new(AtomicU32::new(1));
    let network = network_manager(world.bus(), &metered).await;
    world.desktop.system = Some(world.bus().connect().await.unwrap());
    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    until_metered(&core, Some(true)).await;
    let (id, folder) = set_up(&world, &mut daemon).await;
    until_state(&core, &id, AccountState::Metered).await;
    // Paused, so that nothing goes over the network in between.
    core.pause(id.clone()).await.unwrap();
    until_state(&core, &id, AccountState::Paused).await;
    core.sync_anyway(id.clone()).await.unwrap();

    for (now, seen) in [(0, None), (1, Some(true))] {
        metered.store(now, Ordering::SeqCst);
        network_changed(&network).await;
        until_metered(&core, seen).await;
    }
    core.resume(id.clone()).await.unwrap();
    until_state(&core, &id, AccountState::Metered).await;
    assert!(!folder.join("large.bin").exists());
    let asked = world
        .microsoft
        .script(|script| script.content_requests.len());
    assert_eq!(asked, 0);
    daemon.stop().await;
}

async fn until_metered(core: &Core, metered: Option<bool>) {
    common::eventually(|| async { core.settings().await.unwrap().metered == metered }).await;
}

/// logind, which hands out one end of a pipe for each delay.
async fn logind(bus: &TestBus) -> (Fake, Arc<Mutex<Vec<PipeReader>>>) {
    let locks = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&locks);
    let fake = Fake::start(bus, "org.freedesktop.login1", move |call| {
        let (ours, theirs) = std::io::pipe().unwrap();
        kept.lock().unwrap().push(ours);
        reply(call, &zbus::Fd::from(OwnedFd::from(theirs)))
    })
    .await;
    (fake, locks)
}

async fn prepare_for_sleep(from: &Fake, going: bool) {
    from.connection
        .emit_signal(
            None::<&str>,
            "/org/freedesktop/login1",
            "org.freedesktop.login1.Manager",
            "PrepareForSleep",
            &(going,),
        )
        .await
        .unwrap();
}

/// A world whose drive has one file, of which nothing comes before the test lets it.
async fn world_with_a_slow_file() -> World {
    let world = world().await;
    world.microsoft.script(|script| {
        let files = vec![root(), script.put("F1", "ROOT", "a.txt", "alpha")];
        script.delta.insert("", DeltaReply::Last(files, "first"));
        script.content_delay = Duration::from_secs(60);
    });
    world
}

/// Waits until the drive was asked for a file more than `before` times; returns how often it was.
async fn transferring(world: &World, before: usize) -> usize {
    let asked = || {
        let script = |script: &mut common::Script| script.content_requests.len();
        world.microsoft.script(script)
    };
    common::eventually(|| std::future::ready(asked() > before)).await;
    asked()
}

/// While a file comes the computer's sleep is delayed; the engine ends, the computer may sleep, nothing
/// half done is in the folder, and once it is awake the file comes.
#[tokio::test(flavor = "multi_thread")]
async fn a_transfer_ends_before_the_computer_sleeps() {
    let mut world = world_with_a_slow_file().await;
    let (logind, locks) = logind(world.bus()).await;
    world.desktop.system = Some(world.bus().connect().await.unwrap());
    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    let (id, folder) = set_up(&world, &mut daemon).await;
    let asked = transferring(&world, 0).await;
    common::eventually(|| std::future::ready(!locks.lock().unwrap().is_empty())).await;

    let mut lock = locks.lock().unwrap()[0].try_clone().unwrap();
    prepare_for_sleep(&logind, true).await;
    let let_go = tokio::task::spawn_blocking(move || lock.read(&mut [0]).unwrap());
    let let_go = tokio::time::timeout(common::WAIT, let_go).await;
    assert_eq!(let_go.expect("the sleep is still delayed").unwrap(), 0);
    assert!(!folder.join("a.txt").exists());
    // Asleep, nothing is asked for.
    world
        .microsoft
        .script(|script| script.content_delay = Duration::ZERO);
    support::settle().await;
    assert_eq!(transferring(&world, asked - 1).await, asked);

    prepare_for_sleep(&logind, false).await;
    until_state(&core, &id, AccountState::UpToDate).await;
    assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "alpha");
    daemon.stop().await;
}

/// Quitting does not wait for a transfer, leaves nothing half done in the folder, and the next start
/// brings the file.
#[tokio::test(flavor = "multi_thread")]
async fn quitting_ends_a_transfer() {
    let world = world_with_a_slow_file().await;
    let mut daemon = world.core().await;
    let (id, folder) = set_up(&world, &mut daemon).await;
    transferring(&world, 0).await;
    daemon.core.quit().await.unwrap();
    daemon
        .events
        .wait_for(|event| (*event == Event::Quitting).then_some(()))
        .await;
    // What the daemon does then. The file would take a minute.
    let begun = Instant::now();
    daemon.stop().await;
    assert!(begun.elapsed() < Duration::from_secs(30));
    assert!(!folder.join("a.txt").exists());

    world
        .microsoft
        .script(|script| script.content_delay = Duration::ZERO);
    let daemon = world.core().await;
    until_state(&daemon.core, &id, AccountState::UpToDate).await;
    assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "alpha");
    daemon.stop().await;
}

/// Turned off, the setting lets everything go on every network.
#[tokio::test(flavor = "multi_thread")]
async fn large_files_go_when_the_user_does_not_mind() {
    let mut world = world().await;
    let large = "x".repeat(LARGE);
    world.microsoft.script(|script| {
        let files = vec![root(), script.put("F1", "ROOT", "large.bin", &large)];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let metered = Arc::new(AtomicU32::new(1));
    let _network = network_manager(world.bus(), &metered).await;
    world.desktop.system = Some(world.bus().connect().await.unwrap());
    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    common::eventually(|| async { core.settings().await.unwrap().metered == Some(true) }).await;
    let (id, folder) = set_up(&world, &mut daemon).await;
    until_state(&core, &id, AccountState::Metered).await;
    core.set_pause_on_metered(false).await.unwrap();
    until_state(&core, &id, AccountState::UpToDate).await;
    assert!(folder.join("large.bin").exists());
    daemon.stop().await;
}

fn notify(call: &Message) -> Notify {
    call.body().deserialize().unwrap()
}

/// What needs the user is told once; pressing it opens the window on the account, and it goes when it is
/// settled.
#[tokio::test(flavor = "multi_thread")]
async fn a_folder_that_is_gone_is_told_and_opens_the_window() {
    let mut world = world().await;
    world.microsoft.script(|script| {
        let files = vec![root(), script.put("F1", "ROOT", "a.txt", "alpha")];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let server = notification_server(world.bus()).await;
    let window = Fake::start(world.bus(), APPLICATION_ID, |call| reply(call, &())).await;
    world.desktop = session(&world).await;
    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    let (id, folder) = set_up(&world, &mut daemon).await;
    until_state(&core, &id, AccountState::UpToDate).await;
    assert!(server.calls("Notify").is_empty());

    let elsewhere = world.home().join("Moved");
    fs::rename(&folder, &elsewhere).unwrap();
    until(&core, &id, |status| {
        status.folder_problem == Some(FolderProblem::Missing)
    })
    .await;
    let shown = server.called("Notify", 1).await;
    let (_, _, _, title, ..) = notify(&shown[0]);
    assert_eq!(title, "Your OneDrive folder is missing");

    let press = server.connection.emit_signal(
        None::<&str>,
        SERVER_PATH,
        SERVER,
        "ActionInvoked",
        &(7_u32, "default"),
    );
    press.await.unwrap();
    daemon
        .events
        .wait_for(|event| (*event == Event::PageRequested).then_some(()))
        .await;
    window.called("Activate", 1).await;
    let page = core.take_requested_page().await.unwrap();
    let wanted = RequestedPage {
        page: Some(Page::Account),
        account: Some(id.clone()),
        sign_in: None,
        files_here: None,
    };
    assert_eq!(page, wanted);
    // Once.
    let page = core.take_requested_page().await.unwrap();
    assert_eq!(page, RequestedPage::default());

    // Back at its place there is nothing to tell any more, and nothing was told twice.
    fs::rename(&elsewhere, &folder).unwrap();
    until_state(&core, &id, AccountState::UpToDate).await;
    support::settle().await;
    assert_eq!(server.calls("Notify").len(), 1);
    assert_eq!(fs::read_to_string(folder.join("a.txt")).unwrap(), "alpha");
    daemon.stop().await;
}

/// Google's sign-ins can be good for a week only. The user is told once it is over, and the button leads to
/// the sign-in.
#[tokio::test(flavor = "multi_thread")]
async fn a_google_sign_in_whose_time_is_over_is_told_and_leads_to_a_new_one() {
    let mut world = world().await;
    // What the account shows while it starts is not what is told.
    world.timing.notice_after = Duration::from_secs(1);
    let google = FakeGoogle::start(&world).await;
    let mut daemon = google.core(&world).await;
    let id = add(&mut daemon).await;
    daemon.stop().await;
    // Only an account with a folder is told of, and none gets one at Google yet.
    let folder = world.home().join("Google Drive");
    edit_account(&world, |record| {
        record["folder"] = serde_json::json!({
            "path": folder.to_str().unwrap(),
            "fs_id": 7,
            "inode": 12,
            "marker": "00112233445566778899aabbccddeeff",
            "round": 1,
            "state": "bound",
            "two_way": true,
        });
        // Seven days, long ago.
        record["signed_in"] = serde_json::json!({ "at": 1_700_000_000, "ends": 1_700_604_800 });
    });
    google.script(|script| script.ended = script.sign_ins);

    let server = notification_server(world.bus()).await;
    let _window = Fake::start(world.bus(), APPLICATION_ID, |call| reply(call, &())).await;
    world.desktop = session(&world).await;
    let mut daemon = google.core(&world).await;
    let core = daemon.core.clone();
    let expired = |status: &AccountStatus| status.reason == Some(StatusReason::Expired);
    let shown = until(&core, &id, expired).await;
    assert_eq!(shown.state, AccountState::SignedOut);
    let told = server.called("Notify", 1).await;
    let (_, _, _, title, body, actions, ..) = notify(&told[0]);
    assert_eq!(title, "Sign in to keep syncing");
    assert!(body.contains("was good for a limited time"), "{body}");
    assert!(actions.iter().any(|text| text == "Sign in"), "{actions:?}");

    let press = server.connection.emit_signal(
        None::<&str>,
        SERVER_PATH,
        SERVER,
        "ActionInvoked",
        &(7_u32, "button"),
    );
    press.await.unwrap();
    daemon
        .events
        .wait_for(|event| (*event == Event::PageRequested).then_some(()))
        .await;
    let wanted = RequestedPage {
        page: Some(Page::Account),
        account: Some(id.clone()),
        sign_in: Some(true),
        files_here: None,
    };
    assert_eq!(core.take_requested_page().await.unwrap(), wanted);

    let begun = core.reauthenticate_account(caller(1), id.clone());
    let begun = begun.await.unwrap();
    assert_eq!(daemon.events.sign_in(&begun).await.1.unwrap(), id);
    let shown = core.account_status(id).await.unwrap();
    assert_ne!(shown.state, AccountState::SignedOut);
    assert_eq!(shown.reason, None);
    daemon.stop().await;
}

/// Without a desktop there is nothing of all this, and syncing is the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_machine_without_a_desktop_syncs() {
    let world = world().await;
    world.microsoft.script(|script| {
        let files = vec![root(), script.put("F1", "ROOT", "a.txt", "alpha")];
        script.delta.insert("", DeltaReply::Last(files, "first"));
    });
    let mut daemon = world.core().await;
    let core = daemon.core.clone();
    let (id, folder) = set_up(&world, &mut daemon).await;
    until_state(&core, &id, AccountState::UpToDate).await;
    assert!(folder.join("a.txt").exists());
    let settings = core.settings().await.unwrap();
    assert_eq!((settings.metered, settings.tray_available), (None, None));
    assert_eq!(settings.start_at_login.on, Some(false));
    daemon.stop().await;
}
