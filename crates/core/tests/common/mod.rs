//! What the core's integration tests run against: a private bus with a real GNOME Keyring and a
//! fake password dialog (`asya_drive_test_bus`), a fake Microsoft (`wiremock` on a loopback port,
//! standing for both the sign-in and the Graph endpoints), and a fake browser that comes back to
//! the sign-in's loopback listener the way a real one does. Nothing here reaches the user's
//! session bus, keyrings or Microsoft.
//!
//! Every id, name and address is a placeholder (`example.com`, `contoso.example`,
//! `11111111-…`); the one real constant is the tenant of all personal accounts, which Microsoft
//! documents and no organisation owns.

#![allow(
    dead_code,
    unreachable_pub,
    reason = "each test file uses part of this module"
)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc,
    reason = "test helpers: a panic is how a test fails"
)]

pub mod google;
pub mod system;
pub mod writing;

use std::{
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use asya_drive_core::{
    Core, Desktop, Environment, Machine, Microsoft, OpenBrowser, ShowFiles, Timing,
};
use asya_drive_ipc::{
    BoxFuture, Event,
    types::{ShowResult, SignInError, SignInStep, SignOutStep},
};
use asya_drive_onedrive::{
    ClientId, Error as ProviderError, OAuthClient, PERSONAL_ACCOUNTS_TENANT, QuickXorHash,
    TestEndpoints,
};
use asya_drive_secrets::SecretStore;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::TcpStream,
    sync::mpsc,
};
use wiremock::{Mock, MockServer, Request, Respond, ResponseTemplate, matchers::any};
use zbus::names::OwnedUniqueName;

#[allow(unused_imports, reason = "each test file uses part of these")]
pub use system::{KeyringState, Unwritable, link, private_folder, resolved, stored_sign_ins};
use system::{Session, path_of};

/// The work or school tenant of the fake accounts.
pub const WORK_TENANT: &str = "11111111-2222-3333-4444-555555555555";
const WORK_USER: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const OTHER_WORK_USER: &str = "ffffffff-bbbb-cccc-dddd-eeeeeeeeeeee";
const PERSONAL_OID: &str = "00000000-0000-0000-0a1b-2c3d4e5f6a7b";
const OTHER_PERSONAL_OID: &str = "00000000-0000-0000-0c3d-4e5f6a7b8c9d";
const WORK_DRIVE: &str = "b!AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCdEfGhIjKlMnOpQrStUvWx";
const NEW_WORK_DRIVE: &str = "b!ZyXwVuTsRqPoNmLkJiHgFeDcBa9876543210-_ZyXwVuTsRqPoNmLkJiHgFeDc";

/// A user's own client id of the tests (a placeholder GUID).
pub const OWN_CLIENT_ID: &str = "12345678-90ab-cdef-1234-567890abcdef";

/// The fake accounts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Account {
    /// A personal account, `person@example.com`.
    Personal,
    /// A work account, `user@contoso.example`.
    Work,
    /// Another user of the same organisation, `other@contoso.example`.
    OtherWork,
    /// The work account's user with a new OneDrive (its old one was deleted and made again).
    WorkNewDrive,
    /// Another personal account, `someone@example.com`.
    OtherPersonal,
}

impl Account {
    pub fn email(self) -> &'static str {
        match self {
            Self::Personal => "person@example.com",
            Self::OtherPersonal => "someone@example.com",
            Self::Work | Self::WorkNewDrive => "user@contoso.example",
            Self::OtherWork => "other@contoso.example",
        }
    }

    fn tenant_and_user(self) -> (&'static str, &'static str) {
        match self {
            Self::Personal => (PERSONAL_ACCOUNTS_TENANT_TEXT, PERSONAL_OID),
            Self::OtherPersonal => (PERSONAL_ACCOUNTS_TENANT_TEXT, OTHER_PERSONAL_OID),
            Self::Work | Self::WorkNewDrive => (WORK_TENANT, WORK_USER),
            Self::OtherWork => (WORK_TENANT, OTHER_WORK_USER),
        }
    }

    fn me(self) -> Value {
        match self {
            Self::Personal => json!({
                "id": "A1B2C3D4E5F6A7B",
                "displayName": "Test Person",
                "mail": null,
                "userPrincipalName": "person@example.com",
            }),
            Self::OtherPersonal => json!({
                "id": "C3D4E5F6A7B8C9D",
                "displayName": "Someone Else",
                "mail": null,
                "userPrincipalName": "someone@example.com",
            }),
            Self::Work | Self::WorkNewDrive => json!({
                "id": WORK_USER,
                "displayName": "Test User",
                "mail": "user@contoso.example",
                "userPrincipalName": "user@contoso.example",
            }),
            Self::OtherWork => json!({
                "id": OTHER_WORK_USER,
                "displayName": "Other User",
                "mail": "other@contoso.example",
                "userPrincipalName": "other@contoso.example",
            }),
        }
    }

    fn drive(self) -> Value {
        match self {
            Self::Personal => json!({ "id": "A1B2C3D4E5F6A7B", "driveType": "personal" }),
            Self::OtherPersonal => json!({ "id": "C3D4E5F6A7B8C9D", "driveType": "personal" }),
            Self::Work => json!({ "id": WORK_DRIVE, "driveType": "business" }),
            Self::WorkNewDrive => json!({ "id": NEW_WORK_DRIVE, "driveType": "business" }),
            Self::OtherWork => json!({
                "id": "b!OtherOtherOtherOtherOtherOtherOtherOtherOtherOtherOtherOtherOt",
                "driveType": "business",
            }),
        }
    }
}

/// `PERSONAL_ACCOUNTS_TENANT` as text, checked against the constant by [`FakeMicrosoft::start`].
const PERSONAL_ACCOUNTS_TENANT_TEXT: &str = "9188040d-6c67-4c5b-b112-36a304b66dad";

/// How the token endpoint answers whoever waits for a device code to be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeAnswer {
    /// The user has not entered it yet (`authorization_pending`).
    Pending,
    /// The user signed in as [`Script::sign_in_as`].
    Used,
    /// The user said no on Microsoft's page (`authorization_declined`).
    Declined,
    /// Nobody used it in time (`expired_token`).
    Expired,
    /// The organisation's rules refuse it (AADSTS53003).
    Blocked,
}

/// How whoever waits for a device code to be used asks for the tokens.
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

/// The code a user enters, and Microsoft's own message about it, which nobody may be shown.
pub const USER_CODE: &str = "FAKE1234";
pub const DEVICE_MESSAGE: &str = "Microsoft's own words";

/// How the token endpoint answers a refresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshAnswer {
    /// A new access token and a rotated refresh token, for the same account.
    Rotate,
    /// `invalid_grant` (AADSTS70008): the sign-in expired.
    Expired,
    /// Tokens whose ID token names this other account.
    As(Account),
    /// `503 temporarily_unavailable`, which the client takes for throttling and retries.
    Unavailable,
    /// `500 server_error`, which the client does not retry by itself.
    ServerError,
    /// The organisation now requires its administrator's approval (AADSTS90094).
    AdminConsent,
    /// Conditional access blocks the sign-in (AADSTS53003).
    Policy,
    /// The app registration is not found in the directory (`unauthorized_client`,
    /// AADSTS700016), as after a user's own client id was deleted.
    UnknownClient,
    /// Tokens without `Files.ReadWrite.All`: consent was reduced.
    NarrowScope,
}

/// How Graph answers the quota.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaAnswer {
    /// `used` of `total` bytes.
    Figures { used: u64, total: u64 },
    /// `429` with `Retry-After` in seconds.
    Throttled(u64),
    /// This status.
    Status(u16),
}

/// How Graph answers one request for a drive's changes.
#[derive(Debug, Clone)]
pub enum DeltaReply {
    /// A page with these items; more follow under this token.
    Next(Vec<Value>, &'static str),
    /// The sequence's last page; the changes after it are under this token.
    Last(Vec<Value>, &'static str),
    /// `410 Gone` with this resync code.
    Resync(&'static str),
    /// This status, with a code of Graph's.
    Status(u16),
    /// `429` with `Retry-After` in seconds.
    Throttled(u64),
    /// `200` with something that is no page.
    Garbage,
    /// The answer after this long.
    After(Duration, Box<DeltaReply>),
}

/// The top folder of a drive, as Graph lists it.
pub fn root() -> Value {
    json!({ "id": "ROOT", "name": "root", "root": {}, "folder": { "childCount": 1 }, "size": 0 })
}

/// A folder.
pub fn folder(id: &str, parent: &str, name: &str) -> Value {
    json!({
        "id": id, "name": name, "folder": { "childCount": 0 }, "size": 0,
        "parentReference": { "id": parent },
    })
}

/// A file of `size` bytes.
pub fn file(id: &str, parent: &str, name: &str, size: u64) -> Value {
    json!({
        "id": id, "name": name, "size": size,
        "file": { "hashes": { "quickXorHash": "AAAAAAAAAAAAAAAAAAAAAAAAAAA=" } },
        "parentReference": { "id": parent },
    })
}

/// A deleted item.
pub fn deleted(id: &str, parent: &str) -> Value {
    json!({ "id": id, "deleted": {}, "folder": {}, "parentReference": { "id": parent } })
}

/// What the fake Microsoft does and saw.
#[derive(Debug)]
pub struct Script {
    /// The account the next browser sign-in signs in as.
    pub sign_in_as: Account,
    /// How a device code goes on.
    pub code: CodeAnswer,
    /// The client ids device codes were asked for with.
    pub codes_given: Vec<String>,
    /// How refreshes are answered.
    pub refresh: RefreshAnswer,
    /// Client ids whose refreshes are refused as expired, whatever `refresh` says.
    pub refuse_refresh_for: Vec<String>,
    /// Client ids whose refreshes are answered as [`RefreshAnswer::UnknownClient`].
    pub unknown_clients: Vec<String>,
    /// How long the answer to a refresh takes; what it does is done at once.
    pub refresh_delay: Duration,
    /// A refresh token is good for one refresh.
    pub one_use: bool,
    /// When each refresh came.
    pub refresh_times: Vec<Instant>,
    /// The account Graph describes, whatever the token is for; `None`: the token's account.
    pub graph_as: Option<Account>,
    /// The sign-in's code is refused, and refused requests are answered with every secret they
    /// carried, hidden characters between them: the worst a message from outside could do.
    pub echo_secrets: bool,
    /// Graph refuses everything, with the access token in its message.
    pub echo_secrets_of_graph: bool,
    /// How often Graph was asked to describe the account (`/me`).
    pub identity_requests: usize,
    /// How long Graph takes to describe the account (`/me`).
    pub identity_delay: Duration,
    /// Whether the permission to look for `SharePoint` sites is given, or the number of Microsoft's refusal.
    pub sites: Result<(), u32>,
    /// The number of Microsoft's refusal of a sign-in whose browser came back with a code, if it is refused.
    pub sign_in_refused: Option<u32>,
    /// What Graph answers at other paths, without `/v1.0/`, with the status.
    pub answers: HashMap<String, (u16, Value)>,
    /// How the quota is answered.
    pub quota: QuotaAnswer,
    /// How requests for a drive's changes are answered, by the token they carry (empty for the
    /// whole drive). Without an entry: an empty drive, and no changes.
    pub delta: HashMap<&'static str, DeltaReply>,
    /// The same for one drive, by its id and the token, before those for all.
    pub delta_of: HashMap<(&'static str, &'static str), DeltaReply>,
    /// The requests for changes: the drive and the token.
    pub delta_requests: Vec<(String, String)>,
    /// When each of them came.
    pub delta_times: Vec<Instant>,
    /// How requests for one item are answered, by its id in upper case. Without an entry: it is not
    /// there.
    pub items: HashMap<String, ItemReply>,
    /// The ids asked for, once for each request.
    pub item_requests: Vec<String>,
    /// When each of them came.
    pub item_times: Vec<Instant>,
    /// What the files hold, by their id in upper case ([`Script::put`]).
    pub contents: HashMap<String, Vec<u8>>,
    /// The ids whose content was asked for, once for each request.
    pub content_requests: Vec<String>,
    /// What Graph says of a file that is uploaded: `published`, or `checkout` until it is checked in. `None`: nothing, as in
    /// the drive of one person.
    pub new_files_are: Option<&'static str>,
    /// How long a file's content takes to come.
    pub content_delay: Duration,
    /// What was changed on the drive by requests, in order: `new {name}`, `replace {id}`,
    /// `folder {name}`, `change {id}`, `check in {id}`, `recycle {id}`.
    pub changes: Vec<String>,
    /// The upload sessions that are open, by the last part of their address.
    uploads: HashMap<String, writing::Upload>,
    /// How many files were made by the last, empty request of a session (`deferCommit`).
    pub deferred: u32,
    /// How many ids and sessions were given out by requests that write.
    made: u32,
    /// How many versions of files and folders there were.
    versions: u32,
    /// What requests wrote, as a listing of changes tells it, in order.
    written: Vec<Value>,
    /// How many of these the last request for changes had been told before.
    told: usize,
    /// The fake server's own address, which its links must carry.
    server: String,
    issued: u32,
    access: HashMap<String, Account>,
    refresh_tokens: HashMap<String, Account>,
    /// Token requests: grant type and client id.
    pub token_requests: Vec<(String, String)>,
    /// Quota requests.
    pub quota_requests: usize,
    /// Refresh tokens presented, in order.
    pub refreshes: Vec<String>,
}

impl Default for Script {
    fn default() -> Self {
        Self {
            sign_in_as: Account::Personal,
            code: CodeAnswer::Used,
            codes_given: Vec::new(),
            refresh: RefreshAnswer::Rotate,
            refuse_refresh_for: Vec::new(),
            unknown_clients: Vec::new(),
            refresh_delay: Duration::ZERO,
            one_use: false,
            refresh_times: Vec::new(),
            graph_as: None,
            echo_secrets: false,
            echo_secrets_of_graph: false,
            identity_requests: 0,
            identity_delay: Duration::ZERO,
            // The user was not asked for it yet.
            sites: Err(65001),
            sign_in_refused: None,
            answers: HashMap::new(),
            quota: QuotaAnswer::Figures {
                used: 110_514_176,
                total: 5_368_709_120,
            },
            delta: HashMap::new(),
            delta_of: HashMap::new(),
            delta_requests: Vec::new(),
            delta_times: Vec::new(),
            items: HashMap::new(),
            item_requests: Vec::new(),
            item_times: Vec::new(),
            contents: HashMap::new(),
            content_requests: Vec::new(),
            new_files_are: None,
            content_delay: Duration::ZERO,
            changes: Vec::new(),
            uploads: HashMap::new(),
            deferred: 0,
            made: 0,
            versions: 0,
            written: Vec::new(),
            told: 0,
            server: String::new(),
            issued: 0,
            access: HashMap::new(),
            refresh_tokens: HashMap::new(),
            token_requests: Vec::new(),
            quota_requests: 0,
            refreshes: Vec::new(),
        }
    }
}

fn answer(status: u16, body: &Value) -> ResponseTemplate {
    ResponseTemplate::new(status).set_body_raw(body.to_string(), "application/json")
}

fn id_token(client_id: &str, account: Account) -> String {
    let (tid, oid) = account.tenant_and_user();
    let claims = json!({
        "aud": client_id,
        "iss": format!("https://login.microsoftonline.com/{tid}/v2.0"),
        "iat": 1_797_000_000,
        "nbf": 1_797_000_000,
        "exp": 1_797_003_600,
        "tid": tid,
        "oid": oid,
        "sub": "fake-subject",
        "ver": "2.0",
    });
    format!(
        "{}.{}.ZmFrZS1zaWduYXR1cmU",
        URL_SAFE_NO_PAD.encode(br#"{"typ":"JWT","alg":"RS256","kid":"fake-key"}"#),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    )
}

/// Microsoft's refusal of a token with this number alone.
fn invalid_grant(number: u32) -> ResponseTemplate {
    answer(
        400,
        &json!({
            "error": "invalid_grant",
            "error_description": format!("AADSTS{number}: the test says so."),
            "error_codes": [number],
        }),
    )
}

fn expired() -> ResponseTemplate {
    answer(
        400,
        &json!({
            "error": "invalid_grant",
            "error_description": "AADSTS70008: The provided authorization code or refresh token has expired due to inactivity.",
            "error_codes": [70008],
        }),
    )
}

fn unknown_client() -> ResponseTemplate {
    answer(
        400,
        &json!({
            "error": "unauthorized_client",
            "error_description": "AADSTS700016: Application with the identifier was not found in the directory.",
            "error_codes": [700_016],
        }),
    )
}

/// A refusal whose message repeats the secrets of the request `form`, with hidden characters.
fn refusal_with_secrets(form: &HashMap<String, String>) -> ResponseTemplate {
    let secrets: Vec<&str> = ["code_verifier", "refresh_token"]
        .iter()
        .filter_map(|name| form.get(*name).map(String::as_str))
        .collect();
    let message = format!(
        "AADSTS70008: \u{202e}refused\u{2066} \u{200b}{}\u{feff} here",
        secrets.join(" and ")
    );
    answer(
        400,
        &json!({ "error": "invalid_grant", "error_description": message, "error_codes": [70008] }),
    )
}

/// The responder behind every path of the fake server.
struct Responder(Arc<Mutex<Script>>);

impl Respond for Responder {
    fn respond(&self, request: &Request) -> ResponseTemplate {
        let mut script = self.0.lock().unwrap();
        if request.url.path() == "/common/oauth2/v2.0/token" {
            match script.code_not_used(request) {
                Some(refusal) => refusal,
                None => script.token(request),
            }
        } else if request.url.path() == "/common/oauth2/v2.0/devicecode" {
            script.device_code(request)
        } else if let Some(key) = request.url.path().strip_prefix("/up/") {
            script.session(key, request)
        } else {
            script.graph(request)
        }
    }
}

impl Script {
    /// Puts a file on the drive that can be downloaded; returns it as a listing gives it.
    pub fn put(&mut self, id: &str, parent: &str, name: &str, content: &str) -> Value {
        self.put_bytes(id, parent, name, content.as_bytes())
    }

    fn put_bytes(&mut self, id: &str, parent: &str, name: &str, content: &[u8]) -> Value {
        let hash = QuickXorHash::of(content).to_string();
        // Each write makes another version, also one of the same content.
        let version = self.new_version();
        let item = json!({
            "id": id, "name": name, "size": content.len(),
            "eTag": format!("\"e{version}\""), "cTag": format!("\"c{version}\""),
            "file": { "hashes": { "quickXorHash": hash } },
            "parentReference": { "id": parent },
        });
        let id = id.to_uppercase();
        self.contents.insert(id.clone(), content.to_vec());
        self.items.insert(id, ItemReply::Is(item.clone()));
        item
    }

    fn new_version(&mut self) -> u32 {
        self.versions += 1;
        self.versions
    }

    /// Takes a file off the drive; returns what a listing says of it then.
    pub fn take(&mut self, id: &str) -> Value {
        self.contents.remove(&id.to_uppercase());
        self.items.remove(&id.to_uppercase());
        json!({ "id": id, "deleted": {}, "file": {} })
    }

    /// `/drives/{id}/items/{id}/content`, given by Graph itself.
    fn content(&mut self, id: &str) -> ResponseTemplate {
        self.content_requests.push(id.to_owned());
        match self.contents.get(&id.to_uppercase()) {
            None => not_there(),
            Some(content) => ResponseTemplate::new(200)
                .set_body_raw(content.clone(), "application/octet-stream")
                .set_delay(self.content_delay),
        }
    }

    /// The device code endpoint.
    fn device_code(&mut self, request: &Request) -> ResponseTemplate {
        let mut form = form_urlencoded::parse(&request.body);
        let client = form.find(|(key, _)| key == "client_id");
        self.codes_given
            .push(client.map(|(_, id)| id.into_owned()).unwrap_or_default());
        answer(
            200,
            &json!({
                "user_code": USER_CODE,
                "device_code": "fake-device-code-1",
                "verification_uri": "https://microsoft.com/devicelogin",
                "expires_in": 900,
                "interval": 1,
                "message": DEVICE_MESSAGE,
            }),
        )
    }

    /// What is answered to who waits for a device code that was not used; `None` for any other request,
    /// and once it was used.
    fn code_not_used(&mut self, request: &Request) -> Option<ResponseTemplate> {
        let form: HashMap<_, _> = form_urlencoded::parse(&request.body).collect();
        if form.get("grant_type")? != DEVICE_GRANT || self.code == CodeAnswer::Used {
            return None;
        }
        let client = form.get("client_id").map(ToString::to_string);
        self.token_requests
            .push((DEVICE_GRANT.to_owned(), client.unwrap_or_default()));
        let (error, description, number) = match self.code {
            CodeAnswer::Used => return None,
            CodeAnswer::Pending => ("authorization_pending", "AADSTS70016: Pending.", 70016),
            CodeAnswer::Declined => ("authorization_declined", "The user declined.", 0),
            CodeAnswer::Expired => ("expired_token", "AADSTS70019: The code expired.", 70019),
            CodeAnswer::Blocked => (
                "invalid_grant",
                "AADSTS53003: Access has been blocked by Conditional Access policies.",
                53003,
            ),
        };
        Some(answer(
            400,
            &json!({ "error": error, "error_description": description, "error_codes": [number] }),
        ))
    }

    /// Ends every access token there is; the access and the refresh token that the next refresh gives.
    pub fn end_access(&mut self) -> [String; 2] {
        self.access.clear();
        let next = self.issued + 1;
        ["access", "refresh"].map(|what| format!("fake-{what}-token-{next}"))
    }

    /// The token endpoint.
    #[allow(clippy::too_many_lines, reason = "one branch for each kind of grant")]
    fn token(&mut self, request: &Request) -> ResponseTemplate {
        let form: HashMap<String, String> =
            form_urlencoded::parse(&request.body).into_owned().collect();
        let grant = form.get("grant_type").cloned().unwrap_or_default();
        let client = form.get("client_id").cloned().unwrap_or_default();
        self.token_requests.push((grant.clone(), client.clone()));
        if self.echo_secrets {
            return refusal_with_secrets(&form);
        }
        if let Some(number) = self
            .sign_in_refused
            .filter(|_| grant == "authorization_code")
        {
            return invalid_grant(number);
        }
        let mut delay = Duration::ZERO;
        let account = match grant.as_str() {
            "authorization_code" | DEVICE_GRANT => self.sign_in_as,
            "refresh_token" => {
                let presented = form.get("refresh_token").cloned().unwrap_or_default();
                self.refreshes.push(presented.clone());
                self.refresh_times.push(Instant::now());
                if self.refuse_refresh_for.contains(&client) {
                    return expired();
                }
                if self.unknown_clients.contains(&client) {
                    return unknown_client();
                }
                let Some(account) = self.refresh_tokens.get(&presented).copied() else {
                    return expired();
                };
                if self.one_use {
                    self.refresh_tokens.remove(&presented);
                }
                delay = self.refresh_delay;
                let scope = form.get("scope").map(String::as_str).unwrap_or_default();
                if scope.contains("Sites.Read.All") {
                    return self.sites_token(&client, account);
                }
                match self.refresh {
                    RefreshAnswer::Rotate => account,
                    RefreshAnswer::Expired => return expired(),
                    RefreshAnswer::As(other) => other,
                    RefreshAnswer::Unavailable => {
                        return answer(
                            503,
                            &json!({ "error": "temporarily_unavailable", "error_description": "AADSTS90033: try again." }),
                        );
                    }
                    RefreshAnswer::ServerError => {
                        return answer(
                            500,
                            &json!({ "error": "server_error", "error_description": "AADSTS50000: There was an error issuing a token." }),
                        );
                    }
                    RefreshAnswer::AdminConsent => {
                        return answer(
                            400,
                            &json!({
                                "error": "invalid_grant",
                                "error_description": "AADSTS90094: Admin consent is required for the permissions requested by this application.",
                                "error_codes": [90094],
                            }),
                        );
                    }
                    RefreshAnswer::Policy => {
                        return answer(
                            400,
                            &json!({
                                "error": "invalid_grant",
                                "error_description": "AADSTS53003: Access has been blocked by Conditional Access policies.",
                                "error_codes": [53003],
                            }),
                        );
                    }
                    RefreshAnswer::UnknownClient => return unknown_client(),
                    RefreshAnswer::NarrowScope => {
                        self.issued += 1;
                        let access = format!("fake-access-token-{}", self.issued);
                        let refresh = format!("fake-refresh-token-{}", self.issued);
                        self.access.insert(access.clone(), account);
                        self.refresh_tokens.insert(refresh.clone(), account);
                        return answer(
                            200,
                            &json!({
                                "token_type": "Bearer",
                                "scope": "https://graph.microsoft.com/User.Read profile openid",
                                "expires_in": 3599,
                                "access_token": access,
                                "refresh_token": refresh,
                                "id_token": id_token(&client, account),
                            }),
                        );
                    }
                }
            }
            _ => return answer(400, &json!({ "error": "unsupported_grant_type" })),
        };
        self.issued += 1;
        let access = format!("fake-access-token-{}", self.issued);
        let refresh = format!("fake-refresh-token-{}", self.issued);
        self.access.insert(access.clone(), account);
        self.refresh_tokens.insert(refresh.clone(), account);
        answer(
            200,
            &json!({
                "token_type": "Bearer",
                "scope": "https://graph.microsoft.com/Files.ReadWrite.All https://graph.microsoft.com/User.Read profile openid",
                "expires_in": 3599,
                "ext_expires_in": 3599,
                "access_token": access,
                "refresh_token": refresh,
                "id_token": id_token(&client, account),
            }),
        )
        .set_delay(delay)
    }

    /// The answer to a request for the access token for looking for sites.
    fn sites_token(&mut self, client: &str, account: Account) -> ResponseTemplate {
        if let Err(number) = self.sites {
            return invalid_grant(number);
        }
        self.issued += 1;
        let access = format!("fake-sites-token-{}", self.issued);
        let refresh = format!("fake-refresh-token-{}", self.issued);
        self.access.insert(access.clone(), account);
        self.refresh_tokens.insert(refresh.clone(), account);
        answer(
            200,
            &json!({
                "token_type": "Bearer",
                "scope": "https://graph.microsoft.com/Files.ReadWrite.All https://graph.microsoft.com/Sites.Read.All profile openid",
                "expires_in": 3599,
                "access_token": access,
                "refresh_token": refresh,
                "id_token": id_token(client, account),
            }),
        )
    }

    /// Microsoft Graph.
    fn graph(&mut self, request: &Request) -> ResponseTemplate {
        let bearer = request
            .headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .unwrap_or_default();
        let Some(mut account) = self.access.get(bearer).copied() else {
            return answer(
                401,
                &json!({ "error": { "code": "InvalidAuthenticationToken", "message": "Access token is empty." } }),
            );
        };
        if self.echo_secrets_of_graph {
            let message = format!("The token {bearer} is not wanted here");
            return answer(
                403,
                &json!({ "error": { "code": "accessDenied", "message": message } }),
            );
        }
        if let Some(graph_as) = self.graph_as {
            account = graph_as;
        }
        let plain = request.url.path().replace("%2C", ",");
        let plain = plain.strip_prefix("/v1.0/").unwrap_or_default();
        if let Some((status, body)) = self.answers.get(plain) {
            let is_sites_token = bearer.starts_with("fake-sites-token");
            let needs_it = matches!(plain, "me/followedSites" | "sites")
                || plain.contains(":/")
                || plain.ends_with("/list/columns");
            assert_eq!(is_sites_token, needs_it, "the wrong token for {plain}");
            return answer(*status, body);
        }
        let select = request
            .url
            .query_pairs()
            .find(|(key, _)| key == "$select")
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();
        match request.url.path() {
            "/v1.0/me" => {
                self.identity_requests += 1;
                answer(200, &account.me()).set_delay(self.identity_delay)
            }
            "/v1.0/me/drive" if select == "quota" => self.quota(),
            "/v1.0/me/drive" => answer(200, &account.drive()),
            "/v1.0/organization" => answer(
                200,
                &json!({ "value": [ { "id": WORK_TENANT, "displayName": "Contoso Test" } ] }),
            ),
            path => match path
                .strip_prefix("/v1.0/drives/")
                .and_then(|path| path.strip_suffix("/root/delta"))
            {
                Some(drive) => {
                    let drive = drive.to_owned();
                    self.delta(&drive, &request.url)
                }
                None if path.ends_with("/root") => answer(200, &root()),
                None => match path.split_once("/items/") {
                    Some((_, id)) => self.writing(request, id).unwrap_or_else(|| {
                        match id.strip_suffix("/content") {
                            Some(id) => self.content(id),
                            None => self.item(id),
                        }
                    }),
                    None => not_there(),
                },
            },
        }
    }

    /// `/drives/{id}/items/{id}`.
    fn item(&mut self, id: &str) -> ResponseTemplate {
        self.item_requests.push(id.to_owned());
        self.item_times.push(Instant::now());
        match self.items.get(&id.to_uppercase()) {
            None if id == "ROOT" => answer(200, &root()),
            None => not_there(),
            Some(reply) => reply.answer(),
        }
    }

    /// `/drives/{id}/root/delta`. What requests wrote comes at the end of the last page, as on the real
    /// drive, which tells everybody of every change; the link then says up to where, after a `~`.
    fn delta(&mut self, drive: &str, url: &url::Url) -> ResponseTemplate {
        let token = url
            .query_pairs()
            .find(|(key, _)| key == "token")
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default();
        let url = &url::Url::parse(&format!("{}{}", self.server, url.path())).unwrap();
        let (token, told) = token.split_once('~').unwrap_or((token.as_str(), "0"));
        let told: usize = told.parse().unwrap();
        self.told = told;
        self.delta_requests
            .push((drive.to_owned(), token.to_owned()));
        self.delta_times.push(Instant::now());
        let of_drive = self.delta_of.iter();
        let mut of_drive = of_drive.filter(|((of, at), _)| *of == drive && *at == token);
        let reply = of_drive.next().map(|(_, reply)| reply);
        let reply = match reply.or_else(|| self.delta.get(token)) {
            Some(reply) => reply.clone(),
            None if token.is_empty() => DeltaReply::Last(vec![root()], "no-changes"),
            None => return self.last_page(url, Vec::new(), token, told),
        };
        match reply {
            DeltaReply::Last(items, token) => self.last_page(url, items, token, told),
            DeltaReply::Next(items, token) if told > 0 => {
                page(url, &items, "@odata.nextLink", &format!("{token}~{told}"))
            }
            reply => reply.answer(url),
        }
    }

    /// The last page of a sequence: `items`, and what was written after the first `told`.
    fn last_page(
        &self,
        url: &url::Url,
        mut items: Vec<Value>,
        token: &str,
        told: usize,
    ) -> ResponseTemplate {
        items.extend(self.written.iter().skip(told).cloned());
        let token = match self.written.len() {
            0 => token.to_owned(),
            all => format!("{token}~{all}"),
        };
        page(url, &items, "@odata.deltaLink", &token)
    }

    /// `/me/drive?$select=quota`.
    fn quota(&mut self) -> ResponseTemplate {
        self.quota_requests += 1;
        match self.quota {
            QuotaAnswer::Figures { used, total } => answer(
                200,
                &json!({ "quota": {
                    "deleted": 0,
                    "remaining": total.saturating_sub(used),
                    "state": "normal",
                    "total": total,
                    "used": used,
                } }),
            ),
            QuotaAnswer::Throttled(seconds) => answer(
                429,
                &json!({ "error": { "code": "activityLimitReached", "message": "The request has been throttled" } }),
            )
            .insert_header("Retry-After", seconds.to_string().as_str()),
            QuotaAnswer::Status(status) => answer(
                status,
                &json!({ "error": { "code": "generalException", "message": "the test says so" } }),
            ),
        }
    }
}

fn not_there() -> ResponseTemplate {
    answer(
        404,
        &json!({ "error": { "code": "itemNotFound", "message": "no such path" } }),
    )
}

/// How the fake Graph answers a request for one item.
#[derive(Debug, Clone)]
pub enum ItemReply {
    /// The item.
    Is(Value),
    /// This status, with the code `generalException`.
    Status(u16),
    /// Too many requests; again after these seconds.
    Throttled(u64),
    /// The other answer, after this long.
    After(Duration, Box<ItemReply>),
}

impl ItemReply {
    fn answer(&self) -> ResponseTemplate {
        match self {
            Self::Is(item) => answer(200, item),
            Self::Status(status) => answer(
                *status,
                &json!({ "error": { "code": "generalException", "message": "the test says so" } }),
            ),
            Self::Throttled(seconds) => answer(
                429,
                &json!({ "error": { "code": "activityLimitReached", "message": "the test says so" } }),
            )
            .insert_header("Retry-After", seconds.to_string().as_str()),
            Self::After(delay, reply) => reply.answer().set_delay(*delay),
        }
    }
}

/// A page of changes whose link carries `token`.
fn page(url: &url::Url, items: &[Value], link: &str, token: &str) -> ResponseTemplate {
    let mut next = url.clone();
    next.query_pairs_mut().clear().append_pair("token", token);
    answer(200, &json!({ "value": items, link: next.as_str() }))
}

impl DeltaReply {
    fn answer(&self, url: &url::Url) -> ResponseTemplate {
        let error = |status: u16, code: &str| {
            answer(
                status,
                &json!({ "error": { "code": code, "message": "the test says so" } }),
            )
        };
        match self {
            Self::Next(items, token) => page(url, items, "@odata.nextLink", token),
            Self::Last(items, token) => page(url, items, "@odata.deltaLink", token),
            Self::Resync(code) => answer(
                410,
                &json!({ "error": {
                    "code": "resyncRequired",
                    "message": "Resync required.",
                    "innerError": { "code": code },
                } }),
            ),
            Self::Status(404) => error(404, "itemNotFound"),
            Self::Status(status) => error(*status, "generalException"),
            Self::Throttled(seconds) => error(429, "activityLimitReached")
                .insert_header("Retry-After", seconds.to_string().as_str()),
            Self::Garbage => answer(200, &json!({ "value": "nothing" })),
            Self::After(delay, reply) => reply.answer(url).set_delay(*delay),
        }
    }
}

/// The fake Microsoft.
#[derive(Clone)]
pub struct FakeMicrosoft {
    server: Arc<MockServer>,
    script: Arc<Mutex<Script>>,
}

impl FakeMicrosoft {
    /// The token for looking for sites that it was last asked with.
    pub async fn last_sites_token(&self) -> Option<String> {
        let requests = self.server.received_requests().await?;
        let mut tokens = requests.iter().rev().filter_map(|request| {
            let sent = request.headers.get("authorization")?.to_str().ok()?;
            let token = sent.strip_prefix("Bearer ")?;
            let is_one = token.starts_with("fake-sites-token");
            is_one.then(|| token.to_owned())
        });
        tokens.next()
    }

    pub async fn start() -> Self {
        assert_eq!(
            PERSONAL_ACCOUNTS_TENANT.to_string(),
            PERSONAL_ACCOUNTS_TENANT_TEXT
        );
        let server = MockServer::start().await;
        let script = Arc::new(Mutex::new(Script {
            server: server.uri(),
            ..Script::default()
        }));
        Mock::given(any())
            .respond_with(Responder(Arc::clone(&script)))
            .mount(&server)
            .await;
        Self {
            server: Arc::new(server),
            script,
        }
    }

    /// Its own address, which the links it gives have to carry.
    pub fn address(&self) -> String {
        self.server.uri()
    }

    /// Changes what it does.
    pub fn script<T>(&self, change: impl FnOnce(&mut Script) -> T) -> T {
        change(&mut self.script.lock().unwrap())
    }
}

impl Microsoft for FakeMicrosoft {
    fn client(&self, client_id: ClientId) -> Result<OAuthClient, ProviderError> {
        let base = format!("{}/", self.server.uri());
        OAuthClient::for_tests(
            client_id,
            TestEndpoints {
                login: base.clone(),
                graph: base,
            },
        )
    }
}

/// How the fake browser behaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserBehaviour {
    /// Opens, and the user signs in: it comes back with a code.
    SignIn,
    /// Opens, and Microsoft sends it back with this error and description.
    Error(String, String),
    /// No browser could be opened.
    Fail,
    /// Opens, and the user never finishes.
    Hang,
}

/// The fake browser.
#[derive(Debug, Clone)]
pub struct FakeBrowser {
    behaviour: Arc<Mutex<BrowserBehaviour>>,
    opened: Arc<Mutex<Vec<String>>>,
}

impl FakeBrowser {
    pub fn new(behaviour: BrowserBehaviour) -> Self {
        Self {
            behaviour: Arc::new(Mutex::new(behaviour)),
            opened: Arc::default(),
        }
    }

    pub fn set(&self, behaviour: BrowserBehaviour) {
        *self.behaviour.lock().unwrap() = behaviour;
    }

    /// The addresses it was asked to open.
    pub fn opened(&self) -> Vec<String> {
        self.opened.lock().unwrap().clone()
    }
}

/// Comes back to the sign-in's listener with `pairs` (and the sign-in's `state`), as the browser
/// does when Microsoft redirects it; returns the listener's answer.
pub async fn redirect(address: &str, pairs: &[(&str, &str)]) -> String {
    let url = url::Url::parse(address).unwrap();
    let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let redirect = url::Url::parse(&params["redirect_uri"]).unwrap();
    let port = redirect.port().unwrap();
    let query = {
        let mut query = form_urlencoded::Serializer::new(String::new());
        for (key, value) in pairs {
            query.append_pair(key, value);
        }
        query.append_pair("state", &params["state"]);
        query.finish()
    };
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let request = format!(
        "GET /?{query} HTTP/1.1\r\nHost: localhost:{port}\r\nUser-Agent: Mozilla/5.0 (fake browser)\r\nAccept: text/html\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut reply = Vec::new();
    stream.read_to_end(&mut reply).await.unwrap();
    String::from_utf8(reply).unwrap()
}

impl OpenBrowser for FakeBrowser {
    fn open<'a>(&'a self, address: &'a str) -> BoxFuture<'a, bool> {
        self.opened.lock().unwrap().push(address.to_owned());
        let behaviour = self.behaviour.lock().unwrap().clone();
        let address = address.to_owned();
        Box::pin(async move {
            match behaviour {
                BrowserBehaviour::Fail => false,
                BrowserBehaviour::Hang => true,
                BrowserBehaviour::SignIn => {
                    tokio::spawn(async move {
                        redirect(
                            &address,
                            &[("code", "fake-code"), ("session_state", "fake")],
                        )
                        .await
                    });
                    true
                }
                BrowserBehaviour::Error(error, description) => {
                    tokio::spawn(async move {
                        redirect(
                            &address,
                            &[
                                ("error", error.as_str()),
                                ("error_description", description.as_str()),
                            ],
                        )
                        .await
                    });
                    true
                }
            }
        })
    }
}

/// The folders that were to be shown, and the file in each.
type Shown = Vec<(PathBuf, Option<String>)>;

/// A file manager that only notes what it was to show.
#[derive(Debug, Clone, Default)]
pub struct FakeFiles {
    shown: Arc<Mutex<Shown>>,
}

impl FakeFiles {
    /// What it was to show, with the tokens.
    pub fn shown(&self) -> Vec<(PathBuf, Option<String>)> {
        self.shown.lock().unwrap().clone()
    }

    fn note(&self, what: &File, token: Option<String>) -> BoxFuture<'_, ShowResult> {
        self.shown.lock().unwrap().push((path_of(what), token));
        Box::pin(std::future::ready(ShowResult::Shown))
    }
}

impl ShowFiles for FakeFiles {
    fn open_folder(&self, folder: File, token: Option<String>) -> BoxFuture<'_, ShowResult> {
        self.note(&folder, token)
    }

    fn show_in_folder(
        &self,
        item: File,
        _: File,
        token: Option<String>,
    ) -> BoxFuture<'_, ShowResult> {
        self.note(&item, token)
    }
}

/// Fast waits for the tests: failures are retried after 50 ms, up to 400 ms.
pub fn fast_timing() -> Timing {
    Timing {
        retry_min: Duration::from_millis(50),
        retry_max: Duration::from_millis(400),
        throttled: Duration::from_millis(200),
        rest_gap: Duration::from_millis(300),
        tree_signal_gap: Duration::from_millis(50),
        sync_signal_gap: Duration::from_millis(20),
        sync_quiet: Some(Duration::ZERO),
        // On a busy computer too, the sizes come with the names.
        totals_wait: WAIT,
        ..Timing::default()
    }
}

/// A session with a password store, Microsoft, a browser and a state folder: what a core runs on.
pub struct World {
    pub session: Session,
    pub microsoft: FakeMicrosoft,
    pub browser: FakeBrowser,
    pub state: tempfile::TempDir,
    pub timing: Timing,
    pub files: FakeFiles,
    /// What there is of a desktop: nothing, unless a test says otherwise.
    pub desktop: Desktop,
    /// The folder the user's home folder is in.
    outer: tempfile::TempDir,
}

impl World {
    /// A world whose keyring is in `state`; `None`: no Secret Service at all.
    pub async fn new(state: Option<KeyringState>) -> Self {
        // By its whole path: the system may lead to its temporary folder through a link or a short name.
        let usual = asya_drive_local::real_path(&std::env::temp_dir()).unwrap();
        let outer = tempfile::tempdir_in(usual).unwrap();
        private_folder(&outer.path().join("home"));
        Self {
            session: Session::new(state).await,
            microsoft: FakeMicrosoft::start().await,
            browser: FakeBrowser::new(BrowserBehaviour::SignIn),
            state: tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap(),
            timing: fast_timing(),
            files: FakeFiles::default(),
            desktop: Desktop::default(),
            outer,
        }
    }

    /// The user's home folder.
    pub fn home(&self) -> PathBuf {
        self.outer.path().join("home")
    }

    /// The computer the core runs on. The tests' folders are where the system keeps temporary ones.
    pub fn machine(&self) -> Machine {
        let mut machine = Machine::new(&self.home());
        machine.places.temporary = vec![self.outer.path().join("temporary")];
        machine.places.refuse_memory = false;
        machine.trash_at_top = false;
        machine.files = Arc::new(self.files.clone());
        machine.desktop = self.desktop.clone();
        machine
    }

    /// The state folder the core uses.
    pub fn state_folder(&self) -> PathBuf {
        self.state.path().join("asya-drive")
    }

    /// The account file.
    pub fn account_file(&self) -> PathBuf {
        self.state_folder().join("accounts.json")
    }

    /// The account file, parsed.
    pub fn account_file_json(&self) -> Value {
        serde_json::from_str(&std::fs::read_to_string(self.account_file()).unwrap()).unwrap()
    }

    /// The accounts whose sign-ins the file queues for deletion.
    pub fn queued(&self) -> Vec<String> {
        self.account_file_json()["pending_key_deletions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["account"].as_str().unwrap().to_owned())
            .collect()
    }

    /// The password store, for the tests to look into it.
    pub async fn store(&self) -> SecretStore {
        self.session.store().await
    }

    #[cfg(target_os = "linux")]
    pub fn keyring(&self) -> &system::TestKeyring {
        self.session.keyring.as_ref().unwrap()
    }

    #[cfg(target_os = "linux")]
    pub fn bus(&self) -> &system::TestBus {
        &self.session.bus
    }

    /// Where the files are that went to the trash of this computer.
    pub fn trash(&self) -> PathBuf {
        self.machine().data_home.join("Trash/files")
    }

    /// What a core of this world runs in.
    pub async fn env(&self) -> Environment {
        Environment {
            store: self.store().await,
            browser: Arc::new(self.browser.clone()),
            microsoft: Arc::new(self.microsoft.clone()),
            state_folder: self.state_folder(),
            timing: self.timing,
            machine: self.machine(),
        }
    }

    /// Starts a core.
    pub async fn core(&self) -> Daemon {
        core_in(self.env().await).await
    }
}

/// Starts a core in `env`.
pub async fn core_in(env: Environment) -> Daemon {
    started(Core::new(env)).await
}

/// Starts a core that was just made.
pub async fn started((core, events): (Core, mpsc::UnboundedReceiver<Event>)) -> Daemon {
    core.start().await.unwrap();
    Daemon {
        core,
        events: Events {
            receiver: events,
            seen: Vec::new(),
        },
    }
}

/// A running core and its events.
pub struct Daemon {
    pub core: Core,
    pub events: Events,
}

impl Daemon {
    /// Stops the core, as the daemon does when it stops.
    pub async fn stop(self) {
        self.core.shutdown().await;
    }
}

/// The core's events, kept as they come.
pub struct Events {
    receiver: mpsc::UnboundedReceiver<Event>,
    seen: Vec<Event>,
}

/// How long any wait of the tests may take.
pub const WAIT: Duration = Duration::from_secs(20);

impl Events {
    /// Waits for an event that `pick` accepts, keeping the others; at most [`WAIT`].
    pub async fn wait_for<T>(&mut self, mut pick: impl FnMut(&Event) -> Option<T>) -> T {
        if let Some(found) = self.seen.iter().find_map(&mut pick) {
            return found;
        }
        let deadline = tokio::time::Instant::now() + WAIT;
        loop {
            let event = tokio::time::timeout_at(deadline, self.receiver.recv())
                .await
                .unwrap_or_else(|_| panic!("no awaited event came; saw {:#?}", self.seen))
                .expect("the core stopped sending events");
            let found = pick(&event);
            self.seen.push(event);
            if let Some(found) = found {
                return found;
            }
        }
    }

    /// Forgets the events that came so far.
    pub fn forget(&mut self) {
        while self.receiver.try_recv().is_ok() {}
        self.seen.clear();
    }

    /// The steps of sign-in `id` until it ended, and how it ended.
    pub async fn sign_in(&mut self, id: &str) -> (Vec<SignInStep>, Result<String, SignInError>) {
        let end = self
            .wait_for(|event| match event {
                Event::SignInProgress {
                    id: seen,
                    step: SignInStep::Succeeded { account },
                    ..
                } if seen == id => Some(Ok(account.clone())),
                Event::SignInProgress {
                    id: seen,
                    step: SignInStep::Failed(error),
                    ..
                } if seen == id => Some(Err(error.clone())),
                _ => None,
            })
            .await;
        let steps = self
            .seen
            .iter()
            .filter_map(|event| match event {
                Event::SignInProgress { id: seen, step, .. } if seen == id => Some(step.clone()),
                _ => None,
            })
            .collect();
        (steps, end)
    }

    /// The steps of sign-out `id` until it ended.
    pub async fn sign_out(&mut self, id: &str) -> Vec<SignOutStep> {
        self.wait_for(|event| match event {
            Event::SignOutProgress {
                id: seen,
                step: SignOutStep::Finished { .. },
                ..
            } if seen == id => Some(()),
            _ => None,
        })
        .await;
        self.seen
            .iter()
            .filter_map(|event| match event {
                Event::SignOutProgress { id: seen, step, .. } if seen == id => Some(step.clone()),
                _ => None,
            })
            .collect()
    }

    /// Who each progress event went to.
    pub fn progress_recipients(&self) -> Vec<OwnedUniqueName> {
        self.seen
            .iter()
            .filter_map(|event| match event {
                Event::SignInProgress { to, .. } | Event::SignOutProgress { to, .. } => {
                    Some(to.clone())
                }
                _ => None,
            })
            .collect()
    }

    /// Every event seen so far.
    pub fn seen(&self) -> &[Event] {
        &self.seen
    }
}

/// A bus name of a caller.
pub fn caller(n: u32) -> OwnedUniqueName {
    OwnedUniqueName::try_from(format!(":1.{n}")).unwrap()
}

/// Waits until `check` holds, at most [`WAIT`].
pub async fn eventually<F: Future<Output = bool>>(mut check: impl FnMut() -> F) {
    let deadline = tokio::time::Instant::now() + WAIT;
    while tokio::time::Instant::now() < deadline {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the condition did not hold within {WAIT:?}");
}

/// Whether `text` appears anywhere under `folder`, in any file.
///
/// The daemon's core may be writing meanwhile: a file that is listed and then renamed (the
/// temporary file of an atomic write) could be missed under both names, so the folder is read
/// again until nothing moved during a whole pass.
pub fn appears_under(folder: &Path, text: &str) -> bool {
    for _ in 0..100 {
        match scan(folder, text.as_bytes()) {
            Ok(found) => return found,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(error) => panic!("cannot read {}: {error}", folder.display()),
        }
    }
    panic!("{} kept changing while it was read", folder.display());
}

/// The content of a file. SQLite holds single bytes of its own files, which on Windows nobody else reads then:
/// they are a zero here.
fn read_whole(path: &Path) -> std::io::Result<Vec<u8>> {
    let content = std::fs::read(path);
    #[cfg(windows)]
    if content
        .as_ref()
        .is_err_and(|error| error.raw_os_error() == Some(LOCKED))
    {
        use std::os::windows::fs::FileExt as _;

        let file = std::fs::File::open(path)?;
        let mut content = vec![0; usize::try_from(file.metadata()?.len()).unwrap()];
        for (piece, offset) in content.chunks_mut(512).zip((0..).step_by(512)) {
            match file.seek_read(piece, offset) {
                Err(error) if error.raw_os_error() == Some(LOCKED) => {
                    for (byte, offset) in piece.chunks_mut(1).zip(offset..) {
                        match file.seek_read(byte, offset) {
                            Err(error) if error.raw_os_error() == Some(LOCKED) => {}
                            read => drop(read?),
                        }
                    }
                }
                read => drop(read?),
            }
        }
        return Ok(content);
    }
    content
}

/// `ERROR_LOCK_VIOLATION`.
#[cfg(windows)]
const LOCKED: i32 = 33;

/// One pass of [`appears_under`]: `NotFound` when a listed file was gone before it was read.
fn scan(folder: &Path, text: &[u8]) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        let found = if entry.file_type()?.is_dir() {
            scan(&entry.path(), text)?
        } else {
            read_whole(&entry.path())?
                .windows(text.len())
                .any(|window| window == text)
        };
        if found {
            return Ok(true);
        }
    }
    Ok(false)
}
