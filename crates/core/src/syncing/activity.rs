//! What Asya Drive did in a sync folder, as the interface shows it: the engine's last activities,
//! collected over its runs and with many of one kind made one entry (DESIGN §5.7). In memory only:
//! it begins empty when the daemon starts.

use std::{collections::VecDeque, path::Path};

use asya_drive_engine::{Activity, Done};
use asya_drive_ipc::types::{ActivityEntry, ActivityKind, ActivityPage};
use asya_drive_state::Keep;

/// How many entries are kept, the newest.
const KEPT: usize = 1000;

/// From how many files of one kind, in one folder, in one sync, they are one entry.
const TOGETHER: usize = 10;

/// An entry, and which sync it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Kept {
    entry: ActivityEntry,
    run: u64,
    cycle: u64,
}

/// The entries of one account, the newest last.
#[derive(Debug, Default)]
pub(crate) struct Log {
    entries: VecDeque<Kept>,
    last_id: u64,
    /// What the engine gave last, to know what is new.
    given: Vec<Activity>,
    /// Which engine: its cycles count from the beginning again.
    run: u64,
}

/// The path of a file as people read it: the folder it is in, and its name.
pub(crate) fn parts(path: &Path) -> (String, String) {
    let text = |path: &Path| path.to_string_lossy().into_owned();
    let folder = path.parent().map(text).unwrap_or_default();
    let name = path.file_name().map(Path::new).map(text);
    (folder, name.unwrap_or_default())
}

/// How many of `new`, from its beginning, `old` ends with: what was given already.
fn overlap(old: &[Activity], new: &[Activity]) -> usize {
    (1..=new.len().min(old.len()))
        .rev()
        .find(|&count| new[..count] == old[old.len() - count..])
        .unwrap_or(0)
}

impl Log {
    /// Another engine begins: what it gives is new.
    pub(crate) fn begin(&mut self) {
        self.run += 1;
        self.given.clear();
    }

    /// Takes what the engine did last, the newest last; whether there was anything new.
    pub(crate) fn take(&mut self, activity: &[Activity]) -> bool {
        if self.given == activity {
            return false;
        }
        let known = overlap(&self.given, activity);
        for done in &activity[known..] {
            self.add(done);
        }
        self.given = activity.to_vec();
        known < activity.len()
    }

    fn add(&mut self, done: &Activity) {
        let (folder, name) = parts(&done.path);
        let mut entry = ActivityEntry {
            id: 0,
            kind: ActivityKind::Downloaded,
            name: Some(name),
            folder,
            count: 1,
            at: done.at,
            moved_from: None,
            other_name: None,
            opened_by: None,
        };
        entry.kind = match &done.what {
            Done::Downloaded => ActivityKind::Downloaded,
            Done::Updated => ActivityKind::Updated,
            Done::KeptBoth(other) => {
                entry.other_name = Some(parts(other).1);
                ActivityKind::KeptBoth
            }
            Done::FolderMade => ActivityKind::FolderAdded,
            Done::Moved(from) => {
                entry.moved_from = Some(from.to_string_lossy().into_owned());
                ActivityKind::Moved
            }
            Done::Trashed => ActivityKind::Trashed,
            Done::OnlineOnlyRemoved => ActivityKind::OnlineOnlyRemoved,
            Done::AlwaysKept => ActivityKind::AlwaysKept,
            Done::Uploaded => ActivityKind::Uploaded,
            Done::UpdatedThere => ActivityKind::UpdatedThere,
            Done::FolderMadeThere => ActivityKind::FolderAddedThere,
            Done::MovedThere(from) => {
                entry.moved_from = Some(from.to_string_lossy().into_owned());
                ActivityKind::MovedThere
            }
            Done::Recycled => ActivityKind::Recycled,
            Done::Kept => ActivityKind::Kept,
            Done::RemovedHere { stayed } => {
                entry.count = u64::try_from(*stayed).unwrap_or(u64::MAX);
                ActivityKind::RemovedHere
            }
            Done::VersionKept(Keep::Drive) => ActivityKind::KeptRemote,
            Done::VersionKept(Keep::Here) => ActivityKind::KeptLocal,
            _ => ActivityKind::Unknown,
        };
        let kept = Kept {
            entry,
            run: self.run,
            cycle: done.cycle,
        };
        // Each conflict is something to look at, as is what the user made of it, and of a folder that was left out the count says something
        // else.
        let is_single = matches!(
            kept.entry.kind,
            ActivityKind::KeptBoth
                | ActivityKind::KeptRemote
                | ActivityKind::KeptLocal
                | ActivityKind::RemovedHere
        );
        if !is_single && self.join(&kept) {
            return;
        }
        self.push(kept);
    }

    /// Adds what was done at the user's word with the files at `paths`, and not in a sync: many of them are one entry.
    pub(crate) fn note(&mut self, kind: ActivityKind, paths: &[&str], at: i64) {
        let entry = |path: Option<&str>, count| {
            let (folder, name) = path.map(|path| parts(Path::new(path))).unzip();
            ActivityEntry {
                id: 0,
                kind,
                name,
                folder: folder.unwrap_or_default(),
                count,
                at,
                moved_from: None,
                other_name: None,
                opened_by: None,
            }
        };
        let entries = if paths.len() < TOGETHER {
            paths.iter().map(|path| entry(Some(path), 1)).collect()
        } else {
            vec![entry(None, u64::try_from(paths.len()).unwrap_or(u64::MAX))]
        };
        for entry in entries {
            // Of no sync: nothing is ever joined with it.
            self.push(Kept {
                entry,
                run: u64::MAX,
                cycle: 0,
            });
        }
    }

    fn push(&mut self, mut kept: Kept) {
        self.last_id += 1;
        kept.entry.id = self.last_id;
        self.entries.push_back(kept);
        if self.entries.len() > KEPT {
            self.entries.pop_front();
        }
    }

    /// Counts `new` in the entry of its kind, folder and sync, or makes one of them when they are
    /// enough; whether it did.
    fn join(&mut self, new: &Kept) -> bool {
        let is_with = |kept: &Kept| {
            kept.run == new.run
                && kept.cycle == new.cycle
                && kept.entry.kind == new.entry.kind
                && kept.entry.folder == new.entry.folder
        };
        // A sync's entries are the last ones: nothing before the last of another sync counts.
        let begin = self
            .entries
            .iter()
            .rposition(|kept| kept.run != new.run || kept.cycle != new.cycle)
            .map_or(0, |last| last + 1);
        if let Some(group) = self
            .entries
            .range_mut(begin..)
            .find(|kept| is_with(kept) && kept.entry.count > 1)
        {
            group.entry.count += 1;
            group.entry.at = new.entry.at;
            return true;
        }
        let alone = self
            .entries
            .range(begin..)
            .filter(|kept| is_with(kept))
            .count();
        if alone + 1 < TOGETHER {
            return false;
        }
        self.entries.retain(|kept| !is_with(kept));
        let mut group = new.clone();
        group.entry.name = None;
        group.entry.moved_from = None;
        group.entry.count = u64::try_from(alone + 1).unwrap_or(u64::MAX);
        self.push(group);
        true
    }

    /// The files that changed in two places since the entry `after`: how many, and the newest of them.
    pub(crate) fn kept_both_since(&self, after: u64) -> Option<(u64, &ActivityEntry)> {
        let mut found = self
            .entries
            .iter()
            .rev()
            .take_while(|kept| kept.entry.id > after)
            .filter(|kept| kept.entry.kind == ActivityKind::KeptBoth)
            .map(|kept| &kept.entry);
        let newest = found.next()?;
        let more = u64::try_from(found.count()).unwrap_or(u64::MAX);
        Some((more.saturating_add(1), newest))
    }

    /// At most `limit` entries before the one with the id `before`, the newest first.
    pub(crate) fn page(&self, before: Option<u64>, limit: usize) -> ActivityPage {
        let end = before.map_or(self.entries.len(), |before| {
            self.entries.partition_point(|kept| kept.entry.id < before)
        });
        let begin = end.saturating_sub(limit);
        ActivityPage {
            entries: self
                .entries
                .range(begin..end)
                .rev()
                .map(|kept| kept.entry.clone())
                .collect(),
            more: begin > 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn done(what: Done, path: &str, cycle: u64) -> Activity {
        Activity {
            what,
            path: path.into(),
            at: i64::try_from(cycle).unwrap_or(0),
            cycle,
        }
    }

    fn all(log: &Log) -> Vec<ActivityEntry> {
        log.page(None, KEPT).entries
    }

    #[test]
    fn only_what_is_new_is_taken() {
        let mut log = Log::default();
        log.begin();
        let mut given = vec![
            done(Done::Downloaded, "a/x", 1),
            done(Done::Downloaded, "b/y", 1),
        ];
        assert!(log.take(&given));
        assert!(!log.take(&given));
        // The engine keeps only the last ones.
        given.remove(0);
        given.push(done(Done::Trashed, "z", 2));
        assert!(log.take(&given));
        let entries = all(&log);
        let names: Vec<_> = entries
            .iter()
            .map(|entry| (entry.folder.as_str(), entry.name.as_deref()))
            .collect();
        assert_eq!(names, [("", Some("z")), ("b", Some("y")), ("a", Some("x"))]);
        assert_eq!(entries.iter().map(|entry| entry.id).max(), Some(3));
        // Another engine may do the very same.
        log.begin();
        assert!(log.take(&given));
        assert_eq!(all(&log).len(), 5);
    }

    #[test]
    fn ten_of_one_kind_in_one_folder_and_sync_are_one() {
        let mut log = Log::default();
        log.begin();
        let mut given: Vec<_> = (0..9)
            .map(|n| done(Done::Downloaded, &format!("a/{n}"), 1))
            .collect();
        given.push(done(Done::Downloaded, "b/1", 1));
        given.push(done(Done::KeptBoth("a/2 (copy)".into()), "a/2", 1));
        log.take(&given);
        assert_eq!(all(&log).len(), 11);
        given.push(done(Done::Downloaded, "a/9", 1));
        log.take(&given);
        let entries = all(&log);
        assert_eq!(entries.len(), 3);
        assert_eq!((entries[0].count, entries[0].name.as_deref()), (10, None));
        assert_eq!(entries[0].folder, "a");
        let id = entries[0].id;
        assert!(entries[1..].iter().all(|entry| entry.id < id));
        given.push(done(Done::Downloaded, "a/10", 1));
        given.push(done(Done::Downloaded, "a/11", 2));
        log.take(&given);
        let entries = all(&log);
        assert_eq!(entries.len(), 4);
        assert_eq!((entries[1].count, entries[1].id), (11, id));
        let kept_both = entries
            .iter()
            .find(|entry| entry.kind == ActivityKind::KeptBoth);
        assert_eq!(
            kept_both.and_then(|entry| entry.other_name.as_deref()),
            Some("2 (copy)")
        );
    }

    #[test]
    fn each_version_that_was_kept_is_one_entry_that_says_which() {
        let mut log = Log::default();
        log.begin();
        log.take(&[
            done(Done::VersionKept(Keep::Drive), "Work/a", 1),
            done(Done::VersionKept(Keep::Drive), "Work/b", 1),
            done(Done::VersionKept(Keep::Here), "Work/c", 1),
        ]);
        let entries = all(&log);
        let kinds: Vec<_> = entries.iter().map(|entry| entry.kind).collect();
        assert_eq!(
            kinds,
            [
                ActivityKind::KeptLocal,
                ActivityKind::KeptRemote,
                ActivityKind::KeptRemote,
            ]
        );
        assert_eq!(entries[2].name.as_deref(), Some("a"));
    }

    #[test]
    fn each_folder_the_user_left_out_is_one_entry() {
        let mut log = Log::default();
        log.begin();
        let folders = 2 * TOGETHER;
        let mut given: Vec<_> = (0..folders)
            .map(|stayed| done(Done::RemovedHere { stayed }, &format!("Work/{stayed}"), 1))
            .collect();
        given.push(done(Done::UpdatedThere, "Work/b", 1));
        log.take(&given);
        let entries = all(&log);
        assert_eq!(entries.len(), folders + 1);
        assert_eq!(entries[0].kind, ActivityKind::UpdatedThere);
        // However many, and however many files stayed: they never become one.
        for (stayed, entry) in entries[1..].iter().rev().enumerate() {
            assert_eq!(entry.kind, ActivityKind::RemovedHere);
            assert_eq!(entry.folder, "Work");
            assert_eq!(entry.name, Some(stayed.to_string()));
            assert_eq!(entry.count, u64::try_from(stayed).unwrap_or(0));
        }
    }

    #[test]
    fn online_only_files_of_a_folder_that_went_are_one_entry_and_never_the_trash() {
        let mut log = Log::default();
        log.begin();
        let mut given: Vec<_> = (0..TOGETHER)
            .map(|n| done(Done::OnlineOnlyRemoved, &format!("Work/{n}"), 1))
            .collect();
        given.push(done(Done::Trashed, "Work/here", 1));
        log.take(&given);
        let entries = all(&log);
        let shown: Vec<_> = (entries.iter())
            .map(|entry| (entry.kind, entry.count, entry.name.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                (ActivityKind::Trashed, 1, Some("here")),
                (ActivityKind::OnlineOnlyRemoved, TOGETHER as u64, None),
            ]
        );
    }

    #[test]
    fn conflicts_are_counted_from_an_entry_on() {
        let mut log = Log::default();
        log.begin();
        assert_eq!(log.kept_both_since(0), None);
        log.take(&[
            done(Done::KeptBoth("a (copy)".into()), "a", 1),
            done(Done::Uploaded, "b", 1),
            done(Done::KeptBoth("c (copy)".into()), "c", 1),
            done(Done::Uploaded, "d", 1),
        ]);
        let since = |after| {
            log.kept_both_since(after)
                .map(|(count, newest)| (count, newest.id, newest.name.clone()))
        };
        assert_eq!(since(0), Some((2, 3, Some("c".to_owned()))));
        assert_eq!(since(1), Some((1, 3, Some("c".to_owned()))));
        assert_eq!(since(3), None);
    }

    #[test]
    fn what_was_done_on_the_drive_is_told_apart() {
        let mut log = Log::default();
        log.begin();
        log.take(&[
            done(Done::Uploaded, "a/1", 1),
            done(Done::UpdatedThere, "a/2", 1),
            done(Done::FolderMadeThere, "a", 1),
            done(Done::MovedThere("b/3".into()), "a/3", 1),
            done(Done::Recycled, "a/4", 1),
            done(Done::Kept, "a/5", 1),
            done(Done::OnlineOnlyRemoved, "a/6", 1),
            done(Done::AlwaysKept, "a/7", 1),
        ]);
        let kinds: Vec<_> = all(&log)
            .into_iter()
            .map(|entry| (entry.kind, entry.moved_from))
            .collect();
        assert_eq!(
            kinds,
            [
                (ActivityKind::AlwaysKept, None),
                (ActivityKind::OnlineOnlyRemoved, None),
                (ActivityKind::Kept, None),
                (ActivityKind::Recycled, None),
                (ActivityKind::MovedThere, Some("b/3".to_owned())),
                (ActivityKind::FolderAddedThere, None),
                (ActivityKind::UpdatedThere, None),
                (ActivityKind::Uploaded, None),
            ]
        );
    }

    #[test]
    fn pages_go_back_in_time_and_old_entries_go() {
        let mut log = Log::default();
        for cycle in 1..=(KEPT as u64 + 5) {
            log.begin();
            log.take(&[done(Done::Moved("old".into()), "new", cycle)]);
        }
        let first = log.page(None, 3);
        assert!(first.more);
        assert_eq!(first.entries[0].id, KEPT as u64 + 5);
        assert_eq!(first.entries[0].moved_from.as_deref(), Some("old"));
        let next = log.page(first.entries.last().map(|entry| entry.id), 2);
        assert_eq!(next.entries[0].id, KEPT as u64 + 2);
        let last = log.page(Some(7), 100);
        assert_eq!((last.entries.len(), last.more), (1, false));
        assert_eq!(last.entries[0].id, 6);
    }
}
