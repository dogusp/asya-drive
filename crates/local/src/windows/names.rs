//! What names can be on Windows.
#![allow(
    unsafe_code,
    reason = "a part of a name that may hold half a letter has no safe way back from its bytes"
)]

use std::{ffi::OsStr, os::windows::ffi::OsStrExt as _};

/// What no name can hold: the first two separate the parts of a path, and what comes after the third is another
/// disk or another stream of the file.
pub(crate) const SEPARATORS: &[u8] = b"/\\:";

/// Windows' own limit, 32,767 units of UTF-16, with room for what a disk's letter becomes in the long form. Most
/// programs open no path of more than 259; the Explorer and the Recycle Bin are among them.
pub(crate) const PATH_MAX: usize = 32_000;

/// Whether a disk has no name this long: 255 units of UTF-16.
pub(crate) fn is_too_long(name: &OsStr) -> bool {
    name.encode_wide().count() > 255
}

/// The text whose bytes are `bytes`: those of a name or path, whole, or cut or put together at a `/` or `\`.
pub(crate) fn os_str(bytes: &[u8]) -> &OsStr {
    // SAFETY: every caller in this crate takes the bytes from `as_encoded_bytes`, and cuts and joins them only
    // next to a separator, which is a letter of ASCII.
    unsafe { OsStr::from_encoded_bytes_unchecked(bytes) }
}

/// Whether Windows takes no such name, or makes another one of it.
pub(crate) fn is_forbidden(name: &str) -> bool {
    name.ends_with(['.', ' '])
        || name.contains(|letter: char| letter < ' ' || "<>\"|?*".contains(letter))
        || is_device(name)
}

/// Whether Windows takes the name for a device's, whatever comes after its first dot.
fn is_device(name: &str) -> bool {
    let name = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let is = |device: &str| name.eq_ignore_ascii_case(device);
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"]
        .into_iter()
        .any(is)
    {
        return true;
    }
    let mut letters = name.chars();
    let number = letters.next_back();
    let port = letters.as_str();
    (port.eq_ignore_ascii_case("COM") || port.eq_ignore_ascii_case("LPT"))
        && number.is_some_and(|number| matches!(number, '1'..='9' | '¹' | '²' | '³'))
}

/// Whether the system keeps this name at the top of a disk.
pub(crate) fn is_system_at_top(name: &OsStr) -> bool {
    is_trash_at_top(name)
        || [
            "System Volume Information",
            "Recovery",
            "$WinREAgent",
            "Config.Msi",
            "pagefile.sys",
            "hiberfil.sys",
            "swapfile.sys",
        ]
        .iter()
        .any(|system| name.eq_ignore_ascii_case(system))
}

/// Whether a disk's Recycle Bin has this name.
pub(crate) fn is_trash_at_top(name: &OsStr) -> bool {
    name.eq_ignore_ascii_case("$RECYCLE.BIN")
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
    fn names_windows_would_change_or_refuse_are_known() {
        for name in [
            "a.", "a ", "...", "a?", "a|b", "<a>", "\"", "*", "a\tb", "nul", "NUL.txt", "con .a.b",
            "Com1", "lpt9.x", "COM¹", "conin$",
        ] {
            assert!(is_forbidden(name), "{name:?}");
        }
        for name in [
            "a",
            ".a",
            " a",
            "a.b",
            "null",
            "com",
            "com0",
            "com10",
            "console",
            "é",
            "a\u{f03a}b",
        ] {
            assert!(!is_forbidden(name), "{name:?}");
        }
    }

    #[test]
    fn the_systems_names_are_known_in_any_case() {
        assert!(is_trash_at_top(OsStr::new("$Recycle.Bin")));
        assert!(is_system_at_top(OsStr::new("system volume information")));
        assert!(!is_system_at_top(OsStr::new("Recovery keys")));
    }
}
