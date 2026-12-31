//! What the engine's tests do in each system's own way: shared by those in `src` and those in `tests`.

#![allow(dead_code, reason = "each test program uses part of it")]
#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
};

use asya_drive_local::Trash;

/// Makes a folder nobody else may write to. On Windows it is as private as the one it is in, the user's own
/// temporary folder.
pub(crate) fn private_folder(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::DirBuilderExt::mode(&mut fs::DirBuilder::new(), 0o700).create(path);
    #[cfg(windows)]
    fs::create_dir(path)
}

/// Makes a link at `path` that leads nowhere.
pub(crate) fn broken_link(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink("/nowhere/at/all", path);
    #[cfg(windows)]
    std::os::windows::fs::symlink_file(r"C:\nowhere\at\all", path)
}

/// Opens a file without waiting for the engine, which may hold a lease on it. Only Linux has these.
pub(crate) fn open_at_once(options: &mut OpenOptions, path: &Path) -> io::Result<fs::File> {
    // `O_NONBLOCK`.
    #[cfg(target_os = "linux")]
    std::os::unix::fs::OpenOptionsExt::custom_flags(options, 0x800);
    options.open(path)
}

/// The number the engine knows the item at `path` by, of the link itself when it is one.
pub(crate) fn number(path: &Path) -> io::Result<u64> {
    #[cfg(unix)]
    return Ok(std::os::unix::fs::MetadataExt::ino(
        &path.symlink_metadata()?,
    ));
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;

        /// `FILE_FLAG_BACKUP_SEMANTICS`, which folders need, and `FILE_FLAG_OPEN_REPARSE_POINT`.
        const ALSO_FOLDERS_AND_LINKS: u32 = 0x0200_0000 | 0x0020_0000;
        let item = OpenOptions::new()
            .access_mode(0)
            .custom_flags(ALSO_FOLDERS_AND_LINKS)
            .open(path)?;
        let number = asya_drive_portable::windows::file_id(&item)?.file;
        let (low, high) = number.split_at(8);
        let half = |half: &[u8]| u64::from_le_bytes(half.try_into().unwrap());
        // As `crates/local` makes one number of them.
        Ok(half(low) ^ half(high))
    }
}

/// A name that is no text; a Mac's disks take none.
#[allow(clippy::unnecessary_wraps, reason = "a Mac has none")]
pub(crate) fn odd_name() -> Option<OsString> {
    #[cfg(target_os = "linux")]
    return Some(std::os::unix::ffi::OsStringExt::from_vec(
        b"caf\xe9.txt".to_vec(),
    ));
    #[cfg(target_os = "macos")]
    return None;
    // Half a letter.
    #[cfg(windows)]
    Some(std::os::windows::ffi::OsStringExt::from_wide(&[
        0xD83D, 0x2E, 0x74,
    ]))
}

/// What the system answers when a disk has no space left.
pub(crate) const DISK_FULL: i32 = if cfg!(windows) { 112 } else { 28 };

/// What it answers when somebody may not do something.
pub(crate) const DENIED: i32 = if cfg!(windows) { 5 } else { 13 };

/// What it answers when the disk itself fails.
pub(crate) const FAULT: i32 = if cfg!(windows) { 1117 } else { 5 };

/// `path` relative to `root`, with `/` between its names, as the engine tells it on every system.
pub(crate) fn below(root: &Path, path: &Path) -> PathBuf {
    let names = path.strip_prefix(root).unwrap().iter();
    names.fold(PathBuf::new(), |path, name| {
        asya_drive_portable::join_below(&path, name)
    })
}

/// The trash of the test's own `home`, never the user's.
pub(crate) fn trash(home: &Path) -> Trash {
    Trash::new(&trash_place(home)).home_only()
}

/// The folder that has the trash in it.
pub(crate) fn trash_place(home: &Path) -> PathBuf {
    home.join(".local").join("share")
}

/// Where that trash has what was moved to it.
pub(crate) fn trash_files(home: &Path) -> PathBuf {
    trash_place(home).join("Trash").join("files")
}
