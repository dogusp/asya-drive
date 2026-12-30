//! Opening a sync folder, or something in it, only to say which one is meant: for the file manager. Nothing
//! is read, no program is kept from anything, and no permission to read is needed.

use std::{fs::File, path::Path};

use crate::{
    error::{During as _, Error},
    name::RelPath,
    sys,
};

const WHAT: &str = "open an item to show it";

/// Opens the folder at `path`.
///
/// # Errors
///
/// [`Error::NotFound`], [`Error::NotAFolder`] also for a link, [`Error::Denied`], [`Error::Io`].
pub fn open_folder_to_show(path: &Path) -> Result<File, Error> {
    sys::folder_to_show(path).during(WHAT).map(File::from)
}

/// Opens what is at `path` in the folder `root`, and the folder it is in. No link is followed on the way, and
/// a link at its end is what is opened, so nothing outside `root` can be reached.
///
/// # Errors
///
/// As for [`open_folder_to_show`]; [`Error::NotAFolder`] when a part of the way is no folder.
pub fn open_item_to_show(root: &Path, path: &RelPath) -> Result<(File, File), Error> {
    let (above, name) = path.split().ok_or(Error::Name)?;
    let mut folder = sys::folder_to_show(root).during(WHAT)?;
    for name in above.names() {
        folder = sys::folder_at(&folder, &name).during(WHAT)?;
    }
    let item = sys::item_to_show(&folder, &name).during(WHAT)?;
    Ok((item.into(), folder.into()))
}

/// Whether the user may read the file at `path`, as far as can be told without reading it: what else may be
/// wrong with it does not count.
#[must_use]
pub fn may_read(path: &Path) -> bool {
    sys::may_read(path)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::Name;

    fn link(to: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        if to.is_dir() {
            std::os::windows::fs::symlink_dir(to, at).unwrap();
        } else {
            std::os::windows::fs::symlink_file(to, at).unwrap();
        }
    }

    fn rel(path: &str) -> RelPath {
        path.split('/').fold(RelPath::root(), |folder, name| {
            folder.join(&Name::from_disk(name).unwrap())
        })
    }

    #[test]
    fn nothing_outside_the_folder_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/c.txt"), "x").unwrap();
        fs::write(dir.path().join("secret"), "x").unwrap();
        link(dir.path(), &root.join("out"));
        link(&dir.path().join("secret"), &root.join("link"));
        for good in ["a", "a/b", "a/b/c.txt", "link", "out"] {
            let (item, folder) = open_item_to_show(&root, &rel(good)).unwrap();
            assert!(folder.metadata().unwrap().is_dir(), "{good}");
            let about = item.metadata().unwrap();
            let is_link = ["link", "out"].contains(&good);
            assert_eq!(about.file_type().is_symlink(), is_link, "{good}");
        }
        for outside in ["out/secret", "a/b/c.txt/d"] {
            let refused = open_item_to_show(&root, &rel(outside));
            assert!(
                matches!(refused, Err(Error::NotAFolder)),
                "{outside}: {refused:?}"
            );
        }
        let gone = open_item_to_show(&root, &rel("nothing"));
        assert!(matches!(gone, Err(Error::NotFound)), "{gone:?}");
        assert!(open_item_to_show(&root, &RelPath::root()).is_err());
        assert!(open_folder_to_show(&root).is_ok());
        for (name, is_there) in [("secret", true), ("root/out", true), ("gone", false)] {
            let refused = open_folder_to_show(&dir.path().join(name)).unwrap_err();
            assert_eq!(matches!(refused, Error::NotAFolder), is_there, "{name}");
        }
    }

    #[test]
    fn a_file_of_the_users_may_be_read() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), "x").unwrap();
        assert!(may_read(&dir.path().join("a")));
        // Whatever else is wrong is another matter.
        assert!(may_read(&dir.path().join("none")));
    }
}
