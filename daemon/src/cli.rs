//! The daemon's command line. The daemon is started with no arguments, on Linux by D-Bus activation or its
//! systemd unit; the options exist for people at a terminal.

use std::ffi::OsString;

/// Asks for the daemon proper, which is the child of the one that starts it again after an error ([`crate::watch`]). How the
/// one before ended may follow. It is for Asya Drive itself, where [`starts_again_itself`], so the help doesn't name it.
pub const WATCHED: &str = "--watched";

/// Whether nothing of the system starts the daemon again after an error, so that it does so itself: on Windows, on a Mac, and in the
/// `AppImage`, which has no systemd unit.
#[must_use]
pub fn starts_again_itself() -> bool {
    cfg!(not(target_os = "linux")) || is_an_appimage()
}

#[cfg(target_os = "linux")]
fn is_an_appimage() -> bool {
    asya_drive_portable::appimage::is_one()
}

#[cfg(not(target_os = "linux"))]
fn is_an_appimage() -> bool {
    false
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Run the daemon (no arguments), where the system starts it again after an error; elsewhere run what does that.
    Run,
    /// Run the daemon proper ([`WATCHED`]); how the one before it ended, if it did.
    Watched(Option<String>),
    /// Print [`help`] and exit.
    Help,
    /// Print the version and exit.
    Version,
}

/// A command line the daemon does not accept.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum UsageError {
    /// An argument that is not an option of the daemon.
    #[error("unknown argument `{0}`")]
    Unknown(String),
    /// More than one option; the daemon takes at most one.
    #[error("too many arguments: the daemon takes at most one option")]
    TooMany,
}

/// Reads the arguments that follow the program's name.
///
/// # Errors
///
/// [`UsageError`] for anything but no arguments, `-h`/`--help` or `-V`/`--version`. An unknown
/// argument is reported lossily converted to UTF-8 and with control characters escaped, so it
/// cannot change the terminal.
pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Command, UsageError> {
    let mut arguments = arguments.into_iter();
    let Some(first) = arguments.next() else {
        return Ok(Command::Run);
    };
    let command = match first.to_str() {
        Some(WATCHED) if starts_again_itself() => {
            let ended = arguments.next();
            Command::Watched(ended.map(|ended| ended.to_string_lossy().into_owned()))
        }
        Some("-h" | "--help") => Command::Help,
        Some("-V" | "--version") => Command::Version,
        _ => {
            let shown = first.to_string_lossy().escape_debug().to_string();
            return Err(UsageError::Unknown(shown));
        }
    };
    if arguments.next().is_some() {
        return Err(UsageError::TooMany);
    }
    Ok(command)
}

/// Who starts the daemon.
const STARTED: &str = if cfg!(target_os = "linux") {
    " over the D-Bus session bus. D-Bus activation or the systemd user unit
asya-drived.service starts it; there is no need to start it by hand."
} else {
    ". Asya Drive starts it; there is no need to start it by hand."
};

/// What it stops for.
const STOPS: &str = if cfg!(windows) {
    "Ctrl+C or the end of the session"
} else {
    "SIGTERM, SIGINT or the end of the session"
};

/// The text `--help` prints.
#[must_use]
pub fn help() -> String {
    format!(
        "asya-drived {version}
The Asya Drive daemon: it keeps your cloud drives in sync and serves the Asya Drive window and
command-line tool{started}

Usage: asya-drived [--help | --version]

Options:
  -h, --help     Show this help and exit
  -V, --version  Show the version and exit

Environment:
  {log_variable}   What to log: a level (off, error, warn, info, debug, trace) or tracing
                 directives; \"info\" when unset. Directives without a level of their
                 own silence every other target: write \"info,asya_drived=debug\", not
                 \"asya_drived=debug\". Other libraries log at \"info\" at most, whatever
                 is asked.

Exit status:
  {success}  stopped normally ({stops})
  {failure}  failed; the reason is logged
  {usage}  wrong command-line arguments
  {running}  another asya-drived already runs in this session
",
        version = crate::VERSION,
        started = STARTED,
        stops = STOPS,
        log_variable = asya_drive_log::ENV_VAR,
        success = crate::exit::Status::Success.code(),
        failure = crate::exit::Status::Failure.code(),
        usage = crate::exit::Status::Usage.code(),
        running = crate::exit::Status::AlreadyRunning.code(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strs(arguments: &[&str]) -> Result<Command, UsageError> {
        parse(arguments.iter().map(OsString::from))
    }

    #[test]
    fn no_arguments_runs_the_daemon() {
        assert_eq!(parse_strs(&[]), Ok(Command::Run));
    }

    #[test]
    fn short_and_long_options_are_accepted() {
        assert_eq!(parse_strs(&["-h"]), Ok(Command::Help));
        assert_eq!(parse_strs(&["--help"]), Ok(Command::Help));
        assert_eq!(parse_strs(&["-V"]), Ok(Command::Version));
        assert_eq!(parse_strs(&["--version"]), Ok(Command::Version));
    }

    /// systemd starts an installed daemon again on Linux, so there it is no option.
    #[test]
    fn the_watched_daemon_is_only_where_nothing_else_starts_it_again() {
        let (plain, told) = (parse_strs(&[WATCHED]), parse_strs(&[WATCHED, "signal: 9"]));
        assert!(starts_again_itself() || cfg!(target_os = "linux"));
        if !starts_again_itself() {
            assert_eq!(plain, Err(UsageError::Unknown(WATCHED.to_owned())));
            assert_eq!(told, Err(UsageError::Unknown(WATCHED.to_owned())));
        } else {
            assert_eq!(plain, Ok(Command::Watched(None)));
            assert_eq!(told, Ok(Command::Watched(Some("signal: 9".to_owned()))));
            let more = parse_strs(&[WATCHED, "signal: 9", "extra"]);
            assert_eq!(more, Err(UsageError::TooMany));
        }
        assert!(!help().contains(WATCHED));
    }

    #[test]
    fn anything_else_is_a_usage_error() {
        assert_eq!(
            parse_strs(&["--verbose"]),
            Err(UsageError::Unknown("--verbose".to_owned()))
        );
        assert_eq!(
            parse_strs(&["run"]),
            Err(UsageError::Unknown("run".to_owned()))
        );
        assert_eq!(
            parse_strs(&["--help", "--version"]),
            Err(UsageError::TooMany)
        );
        assert_eq!(parse_strs(&["-V", "extra"]), Err(UsageError::TooMany));
    }

    #[test]
    fn unknown_arguments_are_shown_escaped() {
        let error = parse_strs(&["\u{1b}[2J"]).unwrap_err();
        assert_eq!(error.to_string(), "unknown argument `\\u{1b}[2J`");
    }

    #[test]
    fn arguments_that_are_not_utf8_are_reported() {
        #[cfg(unix)]
        let odd: OsString = std::os::unix::ffi::OsStringExt::from_vec(vec![b'-', 0xff]);
        #[cfg(windows)]
        let odd: OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x2d, 0xd800]);
        let error = parse([odd]).unwrap_err();
        assert_eq!(error, UsageError::Unknown("-\u{fffd}".to_owned()));
    }

    #[test]
    fn the_help_documents_the_options_and_the_exit_statuses() {
        let text = help();
        assert!(text.starts_with(&format!("asya-drived {}\n", crate::VERSION)));
        for expected in [
            "--help",
            "--version",
            "ASYA_DRIVE_LOG",
            "info,asya_drived=debug",
            "  3  another asya-drived",
        ] {
            assert!(text.contains(expected), "missing {expected:?}");
        }
    }
}
