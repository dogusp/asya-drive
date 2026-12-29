//! Writing to the drive: folders, renames and moves, times, the trash (ARCHITECTURE §5, "Google
//! Drive, writing"). Nothing here deletes anything for good.
//!
//! **Google Drive v3 has no conditional requests**: no `If-Match`, no "only when the name is
//! free". So each write is a *look* and, right after it, one request: the look compares the item
//! with what the caller knew ([`Known`]), and nothing waits or repeats between the two. Told to
//! wait, or with an answer lost, it looks again. What remains is the time of that one request:
//! someone who changes the item in it is overtaken. ARCHITECTURE §5 says what that can cost; it is
//! never a file, since the trash and the revision history keep what was there.
//!
//! **Every write may be asked for again**, after an error or a restart, with the same arguments.
//! What an earlier try did is found by the look and is [`Written::AlreadyThere`]. New items are
//! made under an id fetched before ([`GoogleDrive::new_ids`](crate::GoogleDrive::new_ids)), which
//! Google takes only once.

use bytes::Bytes;
use reqwest::Method;
use serde_json::{Map, Value, json};

use crate::client::{Sent, WriteRequest};
use crate::download::FileVersion;
use crate::error::{Error, Failure, ProviderDetails};
use crate::http::{MAX_ATTEMPTS, is_unheard};
use crate::ids::ItemId;
use crate::items::{FIELDS, FOLDER, Item, ItemKind, OutsideItem, Placement};
use crate::links::{document_name, link_file_name};
use crate::my_drive::{ItemAnswer, MyDrive, parse_item};
use crate::names::Name;
use crate::timestamp::Timestamp;
use crate::upload::{Upload, UploadTo, made, multipart};

/// Where an item is to be: a folder, and a name in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Destination {
    /// The folder.
    pub parent: ItemId,
    /// The name.
    pub name: Name,
}

/// What the caller knows of an item it wants to change: what a write compares with the item
/// before it touches it.
///
/// Google's `version` is not part of it: it also counts changes nobody can see, and would refuse
/// writes for no reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known {
    /// Its name.
    pub name: Name,
    /// Its folder or folders.
    pub placement: Placement,
    /// The version of its content, when it is a file.
    pub content: Option<FileVersion>,
    /// When it was last modified. Looked at for what is neither file nor folder: a document's
    /// changes show nowhere else.
    pub modified: Option<Timestamp>,
}

impl Known {
    /// The item as it was read.
    #[must_use]
    pub fn of(item: &Item) -> Self {
        Self {
            name: item.name.clone(),
            placement: item.placement.clone(),
            content: FileVersion::of(item),
            modified: item.modified,
        }
    }

    fn same_place(&self, item: &Item) -> bool {
        self.name == item.name && self.placement == item.placement
    }

    /// Whether what is in the item is known to be what was known.
    pub(crate) fn same_content(&self, item: &Item) -> bool {
        match (&self.content, &item.kind) {
            (known, ItemKind::File { .. }) => (known.as_ref().zip(FileVersion::of(item)))
                .is_some_and(|(known, now)| known.same_content(&now)),
            (None, ItemKind::Folder) => true,
            // Without a time on both sides nothing shows that it is the same.
            (None, _) => self.modified.is_some() && self.modified == item.modified,
            (Some(_), _) => false,
        }
    }
}

/// Why a write was not done. The drive is as it was, but for what someone else did.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WriteRefusal {
    /// The item is not as it was known. Plan again from what it is now.
    Changed(Box<Item>),
    /// The item is in the trash. Nothing is written to it there.
    Trashed(Box<Item>),
    /// The item exists and is no longer in My Drive.
    Outside(OutsideItem),
    /// The item is gone, with the proof [`MyDrive::item`] asks for.
    Gone,
    /// Another item in the folder has the name, or would have it on the disk (a document "Plan"
    /// and a file "Plan.html"). Google would take both; nobody could tell them apart here. A
    /// folder where a folder was to be made may simply be used.
    NameTaken(Box<Item>),
    /// The folder it was to go into is not there, is in the trash, or is not in My Drive. Not a
    /// proof that anything may be deleted.
    ParentGone,
    /// The id for the new item is another item's: this one's. It may be the item itself, made by
    /// an earlier try and changed since.
    IdUsed(Box<Item>),
    /// The item is in several folders at once. Moved or trashed it would leave them all, and the
    /// caller means one.
    SeveralParents(Box<Item>),
    /// The folder to be trashed is not empty. Google would trash everything in it unseen, also what
    /// someone put there a moment ago: trash first what is known to be in it. Google's search may
    /// be behind for a moment, so this can also be the answer right after that; try again. Also when
    /// something came in the last moment and the folder was taken out of the trash again.
    NotEmpty,
    /// The folder **is in the trash and took these items along**, which the caller did not know
    /// of, and it could not be taken out again: a folder above it is in the trash too, or somebody
    /// emptied the trash. In the trash they stay for 30 days; the user has to be told at once.
    TookAlong(Vec<ItemId>),
    /// What is in the folder may not be seen (`canListChildren`), so nobody can say that it is
    /// empty or that a name in it is free.
    ContentsHidden,
    /// It is the root folder, which stays as it is.
    Root,
    /// The account may not do this.
    NotAllowed(Box<ProviderDetails>),
    /// The account's storage is full.
    QuotaFull,
    /// The folder or the drive holds as many items as Google allows.
    TooManyItems,
    /// The folder is as deep as Google allows (100 levels).
    TooDeep,
    /// The file is larger than Google takes.
    TooLarge,
    /// The local file is not the content the upload was started with: it was changed while it was
    /// read. Hash it again and start again.
    LocalChanged,
    /// Google refuses the request for another reason; asking again does not help.
    Rejected(Box<ProviderDetails>),
}

/// What came of a write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Written {
    /// Done. The item as Google now describes it. It is not always what was asked for alone:
    /// compare it with the plan, as someone may have changed it at the same moment.
    Done(Box<Item>),
    /// The drive was so already: an earlier try whose answer was lost, or someone else.
    AlreadyThere(Box<Item>),
    /// Google said that it was done, and describes other content than was sent (or none). Nothing
    /// may be recorded as uploaded; the local file stays the one that counts.
    OtherContent(Box<Item>),
    /// Not done.
    Refused(WriteRefusal),
}

/// One write, as it is asked for.
#[derive(Clone, Copy)]
pub(crate) enum Work<'a> {
    Folder(&'a ItemId, &'a Destination),
    Relocate(&'a ItemId, &'a Known, &'a Destination),
    Modified(&'a ItemId, &'a Known, Timestamp),
    Trash(&'a ItemId, &'a Known),
    Restore(&'a ItemId),
    /// The start of an upload session.
    Session(&'a Upload),
    /// A small file with its content, in one request.
    Small(&'a Upload, &'a Bytes),
}

/// What a look at the drive says of a write.
pub(crate) enum Look {
    /// Now.
    Send(Box<WriteRequest>),
    /// There is nothing to send.
    End(Written),
}

/// What came of [`MyDrive::perform`].
pub(crate) enum Performed {
    Written(Written),
    /// The address of an upload session.
    Session(String),
}

pub(crate) fn no(refusal: WriteRefusal) -> Written {
    Written::Refused(refusal)
}

fn end(refusal: WriteRefusal) -> Look {
    Look::End(no(refusal))
}

/// Whether `item` is in this folder alone, with this name.
pub(crate) fn is_at(item: &Item, to: &Destination) -> bool {
    item.name == to.name && item.placement.only() == Some(&to.parent)
}

impl Work<'_> {
    pub(crate) fn id(&self) -> &ItemId {
        match self {
            Self::Folder(id, _)
            | Self::Relocate(id, ..)
            | Self::Modified(id, ..)
            | Self::Trash(id, _)
            | Self::Restore(id) => id,
            Self::Session(upload) | Self::Small(upload, _) => upload.to.id(),
        }
    }
}

/// What a refusal means that the look did not foresee.
pub(crate) fn refusal(failure: &Failure) -> WriteRefusal {
    let details = Box::new(failure.details());
    if failure.says(&["storageQuotaExceeded", "quotaExceeded"]) {
        WriteRefusal::QuotaFull
    } else if failure.says(&[
        "numChildrenInNonRootLimitExceeded",
        "activeItemCreationLimitExceeded",
    ]) {
        WriteRefusal::TooManyItems
    } else if failure.says(&["myDriveHierarchyDepthLimitExceeded"]) {
        WriteRefusal::TooDeep
    } else if failure.status == 413 || failure.says(&["uploadTooLarge"]) {
        WriteRefusal::TooLarge
    } else if failure.status == 403 {
        WriteRefusal::NotAllowed(details)
    } else {
        WriteRefusal::Rejected(details)
    }
}

impl MyDrive {
    /// Creates the folder `to` under `id`, one of [`new_ids`](crate::GoogleDrive::new_ids) that
    /// was stored before.
    ///
    /// # Errors
    ///
    /// Those of every call. The folder may have been made: ask again with the same id.
    pub async fn create_folder(&self, id: &ItemId, to: &Destination) -> Result<Written, Error> {
        self.write(Work::Folder(id, to)).await
    }

    /// Renames an item, moves it to another folder, or both at once. Its name and its folder have
    /// to be the known ones; its content may have changed, and goes with it. A folder takes what is
    /// in it along.
    ///
    /// # Errors
    ///
    /// Those of every call. It may have been done: ask again with the same arguments.
    pub async fn relocate(
        &self,
        id: &ItemId,
        known: &Known,
        to: &Destination,
    ) -> Result<Written, Error> {
        self.write(Work::Relocate(id, known, to)).await
    }

    /// Sets when an item was last modified, while its content is the known one.
    ///
    /// # Errors
    ///
    /// As [`relocate`](Self::relocate).
    pub async fn set_modified(
        &self,
        id: &ItemId,
        known: &Known,
        modified: Timestamp,
    ) -> Result<Written, Error> {
        self.write(Work::Modified(id, known, modified)).await
    }

    /// Moves an item to Google's trash, where it stays for 30 days, while name, folder and content
    /// are the known ones. There is no way in this crate to delete an item for good.
    ///
    /// The item in the answer is what was trashed: when a file's content is not the known one,
    /// someone changed it in the same moment, and [`restore`](Self::restore) brings it back.
    ///
    /// # Folders
    ///
    /// A folder has to be empty ([`WriteRefusal::NotEmpty`]), since Google takes everything in it
    /// along, and says so of nothing but the folder. Something can still have come into it
    /// unseen: in the moment of the request, or shortly before, while Google's search was behind.
    /// So after the folder is in the trash, now or by an earlier try, what went with it is looked
    /// for. If there is anything, **the folder is taken out again** and the answer is
    /// [`WriteRefusal::NotEmpty`]; [`WriteRefusal::TookAlong`] when that is not possible. An error on
    /// the way leaves this undone: ask again with the same arguments.
    ///
    /// `trashed_before` are the items the caller knows to belong in the trash though they were not
    /// put there themselves: those whose own `trash` was answered with `AlreadyThere`, and those the
    /// change log said were in it. They count only when the folder was in the trash already: without
    /// them one that somebody else trashed with everything in it would be taken out again. An item
    /// whose own `trash` was answered with `Done` is **not** one of them. It is in the trash by itself,
    /// and when it is not any more, somebody took it out and wants it. Empty for a file.
    ///
    /// **This second search may be behind too**, and then the answer is `Done` although something
    /// went along. The change log misses nothing, though it may be late: whatever came into the
    /// folder unseen has a change after the cursor the caller had, and comes as
    /// [`ItemChange::Trashed`](crate::ItemChange::Trashed) with `by_itself` not `Some(true)`. So the
    /// caller remembers every folder it trashed for as long as it is in the trash. An item that is
    /// in the trash that way, below such a folder, and that is not one of `trashed_before`, means:
    /// [`restore`](Self::restore) that folder, and tell the user. That holds for an item the caller
    /// itself trashed with `Done` as well: somebody has taken it out since.
    ///
    /// # Errors
    ///
    /// As [`relocate`](Self::relocate).
    pub async fn trash(
        &self,
        id: &ItemId,
        known: &Known,
        trashed_before: &[ItemId],
    ) -> Result<Written, Error> {
        let written = self.write(Work::Trash(id, known)).await?;
        self.without_company(id, written, trashed_before).await
    }

    /// What became of an earlier [`trash`](Self::trash) whose answer was lost, for the same `id` and
    /// `trashed_before`. The item is only looked at and never put into the trash: whoever wanted it there
    /// may not want it any more. `None` when it is not in the trash, and [`WriteRefusal::Gone`] when it is
    /// gone for good. For the rest the answer is that of `trash`, with the look for what went along; a
    /// folder that took something with it is taken out again.
    ///
    /// # Errors
    ///
    /// As [`relocate`](Self::relocate).
    pub async fn look_in_trash(
        &self,
        id: &ItemId,
        trashed_before: &[ItemId],
    ) -> Result<Option<Written>, Error> {
        let written = match self.item(id).await? {
            ItemAnswer::Trashed(item) => Written::AlreadyThere(item),
            ItemAnswer::Gone => return Ok(Some(no(WriteRefusal::Gone))),
            ItemAnswer::Present(_) | ItemAnswer::Outside(_) => return Ok(None),
        };
        self.without_company(id, written, trashed_before)
            .await
            .map(Some)
    }

    /// Takes the folder `id`, which is in the trash as `written` says, out of it again when anything went
    /// along that is not one of `trashed_before`.
    async fn without_company(
        &self,
        id: &ItemId,
        written: Written,
        trashed_before: &[ItemId],
    ) -> Result<Written, Error> {
        let is_folder = matches!(
            &written,
            Written::Done(item) | Written::AlreadyThere(item) if item.kind == ItemKind::Folder
        );
        if !is_folder {
            return Ok(written);
        }
        let mut along = self.trashed_with(id).await?;
        // A folder that went there just now took along what was not in the trash until then, whatever
        // the caller knew of it: somebody may have taken an item out again.
        if matches!(written, Written::AlreadyThere(_)) {
            along.retain(|child| !trashed_before.contains(child));
        }
        if along.is_empty() {
            return Ok(written);
        }
        tracing::warn!(
            folder = id.as_str(),
            items = along.len(),
            "a folder took items to the trash that nobody had seen; taking it out again"
        );
        Ok(match self.write(Work::Restore(id)).await? {
            Written::Done(_) | Written::AlreadyThere(_) => no(WriteRefusal::NotEmpty),
            Written::OtherContent(_) | Written::Refused(_) => no(WriteRefusal::TookAlong(along)),
        })
    }

    /// Takes an item out of the trash again, when it was put there itself.
    ///
    /// # Errors
    ///
    /// As [`relocate`](Self::relocate).
    pub async fn restore(&self, id: &ItemId) -> Result<Written, Error> {
        self.write(Work::Restore(id)).await
    }

    async fn write(&self, work: Work<'_>) -> Result<Written, Error> {
        match self.perform(work).await? {
            Performed::Written(written) => Ok(written),
            Performed::Session(_) => Err(NO_ITEM),
        }
    }

    /// Looks, sends, and says what came of it.
    pub(crate) async fn perform(&self, work: Work<'_>) -> Result<Performed, Error> {
        let drive = &self.drive;
        let mut attempt = 0;
        let mut renewed = false;
        let mut contradicted = false;
        loop {
            attempt += 1;
            drive.wait_out().await?;
            let key = drive.key().await?;
            // Before the look: nothing may wait between it and the request.
            let permit = drive.inner.writes.acquire().await.ok();
            let request = match self.look(work).await? {
                Look::Send(request) => request,
                Look::End(written) => return Ok(Performed::Written(written)),
            };
            let sent = drive.write_once(&request, &key, attempt).await;
            drop(permit);
            let lost = match sent {
                Sent::Done {
                    location: Some(location),
                    ..
                } if matches!(work, Work::Session(_)) => return Ok(Performed::Session(location)),
                Sent::Done { .. } if matches!(work, Work::Session(_)) => {
                    return Err(Error::InvalidResponse {
                        reason: "an upload session has no address",
                    });
                }
                Sent::Done { body, .. } => match self.done(work, &body) {
                    Ok(written) => return Ok(Performed::Written(written)),
                    // Done, and not told what: the next look says.
                    Err(error) => error,
                },
                Sent::Lost(error) => error,
                Sent::KeyRefused(failure) => {
                    drive.renew(&key, &mut renewed, failure).await?;
                    attempt -= 1;
                    continue;
                }
                Sent::SlowDown(wait) => {
                    if attempt >= MAX_ATTEMPTS || wait > drive.timing().retry.max_retry_after {
                        return Err(Error::Throttled {
                            retry_after: Some(wait),
                        });
                    }
                    continue;
                }
                Sent::Refused(failure) if failure.is_about_the_account() => {
                    return Err(failure.into_error());
                }
                // The drive is not as the look showed it: another look says why, once.
                Sent::Refused(failure) if matches!(failure.status, 404 | 409) && !contradicted => {
                    contradicted = true;
                    continue;
                }
                Sent::Refused(failure) => {
                    tracing::debug!(
                        item = work.id().as_str(),
                        status = failure.status,
                        reason = failure.reason(),
                        "Google refused a write"
                    );
                    return Ok(Performed::Written(no(refusal(&failure))));
                }
            };
            if attempt >= MAX_ATTEMPTS {
                if is_unheard(&lost)
                    && let Look::End(written) = self.look(work).await?
                {
                    return Ok(Performed::Written(written));
                }
                return Err(lost);
            }
            tracing::debug!(
                item = work.id().as_str(),
                attempt,
                "the answer to a write was lost, looking again"
            );
            drive.back_off(attempt).await;
        }
    }

    /// The item in the answer to a write that was done.
    fn done(&self, work: Work<'_>, body: &[u8]) -> Result<Written, Error> {
        match parse_item(body, self.root(), work.id())? {
            ItemAnswer::Present(item) => match work {
                Work::Trash(..) => Err(NO_ITEM),
                Work::Session(upload) | Work::Small(upload, _) => made(upload, item),
                _ => Ok(Written::Done(item)),
            },
            // A folder above it is in the trash.
            ItemAnswer::Trashed(item) if matches!(work, Work::Restore(_)) => {
                Ok(no(WriteRefusal::Trashed(item)))
            }
            ItemAnswer::Trashed(item) if matches!(work, Work::Trash(..)) => Ok(Written::Done(item)),
            _ => Err(NO_ITEM),
        }
    }

    /// What is to be sent for `work`, by what the drive holds now.
    async fn look(&self, work: Work<'_>) -> Result<Look, Error> {
        if work.id() == self.root() {
            return Ok(end(WriteRefusal::Root));
        }
        match work {
            Work::Folder(id, to) => self.look_folder(id, to).await,
            Work::Session(upload) => {
                let metadata = match self.look_upload(upload).await? {
                    Ok(metadata) => metadata,
                    Err(written) => return Ok(Look::End(written)),
                };
                Ok(Look::Send(Box::new(WriteRequest {
                    upload_length: Some(upload.content.size),
                    ..WriteRequest::json(
                        upload.to.method(),
                        self.upload_address(upload, "resumable")?,
                        &metadata,
                    )
                })))
            }
            Work::Small(upload, content) => {
                let metadata = match self.look_upload(upload).await? {
                    Ok(metadata) => metadata,
                    Err(written) => return Ok(Look::End(written)),
                };
                let (content_type, body) = multipart(&metadata, content)?;
                Ok(Look::Send(Box::new(WriteRequest {
                    method: upload.to.method(),
                    url: self.upload_address(upload, "multipart")?,
                    content_type,
                    body,
                    upload_length: None,
                })))
            }
            Work::Relocate(id, known, to) => {
                let item = match self.item(id).await? {
                    ItemAnswer::Present(item) => item,
                    other => return Ok(end(not_present(other))),
                };
                self.look_relocate(item, known, to).await
            }
            Work::Modified(id, known, modified) => {
                let item = match self.item(id).await? {
                    ItemAnswer::Present(item) => item,
                    other => return Ok(end(not_present(other))),
                };
                if !known.same_content(&item) {
                    return Ok(end(WriteRefusal::Changed(item)));
                }
                if item.modified == Some(modified) {
                    return Ok(Look::End(Written::AlreadyThere(item)));
                }
                self.patch(id, &[], &json!({ "modifiedTime": modified.to_rfc3339() }))
            }
            Work::Trash(id, known) => {
                let item = match self.item(id).await? {
                    ItemAnswer::Present(item) => item,
                    ItemAnswer::Trashed(item) => {
                        return Ok(Look::End(Written::AlreadyThere(item)));
                    }
                    other => return Ok(end(not_present(other))),
                };
                if !known.same_place(&item) || !known.same_content(&item) {
                    return Ok(end(WriteRefusal::Changed(item)));
                }
                if item.placement.only().is_none() {
                    return Ok(end(WriteRefusal::SeveralParents(item)));
                }
                if item.kind == ItemKind::Folder {
                    if item.abilities.list_children != Some(true) {
                        return Ok(end(WriteRefusal::ContentsHidden));
                    }
                    let children = self.children(id, None).await?;
                    let is_empty = children.items.is_empty()
                        && children.outside.is_empty()
                        && children.next.is_none();
                    if !is_empty {
                        return Ok(end(WriteRefusal::NotEmpty));
                    }
                }
                self.patch(id, &[], &json!({ "trashed": true }))
            }
            Work::Restore(id) => match self.item(id).await? {
                ItemAnswer::Present(item) => Ok(Look::End(Written::AlreadyThere(item))),
                ItemAnswer::Trashed(_) => self.patch(id, &[], &json!({ "trashed": false })),
                other => Ok(end(not_present(other))),
            },
        }
    }

    async fn look_folder(&self, id: &ItemId, to: &Destination) -> Result<Look, Error> {
        match self.found(id).await? {
            None => {}
            Some(ItemAnswer::Present(item)) => {
                let is_ours = item.kind == ItemKind::Folder && is_at(&item, to);
                return Ok(if is_ours {
                    Look::End(Written::AlreadyThere(item))
                } else {
                    end(WriteRefusal::IdUsed(item))
                });
            }
            Some(other) => return Ok(end(not_present(other))),
        }
        if let Some(refusal) = self.not_free(id, to, false).await? {
            return Ok(end(refusal));
        }
        let query = [("supportsAllDrives", "true"), ("fields", FIELDS)];
        Ok(Look::Send(Box::new(WriteRequest::json(
            Method::POST,
            (self.drive.inner.endpoints).address("drive/v3/files", &query)?,
            &json!({
                "id": id.as_str(),
                "name": to.name.as_str(),
                "mimeType": FOLDER,
                "parents": [to.parent.as_str()],
            }),
        ))))
    }

    async fn look_relocate(
        &self,
        item: Box<Item>,
        known: &Known,
        to: &Destination,
    ) -> Result<Look, Error> {
        // One in several folders is in this one too, and has the name in all of them.
        if item.name == to.name && item.placement.is_in(&to.parent) {
            return Ok(Look::End(Written::AlreadyThere(item)));
        }
        if !known.same_place(&item) {
            return Ok(end(WriteRefusal::Changed(item)));
        }
        let mut body = Map::new();
        if item.name != to.name {
            body.insert("name".to_owned(), json!(to.name.as_str()));
        }
        let parents = match &item.placement {
            // Another name for an item in several folders is a new name in all of them.
            Placement::InSeveral(parents) if parents.contains(&to.parent) => None,
            Placement::In(parent) => (*parent != to.parent).then_some(parent),
            _ => return Ok(end(WriteRefusal::SeveralParents(item))),
        };
        if let Some(refusal) = self
            .not_free(&item.id, to, matches!(item.kind, ItemKind::Native(_)))
            .await?
        {
            return Ok(end(refusal));
        }
        let query = parents.map(|from| {
            [
                ("addParents", to.parent.as_str()),
                ("removeParents", from.as_str()),
            ]
        });
        self.patch(
            &item.id,
            query.as_ref().map_or(&[][..], |query| &query[..]),
            &Value::Object(body),
        )
    }

    /// The metadata of an upload, when it may go where it is to go.
    pub(crate) async fn look_upload(
        &self,
        upload: &Upload,
    ) -> Result<Result<Value, Written>, Error> {
        let mut metadata = Map::new();
        let mut mime_type = upload.mime_type.clone();
        match &upload.to {
            UploadTo::New { id, to } => {
                match self.found(id).await? {
                    None => {}
                    Some(ItemAnswer::Present(item)) => {
                        let is_ours = item.content() == Some(upload.content) && is_at(&item, to);
                        return Ok(Err(if is_ours {
                            Written::AlreadyThere(item)
                        } else {
                            no(WriteRefusal::IdUsed(item))
                        }));
                    }
                    Some(other) => return Ok(Err(no(not_present(other)))),
                }
                if let Some(refusal) = self.not_free(id, to, false).await? {
                    return Ok(Err(no(refusal)));
                }
                metadata.insert("id".to_owned(), json!(id.as_str()));
                metadata.insert("name".to_owned(), json!(to.name.as_str()));
                metadata.insert("parents".to_owned(), json!([to.parent.as_str()]));
            }
            UploadTo::Replace { item, known } => {
                let item = match self.item(item).await? {
                    ItemAnswer::Present(item) => item,
                    other => return Ok(Err(no(not_present(other)))),
                };
                let ItemKind::File { mime_type: now, .. } = &item.kind else {
                    return Ok(Err(no(WriteRefusal::Changed(item))));
                };
                if item.content() == Some(upload.content) {
                    return Ok(Err(Written::AlreadyThere(item)));
                }
                if !known.same_content(&item) {
                    return Ok(Err(no(WriteRefusal::Changed(item))));
                }
                // New content must not make a picture an unknown something.
                mime_type = mime_type.or_else(|| now.clone());
            }
        }
        // With one of Google's own types it would turn the file into a document.
        if let Some(mime_type) =
            mime_type.filter(|mime| !mime.starts_with("application/vnd.google"))
        {
            metadata.insert("mimeType".to_owned(), json!(mime_type));
        }
        if let Some(modified) = upload.modified {
            metadata.insert("modifiedTime".to_owned(), json!(modified.to_rfc3339()));
        }
        Ok(Ok(Value::Object(metadata)))
    }

    /// Why the item `id` cannot go to `to`: no folder there, or a name that is taken. Names are
    /// compared as they are on the disk, where a document (`is_document`) has its link file's.
    async fn not_free(
        &self,
        id: &ItemId,
        to: &Destination,
        is_document: bool,
    ) -> Result<Option<WriteRefusal>, Error> {
        let parent = match self.found(&to.parent).await? {
            Some(ItemAnswer::Present(parent)) if parent.kind == ItemKind::Folder => parent,
            _ if to.parent == *self.root() => return Err(Error::AnotherDrive),
            _ => return Ok(Some(WriteRefusal::ParentGone)),
        };
        if parent.abilities.list_children == Some(false) {
            return Ok(Some(WriteRefusal::ContentsHidden));
        }
        let wanted = if is_document {
            Name::new(&link_file_name(to.name.as_str()))
        } else {
            to.name.clone()
        };
        // Google knows a document without the ending.
        let document = document_name(wanted.as_str()).map(Name::new);
        for name in std::iter::once(&wanted).chain(&document) {
            let found = match self.named(&to.parent, name).await? {
                Ok(found) => found,
                Err(failure) if failure.status == 404 => return Ok(Some(WriteRefusal::ParentGone)),
                Err(failure) => return Err(failure.into_error()),
            };
            let taken = found
                .into_iter()
                .find(|item| item.id != *id && item.local_name().as_deref() == Ok(wanted.as_str()));
            if let Some(item) = taken {
                return Ok(Some(WriteRefusal::NameTaken(Box::new(item))));
            }
        }
        Ok(None)
    }

    fn patch(&self, id: &ItemId, more: &[(&str, &str)], body: &Value) -> Result<Look, Error> {
        let mut query = vec![("supportsAllDrives", "true"), ("fields", FIELDS)];
        query.extend_from_slice(more);
        let path = format!("drive/v3/files/{id}");
        Ok(Look::Send(Box::new(WriteRequest::json(
            Method::PATCH,
            self.drive.inner.endpoints.address(&path, &query)?,
            body,
        ))))
    }
}

pub(crate) const NO_ITEM: Error = Error::InvalidResponse {
    reason: "the answer to a write does not show the item as it should be",
};

/// The refusal for an item that is not in My Drive, or in its trash.
fn not_present(answer: ItemAnswer) -> WriteRefusal {
    match answer {
        ItemAnswer::Present(item) => WriteRefusal::Changed(item),
        ItemAnswer::Trashed(item) => WriteRefusal::Trashed(item),
        ItemAnswer::Outside(item) => WriteRefusal::Outside(item),
        ItemAnswer::Gone => WriteRefusal::Gone,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_without_a_time_is_not_known_to_be_the_same() {
        let root = ItemId::new("ROOT").unwrap();
        let read = |time: Value| {
            let body = json!({ "id": "D", "name": "Plan", "parents": ["ROOT"], "modifiedTime": time,
                "mimeType": "application/vnd.google-apps.document" });
            let id = ItemId::new("D").unwrap();
            match parse_item(body.to_string().as_bytes(), &root, &id).unwrap() {
                ItemAnswer::Present(item) => *item,
                other => panic!("{other:?}"),
            }
        };
        let (timed, timeless) = (read(json!("2026-01-01T00:00:00Z")), read(Value::Null));
        assert!(Known::of(&timed).same_content(&timed));
        assert!(!Known::of(&timed).same_content(&timeless));
        assert!(!Known::of(&timeless).same_content(&timeless));
    }

    fn failure(status: u16, reason: &str) -> Failure {
        let body = format!(r#"{{"error":{{"errors":[{{"reason":"{reason}"}}]}}}}"#);
        Failure::parse(status, body.as_bytes())
    }

    #[test]
    fn refusals_are_told_apart() {
        for (status, reason, expected) in [
            (403, "storageQuotaExceeded", WriteRefusal::QuotaFull),
            (
                403,
                "numChildrenInNonRootLimitExceeded",
                WriteRefusal::TooManyItems,
            ),
            (
                403,
                "activeItemCreationLimitExceeded",
                WriteRefusal::TooManyItems,
            ),
            (
                403,
                "myDriveHierarchyDepthLimitExceeded",
                WriteRefusal::TooDeep,
            ),
            (413, "", WriteRefusal::TooLarge),
        ] {
            assert_eq!(refusal(&failure(status, reason)), expected, "{reason}");
        }
        assert!(matches!(
            refusal(&failure(403, "insufficientFilePermissions")),
            WriteRefusal::NotAllowed(details) if details.reason == "insufficientFilePermissions"
        ));
        assert!(matches!(
            refusal(&failure(400, "invalid")),
            WriteRefusal::Rejected(_)
        ));
    }
}
