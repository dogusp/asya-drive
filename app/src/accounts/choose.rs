//! The desktop's own choosers, through the `FileChooser` portal: GNOME's, Plasma's or whatever the
//! desktop brings. A folder is only chosen here; whether it can be used is the daemon's to say
//! (DESIGN §7.4). The file of a Google client is opened here and not read: the daemon reads it
//! (DESIGN §18.3). The file a report goes into is opened here for writing, and written by the daemon
//! (DESIGN §9.5).

use std::{
    collections::HashMap,
    ffi::OsString,
    future::pending,
    io,
    os::{fd::OwnedFd, unix::ffi::OsStringExt as _},
    path::{Path, PathBuf},
    time::Duration,
};

use rustix::fs::{Mode, OFlags};
use tokio::sync::oneshot;
use tracing::{info, warn};
use zbus::{Connection, OwnedVariant, Variant};

use super::{
    machine::{Choice, ClientFile, Place, ReportFile},
    open::{Left, PORTAL, PORTAL_PATH, response},
    sealed::Sealed,
};
use asya_drive_log::chain;

/// How long the chooser may stay open. One forgotten behind other windows is given up, so the
/// button works again.
const PATIENCE: Duration = Duration::from_secs(30 * 60);

/// Lets the user choose a folder, starting in `from`.
pub(super) async fn folder(connection: &Connection, from: Option<&str>) -> Choice {
    let mut options: HashMap<&str, Variant<'_>> = HashMap::from([
        ("directory", Variant::from(true)),
        ("modal", Variant::from(true)),
        ("accept_label", Variant::from("Choose")),
    ]);
    if let Some(from) = from {
        // The portal takes a path as its bytes with a zero at the end.
        let mut path = from.as_bytes().to_vec();
        path.push(0);
        options.insert("current_folder", Variant::from(path));
    }
    match ask(
        connection,
        "OpenFile",
        "Choose a folder",
        options,
        pending(),
    )
    .await
    {
        Asked::Chosen(results) => chosen(results),
        Asked::Closed => Choice::Cancelled,
        Asked::Failed => Choice::Unavailable,
    }
}

/// Lets the user choose the file of a Google client, and opens it.
pub(super) async fn client_file(connection: &Connection) -> ClientFile {
    // The portal's glob patterns are number 0. Every file can be shown too: the browser may have
    // named it otherwise.
    let filter = |name: &'static str, pattern: &'static str| (name, vec![(0_u32, pattern)]);
    let json = filter("Client files (JSON)", "*.json");
    let options: HashMap<&str, Variant<'_>> = HashMap::from([
        ("modal", Variant::from(true)),
        ("accept_label", Variant::from("Choose")),
        (
            "filters",
            Variant::from(vec![json.clone(), filter("All files", "*")]),
        ),
        ("current_filter", Variant::from(json)),
    ]);
    let title = "Choose the client's file";
    match ask(connection, "OpenFile", title, options, pending()).await {
        Asked::Chosen(results) => match address(results) {
            Some(address) => opened(address).await,
            None => ClientFile::Unavailable,
        },
        Asked::Closed => ClientFile::Cancelled,
        Asked::Failed => ClientFile::Unavailable,
    }
}

/// Opens the file at `address`, which the user chose or dropped on the window.
pub(super) async fn opened(address: String) -> ClientFile {
    // A file on a server that does not answer keeps only this thread waiting.
    let opened = tokio::task::spawn_blocking(move || {
        let path =
            path(&address).ok_or_else(|| io::Error::other("it isn't a file on this computer"))?;
        open(&PathBuf::from(OsString::from_vec(path)))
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
        let place = place(&connection, &name, answer.closed()).await;
        // Nobody waits any more when this fails.
        let _ = answer.send(place);
    });
    answered.await.unwrap_or(Place::Unavailable)
}

/// Asks where, until `stop`.
async fn place(connection: &Connection, name: &str, stop: impl Future<Output = ()>) -> Place {
    let options: HashMap<&str, Variant<'_>> = HashMap::from([
        ("modal", Variant::from(true)),
        ("accept_label", Variant::from("Save")),
        ("current_name", Variant::from(name)),
    ]);
    match ask(connection, "SaveFile", "Save diagnostics", options, stop).await {
        Asked::Chosen(results) => address(results).map_or(Place::Unavailable, Place::At),
        Asked::Closed => Place::Cancelled,
        Asked::Failed => Place::Unavailable,
    }
}

/// Opens the file at `address` for the report, or says why it can't be.
pub(super) async fn report_file(address: String) -> Result<ReportFile, String> {
    let created = tokio::task::spawn_blocking(move || {
        let path =
            path(&address).ok_or_else(|| io::Error::other("it isn't a file on this computer"))?;
        create(&PathBuf::from(OsString::from_vec(path)))
    })
    .await;
    match created {
        Ok(created) => created.map_err(|error| error.to_string()),
        Err(error) => Err(error.to_string()),
    }
}

/// Opens an ordinary file for writing, which is made if there is none. What one holds stays: the
/// daemon replaces it once it has the archive. Only the user may read a new one.
fn create(path: &Path) -> io::Result<ReportFile> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("it isn't a file"));
    };
    let folder = rustix::fs::open(
        parent,
        OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = rustix::fs::openat(
        &folder,
        name,
        // A pipe that nobody reads is refused, not waited for.
        OFlags::WRONLY | OFlags::CREATE | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::RUSR | Mode::WUSR,
    )?;
    let kind = rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&file)?.st_mode);
    if !kind.is_file() {
        return Err(io::Error::other("it isn't an ordinary file"));
    }
    Ok(ReportFile {
        file: Sealed::from(file),
        folder: Sealed::from(folder),
        name: name.to_string_lossy().into_owned(),
        path: parent
            .to_str()
            .filter(|_| !is_passed_in(parent))
            .map(ToOwned::to_owned),
    })
}

/// Whether `folder` is one the portal made to pass a file into the Flatpak: its path says nothing to
/// the user, who chose another.
fn is_passed_in(folder: &Path) -> bool {
    folder.starts_with("/run/flatpak/doc")
        || folder
            .strip_prefix("/run/user")
            .is_ok_and(|rest| rest.iter().nth(1).is_some_and(|part| part == "doc"))
}

/// Opens an ordinary file for reading. What is no ordinary file, such as a pipe that nobody writes
/// to, is refused without waiting for it.
fn open(path: &Path) -> io::Result<OwnedFd> {
    let file = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
        Mode::empty(),
    )?;
    let kind = rustix::fs::FileType::from_raw_mode(rustix::fs::fstat(&file)?.st_mode);
    if kind.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("it isn't an ordinary file"))
    }
}

/// How a chooser ended.
enum Asked {
    Chosen(HashMap<String, OwnedVariant>),
    Closed,
    Failed,
}

/// Opens the desktop's chooser with this title, to open or to save a file (`method`), and waits for the
/// user. It is closed when it was open too long, and at `stop`.
async fn ask(
    connection: &Connection,
    method: &str,
    title: &str,
    options: HashMap<&str, Variant<'_>>,
    stop: impl Future<Output = ()>,
) -> Asked {
    let arguments = ("", title, options);
    let call = connection.call_method(
        Some(PORTAL),
        PORTAL_PATH,
        Some("org.freedesktop.portal.FileChooser"),
        method,
        &arguments,
    );
    let end = async {
        // Whichever comes first.
        let _ = tokio::time::timeout(PATIENCE, stop).await;
        Left::Closed
    };
    match response(connection, call, end).await {
        Ok(Some((0, results))) => Asked::Chosen(results),
        // 1: closed by the user; none: by Asya Drive.
        Ok(Some((1, _)) | None) => Asked::Closed,
        Ok(Some((code, _))) => {
            warn!(code, "the desktop's file chooser ended without an answer");
            Asked::Failed
        }
        Err(error) => {
            info!(reason = %chain(&error), "the desktop's file chooser did not open");
            Asked::Failed
        }
    }
}

/// The folder in the chooser's results.
fn chosen(results: HashMap<String, OwnedVariant>) -> Choice {
    match address(results).as_deref().map(path) {
        Some(Some(path)) => String::from_utf8(path).map_or(Choice::NotText, Choice::Folder),
        // A place that is no folder of this computer, such as a server in the file manager.
        Some(None) => Choice::NotText,
        None => Choice::Unavailable,
    }
}

/// The address of what was chosen.
fn address(mut results: HashMap<String, OwnedVariant>) -> Option<String> {
    let address = results
        .remove("uris")
        .and_then(|uris| Vec::<String>::try_from(uris).ok())
        .and_then(|uris| uris.into_iter().next());
    if address.is_none() {
        warn!("the desktop's file chooser named nothing");
    }
    address
}

/// The bytes of the path a `file:` address names; `None` for another kind of address.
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

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn results(uris: &[&str]) -> HashMap<String, OwnedVariant> {
        let uris: Vec<String> = uris.iter().map(ToString::to_string).collect();
        HashMap::from([(
            "uris".to_owned(),
            OwnedVariant::try_from(Variant::from(uris)).unwrap(),
        )])
    }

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
            assert_eq!(chosen(results(&[address])), choice, "{address}");
        }
        assert_eq!(chosen(results(&[])), Choice::Unavailable);
        assert_eq!(chosen(HashMap::new()), Choice::Unavailable);
    }

    #[test]
    fn only_an_ordinary_file_is_opened() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("client_secret.json");
        std::fs::write(&file, "{}").unwrap();
        assert!(open(&file).is_ok());
        assert!(open(folder.path()).is_err(), "a folder");
        assert!(open(&folder.path().join("gone")).is_err());
        // Without `NONBLOCK` this would wait for somebody who writes to it.
        let pipe = folder.path().join("pipe");
        rustix::fs::mkfifoat(rustix::fs::CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
        assert!(open(&pipe).is_err());
    }

    #[test]
    fn a_report_gets_a_file_only_its_user_can_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("report.tar.gz");
        let made = create(&place).unwrap();
        assert_eq!(made.name, "report.tar.gz");
        assert_eq!(made.path.as_deref(), folder.path().to_str());
        let rights = std::fs::metadata(&place).unwrap().permissions().mode();
        assert_eq!(rights & 0o077, 0, "{rights:o}");
        rustix::io::write(made.file.file(), b"archive").unwrap();
        assert_eq!(std::fs::read(&place).unwrap(), b"archive");

        // What is there stays until the daemon has the archive to put in its place.
        create(&place).unwrap();
        assert_eq!(std::fs::read(&place).unwrap(), b"archive");
    }

    #[test]
    fn a_report_goes_into_an_ordinary_file_only() {
        let folder = tempfile::tempdir().unwrap();
        assert!(create(folder.path()).is_err(), "a folder");
        assert!(create(&folder.path().join("gone/report")).is_err());
        assert!(!folder.path().join("gone").exists());
        assert!(create(Path::new("/")).is_err());
        // Without `NONBLOCK` this would wait for somebody who reads from it.
        let pipe = folder.path().join("pipe");
        rustix::fs::mkfifoat(rustix::fs::CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
        assert!(create(&pipe).is_err());
        assert!(create(Path::new("/dev/null")).is_err(), "a device");
    }

    #[test]
    fn a_folder_of_the_portal_is_not_named() {
        for passed_in in ["/run/user/1000/doc/1a2b3c", "/run/flatpak/doc/1a2b3c"] {
            assert!(is_passed_in(Path::new(passed_in)), "{passed_in}");
        }
        for own in [
            "/home/alex",
            "/home/alex/doc",
            "/run/user/1000",
            "/run/user/1000/documents",
            "/run/media/alex/doc",
        ] {
            assert!(!is_passed_in(Path::new(own)), "{own}");
        }
    }

    #[tokio::test]
    async fn the_file_of_a_report_is_opened_by_its_address() {
        let folder = tempfile::tempdir().unwrap();
        let place = folder.path().join("made up.tar.gz");
        let address = format!("file://{}", place.display()).replace(' ', "%20");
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
        let address = format!("file://{}", file.display()).replace(' ', "%20");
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
        #[test]
        fn an_escaped_path_comes_back(name in "[^/\0]{1,20}") {
            use std::fmt::Write as _;
            let mut address = "file:///".to_owned();
            for byte in name.bytes() {
                write!(address, "%{byte:02X}").unwrap();
            }
            prop_assert_eq!(chosen(results(&[&address])), Choice::Folder(format!("/{name}")));
        }

        #[test]
        fn any_address_is_read_without_a_panic(address in ".{0,40}") {
            let _ = path(&format!("file:///{address}"));
        }
    }
}
