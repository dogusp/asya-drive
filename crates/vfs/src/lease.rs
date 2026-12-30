//! A write lease: while it is held nobody else has the file open, and whoever opens it waits until it is let go, at most
//! `/proc/sys/fs/lease-break-time` (45 seconds). The only unsafe code of this crate.
//!
//! Programs come through the mount, where [`Held`](crate::Held) keeps them out for as long as it takes. The lease is
//! for those that open the file in the storage folder itself.

#![allow(
    unsafe_code,
    reason = "the one block says why it is sound; everything outside sees safe functions"
)]

use std::{fs::File, io, os::fd::AsRawFd as _};

/// `F_SETSIG` (`asm-generic/fcntl.h`); libc has it for some systems only.
const F_SETSIG: libc::c_int = 10;

fn number(file: &File, command: libc::c_int, argument: libc::c_int) -> io::Result<i32> {
    // SAFETY: the descriptor is open for as long as it is borrowed, and the commands this module gives (F_SETSIG,
    // F_SETLEASE, F_GETLEASE) take a number or nothing, never a pointer.
    let answer = unsafe { libc::fcntl(file.as_raw_fd(), command, argument) };
    if answer == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(answer)
    }
}

/// A held lease, and the file it is on.
#[derive(Debug)]
pub(crate) struct Lease {
    pub(crate) file: File,
}

impl Lease {
    /// Asks for one on `file`, open for reading and writing. `None` when somebody else has it open.
    pub(crate) fn ask(file: File) -> io::Result<Option<Self>> {
        // The kernel tells the holder with a signal when somebody waits, and the usual one (SIGIO) ends the process.
        // This one is ignored unless a program asks for it.
        number(&file, F_SETSIG, libc::SIGURG)?;
        match number(&file, libc::F_SETLEASE, libc::F_WRLCK) {
            Ok(_) => Ok(Some(Self { file })),
            Err(problem) if problem.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(problem) => Err(problem),
        }
    }

    /// Whether it still keeps everybody out. If not, somebody waits for its end, or waited too long and has the file.
    pub(crate) fn is_whole(&self) -> bool {
        number(&self.file, libc::F_GETLEASE, 0).is_ok_and(|kind| kind == libc::F_WRLCK)
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // Said, not left to closing the file: a program started at this moment holds a copy of the descriptor until it
        // runs. It cannot fail for a lease that is held, and closing the file ends it all the same.
        let _ = number(&self.file, libc::F_SETLEASE, libc::F_UNLCK);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn a_lease_keeps_readers_out_and_says_when_one_waits() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("x");
        std::fs::write(&path, "x").unwrap();
        let open = || File::options().read(true).write(true).open(&path).unwrap();
        let reader = File::open(&path).unwrap();
        assert!(Lease::ask(open()).unwrap().is_none());
        drop(reader);
        let lease = Lease::ask(open()).unwrap().unwrap();
        assert!(lease.is_whole());
        let waits = {
            let path = path.clone();
            std::thread::spawn(move || File::open(path).unwrap())
        };
        // Broken by the reader, who waits; this process gets a signal and lives.
        while lease.is_whole() {
            std::thread::yield_now();
        }
        drop(lease);
        drop(waits.join().unwrap());
    }
}
