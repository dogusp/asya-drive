//! What names can be on Linux.

use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

/// What no name can hold, since it separates the parts of a path.
pub(crate) const SEPARATORS: &[u8] = b"/";

/// Whether a disk has no name this long: 255 bytes.
pub(crate) fn is_too_long(name: &OsStr) -> bool {
    name.len() > 255
}

/// The system's `PATH_MAX` counts the closing NUL; this does not.
pub(crate) const PATH_MAX: usize = 4095;

/// The text whose bytes are `bytes`, which come from one.
pub(crate) fn os_str(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

/// Whether the system takes no such name; Linux takes all.
pub(crate) fn is_forbidden(_name: &str) -> bool {
    false
}

/// Whether the system keeps this name at the top of a mounted disk.
pub(crate) fn is_system_at_top(name: &OsStr) -> bool {
    name == "lost+found" || is_trash_at_top(name)
}

/// Whether a disk's trash has this name.
pub(crate) fn is_trash_at_top(name: &OsStr) -> bool {
    name == ".Trash"
        || (name.as_bytes().strip_prefix(b".Trash-"))
            .is_some_and(|uid| !uid.is_empty() && uid.iter().all(u8::is_ascii_digit))
}
