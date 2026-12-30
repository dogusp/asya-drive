//! What the interface gives of a safety stop, worked out once for each: a stop can be about a hundred
//! thousand files, any program may ask about it, and the window reads the list page by page.

use std::{cmp::Reverse, sync::Arc};

use asya_drive_engine::StopFile as EngineFile;
use asya_drive_ipc::types::{SafetyStop, StopFile, StopFilePage, StopSort};

use super::activity::parts;

/// What was worked out of the last stop that was asked about. A stop's number stands for exactly its
/// files, so nothing here goes out of date.
#[derive(Debug, Default)]
pub(super) struct Listed {
    stop: Option<u64>,
    /// The stop as the interface gives it.
    pub(super) summary: Option<SafetyStop>,
    /// Its files with their sizes, as they were last sorted.
    pub(super) files: Option<(StopSort, Arc<Vec<StopFile>>)>,
}

impl Listed {
    /// What is known of the stop with the number `stop`.
    pub(super) fn of(&mut self, stop: u64) -> &mut Self {
        if self.stop != Some(stop) {
            self.clear();
            self.stop = Some(stop);
        }
        self
    }

    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// The files of a stop as the interface gives them; `sizes` are theirs, in the same order.
pub(super) fn listed(files: &[EngineFile], sizes: &[Option<u64>]) -> Vec<StopFile> {
    files
        .iter()
        .enumerate()
        .map(|(at, file)| {
            let (folder, name) = parts(&file.path);
            StopFile {
                name,
                folder,
                size: sizes.get(at).copied().flatten(),
                online_only: file.online,
            }
        })
        .collect()
}

pub(super) fn sort(files: &mut [StopFile], by: StopSort) {
    match by {
        StopSort::Name => {
            files.sort_by(|a, b| (&a.name, &a.folder).cmp(&(&b.name, &b.folder)));
        }
        StopSort::Folder => {
            files.sort_by(|a, b| (&a.folder, &a.name).cmp(&(&b.folder, &b.name)));
        }
        StopSort::Size => files.sort_by(|a, b| {
            (Reverse(a.size), &a.name, &a.folder).cmp(&(Reverse(b.size), &b.name, &b.folder))
        }),
    }
}

/// At most `limit` of `files` from the one at `offset` on.
pub(super) fn page(files: &[StopFile], offset: usize, limit: usize) -> StopFilePage {
    let rest = files.get(offset..).unwrap_or_default();
    StopFilePage {
        files: rest.iter().take(limit).cloned().collect(),
        more: rest.len() > limit,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use asya_drive_state::ItemId;

    use super::*;

    fn files() -> Vec<StopFile> {
        let file = |path: &str| EngineFile {
            id: ItemId::new(path).unwrap(),
            path: path.into(),
            online: Some(false),
        };
        let files = [file("b/1"), file("a/2"), file("a/3")];
        listed(&files, &[Some(5), None, Some(9)])
    }

    #[test]
    fn the_files_of_a_stop_are_sorted_as_asked() {
        let mut files = files();
        // One after the other, as the window asks for them.
        let mut names = |by| -> Vec<String> {
            sort(&mut files, by);
            files.iter().map(|file| file.name.clone()).collect()
        };
        assert_eq!(names(StopSort::Name), ["1", "2", "3"]);
        assert_eq!(names(StopSort::Folder), ["2", "3", "1"]);
        // One whose size is not known comes last.
        assert_eq!(names(StopSort::Size), ["3", "1", "2"]);
    }

    #[test]
    fn a_page_has_what_is_left() {
        let files = files();
        let first = page(&files, 0, 2);
        assert_eq!((first.files.len(), first.more), (2, true));
        let last = page(&files, 2, 2);
        assert_eq!((last.files.len(), last.more), (1, false));
        for beyond in [3, usize::MAX] {
            let none = page(&files, beyond, 2);
            assert_eq!((none.files.len(), none.more), (0, false));
        }
    }

    #[test]
    fn nothing_of_one_stop_is_given_for_another() {
        let mut known = Listed::default();
        known.of(1).files = Some((StopSort::Name, Arc::new(files())));
        assert!(known.of(1).files.is_some());
        assert!(known.of(2).files.is_none());
        assert!(known.of(1).files.is_none());
    }
}
