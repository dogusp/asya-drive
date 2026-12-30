//! The files that were chosen, opened: ordinary ones only.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub(super) use unix::{create, open};
#[cfg(windows)]
pub(super) use windows::{create, open};

#[cfg(test)]
mod tests {
    use std::{fs, io::Write as _};

    use super::*;

    #[test]
    fn only_an_ordinary_file_is_opened() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("client_secret.json");
        fs::write(&file, "{}").unwrap();
        assert!(open(&file).is_ok());
        assert!(open(folder.path()).is_err(), "a folder");
        assert!(open(&folder.path().join("gone")).is_err());
    }

    #[test]
    fn a_report_goes_into_an_ordinary_file_and_what_is_there_stays_until_then() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("report.tar.gz");
        let made = create(&place).unwrap();
        assert_eq!(made.name, "report.tar.gz");
        assert_eq!(made.path.as_deref(), folder.path().to_str());
        let mut file = fs::File::from(made.file.file().try_clone_to_owned().unwrap());
        file.write_all(b"archive").unwrap();
        // The daemon puts the archive in its place once it has it.
        create(&place).unwrap();
        assert_eq!(fs::read(&place).unwrap(), b"archive");

        assert!(create(folder.path()).is_err(), "a folder");
        assert!(create(&folder.path().join("gone").join("report")).is_err());
        assert!(!folder.path().join("gone").exists());
    }
}
