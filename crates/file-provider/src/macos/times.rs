//! A file's times and flags, which rustix does not set on macOS.

use std::{
    ffi::CString,
    fs::File,
    io,
    os::{fd::AsRawFd as _, unix::ffi::OsStrExt as _},
    path::Path,
};

use asya_drive_local::Timestamp;
use rustix::fs::fstat;

/// Two times as `fsetattrlist` takes them, in the order of their bits.
#[repr(C)]
struct Times {
    created: libc::timespec,
    modified: libc::timespec,
}

/// Gives an open file its modification time, and says the time it was made with it: macOS moves that back when it is given
/// an earlier modification time alone, and a file is known by the time it was made. (`crates/local` does the same.)
pub(crate) fn set_modified(file: &File, modified: Timestamp) -> io::Result<()> {
    let now = fstat(file)?;
    let mut times = Times {
        created: libc::timespec {
            tv_sec: now.st_birthtime,
            tv_nsec: now.st_birthtime_nsec,
        },
        modified: libc::timespec {
            tv_sec: modified.sec(),
            tv_nsec: modified.nsec().into(),
        },
    };
    let mut which = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: libc::ATTR_CMN_CRTIME | libc::ATTR_CMN_MODTIME,
        volattr: 0,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    // SAFETY: the file is open for as long as it is borrowed. `which` asks for two times, which are read in the order of
    // their bits, each a `timespec`: that is `Times`, whose size is given. Both live until the call is over.
    let answer = unsafe {
        libc::fsetattrlist(
            file.as_raw_fd(),
            (&raw mut which).cast(),
            (&raw mut times).cast(),
            size_of::<Times>(),
            0,
        )
    };
    if answer == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Takes every flag from what is at `path`, a link itself included.
pub(crate) fn clear_flags(path: &Path) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: the text ends with a zero byte and lives until the call is over.
    if unsafe { libc::lchflags(path.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
