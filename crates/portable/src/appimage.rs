//! The AppImage, on Linux: whether this is one, and the file that starts it (ARCHITECTURE §9, "The AppImage").
//!
//! An AppImage is one file. Each start of it mounts what is inside at a place of its own, which is gone when that program ends.
//! So nothing may keep a path of a program inside: what is started later is started from the file.

use std::path::{Path, PathBuf};

/// The word after the file that starts the daemon. `AppRun` (`packaging/appimage`) reads it, and the one below.
pub const BACKGROUND_SERVICE: &str = "--background-service";

/// The word that starts the program that mounts the folders of files on demand.
pub const MOUNT_SERVICE: &str = "--mount-service";

/// Whether this program was built for the AppImage.
///
/// The build says so, not the environment: the variables an AppImage sets reach every program that is started from it, a
/// terminal's shell too.
#[must_use]
pub fn is_one() -> bool {
    option_env!("ASYA_DRIVE_INSTALL_KIND") == Some("appimage")
}

/// The file that starts this Asya Drive: the AppImage, or `AppRun` where one was unpacked for good. `None` when this is no
/// AppImage, or its programs were taken out of their folder.
#[must_use]
pub fn file() -> Option<PathBuf> {
    if !is_one() {
        return None;
    }
    let variable = |name| std::env::var_os(name).map(PathBuf::from);
    started_from(
        &std::env::current_exe().ok()?,
        variable("APPDIR").as_deref(),
        variable("APPIMAGE").as_deref(),
    )
}

/// The folder in the AppImage with its icons, which is there for as long as this program runs. Nothing of an AppImage is among the
/// desktop's own icons. `None` when this is no AppImage.
#[must_use]
pub fn icons() -> Option<PathBuf> {
    if !is_one() {
        return None;
    }
    icons_beside(&std::env::current_exe().ok()?)
}

/// [`icons()`] for `program`, which is `usr/bin/<program>`.
fn icons_beside(program: &Path) -> Option<PathBuf> {
    let icons = program.ancestors().nth(2)?.join("share/icons");
    icons.is_dir().then_some(icons)
}

/// [`file()`] for `program`, with the variables `APPDIR`, where the AppImage is mounted, and `APPIMAGE`, its file.
fn started_from(program: &Path, folder: Option<&Path>, image: Option<&Path>) -> Option<PathBuf> {
    // `usr/bin/<program>`.
    let own = program.ancestors().nth(3)?;
    // They may be another AppImage's, from which this one was started, and whose folder may be anywhere above ours.
    let ours = |folder: &Path| {
        folder.is_absolute() && folder.canonicalize().is_ok_and(|folder| folder == own)
    };
    if let (Some(folder), Some(image)) = (folder, image)
        && image.is_absolute()
        && ours(folder)
    {
        return Some(image.to_owned());
    }
    let run = own.join("AppRun");
    run.is_file().then_some(run)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests: a panic is how a test fails")]
mod tests {
    use std::fs;

    use super::*;

    /// A folder laid out as an AppImage is, and a program in it.
    fn unpacked() -> (tempfile::TempDir, PathBuf) {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir_all(folder.path().join("usr/bin")).unwrap();
        fs::write(folder.path().join("AppRun"), "").unwrap();
        let program = folder.path().canonicalize().unwrap();
        (folder, program.join("usr/bin/asya-drived"))
    }

    #[test]
    fn a_mounted_one_is_started_from_its_file() {
        let (folder, program) = unpacked();
        let image = Path::new("/home/ada/Asya Drive.AppImage");
        assert_eq!(
            started_from(&program, Some(folder.path()), Some(image)).as_deref(),
            Some(image)
        );
        // `TMPDIR` may lead there by a link; the program is known by its real place.
        let links = tempfile::tempdir().unwrap();
        let link = links.path().join("mounted");
        std::os::unix::fs::symlink(folder.path(), &link).unwrap();
        assert_eq!(
            started_from(&program, Some(&link), Some(image)).as_deref(),
            Some(image)
        );
    }

    #[test]
    fn the_variables_of_another_one_are_not_ours() {
        let (_folder, program) = unpacked();
        let run = program.ancestors().nth(3).unwrap().join("AppRun");
        let other = tempfile::tempdir().unwrap();
        let image = Path::new("/opt/Terminal.AppImage");
        let above = run.parent().unwrap().parent().unwrap();
        let below = program.parent().unwrap();
        for folder in [
            other.path(),
            above,
            below,
            Path::new("/"),
            Path::new(""),
            Path::new("/not/there"),
        ] {
            assert_eq!(
                started_from(&program, Some(folder), Some(image)).as_ref(),
                Some(&run),
                "{}",
                folder.display()
            );
        }
        assert_eq!(
            started_from(&program, None, Some(image)).as_ref(),
            Some(&run)
        );
        assert_eq!(started_from(&program, None, None).as_ref(), Some(&run));
    }

    #[test]
    fn an_image_that_is_no_absolute_path_is_not_taken() {
        let (folder, program) = unpacked();
        let run = started_from(&program, Some(folder.path()), Some(Path::new("a.AppImage")));
        assert!(run.unwrap().ends_with("AppRun"));
    }

    #[test]
    fn a_program_out_of_its_folder_has_no_file() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(started_from(&folder.path().join("a/b/c"), None, None), None);
        assert_eq!(started_from(Path::new("/asya-drived"), None, None), None);
    }

    #[test]
    fn its_icons_are_in_it() {
        let (_folder, program) = unpacked();
        assert_eq!(icons_beside(&program), None);
        let icons = program.ancestors().nth(2).unwrap().join("share/icons");
        fs::create_dir_all(&icons).unwrap();
        assert_eq!(icons_beside(&program), Some(icons));
        assert_eq!(icons_beside(Path::new("/")), None);
    }

    #[test]
    fn only_the_build_makes_it_one() {
        let kind = option_env!("ASYA_DRIVE_INSTALL_KIND");
        assert_eq!(is_one(), kind == Some("appimage"));
        if !is_one() {
            assert_eq!(file(), None);
            assert_eq!(icons(), None);
        }
    }
}
