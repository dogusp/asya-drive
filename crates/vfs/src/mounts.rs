//! The kernel's table of mounts. Reading it asks no file system anything, so a mount that no longer answers cannot
//! hold it up.

use std::{
    collections::BTreeSet,
    ffi::OsString,
    io,
    os::{
        fd::{AsRawFd as _, OwnedFd},
        unix::ffi::{OsStrExt as _, OsStringExt as _},
    },
    path::{Path, PathBuf},
};

/// The name of our file system after `fuse.`.
pub(crate) const SUBTYPE: &str = "asya-drive";

/// The number the kernel gave a mount of ours. It stays for as long as something is mounted, wherever the folder is moved:
/// the path of a mount changes with every folder above it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MountId(u32, u32);

impl MountId {
    /// The mount whose files have this device number (`stx_dev_major`, `stx_dev_minor`).
    ///
    /// The kernel gives a number again when the mount that had it is over, so one that was written down is worth nothing
    /// to the next process.
    #[must_use]
    pub fn new(major: u32, minor: u32) -> Self {
        Self(major, minor)
    }

    /// The two halves of the number.
    #[must_use]
    pub fn numbers(self) -> (u32, u32) {
        (self.0, self.1)
    }

    /// Cuts the kernel's connection to whoever serves the mount: everything that waits for an answer gets an error, and
    /// everything after it too. Only for a mount that is known to be ours at this moment.
    ///
    /// # Errors
    ///
    /// What the system says, also when `/sys/fs/fuse/connections` is not there.
    pub fn abort(self) -> io::Result<()> {
        // The name of the folder is the device number, whose first half is 0 for file systems without a disk.
        std::fs::write(format!("/sys/fs/fuse/connections/{}/abort", self.1), "1")
    }
}

/// A line of the table (`proc_pid_mountinfo(5)`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    /// The number of this very mount. A second one of the same file system has another.
    pub(crate) mount: u64,
    /// The one it lies on.
    parent: u64,
    pub(crate) id: MountId,
    pub(crate) place: PathBuf,
    /// Whether it is of our type.
    pub(crate) ours: bool,
}

/// All mounts at one moment.
#[derive(Debug)]
pub(crate) struct Table(Vec<Entry>);

/// What one finds at a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum There {
    /// No mount of ours.
    None,
    /// A mount of ours.
    Ours(MountId),
    /// Something that others mounted, over the path itself or over a folder above it, and one of ours below that.
    Covered,
}

impl Table {
    pub(crate) fn now() -> io::Result<Self> {
        Ok(Self::parse(&std::fs::read("/proc/self/mountinfo")?))
    }

    fn parse(text: &[u8]) -> Self {
        let lines = text.split(|byte| *byte == b'\n');
        Self(lines.filter_map(entry).collect())
    }

    /// Our mounts.
    pub(crate) fn ours(&self) -> impl Iterator<Item = &Entry> {
        self.0.iter().filter(|entry| entry.ours)
    }

    /// What one meets on the way to `place`, which is free of links: found as the kernel does it, from the top folder
    /// down, each time over what lies on the way. The order of the lines says nothing of what lies over what.
    fn met_at(&self, place: &Path) -> Option<&Entry> {
        let is_top = |entry: &&Entry| {
            entry.place == Path::new("/")
                && !(self.0.iter())
                    .any(|other| other.mount == entry.parent && other.mount != entry.mount)
        };
        let mut at = self.0.iter().find(is_top)?;
        // Each step goes to another mount, so there are no more steps than mounts.
        for _ in 0..self.0.len() {
            let next = (self.0.iter())
                .filter(|entry| entry.parent == at.mount && entry.mount != at.mount)
                .filter(|entry| {
                    place.starts_with(&entry.place) && entry.place.starts_with(&at.place)
                })
                .min_by_key(|entry| entry.place.components().count());
            match next {
                Some(next) => at = next,
                None => break,
            }
        }
        Some(at)
    }

    /// What is at `place`, which is free of links. One whose daemon has died counts too.
    pub(crate) fn at(&self, place: &Path) -> There {
        match self.ours_at(place) {
            Some(entry) => There::Ours(entry.id),
            _ if self.ours().any(|entry| entry.place == place) => There::Covered,
            _ => There::None,
        }
    }

    /// The mount of ours that one finds at `place`.
    fn ours_at(&self, place: &Path) -> Option<&Entry> {
        (self.met_at(place)).filter(|entry| entry.ours && entry.place == place)
    }

    /// The numbers of the mounts that are `id`.
    pub(crate) fn mounts_of(&self, id: MountId) -> BTreeSet<u64> {
        let mounts = self.ours().filter(|entry| entry.id == id);
        mounts.map(|entry| entry.mount).collect()
    }

    /// Whether `mount` is still there and still `id`.
    pub(crate) fn has(&self, mount: u64, id: MountId) -> bool {
        (self.ours()).any(|entry| entry.mount == mount && entry.id == id)
    }

    /// What has to go first so that all of `mounts` go: one of them that can be reached, else another of ours that lies
    /// over one. `None` when others' mounts lie over all of them.
    pub(crate) fn top_over(&self, mounts: &BTreeSet<u64>) -> Option<&Entry> {
        let is_meant = |entry: &&Entry| mounts.contains(&entry.mount);
        let tops: Vec<&Entry> = (self.ours().filter(is_meant))
            .filter_map(|entry| self.ours_at(&entry.place))
            .collect();
        (tops.iter().copied().find(is_meant)).or_else(|| tops.first().copied())
    }

    pub(crate) fn places_of(&self, id: MountId) -> Vec<PathBuf> {
        let mounts = self.ours().filter(|entry| entry.id == id);
        mounts.map(|entry| entry.place.clone()).collect()
    }
}

/// The number of our mount at `place`; `None` where none is, or something else lies over it.
///
/// # Errors
///
/// What the system says of the folders above it or of its table of mounts.
pub fn mounted_at(place: &Path) -> io::Result<Option<MountId>> {
    let place = located(place)?;
    Ok(match Table::now()?.at(&place) {
        There::Ours(id) => Some(id),
        There::None | There::Covered => None,
    })
}

/// Where the mount `id` is now: at no place when it was unmounted, and at more than one where a folder above it was
/// mounted a second time.
///
/// # Errors
///
/// What the system says of its table of mounts.
pub fn places_of(id: MountId) -> io::Result<Vec<PathBuf>> {
    Ok(Table::now()?.places_of(id))
}

fn entry(line: &[u8]) -> Option<Entry> {
    let number = |field: &[u8]| std::str::from_utf8(field).ok()?.parse().ok();
    let mut fields = line.split(|byte| *byte == b' ');
    let (mount, parent) = (number(fields.next()?)?, number(fields.next()?)?);
    let id = std::str::from_utf8(fields.next()?).ok()?;
    let (major, minor) = id.split_once(':')?;
    let id = MountId(major.parse().ok()?, minor.parse().ok()?);
    let place = fields.nth(1)?;
    // Any number of optional fields, then a lone hyphen, then the type.
    let kind = fields.skip_while(|field| *field != b"-").nth(1)?;
    Some(Entry {
        mount,
        parent,
        id,
        place: unescaped(place),
        ours: kind.strip_prefix(b"fuse.") == Some(SUBTYPE.as_bytes()),
    })
}

/// The number of the connection that an open `/dev/fuse` belongs to, which is the number of its mount. Older kernels do not
/// say it.
pub(crate) fn mount_of(device: &OwnedFd) -> Option<MountId> {
    let about = format!("/proc/self/fdinfo/{}", device.as_raw_fd());
    connection(&std::fs::read_to_string(about).ok()?)
}

fn connection(about: &str) -> Option<MountId> {
    let number = (about.lines()).find_map(|line| line.strip_prefix("fuse_connection:"))?;
    Some(MountId(0, number.trim().parse().ok()?))
}

/// Spaces, tabs, line breaks and backslashes are written as three octal digits.
fn unescaped(text: &[u8]) -> PathBuf {
    let mut plain = Vec::with_capacity(text.len());
    let mut rest = text;
    while let [first, after @ ..] = rest {
        let digits = after
            .get(..3)
            .and_then(|digits| std::str::from_utf8(digits).ok());
        let byte = digits.and_then(|digits| u8::from_str_radix(digits, 8).ok());
        if let (b'\\', Some(byte)) = (first, byte) {
            plain.push(byte);
            rest = &after[3..];
        } else {
            plain.push(*first);
            rest = after;
        }
    }
    OsString::from_vec(plain).into()
}

/// `path` without links in the folders above it. The last part is not looked at: a mount without its daemon answers
/// every question about it with an error.
pub(crate) fn located(path: &Path) -> io::Result<PathBuf> {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if path.is_absolute() && !name.as_bytes().is_empty() => {
            Ok(parent.canonicalize()?.join(name))
        }
        _ => Err(io::ErrorKind::InvalidInput.into()),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    #[test]
    fn our_mounts_are_found_and_no_others() {
        let table = b"36 35 98:0 / /home/ada/One\\040Drive rw,nosuid shared:1 master:2 - fuse.asya-drive asya-drive rw\n\
            37 35 98:1 / /home/ada/a\\134b rw - fuse.asya-drive asya-drive rw\n\
            38 35 98:2 / /home/ada/other rw - fuse.sshfs asya-drive rw\n\
            39 35 98:3 / /home/ada/fuse.asya-drive rw - ext4 fuse.asya-drive rw\n\
            broken\n\n";
        let table = Table::parse(table);
        let found: Vec<_> = (table.ours())
            .map(|entry| (entry.id, entry.place.clone()))
            .collect();
        let expected = [
            (MountId(98, 0), PathBuf::from("/home/ada/One Drive")),
            (MountId(98, 1), PathBuf::from("/home/ada/a\\b")),
        ];
        assert_eq!(found, expected);
        assert_eq!(mounted_at(Path::new("/tmp")).unwrap(), None);
        assert_eq!(
            places_of(MountId(0, u32::MAX)).unwrap(),
            Vec::<PathBuf>::new()
        );
        assert_eq!(Table::now().unwrap().at(Path::new("/")), There::None);
    }

    /// The mounts of a computer: each with its number, what it lies on, its device, its place and its type.
    fn table(lines: &[(u32, u32, u32, &str, &str)]) -> Table {
        let line = |(mount, parent, id, place, kind): &(u32, u32, u32, &str, &str)| {
            format!("{mount} {parent} 0:{id} / {place} rw shared:1 - {kind} source rw")
        };
        let lines: Vec<String> = lines.iter().map(line).collect();
        Table::parse(lines.join("\n").as_bytes())
    }

    /// A number is given again as soon as its mount is gone.
    #[test]
    fn a_mount_is_not_taken_for_an_earlier_one_with_its_number() {
        const OURS: &str = "fuse.asya-drive";
        let id = MountId(0, 50);
        let root = (1, 0, 1, "/", "btrfs");
        let before = table(&[root, (10, 1, 50, "/home/ada/Drive", OURS)]);
        let mounts = before.mounts_of(id);
        assert_eq!(mounts, BTreeSet::from([10]));
        assert!(before.has(10, id));
        let after = table(&[root, (11, 1, 50, "/home/ada/Other", OURS)]);
        assert!(!after.has(10, id));
        assert_eq!(after.top_over(&mounts), None);

        // Its place is the one where it is now, and what lies over it goes first.
        let moved = table(&[root, (10, 1, 50, "/home/ada/Now", OURS)]);
        assert_eq!(
            moved.top_over(&mounts).unwrap().place,
            Path::new("/home/ada/Now")
        );
        let ours_over = table(&[
            root,
            (10, 1, 50, "/home/ada/Drive", OURS),
            (12, 10, 51, "/home/ada/Drive", OURS),
        ]);
        assert_eq!(ours_over.top_over(&mounts).unwrap().mount, 12);
        let theirs_over = table(&[
            root,
            (10, 1, 50, "/home/ada/Drive", OURS),
            (12, 10, 51, "/home/ada/Drive", "tmpfs"),
        ]);
        assert_eq!(theirs_over.top_over(&mounts), None);
    }

    #[test]
    fn only_what_lies_on_top_is_at_a_place() {
        const OURS: &str = "fuse.asya-drive";
        let place = Path::new("/home/ada/Drive");
        let at = |lines: &[(u32, u32, u32, &str, &str)]| {
            let mut all = vec![(20, 1, 1, "/", "btrfs"), (30, 20, 2, "/home", "btrfs")];
            all.extend_from_slice(lines);
            table(&all).at(place)
        };
        let ours = |id| There::Ours(MountId(0, id));
        let one = (40, 30, 7, "/home/ada/Drive", OURS);
        assert_eq!(at(&[]), There::None);
        assert_eq!(at(&[one]), ours(7));
        // Two layers, in whichever order they are written.
        let two = (41, 40, 8, "/home/ada/Drive", OURS);
        assert_eq!(at(&[one, two]), ours(8));
        assert_eq!(at(&[two, one]), ours(8));
        // Of others: over it, below it, over a folder above it, and beside it.
        let over = (42, 40, 9, "/home/ada/Drive", "fuse.sshfs");
        assert_eq!(at(&[one, over]), There::Covered);
        assert_eq!(at(&[over, one]), There::Covered);
        let below = (39, 30, 9, "/home/ada/Drive", "fuse.sshfs");
        let on_it = (43, 39, 7, "/home/ada/Drive", OURS);
        assert_eq!(at(&[on_it, below]), ours(7));
        assert_eq!(at(&[below]), There::None);
        let above = (44, 30, 9, "/home/ada", "ext4");
        assert_eq!(at(&[one, above]), There::Covered);
        assert_eq!(at(&[one, (45, 30, 9, "/home/ada/Drive2", "ext4")]), ours(7));
        // And one below ours, as somebody with rights may mount it.
        assert_eq!(
            at(&[one, (46, 40, 9, "/home/ada/Drive/sub", "ext4")]),
            ours(7)
        );
        // Without a top, and in a ring, it ends too.
        assert_eq!(table(&[one]).at(place), There::Covered);
        let ring = [
            (20, 20, 1, "/", "x"),
            (21, 22, 2, "/", "x"),
            (22, 21, 3, "/", "x"),
        ];
        assert_eq!(table(&ring).at(place), There::None);
    }

    #[test]
    fn the_number_of_a_connection_is_read() {
        let about = "pos:\t0\nflags:\t02100002\nmnt_id:\t42\nino:\t253\nfuse_connection:\t97\n";
        assert_eq!(connection(about), Some(MountId(0, 97)));
        assert_eq!(connection("pos:\t0\n"), None);
        assert_eq!(
            mount_of(&std::fs::File::open("/dev/null").unwrap().into()),
            None
        );
        let id = MountId::new(0, 97);
        assert_eq!(id.numbers(), (0, 97));
        assert!(MountId(0, u32::MAX).abort().is_err());
    }

    #[test]
    fn a_path_is_located_without_its_last_part() {
        let folder = tempfile::tempdir().unwrap();
        let real = folder.path().canonicalize().unwrap();
        let link = folder.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(located(&link.join("none")).unwrap(), real.join("none"));
        for wrong in ["relative/x", "/", "/a/.."] {
            assert!(located(Path::new(wrong)).is_err(), "{wrong}");
        }
    }
}
