//! What keeps these tests away from a real drive. The engine syncs a whole drive, so each test proves
//! first that the drive is there to be destroyed; [`TestDrive`] is that proof, and nothing changes a
//! drive without one.
//!
//! What a test drive is, is one rule for all live tests that write: `test_drive.rs` of `crates/onedrive`,
//! with the marker that is made by hand alone. It also refuses a file directly at the top: everything else
//! at the top is a folder, and is left out of syncing (`machine.rs`), so that the engine sees the run's
//! own folder and nothing else. Afterwards [`TestDrive::is_untouched`] compares all the rest with what it
//! was.
//!
//! **Excluding alone never deletes on the drive, and neither does failing to exclude.** The planner deletes
//! there only what is in the base (`Fate::DeleteRemote` comes from `Merge::fate` alone, for something that has a
//! base and is gone here), and the base has only what this computer synced:
//!
//! - What is left out is never synced, so it never gets a base. Were it in the base, it would go by
//!   `Merge::evict`, which takes away nothing but the copy here.
//! - When the exclusions cannot be stored, the engine is not started. If it ran without them all the
//!   same, a folder without a base is new: it is downloaded.
//! - A folder that appears later is left out before the engine can see it: the page that brings it and
//!   the exclusion are written under one lock of the database.
//! - What was left out beside the run's folder stays so for this computer. Only a folder of the run's own
//!   is ever let in again (`Machine::take_in`), and what went missing in it meanwhile is no deletion either.
//! - New files in a folder that leaves go up before it does. Beside the run's folder nothing is here that could.
//!
//! The limit of it: a folder that the user moved, on this computer, out of an excluded folder is not left
//! out any more, so a file deleted here inside it can go from the drive as well. That follows the user's
//! own deletion. These tests never have a folder of somebody else's on the disk, so it can't reach one.
//!
//! `an_excluded_folder_is_never_deleted_on_the_drive` in `both_ways.rs` holds the engine to it without an
//! account, and `left_out` in `scenarios.rs` with one.

use std::{cell::RefCell, collections::HashMap};

use asya_drive_state::{DeltaItem, DeltaLink, ItemId, ItemKind, PageLink, RemoteEntry};

use crate::{
    cloud::{Cloud, Kind, Live, Seen, ensure, told},
    test_drive::{self, Contents, Listed, MARKER},
};

/// More pages than such a drive can have.
const MOST_PAGES: usize = 100;

/// A drive that was proven to be a test drive.
pub(crate) struct TestDrive<C> {
    cloud: C,
    top: ItemId,
    marker: ItemId,
    before: Vec<Seen>,
}

impl<C: Cloud> TestDrive<C> {
    /// Reads the whole drive, and changes nothing. **An error means: this is no test drive.**
    pub(crate) async fn prove(cloud: C) -> Live<Self> {
        let before = RefCell::default();
        let (top, marker) = test_drive::prove(async || {
            let mut all = everything(&cloud).await?;
            let mut at_top = Vec::new();
            if let Some(top) = all.iter().find(|item| item.kind == Kind::Top) {
                at_top = cloud.children(&top.id).await?;
            }
            told_whose(&mut all, &at_top);
            let contents = Contents {
                all: all.iter().map(listed).collect(),
                at_top: at_top.iter().map(listed).collect(),
            };
            before.replace(all);
            Ok(contents)
        })
        .await?;
        let before = before.into_inner();
        let drive = Self {
            cloud,
            top,
            marker,
            before,
        };
        drive.still_is().await?;
        Ok(drive)
    }

    /// Asks for the marker itself: before each engine starts, and before anything is cleaned up.
    pub(crate) async fn still_is(&self) -> Live {
        let marker = self.cloud.look(&self.marker).await?;
        let is_there =
            marker.is_some_and(|marker| test_drive::is_marker(&listed(&marker), &self.top));
        ensure(is_there, || {
            format!("the folder \"{MARKER}\" is gone: the drive is left alone from here on")
        })
    }

    pub(crate) fn cloud(&self) -> &C {
        &self.cloud
    }

    pub(crate) fn top(&self) -> &ItemId {
        &self.top
    }

    /// Whether everything outside the folder `ours` is as it was.
    pub(crate) async fn is_untouched(&self, ours: &ItemId) -> Live {
        let now = everything(&self.cloud).await?;
        let (before, now) = (outside(&self.before, ours), outside(&now, ours));
        let changed = before
            .iter()
            .filter(|(id, item)| now.get(*id) != Some(*item));
        let new = now.keys().filter(|id| !before.contains_key(*id));
        let (changed, new) = (changed.count(), new.count());
        ensure(changed + new == 0, || {
            format!(
                "outside the tests' own folder {changed} items changed or went and {new} are new: the \
                 engine did it, or somebody used the drive meanwhile"
            )
        })
    }
}

/// The change feed, as the engine reads it, does not say whose an item is. What is at the top was asked for
/// by itself, and the marker has to be there.
fn told_whose(all: &mut [Seen], at_top: &[Seen]) {
    for item in all {
        item.is_own = at_top
            .iter()
            .any(|other| other.id == item.id && other.is_own);
    }
}

/// An item for the rule of all live tests.
pub(crate) fn listed(item: &Seen) -> Listed<ItemId> {
    Listed {
        id: item.id.clone(),
        parent: item.parent.clone(),
        name: item.name.clone(),
        kind: item.kind,
        size: item.size,
        is_own: item.is_own,
    }
}

/// What an item is by, for the comparison before and after. Its tags also change without a change
/// of its own.
#[derive(Debug, PartialEq, Eq)]
struct Facts<'a> {
    parent: Option<&'a ItemId>,
    name: &'a str,
    kind: Kind,
    /// Of files alone.
    content: Option<(Option<u64>, Option<&'a str>)>,
}

/// All items but the top folder, `ours` and what is in it.
fn outside<'a>(all: &'a [Seen], ours: &ItemId) -> HashMap<&'a ItemId, Facts<'a>> {
    let parents: HashMap<&ItemId, Option<&ItemId>> = all
        .iter()
        .map(|item| (&item.id, item.parent.as_ref()))
        .collect();
    let is_ours = |item: &Seen| {
        let mut at = Some(&item.id);
        for _ in 0..=all.len() {
            match at {
                None => return false,
                Some(id) if id == ours => return true,
                Some(id) => at = parents.get(id).copied().flatten(),
            }
        }
        false
    };
    all.iter()
        .filter(|item| item.kind != Kind::Top && !is_ours(item))
        .map(|item| {
            let content = (item.kind == Kind::File).then_some((item.size, item.hash.as_deref()));
            let facts = Facts {
                parent: item.parent.as_ref(),
                name: &item.name,
                kind: item.kind,
                content,
            };
            (&item.id, facts)
        })
        .collect()
}

/// Every item of the drive, from the start of its change feed.
pub(crate) async fn everything(cloud: &impl Cloud) -> Live<Vec<Seen>> {
    let mut all: HashMap<ItemId, Seen> = HashMap::new();
    let mut after: Option<DeltaLink> = None;
    for _ in 0..MOST_PAGES {
        let page = cloud.page(after.as_ref()).await?;
        let page = page.map_err(|failure| told("the whole drive cannot be listed", &failure))?;
        for item in page.items {
            // What came last of an item counts.
            match item {
                DeltaItem::Present(entry) => {
                    all.insert(entry.id.clone(), seen(entry));
                }
                DeltaItem::Unusable(item) => {
                    let seen = Seen {
                        id: item.id,
                        parent: item.parent,
                        name: item.name.unwrap_or_default(),
                        kind: Kind::Other,
                        size: None,
                        hash: None,
                        etag: None,
                        ctag: None,
                        is_own: false,
                    };
                    all.insert(seen.id.clone(), seen);
                }
                other => {
                    all.remove(other.id());
                }
            }
        }
        match page.link {
            PageLink::Next(link) => after = Some(link),
            PageLink::Final(_) => return Ok(all.into_values().collect()),
        }
    }
    Err("the drive is too large to be a test drive: nothing was done".to_owned())
}

fn seen(entry: RemoteEntry) -> Seen {
    Seen {
        kind: match entry.kind {
            ItemKind::Root => Kind::Top,
            ItemKind::Folder => Kind::Folder,
            // Also what is only a page here: it is synced like a file.
            kind if kind.is_file() => Kind::File,
            _ => Kind::Other,
        },
        id: entry.id,
        parent: entry.parent,
        name: entry.name,
        size: entry.size,
        hash: entry.hash,
        etag: entry.etag,
        ctag: entry.ctag,
        is_own: false,
    }
}

/// This needs no account and runs with every `cargo test`.
mod tests {
    use super::*;

    fn id(id: &str) -> ItemId {
        ItemId::new(id).unwrap()
    }

    fn item(name: &str, parent: &str, kind: Kind) -> Seen {
        Seen {
            id: id(&format!("{parent}!{}", name.replace(' ', "-"))),
            parent: (kind != Kind::Top).then(|| id(parent)),
            name: name.to_owned(),
            kind,
            size: (kind == Kind::File).then_some(10),
            hash: None,
            etag: None,
            ctag: None,
            is_own: false,
        }
    }

    fn top() -> Seen {
        Seen {
            id: id("top"),
            ..item("root", "none", Kind::Top)
        }
    }

    fn test_drive() -> Vec<Seen> {
        let marker = item(MARKER, "top", Kind::Folder);
        let files = item("Files", "top", Kind::Folder);
        let photo = item("photo.heic", "top!Files", Kind::File);
        vec![top(), marker, files, photo]
    }

    /// Somebody else can share a folder of that name.
    #[test]
    fn only_the_accounts_own_folder_is_a_marker() {
        for is_own in [true, false] {
            let mut all = test_drive();
            let mut at_top = vec![all[1].clone()];
            at_top[0].is_own = is_own;
            told_whose(&mut all, &at_top);
            assert_eq!(test_drive::is_marker(&listed(&all[1]), &id("top")), is_own);
            assert!(!all[2].is_own, "nobody said so");
        }
    }

    #[test]
    fn a_change_outside_the_own_folder_is_seen_and_one_inside_is_not() {
        let mut before = test_drive();
        before.push(item("ours", "top", Kind::Folder));
        before.push(item("run", "top!ours", Kind::Folder));
        let ours = id("top!ours");
        let same = |now: &[Seen]| outside(&before, &ours) == outside(now, &ours);

        let mut inside = before.clone();
        inside.pop();
        inside.push(item("other run", "top!ours", Kind::Folder));
        assert!(same(&inside));

        let mut gone = before.clone();
        gone.remove(3);
        let mut renamed = before.clone();
        renamed[2].name = "Other".to_owned();
        let mut edited = before.clone();
        edited[3].hash = Some("another".to_owned());
        let mut new = before.clone();
        new.push(item("new", "top!Files", Kind::File));
        for now in [gone, renamed, edited, new] {
            assert!(!same(&now));
        }
    }
}
