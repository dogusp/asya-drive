//! `asya-drived`: the entry point. It takes the process protections first, reads the command
//! line, starts logging and the Tokio runtime, and runs the service (see the library).

use std::{
    io::{self, Write as _},
    process::ExitCode,
    time::Duration,
};

use asya_drived::{
    VERSION,
    cli::{self, Command},
    exit::Status,
    hardening,
    service::{self, Stop},
};
use tracing::{error, info};

/// How long the process waits, once everything has stopped, for work that still blocks a thread. The
/// core's own limit for stopping is over by then.
const LAST_WAIT: Duration = Duration::from_millis(500);

fn main() -> ExitCode {
    // First, before any thread or secret exists (ARCHITECTURE §12).
    let hardened = hardening::disable_core_dumps();

    match cli::parse(std::env::args_os().skip(1)) {
        Ok(Command::Run) => {}
        Ok(Command::Help) => return print(&cli::help()),
        Ok(Command::Version) => return print(&format!("asya-drived {VERSION}\n")),
        Err(problem) => {
            // Nothing useful is left to do if standard error is closed.
            let _ = writeln!(
                io::stderr().lock(),
                "asya-drived: {problem}\nTry `asya-drived --help` for more information."
            );
            return Status::Usage.into();
        }
    }

    let logging = asya_drive_log::Options {
        keep: true,
        ..asya_drive_log::Options::default()
    };
    if let Err(problem) = asya_drive_log::init(logging) {
        // Only possible if something set a logger before `main`; the daemon runs on without
        // its own, and says so where it still can.
        let _ = writeln!(io::stderr().lock(), "asya-drived: {problem}");
    }
    if let Err(problem) = hardened {
        error!(
            error = %problem,
            "cannot turn core dumps off (prctl PR_SET_DUMPABLE); not running, as a crash could \
             leave secrets in a core dump"
        );
        return Status::Failure.into();
    }

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("asya-drived")
        .build()
    {
        Ok(runtime) => runtime,
        Err(problem) => {
            error!(error = %problem, "cannot start the async runtime");
            return Status::Failure.into();
        }
    };

    let ended = runtime.block_on(service::run());
    end(runtime);
    match ended {
        Ok(Stop::Terminate | Stop::Interrupt | Stop::BusClosed | Stop::Quit) => {
            info!("stopped");
            Status::Success.into()
        }
        Err(problem) => {
            error!(error = %asya_drive_log::chain(&problem), "cannot run");
            problem.exit_status().into()
        }
    }
}

/// Ends the runtime. Dropping it would wait without a limit for work that still blocks a thread (a
/// home folder on a network that went away).
fn end(runtime: tokio::runtime::Runtime) {
    runtime.shutdown_timeout(LAST_WAIT);
}

/// Writes `text` to standard output; a closed or full output is a failure.
fn print(text: &str) -> ExitCode {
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
