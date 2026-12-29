//! Signing in at Google and keeping the tokens fresh, against a fake Google server. The answers have
//! the shapes of <https://developers.google.com/identity/protocols/oauth2/native-app>.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a panic is how a test fails"
)]

mod common;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use asya_drive_gdrive::{
    AccessTokens as _, BrowserSignIn, ClientId, ClientProblem, Error, Expiry, GoogleClient,
    GoogleDrive, NewSignIn, NotTaken, RefreshToken, Session, SignInTime, parse_client_secret,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use common::fixture;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use url::Url;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const CLIENT_ID: &str = "123456789012-fakefakefakefakefake.apps.googleusercontent.com";
const CLIENT_SECRET: &str = "GOCSPX-fake/secret+not.real";
const DRIVE: &str = "https://www.googleapis.com/auth/drive";
const SCOPES: &str = "openid email https://www.googleapis.com/auth/drive";
const SUBJECT: &str = "100000000000000000001";
const DAY: Duration = Duration::from_secs(24 * 3600);

fn client(server: &MockServer) -> GoogleClient {
    let secret = parse_client_secret(CLIENT_SECRET).unwrap();
    let id = ClientId::parse(CLIENT_ID).unwrap();
    GoogleClient::for_tests(&format!("{}/", server.uri()), id, secret).unwrap()
}

/// The claims Google documents for an ID token.
fn claims(nonce: Option<&str>) -> Value {
    let mut claims = json!({
        "iss": "https://accounts.google.com",
        "azp": CLIENT_ID,
        "aud": CLIENT_ID,
        "sub": SUBJECT,
        "email": "person@example.com",
        "email_verified": true,
        "iat": 1_797_000_000,
        "exp": 1_797_003_600,
    });
    if let Some(nonce) = nonce {
        claims["nonce"] = nonce.into();
    }
    claims
}

fn id_token(claims: &Value) -> String {
    format!(
        "{}.{}.ZmFrZQ",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    )
}

/// The answer to a code exchange.
fn first_tokens(nonce: &str) -> Value {
    json!({
        "access_token": "ya29.fake-1",
        "expires_in": 3599,
        "refresh_token": "1//fake-refresh",
        "scope": SCOPES,
        "token_type": "Bearer",
        "id_token": id_token(&claims(Some(nonce))),
    })
}

/// The answer to a refresh.
fn next_tokens(access: &str) -> Value {
    json!({
        "access_token": access,
        "expires_in": 3599,
        "scope": SCOPES,
        "token_type": "Bearer",
        "id_token": id_token(&claims(None)),
    })
}

fn refusal(status: u16, code: &str) -> ResponseTemplate {
    ResponseTemplate::new(status)
        .set_body_json(json!({ "error": code, "error_description": "Google's words." }))
}

fn success(body: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

/// The next request for tokens with `grant` gets `answer`.
async fn on_token(server: &MockServer, grant: &str, answer: impl Respond + 'static) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains(format!("grant_type={grant}")))
        .respond_with(answer)
        .up_to_n_times(1)
        .expect(1)
        .mount(server)
        .await;
}

fn fields(request: &Request) -> HashMap<String, String> {
    url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect()
}

/// What the sign-in address asks for.
fn asked(attempt: &BrowserSignIn) -> HashMap<String, String> {
    let url = Url::parse(attempt.sign_in_url().as_str()).unwrap();
    url.query_pairs().into_owned().collect()
}

/// The browser comes back to the attempt's redirect with `query`; the page it is shown.
async fn come_back(asked: &HashMap<String, String>, query: &[(&str, &str)]) -> String {
    let url = Url::parse(&asked["redirect_uri"]).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    let port = url.port().unwrap();
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("state", &asked["state"])
        .extend_pairs(query)
        .finish();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!("GET /?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut page = String::new();
    stream.read_to_string(&mut page).await.unwrap();
    page
}

/// A sign-in in the browser whose code exchange gets the answer `answer` makes of the nonce.
async fn sign_in(
    server: &MockServer,
    answer: impl FnOnce(&str) -> ResponseTemplate,
) -> Result<NewSignIn, Error> {
    let attempt = client(server).start_sign_in(None).await.unwrap();
    let asked = asked(&attempt);
    on_token(server, "authorization_code", answer(&asked["nonce"])).await;
    let finish = tokio::spawn(attempt.finish());
    come_back(&asked, &[("code", "4/0fake-code"), ("scope", SCOPES)]).await;
    finish.await.unwrap()
}

/// A session from what is stored, of a sign-in at `time`; and the refresh tokens it hands over.
fn stored(server: &MockServer, time: SignInTime) -> (Session, Arc<Mutex<Vec<String>>>) {
    let rotated = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&rotated);
    let client = client(server);
    let id = client.id().clone();
    let token = RefreshToken::new("1//fake-refresh".to_owned());
    let session = Session::from_refresh_token(client, &id, token, SUBJECT, time, move |token| {
        seen.lock().unwrap().push(token.expose_secret().to_owned());
    })
    .unwrap();
    (session, rotated)
}

fn since(age: Duration) -> SignInTime {
    SignInTime {
        at: SystemTime::now() - age,
        ends: None,
    }
}

#[tokio::test]
async fn the_address_asks_for_what_a_sync_folder_needs() {
    let server = MockServer::start().await;
    let client = client(&server);
    let attempt = client.start_sign_in(None).await.unwrap();
    let first = asked(&attempt);
    for (name, value) in [
        ("client_id", CLIENT_ID),
        ("response_type", "code"),
        ("scope", SCOPES),
        ("code_challenge_method", "S256"),
        ("access_type", "offline"),
        ("prompt", "select_account consent"),
    ] {
        assert_eq!(first[name], value, "{name}");
    }
    assert!(first["redirect_uri"].starts_with("http://127.0.0.1:"));
    assert!(!first.contains_key("login_hint"));
    assert!(!attempt.sign_in_url().as_str().contains("GOCSPX"));
    assert!(!format!("{attempt:?} {client:?}").contains("GOCSPX"));

    // An account that signs in again is not asked which one it is.
    let again = client
        .start_sign_in(Some("person@example.com"))
        .await
        .unwrap();
    let again = asked(&again);
    assert_eq!(again["prompt"], "consent");
    assert_eq!(again["login_hint"], "person@example.com");
}

#[tokio::test]
async fn a_sign_in_gives_the_account_and_a_session_that_reads_its_drive() {
    let server = MockServer::start().await;
    let new = sign_in(&server, |nonce| success(&first_tokens(nonce)))
        .await
        .unwrap();
    assert_eq!(new.subject(), SUBJECT);
    assert_eq!(new.email(), Some("person@example.com"));
    assert_eq!(new.client().id().as_str(), CLIENT_ID);
    assert_eq!(new.refresh_token().expose_secret(), "1//fake-refresh");
    assert_eq!(new.time().ends, None);
    new.ensure_same_account(SUBJECT).unwrap();
    assert!(!format!("{new:?}").contains("fake-refresh"));
    let sent = fields(&server.received_requests().await.unwrap()[0]);
    assert_eq!(sent["client_secret"], CLIENT_SECRET);
    assert_eq!(sent["code"], "4/0fake-code");

    // Google takes the first token back; one refresh, and the drive answers.
    for (token, answer) in [
        (
            "ya29.fake-1",
            ResponseTemplate::new(401).set_body_raw(fixture("error-401.json"), "application/json"),
        ),
        (
            "ya29.fake-2",
            ResponseTemplate::new(200).set_body_raw(fixture("about.json"), "application/json"),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path("/drive/v3/about"))
            .and(header("authorization", format!("Bearer {token}")))
            .respond_with(answer)
            .expect(1)
            .mount(&server)
            .await;
    }
    on_token(
        &server,
        "refresh_token",
        success(&next_tokens("ya29.fake-2")),
    )
    .await;
    let session = Session::new(new, |_| panic!("nothing was rotated"));
    let drive =
        GoogleDrive::for_tests(&format!("{}/", server.uri()), Arc::new(session.clone())).unwrap();
    drive.quota().await.unwrap();
    assert!(!session.is_stopped().await);
}

/// Google rarely gives a new refresh token. When it does while the session is replaced, the new one goes
/// on with it, though the old one is what was stored.
#[tokio::test]
async fn a_session_that_replaces_another_goes_on_with_its_newest_token() {
    let server = MockServer::start().await;
    let mut answer = next_tokens("ya29.fake-2");
    answer["refresh_token"] = json!("1//fake-refresh-2");
    on_token(&server, "refresh_token", success(&answer)).await;
    let (old, _) = stored(&server, since(DAY));
    old.refresh_now().await.unwrap();

    let (new, rotated) = stored(&server, since(DAY));
    new.take_over(&old).await;
    assert_eq!(*rotated.lock().unwrap(), ["1//fake-refresh-2"]);
    on_token(
        &server,
        "refresh_token",
        success(&next_tokens("ya29.fake-3")),
    )
    .await;
    new.refresh_now().await.unwrap();
    let sent = server.received_requests().await.unwrap();
    assert_eq!(fields(&sent[1])["refresh_token"], "1//fake-refresh-2");
    let after = old.refresh_now().await.unwrap_err();
    assert!(matches!(after, Error::Aborted), "{after:?}");
    assert!(!old.is_stopped().await);
}

/// The user picks another account on Google's page when an account signs in again.
#[tokio::test]
async fn a_new_sign_in_of_somebody_else_is_told() {
    let server = MockServer::start().await;
    let new = sign_in(&server, |nonce| success(&first_tokens(nonce)))
        .await
        .unwrap();
    for stored in ["200000000000000000002", "", "person@example.com"] {
        let error = new.ensure_same_account(stored).unwrap_err();
        assert_eq!(error.code(), "another_account", "{stored}");
    }
}

/// For access that was given for a limited time.
#[tokio::test]
async fn a_sign_in_that_will_end_says_when() {
    let server = MockServer::start().await;
    let new = sign_in(&server, |nonce| {
        let mut answer = first_tokens(nonce);
        answer["refresh_token_expires_in"] = json!(604_799);
        success(&answer)
    })
    .await
    .unwrap();
    let time = new.time();
    assert_eq!(
        time.ends.unwrap().duration_since(time.at).unwrap(),
        Duration::from_secs(604_799)
    );
    assert_eq!(time.will_end(), Some(Expiry::TestingOrTimeLimit));
}

#[tokio::test]
async fn a_pasted_address_signs_in_too() {
    let server = MockServer::start().await;
    let attempt = client(&server).start_sign_in(None).await.unwrap();
    let asked = asked(&attempt);
    let answer = success(&first_tokens(&asked["nonce"]));
    on_token(&server, "authorization_code", answer).await;
    let pasted = attempt.pasted_redirect();
    let address = format!(
        "{}/?state={}&code=4/0fake-code",
        asked["redirect_uri"], asked["state"]
    );
    assert!(matches!(
        pasted.submit("4/0fake-code"),
        Err(NotTaken::NotTheRedirect { .. })
    ));
    pasted.submit(&address).unwrap();
    assert_eq!(attempt.finish().await.unwrap().subject(), SUBJECT);
}

#[tokio::test]
async fn a_cancelled_sign_in_asks_nothing() {
    let server = MockServer::start().await;
    let attempt = client(&server).start_sign_in(None).await.unwrap();
    attempt.cancel_handle().cancel();
    let error = attempt.finish().await.unwrap_err();
    assert!(matches!(error, Error::Aborted), "{error:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// What Google sends back through the browser instead of a code.
#[tokio::test]
async fn a_refusal_in_the_redirect_has_its_meaning() {
    let server = MockServer::start().await;
    for (code, meaning) in [
        ("access_denied", "declined"),
        ("admin_policy_enforced", "blocked_by_policy"),
        ("org_internal", "client_of_organisation"),
    ] {
        let attempt = client(&server).start_sign_in(None).await.unwrap();
        let asked = asked(&attempt);
        let finish = tokio::spawn(attempt.finish());
        come_back(&asked, &[("error", code)]).await;
        let error = finish.await.unwrap().unwrap_err();
        assert_eq!(error.code(), meaning);
        assert_eq!(error.details().unwrap().reason, code);
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_code_exchange_has_its_meaning() {
    for (status, code, meaning) in [
        (401, "invalid_client", "client_secret_wrong"),
        (401, "deleted_client", "client_deleted"),
        (400, "redirect_uri_mismatch", "client_type_wrong"),
        (400, "invalid_grant", "provider_error"),
    ] {
        let server = MockServer::start().await;
        let error = sign_in(&server, |_| refusal(status, code))
            .await
            .unwrap_err();
        assert_eq!(error.code(), meaning, "{code}");
        assert!(error.details_text().unwrap().contains("Google's words."));
        assert!(!error.to_string().contains("Google's words."));
    }
}

/// The user unticked Drive on Google's page.
#[tokio::test]
async fn a_sign_in_without_drive_is_refused() {
    let server = MockServer::start().await;
    // A name that only begins like it is another permission.
    let fewer = format!("openid email {DRIVE}.file");
    let error = sign_in(&server, |nonce| {
        let mut answer = first_tokens(nonce);
        answer["scope"] = fewer.into();
        success(&answer)
    })
    .await
    .unwrap_err();
    assert_eq!(error.code(), "permissions_not_granted");
    assert!(error.details_text().unwrap().contains(DRIVE));
}

#[tokio::test]
async fn an_id_token_that_is_not_for_this_sign_in_is_refused() {
    for (field, value, is_good) in [
        ("iss", json!("accounts.google.com"), true),
        ("email", Value::Null, true),
        ("iss", json!("https://accounts.example"), false),
        ("aud", json!("1-b.apps.googleusercontent.com"), false),
        ("nonce", json!("somebody-elses"), false),
        ("nonce", Value::Null, false),
        ("sub", json!(""), false),
        ("sub", json!("1".repeat(256)), false),
    ] {
        let server = MockServer::start().await;
        let what = format!("{field}: {value}");
        let result = sign_in(&server, |nonce| {
            let mut changed = claims(Some(nonce));
            changed[field] = value;
            let mut answer = first_tokens(nonce);
            answer["id_token"] = id_token(&changed).into();
            success(&answer)
        })
        .await;
        match result {
            Ok(_) => assert!(is_good, "{what}"),
            Err(error) => {
                assert!(!is_good, "{what}: {error:?}");
                assert_eq!(error.code(), "invalid_response", "{what}");
            }
        }
    }
}

/// Google's own sample of a refresh: no refresh token and no ID token.
#[tokio::test]
async fn a_stored_sign_in_goes_on_with_its_refresh_token() {
    let server = MockServer::start().await;
    let sample: Value = serde_json::from_str(&fixture("token-refresh.json")).unwrap();
    on_token(&server, "refresh_token", success(&sample)).await;
    let (session, rotated) = stored(&server, since(DAY));
    let issued = session.current().await.unwrap();
    assert_eq!(issued.token.expose_secret(), "ya29.fake-1");
    on_token(
        &server,
        "refresh_token",
        success(&next_tokens("ya29.fake-2")),
    )
    .await;
    session.renew(issued.issue).await.unwrap();
    // Refused twice for the same token: the second finds a newer one.
    session.renew(issued.issue).await.unwrap();
    let issued = session.current().await.unwrap();
    assert_eq!(issued.token.expose_secret(), "ya29.fake-2");
    assert!(rotated.lock().unwrap().is_empty());
    for request in server.received_requests().await.unwrap() {
        let sent = fields(&request);
        assert_eq!(sent["client_id"], CLIENT_ID);
        assert_eq!(sent["client_secret"], CLIENT_SECRET);
        assert_eq!(sent["refresh_token"], "1//fake-refresh");
    }
}

#[tokio::test]
async fn a_new_refresh_token_is_handed_over() {
    let server = MockServer::start().await;
    let mut answer = next_tokens("ya29.fake-1");
    answer["refresh_token"] = "1//fake-refresh-2".into();
    on_token(&server, "refresh_token", success(&answer)).await;
    let (session, rotated) = stored(&server, since(DAY));
    session.refresh_now().await.unwrap();
    assert_eq!(*rotated.lock().unwrap(), ["1//fake-refresh-2"]);
}

#[tokio::test]
async fn an_ended_sign_in_says_why_as_far_as_it_is_known() {
    let google_said = |ends| SignInTime {
        ends: Some(ends),
        ..since(40 * DAY)
    };
    let now = SystemTime::now();
    for (time, code, because) in [
        (since(DAY), "sign_in_again", None),
        // A project in "Testing", most likely.
        (
            since(8 * DAY),
            "sign_in_expired",
            Some(Expiry::TestingOrTakenBack),
        ),
        (since(100 * DAY), "sign_in_again", None),
        (
            google_said(now - DAY),
            "sign_in_expired",
            Some(Expiry::TimeLimit),
        ),
        (google_said(now + DAY), "sign_in_again", None),
    ] {
        let server = MockServer::start().await;
        let ended = fixture("token-error-invalid-grant.json");
        let answer = ResponseTemplate::new(400).set_body_raw(ended, "application/json");
        on_token(&server, "refresh_token", answer).await;
        let (session, _) = stored(&server, time);
        // The second time without asking Google again.
        for _ in 0..2 {
            let error = session.current().await.unwrap_err();
            assert_eq!(error.code(), code, "{time:?}");
            assert_eq!(error.details().unwrap().reason, "invalid_grant");
            let said = match error {
                Error::SignInExpired { because, .. } => Some(because),
                _ => None,
            };
            assert_eq!(said, because, "{time:?}");
        }
        assert!(session.is_stopped().await);
    }
}

#[tokio::test]
async fn a_client_that_is_refused_later_stops_the_session() {
    for (code, problem) in [
        ("invalid_client", ClientProblem::SecretReplacedOrGone),
        ("deleted_client", ClientProblem::Deleted),
    ] {
        let server = MockServer::start().await;
        on_token(&server, "refresh_token", refusal(401, code)).await;
        let (session, _) = stored(&server, since(8 * DAY));
        for _ in 0..2 {
            let error = session.current().await.unwrap_err();
            assert!(
                matches!(&error, Error::ClientRefused { problem: said, .. } if *said == problem),
                "{error:?}"
            );
        }
        // The new secret goes into a new session with the same refresh token.
        on_token(
            &server,
            "refresh_token",
            success(&next_tokens("ya29.fake-1")),
        )
        .await;
        stored(&server, since(8 * DAY)).0.current().await.unwrap();
    }
}

#[tokio::test]
async fn what_passes_by_itself_does_not_stop_the_session() {
    let server = MockServer::start().await;
    let (session, _) = stored(&server, since(8 * DAY));
    for (answer, code) in [
        (refusal(403, "rate_limit_exceeded"), "throttled"),
        (refusal(400, "temporarily_unavailable"), "provider_error"),
        (ResponseTemplate::new(500), "provider_error"),
    ] {
        on_token(&server, "refresh_token", answer).await;
        assert_eq!(session.current().await.unwrap_err().code(), code);
        assert!(!session.is_stopped().await, "{code}");
    }
    on_token(
        &server,
        "refresh_token",
        success(&next_tokens("ya29.fake-1")),
    )
    .await;
    session.current().await.unwrap();
}

#[tokio::test]
async fn a_refresh_that_lost_drive_or_is_for_somebody_else_stops_the_session() {
    let mut fewer = next_tokens("ya29.fake-1");
    fewer["scope"] = "openid email".into();
    let mut other = next_tokens("ya29.other");
    let mut somebody = claims(None);
    somebody["sub"] = "200000000000000000002".into();
    other["id_token"] = id_token(&somebody).into();
    for (answer, code) in [
        (fewer, "permissions_not_granted"),
        (other, "another_account"),
    ] {
        let server = MockServer::start().await;
        on_token(&server, "refresh_token", success(&answer)).await;
        let (session, _) = stored(&server, since(DAY));
        for _ in 0..2 {
            assert_eq!(session.current().await.unwrap_err().code(), code);
        }
        assert!(session.is_stopped().await);
    }
}

#[tokio::test]
async fn a_refresh_token_is_never_sent_with_another_client() {
    let server = MockServer::start().await;
    let other = ClientId::parse("1-b.apps.googleusercontent.com").unwrap();
    let token = || RefreshToken::new("1//fake-refresh".to_owned());
    let error = Session::from_refresh_token(
        client(&server),
        &other,
        token(),
        SUBJECT,
        since(DAY),
        |_| {},
    )
    .unwrap_err();
    assert!(
        matches!(error, Error::SignInAgain { details: None }),
        "{error:?}"
    );
    let own = client(&server).id().clone();
    let nobody =
        Session::from_refresh_token(client(&server), &own, token(), "", since(DAY), |_| {});
    assert_eq!(nobody.unwrap_err().code(), "invalid_response");
}

/// What Drive answers with the real session behind it: an API that is not switched on, and a token
/// that is refused although it was just renewed. Neither stops the session, which goes on as soon as
/// Drive takes its token.
#[tokio::test]
async fn an_answer_of_drives_does_not_stop_the_session() {
    let server = MockServer::start().await;
    let (session, _) = stored(&server, since(DAY));
    let drive =
        GoogleDrive::for_tests(&format!("{}/", server.uri()), Arc::new(session.clone())).unwrap();
    let on_about = async |answer: ResponseTemplate, times: u64| {
        Mock::given(method("GET"))
            .and(path("/drive/v3/about"))
            .respond_with(answer)
            .up_to_n_times(times)
            .expect(times)
            .mount(&server)
            .await;
    };

    on_token(
        &server,
        "refresh_token",
        success(&next_tokens("ya29.fake-1")),
    )
    .await;
    let off = json!({ "error": {
        "code": 403,
        "message": "Google's words.",
        "errors": [{ "domain": "usageLimits", "reason": "accessNotConfigured" }],
    }});
    on_about(ResponseTemplate::new(403).set_body_json(off), 1).await;
    assert_eq!(drive.quota().await.unwrap_err().code(), "api_not_enabled");
    assert!(!session.is_stopped().await);

    // One refresh for the request, and no third try.
    on_token(
        &server,
        "refresh_token",
        success(&next_tokens("ya29.fake-2")),
    )
    .await;
    let refused = fixture("error-401.json");
    let refused = ResponseTemplate::new(401).set_body_raw(refused, "application/json");
    on_about(refused, 2).await;
    assert_eq!(drive.quota().await.unwrap_err().code(), "sign_in_again");
    assert!(!session.is_stopped().await);

    let about = fixture("about.json");
    let about = ResponseTemplate::new(200).set_body_raw(about, "application/json");
    on_about(about, 1).await;
    drive.quota().await.unwrap();
}

/// Quotes every field it was sent.
struct Quoting;

impl Respond for Quoting {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let sent = fields(request);
        let quoted: Vec<&str> = sent.values().map(String::as_str).collect();
        let encoded = String::from_utf8_lossy(&request.body);
        ResponseTemplate::new(401).set_body_json(json!({
            "error": "invalid_client",
            "error_description": format!("Not valid: {} {encoded}", quoted.join(" ")),
        }))
    }
}

#[tokio::test]
async fn no_secret_comes_back_in_an_error() {
    let server = MockServer::start().await;
    on_token(&server, "refresh_token", Quoting).await;
    let (session, _) = stored(&server, since(DAY));
    let error = session.current().await.unwrap_err();
    let shown = format!("{error:?} {error} {}", error.details_text().unwrap());
    for secret in ["GOCSPX", "fake/secret", "fake%2Fsecret", "fake-refresh"] {
        assert!(!shown.contains(secret), "{secret}: {shown}");
    }
    assert!(shown.contains("Not valid: "));
    assert!(!format!("{session:?}").contains("fake-refresh"));
}
