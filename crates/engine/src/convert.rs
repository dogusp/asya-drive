//! The same things in the words of the three crates the engine joins: `asya-drive-state` keeps them,
//! `asya-drive-local` finds them on the disk, `asya-drive-sync` compares them.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};

use asya_drive_local as local;
use asya_drive_portable::{join_below, os_name};
use asya_drive_state as state;
use asya_drive_sync as sync;

use crate::drive::{Drive, Known};

/// A local identity for the planner.
pub(crate) fn identity(identity: local::Identity) -> sync::Identity {
    sync::Identity {
        fs_id: identity.fs_id,
        inode: identity.inode,
        birth: identity.birth.map(time),
    }
}

/// The planner's identity as the disk has it; `None` for a time no disk has.
pub(crate) fn disk_identity(identity: &sync::Identity) -> Option<local::Identity> {
    Some(local::Identity {
        fs_id: identity.fs_id,
        inode: identity.inode,
        birth: match identity.birth {
            Some(birth) => Some(local::Timestamp::new(birth.sec, birth.nsec)?),
            None => None,
        },
    })
}

fn time(time: local::Timestamp) -> sync::Timestamp {
    sync::Timestamp {
        sec: time.sec(),
        nsec: time.nsec(),
    }
}

/// A local identity for the database.
#[must_use]
pub fn kept_identity(identity: local::Identity) -> state::LocalIdentity {
    state::LocalIdentity {
        fs_id: identity.fs_id,
        inode: identity.inode,
        birth: identity.birth.map(kept_time),
    }
}

fn kept_time(time: local::Timestamp) -> state::Timestamp {
    state::Timestamp {
        sec: time.sec(),
        nsec: time.nsec(),
    }
}

/// A file as the planner compares it.
pub(crate) fn file_facts(file: &local::FileState) -> sync::LocalFacts {
    sync::LocalFacts {
        identity: identity(file.identity),
        size: file.size,
        mtime: time(file.mtime),
    }
}

/// A file as the database keeps it.
pub(crate) fn kept_file(file: &local::FileState) -> state::LocalState {
    state::LocalState {
        identity: kept_identity(file.identity),
        size: file.size,
        mtime: kept_time(file.mtime),
    }
}

/// A folder as the database keeps it: who it is counts, its time does not.
pub(crate) fn kept_folder(folder: local::Identity) -> state::LocalState {
    state::LocalState {
        identity: kept_identity(folder),
        size: 0,
        mtime: state::Timestamp { sec: 0, nsec: 0 },
    }
}

/// What the planner was told of a local item, as the database keeps it.
pub(crate) fn kept_facts(facts: &sync::LocalFacts) -> state::LocalState {
    let time = |time: sync::Timestamp| state::Timestamp {
        sec: time.sec,
        nsec: time.nsec,
    };
    state::LocalState {
        identity: state::LocalIdentity {
            fs_id: facts.identity.fs_id,
            inode: facts.identity.inode,
            birth: facts.identity.birth.map(time),
        },
        size: facts.size,
        mtime: time(facts.mtime),
    }
}

/// What a step writes down of a file here, as the database keeps it.
pub(crate) fn kept_content(adopt: &sync::Adopt) -> state::BaseContent {
    let text = |hash: &sync::Hash| hash.as_str().to_owned();
    state::BaseContent {
        local: kept_facts(&adopt.local),
        local_hash: adopt.local_hash.as_ref().map(text),
        online: adopt
            .online
            .as_ref()
            .map(|version| version.as_str().to_owned()),
    }
}

/// What the base said of a file when the plan was made; `None` when it did not have it, and where nobody
/// asks ([`sync::Before::Any`]).
pub(crate) fn content_before(before: &sync::Before) -> Option<state::BaseContent> {
    match before {
        sync::Before::Any | sync::Before::Absent => None,
        sync::Before::Is(then) => Some(kept_content(then)),
    }
}

fn planned_identity(identity: &state::LocalIdentity) -> sync::Identity {
    sync::Identity {
        fs_id: identity.fs_id,
        inode: identity.inode,
        birth: identity.birth.map(planned_time),
    }
}

fn planned_time(time: state::Timestamp) -> sync::Timestamp {
    sync::Timestamp {
        sec: time.sec,
        nsec: time.nsec,
    }
}

fn side(side: state::Side) -> sync::Side {
    match side {
        state::Side::Local => sync::Side::Local,
        state::Side::Remote => sync::Side::Remote,
    }
}

/// An id for the planner.
pub(crate) fn remote_id(id: &state::ItemId) -> sync::RemoteId {
    sync::RemoteId::new(id.as_str())
}

fn text(text: Option<&String>) -> Option<Box<str>> {
    text.map(|text| text.as_str().into())
}

fn hash(hash: Option<&String>) -> Option<sync::Hash> {
    hash.map(|hash| sync::Hash::new(hash))
}

/// A base item for the planner.
pub(crate) fn base_item(item: &state::BaseItem) -> sync::BaseItem {
    sync::BaseItem {
        id: remote_id(&item.id),
        parent: remote_id(&item.parent),
        name: item.name.clone(),
        kind: match item.kind {
            state::BaseKind::Folder => sync::Kind::Folder,
            state::BaseKind::File => sync::Kind::File,
        },
        size: item.size,
        hash: hash(item.hash.as_ref()),
        etag: text(item.etag.as_ref()),
        ctag: text(item.ctag.as_ref()),
        local: sync::LocalFacts {
            identity: planned_identity(&item.local.identity),
            size: item.local.size,
            mtime: planned_time(item.local.mtime),
        },
        local_hash: hash(item.local_hash.as_ref()),
        online: item.online.as_deref().map(sync::Version::new),
        altered: item.altered,
        interim: item.interim.as_ref().map(|interim| sync::Interim {
            side: side(interim.side),
            name: interim.name.clone(),
            identity: interim.identity.as_ref().map(planned_identity),
        }),
        removing: item.removing.map(side),
    }
}

/// A remote item for the planner, of which `existence` is known.
pub(crate) fn remote_item(
    item: &state::RemoteItem,
    existence: sync::Existence,
    excluded: bool,
) -> sync::RemoteItem {
    let is_file = item.kind.is_some_and(state::ItemKind::is_file);
    sync::RemoteItem {
        id: remote_id(&item.id),
        parent: item.parent.as_ref().map(remote_id),
        name: item.name.clone().unwrap_or_default(),
        kind: match item.kind {
            Some(state::ItemKind::Folder | state::ItemKind::Root) => sync::RemoteKind::Folder,
            Some(kind) if kind.is_file() => sync::RemoteKind::File,
            _ => sync::RemoteKind::Other,
        },
        size: item.size.filter(|_| is_file),
        hash: hash(item.hash.as_ref()).filter(|_| is_file),
        etag: text(item.etag.as_ref()),
        ctag: text(item.ctag.as_ref()),
        existence,
        excluded,
        skipped: false,
        // Also of what is gone: the page that is left of it is worth nothing.
        link: item.kind.is_some_and(state::ItemKind::is_page),
        pinned: !item.also_in.is_empty(),
    }
}

/// `item` as a request to the drive names it.
pub(crate) fn known(item: &state::RemoteItem) -> Known {
    let is_file = item.kind.is_some_and(state::ItemKind::is_file);
    Known {
        id: item.id.clone(),
        kind: item.kind,
        parent: item.parent.clone(),
        also_in: item.also_in.clone(),
        name: item.name.clone(),
        etag: item.etag.clone(),
        ctag: item.ctag.clone(),
        size: item.size.filter(|_| is_file),
        hash: item.hash.clone().filter(|_| is_file),
        modified_ms: item.modified_ms,
    }
}

/// An item as the drive answered with it, as its tree has it from then on.
pub(crate) fn listed(entry: &state::RemoteEntry) -> state::RemoteItem {
    state::RemoteItem {
        id: entry.id.clone(),
        parent: entry.parent.clone(),
        name: Some(entry.name.clone()),
        kind: Some(entry.kind),
        size: entry.size,
        hash: entry.hash.clone(),
        etag: entry.etag.clone(),
        ctag: entry.ctag.clone(),
        modified_ms: entry.modified_ms,
        state: state::ItemState::Present,
        held: false,
        also_in: entry.also_in.clone(),
    }
}

/// When a file was changed here, for the drive.
pub(crate) fn modified_ms(file: &local::FileState) -> Option<i64> {
    file.mtime
        .sec()
        .checked_mul(1000)?
        .checked_add(i64::from(file.mtime.nsec() / 1_000_000))
}

/// Whether the drive's content of `item` is certainly another than the one `base` was synced with.
/// An `eTag` says nothing of that: it changes with the name too.
pub(crate) fn is_other_content(base: &state::BaseItem, item: &state::RemoteItem) -> bool {
    let differ = |a: Option<u64>, b: Option<u64>| matches!((a, b), (Some(a), Some(b)) if a != b);
    if differ(base.size, item.size) {
        return true;
    }
    match (&base.hash, &item.hash) {
        (Some(then), Some(now)) => then != now,
        _ => matches!((&base.ctag, &item.ctag), (Some(then), Some(now)) if then != now),
    }
}

/// The drive's time of a file, for the local one.
pub(crate) fn modified(item: &state::RemoteItem) -> Option<local::Timestamp> {
    let millis = item.modified_ms?;
    let nsec = u32::try_from(millis.rem_euclid(1000)).ok()? * 1_000_000;
    local::Timestamp::new(millis.div_euclid(1000), nsec)
}

/// `path`, relative to the sync folder, as `asya-drive-local` takes it; `None` when a part of it is
/// no name.
pub(crate) fn rel_path(path: &Path) -> Option<local::RelPath> {
    path.as_os_str()
        .as_encoded_bytes()
        .split(|byte| std::path::is_separator(char::from(*byte)))
        .filter(|part| !part.is_empty())
        .try_fold(local::RelPath::root(), |folder, part| {
            let name = local::Name::from_disk(os_name(part)).ok()?;
            Some(folder.join(&name))
        })
}

/// What the database is to keep of a folder's marker.
#[must_use]
pub fn kept_mark(record: &asya_drive_local::RootRecord) -> asya_drive_state::RootMark {
    asya_drive_state::RootMark {
        id: record.id.to_bytes(),
        disk: record.disk.map(asya_drive_local::DiskId::to_bytes),
        round: record.round,
    }
}

/// What `crates/state` keeps of a root, as `crates/local` opens it.
pub(crate) fn root_record(root: &state::SyncRoot) -> local::RootRecord {
    let time = |time: state::Timestamp| local::Timestamp::new(time.sec, time.nsec);
    local::RootRecord {
        identity: local::Identity {
            fs_id: root.identity.fs_id,
            inode: root.identity.inode,
            birth: root.identity.birth.and_then(time),
        },
        id: local::RootId::from_bytes(root.mark.id),
        disk: root.mark.disk.map(local::DiskId::from_bytes),
        round: root.mark.round,
    }
}

/// The path below the sync folder that `names` make, the last of them first.
pub(crate) fn below(names: Vec<impl AsRef<OsStr>>) -> PathBuf {
    let names = names.into_iter().rev();
    names.fold(PathBuf::new(), |path, name| {
        join_below(&path, name.as_ref())
    })
}

/// The names both sides can hold.
pub(crate) struct Rules<'a, D> {
    /// The open root: how long its names may be, and what the system keeps at the top of a disk.
    pub(crate) root: &'a local::SyncRoot,
    pub(crate) drive: &'a D,
}

impl<D: Drive> sync::NameRules for Rules<'_, D> {
    fn fits_there(&self, name: &[u8], folder: bool, at_top: bool) -> bool {
        self.drive.takes_name(name, folder, at_top)
    }

    fn fits_here(&self, name: &str, at_top: bool) -> bool {
        match self.root.new_name(&local::RelPath::root(), name) {
            Ok(_) => true,
            // Only the top of the folder has names of the system's; how long the path gets is
            // `Options::path_limit`'s.
            Err(local::NameProblem::System) => !at_top,
            Err(_) => false,
        }
    }

    /// The drive's key, of the disk's: names either takes for one share it.
    fn clash_key(&self, name: &str) -> String {
        match self.root.same_name_key(name) {
            Some(here) => self.drive.name_key(&here),
            None => self.drive.name_key(name),
        }
    }

    fn here_key(&self, name: &str) -> Option<String> {
        self.root.same_name_key(name)
    }

    fn names_repeat(&self) -> bool {
        self.drive.names_repeat()
    }

    fn fits_link(&self, name: &[u8]) -> bool {
        self.drive.fits_page(name)
    }
}

/// `name` with a number before its extension: what a copy is called when its name is taken too.
pub(crate) fn numbered(name: &str, number: u32) -> String {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 && name.len() - dot <= 17 && !name[dot..].contains(' ') => {
            name.split_at(dot)
        }
        _ => (name, ""),
    };
    let note = format!(" ({number})");
    let mut end = stem
        .len()
        .min(local::NAME_MAX.saturating_sub(note.len() + extension.len()));
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{note}{extension}", &stem[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_below_the_folder_has_the_same_separator_everywhere() {
        let path = below(vec!["c", "b", "a"]);
        assert_eq!(path.to_str(), Some("a/b/c"));
        assert_eq!(below(Vec::<&str>::new()), PathBuf::new());
    }

    #[test]
    fn numbers_go_before_the_extension_and_the_name_still_fits() {
        assert_eq!(numbered("a (conflict).md", 2), "a (conflict) (2).md");
        assert_eq!(numbered(".bashrc", 3), ".bashrc (3)");
        let long = numbered(&format!("{}.txt", "字".repeat(83)), 12);
        assert!(long.len() <= local::NAME_MAX && long.ends_with(" (12).txt"));
    }

    #[test]
    fn content_is_another_only_when_something_both_have_says_so() {
        let base = |size, hash: Option<&str>, ctag: Option<&str>| state::BaseItem {
            id: state::ItemId::new("i").unwrap(),
            parent: state::ItemId::new("p").unwrap(),
            name: "a".to_owned(),
            kind: state::BaseKind::File,
            size,
            hash: hash.map(str::to_owned),
            etag: Some("e1".to_owned()),
            ctag: ctag.map(str::to_owned),
            modified_ms: None,
            local: kept_folder(local::Identity {
                fs_id: 1,
                inode: 1,
                birth: None,
            }),
            local_hash: None,
            online: None,
            altered: false,
            interim: None,
            removing: None,
        };
        let item = |size, hash: Option<&str>, ctag: Option<&str>| state::RemoteItem {
            id: state::ItemId::new("i").unwrap(),
            parent: None,
            name: None,
            kind: Some(state::ItemKind::File),
            size,
            hash: hash.map(str::to_owned),
            etag: Some("e2".to_owned()),
            ctag: ctag.map(str::to_owned),
            modified_ms: None,
            state: state::ItemState::Present,
            held: false,
            also_in: Vec::new(),
        };
        let (h1, h2, c1, c2) = (Some("h1"), Some("h2"), Some("c1"), Some("c2"));
        for (then, now, is_other) in [
            ((Some(1), h1, c1), (Some(2), h1, c1), true),
            ((Some(1), h1, c1), (Some(1), h2, c1), true),
            ((Some(1), h1, c1), (Some(1), h1, c2), false),
            // The drive gives the hash later, or not any more: the same version all the same.
            ((Some(1), h1, c1), (Some(1), None, c1), false),
            ((Some(1), None, c1), (Some(1), h1, c1), false),
            ((Some(1), None, c1), (Some(1), h1, c2), true),
            ((None, None, None), (Some(1), h1, c1), false),
        ] {
            let (base, item) = (base(then.0, then.1, then.2), item(now.0, now.1, now.2));
            assert_eq!(is_other_content(&base, &item), is_other, "{then:?} {now:?}");
        }
    }

    /// A plan compares what the base says later with what it said then: nothing may be lost on the way.
    #[test]
    fn what_the_base_said_of_a_file_comes_back_as_it_was() {
        let time = |sec, nsec| state::Timestamp { sec, nsec };
        let item = |local_hash: Option<&str>, online: Option<&str>| state::BaseItem {
            id: state::ItemId::new("i").unwrap(),
            parent: state::ItemId::new("p").unwrap(),
            name: "a".to_owned(),
            kind: state::BaseKind::File,
            size: Some(5),
            hash: Some("h1".to_owned()),
            etag: None,
            ctag: None,
            modified_ms: None,
            local: state::LocalState {
                identity: state::LocalIdentity {
                    fs_id: 1,
                    inode: 2,
                    birth: Some(time(-3, 4)),
                },
                size: 0,
                mtime: time(-5, 999_999_999),
            },
            local_hash: local_hash.map(str::to_owned),
            online: online.map(str::to_owned),
            altered: false,
            interim: None,
            removing: None,
        };
        for kept in [item(None, Some("hash:h1")), item(Some("h1"), None)] {
            let planned = base_item(&kept);
            assert_eq!(
                planned.online.as_ref().map(sync::Version::as_str),
                kept.online.as_deref()
            );
            let before = sync::Before::Is(sync::Adopt {
                local: planned.local,
                local_hash: planned.local_hash,
                online: planned.online,
            });
            assert_eq!(content_before(&before), Some(kept.content()));
        }
        assert_eq!(content_before(&sync::Before::Absent), None);
    }

    #[test]
    fn paths_keep_their_bytes() {
        let name = os_name(b"a/\xff b/c");
        let odd = Path::new(&*name);
        assert_eq!(rel_path(odd).unwrap().as_path(), odd);
        assert!(rel_path(Path::new("a/../b")).is_none());
        assert!(rel_path(Path::new("")).unwrap().is_root());
    }
}
