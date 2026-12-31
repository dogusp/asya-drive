//! `asya-drived`: the entry point. It takes the process protections first, reads the command
//! line, starts logging and the Tokio runtime, and runs the service (see the library).

// Windows would open a terminal for it at every login.
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::{
    io::{self, Write as _},
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use asya_drive_desktop::main_thread;
use asya_drived::{
    VERSION,
    cli::{self, Command},
    exit::Status,
    hardening,
    service::{self, Stop},
    watch,
};
use tokio::sync::Notify;
use tracing::{error, info};

/// How long the process waits, once everything has stopped, for work that still blocks a thread. The
/// core's own limit for stopping is over by then.
const LAST_WAIT: Duration = Duration::from_millis(500);

fn main() -> ExitCode {
    // First, before any thread or secret exists (ARCHITECTURE §12).
    let hardened = hardening::keep_memory_private();

    let (watches, ended) = match cli::parse(std::env::args_os().skip(1)) {
        Ok(Command::Run) => (cli::starts_again_itself(), None),
        Ok(Command::Watched(ended)) => (false, ended),
        Ok(Command::Help) => return print(&cli::help()),
        Ok(Command::Version) => return print(&format!("asya-drived {VERSION}\n")),
        Err(problem) => {
            to_the_terminal();
            // Nothing useful is left to do if standard error is closed.
            let _ = writeln!(
                io::stderr().lock(),
                "asya-drived: {problem}\nTry `asya-drived --help` for more information."
            );
            return Status::Usage.into();
        }
    };

    let logging = asya_drive_log::Options {
        keep: !watches,
        ..asya_drive_log::Options::default()
    };
    if let Err(problem) = asya_drive_log::init(logging) {
        // Only possible if something set a logger before `main`; the daemon runs on without
        // its own, and says so where it still can.
        let _ = writeln!(io::stderr().lock(), "asya-drived: {problem}");
    }
    // Before anything is started from here.
    #[cfg(windows)]
    if let Err(problem) = asya_drive_portable::windows::leave_this_folder() {
        tracing::warn!(error = %problem, "cannot leave the folder this was started in; an update may find it in use");
    }
    if let Err(problem) = hardened {
        error!(
            error = %problem,
            "cannot keep our memory out of what the system writes after a crash; not running, as \
             secrets could be in it"
        );
        return Status::Failure.into();
    }
    if watches {
        return keep_running().into();
    }
    if let Some(ended) = ended {
        // Here too: this is the log that "Save diagnostics" has.
        tracing::warn!(%ended, "started again: the one before ended by an error");
    }

    // On Windows and a Mac the first thread is the one that hears of the end of the session.
    let session_ends = Arc::new(Notify::new());
    let ends = Arc::clone(&session_ends);
    main_thread::on_a_thread_beside(move || serve(&ends), move || session_ends.notify_one()).into()
}

/// Runs the daemon as a child of this process, and again after an error.
fn keep_running() -> Status {
    match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(watch::run()),
        Err(problem) => {
            error!(error = %problem, "cannot start the async runtime");
            Status::Failure
        }
    }
}

/// Runs the service until it stops.
fn serve(session_ends: &Notify) -> Status {
    // The unit of the packages does it for them.
    #[cfg(target_os = "linux")]
    if asya_drive_portable::appimage::is_one() {
        hardening::gain_no_rights(zbus::connection::Builder::session());
    }
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("asya-drived")
        .build()
    {
        Ok(runtime) => runtime,
        Err(problem) => {
            error!(error = %problem, "cannot start the async runtime");
            return Status::Failure;
        }
    };

    let ended = runtime.block_on(service::run(session_ends.notified()));
    end(runtime);
    match ended {
        Ok(
            Stop::Terminate | Stop::Interrupt | Stop::BusClosed | Stop::SessionEnds | Stop::Quit,
        ) => {
            info!("stopped");
            Status::Success
        }
        Err(problem) => {
            error!(error = %asya_drive_log::chain(&problem), "cannot run");
            problem.exit_status()
        }
    }
}

/// Ends the runtime. Dropping it would wait without a limit for work that still blocks a thread (a
/// home folder on a network that went away).
fn end(runtime: tokio::runtime::Runtime) {
    runtime.shutdown_timeout(LAST_WAIT);
}

/// Has what is written next appear in the terminal the program was started in: Windows gives this program none.
fn to_the_terminal() {
    #[cfg(windows)]
    asya_drive_portable::windows::use_the_callers_terminal();
}

/// Writes `text` to standard output; a closed or full output is a failure.
fn print(text: &str) -> ExitCode {
    to_the_terminal();
    match io::stdout().lock().write_all(text.as_bytes()) {
        Ok(()) => Status::Success.into(),
        Err(_) => Status::Failure.into(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::time::Instant;

    use super::*;

    #[test]
    fn blocked_work_does_not_keep_the_process() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (started, starting) = std::sync::mpsc::channel();
        let (_hold, held) = std::sync::mpsc::channel::<()>();
        runtime.spawn_blocking(move || {
            started.send(()).unwrap();
            // Until the test is over.
            let _ = held.recv_timeout(Duration::from_secs(60));
        });
        starting.recv().unwrap();
        let begun = Instant::now();
        end(runtime);
        assert!(begun.elapsed() < Duration::from_secs(30));
    }
}
