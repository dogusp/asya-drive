//! The launch ids in the environment, on Linux.

use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

use tracing::warn;

use super::{ACTIVATION_TOKEN_VARIABLE, LaunchIds, STARTUP_ID_VARIABLE};

/// The number of threads of this process, from `/proc/self/task`; `None` when it cannot be read.
#[must_use]
pub fn thread_count() -> Option<usize> {
    std::fs::read_dir("/proc/self/task")
        .ok()
        .map(|entries| entries.flatten().count())
}

/// Reads the activation token and the startup id from the environment and removes both from it
/// (see the module's documentation).
///
/// It removes them only after checking that the process has exactly one thread
/// (`/proc/self/task`); otherwise, or when that cannot be read, the environment is left as it is
/// and the log says so: the ids are still returned, and Qt may then read them itself.
///
/// # Safety
///
/// Call it first in `main`, before anything that may start a thread. The thread check makes a
/// mistake visible instead of undefined, but a thread started by other code between the check and
/// the removal would still race: only the caller can rule that out.
#[allow(
    unsafe_code,
    reason = "removing an environment variable is only sound while the process has one thread"
)]
#[must_use]
pub unsafe fn take() -> LaunchIds {
    let read = |name: &str| std::env::var_os(name);
    let token = read(ACTIVATION_TOKEN_VARIABLE);
    let startup_id = read(STARTUP_ID_VARIABLE);
    let ids = LaunchIds::from_environment(
        token.as_deref().map(OsStr::as_bytes),
        startup_id.as_deref().map(OsStr::as_bytes),
    );
    if token.is_none() && startup_id.is_none() {
        return ids;
    }
    forget_if_alone(thread_count(), || {
        // SAFETY: `forget_if_alone` calls this only with one thread, checked just now; the
        // caller guarantees nothing starts one before `take` returns.
        unsafe { crate::bridge::window_system::forget_launch_environment() }
    });
    ids
}

/// Calls `forget` when `threads` is exactly one; otherwise logs that the environment is kept.
/// Whether it called it.
fn forget_if_alone(threads: Option<usize>, forget: impl FnOnce()) -> bool {
    if threads == Some(1) {
        forget();
        return true;
    }
    warn!(
        threads,
        "the launch ids stay in the environment: the process does not have exactly one thread"
    );
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From a second thread (and in any test, which libtest runs on threads of its own), the
    /// environment is never changed.
    #[test]
    fn a_process_with_another_thread_keeps_its_environment() {
        let threads = std::thread::spawn(thread_count).join().unwrap();
        assert!(threads.is_some_and(|count| count >= 2), "{threads:?}");
        let refused = std::thread::spawn(|| {
            forget_if_alone(thread_count(), || panic!("the environment must not change"))
        })
        .join()
        .unwrap();
        assert!(!refused);
        assert!(!forget_if_alone(None, || panic!("unknown means no")));
        assert!(!forget_if_alone(Some(0), || panic!(
            "no threads is nonsense"
        )));
        let mut called = false;
        assert!(forget_if_alone(Some(1), || called = true));
        assert!(called);
    }
}
