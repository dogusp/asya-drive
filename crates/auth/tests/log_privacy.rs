//! What signing in writes to the log: ports, statuses, codes and fixed sentences, never a secret or
//! an address.
//!
//! A program of its own with one test: `tracing` remembers for every log line whether anyone
//! listens, so a test beside it without a subscriber could switch a line off for this one.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a panic is how a test fails"
)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use asya_drive_auth::http::{Reach, Throttle, Timing, build_client};
use asya_drive_auth::{
    Authorization, BrowserAttempt, DeviceAttempt, Endpoint, Error, Fewer, IdClaims, LoopbackHost,
    OAuthError, Provider, RefreshFailure, RefreshToken, Session, SessionError, SignedIn,
    TokenAnswer, VerificationAddresses, id_token_claims, parse_token_answer,
};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use tracing::field::{Field, Visit};
use tracing::span;
use url::Url;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Keeps every event of this crate, at every level, one per line.
struct Lines(Arc<Mutex<String>>);

struct Fields<'a>(&'a mut String);

impl Visit for Fields<'_> {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = write!(self.0, "{field}={value:?} ");
    }
}

impl tracing::Subscriber for Lines {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.target().starts_with("asya_drive_auth")
    }
    fn new_span(&self, attributes: &span::Attributes<'_>) -> span::Id {
        let mut lines = self.0.lock().unwrap();
        attributes.record(&mut Fields(&mut lines));
        lines.push('\n');
        span::Id::from_u64(1)
    }
    fn record(&self, _: &span::Id, values: &span::Record<'_>) {
        values.record(&mut Fields(&mut self.0.lock().unwrap()));
    }
    fn record_follows_from(&self, _: &span::Id, _: &span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        let mut lines = self.0.lock().unwrap();
        event.record(&mut Fields(&mut lines));
        lines.push('\n');
    }
    fn enter(&self, _: &span::Id) {}
    fn exit(&self, _: &span::Id) {}
}

const TIMING: Timing = Timing {
    retry_base: Duration::from_millis(5),
    retry_cap: Duration::from_millis(20),
    max_retry_after: Duration::from_secs(2),
    min_retry_wait: Duration::from_millis(5),
    poll_second: Duration::from_millis(10),
};

/// Every secret of the fake server and of the forms begins with this.
const MARK: &str = "SECRET";
const CLIENT: &[(&str, &str)] = &[("client_id", "the-app"), ("client_secret", "SECRETclient")];
const DEVICE_PAGE: VerificationAddresses = VerificationAddresses {
    known: &[("sign-in.example", "/device")],
    refusal: "another address",
};

#[derive(Debug)]
enum Failed {
    Here,
    Refused,
    SignInAgain,
}

impl From<Error> for Failed {
    fn from(_: Error) -> Self {
        Self::Here
    }
}

impl SessionError for Failed {
    fn code(&self) -> &'static str {
        "failed"
    }
    fn replay(&self) -> Option<Self> {
        None
    }
    fn sign_in_again() -> Self {
        Self::SignInAgain
    }
    fn another_account() -> Self {
        Self::SignInAgain
    }
    fn is_sign_in_again(&self) -> bool {
        matches!(self, Self::SignInAgain)
    }
}

#[derive(Deserialize)]
struct Claims {
    sub: String,
    #[serde(default)]
    nonce: Option<String>,
}

impl IdClaims for Claims {
    fn nonce(&self) -> Option<&str> {
        self.nonce.as_deref()
    }
}

fn parse(body: &[u8]) -> Result<TokenAnswer<Claims>, Failed> {
    let answer = parse_token_answer(body, |_| Vec::new(), Fewer::Refuse, id_token_claims)?;
    Ok(answer)
}

struct Fake {
    http: reqwest::Client,
    authorize: Url,
    token: Url,
    device: Url,
}

impl Fake {
    fn new(server: &MockServer) -> Self {
        let base = Url::parse(&format!("{}/", server.uri())).unwrap();
        Self {
            http: build_client("asya-drive/test", Reach::TestServer).unwrap(),
            authorize: base.join("authorize").unwrap(),
            token: base.join("token").unwrap(),
            device: base.join("device").unwrap(),
        }
    }

    fn endpoint<'a>(&'a self, url: &'a Url) -> Endpoint<'a> {
        Endpoint {
            http: &self.http,
            url,
            timing: &TIMING,
        }
    }

    async fn start(&self) -> (BrowserAttempt, HashMap<String, String>) {
        let attempt = BrowserAttempt::start(&Authorization {
            provider: "Example",
            address: &self.authorize,
            client_id: "the-app",
            scope: "openid files",
            response_mode: None,
            redirect: LoopbackHost::Ipv4,
            nonce: true,
            more: &[("login_hint", "SECRETperson@example.com")],
        })
        .await
        .unwrap();
        let url = Url::parse(attempt.sign_in_url().as_str()).unwrap();
        (attempt, url.query_pairs().into_owned().collect())
    }

    async fn finish(&self, attempt: BrowserAttempt) -> Result<SignedIn<Claims>, Failed> {
        attempt
            .finish(
                |_| Failed::Refused,
                |approved| async move {
                    approved
                        .exchange::<_, OAuthError, _>(
                            &self.endpoint(&self.token),
                            CLIENT,
                            &[],
                            parse,
                        )
                        .await?
                        .map_err(|_| Failed::Refused)
                },
            )
            .await
    }
}

impl Provider for Fake {
    type Error = Failed;
    type Claims = Claims;
    type Others = ();

    async fn refresh(
        &self,
        refresh_token: &RefreshToken,
        throttle: &Throttle,
    ) -> Result<TokenAnswer<Claims>, RefreshFailure<Failed>> {
        let failed = |error| RefreshFailure {
            error,
            terminal: false,
        };
        let answer = self
            .endpoint(&self.token)
            .refresh::<OAuthError>(CLIENT, refresh_token, &[], throttle)
            .await;
        match answer {
            Ok(Ok(body)) => parse(&body).map_err(failed),
            Ok(Err(_)) => Err(RefreshFailure {
                error: Failed::Refused,
                terminal: true,
            }),
            Err(error) => Err(failed(error.into())),
        }
    }

    fn is_this_account(&self, claims: Option<&Claims>) -> bool {
        claims.is_none_or(|claims| claims.sub == "SECRETme")
    }
}

/// Tokens for whom `sub` names, with the ID token's `nonce`.
fn tokens(sub: &str, nonce: Option<&str>) -> ResponseTemplate {
    let claims = serde_json::json!({ "sub": sub, "nonce": nonce });
    let id_token = format!(
        "{}.{}.SECRETsignature",
        URL_SAFE_NO_PAD.encode("{}"),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    ResponseTemplate::new(200).set_body_json(serde_json::json!({
        "access_token": "SECRETaccess",
        "expires_in": 3599,
        "refresh_token": "SECRETrefresh",
        "token_type": "Bearer",
        "id_token": id_token,
    }))
}

/// Refuses and quotes everything it was sent.
struct Quoting;

impl Respond for Quoting {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": "invalid_grant",
            "error_description": format!("SECRETwords {}", String::from_utf8_lossy(&request.body)),
        }))
    }
}

async fn once(server: &MockServer, grant: &str, answer: impl Respond + 'static) {
    Mock::given(method("POST"))
        .and(path("/token"))
        .and(body_string_contains(grant))
        .respond_with(answer)
        .up_to_n_times(1)
        .expect(1)
        .mount(server)
        .await;
}

/// Sends the listener a request for `target`.
async fn browse(redirect_uri: &str, target: &str) {
    let host = redirect_uri.strip_prefix("http://").unwrap();
    let mut stream = TcpStream::connect(host).await.unwrap();
    let request = format!("GET {target} HTTP/1.1\r\nHost: {host}\r\nCookie: SECRETcookie\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut page = Vec::new();
    stream.read_to_end(&mut page).await.unwrap();
}

/// The values of a sign-in address that no line may hold.
fn secrets_of(asked: &HashMap<String, String>) -> Vec<String> {
    ["state", "nonce", "code_challenge"]
        .into_iter()
        .map(|name| asked[name].clone())
        .collect()
}

#[allow(
    clippy::too_many_lines,
    reason = "one sign-in from its start to its log"
)]
#[tokio::test]
async fn signing_in_logs_no_secret() {
    let logged = Arc::new(Mutex::new(String::new()));
    tracing::subscriber::set_global_default(Lines(Arc::clone(&logged))).unwrap();
    let server = MockServer::start().await;
    let mut unwanted = vec![MARK.to_owned()];

    // In a browser: requests that are not the redirect, then the redirect.
    let fake = Fake::new(&server);
    let (attempt, asked) = fake.start().await;
    unwanted.extend(secrets_of(&asked));
    let (redirect, state) = (asked["redirect_uri"].clone(), asked["state"].clone());
    once(
        &server,
        "grant_type=authorization_code",
        tokens("SECRETme", Some(&asked["nonce"])),
    )
    .await;
    let finish = tokio::spawn(async move { fake.finish(attempt).await });
    browse(&redirect, "/SECRETpath?code=SECRETcode").await;
    browse(&redirect, "/?code=SECRETcode&state=SECRETstate").await;
    browse(&redirect, &format!("/?code=SECRETcode&state={state}")).await;
    assert!(finish.await.unwrap().is_ok());

    // Pasted, first a wrong address; the provider refuses the code and quotes the request.
    let fake = Fake::new(&server);
    let (attempt, asked) = fake.start().await;
    unwanted.extend(secrets_of(&asked));
    let pasted = attempt.pasted_redirect();
    once(&server, "grant_type=authorization_code", Quoting).await;
    let (redirect, state) = (&asked["redirect_uri"], &asked["state"]);
    pasted
        .submit(&format!("{redirect}/?code=SECRETcode&state=SECRETstate"))
        .unwrap_err();
    pasted
        .submit(&format!("{redirect}/?code=SECRETcode&state={state}"))
        .unwrap();
    assert!(matches!(fake.finish(attempt).await, Err(Failed::Refused)));

    // With a device code: pending, slower, there.
    Mock::given(method("POST"))
        .and(path("/device"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "device_code": "SECRETdevice",
            "user_code": "SECRET-1234",
            "verification_uri": "https://sign-in.example/device",
            "expires_in": 900,
            "interval": 1,
        })))
        .mount(&server)
        .await;
    for code in ["authorization_pending", "slow_down"] {
        let answer = serde_json::json!({ "error": code, "error_description": "SECRETwords" });
        let answer = ResponseTemplate::new(400).set_body_json(answer);
        once(&server, "device_code", answer).await;
    }
    once(&server, "device_code", tokens("SECRETme", None)).await;
    let form = [("client_id", "the-app"), ("scope", "openid files")];
    let started =
        DeviceAttempt::start::<OAuthError>(&fake.endpoint(&fake.device), &form, &DEVICE_PAGE).await;
    let signed_in = started
        .unwrap()
        .unwrap()
        .finish::<_, OAuthError, _>(&fake.endpoint(&fake.token), CLIENT, parse)
        .await;
    let signed_in = signed_in.unwrap().unwrap();

    // Refreshes: told to wait, then rotated; another account's; refused with a quote.
    let new_session = |server: &MockServer| {
        let token = RefreshToken::new("SECRETstored".to_owned());
        Session::new(Fake::new(server), token, None, |_| {})
    };
    let wait = ResponseTemplate::new(429).insert_header("Retry-After", "0");
    once(&server, "grant_type=refresh_token", wait).await;
    once(
        &server,
        "grant_type=refresh_token",
        tokens("SECRETme", None),
    )
    .await;
    new_session(&server).current().await.unwrap();
    once(
        &server,
        "grant_type=refresh_token",
        tokens("SECRETshe", None),
    )
    .await;
    new_session(&server).current().await.unwrap_err();
    once(&server, "grant_type=refresh_token", Quoting).await;
    let first = (signed_in.access_token, signed_in.refresh_at);
    let session = Session::new(
        Fake::new(&server),
        signed_in.refresh_token,
        Some(first),
        |_| {},
    );
    let refused = session.refresh_after_rejection(0).await;
    assert!(matches!(refused, Err(Failed::Refused)), "{refused:?}");

    // The PKCE verifiers are known from what was sent.
    for request in server.received_requests().await.unwrap() {
        for (name, value) in url::form_urlencoded::parse(&request.body) {
            if name == "code_verifier" {
                unwanted.push(value.into_owned());
            }
        }
    }
    assert_eq!(unwanted.len(), 1 + 2 * 3 + 2);

    let lines = logged.lock().unwrap().clone();
    // The lines that say the most were there to be looked at.
    for line in [
        "browser sign-in started",
        "ignored a request to the sign-in listener",
        "a pasted address was not taken",
        "a pasted redirect was taken",
        "the provider asked to wait",
        "refreshing the access token",
        "a refresh signed in as another account",
        "the session stopped",
    ] {
        assert!(lines.contains(line), "{line}: {lines}");
    }
    for secret in &unwanted {
        assert!(!lines.contains(secret.as_str()), "{secret}: {lines}");
    }
}
