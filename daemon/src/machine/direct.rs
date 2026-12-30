//! Windows and a Mac, which say all of it themselves.

use std::{collections::HashMap, ffi::OsStr, sync::Arc};

use asya_drive_core::{Desktop, DesktopFiles, Machine, OnDemand};
use asya_drive_desktop::{FileManager, Surroundings, system::System};
use asya_drive_local::{Disks, Places};

use super::{Here, device};

/// The variables that name folders, and `PATH`.
#[cfg(windows)]
const VARIABLES: &[&str] = &[
    "APPDATA",
    "LOCALAPPDATA",
    "OneDrive",
    "OneDriveCommercial",
    "OneDriveConsumer",
    "PATH",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "SystemRoot",
    "TEMP",
    "TMP",
];
/// A Mac has no variables for its folders.
#[cfg(target_os = "macos")]
const VARIABLES: &[&str] = &["PATH"];

/// The computer's name.
#[cfg(windows)]
fn host() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

/// The computer's name.
#[cfg(target_os = "macos")]
fn host() -> String {
    let system = rustix::system::uname();
    system.nodename().to_string_lossy().into_owned()
}

impl Here {
    /// The computer the daemon runs on. `None` when the user has no home folder.
    #[must_use]
    pub fn installed() -> Option<Self> {
        let host = host();
        let variables: HashMap<_, _> = VARIABLES
            .iter()
            .filter_map(|name| Some(((*name).to_owned(), std::env::var_os(name)?)))
            .collect();
        Some(Self {
            home: std::env::home_dir().filter(|home| home.is_absolute())?,
            variables,
            sandbox: None,
            device: device(&host),
            host: host.trim().to_owned(),
            disks: Disks::default(),
            system: System::detect(Surroundings::detect()),
        })
    }

    /// The machine the core works with. Its desktop is absent: whoever runs the daemon says what of it may be
    /// used.
    #[must_use]
    pub fn machine(self) -> Machine {
        let variable = |name: &str| self.variables.get(name).cloned();
        let path = variable("PATH");
        let places = Places::new(
            &self.home,
            variable,
            path.as_deref().unwrap_or(OsStr::new("")),
        );
        Machine {
            places,
            data_home: self.home,
            trash_at_top: true,
            device: self.device,
            host: self.host,
            files: Arc::new(DesktopFiles::new(FileManager::new())),
            disks: self.disks,
            desktop: Desktop::default(),
            system: self.system,
            on_demand: OnDemand::none(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    #[test]
    fn this_computer_has_a_name_and_a_home_folder() {
        let here = Here::installed().unwrap();
        assert!(here.home.is_dir());
        assert!(!here.host.is_empty() && !here.device.contains('.'));
        assert!(
            here.variables
                .contains_key(if cfg!(windows) { "SystemRoot" } else { "PATH" })
        );
        assert!(here.system.distribution.is_some());
    }

    #[test]
    fn a_folder_whose_programs_are_started_by_name_is_never_synced() {
        let (home, tools) = if cfg!(windows) {
            (r"C:\Users\ada", r"C:\Users\ada\tools")
        } else {
            ("/Users/ada", "/Users/ada/tools")
        };
        let mut here = Here::with_home(Path::new(home));
        here.variables.insert("PATH".to_owned(), tools.into());
        let machine = here.machine();
        assert!(machine.places.programs.contains(&PathBuf::from(tools)));
        assert_eq!(machine.data_home, Path::new(home));
    }
}
