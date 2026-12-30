//! What calls Windows.
//!
//! `api` has the calls of `cldapi.dll`, `root` the registration of a folder, `connection` the answers to what Windows asks,
//! `explorer` our name and icon for it, `file` what is done with one file.

mod api;
mod connection;
mod explorer;
mod file;
mod root;

use std::io;

pub use connection::{Connection, Start};
pub use file::{
    Facts, Held, NotDone, NotHeld, NotMade, Purpose, create, facts, look, pin, set_pin,
    settle_folder,
};
pub use root::{
    MayLose, NotUnregistered, NotWhole, Refused, Root, is_recalled, is_registered, not_whole_in,
    possible, unregister,
};

/// The number of Windows' error in `error`, 0 for one of ours.
fn code(error: &io::Error) -> u32 {
    error
        .raw_os_error()
        .and_then(|code| u32::try_from(code).ok())
        .unwrap_or(0)
}

/// The size of a structure of Windows'.
fn size<T>() -> u32 {
    // They have a few hundred bytes at most.
    u32::try_from(size_of::<T>()).unwrap_or(0)
}
