//! Names as the system has them, from the bytes the trees hold: what the file system gave on Linux and
//! macOS, UTF-8 on Windows, where a scan passes on only names that are text.

use std::{borrow::Cow, ffi::OsStr};

/// The name of these bytes.
#[cfg(unix)]
pub(crate) fn os_name(bytes: &[u8]) -> Cow<'_, OsStr> {
    use std::os::unix::ffi::OsStrExt as _;
    Cow::Borrowed(OsStr::from_bytes(bytes))
}

/// The name of these bytes. Bytes that are no text, which no scan gives, become the name of a file that
/// is not there: each step looks before it does something, and finds nothing.
#[cfg(not(unix))]
pub(crate) fn os_name(bytes: &[u8]) -> Cow<'_, OsStr> {
    match String::from_utf8_lossy(bytes) {
        Cow::Borrowed(text) => Cow::Borrowed(OsStr::new(text)),
        Cow::Owned(text) => Cow::Owned(text.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_keeps_its_bytes() {
        for name in ["a", "\u{e9}t\u{e9}.txt", "\u{1f600} \u{202e}gpj", "a b"] {
            assert_eq!(os_name(name.as_bytes()), OsStr::new(name));
            assert_eq!(os_name(name.as_bytes()).as_encoded_bytes(), name.as_bytes());
        }
    }

    #[cfg(unix)]
    #[test]
    fn one_that_is_no_text_does_too() {
        assert_eq!(os_name(b"a\xff").as_encoded_bytes(), b"a\xff");
    }
}
