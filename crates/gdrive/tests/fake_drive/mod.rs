//! A small Google Drive: it keeps items, their versions, a change log and upload sessions, and
//! follows the rules of Google's documentation, also the ones that hurt (two items with one name,
//! a write over whatever is there, a search that is behind, a folder whose contents are hidden and
//! therefore look like none). It breaks where a test tells it to.
//!
//! Plain HTTP/1.1 over TCP and one request for each connection, so that an answer can be lost, cut
//! short or never come: `wiremock` cannot do that.

#![allow(
    dead_code,
    unreachable_pub,
    clippy::unwrap_used,
    clippy::panic,
    clippy::expect_used,
    reason = "each test program uses a part of it; a panic is how a test fails"
)]

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::sync::{Arc, Mutex, MutexGuard};

use asya_drive_gdrive::{Md5Hash, MyDrive};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

use crate::common::{self, ROOT};

pub const FOLDER: &str = "application/vnd.google-apps.folder";

/// What a request asked.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    /// Names in lower case.
    pub headers: HashMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    fn q(&self, name: &str) -> &str {
        self.query.get(name).map_or("", String::as_str)
    }

    /// Whether it changes something (the parts of an upload count, questions do not).
    pub fn writes(&self) -> bool {
        self.method != "GET"
            && !self
                .headers
                .get("content-range")
                .is_some_and(|r| r.contains('*'))
    }

    /// Whether it is a part of an upload.
    pub fn is_part(&self) -> bool {
        self.method == "PUT" && self.writes()
    }
}

/// How the fake breaks, once.
pub enum Break {
    /// The connection closes before anything is done.
    LostBefore,
    /// Everything is done, and the answer never comes.
    LostAfter,
    /// An error: status, reason, `Retry-After`.
    Error(u16, &'static str, Option<&'static str>),
    /// The answer's body ends after this many bytes.
    Cut(usize),
    /// Of an upload's part only this many bytes are kept.
    Keep(usize),
    /// Something else happens to the drive right before the request is served.
    First(Box<dyn FnOnce(&mut State) + Send>),
    /// This answer and no other: status, body.
    Answer(u16, String),
    /// Nothing is done and no answer comes, while the connection stays open.
    Hang,
    /// Nothing is done. An error with this status begins, its body never comes, and the connection stays
    /// open.
    HangInError(u16),
    /// Nothing is done. An error with this status and reason begins, and the connection closes in the
    /// middle of its body.
    CutError(u16, &'static str),
    /// The whole content, whatever `Range` asked for.
    NoRange,
    /// The answer with this header instead of its own; without it when empty.
    Header(&'static str, &'static str),
}

type Matches = Box<dyn Fn(&Request) -> bool + Send>;

#[derive(Clone, Debug)]
pub struct FakeItem {
    pub name: String,
    pub mime: String,
    pub parents: Vec<String>,
    /// Every content it had: id and bytes. Empty for what is no file.
    pub revisions: Vec<(String, Vec<u8>)>,
    pub trashed: bool,
    pub modified: String,
    version: u64,
    /// Fields that take the place of what would be said.
    pub says: Value,
}

struct Session {
    id: String,
    metadata: Value,
    is_new: bool,
    total: usize,
    data: Vec<u8>,
    done: bool,
}

#[derive(Default)]
pub struct State {
    pub items: BTreeMap<String, FakeItem>,
    changes: Vec<String>,
    counter: u64,
    sessions: HashMap<String, Session>,
    breaks: Vec<(Matches, Break)>,
    pub requests: Vec<Request>,
    pub page_size: usize,
    /// The token accepted; any when empty.
    pub token: String,
    /// The change log begins here: older tokens are refused.
    pub log_starts: usize,
    /// What the search still takes for the drive, while it is behind.
    searched: Option<BTreeMap<String, FakeItem>>,
    /// Every page of a search is empty and says that there is another.
    pub endless_search: bool,
    /// Every page of a search has its first item alone and says that there is another.
    pub repeating_search: bool,
    /// An upload session that has everything says so, and not what became of it.
    pub silent_sessions: bool,
}

fn in_trash(items: &BTreeMap<String, FakeItem>, id: &str) -> bool {
    items.get(id).is_some_and(|item| {
        item.trashed || (item.parents.iter()).any(|parent| in_trash(items, parent))
    })
}

impl State {
    fn next(&mut self) -> u64 {
        self.counter += 1;
        self.counter
    }

    pub fn changed(&mut self, id: &str) {
        let version = self.next();
        if let Some(item) = self.items.get_mut(id) {
            item.version = version;
        }
        self.changes.push(id.to_owned());
    }

    fn add(&mut self, id: &str, name: &str, mime: &str, parents: &[&str]) {
        let item = FakeItem {
            name: name.to_owned(),
            mime: mime.to_owned(),
            parents: parents.iter().map(|&p| p.to_owned()).collect(),
            revisions: Vec::new(),
            trashed: false,
            modified: "2026-01-02T03:04:05.000Z".to_owned(),
            version: 0,
            says: json!({}),
        };
        self.items.insert(id.to_owned(), item);
        self.changed(id);
    }

    pub fn folder(&mut self, id: &str, name: &str, parent: &str) {
        self.add(id, name, FOLDER, &[parent]);
    }

    pub fn native(&mut self, id: &str, name: &str, kind: &str, parent: &str) {
        self.add(
            id,
            name,
            &format!("application/vnd.google-apps.{kind}"),
            &[parent],
        );
    }

    pub fn file(&mut self, id: &str, name: &str, parent: &str, content: &[u8]) {
        self.add(id, name, "text/plain", &[parent]);
        self.write(id, content);
    }

    /// New content for a file, as someone elsewhere saves it.
    pub fn write(&mut self, id: &str, content: &[u8]) {
        let revision = format!("rev{}", self.next());
        let item = self.items.get_mut(id).unwrap();
        item.revisions.push((revision, content.to_vec()));
        self.changed(id);
    }

    /// Deleted for good.
    pub fn delete(&mut self, id: &str) {
        self.items.remove(id).unwrap();
        self.changed(id);
    }

    pub fn trash(&mut self, id: &str) {
        self.items.get_mut(id).unwrap().trashed = true;
        self.changed(id);
    }

    pub fn content(&self, id: &str) -> &[u8] {
        &self.items[id].revisions.last().unwrap().1
    }

    /// From now on the search does not see what changes, until [`search_catches_up`].
    ///
    /// [`search_catches_up`]: Self::search_catches_up
    pub fn search_falls_behind(&mut self) {
        self.searched = Some(self.items.clone());
    }

    pub fn search_catches_up(&mut self) {
        self.searched = None;
    }

    fn describe(&self, id: &str) -> Value {
        let item = &self.items[id];
        let mut value = json!({
            "id": id, "name": item.name, "mimeType": item.mime, "version": item.version.to_string(),
            "createdTime": "2026-01-01T00:00:00.000Z", "modifiedTime": item.modified,
            "trashed": in_trash(&self.items, id), "explicitlyTrashed": item.trashed, "ownedByMe": true,
            "capabilities": {
                "canDownload": true, "canTrash": true, "canListChildren": item.mime == FOLDER,
            },
        });
        if !item.parents.is_empty() {
            value["parents"] = json!(item.parents);
        }
        if let Some((revision, content)) = item.revisions.last() {
            value["size"] = json!(content.len().to_string());
            value["md5Checksum"] = json!(Md5Hash::of(content).to_string());
            value["headRevisionId"] = json!(revision);
        }
        for (key, other) in item.says.as_object().unwrap() {
            value[key] = other.clone();
        }
        value
    }

    fn found(&self, ids: &[String], request: &Request, extra: Value) -> Answer {
        let from: usize = match request.q("pageToken") {
            "" => 0,
            token => match token.strip_prefix('p').and_then(|n| n.parse().ok()) {
                Some(from) => from,
                None => return Answer::error(400, "invalid"),
            },
        };
        let mut body = extra;
        if self.endless_search || self.repeating_search {
            let first = ids.iter().take(usize::from(self.repeating_search));
            body["files"] = first.map(|id| self.describe(id)).collect();
            body["nextPageToken"] = json!(format!("p{}", from + 1));
            return Answer::json(&body);
        }
        let page: Vec<_> = (ids.iter().skip(from).take(self.page_size))
            .map(|id| self.describe(id))
            .collect();
        if from + page.len() < ids.len() {
            body["nextPageToken"] = json!(format!("p{}", from + page.len()));
        }
        body["files"] = json!(page);
        Answer::json(&body)
    }

    fn list(&self, request: &Request) -> Answer {
        let search = request.q("q");
        if search.is_empty() {
            let ids: Vec<_> = (self.items.keys())
                .filter(|id| *id != ROOT)
                .cloned()
                .collect();
            return self.found(&ids, request, json!({ "incompleteSearch": false }));
        }
        let (parent, rest) = search
            .strip_prefix('\'')
            .and_then(|rest| rest.split_once("' in parents and "))
            .unwrap_or_else(|| panic!("a search the fake does not know: {search}"));
        let (rest, trashed) = match rest.strip_suffix("trashed = false") {
            Some(rest) => (rest, false),
            None => (rest.strip_suffix("trashed = true").unwrap(), true),
        };
        let name = (!rest.is_empty()).then(|| {
            let quoted = rest.strip_prefix("name = '").unwrap();
            let quoted = quoted.strip_suffix("' and ").unwrap();
            quoted.replace("\\'", "'").replace("\\\\", "\\")
        });
        if !self.items.contains_key(parent) {
            return Answer::error(404, "notFound");
        }
        // The search may be behind, and what it finds is described as it is now.
        let searched = self.searched.as_ref().unwrap_or(&self.items);
        let is_hidden = self.describe(parent)["capabilities"]["canListChildren"] == false;
        let ids: Vec<_> = (searched.iter())
            .filter(|(id, item)| {
                !is_hidden
                    && self.items.contains_key(*id)
                    && item.parents.iter().any(|p| p == parent)
                    && in_trash(searched, id) == trashed
                    // Google's search is not said to be exact.
                    && name.as_ref().is_none_or(|n| n.eq_ignore_ascii_case(&item.name))
            })
            .map(|(id, _)| id.clone())
            .collect();
        self.found(&ids, request, json!({}))
    }

    fn list_changes(&self, request: &Request) -> Answer {
        let Some(from) = (request.q("pageToken").parse::<usize>().ok())
            .filter(|from| (self.log_starts..=self.changes.len()).contains(from))
        else {
            return Answer::error(400, "invalid");
        };
        let changes: Vec<_> = (self.changes.iter().skip(from).take(self.page_size))
            .map(|id| {
                let mut change = json!({ "changeType": "file", "fileId": id, "removed": true });
                if self.items.contains_key(id) {
                    change["removed"] = json!(false);
                    change["file"] = self.describe(id);
                }
                change
            })
            .collect();
        let next = from + changes.len();
        let link = if next < self.changes.len() {
            "nextPageToken"
        } else {
            "newStartPageToken"
        };
        Answer::json(&json!({ "changes": changes, link: next.to_string() }))
    }

    /// Creates or changes an item by its metadata, and gives it `content`.
    fn apply(
        &mut self,
        id: &str,
        is_new: bool,
        metadata: &Value,
        content: Option<Vec<u8>>,
    ) -> Answer {
        if is_new {
            if self.items.contains_key(id) {
                return Answer::error(409, "fileIdInUse");
            }
            let parent = metadata["parents"][0].as_str().unwrap();
            if !self.items.contains_key(parent) {
                return Answer::error(404, "notFound");
            }
            self.add(id, "", "application/octet-stream", &[parent]);
        }
        let Some(item) = self.items.get_mut(id) else {
            return Answer::error(404, "notFound");
        };
        let text = |key: &str| metadata[key].as_str().map(str::to_owned);
        if let Some(name) = text("name") {
            item.name = name;
        }
        if let Some(mime) = text("mimeType") {
            item.mime = mime;
        }
        if let Some(modified) = text("modifiedTime") {
            item.modified = modified;
        }
        if let Some(trashed) = metadata["trashed"].as_bool() {
            item.trashed = trashed;
        }
        match content {
            Some(content) => self.write(id, &content),
            None => self.changed(id),
        }
        Answer::json(&self.describe(id))
    }

    fn upload_part(&mut self, request: &Request, keep: Option<usize>) -> Answer {
        let key = request.q("upload_id").to_owned();
        let Some(session) = self.sessions.get_mut(&key) else {
            return Answer::error(404, "notFound");
        };
        let range = request.headers["content-range"]
            .strip_prefix("bytes ")
            .unwrap();
        let (range, total) = range.split_once('/').unwrap();
        assert_eq!(total.parse(), Ok(session.total));
        if range != "*" {
            let (start, end) = range.split_once('-').unwrap();
            let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
            assert_eq!(end - start + 1, request.body.len());
            assert_eq!(
                start,
                session.data.len(),
                "a part begins where the server stands"
            );
            assert!(end + 1 == session.total || request.body.len().is_multiple_of(256 * 1024));
            let kept = keep.unwrap_or(request.body.len());
            session.data.extend_from_slice(&request.body[..kept]);
        }
        if session.data.len() < session.total {
            let mut answer = Answer::new(308, Vec::new());
            if !session.data.is_empty() {
                answer.header("Range", &format!("bytes=0-{}", session.data.len() - 1));
            }
            return answer;
        }
        let id = session.id.clone();
        if session.done && self.silent_sessions {
            return Answer::new(200, Vec::new());
        }
        if session.done {
            // A finished session goes on answering with its file.
            return if self.items.contains_key(&id) {
                Answer::json(&self.describe(&id))
            } else {
                Answer::error(404, "notFound")
            };
        }
        let (is_new, metadata) = (session.is_new, session.metadata.clone());
        let data = session.data.clone();
        let answer = self.apply(&id, is_new, &metadata, Some(data));
        if answer.status == 200
            && let Some(session) = self.sessions.get_mut(&key)
        {
            session.done = true;
            if self.silent_sessions {
                return Answer::new(200, Vec::new());
            }
        }
        answer
    }

    fn start_upload(&mut self, request: &Request, id: Option<&str>, uri: &str) -> Answer {
        let content_type = &request.headers["content-type"];
        if request.q("uploadType") == "multipart" {
            let boundary = content_type
                .strip_prefix("multipart/related; boundary=")
                .unwrap();
            let (metadata, content) = split_multipart(&request.body, boundary);
            let is_new = id.is_none();
            let id = id.map_or_else(
                || metadata["id"].as_str().unwrap().to_owned(),
                str::to_owned,
            );
            return self.apply(&id, is_new, &metadata, Some(content));
        }
        let metadata: Value = serde_json::from_slice(&request.body).unwrap();
        let session = Session {
            is_new: id.is_none(),
            id: id.map_or_else(
                || metadata["id"].as_str().unwrap().to_owned(),
                str::to_owned,
            ),
            total: request.headers["x-upload-content-length"].parse().unwrap(),
            data: Vec::new(),
            done: false,
            metadata,
        };
        if session.is_new && self.items.contains_key(&session.id) {
            return Answer::error(409, "fileIdInUse");
        }
        let key = format!("SECRETSESSION{}", self.next());
        let address = format!("{uri}{}?uploadType=resumable&upload_id={key}", request.path);
        self.sessions.insert(key, session);
        let mut answer = Answer::new(200, Vec::new());
        answer.header("Location", &address);
        answer
    }

    /// Whatever was still to break does not.
    pub fn forget_breaks(&mut self) {
        self.breaks.clear();
    }

    /// Every session is forgotten, as after a week.
    pub fn forget_sessions(&mut self) {
        self.sessions.clear();
    }

    fn download(&self, id: &str, request: &Request) -> Answer {
        let Some((_, content)) = self.items.get(id).and_then(|item| item.revisions.last()) else {
            return Answer::error(403, "fileNotDownloadable");
        };
        let Some(range) = request.headers.get("range") else {
            return Answer::new(200, content.clone());
        };
        let from: usize = (range.strip_prefix("bytes=").unwrap())
            .strip_suffix('-')
            .unwrap()
            .parse()
            .unwrap();
        if from >= content.len() {
            return Answer::error(416, "requestedRangeNotSatisfiable");
        }
        let mut answer = Answer::new(206, content[from..].to_vec());
        let range = format!("bytes {from}-{}/{}", content.len() - 1, content.len());
        answer.header("Content-Range", &range);
        answer
    }

    /// Serves `request` as `how` says: the answer, and how much of its body goes out. `None` when
    /// the connection is lost.
    fn broken(
        &mut self,
        request: &mut Request,
        how: Option<Break>,
        uri: &str,
    ) -> Option<(Answer, Option<usize>)> {
        Some(match how {
            Some(Break::LostBefore) => return None,
            Some(Break::LostAfter) => {
                self.serve(request, None, uri);
                return None;
            }
            Some(Break::Error(status, reason, retry_after)) => {
                let mut answer = Answer::error(status, reason);
                if let Some(retry_after) = retry_after {
                    answer.header("Retry-After", retry_after);
                }
                (answer, None)
            }
            Some(Break::CutError(status, reason)) => (Answer::error(status, reason), Some(5)),
            Some(Break::HangInError(status)) => (Answer::error(status, "unheard"), Some(0)),
            Some(Break::Answer(status, body)) => (Answer::new(status, body.into_bytes()), None),
            Some(Break::Cut(length)) => (self.serve(request, None, uri), Some(length)),
            Some(Break::Keep(length)) => (self.serve(request, Some(length), uri), None),
            Some(Break::NoRange) => {
                request.headers.remove("range");
                (self.serve(request, None, uri), None)
            }
            Some(Break::Header(name, value)) => {
                let mut answer = self.serve(request, None, uri);
                answer.headers = (answer.headers.split_inclusive("\r\n"))
                    .filter(|line| !line.starts_with(&format!("{name}: ")))
                    .collect();
                if !value.is_empty() {
                    answer.header(name, value);
                }
                (answer, None)
            }
            Some(Break::First(_) | Break::Hang) | None => (self.serve(request, None, uri), None),
        })
    }

    fn serve(&mut self, request: &Request, keep: Option<usize>, uri: &str) -> Answer {
        let is_session = request.method == "PUT";
        // The address of a session is enough, and no token may be sent where it is not needed.
        assert_eq!(request.headers.contains_key("authorization"), !is_session);
        if !is_session
            && !self.token.is_empty()
            && request.headers["authorization"] != format!("Bearer {}", self.token)
        {
            return Answer::error(401, "authError");
        }
        let path = request.path.clone();
        if let Some(upload) = path.strip_prefix("/upload/drive/v3/files") {
            return match request.method.as_str() {
                "PUT" => self.upload_part(request, keep),
                "POST" => self.start_upload(request, None, uri),
                "PATCH" => self.start_upload(request, upload.strip_prefix('/'), uri),
                other => panic!("{other} {path}"),
            };
        }
        let known = |id: &str| {
            if id == "root" {
                ROOT.to_owned()
            } else {
                id.to_owned()
            }
        };
        match (
            request.method.as_str(),
            path.strip_prefix("/drive/v3/").unwrap(),
        ) {
            ("GET", "about") => Answer::json(&json!({
                "user": { "permissionId": "0123456789", "displayName": "Test Person",
                          "emailAddress": "test@example.com" },
                "storageQuota": { "limit": "1000", "usage": "400" },
            })),
            ("GET", "files/generateIds") => {
                let count: u64 = request.q("count").parse().unwrap();
                let ids: Vec<_> = (0..count).map(|_| format!("new{}", self.next())).collect();
                Answer::json(&json!({ "ids": ids }))
            }
            ("GET", "changes/startPageToken") => {
                Answer::json(&json!({ "startPageToken": self.changes.len().to_string() }))
            }
            ("GET", "changes") => self.list_changes(request),
            ("GET", "files") => self.list(request),
            ("POST", "files") => {
                let metadata: Value = serde_json::from_slice(&request.body).unwrap();
                self.apply(metadata["id"].as_str().unwrap(), true, &metadata, None)
            }
            (method, path) => {
                let id = path.strip_prefix("files/").unwrap();
                if let Some(id) = id.strip_suffix("/revisions") {
                    let revisions: Vec<_> = (self.items[id].revisions.iter())
                        .map(|(revision, _)| json!({ "id": revision }))
                        .collect();
                    return Answer::json(&json!({ "revisions": revisions }));
                }
                let id = known(id);
                if !self.items.contains_key(&id) {
                    return Answer::error(404, "notFound");
                }
                match method {
                    "GET" if request.q("alt") == "media" => self.download(&id, request),
                    "GET" => Answer::json(&self.describe(&id)),
                    "PATCH" => {
                        let metadata = serde_json::from_slice(&request.body).unwrap();
                        let (add, remove) = (request.q("addParents"), request.q("removeParents"));
                        if !add.is_empty() {
                            if !self.items.contains_key(add) {
                                return Answer::error(404, "notFound");
                            }
                            let parents = &mut self.items.get_mut(&id).unwrap().parents;
                            parents.retain(|parent| parent != remove);
                            parents.push(add.to_owned());
                        }
                        self.apply(&id, false, &metadata, None)
                    }
                    other => panic!("{other} is never sent: nothing is deleted for good"),
                }
            }
        }
    }
}

fn split_multipart(body: &[u8], boundary: &str) -> (Value, Vec<u8>) {
    let find = |body: &[u8], what: &[u8]| {
        body.windows(what.len())
            .position(|window| window == what)
            .unwrap()
    };
    let start = find(body, b"\r\n\r\n") + 4;
    let rest = &body[start..];
    let separator = format!("\r\n--{boundary}");
    let end = find(rest, separator.as_bytes());
    let metadata = serde_json::from_slice(&rest[..end]).unwrap();
    let rest = &rest[end + separator.len()..];
    let content = &rest[find(rest, b"\r\n\r\n") + 4..];
    let content = content
        .strip_suffix(format!("{separator}--\r\n").as_bytes())
        .unwrap();
    (metadata, content.to_vec())
}

struct Answer {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

impl Answer {
    fn new(status: u16, body: Vec<u8>) -> Self {
        Self {
            status,
            headers: String::new(),
            body,
        }
    }

    fn json(value: &Value) -> Self {
        let mut answer = Self::new(200, value.to_string().into_bytes());
        answer.header("Content-Type", "application/json; charset=UTF-8");
        answer
    }

    /// An error in the shape of Google's guide.
    fn error(status: u16, reason: &str) -> Self {
        let message = "PRIVATE words about SECRETNAME";
        let mut answer = Self::json(&json!({ "error": {
            "code": status, "message": message,
            "errors": [{ "domain": "global", "reason": reason, "message": message }],
        } }));
        answer.status = status;
        answer
    }

    fn header(&mut self, name: &str, value: &str) {
        let _ = write!(self.headers, "{name}: {value}\r\n");
    }
}

/// The running server. It ends with the test's runtime.
pub struct FakeDrive {
    state: Arc<Mutex<State>>,
    pub uri: String,
}

impl FakeDrive {
    /// A drive with nothing but its root.
    pub async fn start() -> Self {
        let mut state = State {
            page_size: 1000,
            ..State::default()
        };
        state.add(ROOT, "My Drive", FOLDER, &[]);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let uri = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(state));
        let (shared, address) = (Arc::clone(&state), uri.clone());
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (state, uri) = (Arc::clone(&shared), address.clone());
                tokio::spawn(async move { serve(stream, &state, &uri).await });
            }
        });
        Self { state, uri }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn drive(&self) -> MyDrive {
        common::my_drive(&self.uri)
    }

    /// Breaks the next request that `matches`; several for the same request break one after the
    /// other.
    pub fn next(&self, matches: impl Fn(&Request) -> bool + Send + 'static, how: Break) {
        self.state().breaks.push((Box::new(matches), how));
    }

    /// Does something to the drive right before the next request that `matches` is served.
    pub fn before(
        &self,
        matches: impl Fn(&Request) -> bool + Send + 'static,
        what: impl FnOnce(&mut State) + Send + 'static,
    ) {
        self.next(matches, Break::First(Box::new(what)));
    }

    /// How many requests came that `matches`.
    pub fn count(&self, matches: impl Fn(&Request) -> bool) -> usize {
        self.state()
            .requests
            .iter()
            .filter(|request| matches(request))
            .count()
    }
}

async fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut data = Vec::new();
    let mut buffer = vec![0; 64 * 1024];
    let head = loop {
        if let Some(end) = data.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
        let read = stream
            .read(&mut buffer)
            .await
            .ok()
            .filter(|read| *read > 0)?;
        data.extend_from_slice(&buffer[..read]);
    };
    let text = String::from_utf8(data[..head].to_vec()).unwrap();
    let mut lines = text.split("\r\n");
    let mut first = lines.next().unwrap().split(' ');
    let method = first.next().unwrap().to_owned();
    let url = Url::parse(&format!("http://fake{}", first.next().unwrap())).unwrap();
    let headers: HashMap<String, String> = lines
        .filter_map(|line| line.split_once(": "))
        .map(|(name, value)| (name.to_ascii_lowercase(), value.to_owned()))
        .collect();
    let length = headers
        .get("content-length")
        .map_or(0, |length| length.parse().unwrap());
    let mut body = data.split_off(head + 4);
    while body.len() < length {
        let read = stream
            .read(&mut buffer)
            .await
            .ok()
            .filter(|read| *read > 0)?;
        body.extend_from_slice(&buffer[..read]);
    }
    Some(Request {
        method,
        path: url.path().to_owned(),
        query: url.query_pairs().into_owned().collect(),
        headers,
        body,
    })
}

async fn serve(mut stream: TcpStream, state: &Mutex<State>, uri: &str) {
    let Some(mut request) = read_request(&mut stream).await else {
        return;
    };
    let (served, hangs) = {
        let mut state = state.lock().unwrap();
        state.requests.push(request.clone());
        let how = loop {
            let at = state
                .breaks
                .iter()
                .position(|(matches, _)| matches(&request));
            match at.map(|at| state.breaks.remove(at).1) {
                Some(Break::First(what)) => what(&mut state),
                how => break how,
            }
        };
        let hangs = matches!(how, Some(Break::HangInError(_)));
        let served = match how {
            Some(Break::Hang) => None,
            how => Some(state.broken(&mut request, how, uri)),
        };
        (served, hangs)
    };
    let (answer, cut) = match served {
        Some(Some(served)) => served,
        // The connection is lost.
        Some(None) => return,
        None => return std::future::pending().await,
    };
    let head = format!(
        "HTTP/1.1 {} X\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n",
        answer.status,
        answer.headers,
        answer.body.len()
    );
    let body = &answer.body[..cut.unwrap_or(answer.body.len()).min(answer.body.len())];
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    if hangs {
        return std::future::pending().await;
    }
    let _ = stream.shutdown().await;
}
