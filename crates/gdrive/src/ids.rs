//! The ids and tokens Google gives: checked once, then used as they are.

use std::fmt;

/// The longest id accepted, in bytes (the state database's limit too).
pub const MAX_ID_LEN: usize = 512;

/// The longest cursor accepted, in bytes (the state database's limit too).
pub const MAX_CURSOR_LEN: usize = 16 * 1024;

/// Words that stand where an item's id does in an address, and mean something else: the alias of
/// the root folder, and Google's own methods.
const NOT_IDS: &[&str] = &[".", "..", "root", "generateIds", "trash", "appDataFolder"];

/// A value from outside did not have the shape its type requires.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{what} {reason}")]
pub struct InvalidValue {
    what: &'static str,
    reason: &'static str,
}

impl InvalidValue {
    pub(crate) const fn new(what: &'static str, reason: &'static str) -> Self {
        Self { what, reason }
    }
}

/// Whether `text` can stand in an address, a query and a list as it is: letters, digits and
/// `-_.~`, the characters no encoding touches (RFC 3986 §2.3). Google's ids are opaque, and all
/// known ones are made of letters, digits, `-` and `_`.
fn is_plain(text: &str) -> bool {
    (1..=MAX_ID_LEN).contains(&text.len())
        && (text.bytes())
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~'))
}

macro_rules! id_type {
    ($(#[$meta:meta])* $name:ident, $what:literal) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(String);

        impl $name {
            /// `id` as it is.
            ///
            /// # Errors
            ///
            /// [`InvalidValue`] unless `id` is 1 to [`MAX_ID_LEN`] letters, digits and `-_.~`, and
            /// not a word that means something else in Google's addresses (`root`).
            pub fn new(id: &str) -> Result<Self, InvalidValue> {
                if !is_plain(id) {
                    Err(InvalidValue::new($what, "must be 1 to 512 letters, digits and `-_.~`"))
                } else if NOT_IDS.contains(&id) {
                    Err(InvalidValue::new($what, "must not be a word of Google's addresses"))
                } else {
                    Ok(Self(id.to_owned()))
                }
            }

            /// The id.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

id_type!(
    /// A file's or folder's id: stable for its whole life, whatever its name and place, and
    /// compared byte for byte.
    ItemId,
    "an item id"
);

id_type!(
    /// The id of one stored content of a file (`headRevisionId`): a new one with every new
    /// content, untouched by a rename or a move.
    RevisionId,
    "a revision id"
);

/// Where the reading of a drive goes on: Google's page token with what this crate has to know of
/// it. Kept in the state database as text.
///
/// It is no credential, but it is the account's place in its change log, so it is never logged:
/// `Debug` prints its length only.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Cursor(String);

/// What a [`Cursor`] says.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Position<'a> {
    /// In the first full listing: the change log's token from before it began, and the next page.
    Listing { start: &'a str, page: &'a str },
    /// In the change log.
    Changes { token: &'a str },
}

const LISTING: &str = "list:";
const CHANGES: &str = "changes:";

impl Cursor {
    /// A stored cursor, as [`as_str`](Self::as_str) gave it.
    ///
    /// # Errors
    ///
    /// [`InvalidValue`] unless it is 1 to [`MAX_CURSOR_LEN`] bytes of visible ASCII. What it says is
    /// looked at when it is used.
    pub fn new(cursor: &str) -> Result<Self, InvalidValue> {
        if cursor.is_empty() || cursor.len() > MAX_CURSOR_LEN {
            Err(InvalidValue::new(
                "a cursor",
                "must be 1 to 16384 bytes long",
            ))
        } else if !cursor.bytes().all(|byte| byte.is_ascii_graphic()) {
            Err(InvalidValue::new("a cursor", "must be visible ASCII"))
        } else {
            Ok(Self(cursor.to_owned()))
        }
    }

    pub(crate) fn listing(start: &str, page: &str) -> Result<Self, InvalidValue> {
        // The length tells the two apart: a token may hold any character.
        Self::new(&format!("{LISTING}{}:{start}{page}", start.len()))
    }

    pub(crate) fn changes(token: &str) -> Result<Self, InvalidValue> {
        Self::new(&format!("{CHANGES}{token}"))
    }

    /// The cursor, to store.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `None` when it was not made by this crate, or was damaged.
    pub(crate) fn position(&self) -> Option<Position<'_>> {
        if let Some(token) = self.0.strip_prefix(CHANGES) {
            return (!token.is_empty()).then_some(Position::Changes { token });
        }
        let (length, tokens) = self.0.strip_prefix(LISTING)?.split_once(':')?;
        let (start, page) = tokens.split_at_checked(length.parse().ok()?)?;
        (!start.is_empty() && !page.is_empty()).then_some(Position::Listing { start, page })
    }
}

impl fmt::Debug for Cursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Cursor({} bytes)", self.0.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn an_id_can_stand_in_an_address() {
        for id in ["1AbC-_x", "0B", "a.b~c", &"a".repeat(MAX_ID_LEN)] {
            assert_eq!(ItemId::new(id).unwrap().as_str(), id);
        }
        for text in [
            "",
            ".",
            "..",
            "root",
            "generateIds",
            "trash",
            "a/b",
            "a,b",
            "a'b",
            "a b",
            "a%2F",
            "ü",
            "a?b",
            "a#b",
            "a\\b",
            "a\n",
            &"a".repeat(MAX_ID_LEN + 1),
        ] {
            assert!(ItemId::new(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_damaged_cursor_says_nothing() {
        for text in [
            "changes:",
            "list:",
            "list:3:abc",
            "list:0:abc",
            "list:9:abc",
            "list:x:abc",
            "12345",
            "list:-1:abc",
            "list:18446744073709551616:abc",
        ] {
            assert_eq!(Cursor::new(text).unwrap().position(), None, "{text}");
        }
        assert!(Cursor::new("").is_err());
        assert!(Cursor::new("changes:a b").is_err());
        assert!(Cursor::changes(&"a".repeat(MAX_CURSOR_LEN)).is_err());
        assert_eq!(
            format!("{:?}", Cursor::changes("42").unwrap()),
            "Cursor(10 bytes)"
        );
    }

    proptest! {
        #[test]
        fn cursors_keep_their_tokens(start in "[!-~]{1,40}", page in "[!-~]{1,40}") {
            let listing = Cursor::listing(&start, &page).unwrap();
            let stored = Cursor::new(listing.as_str()).unwrap();
            prop_assert_eq!(
                stored.position(),
                Some(Position::Listing { start: &start, page: &page })
            );
            let changes = Cursor::changes(&page).unwrap();
            prop_assert_eq!(changes.position(), Some(Position::Changes { token: &page }));
        }
    }
}
