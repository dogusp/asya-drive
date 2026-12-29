//! What is waiting to be reported, and until when: bounded in memory and in time.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{options::Timing, report::Depth};

/// More changed names than this in one folder: look at the whole folder.
const MOST_NAMES: usize = 1_000;
/// More changed places than this in all: look at everything.
const MOST_PLACES: usize = 20_000;
/// A time so far off that it never comes, yet can be reckoned with.
const FOREVER: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);

/// `at + by`, which must not overflow: the times can be set to anything.
pub(super) fn after(at: Instant, by: Duration) -> Instant {
    at + by.min(FOREVER)
}

/// How far to look at a changed place; of two the further.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Far {
    /// This name.
    Name,
    /// This name, and when a folder has it everything in it: that came with it, and nobody says so.
    Came,
    /// The names in this folder.
    In,
    /// Everything below.
    Below,
}

#[derive(Debug, Default)]
pub(super) struct Places {
    is_everything: bool,
    changed: BTreeMap<PathBuf, Far>,
    /// The first and the last change that waits.
    span: Option<(Instant, Instant)>,
    /// When something was written last, or may have been.
    written: Option<Instant>,
}

impl Places {
    pub(super) fn changed(&mut self, path: PathBuf, now: Instant) {
        self.add(path, Far::Name, now);
    }

    pub(super) fn came(&mut self, path: PathBuf, now: Instant) {
        self.add(path, Far::Came, now);
    }

    pub(super) fn inside(&mut self, path: PathBuf, now: Instant) {
        self.add(path, Far::In, now);
    }

    pub(super) fn below(&mut self, path: PathBuf, now: Instant) {
        self.add(path, Far::Below, now);
    }

    pub(super) fn everything(&mut self, now: Instant) {
        self.touch(now);
        self.is_everything = true;
        self.changed.clear();
    }

    fn touch(&mut self, now: Instant) {
        self.written = Some(now);
        self.span = Some(self.span.map_or((now, now), |(first, _)| (first, now)));
    }

    fn add(&mut self, path: PathBuf, far: Far, now: Instant) {
        // The sync folder itself: nothing about its own name, and its content is everything.
        if path.as_os_str().is_empty() && far != Far::In {
            if far > Far::Name {
                self.everything(now);
            }
            return;
        }
        self.touch(now);
        if self.is_everything {
            return;
        }
        let before = self.changed.entry(path).or_insert(far);
        *before = far.max(*before);
        if self.changed.len() > MOST_PLACES {
            self.everything(now);
        }
    }

    /// When the places may be reported, if there are any.
    pub(super) fn due(&self, timing: &Timing) -> Option<Instant> {
        let (first, last) = self.span?;
        Some(after(last, timing.settle).min(after(first, timing.longest)))
    }

    /// Whether a file changed lately may still be written to.
    pub(super) fn more_open(&self, timing: &Timing, now: Instant) -> bool {
        self.written
            .is_some_and(|at| now < after(at, timing.open_quiet))
    }

    /// Takes the places; `None` stands for everything. `is_folder` says what is there now.
    pub(super) fn take(
        &mut self,
        is_folder: impl Fn(&Path) -> bool,
    ) -> Option<Vec<(PathBuf, Depth)>> {
        self.span = None;
        if std::mem::take(&mut self.is_everything) {
            return None;
        }
        let changed = std::mem::take(&mut self.changed);
        let mut names: HashMap<PathBuf, usize> = HashMap::new();
        for path in changed.keys() {
            let folder = path.parent().unwrap_or(Path::new("")).to_owned();
            *names.entry(folder).or_default() += 1;
        }
        names.retain(|_, count| *count > MOST_NAMES);
        let mut places = Vec::with_capacity(changed.len());
        for (path, far) in changed {
            let depth = match far {
                Far::Below => Depth::Tree,
                Far::Came if is_folder(&path) => Depth::Tree,
                Far::In => Depth::Folder,
                Far::Name | Far::Came => Depth::Entry,
            };
            let is_covered = depth == Depth::Entry
                && path
                    .parent()
                    .is_some_and(|folder| names.contains_key(folder));
            if !is_covered {
                places.push((path, depth));
            }
        }
        places.extend(names.into_keys().map(|folder| (folder, Depth::Folder)));
        Some(places)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(places: &mut Places, folders: &[&str]) -> Option<Vec<(String, Depth)>> {
        let mut taken =
            places.take(|path| folders.iter().any(|folder| Path::new(folder) == path))?;
        taken.sort();
        let text = |path: PathBuf| path.to_str().unwrap().to_owned();
        Some(
            taken
                .into_iter()
                .map(|(path, depth)| (text(path), depth))
                .collect(),
        )
    }

    #[test]
    fn a_report_waits_for_quiet_but_not_forever() {
        let (start, timing) = (Instant::now(), Timing::default());
        let mut places = Places::default();
        assert_eq!(places.due(&timing), None);
        places.changed("a".into(), start);
        assert_eq!(places.due(&timing), Some(start + timing.settle));
        for tick in 0..100 {
            places.changed("a".into(), start + timing.settle * tick / 2);
        }
        assert_eq!(places.due(&timing), Some(start + timing.longest));
        assert_eq!(taken(&mut places, &[]).unwrap().len(), 1);
        assert_eq!(places.due(&timing), None);
    }

    #[test]
    fn only_a_folder_that_came_is_looked_at_with_all_that_is_in_it() {
        let now = Instant::now();
        let mut places = Places::default();
        places.came("new".into(), now);
        places.came("file".into(), now);
        places.changed("old".into(), now);
        // The further of two, in whatever order they come.
        places.changed("new".into(), now);
        places.changed("deep".into(), now);
        places.below("deep".into(), now);
        places.inside("short".into(), now);
        assert_eq!(
            taken(&mut places, &["new", "old"]).unwrap(),
            [
                ("deep".to_owned(), Depth::Tree),
                ("file".to_owned(), Depth::Entry),
                ("new".to_owned(), Depth::Tree),
                ("old".to_owned(), Depth::Entry),
                ("short".to_owned(), Depth::Folder),
            ]
        );
        assert_eq!(taken(&mut places, &[]), Some(Vec::new()));
    }

    #[test]
    fn the_sync_folder_itself_is_everything_or_nothing() {
        let now = Instant::now();
        let mut places = Places::default();
        places.changed(PathBuf::new(), now);
        assert_eq!(places.due(&Timing::default()), None);
        for how in [Places::came, Places::below] {
            how(&mut places, PathBuf::new(), now);
            places.changed("a".into(), now);
            assert_eq!(taken(&mut places, &[]), None);
            assert_eq!(taken(&mut places, &[]), Some(Vec::new()));
        }
        places.inside(PathBuf::new(), now);
        assert_eq!(
            taken(&mut places, &[]).unwrap(),
            [(String::new(), Depth::Folder)]
        );
    }

    #[test]
    fn places_are_bounded_and_none_is_lost_for_it() {
        let now = Instant::now();
        let mut places = Places::default();
        for n in 0..=MOST_NAMES {
            places.changed(format!("many/{n}").into(), now);
        }
        places.came("many/folder".into(), now);
        places.changed("few/a".into(), now);
        assert_eq!(
            taken(&mut places, &["many/folder"]).unwrap(),
            [
                ("few/a".to_owned(), Depth::Entry),
                ("many".to_owned(), Depth::Folder),
                ("many/folder".to_owned(), Depth::Tree),
            ]
        );
        for n in 0..=MOST_PLACES {
            places.changed(format!("{n}/a").into(), now);
        }
        places.changed("b".into(), now);
        assert!(places.changed.is_empty());
        assert_eq!(taken(&mut places, &[]), None);
    }

    #[test]
    fn what_was_written_lately_may_be_open() {
        let (now, timing) = (Instant::now(), Timing::default());
        let mut places = Places::default();
        assert!(!places.more_open(&timing, now));
        places.changed("a".into(), now);
        drop(places.take(|_| false));
        assert!(places.more_open(&timing, now + timing.open_quiet / 2));
        assert!(!places.more_open(&timing, now + timing.open_quiet));
    }
}
