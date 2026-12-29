//! What Windows writes into the buffer of `ReadDirectoryChangesW` (`FILE_NOTIFY_INFORMATION`), read
//! without trusting it: a record that is not whole is as good as a lost one.

use std::path::{Path, PathBuf};

/// The bytes before the name: where the next record begins, what happened, and the name's length.
const HEAD: usize = 12;

/// What happened, by its number (`FILE_ACTION_…`), and to which name, in Windows' own letters.
pub(super) type Record = (u32, Vec<u16>);

/// The records in `bytes`; `None` when they are not whole.
pub(super) fn records(bytes: &[u8]) -> Option<Vec<Record>> {
    let mut records = Vec::new();
    let mut rest = bytes;
    loop {
        let number = |at: usize| {
            let bytes = rest.get(at..at + 4)?.try_into().ok()?;
            Some(u32::from_ne_bytes(bytes))
        };
        let (next, action, length) = (number(0)?, number(4)?, number(8)?);
        let (next, length) = (usize::try_from(next).ok()?, usize::try_from(length).ok()?);
        let name = rest.get(HEAD..HEAD.checked_add(length)?)?;
        let (letters, []) = name.as_chunks() else {
            return None;
        };
        let letters = letters.iter().map(|two| u16::from_ne_bytes(*two));
        records.push((action, letters.collect()));
        if next == 0 {
            return Some(records);
        }
        // Never back or on the spot, or this would not end.
        rest = rest.get(next..).filter(|_| next >= HEAD)?;
    }
}

/// Whether `name` may be the short one (`LONGNA~1.TXT`) that Windows gives a long name beside it, and
/// tells of in its place when a program opened the file by it.
fn is_short(name: &str) -> bool {
    let (stem, ending) = name.split_once('.').unwrap_or((name, ""));
    let Some((letters, number)) = stem.rsplit_once('~') else {
        return false;
    };
    !letters.is_empty()
        && stem.chars().count() <= 8
        && ending.chars().count() <= 3
        && !ending.contains('.')
        && !number.is_empty()
        && number.bytes().all(|digit| digit.is_ascii_digit())
}

/// The folder in which the first short name of `path` is, and whether it is the last name: then only the
/// names in that folder are in question, and otherwise everything below it.
pub(super) fn before_short_name(path: &Path) -> Option<(PathBuf, bool)> {
    let mut before = PathBuf::new();
    let mut names = path.iter().peekable();
    while let Some(name) = names.next() {
        if name.to_str().is_some_and(is_short) {
            return Some((before, names.peek().is_none()));
        }
        before = asya_drive_portable::join_below(&before, name);
    }
    None
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// The records as Windows writes them, each beginning at a multiple of four bytes.
    fn written(records: &[(u32, &str)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for (at, (action, name)) in records.iter().enumerate() {
            let name: Vec<u8> = name.encode_utf16().flat_map(u16::to_ne_bytes).collect();
            let length = u32::try_from(name.len()).unwrap();
            let whole = (HEAD + name.len()).next_multiple_of(4);
            let next = if at + 1 == records.len() {
                0
            } else {
                u32::try_from(whole).unwrap()
            };
            let begin = bytes.len();
            for number in [next, *action, length] {
                bytes.extend(number.to_ne_bytes());
            }
            bytes.extend(name);
            if next != 0 {
                bytes.resize(begin + whole, 0xaa);
            }
        }
        bytes
    }

    #[test]
    fn records_are_read_as_they_were_written() {
        let all = [(1, "a"), (3, "b\\ü 🙂.txt"), (2, ""), (5, "abc")];
        let read = records(&written(&all)).unwrap();
        let read: Vec<(u32, String)> = read
            .into_iter()
            .map(|(action, name)| (action, String::from_utf16(&name).unwrap()))
            .collect();
        assert_eq!(read, all.map(|(action, name)| (action, name.to_owned())));
        assert_eq!(records(&[]), None);
        assert_eq!(records(&written(&all)[..30]), None);
    }

    #[test]
    fn a_short_name_is_known() {
        for short in ["LONGNA~1.TXT", "PROGRA~2", "a~1", "AB12CD~9.JPG"] {
            assert!(is_short(short), "{short}");
        }
        for long in [
            "~$report.docx",
            "a~b",
            "~1",
            "notes~",
            "a much longer~1",
            "ab~1.html",
            "a~1.b.c",
            "plain.txt",
        ] {
            assert!(!is_short(long), "{long}");
        }
        let of = |path: &str| {
            before_short_name(Path::new(path))
                .map(|(path, last)| (path.to_str().unwrap().to_owned(), last))
        };
        assert_eq!(of("a/b/c.txt"), None);
        assert_eq!(of("a/b/LONGNA~1.TXT"), Some(("a/b".to_owned(), true)));
        assert_eq!(of("a/LONGNA~1/c.txt"), Some(("a".to_owned(), false)));
        assert_eq!(of("LONGNA~1"), Some((String::new(), true)));
    }

    proptest! {
        /// Whatever is in the buffer, reading it ends and never goes beyond it.
        #[test]
        fn any_bytes_are_read_to_an_end(
            bytes in prop::collection::vec(prop_oneof![Just(0_u8), 0_u8..32, any::<u8>()], 0..200)
        ) {
            if let Some(records) = records(&bytes) {
                prop_assert!(records.len() * HEAD <= bytes.len());
            }
        }
    }
}
