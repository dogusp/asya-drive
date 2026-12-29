//! From a system that calls us, on a thread of its own, to the daemon that listens: Windows and macOS tell of
//! sleep that way.

use std::{sync::mpsc as wait, time::Duration};

use tokio::sync::{mpsc, watch};

use crate::{
    sleep::{Departure, SleepEvent},
    task::Background,
};

/// How many events wait for the daemon.
const QUEUE: usize = 16;

/// The end of the relay that the system calls.
#[derive(Debug)]
pub(crate) struct Teller {
    holds: watch::Receiver<usize>,
    events: mpsc::UnboundedSender<SleepEvent>,
}

impl Teller {
    /// The computer goes to sleep. Returns when the daemon is ready, at once where nothing holds the sleep, and
    /// after `longest` in any case.
    pub(crate) fn going_to_sleep(&self, longest: Duration) {
        let (ready, told) = wait::channel::<()>();
        let departure = SleepEvent::GoingToSleep(Departure::new(ready));
        if self.events.send(departure).is_ok()
            && *self.holds.borrow() > 0
            // Nothing is ever sent: it ends when the other end is dropped.
            && told.recv_timeout(longest) == Err(wait::RecvTimeoutError::Timeout)
        {
            tracing::info!("the computer sleeps before the transfers paused");
        }
    }

    /// The computer is awake again.
    pub(crate) fn woke(&self) {
        // Nobody listens any more: nobody is to be told.
        let _ = self.events.send(SleepEvent::Woke);
    }
}

/// Both ends, and what goes between them. The computer sleeps too seldom for a line without an end to grow,
/// and nothing in it may be lost: the last waking up least of all.
pub(crate) struct Relay {
    pub(crate) teller: Teller,
    pub(crate) holds: watch::Sender<usize>,
    pub(crate) events: mpsc::Receiver<SleepEvent>,
    pub(crate) forward: Background,
}

pub(crate) fn relay() -> Relay {
    let holds = watch::Sender::new(0);
    let (told, mut heard) = mpsc::unbounded_channel();
    let (forward, events) = mpsc::channel(QUEUE);
    let teller = Teller {
        holds: holds.subscribe(),
        events: told,
    };
    Relay {
        teller,
        holds,
        events,
        forward: Background::spawn(async move {
            while let Some(event) = heard.recv().await {
                if forward.send(event).await.is_err() {
                    return;
                }
            }
        }),
    }
}

/// An availability that does not change.
#[cfg(not(target_os = "linux"))]
pub(crate) fn fixed(availability: crate::Availability) -> watch::Receiver<crate::Availability> {
    watch::Sender::new(availability).subscribe()
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    #[tokio::test]
    async fn only_a_sleep_that_is_held_waits_for_the_daemon() {
        let Relay {
            teller,
            holds,
            mut events,
            forward: _forward,
        } = relay();
        let long = Duration::from_secs(60);
        let begun = Instant::now();
        // Nothing holds it: this returns although nobody read the event.
        teller.going_to_sleep(long);
        teller.woke();
        assert!(matches!(
            events.recv().await,
            Some(SleepEvent::GoingToSleep(_))
        ));
        assert!(matches!(events.recv().await, Some(SleepEvent::Woke)));

        holds.send_replace(1);
        let system = std::thread::spawn(move || {
            teller.going_to_sleep(long);
            teller.going_to_sleep(Duration::from_millis(50));
            teller
        });
        let Some(SleepEvent::GoingToSleep(departure)) = events.recv().await else {
            panic!("no sleep was told");
        };
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            !system.is_finished(),
            "it slept before the daemon was ready"
        );
        drop(departure);
        // One that the daemon never answers ends by itself.
        let Some(SleepEvent::GoingToSleep(_kept)) = events.recv().await else {
            panic!("no second sleep was told");
        };
        let teller = tokio::task::spawn_blocking(|| system.join().unwrap()).await;
        assert!(begun.elapsed() < long);

        // Nobody listens: nothing is waited for.
        drop(events);
        let teller = teller.unwrap();
        // On a thread of its own, as the system calls: here it would keep the relay's own task from running.
        let last = tokio::task::spawn_blocking(move || {
            teller.woke();
            teller.going_to_sleep(long);
        });
        last.await.unwrap();
        assert!(begun.elapsed() < long);
    }

    #[tokio::test]
    async fn no_waking_up_is_lost_however_long_nobody_reads() {
        let mut relay = relay();
        for _ in 0..QUEUE * 3 {
            relay.teller.going_to_sleep(Duration::ZERO);
            relay.teller.woke();
        }
        for _ in 0..QUEUE * 3 {
            let event = relay.events.recv().await;
            assert!(matches!(event, Some(SleepEvent::GoingToSleep(_))));
            assert!(matches!(relay.events.recv().await, Some(SleepEvent::Woke)));
        }
    }
}
