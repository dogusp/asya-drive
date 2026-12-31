//! What the engine is told of `OneDrive` and of `SharePoint` libraries, over HTTP: the only place where answers of
//! Microsoft Graph become what the engine acts on. Answers word for word come from a fake Graph (`common`), whole
//! uploads and lost answers from the small `OneDrive` that keeps its state (`fake_drive`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    unreachable_pub,
    missing_docs,
    reason = "test helpers: a panic is how a test fails, and test files are small"
)]

#[path = "../../onedrive/tests/common/mod.rs"]
mod common;
#[allow(dead_code, reason = "these tests use part of it")]
#[path = "../../onedrive/tests/fake_drive/mod.rs"]
mod fake_drive;

use std::{
    io,
    sync::{Arc, Mutex},
    time::Duration,
};

use asya_drive_engine::{
    CheckIn, Drive as _, DriveError, Known, OneDrive, Place, Refusal, Source, Upload,
    UploadProblem, UploadTo, Wrote,
};
use asya_drive_onedrive::{DriveId, Graph, QuickXorHash, SMALL_UPLOAD_MAX};
use asya_drive_state::{
    Answer, DeltaItem, ItemId, ItemKind, RemoteEntry, UnusableItem, UnusableReason,
};
use common::{Account, FakeMicrosoft, OTHER_WORK_USER, WORK_USER, fixture, json as answer};
use fake_drive::{Answer as Reply, FakeDrive, Fault, ROOT, SENT_TOKEN, State, WORK_DRIVE};
use serde_json::{Value, json};
use wiremock::{Mock, Request, ResponseTemplate};

/// The library of `drive-library.json`.
const LIBRARY: &str = "b!LiBrArY0000000000000000000000000000000000000000000000000000000001";
const ITEM: &str = "01FAKEITEM0000000000000000000001";
const FOLDER: &str = "01FAKEFOLDER00000000000000000001";
/// What an answer may quote and no text for the user may hold.
const ADDRESS: &str = "https://contoso.sharepoint.com/up/1?tempauth=v1.SECRET";
/// A wait that is the engine's to schedule.
const LONG: Duration = Duration::from_secs(120);

/// What Graph can be asked of the library and the one item in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Asked {
    Library,
    Root,
    Item,
    Publication,
    CheckIn,
}

/// `None` for a request these tests do not expect.
fn asked(request: &Request) -> Option<Asked> {
    let below = request.url.path().strip_prefix("/v1.0/drives/")?;
    let below = below.strip_prefix(LIBRARY)?;
    let is_publication = (request.url.query()).is_some_and(|query| query.contains("publication"));
    let in_item = below
        .strip_prefix("/items/")
        .and_then(|rest| rest.strip_prefix(ITEM));
    match (request.method.as_str(), below, in_item) {
        ("GET", "", _) => Some(Asked::Library),
        ("GET", "/root", _) => Some(Asked::Root),
        ("GET", _, Some("")) if is_publication => Some(Asked::Publication),
        ("GET", _, Some("")) => Some(Asked::Item),
        ("POST", _, Some("/checkin")) => Some(Asked::CheckIn),
        _ => None,
    }
}

/// A Graph that gives these answers, to each question its own, one after the other and the last one again and again.
struct Told {
    fake: FakeMicrosoft,
    graph: Graph,
}

impl Told {
    async fn new(script: Vec<(Asked, Vec<ResponseTemplate>)>) -> Self {
        let fake = FakeMicrosoft::start().await;
        let (session, _) = fake.signed_in_session(Account::Work).await;
        for (question, answers) in script {
            let count = answers.len();
            for (number, answer) in answers.into_iter().enumerate() {
                let mock = Mock::given(move |request: &Request| asked(request) == Some(question))
                    .respond_with(answer);
                let mock = if number + 1 < count {
                    mock.up_to_n_times(1)
                } else {
                    mock
                };
                mock.mount(&fake.server).await;
            }
        }
        Self {
            fake,
            graph: Graph::new(session),
        }
    }

    /// The drive as the account's own at work.
    fn own(&self) -> OneDrive {
        OneDrive::new(self.graph.clone(), DriveId::new(LIBRARY).unwrap()).in_library(true)
    }

    fn site(&self) -> OneDrive {
        self.own().of_a_site()
    }

    /// Everything Graph was asked, in its order.
    async fn asked(&self) -> Vec<Asked> {
        let received = self.fake.server.received_requests().await.unwrap();
        (received.iter())
            .filter(|request| request.url.path().starts_with("/v1.0/"))
            .map(|request| asked(request).expect("a request nobody expects"))
            .collect()
    }
}

fn graph_error(status: u16, code: &str) -> ResponseTemplate {
    said(status, code, &format!("a message about {ADDRESS}"))
}

fn said(status: u16, code: &str, message: &str) -> ResponseTemplate {
    let body = json!({ "error": { "code": code, "message": message } });
    answer(status, &body.to_string())
}

fn wait(status: u16) -> ResponseTemplate {
    graph_error(status, "activityLimitReached").insert_header("Retry-After", "120")
}

fn not_found() -> ResponseTemplate {
    answer(404, &fixture("graph-error-404-item.json"))
}

fn forbidden() -> ResponseTemplate {
    answer(403, &fixture("graph-error-403.json"))
}

fn page_of_a_proxy() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw("<html>Sign in</html>", "text/html")
}

fn no_secret_in(text: &str) {
    for secret in ["http", "tempauth", "SECRET", "sharepoint.com", "fake-"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}

/// `result`, with the words of a failure looked through and left out.
fn plain<T>(result: Result<T, DriveError>) -> Result<T, DriveError> {
    result.map_err(|error| match error {
        DriveError::Failed(what) => {
            no_secret_in(&what);
            DriveError::Failed(String::new())
        }
        error => error,
    })
}

/// A failure that says nothing of what was asked for.
fn failed<T>() -> Result<T, DriveError> {
    Err(DriveError::Failed(String::new()))
}

fn id(id: &str) -> ItemId {
    ItemId::new(id).unwrap()
}

/// Every request from now on breaks: also what the client itself tries again.
fn cut_off(fake: &FakeDrive) {
    let faults = std::iter::repeat_n(Fault::LostBefore, 16);
    fake.state().faults = faults.collect();
}

async fn at_work() -> FakeDrive {
    FakeDrive::start_as(WORK_DRIVE, Account::Work, false).await
}

fn drive_of(fake: &FakeDrive, is_a_sites: bool) -> OneDrive {
    let drive = OneDrive::new(fake.graph.clone(), DriveId::new(WORK_DRIVE).unwrap());
    if is_a_sites {
        drive.of_a_site()
    } else {
        drive.in_library(true)
    }
}

/// While it is not said to be open, nothing that is missing in it counts as deleted.
#[tokio::test]
async fn a_library_is_open_only_when_graph_shows_it() {
    let library = fixture("drive-library.json");
    let another = library.replace(LIBRARY, "b!another");
    assert_ne!(library, another);
    let of_kind = |kind: Option<Value>| {
        let mut drive = json!({ "id": LIBRARY });
        if let Some(kind) = kind {
            drive["driveType"] = kind;
        }
        drive.to_string()
    };
    let personal = of_kind(Some(json!("business")));
    for (case, answer, expected) in [
        ("there", answer(200, &library), Ok(())),
        ("forbidden", forbidden(), Err(DriveError::LibraryClosed)),
        ("missing", not_found(), Err(DriveError::LibraryNotFound)),
        (
            "missing without a word",
            ResponseTemplate::new(404),
            Err(DriveError::LibraryNotFound),
        ),
        (
            "no library any more",
            answer(200, &personal),
            Err(DriveError::LibraryNotFound),
        ),
        (
            "forbidden with another code",
            graph_error(403, "notAllowed"),
            Err(DriveError::LibraryClosed),
        ),
        // Only what is understood says that it is none any more: this ends the round and stops nothing.
        ("nothing of a drive", answer(200, "{}"), failed()),
        ("no kind", answer(200, &of_kind(None)), failed()),
        ("a number", answer(200, &of_kind(Some(json!(7)))), failed()),
        (
            "a kind of later",
            answer(200, &of_kind(Some(json!("somethingNew")))),
            failed(),
        ),
        (
            "somebody else's",
            answer(200, r#"{"id":"b!another","driveType":"business"}"#),
            failed(),
        ),
        (
            "a limit as a 403",
            graph_error(403, "activityLimitReached"),
            failed(),
        ),
        (
            "too many requests",
            wait(429),
            Err(DriveError::Throttled(Some(LONG))),
        ),
        (
            "not available",
            wait(503),
            Err(DriveError::Throttled(Some(LONG))),
        ),
        ("500", graph_error(500, "generalException"), failed()),
        ("502", ResponseTemplate::new(502), failed()),
        ("504", ResponseTemplate::new(504), failed()),
        ("a page", page_of_a_proxy(), failed()),
        ("cut", answer(200, &library[..library.len() / 2]), failed()),
        ("another library", answer(200, &another), failed()),
    ] {
        let told = Told::new(vec![(Asked::Library, vec![answer])]).await;
        assert_eq!(plain(told.site().reach().await), expected, "{case}");
        let asked = told.asked().await;
        assert!(asked.iter().all(|one| *one == Asked::Library), "{case}");
    }
}

#[tokio::test]
async fn without_a_connection_nothing_is_said_of_a_library_or_a_file() {
    let fake = at_work().await;
    fake.state().add("F!1", ROOT, "plan.docx", Some(b"one"));
    let (drive, file) = (drive_of(&fake, true), id("F!1"));
    cut_off(&fake);
    assert_eq!(drive.reach().await, Err(DriveError::Offline));
    cut_off(&fake);
    assert_eq!(drive.ask(&file).await, Err(DriveError::Offline));
    cut_off(&fake);
    assert_eq!(drive.is_checked_out(&file).await, Err(DriveError::Offline));
    cut_off(&fake);
    assert_eq!(drive.check_in(&file).await, Err(DriveError::Offline));
    let state = fake.state();
    assert!(state.seen.iter().all(|seen| seen.method == "GET"));
}

fn item_in(drive: &str) -> Value {
    json!({
        "id": ITEM,
        "name": "Plan.docx",
        "size": 4,
        "eTag": "\"e,3\"",
        "cTag": "\"c,2\"",
        "fileSystemInfo": { "lastModifiedDateTime": "2026-12-01T09:29:58Z" },
        "parentReference": { "driveId": drive, "id": FOLDER },
        "file": { "hashes": { "quickXorHash": QuickXorHash::of(b"plan").to_string() } },
    })
}

fn item_there() -> ResponseTemplate {
    answer(200, &item_in(LIBRARY).to_string())
}

fn the_item() -> Answer {
    Answer::Item(DeltaItem::Present(RemoteEntry {
        id: id(ITEM),
        parent: Some(id(FOLDER)),
        also_in: Vec::new(),
        name: "Plan.docx".to_owned(),
        kind: ItemKind::File,
        size: Some(4),
        hash: Some(QuickXorHash::of(b"plan").to_string()),
        etag: Some("\"e,3\"".to_owned()),
        ctag: Some("\"c,2\"".to_owned()),
        modified_ms: Some(1_796_117_398_000),
    }))
}

fn no_access() -> Result<Answer, DriveError> {
    Err(DriveError::NoAccess("accessDenied".to_owned()))
}

/// What the engine hears of the item from a site's library, and from the account's own drive, where a `403` is a failure
/// like any other, as before there were libraries.
async fn ask_both(
    case: &str,
    script: impl Fn() -> Vec<(Asked, Vec<ResponseTemplate>)>,
    at_site: Result<Answer, DriveError>,
) {
    let told = Told::new(script()).await;
    let heard = plain(told.site().ask(&id(ITEM)).await);
    assert_eq!(heard, at_site, "{case}");
    let own = Told::new(script()).await;
    let expected = match at_site {
        Err(DriveError::NoAccess(_)) => failed(),
        same => same,
    };
    let heard = plain(own.own().ask(&id(ITEM)).await);
    assert_eq!(heard, expected, "{case}, the account's own");
    assert_eq!(told.asked().await, own.asked().await, "{case}");
}

#[tokio::test]
async fn an_item_that_is_kept_from_the_account_is_not_deleted() {
    let mut deleted = item_in(LIBRARY);
    deleted["deleted"] = json!({ "state": "deleted" });
    let mut another = item_in(LIBRARY);
    another["id"] = json!("01FAKEITEM0000000000000000000002");
    let elsewhere = item_in("b!another");
    let unusable = Answer::Item(DeltaItem::Unusable(UnusableItem {
        id: id(ITEM),
        reason: UnusableReason::OtherDrive,
        name: Some("Plan.docx".to_owned()),
        parent: None,
    }));
    for (case, answer, expected) in [
        ("there", item_there(), Ok(the_item())),
        ("forbidden", forbidden(), no_access()),
        (
            "forbidden in other words",
            graph_error(403, "notAllowed"),
            Err(DriveError::NoAccess("notAllowed".to_owned())),
        ),
        (
            "forbidden without a word",
            ResponseTemplate::new(403),
            Err(DriveError::NoAccess("http_403".to_owned())),
        ),
        (
            "in the recycle bin",
            answer(200, &deleted.to_string()),
            Ok(Answer::NotFound),
        ),
        (
            "of another drive",
            answer(200, &elsewhere.to_string()),
            Ok(unusable),
        ),
        ("another item", answer(200, &another.to_string()), failed()),
        ("404 in no words", ResponseTemplate::new(404), failed()),
        (
            "404 for another reason",
            graph_error(404, "ResourceNotFound"),
            failed(),
        ),
        ("410", graph_error(410, "itemNotFound"), failed()),
        ("500", graph_error(500, "generalException"), failed()),
        (
            "too many requests",
            wait(429),
            Err(DriveError::Throttled(Some(LONG))),
        ),
        (
            "not available",
            wait(503),
            Err(DriveError::Throttled(Some(LONG))),
        ),
        ("a page", page_of_a_proxy(), failed()),
        ("nothing", answer(200, "{}"), failed()),
    ] {
        let script = || vec![(Asked::Item, vec![answer.clone()])];
        ask_both(case, script, expected).await;
    }
}

/// `404` for the item is proof only with the drive's root in between.
#[tokio::test]
async fn an_item_is_gone_only_while_the_librarys_root_answers() {
    let root = json!({
        "id": "01FAKEROOT",
        "name": "root",
        "parentReference": { "driveId": LIBRARY },
        "folder": { "childCount": 1 },
        "root": {},
    });
    let root = || answer(200, &root.to_string());
    for (case, root, again, expected) in [
        ("gone", root(), not_found(), Ok(Answer::NotFound)),
        ("back again", root(), item_there(), Ok(the_item())),
        (
            "forbidden the second time",
            root(),
            forbidden(),
            no_access(),
        ),
        (
            "failed the second time",
            root(),
            graph_error(500, "generalException"),
            failed(),
        ),
        ("the drive is gone", not_found(), not_found(), failed()),
        (
            "the drive is forbidden",
            forbidden(),
            not_found(),
            no_access(),
        ),
        (
            "the drive fails",
            graph_error(500, "generalException"),
            not_found(),
            failed(),
        ),
        (
            "the drive asks to wait",
            wait(429),
            not_found(),
            Err(DriveError::Throttled(Some(LONG))),
        ),
        (
            "a page for a root",
            page_of_a_proxy(),
            not_found(),
            failed(),
        ),
        ("a root that is none", item_there(), not_found(), failed()),
    ] {
        let script = || {
            vec![
                (Asked::Item, vec![not_found(), again.clone()]),
                (Asked::Root, vec![root.clone()]),
            ]
        };
        ask_both(case, script, expected).await;
    }
}

fn published(publication: &Value) -> ResponseTemplate {
    let body = json!({ "id": ITEM, "publication": publication });
    answer(200, &body.to_string())
}

/// Checked out to `user`.
fn out_to(user: &str) -> Value {
    json!({ "level": "checkout", "checkedOutBy": { "user": { "id": user, "displayName": "Alex Doe" } } })
}

/// A file counts as seen by others only when the answer says "published".
#[tokio::test]
async fn only_a_published_file_is_not_checked_out() {
    let silent = json!({ "id": ITEM }).to_string();
    let another = json!({ "id": "01OTHER", "publication": { "level": "published" } }).to_string();
    for (case, answer, expected) in [
        (
            "published",
            published(&json!({ "level": "published", "versionId": "1.0" })),
            Ok(Some(false)),
        ),
        ("out", published(&out_to(WORK_USER)), Ok(Some(true))),
        (
            "out to another",
            published(&out_to(OTHER_WORK_USER)),
            Ok(Some(true)),
        ),
        (
            "a level of later",
            published(&json!({ "level": "awaitingApproval" })),
            Ok(None),
        ),
        ("no level", published(&json!({})), Ok(None)),
        (
            "a level that is a number",
            published(&json!({ "level": 1 })),
            Ok(None),
        ),
        ("null", published(&Value::Null), Ok(None)),
        ("no word of it", answer(200, &silent), Ok(None)),
        ("no object", published(&json!("published")), failed()),
        ("another file", answer(200, &another), failed()),
        ("a page", page_of_a_proxy(), failed()),
        ("403", forbidden(), failed()),
        ("404", not_found(), failed()),
        ("500", graph_error(500, "generalException"), failed()),
        ("503", wait(503), Err(DriveError::Throttled(Some(LONG)))),
        ("429", wait(429), Err(DriveError::Throttled(Some(LONG)))),
    ] {
        let told = Told::new(vec![(Asked::Publication, vec![answer])]).await;
        let heard = plain(told.site().is_checked_out(&id(ITEM)).await);
        assert_eq!(heard, expected, "{case}");
        let asked = told.asked().await;
        assert!(asked.iter().all(|one| *one == Asked::Publication), "{case}");
    }
}

#[tokio::test]
async fn a_check_in_that_is_refused_keeps_what_was_said() {
    const DETAILS: &str = "You must fill out all required properties before checking in this file.";
    const RIGHTS: &str = "You do not have the permission to do this.";
    let refused = |what: &str| Ok(CheckIn::Refused(Some(what.to_owned())));
    for (case, answer, expected) in [
        ("done", ResponseTemplate::new(204), Ok(CheckIn::Done)),
        (
            "details are required",
            said(400, "invalidRequest", DETAILS),
            refused(DETAILS),
        ),
        (
            "not permitted",
            said(403, "accessDenied", RIGHTS),
            refused(RIGHTS),
        ),
        (
            "not permitted, without a word",
            said(403, "accessDenied", ""),
            refused("accessDenied"),
        ),
        (
            "open somewhere",
            graph_error(423, "resourceLocked"),
            Ok(CheckIn::Refused(None)),
        ),
        (
            "too many requests",
            wait(429),
            Err(DriveError::Throttled(Some(LONG))),
        ),
        ("500", graph_error(500, "generalException"), failed()),
    ] {
        let told = Told::new(vec![
            (Asked::Publication, vec![published(&out_to(WORK_USER))]),
            (Asked::CheckIn, vec![answer]),
        ])
        .await;
        let heard = plain(told.site().check_in(&id(ITEM)).await);
        assert_eq!(heard, expected, "{case}");
        let asked = told.asked().await;
        assert_eq!(asked[..2], [Asked::Publication, Asked::CheckIn], "{case}");
        // Never a second time by itself.
        let sent = asked.iter().filter(|one| **one == Asked::CheckIn);
        assert_eq!(sent.count(), 1, "{case}");
    }
}

#[tokio::test]
async fn a_file_that_needs_no_check_in_or_may_have_none_is_left_alone() {
    let is_in = || published(&json!({ "level": "published" }));
    let alone = [Asked::Publication];
    for (case, look, expected) in [
        ("published", is_in(), Ok(CheckIn::Done)),
        (
            "somebody else's",
            published(&out_to(OTHER_WORK_USER)),
            Ok(CheckIn::Refused(None)),
        ),
        ("forbidden", forbidden(), failed()),
    ] {
        let told = Told::new(vec![(Asked::Publication, vec![look])]).await;
        let heard = plain(told.site().check_in(&id(ITEM)).await);
        assert_eq!(heard, expected, "{case}");
        assert_eq!(told.asked().await, alone, "{case}");
    }
    // Refused, as somebody was faster.
    let told = Told::new(vec![
        (
            Asked::Publication,
            vec![published(&out_to(WORK_USER)), is_in()],
        ),
        (Asked::CheckIn, vec![graph_error(400, "invalidRequest")]),
    ])
    .await;
    assert_eq!(told.site().check_in(&id(ITEM)).await, Ok(CheckIn::Done));
}

/// The file is gone when that is proven, and not because the check-in found nothing.
#[tokio::test]
async fn a_check_in_of_a_file_that_is_gone_says_so_only_with_proof() {
    let root = json!({ "id": "01FAKEROOT", "name": "root", "folder": {}, "root": {} }).to_string();
    let out = || published(&out_to(WORK_USER));
    for (case, look, item, root, expected) in [
        (
            "gone before",
            not_found(),
            not_found(),
            answer(200, &root),
            Ok(CheckIn::Gone),
        ),
        (
            "gone meanwhile",
            out(),
            not_found(),
            answer(200, &root),
            Ok(CheckIn::Gone),
        ),
        ("there", out(), item_there(), answer(200, &root), failed()),
        (
            "the library is gone",
            not_found(),
            not_found(),
            not_found(),
            failed(),
        ),
        (
            "the library is closed",
            not_found(),
            not_found(),
            forbidden(),
            failed(),
        ),
    ] {
        let told = Told::new(vec![
            (Asked::Publication, vec![look]),
            (Asked::CheckIn, vec![not_found()]),
            (Asked::Item, vec![item]),
            (Asked::Root, vec![root]),
        ])
        .await;
        let heard = plain(told.site().check_in(&id(ITEM)).await);
        assert_eq!(heard, expected, "{case}");
    }
}

/// Whatever answer is lost: the file is looked at, and the same call again ends well.
#[tokio::test]
async fn a_check_in_without_an_answer_is_looked_for() {
    let lost = [Fault::LostBefore; 8];
    for (case, faults, first) in [
        ("answered", vec![], Ok(CheckIn::Done)),
        (
            "done, and the answer lost",
            vec![Fault::Fine, Fault::LostAfter],
            Ok(CheckIn::Done),
        ),
        (
            "done, and a gateway gave up",
            vec![Fault::Fine, Fault::FailedAfter(504)],
            Ok(CheckIn::Done),
        ),
        (
            "never arrived",
            vec![Fault::Fine, Fault::LostBefore],
            Err(DriveError::Offline),
        ),
        (
            "a gateway alone",
            vec![Fault::Fine, Fault::Refuse(504)],
            failed(),
        ),
        (
            "done, and no connection since",
            [&[Fault::Fine, Fault::LostAfter][..], &lost[..]].concat(),
            Err(DriveError::Offline),
        ),
    ] {
        let fake = at_work().await;
        {
            let mut state = fake.state();
            state.add("F!1", ROOT, "plan.docx", Some(b"one"));
            let out = out_to(WORK_USER);
            state.publications.insert("F!1".to_owned(), out);
            state.faults = faults.into();
        }
        let drive = drive_of(&fake, true);
        let heard = plain(drive.check_in(&id("F!1")).await);
        assert_eq!(heard, first, "{case}");
        let sent = {
            let mut state = fake.state();
            state.faults.clear();
            let sent = state.seen.iter();
            sent.filter(|seen| seen.path.ends_with("/checkin")).count()
        };
        assert_eq!(sent, 1, "{case}");
        let again = drive.check_in(&id("F!1")).await;
        assert_eq!(again, Ok(CheckIn::Done), "{case}");
        let level = fake.state().publications["F!1"]["level"].clone();
        assert_eq!(level, "published", "{case}");
    }
}

/// A file here.
struct Bytes(&'static [u8]);

impl Source for Bytes {
    fn read_exact_at(&self, buffer: &mut [u8], offset: u64) -> io::Result<()> {
        let rest = usize::try_from(offset)
            .ok()
            .and_then(|offset| self.0.get(offset..))
            .and_then(|rest| rest.get(..buffer.len()))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        buffer.copy_from_slice(rest);
        Ok(())
    }
}

/// A file too large for a single request. Nothing here gets as far as its end.
struct Zeros;

impl Source for Zeros {
    fn read_exact_at(&self, buffer: &mut [u8], _: u64) -> io::Result<()> {
        buffer.fill(0);
        Ok(())
    }
}

/// What was to be kept of an upload, in its order.
type KeptTexts = Mutex<Vec<Option<String>>>;

fn upload(to: UploadTo, content: &[u8]) -> Upload {
    Upload {
        to,
        size: content.len() as u64,
        hash: QuickXorHash::of(content).to_string(),
        modified_ms: Some(1_700_000_000_000),
    }
}

fn new_file(name: &str) -> UploadTo {
    UploadTo::New {
        place: Place {
            folder: id(ROOT),
            name: name.to_owned(),
        },
        id: None,
    }
}

fn new_version(state: &State, file: &str) -> UploadTo {
    let item = &state.items[file];
    let content = item.content.as_ref().unwrap();
    UploadTo::Replace(Known {
        id: id(file),
        kind: Some(ItemKind::File),
        parent: Some(id(&item.parent)),
        also_in: Vec::new(),
        name: Some(item.name.clone()),
        etag: Some(state.etag(file)),
        ctag: Some(state.ctag(file)),
        size: Some(content.len() as u64),
        hash: Some(QuickXorHash::of(content).to_string()),
        modified_ms: None,
    })
}

async fn send<S: Source>(
    drive: &OneDrive,
    upload: &Upload,
    source: S,
    kept: &KeptTexts,
) -> Result<Wrote, DriveError> {
    let keep = |text: Option<&str>| kept.lock().unwrap().push(text.map(str::to_owned));
    let source = Arc::new(source);
    drive.upload(upload, None, &source, &keep, &|_| {}).await
}

/// How an upload ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Done,
    Altered,
    Out { is_altered: bool },
}

fn end_of(wrote: Wrote) -> (End, Box<RemoteEntry>) {
    match wrote {
        Wrote::Done(entry) => (End::Done, entry),
        Wrote::Altered(entry) => (End::Altered, entry),
        Wrote::CheckedOut { entry, is_altered } => (End::Out { is_altered }, entry),
        Wrote::Refused(why) => panic!("{why:?}"),
    }
}

/// An upload to a drive that behaves so.
struct Case {
    name: &'static str,
    is_new: bool,
    behaves: fn(&mut State),
    at_site: End,
    own: End,
}

const CASES: &[Case] = &[
    Case {
        name: "a new file, checked out",
        is_new: true,
        behaves: |state| state.checks_out_new = true,
        at_site: End::Out { is_altered: false },
        own: End::Done,
    },
    Case {
        name: "a new file, checked out and changed by the library",
        is_new: true,
        behaves: |state| (state.checks_out_new, state.alters) = (true, true),
        at_site: End::Out { is_altered: true },
        own: End::Altered,
    },
    Case {
        name: "a new file, checked out, in an answer without parent and hash",
        is_new: true,
        behaves: |state| (state.checks_out_new, state.terse_uploads) = (true, true),
        at_site: End::Out { is_altered: false },
        own: End::Done,
    },
    Case {
        name: "a new file, checked out, and the answer does not say it",
        is_new: true,
        behaves: |state| (state.checks_out_new, state.tells_publication) = (true, false),
        at_site: End::Done,
        own: End::Done,
    },
    Case {
        name: "a new file, and nothing to say of it",
        is_new: true,
        behaves: |_| {},
        at_site: End::Done,
        own: End::Done,
    },
    Case {
        name: "a new version, checked out",
        is_new: false,
        behaves: |state| level(state, "checkout"),
        at_site: End::Out { is_altered: false },
        own: End::Done,
    },
    Case {
        name: "a new version, published",
        is_new: false,
        behaves: |state| level(state, "published"),
        at_site: End::Done,
        own: End::Done,
    },
    Case {
        name: "a new version, of a level of later",
        is_new: false,
        behaves: |state| level(state, "awaitingApproval"),
        at_site: End::Done,
        own: End::Done,
    },
    Case {
        name: "a new version, and nothing to say of it",
        is_new: false,
        behaves: |_| {},
        at_site: End::Done,
        own: End::Done,
    },
];

fn level(state: &mut State, level: &str) {
    let said = json!({ "level": level });
    state.publications.insert("F!1".to_owned(), said);
}

/// Method, path and query of every request.
type Requests = Vec<(String, String, String)>;

/// Uploads as `case` has it, in a session or, where none opens, in one request.
async fn run(case: &Case, in_one_request: bool, is_a_sites: bool) -> (End, Requests) {
    let fake = at_work().await;
    let to = {
        let mut state = fake.state();
        state.closed_sessions = in_one_request;
        state.tells_publication = true;
        let to = if case.is_new {
            new_file("plan.docx")
        } else {
            state.add("F!1", ROOT, "plan.docx", Some(b"one"));
            new_version(&state, "F!1")
        };
        (case.behaves)(&mut state);
        to
    };
    let drive = drive_of(&fake, is_a_sites);
    let upload = upload(to, b"two");
    let wrote = send(&drive, &upload, Bytes(b"two"), &KeptTexts::default()).await;
    let (end, entry) = end_of(wrote.unwrap());
    let state = fake.state();
    let there = state.find(ROOT, "plan.docx").unwrap();
    assert_eq!(entry.id.as_str(), there, "{}", case.name);
    assert_eq!(entry.etag, Some(state.etag(&there)), "{}", case.name);
    let requests = (state.seen.iter())
        .map(|seen| (seen.method.clone(), seen.path.clone(), seen.query.clone()))
        .collect();
    (end, requests)
}

/// Only a site's library makes anything of "checked out", and neither drive asks for it here: the engine does, of a
/// library alone.
#[tokio::test]
async fn an_upload_says_whether_it_left_the_file_checked_out() {
    for case in CASES {
        for in_one_request in [false, true] {
            let (at_site, asked) = run(case, in_one_request, true).await;
            let what = format!("{}, in one request: {in_one_request}", case.name);
            assert_eq!(at_site, case.at_site, "{what}");
            let (own, asked_of_own) = run(case, in_one_request, false).await;
            assert_eq!(own, case.own, "{what}");
            assert_eq!(asked, asked_of_own, "{what}");
            let is_single = |(_, path, _): &(String, String, String)| path.ends_with("content");
            assert_eq!(asked.iter().any(is_single), in_one_request, "{what}");
            for (_, path, query) in &asked {
                assert!(!query.contains("publication"), "{what}");
                assert!(!path.ends_with("/checkin"), "{what}");
            }
        }
    }
}

/// Word for word the requests of before there were libraries.
#[tokio::test]
async fn an_upload_to_the_accounts_own_drive_sends_what_it_always_did() {
    for (is_new, expected) in [
        (
            true,
            &[
                ("POST", "/items/R!1:/plan.docx:/createUploadSession"),
                ("PUT", "/up/"),
            ][..],
        ),
        (
            false,
            &[
                ("POST", "/items/F!1/createUploadSession"),
                ("GET", "/items/F!1"),
                ("PUT", "/up/"),
                ("GET", "/items/F!1"),
                ("POST", "/up/"),
            ][..],
        ),
    ] {
        let case = Case {
            name: "nothing special",
            is_new,
            behaves: |_| {},
            at_site: End::Done,
            own: End::Done,
        };
        let (_, requests) = run(&case, false, false).await;
        let drive = format!("/v1.0/drives/{WORK_DRIVE}");
        let short: Vec<(&str, &str)> = (requests.iter())
            .map(|(method, path, _)| {
                let path = match path.strip_prefix(&drive) {
                    Some(below) => below,
                    // What follows is the session's secret.
                    None => &path[..4],
                };
                (method.as_str(), path)
            })
            .collect();
        assert_eq!(short, expected);
    }
}

/// A refusal of the sign-in that quotes what nobody may read.
fn sign_in_says(code: &str, number: u32) -> Reply {
    let body = json!({
        "error": code,
        "error_description": format!("AADSTS{number}: {SENT_TOKEN} does not open {ADDRESS}"),
        "error_codes": [number],
    });
    (400, body)
}

/// Uploads a file of more than 250 MB to a drive whose upload addresses need a token of `SharePoint`'s.
async fn send_large(
    refusal: Option<Reply>,
    faults: Vec<Fault>,
    is_a_sites: bool,
) -> Result<Wrote, DriveError> {
    let fake = FakeDrive::start_sharepoint().await;
    {
        let mut state = fake.state();
        state.sharepoint_refusals.extend(refusal);
        state.faults = faults.into();
    }
    let mut upload = upload(new_file("large.iso"), b"");
    upload.size = SMALL_UPLOAD_MAX + 1;
    let kept = KeptTexts::default();
    let end = send(&drive_of(&fake, is_a_sites), &upload, Zeros, &kept).await;
    // The session stays: it can go on once the permission is there.
    let kept = kept.into_inner().unwrap();
    let last = kept.last().unwrap().as_deref().unwrap();
    let last: Value = serde_json::from_str(last).unwrap();
    let address = last["address"].as_str().unwrap();
    assert!(address.contains("SECRET"));
    let printed = format!("{end:?}");
    assert!(!printed.contains(address), "{printed}");
    no_secret_in(&printed);
    end
}

#[tokio::test]
async fn a_large_file_says_what_its_permission_lacks_and_shows_no_secret() {
    use UploadProblem::{AdminApproval, Blocked, NotAgreed, NotRegistered};
    let takes_no_token = || vec![Fault::Fine, Fault::Refuse(401), Fault::Refuse(401)];
    let says_no = || vec![Fault::Fine, Fault::RefuseAs(403, "accessDenied")];
    let cases = [
        (
            Some(sign_in_says("invalid_grant", 65001)),
            vec![],
            NotAgreed,
        ),
        (Some(sign_in_says("consent_required", 1)), vec![], NotAgreed),
        (
            Some(sign_in_says("interaction_required", 50076)),
            vec![],
            NotAgreed,
        ),
        (
            Some(sign_in_says("invalid_grant", 90094)),
            vec![],
            AdminApproval,
        ),
        (
            Some(sign_in_says("invalid_resource", 650_057)),
            vec![],
            NotRegistered,
        ),
        (
            Some(sign_in_says("invalid_scope", 70011)),
            vec![],
            NotRegistered,
        ),
        (
            Some(sign_in_says("invalid_resource", 500_011)),
            vec![],
            Blocked,
        ),
        (Some(sign_in_says("invalid_grant", 53003)), vec![], Blocked),
        // Codes nobody knows yet: the word that comes with them decides.
        (
            Some(sign_in_says("invalid_grant", 999_999)),
            vec![],
            NotAgreed,
        ),
        (
            Some(sign_in_says("a_word_of_later", 999_999)),
            vec![],
            Blocked,
        ),
        // SharePoint's own answers to a token it was given.
        (None, takes_no_token(), Blocked),
        (None, says_no(), Blocked),
    ];
    for (number, (refusal, faults, expected)) in cases.into_iter().enumerate() {
        for is_a_sites in [true, false] {
            let end = send_large(refusal.clone(), faults.clone(), is_a_sites).await;
            let Ok(Wrote::Refused(Refusal::UploadPermission { problem, text })) = end else {
                panic!("{number}: {end:?}");
            };
            assert_eq!(problem, expected, "{number}");
            assert!(problem.code().is_some(), "{number}");
            assert!(text.contains("250 MB"), "{number}: {text}");
        }
    }
}

/// What passes by itself, or is about the drive, is no matter of a permission.
#[tokio::test]
async fn a_large_file_that_fails_for_another_reason_asks_for_no_permission() {
    let busy = Some(sign_in_says("temporarily_unavailable", 90033));
    let end = send_large(busy, Vec::new(), true).await;
    assert_eq!(plain(end), failed());
    let full = vec![Fault::Fine, Fault::RefuseAs(403, "quotaLimitReached")];
    let end = send_large(None, full, true).await;
    assert_eq!(end, Ok(Wrote::Refused(Refusal::QuotaFull)));
}

/// Up to 250 MB there is another way, and it says as well that the library checked the file out.
#[tokio::test]
async fn a_smaller_file_goes_without_the_permission() {
    let fake = FakeDrive::start_sharepoint().await;
    {
        let mut state = fake.state();
        let refusal = Some(sign_in_says("invalid_grant", 65001));
        state.sharepoint_refusals.extend(refusal);
        state.checks_out_new = true;
        state.tells_publication = true;
    }
    let kept = KeptTexts::default();
    let upload = upload(new_file("plan.docx"), b"two");
    let end = send(&drive_of(&fake, true), &upload, Bytes(b"two"), &kept).await;
    let (end, entry) = end_of(end.unwrap());
    assert_eq!(end, End::Out { is_altered: false });
    let state = fake.state();
    let there = &state.items[entry.id.as_str()];
    assert_eq!(there.content.as_deref(), Some(&b"two"[..]));
    // The session is over, and its address is not kept.
    assert_eq!(kept.into_inner().unwrap().last(), Some(&None));
}
