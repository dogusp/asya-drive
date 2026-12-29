//! Opening a folder and showing a file on Windows: the Explorer, through the shell.

use std::{
    fs::{File, OpenOptions},
    io,
    os::windows::fs::OpenOptionsExt as _,
    path::PathBuf,
    time::Duration,
};

use asya_drive_portable::windows::{file_id, path_of, plain};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
};

use super::shell::{self, Unasked};
use crate::{ActivationToken, NotShown};

/// How long the shell may take, by default.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(20);

/// Why the Explorer could not show it.
#[derive(Debug, thiserror::Error)]
#[error("Windows did not show it")]
pub struct NoFileManager(#[source] pub io::Error);

/// The Explorer.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileManager;

impl FileManager {
    /// The user's file manager.
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Opens `folder`, an open folder, in the Explorer. Windows has no use for a token.
    ///
    /// # Errors
    ///
    /// [`NotShown`] when it was not shown, with the reason.
    pub async fn open_folder(
        &self,
        folder: File,
        _: Option<&ActivationToken>,
    ) -> Result<(), NotShown> {
        if !folder.metadata().map_err(NotShown::Gone)?.is_dir() {
            return Err(NotShown::NotAFolder);
        }
        let path = shell_path(&folder).map_err(NotShown::Gone)?;
        // The open folder is kept until then, so that nothing else gets its number.
        ask(move || shell::open_folder(&path), folder).await
    }

    /// Shows `item`, an open file or folder, selected in the folder it is in. The folder itself is not needed
    /// here: Windows finds it.
    ///
    /// # Errors
    ///
    /// [`NotShown`] when it was not shown, with the reason.
    pub async fn show_in_folder(
        &self,
        item: File,
        _: File,
        _: Option<&ActivationToken>,
    ) -> Result<(), NotShown> {
        let path = shell_path(&item).map_err(NotShown::Gone)?;
        ask(move || shell::select(&path), item).await
    }
}

async fn ask(
    work: impl FnOnce() -> io::Result<()> + Send + 'static,
    open: File,
) -> Result<(), NotShown> {
    let done = shell::ask(CALL_TIMEOUT, move || {
        let done = work();
        drop(open);
        done
    });
    done.await.map_err(|unasked| match unasked {
        Unasked::TimedOut => NotShown::TimedOut,
        Unasked::Failed(error) => NotShown::Failed(NoFileManager(error)),
    })
}

/// Where `item` is now, as the shell takes it, checked to be the same: without the mark of the long form a
/// name that ends in a dot leads to another one.
fn shell_path(item: &File) -> io::Result<PathBuf> {
    let path = plain(&path_of(item)?).ok_or(io::ErrorKind::NotFound)?;
    let found = OpenOptions::new()
        // Nothing but looking at it.
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    if file_id(&found)? == file_id(item)? {
        Ok(path)
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn a_renamed_file_is_found_and_one_the_shell_cannot_name_is_not() {
        let dir = tempfile::tempdir().unwrap();
        // The long form, which takes every name.
        let root = fs::canonicalize(dir.path()).unwrap();
        fs::write(root.join("a"), "").unwrap();
        let file = File::open(root.join("a")).unwrap();
        fs::rename(root.join("a"), root.join("b")).unwrap();
        let path = shell_path(&file).unwrap();
        assert_eq!(path, plain(&root).unwrap().join("b"));

        fs::write(root.join("b."), "another").unwrap();
        let dotted = File::open(root.join("b.")).unwrap();
        assert!(shell_path(&dotted).is_err());
    }

    #[tokio::test]
    async fn only_a_folder_is_opened() {
        let file = tempfile::tempfile().unwrap();
        let result = FileManager::new().open_folder(file, None).await;
        assert!(matches!(result, Err(NotShown::NotAFolder)), "{result:?}");
    }
}
