//! systemd's journal, which keeps the time and the priority of a line itself.

use std::io;

/// Whether standard error is connected to the journal: systemd sets `JOURNAL_STREAM` to the
/// device and inode of the stream it connected.
pub(crate) fn stderr_is_journal() -> bool {
    let Some(value) = std::env::var_os("JOURNAL_STREAM") else {
        return false;
    };
    let Some(value) = value.to_str() else {
        return false;
    };
    match rustix::fs::fstat(io::stderr()) {
        Ok(stat) => journal_stream_matches(value, stat.st_dev, stat.st_ino),
        Err(_) => false,
    }
}

/// Whether a `JOURNAL_STREAM` value (`<device>:<inode>`, both decimal) names this stream.
fn journal_stream_matches(value: &str, device: u64, inode: u64) -> bool {
    let Some((wanted_device, wanted_inode)) = value.split_once(':') else {
        return false;
    };
    wanted_device.parse() == Ok(device) && wanted_inode.parse() == Ok(inode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_journal_stream_is_recognised_by_device_and_inode() {
        assert!(journal_stream_matches("8:1234", 8, 1234));
        assert!(!journal_stream_matches("8:1234", 8, 1235));
        assert!(!journal_stream_matches("9:1234", 8, 1234));
        assert!(!journal_stream_matches("8-1234", 8, 1234));
        assert!(!journal_stream_matches("", 8, 1234));
        assert!(!journal_stream_matches("x:y", 8, 1234));
    }
}
