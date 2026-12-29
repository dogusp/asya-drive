//! Uploads to `SharePoint` addresses that need an access token of their own, against a fake
//! `SharePoint` next to the fake drive (`fake_drive`), which answers `401` to everything without the
//! right one, and to a token where none belongs.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    dead_code,
    unreachable_pub,
    missing_docs,
    reason = "test helpers: a panic is how a test fails, and not every helper is used here"
)]

mod common;
mod fake_drive;

use std::io;
use std::sync::Arc;
use std::time::Duration;

use asya_drive_onedrive::{
    BUILTIN_CLIENT_ID, Cancelled, Destination, DriveId, Error, FileContent, ItemAnswer, ItemId,
    ItemName, KnownVersion, QuickXorHash, SMALL_UPLOAD_MAX, Upload, UploadEnd, UploadProblem,
    UploadRecord, UploadSession, UploadSource, UploadStart, UploadTo, UploadUrl, WriteRefusal,
    Written,
};
use common::{Account, token_fixture};
use fake_drive::{Answer, DRIVE, Elsewhere, FakeDrive, Fault, ROOT, SHAREPOINT_HOST, WORK_DRIVE};
use serde_json::{Value, json};

const TEMPAUTH: &str = "?guid=1&tempauth=v1.SECRET";
const PART: usize = 32 * 320 * 1024;

fn content(bytes: &[u8]) -> FileContent {
    FileContent {
        size: bytes.len() as u64,
        hash: QuickXorHash::of(bytes),
    }
}

fn new_file(name: &str, content: FileContent) -> Upload {
    Upload {
        to: UploadTo::New(Destination {
            parent: ItemId::new(ROOT).unwrap(),
            name: ItemName::new(name).unwrap(),
        }),
        content,
        modified: None,
    }
}

/// A file too large for the single request. Nothing here gets as far as its end.
struct Zeros;

impl UploadSource for Zeros {
    fn read_exact_at(&self, buffer: &mut [u8], _: u64) -> io::Result<()> {
        buffer.fill(0);
        Ok(())
    }
}

fn large(name: &str) -> Upload {
    let mut upload = new_file(name, content(b""));
    upload.content.size = SMALL_UPLOAD_MAX + 1;
    upload
}

fn drive(fake: &FakeDrive) -> DriveId {
    DriveId::new(&fake.state().drive).unwrap()
}

async fn start(fake: &FakeDrive, upload: &Upload) -> UploadSession {
    match fake.graph.start_upload(&drive(fake), upload).await.unwrap() {
        UploadStart::Session(session) => *session,
        UploadStart::Ended(written) => panic!("{written:?}"),
    }
}

async fn go_on(
    fake: &FakeDrive,
    session: &mut UploadSession,
    bytes: &[u8],
) -> Result<UploadEnd, Error> {
    let source = Arc::new(bytes.to_vec());
    fake.graph.continue_upload(session, &source, &|_| {}).await
}

async fn put(fake: &FakeDrive, name: &str, bytes: &[u8]) -> Result<UploadEnd, Error> {
    let mut session = start(fake, &new_file(name, content(bytes))).await;
    go_on(fake, &mut session, bytes).await
}

async fn put_large(fake: &FakeDrive, name: &str) -> Result<UploadEnd, Error> {
    let mut session = start(fake, &large(name)).await;
    let source = Arc::new(Zeros);
    let end = fake.graph.continue_upload(&mut session, &source, &|_| {});
    end.await
}

/// The session after a restart, from what the state database kept of it.
fn restarted(session: &UploadSession) -> UploadSession {
    let url = UploadUrl::new(session.url().expose_secret().to_owned()).unwrap();
    UploadSession::stored(url, session.record().clone())
}

/// Every request but those for tokens, as its method and whether it went to a session's address.
fn requests(fake: &FakeDrive) -> Vec<(String, bool)> {
    let state = fake.state();
    let request = |seen: &fake_drive::Seen| (seen.method.clone(), seen.path.starts_with("/up/"));
    state.seen.iter().map(request).collect()
}

/// A session is made, and nothing goes to its address: the drive is asked once whether the file is
/// there.
fn one_look() -> Vec<(String, bool)> {
    vec![("POST".to_owned(), false), ("GET".to_owned(), false)]
}

/// The status of `SharePoint`'s answer in an [`Error::UploadPermission`] that says "blocked".
fn blocked(end: &Result<UploadEnd, Error>) -> Option<u16> {
    match end {
        Err(Error::UploadPermission {
            problem: UploadProblem::Blocked,
            details: Some(details),
        }) => details.http_status,
        end => panic!("{end:?}"),
    }
}

/// Waits until a request for tokens is held.
async fn held(fake: &FakeDrive) {
    while fake.state().tokens_held == 0 {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// The drive holds exactly `bytes` under `name`, and the upload said so.
fn assert_done(fake: &FakeDrive, end: Result<UploadEnd, Error>, name: &str, bytes: &[u8]) {
    let end = end.unwrap();
    assert!(
        matches!(end, UploadEnd::Written(Written::Done(_))),
        "{end:?}"
    );
    let state = fake.state();
    let id = state.find(ROOT, name).unwrap();
    // Not `assert_eq`: it would print all of both.
    let same = state.items[&id].content.as_deref() == Some(bytes);
    assert!(same, "{name} holds something else");
}

/// How often a `SharePoint` token was asked for.
fn asked(fake: &FakeDrive) -> usize {
    let state = fake.state();
    let sharepoint = |(scope, _): &&(String, String)| scope.contains("sharepoint");
    state.tokens_asked.iter().filter(sharepoint).count()
}

fn no_session() -> UploadEnd {
    UploadEnd::Written(Written::Refused(WriteRefusal::NoSession))
}

fn refusal(status: u16, code: &str, number: u32) -> Answer {
    let body = json!({
        "error": code,
        "error_description": format!("AADSTS{number}: a message"),
        "error_codes": [number],
    });
    (status, body)
}

#[tokio::test]
async fn an_address_that_opens_by_itself_gets_no_token() {
    let fake = FakeDrive::start_sharepoint().await;
    {
        let mut state = fake.state();
        state.session_query = TEMPAUTH.to_owned();
        state.honours_tempauth = true;
        // Not even when the account could not have one.
        state
            .sharepoint_refusals
            .push_back(refusal(400, "invalid_grant", 65001));
    }
    let bytes = vec![7; PART + 5];
    assert_done(&fake, put(&fake, "a", &bytes).await, "a", &bytes);
    assert_eq!(asked(&fake), 0);
    assert_eq!(fake.state().authorized, [None, None]);
}

#[tokio::test]
async fn an_address_without_tempauth_gets_its_hosts_token() {
    let fake = FakeDrive::start_sharepoint().await;
    let bytes = vec![7; PART + 5];
    assert_done(&fake, put(&fake, "a", &bytes).await, "a", &bytes);
    assert_done(&fake, put(&fake, "b", b"small").await, "b", b"small");
    fake.graph.session().refresh_now().await.unwrap();
    let state = fake.state();
    // One token for both, on every part.
    assert_eq!(state.authorized.len(), 3);
    for sent in &state.authorized {
        assert_eq!(sent.as_deref(), Some("Bearer fake-sharepoint-token-2"));
    }
    // Got with the refresh token Graph's refresh gave, and its own is the next one used.
    let asked: Vec<(&str, &str)> = (state.tokens_asked.iter())
        .map(|(scope, token)| (scope.as_str(), token.as_str()))
        .collect();
    let scope = format!("openid profile offline_access https://{SHAREPOINT_HOST}/MyFiles.Write");
    assert_eq!(
        asked,
        [
            (asya_drive_onedrive::SCOPES, "fake-refresh-token"),
            (scope.as_str(), "fake-refresh-token-1"),
            (asya_drive_onedrive::SCOPES, "fake-refresh-token-2"),
        ]
    );
    assert_eq!(
        state.rotated,
        [
            "fake-refresh-token-1",
            "fake-refresh-token-2",
            "fake-refresh-token-3"
        ]
    );
    assert!(!asya_drive_onedrive::SCOPES.contains("MyFiles"));
}

#[tokio::test]
async fn a_tempauth_that_opens_nothing_is_followed_by_a_token() {
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().session_query = TEMPAUTH.to_owned();
    let bytes = vec![7; 2 * PART + 5];
    assert_done(&fake, put(&fake, "a", &bytes).await, "a", &bytes);
    let token = Some("Bearer fake-sharepoint-token-2".to_owned());
    // Refused once, and not tried without the token again.
    let expected = [None, token.clone(), token.clone(), token];
    assert_eq!(fake.state().authorized, expected);
}

#[tokio::test]
async fn a_refused_token_is_replaced_once() {
    let fake = FakeDrive::start_sharepoint().await;
    let bytes = vec![7; 2 * PART + 5];
    // The session, the first part, and the second one meets a token that ended.
    fake.state().faults = [Fault::Fine, Fault::Fine, Fault::Refuse(401)].into();
    assert_done(&fake, put(&fake, "a", &bytes).await, "a", &bytes);
    assert_eq!(asked(&fake), 2);

    // A host that takes no token at all.
    fake.state().faults = [Fault::Fine, Fault::Refuse(401), Fault::Refuse(401)].into();
    let end = put(&fake, "b", b"small").await.unwrap();
    assert_eq!(end, no_session());
    assert_eq!(asked(&fake), 3);
    assert_eq!(fake.state().open_sessions(), 1);
    let source = Arc::new(b"small".to_vec());
    let upload = new_file("b", content(b"small"));
    let small = fake
        .graph
        .upload_small(&drive(&fake), &upload, &source)
        .await;
    assert!(matches!(small, Ok(Written::Done(_))), "{small:?}");
}

/// The request that makes the file waits for no token after the look at the drive.
#[tokio::test]
async fn a_new_token_comes_with_a_new_look() {
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().add("F!1", ROOT, "a", Some(b"one"));
    let known = {
        let state = fake.state();
        let (etag, ctag) = (state.etag("F!1"), state.ctag("F!1"));
        KnownVersion::new(Some(&etag), Some(&ctag), Some(content(b"one"))).unwrap()
    };
    let upload = Upload {
        to: UploadTo::Replace {
            item: ItemId::new("F!1").unwrap(),
            known,
        },
        content: content(b"mine"),
        modified: None,
    };
    let mut session = start(&fake, &upload).await;
    {
        let mut state = fake.state();
        state.seen.clear();
        // The look, the last part; somebody else writes while the token is replaced.
        state.faults = [Fault::Fine, Fault::Refuse(401)].into();
        let theirs = Elsewhere::Write("F!1".to_owned(), b"theirs".to_vec());
        state.elsewhere = [(2, theirs)].into();
    }
    let end = go_on(&fake, &mut session, b"mine").await.unwrap();
    assert!(
        matches!(
            end,
            UploadEnd::Written(Written::Refused(WriteRefusal::Changed { .. }))
        ),
        "{end:?}"
    );
    let state = fake.state();
    let methods: Vec<&str> = state.seen.iter().map(|seen| seen.method.as_str()).collect();
    assert_eq!(methods, ["GET", "PUT", "GET", "DELETE"]);
    assert_eq!(state.items["F!1"].content.as_deref(), Some(&b"theirs"[..]));
}

/// Every refusal has its own error, and none of them touches the rest of the account.
#[tokio::test]
async fn a_refused_permission_is_an_error_of_its_own_and_the_account_goes_on() {
    use UploadProblem::{AdminApproval, Blocked, ConsentMissing, NotRegistered};
    let less = json!({
        "token_type": "Bearer",
        "scope": format!("https://{SHAREPOINT_HOST}/MyFiles.Read"),
        "expires_in": 3599,
        "access_token": "fake-sharepoint-token",
        "refresh_token": "fake-refresh-token-less",
    });
    for (answer, problem, code) in [
        (
            refusal(400, "invalid_grant", 65001),
            ConsentMissing,
            "upload_consent_missing",
        ),
        ((200, less), ConsentMissing, "upload_consent_missing"),
        // About SharePoint alone, as Graph's refresh goes through.
        (
            refusal(400, "interaction_required", 50076),
            ConsentMissing,
            "upload_consent_missing",
        ),
        (
            refusal(400, "invalid_grant", 90094),
            AdminApproval,
            "upload_admin_approval_required",
        ),
        (
            refusal(400, "invalid_resource", 650_057),
            NotRegistered,
            "upload_permission_not_registered",
        ),
        (
            refusal(400, "invalid_resource", 500_011),
            Blocked,
            "upload_blocked_by_policy",
        ),
        (
            refusal(400, "invalid_grant", 53003),
            Blocked,
            "upload_blocked_by_policy",
        ),
    ] {
        let fake = FakeDrive::start_sharepoint().await;
        fake.state().sharepoint_refusals.push_back(answer);
        let error = put_large(&fake, "large").await.unwrap_err();
        assert!(
            matches!(&error, Error::UploadPermission { problem: is, .. } if *is == problem),
            "{error:?}"
        );
        assert_eq!(error.code(), code);
        assert!(error.details_text().is_some());
        // Nothing went to SharePoint, and it is not asked for again with every upload.
        assert_eq!(put(&fake, "a", b"small").await.unwrap(), no_session());
        assert_eq!(fake.state().authorized, []);
        assert_eq!(asked(&fake), 1);
        if problem == ConsentMissing && error.details().is_none() {
            // The answer granted too little, and its refresh token is the account's next one.
            let last = fake.state().rotated.last().cloned();
            assert_eq!(last.as_deref(), Some("fake-refresh-token-less"));
        }
        let session = fake.graph.session().clone();
        assert!(!session.is_stopped().await);
        let root = ItemId::new(ROOT).unwrap();
        let root = fake.graph.item(&drive(&fake), &root).await.unwrap();
        assert!(matches!(root, ItemAnswer::Present(_)));
        let source = Arc::new(b"small".to_vec());
        let upload = new_file("a", content(b"small"));
        let small = fake
            .graph
            .upload_small(&drive(&fake), &upload, &source)
            .await;
        assert!(matches!(small, Ok(Written::Done(_))), "{small:?}");
        // Somebody gave the permission, and the user checks the account.
        session.refresh_now().await.unwrap();
        assert_done(&fake, put(&fake, "b", b"more").await, "b", b"more");
    }
}

/// Without the permission every small file costs one look at the drive: nothing is sent, so nothing
/// is waited for.
#[tokio::test]
async fn a_small_file_without_the_permission_costs_one_look() {
    let fake = FakeDrive::start_sharepoint().await;
    let refused = refusal(400, "invalid_grant", 65001);
    fake.state().sharepoint_refusals.push_back(refused);
    // Refused just now, and remembered.
    for name in ["a", "b"] {
        fake.state().seen.clear();
        let mut session = start(&fake, &new_file(name, content(b"small"))).await;
        let source = Arc::new(b"small".to_vec());
        let end = fake
            .graph
            .continue_upload(&mut session, &source, &|record| {
                panic!("recorded as sent: {record:?}")
            })
            .await;
        assert_eq!(end.unwrap(), no_session());
        assert_eq!(requests(&fake), one_look());
    }
    assert_eq!(asked(&fake), 1);
}

/// The last part may have arrived before the restart: then the drive is asked more than once.
#[tokio::test]
async fn a_file_that_may_be_on_its_way_is_looked_for_longer() {
    let fake = FakeDrive::start_sharepoint().await;
    let mut session = start(&fake, &new_file("a", content(b"small"))).await;
    fake.state().faults = [Fault::Refuse(423)].into();
    let end = go_on(&fake, &mut session, b"small").await.unwrap();
    assert_eq!(end, UploadEnd::Later(WriteRefusal::Locked));
    // The permission is taken away.
    {
        let mut state = fake.state();
        state.good_tokens.clear();
        let refused = refusal(400, "invalid_grant", 65001);
        state.sharepoint_refusals.push_back(refused);
        state.seen.clear();
    }
    let end = go_on(&fake, &mut restarted(&session), b"small").await;
    assert_eq!(end.unwrap(), no_session());
    let looks = requests(&fake).iter().filter(|(_, up)| !up).count();
    assert_eq!(looks, 4);
}

/// `SharePoint`'s token can do less than Graph's: its `403` is not the last word on a small file.
#[tokio::test]
async fn a_403_to_the_token_leaves_the_answer_to_graph() {
    let fake = FakeDrive::start_sharepoint().await;
    for (name, status) in [("a", None), ("b", Some(403))] {
        {
            let mut state = fake.state();
            state.seen.clear();
            state.faults = [Fault::Fine, Fault::RefuseAs(403, "accessDenied")].into();
        }
        assert_eq!(put(&fake, name, b"small").await.unwrap(), no_session());
        // Sent once, without another token, and without a wait before the look.
        let mut expected = one_look();
        expected.insert(1, ("PUT".to_owned(), true));
        assert_eq!(requests(&fake), expected);
        // The two looks of the single request, and the request.
        let answer = status.map_or(Fault::Fine, Fault::Refuse);
        fake.state().faults = [Fault::Fine, Fault::Fine, answer].into();
        let upload = new_file(name, content(b"small"));
        let source = Arc::new(b"small".to_vec());
        let small = fake
            .graph
            .upload_small(&drive(&fake), &upload, &source)
            .await
            .unwrap();
        match small {
            Written::Done(_) => assert_eq!(status, None),
            Written::Refused(WriteRefusal::NoPermission(details)) => {
                assert_eq!(details.http_status, status);
            }
            other => panic!("{other:?}"),
        }
    }
    // A large one has no other way, and says why.
    fake.state().faults = [Fault::Fine, Fault::Refuse(403)].into();
    let end = put_large(&fake, "large").await;
    assert_eq!(blocked(&end), Some(403));
    assert_eq!(end.unwrap_err().code(), "upload_blocked_by_policy");
    // It may be about one place, so the next upload tries again, with the same token.
    assert_done(&fake, put(&fake, "c", b"more").await, "c", b"more");
    assert_eq!(asked(&fake), 1);
}

/// Only "you may not" is about the token. What else a `403` says is about the file.
#[tokio::test]
async fn a_403_for_a_full_drive_stays_one() {
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().faults = [Fault::Fine, Fault::RefuseAs(403, "quotaLimitReached")].into();
    let end = put(&fake, "a", b"small").await.unwrap();
    assert_eq!(end, UploadEnd::Later(WriteRefusal::QuotaFull));
}

/// A `tempauth` that opened before and has aged, and no permission: a large file starts again with
/// a new session, which opens. The error would keep it on the old address.
#[tokio::test]
async fn an_aged_tempauth_without_the_permission_is_no_error() {
    // From before a restart.
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().session_query = TEMPAUTH.to_owned();
    let refused = refusal(400, "invalid_grant", 65001);
    fake.state().sharepoint_refusals.push_back(refused.clone());
    let source = Arc::new(Zeros);
    let mut session = restarted(&start(&fake, &large("large")).await);
    let end = fake
        .graph
        .continue_upload(&mut session, &source, &|_| {})
        .await;
    assert_eq!(end.unwrap(), no_session());
    assert_eq!(asked(&fake), 1);
    assert_eq!(fake.state().authorized, [None]);

    // In this run, after its first part.
    let fake = FakeDrive::start_sharepoint().await;
    {
        let mut state = fake.state();
        state.session_query = TEMPAUTH.to_owned();
        state.honours_tempauth = true;
        state.sharepoint_refusals.push_back(refused);
    }
    let mut session = start(&fake, &large("large")).await;
    let state = Arc::clone(&fake.state);
    let ages = move |record: &UploadRecord| {
        if record.sent.size > 0 {
            state.lock().unwrap().honours_tempauth = false;
        }
    };
    let end = fake
        .graph
        .continue_upload(&mut session, &source, &ages)
        .await;
    assert_eq!(end.unwrap(), no_session());
    assert_eq!(asked(&fake), 1);
    assert_eq!(fake.state().authorized, [None, None]);
}

/// The host knows the token and says no. A new one would hear the same, and costs a request for it and
/// another one to the address.
#[tokio::test]
async fn a_403_on_an_address_that_opened_before_is_not_asked_again() {
    // From before a restart, so its `tempauth` may have opened, and has aged.
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().session_query = TEMPAUTH.to_owned();
    let mut session = restarted(&start(&fake, &large("large")).await);
    {
        let mut state = fake.state();
        state.seen.clear();
        // Without a token first, which is answered with `401`.
        state.faults = [Fault::Fine, Fault::RefuseAs(403, "accessDenied")].into();
    }
    let end = fake
        .graph
        .continue_upload(&mut session, &Arc::new(Zeros), &|_| {})
        .await;
    // Worth a new session, so no error.
    assert_eq!(end.unwrap(), no_session());
    let sent = [
        ("GET".to_owned(), true),
        ("GET".to_owned(), true),
        ("GET".to_owned(), false),
    ];
    assert_eq!(requests(&fake), sent);
    assert_eq!(asked(&fake), 1);

    // Nothing is remembered of it.
    fake.state().session_query = String::new();
    assert_done(&fake, put(&fake, "a", b"small").await, "a", b"small");
    assert_eq!(asked(&fake), 1);
}

/// A new session's `tempauth` that opens nothing has not aged: the next session would end the
/// same way, so a large file says why.
#[tokio::test]
async fn a_new_tempauth_that_opens_nothing_says_what_is_missing() {
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().session_query = TEMPAUTH.to_owned();
    let refused = refusal(400, "invalid_grant", 65001);
    fake.state().sharepoint_refusals.push_back(refused);
    for _ in 0..2 {
        let end = put_large(&fake, "large").await;
        assert!(
            matches!(
                &end,
                Err(Error::UploadPermission {
                    problem: UploadProblem::ConsentMissing,
                    ..
                })
            ),
            "{end:?}"
        );
    }
    assert_eq!(asked(&fake), 1);
    assert_eq!(fake.state().authorized, [None, None]);
}

/// Microsoft gives tokens and `SharePoint` takes none: a large file says so, and the next ones do not
/// ask, send and rotate the refresh token again.
#[tokio::test]
async fn a_host_that_takes_no_token_is_remembered() {
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().faults = [Fault::Fine, Fault::Refuse(401), Fault::Refuse(401)].into();
    let end = put_large(&fake, "large").await;
    assert_eq!(blocked(&end), Some(401));
    assert_eq!(asked(&fake), 2);
    fake.state().seen.clear();
    assert_eq!(blocked(&put_large(&fake, "large").await), Some(401));
    assert_eq!(requests(&fake), one_look());
    fake.state().seen.clear();
    assert_eq!(put(&fake, "a", b"small").await.unwrap(), no_session());
    assert_eq!(requests(&fake), one_look());
    assert_eq!(asked(&fake), 2);
    // The user checks the account.
    fake.graph.session().refresh_now().await.unwrap();
    assert_done(&fake, put(&fake, "b", b"more").await, "b", b"more");
    assert_eq!(asked(&fake), 3);
}

/// One session that ended with a `401` says nothing about its host.
#[tokio::test]
async fn a_dead_session_does_not_block_its_host() {
    // From before a restart: a new session is worth a try, so it is no error.
    let fake = FakeDrive::start_sharepoint().await;
    let mut session = restarted(&start(&fake, &large("large")).await);
    fake.state().faults = [Fault::Refuse(401), Fault::Refuse(401)].into();
    let source = Arc::new(Zeros);
    let end = fake
        .graph
        .continue_upload(&mut session, &source, &|_| {})
        .await;
    assert_eq!(end.unwrap(), no_session());
    assert_done(&fake, put(&fake, "a", b"small").await, "a", b"small");
    assert_eq!(asked(&fake), 2);

    // In this run, after a part was taken with a token.
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().faults = [
        Fault::Fine,
        Fault::Fine,
        Fault::Refuse(401),
        Fault::Refuse(401),
    ]
    .into();
    let end = put_large(&fake, "large").await;
    assert_eq!(blocked(&end), Some(401));
    assert_done(&fake, put(&fake, "a", b"small").await, "a", b"small");
    assert_eq!(asked(&fake), 2);
}

#[tokio::test]
async fn a_sign_in_that_ended_ends_the_session() {
    let fake = FakeDrive::start_sharepoint().await;
    let expired = refusal(400, "invalid_grant", 700_082);
    let mut session = start(&fake, &large("a")).await;
    {
        let mut state = fake.state();
        state.sharepoint_refusals.push_back(expired.clone());
        state.graph_refusal = Some(expired);
    }
    let source = Arc::new(Zeros);
    let end = fake
        .graph
        .continue_upload(&mut session, &source, &|_| {})
        .await;
    assert!(matches!(end, Err(Error::SignInAgain { .. })), "{end:?}");
    assert!(fake.graph.session().is_stopped().await);
    // Nobody is asked any more.
    let before = fake.state().tokens_asked.len();
    let end = fake
        .graph
        .continue_upload(&mut session, &source, &|_| {})
        .await;
    assert!(matches!(end, Err(Error::SignInAgain { .. })), "{end:?}");
    assert_eq!(fake.state().tokens_asked.len(), before);
}

#[tokio::test]
async fn a_token_for_another_account_is_not_used() {
    let fake = FakeDrive::start_sharepoint().await;
    let mut session = start(&fake, &new_file("a", content(b"small"))).await;
    let theirs = token_fixture(
        "token-refreshed.json",
        &BUILTIN_CLIENT_ID,
        Account::OtherWorkUser,
    );
    let mut theirs: Value = serde_json::from_str(&theirs).unwrap();
    theirs["scope"] = json!(format!("https://{SHAREPOINT_HOST}/MyFiles.Write"));
    fake.state().sharepoint_refusals.push_back((200, theirs));
    let end = go_on(&fake, &mut session, b"small").await;
    assert!(matches!(end, Err(Error::AccountMismatch)), "{end:?}");
    assert!(fake.graph.session().is_stopped().await);
    let state = fake.state();
    assert_eq!(state.rotated, ["fake-refresh-token-1"]);
    assert_eq!(state.authorized, []);
}

#[tokio::test]
async fn a_token_that_cannot_be_had_for_now_leaves_the_session() {
    let fake = FakeDrive::start_sharepoint().await;
    let busy = refusal(400, "temporarily_unavailable", 90033);
    fake.state().sharepoint_refusals.push_back(busy);
    let mut session = start(&fake, &new_file("a", content(b"small"))).await;
    let end = go_on(&fake, &mut session, b"small").await;
    assert!(matches!(end, Err(Error::Provider { .. })), "{end:?}");
    let end = go_on(&fake, &mut session, b"small").await;
    assert_done(&fake, end, "a", b"small");
}

#[tokio::test]
async fn a_token_does_not_follow_a_redirect() {
    let fake = FakeDrive::start_sharepoint().await;
    fake.state().faults = [Fault::Fine, Fault::Refuse(307)].into();
    let end = put(&fake, "a", b"small").await;
    assert!(
        !matches!(end, Ok(UploadEnd::Written(Written::Done(_)))),
        "{end:?}"
    );
    let state = fake.state();
    assert!(state.seen.iter().all(|seen| seen.path != "/elsewhere"));
}

#[tokio::test]
async fn personal_drives_and_accounts_never_get_a_token() {
    for (drive, account) in [
        (DRIVE, Account::Work),
        (WORK_DRIVE, Account::Personal),
        (DRIVE, Account::Personal),
    ] {
        for query in ["", TEMPAUTH] {
            let fake = FakeDrive::start_as(drive, account, true).await;
            fake.state().session_query = query.to_owned();
            assert_eq!(put(&fake, "a", b"small").await.unwrap(), no_session());
            assert_eq!(asked(&fake), 0);
            assert!(fake.state().authorized.iter().all(Option::is_none));
        }
    }
}

#[tokio::test]
async fn uploads_at_the_same_time_share_a_token() {
    let fake = FakeDrive::start_sharepoint().await;
    let (one, two, three) = tokio::join!(
        put(&fake, "a", b"one"),
        put(&fake, "b", b"two"),
        put(&fake, "c", b"three")
    );
    assert_done(&fake, one, "a", b"one");
    assert_done(&fake, two, "b", b"two");
    assert_done(&fake, three, "c", b"three");
    assert_eq!(asked(&fake), 1);
}

/// While a token for `SharePoint` is fetched, Graph's goes on being used; a refresh for Graph waits,
/// so that each request for tokens has the refresh token the one before it brought.
#[tokio::test]
async fn a_token_being_fetched_holds_up_refreshes_and_nothing_else() {
    let fake = FakeDrive::start_sharepoint().await;
    let mut session = start(&fake, &new_file("a", content(b"small"))).await;
    fake.state().holds_tokens = Some("sharepoint.com");
    let id = drive(&fake);
    let root = ItemId::new(ROOT).unwrap();
    let meanwhile = async {
        held(&fake).await;
        let read = tokio::time::timeout(Duration::from_secs(5), fake.graph.item(&id, &root));
        let read = read.await.expect("a request to Graph waited");
        assert!(matches!(read, Ok(ItemAnswer::Present(_))), "{read:?}");
        // Time for the refresh below to go out, if it did not wait.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut state = fake.state();
        assert_eq!(state.tokens_asked.len(), 1, "two refreshes at once");
        state.holds_tokens = None;
    };
    let refresh = async {
        held(&fake).await;
        fake.graph.session().refresh_now().await
    };
    let (end, refreshed, ()) =
        tokio::join!(go_on(&fake, &mut session, b"small"), refresh, meanwhile);
    refreshed.unwrap();
    assert_done(&fake, end, "a", b"small");
    let state = fake.state();
    let used: Vec<&str> = (state.tokens_asked.iter())
        .map(|(_, token)| token.as_str())
        .collect();
    let brought = [
        "fake-refresh-token",
        "fake-refresh-token-1",
        "fake-refresh-token-2",
    ];
    assert_eq!(used, brought);
    assert_eq!(state.rotated[..2], brought[1..]);
    assert_eq!(state.rotated.len(), 3);
}

/// A token Graph refused is not given out while its successor is fetched.
#[tokio::test]
async fn a_token_graph_refused_is_not_used_again() {
    let fake = FakeDrive::start_sharepoint().await;
    let id = drive(&fake);
    let root = ItemId::new(ROOT).unwrap();
    fake.graph.item(&id, &root).await.unwrap();
    {
        let mut state = fake.state();
        state.seen.clear();
        state.holds_tokens = Some("User.Read");
        state.faults = [Fault::Refuse(401)].into();
    }
    let second = async {
        held(&fake).await;
        fake.graph.item(&id, &root).await
    };
    let release = async {
        held(&fake).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let mut state = fake.state();
        assert_eq!(state.seen.len(), 1, "the refused token was used again");
        state.holds_tokens = None;
    };
    let (first, second, ()) = tokio::join!(fake.graph.item(&id, &root), second, release);
    first.unwrap();
    second.unwrap();
    let state = fake.state();
    assert_eq!(state.seen.len(), 3);
    assert_eq!(state.tokens_asked.len(), 2);
}

/// After a restart: the address and the record from the state database, and a new session.
#[tokio::test]
async fn a_stored_session_goes_on_and_ends_with_a_token() {
    let fake = FakeDrive::start_sharepoint().await;
    let bytes = vec![7; PART + 5];
    let mut first = start(&fake, &new_file("a", content(&bytes))).await;
    fake.state().faults = [Fault::Fine, Fault::Refuse(423)].into();
    let end = go_on(&fake, &mut first, &bytes).await.unwrap();
    assert_eq!(end, UploadEnd::Later(WriteRefusal::Locked));
    let end = go_on(&fake, &mut restarted(&first), &bytes).await;
    assert_done(&fake, end, "a", &bytes);

    let second = start(&fake, &new_file("b", content(&bytes))).await;
    assert_eq!(fake.state().open_sessions(), 1);
    let ended = fake.graph.cancel_upload(&second).await.unwrap();
    assert_eq!(ended, Cancelled::Ended);
    assert_eq!(fake.state().open_sessions(), 0);
    // Without the permission it is left to expire.
    fake.graph.session().refresh_now().await.unwrap();
    let third = start(&fake, &new_file("c", content(&bytes))).await;
    fake.state().good_tokens.clear();
    let refused = refusal(400, "invalid_grant", 90094);
    fake.state().sharepoint_refusals.push_back(refused);
    let ended = fake.graph.cancel_upload(&third).await.unwrap();
    assert_eq!(ended, Cancelled::LeftToExpire);
}
