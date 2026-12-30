//! A text in a file that is only in memory, on Linux.

use std::{
    fs::File,
    io::{self, Write as _},
};

use asya_drive_ipc::OwnedFile;
use rustix::{
    fd::OwnedFd,
    fs::{MemfdFlags, SealFlags, fcntl_add_seals, memfd_create},
    io::Errno,
};

/// A file that holds `text`.
pub(super) fn holding(text: &[u8]) -> io::Result<OwnedFile> {
    let mut file = File::from(in_memory()?);
    file.write_all(text)?;
    // Whoever gets it can read it, and not change it.
    fcntl_add_seals(
        &file,
        SealFlags::WRITE | SealFlags::GROW | SealFlags::SHRINK | SealFlags::SEAL,
    )?;
    Ok(file.into())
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

#[cfg(test)]
pub(super) mod tests {
    use std::os::unix::fs::FileExt as _;

    use super::{super::Sealed, *};

    /// What the daemon would read: from the file's start, wherever writing stopped.
    pub(in super::super) fn read(sealed: &Sealed) -> String {
        let file = File::from(sealed.file().try_clone_to_owned().unwrap());
        let mut bytes = vec![0; 64];
        let length = file.read_at(&mut bytes, 0).unwrap();
        bytes.truncate(length);
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn it_is_an_ordinary_file_that_cannot_be_changed() {
        let sealed = Sealed::new("GOCSPX-made-up".to_owned()).unwrap();
        assert_eq!(read(&sealed), read(&sealed.clone()));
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
}
