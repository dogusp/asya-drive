//! Names and paths below the sync root. A path is only ever built by joining checked single names,
//! so none can climb out of the root, whatever the provider sends.

use std::{
    ffi::{OsStr, OsString},
    fmt,
    path::Path,
};

use icu_normalizer::ComposingNormalizerBorrowed;

use crate::{error::Error, sys};

/// What the names of our temporary files begin with. No synced item can have such a name.
pub(crate) const TEMP_PREFIX: &str = ".asya-drive-tmp-";
/// The file that marks a sync root.
pub(crate) const MARKER: &str = ".asya-drive-root";
/// The marker while it is written; also the first of the two files the renames are tried on.
pub(crate) const MARKER_NEW: &str = ".asya-drive-root-new";
/// The second one.
pub(crate) const MARKER_TRY: &str = ".asya-drive-root-try";
/// A name of at most this many bytes is never too long. Linux takes no longer one; Windows and macOS count
/// in units of UTF-16, 255 of them.
pub const NAME_MAX: usize = 255;
/// The longest path a program can open in one go, in bytes.
pub const PATH_MAX: usize = sys::PATH_MAX;

/// Why an item of the provider cannot have its name here. It is reported, never renamed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NameProblem {
    /// It is empty.
    Empty,
    /// It is `.` or `..`.
    Dots,
    /// It holds `/`, or on Windows `\` or `:`, which separate the parts of a path.
    Slash,
    /// It holds a NUL character.
    Nul,
    /// It is longer than the file system takes (255 bytes on every Linux file system, 255 units of UTF-16
    /// elsewhere; `OneDrive` counts characters, so long names in most scripts overflow on Linux).
    TooLong,
    /// The path to it would be longer than programs can open.
    PathTooLong,
    /// Asya Drive keeps this name for its temporary files or the root's marker.
    Reserved,
    /// The system keeps this name at the top of a disk (`.Trash`, `.Trash-1000`, `lost+found`;
    /// `$RECYCLE.BIN` on Windows; `.Trashes` on a Mac).
    System,
    /// The system takes no such name. Windows: one of `<>"|?*` or a control character in it, a dot or a
    /// space at its end, a device's name like `NUL`.
    Forbidden,
}

/// The name of one item in its folder: never empty, `.` or `..`, no NUL and nothing that
/// separates the parts of a path, and no longer than the disk has it. It need not be valid UTF-8 when it was read from the disk.
///
/// It may hold line breaks and characters that turn the direction of the text, so that
/// `photo<U+202E>gpj.exe` looks like `photoexe.jpg`. Linux and the providers allow them, so the name is
/// kept as it is; making them visible is the job of whatever shows a name (the window, the CLI).
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Name(OsString);

impl fmt::Debug for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Name {
    /// A name as the local file system has it.
    ///
    /// # Errors
    ///
    /// A [`NameProblem`]; a name read from a Linux file system has none.
    pub fn from_disk(name: impl AsRef<OsStr>) -> Result<Self, NameProblem> {
        let bytes = name.as_ref().as_encoded_bytes();
        if bytes.is_empty() {
            Err(NameProblem::Empty)
        } else if bytes == b"." || bytes == b".." {
            Err(NameProblem::Dots)
        } else if bytes.iter().any(|byte| sys::SEPARATORS.contains(byte)) {
            Err(NameProblem::Slash)
        } else if bytes.contains(&0) {
            Err(NameProblem::Nul)
        } else if sys::is_too_long(name.as_ref()) {
            Err(NameProblem::TooLong)
        } else {
            Ok(Self(name.as_ref().to_owned()))
        }
    }

    /// A name the provider gives, or any name something is to be created with here.
    /// [`SyncRoot::new_name`](crate::SyncRoot::new_name) also checks where it would go.
    ///
    /// # Errors
    ///
    /// A [`NameProblem`]: the item is reported and not synced.
    pub fn from_remote(name: &str) -> Result<Self, NameProblem> {
        let name = Self::from_disk(name)?;
        if name.is_ours() {
            Err(NameProblem::Reserved)
        } else if name.as_text().is_some_and(sys::is_forbidden) {
            Err(NameProblem::Forbidden)
        } else {
            Ok(name)
        }
    }

    /// The name as bytes the system uses.
    #[must_use]
    pub fn as_os_str(&self) -> &OsStr {
        &self.0
    }

    /// The name as text; `None` when it is not valid UTF-8, and so cannot be uploaded.
    #[must_use]
    pub fn as_text(&self) -> Option<&str> {
        self.0.to_str()
    }

    /// Whether Asya Drive keeps this name for itself: a temporary file or the root's marker.
    #[must_use]
    pub fn is_ours(&self) -> bool {
        self.is_temp() || self.is_marker()
    }

    /// Whether this is the name of a sync root's marker, or of one being written.
    pub(crate) fn is_marker(&self) -> bool {
        [MARKER, MARKER_NEW, MARKER_TRY]
            .iter()
            .any(|marker| self.0 == *marker)
    }

    /// Whether this is the name of a temporary file of ours (or of a user's file on its way out of
    /// a replacement, see [`Displaced`](crate::Displaced)).
    #[must_use]
    pub fn is_temp(&self) -> bool {
        self.0
            .as_encoded_bytes()
            .starts_with(TEMP_PREFIX.as_bytes())
    }

    /// Whether the system keeps this name at the top of a mounted disk.
    pub(crate) fn is_system_at_top(&self) -> bool {
        sys::is_system_at_top(&self.0)
    }

    /// A key two names share when a provider that ignores upper and lower case, or takes composed
    /// and decomposed letters (`é` as one character or two) for one, could take them for the same.
    /// Linux keeps such names apart, so the engine reports them instead of letting one replace the
    /// other. `None` for a name that is not text.
    ///
    /// Case is folded by each character's single upper-case form (Unicode's simple mapping), so `ß`
    /// is not `SS`, and the dotless `ı` is only itself.
    #[must_use]
    pub fn clash_key(&self) -> Option<String> {
        Some(SameNames::LettersAndCase.key(self.as_text()?))
    }

    /// `name` with each letter as one character where there is one (`é`, not `e` and an accent), as keyboards write it.
    /// Only for a name that comes from a system which takes letters apart before it hands them over; a name that is
    /// there already is never changed.
    #[must_use]
    pub fn composed(name: &str) -> String {
        SameNames::Letters.key(name)
    }
}

/// What a disk takes for one name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "each system has its own of them")]
pub(crate) enum SameNames {
    /// Only what is the same byte for byte.
    Bytes,
    /// Names that differ only in upper and lower case.
    Case,
    /// Names that differ only in whether a letter is composed or not.
    Letters,
    /// Both.
    LettersAndCase,
}

impl SameNames {
    /// The key all names have that are one with `name`.
    pub(crate) fn key(self, name: &str) -> String {
        let nfc = ComposingNormalizerBorrowed::new_nfc();
        match self {
            Self::Bytes => name.to_owned(),
            Self::Case => name.chars().map(upper).collect(),
            Self::Letters => nfc.normalize(name).into_owned(),
            Self::LettersAndCase => {
                let composed: String = nfc.normalize(name).chars().map(upper).collect();
                // Upper case of a composed letter may itself be written in two ways.
                nfc.normalize(&composed).into_owned()
            }
        }
    }
}

/// The single upper-case form of a letter.
fn upper(letter: char) -> char {
    // Greek letters with an iota below: written in full their upper case is two letters, which is all
    // `to_uppercase` gives, but each has a single one too.
    let single = match letter {
        '\u{1f80}'..='\u{1f87}' | '\u{1f90}'..='\u{1f97}' | '\u{1fa0}'..='\u{1fa7}' => 8,
        '\u{1fb3}' | '\u{1fc3}' | '\u{1ff3}' => 9,
        _ => 0,
    };
    if single != 0 {
        return char::from_u32(u32::from(letter) + single).unwrap_or(letter);
    }
    let mut upper = letter.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(single), None) if letter.is_ascii() || !single.is_ascii() => single,
        _ => letter,
    }
}

/// The name of a temporary file: random, so it is never one the user has, and recorded before the
/// file is created.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TempName(Name);

impl TempName {
    /// A new one.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] when the system gives no random numbers.
    pub fn new() -> Result<Self, Error> {
        Ok(Self(Name(format!("{TEMP_PREFIX}{}", random_hex()?).into())))
    }

    /// One that was recorded, or that a scan found; `None` when it is not one of ours. A file on its way out of
    /// a replacement can be met under a name between the two, on Windows: that is the temporary file's too.
    #[must_use]
    pub fn from_name(name: &Name) -> Option<Self> {
        name.is_temp()
            .then(|| Self(Name(sys::without_aside(&name.0).to_owned())))
    }

    /// As a name in its folder.
    #[must_use]
    pub fn as_name(&self) -> &Name {
        &self.0
    }
}

/// 128 random bits as 32 hexadecimal digits.
pub(crate) fn random_hex() -> Result<String, Error> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|error| Error::Io {
        what: "get random numbers",
        source: error.into(),
    })?;
    Ok(format!("{:032x}", u128::from_be_bytes(bytes)))
}

/// A path below the sync root, or the root itself when empty.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct RelPath(OsString);

impl fmt::Debug for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl RelPath {
    /// The sync root itself.
    #[must_use]
    pub fn root() -> Self {
        Self::default()
    }

    /// The item called `name` in this folder.
    #[must_use]
    pub fn join(&self, name: &Name) -> Self {
        let mut bytes = Vec::with_capacity(self.0.len() + 1 + name.0.len());
        bytes.extend_from_slice(self.0.as_encoded_bytes());
        if !bytes.is_empty() {
            bytes.push(b'/');
        }
        bytes.extend_from_slice(name.0.as_encoded_bytes());
        Self(sys::os_str(&bytes).to_owned())
    }

    /// Whether this is the root itself.
    #[must_use]
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// The folder it is in and its name; `None` for the root.
    #[must_use]
    pub fn split(&self) -> Option<(Self, Name)> {
        let bytes = self.0.as_encoded_bytes();
        if bytes.is_empty() {
            return None;
        }
        let (folder, name) = match bytes.iter().rposition(|byte| *byte == b'/') {
            Some(at) => (&bytes[..at], &bytes[at + 1..]),
            None => (&bytes[..0], bytes),
        };
        Some((
            Self(sys::os_str(folder).to_owned()),
            Name(sys::os_str(name).to_owned()),
        ))
    }

    /// Its names, from the root down.
    pub fn names(&self) -> impl Iterator<Item = Name> + '_ {
        self.parts().map(|part| Name(part.to_owned()))
    }

    pub(crate) fn parts(&self) -> impl Iterator<Item = &OsStr> {
        self.0
            .as_encoded_bytes()
            .split(|byte| *byte == b'/')
            .filter(|part| !part.is_empty())
            .map(sys::os_str)
    }

    /// As a relative path, for showing it and for joining it to the root's own path.
    #[must_use]
    pub fn as_path(&self) -> &Path {
        Path::new(&self.0)
    }

    pub(crate) fn bytes(&self) -> &[u8] {
        self.0.as_encoded_bytes()
    }

    /// Whether it is somewhere below `folder`.
    pub(crate) fn is_below(&self, folder: &Self) -> bool {
        if folder.is_root() {
            return !self.is_root();
        }
        self.bytes()
            .strip_prefix(folder.bytes())
            .is_some_and(|rest| rest.first() == Some(&b'/'))
    }

    /// Its length in bytes.
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[cfg(unix)]
    fn not_text() -> OsString {
        std::os::unix::ffi::OsStringExt::from_vec(b"\xff".to_vec())
    }

    /// Half a letter.
    #[cfg(windows)]
    fn not_text() -> OsString {
        std::os::windows::ffi::OsStringExt::from_wide(&[0xD83D])
    }

    fn key(name: &str) -> String {
        Name::from_remote(name).unwrap().clash_key().unwrap()
    }

    #[test]
    fn each_kind_of_disk_takes_its_own_names_for_one() {
        let (composed, apart) = ("É", "e\u{301}");
        for (kind, case, letters, both) in [
            (SameNames::Bytes, false, false, false),
            (SameNames::Case, true, false, false),
            (SameNames::Letters, false, true, false),
            (SameNames::LettersAndCase, true, true, true),
        ] {
            let are_one = |one, two| kind.key(one) == kind.key(two);
            assert_eq!(are_one("Plan", "pLAN"), case, "{kind:?}");
            assert_eq!(are_one("é", apart), letters, "{kind:?}");
            assert_eq!(are_one(composed, apart), both, "{kind:?}");
            assert!(!are_one("a", "b") && are_one("a", "a"), "{kind:?}");
        }
    }

    #[test]
    fn names_that_could_leave_the_folder_are_refused() {
        for (name, problem) in [
            ("", NameProblem::Empty),
            (".", NameProblem::Dots),
            ("..", NameProblem::Dots),
            ("a/b", NameProblem::Slash),
            ("/", NameProblem::Slash),
            ("../x", NameProblem::Slash),
            ("a\0b", NameProblem::Nul),
            (".asya-drive-tmp-1", NameProblem::Reserved),
            (".asya-drive-root", NameProblem::Reserved),
            (".asya-drive-root-new", NameProblem::Reserved),
            (".asya-drive-root-try", NameProblem::Reserved),
        ] {
            assert_eq!(Name::from_remote(name), Err(problem), "{name:?}");
        }
        assert_eq!(
            Name::from_remote(&"字".repeat(if cfg!(target_os = "linux") { 86 } else { 256 })),
            Err(NameProblem::TooLong)
        );
        assert!(Name::from_remote(&"字".repeat(85)).is_ok());
        // Windows would drop the dots.
        let dots = Name::from_remote("...");
        assert_eq!(dots.is_ok(), !cfg!(windows));
        assert!(Name::from_remote(".asya-drive").is_ok());
    }

    #[test]
    fn names_a_provider_could_confuse_share_a_key() {
        assert_eq!(key("Report.TXT"), key("report.txt"));
        assert_eq!(key("caf\u{e9}"), key("CAFE\u{301}"));
        assert_ne!(key("stra\u{df}e"), key("strasse"));
        assert_ne!(key("\u{131}"), key("I"));
        assert_ne!(key("\u{17f}"), key("S"));
        for (lower, upper) in [
            ("\u{1f80}", "\u{1f88}"),
            ("\u{1f97}", "\u{1f9f}"),
            ("\u{1fa3}", "\u{1fab}"),
            ("\u{1fb3}", "\u{1fbc}"),
            ("\u{1fc3}", "\u{1fcc}"),
            ("\u{1ff3}", "\u{1ffc}"),
        ] {
            assert_eq!(key(lower), key(upper));
        }
        assert_ne!(key("a"), key("b"));
        let not_text = Name::from_disk(not_text()).unwrap();
        assert_eq!(not_text.clash_key(), None);
        assert_eq!(not_text.as_text(), None);
    }

    #[test]
    fn a_temporary_name_is_ours_and_random() {
        let (one, two) = (TempName::new().unwrap(), TempName::new().unwrap());
        assert_ne!(one, two);
        assert!(one.as_name().is_ours());
        assert_eq!(TempName::from_name(one.as_name()).as_ref(), Some(&one));
        // While it changes places with the old version.
        if let Some(aside) = sys::aside(one.as_name()) {
            assert!(aside.is_ours());
            assert_eq!(TempName::from_name(&aside), Some(one));
        }
        assert_eq!(TempName::from_name(&Name::from_disk("x").unwrap()), None);
    }

    proptest! {
        #[test]
        fn a_path_is_exactly_the_names_joined(names in prop::collection::vec(any::<String>(), 0..6)) {
            let names: Vec<Name> = names.iter().filter_map(|name| Name::from_remote(name).ok()).collect();
            let mut path = RelPath::root();
            for name in &names {
                let next = path.join(name);
                prop_assert_eq!(next.split(), Some((path, name.clone())));
                path = next;
            }
            prop_assert_eq!(path.names().collect::<Vec<_>>(), names);
            prop_assert!(!path.as_path().is_absolute());
            prop_assert!(path.as_path().components().all(|part| matches!(part, std::path::Component::Normal(_))));
        }

        /// However a name is written, small, in capitals or with its letters taken apart, it has
        /// one key; and names that differ in anything else have two.
        #[test]
        fn every_way_to_write_a_name_has_one_key(
            name in "[a-zA-Z0-9\u{c0}-\u{24f}\u{386}-\u{3ce}\u{410}-\u{44f}\u{1f00}-\u{1f15} ]{1,40}",
            other in "[a-z0-9]{1,3}",
        ) {
            // Only letters that are a pair: `ſ` and `ı` have a capital that is another letter's.
            let paired = |letter: char| {
                let swapped = if letter.is_lowercase() {
                    letter.to_uppercase().collect::<Vec<_>>()
                } else {
                    letter.to_lowercase().collect()
                };
                let back = |letter: char| if letter.is_lowercase() {
                    letter.to_uppercase().collect::<Vec<_>>()
                } else {
                    letter.to_lowercase().collect()
                };
                match swapped[..] {
                    [single] if back(single) == [letter] => single,
                    _ => letter,
                }
            };
            let swapped: String = name.chars().map(paired).collect();
            let apart = icu_normalizer::DecomposingNormalizerBorrowed::new_nfd();
            let (Ok(first), Ok(swapped), Ok(apart)) = (
                Name::from_disk(&name),
                Name::from_disk(&swapped),
                Name::from_disk(&*apart.normalize(&name)),
            ) else {
                return Ok(());
            };
            let key = first.clash_key().unwrap();
            prop_assert_eq!(swapped.clash_key().unwrap(), key.clone());
            prop_assert_eq!(apart.clash_key().unwrap(), key.clone());
            if let Ok(longer) = Name::from_disk(format!("{name}{other}")) {
                prop_assert_ne!(longer.clash_key().unwrap(), key);
            }
        }
    }
}
