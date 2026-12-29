//! The network as macOS sees it: a path monitor of Apple's Network framework, which calls us with every change.
//! Its declarations are written here, from `Network/path_monitor.h` and `Network/path.h`, for no crate has them.
#![allow(
    unsafe_code,
    reason = "Apple's own calls; the standard library has none for these"
)]

use std::ffi::c_void;

use block2::{DynBlock, RcBlock};
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use tokio::sync::watch;

use crate::network::{Connectivity, Metered, Network, NetworkState};

/// An object of the Network framework: a monitor, or a path.
type Object = *mut c_void;

/// `nw_path_status_t`.
const SATISFIED: i32 = 1;
const UNSATISFIED: i32 = 2;

#[link(name = "Network", kind = "framework")]
unsafe extern "C" {
    fn nw_path_monitor_create() -> Object;
    fn nw_path_monitor_set_queue(monitor: Object, queue: &DispatchQueue);
    fn nw_path_monitor_set_update_handler(monitor: Object, handler: &DynBlock<dyn Fn(Object)>);
    fn nw_path_monitor_start(monitor: Object);
    fn nw_path_monitor_cancel(monitor: Object);
    fn nw_path_get_status(path: Object) -> i32;
    fn nw_path_is_expensive(path: Object) -> bool;
    fn nw_path_is_constrained(path: Object) -> bool;
    fn nw_release(object: Object);
}

/// Follows the network until it is dropped.
#[derive(Debug)]
pub struct NetworkMonitor {
    state: watch::Receiver<NetworkState>,
    monitor: Object,
    /// The monitor keeps it too; here so that it is seen to live as long.
    _queue: DispatchRetained<DispatchQueue>,
}

// SAFETY: the objects of the Network framework may be used and let go on any thread, and with a
// `&NetworkMonitor` nothing is done with it.
unsafe impl Send for NetworkMonitor {}
// SAFETY: as above.
unsafe impl Sync for NetworkMonitor {}

impl NetworkMonitor {
    /// Starts following.
    #[must_use]
    pub fn start() -> Self {
        let (sender, state) = watch::channel(NetworkState::Starting);
        let queue = DispatchQueue::new(
            "io.github.dogusp.AsyaDrive.network",
            DispatchQueueAttr::SERIAL,
        );
        let told = RcBlock::new(move |path: Object| {
            // SAFETY: the path is there for the length of this call.
            let new = NetworkState::Known(unsafe {
                network(
                    nw_path_get_status(path),
                    nw_path_is_expensive(path),
                    nw_path_is_constrained(path),
                )
            });
            sender.send_if_modified(|old| {
                let changed = *old != new;
                if changed {
                    *old = new;
                }
                changed
            });
        });
        // SAFETY: the monitor is a new one, that is set up before it is started; it copies the block, which owns all
        // that it uses and may be called on any thread, and keeps the queue.
        let monitor = unsafe {
            let monitor = nw_path_monitor_create();
            nw_path_monitor_set_queue(monitor, &queue);
            nw_path_monitor_set_update_handler(monitor, &told);
            nw_path_monitor_start(monitor);
            monitor
        };
        Self {
            state,
            monitor,
            _queue: queue,
        }
    }

    /// The state, and every change of it.
    #[must_use]
    pub fn state(&self) -> watch::Receiver<NetworkState> {
        self.state.clone()
    }
}

impl Drop for NetworkMonitor {
    fn drop(&mut self) {
        // SAFETY: it was made in `start` and is let go once. macOS keeps what a call that is under way needs.
        unsafe {
            nw_path_monitor_cancel(self.monitor);
            nw_release(self.monitor);
        }
    }
}

/// `expensive` is a phone's network or its hotspot, `constrained` one that the user told to use little.
fn network(status: i32, expensive: bool, constrained: bool) -> Network {
    Network {
        connectivity: match status {
            SATISFIED => Connectivity::Full,
            UNSATISFIED => Connectivity::None,
            // One that would come up when it is asked for, as some VPNs do.
            _ => Connectivity::Unknown,
        },
        metered: if expensive || constrained {
            Metered::Yes
        } else {
            Metered::No
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn macos_says_what_there_is_and_stops_when_nobody_listens() {
        let monitor = NetworkMonitor::start();
        let mut state = monitor.state();
        let limit = Duration::from_secs(60);
        let known = state.wait_for(|state| *state != NetworkState::Starting);
        let known = tokio::time::timeout(limit, known)
            .await
            .unwrap()
            .unwrap()
            .clone();
        assert!(matches!(known, NetworkState::Known(_)), "{known:?}");
        drop(monitor);
        // The block goes with the monitor, and the sender with the block.
        let gone = tokio::time::timeout(limit, async { while state.changed().await.is_ok() {} });
        gone.await.unwrap();
    }

    #[test]
    fn a_path_is_read() {
        let full = Network {
            connectivity: Connectivity::Full,
            metered: Metered::No,
        };
        assert_eq!(network(1, false, false), full);
        assert_eq!(network(1, true, false).metered, Metered::Yes);
        assert_eq!(network(1, false, true).metered, Metered::Yes);
        assert_eq!(network(2, false, false).connectivity, Connectivity::None);
        for odd in [0, 3, 99] {
            assert_eq!(
                network(odd, false, false).connectivity,
                Connectivity::Unknown
            );
        }
    }
}
