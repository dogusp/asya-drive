//! What the planner has to know about names (ARCHITECTURE §6, "Names one side cannot hold"), and
//! the names it makes itself.

use std::{cell::RefCell, collections::HashMap};

use crate::input::{LocalTree, NONE};

/// The most bytes a name may have on Linux (`NAME_MAX`).
const MAX_NAME: usize = 255;

/// The rules for names, which belong to the two sides: the provider's `check_name`
/// (`crates/onedrive`), and `new_name` and `clash_key` of `crates/local`. The engine puts them
/// together; the planner only asks.
pub trait NameRules {
    /// Whether the provider can hold this local name; `at_top` directly in the remote folder this
    /// root syncs, which may be the top of a library, where more names are forbidden
    /// (`check_name_at_library_root`).
    fn fits_there(&self, name: &[u8], folder: bool, at_top: bool) -> bool;

    /// Whether the sync folder can hold this remote name; `at_top` directly in the sync folder,
    /// where the system keeps some names for itself. Names of our own temporary files do not fit.
    fn fits_here(&self, name: &str, at_top: bool) -> bool;

    /// The key two names share when the provider may take them for one: names that differ only in
    /// upper and lower case, or in how a letter is composed. Names the disk takes for one
    /// ([`here_key`](Self::here_key)) share it too, whatever the provider does.
    fn clash_key(&self, name: &str) -> String;

    /// The key two names share when the disk takes them for one, so that only one of them can be in a
    /// folder here: on Windows names that differ only in upper and lower case, on macOS those and the ones
    /// that differ in how a letter is composed. `None` where a name is only ever itself.
    fn here_key(&self, name: &str) -> Option<String> {
        let _ = name;
        None
    }

    /// Whether a folder of the provider can hold several items of one name, as Google Drive's can.
    /// No disk can. The engine gives files names of their own before it asks for a plan; of what still shares a name, as
    /// folders do, nobody may choose for the user: none is synced, unless it was before
    /// ([`Reason::SameName`](crate::Reason::SameName)). Names are one when they share a
    /// [`clash_key`](Self::clash_key).
    fn names_repeat(&self) -> bool {
        false
    }

    /// Whether a link file ([`RemoteItem::link`](crate::RemoteItem::link)) can have this local name.
    /// A renaming to any other is not passed on.
    fn fits_link(&self, name: &[u8]) -> bool {
        let _ = name;
        true
    }
}

/// What two names share that cannot both be in one folder here: the name itself, or its
/// [`here_key`](NameRules::here_key).
pub(crate) fn key_here(rules: &dyn NameRules, name: &[u8]) -> Vec<u8> {
    std::str::from_utf8(name)
        .ok()
        .and_then(|name| rules.here_key(name))
        .map_or_else(|| name.to_vec(), String::into_bytes)
}

/// Who has a name in a folder here. Where the disk takes several names for one, it is had by an entry with any of them.
#[derive(Default)]
pub(crate) struct NamesHere {
    /// For a folder here, its entries by the key of their name ([`key_here`]), once somebody asked.
    folders: RefCell<HashMap<u32, ByKey>>,
}

type ByKey = HashMap<Vec<u8>, Vec<u32>>;

impl NamesHere {
    /// The entries of `folder` that keep `name` from being given to another one.
    pub(crate) fn of(
        &self,
        local: &LocalTree,
        rules: &dyn NameRules,
        folder: u32,
        name: &[u8],
    ) -> Vec<u32> {
        let is_only_itself =
            std::str::from_utf8(name).is_ok_and(|name| rules.here_key(name).is_none());
        if is_only_itself {
            let found = local.named(folder, name);
            return if found == NONE {
                Vec::new()
            } else {
                vec![found]
            };
        }
        let mut folders = self.folders.borrow_mut();
        let entries = folders.entry(folder).or_insert_with(|| {
            let mut entries = ByKey::new();
            for entry in local.children(folder) {
                let key = key_here(rules, &local.item(*entry).name);
                entries.entry(key).or_default().push(*entry);
            }
            entries
        });
        entries
            .get(&key_here(rules, name))
            .cloned()
            .unwrap_or_default()
    }

    /// The entry that is at `name` in `folder`: the one with exactly this name before one the disk takes for it.
    pub(crate) fn at(
        &self,
        local: &LocalTree,
        rules: &dyn NameRules,
        folder: u32,
        name: &[u8],
    ) -> u32 {
        match local.named(folder, name) {
            NONE => self
                .of(local, rules, folder, name)
                .first()
                .copied()
                .unwrap_or(NONE),
            exact => exact,
        }
    }
}

/// `stem` cut so that `stem` and `rest` together have at most `most` bytes.
fn fit(stem: &str, rest: usize, most: usize) -> &str {
    let mut end = stem.len().min(most.saturating_sub(rest));
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    &stem[..end]
}

/// A name before its extension, and the extension with its dot. A folder has none; neither has a
/// name whose only dot comes first, or one whose last dot is followed by a space or by more than
/// 16 bytes.
fn split(name: &str, folder: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if !folder && dot > 0 && name.len() - dot <= 17 && !name[dot..].contains(' ') => {
            name.split_at(dot)
        }
        _ => (name, ""),
    }
}

/// `name` with ` (note)` before its extension: `Recipes (conflict, laptop, 2026-12-15).md`, cut to
/// what a name may have and to `most` bytes; `None` when nothing of the name itself would be left.
pub(crate) fn with_note(name: &str, note: &str, folder: bool, most: usize) -> Option<String> {
    let (stem, extension) = split(name, folder);
    let stem = fit(stem, note.len() + 3 + extension.len(), most.min(MAX_NAME));
    (!stem.is_empty()).then(|| format!("{stem} ({note}){extension}"))
}

/// Whether `name` is `wanted` with a note about a conflict, from whatever day and computer.
pub(crate) fn is_conflict_of(name: &str, wanted: &str, folder: bool) -> bool {
    let (stem, extension) = split(wanted, folder);
    name.strip_suffix(extension)
        .and_then(|name| name.strip_suffix(')'))
        .and_then(|name| name.rsplit_once(" (conflict, "))
        .is_some_and(|(found, _)| {
            found == stem || !found.is_empty() && found.len() > 100 && stem.starts_with(found)
        })
}

/// When `name` is a conflict name of the file `wanted`: the same one, made from `other`.
#[must_use]
pub fn conflict_name_of(name: &str, wanted: &str, other: &str) -> Option<String> {
    if !is_conflict_of(name, wanted, false) {
        return None;
    }
    let (_, extension) = split(wanted, false);
    let (_, note) = name
        .strip_suffix(extension)?
        .strip_suffix(')')?
        .rsplit_once(" (conflict, ")?;
    with_note(other, &format!("conflict, {note}"), false, MAX_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conflict_name_is_made_from_another_name() {
        let of = |name| conflict_name_of(name, "a (2).txt", "a.txt");
        let found = of("a (2) (conflict, my (old) laptop, 2026-12-15, 3).txt");
        let expected = "a (conflict, my (old) laptop, 2026-12-15, 3).txt";
        assert_eq!(found.as_deref(), Some(expected));
        assert!(is_conflict_of(expected, "a.txt", false));
        for other in ["a (2).txt", "a (3) (conflict, x).txt", "b.txt", "a.txt"] {
            assert_eq!(of(other), None, "{other}");
        }
    }

    fn noted(name: &str, folder: bool, most: usize) -> Option<String> {
        with_note(name, "conflict, laptop, 2026-12-15", folder, most)
    }

    #[test]
    fn notes_go_before_the_extension() {
        for (name, folder, expected) in [
            (
                "Recipes.md",
                false,
                "Recipes (conflict, laptop, 2026-12-15).md",
            ),
            ("v1.0", true, "v1.0 (conflict, laptop, 2026-12-15)"),
            (".bashrc", false, ".bashrc (conflict, laptop, 2026-12-15)"),
        ] {
            assert_eq!(noted(name, folder, 1000).as_deref(), Some(expected));
            assert!(is_conflict_of(expected, name, folder));
        }
        let name = format!("{}.txt", "字".repeat(83));
        let long = noted(&name, false, 1000).unwrap_or_default();
        assert!(long.len() <= MAX_NAME && long.ends_with("2026-12-15).txt"));
        assert!(is_conflict_of(&long, &name, false));
    }

    #[test]
    fn a_noted_name_is_cut_to_the_path_or_not_given() {
        assert_eq!(
            noted("Recipes.md", false, 36).as_deref(),
            Some("Re (conflict, laptop, 2026-12-15).md")
        );
        assert_eq!(noted("Recipes.md", false, 34), None);
    }

    #[test]
    fn other_names_are_no_conflict_names() {
        for (name, wanted) in [
            ("a.txt", "a.txt"),
            ("b (conflict, laptop, 2026-12-15).txt", "a.txt"),
            ("a (conflict, laptop, 2026-12-15).md", "a.txt"),
            ("a (copy).txt", "a.txt"),
        ] {
            assert!(!is_conflict_of(name, wanted, false), "{name}");
        }
    }
}
