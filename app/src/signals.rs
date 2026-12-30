//! `SIGTERM` and `SIGINT` close the window the normal way (DESIGN §4.1): the event loop ends,
//! the application id is given up and the window's size is remembered, as when the user closes
//! it. Without this, the default action of either signal would end the process at once and the
//! size would be lost (a logout, `systemctl --user stop`, Ctrl+C in a terminal).
//!
//! The signals are caught from the moment [`quit_on_signals`] returns; before then their default
//! action applies, which is right: nothing is open yet that needs closing. Once the window has
//! closed, `quit` answers false and is not called again; a signal that arrives while the size is
//! being written is caught and ignored, and the process ends a moment later on its own.
//!
//! Closing the normal way needs the Qt thread, which may hang. A process that is still there
//! [`PATIENCE`] after the first signal did not serve it: both signals get their default action
//! back, so the next one ends the process as if it had never been caught. A second signal before
//! that (an impatient second Ctrl+C) still leaves the window its time to close.
//!
//! This must work while the rest of the window does not, so the signals have a thread of their own,
//! not the runtime of the D-Bus work, and wait for the log only a moment: a Qt thread stuck
//! writing a line (to a terminal stopped with Ctrl+S, or a pipe nobody reads) holds the log,
//! and every other thread that logs waits for it. A thread can hang in worse places, with the
//! lock of the memory itself; then the signals' thread hangs too. What gives the default action
//! back is therefore a second thread, there from the start, which until it has done that takes no
//! memory and no lock.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, Thread},
    time::Duration,
};

use rustix::process::Signal;
use tokio::signal::unix::{SignalKind, signal};
use tracing::{error, info, warn};

/// How long the window has to close after the first signal; from then on, another signal ends
/// the process at once. Closing takes some tens of milliseconds, and at most about a second
/// when the bus does not answer the release of the application id.
pub const PATIENCE: Duration = Duration::from_secs(3);

/// The longest a signal waits for its line in the log before it is acted on without it.
const LOG_TIMEOUT: Duration = Duration::from_millis(200);

/// The name of the signals' thread in `top` and in crash reports.
const THREAD_NAME: &str = "asya-drive-signal";

/// The name of the thread that gives the signals their default action back.
const PATIENCE_THREAD_NAME: &str = "asya-drive-patience";

/// Catches `SIGTERM` and `SIGINT` and calls `quit` for each, from a thread of its own, until it
/// answers false (the window is gone). A signal that comes [`PATIENCE`] or more after the first
/// one ends the process with the signal's default action.
///
/// # Errors
///
/// When the thread cannot be started or a handler cannot be installed; a signal without a
/// handler keeps its default action.
pub fn quit_on_signals<F>(quit: F) -> io::Result<()>
where
    F: Fn() -> bool + Send + 'static,
{
    catch(PATIENCE, quit)
}

/// [`quit_on_signals`] with its patience given.
fn catch<F>(patience: Duration, quit: F) -> io::Result<()>
where
    F: Fn() -> bool + Send + 'static,
{
    let patience = Patience::start(patience)?;
    let (installed, result) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name(THREAD_NAME.to_owned())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = installed.send(Err(error));
                    return;
                }
            };
            runtime.block_on(async {
                let signals = signal(SignalKind::terminate())
                    .and_then(|terminate| Ok((terminate, signal(SignalKind::interrupt())?)));
                match signals {
                    Ok((terminate, interrupt)) => {
                        let _ = installed.send(Ok(()));
                        serve(terminate, interrupt, &patience, quit).await;
                    }
                    Err(error) => {
                        let _ = installed.send(Err(error));
                    }
                }
            });
        })?;
    result
        .recv()
        .unwrap_or_else(|_| Err(io::Error::other("the signals' thread ended")))
}

/// The time the window has once it was asked to close.
struct Patience {
    begun: Arc<AtomicBool>,
    thread: Thread,
}

impl Patience {
    /// Starts the thread that waits for the first signal, and then `patience` long.
    fn start(patience: Duration) -> io::Result<Self> {
        let begun = Arc::new(AtomicBool::new(false));
        let theirs = Arc::clone(&begun);
        let thread = thread::Builder::new()
            .name(PATIENCE_THREAD_NAME.to_owned())
            .spawn(move || {
                while !theirs.load(Ordering::Acquire) {
                    thread::park();
                }
                thread::sleep(patience);
                // No line, no memory and no lock before this is done.
                let restored = [Signal::TERM, Signal::INT].map(restore_default);
                for problem in restored.into_iter().filter_map(Result::err) {
                    error!(error = %problem, "a signal's default action could not be restored");
                }
                warn!("the window was asked to close and has not: the next signal ends it at once");
            })?
            .thread()
            .clone();
        Ok(Self { begun, thread })
    }

    /// The first signal is there; later ones change nothing.
    fn begin(&self) {
        self.begun.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

/// Acts on each signal as it comes; see [`quit_on_signals`].
async fn serve(
    mut terminate: tokio::signal::unix::Signal,
    mut interrupt: tokio::signal::unix::Signal,
    patience: &Patience,
    quit: impl Fn() -> bool,
) {
    let mut open = true;
    loop {
        let name = tokio::select! {
            Some(()) = terminate.recv() => "SIGTERM",
            Some(()) = interrupt.recv() => "SIGINT",
            else => return,
        };
        // Before anything that a hung window could hold up.
        patience.begin();
        if open {
            log(move || info!(signal = name, "asked to quit: closing the window")).await;
            open = quit();
        }
    }
}

/// Writes a line with `write` on another thread, and waits for it at most [`LOG_TIMEOUT`].
async fn log(write: impl FnOnce() + Send + 'static) {
    // Late or failed, the signal matters more than its line.
    let _ = tokio::time::timeout(LOG_TIMEOUT, tokio::task::spawn_blocking(write)).await;
}

/// Gives `signal` its default action back.
#[allow(
    unsafe_code,
    reason = "the standard library, rustix and tokio offer no way to restore a signal's default action"
)]
fn restore_default(signal: Signal) -> io::Result<()> {
    // `SIG_DFL` and `SIG_ERR` of `<signal.h>`, the same on every Linux architecture and on macOS. The
    // handler is a pointer in C; `usize` is how the `libc` crate declares it too.
    const DEFAULT: usize = 0;
    const FAILED: usize = usize::MAX;
    unsafe extern "C" {
        #[link_name = "signal"]
        fn set_action(signal: std::ffi::c_int, handler: usize) -> usize;
    }
    // SAFETY: the declaration is C's `signal`, which the standard library links; the default
    // action is a valid handler and runs no code of ours, and `signal` may be called from any
    // thread.
    if unsafe { set_action(signal.as_raw(), DEFAULT) } == FAILED {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        os::unix::process::ExitStatusExt as _, process::ExitStatus, sync::atomic::AtomicUsize,
        time::Instant,
    };

    use rustix::process::{getpid, kill_process};

    use super::*;

    /// Set for the child process a test runs its body in.
    const CHILD: &str = "ASYA_DRIVE_SIGNALS_TEST_CHILD";

    /// Runs `test` again in a child process of its own (`--exact`) with [`CHILD`] set to
    /// `part`, so the test runner's other tests never see its signals; how the child ended.
    fn in_a_child(test: &str, part: &str) -> ExitStatus {
        std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("signals::tests::{test}"),
                "--test-threads=1",
            ])
            .env(CHILD, part)
            .status()
            .unwrap()
    }

    /// A window that hangs, or one whose process hangs after it closed (`quit` answers false):
    /// signals within the patience do not end it, the next one after it does, as if it had
    /// never been caught. The same when the hung thread holds the log, as one stuck writing a
    /// line does, and when it holds up the signals' own thread.
    #[test]
    fn a_signal_after_an_unserved_one_ends_the_process() {
        const PATIENCE: Duration = Duration::from_secs(1);
        let Ok(part) = std::env::var(CHILD) else {
            for part in ["window hangs", "window gone", "log held", "signals held"] {
                let status = in_a_child("a_signal_after_an_unserved_one_ends_the_process", part);
                assert_eq!(
                    status.signal(),
                    Some(Signal::INT.as_raw()),
                    "{part}: {status:?}"
                );
            }
            return;
        };
        let gone = part == "window gone";
        asya_drive_log::init(asya_drive_log::Options::default()).unwrap();
        let held = (part == "log held").then(|| std::io::stderr().lock());
        let stuck = part == "signals held";
        catch(PATIENCE, move || {
            if stuck {
                loop {
                    std::thread::park();
                }
            }
            !gone
        })
        .unwrap();
        let me = getpid();
        let started = Instant::now();
        kill_process(me, Signal::TERM).unwrap();
        kill_process(me, Signal::INT).unwrap();
        // Both are caught: this line is reached, and the process lives on past the patience.
        std::thread::sleep(PATIENCE + Duration::from_millis(500));
        assert!(started.elapsed() > PATIENCE);
        kill_process(me, Signal::INT).unwrap();
        std::thread::sleep(Duration::from_secs(20));
        drop(held);
        panic!("the process outlived its last signal");
    }

    /// A signal reaches `quit`; once it answers false, later ones do not.
    #[test]
    fn each_signal_asks_to_quit_until_the_window_is_gone() {
        if std::env::var_os(CHILD).is_none() {
            let status = in_a_child("each_signal_asks_to_quit_until_the_window_is_gone", "all");
            assert!(status.success());
            return;
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        // Patience a slow machine does not outlast.
        catch(Duration::from_secs(600), move || {
            // The first two are answered "still open", the third "gone".
            counted.fetch_add(1, Ordering::SeqCst) < 2
        })
        .unwrap();
        let wait_for = |count: usize| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while calls.load(Ordering::SeqCst) < count {
                assert!(Instant::now() < deadline, "no call {count}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let me = getpid();
        for (signal, count) in [(Signal::TERM, 1), (Signal::INT, 2), (Signal::TERM, 3)] {
            kill_process(me, signal).unwrap();
            wait_for(count);
        }
        // The window is gone: a fourth signal is caught (the process lives on) and not counted.
        kill_process(me, Signal::INT).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }
}
