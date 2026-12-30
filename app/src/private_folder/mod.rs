//! A folder of the window's own (what it remembers, and what Qt caches), which only the user can enter, and the small
//! files in it. Never followed through a link, neither the folder nor a file.
//!
//! How that is done is the system's (`unix`, `windows`); [`Folder`] says the same everywhere.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

use std::{io, path::PathBuf};

#[cfg(unix)]
use unix as sys;
#[cfg(windows)]
use windows as sys;

pub use sys::{Folder, make, open_private};

/// The name of the folder that keeps what the window remembers: where the system has it, the daemon's too.
pub const NAME: &str = if cfg!(target_os = "linux") {
    "asya-drive"
} else {
    "Asya Drive"
};

/// Why the folder is not private.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The folder could not be made or opened.
    #[error("cannot make the folder {path} private")]
    Io {
        /// The folder.
        path: PathBuf,
        /// What went wrong.
        #[source]
        source: io::Error,
    },
    /// Something other than a folder of the user's own is in its place: a symbolic link, a file,
    /// or another user's folder. It is left as it is.
    #[error("the folder {path} is not a folder of the user's own; it is left as it is")]
    NotOurs {
        /// The folder.
        path: PathBuf,
    },
    /// The folder is the user's, but its group or others may write in it, so what it holds
    /// may not be the user's doing ([`open_private`]). It is left as it is.
    #[error("others may write in the folder {path}; what it holds is not read")]
    OthersMayWrite {
        /// The folder.
        path: PathBuf,
    },
}

/// The folder that the environment names in `variable`, when that is an absolute path.
pub(crate) fn named(variable: &str) -> Option<PathBuf> {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

/// The folder below which the window keeps what it remembers: `$XDG_STATE_HOME`, or `~/.local/state`, on Linux (the
/// XDG base directory rules); `~/Library/Application Support` on a Mac; `%LOCALAPPDATA%`, which does not follow the
/// user to another computer, on Windows.
#[must_use]
pub fn state_home() -> Option<PathBuf> {
    if cfg!(windows) {
        named("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        named("HOME").map(|home| home.join("Library/Application Support"))
    } else {
        named("XDG_STATE_HOME").or_else(|| named("HOME").map(|home| home.join(".local/state")))
    }
}

/// The folder below which Qt keeps what it caches: `$XDG_CACHE_HOME`, or `~/.cache`, on Linux; `~/Library/Caches` on a
/// Mac; `%LOCALAPPDATA%` on Windows.
#[must_use]
pub fn cache_home() -> Option<PathBuf> {
    if cfg!(windows) {
        named("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        named("HOME").map(|home| home.join("Library/Caches"))
    } else {
        named("XDG_CACHE_HOME").or_else(|| named("HOME").map(|home| home.join(".cache")))
    }
}
