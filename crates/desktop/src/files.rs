//! Opening a folder in the user's file manager, and showing a file in its folder (ARCHITECTURE §8).
//!
//! What is to be shown is given as an open file, never as a path: so it is what the caller opened inside the
//! sync root, whatever was renamed or linked since. Where the system wants a path, it is asked where the open
//! file is now, and what is there is compared with it.
//!
//! Only folders are opened. A file is shown, never opened: opening it could run it.

use std::io;

pub use crate::sys::files::*;

/// Why nothing was shown.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotShown {
    /// Only folders are opened, and this is something else.
    #[error("this is not a folder")]
    NotAFolder,
    /// The open file could not be examined, or it was deleted meanwhile.
    #[error("the file or folder could not be found again")]
    Gone(#[source] io::Error),
    /// The folder may not be read.
    #[error("the folder cannot be read")]
    Unreadable(#[source] io::Error),
    /// The user closed the chooser the desktop showed (only on Linux). Nothing else is tried.
    #[error("the desktop's chooser was closed")]
    Cancelled,
    /// The desktop took the request but did not answer within its time; nothing else is tried.
    #[error("the desktop did not answer in time")]
    TimedOut,
    /// No file manager could do it, and why.
    #[error("no file manager could be opened")]
    Failed(#[source] NoFileManager),
}
