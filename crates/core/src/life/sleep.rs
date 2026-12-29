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
use crate::shared::Shared;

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
            live.synced.running && view.is_some_and(|view| !view.transfers.is_empty())
        })
    })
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
    use asya_drive_test_bus::TestBus;
    use tokio::sync::oneshot;

    use super::*;
    use crate::{databases::tests::shared_at, file::tests::record, shared::Live};

    #[tokio::test]
    async fn no_engine_runs_while_the_computer_sleeps() {
        let bus = TestBus::builder().start_or_fail();
        let dir = tempfile::tempdir().unwrap();
        let machine = crate::Machine::new(dir.path());
        let shared = shared_at(&bus, dir.path(), machine, &crate::Timing::default()).await;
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
        send.send(SleepEvent::Woke).await.unwrap();
        task.await.unwrap();
        assert!(!sync.is_held());
    }
}
