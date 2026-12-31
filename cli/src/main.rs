//! `asya-drive-cli`: the Asya Drive command line, a client of the daemon like the window, for
//! terminals, scripts and machines without a desktop (ARCHITECTURE §4). It holds no state and
//! reads nothing but the daemon's answers.
//!
//! - `arguments`: the command line;
//! - `run`: what the commands ask the daemon, and its failures as exit statuses;
//! - `signin`: the same for adding an account and signing one in again;
//! - `reasons`: what is said when a sign-in fails or ends;
//! - `terminal`: what the user types meanwhile;
//! - `service`: the provider's words in the texts;
//! - `sync`: the same for the commands about syncing;
//! - `files`: the same for files on demand: what is on this computer, what is always kept, freeing space;
//! - `libraries`: SharePoint libraries: finding, adding and stopping one, and how they stand among the accounts;
//! - `file_manager`: the same for the menus of the file managers, which are told nothing;
//! - `conflicts`: the same for files that changed in two places;
//! - `decide`: the same for what waits for the user's decision;
//! - `documents`: the same for the documents of a Google Drive, and its addresses;
//! - `life`: the same for the settings, "Sync anyway" and stopping Asya Drive;
//! - `version`: the same for asking whether there is a newer version;
//! - `words`: what is said about syncing;
//! - `show`: what is printed, with everything from outside made safe for a terminal;
//! - `exit`: the exit statuses.

mod arguments;
mod choose;
mod conflicts;
mod decide;
mod documents;
mod exit;
mod file_manager;
mod files;
mod libraries;
mod life;
mod reasons;
mod removal;
mod run;
mod service;
mod show;
mod signin;
mod sync;
mod terminal;
mod version;
mod words;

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
        Command::Add(_)
        | Command::SignIn(_)
        | Command::Accounts { .. }
        | Command::Sites(_)
        | Command::Libraries(_)
        | Command::AddLibrary(_)
        | Command::StopLibrary(_)
        | Command::Folders(_)
        | Command::Setup(_)
        | Command::Choose(_)
        | Command::Files(_)
        | Command::AlwaysKeep { .. }
        | Command::Download(_)
        | Command::FreeUp { .. }
        | Command::FromFileManager(_)
        | Command::Status(_)
        | Command::Issues(_)
        | Command::Conflicts(_)
        | Command::Documents(_)
        | Command::WebPage(_)
        | Command::Pause(_)
        | Command::Resume(_)
        | Command::Review(_)
        | Command::Locate(_)
        | Command::UseNewDrive(_)
        | Command::SyncAnyway(_)
        | Command::Settings(_)
        | Command::NewVersion { .. }
        | Command::Quit { .. }
        | Command::BeforeRemoval(_) => None,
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
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::from)?;
    let result = runtime.block_on(run::run(command));
    // A thread may still wait for a line nobody needs any more: the program does not.
    runtime.shutdown_background();
    result
}

/// Writes `text` to standard error, under the program's name.
fn complain(text: &str) {
    // Nothing useful is left to do if standard error is closed.
    let _ = writeln!(io::stderr().lock(), "asya-drive-cli: {text}");
}
