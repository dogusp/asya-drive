//! Why a content did not come, and what a program is told then.

/// Why there is no content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FetchFailed {
    /// The provider cannot be reached.
    #[error("the drive can't be reached")]
    Offline,
    /// No room on this disk.
    #[error("there is no room for the file")]
    NoRoom,
    /// Nobody is signed in, or the file may not be downloaded.
    #[error("the file may not be downloaded")]
    NotAllowed,
    /// The file has another version by now, or is gone. Opening it again finds what is there.
    #[error("the file was changed meanwhile")]
    Changed,
    /// It came, and is not the whole file.
    #[error("what came is not the whole file")]
    Incomplete,
    /// It could not be written here.
    #[error("the file could not be written to this disk")]
    Disk,
    /// Nothing came for too long.
    #[error("the drive did not answer")]
    Silent,
    /// The user or the daemon stopped it.
    #[error("the download was stopped")]
    Stopped,
    /// Everybody who waited has gone.
    #[error("nobody waits for the file any more")]
    Interrupted,
    /// Anything else.
    #[error("the file could not be downloaded")]
    Failed,
}

impl FetchFailed {
    /// `STATUS_CLOUD_FILE_...` for the program that waits. Windows takes no others, and turns any other into
    /// "unsuccessful".
    pub(crate) fn status(self) -> u32 {
        match self {
            // ..._NETWORK_UNAVAILABLE
            Self::Offline => 0xC000_CF11,
            // ..._INSUFFICIENT_RESOURCES
            Self::NoRoom => 0xC000_CF10,
            // ..._ACCESS_DENIED
            Self::NotAllowed => 0xC000_CF18,
            // ..._REQUEST_ABORTED
            Self::Changed => 0xC000_CF16,
            // ..._VALIDATION_FAILED
            Self::Incomplete => 0xC000_CF0E,
            // ..._REQUEST_TIMEOUT
            Self::Silent => 0xC000_CF1F,
            // ..._REQUEST_CANCELED
            Self::Stopped | Self::Interrupted => 0xC000_CF1B,
            // ..._UNSUCCESSFUL
            Self::Disk | Self::Failed => 0xC000_CF12,
        }
    }

    /// From Windows' number of an error, where our own reason is not known.
    pub(crate) fn from_code(code: i32) -> Self {
        match code {
            // DISK_FULL, HANDLE_DISK_FULL, DISK_QUOTA_EXCEEDED, CLOUD_FILE_INSUFFICIENT_RESOURCES
            112 | 39 | 1295 | 387 => Self::NoRoom,
            // ACCESS_DENIED, CLOUD_FILE_AUTHENTICATION_FAILED, CLOUD_FILE_ACCESS_DENIED
            5 | 386 | 395 => Self::NotAllowed,
            // FILE_NOT_FOUND, PATH_NOT_FOUND, NOT_A_CLOUD_FILE, CLOUD_FILE_REQUEST_ABORTED
            2 | 3 | 376 | 393 => Self::Changed,
            // CLOUD_FILE_NETWORK_UNAVAILABLE
            388 => Self::Offline,
            // CLOUD_FILE_VALIDATION_FAILED
            383 => Self::Incomplete,
            // CLOUD_FILE_REQUEST_TIMEOUT
            426 => Self::Silent,
            // OPERATION_ABORTED, CANCELLED, and CLOUD_FILE_ PROVIDER_NOT_RUNNING, REQUEST_CANCELED, PROVIDER_TERMINATED
            995 | 1223 | 362 | 398 | 404 => Self::Stopped,
            // CRC, WRITE_FAULT, IO_DEVICE, CLOUD_FILE_READ_ONLY_VOLUME
            23 | 29 | 1117 | 381 => Self::Disk,
            _ => Self::Failed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [FetchFailed; 10] = [
        FetchFailed::Offline,
        FetchFailed::NoRoom,
        FetchFailed::NotAllowed,
        FetchFailed::Changed,
        FetchFailed::Incomplete,
        FetchFailed::Disk,
        FetchFailed::Silent,
        FetchFailed::Stopped,
        FetchFailed::Interrupted,
        FetchFailed::Failed,
    ];

    #[test]
    fn windows_takes_every_status() {
        for why in ALL {
            assert_eq!(why.status() & 0xFFFF_FF00, 0xC000_CF00, "{why:?}");
        }
    }

    #[test]
    fn what_a_program_is_told_leads_back_to_the_reason() {
        // The numbers Windows has for the statuses above (`RtlNtStatusToDosError`).
        for (why, code) in [
            (FetchFailed::Offline, 388),
            (FetchFailed::NoRoom, 387),
            (FetchFailed::NotAllowed, 395),
            (FetchFailed::Changed, 393),
            (FetchFailed::Incomplete, 383),
            (FetchFailed::Silent, 426),
            (FetchFailed::Stopped, 398),
            (FetchFailed::Failed, 389),
        ] {
            assert_eq!(FetchFailed::from_code(code), why);
        }
    }

    #[cfg(windows)]
    #[test]
    #[allow(unsafe_code, reason = "it only looks numbers up")]
    fn the_numbers_are_windows_own() {
        use windows_sys::Win32::Foundation as w;

        for (why, status, code) in [
            (
                FetchFailed::Offline,
                w::STATUS_CLOUD_FILE_NETWORK_UNAVAILABLE,
                w::ERROR_CLOUD_FILE_NETWORK_UNAVAILABLE,
            ),
            (
                FetchFailed::NoRoom,
                w::STATUS_CLOUD_FILE_INSUFFICIENT_RESOURCES,
                w::ERROR_CLOUD_FILE_INSUFFICIENT_RESOURCES,
            ),
            (
                FetchFailed::NotAllowed,
                w::STATUS_CLOUD_FILE_ACCESS_DENIED,
                w::ERROR_CLOUD_FILE_ACCESS_DENIED,
            ),
            (
                FetchFailed::Changed,
                w::STATUS_CLOUD_FILE_REQUEST_ABORTED,
                w::ERROR_CLOUD_FILE_REQUEST_ABORTED,
            ),
            (
                FetchFailed::Incomplete,
                w::STATUS_CLOUD_FILE_VALIDATION_FAILED,
                w::ERROR_CLOUD_FILE_VALIDATION_FAILED,
            ),
            (
                FetchFailed::Silent,
                w::STATUS_CLOUD_FILE_REQUEST_TIMEOUT,
                w::ERROR_CLOUD_FILE_REQUEST_TIMEOUT,
            ),
            (
                FetchFailed::Stopped,
                w::STATUS_CLOUD_FILE_REQUEST_CANCELED,
                w::ERROR_CLOUD_FILE_REQUEST_CANCELED,
            ),
            (
                FetchFailed::Failed,
                w::STATUS_CLOUD_FILE_UNSUCCESSFUL,
                w::ERROR_CLOUD_FILE_UNSUCCESSFUL,
            ),
        ] {
            assert_eq!(why.status().cast_signed(), status, "{why:?}");
            // SAFETY: it only looks the number up.
            let told = unsafe { w::RtlNtStatusToDosError(status) };
            assert_eq!(told, code, "{why:?}");
        }
    }
}
