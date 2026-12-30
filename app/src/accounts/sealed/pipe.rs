//! A text in a pipe, on Windows and macOS: it can be read once, which is all that the daemon does.

use std::io::{self, Write as _};

use asya_drive_ipc::OwnedFile;
use zeroize::Zeroizing;

/// The most a pipe surely takes without anybody reading it (`PIPE_BUF` of a Mac; Windows gives one far more). A secret is
/// shorter.
const ROOM: usize = 512;

/// The reading end of a pipe that holds `text` and ends there. What the pipe has no room for is written by a thread of
/// its own, which ends with the reader.
pub(super) fn holding(text: &[u8]) -> io::Result<OwnedFile> {
    let (reader, mut writer) = io::pipe()?;
    if text.len() <= ROOM {
        writer.write_all(text)?;
    } else {
        let text = Zeroizing::new(text.to_vec());
        std::thread::Builder::new()
            .name("client-file".to_owned())
            .spawn(move || {
                // Nobody may read it to its end; then the writing fails, and there is nobody to tell.
                let _ = writer.write_all(&text);
            })?;
    }
    Ok(reader.into())
}

#[cfg(test)]
pub(super) mod tests {
    use std::{fs::File, io::Read as _};

    use super::super::Sealed;

    /// What the daemon would read.
    pub(in super::super) fn read(sealed: &Sealed) -> String {
        let mut file = File::from(sealed.file().try_clone_to_owned().unwrap());
        let mut text = String::new();
        file.read_to_string(&mut text).unwrap();
        text
    }

    #[test]
    fn a_text_longer_than_a_pipe_holds_comes_whole() {
        let long = "a".repeat(200_000);
        assert_eq!(read(&Sealed::new(long.clone()).unwrap()), long);
        // And one that nobody reads holds nobody up.
        drop(Sealed::new(long).unwrap());
    }
}
