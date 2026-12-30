//! The files the kernel knows, by the inode numbers they have in the storage.
//!
//! Each is held by an open `O_PATH` descriptor: what the kernel asks of a file is done to that file, whatever happened
//! to its name. There can be more files than a process may have open, so the descriptors used longest ago are closed
//! and opened again by name when they are needed; what is found under the name then has to be the same file, or the
//! kernel is told to look again (`ESTALE`).

use std::{
    collections::{HashMap, VecDeque},
    ffi::{OsStr, OsString},
    fs::File,
    os::fd::{AsFd as _, OwnedFd},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use fuser::Errno;
use rustix::fs::{Mode, OFlags};

use crate::{
    Mark,
    budget::Share,
    sys::{Identity, Stat, TO_KNOW, errno, held, itself},
};

/// The number FUSE gives the top folder.
pub(crate) const ROOT: u64 = 1;

/// How deep a path may be. The kernel's own limit for a path is 4096 bytes, so this is never reached.
const DEEP: usize = 4096;

struct Node {
    identity: Identity,
    /// How often the kernel was told of it and has not forgotten it.
    lookups: u64,
    /// Where it was seen last: its folder and its name.
    place: Option<(u64, OsString)>,
    file: Option<Arc<OwnedFd>>,
    /// Its place in the order, when it has a descriptor.
    turn: u64,
    /// While this is not 0 the descriptor stays open: somebody has the file open, or it has lost its name.
    pins: usize,
    /// The mark whose size the kernel was told, if it was one and nobody opened the file since.
    told: Option<Mark>,
}

struct Table {
    nodes: HashMap<u64, Node>,
    /// The nodes with a descriptor and their turns, the oldest first. An entry whose turn is not its node's is left
    /// over from a descriptor that was closed otherwise.
    order: VecDeque<(u64, u64)>,
    turns: u64,
    open: usize,
}

pub(crate) struct Nodes {
    table: Mutex<Table>,
    root: Stat,
    /// How many descriptors stay open.
    share: Arc<Share>,
}

impl Nodes {
    pub(crate) fn new(root: OwnedFd, stat: &Stat, share: Arc<Share>) -> Self {
        let node = Node {
            identity: stat.identity(),
            lookups: 1,
            place: None,
            file: Some(Arc::new(root)),
            turn: 0,
            pins: 1,
            told: None,
        };
        Self {
            table: Mutex::new(Table {
                nodes: HashMap::from([(ROOT, node)]),
                order: VecDeque::new(),
                turns: 0,
                open: 0,
            }),
            root: *stat,
            share,
        }
    }

    /// Looks `name` up for the kernel, which counts it until [`forget`](Self::forget).
    pub(crate) fn enter(&self, folder: u64, name: &OsStr) -> Result<(Arc<OwnedFd>, Stat), Errno> {
        let parent = self.file(folder)?;
        let file = rustix::fs::openat(&*parent, name, TO_KNOW, Mode::empty()).map_err(errno)?;
        let stat = Stat::of(&file).map_err(errno)?;
        // Another disk, or a subvolume, whose numbers could be the same as ours.
        if !stat.is_beside(&self.root) || stat.inode == ROOT {
            return Err(Errno::EXDEV);
        }
        let file = Arc::new(file);
        let mut table = held(&self.table);
        let table = &mut *table;
        let node = table.nodes.entry(stat.inode).or_insert_with(|| Node {
            identity: stat.identity(),
            lookups: 0,
            place: None,
            file: None,
            turn: 0,
            pins: 0,
            told: None,
        });
        node.lookups += 1;
        node.place = Some((folder, name.to_owned()));
        if node.identity != stat.identity() {
            // The number went to a new file. The kernel sees it by the generation.
            node.identity = stat.identity();
            node.told = None;
            if node.file.take().is_some() {
                table.open -= 1;
            }
        }
        self.keep(table, stat.inode, &file);
        Ok((file, stat))
    }

    /// Keeps a descriptor, and closes the oldest ones above the limit.
    fn keep(&self, table: &mut Table, inode: u64, file: &Arc<OwnedFd>) {
        let Some(node) = table.nodes.get_mut(&inode) else {
            return;
        };
        if node.file.is_some() {
            return;
        }
        table.turns += 1;
        node.file = Some(Arc::clone(file));
        node.turn = table.turns;
        table.open += 1;
        table.order.push_back((inode, table.turns));
        let most = self.share.known();
        for _ in 0..table.order.len() {
            if table.open <= most && table.order.len() <= 2 * most {
                break;
            }
            let Some((oldest, turn)) = table.order.pop_front() else {
                break;
            };
            let Some(node) = table.nodes.get_mut(&oldest) else {
                continue;
            };
            if node.turn != turn || node.file.is_none() {
                continue;
            }
            if node.pins > 0 || oldest == inode || table.open <= most {
                table.order.push_back((oldest, turn));
            } else {
                node.file = None;
                table.open -= 1;
            }
        }
    }

    /// The file with this number.
    pub(crate) fn file(&self, inode: u64) -> Result<Arc<OwnedFd>, Errno> {
        // From the file up to the first folder that is open, then down again.
        let mut way = Vec::new();
        let mut at = inode;
        let mut file = loop {
            let table = held(&self.table);
            let node = table.nodes.get(&at).ok_or(Errno::ESTALE)?;
            if let Some(file) = &node.file {
                break Arc::clone(file);
            }
            let (folder, name) = node.place.clone().ok_or(Errno::ESTALE)?;
            way.push((at, name, node.identity));
            if way.len() > DEEP {
                return Err(Errno::ESTALE);
            }
            at = folder;
        };
        while let Some((inode, name, identity)) = way.pop() {
            let found = rustix::fs::openat(file.as_fd(), &name, TO_KNOW, Mode::empty());
            let found = found.map_err(|_| Errno::ESTALE)?;
            if Stat::of(&found).map_err(errno)?.identity() != identity {
                return Err(Errno::ESTALE);
            }
            file = Arc::new(found);
            self.keep(&mut held(&self.table), inode, &file);
        }
        Ok(file)
    }

    /// Keeps a file open until [`unpin`](Self::unpin), or until the kernel forgets it.
    pub(crate) fn pin(&self, inode: u64) {
        // Opened now, while it still has its name. Of what the kernel does not know nothing has to be kept.
        let file = self.file(inode);
        let mut table = held(&self.table);
        if let Some(node) = table.nodes.get_mut(&inode) {
            node.pins += 1;
            if let Ok(file) = file {
                self.keep(&mut table, inode, &file);
            }
        }
    }

    /// The same for a file that is open already: it is found by this, also when it has just lost its name.
    pub(crate) fn pin_open(&self, inode: u64, open: &File) {
        let mut table = held(&self.table);
        let Some(node) = table.nodes.get_mut(&inode) else {
            return;
        };
        node.pins += 1;
        // Not the open file itself: kept after the program closed it, it would still be open for a lease.
        if node.file.is_none()
            && let Ok(file) =
                rustix::fs::open(itself(open), OFlags::PATH | OFlags::CLOEXEC, Mode::empty())
        {
            self.keep(&mut table, inode, &Arc::new(file));
        }
    }

    /// Remembers what the kernel was told of a file: the mark of an online-only one.
    pub(crate) fn tell(&self, inode: u64, mark: Option<Mark>) {
        if let Some(node) = held(&self.table).nodes.get_mut(&inode) {
            node.told = mark;
        }
    }

    pub(crate) fn told(&self, inode: u64) -> Option<Mark> {
        (held(&self.table).nodes.get(&inode)).and_then(|node| node.told.clone())
    }

    pub(crate) fn unpin(&self, inode: u64) {
        if let Some(node) = held(&self.table).nodes.get_mut(&inode) {
            node.pins = node.pins.saturating_sub(1);
        }
    }

    /// The file got another name through the mount.
    pub(crate) fn moved(&self, inode: u64, folder: u64, name: &OsStr) {
        if let Some(node) = held(&self.table).nodes.get_mut(&inode) {
            node.place = Some((folder, name.to_owned()));
        }
    }

    pub(crate) fn forget(&self, inode: u64, times: u64) {
        let mut table = held(&self.table);
        let Some(node) = table.nodes.get_mut(&inode) else {
            return;
        };
        node.lookups = node.lookups.saturating_sub(times);
        if node.lookups == 0 && inode != ROOT {
            let gone = table.nodes.remove(&inode);
            if gone.is_some_and(|node| node.file.is_some()) {
                table.open -= 1;
            }
        }
    }

    /// Where a file is in the sync folder, as far as the kernel was told.
    pub(crate) fn path(&self, inode: u64) -> Option<PathBuf> {
        let table = held(&self.table);
        let mut names = Vec::new();
        let mut at = inode;
        while at != ROOT {
            let (folder, name) = table.nodes.get(&at)?.place.as_ref()?;
            names.push(name);
            if names.len() > DEEP {
                return None;
            }
            at = *folder;
        }
        Some(names.into_iter().rev().collect())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::budget::Budget;

    fn nodes(folder: &Path, most: usize) -> Nodes {
        let root = rustix::fs::open(folder, TO_KNOW, Mode::empty()).unwrap();
        let stat = Stat::of(&root).unwrap();
        Nodes::new(root, &stat, Arc::new(Budget::new(most, 1).join()))
    }

    fn open(nodes: &Nodes) -> usize {
        let table = held(&nodes.table);
        let counted = (table.nodes.iter())
            .filter(|(inode, node)| **inode != ROOT && node.file.is_some())
            .count();
        assert_eq!(table.open, counted);
        counted
    }

    #[test]
    fn many_files_need_few_descriptors_and_are_found_again() {
        let folder = tempfile::tempdir().unwrap();
        let nodes = nodes(folder.path(), 3);
        std::fs::create_dir(folder.path().join("sub")).unwrap();
        let (_, sub) = nodes.enter(ROOT, OsStr::new("sub")).unwrap();
        let known: Vec<_> = (0..20)
            .map(|number| {
                let name = OsString::from(format!("{number}"));
                std::fs::write(folder.path().join("sub").join(&name), "").unwrap();
                (nodes.enter(sub.inode, &name).unwrap().1, name)
            })
            .collect();
        assert!(open(&nodes) <= 3);
        for (stat, name) in &known {
            let file = nodes.file(stat.inode).unwrap();
            assert_eq!(Stat::of(&*file).unwrap().identity(), stat.identity());
            assert_eq!(nodes.path(stat.inode).unwrap(), Path::new("sub").join(name));
            assert!(open(&nodes) <= 3);
        }
        for (stat, _) in &known {
            nodes.forget(stat.inode, 1);
            assert_eq!(nodes.file(stat.inode).unwrap_err(), Errno::ESTALE);
        }
        assert!(open(&nodes) <= 1);
    }

    #[test]
    fn another_file_under_the_name_is_not_taken_for_it() {
        let folder = tempfile::tempdir().unwrap();
        let nodes = nodes(folder.path(), 1);
        for name in ["a", "b", "c"] {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        let (_, a) = nodes.enter(ROOT, OsStr::new("a")).unwrap();
        nodes.enter(ROOT, OsStr::new("b")).unwrap();
        std::fs::rename(folder.path().join("c"), folder.path().join("a")).unwrap();
        assert_eq!(nodes.file(a.inode).unwrap_err(), Errno::ESTALE);
    }

    #[test]
    fn a_pinned_file_outlives_its_name() {
        let folder = tempfile::tempdir().unwrap();
        let nodes = nodes(folder.path(), 1);
        for name in ["a", "b", "c"] {
            std::fs::write(folder.path().join(name), "").unwrap();
        }
        let (_, a) = nodes.enter(ROOT, OsStr::new("a")).unwrap();
        nodes.enter(ROOT, OsStr::new("b")).unwrap();
        nodes.pin(a.inode);
        std::fs::remove_file(folder.path().join("a")).unwrap();
        nodes.enter(ROOT, OsStr::new("c")).unwrap();
        assert!(nodes.file(a.inode).is_ok());
        nodes.unpin(a.inode);
        nodes.forget(a.inode, 1);
        assert!(nodes.file(a.inode).is_err());
    }

    #[test]
    fn looking_at_the_same_files_again_and_again_costs_nothing_more() {
        let folder = tempfile::tempdir().unwrap();
        let nodes = nodes(folder.path(), 4);
        for round in 0..100 {
            let name = OsString::from(format!("{}", round % 3));
            std::fs::write(folder.path().join(&name), "").unwrap();
            let (_, stat) = nodes.enter(ROOT, &name).unwrap();
            nodes.forget(stat.inode, 1);
        }
        assert_eq!(open(&nodes), 0);
        assert!(held(&nodes.table).order.len() <= 9);
    }

    #[test]
    fn a_link_is_known_as_itself() {
        let folder = tempfile::tempdir().unwrap();
        let nodes = nodes(folder.path(), 8);
        std::os::unix::fs::symlink("/etc", folder.path().join("link")).unwrap();
        let (_, stat) = nodes.enter(ROOT, OsStr::new("link")).unwrap();
        assert!(!stat.is_folder() && !stat.is_file());
        assert!(nodes.enter(stat.inode, OsStr::new("passwd")).is_err());
    }
}
