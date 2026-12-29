//! A Google sign-in built from this crate's parts, against a fake Google server: that the parts fit a
//! provider that is not Microsoft (ARCHITECTURE §5, "Google sign-in"). The real one is
//! `crates/gdrive`'s, with tests of its own. The answers have the shapes of
//! <https://developers.google.com/identity/protocols/oauth2/native-app>.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test helpers: a panic is how a test fails"
)]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use asya_drive_auth::http::{Reach, Throttle, Timing, build_client};
use asya_drive_auth::{
    Authorization, BrowserAttempt, ClientSecret, Endpoint, Error, Fewer, IdClaims, LoopbackHost,
    NotTaken, OAuthError, Provider, RefreshFailure, RefreshToken, Session, SessionError, SignedIn,
    TokenAnswer, id_token_claims, is_final, parse_token_answer,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use url::Url;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

const CLIENT_ID: &str = "123456789012-fakefakefakefakefake.apps.googleusercontent.com";
const CLIENT_SECRET: &str = "GOCSPX-fake/secret+not*real";
const DRIVE: &str = "https://www.googleapis.com/auth/drive";
const SCOPES: &str = "openid email https://www.googleapis.com/auth/drive";
const SUB: &str = "100000000000000000001";

/// Short waits, as in the provider crates' tests.
const TIMING: Timing = Timing {
    retry_base: std::time::Duration::from_millis(5),
    retry_cap: std::time::Duration::from_millis(20),
    max_retry_after: std::time::Duration::from_secs(2),
    min_retry_wait: std::time::Duration::from_millis(5),
    poll_second: std::time::Duration::from_millis(10),
};

#[derive(Debug)]
enum GoogleError {
    Auth(Error),
    Refused(OAuthError),
    SignInAgain(Option<OAuthError>),
    AnotherAccount,
}

impl From<Error> for GoogleError {
    fn from(error: Error) -> Self {
        Self::Auth(error)
    }
}

impl SessionError for GoogleError {
    fn code(&self) -> &'static str {
        "google"
    }
    fn replay(&self) -> Option<Self> {
        match self {
            Self::Auth(_) => None,
            Self::Refused(error) => Some(Self::Refused(error.clone())),
            Self::SignInAgain(error) => Some(Self::SignInAgain(error.clone())),
            Self::AnotherAccount => Some(Self::AnotherAccount),
        }
    }
    fn sign_in_again() -> Self {
        Self::SignInAgain(None)
    }
    fn another_account() -> Self {
        Self::AnotherAccount
    }
    fn is_sign_in_again(&self) -> bool {
        matches!(self, Self::SignInAgain(_))
    }
}

#[derive(Debug, Deserialize)]
struct Claims {
    aud: String,
    iss: String,
    sub: String,
    #[serde(default)]
    nonce: Option<String>,
}

impl IdClaims for Claims {
    fn nonce(&self) -> Option<&str> {
        self.nonce.as_deref()
    }
}

/// Google's two forms of its own name in an ID token
/// (<https://developers.google.com/identity/openid-connect/openid-connect#an-id-tokens-payload>).
const ISSUERS: [&str; 2] = ["https://accounts.google.com", "accounts.google.com"];

fn claims(token: &str) -> Result<Claims, Error> {
    let claims: Claims = id_token_claims(token)?;
    if claims.aud != CLIENT_ID || !ISSUERS.contains(&claims.iss.as_str()) {
        return Err(Error::InvalidResponse {
            reason: "the ID token is for another app",
        });
    }
    Ok(claims)
}

fn parse(body: &[u8]) -> Result<TokenAnswer<Claims>, Error> {
    let missing = |granted: &str| {
        let has_drive = granted.split_ascii_whitespace().any(|scope| scope == DRIVE);
        if has_drive { Vec::new() } else { vec![DRIVE] }
    };
    parse_token_answer(body, missing, Fewer::Refuse, claims)
}

/// What Google's token endpoint is not known to send, but its device code endpoint does
/// (<https://developers.google.com/identity/protocols/oauth2/limited-input-device>): it passes, so
/// it must not end a sign-in.
const TEMPORARY: &[&str] = &["rate_limit_exceeded"];

/// Google's sign-in for one app registration of the user's own.
struct Google {
    http: reqwest::Client,
    authorize: Url,
    token: Url,
    secret: ClientSecret,
}

impl Google {
    fn new(server: &MockServer) -> Self {
        let base = Url::parse(&format!("{}/", server.uri())).unwrap();
        Self {
            http: build_client("asya-drive/test", Reach::TestServer).unwrap(),
            authorize: base.join("o/oauth2/v2/auth").unwrap(),
            token: base.join("token").unwrap(),
            secret: ClientSecret::new(CLIENT_SECRET.to_owned()),
        }
    }

    fn endpoint(&self) -> Endpoint<'_> {
        Endpoint {
            http: &self.http,
            url: &self.token,
            timing: &TIMING,
        }
    }

    fn client(&self) -> [(&str, &str); 2] {
        [
            ("client_id", CLIENT_ID),
            ("client_secret", self.secret.expose_secret()),
        ]
    }

    async fn start(&self) -> BrowserAttempt {
        BrowserAttempt::start(&Authorization {
            provider: "Google",
            address: &self.authorize,
            client_id: CLIENT_ID,
            scope: SCOPES,
            response_mode: None,
            redirect: LoopbackHost::Ipv4,
            nonce: true,
            more: &[
                ("access_type", "offline"),
                ("prompt", "select_account consent"),
            ],
        })
        .await
        .unwrap()
    }

    async fn finish(self, attempt: BrowserAttempt) -> Result<SignedIn<Claims>, GoogleError> {
        attempt
            .finish(GoogleError::Refused, |approved| async move {
                approved
                    .exchange::<_, OAuthError, Error>(&self.endpoint(), &self.client(), &[], parse)
                    .await?
                    .map_err(GoogleError::Refused)
            })
            .await
    }
}

impl Provider for Google {
    type Error = GoogleError;
    type Claims = Claims;
    type Others = ();

    async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
    ) -> Result<TokenAnswer<Claims>, RefreshFailure<GoogleError>> {
        let answer = self
            .endpoint()
            .refresh::<OAuthError>(&self.client(), refresh_token, &[], throttle)
            .await;
        let passing = |error: Error| RefreshFailure {
            terminal: matches!(error, Error::PermissionsNotGranted { .. }),
            error: GoogleError::Auth(error),
        };
        match answer.map_err(passing)? {
            Ok(body) => parse(&body).map_err(passing),
            Err(refused) => Err(RefreshFailure {
                terminal: is_final(&refused.code, refused.http_status, TEMPORARY),
                error: if refused.code == "invalid_grant" {
                    GoogleError::SignInAgain(Some(refused))
                } else {
                    GoogleError::Refused(refused)
                },
            }),
        }
    }

    /// Google's own sample of a refresh has no ID token, so one that is missing says nothing.
    fn is_this_account(&self, claims: Option<&Claims>) -> bool {
        claims.is_none_or(|claims| claims.sub == SUB)
    }
}

fn id_token(sub: &str, nonce: Option<&str>) -> String {
    let mut claims = serde_json::json!({
        "iss": "https://accounts.google.com",
        "azp": CLIENT_ID,
        "aud": CLIENT_ID,
        "sub": sub,
        "email": "person@example.com",
        "email_verified": true,
        "iat": 1_797_000_000,
        "exp": 1_797_003_600,
    });
    if let Some(nonce) = nonce {
        claims["nonce"] = nonce.into();
    }
    format!(
        "{}.{}.ZmFrZQ",
        URL_SAFE_NO_PAD.encode(r#"{"alg":"RS256","typ":"JWT"}"#),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    )
}

fn json(status: u16, body: &serde_json::Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_json(body)
}

/// The answer to a code exchange.
fn first_tokens(scope: &str, nonce: Option<&str>) -> ResponseTemplate {
    json(
        200,
        &serde_json::json!({
            "access_token": "ya29.fake-1",
            "expires_in": 3599,
            "refresh_token": "1//fake-refresh",
            "scope": scope,
            "token_type": "Bearer",
            "id_token": id_token(SUB, nonce),
        }),
    )
}

/// The answer to a refresh: Google sends no refresh token with it.
fn next_tokens(access: &str, sub: &str) -> ResponseTemplate {
    json(
        200,
        &serde_json::json!({
            "access_token": access,
            "expires_in": 3599,
            "scope": SCOPES,
            "token_type": "Bearer",
            "id_token": id_token(sub, None),
        }),
    )
}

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

fn parameters(attempt: &BrowserAttempt) -> HashMap<String, String> {
    let url = Url::parse(attempt.sign_in_url().as_str()).unwrap();
    url.query_pairs().into_owned().collect()
}

/// The browser comes back to the attempt's redirect with `query`; the page it is shown.
async fn come_back(redirect_uri: &str, query: &[(&str, &str)]) -> String {
    let url = Url::parse(redirect_uri).unwrap();
    assert_eq!(url.host_str(), Some("127.0.0.1"));
    let port = url.port().unwrap();
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(query)
        .finish();
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!("GET /?{query} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut page = String::new();
    stream.read_to_string(&mut page).await.unwrap();
    page
}

#[tokio::test]
async fn a_sign_in_sends_what_google_wants_and_the_secret_to_the_token_endpoint_alone() {
    let server = MockServer::start().await;
    let google = Google::new(&server);
    let attempt = google.start().await;
    let asked = parameters(&attempt);
    let redirect_uri = attempt.redirect_uri().to_owned();
    for (name, value) in [
        ("client_id", CLIENT_ID),
        ("response_type", "code"),
        ("redirect_uri", redirect_uri.as_str()),
        ("scope", SCOPES),
        ("code_challenge_method", "S256"),
        ("access_type", "offline"),
        ("prompt", "select_account consent"),
    ] {
        assert_eq!(asked[name], value, "{name}");
    }
    assert!(!asked.contains_key("response_mode"));
    assert!(!attempt.sign_in_url().as_str().contains("GOCSPX"));
    assert_ne!(asked["nonce"], asked["state"]);

    let answer = first_tokens(SCOPES, Some(&asked["nonce"]));
    on_token(&server, "authorization_code", answer).await;
    let finish = tokio::spawn(google.finish(attempt));
    let page = come_back(
        &redirect_uri,
        &[
            ("state", asked["state"].as_str()),
            ("iss", "https://accounts.google.com"),
            ("code", "4/0fake-code"),
            ("scope", SCOPES),
        ],
    )
    .await;
    assert!(page.contains("You're signed in"), "{page}");
    let tokens = finish.await.unwrap().unwrap();
    assert_eq!(tokens.access_token.expose_secret(), "ya29.fake-1");
    assert_eq!(tokens.refresh_token.expose_secret(), "1//fake-refresh");

    let sent = fields(&server.received_requests().await.unwrap()[0]);
    assert_eq!(sent["client_secret"], CLIENT_SECRET);
    assert_eq!(sent["code"], "4/0fake-code");
    assert_eq!(sent["redirect_uri"], redirect_uri);
    assert_eq!(
        URL_SAFE_NO_PAD.encode(Sha256::digest(sent["code_verifier"].as_bytes())),
        asked["code_challenge"]
    );
}

/// A sign-in whose code exchange gets the answer `answer` makes of the attempt's nonce.
async fn signed_in(answer: impl FnOnce(&str) -> ResponseTemplate) -> Result<(), GoogleError> {
    let server = MockServer::start().await;
    let google = Google::new(&server);
    let attempt = google.start().await;
    let asked = parameters(&attempt);
    on_token(&server, "authorization_code", answer(&asked["nonce"])).await;
    let finish = tokio::spawn(google.finish(attempt));
    come_back(
        &asked["redirect_uri"],
        &[("state", asked["state"].as_str()), ("code", "4/0fake-code")],
    )
    .await;
    finish.await.unwrap().map(|_| ())
}

#[tokio::test]
async fn a_sign_in_without_drive_or_with_another_nonce_is_refused() {
    let fewer = signed_in(|nonce| first_tokens("openid email", Some(nonce))).await;
    assert!(
        matches!(
            &fewer,
            Err(GoogleError::Auth(Error::PermissionsNotGranted { missing })) if missing == &[DRIVE]
        ),
        "{fewer:?}"
    );
    for (nonce, why) in [(Some("somebody-elses"), "another"), (None, "none")] {
        let refused = signed_in(|_| first_tokens(SCOPES, nonce)).await;
        assert!(
            matches!(
                refused,
                Err(GoogleError::Auth(Error::InvalidResponse {
                    reason: "the ID token is not this sign-in's"
                }))
            ),
            "{why}: {refused:?}"
        );
    }
}

/// An answer to a code exchange without one of its fields.
fn without(field: &str, nonce: &str) -> ResponseTemplate {
    let mut answer = serde_json::json!({
        "access_token": "ya29.fake-1",
        "expires_in": 3599,
        "refresh_token": "1//fake-refresh",
        "scope": SCOPES,
        "token_type": "Bearer",
        "id_token": id_token(SUB, Some(nonce)),
    });
    answer.as_object_mut().unwrap().remove(field);
    json(200, &answer)
}

#[tokio::test]
async fn a_sign_in_without_an_id_token_or_a_refresh_token_gives_nothing() {
    for (field, why) in [
        ("id_token", "the sign-in gave no ID token"),
        ("refresh_token", "the sign-in gave no refresh token"),
    ] {
        let refused = signed_in(|nonce| without(field, nonce)).await;
        assert!(
            matches!(
                refused,
                Err(GoogleError::Auth(Error::InvalidResponse { reason })) if reason == why
            ),
            "{field}: {refused:?}"
        );
    }
}

/// The browser ran on another computer: its last page did not load there, and the user pastes that
/// page's address.
#[tokio::test]
async fn a_pasted_redirect_signs_in_as_the_browsers_own_would() {
    let server = MockServer::start().await;
    let google = Google::new(&server);
    let attempt = google.start().await;
    let asked = parameters(&attempt);
    let answer = first_tokens(SCOPES, Some(&asked["nonce"]));
    on_token(&server, "authorization_code", answer).await;
    let pasted = attempt.pasted_redirect();
    assert_eq!(format!("{pasted:?}"), "PastedRedirect { .. }");
    let (redirect_uri, state) = (&asked["redirect_uri"], &asked["state"]);
    let good = format!("{redirect_uri}/?state={state}&code=4/0fake-code&scope=openid%20email");
    let finish = tokio::spawn(google.finish(attempt));

    // A wrong one is told and changes nothing.
    for wrong in [
        "4/0fake-code".to_owned(),
        good.replace(state.as_str(), "of-another-attempt"),
        good.replace("127.0.0.1", "192.0.2.1"),
    ] {
        assert!(
            matches!(pasted.submit(&wrong), Err(NotTaken::NotTheRedirect { .. })),
            "{wrong}"
        );
    }
    assert!(!finish.is_finished());
    pasted.submit(&format!(" {good}\n")).unwrap();
    let tokens = finish.await.unwrap().unwrap();
    assert_eq!(tokens.access_token.expose_secret(), "ya29.fake-1");
    let sent = fields(&server.received_requests().await.unwrap()[0]);
    assert_eq!(sent["code"], "4/0fake-code");
    // The redirect counts once.
    assert_eq!(pasted.submit(&good), Err(NotTaken::Over));
}

#[tokio::test]
async fn a_pasted_refusal_and_a_cancelled_attempt_end_the_sign_in() {
    let server = MockServer::start().await;
    let google = Google::new(&server);
    let attempt = google.start().await;
    let asked = parameters(&attempt);
    let refused = format!(
        "{}/?error=access_denied&state={}",
        asked["redirect_uri"], asked["state"]
    );
    let pasted = attempt.pasted_redirect();
    // Before anybody waits for it, too; and there is room for one.
    pasted.submit(&refused).unwrap();
    assert_eq!(pasted.clone().submit(&refused), Err(NotTaken::Over));
    let result = google.finish(attempt).await;
    assert!(
        matches!(&result, Err(GoogleError::Refused(error)) if error.code == "access_denied"),
        "{result:?}"
    );

    let google = Google::new(&server);
    let attempt = google.start().await;
    let asked = parameters(&attempt);
    let pasted = attempt.pasted_redirect();
    attempt.cancel_handle().cancel();
    let result = google.finish(attempt).await;
    assert!(
        matches!(result, Err(GoogleError::Auth(Error::Aborted))),
        "{result:?}"
    );
    let late = format!("{}/?code=c&state={}", asked["redirect_uri"], asked["state"]);
    assert_eq!(pasted.submit(&late), Err(NotTaken::Over));
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_user_who_declines_is_told_so_and_nothing_is_asked() {
    let server = MockServer::start().await;
    let google = Google::new(&server);
    let attempt = google.start().await;
    let asked = parameters(&attempt);
    let finish = tokio::spawn(google.finish(attempt));
    let page = come_back(
        &asked["redirect_uri"],
        &[
            ("state", asked["state"].as_str()),
            ("error", "access_denied"),
        ],
    )
    .await;
    assert!(page.contains("Google said: access_denied"), "{page}");
    let result = finish.await.unwrap();
    assert!(
        matches!(&result, Err(GoogleError::Refused(error)) if error.code == "access_denied"),
        "{result:?}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

/// Quotes every field it was sent.
struct Quoting;

impl Respond for Quoting {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let sent = fields(request);
        let quoted: Vec<&str> = sent.values().map(String::as_str).collect();
        let encoded = String::from_utf8_lossy(&request.body);
        json(
            401,
            &serde_json::json!({
                "error": "invalid_client",
                "error_description": format!("Not valid: {} {encoded}", quoted.join(" ")),
            }),
        )
    }
}

fn session(google: Google) -> (Session<Google>, Arc<Mutex<usize>>) {
    let rotations = Arc::new(Mutex::new(0));
    let counted = Arc::clone(&rotations);
    let refresh_token = RefreshToken::new("1//fake-refresh".to_owned());
    let session = Session::new(google, refresh_token, None, move |_| {
        *counted.lock().unwrap() += 1;
    });
    (session, rotations)
}

#[tokio::test]
async fn neither_the_client_secret_nor_the_refresh_token_comes_back_in_an_error() {
    let server = MockServer::start().await;
    on_token(&server, "refresh_token", Quoting).await;
    let (session, _) = session(Google::new(&server));
    let error = session.current().await.unwrap_err();
    let shown = format!("{error:?}");
    for secret in ["GOCSPX", "fake/secret", "fake%2Fsecret", "fake-refresh"] {
        assert!(!shown.contains(secret), "{secret}: {shown}");
    }
    assert!(shown.contains("Not valid: ") && shown.contains(CLIENT_ID));
    // A wrong client secret does not get better by asking again.
    assert!(session.is_stopped().await);
}

#[tokio::test]
async fn one_refresh_token_serves_every_refresh() {
    let server = MockServer::start().await;
    let (session, rotations) = session(Google::new(&server));
    on_token(&server, "refresh_token", next_tokens("ya29.fake-1", SUB)).await;
    let (first, issue) = session.current().await.unwrap();
    assert_eq!((first.expose_secret(), issue), ("ya29.fake-1", 1));
    on_token(&server, "refresh_token", next_tokens("ya29.fake-2", SUB)).await;
    session.refresh_after_rejection(issue).await.unwrap();
    let (second, issue) = session.current().await.unwrap();
    assert_eq!((second.expose_secret(), issue), ("ya29.fake-2", 2));
    assert_eq!(*rotations.lock().unwrap(), 0);
    for request in server.received_requests().await.unwrap() {
        let sent = fields(&request);
        assert_eq!(sent["refresh_token"], "1//fake-refresh");
        assert_eq!(sent["client_secret"], CLIENT_SECRET);
        assert!(!sent.contains_key("scope"));
    }
}

/// After 7 days for a project in "Testing", after six months without use, and when the user took
/// the access back: <https://developers.google.com/identity/protocols/oauth2#expiration>.
#[tokio::test]
async fn an_ended_refresh_token_asks_for_a_new_sign_in_once() {
    let server = MockServer::start().await;
    let ended = serde_json::json!({
        "error": "invalid_grant",
        "error_description": "Token has been expired or revoked.",
    });
    on_token(&server, "refresh_token", json(400, &ended)).await;
    let (session, _) = session(Google::new(&server));
    for _ in 0..2 {
        let error = session.current().await.unwrap_err();
        assert!(
            matches!(&error, GoogleError::SignInAgain(Some(said)) if said.message.contains("expired")),
            "{error:?}"
        );
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_refresh_for_another_google_account_is_not_used() {
    let server = MockServer::start().await;
    let other = next_tokens("ya29.other", "200000000000000000002");
    on_token(&server, "refresh_token", other).await;
    let (session, _) = session(Google::new(&server));
    let error = session.current().await.unwrap_err();
    assert!(matches!(error, GoogleError::AnotherAccount), "{error:?}");
}

/// The shape of Google's own sample: no refresh token and no ID token.
#[tokio::test]
async fn a_refresh_without_an_id_token_is_taken() {
    let server = MockServer::start().await;
    let sample = serde_json::json!({
        "access_token": "ya29.fake-1",
        "expires_in": 3920,
        "scope": DRIVE,
        "token_type": "Bearer",
    });
    on_token(&server, "refresh_token", json(200, &sample)).await;
    let (session, _) = session(Google::new(&server));
    let (token, _) = session.current().await.unwrap();
    assert_eq!(token.expose_secret(), "ya29.fake-1");
}

/// Too many requests is no reason to sign the user out, whichever way it is told.
#[tokio::test]
async fn a_rate_limit_does_not_end_the_sign_in() {
    let server = MockServer::start().await;
    let (session, _) = session(Google::new(&server));
    for field in ["error", "error_code"] {
        let limited = serde_json::json!({ field: "rate_limit_exceeded" });
        on_token(&server, "refresh_token", json(403, &limited)).await;
        session.current().await.unwrap_err();
        assert!(!session.is_stopped().await, "{field}");
    }
    on_token(&server, "refresh_token", next_tokens("ya29.fake-1", SUB)).await;
    session.current().await.unwrap();
}
