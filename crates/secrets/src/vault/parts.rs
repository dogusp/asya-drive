//! One sign-in in several entries, for a store that takes only short ones (Windows: 2,560 bytes).
//!
//! An account has a **head**. It holds the text itself if that fits, and otherwise says which parts do. Parts are never
//! written over: new ones get a new name, then the head is replaced, which is one step, and then the old ones are
//! deleted. So whenever this stops, the head leads to one whole text, the old or the new. What it left behind is deleted
//! with the next change.

use secrecy::{ExposeSecret as _, SecretString};
use zeroize::Zeroizing;

use crate::{AccountKey, Error, ItemLabel};

/// The longest entry Windows takes, in bytes.
pub(super) const ENTRY_MAX: usize = 2560;

/// How many parts there may be: far more than any sign-in needs, so a head that says more is none of ours.
const PARTS_MAX: usize = 64;

/// The first line of a head that has the text after it.
const WHOLE: &str = "1";
/// The first line of a head that names parts.
const PARTS: &str = "2";

/// The store's entries, each written, read or deleted in one step.
pub(super) trait Entries {
    fn get(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error>;
    fn put(&self, name: &str, label: &ItemLabel, content: &[u8]) -> Result<(), Error>;
    /// Deletes one; that it is not there is no error.
    fn remove(&self, name: &str) -> Result<(), Error>;
    /// The names that begin with `beginning`.
    fn names(&self, beginning: &str) -> Result<Vec<String>, Error>;
}

/// How all entries of an account begin. Windows takes `A` and `a` for the same, which are two accounts to us.
fn beginning(account: &AccountKey) -> String {
    let mut name = "io.github.dogusp.AsyaDrive/".to_owned();
    for letter in account.as_str().chars() {
        if letter.is_ascii_uppercase() {
            name.push('%');
        }
        name.push(letter.to_ascii_lowercase());
    }
    name.push('/');
    name
}

fn head(account: &AccountKey) -> String {
    beginning(account) + "sign-in"
}

fn part(account: &AccountKey, set: &str, number: usize) -> String {
    format!("{}{set}.{number}", beginning(account))
}

pub(super) fn read(
    entries: &impl Entries,
    account: &AccountKey,
) -> Result<Option<SecretString>, Error> {
    let Some(content) = entries.get(&head(account))? else {
        return Ok(None);
    };
    let content = str::from_utf8(&content).map_err(|_| Error::UnknownForm)?;
    let (form, rest) = content.split_once('\n').ok_or(Error::UnknownForm)?;
    if form == WHOLE {
        return Ok(Some(SecretString::from(rest)));
    }
    let lines: Vec<&str> = rest.split('\n').collect();
    let (PARTS, [set, count, length]) = (form, &lines[..]) else {
        return Err(Error::UnknownForm);
    };
    let count = count.parse().map_err(|_| Error::UnknownForm)?;
    let length: usize = length.parse().map_err(|_| Error::UnknownForm)?;
    if count > PARTS_MAX || length > PARTS_MAX * ENTRY_MAX {
        return Err(Error::UnknownForm);
    }
    let mut text = Zeroizing::new(Vec::with_capacity(length));
    for number in 0..count {
        let part = entries.get(&part(account, set, number))?;
        let part = part.ok_or(Error::UnknownForm)?;
        if part.len() > length - text.len() {
            return Err(Error::UnknownForm);
        }
        text.extend_from_slice(&part);
    }
    if text.len() != length {
        return Err(Error::UnknownForm);
    }
    let text = str::from_utf8(&text).map_err(|_| Error::UnknownForm)?;
    Ok(Some(SecretString::from(text)))
}

pub(super) fn write(
    entries: &impl Entries,
    account: &AccountKey,
    label: &ItemLabel,
    text: &SecretString,
) -> Result<(), Error> {
    let text = text.expose_secret();
    let whole = Zeroizing::new([WHOLE, text].join("\n"));
    if whole.len() <= ENTRY_MAX {
        entries.put(&head(account), label, whole.as_bytes())?;
        clean(entries, account, None);
        return Ok(());
    }
    let parts: Vec<&[u8]> = text.as_bytes().chunks(ENTRY_MAX).collect();
    if parts.len() > PARTS_MAX {
        return Err(Error::Unstorable);
    }
    let mut set = [0; 8];
    getrandom::fill(&mut set).map_err(|_| Error::Protocol("the system gives no random numbers"))?;
    let set = format!("{:016x}", u64::from_ne_bytes(set));
    let written = parts
        .iter()
        .enumerate()
        .try_for_each(|(number, content)| entries.put(&part(account, &set, number), label, content))
        .and_then(|()| {
            let leads = format!("{PARTS}\n{set}\n{}\n{}", parts.len(), text.len());
            entries.put(&head(account), label, leads.as_bytes())
        });
    // Without a new head the new parts are what is left over, which the next change deletes: whether the head was
    // written after all is not known here.
    written?;
    clean(entries, account, Some(&set));
    Ok(())
}

/// Deletes every part but those of the set in use. What cannot be deleted now is with the next change.
fn clean(entries: &impl Entries, account: &AccountKey, used: Option<&str>) {
    let used = used.map(|set| format!("{}{set}.", beginning(account)));
    let done = entries.names(&beginning(account)).and_then(|names| {
        let mut old = names.into_iter().filter(|name| {
            *name != head(account) && !used.as_ref().is_some_and(|used| name.starts_with(used))
        });
        old.try_for_each(|name| entries.remove(&name))
    });
    if let Err(error) = done {
        tracing::warn!(%error, "an old part of a sign-in could not be deleted yet");
    }
}

/// Deletes everything of an account; 1 when there was anything.
pub(super) fn delete(entries: &impl Entries, account: &AccountKey) -> Result<usize, Error> {
    let names = entries.names(&beginning(account))?;
    // The head first: half of a sign-in is then none, and not a broken one. The parts are found without it.
    entries.remove(&head(account))?;
    for name in &names {
        entries.remove(name)?;
    }
    Ok(usize::from(!names.is_empty()))
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, collections::BTreeMap};

    use super::*;

    /// Entries that stop working after some changes, as a program that is ended does.
    #[derive(Default)]
    struct Fake {
        entries: RefCell<BTreeMap<String, Vec<u8>>>,
        /// How many changes are still made; `None`: all.
        left: RefCell<Option<usize>>,
    }

    impl Fake {
        fn change(&self) -> Result<(), Error> {
            match &mut *self.left.borrow_mut() {
                None => Ok(()),
                Some(0) => Err(Error::TimedOut),
                Some(left) => {
                    *left -= 1;
                    Ok(())
                }
            }
        }

        fn names(&self) -> Vec<String> {
            self.entries.borrow().keys().cloned().collect()
        }
    }

    impl Entries for Fake {
        fn get(&self, name: &str) -> Result<Option<Zeroizing<Vec<u8>>>, Error> {
            Ok(self.entries.borrow().get(name).cloned().map(Zeroizing::new))
        }

        fn put(&self, name: &str, _: &ItemLabel, content: &[u8]) -> Result<(), Error> {
            assert!(content.len() <= ENTRY_MAX);
            self.change()?;
            self.entries
                .borrow_mut()
                .insert(name.to_owned(), content.to_vec());
            Ok(())
        }

        fn remove(&self, name: &str) -> Result<(), Error> {
            self.change()?;
            self.entries.borrow_mut().remove(name);
            Ok(())
        }

        fn names(&self, beginning: &str) -> Result<Vec<String>, Error> {
            let names = Self::names(self).into_iter();
            Ok(names.filter(|name| name.starts_with(beginning)).collect())
        }
    }

    fn key(name: &str) -> AccountKey {
        AccountKey::new(name).unwrap()
    }

    fn label() -> ItemLabel {
        ItemLabel::sign_in("OneDrive", "ada@example.com")
    }

    fn put(entries: &Fake, account: &str, text: &str) -> Result<(), Error> {
        write(entries, &key(account), &label(), &SecretString::from(text))
    }

    fn get(entries: &Fake, account: &str) -> Option<String> {
        let text = read(entries, &key(account)).unwrap();
        text.map(|text| text.expose_secret().to_owned())
    }

    /// Texts of every length around the limits, with letters of more than one byte cut in two.
    #[test]
    fn a_text_of_any_length_comes_back() {
        let entries = Fake::default();
        for length in [0, 1, 1278, 1279, 1280, 1281, 2560, 2561, 9000] {
            let text = "ü".repeat(length);
            put(&entries, "a", &text).unwrap();
            assert_eq!(get(&entries, "a").as_deref(), Some(&*text), "{length}");
            let parts = if text.len() + 2 <= ENTRY_MAX {
                0
            } else {
                text.len().div_ceil(ENTRY_MAX)
            };
            assert_eq!(Fake::names(&entries).len(), 1 + parts, "{length}");
        }
        let long = "x".repeat(PARTS_MAX * ENTRY_MAX + 1);
        assert!(matches!(put(&entries, "a", &long), Err(Error::Unstorable)));
        assert_eq!(get(&entries, "a").unwrap().len(), 18_000);
    }

    #[test]
    fn accounts_are_kept_apart() {
        let entries = Fake::default();
        let all = ["a", "A", "a.b", "a:b", "ab"];
        for name in all {
            put(&entries, name, &name.repeat(3000)).unwrap();
        }
        let names = Fake::names(&entries);
        let mut lower: Vec<_> = names.iter().map(|name| name.to_lowercase()).collect();
        lower.sort();
        lower.dedup();
        assert_eq!(lower.len(), names.len());
        assert_eq!(delete(&entries, &key("a")).unwrap(), 1);
        assert_eq!(delete(&entries, &key("a")).unwrap(), 0);
        assert_eq!(get(&entries, "a"), None);
        for name in &all[1..] {
            assert_eq!(get(&entries, name), Some(name.repeat(3000)));
        }
    }

    /// Stopped after every single step, a change has happened whole or not at all, and the next one leaves nothing
    /// over.
    #[test]
    fn a_change_that_stops_halfway_leaves_one_whole_text() {
        let texts = ["short", &"b".repeat(4000), &"c".repeat(6000)];
        for old in texts {
            for new in texts {
                for steps in 0.. {
                    let entries = Fake::default();
                    put(&entries, "a", old).unwrap();
                    *entries.left.borrow_mut() = Some(steps);
                    let done = put(&entries, "a", new);
                    let ended = *entries.left.borrow() != Some(0);
                    *entries.left.borrow_mut() = None;
                    let there = get(&entries, "a").unwrap();
                    assert!(there == old || there == new, "{steps}");
                    if done.is_ok() {
                        assert_eq!(there, new);
                    }
                    put(&entries, "a", "at last").unwrap();
                    assert_eq!(Fake::names(&entries).len(), 1);
                    if ended {
                        break;
                    }
                }
            }
        }
    }

    #[test]
    fn a_deletion_that_stops_halfway_goes_on_the_next_time() {
        for steps in 0..4 {
            let entries = Fake::default();
            put(&entries, "a", &"b".repeat(6000)).unwrap();
            *entries.left.borrow_mut() = Some(steps);
            assert!(delete(&entries, &key("a")).is_err());
            *entries.left.borrow_mut() = None;
            let whole = (steps == 0).then(|| "b".repeat(6000));
            assert_eq!(get(&entries, "a"), whole);
            assert_eq!(delete(&entries, &key("a")).unwrap(), 1);
            assert_eq!(Fake::names(&entries), Vec::<String>::new());
        }
    }

    #[test]
    fn a_head_that_is_not_ours_is_said_to_be_unknown() {
        for content in [
            &b""[..],
            b"1",
            b"3\nabc",
            b"2\nset",
            b"2\nset\n1\n5",
            b"2\nset\n-1\n5",
            b"2\nset\n99999999\n5",
            b"2\nset\n0\n99999999999",
            b"2\nset\n0\n1",
            b"2\nset\n1\n5\nmore",
            b"1\xff",
        ] {
            let entries = Fake::default();
            let mut all = entries.entries.borrow_mut();
            all.insert(head(&key("a")), content.to_vec());
            all.insert(part(&key("a"), "other", 0), b"x".to_vec());
            drop(all);
            let read = read(&entries, &key("a"));
            assert!(matches!(read, Err(Error::UnknownForm)), "{content:?}");
        }
    }
}
