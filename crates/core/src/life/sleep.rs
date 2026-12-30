//! The computer going to sleep and waking up: transfers end cleanly before it sleeps, and everything is
//! asked for again once it is awake.
//!
//! While files are on their way the sleep is delayed, for a few seconds at most and never prevented: the
//! engines are stopped as for any other pause, so what they had begun is in their journals. A computer
//! that sleeps without waiting loses nothing either, as no crash does; it only does some work twice.

use std::{pin::pin, sync::Arc, time::Duration};

use asya_drive_desktop::sleep::{LONGEST_DELAY, SleepEvent, SleepMonitor};
use futures_util::future::join_all;
use tokio::sync::mpsc;
use tracing::{debug, info};

use super::network;
use crate::{shared::Shared, syncing::AccountSync};

/// How long the engines have to end before the computer may sleep anyway: three quarters of the delay that
/// this system gives, so that we let go before it stops waiting.
const READY: Duration = LONGEST_DELAY.saturating_mul(3).checked_div(4).unwrap();

/// How long the engines are held at most while the computer is awake, should nobody say that it woke up. The
/// clock of this wait stands still while the computer sleeps.
const LONGEST: Duration = Duration::from_secs(120);

fn has_transfers(shared: &Shared) -> bool {
    shared.with(|state| {
        let mut accounts = state.accounts.iter();
        accounts.any(|live| {
            let view = live.synced.view.as_ref();
            let syncs = view.is_some_and(|view| !view.transfers.is_empty());
            (live.synced.running && syncs) || live.sync.shelf.is_fetching()
        })
    })
}

/// Lets no file be downloaded for a program until this is dropped. A program that waits for one cannot be stopped, and the
/// computer would not sleep. It gets an error; what had come of the file is not lost.
struct Refused<'a>(&'a [Arc<AccountSync>]);

impl<'a> Refused<'a> {
    fn by(syncs: &'a [Arc<AccountSync>]) -> Self {
        for sync in syncs {
            sync.shelf.refuse_fetches(true);
        }
        Self(syncs)
    }
}

impl Drop for Refused<'_> {
    fn drop(&mut self) {
        for sync in self.0 {
            sync.shelf.refuse_fetches(false);
        }
    }
}

/// Follows the computer's sleep until the daemon stops.
pub(super) async fn run(
    shared: Arc<Shared>,
    monitor: SleepMonitor,
    mut events: mpsc::Receiver<SleepEvent>,
) {
    let mut changes = shared.life.changes.subscribe();
    let mut delay = None;
    loop {
        changes.borrow_and_update();
        match (has_transfers(&shared), &delay) {
            (true, None) => delay = Some(monitor.hold()),
            (false, Some(_)) => delay = None,
            _ => {}
        }
        tokio::select! {
            event = events.recv() => match event {
                Some(SleepEvent::GoingToSleep(departure)) => {
                    info!("the computer goes to sleep");
                    sleep(&shared, departure, &mut events).await;
                    info!("the computer is awake");
                    network::go_on(&shared);
                }
                Some(SleepEvent::Woke) => network::go_on(&shared),
                None => return,
            },
            // The sender lives in what this task holds: there is no error.
            _ = changes.changed() => {}
            () = shared.stop.cancelled() => return,
        }
    }
}

/// Keeps every engine from running until the computer is awake again. `departure` is dropped once they
/// have ended, or [`READY`] later.
async fn sleep<D>(shared: &Shared, departure: D, events: &mut mpsc::Receiver<SleepEvent>) {
    let syncs: Vec<_> = shared.with(|state| {
        let accounts = state.accounts.iter();
        accounts.map(|live| Arc::clone(&live.sync)).collect()
    });
    // Programs still run until the computer sleeps. Whichever way this ends, they get their files again.
    let _refused = Refused::by(&syncs);
    // Held from the first look at this on, and until it is dropped at the end.
    let mut all = pin!(join_all(syncs.iter().map(|sync| sync.hold())));
    let mut held = None;
    tokio::select! {
        holds = &mut all => held = Some(holds),
        () = tokio::time::sleep(READY) => debug!("not every engine ended before the computer sleeps"),
        () = shared.stop.cancelled() => return,
    }
    drop(departure);
    let mut longest = pin!(tokio::time::sleep(LONGEST));
    loop {
        tokio::select! {
            event = events.recv() => match event {
                // Another sleep right away: nothing runs, so it need not wait.
                Some(SleepEvent::GoingToSleep(next)) => drop(next),
                Some(SleepEvent::Woke) | None => return,
            },
            holds = &mut all, if held.is_none() => held = Some(holds),
            () = &mut longest => return,
            () = shared.stop.cancelled() => return,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use tokio::sync::oneshot;

    use super::*;
    use crate::testing::Session;
    use crate::{databases::tests::shared_at, file::tests::record, shared::Live};

    #[tokio::test]
    async fn no_engine_runs_while_the_computer_sleeps() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let machine = crate::Machine::new(dir.path());
        let shared = shared_at(&session, dir.path(), machine, &crate::Timing::default()).await;
        let sync = shared.with(|state| {
            state.accounts.push(Live::new(record(1)));
            Arc::clone(&state.accounts[0].sync)
        });
        // An engine in the middle of a step.
        let seat = sync.take_seat().await;
        let (departure, mut departed) = oneshot::channel::<()>();
        let (send, mut events) = mpsc::channel(4);
        let sleeping = Arc::clone(&shared);
        let task = tokio::spawn(async move { sleep(&sleeping, departure, &mut events).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut departed)
                .await
                .is_err(),
            "the computer waits for the engine"
        );
        drop(seat);
        assert!(departed.await.is_err(), "it may sleep now");
        assert!(sync.is_held());
        assert!(sync.shelf.refuses_fetches(), "no program begins to wait");
        send.send(SleepEvent::Woke).await.unwrap();
        task.await.unwrap();
        assert!(!sync.is_held());
    }

    /// A program that waits for a file cannot be stopped, and would keep the computer awake.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn downloads_for_programs_end_before_the_computer_sleeps() {
        use crate::on_demand::{Fetch, tests::World};

        let world = World::stored(&[("a.txt", b"alpha")]).await;
        assert!(!has_transfers(&world.shared));
        world.fake.asked().fetches.push(Fetch {
            item: "A".to_owned(),
            path: Some("a.txt".into()),
            program: Some("writer".to_owned()),
            size: 10,
            written: 3,
            since: std::time::Instant::now(),
        });
        // Also of an account that is paused, as this one is.
        assert!(has_transfers(&world.shared), "the sleep is to be delayed");
        let (departure, departed) = oneshot::channel::<()>();
        let (send, mut events) = mpsc::channel(4);
        let sleeping = Arc::clone(&world.shared);
        let task = tokio::spawn(async move { sleep(&sleeping, departure, &mut events).await });
        assert!(departed.await.is_err(), "it may sleep now");
        assert!(!has_transfers(&world.shared));
        assert!(world.sync.shelf.refuses_fetches());
        send.send(SleepEvent::Woke).await.unwrap();
        task.await.unwrap();
        assert!(!world.sync.shelf.refuses_fetches(), "they open again");
        world.end().await;
    }
}
