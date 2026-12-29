//! The archive a report is saved as: a gzip file (RFC 1952) with a tar file (POSIX `ustar`) in it, which
//! every file manager opens.
//!
//! It is written here because it is small: a few text files with fixed names, stored without compression.
//! Two more crates would only be needed to make half a megabyte smaller.

/// The folder the files are in, so that unpacking an archive scatters nothing.
const FOLDER: &str = "asya-drive-diagnostics";

/// A tar file is made of blocks of this size.
const BLOCK: usize = 512;

/// The most bytes of one stored block of a deflate stream (RFC 1951, 3.2.4).
const STORED_MAX: usize = 0xffff;

/// The archive with `files`, their names and texts, dated `now`, seconds since 1970.
pub(super) fn archive<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    now: u64,
) -> Vec<u8> {
    gzip(&tar(files, now))
}

fn tar<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>, now: u64) -> Vec<u8> {
    let mut tar = Vec::new();
    for (name, text) in files {
        tar.extend_from_slice(&header(name, text.len(), now));
        tar.extend_from_slice(text.as_bytes());
        tar.resize(tar.len().next_multiple_of(BLOCK), 0);
    }
    // Two empty blocks end it.
    tar.resize(tar.len() + 2 * BLOCK, 0);
    tar
}

/// The block before a file. It names no user and no group.
fn header(name: &str, size: usize, now: u64) -> [u8; BLOCK] {
    let mut header = [0; BLOCK];
    let mut put = |at: usize, text: &str| {
        header[at..at + text.len()].copy_from_slice(text.as_bytes());
    };
    // The names are this module's callers' own, all short.
    put(0, &format!("{FOLDER}/{name}"));
    put(100, "0000644");
    put(108, "0000000");
    put(116, "0000000");
    put(124, &format!("{size:011o}"));
    put(136, &format!("{:011o}", now & 0o777_7777_7777));
    // The checksum counts itself as spaces.
    put(148, "        ");
    put(156, "0");
    put(257, "ustar");
    put(263, "00");
    let sum: u32 = header.iter().map(|&byte| u32::from(byte)).sum();
    let sum = format!("{sum:06o}\0");
    header[148..148 + sum.len()].copy_from_slice(sum.as_bytes());
    header
}

fn gzip(bytes: &[u8]) -> Vec<u8> {
    // Deflate, no name, no date, no extra flags, an unknown system: it says nothing of the computer.
    let mut gzip = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    let mut blocks = bytes.chunks(STORED_MAX).peekable();
    while let Some(block) = blocks.next() {
        gzip.push(u8::from(blocks.peek().is_none()));
        // `STORED_MAX` is what these two bytes can say.
        let length = u16::try_from(block.len()).unwrap_or(u16::MAX);
        gzip.extend_from_slice(&length.to_le_bytes());
        gzip.extend_from_slice(&(!length).to_le_bytes());
        gzip.extend_from_slice(block);
    }
    gzip.extend_from_slice(&crc32(bytes).to_le_bytes());
    // The length modulo 2^32, as the format has it.
    let length = u32::try_from(bytes.len() & 0xffff_ffff).unwrap_or_default();
    gzip.extend_from_slice(&length.to_le_bytes());
    gzip
}

/// The checksum of RFC 1952, 8.
fn crc32(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte), |crc, _| {
            (crc >> 1) ^ (0xedb8_8320 & (crc & 1).wrapping_neg())
        })
    })
}

#[cfg(test)]
mod tests {
    use std::{
        io::Write as _,
        process::{Command, Stdio},
    };

    use super::*;

    #[test]
    fn the_checksum_is_the_usual_one() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
        assert_eq!(crc32(b""), 0);
    }

    /// The programs people have open it, and find the files as they were.
    #[test]
    fn tar_and_gzip_open_it() {
        let long = "a line of the log with ünïcode\n".repeat(20_000);
        let files = [
            ("version.txt", "1\n"),
            ("empty.txt", ""),
            ("log.txt", long.as_str()),
        ];
        let archive = archive(files, 1_800_000_000);
        let dir = tempfile::tempdir().unwrap();
        let mut tar = Command::new("tar")
            .args(["--extract", "--gzip", "--file=-", "--directory"])
            .arg(dir.path())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        tar.stdin.take().unwrap().write_all(&archive).unwrap();
        assert!(tar.wait().unwrap().success());
        let folder = dir.path().join(FOLDER);
        for (name, text) in files {
            let path = folder.join(name);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{name}");
            let changed = std::fs::metadata(&path).unwrap().modified().unwrap();
            let changed = changed.duration_since(std::time::UNIX_EPOCH).unwrap();
            assert_eq!(changed.as_secs(), 1_800_000_000);
        }
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), files.len());
    }
}
