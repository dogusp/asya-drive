//! Windows' errors under the names the rules of this crate use on every system.

use std::io;

/// One of Windows' own errors. Those that say the same are one and the same here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct Errno(u16);

/// Numbers from `winerror.h`.
impl Errno {
    /// `ERROR_FILE_NOT_FOUND`
    pub(crate) const NOENT: Self = Self(2);
    /// `ERROR_ALREADY_EXISTS`
    pub(crate) const EXIST: Self = Self(183);
    /// `ERROR_DIR_NOT_EMPTY`
    pub(crate) const NOTEMPTY: Self = Self(145);
    /// `ERROR_STOPPED_ON_SYMLINK`: a link, a junction or a mount point.
    pub(crate) const LOOP: Self = Self(681);
    /// `ERROR_DIRECTORY`
    pub(crate) const NOTDIR: Self = Self(267);
    /// `ERROR_NOT_SAME_DEVICE`
    pub(crate) const XDEV: Self = Self(17);
    /// `ERROR_ACCESS_DENIED`
    pub(crate) const ACCESS: Self = Self(5);
    /// `ERROR_PRIVILEGE_NOT_HELD`
    pub(crate) const PERM: Self = Self(1314);
    /// `ERROR_WRITE_PROTECT`
    pub(crate) const ROFS: Self = Self(19);
    /// `ERROR_DISK_FULL`
    pub(crate) const NOSPC: Self = Self(112);
    /// `ERROR_DISK_QUOTA_EXCEEDED`
    pub(crate) const DQUOT: Self = Self(1295);
    /// `ERROR_FILE_TOO_LARGE`
    pub(crate) const FBIG: Self = Self(223);
    /// `ERROR_FILENAME_EXCED_RANGE`
    pub(crate) const NAMETOOLONG: Self = Self(206);
    /// `ERROR_INVALID_NAME`
    pub(crate) const ILSEQ: Self = Self(123);
    /// `ERROR_SHARING_VIOLATION`: another program has it open and does not let us.
    pub(crate) const AGAIN: Self = Self(32);
    /// `ERROR_INVALID_PARAMETER`
    pub(crate) const INVAL: Self = Self(87);
    /// `ERROR_INVALID_FUNCTION`
    pub(crate) const NOSYS: Self = Self(1);
    /// `ERROR_NOT_SUPPORTED`
    pub(crate) const OPNOTSUPP: Self = Self(50);
    /// `ERROR_CANT_ACCESS_FILE`: what is there cannot be opened, such as a socket.
    pub(crate) const NXIO: Self = Self(1920);
    /// `ERROR_OPERATION_ABORTED`
    pub(crate) const INTR: Self = Self(995);
    /// `ERROR_IO_DEVICE`
    pub(crate) const IO: Self = Self(1117);

    /// Error `code`, as `GetLastError` gives it.
    pub(super) fn of(code: u32) -> Self {
        match code {
            // The way to it is not there; it is being deleted; the disk's letter is nobody's.
            3 | 15 | 303 => Self::NOENT,
            80 => Self::EXIST,
            // A part of the file is locked.
            33 => Self::AGAIN,
            39 => Self::NOSPC,
            code => u16::try_from(code).map_or(Self::IO, Self),
        }
    }

    pub(crate) fn from_io_error(error: &io::Error) -> Option<Self> {
        let code = error.raw_os_error()?;
        u32::try_from(code).ok().map(Self::of)
    }

    pub(crate) fn raw_os_error(self) -> i32 {
        self.0.into()
    }
}

impl From<Errno> for io::Error {
    fn from(errno: Errno) -> Self {
        Self::from_raw_os_error(errno.raw_os_error())
    }
}

impl From<io::Error> for Errno {
    fn from(error: io::Error) -> Self {
        Self::from_io_error(&error).unwrap_or(match error.kind() {
            io::ErrorKind::InvalidInput => Self::ILSEQ,
            _ => Self::IO,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_that_say_the_same_are_one() {
        assert_eq!(Errno::of(3), Errno::NOENT);
        assert_eq!(Errno::of(80), Errno::EXIST);
        assert_eq!(Errno::of(5), Errno::ACCESS);
        assert_eq!(Errno::of(0x8000_0000), Errno::IO);
        let error = io::Error::from(Errno::NOENT);
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
        assert_eq!(Errno::from_io_error(&error), Some(Errno::NOENT));
        assert_eq!(Errno::from(io::Error::other("x")), Errno::IO);
    }
}
