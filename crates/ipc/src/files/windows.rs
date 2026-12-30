//! An open file in a message: the number of the caller's handle, which means something in the caller's process
//! alone. The daemon has Windows copy it from there ([`Process::file`](crate::windows::process::Process::file)), so
//! a number that was made up gets at nothing but what the caller itself has.

use std::os::windows::io::{AsHandle, AsRawHandle as _, BorrowedHandle, OwnedHandle};

/// A file that was handed over.
pub type OwnedFile = OwnedHandle;

/// A file to hand over.
pub type BorrowedFile<'a> = BorrowedHandle<'a>;

/// `file` to hand over; it stays the caller's.
pub fn lend(file: &impl AsHandle) -> BorrowedFile<'_> {
    file.as_handle()
}

/// How it is in a message.
pub(crate) type Sent = u64;

/// How it goes into a message; the file has to stay open until the answer is there.
pub(crate) type Handed<'a> = u64;

/// Puts it into a message.
pub(crate) fn send(file: BorrowedFile<'_>) -> Handed<'_> {
    file.as_raw_handle() as usize as u64
}
