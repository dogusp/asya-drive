//! Where a sync root must not be on Linux.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use crate::check::Places;

/// [`Places::new`].
pub(crate) fn places(
    home: &Path,
    variable: &dyn Fn(&str) -> Option<OsString>,
    login_path: &OsStr,
) -> Places {
    let mut settings = Vec::new();
    let mut own = Vec::new();
    let mut trash = Vec::new();
    for (name, default) in [
        ("XDG_CONFIG_HOME", ".config"),
        ("XDG_DATA_HOME", ".local/share"),
        ("XDG_STATE_HOME", ".local/state"),
        ("XDG_CACHE_HOME", ".cache"),
    ] {
        // The defaults count too: other programs may not see our environment.
        let mut folders = vec![home.join(default)];
        if let Some(folder) = variable(name).map(PathBuf::from)
            && folder.is_absolute()
            && folder != folders[0]
        {
            folders.push(folder);
        }
        for folder in folders {
            own.push(folder.join("asya-drive"));
            if name == "XDG_DATA_HOME" {
                trash.push(folder.join("Trash"));
            }
            settings.push(folder);
        }
    }
    settings.extend([home.join(".local/bin"), home.join(".var")]);
    let mut programs = vec![home.join("bin")];
    programs.extend(
        std::env::split_paths(login_path)
            .filter(|folder| folder.is_absolute() && folder != Path::new("/"))
            .filter(|folder| folder != home),
    );
    Places {
        home: home.to_owned(),
        settings,
        keys: vec![home.join(".ssh"), home.join(".gnupg")],
        programs,
        trash,
        own,
        temporary: ["/tmp", "/var/tmp", "/dev/shm"].map(PathBuf::from).into(),
        clouds: Vec::new(),
        refuse_memory: true,
        sandbox: None,
    }
}
