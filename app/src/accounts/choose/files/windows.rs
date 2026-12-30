//! Files that were chosen, on Windows. What is no file on a disk, such as `NUL` or a pipe, is refused.

use std::{
    fs::{File, OpenOptions},
    io,
    path::Path,
};

use asya_drive_ipc::OwnedFile;
use asya_drive_portable::{is_ordinary, open_folder};

use crate::accounts::{machine::ReportFile, sealed::Sealed};

/// Opens an ordinary file for writing, which is made if there is none. What one holds stays: the daemon replaces it once
/// it has the archive. A new one has the rights of the folder it is in, as every file there.
pub(in super::super) fn create(path: &Path) -> io::Result<ReportFile> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("it isn't a file"));
    };
    let folder = open_folder(parent)?;
    let file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    ordinary(&file)?;
    Ok(ReportFile {
        file: Sealed::from(OwnedFile::from(file)),
        folder: Sealed::from(OwnedFile::from(folder)),
        name: name.to_string_lossy().into_owned(),
        path: parent.to_str().map(ToOwned::to_owned),
    })
}

/// Opens an ordinary file for reading.
pub(in super::super) fn open(path: &Path) -> io::Result<OwnedFile> {
    let file = File::open(path)?;
    ordinary(&file)?;
    Ok(file.into())
}

fn ordinary(file: &File) -> io::Result<()> {
    if is_ordinary(file)? {
        Ok(())
    } else {
        Err(io::Error::other("it isn't an ordinary file"))
    }
}
