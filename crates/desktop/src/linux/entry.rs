//! The desktop's own list of what starts at login: an entry in `~/.config/autostart` (freedesktop's Desktop Application Autostart
//! Specification). The AppImage uses it, for nothing of it is installed that systemd could start.
//!
//! The entry names the file, which the user may move or replace. A moved one is no error at login (`TryExec`): nothing starts, and
//! the next start by hand writes the new place into the entry ([`LoginEntry::is_on`]).

use std::{
    fs, io,
    io::Write as _,
    os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _},
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
};

/// The entry's file.
const FILE: &str = "io.github.dogusp.AsyaDrive.Daemon.desktop";

/// An entry that starts `program` with one argument.
#[derive(Debug, Clone)]
pub(crate) struct LoginEntry {
    program: PathBuf,
    argument: &'static str,
    folder: PathBuf,
}

impl LoginEntry {
    /// In `folder`, the user's list.
    pub(crate) fn new(program: PathBuf, argument: &'static str, folder: PathBuf) -> Self {
        Self {
            program,
            argument,
            folder,
        }
    }

    /// The user's list: `$XDG_CONFIG_HOME/autostart`, or the one in the home folder. `None` without either.
    pub(crate) fn usual_folder() -> Option<PathBuf> {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            // The XDG base directory rules: a relative path is ignored.
            .filter(|folder| folder.is_absolute())
            .or_else(|| {
                let home = std::env::home_dir().filter(|home| home.is_absolute())?;
                Some(home.join(".config"))
            })
            .map(|folder| folder.join("autostart"))
    }

    fn file(&self) -> PathBuf {
        self.folder.join(FILE)
    }

    /// Whether it starts at login. When it does, and from another place than this one, the entry is written again. Blocking.
    pub(crate) fn is_on(&self) -> io::Result<bool> {
        let text = match fs::read(self.file()) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        if !is_active(&String::from_utf8_lossy(&text)) {
            return Ok(false);
        }
        if text != self.text()?.as_bytes() {
            self.write()?;
        }
        Ok(true)
    }

    /// Blocking.
    pub(crate) fn turn_on(&self) -> io::Result<()> {
        self.write()
    }

    /// Blocking.
    pub(crate) fn turn_off(&self) -> io::Result<()> {
        match fs::remove_file(self.file()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    fn text(&self) -> io::Result<String> {
        let program = self
            .program
            .to_str()
            .filter(|path| !path.contains(char::is_control))
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the path of Asya Drive's file has characters that no autostart entry can have",
                )
            })?;
        Ok(format!(
            "[Desktop Entry]\nType=Application\nName=Asya Drive\nComment=Keeps your files in step after you close the \
             window\nExec={} {}\nTryExec={}\nTerminal=false\n",
            value(&quoted(program)),
            self.argument,
            value(program),
        ))
    }

    fn write(&self) -> io::Result<()> {
        /// How often this program did it.
        static TIMES: AtomicU32 = AtomicU32::new(0);

        let text = self.text()?;
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.folder)?;
        let times = TIMES.fetch_add(1, Ordering::Relaxed);
        // Its ending is not `.desktop`, so nobody takes it for an entry.
        let new = self
            .folder
            .join(format!("{FILE}.{}.{times}", std::process::id()));
        let written = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&new)
            .and_then(|mut file| {
                file.write_all(text.as_bytes())?;
                file.sync_all()
            })
            .and_then(|()| fs::rename(&new, self.file()));
        if written.is_err() {
            let _ = fs::remove_file(&new);
        }
        written
    }
}

/// `text` as a quoted argument of `Exec` (Desktop Entry Specification, "The Exec key").
fn quoted(text: &str) -> String {
    let mut quoted = String::from("\"");
    for character in text.chars() {
        match character {
            '"' | '`' | '$' | '\\' => quoted.extend(['\\', character]),
            '%' => quoted.push_str("%%"),
            _ => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

/// `text` as the value of a key: a backslash is written twice. Everything else that would need it is refused before.
fn value(text: &str) -> String {
    text.replace('\\', "\\\\")
}

/// Whether the entry `text` starts something. Desktops turn one off by a key in it.
fn is_active(text: &str) -> bool {
    let mut inside = false;
    let mut starts = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        let Some((key, value)) = line.split_once('=').filter(|_| inside) else {
            continue;
        };
        match (key.trim_end(), value.trim_start()) {
            ("Hidden", "true") | ("X-GNOME-Autostart-enabled", "false") => return false,
            ("Exec", command) => starts = !command.is_empty(),
            _ => {}
        }
    }
    starts
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use std::path::Path;

    use super::*;

    fn entry(folder: &Path, program: &str) -> LoginEntry {
        LoginEntry::new(program.into(), "--background-service", folder.to_owned())
    }

    /// What a desktop makes of the text: the first word of `Exec`, and `TryExec`.
    fn read_back(text: &str) -> (String, String) {
        let key = |name: &str| {
            let line = text
                .lines()
                .find_map(|line| line.strip_prefix(name))
                .unwrap();
            let mut plain = String::new();
            let mut characters = line.chars();
            while let Some(character) = characters.next() {
                plain.push(if character == '\\' {
                    let next = characters.next().unwrap();
                    assert_eq!(next, '\\', "{line}");
                    next
                } else {
                    character
                });
            }
            plain
        };
        let command = key("Exec=");
        let mut characters = command.strip_prefix('"').unwrap().chars();
        let mut program = String::new();
        loop {
            match characters.next().unwrap() {
                '"' => break,
                '\\' => program.push(characters.next().unwrap()),
                '%' => {
                    assert_eq!(characters.next(), Some('%'));
                    program.push('%');
                }
                character => {
                    assert!(!"`$".contains(character), "{command}");
                    program.push(character);
                }
            }
        }
        assert_eq!(characters.as_str(), " --background-service");
        (program, key("TryExec="))
    }

    #[test]
    fn it_is_turned_on_and_off() {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(".config/autostart");
        let entry = entry(&folder, "/home/ada/Asya Drive.AppImage");
        assert!(!entry.is_on().unwrap());
        entry.turn_off().unwrap();
        entry.turn_on().unwrap();
        assert!(entry.is_on().unwrap());
        let text = fs::read_to_string(entry.file()).unwrap();
        assert!(
            text.contains(
                "\nExec=\"/home/ada/Asya Drive.AppImage\" --background-service\nTryExec=/home/ada/Asya Drive.AppImage\n"
            ),
            "{text}"
        );
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        entry.turn_off().unwrap();
        assert!(!entry.is_on().unwrap());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    }

    #[test]
    fn a_file_that_was_moved_is_written_into_it() {
        let home = tempfile::tempdir().unwrap();
        entry(home.path(), "/home/ada/old.AppImage")
            .turn_on()
            .unwrap();
        let moved = entry(home.path(), "/home/ada/new.AppImage");
        assert!(moved.is_on().unwrap());
        let text = fs::read_to_string(moved.file()).unwrap();
        assert!(text.contains("new.AppImage") && !text.contains("old.AppImage"));
    }

    /// The desktop's own settings turn it off without removing it. That stays, wherever the file is.
    #[test]
    fn one_that_the_desktop_turned_off_stays_off() {
        for off in ["Hidden=true", "X-GNOME-Autostart-enabled=false"] {
            let home = tempfile::tempdir().unwrap();
            let old = entry(home.path(), "/old.AppImage");
            old.turn_on().unwrap();
            let text = format!("{}{off}\n", fs::read_to_string(old.file()).unwrap());
            fs::write(old.file(), &text).unwrap();
            let new = entry(home.path(), "/new.AppImage");
            assert!(!new.is_on().unwrap(), "{off}");
            assert_eq!(fs::read_to_string(new.file()).unwrap(), text);
            // Until the user turns it on again in Asya Drive.
            new.turn_on().unwrap();
            assert!(new.is_on().unwrap(), "{off}");
        }
    }

    #[test]
    fn what_starts_nothing_is_off() {
        for text in [
            "",
            "[Desktop Entry]\nName=Asya Drive\n",
            "[Desktop Entry]\nExec=\n",
            "Exec=a\n",
            "[Desktop Action a]\nExec=a\n",
            "[Desktop Entry]\nExec=a\nHidden=true\n",
        ] {
            assert!(!is_active(text), "{text:?}");
        }
        assert!(is_active(
            "[Desktop Entry]\nExec = a\nHidden=false\n[Other]\nHidden=true\n"
        ));
    }

    #[test]
    fn a_path_no_entry_can_have_is_refused() {
        use std::os::unix::ffi::OsStringExt as _;

        let home = tempfile::tempdir().unwrap();
        assert!(entry(home.path(), "/a\nExec=b").turn_on().is_err());
        let odd = PathBuf::from(std::ffi::OsString::from_vec(vec![b'/', 0xff]));
        let odd = LoginEntry::new(odd, "a", home.path().to_owned());
        assert!(odd.turn_on().is_err());
        assert_eq!(fs::read_dir(home.path()).unwrap().count(), 0);
    }

    proptest! {
        #[test]
        fn a_desktop_reads_the_path_that_was_written(path in "/\\PC{0,40}") {
            let text = entry(Path::new("/nowhere"), &path).text().unwrap();
            prop_assert_eq!(text.lines().count(), 7);
            prop_assert_eq!(read_back(&text), (path.clone(), path));
        }
    }
}
