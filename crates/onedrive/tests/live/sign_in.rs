//! The test accounts' sign-in as the live tests keep it: in the Secret Service alone, read and
//! written with `secret-tool`. The engine's live tests (`crates/engine/tests/live.rs`) use this file
//! too, so one sign-in in the browser serves both.

use std::io::Write as _;
use std::process::{Command, Stdio};
use std::sync::mpsc;

use asya_drive_onedrive::{
    AccountIdentity, AccountKind, ClientId, Graph, OAuthClient, RefreshToken, Session,
};

use crate::{test_drive, told::told};

const SECRET_APPLICATION: &str = "asya-drive-live-tests";

/// `Ok(None)` (and a note) unless live tests are switched on; an error naming the missing
/// setting when they are but no test account is named. From then on this program has the account
/// alone ([`test_drive::alone`]).
pub(crate) fn live_account() -> Result<Option<AccountKind>, String> {
    if std::env::var("ASYA_DRIVE_LIVE").as_deref() != Ok("1") {
        eprintln!("ASYA_DRIVE_LIVE is not 1: live test not run");
        return Ok(None);
    }
    let kind = match std::env::var("ASYA_DRIVE_LIVE_ACCOUNT").as_deref() {
        Ok("personal") => AccountKind::Personal,
        Ok("work") => AccountKind::WorkOrSchool,
        _ => return Err("ASYA_DRIVE_LIVE=1 needs ASYA_DRIVE_LIVE_ACCOUNT=personal or ASYA_DRIVE_LIVE_ACCOUNT=work, the test account to use".to_owned()),
    };
    test_drive::alone(account_attribute(kind))?;
    Ok(Some(kind))
}

pub(crate) fn account_attribute(kind: AccountKind) -> &'static str {
    match kind {
        AccountKind::Personal => "personal",
        AccountKind::WorkOrSchool => "work",
    }
}

pub(crate) fn client() -> OAuthClient {
    let id = match std::env::var("ASYA_DRIVE_LIVE_CLIENT_ID") {
        Ok(text) => ClientId::parse(text.trim()).expect("ASYA_DRIVE_LIVE_CLIENT_ID is not a GUID"),
        Err(_) => ClientId::builtin(),
    };
    OAuthClient::new(id).unwrap()
}

pub(crate) fn store_secret(kind: AccountKind, item: &str, value: &[u8]) {
    let mut child = Command::new("secret-tool")
        .args([
            "store",
            "--label",
            &format!(
                "Asya Drive live tests: {} account, {item}",
                account_attribute(kind)
            ),
            "application",
            SECRET_APPLICATION,
            "account",
            account_attribute(kind),
            "item",
            item,
        ])
        .stdin(Stdio::piped())
        .spawn()
        .expect("secret-tool (libsecret) is needed for the live tests");
    child.stdin.take().unwrap().write_all(value).unwrap();
    assert!(child.wait().unwrap().success(), "secret-tool store failed");
}

pub(crate) fn stored_secret(kind: AccountKind, item: &str) -> Result<String, String> {
    let output = Command::new("secret-tool")
        .args([
            "lookup",
            "application",
            SECRET_APPLICATION,
            "account",
            account_attribute(kind),
            "item",
            item,
        ])
        .output()
        .map_err(|error| {
            format!("secret-tool (libsecret) is needed for the live tests: {error}")
        })?;
    if !output.status.success() || output.stdout.is_empty() {
        return Err(format!(
            "no stored {item} for the {} test account: run live_browser_sign_in of crates/onedrive first",
            account_attribute(kind)
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| format!("the stored {item} is not text"))
}

pub(crate) fn store_refresh_token(kind: AccountKind, token: &RefreshToken) {
    store_secret(kind, "refresh-token", token.expose_secret().as_bytes());
}

/// The identity the sign-in stored.
pub(crate) fn stored_identity(kind: AccountKind) -> Result<AccountIdentity, String> {
    // Not with serde's own words, which may quote it.
    serde_json::from_str(&stored_secret(kind, "identity")?)
        .map_err(|_| "the stored identity is not valid".to_owned())
}

/// The account of the stored sign-in, once Microsoft says that it still is that account with that
/// drive: for the tests that write.
pub(crate) async fn same_account(kind: AccountKind) -> Result<(Graph, AccountIdentity), String> {
    let (session, stored, _) = stored_session(kind)?;
    let graph = Graph::new(session);
    let now = graph.account_identity().await;
    let now = now.map_err(|error| format!("the account: {}", told(&error)))?;
    let is_same = stored.ensure_same_account(&now).is_ok()
        && now.kind() == kind
        && now.drive_id() == stored.drive_id();
    if is_same {
        Ok((graph, now))
    } else {
        Err("the stored sign-in is of another account or drive now: nothing was done".to_owned())
    }
}

/// A session from the stored token and identity; rotated tokens are stored again right away.
pub(crate) fn stored_session(
    kind: AccountKind,
) -> Result<(Session, AccountIdentity, mpsc::Receiver<RefreshToken>), String> {
    let identity = stored_identity(kind)?;
    let token = RefreshToken::new(stored_secret(kind, "refresh-token")?);
    let (sender, receiver) = mpsc::channel();
    let oauth = client();
    let client_id = *oauth.client_id();
    let session = Session::from_refresh_token(oauth, &client_id, token, &identity, move |token| {
        store_refresh_token(kind, token);
        let _ = sender.send(token.clone());
    })
    .map_err(|error| format!("the stored sign-in cannot be used: {error}"))?;
    Ok((session, identity, receiver))
}
