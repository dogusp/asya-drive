//! Files that a call hands over open, so that no path, and no secret, has to be in a message: the client that is
//! read, the secret that is typed, and the file that a report goes into.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as sys;
#[cfg(windows)]
use windows as sys;

pub use sys::{BorrowedFile, OwnedFile, lend};
pub(crate) use sys::{Handed, Sent, send};
