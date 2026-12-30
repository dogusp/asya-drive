//! The marks of the files in the storage folder, and what the version of a content is for the system.
//!
//! An online-only file is an empty file with the attribute [`ATTRIBUTE`], as on Linux. A second one says of a file that
//! was fetched which version it came from. For macOS asks for a content again when its version has another name, and
//! fetching a file or giving its space back changes no content.

use std::{ffi::CStr, fs::File, io, os::fd::BorrowedFd};

use asya_drive_engine::{FileKey, OnlineMark, RemoteId, Shows, Version};
use asya_drive_local::Timestamp;
use rustix::{
    fs::{Mode, OFlags, XattrFlags},
    io::Errno,
};
use sha2::{Digest as _, Sha256};

use crate::files::{self, Seen};

/// The attribute of an online-only file.
pub const ATTRIBUTE: &str = "user.asya-drive.online-only";
/// What all attributes of ours begin with.
pub const OURS: &str = "user.asya-drive.";
/// The attribute of a file that was fetched.
const CAME: &str = "user.asya-drive.came-from";

/// The longest value of ours.
const LONGEST: usize = 2048;
/// The first line: how the rest is written.
const FORMAT: &str = "1";

#[cfg(target_os = "macos")]
const NONE: Errno = Errno::NOATTR;
#[cfg(not(target_os = "macos"))]
const NONE: Errno = Errno::NODATA;

/// What a file's mark says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Marked {
    /// None: the content is here.
    No,
    OnlineOnly(Shows),
    /// There is one that cannot be understood. The file's bytes must not be used.
    Damaged,
}

fn text(shows: &Shows) -> Option<String> {
    let (id, version) = (shows.mark.id.as_str(), shows.mark.version.as_str());
    let is_usable = |name: &str| !name.is_empty() && !name.chars().any(char::is_control);
    let (seconds, nanos) = (shows.modified.sec(), shows.modified.nsec());
    let text = format!(
        "{FORMAT}\n{}\n{seconds}\n{nanos}\n{id}\n{version}",
        shows.size
    );
    let fits = i64::try_from(shows.size).is_ok() && text.len() <= LONGEST;
    (is_usable(id) && is_usable(version) && fits).then_some(text)
}

/// Reads what [`text`] wrote, and nothing else.
fn parse(value: &[u8]) -> Option<Shows> {
    let value = std::str::from_utf8(value).ok()?;
    let mut lines = value.split('\n');
    if lines.next()? != FORMAT {
        return None;
    }
    let size = lines.next()?.parse().ok()?;
    let modified = Timestamp::new(lines.next()?.parse().ok()?, lines.next()?.parse().ok()?)?;
    let shows = Shows {
        mark: OnlineMark {
            id: RemoteId::new(lines.next()?),
            version: Version::new(lines.next()?),
        },
        size,
        modified,
    };
    (lines.next().is_none() && text(&shows)? == value).then_some(shows)
}

/// The value of an attribute; `None` without one. An error when it may be there and cannot be read.
fn value(file: &File, name: &str) -> io::Result<Option<Vec<u8>>> {
    let mut value = Vec::with_capacity(LONGEST + 256);
    let room = rustix::buffer::spare_capacity(&mut value);
    match rustix::fs::fgetxattr(file, name, room) {
        Ok(_) => Ok(Some(value)),
        Err(errno) if errno == NONE || errno == Errno::OPNOTSUPP => Ok(None),
        // Longer than any of ours.
        Err(Errno::RANGE) => Ok(Some(Vec::new())),
        Err(errno) => Err(errno.into()),
    }
}

fn set(file: &File, name: &str, value: &str) -> io::Result<()> {
    files::although_read_only(file, || {
        rustix::fs::fsetxattr(file, name, value.as_bytes(), XattrFlags::empty())
    })
    .map_err(Into::into)
}

fn unset(file: &File, name: &str) -> io::Result<()> {
    match files::although_read_only(file, || rustix::fs::fremovexattr(file, name)) {
        Err(errno) if errno == NONE || errno == Errno::OPNOTSUPP => Ok(()),
        done => done.map_err(Into::into),
    }
}

pub(crate) fn read(file: &File) -> io::Result<Marked> {
    Ok(match value(file, ATTRIBUTE)? {
        None => Marked::No,
        Some(value) => parse(&value).map_or(Marked::Damaged, Marked::OnlineOnly),
    })
}

/// What a file of a storage folder is, for whoever moves the files out of it or into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mark {
    /// It has its content.
    None,
    /// Its content is only on the drive, or not all of it is here.
    OnlineOnly {
        /// The item it stands for.
        item: String,
        /// The version of that.
        version: String,
        /// Its size.
        size: u64,
    },
    /// It has a mark that cannot be understood.
    Damaged,
}

/// What the mark of an open file says.
///
/// # Errors
///
/// When it may have one that cannot be read.
pub fn mark_of(file: &File) -> io::Result<Mark> {
    Ok(match read(file)? {
        Marked::No => Mark::None,
        Marked::Damaged => Mark::Damaged,
        Marked::OnlineOnly(shows) => Mark::OnlineOnly {
            item: shows.mark.id.as_str().to_owned(),
            version: shows.mark.version.as_str().to_owned(),
            size: shows.size,
        },
    })
}

/// Takes every mark of ours from an open file: it is the user's as it is.
///
/// # Errors
///
/// What the system says.
pub fn take_mark_away(file: &File) -> io::Result<()> {
    strip(file)
}

/// Makes the mark of a file one that nobody can read ([`Mark::Damaged`]), in one step: what is in the file is no part of
/// a download any more, whatever comes after this.
///
/// # Errors
///
/// What the system says. The mark is then as it was.
pub fn damage(file: &File) -> io::Result<()> {
    set(file, ATTRIBUTE, "unreadable")
}

/// Opens the file `name` in `folder` to change what is in it, also one that is read-only. An error when that is not
/// `file` any more.
///
/// # Errors
///
/// What the system says.
pub fn open_content(folder: BorrowedFd<'_>, name: &CStr, file: &File) -> io::Result<File> {
    // Never waiting: another program may hold the file at this moment.
    let how = OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let opened = files::although_read_only(file, || {
        rustix::fs::openat(folder, name, how, Mode::empty())
    })?;
    let opened = File::from(opened);
    let (one, other) = (rustix::fs::fstat(file)?, rustix::fs::fstat(&opened)?);
    if (one.st_dev, one.st_ino) != (other.st_dev, other.st_ino) {
        return Err(io::Error::other("another file has its name by now"));
    }
    Ok(opened)
}

/// Takes our attributes from a file that comes from elsewhere: a mark that came along means nothing (§7, rule 17).
pub(crate) fn strip(file: &File) -> io::Result<()> {
    unset(file, ATTRIBUTE)?;
    unset(file, CAME)
}

/// Marks a file, whatever it had.
pub(crate) fn write(file: &File, shows: &Shows) -> io::Result<()> {
    set(
        file,
        ATTRIBUTE,
        &text(shows).ok_or(io::ErrorKind::InvalidInput)?,
    )
}

/// Makes a new, empty file online only, before it has its name.
pub(crate) fn make(file: &File, shows: &Shows) -> io::Result<()> {
    if file.metadata()?.len() != 0 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    write(file, shows)?;
    files::date(file, shows.modified)?;
    file.sync_all()
}

/// Takes the bytes out of a marked file, and gives it the time it shows: by that the base knows it.
pub(crate) fn clear(file: &File, shows: &Shows) -> io::Result<()> {
    file.set_len(0)?;
    files::date(file, shows.modified)
}

/// The one step that makes a fetched file an ordinary one: its content is on the disk and it has its time. `false`,
/// and nothing done, when it does not stand for `shows` any more.
pub(crate) fn complete(file: &File, shows: &Shows) -> io::Result<bool> {
    let is_still = |now: Marked| matches!(now, Marked::OnlineOnly(now) if now == *shows);
    if !is_still(read(file)?) {
        return Ok(false);
    }
    let key = Seen::of_file(file)?.key;
    let text = text(shows).ok_or(io::ErrorKind::InvalidInput)?;
    // First where it came from, which means nothing beside a mark.
    set(file, CAME, &format!("{}\n{text}", id_of(key)))?;
    unset(file, ATTRIBUTE)?;
    if let Err(error) = file.sync_all() {
        // Online only as before, as far as this disk still does anything.
        write(file, shows)?;
        return Err(error);
    }
    Ok(true)
}

fn id_of(key: FileKey) -> String {
    let born = key.born.unwrap_or_default();
    format!("{:x}.{:x}.{:x}", key.inode, born.sec(), born.nsec())
}

/// The version of the content of an open file, as the system is told: at most 128 bytes, and another one whenever the
/// content is another. `None` for a damaged mark.
///
/// Every change in the storage folder comes in a new file, so the file, its size and its time name a content. One that
/// was fetched has the name of what it was fetched for, as long as it is what came.
pub(crate) fn version(file: &File, seen: &Seen) -> io::Result<Option<String>> {
    let shows = match read(file)? {
        Marked::Damaged => return Ok(None),
        Marked::OnlineOnly(shows) => Some(shows),
        Marked::No => value(file, CAME)?.and_then(|came| {
            let end = came.iter().position(|byte| *byte == b'\n')?;
            // A copy of the file has the attribute too.
            let is_this = came.get(..end)? == id_of(seen.key).as_bytes();
            let shows = parse(came.get(end + 1..)?)?;
            (is_this && (shows.size, shows.modified) == (seen.size, seen.modified)).then_some(shows)
        }),
    };
    Ok(Some(match shows {
        Some(shows) => of_the_drive(&shows.mark),
        None => format!(
            "h.{}.{:x}.{:x}.{:x}",
            id_of(seen.key),
            seen.size,
            seen.modified.sec(),
            seen.modified.nsec()
        ),
    }))
}

fn of_the_drive(mark: &OnlineMark) -> String {
    use std::fmt::Write as _;

    let mut hash = Sha256::new();
    hash.update(mark.id.as_str().as_bytes());
    hash.update([0]);
    hash.update(mark.version.as_str().as_bytes());
    let mut name = String::from("o.");
    for byte in hash.finalize() {
        // Writing into a string cannot fail.
        let _ = write!(name, "{byte:02x}");
    }
    name
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::io::Write as _;

    use proptest::prelude::*;

    use super::*;

    fn shows(version: &str, size: u64) -> Shows {
        Shows {
            mark: OnlineMark {
                id: RemoteId::new("item!1"),
                version: Version::new(version),
            },
            size,
            modified: Timestamp::new(1_700_000_000, 5000).unwrap(),
        }
    }

    fn version_of(file: &File) -> String {
        version(file, &Seen::of_file(file).unwrap())
            .unwrap()
            .unwrap()
    }

    #[test]
    fn fetching_a_file_and_freeing_it_change_no_version() {
        let mut file = tempfile::NamedTempFile::new().unwrap().into_file();
        let one = shows("v1", 5);
        make(&file, &one).unwrap();
        let version = version_of(&file);
        assert!(version.starts_with("o."));
        assert!(version.len() <= 128);
        file.write_all(b"hello").unwrap();
        files::date(&file, one.modified).unwrap();
        assert!(complete(&file, &one).unwrap());
        assert_eq!(read(&file).unwrap(), Marked::No);
        assert_eq!(version_of(&file), version);
        write(&file, &one).unwrap();
        clear(&file, &one).unwrap();
        assert_eq!(version_of(&file), version);
        let mark = Mark::OnlineOnly {
            item: "item!1".to_owned(),
            version: "v1".to_owned(),
            size: 5,
        };
        assert_eq!(mark_of(&file).unwrap(), mark);
        write(&file, &shows("v2", 5)).unwrap();
        assert_ne!(version_of(&file), version);
        take_mark_away(&file).unwrap();
        assert_eq!(mark_of(&file).unwrap(), Mark::None);
    }

    #[test]
    fn an_edit_and_a_copy_are_other_versions() {
        let mut file = tempfile::NamedTempFile::new().unwrap().into_file();
        let one = shows("v1", 5);
        make(&file, &one).unwrap();
        file.write_all(b"hello").unwrap();
        files::date(&file, one.modified).unwrap();
        assert!(complete(&file, &one).unwrap());
        let came = version_of(&file);
        // With all attributes, the size and the time.
        let mut copy = tempfile::NamedTempFile::new().unwrap().into_file();
        copy.write_all(b"HELLO").unwrap();
        let value = value(&file, CAME).unwrap().unwrap();
        set(&copy, CAME, std::str::from_utf8(&value).unwrap()).unwrap();
        files::date(&copy, one.modified).unwrap();
        assert!(version_of(&copy).starts_with("h."));
        files::date(&file, Timestamp::new(1_700_000_001, 0).unwrap()).unwrap();
        assert_ne!(version_of(&file), came);
    }

    #[test]
    fn a_mark_that_is_not_ours_is_damaged_and_never_completed() {
        let file = tempfile::NamedTempFile::new().unwrap().into_file();
        set(&file, ATTRIBUTE, "2\nsomething").unwrap();
        assert_eq!(read(&file).unwrap(), Marked::Damaged);
        assert!(
            version(&file, &Seen::of_file(&file).unwrap())
                .unwrap()
                .is_none()
        );
        write(&file, &shows("v2", 0)).unwrap();
        assert!(!complete(&file, &shows("v1", 0)).unwrap());
        assert_eq!(read(&file).unwrap(), Marked::OnlineOnly(shows("v2", 0)));
    }

    proptest! {
        #[test]
        fn a_mark_reads_as_it_was_written(
            id in "[a-zA-Z0-9!%_-]{1,60}", version in "[ -~]{1,60}",
            size in 0..=i64::MAX as u64, sec in any::<i64>(), nsec in 0_u32..1_000_000_000,
        ) {
            let mark = OnlineMark { id: RemoteId::new(&id), version: Version::new(&version) };
            let modified = Timestamp::new(sec, nsec).unwrap();
            let shows = Shows { mark, size, modified };
            prop_assert_eq!(parse(text(&shows).unwrap().as_bytes()), Some(shows));
        }

        #[test]
        fn anything_else_is_no_mark(bytes in proptest::collection::vec(any::<u8>(), 0..80)) {
            if let Some(shows) = parse(&bytes) {
                prop_assert_eq!(text(&shows).unwrap().into_bytes(), bytes);
            }
        }
    }
}
