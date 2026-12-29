//! A fake Google: the token endpoint and the few answers of the Drive API that an account needs until its
//! folder tree is there. Every id, address and secret is made up.

use std::{
    collections::HashMap,
    io::Write as _,
    os::fd::OwnedFd,
    sync::{Arc, Mutex},
};

use asya_drive_core::{Core, Google};
use asya_drive_gdrive::{AccessTokens, ClientId, ClientSecret, Error, GoogleClient, GoogleDrive};
use asya_drive_ipc::{
    Backend as _,
    types::{PROVIDER_GOOGLE, SignInError},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any};

use super::{Daemon, FakeBrowser, World, caller, started};

/// The client the user made.
pub const CLIENT_ID: &str = "123456789012-fakefakefake.apps.googleusercontent.com";
/// Another one, of the same project.
pub const OTHER_CLIENT_ID: &str = "123456789012-otherother.apps.googleusercontent.com";
/// Its secret.
pub const SECRET: &str = "GOCSPX-fake-secret-number-one";
/// The id of the clients' project.
pub const PROJECT: &str = "asya-drive-test-1";
/// The top folder of the fake drive.
pub const ROOT: &str = "ROOTFOLDERID";

const SCOPES: &str = "openid email https://www.googleapis.com/auth/drive";

/// What the fake Google knows, and how it answers.
#[derive(Debug, Clone)]
pub struct Script {
    /// The secret of each client now.
    pub secrets: HashMap<String, String>,
    /// Who picks an account on its page: 1 is `person1@example.com`.
    pub person: u8,
    /// The Google Drive API is switched off.
    pub api_off: bool,
    /// The sign-ins up to this one have ended: their refresh tokens are worth nothing any more.
    pub ended: u32,
    /// The clients made from now on can't reach it.
    pub offline: bool,
    /// For how many seconds it says a sign-in is good.
    pub lifetime: Option<u64>,
    /// Where the drive of every account is; `None`: the few answers here.
    pub drive: Option<String>,
    /// How many refresh tokens it gave.
    pub sign_ins: u32,
    /// How many times a token was refreshed.
    pub refreshes: u32,
}

/// The fake Google.
#[derive(Clone)]
pub struct FakeGoogle {
    server: Arc<MockServer>,
    browser: FakeBrowser,
    script: Arc<Mutex<Script>>,
}

impl FakeGoogle {
    /// One whose page is opened by the browser of `world`.
    pub async fn start(world: &World) -> Self {
        let secrets = [CLIENT_ID, OTHER_CLIENT_ID].map(|id| (id.to_owned(), SECRET.to_owned()));
        let google = Self {
            server: Arc::new(MockServer::start().await),
            browser: world.browser.clone(),
            script: Arc::new(Mutex::new(Script {
                secrets: HashMap::from(secrets),
                person: 1,
                api_off: false,
                ended: 0,
                offline: false,
                lifetime: None,
                drive: None,
                sign_ins: 0,
                refreshes: 0,
            })),
        };
        let answers = Answers {
            browser: google.browser.clone(),
            script: Arc::clone(&google.script),
        };
        Mock::given(any())
            .respond_with(answers)
            .mount(&google.server)
            .await;
        google
    }

    /// Reads or changes how it answers.
    pub fn script<T>(&self, with: impl FnOnce(&mut Script) -> T) -> T {
        with(&mut self.script.lock().unwrap())
    }

    /// Starts a core that has Google Drive.
    pub async fn core(&self, world: &World) -> Daemon {
        let env = world.env().await;
        started(Core::with_google(env, Arc::new(self.clone()))).await
    }
}

impl Google for FakeGoogle {
    fn client(&self, id: ClientId, secret: ClientSecret) -> Result<GoogleClient, Error> {
        let server = if self.script(|script| script.offline) {
            // Nothing listens there.
            "http://127.0.0.1:1".to_owned()
        } else {
            self.server.uri()
        };
        GoogleClient::for_tests(&format!("{server}/"), id, secret)
    }

    fn drive(&self, tokens: Arc<dyn AccessTokens>) -> Result<GoogleDrive, Error> {
        let drive = self.script(|script| script.drive.clone());
        let drive = drive.unwrap_or_else(|| self.server.uri());
        GoogleDrive::for_tests(&format!("{drive}/"), tokens)
    }
}

/// The text of the file Google offers for a client of its `kind`.
pub fn client_file(kind: &str, id: &str, secret: &str) -> String {
    json!({ kind: {
        "client_id": id,
        "project_id": PROJECT,
        "auth_uri": "https://accounts.google.com/o/oauth2/auth",
        "token_uri": "https://oauth2.googleapis.com/token",
        "client_secret": secret,
        "redirect_uris": ["http://localhost"],
    }})
    .to_string()
}

/// A file with `text`, as a caller hands it over.
pub fn file_with(text: &str) -> OwnedFd {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(text.as_bytes()).unwrap();
    file.into()
}

/// A draft of the client `id` with `secret`, for caller 1.
pub async fn draft(core: &Core, id: &str, secret: &str) -> String {
    let file = file_with(&client_file("installed", id, secret));
    let said = core.read_client_file(caller(1), file).await.unwrap();
    assert_eq!(said.client_id.as_deref(), Some(id));
    assert_eq!(said.project.as_deref(), Some(PROJECT));
    said.draft.unwrap()
}

/// Adds the account of whoever picks one on the page, with the client in `draft`.
#[allow(
    clippy::result_large_err,
    reason = "the error as the interface tells it"
)]
pub async fn add_with(daemon: &mut Daemon, draft: &str) -> Result<String, SignInError> {
    let begun = daemon.core.begin_sign_in_with_client(
        caller(1),
        PROVIDER_GOOGLE.to_owned(),
        draft.to_owned(),
    );
    let begun = begun.await.unwrap();
    daemon.events.sign_in(&begun).await.1
}

/// The same with the client of the tests.
#[allow(
    clippy::result_large_err,
    reason = "the error as the interface tells it"
)]
pub async fn try_add(daemon: &mut Daemon) -> Result<String, SignInError> {
    let draft = draft(&daemon.core, CLIENT_ID, SECRET).await;
    add_with(daemon, &draft).await
}

pub async fn add(daemon: &mut Daemon) -> String {
    try_add(daemon).await.unwrap()
}

/// Has the account file say of the first account what `change` makes of it. The daemon has stopped.
pub fn edit_account(world: &World, change: impl FnOnce(&mut Value)) {
    let mut file = world.account_file_json();
    change(&mut file["accounts"][0]);
    std::fs::write(world.account_file(), file.to_string()).unwrap();
}

struct Answers {
    browser: FakeBrowser,
    script: Arc<Mutex<Script>>,
}

fn answer(body: &Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(body)
}

fn refused(status: u16, code: &str) -> ResponseTemplate {
    let body = json!({ "error": code, "error_description": "Google's words." });
    ResponseTemplate::new(status).set_body_json(body)
}

impl Answers {
    /// What the sign-in page whose redirect is `redirect` was asked with.
    fn page(&self, redirect: &str) -> HashMap<String, String> {
        let of_page = |address: &String| {
            let url = url::Url::parse(address).unwrap();
            let asked: HashMap<String, String> = url.query_pairs().into_owned().collect();
            (asked["redirect_uri"] == redirect).then_some(asked)
        };
        let opened = self.browser.opened();
        opened.iter().rev().find_map(of_page).unwrap()
    }

    fn token(&self, request: &Request) -> ResponseTemplate {
        let asked: HashMap<String, String> = url::form_urlencoded::parse(&request.body)
            .into_owned()
            .collect();
        let mut script = self.script.lock().unwrap();
        let id = &asked["client_id"];
        if script.secrets.get(id) != Some(&asked["client_secret"]) {
            return refused(401, "invalid_client");
        }
        let person = script.person;
        let mut claims = json!({
            "iss": "https://accounts.google.com",
            "azp": id,
            "aud": id,
            "sub": format!("10000000000000000000{person}"),
            "email": format!("person{person}@example.com"),
            "email_verified": true,
            "iat": 1_797_000_000,
            "exp": 1_797_003_600,
        });
        let mut body = json!({
            "expires_in": 3599,
            "scope": SCOPES,
            "token_type": "Bearer",
        });
        if asked["grant_type"] == "authorization_code" {
            let page = self.page(&asked["redirect_uri"]);
            let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(&asked["code_verifier"]));
            if asked["code"] != "fake-code"
                || page["client_id"] != *id
                || page["code_challenge_method"] != "S256"
                || page["code_challenge"] != challenge
            {
                return refused(400, "invalid_grant");
            }
            script.sign_ins += 1;
            claims["nonce"] = page["nonce"].clone().into();
            body["access_token"] = format!("ya29.fake-{person}-{}", script.sign_ins).into();
            // It says whose it is and of which sign-in, for the refreshes.
            body["refresh_token"] = format!("1//fake-{person}-{}", script.sign_ins).into();
            if let Some(lifetime) = script.lifetime {
                body["refresh_token_expires_in"] = lifetime.into();
            }
        } else {
            script.refreshes += 1;
            let mut parts = asked["refresh_token"].split('-').skip(1);
            let owner = parts.next().unwrap().to_owned();
            let sign_in: u32 = parts.next().unwrap().parse().unwrap();
            if sign_in <= script.ended {
                return refused(400, "invalid_grant");
            }
            claims["sub"] = format!("10000000000000000000{owner}").into();
            claims["email"] = format!("person{owner}@example.com").into();
            let access = format!("ya29.fake-{owner}-again-{}", script.refreshes);
            body["access_token"] = access.into();
        }
        let part = |text: String| URL_SAFE_NO_PAD.encode(text);
        let header = r#"{"alg":"RS256","typ":"JWT"}"#.to_owned();
        let id_token = format!("{}.{}.ZmFrZQ", part(header), part(claims.to_string()));
        body["id_token"] = id_token.into();
        answer(&body)
    }
}

/// An item of person 1's drive, as Google describes it.
fn item(id: &str, name: &str, folder: bool, parent: Option<&str>) -> Value {
    let mut item = json!({
        "id": id,
        "name": name,
        "version": "1",
        "createdTime": "2020-01-01T00:00:00.000Z",
        "modifiedTime": "2020-01-01T00:00:00.000Z",
        "trashed": false,
        "explicitlyTrashed": false,
        "ownedByMe": true,
        "capabilities": { "canListChildren": true, "canDownload": true },
    });
    if folder {
        item["mimeType"] = "application/vnd.google-apps.folder".into();
    } else {
        item["mimeType"] = "text/plain".into();
        item["size"] = "1".into();
        item["md5Checksum"] = "0cc175b9c0f1b6a831c399e269772661".into();
    }
    if let Some(parent) = parent {
        item["parents"] = json!([parent]);
    }
    item
}

impl Respond for Answers {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let path = request.url.path();
        if path == "/token" {
            return self.token(request);
        }
        if self.script.lock().unwrap().api_off {
            let body = json!({ "error": {
                "code": 403,
                "message": "Google Drive API has not been used in this project.",
                "errors": [{ "domain": "usageLimits", "reason": "accessNotConfigured" }],
            }});
            return ResponseTemplate::new(403).set_body_json(body);
        }
        let bearer = request.headers.get("authorization").unwrap();
        let bearer = bearer.to_str().unwrap();
        let person = bearer.split('-').nth(1).unwrap().to_owned();
        let root = if person == "1" {
            ROOT.to_owned()
        } else {
            format!("{ROOT}{person}")
        };
        match path {
            "/drive/v3/about" => answer(&json!({
                "user": {
                    "displayName": "Test Person",
                    "permissionId": format!("0123456789012345678{person}"),
                    "emailAddress": format!("person{person}@example.com"),
                },
                "storageQuota": {
                    "limit": "16106127360",
                    "usage": "3221225472",
                    "usageInDrive": "1073741824",
                    "usageInDriveTrash": "1048576",
                },
            })),
            "/drive/v3/changes/startPageToken" => answer(&json!({ "startPageToken": "4711" })),
            "/drive/v3/changes" => answer(&json!({ "newStartPageToken": "4711", "changes": [] })),
            "/drive/v3/files" => answer(&json!({
                "incompleteSearch": false,
                "files": [
                    item("PICTURESFOLDER", "Pictures", true, Some(&root)),
                    item("PICTUREFILE", "one.txt", false, Some("PICTURESFOLDER")),
                ],
            })),
            other if other == "/drive/v3/files/root" || other.ends_with(&root) => {
                answer(&item(&root, "My Drive", true, None))
            }
            other => panic!("the fake Google was asked for {other}"),
        }
    }
}
