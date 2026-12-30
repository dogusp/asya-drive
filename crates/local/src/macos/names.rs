//! What names can be on macOS.

use std::{ffi::OsStr, os::unix::ffi::OsStrExt as _};

/// What no name can hold, since it separates the parts of a path. (The Finder shows a `:` as `/`.)
pub(crate) const SEPARATORS: &[u8] = b"/";

/// The system's `PATH_MAX` counts the closing NUL; this does not.
pub(crate) const PATH_MAX: usize = 1023;

/// Whether a disk has no name this long: 255 units of UTF-16.
pub(crate) fn is_too_long(name: &OsStr) -> bool {
    match name.to_str() {
        Some(text) => text.encode_utf16().count() > 255,
        None => name.len() > 255,
    }
}

/// The text whose bytes are `bytes`, which come from one.
pub(crate) fn os_str(bytes: &[u8]) -> &OsStr {
    OsStr::from_bytes(bytes)
}

/// Whether the system takes no such name. APFS takes all that are text.
pub(crate) fn is_forbidden(_name: &str) -> bool {
    false
}

/// Whether the system keeps this name at the top of a mounted disk.
pub(crate) fn is_system_at_top(name: &OsStr) -> bool {
    is_trash_at_top(name)
        || [
            ".Spotlight-V100",
            ".fseventsd",
            ".TemporaryItems",
            ".DocumentRevisions-V100",
            ".vol",
        ]
        .iter()
        .any(|system| name.eq_ignore_ascii_case(system))
}

/// Whether a disk's trash, or the user's own, has this name.
pub(crate) fn is_trash_at_top(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case(".Trashes") || name.eq_ignore_ascii_case(".Trash")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_measured_in_letters() {
        assert!(!is_too_long(OsStr::new(&"é".repeat(255))));
        assert!(is_too_long(OsStr::new(&"é".repeat(256))));
        assert!(is_too_long(OsStr::new(&"😀".repeat(128))));
    }

    #[test]
    fn the_systems_names_are_known_in_any_case() {
        assert!(is_trash_at_top(OsStr::new(".trashes")));
        assert!(is_system_at_top(OsStr::new(".fseventsd")));
        assert!(!is_system_at_top(OsStr::new(".Trash-1000")));
    }
}
