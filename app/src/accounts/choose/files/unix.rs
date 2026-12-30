//! Files that were chosen, on Linux and a Mac. What is no ordinary file, such as a pipe that nobody writes to or reads
//! from, is refused without waiting for it.

use std::{io, path::Path};

use asya_drive_ipc::OwnedFile;
use rustix::fs::{Mode, OFlags};

use crate::accounts::{machine::ReportFile, sealed::Sealed};

/// Only to hold on to a folder.
#[cfg(target_os = "linux")]
const FOLDER: OFlags = OFlags::PATH;
#[cfg(target_os = "macos")]
const FOLDER: OFlags = OFlags::RDONLY;

/// Opens an ordinary file for writing, which is made if there is none. What one holds stays: the
/// daemon replaces it once it has the archive. Only the user may read a new one.
pub(in super::super) fn create(path: &Path) -> io::Result<ReportFile> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("it isn't a file"));
    };
    let folder = rustix::fs::open(
        parent,
        FOLDER | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = rustix::fs::openat(
        &folder,
        name,
        // A pipe that nobody reads is refused, not waited for.
        OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::RUSR | Mode::WUSR,
    )?;
    let kind = rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&file)?.st_mode);
    if !kind.is_file() {
        return Err(io::Error::other("it isn't an ordinary file"));
    }
    Ok(ReportFile {
        file: Sealed::from(file),
        folder: Sealed::from(folder),
        name: name.to_string_lossy().into_owned(),
        path: parent
            .to_str()
            .filter(|_| !is_passed_in(parent))
            .map(ToOwned::to_owned),
    })
}

/// Whether `folder` is one the portal made to pass a file into the Flatpak: its path says nothing to
/// the user, who chose another.
fn is_passed_in(folder: &Path) -> bool {
    folder.starts_with("/run/flatpak/doc")
        || folder
            .strip_prefix("/run/user")
            .is_ok_and(|rest| rest.iter().nth(1).is_some_and(|part| part == "doc"))
}

/// Opens an ordinary file for reading. What is no ordinary file, such as a pipe that nobody writes
/// to, is refused without waiting for it.
pub(in super::super) fn open(path: &Path) -> io::Result<OwnedFile> {
    let file = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
    )?;
    let kind = rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&file)?.st_mode);
    if kind.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("it isn't an ordinary file"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_report_gets_a_file_only_its_user_can_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("report.tar.gz");
        create(&place).unwrap();
        let rights = std::fs::metadata(&place).unwrap().permissions().mode();
        assert_eq!(rights & 0o077, 0, "{rights:o}");
    }

    #[test]
    fn what_is_no_file_is_refused_without_waiting() {
        let folder = tempfile::tempdir().unwrap();
        assert!(create(Path::new("/")).is_err());
        assert!(create(Path::new("/dev/null")).is_err(), "a device");
        // Without `NONBLOCK` these would wait for somebody at its other end.
        let pipe = folder.path().join("pipe");
        let made = std::process::Command::new("mkfifo").arg(&pipe).status();
        assert!(made.unwrap().success());
        assert!(create(&pipe).is_err());
        assert!(open(&pipe).is_err());
    }

    #[test]
    fn a_folder_of_the_portal_is_not_named() {
        for passed_in in ["/run/user/1000/doc/1a2b3c", "/run/flatpak/doc/1a2b3c"] {
            assert!(is_passed_in(Path::new(passed_in)), "{passed_in}");
        }
        for own in [
            "/home/alex",
            "/home/alex/doc",
            "/run/user/1000",
            "/run/user/1000/documents",
            "/run/media/alex/doc",
        ] {
            assert!(!is_passed_in(Path::new(own)), "{own}");
        }
    }
}
