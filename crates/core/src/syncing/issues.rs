//! What does not sync, as the interface shows it: the engine's issues and what the drive's tree holds
//! back, sorted into the groups and sections of DESIGN §10.6.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};

use asya_drive_engine::{Group, Issue, NameReason, UploadProblem, Way};
use asya_drive_ipc::types::{
    IssueCount, IssueGroup, IssueItem, IssuePage, IssueReason, IssueSection, is_relative_path,
};

use super::activity::parts;

/// How long a file waits before the user has to look at it, in seconds: 24 hours.
const LONG: i64 = 24 * 60 * 60;

/// The most bytes of text one page has, far below what a message may.
const PAGE_BYTES: usize = 1024 * 1024;

/// Something that does not sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Filed {
    pub(super) group: IssueGroup,
    reason: Option<IssueReason>,
    /// How many items of its folder have its name, when that is the matter.
    same_name: Option<u64>,
    /// The item's id on the drive.
    item: Option<String>,
    folder: String,
    name: String,
    detail: Option<String>,
    pub(super) since: i64,
    retry_at: Option<i64>,
    /// Where it is in the trash.
    trashed: Option<String>,
    /// What is in the way of the permission it needs.
    uploads: Option<UploadProblem>,
    /// Its place in the order of its group, and its name for the next page.
    id: String,
}

/// Something of the drive's tree that cannot be on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Held {
    pub(crate) id: String,
    pub(crate) group: IssueGroup,
    pub(crate) reason: Option<IssueReason>,
    pub(crate) folder: String,
    pub(crate) name: String,
}

fn group(group: Group) -> IssueGroup {
    match group {
        Group::RenameThere => IssueGroup::RenameThere,
        Group::RenameHere => IssueGroup::RenameHere,
        Group::LikeUnsynced => IssueGroup::LikeUnsynced,
        Group::OnlyHere => IssueGroup::OnlyHere,
        Group::StaysHere => IssueGroup::StaysHere,
        Group::NotCompared => IssueGroup::NotCompared,
        Group::TooLarge => IssueGroup::TooLarge,
        Group::NoPermission => IssueGroup::NoPermission,
        Group::UploadPermission => IssueGroup::UploadPermission,
        // One group for the user (DESIGN §10.6), whose reason says which way it was to go.
        Group::Refused | Group::Malware => IssueGroup::Refused,
        Group::Locked => IssueGroup::Locked,
        Group::Quota => IssueGroup::Quota,
        Group::Links => IssueGroup::Links,
        Group::Special => IssueGroup::Special,
        Group::NameTakenHere => IssueGroup::NameTakenHere,
        Group::Unreadable => IssueGroup::Unreadable,
        Group::NotAsListed => IssueGroup::NotAsListed,
        Group::StillHere => IssueGroup::StillHere,
        Group::ChangedInTrash => IssueGroup::ChangedInTrash,
        Group::Overtaken => IssueGroup::Overtaken,
        Group::TookAlong => IssueGroup::TookAlong,
        Group::LinkDeleted => IssueGroup::LinkDeleted,
        Group::LinkInTrash => IssueGroup::LinkInTrash,
        Group::LeftDrive => IssueGroup::LeftDrive,
        Group::InUse => IssueGroup::InUse,
        Group::TryLater => IssueGroup::TryLater,
        Group::LivePhoto => IssueGroup::LivePhoto,
        Group::AsServed => IssueGroup::AsServed,
        Group::NotSupported => IssueGroup::NotSupported,
        Group::NoPlace => IssueGroup::NoPlace,
        Group::OtherDisk => IssueGroup::OtherDisk,
        Group::MaybeOvertaken => IssueGroup::MaybeOvertaken,
        Group::NotOffered => IssueGroup::NotOffered,
        Group::HiddenContents => IssueGroup::HiddenContents,
        Group::SeveralFolders => IssueGroup::SeveralFolders,
        Group::LinkCopy => IssueGroup::LinkCopy,
        Group::Documents => IssueGroup::Documents,
        Group::Encrypted => IssueGroup::Encrypted,
        Group::OnlineUnknown => IssueGroup::OnlineUnknown,
        Group::OnlineGone => IssueGroup::OnlineGone,
        Group::NoAccess => IssueGroup::NoAccess,
        Group::ReadOnlyHere => IssueGroup::ReadOnlyHere,
        Group::CheckedOutThere => IssueGroup::CheckedOutThere,
        _ => IssueGroup::Unknown,
    }
}

/// The engine's group of `group`, one the user can have read of; `None` for the others.
pub(crate) fn notice(group: IssueGroup) -> Option<Group> {
    Some(match group {
        IssueGroup::ChangedInTrash => Group::ChangedInTrash,
        IssueGroup::Overtaken => Group::Overtaken,
        IssueGroup::TookAlong => Group::TookAlong,
        IssueGroup::MaybeOvertaken => Group::MaybeOvertaken,
        IssueGroup::LeftDrive => Group::LeftDrive,
        IssueGroup::CheckedOutThere => Group::CheckedOutThere,
        _ => return None,
    })
}

/// Why `issue` is in its group, where that has several reasons, and how many items of its folder have its
/// name, when that is the matter.
fn reason(issue: &Issue) -> (Option<IssueReason>, Option<u64>) {
    let reason = match issue.name {
        Some(NameReason::SameName {
            count,
            with_document,
        }) => {
            let reason = if with_document {
                IssueReason::SameNameAsLink
            } else {
                IssueReason::SameName
            };
            return (Some(reason), u64::try_from(count).ok());
        }
        Some(NameReason::Slash) => IssueReason::Slash,
        Some(NameReason::Empty) => IssueReason::Empty,
        Some(NameReason::Dots) => IssueReason::Dots,
        Some(NameReason::Nul) => IssueReason::Nul,
        Some(NameReason::TooLong) => IssueReason::TooLong,
        Some(_) => IssueReason::Name,
        // The engine adds a detail when the drive has no such item, or shows it no more.
        None if matches!(issue.group, Group::LeftDrive | Group::LinkCopy)
            && issue.detail.is_some() =>
        {
            IssueReason::Gone
        }
        // And here when it refused to take the document out.
        None if issue.group == Group::LinkInTrash && issue.detail.is_some() => {
            IssueReason::NotRestored
        }
        None if issue.group == Group::Malware => match issue.way {
            Some(Way::Down) => IssueReason::MalwareThere,
            Some(Way::Up) => IssueReason::MalwareHere,
            None => return (None, None),
        },
        None => return (None, None),
    };
    (Some(reason), None)
}

/// The name the account file keeps a group's last look under.
pub(crate) fn key(group: IssueGroup) -> Option<&'static str> {
    Some(match group {
        IssueGroup::RenameThere => "rename_there",
        IssueGroup::RenameHere => "rename_here",
        IssueGroup::LikeUnsynced => "like_unsynced",
        IssueGroup::OnlyHere => "only_here",
        IssueGroup::StaysHere => "stays_here",
        IssueGroup::NotCompared => "not_compared",
        IssueGroup::TooLarge => "too_large",
        IssueGroup::NoPermission => "no_permission",
        IssueGroup::UploadPermission => "upload_permission",
        IssueGroup::Refused => "refused",
        IssueGroup::Locked => "locked",
        IssueGroup::Quota => "quota",
        IssueGroup::Links => "links",
        IssueGroup::Special => "special",
        IssueGroup::NameTakenHere => "name_taken_here",
        IssueGroup::Unreadable => "unreadable",
        IssueGroup::NotAsListed => "not_as_listed",
        IssueGroup::StillHere => "still_here",
        IssueGroup::ChangedInTrash => "changed_in_trash",
        IssueGroup::Overtaken => "overtaken",
        IssueGroup::TookAlong => "took_along",
        IssueGroup::LinkDeleted => "link_deleted",
        IssueGroup::LinkInTrash => "link_in_trash",
        IssueGroup::LeftDrive => "left_drive",
        IssueGroup::InUse => "in_use",
        IssueGroup::TryLater => "try_later",
        IssueGroup::LivePhoto => "live_photo",
        IssueGroup::AsServed => "as_served",
        IssueGroup::NotSupported => "not_supported",
        IssueGroup::NoPlace => "no_place",
        IssueGroup::OtherDisk => "other_disk",
        IssueGroup::MaybeOvertaken => "maybe_overtaken",
        IssueGroup::NotOffered => "not_offered",
        IssueGroup::HiddenContents => "hidden_contents",
        IssueGroup::SeveralFolders => "several_folders",
        IssueGroup::LinkCopy => "link_copy",
        IssueGroup::Documents => "documents",
        IssueGroup::Encrypted => "encrypted",
        IssueGroup::OnlineUnknown => "online_unknown",
        IssueGroup::OnlineGone => "online_gone",
        IssueGroup::NoAccess => "no_access",
        IssueGroup::ReadOnlyHere => "read_only_here",
        IssueGroup::CheckedOutThere => "checked_out_there",
        IssueGroup::Unknown => return None,
    })
}

/// What an id is made of: the path with the slashes replaced by what sorts before every letter, so
/// that ids sort by folder, then name.
fn escaped(folder: &str, name: &str) -> String {
    let mut id = folder.replace('/', "\u{1}");
    id.push('\u{1}');
    id.push_str(name);
    id
}

impl Filed {
    fn section(&self, now: i64) -> IssueSection {
        match self.group {
            IssueGroup::RenameHere
            | IssueGroup::RenameThere
            | IssueGroup::NameTakenHere
            | IssueGroup::LikeUnsynced
            | IssueGroup::OnlyHere
            | IssueGroup::StaysHere
            | IssueGroup::NotCompared
            | IssueGroup::Unreadable
            | IssueGroup::TooLarge
            | IssueGroup::NoPermission
            | IssueGroup::UploadPermission
            | IssueGroup::Refused
            | IssueGroup::NotAsListed
            | IssueGroup::StillHere
            | IssueGroup::ChangedInTrash
            | IssueGroup::Overtaken
            | IssueGroup::TookAlong
            | IssueGroup::LinkDeleted
            | IssueGroup::LinkInTrash
            | IssueGroup::LeftDrive
            | IssueGroup::OnlineUnknown
            | IssueGroup::OnlineGone
            | IssueGroup::NoAccess
            | IssueGroup::ReadOnlyHere
            | IssueGroup::CheckedOutThere => IssueSection::Fix,
            // A full drive is told louder than here, and from the start.
            IssueGroup::Quota => IssueSection::Waiting,
            IssueGroup::InUse | IssueGroup::Locked | IssueGroup::TryLater => {
                if now.saturating_sub(self.since) > LONG {
                    IssueSection::Fix
                } else {
                    IssueSection::Waiting
                }
            }
            _ => IssueSection::Info,
        }
    }
}

/// Everything that does not sync: the engine's `issues` and what is `held` back by the drive's tree,
/// since `held_since` as far as is known, in the order of their groups and ids.
///
/// The engine tells of an item that is not usable too, often by its name alone. It is one item, so it is
/// where the tree says, and what the engine knows of its name is added.
pub(crate) fn file(issues: &[Issue], held: &[Held], held_since: i64) -> Vec<Filed> {
    let of_tree: HashSet<(IssueGroup, &str)> = held
        .iter()
        .map(|held| (held.group, held.id.as_str()))
        .collect();
    let mut twice = HashMap::<(IssueGroup, &str), &Issue>::new();
    let mut own = Vec::with_capacity(issues.len());
    for issue in issues {
        let group = group(issue.group);
        let of_both = issue.id.as_deref().map(|id| (group, id));
        if let Some(one) = of_both.filter(|one| of_tree.contains(one)) {
            twice.insert(one, issue);
        } else {
            own.push((group, issue));
        }
    }
    let own = own.into_iter().map(|(group, issue)| {
        let (folder, name) = parts(&issue.path);
        let (reason, same_name) = reason(issue);
        Filed {
            group,
            reason,
            same_name,
            item: issue.id.clone(),
            id: escaped(&folder, &name),
            folder,
            name,
            detail: issue.detail.clone(),
            since: issue.since,
            retry_at: issue.retry_at,
            trashed: issue
                .trashed
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            uploads: issue.uploads,
        }
    });
    let held = held.iter().map(|held| {
        let of_engine = twice.get(&(held.group, held.id.as_str()));
        let (reason, same_name) = of_engine.map_or((None, None), |issue| reason(issue));
        Filed {
            group: held.group,
            reason: reason.or(held.reason),
            same_name,
            item: Some(held.id.clone()),
            id: escaped(&held.folder, &held.name),
            folder: held.folder.clone(),
            name: held.name.clone(),
            detail: None,
            since: held_since,
            retry_at: None,
            trashed: None,
            uploads: None,
        }
    });
    let mut filed: Vec<Filed> = own.chain(held).collect();
    // Two names that are not text can read the same, and an item without a name has none: each gets
    // a number of its own.
    let mut counts = BTreeMap::<(IssueGroup, String), u32>::new();
    for one in &mut filed {
        let count = counts.entry((one.group, one.id.clone())).or_default();
        if *count > 0 {
            one.id = format!("{}\u{1}\u{1}{count:08}", one.id);
        }
        *count += 1;
    }
    filed.sort_by(|one, other| (one.group, &one.id).cmp(&(other.group, &other.id)));
    filed
}

/// The groups whose files the user can leave here: only here, not to be seen any more on the drive, and changed here
/// where nothing can be changed.
const LEFT_HERE: [IssueGroup; 3] = [
    IssueGroup::OnlyHere,
    IssueGroup::NoAccess,
    IssueGroup::ReadOnlyHere,
];

/// Those that are more than good to know. The files of [`LEFT_HERE`] are no more once the user said to
/// leave them here (`seen`), until another joins them.
fn told<'a>(filed: &'a [Filed], seen: &BTreeMap<String, i64>) -> impl Iterator<Item = &'a Filed> {
    let stay_here = LEFT_HERE.map(|group| {
        let left = key(group).and_then(|key| seen.get(key));
        (newest_of(filed, group) <= left.copied()).then_some(group)
    });
    filed
        .iter()
        .filter(move |one| !stay_here.contains(&Some(one.group)))
}

/// How many there are of those that are more than good to know; each is counted once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Totals {
    /// They can't sync before the user does something.
    pub(crate) to_fix: u64,
    /// Those of [`APART`]: the user has to answer or to know, but nothing in them waits to sync.
    pub(crate) to_review: u64,
    /// They are tried again.
    pub(crate) waiting: u64,
}

/// Counts them; `seen` says when the user last looked at each group.
pub(crate) fn totals(filed: &[Filed], seen: &BTreeMap<String, i64>, now: i64) -> Totals {
    let mut totals = Totals::default();
    for one in told(filed, seen) {
        match one.section(now) {
            IssueSection::Fix if APART.contains(&one.group) => totals.to_review += 1,
            IssueSection::Fix => totals.to_fix += 1,
            IssueSection::Waiting => totals.waiting += 1,
            _ => {}
        }
    }
    totals
}

/// Whether it is in a trash: what has its name here is another file.
fn is_in_trash(one: &Filed) -> bool {
    matches!(
        one.group,
        IssueGroup::ChangedInTrash | IssueGroup::TookAlong
    )
}

/// How many of those that need the user or wait keep no file from this computer: what is in the trash,
/// what only does not reach the drive, a link the user deleted, and what is only news. Not a file the drive
/// refuses to give, as it takes it for malware.
pub(crate) fn none_missing(filed: &[Filed], seen: &BTreeMap<String, i64>) -> u64 {
    let count = told(filed, seen).filter(|one| {
        if one.group == IssueGroup::Refused {
            return one.reason != Some(IssueReason::MalwareThere);
        }
        matches!(
            one.group,
            IssueGroup::ChangedInTrash
                | IssueGroup::Overtaken
                | IssueGroup::TookAlong
                | IssueGroup::LinkDeleted
                | IssueGroup::LinkInTrash
                | IssueGroup::LeftDrive
                | IssueGroup::RenameHere
                | IssueGroup::LikeUnsynced
                | IssueGroup::OnlyHere
                | IssueGroup::StaysHere
                | IssueGroup::NotCompared
                | IssueGroup::TooLarge
                | IssueGroup::NoPermission
                | IssueGroup::UploadPermission
                | IssueGroup::Locked
                | IssueGroup::Quota
                | IssueGroup::NoAccess
                | IssueGroup::ReadOnlyHere
                | IssueGroup::CheckedOutThere
        )
    });
    u64::try_from(count.count()).unwrap_or(u64::MAX)
}

/// How many wait for space on the drive.
pub(crate) fn wait_for_space(filed: &[Filed]) -> u64 {
    let waiting = filed.iter().filter(|one| one.group == IssueGroup::Quota);
    u64::try_from(waiting.count()).unwrap_or(u64::MAX)
}

/// What is in the way of the permission that files here wait for, and what was said of it, as the newest of them has it.
pub(crate) fn uploads(filed: &[Filed]) -> Option<(UploadProblem, Option<&str>)> {
    let waits = |one: &&Filed| one.group == IssueGroup::UploadPermission;
    let newest = filed.iter().filter(waits).max_by_key(|one| one.since)?;
    Some((newest.uploads?, newest.detail.as_deref()))
}

/// The groups of "To fix" in which nothing waits to sync (DESIGN §5.3): they ask for an answer, or tell what
/// happened. They are no files that can't sync, and each has a notification of its own.
pub(crate) const APART: [IssueGroup; 8] = [
    IssueGroup::LinkDeleted,
    IssueGroup::LinkInTrash,
    IssueGroup::LeftDrive,
    IssueGroup::Overtaken,
    IssueGroup::TookAlong,
    IssueGroup::ChangedInTrash,
    IssueGroup::NoAccess,
    IssueGroup::CheckedOutThere,
];

/// Of each of [`APART`] that there is: how many, and since when the newest. One from after `now` was filed while the clock
/// was ahead, and would hide those that came since: it counts only when there is no other.
pub(crate) fn apart(filed: &[Filed], now: i64) -> Vec<(IssueGroup, u64, i64)> {
    let of = |group: IssueGroup| {
        let of_group = || filed.iter().filter(|one| one.group == group);
        let count = of_group().count();
        let until_now = of_group()
            .map(|one| one.since)
            .filter(|since| *since <= now);
        let newest = until_now.max().or_else(|| newest_of(filed, group))?;
        Some((group, u64::try_from(count).unwrap_or(u64::MAX), newest))
    };
    APART.into_iter().filter_map(of).collect()
}

/// Since when the newest of `group` is told; `None` without any.
pub(crate) fn newest_of(filed: &[Filed], group: IssueGroup) -> Option<i64> {
    let of_group = filed.iter().filter(|one| one.group == group);
    of_group.map(|one| one.since).max()
}

/// Takes out what the user has `read` of: the notices of each group that began until then.
pub(crate) fn drop_read(filed: &mut Vec<Filed>, read: &BTreeMap<IssueGroup, i64>) {
    filed.retain(|one| read.get(&one.group).is_none_or(|until| one.since > *until));
}

/// Whether the name of the drive's item `id` is what is wrong with it; `None` when it is not among them.
pub(crate) fn has_wrong_name(filed: &[Filed], id: &str) -> Option<bool> {
    let mut of_item = filed.iter().filter(|one| one.item.as_deref() == Some(id));
    let is_name = |one: &Filed| one.group == IssueGroup::RenameThere;
    let first = of_item.next()?;
    Some(is_name(first) || of_item.any(is_name))
}

/// The groups with their counts; `seen` is when the user last looked at each.
pub(crate) fn count(filed: &[Filed], seen: &BTreeMap<String, i64>, now: i64) -> Vec<IssueCount> {
    let mut groups: Vec<IssueCount> = Vec::new();
    for one in filed {
        let section = one.section(now);
        let is_news = key(one.group)
            .and_then(|key| seen.get(key))
            .is_none_or(|seen| one.since > *seen);
        let known = groups
            .iter_mut()
            .find(|count| count.group == one.group && count.section == section);
        match known {
            Some(count) => {
                count.count += 1;
                count.oldest_at = count.oldest_at.min(Some(one.since));
                count.newest_at = count.newest_at.max(Some(one.since));
                count.retry_at = match (count.retry_at, one.retry_at) {
                    (Some(first), Some(other)) => Some(first.min(other)),
                    (first, other) => first.or(other),
                };
                count.news |= is_news;
            }
            None => groups.push(IssueCount {
                group: one.group,
                section,
                count: 1,
                oldest_at: Some(one.since),
                newest_at: Some(one.since),
                retry_at: one.retry_at,
                news: is_news,
            }),
        }
    }
    groups.sort_by_key(|count| (count.section, count.group));
    groups
}

/// At most `limit` files of `group` in `section` after the one with the id `after`. `root` is the
/// sync folder: this looks whether each is there, and **blocks**.
pub(crate) fn page(
    filed: &[Filed],
    (group, section): (IssueGroup, IssueSection),
    after: Option<&str>,
    limit: usize,
    root: &Path,
    now: i64,
) -> IssuePage {
    let mut items: Vec<IssueItem> = Vec::new();
    let mut bytes = 0;
    let rest = filed.iter().filter(|one| {
        one.group == group
            && one.section(now) == section
            && after.is_none_or(|after| one.id.as_str() > after)
    });
    for one in rest {
        bytes += one.id.len() + one.folder.len() + one.name.len();
        bytes += one.detail.as_ref().map_or(0, String::len);
        bytes += one.trashed.as_ref().map_or(0, String::len);
        bytes += one.item.as_ref().map_or(0, String::len);
        if items.len() == limit || (bytes > PAGE_BYTES && !items.is_empty()) {
            return IssuePage { items, more: true };
        }
        let path = if one.folder.is_empty() {
            one.name.clone()
        } else {
            format!("{}/{}", one.folder, one.name)
        };
        items.push(IssueItem {
            id: one.id.clone(),
            item: one.item.clone(),
            name: one.name.clone(),
            folder: one.folder.clone(),
            reason: one.reason,
            same_name: one.same_name,
            detail: one.detail.clone(),
            trashed: one.trashed.clone(),
            local: !is_in_trash(one)
                // A name on the drive can be anything, `..` and `/etc/passwd` too.
                && is_relative_path(&path)
                && std::fs::symlink_metadata(root.join(path)).is_ok(),
            since: one.since,
            retry_at: one.retry_at,
        });
    }
    IssuePage { items, more: false }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    /// An issue as the engine's journal keeps it.
    pub(crate) fn issue(group: &str, path: &str, since: i64, retry_at: Option<i64>) -> Issue {
        serde_json::from_value(serde_json::json!({
            "group": group,
            "path": path.as_bytes(),
            "detail": null,
            "since": since,
            "retry_at": retry_at,
            "tries": 1,
            "version": null,
        }))
        .unwrap()
    }

    /// The same of the drive's item `id`.
    fn of_item(id: &str, mut issue: Issue) -> Issue {
        issue.id = Some(id.to_owned());
        issue
    }

    fn held(name: &str) -> Held {
        Held {
            id: "LOOP".to_owned(),
            group: IssueGroup::NoPlace,
            reason: Some(IssueReason::Loop),
            folder: String::new(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn a_file_that_waited_a_day_needs_the_user() {
        let filed = file(
            &[
                issue("in_use", "a/x", 0, Some(900)),
                issue("in_use", "a/y", LONG, Some(700)),
                issue("unreadable", "z", 5, None),
            ],
            &[held("lost")],
            7,
        );
        let now = LONG + 1;
        assert_eq!(counted(&filed, &BTreeMap::new(), now), (2, 0, 1));
        let seen = BTreeMap::from([("in_use".to_owned(), 10)]);
        let groups = count(&filed, &seen, now);
        let short: Vec<_> = groups
            .iter()
            .map(|count| (count.group, count.section, count.count, count.news))
            .collect();
        assert_eq!(
            short,
            [
                (IssueGroup::Unreadable, IssueSection::Fix, 1, true),
                (IssueGroup::InUse, IssueSection::Fix, 1, false),
                (IssueGroup::InUse, IssueSection::Waiting, 1, true),
                (IssueGroup::NoPlace, IssueSection::Info, 1, true),
            ]
        );
        assert_eq!(groups[1].retry_at, Some(900));
        assert_eq!(groups[3].oldest_at, Some(7));
    }

    #[test]
    fn what_both_tell_of_is_one_item() {
        let unusable = |id: &str, folder: &str| Held {
            id: id.to_owned(),
            group: IssueGroup::RenameThere,
            reason: Some(IssueReason::Name),
            folder: folder.to_owned(),
            name: "a/b".to_owned(),
        };
        let one = |id: &str| of_item(id, issue("rename_there", "a/b", 5, None));
        // The tree knows of two, and the engine of a third with their name; of one it knows what is wrong.
        let mut slash = one("W");
        slash.name = Some(NameReason::Slash);
        let other = of_item("X", issue("rename_there", "x", 5, None));
        let issues = [slash, one("H"), one("NEW"), other];
        let filed = file(&issues, &[unusable("W", "Work"), unusable("H", "Home")], 7);
        let short: Vec<_> = filed
            .iter()
            .map(|one| {
                let item = one.item.as_deref().unwrap();
                (item, one.folder.as_str(), one.name.as_str(), one.reason)
            })
            .collect();
        assert_eq!(
            short,
            [
                ("X", "", "x", None),
                ("H", "Home", "a/b", Some(IssueReason::Name)),
                ("W", "Work", "a/b", Some(IssueReason::Slash)),
                ("NEW", "a", "b", None),
            ]
        );
        // Of another group it is another problem, and one whose item is not known is another item.
        let other = [of_item("W", issue("name_taken_here", "a/b", 5, None))];
        assert_eq!(file(&other, &[unusable("W", "")], 7).len(), 2);
        let unknown = [issue("no_place", "lost", 5, None)];
        assert_eq!(file(&unknown, &[held("lost")], 7).len(), 2);
    }

    /// What Google Drive has that a folder has not is said as exactly as the engine knows it.
    #[test]
    fn each_item_says_what_is_wrong_with_it() {
        let with = |group: &str, name: Option<NameReason>, detail: Option<&str>| {
            let mut one = of_item("ID", issue(group, "a", 5, None));
            one.name = name;
            one.detail = detail.map(str::to_owned);
            let filed = file(&[one], &[], 0);
            assert_eq!(filed[0].item.as_deref(), Some("ID"));
            (filed[0].reason, filed[0].same_name)
        };
        for (name, reason) in [
            (NameReason::Slash, IssueReason::Slash),
            (NameReason::Empty, IssueReason::Empty),
            (NameReason::Dots, IssueReason::Dots),
            (NameReason::Nul, IssueReason::Nul),
            (NameReason::TooLong, IssueReason::TooLong),
        ] {
            assert_eq!(with("rename_there", Some(name), None), (Some(reason), None));
        }
        for (with_document, reason) in [
            (false, IssueReason::SameName),
            (true, IssueReason::SameNameAsLink),
        ] {
            let same = NameReason::SameName {
                count: 3,
                with_document,
            };
            let said = with("rename_there", Some(same), None);
            assert_eq!(said, (Some(reason), Some(3)));
        }
        for group in ["left_drive", "link_copy"] {
            assert_eq!(with(group, None, None), (None, None));
            let gone = with(group, None, Some("Google says so."));
            assert_eq!(gone, (Some(IssueReason::Gone), None));
        }
        let refused = with("link_in_trash", None, Some("Google says so."));
        assert_eq!(refused, (Some(IssueReason::NotRestored), None));
        assert_eq!(with("link_in_trash", None, None), (None, None));
        for (way, expected) in [
            ("down", Some(IssueReason::MalwareThere)),
            ("up", Some(IssueReason::MalwareHere)),
        ] {
            let mut issue = issue("malware", "a", 1, None);
            issue.way = serde_json::from_value(serde_json::json!(way)).unwrap();
            let filed = file(&[issue], &[], 0);
            assert_eq!(filed[0].group, IssueGroup::Refused);
            assert_eq!(filed[0].reason, expected);
            // What was not downloaded is missing here; what was not uploaded is not.
            let missing_none = u64::from(way == "up");
            assert_eq!(none_missing(&filed, &BTreeMap::new()), missing_none);
        }
        // Another group's detail says something else.
        assert_eq!(with("refused", None, Some("Malware.")), (None, None));
    }

    #[test]
    fn an_item_is_only_seen_on_the_web_when_it_is_listed() {
        let filed = file(
            &[
                of_item("NAME", issue("rename_there", "a", 0, None)),
                of_item("DOC", issue("documents", "b.html", 0, None)),
                // Something of its own beside the name that is wrong.
                of_item("TWO", issue("no_place", "c", 0, None)),
                of_item("TWO", issue("rename_there", "c", 0, None)),
            ],
            &[],
            0,
        );
        let said = ["NAME", "DOC", "TWO", "OTHER"].map(|id| has_wrong_name(&filed, id));
        assert_eq!(said, [Some(true), Some(false), Some(true), None]);
    }

    /// Every group the engine has is one of the interface's, in the part of the page DESIGN §10.6 gives
    /// it, at first and after more than a day.
    #[test]
    fn every_group_has_its_part_of_the_page() {
        use IssueSection::{Fix, Info, Waiting};
        for (name, first, later) in [
            ("rename_here", Fix, Fix),
            ("rename_there", Fix, Fix),
            ("name_taken_here", Fix, Fix),
            ("like_unsynced", Fix, Fix),
            ("only_here", Fix, Fix),
            ("stays_here", Fix, Fix),
            ("not_compared", Fix, Fix),
            ("unreadable", Fix, Fix),
            ("too_large", Fix, Fix),
            ("no_permission", Fix, Fix),
            ("upload_permission", Fix, Fix),
            ("refused", Fix, Fix),
            ("not_as_listed", Fix, Fix),
            ("still_here", Fix, Fix),
            ("changed_in_trash", Fix, Fix),
            ("in_use", Waiting, Fix),
            ("locked", Waiting, Fix),
            ("try_later", Waiting, Fix),
            ("quota", Waiting, Waiting),
            ("live_photo", Info, Info),
            ("as_served", Info, Info),
            ("not_supported", Info, Info),
            ("no_place", Info, Info),
            ("links", Info, Info),
            ("special", Info, Info),
            ("other_disk", Info, Info),
            ("overtaken", Fix, Fix),
            ("took_along", Fix, Fix),
            ("link_deleted", Fix, Fix),
            ("link_in_trash", Fix, Fix),
            ("left_drive", Fix, Fix),
            ("online_unknown", Fix, Fix),
            ("online_gone", Fix, Fix),
            ("maybe_overtaken", Info, Info),
            ("not_offered", Info, Info),
            ("hidden_contents", Info, Info),
            ("several_folders", Info, Info),
            ("link_copy", Info, Info),
            ("documents", Info, Info),
            ("encrypted", Info, Info),
        ] {
            let filed = file(&[issue(name, "a", 0, None)], &[], 0);
            assert_eq!(key(filed[0].group), Some(name));
            let parts = [0, LONG + 1].map(|now| filed[0].section(now));
            assert_eq!(parts, [first, later], "{name}");
            // The two crates agree on what can be read.
            let of_engine = notice(filed[0].group);
            assert_eq!(of_engine.is_some(), filed[0].group.is_notice(), "{name}");
            assert!(of_engine.is_none_or(|of_engine| group(of_engine) == filed[0].group));
        }
        let all = ["quota", "try_later", "rename_here"].map(|name| issue(name, "a", 0, None));
        assert_eq!(none_missing(&file(&all, &[], 0), &BTreeMap::new()), 2);
        assert_eq!(wait_for_space(&file(&all, &[], 0)), 1);
        let google = ["link_deleted", "overtaken", "left_drive", "documents"];
        let google = google.map(|name| issue(name, "a", 0, None));
        assert_eq!(none_missing(&file(&google, &[], 0), &BTreeMap::new()), 3);
        // Both are on this computer.
        let left = ["stays_here", "not_compared"].map(|name| issue(name, "a", 0, None));
        assert_eq!(none_missing(&file(&left, &[], 0), &BTreeMap::new()), 2);
        // Only what goes up is refused so.
        let refused = file(&[issue("refused", "a", 0, None)], &[], 0);
        assert_eq!(none_missing(&refused, &BTreeMap::new()), 1);
    }

    /// To fix, to review, waiting.
    fn counted(filed: &[Filed], seen: &BTreeMap<String, i64>, now: i64) -> (u64, u64, u64) {
        let totals = totals(filed, seen, now);
        (totals.to_fix, totals.to_review, totals.waiting)
    }

    /// What only asks or tells keeps no file from syncing: DESIGN §5.3 names these six.
    #[test]
    fn what_waits_for_an_answer_is_no_file_that_cannot_sync() {
        for name in [
            "link_deleted",
            "link_in_trash",
            "left_drive",
            "overtaken",
            "took_along",
            "changed_in_trash",
        ] {
            let filed = file(&[issue(name, "a", 0, None)], &[], 0);
            assert_eq!(apart(&filed, 0), [(filed[0].group, 1, 0)], "{name}");
            for now in [0, LONG + 1] {
                let counted = counted(&filed, &BTreeMap::new(), now);
                assert_eq!(counted, (0, 1, 0), "{name}");
            }
            // It stays in its part of the page, and no file is missing for it.
            assert_eq!(filed[0].section(0), IssueSection::Fix, "{name}");
            assert_eq!(none_missing(&filed, &BTreeMap::new()), 1, "{name}");
        }
        let all = ["refused", "unreadable", "documents", "in_use", "overtaken"];
        let filed = file(&all.map(|name| issue(name, "a", 0, None)), &[], 0);
        assert_eq!(counted(&filed, &BTreeMap::new(), 0), (2, 1, 1));
        // What waited for a day needs the user.
        assert_eq!(counted(&filed, &BTreeMap::new(), LONG + 1), (3, 1, 0));
    }

    #[test]
    fn what_has_a_notification_of_its_own_is_counted_apart() {
        let filed = file(
            &[
                issue("overtaken", "a", 3, None),
                issue("overtaken", "b", 9, None),
                issue("link_deleted", "c.html", 4, None),
                issue("refused", "d", 99, None),
            ],
            &[],
            0,
        );
        assert_eq!(
            apart(&filed, 100),
            [
                (IssueGroup::LinkDeleted, 1, 4),
                (IssueGroup::Overtaken, 2, 9),
            ]
        );
        // The clock was ahead when two of them were filed.
        assert_eq!(
            apart(&filed, 3),
            [
                (IssueGroup::LinkDeleted, 1, 4),
                (IssueGroup::Overtaken, 2, 3),
            ]
        );
    }

    #[test]
    fn files_left_here_need_nobody_until_another_joins() {
        let mut issues = vec![
            issue("only_here", "a/x", 10, None),
            issue("only_here", "a/y", 20, None),
            issue("rename_here", "z", 5, None),
        ];
        let filed = file(&issues, &[], 0);
        let counts = |filed: &[Filed], seen: Option<i64>| {
            let seen = seen.map(|at| ("only_here".to_owned(), at));
            let seen = seen.into_iter().collect();
            (totals(filed, &seen, 30).to_fix, none_missing(filed, &seen))
        };
        assert_eq!(counts(&filed, None), (3, 3));
        // The newest came after the user looked.
        assert_eq!(counts(&filed, Some(15)), (3, 3));
        assert_eq!(counts(&filed, Some(20)), (1, 1));
        issues.push(issue("only_here", "a/new", 40, None));
        assert_eq!(counts(&file(&issues, &[], 0), Some(20)), (4, 4));
        // Having seen another group changes nothing.
        let seen = BTreeMap::from([("rename_here".to_owned(), 99)]);
        assert_eq!(counted(&filed, &seen, 30), (3, 0, 0));
        assert_eq!(counts(&[], Some(20)), (0, 0));
    }

    /// What a site's library does not let the user see or change stays here, and can be left so, each group by itself.
    #[test]
    fn what_a_library_refuses_is_told_until_it_is_left_here() {
        let issues = [
            issue("no_access", "a/x", 10, None),
            issue("read_only_here", "a/y", 10, None),
            issue("checked_out_there", "a/z", 10, None),
        ];
        let filed = file(&issues, &[], 0);
        let groups: Vec<IssueGroup> = filed.iter().map(|one| one.group).collect();
        for group in [
            IssueGroup::NoAccess,
            IssueGroup::ReadOnlyHere,
            IssueGroup::CheckedOutThere,
        ] {
            assert!(groups.contains(&group), "{group:?}");
        }
        let seen = |all: &[&str]| -> BTreeMap<String, i64> {
            all.iter().map(|key| ((*key).to_owned(), 10)).collect()
        };
        assert_eq!(counted(&filed, &seen(&[]), 30), (1, 2, 0));
        assert_eq!(counted(&filed, &seen(&["read_only_here"]), 30), (0, 2, 0));
        assert_eq!(counted(&filed, &seen(&["no_access"]), 30), (1, 1, 0));
        // This one is a notice: it goes once the engine was told that it was read.
        assert_eq!(
            counted(&filed, &seen(&["checked_out_there"]), 30),
            (1, 2, 0)
        );
        assert_eq!(
            notice(IssueGroup::CheckedOutThere),
            Some(Group::CheckedOutThere)
        );
        // Nothing of it is missing here.
        assert_eq!(none_missing(&filed, &seen(&[])), 3);
    }

    #[test]
    fn a_change_that_went_to_the_trash_is_told_until_it_is_read() {
        let mut trashed = issue("changed_in_trash", "a/x", 20, None);
        trashed.trashed = Some("/home/ada/.local/share/Trash/files/x".into());
        trashed.detail = Some("changed at the last moment".to_owned());
        let earlier = issue("changed_in_trash", "a/y", 10, None);
        let mut filed = file(&[trashed, earlier, issue("in_use", "z", 5, None)], &[], 0);
        let trash = IssueGroup::ChangedInTrash;
        assert_eq!(none_missing(&filed, &BTreeMap::new()), 2);
        assert_eq!(newest_of(&filed, trash), Some(20));
        // The user has to know at once, and is told of it with what the engine said.
        assert_eq!(counted(&filed, &BTreeMap::new(), 30), (0, 2, 1));
        let group = &count(&filed, &BTreeMap::new(), 30)[0];
        assert_eq!(group.group, IssueGroup::ChangedInTrash);
        assert_eq!((group.oldest_at, group.newest_at), (Some(10), Some(20)));
        // A new file with the name is not the one in the trash.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a/x"), "").unwrap();
        let which = (IssueGroup::ChangedInTrash, IssueSection::Fix);
        let items = page(&filed, which, None, 9, dir.path(), 30).items;
        assert!(!items[0].local);
        assert_eq!(
            items[0].trashed.as_deref(),
            Some("/home/ada/.local/share/Trash/files/x")
        );
        assert_eq!(
            items[0].detail.as_deref(),
            Some("changed at the last moment")
        );

        // The one that came after what was read stays, and so does every other issue.
        drop_read(&mut filed, &BTreeMap::from([(IssueGroup::Overtaken, 99)]));
        assert_eq!(filed.len(), 3, "another group was read");
        drop_read(&mut filed, &BTreeMap::from([(trash, 10)]));
        assert_eq!(
            (none_missing(&filed, &BTreeMap::new()), filed.len()),
            (1, 2)
        );
        drop_read(&mut filed, &BTreeMap::from([(trash, 20)]));
        assert_eq!((newest_of(&filed, trash), filed.len()), (None, 1));
    }

    #[test]
    fn a_page_says_what_is_here() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("a")).unwrap();
        std::fs::write(dir.path().join("a/x"), "").unwrap();
        let filed = file(
            &[
                issue("still_here", "a/x", 1, None),
                issue("still_here", "a/y", 1, None),
            ],
            &[],
            0,
        );
        let which = (IssueGroup::StillHere, IssueSection::Fix);
        let first = page(&filed, which, None, 1, dir.path(), 2);
        assert!(first.more && first.items[0].local);
        let after = first.items[0].id.clone();
        let second = page(&filed, which, Some(&after), 1, dir.path(), 2);
        assert!(!second.more && !second.items[0].local);
        assert_eq!(second.items[0].name, "y");
        let other = (IssueGroup::StillHere, IssueSection::Info);
        assert_eq!(page(&filed, other, None, 9, dir.path(), 2).items.len(), 0);
    }

    /// A name the drive has is never taken for the way to something outside the folder.
    #[test]
    fn a_name_that_leads_out_of_the_folder_is_not_here() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("OneDrive");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("in"), "").unwrap();
        let outside = dir.path().join("out");
        std::fs::write(&outside, "").unwrap();
        let names = ["in", "../out", "..", ".", "", outside.to_str().unwrap()];
        let filed = file(&[], &names.map(held), 0);
        let which = (IssueGroup::NoPlace, IssueSection::Info);
        let items = page(&filed, which, None, 9, &root, 0).items;
        let here = items.iter().filter(|item| item.local);
        let here: Vec<&str> = here.map(|item| item.name.as_str()).collect();
        assert_eq!((items.len(), here), (names.len(), vec!["in"]));
    }

    proptest! {
        /// Page by page every file comes once, whatever the names and however many are the same.
        #[test]
        fn pages_have_every_file_once(
            paths in proptest::collection::vec("[ab ./]{0,4}", 0..40),
            limit in 1_usize..7,
        ) {
            let entries: Vec<Held> = paths.iter().map(|path| held(path)).collect();
            let filed = file(&[], &entries, 0);
            let which = (IssueGroup::NoPlace, IssueSection::Info);
            let mut after: Option<String> = None;
            let mut names = Vec::new();
            loop {
                let page = page(&filed, which, after.as_deref(), limit, Path::new("/none"), 0);
                names.extend(page.items.iter().map(|item| item.name.clone()));
                after = page.items.last().map(|item| item.id.clone());
                if !page.more {
                    break;
                }
            }
            let mut all = paths;
            all.sort();
            names.sort();
            prop_assert_eq!(names, all);
        }
    }
}
