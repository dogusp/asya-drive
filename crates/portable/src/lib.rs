//! What Rust's standard library does in one way on Unix and in another on Windows, and more than one
//! crate needs: reading at a position, and names from bytes. Nothing here asks the system for more than
//! the standard library does (ARCHITECTURE §8, "Windows and macOS").

use std::{borrow::Cow, ffi::OsStr, fs::File, io};

/// Reads from `offset` on, wherever the file's own position is: how many bytes, 0 at the end. On Windows
/// it moves that position, so a file read this way is read in no other.
///
/// # Errors
///
/// What the system says.
pub fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::read_at(file, buffer, offset);
    #[cfg(windows)]
    return std::os::windows::fs::FileExt::seek_read(file, buffer, offset);
}

/// Fills `buffer` with what is in the file from `offset` on.
///
/// # Errors
///
/// [`io::ErrorKind::UnexpectedEof`] when the file ends before that; otherwise what the system says.
pub fn read_exact_at(file: &File, mut buffer: &mut [u8], mut offset: u64) -> io::Result<()> {
    while !buffer.is_empty() {
        match read_at(file, buffer, offset) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(read) => {
                buffer = &mut buffer[read..];
                offset += read as u64;
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The name of these bytes: what the file system gave on Linux and macOS, UTF-8 on Windows, where only
/// names that are text are synced. The bytes of a name are [`OsStr::as_encoded_bytes`].
#[cfg(unix)]
#[must_use]
pub fn os_name(bytes: &[u8]) -> Cow<'_, OsStr> {
    Cow::Borrowed(std::os::unix::ffi::OsStrExt::from_bytes(bytes))
}

/// The name of these bytes: what the file system gave on Linux and macOS, UTF-8 on Windows, where only
/// names that are text are synced. Bytes that are no text become the name of a file that is not there:
/// whoever looks before doing something finds nothing. The bytes of a name are
/// [`OsStr::as_encoded_bytes`].
#[cfg(windows)]
#[must_use]
pub fn os_name(bytes: &[u8]) -> Cow<'_, OsStr> {
    match String::from_utf8_lossy(bytes) {
        Cow::Borrowed(text) => Cow::Borrowed(OsStr::new(text)),
        Cow::Owned(text) => Cow::Owned(text.into()),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn a_file_is_read_at_any_position() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(b"0123456789").unwrap();
        let mut part = [0; 4];
        read_exact_at(&file, &mut part, 5).unwrap();
        assert_eq!(&part, b"5678");
        read_exact_at(&file, &mut part, 0).unwrap();
        assert_eq!(&part, b"0123");
        assert_eq!(read_at(&file, &mut part, 8).unwrap(), 2);
        assert_eq!(&part[..2], b"89");
        assert_eq!(read_at(&file, &mut part, 10).unwrap(), 0);
        assert_eq!(read_at(&file, &mut part, 1000).unwrap(), 0);
        read_exact_at(&file, &mut [], 1000).unwrap();
        for offset in [7, 10, 1000] {
            let error = read_exact_at(&file, &mut part, offset).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof, "{offset}");
        }
    }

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
