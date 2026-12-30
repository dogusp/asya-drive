//! Where a sync root must not be on Windows.

use std::{
    ffi::{OsStr, OsString},
    io,
    path::{Path, PathBuf},
};

use asya_drive_portable::windows::plain;

use crate::check::{OtherRoot, Places};

/// [`Places::new`].
pub(crate) fn places(
    home: &Path,
    variable: &dyn Fn(&str) -> Option<OsString>,
    login_path: &OsStr,
) -> Places {
    let folder = |name: &str| {
        variable(name)
            .map(PathBuf::from)
            .filter(|folder| folder.is_absolute() && folder.parent().is_some())
    };
    let all =
        |names: &[&str]| -> Vec<PathBuf> { names.iter().filter_map(|name| folder(name)).collect() };
    let app_data = home.join("AppData");
    let own = |name: &str, usual: &str| {
        folder(name)
            .unwrap_or_else(|| app_data.join(usual))
            .join("Asya Drive")
    };
    let mut programs = all(&["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]);
    programs.extend(
        std::env::split_paths(login_path)
            .filter(|folder| folder.is_absolute() && folder.parent().is_some())
            .filter(|folder| folder != home),
    );
    let mut settings = all(&["APPDATA", "LOCALAPPDATA", "ProgramData", "SystemRoot"]);
    settings.insert(0, app_data.clone());
    Places {
        home: home.to_owned(),
        own: vec![own("LOCALAPPDATA", "Local"), own("APPDATA", "Roaming")],
        settings,
        keys: vec![home.join(".ssh"), home.join(".gnupg")],
        programs,
        // Each disk's own is known by its name.
        trash: Vec::new(),
        temporary: all(&["TEMP", "TMP"]),
        clouds: ["OneDrive", "OneDriveConsumer", "OneDriveCommercial"]
            .iter()
            .filter_map(|name| folder(name))
            .map(|path| OtherRoot {
                account: "OneDrive".to_owned(),
                path,
            })
            .collect(),
        refuse_memory: true,
        sandbox: None,
    }
}

/// The path of what is there, free of links and in the letters it has on the disk. Without the mark of the long
/// form (`\\?\`), which few people know and many programs do not take, unless a name on the way needs it.
pub(crate) fn resolved(path: &Path) -> io::Result<PathBuf> {
    let long = std::fs::canonicalize(super::open::long(path))?;
    let is_plain = long
        .components()
        .filter_map(|part| match part {
            std::path::Component::Normal(name) => Some(name),
            _ => None,
        })
        .all(|name| name.to_str().is_some_and(|name| !super::is_forbidden(name)));
    Ok(if is_plain {
        plain(&long).unwrap_or(long)
    } else {
        long
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_is_told_as_people_write_it() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::create_dir(folder.path().join("Folder")).unwrap();
        let found = resolved(&folder.path().join("fOLDER")).unwrap();
        assert!(found.ends_with("Folder"));
        assert!(!found.to_str().unwrap().starts_with(r"\\"), "{found:?}");
        // This one is `odd` without the mark.
        let odd = super::super::open::long(&folder.path().join("odd."));
        std::fs::create_dir(&odd).unwrap();
        let found = resolved(&odd).unwrap();
        assert!(found.to_str().unwrap().starts_with(r"\\?\"), "{found:?}");
        assert!(resolved(&folder.path().join("none")).is_err());
    }

    #[test]
    fn a_variable_that_names_no_folder_forbids_nothing() {
        let variable = |name: &str| match name {
            "TEMP" => Some("temp".into()),
            "APPDATA" => Some(r"C:\".into()),
            "OneDrive" => Some(r"D:\OneDrive".into()),
            _ => None,
        };
        let home = Path::new(r"C:\Users\user");
        let places = places(home, &variable, OsStr::new(r"C:\tools;relative;D:\"));
        assert_eq!(places.temporary, Vec::<PathBuf>::new());
        assert_eq!(places.settings, [home.join("AppData")]);
        assert_eq!(places.programs, [Path::new(r"C:\tools")]);
        assert_eq!(places.clouds.len(), 1);
        assert_eq!(places.own[0], home.join(r"AppData\Local\Asya Drive"));
    }
}
