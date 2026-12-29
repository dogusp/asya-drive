//! A client's secret on its way from the window to the daemon (DESIGN §18.3).
//!
//! What the user typed or pasted is written at once into a file that is only in memory and has no
//! name, and the text it came as is overwritten. From there on the window holds only that file's
//! descriptor: it can be handed on, but nothing in this program reads it, prints it or compares
//! what is in it. The kernel frees the file when the last descriptor closes: the window's, once the
//! call has ended, and the daemon's, once it has read it.
//!
//! What this cannot reach are the copies Qt makes while a text is typed into a field: they live
//! until the field is emptied or leaves the screen (`SecretField.qml`).

use std::{
    fmt,
    fs::File,
    hash::{Hash, Hasher},
    io::{self, Write as _},
    os::fd::{AsFd, BorrowedFd, OwnedFd},
    sync::Arc,
};

use rustix::{
    fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create},
    io::Errno,
};
use zeroize::Zeroizing;

/// A client's secret, or its file, which the daemon reads. Two are equal only when they are the same
/// open file.
#[derive(Clone)]
pub struct Sealed(Arc<OwnedFd>);

impl Sealed {
    /// Puts `text`, without the space around it, into a file in memory, and overwrites it.
    ///
    /// # Errors
    ///
    /// When the system gives no such file: it is out of memory or of descriptors.
    pub fn new(text: String) -> io::Result<Self> {
        let text = Zeroizing::new(text);
        let mut file = File::from(in_memory()?);
        file.write_all(text.trim().as_bytes())?;
        // Whoever gets it can read it, and not change it.
        fcntl_add_seals(
            &file,
            SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
        )?;
        Ok(Self(Arc::new(OwnedFd::from(file))))
    }

    /// The file, to be sent.
    #[must_use]
    pub fn file(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

/// A new file in memory that can be sealed, and never run.
///
/// A system can be set to refuse a file in memory that could be run (`vm.memfd_noexec=2`), and to take
/// one that doesn't say so either way as one that can't be (`=1`); without the setting it could be run.
/// `MFD_NOEXEC_SEAL` is right for all three. Linux before 6.3 doesn't know the flag, says `EINVAL` and
/// has no such setting, so there the file is made without it.
fn in_memory() -> rustix::io::Result<OwnedFd> {
    let flags = MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING;
    match memfd_create("asya-drive", flags | MemfdFlags::NOEXEC_SEAL) {
        Err(Errno::INVAL) => memfd_create("asya-drive", flags),
        made => made,
    }
}

/// A file the user chose, open and not read.
impl From<OwnedFd> for Sealed {
    fn from(file: OwnedFd) -> Self {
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
    use std::os::unix::fs::FileExt as _;

    use super::*;

    fn read(sealed: &Sealed) -> String {
        let file = File::from(sealed.file().try_clone_to_owned().unwrap());
        let mut bytes = vec![0; 64];
        // From its start, as the daemon does, wherever writing stopped.
        let length = file.read_at(&mut bytes, 0).unwrap();
        bytes.truncate(length);
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn a_text_is_read_by_whoever_gets_the_file_and_by_nobody_else() {
        let sealed = Sealed::new("GOCSPX-made-up".to_owned()).unwrap();
        assert_eq!(read(&sealed), "GOCSPX-made-up");
        assert_eq!(read(&sealed.clone()), "GOCSPX-made-up");
        assert_eq!(format!("{sealed:?}"), "Sealed");
        // The daemon takes a client's file only when it is an ordinary one.
        let file = File::from(sealed.file().try_clone_to_owned().unwrap());
        assert!(file.metadata().unwrap().file_type().is_file());
        assert!(file.write_at(b"other", 0).is_err(), "it can't be changed");
    }

    #[test]
    fn it_cannot_be_run() {
        use std::os::unix::fs::PermissionsExt as _;
        // On Linux before 6.3 every file in memory could be: the flag is not known there.
        let known = memfd_create("asya-drive-test", MemfdFlags::NOEXEC_SEAL);
        if matches!(known, Err(Errno::INVAL)) {
            println!("not tested: Linux before 6.3 has no MFD_NOEXEC_SEAL");
            return;
        }
        let sealed = Sealed::new("GOCSPX-made-up".to_owned()).unwrap();
        let file = File::from(sealed.file().try_clone_to_owned().unwrap());
        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o111, 0);
        let run = std::fs::Permissions::from_mode(0o700);
        assert!(file.set_permissions(run).is_err(), "it can't be made so");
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
