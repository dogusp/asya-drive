//! Names. Google takes any text as a name, the same one several times in a folder too; Linux does
//! not. Nothing is renamed here: what cannot be on the disk as it is, is said, and somebody decides.

use std::collections::BTreeMap;
use std::fmt;

/// The longest file name of Linux's file systems, in bytes.
pub const MAX_LOCAL_NAME: usize = 255;

/// An item's name as Google gives it: any text, the empty one too. [`issue`](Self::issue) says
/// whether Linux can hold it. Never build a path from it before that was asked.
///
/// `Debug` does not print it: names are the user's, and debug output ends up in logs.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Name(String);

impl Name {
    /// `name` as it is.
    #[must_use]
    pub fn new(name: &str) -> Self {
        Self(name.to_owned())
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Why no file on Linux can have this name; `None` when one can.
    #[must_use]
    pub fn issue(&self) -> Option<NameIssue> {
        name_issue(&self.0)
    }
}

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Name({} bytes)", self.0.len())
    }
}

/// Why Linux cannot hold a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NameIssue {
    /// It is empty.
    Empty,
    /// It is `.` or `..`.
    Dots,
    /// It holds `/`, which separates folders.
    Slash,
    /// It holds the NUL character.
    Nul,
    /// It is longer than [`MAX_LOCAL_NAME`] bytes.
    TooLong,
}

/// Why no file on Linux can be called `name`; `None` when one can.
#[must_use]
pub fn name_issue(name: &str) -> Option<NameIssue> {
    if name.is_empty() {
        Some(NameIssue::Empty)
    } else if name == "." || name == ".." {
        Some(NameIssue::Dots)
    } else if name.contains('/') {
        Some(NameIssue::Slash)
    } else if name.contains('\0') {
        Some(NameIssue::Nul)
    } else if name.len() > MAX_LOCAL_NAME {
        Some(NameIssue::TooLong)
    } else {
        None
    }
}

/// Which of one folder's items would have the same name on the disk: every name that two or more
/// have, with all of them, in a fixed order. Give it
/// [`Item::local_name`](crate::Item::local_name)s, not Google's: a document "Plan" and a file
/// "Plan.html" meet too.
///
/// Such items are all there and all different. One file on the disk cannot stand for them, and
/// none of them may be taken for the other's new version.
#[must_use]
pub fn same_names<'a, K: Ord>(
    names: impl IntoIterator<Item = (K, &'a str)>,
) -> Vec<(&'a str, Vec<K>)> {
    let mut groups: BTreeMap<&str, Vec<K>> = BTreeMap::new();
    for (key, name) in names {
        groups.entry(name).or_default().push(key);
    }
    groups.retain(|_, keys| keys.len() > 1);
    for keys in groups.values_mut() {
        keys.sort_unstable();
    }
    groups.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn what_linux_cannot_hold_is_said() {
        for (name, issue) in [
            ("a", None),
            ("...", None),
            (" ", None),
            ("a\nb:*?\"<>|\\", None),
            ("", Some(NameIssue::Empty)),
            (".", Some(NameIssue::Dots)),
            ("..", Some(NameIssue::Dots)),
            ("24/12", Some(NameIssue::Slash)),
            ("a\0", Some(NameIssue::Nul)),
        ] {
            assert_eq!(Name::new(name).issue(), issue, "{name:?}");
        }
        // Bytes, not characters.
        assert_eq!(name_issue(&"ü".repeat(127)), None);
        assert_eq!(name_issue(&"ü".repeat(128)), Some(NameIssue::TooLong));
    }

    #[test]
    fn a_name_is_not_printed() {
        assert_eq!(format!("{:?}", Name::new("diary")), "Name(5 bytes)");
    }

    #[test]
    fn items_with_one_name_are_found_together() {
        let found = same_names([(3, "a"), (1, "b"), (2, "a"), (4, "A")]);
        assert_eq!(found, vec![("a", vec![2, 3])]);
        assert_eq!(same_names::<u8>([]), [] as [(&str, Vec<u8>); 0]);
    }

    proptest! {
        #[test]
        fn every_item_is_alone_or_in_one_group(names in proptest::collection::vec("[ab]{0,2}", 0..20)) {
            let groups = same_names(names.iter().map(String::as_str).enumerate());
            for (at, name) in names.iter().enumerate() {
                let same = names.iter().filter(|other| *other == name).count();
                let group = groups.iter().find(|(_, items)| items.contains(&at));
                prop_assert_eq!(group.map_or(1, |(_, items)| items.len()), same);
                prop_assert!(group.is_none_or(|(of, _)| of == name));
            }
        }
    }
}
