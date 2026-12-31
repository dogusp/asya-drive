//! The writing half of the fake Graph: new folders and files, upload sessions, renames and deletions,
//! with the refusals the core's tests depend on (a name that is taken, a version that is not the
//! current one). What was written is served by every later request, and [`Script::changes`] says what
//! was done. No write may be blind: one to an item that exists has to name the version it knows. Each is
//! told in the drive's next page of changes.

use serde_json::{Value, json};
use wiremock::{Request, ResponseTemplate};

use std::collections::HashMap;

use super::{DeltaReply, ItemReply, Script, answer, not_there};

/// When an upload session ends: never, for a test.
const NEVER: &str = "2099-01-01T00:00:00Z";

/// Where an upload goes.
#[derive(Debug, Clone)]
enum To {
    New { parent: String, name: String },
    Replace(String),
}

/// An upload that was begun.
#[derive(Debug)]
pub(super) struct Upload {
    to: To,
    /// What the session's request said of the item.
    about: Value,
    bytes: Vec<u8>,
    /// How many there will be, as the first part says.
    total: Option<usize>,
    /// The file is made only by a last, empty request.
    commits: bool,
}

impl Upload {
    fn is_whole(&self) -> bool {
        self.total == Some(self.bytes.len())
    }
}

/// A drive that is not the account's for a while.
#[derive(Debug)]
pub struct PutAside {
    items: HashMap<String, ItemReply>,
    contents: HashMap<String, Vec<u8>>,
    delta: HashMap<&'static str, DeltaReply>,
    written: Vec<Value>,
}

fn refusal(status: u16, code: &str) -> ResponseTemplate {
    answer(
        status,
        &json!({ "error": { "code": code, "message": "the test says so" } }),
    )
}

/// A part of a path as it was before it was encoded.
fn decoded(part: &str) -> String {
    // As the value of a form, in which only these two mean something else.
    let part = part.replace('+', "%2B").replace('&', "%26");
    let form = format!("x={part}");
    let (_, value) = form_urlencoded::parse(form.as_bytes()).next().unwrap();
    value.into_owned()
}

fn is_in(item: &Value, parent: &str) -> bool {
    item["parentReference"]["id"]
        .as_str()
        .is_some_and(|id| id.eq_ignore_ascii_case(parent))
}

impl Script {
    /// Puts a folder on the drive; returns it as a listing gives it.
    pub fn put_folder(&mut self, id: &str, parent: &str, name: &str) -> Value {
        let mut item = super::folder(id, parent, name);
        item["eTag"] = json!(format!("\"e{id}\""));
        self.items
            .insert(id.to_uppercase(), ItemReply::Is(item.clone()));
        item
    }

    /// The account has a new, empty drive: nothing of the old one is in it, which is returned.
    pub fn new_drive(&mut self) -> PutAside {
        self.uploads.clear();
        PutAside {
            items: std::mem::take(&mut self.items),
            contents: std::mem::take(&mut self.contents),
            delta: std::mem::take(&mut self.delta),
            written: std::mem::take(&mut self.written),
        }
    }

    /// The account has the drive `old` again.
    pub fn old_drive(&mut self, old: PutAside) {
        self.new_drive();
        self.items = old.items;
        self.contents = old.contents;
        self.delta = old.delta;
        self.written = old.written;
    }

    /// Whether a drive's changes were asked for with everything written so far told before.
    pub fn told_all(&self) -> bool {
        !self.written.is_empty() && self.told == self.written.len()
    }

    /// What `parent` holds with this name, in any letter case.
    pub fn find(&self, parent: &str, name: &str) -> Option<Value> {
        self.present().find(|item| {
            let its = item["name"].as_str().unwrap_or_default();
            is_in(item, parent) && its.to_lowercase() == name.to_lowercase()
        })
    }

    /// What the file `name` in `parent` holds.
    pub fn content_of(&self, parent: &str, name: &str) -> Option<Vec<u8>> {
        let id = self.find(parent, name)?["id"].as_str()?.to_uppercase();
        self.contents.get(&id).cloned()
    }

    fn present(&self) -> impl Iterator<Item = Value> {
        self.items.values().filter_map(|reply| match reply {
            ItemReply::Is(item) => Some(item.clone()),
            _ => None,
        })
    }

    fn present_as(&self, id: &str) -> Option<Value> {
        match self.items.get(&id.to_uppercase()) {
            Some(ItemReply::Is(item)) => Some(item.clone()),
            _ => None,
        }
    }

    fn new_id(&mut self) -> String {
        self.made += 1;
        format!("UP{}", self.made)
    }

    /// A request about `path`, what follows `/items/` in its address, when it is one that writes or
    /// that asks for an item by its name.
    pub(super) fn writing(&mut self, request: &Request, path: &str) -> Option<ResponseTemplate> {
        let method = request.method.as_str();
        if let Some((parent, rest)) = path.split_once(":/") {
            let parent = decoded(parent);
            let (name, action) = rest.split_once(":/").unwrap_or((rest, ""));
            let name = decoded(name);
            return Some(match (method, action) {
                ("GET", "") => match self.find(&parent, &name) {
                    Some(item) => answer(200, &item),
                    None => not_there(),
                },
                ("POST", "createUploadSession") => self.begin(To::New { parent, name }, request),
                ("PUT", "content") => {
                    self.make(&To::New { parent, name }, &json!({}), &request.body)
                }
                _ => refusal(400, "invalidRequest"),
            });
        }
        let (id, action) = path.split_once('/').unwrap_or((path, ""));
        let id = decoded(id);
        Some(match (method, action) {
            ("POST", "children") => self.make_folder(&id, request),
            ("POST", "createUploadSession") => match self.refused(&id, request) {
                Some(refusal) => refusal,
                None => self.begin(To::Replace(id), request),
            },
            ("PUT", "content") => match self.refused(&id, request) {
                Some(refusal) => refusal,
                None => self.make(&To::Replace(id), &json!({}), &request.body),
            },
            ("PATCH", "") => match self.refused(&id, request) {
                Some(refusal) => refusal,
                None => self.change(&id, request),
            },
            ("POST", "checkin") => match self.present_as(&id) {
                None => not_there(),
                Some(mut item) => {
                    item["publication"] = json!({ "level": "published" });
                    // Its tag is another one from now on.
                    item["eTag"] = json!(format!("\"e{}\"", self.new_version()));
                    self.changes.push(format!("check in {id}"));
                    self.items
                        .insert(id.to_uppercase(), ItemReply::Is(item.clone()));
                    self.written.push(item);
                    ResponseTemplate::new(204)
                }
            },
            ("DELETE", "") => {
                if let Some(refusal) = self.refused(&id, request) {
                    refusal
                } else {
                    self.changes.push(format!("recycle {id}"));
                    self.take_all(&id);
                    ResponseTemplate::new(204)
                }
            }
            _ => return None,
        })
    }

    /// Why a request about the item `id` is refused: it is not there, or not the version the request
    /// is about.
    fn refused(&self, id: &str, request: &Request) -> Option<ResponseTemplate> {
        let Some(item) = self.present_as(id) else {
            return Some(not_there());
        };
        let wanted = request.headers.get("if-match");
        let wanted = wanted
            .unwrap_or_else(|| panic!("a blind {} of {id}", request.method))
            .to_str()
            .unwrap();
        let is_current = ["eTag", "cTag"]
            .iter()
            .any(|tag| item[*tag].as_str() == Some(wanted));
        (!is_current).then(|| refusal(412, "resourceModified"))
    }

    /// Takes an item off the drive, with what is in it.
    fn take_all(&mut self, id: &str) {
        let within: Vec<String> = self
            .present()
            .filter(|item| is_in(item, id))
            .filter_map(|item| item["id"].as_str().map(str::to_owned))
            .collect();
        for inner in within {
            self.take_all(&inner);
        }
        let gone = self.take(id);
        self.written.push(gone);
    }

    fn make_folder(&mut self, parent: &str, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let name = body["name"].as_str().unwrap();
        if self.find(parent, name).is_some() {
            return refusal(409, "nameAlreadyExists");
        }
        let id = self.new_id();
        self.changes.push(format!("folder {name}"));
        let made = self.put_folder(&id, parent, name);
        self.written.push(made.clone());
        answer(201, &made)
    }

    /// Another name, folder or time for the item `id`.
    fn change(&mut self, id: &str, request: &Request) -> ResponseTemplate {
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        let mut item = self.present_as(id).unwrap();
        if let Some(name) = body["name"].as_str() {
            item["name"] = json!(name);
        }
        if let Some(parent) = body["parentReference"]["id"].as_str() {
            item["parentReference"]["id"] = json!(parent);
        }
        if let Some(times) = body.get("fileSystemInfo") {
            item["fileSystemInfo"] = times.clone();
        }
        let parent = item["parentReference"]["id"].as_str().unwrap();
        let taken = self.find(parent, item["name"].as_str().unwrap());
        if taken.is_some_and(|taken| taken["id"] != item["id"]) {
            return refusal(409, "nameAlreadyExists");
        }
        item["eTag"] = json!(format!("\"e{}\"", self.new_version()));
        self.changes.push(format!("change {id}"));
        self.items
            .insert(id.to_uppercase(), ItemReply::Is(item.clone()));
        self.written.push(item.clone());
        answer(200, &item)
    }

    /// Opens an upload session.
    fn begin(&mut self, to: To, request: &Request) -> ResponseTemplate {
        if let To::New { parent, name } = &to
            && self.find(parent, name).is_some()
        {
            return refusal(409, "nameAlreadyExists");
        }
        let body: Value = serde_json::from_slice(&request.body).unwrap();
        self.made += 1;
        let key = format!("session-{}", self.made);
        let address = format!("{}/up/{key}", self.server);
        let upload = Upload {
            to,
            about: body["item"].clone(),
            bytes: Vec::new(),
            total: None,
            commits: body["deferCommit"] == json!(true),
        };
        self.uploads.insert(key, upload);
        answer(
            200,
            &json!({ "uploadUrl": address, "expirationDateTime": NEVER }),
        )
    }

    /// A request to the address of the session `key`, which is all the right it needs.
    pub(super) fn session(&mut self, key: &str, request: &Request) -> ResponseTemplate {
        assert!(
            !request.headers.contains_key("authorization"),
            "the access token was sent to an upload address"
        );
        let Some(upload) = self.uploads.get_mut(key) else {
            return not_there();
        };
        let is_whole = match request.method.as_str() {
            "GET" => false,
            "DELETE" => {
                self.uploads.remove(key);
                return ResponseTemplate::new(204);
            }
            // The empty request that makes the file.
            "POST" => {
                if !upload.commits || !upload.is_whole() || !request.body.is_empty() {
                    return refusal(400, "invalidRequest");
                }
                self.deferred += 1;
                true
            }
            _ => {
                let range = request.headers["content-range"].to_str().unwrap();
                let (from, rest) = range
                    .strip_prefix("bytes ")
                    .and_then(|range| range.split_once('-'))
                    .unwrap();
                if from.parse() != Ok(upload.bytes.len()) {
                    return refusal(416, "invalidRange");
                }
                upload.bytes.extend_from_slice(&request.body);
                let (_, total) = rest.split_once('/').unwrap();
                upload.total = Some(total.parse().unwrap());
                upload.is_whole() && !upload.commits
            }
        };
        if !is_whole {
            // With all of it there nothing more is expected, and the session waits for the last request.
            let next = if upload.is_whole() {
                json!([])
            } else {
                json!([format!("{}-", upload.bytes.len())])
            };
            let status = if request.method.as_str() == "GET" {
                200
            } else {
                202
            };
            return answer(
                status,
                &json!({ "expirationDateTime": NEVER, "nextExpectedRanges": next }),
            );
        }
        let upload = self.uploads.remove(key).unwrap();
        self.make(&upload.to, &upload.about, &upload.bytes)
    }

    /// Makes the file.
    fn make(&mut self, to: &To, about: &Value, bytes: &[u8]) -> ResponseTemplate {
        let (status, id, parent, name) = match to {
            To::New { parent, name } => {
                if self.find(parent, name).is_some() {
                    return refusal(409, "nameAlreadyExists");
                }
                self.changes.push(format!("new {name}"));
                (201, self.new_id(), parent.clone(), name.clone())
            }
            To::Replace(id) => {
                let Some(item) = self.present_as(id) else {
                    return not_there();
                };
                self.changes.push(format!("replace {id}"));
                let text = |value: &Value| value.as_str().unwrap().to_owned();
                let parent = text(&item["parentReference"]["id"]);
                (200, text(&item["id"]), parent, text(&item["name"]))
            }
        };
        let mut item = self.put_bytes(&id, &parent, &name, bytes);
        if let Some(times) = about.get("fileSystemInfo") {
            item["fileSystemInfo"] = times.clone();
        }
        if let Some(level) = self.new_files_are {
            item["publication"] = json!({ "level": level });
        }
        self.items
            .insert(id.to_uppercase(), ItemReply::Is(item.clone()));
        self.written.push(item.clone());
        answer(status, &item)
    }
}
