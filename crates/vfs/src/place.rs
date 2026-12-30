//! The place of the mount: the folder that is under it. While nothing is mounted it is closed, so that nothing can be
//! saved there by mistake, and it holds one text that says where the files are (DESIGN §20.7).

use std::{
    fs::File,
    io::{self, Write as _},
    os::fd::OwnedFd,
    path::{Path, PathBuf},
};

use rustix::{
    fs::{AtFlags, Dir, Mode, OFlags, XattrFlags},
    io::Errno,
};

use crate::sys::{Stat, TO_KNOW, itself};

/// The name of the text.
pub const NOTE: &str = "Asya Drive isn't running.txt";

/// Says that a folder is meant for a mount of ours, and that the text in it is ours.
const ATTRIBUTE: &str = "user.asya-drive.place";

/// Open for reading only: closed to its own user too.
const CLOSED: Mode = Mode::RUSR.union(Mode::XUSR);
const OPEN: Mode = Mode::RWXU;

/// Why nothing can be mounted at a place.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PlaceProblem {
    /// It is not there, not a folder (a link is none), or may not be opened.
    #[error("the folder's place can't be opened")]
    Open(#[source] io::Error),
    /// It belongs to another user.
    #[error("the folder's place belongs to another user")]
    NotOurs,
    /// Something is in it that Asya Drive did not put there. It would be out of sight below the mount.
    #[error("something is in the place of the folder")]
    Taken,
    /// It was not prepared: it is some folder, not the one meant for a mount.
    #[error("the folder is not meant for this")]
    NotMeant,
    /// The system refused a change.
    #[error("the folder's place can't be prepared")]
    Prepare(#[source] io::Error),
}

fn changing(problem: impl Into<io::Error>) -> PlaceProblem {
    PlaceProblem::Prepare(problem.into())
}

fn opening(problem: impl Into<io::Error>) -> PlaceProblem {
    PlaceProblem::Open(problem.into())
}

/// Makes `path` the place of a mount, with `note` as its text. A folder that is there is taken when it is empty but
/// for our text; what the user has in it is never touched. Nothing may be mounted there at the moment.
///
/// # Errors
///
/// [`PlaceProblem`]; [`Taken`](PlaceProblem::Taken) when the folder holds anything else.
pub fn prepare(path: &Path, note: &str) -> Result<(), PlaceProblem> {
    match rustix::fs::mkdir(path, OPEN) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(problem) => return Err(opening(problem)),
    }
    let folder = open(path)?;
    if !only_ours_inside(&folder)? {
        return Err(PlaceProblem::Taken);
    }
    rustix::fs::fchmod(&folder, OPEN).map_err(changing)?;
    let prepared = write_note(&folder, note).and_then(|()| {
        rustix::fs::fsetxattr(&folder, ATTRIBUTE, b"1", XattrFlags::empty())
            .map_err(io::Error::from)
    });
    rustix::fs::fchmod(&folder, CLOSED).map_err(changing)?;
    prepared.map_err(changing)
}

fn write_note(folder: &OwnedFd, note: &str) -> io::Result<()> {
    match rustix::fs::unlinkat(folder, NOTE, AtFlags::empty()) {
        Ok(()) | Err(Errno::NOENT) => {}
        Err(problem) => return Err(problem.into()),
    }
    let how = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut file = File::from(rustix::fs::openat(
        folder,
        NOTE,
        how,
        Mode::RUSR | Mode::WUSR,
    )?);
    // First whose it is: a text that was cut off by a crash is then replaced and not taken for the user's.
    rustix::fs::fsetxattr(&file, ATTRIBUTE, b"1", XattrFlags::empty())?;
    file.write_all(note.as_bytes())?;
    Ok(rustix::fs::fchmod(&file, Mode::RUSR)?)
}

fn open(path: &Path) -> Result<OwnedFd, PlaceProblem> {
    let how = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let folder = rustix::fs::open(path, how, Mode::empty()).map_err(opening)?;
    let stat = Stat::of(&folder).map_err(opening)?;
    if stat.user != rustix::process::geteuid().as_raw() {
        return Err(PlaceProblem::NotOurs);
    }
    Ok(folder)
}

fn has_attribute(file: &OwnedFd) -> Result<bool, PlaceProblem> {
    let mut value = Vec::with_capacity(8);
    let room = rustix::buffer::spare_capacity(&mut value);
    match rustix::fs::getxattr(itself(file), ATTRIBUTE, room) {
        Ok(_) => Ok(value == b"1"),
        Err(Errno::NODATA | Errno::OPNOTSUPP | Errno::RANGE) => Ok(false),
        Err(problem) => Err(opening(problem)),
    }
}

fn only_ours_inside(folder: &OwnedFd) -> Result<bool, PlaceProblem> {
    for entry in Dir::read_from(folder).map_err(opening)? {
        let entry = entry.map_err(opening)?;
        match entry.file_name().to_bytes() {
            b"." | b".." => {}
            name if name == NOTE.as_bytes() => {
                let note = rustix::fs::openat(folder, NOTE, TO_KNOW, Mode::empty());
                let note = note.map_err(opening)?;
                let is_file = Stat::of(&note).map_err(opening)?.is_file();
                if !is_file || !has_attribute(&note)? {
                    return Ok(false);
                }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

/// A place that was looked at and is open for the mount until this goes.
#[derive(Debug)]
pub(crate) struct Ready {
    folder: OwnedFd,
    /// Free of links, as the table of mounts has it.
    pub(crate) path: PathBuf,
}

impl Ready {
    /// Checks that `path` is a prepared place and nothing else. For the mounting program.
    pub(crate) fn check(path: &Path) -> Result<Self, PlaceProblem> {
        let folder = open(path)?;
        if !has_attribute(&folder)? {
            return Err(PlaceProblem::NotMeant);
        }
        if !only_ours_inside(&folder)? {
            return Err(PlaceProblem::Taken);
        }
        let path = std::fs::read_link(itself(&folder)).map_err(opening)?;
        // `fusermount3` mounts only on a folder its user may write to. The mount covers it in the same moment.
        rustix::fs::fchmod(&folder, OPEN).map_err(changing)?;
        Ok(Self { folder, path })
    }

    /// Closes the folder, which the mount covers by now. A program that found it open can have come this far, but
    /// after this none can save anything in it.
    pub(crate) fn close(&self) -> Result<(), PlaceProblem> {
        rustix::fs::fchmod(&self.folder, CLOSED).map_err(changing)
    }

    /// Whether still nothing of the user's is in it. Asked again when it is covered by the mount and [closed](Self::close):
    /// until then a program could save something here, which would be out of sight from now on.
    pub(crate) fn is_empty(&self) -> Result<bool, PlaceProblem> {
        only_ours_inside(&self.folder)
    }

    /// Whether the folder is still where it was looked at.
    pub(crate) fn is_there(&self) -> io::Result<bool> {
        Ok(self.now_at()? == self.path)
    }

    /// Where the folder is now, which is not `path` when it was moved.
    pub(crate) fn now_at(&self) -> io::Result<PathBuf> {
        std::fs::read_link(itself(&self.folder))
    }
}

impl Drop for Ready {
    fn drop(&mut self) {
        // The folder below the mount, which this still has open.
        if let Err(problem) = rustix::fs::fchmod(&self.folder, CLOSED) {
            tracing::warn!(error = %problem, "the place of a folder can't be closed");
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests")]
mod tests {
    use super::*;

    fn mode(path: &Path) -> u16 {
        Stat::at(rustix::fs::CWD, path).unwrap().mode
    }

    #[test]
    fn a_prepared_place_is_closed_and_says_why() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("OneDrive");
        prepare(&place, "one").unwrap();
        prepare(&place, "two").unwrap();
        assert_eq!(mode(&place), 0o500);
        assert_eq!(std::fs::read_to_string(place.join(NOTE)).unwrap(), "two");
        if !rustix::process::geteuid().is_root() {
            assert!(std::fs::write(place.join("lost"), "").is_err());
        }
        let ready = Ready::check(&place).unwrap();
        assert_eq!(ready.path, place.canonicalize().unwrap());
        assert_eq!(ready.now_at().unwrap(), ready.path);
        assert_eq!(mode(&place), 0o700);
        assert!(ready.is_empty().unwrap());
        std::fs::write(place.join("saved just now"), "").unwrap();
        assert!(!ready.is_empty().unwrap());
        std::fs::remove_file(place.join("saved just now")).unwrap();
        // Closed before the last look, so nothing can come after it.
        ready.close().unwrap();
        assert_eq!(mode(&place), 0o500);
        assert!(ready.is_empty().unwrap() && ready.is_there().unwrap());
        // Another folder takes its name.
        let aside = folder.path().join("aside");
        std::fs::rename(&place, &aside).unwrap();
        std::fs::create_dir(&place).unwrap();
        assert!(!ready.is_there().unwrap());
        std::fs::remove_dir(&place).unwrap();
        std::fs::rename(&aside, &place).unwrap();
        drop(ready);
        assert_eq!(mode(&place), 0o500);
        rustix::fs::chmod(&place, OPEN).unwrap();
    }

    #[test]
    fn a_folder_with_something_in_it_is_left_as_it_is() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["letter.txt", NOTE] {
            let place = folder.path().join(name.len().to_string());
            std::fs::create_dir(&place).unwrap();
            std::fs::write(place.join(name), "mine").unwrap();
            let before = mode(&place);
            assert!(matches!(prepare(&place, "x"), Err(PlaceProblem::Taken)));
            assert_eq!(std::fs::read_to_string(place.join(name)).unwrap(), "mine");
            assert_eq!(mode(&place), before);
        }
    }

    #[test]
    fn nothing_but_a_prepared_place_is_mounted_on() {
        let folder = tempfile::tempdir().unwrap();
        assert!(matches!(
            Ready::check(folder.path()),
            Err(PlaceProblem::NotMeant)
        ));
        let place = folder.path().join("place");
        prepare(&place, "x").unwrap();
        let link = folder.path().join("link");
        std::os::unix::fs::symlink(&place, &link).unwrap();
        assert!(matches!(Ready::check(&link), Err(PlaceProblem::Open(_))));
        rustix::fs::chmod(&place, OPEN).unwrap();
        std::fs::write(place.join("saved"), "").unwrap();
        assert!(matches!(Ready::check(&place), Err(PlaceProblem::Taken)));
    }
}
