//! Names here for files whose name another item of their folder has too (ARCHITECTURE §6, "Several files of one name").
//!
//! Google Drive's folders can hold several items of one name, a folder here only one. The planner is shown the drive as if
//! each of these files had a name of its own there, so nothing in it has to know of this, and what is sent to the drive
//! has the drive's name again ([`Given::name_there`]).

use std::collections::{HashMap, HashSet};

use asya_drive_state::{GivenName, ItemId};
use asya_drive_sync::{
    Base, BaseItem, Existence, NameRules, RemoteId, RemoteItem, RemoteKind, Side, conflict_name_of,
};

use crate::convert;

/// The name a file has here, and the drive's it was made from.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Names {
    here: String,
    there: String,
}

/// The files that have another name here than on the drive.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Given(HashMap<RemoteId, Names>);

impl Given {
    /// Those that were written down.
    pub(crate) fn kept(names: Vec<GivenName>) -> Self {
        let names = names.into_iter().map(|name| {
            let GivenName { id, here, there } = name;
            (convert::remote_id(&id), Names { here, there })
        });
        Self(names.collect())
    }

    /// The same to be written down.
    pub(crate) fn to_keep(&self) -> Vec<GivenName> {
        let name = |(id, names): (&RemoteId, &Names)| {
            Some(GivenName {
                id: ItemId::new(id.as_str()).ok()?,
                here: names.here.clone(),
                there: names.there.clone(),
            })
        };
        self.0.iter().filter_map(name).collect()
    }

    /// What the drive is to call `id` when it is to be called `name` here: a name of ours never goes there.
    pub(crate) fn name_there<'a>(&'a self, id: &RemoteId, name: &'a str) -> &'a str {
        match self.0.get(id) {
            Some(names) if names.here == name => &names.there,
            _ => name,
        }
    }

    /// What `id` is called on the drive when it is to have a conflict name of its name here: that of its name there. A
    /// number is nothing the drive should learn.
    pub(crate) fn conflict_name_there(&self, id: &RemoteId, name: &str) -> Option<String> {
        let names = self.0.get(id)?;
        conflict_name_of(name, &names.here, &names.there)
    }

    /// What `item`, as the planner is shown it, is called here, when that is not the `name` it has on the drive.
    pub(crate) fn here_of<'a>(&'a self, item: &RemoteItem, name: &str) -> Option<&'a str> {
        let names = self.0.get(&item.id)?;
        (names.here == item.name && names.there == name).then_some(&*names.here)
    }

    /// `item` as the planner is shown it.
    pub(crate) fn as_shown(&self, mut item: RemoteItem) -> RemoteItem {
        if let Some(names) = self.0.get(&item.id)
            && names.there == item.name
        {
            item.name.clone_from(&names.here);
        }
        item
    }
}

/// The names that are taken, each by its folder and its key.
struct Taken<'a> {
    rules: &'a dyn NameRules,
    names: HashSet<(RemoteId, String)>,
}

impl Taken<'_> {
    /// Takes `name` in `folder`, unless another item has it.
    fn take(&mut self, folder: &RemoteId, name: &str) -> bool {
        let key = self.rules.clash_key(name);
        self.names.insert((folder.clone(), key))
    }
}

/// Gives each file of `items` that shares its name with another item of its folder a name of its own, and writes that into
/// `items`. `before` is what was given so far, and `is_kept` says of a file that is not there now that its name is to be
/// remembered, as it may come back.
///
/// In this order the names are taken:
///
/// 1. folders: they always keep theirs;
/// 2. files that were synced here under their own name;
/// 3. files that were given a name, as long as the drive's is the one it was made from;
/// 4. files that are not there now and whose given name is remembered, and folders that are not synced: nobody new is to
///    have a name that has to be given back when these come;
/// 5. the others under their own name, the lowest id first: an id never changes, so every computer that begins with these
///    files chooses the same;
/// 6. what is left, in the same order, with the first number that is free.
///
/// So no file here is renamed because another one came or went, but for a folder that needs its name.
#[allow(
    clippy::too_many_lines,
    reason = "the names in their order, one after another"
)]
pub(crate) fn give(
    items: &mut [RemoteItem],
    top: &RemoteId,
    base: &Base,
    before: &Given,
    is_kept: &HashSet<RemoteId>,
    rules: &dyn NameRules,
) -> Given {
    let mut given = Given::default();
    let mut taken = Taken {
        rules,
        names: HashSet::new(),
    };
    let based = |id: &RemoteId| -> Option<&BaseItem> {
        let items = base.items();
        let found = items.binary_search_by(|item| item.id.cmp(id));
        found.ok().map(|found| &items[found])
    };
    let (mut files, mut others) = (Vec::new(), Vec::new());
    let mut kept_free: Vec<(RemoteId, String)> = Vec::new();
    for (index, item) in items.iter_mut().enumerate() {
        let known = before.0.get(&item.id);
        let is_there = match item.existence {
            Existence::Present | Existence::Unlisted | Existence::Waiting => true,
            Existence::Deleted | Existence::NotFound | Existence::Lost => false,
        };
        let Some(folder) = item.parent.as_ref().filter(|_| is_there) else {
            if let Some(names) = known
                && names.there == item.name
            {
                // What the base has is still here under that name.
                if is_kept.contains(&item.id) || based(&item.id).is_some() {
                    given.0.insert(item.id.clone(), names.clone());
                    let folder = item.parent.clone();
                    kept_free.extend(folder.map(|folder| (folder, names.here.clone())));
                }
                item.name.clone_from(&names.here);
            }
            continue;
        };
        match item.kind {
            RemoteKind::Folder if item.excluded => {
                kept_free.push((folder.clone(), item.name.clone()));
            }
            RemoteKind::Folder => {
                taken.take(folder, &item.name);
            }
            RemoteKind::File => files.push(index),
            RemoteKind::Other => others.push(index),
        }
    }
    // One that may be gone takes no name from one that is there.
    let in_order = |a: &usize, b: &usize| {
        let key = |index: usize| {
            (
                items[index].existence != Existence::Present,
                &items[index].id,
            )
        };
        key(*a).cmp(&key(*b))
    };
    files.sort_by(in_order);
    others.sort_by(in_order);

    files.retain(|index| {
        let item = &items[*index];
        let is_synced = based(&item.id).is_some_and(|base| {
            base.name == item.name && Some(&base.parent) == item.parent.as_ref()
        });
        !(is_synced
            && item
                .parent
                .as_ref()
                .is_some_and(|folder| taken.take(folder, &item.name)))
    });
    files.retain(|index| {
        let item = &mut items[*index];
        let (Some(names), Some(folder)) = (before.0.get(&item.id), &item.parent) else {
            return true;
        };
        let has_moment = based(&item.id)
            .and_then(|base| base.interim.as_ref())
            .is_some_and(|interim| interim.side == Side::Remote && interim.name == item.name);
        if has_moment {
            // It has a name of ours for a moment there, and gets its own again after that.
            taken.take(folder, &item.name);
            given.0.insert(item.id.clone(), names.clone());
            return false;
        }
        if names.there != item.name || !taken.take(folder, &names.here) {
            return true;
        }
        item.name.clone_from(&names.here);
        given.0.insert(item.id.clone(), names.clone());
        false
    });
    for (folder, name) in &kept_free {
        taken.take(folder, name);
    }
    // What does not come here needs no name; the planner only must not take it for another's.
    for index in &others {
        let item = &items[*index];
        if item.parent.is_none() {
            continue;
        }
        files.push(*index);
    }
    files.retain(|index| {
        let item = &items[*index];
        // Of one that cannot be here at all that is told, not that there are two.
        let is_possible = rules.fits_here(&item.name, item.parent.as_ref() == Some(top));
        let folder = item.parent.as_ref().filter(|_| is_possible);
        folder.is_some_and(|folder| !taken.take(folder, &item.name))
    });
    let mut next: HashMap<(RemoteId, String), u32> = HashMap::new();
    for index in files {
        let item = &mut items[index];
        let Some(folder) = item.parent.clone() else {
            continue;
        };
        let key = rules.clash_key(&item.name);
        let number = next.entry((folder.clone(), key)).or_insert(2);
        let here = loop {
            let here = convert::numbered(&item.name, *number);
            *number = number.saturating_add(1);
            if taken.take(&folder, &here) {
                break Some(here);
            }
            if *number == u32::MAX {
                break None;
            }
        };
        let Some(here) = here else {
            // The planner tells that two have the name.
            continue;
        };
        let there = std::mem::replace(&mut item.name, here.clone());
        if item.kind == RemoteKind::File {
            given.0.insert(item.id.clone(), Names { here, there });
        }
    }
    given
}

#[cfg(test)]
mod tests {
    use asya_drive_sync::{Binding, Identity, LocalFacts, Timestamp};
    use proptest::prelude::*;

    use super::*;

    /// As on Linux, or as on a disk that takes names for one that differ in capitals.
    struct Plain {
        ignores_case: bool,
    }

    impl NameRules for Plain {
        fn fits_there(&self, _: &[u8], _: bool, _: bool) -> bool {
            true
        }

        fn fits_here(&self, name: &str, _: bool) -> bool {
            !name.is_empty() && !name.contains('/')
        }

        fn clash_key(&self, name: &str) -> String {
            if self.ignores_case {
                name.to_lowercase()
            } else {
                name.to_owned()
            }
        }

        fn names_repeat(&self) -> bool {
            true
        }
    }

    const LINUX: Plain = Plain {
        ignores_case: false,
    };

    fn item(id: &str, name: &str) -> RemoteItem {
        RemoteItem {
            id: RemoteId::new(id),
            parent: Some(RemoteId::new("top")),
            name: name.to_owned(),
            kind: RemoteKind::File,
            size: Some(1),
            hash: None,
            etag: None,
            ctag: None,
            existence: Existence::Present,
            excluded: false,
            skipped: false,
            link: false,
            pinned: false,
        }
    }

    fn folder(id: &str, name: &str) -> RemoteItem {
        RemoteItem {
            kind: RemoteKind::Folder,
            ..item(id, name)
        }
    }

    fn who(inode: u64) -> Identity {
        Identity {
            fs_id: 1,
            inode,
            birth: None,
        }
    }

    /// A base with these files, by id and name.
    fn base(files: &[(&str, &str)]) -> Base {
        let known = |(at, (id, name)): (usize, &(&str, &str))| BaseItem {
            id: RemoteId::new(id),
            parent: RemoteId::new("top"),
            name: (*name).to_owned(),
            kind: asya_drive_sync::Kind::File,
            size: Some(1),
            hash: None,
            etag: None,
            ctag: None,
            local: LocalFacts {
                identity: who(at as u64 + 2),
                size: 1,
                mtime: Timestamp { sec: 1, nsec: 0 },
            },
            local_hash: None,
            online: None,
            altered: false,
            interim: None,
            removing: None,
        };
        let binding = Binding {
            remote_root: RemoteId::new("top"),
            local_root: who(1),
        };
        Base::new(binding, files.iter().enumerate().map(known).collect()).unwrap()
    }

    fn names(
        items: &[RemoteItem],
        synced: &[(&str, &str)],
        before: &Given,
        rules: &Plain,
    ) -> (Vec<(String, String)>, Given) {
        let (mut items, top) = (items.to_vec(), RemoteId::new("top"));
        let given = give(
            &mut items,
            &top,
            &base(synced),
            before,
            &HashSet::new(),
            rules,
        );
        let mut names: Vec<_> = items
            .into_iter()
            .map(|item| (item.id.as_str().to_owned(), item.name))
            .collect();
        names.sort();
        (names, given)
    }

    fn pairs(names: &[(&str, &str)]) -> Vec<(String, String)> {
        let own = |(id, name): &(&str, &str)| ((*id).to_owned(), (*name).to_owned());
        names.iter().map(own).collect()
    }

    #[test]
    fn the_lowest_id_has_the_plain_name_and_no_number_is_another_ones_name() {
        let items = [
            item("c", "a.txt"),
            item("b", "a.txt"),
            item("d", "a (2).txt"),
            item("a", "a.txt"),
        ];
        let expected = pairs(&[
            ("a", "a.txt"),
            ("b", "a (3).txt"),
            ("c", "a (4).txt"),
            ("d", "a (2).txt"),
        ]);
        let (found, given) = names(&items, &[], &Given::default(), &LINUX);
        assert_eq!(found, expected);
        // What goes there has the drive's name, and what the user calls it goes as it is.
        let b = RemoteId::new("b");
        assert_eq!(given.name_there(&b, "a (3).txt"), "a.txt");
        assert_eq!(given.name_there(&b, "plan.txt"), "plan.txt");
        assert_eq!(
            given.name_there(&RemoteId::new("d"), "a (2).txt"),
            "a (2).txt"
        );
        assert_eq!(Given::kept(given.to_keep()), given);
    }

    #[test]
    fn names_the_disk_takes_for_one_are_numbered_too() {
        let items = [
            item("a", "a.txt"),
            item("b", "A.txt"),
            item("c", "A (2).TXT"),
        ];
        let rules = Plain { ignores_case: true };
        let (found, _) = names(&items, &[], &Given::default(), &rules);
        let expected = [("a", "a.txt"), ("b", "A (3).txt"), ("c", "A (2).TXT")];
        assert_eq!(found, pairs(&expected));
        let (found, given) = names(&items, &[], &Given::default(), &LINUX);
        assert_eq!(found[1].1, "A.txt");
        assert_eq!(given, Given::default());
    }

    #[test]
    fn a_file_keeps_its_name_here_whoever_comes_or_goes() {
        let two = [item("b", "a.txt"), item("c", "a.txt")];
        let (_, given) = names(&two, &[], &Given::default(), &LINUX);
        let synced = [("b", "a.txt"), ("c", "a (2).txt")];
        // One with a lower id comes, and one that is really called like the numbered one.
        let more = [&two[..], &[item("a", "a.txt"), item("d", "a (2).txt")]].concat();
        let (found, _) = names(&more, &synced, &given, &LINUX);
        let expected = [
            ("a", "a (3).txt"),
            ("b", "a.txt"),
            ("c", "a (2).txt"),
            ("d", "a (2) (2).txt"),
        ];
        assert_eq!(found, pairs(&expected));
        // The one with the plain name goes: the other is not renamed.
        let (found, given) = names(&two[1..], &synced[1..], &given, &LINUX);
        assert_eq!(found, pairs(&[("c", "a (2).txt")]));
        // Another name on the drive is its name here.
        let (found, now) = names(&[item("c", "b.txt")], &synced[1..], &given, &LINUX);
        assert_eq!(found, pairs(&[("c", "b.txt")]));
        assert_eq!(now, Given::default());
        // The user gave it the plain name here: that is the drive's, so it is called so from now on.
        let (found, now) = names(&two[1..], &[("c", "a.txt")], &given, &LINUX);
        assert_eq!(found, pairs(&[("c", "a.txt")]));
        assert_eq!(now, Given::default());
    }

    #[test]
    fn folders_keep_their_names_and_two_of_them_are_left_to_the_planner() {
        let items = [
            item("a", "x"),
            folder("b", "x"),
            folder("c", "x"),
            item("d", "/"),
            item("e", "/"),
        ];
        let (found, given) = names(&items, &[("a", "x")], &Given::default(), &LINUX);
        let expected = [
            ("a", "x (2)"),
            ("b", "x"),
            ("c", "x"),
            ("d", "/"),
            ("e", "/"),
        ];
        assert_eq!(found, pairs(&expected));
        assert_eq!(given.0.len(), 1);
    }

    #[test]
    fn a_name_is_remembered_only_for_what_may_come_back() {
        let (_, given) = names(
            &[item("a", "x"), item("b", "x")],
            &[],
            &Given::default(),
            &LINUX,
        );
        let gone = RemoteItem {
            existence: Existence::Deleted,
            ..item("b", "x")
        };
        let top = RemoteId::new("top");
        for is_ours in [false, true] {
            let kept: HashSet<_> = is_ours.then(|| RemoteId::new("b")).into_iter().collect();
            let mut items = [gone.clone()];
            let now = give(&mut items, &top, &base(&[]), &given, &kept, &LINUX);
            assert_eq!(items[0].name, "x (2)");
            assert_eq!(now.0.len(), usize::from(is_ours));
        }
    }

    /// Its number is not given to somebody new, or one of the two would have to get another name when it is back.
    #[test]
    fn a_remembered_name_is_nobody_elses() {
        let two = [item("a", "x"), item("b", "x")];
        let (_, given) = names(&two, &[], &Given::default(), &LINUX);
        let gone = RemoteItem {
            existence: Existence::Deleted,
            ..item("b", "x")
        };
        let top = RemoteId::new("top");
        let kept: HashSet<_> = [RemoteId::new("b")].into_iter().collect();
        // It is in our trash, or still here because its deletion waits.
        for (kept, synced) in [
            (kept, base(&[("a", "x")])),
            (HashSet::new(), base(&[("a", "x"), ("b", "x (2)")])),
        ] {
            let mut items = [item("a", "x"), gone.clone(), item("c", "x")];
            let given = give(&mut items, &top, &synced, &given, &kept, &LINUX);
            let found: Vec<_> = items.iter().map(|item| &*item.name).collect();
            assert_eq!(found, ["x", "x (2)", "x (3)"]);
            // It comes back, and all three stay as they are called.
            let all = [item("a", "x"), item("b", "x"), item("c", "x")];
            let (found, _) = names(&all, &[("a", "x"), ("c", "x (3)")], &given, &LINUX);
            assert_eq!(found, pairs(&[("a", "x"), ("b", "x (2)"), ("c", "x (3)")]));
        }
    }

    /// Nothing of it is here. Only once it is synced the file has to give way.
    #[test]
    fn a_folder_that_is_not_synced_takes_no_synced_files_name() {
        let left_out = RemoteItem {
            excluded: true,
            ..folder("f", "x")
        };
        let items = [item("a", "x"), left_out, item("b", "y")];
        let (found, given) = names(&items, &[("a", "x")], &Given::default(), &LINUX);
        assert_eq!(found, pairs(&[("a", "x"), ("b", "y"), ("f", "x")]));
        assert_eq!(given, Given::default());
        // One that is new gets a name at once that it can keep.
        let (found, _) = names(&items, &[], &Given::default(), &LINUX);
        assert_eq!(found[0].1, "x (2)");
    }

    proptest! {
        /// Whatever there is and was, no two files have one name here, the order of the list says nothing, nothing
        /// changes by itself afterwards, and the drive's name is never forgotten.
        #[test]
        fn every_file_has_a_name_of_its_own_that_stays(
            all in prop::collection::btree_map(
                "[a-h]", prop::sample::select(vec!["x", "X", "x (2)", "x (3)", "x (2) (2)", "y"]), 1..8,
            ),
            later in prop::collection::btree_map("[i-p]", prop::sample::select(vec!["x", "x (2)"]), 0..4),
            turn in 0_usize..8,
            ignores_case in any::<bool>(),
        ) {
            let rules = Plain { ignores_case };
            let there: HashMap<&str, &str> = all.iter().chain(&later)
                .map(|(id, name)| (id.as_str(), *name)).collect();
            let mut items: Vec<_> = all.iter().map(|(id, name)| item(id, name)).collect();
            let (found, given) = names(&items, &[], &Given::default(), &rules);
            let count = items.len();
            items.rotate_left(turn % count);
            prop_assert_eq!(&names(&items, &[], &Given::default(), &rules).0, &found);
            let synced: Vec<_> = found.iter().map(|(id, name)| (id.as_str(), name.as_str())).collect();
            items.extend(later.iter().map(|(id, name)| item(id, name)));
            let (now, given) = names(&items, &synced, &given, &rules);
            prop_assert_eq!(&now[..found.len()], &found[..]);
            let keys: HashSet<_> = now.iter().map(|(_, name)| rules.clash_key(name)).collect();
            prop_assert_eq!(keys.len(), now.len());
            for (id, name) in &now {
                prop_assert_eq!(given.name_there(&RemoteId::new(id), name), there[id.as_str()]);
            }
        }
    }
}
