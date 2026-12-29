//! Signing in with the test account, and what Google really answers at sign-in (ARCHITECTURE §5,
//! "Google sign-in", lists what these have to show). `stored.rs` keeps what comes of it.

use std::time::SystemTime;

use asya_drive_auth::http::{Reach, Throttle, Timing, build_client};
use asya_drive_auth::{Endpoint, OAuthError, id_token_claims};
use asya_drive_gdrive::{
    BrowserSignIn, ClientProblem, Error, GoogleClient, GoogleDrive, RefreshToken, Session,
    parse_client_secret,
};
use serde_json::Value;
use url::Url;

use super::Told as _;
use super::stored::{client, client_id, session, session_of, store, stored};

/// Ends the sign-in, stores it, and reads the account with it.
async fn finish(attempt: BrowserSignIn) {
    let new = attempt.finish().await.told();
    let seconds = |time: SystemTime| {
        time.duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            .to_string()
    };
    let time = new.time();
    let mut signed_in = seconds(time.at);
    if let Some(ends) = time.ends {
        signed_in = format!("{signed_in} {}", seconds(ends));
    }
    store("refresh-token", new.refresh_token().expose_secret());
    store("subject", new.subject());
    store("signed-in", &signed_in);
    eprintln!(
        "signed in: an e-mail address came: {}; Google says when it ends: {}",
        new.email().is_some(),
        time.ends.is_some()
    );
    let session = Session::new(new, |token| store("refresh-token", token.expose_secret()));
    let drive = GoogleDrive::new(std::sync::Arc::new(session)).told();
    drive.identity().await.told();
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, the Google test account and a person at the browser"]
async fn live_sign_in_browser() {
    if !super::is_live() {
        return;
    }
    let attempt = client().start_sign_in(None).await.told();
    assert_eq!(attempt.sign_in_url().host(), "accounts.google.com");
    eprintln!(
        "Open this address and sign in with the Google test account:\n{}",
        attempt.sign_in_url().as_str()
    );
    finish(attempt).await;
}

/// As on a computer without a browser. Open the address in a browser on **another** computer (here
/// it would come back by itself) and paste the address of its last page, which cannot load.
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1, the Google test account and a person at another computer"]
async fn live_sign_in_pasted() {
    if !super::is_live() {
        return;
    }
    let attempt = client().start_sign_in(None).await.told();
    eprintln!(
        "Open this address on another computer, sign in with the Google test account and paste the \
         address of the last page here:\n{}",
        attempt.sign_in_url().as_str()
    );
    let pasted = attempt.pasted_redirect();
    // A thread of its own, not Tokio's: it ends with the program if nothing is ever pasted.
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            match pasted.submit(&line) {
                Ok(()) => return,
                Err(why) => eprintln!("{why}"),
            }
        }
    });
    finish(attempt).await;
}

#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the Google test account"]
async fn live_a_refreshed_session_is_the_same_account() {
    if !super::is_live() {
        return;
    }
    let session = session();
    let drive = GoogleDrive::new(std::sync::Arc::new(session.clone())).told();
    let first = drive.identity().await.told();
    session.refresh_now().await.told();
    let second = drive.identity().await.told();
    assert!(first.user_id == second.user_id && first.root == second.root);
    assert!(!session.is_stopped().await);
}

/// The error the window explains with "copy the secret again".
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the Google test account"]
async fn live_a_wrong_client_secret_is_told_as_such() {
    if !super::is_live() {
        return;
    }
    let wrong = parse_client_secret("GOCSPX-wrong").unwrap();
    let session = session_of(GoogleClient::new(client_id(), wrong).told());
    let error = session.refresh_now().await.unwrap_err();
    assert!(
        matches!(
            error,
            Error::ClientRefused {
                problem: ClientProblem::SecretReplacedOrGone,
                ..
            }
        ),
        "{}",
        error.code()
    );
}

/// Prints what Google's pages leave open: names of fields and codes, never a value.
#[tokio::test]
#[ignore = "live: needs ASYA_DRIVE_LIVE=1 and the Google test account"]
async fn live_what_the_token_endpoint_answers() {
    if !super::is_live() {
        return;
    }
    let http = build_client("asya-drive-live-tests", Reach::HttpsOnly).unwrap();
    let url = Url::parse("https://oauth2.googleapis.com/token").unwrap();
    let endpoint = Endpoint {
        http: &http,
        url: &url,
        timing: &Timing::PRODUCTION,
    };
    let (id, secret) = (client_id(), stored("client-secret"));
    let (good, made_up) = (
        RefreshToken::new(stored("refresh-token")),
        RefreshToken::new("1//made-up".to_owned()),
    );
    let whole = [
        ("client_id", id.as_str()),
        ("client_secret", secret.as_str()),
    ];
    let throttle = Throttle::default();
    for (what, client, token) in [
        ("a refresh", &whole[..], &good),
        ("without the client secret", &whole[..1], &good),
        ("a made-up refresh token", &whole[..], &made_up),
    ] {
        let answer = endpoint
            .refresh::<OAuthError>(client, token, &[], &throttle)
            .await
            .unwrap();
        match answer {
            Ok(body) => {
                assert_ne!(what, "a made-up refresh token");
                let body: Value = serde_json::from_slice(&body).unwrap();
                if let Some(rotated) = body["refresh_token"].as_str() {
                    store("refresh-token", rotated);
                }
                let names: Vec<&String> = body.as_object().unwrap().keys().collect();
                eprintln!("{what}: taken, with {names:?}");
                if let Some(token) = body["id_token"].as_str() {
                    let claims: Value = id_token_claims(token).unwrap();
                    let names: Vec<&String> = claims.as_object().unwrap().keys().collect();
                    eprintln!("  the ID token has {names:?}, iss {}", claims["iss"]);
                }
            }
            Err(refused) => {
                eprintln!(
                    "{what}: refused, {:?} {} {:?}",
                    refused.http_status, refused.code, refused.subtype
                );
                assert_ne!(what, "a refresh");
                if what == "a made-up refresh token" {
                    assert_eq!(refused.code, "invalid_grant");
                }
            }
        }
    }
}
