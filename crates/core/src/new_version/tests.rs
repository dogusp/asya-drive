//! Asking for a newer version, against a GitHub of the test's own on this computer.
#![allow(clippy::unwrap_used, reason = "a panic is how a test fails")]

use std::{sync::Arc, time::Instant};

use asya_drive_ipc::{Backend as _, BoxFuture};
use proptest::prelude::*;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
    sync::Notify,
};

use super::*;
use crate::{Core, Environment, Machine, MicrosoftOnline, OpenBrowser, Timing};

/// Far longer than anything here takes, and far shorter than a test may.
const SOON: Duration = Duration::from_secs(20);

/// What the server does with every request.
#[derive(Clone)]
enum Says {
    /// Sends these bytes and closes.
    This(String),
    /// The same, each time only once it is told to.
    When(Arc<Notify>, String),
    /// Sends the head of an answer and then a body without an end.
    Endless,
    /// Sends the head of an answer and nothing more.
    HeadOnly,
}

/// A server on this computer, and the requests it got.
struct GitHub {
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl GitHub {
    async fn new(says: Says) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}/latest", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let got = Arc::clone(&requests);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, says.clone(), Arc::clone(&got)));
            }
        });
        Self { address, requests }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    /// Asya Drive 1.2.0, which asks this server.
    fn asker(&self) -> NewVersions {
        asker(&self.address, LIMIT)
    }

    /// Returns once `count` requests are here.
    async fn until(&self, count: usize) {
        within(async {
            while self.requests().len() < count {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }
}

async fn serve(mut stream: TcpStream, says: Says, got: Arc<Mutex<Vec<String>>>) {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read_u8().await {
            Ok(byte) => head.push(byte),
            Err(_) => return,
        }
    }
    got.lock().unwrap().push(String::from_utf8(head).unwrap());
    // The asker may be gone, which is what some tests are about.
    match says {
        Says::This(text) => {
            let _ = stream.write_all(text.as_bytes()).await;
        }
        Says::When(told, text) => {
            told.notified().await;
            let _ = stream.write_all(text.as_bytes()).await;
        }
        Says::Endless => {
            let head = "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"tag_name\": \"v9.9.9";
            let _ = stream.write_all(head.as_bytes()).await;
            while stream.write_all(&[b'9'; 16 * 1024]).await.is_ok() {}
        }
        Says::HeadOnly => {
            let head = "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{";
            let _ = stream.write_all(head.as_bytes()).await;
            // Until the asker closes.
            let _ = stream.read_u8().await;
        }
    }
    let _ = stream.shutdown().await;
}

fn asker(address: &str, limit: Duration) -> NewVersions {
    NewVersions::of(Source {
        address: address.to_owned(),
        reach: Reach::TestServer,
        own: "1.2.0",
        limit,
    })
}

async fn within<T>(work: impl Future<Output = T>) -> T {
    tokio::time::timeout(SOON, work).await.unwrap()
}

/// An answer with this status line, these headers and this body.
fn answer(status: &str, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn release(tag: &str) -> String {
    let body = format!(
        r#"{{"url": "https://evil.example/", "tag_name": "{tag}", "draft": false,
            "published_at": "2027-02-14T09:30:00Z", "assets": [{{}}]}}"#
    );
    answer("200 OK", "Content-Type: application/json\r\n", &body)
}

/// What Asya Drive 1.2.0 makes of `text`, sent as an answer to its one request.
async fn told(text: String) -> NewVersion {
    let github = GitHub::new(Says::This(text)).await;
    let told = within(github.asker().check(None)).await;
    assert_eq!(github.requests().len(), 1);
    told
}

fn is_failed(told: &NewVersion) -> bool {
    told.result == NewVersionResult::Failed
        && told.details.is_some()
        && told.version.is_none()
        && told.released_at.is_none()
        && told.retry_at.is_none()
}

#[tokio::test]
async fn the_request_says_nothing_about_the_user_or_the_version() {
    let github = GitHub::new(Says::This(release("v1.2.0"))).await;
    within(github.asker().check(Some(true))).await;
    let requests = github.requests();
    let [request] = requests.as_slice() else {
        panic!("{requests:?}");
    };
    let mut lines = request.trim_end().lines();
    assert_eq!(lines.next(), Some("GET /latest HTTP/1.1"));
    let mut headers: Vec<(String, &str)> = lines
        .map(|line| line.split_once(": ").unwrap())
        .map(|(name, value)| (name.to_lowercase(), value))
        .collect();
    headers.sort_unstable();
    let host = github.address.split('/').nth(2).unwrap();
    assert_eq!(
        headers,
        [
            ("accept".to_owned(), "application/vnd.github+json"),
            ("host".to_owned(), host),
            ("user-agent".to_owned(), "asya-drive"),
        ]
    );
}

#[test]
fn github_is_asked_about_this_project_over_https() {
    let page = asya_drive_ipc::types::RELEASES_PAGE;
    let project = page.strip_prefix("https://github.com/").unwrap();
    assert_eq!(
        LATEST,
        format!("https://api.github.com/repos/{project}/latest")
    );
    let source = NewVersions::at_github().source;
    assert_eq!(source.address, LATEST);
    assert_eq!(source.reach, Reach::HttpsOnly);
    assert_eq!(source.limit, Duration::from_secs(15));
}

#[tokio::test]
async fn versions_are_compared() {
    for (tag, result) in [
        ("v1.2.0", NewVersionResult::Newest),
        ("v1.2.1", NewVersionResult::Newer),
        ("v1.10.0", NewVersionResult::Newer),
        ("v1.1.9", NewVersionResult::Ahead),
        ("v1.2.0-rc.1", NewVersionResult::Ahead),
    ] {
        let expected = NewVersion {
            version: tag.strip_prefix('v').map(str::to_owned),
            // 2027-02-14 09:30 UTC.
            released_at: Some(1_802_597_400),
            ..NewVersion::new(result)
        };
        assert_eq!(told(release(tag)).await, expected, "{tag}");
    }
}

#[test]
fn a_development_build_comes_before_its_release() {
    let body = br#"{"tag_name": "v0.1.0"}"#;
    assert_eq!(read(body, "0.1.0-dev").result, NewVersionResult::Newer);
    assert_eq!(read(body, "0.1.0").result, NewVersionResult::Newest);
    assert_eq!(read(body, "0.2.0-dev").result, NewVersionResult::Ahead);
}

#[tokio::test]
async fn no_release_is_none() {
    let text = answer("404 Not Found", "", r#"{"message": "Not Found"}"#);
    assert_eq!(told(text).await, NewVersion::new(NewVersionResult::None));
}

#[tokio::test]
async fn too_many_questions_are_limited() {
    let reset = unix_now() + 1800;
    let headers = format!("x-ratelimit-remaining: 0\r\nx-ratelimit-reset: {reset}\r\n");
    for status in ["403 Forbidden", "429 Too Many Requests"] {
        let told = told(answer(status, &headers, "{}")).await;
        assert_eq!(told.result, NewVersionResult::Limited, "{status}");
        assert_eq!(told.retry_at, Some(reset), "{status}");
        assert_eq!(told.details, None);
    }
    let asked = unix_now();
    let told = told(answer("403 Forbidden", "Retry-After: 120\r\n", "")).await;
    assert_eq!(told.result, NewVersionResult::Limited);
    let wait = told.retry_at.unwrap() - asked;
    assert!((120..=150).contains(&wait), "{wait}");
}

#[test]
fn a_wait_is_believed_only_within_bounds() {
    const NOW: i64 = 1_800_000_000;
    let at = |status, after: Option<u64>, remaining, reset| {
        let told = refused(
            status,
            after.map(Duration::from_secs),
            remaining,
            reset,
            NOW,
        );
        (told.result, told.retry_at.map(|at| at - NOW))
    };
    let limited = NewVersionResult::Limited;
    assert_eq!(at(429, None, None, None), (limited, None));
    assert_eq!(at(429, Some(0), None, None), (limited, Some(60)));
    assert_eq!(
        at(403, Some(90), Some(0), Some(NOW + 5)),
        (limited, Some(90))
    );
    assert_eq!(
        at(403, None, Some(0), Some(NOW + 300)),
        (limited, Some(300))
    );
    assert_eq!(at(403, None, Some(0), Some(NOW + 5)), (limited, Some(60)));
    // One that is over, one too far away, and what no clock shows.
    for reset in [NOW, NOW - 1, 0, -1, NOW + 86_401, i64::MIN, i64::MAX] {
        assert_eq!(at(403, None, Some(0), Some(reset)), (limited, None));
    }
    // Refused for another reason: with questions left, or without a word about them.
    for remaining in [None, Some(59), Some(-1)] {
        let told = at(403, None, remaining, Some(NOW + 300));
        assert_eq!(told, (NewVersionResult::Failed, None));
    }
}

#[tokio::test]
async fn an_answer_that_is_none_is_a_failure() {
    for text in [
        answer("500 Internal Server Error", "", ""),
        answer("401 Unauthorized", "", "{}"),
        answer("204 No Content", "", ""),
        answer("403 Forbidden", "", "{}"),
        answer("200 OK", "", ""),
        answer("200 OK", "", "<html>"),
        answer("200 OK", "", "[]"),
        answer("200 OK", "", "{}"),
        answer("200 OK", "", r#"{"tag_name": 3}"#),
        answer("200 OK", "", r#"{"tag_name": "v1.3.0""#),
        answer(
            "200 OK",
            "",
            r#"{"tag_name": "v1.3.0", "published_at": {}}"#,
        ),
        // It ends before it should.
        "HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\n{\"tag_name\": \"v1.3.0\"}".to_owned(),
        "SSH-2.0-nobody\r\n".to_owned(),
        String::new(),
    ] {
        let told = told(text.clone()).await;
        assert!(is_failed(&told), "{text:?}: {told:?}");
    }
}

#[tokio::test]
async fn an_odd_tag_goes_nowhere() {
    for tag in [
        "",
        "v",
        "1.3.0",
        "V1.3.0",
        "vv1.3.0",
        "v1.3",
        "v1.3.0.1",
        "v1.03.0",
        "v1.3.0/../../../evil",
        "v1.3.0?x=1",
        "v1.3.0 ",
        r"v1.3.0\n",
        r"v1.3.0\u001b[2J",
        r"v1.3.0\u202e",
        "v99999999999999999999999.0.0",
        "latest",
        &format!("v1.3.0-{}", "a".repeat(100)),
    ] {
        let told = told(release(tag)).await;
        assert!(is_failed(&told), "{tag:?}: {told:?}");
        assert_eq!(
            told.details.as_deref(),
            Some("GitHub's newest release has no version for a name")
        );
    }
}

#[test]
fn an_odd_date_is_left_out() {
    for date in [
        "",
        "yesterday",
        "2027-02-30T00:00:00Z",
        "2027-02-14",
        "1969-12-31T23:59:59Z",
        "0000-01-01T00:00:00Z",
        r"2027-02-14T09:30:00Z\u001b[2J",
    ] {
        let body = format!(r#"{{"tag_name": "v1.3.0", "published_at": "{date}"}}"#);
        let told = read(body.as_bytes(), "1.2.0");
        assert_eq!(told.result, NewVersionResult::Newer, "{date:?}");
        assert_eq!(told.released_at, None, "{date:?}");
    }
    let undated = read(br#"{"tag_name": "v1.3.0", "published_at": null}"#, "1.2.0");
    assert_eq!(undated.result, NewVersionResult::Newer);
}

#[tokio::test]
async fn an_answer_that_is_too_large_is_not_read() {
    // Announced, and not.
    let large = format!("Content-Length: {}\r\n", ANSWER_MAX + 1);
    let announced = format!("HTTP/1.1 200 OK\r\n{large}\r\n{{\"tag_name\": \"v1.3.0\"");
    assert!(is_failed(&told(announced).await));
    let github = GitHub::new(Says::Endless).await;
    let told = within(github.asker().check(None)).await;
    assert!(is_failed(&told), "{told:?}");
    assert_eq!(told.details.as_deref(), Some("the answer is too large"));
}

#[tokio::test]
async fn an_answer_as_large_as_allowed_is_read() {
    let start = r#"{"tag_name": "v1.3.0", "body": ""#;
    let filler = "a".repeat(ANSWER_MAX - start.len() - 2);
    let told = told(answer("200 OK", "", &format!("{start}{filler}\"}}"))).await;
    assert_eq!(told.result, NewVersionResult::Newer);
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let elsewhere = GitHub::new(Says::This(release("v9.0.0"))).await;
    for status in [
        "301 Moved Permanently",
        "302 Found",
        "307 Temporary Redirect",
    ] {
        let to = format!("Location: {}\r\n", elsewhere.address);
        let told = told(answer(status, &to, "")).await;
        assert!(is_failed(&told), "{status}: {told:?}");
    }
    assert_eq!(elsewhere.requests(), [""; 0]);
}

#[tokio::test]
async fn nobody_waits_longer_than_the_limit() {
    let never = Says::When(Arc::default(), String::new());
    for says in [never, Says::HeadOnly] {
        let github = GitHub::new(says).await;
        let told = within(asker(&github.address, Duration::from_millis(300)).check(None)).await;
        assert!(is_failed(&told), "{told:?}");
        assert_eq!(
            told.details.as_deref(),
            Some("GitHub took too long to answer")
        );
    }
}

#[tokio::test]
async fn a_desktop_that_sees_no_network_only_names_the_failure() {
    let offline = NewVersion::new(NewVersionResult::Offline);
    // It was wrong: GitHub answers, and what it says counts.
    let github = GitHub::new(Says::This(release("v1.3.0"))).await;
    let told = within(github.asker().check(Some(false))).await;
    assert_eq!(told.result, NewVersionResult::Newer);
    let github = GitHub::new(Says::This(answer("500 Internal Server Error", "", ""))).await;
    let told = within(github.asker().check(Some(false))).await;
    assert!(is_failed(&told), "{told:?}");
    // No answer in time.
    let github = GitHub::new(Says::When(Arc::default(), String::new())).await;
    let asker_in_a_hurry = asker(&github.address, Duration::from_millis(300));
    let told = within(asker_in_a_hurry.check(Some(false))).await;
    assert_eq!(told, offline);
    assert_eq!(github.requests().len(), 1);
    // No connection.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/latest", listener.local_addr().unwrap());
    drop(listener);
    let told = within(asker(&address, LIMIT).check(Some(false))).await;
    assert_eq!(told, offline);
}

#[tokio::test]
async fn a_name_that_cannot_be_found_is_offline_unless_the_desktop_knows_better() {
    // No name server is asked for a name that cannot exist.
    let nowhere = format!("http://{}.invalid/latest", "a".repeat(64));
    let told = within(asker(&nowhere, LIMIT).check(None)).await;
    assert_eq!(told, NewVersion::new(NewVersionResult::Offline));
    let told = within(asker(&nowhere, LIMIT).check(Some(true))).await;
    assert!(is_failed(&told), "{told:?}");
}

#[tokio::test]
async fn a_server_that_is_not_there_is_no_missing_network() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/latest", listener.local_addr().unwrap());
    drop(listener);
    let told = within(asker(&address, LIMIT).check(None)).await;
    assert!(is_failed(&told), "{told:?}");
    // The address was ours; an answer that names it would name GitHub's as well.
    assert!(!told.details.unwrap().contains("/latest"));
}

/// An error in another, as the HTTP client's are.
#[derive(Debug, thiserror::Error)]
#[error("sending failed")]
struct Outer(#[source] std::io::Error);

#[test]
fn what_kept_a_request_from_leaving_is_told_apart() {
    let result = |kind: ErrorKind, connecting, online| {
        let error = Outer(std::io::Error::from(kind));
        no_answer(&error, connecting, online).result
    };
    for kind in [
        ErrorKind::NetworkUnreachable,
        ErrorKind::HostUnreachable,
        ErrorKind::NetworkDown,
    ] {
        for online in [None, Some(true)] {
            assert_eq!(result(kind, true, online), NewVersionResult::Offline);
        }
        // There was a connection.
        for online in [None, Some(false)] {
            assert_eq!(result(kind, false, online), NewVersionResult::Failed);
        }
    }
    for kind in [
        ErrorKind::ConnectionRefused,
        ErrorKind::ConnectionReset,
        ErrorKind::InvalidData,
        ErrorKind::UnexpectedEof,
        ErrorKind::TimedOut,
    ] {
        assert_eq!(result(kind, true, None), NewVersionResult::Failed);
        assert_eq!(result(kind, true, Some(false)), NewVersionResult::Offline);
    }
    // One that says nothing of the system, as a proxy's refusal.
    let told = no_answer(&std::fmt::Error, true, None);
    assert_eq!(told.result, NewVersionResult::Failed);
}

#[tokio::test]
async fn several_who_ask_get_the_answer_to_one_question() {
    let go = Arc::new(Notify::new());
    let github = GitHub::new(Says::When(Arc::clone(&go), release("v1.3.0"))).await;
    let asker = github.asker();
    let checks: Vec<_> = (0..5)
        .map(|_| {
            let asker = asker.clone();
            tokio::spawn(async move { asker.check(None).await })
        })
        .collect();
    github.until(1).await;
    // The one who began it leaves; the others still get their answer.
    let mut checks = checks.into_iter();
    checks.next().unwrap().abort();
    // Joins the question that is open.
    let late = asker.ask_or_join(None);
    go.notify_one();
    for check in checks {
        let told = within(check).await.unwrap();
        assert_eq!(told.version.as_deref(), Some("1.3.0"));
    }
    assert!(late.borrow().is_some());
    assert_eq!(github.requests().len(), 1);
    // The next one asks again: nothing is kept.
    go.notify_one();
    within(asker.check(None)).await;
    assert_eq!(github.requests().len(), 2);
}

#[tokio::test]
async fn cancelling_answers_everybody_at_once() {
    let go = Arc::new(Notify::new());
    let github = GitHub::new(Says::When(Arc::clone(&go), release("v1.3.0"))).await;
    let asker = github.asker();
    // Without a question there is nothing to end, and nothing is left over for the next.
    asker.cancel();
    let checks: Vec<_> = (0..2)
        .map(|_| {
            let asker = asker.clone();
            tokio::spawn(async move { asker.check(None).await })
        })
        .collect();
    github.until(1).await;
    let before = Instant::now();
    asker.cancel();
    // Whoever asks right after that is not told of the end of the question before.
    let next = tokio::spawn({
        let asker = asker.clone();
        async move { asker.check(None).await }
    });
    for check in checks {
        let told = within(check).await.unwrap();
        assert_eq!(told, NewVersion::new(NewVersionResult::Cancelled));
    }
    assert!(before.elapsed() < Duration::from_secs(5));
    github.until(2).await;
    // One permit may go to the connection that was given up.
    go.notify_waiters();
    go.notify_one();
    let told = within(next).await.unwrap();
    assert_eq!(told.result, NewVersionResult::Newer);
}

/// A machine where no browser opens.
struct NoBrowser;

impl OpenBrowser for NoBrowser {
    fn open<'a>(&'a self, _: &'a str) -> BoxFuture<'a, bool> {
        Box::pin(std::future::ready(false))
    }
}

/// A core over an empty folder that asks `github`.
async fn core(
    session: &crate::testing::Session,
    folder: &std::path::Path,
    github: &GitHub,
) -> Core {
    let (mut core, _events) = Core::new(Environment {
        store: session.store().await,
        browser: Arc::new(NoBrowser),
        microsoft: Arc::new(MicrosoftOnline),
        state_folder: folder.join("state"),
        machine: Machine::new(folder),
        timing: Timing::default(),
    });
    core.new_versions = github.asker();
    core
}

#[tokio::test]
async fn nothing_is_asked_until_the_user_does() {
    let session = crate::testing::Session::start();
    let folder = crate::testing::temporary_folder();
    let github = GitHub::new(Says::This(release("v1.3.0"))).await;
    let core = core(&session, folder.path(), &github).await;
    core.start().await.unwrap();
    // What a window asks for when it opens.
    core.list_accounts().await.unwrap();
    core.settings().await.unwrap();
    core.take_requested_page().await.unwrap();
    let _ = (core.install_kind(), core.released_at());
    core.cancel_new_version();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(github.requests(), Vec::<String>::new());

    let told = within(core.check_new_version()).await.unwrap();
    assert_eq!(told.version.as_deref(), Some("1.3.0"));
    assert_eq!(github.requests().len(), 1);
    core.shutdown().await;
    assert_eq!(github.requests().len(), 1);
}

#[tokio::test]
async fn asking_does_not_wait_for_the_start_and_ends_with_the_core() {
    let session = crate::testing::Session::start();
    let folder = crate::testing::temporary_folder();
    let never = Says::When(Arc::default(), String::new());
    let github = GitHub::new(never).await;
    let core = core(&session, folder.path(), &github).await;
    let asked = tokio::spawn({
        let core = core.clone();
        async move { core.check_new_version().await }
    });
    github.until(1).await;
    core.shutdown().await;
    let told = within(asked).await.unwrap().unwrap();
    assert_eq!(told.result, NewVersionResult::Cancelled);
    // A call that comes while the daemon stops sends nothing.
    let told = within(core.check_new_version()).await.unwrap();
    assert_eq!(told, NewVersion::new(NewVersionResult::Cancelled));
    assert_eq!(github.requests().len(), 1);
}

#[tokio::test]
async fn nothing_is_asked_after_the_end() {
    let github = GitHub::new(Says::This(release("v1.3.0"))).await;
    let asker = github.asker();
    asker.stop();
    // Nor by a clone, nor after a later cancel.
    asker.cancel();
    for asker in [asker.clone(), asker] {
        for online in [None, Some(true), Some(false)] {
            let told = within(asker.check(online)).await;
            assert_eq!(told, NewVersion::new(NewVersionResult::Cancelled));
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(github.requests(), Vec::<String>::new());
}

#[test]
fn a_build_that_names_no_package_is_from_source() {
    for name in [
        None,
        Some(""),
        Some("snap"),
        Some("source"),
        Some("unknown"),
    ] {
        assert_eq!(kind_of(name), InstallKind::Source, "{name:?}");
    }
    assert_eq!(kind_of(Some("deb")), InstallKind::Deb);
    assert_eq!(kind_of(Some("rpm_dnf")), InstallKind::RpmDnf);
}

#[test]
fn the_day_of_a_release_is_a_day() {
    // Noon in UTC.
    assert_eq!(day("2027-02-14"), Some(1_802_606_400));
    for text in [
        "",
        "2027-02-30",
        "2027-2-14",
        "14-02-2027",
        "2027-02-1é",
        "Unreleased",
    ] {
        assert_eq!(day(text), None, "{text:?}");
    }
}

proptest! {
    #[test]
    fn any_answer_is_read_without_panicking(body in proptest::collection::vec(any::<u8>(), 0..512)) {
        prop_assert!(is_failed(&read(&body, "1.2.0")));
    }

    #[test]
    fn only_a_version_gets_through(tag in "\\PC{0,20}|v[0-9]{1,3}\\.[0-9]{1,3}\\.[0-9a-]{1,5}", date in "\\PC{0,30}") {
        let body = serde_json::json!({ "tag_name": tag, "published_at": date }).to_string();
        let told = read(body.as_bytes(), "1.2.0");
        match &told.version {
            Some(version) => {
                prop_assert_eq!(tag.strip_prefix('v'), Some(version.as_str()));
                prop_assert!(asya_drive_ipc::types::release_page(version).is_some());
            }
            None => prop_assert!(is_failed(&told)),
        }
    }
}
