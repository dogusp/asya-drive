//! The network as Windows sees it, which calls us with every change. That call is there from Windows 10, version
//! 2004, on.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{ffi::c_void, io, ptr};

use tokio::sync::watch;
use windows_sys::Win32::{
    Foundation::HANDLE,
    NetworkManagement::IpHelper::{CancelMibChangeNotify2, NotifyNetworkConnectivityHintChange},
    Networking::WinSock::{
        NL_NETWORK_CONNECTIVITY_HINT, NetworkConnectivityCostHintFixed,
        NetworkConnectivityCostHintUnrestricted, NetworkConnectivityCostHintVariable,
        NetworkConnectivityLevelHintConstrainedInternetAccess,
        NetworkConnectivityLevelHintInternetAccess, NetworkConnectivityLevelHintLocalAccess,
        NetworkConnectivityLevelHintNone,
    },
};

use crate::{
    Unavailable,
    network::{Connectivity, Metered, Network, NetworkState},
};

/// Follows the network until it is dropped.
#[derive(Debug)]
pub struct NetworkMonitor {
    state: watch::Receiver<NetworkState>,
    _registration: Option<Registration>,
}

impl NetworkMonitor {
    /// Starts following.
    #[must_use]
    pub fn start() -> Self {
        let (sender, state) = watch::channel(NetworkState::Starting);
        let registration = Registration::new(sender);
        Self {
            state,
            _registration: registration,
        }
    }

    /// The state, and every change of it.
    #[must_use]
    pub fn state(&self) -> watch::Receiver<NetworkState> {
        self.state.clone()
    }
}

/// That Windows calls [`told`] with `to`.
#[derive(Debug)]
struct Registration {
    handle: HANDLE,
    to: *mut watch::Sender<NetworkState>,
}

// SAFETY: a handle belongs to the process, not to a thread; and a `watch::Sender`, which is all that `to` points
// to, may be used and dropped on any thread.
unsafe impl Send for Registration {}
// SAFETY: nothing can be done with a `&Registration`.
unsafe impl Sync for Registration {}

impl Registration {
    fn new(sender: watch::Sender<NetworkState>) -> Option<Self> {
        let to = Box::into_raw(Box::new(sender));
        let mut handle: HANDLE = ptr::null_mut();
        // SAFETY: `told` has the shape that is asked for, and what `to` points to lives until the registration
        // was taken back.
        let failed = unsafe {
            NotifyNetworkConnectivityHintChange(
                Some(told),
                to.cast_const().cast(),
                true,
                &raw mut handle,
            )
        };
        if failed == 0 {
            return Some(Self { handle, to });
        }
        // SAFETY: it comes from the box above, and Windows did not take it.
        let sender = unsafe { Box::from_raw(to) };
        let error = io::Error::from_raw_os_error(failed.cast_signed());
        sender.send_replace(NetworkState::Unavailable(Unavailable::Refused {
            service: "the network's state",
            error: error.to_string(),
        }));
        None
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        // SAFETY: the handle is a registration that was not taken back. This waits for a call that is under way,
        // and never runs inside one, as `told` drops nothing of ours. After it nobody else has `to`, which comes
        // from a box.
        unsafe {
            if CancelMibChangeNotify2(self.handle) == 0 {
                drop(Box::from_raw(self.to));
            }
        }
    }
}

/// Windows calls this, with what is so now and then with every change.
unsafe extern "system" fn told(to: *const c_void, hint: NL_NETWORK_CONNECTIVITY_HINT) {
    // SAFETY: it is what was registered, and lives for as long as this may be called.
    let state = unsafe { &*to.cast::<watch::Sender<NetworkState>>() };
    let new = NetworkState::Known(network(hint));
    state.send_if_modified(|old| {
        let changed = *old != new;
        if changed {
            *old = new;
        }
        changed
    });
}

#[allow(
    non_upper_case_globals,
    reason = "the constants are called as Microsoft calls them"
)]
fn network(hint: NL_NETWORK_CONNECTIVITY_HINT) -> Network {
    Network {
        connectivity: match hint.ConnectivityLevel {
            NetworkConnectivityLevelHintNone => Connectivity::None,
            NetworkConnectivityLevelHintLocalAccess => Connectivity::Limited,
            NetworkConnectivityLevelHintConstrainedInternetAccess => Connectivity::CaptivePortal,
            NetworkConnectivityLevelHintInternetAccess => Connectivity::Full,
            // Unknown, and hidden: there is one that Windows says nothing about.
            _ => Connectivity::Unknown,
        },
        metered: match hint.ConnectivityCost {
            _ if hint.ApproachingDataLimit || hint.OverDataLimit || hint.Roaming => Metered::Yes,
            NetworkConnectivityCostHintFixed | NetworkConnectivityCostHintVariable => Metered::Yes,
            NetworkConnectivityCostHintUnrestricted => Metered::No,
            _ => Metered::Unknown,
        },
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn windows_says_what_there_is_and_stops_when_nobody_listens() {
        let monitor = NetworkMonitor::start();
        let mut state = monitor.state();
        let known = state.wait_for(|state| *state != NetworkState::Starting);
        let known = tokio::time::timeout(Duration::from_secs(60), known).await;
        let known = known.unwrap().unwrap().clone();
        assert!(matches!(known, NetworkState::Known(_)), "{known:?}");
        drop(monitor);
        assert!(state.changed().await.is_err());
    }

    #[test]
    fn a_hint_is_read() {
        let hint = |level, cost| NL_NETWORK_CONNECTIVITY_HINT {
            ConnectivityLevel: level,
            ConnectivityCost: cost,
            ..NL_NETWORK_CONNECTIVITY_HINT::default()
        };
        for (level, connectivity) in [
            (0, Connectivity::Unknown),
            (1, Connectivity::None),
            (2, Connectivity::Limited),
            (3, Connectivity::Full),
            (4, Connectivity::CaptivePortal),
            (5, Connectivity::Unknown),
            (99, Connectivity::Unknown),
        ] {
            assert_eq!(
                network(hint(level, 0)).connectivity,
                connectivity,
                "{level}"
            );
        }
        for (cost, metered) in [
            (0, Metered::Unknown),
            (1, Metered::No),
            (2, Metered::Yes),
            (3, Metered::Yes),
            (99, Metered::Unknown),
        ] {
            assert_eq!(network(hint(3, cost)).metered, metered, "{cost}");
        }
        let mut abroad = hint(3, 1);
        abroad.Roaming = true;
        assert_eq!(network(abroad).metered, Metered::Yes);
    }
}
