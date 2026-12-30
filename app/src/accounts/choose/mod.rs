//! The choosers that the desktop or the system brings: a folder is only chosen here; whether it can be used is the
//! daemon's to say (DESIGN §7.4). The file of a Google client is opened here and not read: the daemon reads it
//! (DESIGN §18.3). The file a report goes into is opened here for writing, and written by the daemon (DESIGN §9.5).
//!
//! On Linux they come through the `FileChooser` portal (`portal`): GNOME's, Plasma's or whatever the desktop brings. On
//! Windows and a Mac they are the system's own, which Qt opens (`native`). What was chosen comes back as a `file:`
//! address everywhere, as do files that are dropped on the window.

mod files;
#[cfg(not(target_os = "linux"))]
mod native;
#[cfg(target_os = "linux")]
mod portal;

use std::{future::pending, io, path::PathBuf, time::Duration};

use tokio::sync::oneshot;
use zbus::Connection;

use super::{
    machine::{Choice, Chosen, ClientFile, Place, ReportFile},
    sealed::Sealed,
};
#[cfg(not(target_os = "linux"))]
use native as sys;
#[cfg(target_os = "linux")]
use portal as sys;

/// How long the chooser may stay open. One forgotten behind other windows is given up, so the
/// button works again.
const PATIENCE: Duration = Duration::from_secs(30 * 60);

/// What the user is asked.
#[derive(Debug, Clone)]
enum Question {
    /// For a folder, starting in this one.
    Folder(Option<String>),
    /// For several files, or folders, starting in this one.
    Several {
        /// Folders, not files.
        folders: bool,
        /// Where it starts.
        from: Option<String>,
    },
    /// For the file of a Google client.
    ClientFile,
    /// For the place of a new file, with this name proposed. The chooser itself asks before a file that is there is
    /// replaced.
    NewFile(String),
}

impl Question {
    /// The chooser's title.
    const fn title(&self) -> &'static str {
        match self {
            Self::Folder(_) => "Choose a folder",
            Self::Several { folders: true, .. } => "Choose folders",
            Self::Several { folders: false, .. } => "Choose files",
            Self::ClientFile => "Choose the client's file",
            Self::NewFile(_) => "Save diagnostics",
        }
    }

    /// What its button says.
    const fn accept(&self) -> &'static str {
        match self {
            Self::Folder(_) | Self::Several { .. } | Self::ClientFile => "Choose",
            Self::NewFile(_) => "Save",
        }
    }
}

/// The kinds of file a client's file can be found among: a name and a pattern. Every file can be shown too: the
/// browser may have named it otherwise.
const CLIENT_FILES: [(&str, &str); 2] = [("Client files (JSON)", "*.json"), ("All files", "*")];

/// How a chooser ended.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asked {
    /// With these addresses, one at least; more than one only where several were asked for.
    Chosen(Vec<String>),
    /// By the user, or by Asya Drive.
    Closed,
    /// It did not open, or named nothing.
    Failed,
}

/// Lets the user choose a folder, starting in `from`.
pub(super) async fn folder(connection: &Connection, from: Option<&str>) -> Choice {
    let question = Question::Folder(from.map(ToOwned::to_owned));
    match sys::ask(connection, question, pending()).await {
        Asked::Chosen(addresses) => chosen(&first(addresses)),
        Asked::Closed => Choice::Cancelled,
        Asked::Failed => Choice::Unavailable,
    }
}

/// Lets the user choose several files, or `folders`, starting in `from`.
pub(super) async fn several(
    connection: &Connection,
    folders: bool,
    from: Option<String>,
) -> Chosen {
    match sys::ask(connection, Question::Several { folders, from }, pending()).await {
        Asked::Chosen(addresses) => files_at(&addresses),
        Asked::Closed => Chosen::Cancelled,
        Asked::Failed => Chosen::Unavailable,
    }
}

/// The paths at `addresses`. One that is on another computer has none.
fn files_at(addresses: &[String]) -> Chosen {
    let paths: Vec<Vec<u8>> = addresses
        .iter()
        .filter_map(|address| bytes_of(file_of(address)?))
        .collect();
    Chosen::Files {
        elsewhere: paths.len() < addresses.len(),
        paths,
    }
}

/// `path` as the daemon takes it. On Linux and a Mac a name need not be text.
#[cfg(unix)]
#[allow(
    clippy::unnecessary_wraps,
    reason = "on Windows a name that is no text has no such form"
)]
fn bytes_of(path: PathBuf) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStringExt as _;

    Some(path.into_os_string().into_vec())
}

/// `path` as the daemon takes it: text.
#[cfg(windows)]
fn bytes_of(path: PathBuf) -> Option<Vec<u8>> {
    path.into_os_string()
        .into_string()
        .ok()
        .map(String::into_bytes)
}

/// The one address where one was asked for.
fn first(addresses: Vec<String>) -> String {
    addresses.into_iter().next().unwrap_or_default()
}

/// The folder at `address`.
fn chosen(address: &str) -> Choice {
    file_of(address)
        .and_then(|path| path.into_os_string().into_string().ok())
        // A name that is no text; or no folder of this computer, such as a server in the file manager.
        .map_or(Choice::NotText, Choice::Folder)
}

/// Lets the user choose the file of a Google client, and opens it.
pub(super) async fn client_file(connection: &Connection) -> ClientFile {
    match sys::ask(connection, Question::ClientFile, pending()).await {
        Asked::Chosen(addresses) => opened(first(addresses)).await,
        Asked::Closed => ClientFile::Cancelled,
        Asked::Failed => ClientFile::Unavailable,
    }
}

/// Opens the file at `address`, which the user chose or dropped on the window.
pub(super) async fn opened(address: String) -> ClientFile {
    // A file on a server that does not answer keeps only this thread waiting.
    let opened = tokio::task::spawn_blocking(move || {
        let path = file_of(&address)
            .ok_or_else(|| io::Error::other("it isn't a file on this computer"))?;
        files::open(&path)
    })
    .await;
    match opened {
        Ok(Ok(file)) => ClientFile::Given(Sealed::from(file)),
        Ok(Err(error)) => ClientFile::Unreadable(error.to_string()),
        Err(error) => ClientFile::Unreadable(error.to_string()),
    }
}

/// Lets the user say where the report is saved, with `name` proposed. The chooser asks before a file
/// that is there is replaced. It closes when nobody waits for the answer any more: when this future is
/// dropped.
pub(super) async fn report_place(connection: Connection, name: String) -> Place {
    let (mut answer, answered) = oneshot::channel();
    // On its own, as what is dropped can close nothing.
    tokio::spawn(async move {
        let place = match sys::ask(&connection, Question::NewFile(name), answer.closed()).await {
            Asked::Chosen(addresses) => Place::At(first(addresses)),
            Asked::Closed => Place::Cancelled,
            Asked::Failed => Place::Unavailable,
        };
        // Nobody waits any more when this fails.
        let _ = answer.send(place);
    });
    answered.await.unwrap_or(Place::Unavailable)
}

/// Opens the file at `address` for the report, or says why it can't be.
pub(super) async fn report_file(address: String) -> Result<ReportFile, String> {
    let created = tokio::task::spawn_blocking(move || {
        let path = file_of(&address)
            .ok_or_else(|| io::Error::other("it isn't a file on this computer"))?;
        files::create(&path)
    })
    .await;
    match created {
        Ok(created) => created.map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// The bytes of the path a `file:` address names, without a slash at the end unless it is all there is; `None` for
/// another kind of address, or another computer's.
fn path(address: &str) -> Option<Vec<u8>> {
    let rest = address.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    if !rest.starts_with('/') {
        return None;
    }
    let mut bytes = rest.bytes();
    let mut path = Vec::with_capacity(rest.len());
    while let Some(byte) = bytes.next() {
        path.push(if byte == b'%' {
            let mut digit = || char::from(bytes.next()?).to_digit(16);
            u8::try_from(digit()? * 16 + digit()?).ok()?
        } else {
            byte
        });
    }
    // The root keeps its slash; every other folder is named without one at the end.
    while path.len() > 1 && path.last() == Some(&b'/') {
        path.pop();
    }
    (!path.contains(&0)).then_some(path)
}

/// The file or folder that a `file:` address names; `None` for another kind of address, and for what this system can't
/// name so.
#[cfg(unix)]
fn file_of(address: &str) -> Option<PathBuf> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt as _};

    path(address).map(|path| OsString::from_vec(path).into())
}

/// The file or folder that a `file:` address names, `file:///C:/…` or, on a server, `file://server/share/…`; `None` for
/// another kind of address.
#[cfg(windows)]
fn file_of(address: &str) -> Option<PathBuf> {
    let Some(path) = path(address) else {
        // The server's name stands before the path.
        let server = path(&format!("file:///{}", address.strip_prefix("file://")?))?;
        let server = String::from_utf8(server).ok()?;
        return Some(format!(r"\\{}", server.trim_start_matches('/').replace('/', r"\")).into());
    };
    let path = String::from_utf8(path).ok()?;
    let path = path.trim_start_matches('/');
    let mut letters = path.chars();
    let on_a_drive = letters
        .next()
        .is_some_and(|letter| letter.is_ascii_alphabetic())
        && letters.next() == Some(':')
        && letters.next().is_none_or(|next| next == '/');
    // The drive's own folder keeps its slash: `C:` alone would be the folder this program is in there.
    let end = if path.len() == 2 { r"\" } else { "" };
    on_a_drive.then(|| format!("{}{end}", path.replace('/', r"\")).into())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use proptest::prelude::*;

    use super::*;

    /// As the choosers name it.
    fn address_of(path: &Path) -> String {
        let path = path
            .to_str()
            .unwrap()
            .replace('\\', "/")
            .replace(' ', "%20");
        format!("file:///{}", path.trim_start_matches('/'))
    }

    #[cfg(unix)]
    #[test]
    fn a_file_address_gives_its_path() {
        for (address, choice) in [
            (
                "file:///home/ada/One%20Drive",
                Choice::Folder("/home/ada/One Drive".to_owned()),
            ),
            (
                "file:///home/ada/B%C3%BCcher/",
                Choice::Folder("/home/ada/Bücher".to_owned()),
            ),
            ("file://localhost/srv", Choice::Folder("/srv".to_owned())),
            ("file:///", Choice::Folder("/".to_owned())),
            ("file:///home/%FF", Choice::NotText),
            ("file:///home/%0", Choice::NotText),
            ("file:///home/%00", Choice::NotText),
            ("file://server/share", Choice::NotText),
            ("smb://server/share", Choice::NotText),
        ] {
            assert_eq!(chosen(address), choice, "{address}");
        }
    }

    /// Also of a name that is no text, and what is no file of this computer is told of.
    #[cfg(unix)]
    #[test]
    fn several_addresses_give_their_paths() {
        let addresses = |all: &[&str]| all.iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            files_at(&addresses(&["file:///srv/a%20b", "file:///srv/%FF"])),
            Chosen::Files {
                paths: vec![b"/srv/a b".to_vec(), b"/srv/\xFF".to_vec()],
                elsewhere: false,
            }
        );
        assert_eq!(
            files_at(&addresses(&["smb://server/share/a", "file:///srv/b"])),
            Chosen::Files {
                paths: vec![b"/srv/b".to_vec()],
                elsewhere: true,
            }
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_file_address_gives_its_path() {
        for (address, choice) in [
            (
                "file:///C:/Users/ada/One%20Drive",
                Some(r"C:\Users\ada\One Drive"),
            ),
            ("file:///c:/B%C3%BCcher/", Some(r"c:\Bücher")),
            ("file:///D:/", Some(r"D:\")),
            ("file:///D:", Some(r"D:\")),
            ("file://localhost/C:/a", Some(r"C:\a")),
            ("file://nas/share/a%20b", Some(r"\\nas\share\a b")),
            ("file:///srv", None),
            ("file:///C:Users", None),
            ("file:///C:/%FF", None),
            ("file:///C:/%0", None),
            ("https://example.com/a", None),
        ] {
            let choice = choice.map_or(Choice::NotText, |path| Choice::Folder(path.to_owned()));
            assert_eq!(chosen(address), choice, "{address}");
        }
    }

    #[tokio::test]
    async fn the_file_of_a_report_is_opened_by_its_address() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("made up.tar.gz");
        let address = address_of(&place);
        assert_eq!(report_file(address).await.unwrap().name, "made up.tar.gz");
        assert!(place.exists());
        for wrong in [
            "sftp://example.com/a.tar.gz",
            "file:///nowhere/a.tar.gz",
            "",
        ] {
            assert!(report_file(wrong.to_owned()).await.is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn a_dropped_file_is_opened_by_its_address() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("made up.json");
        std::fs::write(&file, "{}").unwrap();
        let address = address_of(&file);
        assert!(matches!(opened(address).await, ClientFile::Given(_)));
        for wrong in ["https://example.com/a.json", "file:///nowhere/a.json", ""] {
            assert!(
                matches!(opened(wrong.to_owned()).await, ClientFile::Unreadable(_)),
                "{wrong}"
            );
        }
    }

    proptest! {
        /// Every path comes back as it was, however much of it is escaped.
        #[cfg(unix)]
        #[test]
        fn an_escaped_path_comes_back(name in "[^/\0]{1,20}") {
            use std::fmt::Write as _;
            let mut address = "file:///".to_owned();
            for byte in name.bytes() {
                write!(address, "%{byte:02X}").unwrap();
            }
            prop_assert_eq!(chosen(&address), Choice::Folder(format!("/{name}")));
        }

        #[test]
        fn any_address_is_read_without_a_panic(address in ".{0,40}") {
            let _ = file_of(&format!("file:///{address}"));
            let _ = file_of(&format!("file://{address}"));
        }
    }
}
