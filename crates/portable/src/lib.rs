//! What Rust's standard library does in one way on Unix and in another on Windows, and more than one
//! crate needs: reading at a position, and names from bytes; and the calls of Windows' own that more than
//! one crate makes (ARCHITECTURE §8, "Windows and macOS"). On Linux: whether this is the AppImage.

#[cfg(target_os = "linux")]
pub mod appimage;
#[cfg(windows)]
pub mod windows;

use std::{
    borrow::Cow,
    ffi::OsStr,
    fs::File,
    io,
    path::{Path, PathBuf},
};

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

/// Whether this is an ordinary file, which has an end and is never waited for: no pipe, folder or device.
///
/// # Errors
///
/// What the system says.
pub fn is_ordinary(file: &File) -> io::Result<bool> {
    #[cfg(windows)]
    if !windows::is_on_a_disk(file)? {
        return Ok(false);
    }
    Ok(file.metadata()?.is_file())
}

/// Writes all of `bytes` at `offset`. On Windows it moves the file's own position.
///
/// # Errors
///
/// What the system says; a part may be written then.
pub fn write_all_at(file: &File, bytes: &[u8], offset: u64) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::FileExt::write_all_at(file, bytes, offset);
    #[cfg(windows)]
    {
        let (mut bytes, mut offset) = (bytes, offset);
        while !bytes.is_empty() {
            match std::os::windows::fs::FileExt::seek_write(file, bytes, offset) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(written) => {
                    bytes = &bytes[written..];
                    offset += written as u64;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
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

/// Opens a folder, to ask about it or to hold on to it. (Windows opens one only when it is told that it is
/// one.)
///
/// # Errors
///
/// What the system says.
pub fn open_folder(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return File::open(path);
    #[cfg(windows)]
    return windows::open_folder(path);
}

/// `name` in `folder`, a path below the sync folder (empty for that itself). Such a path has `/` between
/// its names on every system: so the databases, the messages and what is shown are the same everywhere,
/// and Windows takes it as well when it is joined to the sync folder's own path.
#[must_use]
pub fn join_below(folder: &Path, name: &OsStr) -> PathBuf {
    let mut path = folder.as_os_str().to_owned();
    if !path.is_empty() {
        path.push("/");
    }
    path.push(name);
    path.into()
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
    fn a_file_is_written_at_any_position() {
        let file = tempfile::tempfile().unwrap();
        write_all_at(&file, b"0123456789", 0).unwrap();
        write_all_at(&file, b"ab", 4).unwrap();
        write_all_at(&file, b"", 100).unwrap();
        let mut whole = [0; 11];
        assert_eq!(read_at(&file, &mut whole, 0).unwrap(), 10);
        assert_eq!(&whole[..10], b"0123ab6789");
    }

    #[test]
    fn only_a_file_is_an_ordinary_one() {
        let dir = tempfile::tempdir().unwrap();
        assert!(is_ordinary(&tempfile::tempfile().unwrap()).unwrap());
        assert!(!is_ordinary(&open_folder(dir.path()).unwrap()).unwrap());
        let (reader, writer) = io::pipe().unwrap();
        #[cfg(unix)]
        let ends = [
            File::from(std::os::fd::OwnedFd::from(reader)),
            File::from(std::os::fd::OwnedFd::from(writer)),
        ];
        #[cfg(windows)]
        let ends = [
            File::from(std::os::windows::io::OwnedHandle::from(reader)),
            File::from(std::os::windows::io::OwnedHandle::from(writer)),
        ];
        for end in ends {
            assert!(!is_ordinary(&end).unwrap());
        }
    }

    #[test]
    fn a_folder_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            open_folder(dir.path())
                .unwrap()
                .metadata()
                .unwrap()
                .is_dir()
        );
        let error = open_folder(&dir.path().join("none")).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn a_path_below_the_folder_has_the_same_form_everywhere() {
        let folder = join_below(Path::new(""), OsStr::new("a"));
        assert_eq!(folder.as_os_str(), "a");
        let path = join_below(&folder, OsStr::new("b c"));
        assert_eq!(path.as_os_str(), "a/b c");
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir(root.join(&folder)).unwrap();
        std::fs::write(root.join(&path), "x").unwrap();
        assert_eq!(std::fs::read(root.join("a").join("b c")).unwrap(), b"x");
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
