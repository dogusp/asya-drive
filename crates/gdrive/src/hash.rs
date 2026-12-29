//! MD5, the hash Google gives for a file's content (`md5Checksum`, 32 hexadecimal digits).
//!
//! It finds content that was damaged or mixed on the way. Two different files with one MD5 can be
//! made on purpose, so it is never taken as proof against somebody who wants to deceive.

use std::fmt;
use std::io::{self, Read};
use std::str::FromStr;

use md5::{Digest as _, Md5};

/// The MD5 of some content.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Md5Hash([u8; 16]);

/// The text is not an MD5: 32 hexadecimal digits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("not an MD5 hash: 32 hexadecimal digits")]
pub struct ParseHashError;

impl Md5Hash {
    /// The hash of `content`.
    #[must_use]
    pub fn of(content: &[u8]) -> Self {
        let mut hasher = Md5Hasher::new();
        hasher.update(content);
        hasher.finish()
    }

    /// The hash of all `reader` gives. It blocks: call it off the runtime's threads.
    ///
    /// # Errors
    ///
    /// The reader's.
    pub fn of_reader(reader: impl Read) -> io::Result<Self> {
        let mut hasher = Md5Hasher::new();
        hasher.update_from_reader(reader)?;
        Ok(hasher.finish())
    }

    /// Its sixteen bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl FromStr for Md5Hash {
    type Err = ParseHashError;

    /// Reads 32 hexadecimal digits, in either case.
    fn from_str(text: &str) -> Result<Self, ParseHashError> {
        let digits = text.as_bytes();
        if digits.len() != 32 {
            return Err(ParseHashError);
        }
        let digit = |byte: u8| {
            char::from(byte)
                .to_digit(16)
                .and_then(|n| u8::try_from(n).ok())
        };
        let mut bytes = [0; 16];
        for (byte, [high, low]) in bytes.iter_mut().zip(digits.as_chunks::<2>().0) {
            *byte =
                (digit(*high).ok_or(ParseHashError)? << 4) | digit(*low).ok_or(ParseHashError)?;
        }
        Ok(Self(bytes))
    }
}

impl fmt::Display for Md5Hash {
    /// Lowercase hexadecimal digits, as Google writes them.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Md5Hash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Md5Hash({self})")
    }
}

/// Computes an [`Md5Hash`] piece by piece, and counts the bytes.
#[derive(Clone, Default)]
pub struct Md5Hasher {
    state: Md5,
    count: u64,
}

impl Md5Hasher {
    /// Nothing hashed yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `piece`.
    pub fn update(&mut self, piece: &[u8]) {
        self.state.update(piece);
        self.count = self
            .count
            .wrapping_add(u64::try_from(piece.len()).unwrap_or(u64::MAX));
    }

    /// Adds everything `reader` still gives, and says how much that was. It blocks.
    ///
    /// # Errors
    ///
    /// The reader's; what was read before it is counted.
    pub fn update_from_reader(&mut self, mut reader: impl Read) -> io::Result<u64> {
        let before = self.count;
        let mut buffer = vec![0; 128 * 1024];
        loop {
            match reader.read(&mut buffer) {
                Ok(0) => return Ok(self.count.wrapping_sub(before)),
                Ok(read) => {
                    let piece = buffer
                        .get(..read)
                        .ok_or(io::Error::from(io::ErrorKind::InvalidData))?;
                    self.update(piece);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }

    /// How many bytes were added.
    #[must_use]
    pub const fn byte_count(&self) -> u64 {
        self.count
    }

    /// The hash of everything added so far; more may be added afterwards.
    #[must_use]
    pub fn finish(&self) -> Md5Hash {
        let mut bytes = [0; 16];
        bytes.copy_from_slice(self.state.clone().finalize().as_slice());
        Md5Hash(bytes)
    }
}

impl fmt::Debug for Md5Hasher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Md5Hasher({} bytes)", self.count)
    }
}

/// A file's content, known by its size and hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileContent {
    /// Its length in bytes.
    pub size: u64,
    /// Its MD5.
    pub hash: Md5Hash,
}

impl FileContent {
    /// The content `bytes`.
    #[must_use]
    pub fn of(bytes: &[u8]) -> Self {
        let mut hasher = Md5Hasher::new();
        hasher.update(bytes);
        Self::hashed(&hasher)
    }

    /// Everything `hasher` was given.
    #[must_use]
    pub fn hashed(hasher: &Md5Hasher) -> Self {
        Self {
            size: hasher.byte_count(),
            hash: hasher.finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The test suite of RFC 1321, appendix A.5.
    #[test]
    fn the_rfcs_vectors() {
        for (text, hash) in [
            ("", "d41d8cd98f00b204e9800998ecf8427e"),
            ("a", "0cc175b9c0f1b6a831c399e269772661"),
            ("abc", "900150983cd24fb0d6963f7d28e17f72"),
            ("message digest", "f96b697d7cb7938d525a2f31aaf161d0"),
            (
                "abcdefghijklmnopqrstuvwxyz",
                "c3fcd3d76192e4007dfb496cca67e13b",
            ),
            (
                "12345678901234567890123456789012345678901234567890123456789012345678901234567890",
                "57edf4a22be3c955ac49da2e2107b67a",
            ),
        ] {
            assert_eq!(Md5Hash::of(text.as_bytes()).to_string(), hash);
            assert_eq!(
                hash.to_uppercase().parse(),
                Ok(Md5Hash::of(text.as_bytes()))
            );
        }
    }

    #[test]
    fn other_text_is_no_hash() {
        for text in [
            "",
            "d41d8cd98f00b204e9800998ecf8427",
            "d41d8cd98f00b204e9800998ecf8427e0",
            "g41d8cd98f00b204e9800998ecf8427e",
            "+41d8cd98f00b204e9800998ecf8427e",
        ] {
            assert_eq!(text.parse::<Md5Hash>(), Err(ParseHashError), "{text}");
        }
    }

    proptest! {
        #[test]
        fn pieces_hash_as_the_whole(
            pieces in proptest::collection::vec(proptest::collection::vec(any::<u8>(), 0..200), 0..8),
        ) {
            let whole = pieces.concat();
            let mut hasher = Md5Hasher::new();
            for piece in &pieces {
                hasher.update(piece);
                let _ = hasher.finish();
            }
            prop_assert_eq!(FileContent::hashed(&hasher), FileContent::of(&whole));
            prop_assert_eq!(Md5Hash::of_reader(&whole[..]).unwrap(), Md5Hash::of(&whole));
            prop_assert_eq!(hasher.finish().to_string().parse(), Ok(hasher.finish()));
        }
    }
}
