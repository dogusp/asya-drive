//! An open file in a message: a descriptor, which the socket carries along.

use std::os::fd::{BorrowedFd, OwnedFd};

/// A file that was handed over.
pub type OwnedFile = OwnedFd;

/// A file to hand over.
pub type BorrowedFile<'a> = BorrowedFd<'a>;

/// How it is in a message.
pub(crate) type Sent = zbus::OwnedFd;

/// How it goes into a message.
pub(crate) type Handed<'a> = zbus::Fd<'a>;

/// Puts it into a message.
pub(crate) fn send(file: BorrowedFile<'_>) -> Handed<'_> {
    zbus::Fd::from(file)
}
