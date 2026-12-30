//! This computer, as the sync folders need to know it: where the user's own places are, which are
//! never synced, where the trash is, what the computer is called in the names of conflict copies,
//! and the file manager.
//!
//! Everything read from the environment and the system is read here, once, at start; the core is given the
//! result. How, is each system's own (`linux`, `direct`).

use std::{
    collections::HashMap,
    ffi::OsString,
    path::{Path, PathBuf},
};

use asya_drive_desktop::system::System;
use asya_drive_local::{Disks, Sandbox};

#[cfg(not(target_os = "linux"))]
mod direct;
#[cfg(target_os = "linux")]
mod linux;

/// The longest name of a computer in the name of a conflict copy: a label of a host name has at
/// most 63 characters.
const DEVICE_MAX: usize = 63;

/// The computer's name when it has none that can be used.
const NAMELESS: &str = if cfg!(windows) {
    "Windows"
} else if cfg!(target_os = "macos") {
    "Mac"
} else {
    "Linux"
};

/// What the daemon knows of the computer before it is on the bus.
#[derive(Debug, Clone)]
pub struct Here {
    /// The user's home folder.
    pub home: PathBuf,
    /// The environment variables that name folders (`XDG_CONFIG_HOME`, `APPDATA` and the like) and `PATH`.
    pub variables: HashMap<String, OsString>,
    /// The Flatpak the daemon runs in; `None` outside of one.
    pub sandbox: Option<Sandbox>,
    /// The computer's name in the names of conflict copies.
    pub device: String,
    /// Its whole host name.
    pub host: String,
    /// What the system says of its disks.
    pub disks: Disks,
    /// What a problem report says of it.
    pub system: System,
}

impl Here {
    /// A made-up computer whose user has the home folder `home` and changed nothing.
    #[must_use]
    pub fn with_home(home: &Path) -> Self {
        Self {
            home: home.to_owned(),
            variables: HashMap::new(),
            sandbox: None,
            device: NAMELESS.to_owned(),
            host: NAMELESS.to_owned(),
            disks: Disks::default(),
            system: System::default(),
        }
    }
}

/// The first label of the host name `name`, with only what a file name holds everywhere.
fn device(name: &str) -> String {
    let label: String = name
        .trim()
        .split('.')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|letter| letter.is_alphanumeric() || matches!(letter, '-' | '_'))
        .take(DEVICE_MAX)
        .collect();
    if label.is_empty() {
        NAMELESS.to_owned()
    } else {
        label
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_computer_is_called_by_the_first_label_of_its_host_name() {
        for (host, name) in [
            ("laptop\n", "laptop"),
            ("work-pc.example.org\n", "work-pc"),
            ("", NAMELESS),
            (".example.org", NAMELESS),
            ("a/b\u{202e}:c d", "abcd"),
        ] {
            assert_eq!(device(host), name, "{host:?}");
        }
    }

    proptest! {
        #[test]
        fn any_host_name_gives_a_name_for_files(host in any::<String>()) {
            let name = device(&host);
            prop_assert!(!name.is_empty() && name.chars().count() <= DEVICE_MAX);
            prop_assert!(name.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_'));
        }
    }
}
