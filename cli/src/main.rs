//! `asya-drive-cli`: the Asya Drive command line, a client of the daemon like the window, for
//! terminals, scripts and machines without a desktop (ARCHITECTURE §4). It holds no state and
//! reads nothing but the daemon's answers.
//!
//! - `arguments`: the command line;
//! - `run`: what the commands ask the daemon, and its failures as exit statuses;
//! - `show`: what is printed, with everything from outside made safe for a terminal;
//! - `exit`: the exit statuses.

mod arguments;
mod exit;
mod run;
mod show;

use std::{
    io::{self, Write as _},
    process::ExitCode,
};

use crate::{arguments::Command, exit::Status, run::Failure};

fn main() -> ExitCode {
    let command = match arguments::parse(std::env::args_os().skip(1)) {
        Ok(command) => command,
        Err(problem) => {
            complain(&format!(
                "{problem}\nTry `asya-drive-cli --help` for more information."
            ));
            return Status::Usage.into();
        }
    };
    let text = match &command {
        Command::Help => Some(arguments::help()),
        Command::Version => Some(format!("asya-drive-cli {}\n", env!("CARGO_PKG_VERSION"))),
        Command::Accounts { .. } | Command::Folders(_) => None,
    };
    let result = match text {
        Some(text) => io::stdout()
            .lock()
            .write_all(text.as_bytes())
            .map_err(Failure::from),
        None => ask(&command),
    };
    match result {
        Ok(()) => Status::Success.into(),
        Err(failure) => {
            if let Some(message) = failure.message() {
                complain(&message);
            }
            failure.status().into()
        }
    }
}

/// Runs a command that asks the daemon.
fn ask(command: &Command) -> Result<(), Failure> {
    if std::env::var_os(asya_drive_log::ENV_VAR).is_some()
        && let Err(problem) = asya_drive_log::init(asya_drive_log::Options::default())
    {
        // Only when something set a logger before; the command works without one.
        complain(&problem.to_string());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::from)?
        .block_on(run::run(command))
}

/// Writes `text` to standard error, under the program's name.
fn complain(text: &str) {
    // Nothing useful is left to do if standard error is closed.
    let _ = writeln!(io::stderr().lock(), "asya-drive-cli: {text}");
}
