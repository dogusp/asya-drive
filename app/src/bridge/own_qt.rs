//! The Qt that comes with the package (`app/cpp/own_qt.*`): nothing outside it may name another place for Qt's libraries.

use std::ffi::{OsStr, OsString};

#[cxx::bridge(namespace = "asya_drive")]
mod ffi {
    unsafe extern "C++" {
        include!("asya-drive/cpp/own_qt.h");

        /// See `own_qt.h`.
        fn forget_foreign_places();
    }
}

/// The environment variables [`forget_foreign_places`] takes away.
pub const VARIABLES: [&str; 7] = [
    "QT_PLUGIN_PATH",
    "QT_QPA_PLATFORM_PLUGIN_PATH",
    "QML_IMPORT_PATH",
    "QML2_IMPORT_PATH",
    "QML_PLUGIN_PATH",
    "QT_OPENGL_DLL",
    "QT_VULKAN_LIB",
];

/// Whether this program is in a package that brings its own Qt: the ones for Windows and macOS, and the `AppImage`, whose builds say so. In every
/// other package for Linux Qt is the system's, and its administrator may well have put parts of it elsewhere.
#[must_use]
pub fn is_in_the_package() -> bool {
    matches!(
        option_env!("ASYA_DRIVE_INSTALL_KIND"),
        Some("windows" | "macos" | "appimage")
    )
}

/// Takes the variables away that name other places for Qt's libraries. Call it in `main`, before any thread starts and before
/// the Qt application is created.
pub fn forget_foreign_places() {
    ffi::forget_foreign_places();
}

/// Whether the command line names such a place. Qt reads the option by itself, with one hyphen or two.
#[must_use]
pub fn names_foreign_place(arguments: impl IntoIterator<Item = OsString>) -> bool {
    arguments.into_iter().skip(1).any(|argument| {
        argument == OsStr::new("-platformpluginpath")
            || argument == OsStr::new("--platformpluginpath")
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "tests: a panic is how a test fails")]
mod tests {
    use std::{ffi::OsString, process::Command};

    /// Set for this test's own second run.
    const CHILD: &str = "ASYA_DRIVE_OWN_QT_TEST_CHILD";

    /// The variables are changed in a process of its own: this one has threads.
    #[test]
    fn the_variables_that_name_other_places_are_gone() {
        if std::env::var_os(CHILD).is_some() {
            for variable in super::VARIABLES {
                assert!(std::env::var_os(variable).is_some(), "{variable}");
            }
            super::forget_foreign_places();
            for variable in super::VARIABLES {
                assert_eq!(std::env::var_os(variable), None, "{variable}");
            }
            // Nothing else goes.
            assert!(std::env::var_os(CHILD).is_some());
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "bridge::own_qt::tests::the_variables_that_name_other_places_are_gone",
                "--test-threads=1",
            ])
            .env(CHILD, "1");
        for variable in super::VARIABLES {
            child.env(variable, "somewhere-else");
        }
        let output = child.output().unwrap();
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{text}");
        assert!(text.contains("1 passed"), "{text}");
    }

    #[test]
    fn the_option_that_names_another_place_is_seen() {
        let names = |arguments: &[&str]| {
            super::names_foreign_place(arguments.iter().map(|argument| OsString::from(*argument)))
        };
        assert!(names(&["asya-drive", "-platformpluginpath", "elsewhere"]));
        assert!(names(&["asya-drive", "--platformpluginpath", "elsewhere"]));
        assert!(!names(&["asya-drive"]));
        assert!(!names(&["-platformpluginpath"]));
        assert!(!names(&["asya-drive", "-platform", "offscreen"]));
    }

    /// A development build uses the Qt it was built with, wherever that is.
    #[test]
    fn only_a_package_with_its_own_qt_says_so() {
        let kind = option_env!("ASYA_DRIVE_INSTALL_KIND").unwrap_or("source");
        assert_eq!(
            super::is_in_the_package(),
            ["windows", "macos", "appimage"].contains(&kind)
        );
    }
}
