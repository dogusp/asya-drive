//! The network there is: when it is back everything that waits for the drive asks it at once, and while it
//! is a metered one the large files wait (DESIGN §9.3).
//!
//! What the desktop says is a hint and nothing more. Without it every account finds out by itself, with
//! its own waits between two tries; and "offline" never keeps anything from trying.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_desktop::network::{Connectivity, Metered, NetworkMonitor, NetworkState};
use asya_drive_ipc::Event;
use tracing::{debug, info};

use super::Inner;
use crate::shared::{Live, Shared, State};

/// The size of the smallest file that waits on a metered network: one byte over 10 MB, so that a file of
/// exactly 10 MB still goes.
const LARGE: u64 = 10 * 1024 * 1024 + 1;

/// What is known of the network: whether there is one, and whether it is metered.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Seen {
    online: Option<bool>,
    metered: Option<bool>,
}

fn seen(state: &NetworkState) -> Seen {
    let NetworkState::Known(network) = state else {
        return Seen::default();
    };
    Seen {
        online: match network.connectivity {
            Connectivity::None => Some(false),
            Connectivity::Unknown => None,
            // A network that asks for a login first, or one without the internet: the provider may be
            // reached or not, and asking costs nothing.
            Connectivity::Limited | Connectivity::CaptivePortal | Connectivity::Full => Some(true),
        },
        metered: match network.metered {
            Metered::Yes => Some(true),
            Metered::No => Some(false),
            Metered::Unknown => None,
        },
    }
}

/// Whether asking the drive again is worth it: there was no network, or one that did not lead anywhere,
/// and now there is a better one.
fn is_back(before: Option<Connectivity>, now: Connectivity) -> bool {
    let use_of = |connectivity| match connectivity {
        Connectivity::None => 0,
        Connectivity::Unknown | Connectivity::Limited | Connectivity::CaptivePortal => 1,
        Connectivity::Full => 2,
    };
    before.is_some_and(|before| use_of(now) > use_of(before))
}

impl Inner {
    /// From which size on files wait, for an account whose user said `anyway`.
    fn large_files_wait(&self, anyway: bool) -> Option<u64> {
        let waits = self.metered == Some(true) && self.kept.pause_on_metered && !anyway;
        waits.then_some(LARGE)
    }
}

/// Tells every account's engine how large files go now. "Sync anyway" is over once everything was synced,
/// or as soon as the network is not known to be metered: the next metered one is another question. Two
/// metered networks one right after the other are the same one here, as the desktop does not say which
/// network it speaks of.
pub(crate) fn apply(shared: &Shared) {
    let (waits, goes, metered) = shared.life.with(|inner| {
        let (waits, goes) = (inner.large_files_wait(false), inner.large_files_wait(true));
        (waits, goes, inner.metered)
    });
    shared.with(|state| {
        for live in state.all_mut() {
            if live.anyway && (metered != Some(true) || live.synced.has_nothing_on_its_way()) {
                debug!(account = %live.record.id, "large files wait on a metered network again");
                live.anyway = false;
            }
            let from = if live.anyway { goes } else { waits };
            live.sync.large_files_wait(from);
        }
    });
}

/// Has every account ask its drive.
pub(super) fn go_on(shared: &Shared) {
    let now = Instant::now();
    let told: Vec<String> = shared.with(|state| {
        let mut told = Vec::new();
        let State {
            accounts,
            libraries,
            ..
        } = state;
        // "It opens when you're back online": from now on that is no news.
        let mut reached = |live: &mut Live| {
            if live.synced.opening.is_reached() {
                told.push(live.record.id.clone());
            }
        };
        for live in accounts.iter_mut().filter(|live| live.visible()) {
            let may_ask = live.may_ask(now);
            live.go_on(now);
            reached(&mut live.live);
            let below = libraries.iter_mut();
            for library in below.filter(|library| library.account == live.live.record.id) {
                library.go_on(may_ask);
                reached(&mut library.live);
            }
        }
        told
    });
    for account in told {
        shared.emit(Event::FilesHereChanged(account));
    }
}

/// Follows the network until the daemon stops.
pub(super) async fn run(shared: Arc<Shared>, monitor: NetworkMonitor) {
    let mut network = monitor.state();
    let mut changes = shared.life.changes.subscribe();
    let mut before = None;
    loop {
        changes.borrow_and_update();
        let state = network.borrow_and_update().clone();
        let now = seen(&state);
        let is_news = shared.life.with(|inner| {
            inner.online = now.online;
            std::mem::replace(&mut inner.metered, now.metered) != now.metered
        });
        apply(&shared);
        if is_news {
            info!(metered = ?now.metered, "the network is another one");
            shared.emit(Event::SettingsChanged);
        }
        if let NetworkState::Known(network) = state {
            if is_back(before, network.connectivity) {
                info!("the network is back");
                go_on(&shared);
            }
            before = Some(network.connectivity);
        }
        tokio::select! {
            told = network.changed() => {
                if told.is_err() {
                    // The bus is gone, and what it said last with it.
                    shared.life.with(|inner| (inner.online, inner.metered) = (None, None));
                    apply(&shared);
                    return;
                }
            }
            // The sender lives in what this task holds: there is no error.
            _ = changes.changed() => {
                // What an account does is told several times a second.
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            () = shared.stop.cancelled() => return,
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_desktop::network::Network;

    use super::*;
    use crate::testing::Session;
    use crate::{databases::tests::shared_at, file::tests::record, shared::Account};

    /// What was allowed on one hotspot is not allowed on the next, though between the two nobody said
    /// "not metered".
    #[tokio::test]
    async fn sync_anyway_ends_when_the_network_is_not_known_to_be_metered() {
        let session = Session::start();
        let dir = tempfile::tempdir().unwrap();
        let machine = crate::Machine::new(dir.path());
        let shared = shared_at(&session, dir.path(), machine, &crate::Timing::default()).await;
        // Its files are still on their way.
        shared.with(|state| state.accounts.push(Account::new(record(1))));
        for (metered, stays) in [(Some(true), true), (None, false), (Some(false), false)] {
            shared.with(|state| state.accounts[0].anyway = true);
            shared.life.with(|inner| inner.metered = metered);
            apply(&shared);
            assert_eq!(
                shared.with(|state| state.accounts[0].anyway),
                stays,
                "{metered:?}"
            );
            // Metered again, nothing is allowed that was not allowed anew.
            shared.life.with(|inner| inner.metered = Some(true));
            apply(&shared);
            assert_eq!(shared.with(|state| state.accounts[0].anyway), stays);
        }
    }

    #[test]
    fn large_files_wait_only_on_a_metered_network() {
        let mut inner = Inner::default();
        for (metered, waits) in [(None, None), (Some(false), None), (Some(true), Some(LARGE))] {
            inner.metered = metered;
            assert_eq!(inner.large_files_wait(false), waits, "{metered:?}");
            assert_eq!(inner.large_files_wait(true), None);
        }
        inner.kept.pause_on_metered = false;
        assert_eq!(inner.large_files_wait(false), None);
    }

    #[test]
    fn only_a_better_network_is_news() {
        use Connectivity::{CaptivePortal, Full, None as Nothing, Unknown};
        for (before, now, back) in [
            (Some(Nothing), Full, true),
            (Some(Nothing), Unknown, true),
            (Some(CaptivePortal), Full, true),
            (Some(Full), Full, false),
            (Some(Full), Nothing, false),
            (Some(Full), CaptivePortal, false),
            // The first thing that is known: every account asks its drive at the start anyway.
            (None, Full, false),
        ] {
            assert_eq!(is_back(before, now), back, "{before:?} {now:?}");
        }
    }

    #[test]
    fn what_nobody_knows_is_not_guessed() {
        assert_eq!(seen(&NetworkState::Starting), Seen::default());
        let network = |connectivity, metered| {
            seen(&NetworkState::Known(Network {
                connectivity,
                metered,
            }))
        };
        assert_eq!(
            network(Connectivity::Unknown, Metered::Unknown),
            Seen::default()
        );
        assert_eq!(
            network(Connectivity::CaptivePortal, Metered::Yes),
            Seen {
                online: Some(true),
                metered: Some(true)
            }
        );
        assert_eq!(network(Connectivity::None, Metered::No).online, Some(false));
    }
}
