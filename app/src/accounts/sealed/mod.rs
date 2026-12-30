//! A client's secret on its way from the window to the daemon (DESIGN §18.3).
//!
//! What the user typed or pasted is written at once into something that is only in memory and has no
//! name (a file of the kernel's on Linux, a pipe on Windows and macOS, which have no such file), and the text it
//! came as is overwritten. From there on the window holds only that file's
//! descriptor: it can be handed on, but nothing in this program reads it, prints it or compares
//! what is in it. The kernel frees the file when the last descriptor closes: the window's, once the
//! call has ended, and the daemon's, once it has read it.
//!
//! What this cannot reach are the copies Qt makes while a text is typed into a field: they live
//! until the field is emptied or leaves the screen (`SecretField.qml`).

#[cfg(target_os = "linux")]
mod memory;
#[cfg(not(target_os = "linux"))]
mod pipe;

use std::{
    fmt,
    hash::{Hash, Hasher},
    io,
    sync::Arc,
};

use asya_drive_ipc::{BorrowedFile, OwnedFile, lend};
use zeroize::Zeroizing;

#[cfg(target_os = "linux")]
use memory as sys;
#[cfg(not(target_os = "linux"))]
use pipe as sys;

/// A client's secret, or its file, which the daemon reads. Two are equal only when they are the same
/// open file.
#[derive(Clone)]
pub struct Sealed(Arc<OwnedFile>);

impl Sealed {
    /// Puts `text`, without the space around it, into a file in memory, and overwrites it.
    ///
    /// # Errors
    ///
    /// When the system gives no such file: it is out of memory or of descriptors or of threads.
    pub fn new(text: String) -> io::Result<Self> {
        let text = Zeroizing::new(text);
        Ok(Self(Arc::new(sys::holding(text.trim().as_bytes())?)))
    }

    /// The file, to be sent.
    #[must_use]
    pub fn file(&self) -> BorrowedFile<'_> {
        lend(&*self.0)
    }
}

/// A file the user chose, open and not read.
impl From<OwnedFile> for Sealed {
    fn from(file: OwnedFile) -> Self {
        Self(Arc::new(file))
    }
}

impl fmt::Debug for Sealed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Sealed")
    }
}

impl PartialEq for Sealed {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Sealed {}

impl Hash for Sealed {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Arc::as_ptr(&self.0).hash(state);
    }
}

#[cfg(test)]
mod tests {
    use super::{sys::tests::read, *};

    #[test]
    fn a_text_is_read_by_whoever_gets_the_file_and_never_printed() {
        let sealed = Sealed::new("GOCSPX-made-up".to_owned()).unwrap();
        assert_eq!(read(&sealed), "GOCSPX-made-up");
        assert_eq!(format!("{sealed:?}"), "Sealed");
    }

    #[test]
    fn the_space_a_paste_brings_is_left_out() {
        let sealed = Sealed::new(" GOCSPX-made-up\n".to_owned()).unwrap();
        assert_eq!(read(&sealed), "GOCSPX-made-up");
        assert_eq!(read(&Sealed::new(" \n".to_owned()).unwrap()), "");
    }

    #[test]
    fn two_are_equal_only_when_they_are_the_same_file() {
        let one = Sealed::new("a".to_owned()).unwrap();
        assert_eq!(one, one.clone());
        assert_ne!(one, Sealed::new("a".to_owned()).unwrap());
        assert_eq!(read(&Sealed::new(String::new()).unwrap()), "");
    }
}
