//! Which folders of the drive are not in a folder on this computer, for a setup that has to be finished
//! again (DESIGN §19.6): the record of what the user had left out is lost, and what is not there most
//! likely was.
//!
//! A folder that is said to be absent starts unchecked in the window, and the user would not get it. So a
//! folder counts as present, and stays checked, wherever there is a sign that it was not left out:
//!
//! - All folders, unless the chosen one is the account's folder of before: the same one, with the account's
//!   own marker, and no copy of it. A backup has a "Documents" too.
//! - All folders, unless that folder was once in step with the last choice of folders. Before that what is
//!   missing had perhaps only not come down yet.
//! - All folders, unless the drive's tree is whole and at rest, and stays the same during the look; and when
//!   none of the drive's is there.
//! - A folder that is new on the drive, or was changed there, since both sides were last in step, with a day
//!   ([`CLOCKS`]) for clocks that differ, and one whose time the drive does not say.
//! - A name that the disk or the drive may write otherwise: in capitals or not, composed or not, without the
//!   spaces and dots at its ends, and with another character for one that OneDrive forbids. Beside a name on
//!   the disk that is no text, one of the drive with other letters than ASCII is not looked for: it can be it.
//! - A name something else has, such as a link or a file, or several folders at once, here or on the drive;
//!   what is on another disk; and what has too long a path for this computer. Nothing below these is looked at.
//! - What is in a folder that cannot be read.
//!
//! **What still slips through**, as there is no sign of it: a folder the user renamed or moved on one side only
//! while Asya Drive did not run, or deleted here, is named although it was not left out. The services do not
//! promise that a folder's time tells of a new name or place. Google's is what the device said that made the
//! folder, so one that was copied there with an old time is named too. Nothing is lost by it: the
//! folder stays on the drive, and the page says that such ones can be among those that are unchecked.
//!
//! Only the topmost ones are named. The look follows the folders that are in both places, reads names and no
//! files, and has a time of its own: what it did not come to counts as present too, and is told with `more`.

use std::{
    collections::HashMap,
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use asya_drive_ipc::types::{AbsentFolder, EXCLUDED_MAX};
use asya_drive_local::{Name, PATH_MAX, RootProblem, RootRecord, SyncRoot, file_system_at};
use asya_drive_state::{DriveId, Error as StateError, ItemId, Subfolder, Tree};
use tracing::debug;

use super::record::FolderState;
use crate::{
    Running,
    tree::{AccountTree, TreeError},
};

/// How many folders are looked at in one turn.
const AT_ONCE: usize = 200;

/// What part of the time a disk has to answer in a look may take.
const SHARE: f32 = 0.3;

/// What a disk gets beyond that to end the name it is at.
const LAST_NAME: Duration = Duration::from_millis(500);

/// How far this computer's clock and the drive's may be apart, in milliseconds: a day, as a clock set to a
/// wrong time zone is off by many hours.
const CLOCKS: i64 = 24 * 60 * 60 * 1000;

/// How much the answer may hold of ids, in bytes: enough for as many folders as are named, each some fifteen
/// folders deep, and far below what a message on the bus may have.
const ROOM: usize = 8 * 1024 * 1024;

/// What an id or a list of them needs in a message beside its letters, at most.
const FRAME: usize = 16;

/// The account's folder of before, as the account file still knows it.
#[derive(Debug, Clone, Copy)]
struct Before {
    root: RootRecord,
    /// When it was last in step, seconds since 1970.
    in_step: i64,
}

impl Before {
    /// Whether the folder at `path` is that one. **This blocks.**
    fn is_at(&self, path: &Path) -> bool {
        // The account file has the round it was bound with, and the marker a later one by now. One with an
        // earlier round is a copy of the whole disk.
        matches!(
            SyncRoot::open(path, self.root),
            Ok(_) | Err(RootProblem::Newer)
        )
    }

    /// Before when a folder of the drive has to be unchanged, in milliseconds since 1970.
    fn unchanged_since(&self) -> i64 {
        self.in_step.saturating_mul(1000).saturating_sub(CLOCKS)
    }
}

/// A folder of the drive.
#[derive(Debug, Clone)]
struct There {
    folder: Subfolder,
    /// The drive had it, as it is, when both sides were last in step.
    is_old: bool,
}

/// The folders of the drive that are not in a folder here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Absent {
    /// The topmost ones.
    pub(super) folders: Vec<AbsentFolder>,
    /// There may be more.
    pub(super) more: bool,
}

/// A letter as it is compared: one that cannot be in a name on OneDrive, and the wide one that programs
/// write in its place, are the underscore that people put there.
fn plain(letter: char) -> char {
    match letter {
        '"' | '*' | ':' | '<' | '>' | '?' | '|' | '\\' | '\u{ff02}' | '\u{ff0a}' | '\u{ff0f}'
        | '\u{ff1a}' | '\u{ff1c}' | '\u{ff1e}' | '\u{ff1f}' | '\u{ff3c}' | '\u{ff5c}' => '_',
        letter => letter,
    }
}

/// What two names share that can be the same one, written otherwise. `None` for one that is no name here.
fn key(name: &str) -> Option<String> {
    let written: String = name.chars().map(plain).collect();
    let bare = written.trim_start().trim_end_matches([' ', '.']);
    let bare = if bare.is_empty() {
        written.as_str()
    } else {
        bare
    };
    Name::from_disk(bare).ok()?.clash_key()
}

/// What a folder here has with a name of the drive.
#[derive(Debug, PartialEq, Eq)]
enum Has<'a> {
    Nothing,
    /// One folder, which is called this.
    Folder(&'a OsStr),
    /// Something, or nobody can tell.
    Something,
}

/// The names in a folder here.
#[derive(Debug, Default)]
struct Names {
    /// By [`key`]: the name, and whether it is a folder; `None` when several have the key.
    known: HashMap<String, Option<(OsString, bool)>>,
    /// One of them is no text, so nobody can tell which letters it was to have.
    unclear: bool,
}

impl Names {
    /// Those in `folder`; `None` when `until` came first. **This blocks.**
    fn read(folder: &Path, until: Instant) -> io::Result<Option<Self>> {
        let mut names = Self::default();
        for entry in std::fs::read_dir(folder)? {
            if Instant::now() >= until {
                return Ok(None);
            }
            let entry = entry?;
            // Of a link this says that it is one.
            let is_folder = entry.file_type().is_ok_and(|kind| kind.is_dir());
            names.add(entry.file_name(), is_folder);
        }
        Ok(Some(names))
    }

    fn add(&mut self, name: OsString, is_folder: bool) {
        match name.to_str().map(key) {
            Some(Some(key)) => {
                self.known
                    .entry(key)
                    .and_modify(|known| *known = None)
                    .or_insert(Some((name, is_folder)));
            }
            // The drive has none that is no name here.
            Some(None) => {}
            None => self.unclear = true,
        }
    }

    /// What is here for a folder of the drive with this name and [`key`].
    fn has(&self, name: &str, key: &str) -> Has<'_> {
        match self.known.get(key) {
            Some(Some((name, true))) => Has::Folder(name),
            Some(_) => Has::Something,
            None if self.unclear && !name.is_ascii() => Has::Something,
            None => Has::Nothing,
        }
    }
}

/// A folder of the drive the look went into, and the way to it.
#[derive(Debug)]
struct Way {
    id: ItemId,
    /// The folder it is in; `None` for the drive's top folder.
    above: Option<Arc<Way>>,
}

/// The ids on the `way`, from the top down.
fn ids(way: Option<&Arc<Way>>) -> Vec<String> {
    let folders = std::iter::successors(way, |way| way.above.as_ref());
    let mut ids: Vec<String> = folders.map(|way| way.id.as_str().to_owned()).collect();
    ids.reverse();
    ids
}

/// A folder that is in both places, to go on with.
#[derive(Debug)]
struct Open {
    /// Its id on the drive.
    id: ItemId,
    /// Where it is here.
    path: PathBuf,
    /// Itself, as the way to what is in it; `None` for the drive's top folder.
    way: Option<Arc<Way>>,
}

/// A look through a folder here, beside the drive's tree.
#[derive(Debug)]
struct Look {
    until: Instant,
    /// How many absent folders are named.
    limit: usize,
    /// How many bytes their ids may still take.
    room: usize,
    /// The file system of the folder itself.
    device: Option<u64>,
    /// One of the drive's folders is here.
    found: bool,
    absent: Absent,
}

impl Look {
    fn new(until: Instant, limit: usize) -> Self {
        Self {
            until,
            limit,
            room: ROOM,
            device: None,
            found: false,
            absent: Absent {
                folders: Vec::new(),
                more: false,
            },
        }
    }

    /// Whether it ends before all was seen; it is noted then.
    fn is_over(&mut self) -> bool {
        self.absent.more |= Instant::now() >= self.until;
        self.absent.more
    }

    /// Names the folder `id`, which is in the last one of `way`, unless there is no room for it.
    fn name(&mut self, id: &ItemId, way: Option<&Arc<Way>>) {
        let folder = AbsentFolder {
            id: id.as_str().to_owned(),
            above: ids(way),
        };
        let letters: usize = folder.above.iter().map(|id| id.len() + FRAME).sum();
        let size = letters + folder.id.len() + 2 * FRAME;
        match self.room.checked_sub(size) {
            Some(room) if self.absent.folders.len() < self.limit => {
                self.room = room;
                self.absent.folders.push(folder);
            }
            _ => self.absent.more = true,
        }
    }

    /// Looks for the drive's folders `below` in the folder `open`, and gives those to go on with: they are
    /// here, and have folders of their own. **This blocks.**
    fn level(&mut self, open: &Open, below: &[There]) -> Vec<Open> {
        let (at, way) = (open.path.as_path(), open.way.as_ref());
        let mut next = Vec::new();
        if self.is_over() {
            return next;
        }
        let names = match Names::read(at, self.until) {
            Ok(Some(names)) => names,
            Ok(None) => {
                self.absent.more = true;
                return next;
            }
            Err(error) => {
                debug!(%error, "cannot read a folder that is compared with the drive");
                return next;
            }
        };
        let keys: Vec<Option<String>> = below
            .iter()
            .map(|There { folder, .. }| {
                // One that cannot be here by its name was not left out for not being here.
                Name::from_remote(&folder.name).ok()?;
                key(&folder.name)
            })
            .collect();
        let mut same = HashMap::<&str, usize>::new();
        for key in keys.iter().flatten() {
            *same.entry(key).or_default() += 1;
        }
        for (There { folder, is_old }, key) in below.iter().zip(&keys) {
            let Some(key) = key else { continue };
            // Of several with one name none came down.
            let is_only = same.get(key.as_str()) == Some(&1);
            let fits = at.as_os_str().len() + 1 + folder.name.len() <= PATH_MAX;
            match names.has(&folder.name, key) {
                Has::Something => {}
                Has::Nothing if !(is_only && fits && *is_old) => {}
                Has::Nothing => self.name(&folder.id, way),
                Has::Folder(name) => {
                    self.found = true;
                    let path = at.join(name);
                    if folder.has_subfolders && is_only && self.is_on_the_disk(&path) {
                        let itself = Way {
                            id: folder.id.clone(),
                            above: way.cloned(),
                        };
                        next.push(Open {
                            id: folder.id.clone(),
                            path,
                            way: Some(Arc::new(itself)),
                        });
                    }
                }
            }
        }
        next
    }

    fn is_on_the_disk(&self, path: &Path) -> bool {
        file_system_at(path).is_some_and(|device| Some(device) == self.device)
    }
}

/// The drive's top folder, and the number of the tree; `None` while the tree is not whole or not at rest.
fn top(tree: &Tree<'_>) -> Result<Option<(u64, ItemId)>, StateError> {
    tree.consistent(|tree| {
        let status = tree.status()?;
        let root = tree.root()?.filter(|_| status.settled());
        Ok(root.map(|root| (status.revision, root.id)))
    })
}

/// The folders in `folder`.
fn folders_in(tree: &Tree<'_>, since: i64, folder: &ItemId) -> Result<Vec<There>, StateError> {
    let mut there = Vec::new();
    for folder in tree.subfolders(folder, None, usize::MAX)? {
        let modified = tree.item(&folder.id)?.and_then(|item| item.modified_ms);
        let is_old = modified.is_some_and(|at| at < since);
        there.push(There { folder, is_old });
    }
    Ok(there)
}

/// The folders in each of `folders`, while the tree is still the one with the number `revision`. Those that were
/// changed at `since` or later, in milliseconds since 1970, are not old.
fn below(
    tree: &Tree<'_>,
    revision: u64,
    since: i64,
    folders: &[ItemId],
) -> Result<Option<Vec<Vec<There>>>, StateError> {
    tree.consistent(|tree| {
        let status = tree.status()?;
        if !status.settled() || status.revision != revision {
            return Ok(None);
        }
        let below = folders.iter().map(|folder| folders_in(tree, since, folder));
        below.collect::<Result<_, _>>().map(Some)
    })
}

impl Running {
    /// The folders of `account`'s drive that are not in the folder `root`, when its setup has to be finished
    /// again; `None` when nobody can tell.
    pub(super) async fn absent(&self, account: &str, root: &Path) -> Option<Absent> {
        self.look(account, root)
            .await
            .inspect_err(|error| {
                debug!(%account, %error, "cannot tell which folders of the drive are not here");
            })
            .ok()
            .flatten()
    }

    async fn look(&self, account: &str, root: &Path) -> Result<Option<Absent>, TreeError> {
        let Some(before) = self.folder_before(account) else {
            return Ok(None);
        };
        let Some((tree, drive)) = self.drive_now(account) else {
            return Ok(None);
        };
        let Some(start) = tree.read(drive.clone(), top).await? else {
            return Ok(None);
        };
        self.look_for_folders((&tree, &drive), start, before, root)
            .await
    }

    /// The folder `account` had, when the user has to confirm it again and it had been in step.
    fn folder_before(&self, account: &str) -> Option<Before> {
        self.shared.with(|state| {
            let folder = state.visible(account)?.record.folder.as_ref()?;
            let before = Before {
                root: folder.root()?,
                in_step: folder.in_step?,
            };
            // A clock that has gone back since says nothing.
            let is_past = before.in_step <= crate::unix_now();
            (folder.state == FolderState::Again && is_past).then_some(before)
        })
    }

    /// Goes from the drive's top folder on, which `start` has with the number of the tree.
    async fn look_for_folders(
        &self,
        (tree, drive): (&Arc<AccountTree>, &DriveId),
        (revision, id): (u64, ItemId),
        before: Before,
        root: &Path,
    ) -> Result<Option<Absent>, TreeError> {
        let since = before.unchanged_since();
        let until = Instant::now() + self.shared.env.timing.engine_end.mul_f32(SHARE);
        let mut look = Look::new(until, EXCLUDED_MAX);
        let mut open = vec![Open {
            id,
            path: root.to_owned(),
            way: None,
        }];
        while !open.is_empty() && !look.is_over() {
            let turn = open.split_off(open.len().saturating_sub(AT_ONCE));
            let ids: Vec<ItemId> = turn.iter().map(|open| open.id.clone()).collect();
            let read = tree.read(drive.clone(), move |tree| {
                below(tree, revision, since, &ids)
            });
            let Some(levels) = read.await? else {
                return Ok(None);
            };
            let top = root.to_owned();
            let left = until.saturating_duration_since(Instant::now()) + LAST_NAME;
            let looked = self.in_folder_within(left, root.to_owned(), move || {
                if look.device.is_none() {
                    look.device = file_system_at(&top).filter(|_| before.is_at(&top));
                    look.device?;
                }
                let mut next = Vec::new();
                for (open, below) in turn.iter().zip(&levels) {
                    next.extend(look.level(open, below));
                }
                Some((look, next))
            });
            // Its disk does not answer any more, or it is another folder.
            let Ok(Some((so_far, next))) = looked.await else {
                return Ok(None);
            };
            look = so_far;
            open.extend(next);
        }
        Ok(look.found.then_some(look.absent))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::fs;

    use asya_drive_state::{
        DeltaItem, DeltaLink, DeltaPage, ItemKind, PageLink, RemoteEntry, Store,
    };
    use proptest::prelude::*;

    use super::*;
    use crate::testing::Session;
    use crate::testing::{link, private_folder};
    use crate::{
        databases::tests::shared_at, file::tests::record, shared::Live,
        syncing::record::FolderRecord,
    };

    fn folder(number: usize, name: &str) -> There {
        There {
            folder: Subfolder {
                id: ItemId::new(&number.to_string()).unwrap(),
                name: name.to_owned(),
                has_subfolders: true,
            },
            is_old: true,
        }
    }

    /// The folder at `path`, as the drive's top folder.
    fn open(path: &Path) -> Open {
        Open {
            id: ItemId::new("ROOT").unwrap(),
            path: path.to_owned(),
            way: None,
        }
    }

    fn ids_of(absent: &Absent) -> Vec<&str> {
        let folders = absent.folders.iter();
        folders.map(|folder| folder.id.as_str()).collect()
    }

    fn look(limit: usize) -> Look {
        Look::new(Instant::now() + Duration::from_secs(60), limit)
    }

    /// Which of the drive's folders `there` are absent in a folder with the folders `here`, and in which of
    /// those here the look goes on.
    fn compared(here: &[&str], there: &[&str]) -> (Vec<String>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        for name in here {
            fs::create_dir(dir.path().join(name)).unwrap();
        }
        look_at(dir.path(), there)
    }

    fn look_at(dir: &Path, there: &[&str]) -> (Vec<String>, Vec<String>) {
        let mut look = look(100);
        look.device = file_system_at(dir);
        let folders = there.iter().enumerate();
        let folders: Vec<There> = folders.map(|(at, name)| folder(at, name)).collect();
        let next = look.level(&open(dir), &folders);
        let next = next.iter().map(|open| {
            let name = open.path.file_name().unwrap();
            name.to_str().unwrap().to_owned()
        });
        let absent = ids_of(&look.absent).into_iter();
        let absent = absent.map(|id| there[id.parse::<usize>().unwrap()].to_owned());
        (absent.collect(), next.collect())
    }

    fn none() -> Vec<String> {
        Vec::new()
    }

    #[test]
    fn what_is_not_here_is_absent_and_the_rest_is_followed() {
        let (absent, next) = compared(&["Work", "Mine"], &["Old", "Work"]);
        assert_eq!(
            (absent, next),
            (vec!["Old".to_owned()], vec!["Work".to_owned()])
        );
    }

    #[test]
    fn a_name_that_is_written_otherwise_is_here() {
        for (here, there) in [
            ("photos", "Photos"),
            ("Cafe\u{301}", "Café"),
            ("CAFÉ", "cafe\u{301}"),
            ("Notes ", "Notes"),
            ("Notes.", "Notes"),
            (" Notes", "Notes"),
            ("a:b", "a_b"),
            ("a\u{ff1a}b", "a_b"),
            ("What?", "What\u{ff1f}"),
        ] {
            if cfg!(windows) && (here.ends_with([' ', '.']) || here.contains([':', '?'])) {
                // No folder has such a name there.
                continue;
            }
            let (absent, next) = compared(&[here], &[there]);
            assert_eq!((absent, next), (none(), vec![here.to_owned()]), "{here:?}");
        }
        // Another letter is another name.
        let (absent, _) = compared(&["Cafe"], &["Café"]);
        assert_eq!(absent, ["Café"]);
    }

    /// Google Drive has several folders of one name, and Linux tells capitals apart.
    #[test]
    fn of_several_that_can_be_meant_none_is_absent_or_followed() {
        assert_eq!(compared(&["Work"], &["Work", "work"]), (none(), none()));
        assert_eq!(compared(&["Work"], &["Work", "Work"]), (none(), none()));
        #[cfg(target_os = "linux")]
        assert_eq!(compared(&["Work", "work"], &["Work"]), (none(), none()));
        // None of them came down, for their name.
        assert_eq!(compared(&[], &["Work", "Work"]), (none(), none()));
        assert_eq!(compared(&[], &["Work", "work"]), (none(), none()));
    }

    #[test]
    fn a_name_that_cannot_be_here_is_not_absent() {
        let long = "x".repeat(300);
        let there = ["a/b", "..", "", ".asya-drive-root", long.as_str()];
        assert_eq!(compared(&["Work"], &there), (none(), none()));
    }

    #[test]
    fn a_folder_that_came_or_changed_since_is_not_absent() {
        let dir = tempfile::tempdir().unwrap();
        let mut new = folder(1, "New");
        new.is_old = false;
        let mut look = look(3);
        look.level(&open(dir.path()), &[new, folder(2, "Old")]);
        assert_eq!(ids_of(&look.absent), ["2"]);
    }

    #[test]
    fn a_folder_whose_path_would_be_too_long_is_not_absent() {
        let dir = crate::testing::temporary_folder();
        // The same folder, by a path as long as one can be that takes a name of three more letters.
        let mut long = dir.path().as_os_str().to_owned();
        while long.len() + 5 <= PATH_MAX - 3 {
            long.push("/.");
        }
        long.push("/".repeat(PATH_MAX - 4 - long.len()));
        assert_eq!(long.len() + 1 + 3, PATH_MAX);
        let mut look = look(3);
        let below = [folder(1, "abc"), folder(2, "abcd")];
        look.level(&open(Path::new(&long)), &below);
        assert_eq!(ids_of(&look.absent), ["1"]);
    }

    #[test]
    fn something_else_with_the_name_stands_for_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| dir.path().join(name);
        fs::create_dir(at("Real")).unwrap();
        link(&at("Real"), &at("Link"));
        link(&at("nowhere"), &at("Dead"));
        fs::write(at("File"), "").unwrap();
        let there = ["Real", "Link", "Dead", "File", "None"];
        let (absent, next) = look_at(dir.path(), &there);
        assert_eq!(
            (absent, next),
            (vec!["None".to_owned()], vec!["Real".to_owned()])
        );
    }

    /// Windows is asked for names as text only.
    #[cfg(unix)]
    #[test]
    fn a_name_that_is_no_text_can_be_one_with_other_letters() {
        let mut names = Names::default();
        names.add(
            asya_drive_portable::os_name(b"Gr\xfc\xdfe").into_owned(),
            true,
        );
        let has = |name: &str| names.has(name, &key(name).unwrap());
        assert_eq!(has("Grüße"), Has::Something);
        assert_eq!(has("What\u{ff1f}"), Has::Something);
        // One of plain letters would be written as it is.
        assert_eq!(has("Work"), Has::Nothing);
    }

    #[test]
    fn nothing_is_said_of_a_folder_that_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            look_at(&dir.path().join("none"), &["Work"]),
            (none(), none())
        );
    }

    /// What is on another disk does not sync, so what is in it says nothing.
    #[test]
    fn a_folder_on_another_disk_is_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("Work")).unwrap();
        let mut look = look(100);
        look.device = file_system_at(dir.path()).map(|device| device ^ 1);
        let next = look.level(&open(dir.path()), &[folder(1, "Work")]);
        assert!(next.is_empty());
        assert!(look.found && look.absent.folders.is_empty());
    }

    #[test]
    fn at_the_limit_and_when_the_time_is_over_there_may_be_more() {
        let dir = tempfile::tempdir().unwrap();
        let there = ["A", "B", "C"].map(|name| folder(1, name));
        let mut enough = look(3);
        enough.level(&open(dir.path()), &there);
        assert_eq!(
            (enough.absent.folders.len(), enough.absent.more),
            (3, false)
        );
        let mut few = look(2);
        few.level(&open(dir.path()), &there);
        assert_eq!((few.absent.folders.len(), few.absent.more), (2, true));
        assert!(few.is_over());

        let mut late = Look::new(Instant::now(), 3);
        late.level(&open(dir.path()), &there);
        assert_eq!((late.absent.folders.len(), late.absent.more), (0, true));
    }

    /// The window marks the folders above one that is missing, without asking for each.
    #[test]
    fn a_missing_folder_is_named_with_the_folders_it_is_in() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("Work/Deep")).unwrap();
        let mut look = look(100);
        look.device = file_system_at(dir.path());
        let below = [folder(1, "Work"), folder(2, "Old")];
        let work = look.level(&open(dir.path()), &below);
        assert_eq!(work.len(), 1);
        let deep = look.level(&work[0], &[folder(3, "Deep"), folder(4, "Older")]);
        assert_eq!(deep.len(), 1);
        assert!(look.level(&deep[0], &[folder(5, "Oldest")]).is_empty());
        let named = |id: &str, above: &[&str]| AbsentFolder {
            id: id.to_owned(),
            above: above.iter().map(|&id| id.to_owned()).collect(),
        };
        assert_eq!(
            look.absent,
            Absent {
                folders: vec![named("2", &[]), named("4", &["1"]), named("5", &["1", "3"])],
                more: false,
            }
        );
    }

    /// Many folders deep in the drive: the answer stays small enough for the bus, and says that it is not all.
    #[test]
    fn places_without_end_do_not_make_the_answer_larger() {
        let dir = tempfile::tempdir().unwrap();
        let mut way = None;
        for level in 0..400 {
            let id = ItemId::new(&format!("{level:0>100}")).unwrap();
            way = Some(Arc::new(Way { id, above: way }));
        }
        let deep = Open {
            way,
            ..open(dir.path())
        };
        let there: Vec<There> = (0..1000).map(|at| folder(at, &format!("f{at}"))).collect();
        let mut look = look(EXCLUDED_MAX);
        look.level(&deep, &there);
        let named = look.absent.folders.len();
        assert!((1..1000).contains(&named), "{named}");
        assert!(look.absent.more && look.is_over());
        let ids = look.absent.folders.iter();
        let ids = ids.flat_map(|folder| folder.above.iter().chain([&folder.id]));
        let size: usize = ids.map(String::len).sum();
        assert!(size <= ROOM && size > ROOM / 2, "{size}");
        // Those at the top of the drive all have room.
        let mut look = super::tests::look(EXCLUDED_MAX);
        look.level(&open(dir.path()), &there);
        assert_eq!((look.absent.folders.len(), look.absent.more), (1000, false));
    }

    /// When the folder of the tests below was in step, seconds since 1970, and the last time of a folder that
    /// was there already, in milliseconds.
    const IN_STEP: i64 = 1_700_000_000;
    const OLD: i64 = IN_STEP * 1000 - CLOCKS - 1;

    /// An account whose folder, with Documents in it, has to be confirmed again. No task of it runs.
    struct Stage {
        running: Running,
        id: String,
        drive: DriveId,
        tree: Arc<AccountTree>,
        path: PathBuf,
        _session: Session,
        _dir: tempfile::TempDir,
    }

    /// Folders in the drive's top folder: their id, name and time.
    fn page(folders: &[(&str, &str, Option<i64>)]) -> DeltaPage {
        let entry = |id: &str, parent: Option<&str>, name: &str, modified_ms| {
            DeltaItem::Present(RemoteEntry {
                id: ItemId::new(id).unwrap(),
                parent: parent.map(|parent| ItemId::new(parent).unwrap()),
                also_in: Vec::new(),
                name: name.to_owned(),
                kind: parent.map_or(ItemKind::Root, |_| ItemKind::Folder),
                size: None,
                hash: None,
                etag: None,
                ctag: None,
                modified_ms,
            })
        };
        let mut items = vec![entry("ROOT", None, "root", None)];
        items.extend(
            folders
                .iter()
                .map(|(id, name, at)| entry(id, Some("ROOT"), name, *at)),
        );
        let link = DeltaLink::new("https://graph.example/delta").unwrap();
        DeltaPage {
            items,
            link: PageLink::Final(link),
        }
    }

    impl Stage {
        /// A disk is waited for `limit` long.
        async fn new(limit: Duration) -> Self {
            let session = Session::start();
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path().join("home");
            private_folder(&home);
            let mut machine = crate::Machine::new(&home);
            machine.places.temporary = Vec::new();
            machine.places.refuse_memory = false;
            let path = home.join("OneDrive");
            private_folder(&path);
            let places = &machine.places;
            let checked = asya_drive_local::check(&path, places, &[]).unwrap();
            let root = asya_drive_local::bind(&checked.token, &checked.found, places, &[]).unwrap();
            private_folder(&path.join("Documents"));
            let timing = crate::Timing {
                engine_end: limit,
                ..crate::Timing::default()
            };
            let shared = shared_at(&session, dir.path(), machine, &timing).await;
            let mut live = Live::new(record(1));
            let mut folder = FolderRecord::binding(root.path(), &root.record(), None).unwrap();
            folder.state = FolderState::Again;
            folder.in_step = Some(IN_STEP);
            live.record.folder = Some(folder);
            let id = live.record.id.clone();
            let drive = DriveId::new(live.record.identity.drive_id().unwrap()).unwrap();
            let tree = Arc::clone(&live.tree);
            shared.with(|state| state.accounts.push(live));
            tree.open(&shared, &id).await.unwrap();
            let stage = Self {
                running: Running { shared },
                id,
                drive,
                tree,
                path,
                _session: session,
                _dir: dir,
            };
            stage
                .lists(page(&[
                    ("DOC", "Documents", Some(OLD)),
                    ("OLD", "Old", Some(OLD)),
                    ("NEW", "New", Some(OLD + 1)),
                    ("NEVER", "Of no time", None),
                ]))
                .await;
            stage
        }

        async fn lists(&self, page: DeltaPage) {
            let write = move |store: &mut Store, key| {
                let cursor = store.cursor(key)?;
                store.apply_delta_page(key, &cursor, &page).map(|_| ())
            };
            self.tree.stage(self.drive.clone(), write).await;
        }

        fn edit(&self, edit: impl FnOnce(&mut FolderRecord)) {
            self.running.shared.update(&self.id, |live| {
                edit(live.record.folder.as_mut().unwrap());
            });
        }

        async fn absent_in(&self, path: &Path) -> Option<Vec<String>> {
            let absent = self.running.absent(&self.id, path).await?;
            assert!(!absent.more);
            assert!(absent.folders.iter().all(|folder| folder.above.is_empty()));
            Some(ids_of(&absent).into_iter().map(str::to_owned).collect())
        }

        async fn end(self) {
            self.running.shared.stop.cancel();
            self.running.shared.join(Duration::from_secs(20)).await;
        }
    }

    const LONG: Duration = Duration::from_secs(120);

    #[tokio::test]
    async fn only_the_folder_of_before_that_was_in_step_tells_what_was_left_out() {
        let stage = Stage::new(LONG).await;
        let old = Some(vec!["OLD".to_owned()]);
        assert_eq!(stage.absent_in(&stage.path).await, old);
        // The engine has counted rounds since the account file was written.
        let marker = stage.path.join(".asya-drive-root");
        let root = stage.running.folder_before(&stage.id).unwrap().root;
        let mut counted = SyncRoot::open(&stage.path, root).unwrap();
        for _ in 0..2 {
            counted.begin_cycle().unwrap();
            counted.end_cycle().unwrap();
        }
        assert_eq!(stage.absent_in(&stage.path).await, old);

        // Another folder with a common name, and a copy of the folder with its marker.
        let other = stage.path.with_file_name("Backup");
        private_folder(&other);
        private_folder(&other.join("Documents"));
        assert_eq!(stage.absent_in(&other).await, None);
        fs::copy(&marker, other.join(".asya-drive-root")).unwrap();
        assert_eq!(stage.absent_in(&other).await, None);

        // It was never in step, or in a time that is still to come.
        stage.edit(|folder| {
            folder.last_sync = Some(IN_STEP);
            folder.in_step = None;
        });
        assert_eq!(stage.absent_in(&stage.path).await, None);
        stage.edit(|folder| folder.in_step = Some(i64::MAX));
        assert_eq!(stage.absent_in(&stage.path).await, None);
        // Nothing has to be confirmed.
        stage.edit(|folder| {
            folder.in_step = Some(IN_STEP);
            folder.state = FolderState::Bound;
        });
        assert_eq!(stage.absent_in(&stage.path).await, None);
        // It lost its marker.
        stage.edit(|folder| folder.state = FolderState::Again);
        assert_eq!(stage.absent_in(&stage.path).await, old);
        fs::remove_file(&marker).unwrap();
        assert_eq!(stage.absent_in(&stage.path).await, None);
        stage.end().await;
    }

    #[tokio::test]
    async fn nothing_is_told_when_the_tree_changes_during_the_look() {
        let stage = Stage::new(LONG).await;
        let before = stage.running.folder_before(&stage.id).unwrap();
        let begin = async || {
            let start = stage.tree.read(stage.drive.clone(), top).await;
            start.unwrap().unwrap()
        };
        let look = async |start: (u64, ItemId)| {
            let drive = (&stage.tree, &stage.drive);
            let look = stage
                .running
                .look_for_folders(drive, start, before, &stage.path);
            look.await.unwrap()
        };
        let start = begin().await;
        assert!(look(start.clone()).await.is_some());
        stage.lists(page(&[("LATE", "Late", Some(OLD))])).await;
        assert_eq!(look(start).await, None);
        // The next one sees what is there now.
        let absent = look(begin().await).await.unwrap();
        assert_eq!(ids_of(&absent), ["LATE", "OLD"]);
        stage.end().await;
    }

    #[tokio::test]
    async fn a_disk_that_does_not_answer_is_waited_for_a_short_time() {
        let stage = Stage::new(Duration::from_secs(10)).await;
        let disk = stage.running.shared.looks.hang(stage.path.clone());
        let begun = Instant::now();
        assert_eq!(stage.running.absent(&stage.id, &stage.path).await, None);
        assert!(begun.elapsed() < Duration::from_secs(10));
        drop(disk);
        let old = Some(vec!["OLD".to_owned()]);
        assert_eq!(stage.absent_in(&stage.path).await, old);
        stage.end().await;
    }

    proptest! {
        /// Whatever a folder is called, it is found under its own name, in capitals or not.
        #[test]
        fn a_folder_is_found_by_its_own_name(
            name in "[ -~¡-ÿА-я：？]{1,12}"
                .prop_filter("no name of a folder", |name| Name::from_remote(name).is_ok()),
        ) {
            let mut names = Names::default();
            names.add(OsString::from(&name), true);
            let of = |name: &str| key(name).map(|key| names.has(name, &key) == Has::Nothing);
            prop_assert_eq!(of(&name), Some(false));
            prop_assert_ne!(of(&name.to_ascii_uppercase()), Some(true));
        }
    }
}
