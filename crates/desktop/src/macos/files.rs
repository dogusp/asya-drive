//! Opening a folder and showing a file on a Mac: the Finder, or what the user has in its place.
#![allow(
    unsafe_code,
    reason = "Apple's own calls; the standard library has none for these"
)]

use std::{
    ffi::OsStr,
    fs::File,
    io,
    os::unix::{ffi::OsStrExt as _, fs::MetadataExt as _},
    path::{Path, PathBuf},
    ptr,
};

use objc2_core_foundation::{CFBoolean, CFRetained, CFURL, kCFURLIsPackageKey};

use super::opener::{Opener, Unasked};
use crate::{ActivationToken, NotShown};

/// Why nothing could be shown.
pub use super::opener::NotTaken as NoFileManager;

/// The user's file manager.
#[derive(Debug, Clone, Default)]
pub struct FileManager(Opener);

impl FileManager {
    /// The user's file manager.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Opens `folder`, an open folder. One that a Mac takes for a single thing (an app, a library of photos) is
    /// shown instead: opening it could run it. macOS has no use for a token.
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
        let path = path_of(&folder).map_err(NotShown::Gone)?;
        if is_plain_folder(&path) {
            self.run(&[path.as_os_str()]).await
        } else {
            self.show(&path).await
        }
    }

    /// Shows `item`, an open file or folder, selected in the folder it is in. The folder itself is not needed
    /// here: the Finder finds it.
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
        self.show(&path_of(&item).map_err(NotShown::Gone)?).await
    }

    async fn show(&self, path: &Path) -> Result<(), NotShown> {
        self.run(&[OsStr::new("-R"), path.as_os_str()]).await
    }

    async fn run(&self, arguments: &[&OsStr]) -> Result<(), NotShown> {
        let done = self.0.run(arguments).await;
        done.map_err(|unasked| match unasked {
            Unasked::TimedOut => NotShown::TimedOut,
            Unasked::Failed(reason) => NotShown::Failed(reason),
        })
    }
}

/// Where `item` is now, checked to be the same.
fn path_of(item: &File) -> io::Result<PathBuf> {
    let path = rustix::fs::getpath(item)?;
    let path = PathBuf::from(OsStr::from_bytes(path.as_bytes()));
    let found = std::fs::symlink_metadata(&path)?;
    let opened = item.metadata()?;
    if (found.dev(), found.ino()) == (opened.dev(), opened.ino()) {
        Ok(path)
    } else {
        Err(io::ErrorKind::NotFound.into())
    }
}

/// Whether macOS says that the folder is no package. Without an answer it counts as one.
fn is_plain_folder(path: &Path) -> bool {
    let Some(address) = CFURL::from_directory_path(path) else {
        return false;
    };
    let mut answer: *const CFBoolean = ptr::null();
    // SAFETY: the key is one of the system's own, whose value is a `CFBoolean` that is given to us; `answer`
    // takes a pointer; and no error is asked for.
    let answer = unsafe {
        let known = address.resource_property_for_key(
            kCFURLIsPackageKey,
            (&raw mut answer).cast(),
            ptr::null_mut(),
        );
        let answer = ptr::NonNull::new(answer.cast_mut()).filter(|_| known);
        answer.map(|answer| CFRetained::from_raw(answer))
    };
    answer.is_some_and(|is_package| !is_package.as_bool())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{super::opener::tests, *};

    #[tokio::test]
    async fn a_folder_is_opened_and_an_app_only_shown() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let files = FileManager(tests::fake(&root, ""));
        for (name, option) in [("a b", ""), ("Tool 2.0", ""), ("x.app", "-R\n")] {
            let path = root.join(name);
            fs::create_dir(&path).unwrap();
            files
                .open_folder(File::open(&path).unwrap(), None)
                .await
                .unwrap();
            let expected = format!("{option}{}\n", path.display());
            assert_eq!(tests::said(&root), expected);
        }
        let file = tempfile::tempfile().unwrap();
        let result = files.open_folder(file, None).await;
        assert!(matches!(result, Err(NotShown::NotAFolder)), "{result:?}");
    }

    #[tokio::test]
    async fn a_file_is_shown_where_it_is_now_and_a_deleted_one_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(dir.path()).unwrap();
        let files = FileManager(tests::fake(&root, ""));
        fs::write(root.join("a"), "").unwrap();
        let item = File::open(root.join("a")).unwrap();
        fs::rename(root.join("a"), root.join("b")).unwrap();
        let folder = || File::open(&root).unwrap();
        let again = item.try_clone().unwrap();
        files.show_in_folder(again, folder(), None).await.unwrap();
        assert_eq!(
            tests::said(&root),
            format!("-R\n{}\n", root.join("b").display())
        );
        fs::remove_file(root.join("b")).unwrap();
        let result = files.show_in_folder(item, folder(), None).await;
        assert!(matches!(result, Err(NotShown::Gone(_))), "{result:?}");
    }
}
