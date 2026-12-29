//! A Google test account's My Drive. What another device would do goes through `crates/gdrive`; what that crate
//! refuses on purpose or has no call for (a second item of one name, a document, a folder trashed with all
//! that is in it, an old version) is asked of Google directly.

use std::{sync::Arc, time::Duration};

use asya_drive_auth::http::{Reach, build_client};
use asya_drive_gdrive::{
    self as provider, AccessTokens as _, Cursor, Destination, FeedAnswer, FileContent, FileVersion,
    Item, ItemAnswer, Known, Md5Hash, MyDrive, Name, NativeKind, Partial, Placement, ReadFrom,
    Session, Timestamp, Upload, UploadEnd, UploadStart, UploadTo, Written, link_file_content,
};
use asya_drive_state::{DeltaLink, DeltaPage, DriveId, Failure, HashKind, ItemId};
use reqwest::Method;
use serde_json::{Value, json};
use url::Url;

use crate::{
    cloud::{Cloud, Kind, Live, MODIFIED, Restored, Seen, ensure, told},
    stored,
    watched::{Moments, Watched},
};

#[derive(Clone)]
pub(crate) struct Google {
    drive: MyDrive,
    id: DriveId,
    session: Session,
    http: reqwest::Client,
    moments: Arc<Moments>,
}

/// A version in a file's history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Version {
    pub(crate) id: String,
    pub(crate) hash: String,
}

/// An error of Google's by its code alone: its words may name an item or a person.
fn coded(what: &str) -> impl Fn(provider::Error) -> String {
    move |error| format!("{what}: {}", error.code())
}

/// The name of the variant alone: there is an item in it, or Google's words.
fn variant(answer: &impl std::fmt::Debug) -> String {
    let whole = format!("{answer:?}");
    let is_name = |letter: &char| letter.is_ascii_alphanumeric() || *letter == '(';
    whole.chars().take_while(is_name).collect()
}

fn provider_id(id: &ItemId) -> Live<provider::ItemId> {
    provider::ItemId::new(id.as_str()).map_err(|error| told("an id", &error))
}

fn state_id(id: &provider::ItemId) -> Live<ItemId> {
    ItemId::new(id.as_str()).map_err(|error| told("an id", &error))
}

fn written(end: Result<Written, provider::Error>) -> Live<ItemId> {
    match end.map_err(coded("a change of the drive"))? {
        Written::Done(item) | Written::AlreadyThere(item) => state_id(&item.id),
        other => Err(format!("a change of the drive: {}", variant(&other))),
    }
}

/// An item as it has to look here: a document is its page.
fn seen(item: &Item) -> Live<Seen> {
    let page = item.link_file();
    let (name, size, hash) = match (&page, &item.kind) {
        (Some(page), _) => {
            let content = page.content.as_bytes();
            let hash = Google::hash(content);
            (page.name.clone(), Some(content.len() as u64), Some(hash))
        }
        (None, provider::ItemKind::File { hash, .. }) => {
            let hash = hash.known().map(|hash| hash.to_string());
            (item.name.as_str().to_owned(), item.size, hash)
        }
        (None, _) => (item.name.as_str().to_owned(), None, None),
    };
    Ok(Seen {
        id: state_id(&item.id)?,
        // In several folders is in none for certain.
        parent: item.placement.only().map(state_id).transpose()?,
        name,
        kind: match (&item.placement, &item.kind) {
            (Placement::Root, _) => Kind::Top,
            (_, provider::ItemKind::Folder) => Kind::Folder,
            (_, provider::ItemKind::File { .. } | provider::ItemKind::Native(_)) => Kind::File,
            _ => Kind::Other,
        },
        size,
        hash,
        etag: item.version.map(|version| version.to_string()),
        ctag: item.revision().map(|revision| revision.as_str().to_owned()),
        is_own: item.owned_by_me == Some(true),
    })
}

/// Google's word for why it refuses (`error.errors[].reason`), and nothing else of its answer.
fn reason(answer: &[u8]) -> String {
    let answer: Value = serde_json::from_slice(answer).unwrap_or_default();
    let reason = answer["error"]["errors"][0]["reason"].as_str();
    let reason = reason.unwrap_or("without a reason");
    let is_code = |letter: &char| letter.is_ascii_alphanumeric() || *letter == ' ';
    reason.chars().take_while(is_code).take(60).collect()
}

impl Google {
    /// The account whose sign-in the live tests of `crates/gdrive` stored. The session takes no token of
    /// another user than the one who signed in.
    pub(crate) async fn signed_in() -> Live<Self> {
        let session = stored::session();
        let account = provider::GoogleDrive::new(Arc::new(session.clone()));
        let account = account.map_err(coded("the account"))?;
        let now = account.identity().await.map_err(coded("the account"))?;
        let http = build_client("asya-drive-live-tests", Reach::HttpsOnly)
            .map_err(|_| "no HTTPS client can be made".to_owned())?;
        Ok(Self {
            id: DriveId::new(now.root.as_str()).map_err(|error| told("the drive's id", &error))?,
            drive: account.my_drive(now.root),
            session,
            http,
            moments: Arc::default(),
        })
    }

    /// What is to happen in the middle of the engine's work.
    pub(crate) fn moments(&self) -> &Moments {
        &self.moments
    }

    /// The page of the document `id`, when that is called `name`.
    pub(crate) fn page_of(id: &ItemId, name: &str) -> Live<Vec<u8>> {
        let page = link_file_content(NativeKind::Document, &provider_id(id)?, name);
        Ok(page.into_bytes())
    }

    /// Asks Google directly. A request that Google was not ready for goes again, unless it could make
    /// something twice.
    async fn ask(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        (kind, body): (&str, Vec<u8>),
    ) -> Live<(u16, Vec<u8>)> {
        let address = format!("https://www.googleapis.com/{path}");
        let url = Url::parse_with_params(&address, query)
            .map_err(|_| "an address of Google's cannot be made".to_owned())?;
        let lost = |_| "Google cannot be reached".to_owned();
        let mut waits = [1, 4, 16].into_iter();
        loop {
            let token = self.session.current().await.map_err(coded("a token"))?;
            let key = format!("Bearer {}", token.token.expose_secret());
            let request = self.http.request(method.clone(), url.clone());
            let request = request
                .header("Authorization", key)
                .header("Content-Type", kind)
                .body(body.clone());
            let answer = request.send().await.map_err(lost)?;
            let status = answer.status().as_u16();
            let answer = answer.bytes().await.map_err(lost)?;
            let is_busy = status == 429 || (status >= 500 && method != Method::POST);
            match waits.next().filter(|_| is_busy) {
                Some(wait) => tokio::time::sleep(Duration::from_secs(wait)).await,
                None => return Ok((status, answer.to_vec())),
            }
        }
    }

    /// The same for what has to be done.
    async fn have(
        &self,
        what: &str,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: (&str, Vec<u8>),
    ) -> Live<Vec<u8>> {
        let (status, answer) = self.ask(method, path, query, body).await?;
        ensure((200..300).contains(&status), || {
            format!("{what}: Google answered {status} {}", reason(&answer))
        })?;
        Ok(answer)
    }

    async fn have_json(
        &self,
        what: &str,
        method: Method,
        path: &str,
        query: &[(&str, &str)],
        body: &Value,
    ) -> Live<Value> {
        let body = ("application/json", body.to_string().into_bytes());
        let answer = self.have(what, method, path, query, body).await?;
        serde_json::from_slice(&answer).map_err(|_| format!("{what}: no JSON"))
    }

    /// A new, empty Google document.
    pub(crate) async fn make_document(&self, folder: &ItemId, name: &str) -> Live<ItemId> {
        let body = json!({
            "name": name,
            "mimeType": "application/vnd.google-apps.document",
            "parents": [folder.as_str()],
        });
        let query = [("fields", "id")];
        let made = self
            .have_json("a document", Method::POST, "drive/v3/files", &query, &body)
            .await?;
        let id = made["id"].as_str().ok_or("a document without an id")?;
        ItemId::new(id).map_err(|error| told("an id", &error))
    }

    /// Gives `item` a name that another in its folder may have: Google takes it.
    pub(crate) async fn rename_as_another(&self, item: &ItemId, name: &str) -> Live {
        let path = format!("drive/v3/files/{item}");
        let query = [("fields", "id")];
        self.have_json(
            "a name",
            Method::PATCH,
            &path,
            &query,
            &json!({ "name": name }),
        )
        .await
        .map(drop)
    }

    /// Asks for `item` to be in `folder` too; what Google answered.
    pub(crate) async fn put_in_another_folder_too(
        &self,
        item: &ItemId,
        folder: &ItemId,
    ) -> Live<String> {
        let path = format!("drive/v3/files/{item}");
        let query = [("addParents", folder.as_str()), ("fields", "id")];
        let body = ("application/json", b"{}".to_vec());
        let (status, answer) = self.ask(Method::PATCH, &path, &query, body).await?;
        Ok(if (200..300).contains(&status) {
            status.to_string()
        } else {
            format!("{status} {}", reason(&answer))
        })
    }

    /// All folders `item` is in.
    pub(crate) async fn folders_of(&self, item: &ItemId) -> Live<Vec<ItemId>> {
        match self.there(item).await?.placement {
            Placement::In(folder) => Ok(vec![state_id(&folder)?]),
            Placement::InSeveral(folders) => folders.iter().map(state_id).collect(),
            _ => Err("Google does not say where an item is".to_owned()),
        }
    }

    /// Whether it is in the trash: not gone, and not there either.
    pub(crate) async fn is_trashed(&self, item: &ItemId) -> Live<bool> {
        let said = self.drive.item(&provider_id(item)?).await;
        let said = said.map_err(coded("one item"))?;
        Ok(matches!(said, ItemAnswer::Trashed(_)))
    }

    /// New content for `file` in one request, without a look at what it has. The id of the version.
    pub(crate) async fn save_over(&self, file: &ItemId, content: &[u8]) -> Live<String> {
        let path = format!("upload/drive/v3/files/{file}");
        let query = [("uploadType", "media"), ("fields", "headRevisionId")];
        let body = ("application/octet-stream", content.to_vec());
        let answer = self.have("a new version", Method::PATCH, &path, &query, body);
        let answer: Value = serde_json::from_slice(&answer.await?).unwrap_or_default();
        let revision = answer["headRevisionId"].as_str().map(str::to_owned);
        revision.ok_or_else(|| "a new version without an id".to_owned())
    }

    /// The versions of `file`, the oldest first.
    pub(crate) async fn history(&self, file: &ItemId) -> Live<Vec<Version>> {
        let path = format!("drive/v3/files/{file}/revisions");
        let query = [
            ("pageSize", "1000"),
            ("fields", "revisions(id,md5Checksum)"),
        ];
        let body = ("application/json", Vec::new());
        let answer = self.have("a history", Method::GET, &path, &query, body);
        let answer: Value = serde_json::from_slice(&answer.await?).unwrap_or_default();
        let versions = answer["revisions"].as_array().ok_or("no history")?;
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        Ok(versions
            .iter()
            .map(|version| Version {
                id: text(&version["id"]),
                hash: text(&version["md5Checksum"]),
            })
            .collect())
    }

    /// What `file` had in the version `version`.
    pub(crate) async fn old_content(&self, file: &ItemId, version: &str) -> Live<Vec<u8>> {
        let path = format!("drive/v3/files/{file}/revisions/{version}");
        let body = ("application/json", Vec::new());
        self.have(
            "an old version",
            Method::GET,
            &path,
            &[("alt", "media")],
            body,
        )
        .await
    }

    async fn now(&self, id: &ItemId) -> Live<Option<Item>> {
        let said = self.drive.item(&provider_id(id)?).await;
        match said.map_err(coded("one item"))? {
            ItemAnswer::Present(item) => Ok(Some(*item)),
            ItemAnswer::Trashed(_) | ItemAnswer::Gone => Ok(None),
            ItemAnswer::Outside(_) => Err("an item left the drive".to_owned()),
        }
    }

    async fn there(&self, id: &ItemId) -> Live<Item> {
        let item = self.now(id).await?;
        item.ok_or_else(|| "an item to change is not on the drive any more".to_owned())
    }

    async fn new_id(&self) -> Live<provider::ItemId> {
        let ids = self.drive.account().new_ids(1).await;
        let mut ids = ids.map_err(coded("a new id"))?;
        ids.pop().ok_or_else(|| "Google gave no id".to_owned())
    }

    async fn send(&self, to: UploadTo, content: &[u8]) -> Live<ItemId> {
        let upload = Upload {
            to,
            content: FileContent::of(content),
            modified: Timestamp::from_unix_millis(MODIFIED),
            mime_type: None,
        };
        let content = Arc::new(content.to_vec());
        let begun = self.drive.start_upload(&upload, &content).await;
        let mut session = match begun.map_err(coded("an upload"))? {
            UploadStart::Ended(end) => return written(Ok(end)),
            UploadStart::Session(session) => session,
        };
        let end = self
            .drive
            .continue_upload(&mut session, &content, &|_| {})
            .await;
        match end.map_err(coded("an upload"))? {
            UploadEnd::Written(end) => written(Ok(end)),
            UploadEnd::StartAgain => Err("Google ended an upload".to_owned()),
        }
    }
}

impl Cloud for Google {
    type Drive = Watched;

    const HASH: HashKind = HashKind::Md5;

    /// Any text is a name.
    const REFUSED: &'static [&'static str] = &[];

    const NAMES_REPEAT: bool = true;

    fn account(&self) -> &'static str {
        "google"
    }

    fn id(&self) -> &DriveId {
        &self.id
    }

    fn drive(&self) -> Watched {
        let drive = asya_drive_engine::GoogleDrive::new(self.drive.clone());
        Watched::new(drive, Arc::clone(&self.moments))
    }

    fn hash(content: &[u8]) -> String {
        Md5Hash::of(content).to_string()
    }

    fn upload_address(session: &str) -> Option<String> {
        let kept: Value = serde_json::from_str(session).ok()?;
        kept["address"].as_str().map(str::to_owned)
    }

    async fn page(&self, after: Option<&DeltaLink>) -> Live<Result<DeltaPage, Failure>> {
        let cursor = after.map(|link| Cursor::new(link.as_str())).transpose();
        let cursor = cursor.map_err(|error| told("a cursor of the change feed", &error))?;
        let from = cursor.as_ref().map_or(ReadFrom::Start, ReadFrom::Cursor);
        let said = self.drive.feed_page(from).await;
        Ok(match said.map_err(coded("the change feed"))? {
            // As the daemon does: `feed_page` has put the top folder into the first page already.
            FeedAnswer::Page(page) => {
                let page = asya_drive_engine::GoogleDrive::delta_page(page)
                    .map_err(|error| told("a page of the change feed", &error))?;
                Ok(page)
            }
            FeedAnswer::Resync(_) => Err(Failure::LinkRefused),
        })
    }

    async fn children(&self, folder: &ItemId) -> Live<Vec<Seen>> {
        let folder = provider_id(folder)?;
        let mut found = Vec::new();
        let mut next: Option<Cursor> = None;
        loop {
            let page = self.drive.children_page(&folder, next.as_ref()).await;
            let page = page.map_err(coded("a folder's content"))?;
            ensure(page.outside.is_empty(), || {
                "a folder holds something that Google puts elsewhere".to_owned()
            })?;
            for item in &page.items {
                found.push(seen(item)?);
            }
            match page.next {
                Some(more) => next = Some(more),
                None => return Ok(found),
            }
        }
    }

    async fn look(&self, id: &ItemId) -> Live<Option<Seen>> {
        self.now(id).await?.as_ref().map(seen).transpose()
    }

    async fn content(&self, file: &Seen) -> Live<Vec<u8>> {
        let item = self.there(&file.id).await?;
        let now = seen(&item)?;
        ensure((&now.hash, &now.ctag) == (&file.hash, &file.ctag), || {
            "a file changed before it was read".to_owned()
        })?;
        if let Some(page) = item.link_file() {
            return Ok(page.content.into_bytes());
        }
        let version = FileVersion::of(&item).ok_or("no file")?;
        let (mut partial, mut content) = (Partial::new(), Vec::new());
        let never = std::future::pending();
        self.drive
            .download(
                &item.id,
                &version,
                &mut partial,
                &mut content,
                |_| {},
                never,
            )
            .await
            .map_err(|error| match error {
                provider::DownloadError::Provider(error) => coded("a download")(error),
                other => format!("a download: {}", variant(&other)),
            })?;
        Ok(content)
    }

    async fn make_folder(&self, parent: &ItemId, name: &str) -> Live<ItemId> {
        let to = Destination {
            parent: provider_id(parent)?,
            name: Name::new(name),
        };
        let id = self.new_id().await?;
        written(self.drive.create_folder(&id, &to).await)
    }

    async fn put(&self, parent: &ItemId, name: &str, content: &[u8]) -> Live<ItemId> {
        let to = Destination {
            parent: provider_id(parent)?,
            name: Name::new(name),
        };
        let id = self.new_id().await?;
        self.send(UploadTo::New { id, to }, content).await
    }

    async fn replace(&self, file: &ItemId, content: &[u8]) -> Live {
        let item = self.there(file).await?;
        let known = Known::of(&item);
        let to = UploadTo::Replace {
            item: item.id,
            known,
        };
        self.send(to, content).await.map(drop)
    }

    async fn relocate(&self, item: &ItemId, parent: Option<&ItemId>, name: Option<&str>) -> Live {
        let item = self.there(item).await?;
        let parent = match parent {
            Some(parent) => provider_id(parent)?,
            None => item
                .placement
                .only()
                .ok_or("an item in no single folder")?
                .clone(),
        };
        let to = Destination {
            parent,
            name: name.map_or_else(|| item.name.clone(), Name::new),
        };
        let known = Known::of(&item);
        written(self.drive.relocate(&item.id, &known, &to).await).map(drop)
    }

    /// A folder with all that is in it, as Google's web page does it.
    async fn recycle(&self, item: &ItemId) -> Live {
        let item = self.there(item).await?;
        let path = format!("drive/v3/files/{}", item.id);
        let query = [("fields", "id")];
        self.have_json(
            "the trash",
            Method::PATCH,
            &path,
            &query,
            &json!({ "trashed": true }),
        )
        .await
        .map(drop)
    }

    async fn restore(&self, item: &ItemId) -> Live<Restored> {
        written(self.drive.restore(&provider_id(item)?).await).map(|_| Restored::Yes)
    }
}

/// These need no account and run with every `cargo test`.
mod tests {
    use super::*;

    #[test]
    fn of_a_refusal_only_googles_code_is_told() {
        let answer = r#"{"error":{"code":403,"message":"No access to Taxes for a@example.com",
            "errors":[{"reason":"rateLimitExceeded","message":"No access to Taxes"}]}}"#;
        assert_eq!(reason(answer.as_bytes()), "rateLimitExceeded");
        for other in ["", "<html>", "{}", r#"{"error":"Taxes"}"#] {
            assert_eq!(reason(other.as_bytes()), "without a reason");
        }
        let refused: Result<Name, ()> = Ok(Name::new("Taxes"));
        assert_eq!(variant(&refused), "Ok(Name(5");
        assert_eq!(variant(&Some("Taxes")), "Some(");
    }
}
