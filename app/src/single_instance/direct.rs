//! One window per session on Windows and a Mac: the first window holds a place that only this user's own programs get
//! into (`asya_drive_ipc::FirstWindow`), and a later start asks it there to show itself.
//!
//! [`claim`] asks first and takes the place when nobody answers. What answers is checked before anything is said to
//! it: it must be this very program, run by this user. One that is closing refuses, and its place is free a moment
//! later: this start then takes it. A place that another program holds, or that cannot be used, is no reason to show
//! nothing: this start opens a window of its own ([`Claim::Alone`]).

use std::{
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use asya_drive_ipc::{FirstWindow, NotShown, Place, show_first_window};
use asya_drive_log::chain;
use tokio::sync::Mutex as AsyncMutex;
use tracing::{debug, info, warn};

use super::{Activated, Alone, Answer, Claim, Closing, LogSpacing, RELEASE_TIMEOUT};
use crate::{connection::Bus, launch::LaunchIds};

/// How long a start waits before it asks again after a window that is closing.
const AGAIN_AFTER: Duration = Duration::from_millis(50);

/// This start's hold on the window's place.
#[derive(Debug)]
pub struct Primary {
    first: AsyncMutex<FirstWindow>,
}

impl Primary {
    /// Gives the place up, so a start from now on opens its own window instead of asking this one; waits at most
    /// [`RELEASE_TIMEOUT`].
    pub async fn release(&self) {
        let release = async { self.first.lock().await.release().await };
        if tokio::time::timeout(RELEASE_TIMEOUT, release).await.is_ok() {
            debug!("the window gave its place up");
        } else {
            warn!("the window's place could not be given up in time");
        }
    }
}

/// Takes the window's place, or hands this start over to the window that has it (see the module's documentation).
/// `activated` is called for every later start while this one has it. Everything happens within `timeout` from the call
/// ([`ANSWER_TIMEOUT`](super::ANSWER_TIMEOUT) for the window). There are no launch ids here, and no bus.
pub async fn claim<F>(_: &Bus, _: &LaunchIds, timeout: Duration, activated: F) -> Claim
where
    F: Fn(LaunchIds) -> Result<Answer, Closing> + Send + Sync + 'static,
{
    let claim = match Place::of_this_users_window() {
        Ok(place) => claim_at(&place, timeout, Arc::new(activated)).await,
        Err(error) => Claim::Alone(Alone::Unusable(error.to_string())),
    };
    match &claim {
        Claim::Primary(_) => info!("the window is the first one"),
        Claim::HandedOver => info!("the window that is already open was asked to show itself"),
        Claim::Alone(reason) => warn!(
            reason = %reason,
            "opening a window of this start's own beside the one that may be open"
        ),
    }
    claim
}

async fn claim_at(place: &Place, timeout: Duration, activated: Activated) -> Claim {
    let mut last = Alone::NoAnswer;
    let settled = tokio::time::timeout(timeout, take_or_hand_over(place, activated, &mut last));
    match settled.await {
        Ok(claim) => claim,
        Err(_) => Claim::Alone(last),
    }
}

/// Asks, and takes the place when there is nobody to ask, until one of them works. `last` is what to say when the time
/// is over before.
async fn take_or_hand_over(place: &Place, activated: Activated, last: &mut Alone) -> Claim {
    let log = Arc::new(Mutex::new(LogSpacing::new()));
    loop {
        match show_first_window(place).await {
            Ok(()) => return Claim::HandedOver,
            Err(NotShown::NoWindow) => {}
            Err(NotShown::Closing) => {
                *last = Alone::Failed(Closing.to_string());
                tokio::time::sleep(AGAIN_AFTER).await;
                continue;
            }
            Err(error @ NotShown::NotOurs) => {
                return Claim::Alone(Alone::NotOurs(error.to_string()));
            }
            Err(error) => return Claim::Alone(Alone::Unusable(chain(&error))),
        }
        let (activated, log) = (Arc::clone(&activated), Arc::clone(&log));
        let first = FirstWindow::claim(place, move || show(&activated, &log)).await;
        match first {
            Ok(Some(first)) => {
                return Claim::Primary(Primary {
                    first: AsyncMutex::new(first),
                });
            }
            // Another start was faster: that one is asked.
            Ok(None) => tokio::time::sleep(AGAIN_AFTER).await,
            Err(error) => return Claim::Alone(Alone::Unusable(error.to_string())),
        }
    }
}

/// Asks our window to show itself for a later start; whether it does.
fn show(
    activated: &Activated,
    log: &Mutex<LogSpacing>,
) -> impl Future<Output = bool> + Send + use<> {
    let line = log
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .line(Instant::now());
    if let Some(skipped) = line {
        info!(
            earlier_not_logged = skipped,
            "another start asked to show the window"
        );
    } else {
        debug!("another start asked to show the window");
    }
    let answer = activated(LaunchIds::default());
    async move {
        match answer {
            Ok(answer) => answer.wait().await.is_ok(),
            Err(Closing) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{super::ANSWER_TIMEOUT, *};
    use crate::single_instance::{Deliveries, WindowSystem};

    /// A start that finds nothing opens the window; the next one hands over and shows it; one that comes while the
    /// window closes waits until it is gone and is the first then.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_start_shows_the_open_window_and_follows_a_closing_one() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::for_tests(folder.path());
        let deliveries = Arc::new(Deliveries::new());
        let taking = Arc::clone(&deliveries);
        let first = claim_at(
            &place,
            ANSWER_TIMEOUT,
            Arc::new(move |ids| taking.deliver(ids, Instant::now(), || ())),
        )
        .await;
        let Claim::Primary(first) = first else {
            panic!("{first:?}");
        };
        let later = || {
            let place = place.clone();
            async move { claim_at(&place, ANSWER_TIMEOUT, Arc::new(|_| Ok(Answer::now()))).await }
        };
        // Before there is a window it is on its way, which is answer enough.
        let second = later().await;
        assert!(matches!(second, Claim::HandedOver), "{second:?}");

        deliveries.open(WindowSystem::Other, || ());
        deliveries.close();
        let third = tokio::spawn(later());
        tokio::time::sleep(AGAIN_AFTER * 4).await;
        assert!(!third.is_finished(), "it waits for the place");
        first.release().await;
        let third = third.await.unwrap();
        assert!(matches!(third, Claim::Primary(_)), "{third:?}");
    }

    #[tokio::test]
    async fn a_window_that_never_ends_closing_costs_one_deadline() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::for_tests(folder.path());
        let first = claim_at(&place, ANSWER_TIMEOUT, Arc::new(|_| Err(Closing))).await;
        assert!(matches!(first, Claim::Primary(_)), "{first:?}");
        let short = Duration::from_millis(300);
        let start = Instant::now();
        let second = claim_at(&place, short, Arc::new(|_| Ok(Answer::now()))).await;
        assert!(
            matches!(second, Claim::Alone(Alone::Failed(_))),
            "{second:?}"
        );
        assert!(start.elapsed() < short * 4);
    }
}
