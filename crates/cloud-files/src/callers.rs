//! Who reads an online-only file, and whether it is somebody the user opened it with.
//!
//! "Looking at a folder downloads nothing" (ARCHITECTURE §7, rule 10): previews and the search index are refused; who can't
//! be told apart gets the file. Windows names the program with every question.
//!
//! | Who | What it is | Answer |
//! |---|---|---|
//! | `dllhost.exe` with the number of the thumbnail cache | Explorer's previews | refused |
//! | `prevhost.exe` | Explorer's preview pane | refused |
//! | `SearchIndexer.exe`, `SearchProtocolHost.exe`, `SearchFilterHost.exe` | the search index | refused |
//! | `explorer.exe` | copying, but also a look at a file's properties: the same process | fetched |
//! | A backup program of [`BACKUPS`], wherever it is | a backup of the user's files | refused |
//! | `wbengine.exe`, `FileHistory.exe`, `svchost.exe` with the service `fhsvc` | Windows' own backups | refused |
//! | Defender (`MsMpEng.exe`) | mostly on behalf of who opens the file, who would get the error | fetched |
//!
//! That Explorer and the index leave online-only files alone by themselves is what Microsoft says of them; the table is for
//! those that do not. Which of these ask at all is tried on Windows (ARCHITECTURE §7).
//!
//! # Backups
//!
//! Whoever chose "when opened" does not want the whole drive to come down because a backup runs. A backup program is
//! refused, so that it reports the files that it could not read; it must not keep empty files and say nothing.
//!
//! **Only the program that asks is judged, not who started it.** Windows names that one alone, and by the time its parent
//! could be looked up the number may be another program's. So what a backup program starts to read for it (`robocopy`
//! from a script) gets the files, and so does a backup that is a script itself, as `borgmatic` and `duplicity` are where
//! they run in `python.exe`. On Linux both are told apart (`crates/vfs/src/callers.rs`).

/// Why a file is read, as far as it can be told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The user opened it, or it can't be told.
    Opened,
    /// For a preview.
    Preview,
    /// For a search index.
    Index,
    /// To put it into a backup.
    Backup,
}

/// Programs made for backups and copies of whole folders, without their `.exe`: the same as on Linux. Many of them are one
/// file that people put into a folder of their own, so they count wherever they are.
const BACKUPS: &[&str] = &[
    "attic",
    "borg",
    "borgmatic",
    "bup",
    "duplicity",
    "kopia",
    "rclone",
    "restic",
    "rsnapshot",
    "rustic",
    "tarsnap",
];

/// The service of File History. It runs in a `svchost.exe` with `-s` and its name behind it.
const FILE_HISTORY: &str = "fhsvc";

/// The thumbnail cache's number, by which its own `dllhost.exe` is started.
const THUMBNAILS: &str = "{ab8902b4-09ca-4bb6-b78d-a8f59079a8d5}";

/// Below the folder of Windows, where these programs are. One of the same name elsewhere is not taken for them.
const PLACES: [&str; 2] = ["system32", "syswow64"];

/// Why the program `path` with the command line `command` reads a file. `windows` is the folder of Windows (`C:\Windows`);
/// `path` is as Windows says it (`\Device\HarddiskVolume3\Windows\...`), or as anybody else does.
#[must_use]
pub fn why(path: &str, command: Option<&str>, windows: &str) -> Why {
    let (path, windows) = (path.to_lowercase(), windows.to_lowercase());
    let own = path
        .rsplit('\\')
        .next()
        .and_then(|name| name.strip_suffix(".exe"));
    if own.is_some_and(|own| BACKUPS.contains(&own)) {
        return Why::Backup;
    }
    let windows = beyond_the_disk(windows.trim_end_matches('\\'));
    let name = beyond_the_disk(&path)
        .strip_prefix(windows)
        .and_then(|rest| rest.strip_prefix('\\'))
        .and_then(|rest| rest.split_once('\\'))
        .filter(|(place, _)| PLACES.contains(place))
        .map(|(_, name)| name);
    match name {
        Some("searchindexer.exe" | "searchprotocolhost.exe" | "searchfilterhost.exe") => Why::Index,
        Some("prevhost.exe") => Why::Preview,
        Some("wbengine.exe" | "filehistory.exe") => Why::Backup,
        Some("svchost.exe") if command.is_some_and(is_file_history) => Why::Backup,
        Some("dllhost.exe")
            if command.is_some_and(|command| command.to_lowercase().contains(THUMBNAILS)) =>
        {
            Why::Preview
        }
        _ => Why::Opened,
    }
}

/// Whether a `svchost.exe` with this command line runs the service of File History.
fn is_file_history(command: &str) -> bool {
    let command = command.to_lowercase();
    let mut words = command.split_whitespace();
    words.any(|word| word == "-s") && words.next() == Some(FILE_HISTORY)
}

/// `path` without what names its disk.
fn beyond_the_disk(path: &str) -> &str {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    let rest = match path.strip_prefix(r"\device\") {
        // The disk's name is one more part.
        Some(rest) => rest.find('\\').map(|at| &rest[at..]),
        None => path.split_once(':').map(|(_, rest)| rest),
    };
    rest.unwrap_or(path)
}

/// The program's name as a person knows it.
pub(crate) fn name(path: &str) -> Option<String> {
    let name = path.rsplit('\\').next()?;
    // What Windows says when it could not find out.
    let is_known = !name.is_empty() && name != "UNKNOWN";
    is_known.then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOWS: &str = r"C:\Windows";

    #[test]
    fn who_only_looks_is_known() {
        let system = r"\Device\HarddiskVolume3\Windows\System32";
        for (name, expected) in [
            ("SearchProtocolHost.exe", Why::Index),
            ("SearchFilterHost.exe", Why::Index),
            ("SearchIndexer.exe", Why::Index),
            ("prevhost.exe", Why::Preview),
            ("notepad.exe", Why::Opened),
            // Without its command line it can't be told.
            ("dllhost.exe", Why::Opened),
        ] {
            let path = format!(r"{system}\{name}");
            assert_eq!(why(&path, None, WINDOWS), expected, "{name}");
        }
        let thumbnails =
            r"C:\Windows\system32\DllHost.exe /Processid:{AB8902B4-09CA-4BB6-B78D-A8F59079A8D5}";
        let host = format!(r"{system}\dllhost.exe");
        assert_eq!(why(&host, Some(thumbnails), WINDOWS), Why::Preview);
        assert_eq!(
            why(&host, Some("DllHost.exe /Processid:{0}"), WINDOWS),
            Why::Opened
        );
    }

    #[test]
    fn a_backup_is_refused_and_a_copy_is_not() {
        for name in BACKUPS {
            for folder in [
                r"C:\Program Files\x",
                r"\Device\HarddiskVolume3\Users\ada\bin",
            ] {
                for path in [
                    format!(r"{folder}\{name}.exe"),
                    format!(r"{folder}\{}.EXE", name.to_uppercase()),
                ] {
                    assert_eq!(why(&path, None, WINDOWS), Why::Backup, "{path}");
                }
            }
        }
        let system = |name: &str, command: Option<&str>| {
            let path = format!(r"\Device\HarddiskVolume3\Windows\System32\{name}");
            why(&path, command, WINDOWS)
        };
        assert_eq!(system("wbengine.exe", None), Why::Backup);
        assert_eq!(system("FileHistory.exe", None), Why::Backup);
        let host = |rest| format!(r"C:\WINDOWS\system32\svchost.exe -k {rest}");
        let history = host("LocalSystemNetworkRestricted -p -s fhsvc");
        assert_eq!(system("svchost.exe", Some(&history)), Why::Backup);
        for other in [
            "netsvcs -p -s Themes",
            "fhsvc",
            "netsvcs -s",
            "x -s Themes fhsvc",
        ] {
            assert_eq!(
                system("svchost.exe", Some(&host(other))),
                Why::Opened,
                "{other}"
            );
        }
        assert_eq!(system("svchost.exe", None), Why::Opened);
        for name in [
            "robocopy.exe",
            "xcopy.exe",
            "tar.exe",
            "restic-browser.exe",
            "borg",
            "restic.exe.txt",
        ] {
            assert_eq!(system(name, None), Why::Opened, "{name}");
        }
        assert_eq!(
            why(r"C:\Users\ada\wbengine.exe", None, WINDOWS),
            Why::Opened
        );
    }

    #[test]
    fn a_path_may_be_written_in_every_way_windows_has() {
        for path in [
            r"C:\Windows\System32\SearchIndexer.exe",
            r"c:\WINDOWS\SysWOW64\searchindexer.exe",
            r"\\?\C:\Windows\System32\SearchIndexer.exe",
            r"\Device\HarddiskVolume12\Windows\System32\SearchIndexer.exe",
        ] {
            assert_eq!(why(path, None, WINDOWS), Why::Index, "{path}");
            assert_eq!(why(path, None, r"C:\Windows\"), Why::Index, "{path}");
        }
    }

    #[test]
    fn a_program_that_only_has_the_name_gets_the_file() {
        for path in [
            r"C:\Users\me\SearchIndexer.exe",
            r"C:\Users\me\Windows\System32\SearchIndexer.exe",
            r"C:\Windows\Temp\SearchIndexer.exe",
            r"C:\Windows\System32\of-mine\SearchIndexer.exe",
            r"C:\WindowsOld\System32\SearchIndexer.exe",
            "SearchIndexer.exe",
            "UNKNOWN",
            "",
            r"\Device\",
            r"\\?\",
        ] {
            assert_eq!(why(path, None, WINDOWS), Why::Opened, "{path}");
        }
    }

    #[test]
    fn a_program_has_a_name_only_when_windows_knows_it() {
        assert_eq!(name(r"C:\a\Word.exe").as_deref(), Some("Word.exe"));
        assert_eq!(name("UNKNOWN"), None);
        assert_eq!(name(r"C:\a\"), None);
    }
}
