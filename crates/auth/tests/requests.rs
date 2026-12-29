//! What every request to a sign-in endpoint keeps to, whichever provider it goes to.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "test helpers: a panic is how a test fails"
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use asya_drive_auth::http::{BODY_CAP, Reach, Throttle, Timing, build_client};
use asya_drive_auth::{Body, Endpoint, Error, OAuthError, RefreshToken};
use tokio::io::AsyncReadExt as _;
use tokio::net::TcpListener;
use url::Url;
use wiremock::matchers::method;
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate};

/// Short waits; no answer in here asks for one.
const TIMING: Timing = Timing {
    retry_base: Duration::from_millis(5),
    retry_cap: Duration::from_millis(20),
    max_retry_after: Duration::from_secs(2),
    min_retry_wait: Duration::from_millis(5),
    poll_second: Duration::from_millis(10),
};

async fn post(address: &str, form: &[(&str, &str)]) -> Result<Result<Body, OAuthError>, Error> {
    let http = build_client("asya-drive/test", Reach::TestServer).unwrap();
    let url = Url::parse(address).unwrap();
    let endpoint = Endpoint {
        http: &http,
        url: &url,
        timing: &TIMING,
    };
    endpoint.post(form, &Throttle::default()).await
}

async fn answering(answer: impl Respond + 'static) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(answer)
        .mount(&server)
        .await;
    server
}

/// A code works once, and a refresh token may: neither is sent again after a server's error.
#[tokio::test]
async fn a_server_error_is_not_asked_again() {
    for status in [500, 502, 504] {
        let server = answering(ResponseTemplate::new(status)).await;
        let result = post(&server.uri(), &[("code", "fake-code")]).await;
        assert!(
            matches!(result, Err(Error::Status { status: told }) if told == status),
            "{result:?}"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

/// The same after a connection that broke: the request may have arrived.
#[tokio::test]
async fn a_broken_connection_is_not_tried_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}/token", listener.local_addr().unwrap());
    let connections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&connections);
    let server = tokio::spawn(async move {
        loop {
            let (mut stream, _) = listener.accept().await.unwrap();
            counted.fetch_add(1, Ordering::SeqCst);
            let mut some = [0; 64];
            let _ = stream.read(&mut some).await;
        }
    });
    let result = post(&address, &[("refresh_token", "fake-refresh")]).await;
    assert!(matches!(result, Err(Error::Offline { .. })), "{result:?}");
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn an_answer_over_the_cap_is_refused() {
    let server = answering(ResponseTemplate::new(200).set_body_bytes(vec![b' '; BODY_CAP])).await;
    let body = post(&server.uri(), &[]).await.unwrap().unwrap();
    assert_eq!(body.len(), BODY_CAP);

    let too_much = vec![b' '; BODY_CAP + 1];
    let server = answering(ResponseTemplate::new(200).set_body_bytes(too_much)).await;
    let result = post(&server.uri(), &[]).await;
    assert!(
        matches!(result, Err(Error::InvalidResponse { .. })),
        "not refused"
    );
}

/// An address can hold a secret, and an error goes to the log and to "Show details".
#[tokio::test]
async fn an_offline_error_names_no_address() {
    // Bound, so no other test gets the port, and nobody listens there.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let nobody = socket.local_addr().unwrap();
    let result = post(&format!("http://{nobody}/fake-path?token=fake-token"), &[]).await;
    let Err(error @ Error::Offline { .. }) = result else {
        panic!("{result:?}");
    };
    let mut shown = format!("{error:?} {error}");
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        shown = format!("{shown} {cause:?} {cause}");
        source = cause.source();
    }
    for part in ["fake-path", "fake-token"] {
        assert!(!shown.contains(part), "{part}: {shown}");
    }
}

/// Quotes the whole form it was sent.
struct Quoting;

impl Respond for Quoting {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let fields: Vec<String> = url::form_urlencoded::parse(&request.body)
            .map(|(name, value)| format!("{name}: {value}"))
            .collect();
        ResponseTemplate::new(400).set_body_json(serde_json::json!({
            "error": "invalid_request",
            "error_description": fields.join(", "),
        }))
    }
}

/// A field this crate knows nothing of is a secret until somebody says otherwise.
#[tokio::test]
async fn only_what_is_known_to_be_public_stays_in_an_error() {
    let server = answering(Quoting).await;
    let form = [
        ("client_id", "the-app"),
        ("grant_type", "the-grant"),
        ("redirect_uri", "http://localhost:1"),
        ("scope", "openid files"),
        ("client_secret", "fake-1"),
        ("code", "fake-2"),
        ("code_verifier", "fake-3"),
        ("device_code", "fake-4"),
        ("refresh_token", "fake-5"),
        ("token", "fake-6"),
        ("client_assertion", "fake-7"),
        ("a_new_one", "fake-8"),
    ];
    let refused = post(&server.uri(), &form).await.unwrap().unwrap_err();
    assert!(
        refused.message.starts_with(
            "client_id: the-app, grant_type: the-grant, redirect_uri: http://localhost:1, \
             scope: openid files, client_secret: [removed], "
        ),
        "{refused:?}"
    );
    assert!(!refused.message.contains("fake"), "{refused:?}");
    assert_eq!(refused.message.matches("[removed]").count(), 8);
}

#[tokio::test]
async fn a_refresh_sends_its_token_and_what_the_provider_wants_besides() {
    let server = answering(ResponseTemplate::new(200)).await;
    let http = build_client("asya-drive/test", Reach::TestServer).unwrap();
    let url = Url::parse(&server.uri()).unwrap();
    let endpoint = Endpoint {
        http: &http,
        url: &url,
        timing: &TIMING,
    };
    let token = RefreshToken::new("fake/refresh".to_owned());
    let answer = endpoint
        .refresh::<OAuthError>(
            &[("client_id", "the-app")],
            &token,
            &[("scope", "a b")],
            &Throttle::default(),
        )
        .await;
    assert!(answer.unwrap().unwrap().is_empty());
    let requests = server.received_requests().await.unwrap();
    assert_eq!(
        String::from_utf8_lossy(&requests[0].body),
        "client_id=the-app&grant_type=refresh_token&refresh_token=fake%2Frefresh&scope=a+b"
    );
}
