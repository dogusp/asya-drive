//! Windows and macOS: the daemon without a bus. One place that only the user can reach, which one daemon at a time
//! holds; each client has a connection of its own there, and the system says which program is at its other end
//! (ARCHITECTURE §8, "Windows and macOS").

pub(crate) mod bus;
pub(crate) mod caller;
pub(crate) mod owner;
pub(crate) mod serve;
pub(crate) mod window;

use std::path::{Path, PathBuf};

#[cfg(target_os = "macos")]
use crate::macos as sys;
#[cfg(windows)]
use crate::windows as sys;

pub use sys::place::Place;

/// The daemon's program, by file name.
pub const DAEMON_PROGRAM: &str = if cfg!(windows) {
    "asya-drived.exe"
} else {
    "asya-drived"
};

/// What a place is for. Each has its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum For {
    /// The daemon, which there is one of for each user.
    Daemon,
    /// The window, which there is one of for each session of a user.
    Window,
}

/// The program `name` beside this one.
fn beside_this(name: &str) -> std::io::Result<PathBuf> {
    Ok(sys::process::this_program()?.with_file_name(name))
}

/// Whether both name the same file at the same place. A second name of the file somewhere else is not that: what
/// lies beside it, and is loaded with it, would be somebody else's.
fn is_same_place(one: &Path, other: &Path) -> bool {
    let whole = |path: &Path| std::fs::canonicalize(path).ok();
    whole(one).is_some_and(|one| Some(one) == whole(other))
}
