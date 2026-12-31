//! The mark of an online-only file: an extended attribute that says which version of which item belongs here.
//!
//! A marked file has no content, whatever its bytes are. The functions here change one file and lock nothing: that nobody
//! else changes the mark between a look and a change is what [`fetches`](crate::fetches) sees to, by the inode. So all
//! of them stay inside this crate but [`set`], which is for a file nobody can reach yet, and those for a folder that is
//! not served: [`strip`], [`damage`] and [`open_content`].

use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::{fd::AsFd, unix::ffi::OsStrExt as _},
};

use rustix::{
    fs::{Mode, OFlags, Timespec, Timestamps, UTIME_NOW, UTIME_OMIT, XattrFlags},
    io::Errno,
};

use crate::sys::{although_read_only, itself};

/// The attribute's name.
pub const ATTRIBUTE: &str = "user.asya-drive.online-only";

/// The longest mark. ext4 keeps all attributes of a file in one block of 4 KiB, the user's own too.
const LONGEST: usize = 2048;

/// The first line: how the rest is written.
const FORMAT: &str = "1";

/// What stands in a mark that was made unreadable: no format of ours.
const UNREADABLE: &[u8] = b"written into";

/// What all attributes of ours begin with.
pub(crate) const OURS: &[u8] = b"user.asya-drive.";

/// A time, as the drive gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Moment {
    /// Seconds since 1970; negative before.
    pub seconds: i64,
    /// Nanoseconds after them, below 1,000,000,000.
    pub nanos: u32,
}

/// Which content belongs in an online-only file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Mark {
    item: String,
    version: String,
    size: u64,
    modified: Moment,
}

/// Why something cannot be a mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MarkProblem {
    /// The item or the version is empty or has a control character.
    #[error("an item or a version that no provider gives")]
    Name,
    /// The size or the time is none a file can have.
    #[error("a size or a time that no file has")]
    Number,
    /// It does not fit into an extended attribute.
    #[error("the item and the version are too long")]
    TooLong,
}

/// What a file's mark says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Marked {
    /// No mark: an ordinary file.
    No,
    /// Online only.
    OnlineOnly(Mark),
    /// There is a mark, and it cannot be read. The file's content must not be used, and which content belongs there
    /// is not known.
    Damaged,
}

impl Mark {
    /// The mark for `version` of `item`, which has `size` bytes and was changed at `modified`.
    ///
    /// # Errors
    ///
    /// [`MarkProblem`] when it could not be written or read again.
    pub fn new(
        item: impl Into<String>,
        version: impl Into<String>,
        size: u64,
        modified: Moment,
    ) -> Result<Self, MarkProblem> {
        let mark = Self {
            item: item.into(),
            version: version.into(),
            size,
            modified,
        };
        let usable = |name: &str| !name.is_empty() && !name.chars().any(char::is_control);
        if !usable(&mark.item) || !usable(&mark.version) {
            return Err(MarkProblem::Name);
        }
        if i64::try_from(size).is_err() || modified.nanos >= 1_000_000_000 {
            return Err(MarkProblem::Number);
        }
        if mark.text().len() > LONGEST {
            return Err(MarkProblem::TooLong);
        }
        Ok(mark)
    }

    /// The provider's id of the item.
    #[must_use]
    pub fn item(&self) -> &str {
        &self.item
    }

    /// Which version of it, as the engine names versions.
    #[must_use]
    pub fn version(&self) -> &str {
        &self.version
    }

    /// The size of the content.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// When the content was changed.
    #[must_use]
    pub fn modified(&self) -> Moment {
        self.modified
    }

    fn text(&self) -> String {
        let Self {
            item,
            version,
            size,
            modified: Moment { seconds, nanos },
        } = self;
        format!("{FORMAT}\n{size}\n{seconds}\n{nanos}\n{item}\n{version}")
    }

    /// Reads what [`Self::text`] wrote; nothing else is taken.
    fn parse(text: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(text).ok()?;
        let mut lines = text.split('\n');
        if lines.next()? != FORMAT {
            return None;
        }
        let size = lines.next()?.parse().ok()?;
        let seconds = lines.next()?.parse().ok()?;
        let nanos = lines.next()?.parse().ok()?;
        let (item, version) = (lines.next()?, lines.next()?);
        let mark = Self::new(item, version, size, Moment { seconds, nanos }).ok()?;
        (lines.next().is_none() && mark.text() == text).then_some(mark)
    }

    /// Gives an open file the time of this content.
    pub(crate) fn date(&self, file: &File) -> rustix::io::Result<()> {
        let times = Timestamps {
            last_access: Timespec {
                tv_sec: 0,
                tv_nsec: UTIME_OMIT,
            },
            last_modification: Timespec {
                tv_sec: self.modified.seconds,
                tv_nsec: self.modified.nanos.into(),
            },
        };
        rustix::fs::futimens(file, &times)
    }
}

/// The mark of an open file, also one opened with `O_PATH`.
///
/// # Errors
///
/// What the system says when it does not give the attribute. The file must then not be taken for an ordinary one.
pub fn read(file: impl AsFd) -> io::Result<Marked> {
    let way = itself(&file);
    let mut text = Vec::with_capacity(LONGEST);
    let room = rustix::buffer::spare_capacity(&mut text);
    match rustix::fs::getxattr(way.as_str(), ATTRIBUTE, room) {
        Ok(_) => Ok(Mark::parse(&text).map_or(Marked::Damaged, Marked::OnlineOnly)),
        // A file system without attributes has no marks.
        Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(Marked::No),
        Err(Errno::RANGE) => Ok(Marked::Damaged),
        // The value cannot be read of a file that is closed to its own user, but whether there is one can be.
        Err(Errno::ACCESS) => {
            let names = names(&way)?;
            let mut names = names.split(|byte| *byte == 0);
            let marked = names.any(|name| name == ATTRIBUTE.as_bytes());
            Ok(if marked { Marked::Damaged } else { Marked::No })
        }
        Err(problem) => Err(problem.into()),
    }
}

/// The names of all attributes of what `way` leads to, each with a zero after it.
pub(crate) fn names(way: &str) -> rustix::io::Result<Vec<u8>> {
    // The kernel's own limit for the list, so that it always fits.
    let mut names = Vec::with_capacity(64 * 1024);
    match rustix::fs::listxattr(way, rustix::buffer::spare_capacity(&mut names)) {
        Ok(_) => Ok(names),
        Err(Errno::OPNOTSUPP) => Ok(Vec::new()),
        Err(problem) => Err(problem),
    }
}

pub(crate) fn write(file: &File, mark: &Mark) -> rustix::io::Result<()> {
    let text = mark.text();
    although_read_only(file, || {
        rustix::fs::fsetxattr(file, ATTRIBUTE, text.as_bytes(), XattrFlags::empty())
    })
}

pub(crate) fn remove(file: &File) -> rustix::io::Result<()> {
    match although_read_only(file, || rustix::fs::fremovexattr(file, ATTRIBUTE)) {
        Err(Errno::NODATA | Errno::OPNOTSUPP) => Ok(()),
        done => done,
    }
}

fn has(file: &File, mark: &Mark) -> io::Result<bool> {
    Ok(matches!(read(file)?, Marked::OnlineOnly(found) if found == *mark))
}

/// Makes a new, empty file online only. It has to be done before the file gets its name: under it, it would be an
/// ordinary empty file for a moment.
///
/// # Errors
///
/// `InvalidInput` when the file is not empty, otherwise what the system says.
pub fn set(file: &File, mark: &Mark) -> io::Result<()> {
    set_unwritten(file, mark)?;
    file.sync_all()
}

/// The same for a file that nobody can take for the user's yet, such as one with a temporary name: the mark is not on the
/// disk when this returns. Whoever gives the file its name writes it to the disk before.
///
/// # Errors
///
/// As [`set`].
pub fn set_unwritten(file: &File, mark: &Mark) -> io::Result<()> {
    if file.metadata()?.len() != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    write(file, mark)?;
    Ok(mark.date(file)?)
}

/// Takes every attribute of ours from a file or folder, also from one opened with `O_PATH`. Returns whether there was one.
///
/// For whatever comes into a storage folder from elsewhere: an archive or a backup can bring a mark along, and a file
/// with a mark is taken for one without content.
///
/// # Errors
///
/// What the system says. The file must then not come into the storage.
pub fn strip(file: impl AsFd) -> io::Result<bool> {
    let way = itself(&file);
    let mut found = false;
    let names = names(&way)?;
    for name in names.split(|byte| *byte == 0) {
        if name.starts_with(OURS) {
            let name = OsStr::from_bytes(name);
            although_read_only(&file, || rustix::fs::removexattr(way.as_str(), name))?;
            found = true;
        }
    }
    Ok(found)
}

/// Makes the mark of a file one that nobody can read ([`Marked::Damaged`]), in one step, also of a file opened with
/// `O_PATH`: what is in the file is no part of a download any more, whatever comes after this.
///
/// # Errors
///
/// What the system says, also when the file has no mark. The mark is then as it was.
pub fn damage(file: impl AsFd) -> io::Result<()> {
    let way = itself(&file);
    although_read_only(&file, || {
        rustix::fs::setxattr(way.as_str(), ATTRIBUTE, UNREADABLE, XattrFlags::REPLACE)
    })?;
    Ok(())
}

/// Opens a file that is known by `O_PATH` to read and change what is in it, also one that is read-only.
///
/// For what lies in a marked file while its folder is not served: the bytes are nobody's as long as the mark is there.
///
/// # Errors
///
/// What the system says.
pub fn open_content(file: impl AsFd) -> io::Result<File> {
    let way = itself(&file);
    // Never waiting: another program may hold the file at this moment.
    let how = OFlags::RDWR | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let opened = although_read_only(&file, || rustix::fs::open(way.as_str(), how, Mode::empty()))?;
    Ok(File::from(opened))
}

/// The one step that makes a fetched file an ordinary one. The content is on the disk already. `false` when the file
/// does not have this mark, and then nothing was done.
///
/// It is on the disk when this returns: a mark that came back after a power cut would take what the user wrote since.
pub(crate) fn complete(file: &File, mark: &Mark) -> io::Result<bool> {
    if !has(file, mark)? {
        return Ok(false);
    }
    remove(file)?;
    if let Err(problem) = file.sync_all() {
        // Online only as before, as far as this disk still does anything.
        write(file, mark)?;
        return Err(problem);
    }
    Ok(true)
}

/// Takes away what a fetch that ended has left. Only from a marked file: anything else is the user's.
pub(crate) fn clear(file: &File) -> io::Result<()> {
    if read(file)? != Marked::No {
        file.set_len(0)?;
    }
    Ok(())
}

/// Cuts a file to nothing because the user did, whatever it was. It is an ordinary, empty file afterwards.
pub(crate) fn cut(file: &File) -> io::Result<()> {
    // First the bytes, which are nobody's while the mark is there, then the mark.
    file.set_len(0)?;
    if read(file)? != Marked::No {
        remove(file)?;
        // It was changed now, not when the drive's version was.
        let now = Timespec {
            tv_sec: 0,
            tv_nsec: UTIME_NOW,
        };
        let times = Timestamps {
            last_access: now,
            last_modification: now,
        };
        rustix::fs::futimens(file, &times)?;
        // As for a fetched file: the mark must not come back.
        file.sync_all()?;
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use proptest::prelude::*;

    use super::*;
    use crate::sys::{Stat, TO_KNOW};

    fn mark(version: &str) -> Mark {
        let modified = Moment {
            seconds: 1_700_000_000,
            nanos: 5,
        };
        Mark::new("item!1", version, 7, modified).unwrap()
    }

    fn file() -> File {
        tempfile::tempfile().unwrap()
    }

    #[test]
    fn a_mark_is_read_as_it_was_set() {
        let file = file();
        assert_eq!(read(&file).unwrap(), Marked::No);
        set(&file, &mark("a")).unwrap();
        assert_eq!(read(&file).unwrap(), Marked::OnlineOnly(mark("a")));
        assert_eq!(Stat::of(&file).unwrap().modified, (1_700_000_000, 5));
    }

    #[test]
    fn a_file_with_content_gets_no_mark_by_mistake() {
        let file = file();
        file.set_len(1).unwrap();
        let refused = set(&file, &mark("a")).unwrap_err();
        assert_eq!(refused.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(read(&file).unwrap(), Marked::No);
    }

    #[test]
    fn a_damaged_mark_is_never_an_ordinary_file() {
        let file = file();
        let long = "x".repeat(LONGEST + 1);
        let damaged = [
            "",
            "1",
            "2\n7\n1\n5\ni\nv",
            "1\n07\n1\n5\ni\nv",
            "1\n7\n1\n5\ni\nv\n",
            &long,
        ];
        for text in damaged {
            rustix::fs::fsetxattr(&file, ATTRIBUTE, text.as_bytes(), XattrFlags::empty()).unwrap();
            assert_eq!(read(&file).unwrap(), Marked::Damaged, "{text:?}");
        }
    }

    /// Of a read-only file, which is only known by where it is.
    #[test]
    fn what_was_written_into_a_marked_file_can_be_kept() {
        use std::{
            io::{Read as _, Write as _},
            os::unix::fs::PermissionsExt,
        };

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        let mut made = File::create_new(&path).unwrap();
        set(&made, &mark("a")).unwrap();
        made.write_all(b"typed").unwrap();
        std::fs::set_permissions(&path, PermissionsExt::from_mode(0o444)).unwrap();
        let known = rustix::fs::open(&path, TO_KNOW, Mode::empty()).unwrap();
        damage(&known).unwrap();
        assert_eq!(read(&known).unwrap(), Marked::Damaged);
        let mut opened = open_content(&known).unwrap();
        let mut text = String::new();
        opened.read_to_string(&mut text).unwrap();
        assert_eq!(text, "typed");
        opened.set_len(0).unwrap();
        assert_eq!(Stat::of(&known).unwrap().size, 0);
        assert_eq!(Stat::of(&known).unwrap().mode, 0o444);
        strip(&known).unwrap();
        assert!(damage(&known).is_err(), "it has none");
        assert_eq!(read(&known).unwrap(), Marked::No);
    }

    #[test]
    fn a_fetched_file_is_ordinary_only_with_the_mark_it_was_fetched_for() {
        let file = file();
        set(&file, &mark("a")).unwrap();
        write(&file, &mark("b")).unwrap();
        assert!(!complete(&file, &mark("a")).unwrap());
        assert_eq!(read(&file).unwrap(), Marked::OnlineOnly(mark("b")));
        assert!(complete(&file, &mark("b")).unwrap());
        assert_eq!(read(&file).unwrap(), Marked::No);
    }

    #[test]
    fn leftovers_are_cleared_from_marked_files_only() {
        let file = file();
        let length = || file.metadata().unwrap().len();
        file.set_len(4).unwrap();
        clear(&file).unwrap();
        assert_eq!(length(), 4);
        write(&file, &mark("a")).unwrap();
        clear(&file).unwrap();
        assert_eq!(length(), 0);
        assert_eq!(read(&file).unwrap(), Marked::OnlineOnly(mark("a")));
    }

    #[test]
    fn a_file_cut_to_nothing_is_the_users() {
        let file = file();
        set(&file, &mark("a")).unwrap();
        cut(&file).unwrap();
        assert_eq!(read(&file).unwrap(), Marked::No);
        assert!(Stat::of(&file).unwrap().modified.0 > 1_700_000_000);
    }

    proptest! {
        #[test]
        fn every_mark_that_can_be_made_can_be_read(
            item in ".{0,40}", version in ".{0,40}", size: u64, seconds: i64, nanos: u32,
        ) {
            if let Ok(mark) = Mark::new(item, version, size, Moment { seconds, nanos }) {
                prop_assert_eq!(Mark::parse(mark.text().as_bytes()), Some(mark));
            }
        }

        #[test]
        fn no_text_makes_a_mark_that_is_written_otherwise(
            parts in proptest::collection::vec(
                prop_oneof![
                    Just(String::from("1")), Just(String::from("0")), Just(String::from("01")),
                    Just(String::from("+1")), Just(String::from("-1")), Just(String::from("-0")),
                    Just(String::new()), Just(String::from(" 1")), "[0-9]{1,20}", "[a-z\\r]{1,3}",
                ],
                4..8,
            ),
            format in prop_oneof![9 => Just("1"), 1 => Just("2")],
        ) {
            let text = format!("{format}\n{}", parts.join("\n"));
            if let Some(mark) = Mark::parse(text.as_bytes()) {
                prop_assert_eq!(mark.text(), text);
            }
        }
    }

    #[test]
    fn everything_of_ours_is_stripped_and_nothing_else() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        std::fs::write(&path, "content").unwrap();
        let give = |name: &str| rustix::fs::setxattr(&path, name, b"1", XattrFlags::empty());
        for name in [ATTRIBUTE, "user.asya-drive.anything", "user.tag"] {
            give(name).unwrap();
        }
        let read_only = std::os::unix::fs::PermissionsExt::from_mode(0o444);
        std::fs::set_permissions(&path, read_only).unwrap();
        let known =
            rustix::fs::open(&path, crate::sys::TO_KNOW, rustix::fs::Mode::empty()).unwrap();
        assert!(strip(&known).unwrap());
        assert!(!strip(&known).unwrap());
        // The system may add its own, such as a security label.
        let left = names(&itself(&known)).unwrap();
        let left = left.split(|byte| *byte == 0);
        let left: Vec<_> = left.filter(|name| name.starts_with(b"user.")).collect();
        assert_eq!(left, [b"user.tag"]);
        assert_eq!(std::fs::read(&path).unwrap(), b"content");
        assert_eq!(Stat::of(&known).unwrap().mode, 0o444);
    }
}
