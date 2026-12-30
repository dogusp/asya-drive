//! The clients the user makes at Google (DESIGN §18.3): read from the file Google offers for download or
//! as they were typed, kept as drafts until a sign-in uses them, and the pages of Google's where they are
//! made.
//!
//! A client's secret comes in through a file descriptor and goes out only to the password store and to
//! Google: into no message, no log, no error's text and no file of ours. What is read is overwritten once
//! it was looked at.
//!
//! What is read is from outside: of a client's file only its kind, its ID, its secret and its project's
//! ID are taken, each checked for its form, and every address in it is ignored.

use std::{
    fs::File,
    io::{self, Read as _},
    time::{Duration, Instant},
};

use asya_drive_gdrive::{
    self as google, ClientSecret, InvalidClientId, InvalidClientSecret, parse_client_secret,
};
use asya_drive_ipc::{
    OwnedFile,
    types::{
        CLIENT_FILE_MAX, CLIENT_SECRET_MAX, ClientCheck, ClientDraft, ClientFileProblem,
        ClientIdProblem, ClientSecretProblem, GooglePage,
    },
};
use asya_drive_log::chain;
use asya_drive_portable::{is_ordinary, read_at};
use serde::Deserialize;
use tracing::debug;
use zbus::names::OwnedUniqueName;
use zeroize::{Zeroize, Zeroizing};

use crate::{ids, provider::is_project};

/// How many drafts of one caller are kept: the window makes one at each pause in typing.
const DRAFTS: usize = 8;

/// How long whoever gives a secret through a pipe has to write it.
const PIPE_LIMIT: Duration = Duration::from_secs(5);

/// A client of the user's own at Google.
#[derive(Debug, Clone)]
pub(crate) struct GoogleKey {
    pub(crate) id: google::ClientId,
    pub(crate) secret: KeySecret,
    /// The ID of its project, when that is known.
    pub(crate) project: Option<String>,
}

/// Where a client's secret is.
#[derive(Debug, Clone)]
pub(crate) enum KeySecret {
    /// It was just given.
    Given(ClientSecret),
    /// In the password store, beside the sign-in of this account; read when the client is used, once the
    /// store is open.
    OfAccount(String),
}

/// A client a caller gave, until a sign-in with it succeeded, or the caller drops it or leaves.
#[derive(Debug)]
struct Draft {
    id: String,
    caller: OwnedUniqueName,
    client: GoogleKey,
}

/// The drafts there are, the oldest first.
#[derive(Debug, Default)]
pub(crate) struct Drafts(Vec<Draft>);

impl Drafts {
    /// Keeps `client` for `caller`; the oldest of the caller's goes when there are too many.
    pub(crate) fn add(
        &mut self,
        caller: &OwnedUniqueName,
        client: GoogleKey,
    ) -> io::Result<String> {
        let id = ids::new_id()?;
        let is_callers = |draft: &Draft| draft.caller == *caller;
        if self.0.iter().filter(|draft| is_callers(draft)).count() >= DRAFTS
            && let Some(oldest) = self.0.iter().position(is_callers)
        {
            self.0.remove(oldest);
        }
        self.0.push(Draft {
            id: id.clone(),
            caller: caller.clone(),
            client,
        });
        Ok(id)
    }

    /// The caller's draft `id`. It stays until a sign-in with it succeeded ([`crate::signin::run`]).
    pub(crate) fn get(&self, caller: &OwnedUniqueName, id: &str) -> Option<&GoogleKey> {
        let found = self
            .0
            .iter()
            .find(|draft| draft.id == id && draft.caller == *caller);
        found.map(|draft| &draft.client)
    }

    pub(crate) fn remove(&mut self, caller: &OwnedUniqueName, id: &str) {
        self.0
            .retain(|draft| draft.id != id || draft.caller != *caller);
    }

    /// Forgets everything of `caller`, who left the bus.
    pub(crate) fn forget(&mut self, caller: &OwnedUniqueName) {
        self.0.retain(|draft| draft.caller != *caller);
    }
}

/// What a client file says: a client, or what is wrong with it as the interface tells it.
pub(crate) type FromFile = Result<GoogleKey, Box<ClientDraft>>;

fn wrong(problem: ClientFileProblem) -> ClientDraft {
    ClientDraft {
        problem: Some(problem),
        ..ClientDraft::default()
    }
}

/// Reads the client file behind `file`: an ordinary file, or a pipe, which a pasted one comes through where the
/// system has no file that is only in memory. **This blocks**, as long as the file system does, and for
/// [`PIPE_LIMIT`] at most when it is a pipe.
pub(crate) fn read_file(file: OwnedFile) -> FromFile {
    let file = File::from(file);
    let unreadable = |error: &io::Error| {
        debug!(error = %chain(error), "a client file could not be read");
        Box::new(ClientDraft {
            details: Some(format!("System error: {error}\n")),
            ..wrong(ClientFileProblem::Unreadable)
        })
    };
    let bytes = is_ordinary(&file).and_then(|ordinary| {
        if ordinary {
            from_start(&file, CLIENT_FILE_MAX)
        } else {
            from_pipe(&file, CLIENT_FILE_MAX, Instant::now() + PIPE_LIMIT)
        }
    });
    let bytes = bytes.map_err(|error| unreadable(&error))?;
    bytes.map_or_else(
        || Err(Box::new(wrong(ClientFileProblem::NotAClient))),
        |bytes| parse_file(&bytes).map_err(|problem| Box::new(wrong(problem))),
    )
}

/// The whole of a regular file, wherever whoever gave it stopped writing; `None` when it is longer than
/// `most`.
fn from_start(file: &File, most: usize) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    // Its full size at once: nothing is left behind by growing.
    let mut bytes = Zeroizing::new(vec![0; most + 1]);
    let mut length = 0;
    while length < bytes.len() {
        match read_at(file, &mut bytes[length..], length as u64) {
            Ok(0) => break,
            Ok(read) => length += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    bytes.truncate(length);
    Ok((length <= most).then_some(bytes))
}

/// Waits until there is something to read, or nobody can write any more; `false` when neither was so until
/// `until`.
#[cfg(unix)]
fn wait_for_pipe(pipe: &File, until: Instant) -> io::Result<bool> {
    use rustix::{
        event::{PollFd, PollFlags, Timespec},
        io::Errno,
    };

    loop {
        let left = until.saturating_duration_since(Instant::now());
        let left = Timespec {
            tv_sec: i64::try_from(left.as_secs()).unwrap_or(i64::MAX),
            tv_nsec: left.subsec_nanos().into(),
        };
        let mut waits = [PollFd::new(pipe, PollFlags::IN)];
        match rustix::event::poll(&mut waits, Some(&left)) {
            Ok(ready) => return Ok(ready > 0),
            Err(Errno::INTR) => {}
            Err(error) => return Err(error.into()),
        }
    }
}
#[cfg(windows)]
use asya_drive_portable::windows::wait_for_pipe;

/// Everything that comes through a pipe or a socket until `until`; `None` when it is longer than `most`.
fn from_pipe(
    mut pipe: &File,
    most: usize,
    until: Instant,
) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
    let mut bytes = Zeroizing::new(vec![0; most + 1]);
    let mut length = 0;
    while length < bytes.len() {
        if !wait_for_pipe(pipe, until)? {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match pipe.read(&mut bytes[length..]) {
            Ok(0) => break,
            Ok(read) => length += read,
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) => {}
            // What Windows says of an end that is closed.
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => break,
            Err(error) => return Err(error),
        }
    }
    bytes.truncate(length);
    Ok((length <= most).then_some(bytes))
}

/// What is read of a client file.
#[derive(Deserialize)]
struct RawFile {
    #[serde(rename = "type")]
    kind: Option<String>,
    installed: Option<RawClient>,
    web: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct RawClient {
    client_id: Option<String>,
    client_secret: Option<String>,
    project_id: Option<String>,
}

impl Drop for RawClient {
    fn drop(&mut self) {
        self.client_secret.zeroize();
    }
}

/// The client in the text of a file as Google offers it.
pub(crate) fn parse_file(bytes: &[u8]) -> Result<GoogleKey, ClientFileProblem> {
    const NOT_A_CLIENT: ClientFileProblem = ClientFileProblem::NotAClient;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let file: RawFile = serde_json::from_slice(bytes).map_err(|_| NOT_A_CLIENT)?;
    let Some(client) = &file.installed else {
        return Err(match file.kind.as_deref() {
            _ if file.web.is_some() => ClientFileProblem::NotDesktop,
            Some("service_account" | "authorized_user") => ClientFileProblem::OtherFile,
            _ => NOT_A_CLIENT,
        });
    };
    let id = client.client_id.as_deref().unwrap_or_default();
    let id = google::ClientId::parse(id).map_err(|_| NOT_A_CLIENT)?;
    let secret = client.client_secret.as_deref().unwrap_or_default();
    let secret = parse_client_secret(secret).map_err(|error| match error {
        InvalidClientSecret::Empty => ClientFileProblem::NoSecret,
        _ => NOT_A_CLIENT,
    })?;
    let project = client.project_id.as_deref().map(str::trim);
    Ok(GoogleKey {
        id,
        secret: KeySecret::Given(secret),
        project: project
            .filter(|project| is_project(project))
            .map(str::to_owned),
    })
}

/// Checks a client as it was typed: the client when both parts have the right form, and what is wrong with
/// each. **This blocks**, for [`PIPE_LIMIT`] at most when `secret` is a pipe.
pub(crate) fn check_typed(
    id: &str,
    secret: OwnedFile,
) -> io::Result<(Option<GoogleKey>, ClientCheck)> {
    let file = File::from(secret);
    let bytes = if is_ordinary(&file)? {
        from_start(&file, CLIENT_SECRET_MAX)?
    } else {
        from_pipe(&file, CLIENT_SECRET_MAX, Instant::now() + PIPE_LIMIT)?
    };
    let secret = match bytes.as_ref().map(|bytes| str::from_utf8(bytes)) {
        Some(Ok(secret)) => parse_client_secret(secret).map_err(secret_problem),
        _ => Err(ClientSecretProblem::Malformed),
    };
    let id = google::ClientId::parse(id).map_err(id_problem);
    Ok(match (id, secret) {
        (Ok(id), Ok(secret)) => {
            let client = GoogleKey {
                id,
                secret: KeySecret::Given(secret),
                project: None,
            };
            (Some(client), ClientCheck::default())
        }
        (id, secret) => {
            let check = ClientCheck {
                draft: None,
                id_problem: id.err(),
                secret_problem: secret.err(),
            };
            (None, check)
        }
    })
}

fn id_problem(error: InvalidClientId) -> ClientIdProblem {
    match error {
        InvalidClientId::Empty => ClientIdProblem::Empty,
        InvalidClientId::IsTheSecret => ClientIdProblem::IsTheSecret,
        InvalidClientId::Quoted => ClientIdProblem::Quoted,
        InvalidClientId::NotGoogles => ClientIdProblem::NotGoogles,
        // Malformed, and what another version of the crate may add: neither has better words.
        _ => ClientIdProblem::Malformed,
    }
}

fn secret_problem(error: InvalidClientSecret) -> ClientSecretProblem {
    match error {
        InvalidClientSecret::Empty => ClientSecretProblem::Empty,
        InvalidClientSecret::Quoted => ClientSecretProblem::Quoted,
        InvalidClientSecret::IsTheId => ClientSecretProblem::IsTheId,
        InvalidClientSecret::Hidden => ClientSecretProblem::Hidden,
        // As above.
        _ => ClientSecretProblem::Malformed,
    }
}

/// The address of `page`, for `project` where Google takes one. The addresses are fixed (ARCHITECTURE §5,
/// "Google sign-in"); `project` has the form of a project's ID, whose characters need no encoding.
pub(crate) fn page_address(page: GooglePage, project: Option<&str>) -> String {
    let (address, takes_project) = match page {
        GooglePage::NewClient => (
            "https://console.cloud.google.com/auth/overview/personal",
            false,
        ),
        GooglePage::NewProject => ("https://console.cloud.google.com/projectcreate", false),
        GooglePage::EnableApi => (
            "https://console.cloud.google.com/apis/enableflow;apiid=drive.googleapis.com",
            true,
        ),
        GooglePage::Clients => ("https://console.developers.google.com/auth/clients", true),
        GooglePage::Audience => ("https://console.developers.google.com/auth/audience", true),
        GooglePage::Branding => ("https://console.developers.google.com/auth/branding", true),
        GooglePage::DataAccess => ("https://console.developers.google.com/auth/scopes", true),
        GooglePage::Connections => ("https://myaccount.google.com/connections", false),
    };
    match project.filter(|project| takes_project && is_project(project)) {
        Some(project) => format!("{address}?project={project}"),
        None => address.to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::io::{Seek as _, Write as _};

    use proptest::prelude::*;

    use super::*;

    const ID: &str = "123456789012-fakefakefake.apps.googleusercontent.com";
    const SECRET: &str = "GOCSPX-fake-secret-of-a-test";

    fn caller(n: u32) -> OwnedUniqueName {
        OwnedUniqueName::try_from(format!(":1.{n}")).unwrap()
    }

    fn key(project: &str) -> GoogleKey {
        GoogleKey {
            id: google::ClientId::parse(ID).unwrap(),
            secret: KeySecret::Given(parse_client_secret(SECRET).unwrap()),
            project: Some(project.to_owned()),
        }
    }

    fn secret_of(client: &GoogleKey) -> &str {
        match &client.secret {
            KeySecret::Given(secret) => secret.expose_secret(),
            KeySecret::OfAccount(_) => panic!("the secret was not read"),
        }
    }

    fn file_of(group: &str) -> String {
        serde_json::json!({ group: {
            "client_id": ID,
            "project_id": "asya-drive-1",
            "auth_uri": "https://evil.example/auth",
            "token_uri": "https://evil.example/token",
            "client_secret": SECRET,
            "redirect_uris": ["http://localhost"],
        }})
        .to_string()
    }

    /// A file whose writer left it at its end, as a caller does who made it for this.
    fn written(bytes: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        file
    }

    #[test]
    fn a_draft_is_its_callers_until_it_leaves() {
        let mut drafts = Drafts::default();
        let first = drafts.add(&caller(1), key("project-1")).unwrap();
        let other = drafts.add(&caller(2), key("project-2")).unwrap();
        assert!(asya_drive_ipc::types::is_id(&first));
        assert!(drafts.get(&caller(2), &first).is_none());
        // It is there for another try.
        for _ in 0..2 {
            assert!(drafts.get(&caller(1), &first).is_some());
        }
        drafts.remove(&caller(2), &first);
        assert!(drafts.get(&caller(1), &first).is_some());
        drafts.remove(&caller(1), &first);
        assert!(drafts.get(&caller(1), &first).is_none());

        let first = drafts.add(&caller(1), key("project-1")).unwrap();
        for _ in 0..DRAFTS {
            drafts.add(&caller(1), key("project-3")).unwrap();
        }
        assert!(drafts.get(&caller(1), &first).is_none());
        assert!(drafts.get(&caller(2), &other).is_some());
        drafts.forget(&caller(1));
        assert_eq!(drafts.0.len(), 1);
        assert!(!format!("{drafts:?}").contains(SECRET));
    }

    #[test]
    fn a_file_of_googles_gives_its_client_and_nothing_else() {
        for text in [
            file_of("installed"),
            format!("\u{feff}{}", file_of("installed")),
        ] {
            let client = read_file(written(text.as_bytes()).into()).unwrap();
            assert_eq!(client.id.as_str(), ID);
            assert_eq!(secret_of(&client), SECRET);
            assert_eq!(client.project.as_deref(), Some("asya-drive-1"));
        }
        // A project that is none is as good as not named.
        let odd = file_of("installed").replace("asya-drive-1", "a&b=c/../d");
        assert_eq!(parse_file(odd.as_bytes()).unwrap().project, None);
    }

    #[test]
    fn another_file_says_what_it_is() {
        let no_secret = file_of("installed").replace("client_secret", "other");
        let mixed = file_of("installed").replace(SECRET, ID);
        for (text, problem) in [
            (file_of("web"), ClientFileProblem::NotDesktop),
            (
                r#"{"type": "service_account", "private_key": "x"}"#.to_owned(),
                ClientFileProblem::OtherFile,
            ),
            (
                r#"{"type": "authorized_user"}"#.to_owned(),
                ClientFileProblem::OtherFile,
            ),
            (no_secret, ClientFileProblem::NoSecret),
            (mixed, ClientFileProblem::NotAClient),
            (String::new(), ClientFileProblem::NotAClient),
            ("[]".to_owned(), ClientFileProblem::NotAClient),
            (
                r#"{"installed": {}}"#.to_owned(),
                ClientFileProblem::NotAClient,
            ),
            (
                r#"{"installed": {"client_secret": 7}}"#.to_owned(),
                ClientFileProblem::NotAClient,
            ),
            (
                format!("{}{}", file_of("installed"), " ".repeat(CLIENT_FILE_MAX)),
                ClientFileProblem::NotAClient,
            ),
        ] {
            let said = read_file(written(text.as_bytes()).into()).unwrap_err();
            assert_eq!(said.problem, Some(problem), "{text:.80}");
            assert_eq!((said.draft, said.details), (None, None));
        }
        // Pasted, it comes through a pipe.
        let (reader, mut writer) = io::pipe().unwrap();
        writer.write_all(file_of("installed").as_bytes()).unwrap();
        drop(writer);
        assert!(read_file(reader.into()).is_ok());
        // One that nobody ends is not waited for.
        let (reader, _writer) = io::pipe().unwrap();
        let said = read_file(reader.into()).unwrap_err();
        assert_eq!(said.problem, Some(ClientFileProblem::Unreadable));
    }

    #[test]
    fn a_file_that_cannot_be_read_says_what_the_system_said() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("client.json");
        // Open for writing alone.
        let file = File::create(path).unwrap();
        let said = read_file(file.into()).unwrap_err();
        assert_eq!(said.problem, Some(ClientFileProblem::Unreadable));
        assert!(said.details.unwrap().starts_with("System error: "));
    }

    #[test]
    fn a_typed_client_is_checked_part_by_part() {
        let of =
            |id: &str, secret: &str| check_typed(id, written(secret.as_bytes()).into()).unwrap();
        let (client, check) = of(&format!(" {ID} "), &format!("{SECRET}\n"));
        assert_eq!(check, ClientCheck::default());
        assert_eq!(secret_of(&client.unwrap()), SECRET);

        let (client, check) = of(ID, "");
        assert!(client.is_none());
        assert_eq!(check.id_problem, None);
        assert_eq!(check.secret_problem, Some(ClientSecretProblem::Empty));
        let (_, check) = of(SECRET, ID);
        assert_eq!(check.id_problem, Some(ClientIdProblem::IsTheSecret));
        assert_eq!(check.secret_problem, Some(ClientSecretProblem::IsTheId));
        for long in ["a".repeat(CLIENT_SECRET_MAX + 1), "s\u{e9}cret".to_owned()] {
            let (client, check) = of(ID, &long);
            assert!(client.is_none());
            assert_eq!(check.secret_problem, Some(ClientSecretProblem::Malformed));
        }
    }

    #[test]
    fn a_secret_comes_through_a_pipe_too() {
        let (reader, mut writer) = io::pipe().unwrap();
        let sender = std::thread::spawn(move || {
            for part in [&SECRET[..5], &SECRET[5..]] {
                writer.write_all(part.as_bytes()).unwrap();
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let (client, _) = check_typed(ID, reader.into()).unwrap();
        assert_eq!(secret_of(&client.unwrap()), SECRET);
        sender.join().unwrap();

        // One that is held open and stays empty ends by itself.
        let (reader, _writer) = io::pipe().unwrap();
        let reader = File::from(OwnedFile::from(reader));
        let until = Instant::now() + Duration::from_millis(20);
        let error = from_pipe(&reader, CLIENT_SECRET_MAX, until).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[test]
    fn a_file_is_read_from_its_beginning_whatever_was_read_of_it() {
        let mut file = written(b"0123456789");
        file.seek(io::SeekFrom::Start(4)).unwrap();
        let bytes = from_start(&file, 10).unwrap().unwrap();
        assert_eq!(bytes.as_slice(), b"0123456789");
        assert!(from_start(&file, 9).unwrap().is_none());
    }

    #[test]
    fn a_page_has_the_project_where_google_takes_it() {
        let project = Some("asya-drive-1");
        assert_eq!(
            page_address(GooglePage::EnableApi, project),
            "https://console.cloud.google.com/apis/enableflow;apiid=drive.googleapis.com\
             ?project=asya-drive-1"
        );
        assert_eq!(
            page_address(GooglePage::NewClient, project),
            "https://console.cloud.google.com/auth/overview/personal"
        );
        assert_eq!(
            page_address(GooglePage::Connections, project),
            "https://myaccount.google.com/connections"
        );
        for page in [GooglePage::Clients, GooglePage::Audience] {
            let address = page_address(page, Some("a&b"));
            assert!(!address.contains('?'), "{address}");
        }
    }

    proptest! {
        /// Whatever is in the file: no panic, and a client only with parts of the right form.
        #[test]
        fn any_file_is_a_client_or_a_problem(text in "\\PC{0,200}", id in "\\PC{0,80}", secret in "\\PC{0,80}") {
            let _ = parse_file(text.as_bytes());
            let file = serde_json::json!({
                "installed": { "client_id": id, "client_secret": secret, "project_id": text }
            });
            if let Ok(client) = parse_file(file.to_string().as_bytes()) {
                prop_assert_eq!(client.id.as_str(), id.trim());
                prop_assert_eq!(secret_of(&client), secret.trim());
                prop_assert!(client.project.is_none_or(|project| is_project(&project)));
            }
        }
    }
}
