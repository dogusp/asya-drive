//! A Microsoft test account's OneDrive.

use std::sync::Arc;

use asya_drive_engine::OneDrive;
use asya_drive_onedrive::{
    self as provider, AccountKind, ChildrenFrom, DeltaAnswer, DeltaFrom, Destination, DriveItem,
    FileContent, FileHash, FileVersion, Graph, GraphLink, ItemAnswer, ItemName, KnownVersion,
    NameFor, Partial, QuickXorHash, Recycled, Relocated, Relocation, RemoteFile, Timestamp, Upload,
    UploadTo, Written, probing,
};
use asya_drive_state::{DeltaLink, DeltaPage, DriveId, Failure, HashKind, ItemId};

use crate::{
    cloud::{Cloud, Kind, Live, MODIFIED, Restored, Seen, ensure},
    remote, sign_in,
};

/// An answer of Microsoft's without its own words, which may name somebody.
fn told(what: &str, answer: &dyn std::fmt::Debug) -> String {
    format!("{what}: {}", crate::told::told(answer))
}

pub(crate) struct Microsoft {
    graph: Graph,
    drive: provider::DriveId,
    id: DriveId,
    kind: AccountKind,
}

impl Microsoft {
    /// The account whose sign-in the live tests of `crates/onedrive` stored, once Microsoft says that
    /// it still is that account with that drive.
    pub(crate) async fn signed_in(kind: AccountKind) -> Live<Self> {
        let (graph, now) = sign_in::same_account(kind).await?;
        let id = now.drive_id();
        Ok(Self {
            drive: provider::DriveId::new(id).map_err(|error| told("the drive's id", &error))?,
            id: DriveId::new(id).map_err(|error| told("the drive's id", &error))?,
            graph,
            kind,
        })
    }

    async fn now(&self, id: &ItemId) -> Live<Option<DriveItem>> {
        let id = provider_id(id)?;
        match self.graph.item(&self.drive, &id).await {
            Ok(ItemAnswer::Present(item)) => Ok(Some(*item)),
            Ok(ItemAnswer::Gone(_)) => Ok(None),
            other => Err(told("one item", &other)),
        }
    }

    async fn there(&self, id: &ItemId) -> Live<DriveItem> {
        let item = self.now(id).await?;
        item.ok_or_else(|| "an item to change is not on the drive any more".to_owned())
    }

    async fn send(&self, to: UploadTo, content: &[u8]) -> Live<ItemId> {
        let upload = Upload {
            to,
            content: FileContent {
                size: content.len() as u64,
                hash: QuickXorHash::of(content),
            },
            modified: Timestamp::from_unix_millis(MODIFIED),
        };
        let content = Arc::new(content.to_vec());
        written(
            self.graph
                .upload_small(&self.drive, &upload, &content)
                .await,
        )
    }
}

fn provider_id(id: &ItemId) -> Live<provider::ItemId> {
    provider::ItemId::new(id.as_str()).map_err(|error| told("an id", &error))
}

fn state_id(id: &provider::ItemId) -> Live<ItemId> {
    ItemId::new(id.as_str()).map_err(|error| told("an id", &error))
}

fn name(name: &str) -> Live<ItemName> {
    ItemName::new(name).map_err(|error| told("a name", &error))
}

fn version(item: &DriveItem) -> Live<KnownVersion> {
    KnownVersion::of(item).map_err(|error| told("a version", &error))
}

fn written(end: Result<Written, provider::Error>) -> Live<ItemId> {
    match end {
        Ok(Written::Done(item) | Written::AlreadyThere(item)) => state_id(&item.id),
        other => Err(told("a change of the drive", &other)),
    }
}

fn seen(item: &DriveItem) -> Live<Seen> {
    let parent = item.parent.as_ref().map(|parent| state_id(&parent.id));
    let (kind, hash) = match &item.kind {
        provider::ItemKind::Root => (Kind::Top, None),
        provider::ItemKind::Folder { .. } => (Kind::Folder, None),
        provider::ItemKind::File { hash, .. } => {
            (Kind::File, hash.known().map(|hash| hash.to_string()))
        }
        _ => (Kind::Other, None),
    };
    Ok(Seen {
        id: state_id(&item.id)?,
        parent: parent.transpose()?,
        name: item.name.as_str().to_owned(),
        kind,
        size: item.size,
        hash,
        etag: item.etag.clone(),
        ctag: item.ctag.clone(),
        // Others' folders in the drive are shortcuts, which are of another kind.
        is_own: true,
    })
}

impl Cloud for Microsoft {
    type Drive = OneDrive;

    const HASH: HashKind = HashKind::QuickXor;

    const REFUSED: &'static [&'static str] = &["what?.txt", "CON", " leading.txt", "desktop.ini"];

    const NAMES_REPEAT: bool = false;

    fn account(&self) -> &'static str {
        sign_in::account_attribute(self.kind)
    }

    fn id(&self) -> &DriveId {
        &self.id
    }

    fn drive(&self) -> OneDrive {
        OneDrive::new(self.graph.clone(), self.drive.clone())
            .in_library(self.kind == AccountKind::WorkOrSchool)
    }

    fn hash(content: &[u8]) -> String {
        QuickXorHash::of(content).to_string()
    }

    fn upload_address(session: &str) -> Option<String> {
        let kept: serde_json::Value = serde_json::from_str(session).ok()?;
        kept["address"].as_str().map(str::to_owned)
    }

    async fn page(&self, after: Option<&DeltaLink>) -> Live<Result<DeltaPage, Failure>> {
        let link = after.map(|link| GraphLink::new(link.as_str())).transpose();
        let link = link.map_err(|error| told("a link of the change feed", &error))?;
        let from = link.as_ref().map_or(DeltaFrom::Start, DeltaFrom::Link);
        let answer = self.graph.delta_page(&self.drive, from).await;
        Ok(
            match answer.map_err(|error| told("the change feed", &error))? {
                DeltaAnswer::Page(page) => Ok(remote::page(page)
                    .map_err(|error| told("a page of the change feed", &error))?),
                DeltaAnswer::Resync(kind) => Err(Failure::Resync(remote::resync(kind))),
                DeltaAnswer::LinkRefused(_) => Err(Failure::LinkRefused),
            },
        )
    }

    async fn children(&self, folder: &ItemId) -> Live<Vec<Seen>> {
        let folder = provider_id(folder)?;
        let mut found = Vec::new();
        let mut next: Option<GraphLink> = None;
        loop {
            let from = next
                .as_ref()
                .map_or(ChildrenFrom::Folder(&folder), ChildrenFrom::Link);
            let page = self.graph.children_page(&self.drive, from).await;
            let page = page.map_err(|error| told("a folder's content", &error))?;
            ensure(page.unusable.is_empty(), || {
                "a folder holds something without a usable name or place".to_owned()
            })?;
            for item in &page.items {
                found.push(seen(item)?);
            }
            match page.next {
                Some(link) => next = Some(link),
                None => return Ok(found),
            }
        }
    }

    async fn look(&self, id: &ItemId) -> Live<Option<Seen>> {
        self.now(id).await?.as_ref().map(seen).transpose()
    }

    async fn content(&self, file: &Seen) -> Live<Vec<u8>> {
        let item = provider_id(&file.id)?;
        let hash = file.hash.as_deref().map(QuickXorHash::parse);
        let version = FileVersion {
            size: file.size,
            hash: match hash {
                Some(Ok(hash)) => FileHash::Known(hash),
                _ => FileHash::Missing,
            },
            etag: file.etag.clone(),
            ctag: file.ctag.clone(),
        };
        let wanted = RemoteFile {
            drive: &self.drive,
            item: &item,
            version: &version,
            held: None,
        };
        let (mut partial, mut content) = (Partial::new(), Vec::new());
        let never = std::future::pending();
        self.graph
            .download(wanted, &mut partial, &mut content, |_| {}, never)
            .await
            .map_err(|error| told("a download", &error))?;
        Ok(content)
    }

    async fn make_folder(&self, parent: &ItemId, called: &str) -> Live<ItemId> {
        let to = Destination {
            parent: provider_id(parent)?,
            name: name(called)?,
        };
        written(self.graph.create_folder(&self.drive, &to).await)
    }

    async fn put(&self, parent: &ItemId, called: &str, content: &[u8]) -> Live<ItemId> {
        let to = Destination {
            parent: provider_id(parent)?,
            name: name(called)?,
        };
        self.send(UploadTo::New(to), content).await
    }

    async fn replace(&self, file: &ItemId, content: &[u8]) -> Live {
        let item = self.there(file).await?;
        let known = version(&item)?;
        let to = UploadTo::Replace {
            item: item.id,
            known,
        };
        self.send(to, content).await.map(drop)
    }

    async fn relocate(&self, item: &ItemId, parent: Option<&ItemId>, called: Option<&str>) -> Live {
        let item = self.there(item).await?;
        let to = match (parent, called) {
            (Some(parent), Some(called)) => Relocation::MoveAndRename(Destination {
                parent: provider_id(parent)?,
                name: name(called)?,
            }),
            (Some(parent), None) => Relocation::Move(provider_id(parent)?),
            (None, Some(called)) => Relocation::Rename(name(called)?),
            (None, None) => return Err("a move to nowhere".to_owned()),
        };
        let what = match item.kind {
            provider::ItemKind::Folder { .. } => NameFor::Folder,
            _ => NameFor::File,
        };
        let known = version(&item)?;
        let end = self
            .graph
            .relocate(&self.drive, &item.id, &known, &to, what)
            .await;
        match end {
            Ok(Relocated::Done(_) | Relocated::AlreadyThere(_)) => Ok(()),
            other => Err(told("a move on the drive", &other)),
        }
    }

    async fn recycle(&self, item: &ItemId) -> Live {
        // A folder's version changes with what is put into it, so it is read right before.
        let item = self.there(item).await?;
        let known = version(&item)?;
        match self.graph.recycle(&self.drive, &item.id, &known).await {
            Ok(Recycled::Done | Recycled::AlreadyGone) => Ok(()),
            other => Err(told("a deletion on the drive", &other)),
        }
    }

    /// Graph restores for personal drives only.
    async fn restore(&self, item: &ItemId) -> Live<Restored> {
        let path = format!("drives/{}/items/{item}/restore", self.drive);
        let answer = probing::graph(&self.graph, "POST", &path, None, "{}".to_owned()).await;
        let (status, _) = answer.map_err(|error| told("the recycle bin", &error))?;
        match status {
            200..=299 => Ok(Restored::Yes),
            _ if self.kind == AccountKind::WorkOrSchool => {
                Ok(Restored::CannotTell(format!("Graph answered {status}")))
            }
            _ => Err(format!(
                "a deleted item cannot be restored: Graph answered {status}"
            )),
        }
    }
}
