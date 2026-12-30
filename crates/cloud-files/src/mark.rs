//! The mark of an online-only file: which version of which item belongs in it. Windows keeps it as the placeholder's
//! identity, and hands it back with every question.

/// The longest identity Windows keeps (`CF_PLACEHOLDER_MAX_FILE_IDENTITY_LENGTH`).
pub(crate) const LONGEST: usize = 4096;

/// What an identity of ours begins with. The last byte says how the rest is written.
const OURS: &[u8; 8] = b"AsyaDrv\x01";

/// Stands before an identity while the file is made to stand for it. Until it is taken away, whatever is in the file is of
/// nobody: Windows may show what a file grew by as zeros.
const UNSETTLED: &[u8] = b"unsettled:";

/// Between 1601, where Windows begins to count, and 1970.
const EPOCH: i64 = 11_644_473_600;
/// Windows' unit of time is a tenth of a microsecond.
const UNITS: i64 = 10_000_000;

/// A time, in Windows' steps of a tenth of a microsecond.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Moment {
    /// Seconds since 1970; negative before.
    pub seconds: i64,
    /// Nanoseconds after them, below 1,000,000,000.
    pub nanos: u32,
}

impl Moment {
    /// As Windows counts. Never below 1, as 0 means "leave it" to it.
    pub(crate) fn to_windows(self) -> i64 {
        self.seconds
            .saturating_add(EPOCH)
            .saturating_mul(UNITS)
            .saturating_add(i64::from(self.nanos / 100))
            .max(1)
    }

    pub(crate) fn from_windows(time: i64) -> Self {
        Self {
            seconds: time.div_euclid(UNITS) - EPOCH,
            nanos: u32::try_from(time.rem_euclid(UNITS) * 100).unwrap_or(0),
        }
    }
}

/// Which content belongs in an online-only file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Mark {
    item: String,
    version: String,
    size: u64,
    modified: Moment,
}

/// Why something cannot be a mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MarkProblem {
    /// The item or the version is empty or has a control character.
    #[error("an item or a version that no provider gives")]
    Name,
    /// The size or the time is none a file can have.
    #[error("a size or a time that no file has")]
    Number,
    /// It is longer than Windows keeps.
    #[error("the item and the version are too long")]
    TooLong,
}

impl Mark {
    /// The mark for `version` of `item`, which has `size` bytes and was changed at `modified`. The time becomes the one
    /// the file will show ([`modified`](Self::modified)).
    ///
    /// # Errors
    ///
    /// [`MarkProblem`] when it could not be written or read again.
    pub fn new(
        item: impl Into<String>,
        version: impl Into<String>,
        size: u64,
        modified: Moment,
    ) -> Result<Self, MarkProblem> {
        if i64::try_from(size).is_err() || modified.nanos >= 1_000_000_000 {
            return Err(MarkProblem::Number);
        }
        let mark = Self {
            item: item.into(),
            version: version.into(),
            size,
            modified: Moment::from_windows(modified.to_windows()),
        };
        let is_usable = |name: &str| !name.is_empty() && !name.chars().any(char::is_control);
        if !is_usable(&mark.item) || !is_usable(&mark.version) {
            return Err(MarkProblem::Name);
        }
        // 8 for the beginning, 20 for the numbers, 4 for the lengths and 4 for the sum.
        if mark.item.len() + mark.version.len() + 36 + UNSETTLED.len() > LONGEST {
            return Err(MarkProblem::TooLong);
        }
        Ok(mark)
    }

    /// The provider's id of the item.
    #[must_use]
    pub fn item(&self) -> &str {
        &self.item
    }

    /// Which version of it, as the engine names versions.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The size of the content.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// When the content was changed.
    #[must_use]
    pub fn modified(&self) -> Moment {
        self.modified
    }

    /// As Windows keeps it.
    #[must_use]
    pub fn identity(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.item.len() + self.version.len() + 36);
        bytes.extend_from_slice(OURS);
        bytes.extend_from_slice(&self.size.to_le_bytes());
        bytes.extend_from_slice(&self.modified.seconds.to_le_bytes());
        bytes.extend_from_slice(&self.modified.nanos.to_le_bytes());
        for name in [&self.item, &self.version] {
            // `new` lets nothing longer than `LONGEST` through.
            let length = u16::try_from(name.len()).unwrap_or(u16::MAX);
            bytes.extend_from_slice(&length.to_le_bytes());
            bytes.extend_from_slice(name.as_bytes());
        }
        let sum = sum(&bytes);
        bytes.extend_from_slice(&sum.to_le_bytes());
        bytes
    }

    /// As Windows keeps it until the file stands for it.
    #[must_use]
    pub fn unsettled(&self) -> Vec<u8> {
        [UNSETTLED, &self.identity()].concat()
    }

    /// Reads what [`unsettled`](Self::unsettled) wrote; `None` for anything else.
    pub(crate) fn from_unsettled(bytes: &[u8]) -> Option<Self> {
        Self::from_identity(bytes.strip_prefix(UNSETTLED)?)
    }

    /// Reads what [`identity`](Self::identity) wrote; `None` for anything else, whole or damaged.
    pub(crate) fn from_identity(bytes: &[u8]) -> Option<Self> {
        let (rest, told) = bytes.split_last_chunk::<4>()?;
        if sum(rest) != u32::from_le_bytes(*told) {
            return None;
        }
        let rest = rest.strip_prefix(OURS)?;
        let (size, rest) = rest.split_first_chunk::<8>()?;
        let (seconds, rest) = rest.split_first_chunk::<8>()?;
        let (nanos, rest) = rest.split_first_chunk::<4>()?;
        let (item, rest) = name(rest)?;
        let (version, rest) = name(rest)?;
        if !rest.is_empty() {
            return None;
        }
        let modified = Moment {
            seconds: i64::from_le_bytes(*seconds),
            nanos: u32::from_le_bytes(*nanos),
        };
        Self::new(item, version, u64::from_le_bytes(*size), modified).ok()
    }
}

fn name(bytes: &[u8]) -> Option<(&str, &[u8])> {
    let (length, rest) = bytes.split_first_chunk::<2>()?;
    let (name, rest) = rest.split_at_checked(usize::from(u16::from_le_bytes(*length)))?;
    Some((std::str::from_utf8(name).ok()?, rest))
}

/// FNV-1a: against damage, not against anybody. Whether a mark means something is asked of the database.
fn sum(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5, |sum, byte| {
        (sum ^ u32::from(*byte)).wrapping_mul(0x0100_0193)
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const THEN: Moment = Moment {
        seconds: 1_700_000_000,
        nanos: 123_456_700,
    };

    #[test]
    fn the_time_is_the_one_a_file_can_show() {
        let mark = |seconds, nanos| Mark::new("i", "v", 1, Moment { seconds, nanos }).unwrap();
        assert_eq!(mark(5, 123_456_789).modified().nanos, 123_456_700);
        assert_eq!(mark(-5, 100).modified().seconds, -5);
        // Before Windows' first moment.
        let first = mark(i64::MIN, 0).modified();
        assert_eq!(first.to_windows(), 1);
        assert_eq!(Moment::from_windows(first.to_windows()), first);
    }

    #[test]
    fn what_cannot_be_kept_is_no_mark() {
        let new = |item: &str, version: &str, size| Mark::new(item, version, size, THEN);
        assert_eq!(new("", "v", 0), Err(MarkProblem::Name));
        assert_eq!(new("i", "a\nb", 0), Err(MarkProblem::Name));
        assert_eq!(new("i", "v", u64::MAX), Err(MarkProblem::Number));
        let longest = "x".repeat(LONGEST - 37 - UNSETTLED.len());
        assert_eq!(new(&longest, "v", 0).unwrap().unsettled().len(), LONGEST);
        assert_eq!(new(&longest, "vv", 0), Err(MarkProblem::TooLong));
    }

    #[test]
    fn another_providers_identity_is_none_of_ours() {
        for foreign in [&b""[..], b"x", b"AsyaDrv\x01", &[0; 200]] {
            assert_eq!(Mark::from_identity(foreign), None);
        }
    }

    proptest! {
        #[test]
        fn a_mark_comes_back_whole_and_no_damaged_one_does(
            item in "[^\\pC]{1,300}",
            version in "[^\\pC]{1,300}",
            size in 0..=u64::MAX >> 1,
            seconds in -20_000_000_000_i64..20_000_000_000,
            nanos in 0..1_000_000_000_u32,
            at in any::<prop::sample::Index>(),
            change in 1..=255_u8,
        ) {
            let mark = Mark::new(item, version, size, Moment { seconds, nanos }).unwrap();
            let mut bytes = mark.identity();
            prop_assert!(bytes.len() <= LONGEST);
            let unsettled = mark.unsettled();
            prop_assert_eq!(Mark::from_identity(&unsettled), None);
            prop_assert_eq!(Mark::from_unsettled(&bytes), None);
            prop_assert_eq!(Mark::from_unsettled(&unsettled), Some(mark.clone()));
            prop_assert_eq!(Mark::from_identity(&bytes), Some(mark));
            let at = at.index(bytes.len());
            prop_assert_eq!(Mark::from_identity(&bytes[..at]), None);
            bytes[at] ^= change;
            prop_assert_eq!(Mark::from_identity(&bytes), None);
        }

        #[test]
        fn no_identity_makes_it_panic(bytes in prop::collection::vec(any::<u8>(), 0..200)) {
            let _ = Mark::from_identity(&bytes);
        }
    }
}
