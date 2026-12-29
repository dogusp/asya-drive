//! The Google test account's sign-in as the live tests keep it: in the Secret Service alone, read and
//! written with `secret-tool`. The engine's live tests (`crates/engine/tests/live.rs`) use this file too, so
//! one sign-in in the browser serves both.

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

use asya_drive_gdrive::{
    ClientId, Error, GoogleClient, RefreshToken, Session, SignInTime, parse_client_secret,
};

fn attributes(item: &str) -> [&str; 6] {
    let application = "asya-drive-live-tests";
    [
        "application",
        application,
        "account",
        "google",
        "item",
        item,
    ]
}

pub(crate) fn store(item: &str, value: &str) {
    let label = format!("Asya Drive live tests: google, {item}");
    let mut child = Command::new("secret-tool")
        .args(["store", "--label", &label])
        .args(attributes(item))
        .stdin(Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("secret-tool (libsecret) is needed: {error}"));
    child
        .stdin
        .take()
        .unwrap()
        .write_all(value.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success(), "secret-tool store failed");
}

pub(crate) fn stored(item: &str) -> String {
    let output = Command::new("secret-tool")
        .arg("lookup")
        .args(attributes(item))
        .output()
        .unwrap_or_else(|error| panic!("secret-tool (libsecret) is needed: {error}"));
    // Not with the error's own words, which have the bytes in them.
    let text = String::from_utf8(output.stdout)
        .unwrap_or_else(|_| panic!("the stored {item} is not text"));
    let text = text.trim();
    assert!(
        !text.is_empty(),
        "no {item} is stored: see the top of crates/gdrive/tests/live.rs"
    );
    text.to_owned()
}

/// With the error's code alone: Google's words may hold a name.
fn coded<T>(given: Result<T, Error>) -> T {
    given.unwrap_or_else(|error| panic!("{}", error.code()))
}

pub(crate) fn client_id() -> ClientId {
    ClientId::parse(&stored("client-id")).unwrap()
}

pub(crate) fn client() -> GoogleClient {
    let secret = parse_client_secret(&stored("client-secret")).unwrap();
    coded(GoogleClient::new(client_id(), secret))
}

/// The stored sign-in; a refresh token Google changes is stored at once.
pub(crate) fn session_of(client: GoogleClient) -> Session {
    let seconds: Vec<u64> = stored("signed-in")
        .split(' ')
        .map(|seconds| seconds.parse().unwrap())
        .collect();
    let at = |seconds: &u64| SystemTime::UNIX_EPOCH + Duration::from_secs(*seconds);
    let time = SignInTime {
        at: at(&seconds[0]),
        ends: seconds.get(1).map(at),
    };
    coded(Session::from_refresh_token(
        client,
        &client_id(),
        RefreshToken::new(stored("refresh-token")),
        &stored("subject"),
        time,
        |token| store("refresh-token", token.expose_secret()),
    ))
}

pub(crate) fn session() -> Session {
    session_of(client())
}
