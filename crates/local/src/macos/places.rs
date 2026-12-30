//! Where a sync root must not be on macOS.

use std::{
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
};

use crate::check::Places;

/// [`Places::new`]. macOS has no variables for these folders.
pub(crate) fn places(
    home: &Path,
    _variable: &dyn Fn(&str) -> Option<OsString>,
    login_path: &OsStr,
) -> Places {
    let library = home.join("Library");
    let mut programs = vec![
        home.join("bin"),
        home.join("Applications"),
        PathBuf::from("/Applications"),
    ];
    programs.extend(
        std::env::split_paths(login_path)
            .filter(|folder| folder.is_absolute() && folder != Path::new("/"))
            .filter(|folder| folder != home),
    );
    Places {
        home: home.to_owned(),
        own: vec![
            library.join("Application Support/Asya Drive"),
            library.join("Caches/Asya Drive"),
            library.join("Logs/Asya Drive"),
        ],
        settings: [
            library,
            PathBuf::from("/Library"),
            PathBuf::from("/System"),
            home.join(".config"),
            home.join(".local"),
            home.join(".cache"),
        ]
        .into(),
        keys: vec![home.join(".ssh"), home.join(".gnupg")],
        programs,
        trash: vec![home.join(".Trash")],
        // `/tmp` and `/var` are links to these. The folder of temporary files each user has is below
        // `/private/var/folders`.
        temporary: ["/private/tmp", "/private/var"].map(PathBuf::from).into(),
        clouds: Vec::new(),
        refuse_memory: true,
        sandbox: None,
    }
}
