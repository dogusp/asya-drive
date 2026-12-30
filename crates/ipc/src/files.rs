//! Files that a call hands over open, so that no path, and no secret, has to be in a message: the client that is
//! read, the secret that is typed, and the file that a report goes into.

pub use crate::sys::files::{BorrowedFile, OwnedFile};
pub(crate) use crate::sys::files::{Handed, Sent, send};
